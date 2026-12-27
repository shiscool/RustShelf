use crate::model::{compare_entries, Entry, SortBy};
use std::{
    fs, io,
    path::{Path, PathBuf},
    sync::atomic::{AtomicU64, Ordering},
    time::{Duration, SystemTime, UNIX_EPOCH},
};
use windows_sys::Win32::UI::{
    Shell::{SHChangeNotify, SHCNE_UPDATEDIR, SHCNF_FLUSHNOWAIT, SHCNF_PATHW},
    WindowsAndMessaging::{FindWindowW, IsWindowVisible},
};

static NEXT_ID: AtomicU64 = AtomicU64::new(1);
static NOTIFY_GEN: AtomicU64 = AtomicU64::new(0);

pub fn new_sheet_id() -> String {
    let ms = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis())
        .unwrap_or(0);
    let seq = NEXT_ID.fetch_add(1, Ordering::Relaxed);
    format!("s_{ms}_{seq}")
}

pub fn sheet_dir(storage_root: &Path, sheet_id: &str) -> PathBuf {
    storage_root.join(sheet_id)
}

pub fn ensure_sheet_dir(storage_root: &Path, sheet_id: &str) -> io::Result<PathBuf> {
    let dir = sheet_dir(storage_root, sheet_id);
    fs::create_dir_all(&dir)?;
    Ok(dir)
}

/// Finds a collision-free destination path in `dst_dir` for `file_name`.
pub fn unique_dest(dst_dir: &Path, file_name: &str) -> PathBuf {
    let candidate = dst_dir.join(file_name);
    if !candidate.exists() {
        return candidate;
    }
    let path = Path::new(file_name);
    let stem = path
        .file_stem()
        .and_then(|s| s.to_str())
        .unwrap_or(file_name);
    let ext = path.extension().and_then(|s| s.to_str());
    for n in 1..10_000u32 {
        let name = match ext {
            Some(e) if !e.is_empty() => format!("{stem} ({n}).{e}"),
            _ => format!("{stem} ({n})"),
        };
        let p = dst_dir.join(name);
        if !p.exists() {
            return p;
        }
    }
    candidate
}

fn copy_dir_recursive(src: &Path, dst: &Path) -> io::Result<()> {
    fs::create_dir_all(dst)?;
    for entry in fs::read_dir(src)? {
        let entry = entry?;
        let ty = entry.file_type()?;
        let to = dst.join(entry.file_name());
        if ty.is_dir() {
            copy_dir_recursive(&entry.path(), &to)?;
        } else {
            fs::copy(entry.path(), to)?;
        }
    }
    Ok(())
}

/// Safely moves a file or directory into `dst_dir`, preserving data across volumes
/// and never overwriting an existing file.
pub fn move_into_dir(src: &Path, dst_dir: &Path) -> io::Result<PathBuf> {
    if !src.exists() {
        return Err(io::Error::new(io::ErrorKind::NotFound, "source missing"));
    }
    fs::create_dir_all(dst_dir)?;
    if let (Ok(s_canon), Ok(d_canon)) = (fs::canonicalize(src), fs::canonicalize(dst_dir)) {
        if s_canon.parent() == Some(d_canon.as_path()) {
            return Ok(src.to_path_buf());
        }
        // Prevent moving a folder into itself
        if d_canon.starts_with(&s_canon) {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "cannot move directory into itself",
            ));
        }
    }
    let name = src
        .file_name()
        .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidInput, "no file name"))?
        .to_string_lossy()
        .into_owned();
    let dst = unique_dest(dst_dir, &name);
    match fs::rename(src, &dst) {
        Ok(()) => Ok(dst),
        Err(_) => {
            if src.is_dir() {
                copy_dir_recursive(src, &dst)?;
                fs::remove_dir_all(src)?;
            } else {
                fs::copy(src, &dst)?;
                fs::remove_file(src)?;
            }
            Ok(dst)
        }
    }
}

/// Safely copies a file or directory into `dst_dir` without overwriting existing files.
pub fn copy_into_dir(src: &Path, dst_dir: &Path) -> io::Result<PathBuf> {
    if !src.exists() {
        return Err(io::Error::new(io::ErrorKind::NotFound, "source missing"));
    }
    fs::create_dir_all(dst_dir)?;
    if let (Ok(s_canon), Ok(d_canon)) = (fs::canonicalize(src), fs::canonicalize(dst_dir)) {
        if d_canon.starts_with(&s_canon) {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "cannot copy directory into itself",
            ));
        }
    }
    let name = src
        .file_name()
        .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidInput, "no file name"))?
        .to_string_lossy()
        .into_owned();
    let dst = unique_dest(dst_dir, &name);
    if src.is_dir() {
        copy_dir_recursive(src, &dst)?;
    } else {
        fs::copy(src, &dst)?;
    }
    Ok(dst)
}

/// Moves every item in a sheet's storage folder back to the Desktop and removes the empty storage folder.
pub fn release_all_to_desktop(storage_root: &Path, sheet_id: &str, desktop: &Path) -> usize {
    let dir = sheet_dir(storage_root, sheet_id);
    let mut moved = 0;
    if let Ok(rd) = fs::read_dir(&dir) {
        for entry in rd.flatten() {
            if move_into_dir(&entry.path(), desktop).is_ok() {
                moved += 1;
            }
        }
    }
    let _ = fs::remove_dir(&dir);
    if moved > 0 {
        notify_desktop_debounced(desktop);
    }
    moved
}

/// Moves specific paths back to the Desktop.
pub fn release_paths_to_desktop(paths: &[PathBuf], desktop: &Path) -> usize {
    let mut moved = 0;
    for p in paths {
        if move_into_dir(p, desktop).is_ok() {
            moved += 1;
        }
    }
    if moved > 0 {
        notify_desktop_debounced(desktop);
    }
    moved
}

/// Debounced, non-blocking desktop refresh notification.
/// When WinRust (`rs-desktop`) is active, its kernel `FindFirstChangeNotificationW` watcher
/// already observes `fs::rename` immediately — firing extra `SHCNE_UPDATEDIR` broadcasts on
/// rapid drags causes redundant full-desktop reloads and multi-second lag, so we skip it.
/// On native Windows Explorer, rapid drags are coalesced into a single async `SHCNF_FLUSHNOWAIT`.
pub fn notify_desktop_debounced(desktop: &Path) {
    unsafe {
        let progman: Vec<u16> = "Progman\0".encode_utf16().collect();
        let rs_desk: Vec<u16> = "rs-desktop\0".encode_utf16().collect();
        let winrust = FindWindowW(progman.as_ptr(), rs_desk.as_ptr());
        if !winrust.is_null() && IsWindowVisible(winrust) != 0 {
            return;
        }
    }
    let gen = NOTIFY_GEN.fetch_add(1, Ordering::SeqCst) + 1;
    let dir = desktop.to_path_buf();
    std::thread::spawn(move || {
        std::thread::sleep(Duration::from_millis(350));
        if NOTIFY_GEN.load(Ordering::SeqCst) != gen {
            return;
        }
        let w: Vec<u16> = dir
            .as_os_str()
            .to_string_lossy()
            .encode_utf16()
            .chain(Some(0))
            .collect();
        unsafe {
            SHChangeNotify(
                SHCNE_UPDATEDIR as i32,
                SHCNF_PATHW | SHCNF_FLUSHNOWAIT,
                w.as_ptr() as _,
                std::ptr::null(),
            );
        }
    });
}

pub fn list_entries(dir: &Path, sort: SortBy) -> Vec<Entry> {
    let mut items = Vec::new();
    if let Ok(rd) = fs::read_dir(dir) {
        for e in rd.flatten() {
            let p = e.path();
            let dir_flag = e.file_type().map(|t| t.is_dir()).unwrap_or(false);
            let name = e.file_name().to_string_lossy().into_owned();
            if name.eq_ignore_ascii_case("desktop.ini") {
                continue;
            }
            let meta = e.metadata().ok();
            let size = meta.as_ref().map(|m| m.len()).unwrap_or(0);
            let modified = meta
                .as_ref()
                .and_then(|m| m.modified().ok())
                .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
                .map(|d| d.as_secs())
                .unwrap_or(0);
            items.push(Entry {
                path: p,
                name,
                dir: dir_flag,
                size,
                modified,
            });
        }
    }
    items.sort_by(|a, b| compare_entries(a, b, sort));
    items
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn move_and_release_roundtrip() {
        let base = std::env::temp_dir().join(format!("df_test_{}", new_sheet_id()));
        let desktop = base.join("desktop");
        let storage = base.join("storage");
        fs::create_dir_all(&desktop).unwrap();
        let src = desktop.join("hello.txt");
        fs::write(&src, b"world").unwrap();

        let sdir = ensure_sheet_dir(&storage, "sheet1").unwrap();
        let moved = move_into_dir(&src, &sdir).unwrap();
        assert!(!src.exists());
        assert!(moved.exists());

        let count = release_all_to_desktop(&storage, "sheet1", &desktop);
        assert_eq!(count, 1);
        assert!(desktop.join("hello.txt").exists());
        assert!(!sdir.exists());

        let _ = fs::remove_dir_all(&base);
    }

    #[test]
    fn collision_renames_safely() {
        let base = std::env::temp_dir().join(format!("df_col_{}", new_sheet_id()));
        fs::create_dir_all(&base).unwrap();
        fs::write(base.join("a.txt"), b"1").unwrap();
        let p = unique_dest(&base, "a.txt");
        assert_eq!(p.file_name().unwrap(), "a (1).txt");
        let _ = fs::remove_dir_all(&base);
    }
}
