//! File clipboard and Shell operations shared by mapped and storage sheets.
use crate::{app, fence, storage, surface::wide};
use std::{
    ffi::OsString,
    mem::size_of,
    os::windows::ffi::{OsStrExt, OsStringExt},
    path::{Path, PathBuf},
    ptr::{self, null_mut},
};
use windows_sys::Win32::{
    Foundation::*,
    System::{DataExchange::*, Memory::*},
    UI::{Input::KeyboardAndMouse::VK_DELETE, Shell::*, WindowsAndMessaging::*},
};

const FILES: u32 = 15; // CF_HDROP
const MOVE: u32 = 2;
const COPY: u32 = 1;

pub fn selected(idx: usize) -> Vec<PathBuf> {
    app(|a| {
        let f = &a.fences[idx];
        let Some(sh) = f.sheets.get(f.active) else {
            return vec![];
        };
        f.sel
            .items
            .iter()
            .filter_map(|&k| sh.entries.get(k).map(|e| e.path.clone()))
            .collect()
    })
}

pub fn target_sheet(idx: usize, sheet_idx: usize) -> Option<PathBuf> {
    app(|a| {
        let f = a.fences.get(idx)?;
        let sheet = f.sheets.get(sheet_idx)?;
        match &sheet.folder {
            Some(dir) => Some(dir.clone()),
            None => storage::ensure_sheet_dir(&a.storage_root, &sheet.id).ok(),
        }
    })
}

pub fn target(idx: usize) -> Option<PathBuf> {
    let active = app(|a| a.fences.get(idx).map(|f| f.active))?;
    target_sheet(idx, active)
}

fn path_list(paths: &[PathBuf]) -> Vec<u16> {
    paths
        .iter()
        .flat_map(|p| p.as_os_str().encode_wide().chain([0]))
        .chain([0])
        .collect()
}

struct Clipboard;
impl Clipboard {
    unsafe fn open(h: HWND) -> Option<Self> {
        (OpenClipboard(h) != 0).then(|| Self)
    }
}
impl Drop for Clipboard {
    fn drop(&mut self) {
        unsafe {
            CloseClipboard();
        }
    }
}

unsafe fn effect_format() -> u32 {
    RegisterClipboardFormatW(wide("Preferred DropEffect").as_ptr())
}

unsafe fn make_drop(paths: &[PathBuf]) -> HGLOBAL {
    let list = path_list(paths);
    let offset = size_of::<DROPFILES>();
    let handle = GlobalAlloc(GMEM_MOVEABLE | GMEM_ZEROINIT, offset + list.len() * 2);
    if handle.is_null() {
        return null_mut();
    }
    let data = GlobalLock(handle);
    if data.is_null() {
        GlobalFree(handle);
        return null_mut();
    }
    let header = data.cast::<DROPFILES>();
    (*header).pFiles = offset as u32;
    (*header).fWide = 1;
    ptr::copy_nonoverlapping(
        list.as_ptr(),
        data.cast::<u8>().add(offset).cast::<u16>(),
        list.len(),
    );
    GlobalUnlock(handle);
    handle
}

unsafe fn write_files(h: HWND, paths: &[PathBuf], cut: bool) -> bool {
    let Some(_guard) = Clipboard::open(h) else {
        return false;
    };
    let format = effect_format();
    if format == 0 {
        return false;
    }
    let files = make_drop(paths);
    if files.is_null() {
        return false;
    }
    let effect = GlobalAlloc(GMEM_MOVEABLE, 4);
    if effect.is_null() {
        GlobalFree(files);
        return false;
    }
    let data = GlobalLock(effect);
    if data.is_null() {
        GlobalFree(files);
        GlobalFree(effect);
        return false;
    }
    data.cast::<u32>().write(if cut { MOVE } else { COPY });
    GlobalUnlock(effect);
    if EmptyClipboard() == 0 || SetClipboardData(FILES, files).is_null() {
        GlobalFree(files);
        GlobalFree(effect);
        return false;
    }
    if SetClipboardData(format, effect).is_null() {
        GlobalFree(effect);
        return false;
    }
    true
}

unsafe fn read_paths(drop: HDROP) -> Vec<PathBuf> {
    let mut paths = Vec::new();
    for i in 0..DragQueryFileW(drop, u32::MAX, null_mut(), 0) {
        let len = DragQueryFileW(drop, i, null_mut(), 0);
        if len == 0 {
            continue;
        }
        let mut buf = vec![0; len as usize + 1];
        if DragQueryFileW(drop, i, buf.as_mut_ptr(), len + 1) == len {
            paths.push(PathBuf::from(OsString::from_wide(&buf[..len as usize])));
        }
    }
    paths
}

unsafe fn read_files(h: HWND) -> Option<(Vec<PathBuf>, bool, u32)> {
    let _guard = Clipboard::open(h)?;
    let files = GetClipboardData(FILES);
    if files.is_null() {
        return None;
    }
    let paths = read_paths(files);
    let effect = GetClipboardData(effect_format());
    let mut cut = false;
    if !effect.is_null() && GlobalSize(effect) >= 4 {
        let data = GlobalLock(effect);
        if !data.is_null() {
            cut = data.cast::<u32>().read() & MOVE != 0;
            GlobalUnlock(effect);
        }
    }
    Some((paths, cut, GetClipboardSequenceNumber()))
}

pub unsafe fn can_paste() -> bool {
    IsClipboardFormatAvailable(FILES) != 0
}

unsafe fn refresh() {
    storage::notify_desktop_debounced(&app(|a| a.desktop.clone()));
    for idx in 0..app(|a| a.fences.len()) {
        fence::refresh_fence(idx);
    }
    fence::repaint_all();
}

pub fn warn(h: HWND, text: &str) {
    unsafe { MessageBoxW(h, wide(text).as_ptr(), wide("RustShelf").as_ptr(), MB_ICONWARNING); }
}

pub unsafe fn delete(h: HWND, paths: &[PathBuf]) { operate(h, FO_DELETE, paths, None); }

pub unsafe fn rename(h: HWND, path: &Path, name: &str) {
    if path.file_name() == Some(name.as_ref()) { return; }
    if name.is_empty() || name.ends_with('.') || name.encode_utf16().count() > 255
        || name.chars().any(|c| c.is_control() || r#"\/:*?"<>|"#.contains(c)) {
        warn(h, "文件名无效，请检查特殊字符和长度。");
        return;
    }
    crate::history::execute(h, &[path.to_owned()], crate::operations::Op::Rename(name));
    refresh();
}

unsafe fn shell_operation(hwnd: HWND, op: u32, paths: &[PathBuf], dest: Option<&Path>) -> bool {
    if paths.is_empty()
        || paths.iter().any(|p| {
            !p.is_absolute()
                || p.file_name().is_none()
                || p.as_os_str().encode_wide().any(|c| c == 42 || c == 63)
        })
    {
        return false;
    }
    if let Some(dir) = dest {
        if !dir.is_dir()
            || paths
                .iter()
                .any(|p| dir.starts_with(p) || (op == FO_MOVE && p.parent() == Some(dir)))
        {
            return false;
        }
    }
    use crate::operations::Op;
    let operation = match (op, dest) {
        (FO_DELETE, None) => Op::Recycle,
        (FO_MOVE, Some(dir)) => Op::Move(dir),
        (FO_COPY, Some(dir)) => Op::Copy(dir),
        _ => return false,
    };
    crate::history::execute(hwnd, paths, operation)
}

unsafe fn operate(hwnd: HWND, op: u32, paths: &[PathBuf], dest: Option<&Path>) -> bool {
    if paths.is_empty() {
        return false;
    }
    if op == FO_MOVE && paths.iter().all(|p| p.parent() == dest) {
        MessageBoxW(
            hwnd,
            wide("文件已在这个目录中。映射到同一目录的收纳格会同步显示内容，可用复制创建副本。")
                .as_ptr(),
            wide("RustShelf").as_ptr(),
            MB_ICONINFORMATION,
        );
        return false;
    }
    if let Some(dir) = dest {
        if !dir.is_dir() || paths.iter().any(|p| dir.starts_with(p)) {
            MessageBoxW(
                hwnd,
                wide("目标目录不可用，或位于所选文件夹内。").as_ptr(),
                wide("RustShelf").as_ptr(),
                MB_ICONWARNING,
            );
            return false;
        }
    }
    let done = shell_operation(hwnd, op, paths, dest);
    refresh();
    done
}

pub unsafe fn transfer(h: HWND, paths: &[PathBuf], dir: &Path, cut: bool) -> bool {
    operate(h, if cut { FO_MOVE } else { FO_COPY }, paths, Some(dir))
}

pub unsafe fn paste(h: HWND, idx: usize) {
    let Some((paths, cut, seq)) = read_files(h) else {
        return;
    };
    let Some(dir) = target(idx) else { return };
    if transfer(h, &paths, &dir, cut) && cut && seq != 0 {
        if let Some(_guard) = Clipboard::open(h) {
            if GetClipboardSequenceNumber() == seq {
                EmptyClipboard();
            }
        }
    }
}

pub unsafe fn key(h: HWND, idx: usize, vk: u16, ctrl: bool, repeated: bool) -> bool {
    match vk {
        0x5A | 0x59 if ctrl => {
            if !repeated {
                crate::history::replay(h, vk == 0x59);
                refresh();
            }
        }
        VK_DELETE => {
            if !repeated {
                delete(h, &selected(idx));
            }
        }
        0x56 if ctrl => {
            if !repeated {
                paste(h, idx);
            }
        }
        0x43 | 0x58 if ctrl => {
            let paths = selected(idx);
            if !paths.is_empty() && !write_files(h, &paths, vk == 0x58) {
                MessageBoxW(
                    h,
                    wide("无法写入剪贴板，请重试。").as_ptr(),
                    wide("RustShelf").as_ptr(),
                    MB_ICONWARNING,
                );
            }
        }
        _ => return false,
    }
    true
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn shell_copy_move_and_duplicate_preserve_existing_files() {
        let base = std::env::temp_dir().join(format!("rustshelf-files-{}", std::process::id()));
        let a = base.join("A");
        let b = base.join("B");
        std::fs::create_dir(&base).unwrap();
        std::fs::create_dir(&a).unwrap();
        std::fs::create_dir(&b).unwrap();
        let src = a.join("test.txt");
        let dest = b.join("test.txt");
        std::fs::write(&src, b"sample").unwrap();
        unsafe {
            crate::ole_drop::init_ole();
            assert!(shell_operation(
                null_mut(),
                FO_COPY,
                std::slice::from_ref(&src),
                Some(&b)
            ));
            assert_eq!(std::fs::read(&dest).unwrap(), b"sample");
            assert!(shell_operation(null_mut(), FO_MOVE, &[dest], Some(&a)));
            assert_eq!(std::fs::read_dir(&b).unwrap().count(), 0);
            assert_eq!(std::fs::read_dir(&a).unwrap().count(), 2);
            assert!(shell_operation(
                null_mut(),
                FO_COPY,
                std::slice::from_ref(&src),
                Some(&a)
            ));
            assert_eq!(std::fs::read_dir(&a).unwrap().count(), 3);
            assert!(!shell_operation(
                null_mut(),
                FO_MOVE,
                std::slice::from_ref(&src),
                Some(&a)
            ));
            crate::ole_drop::shutdown_ole();
        }
        assert_eq!(std::fs::read(&src).unwrap(), b"sample");
        for entry in std::fs::read_dir(&a).unwrap() {
            std::fs::remove_file(entry.unwrap().path()).unwrap();
        }
        for dir in [a, b, base] {
            std::fs::remove_dir(dir).unwrap();
        }
    }

    #[test]
    fn unicode_file_drop_round_trip_without_touching_the_clipboard() {
        let paths = vec![
            PathBuf::from(r"C:\资料\测试.txt"),
            PathBuf::from(r"D:\My Files\🚀.docx"),
        ];
        unsafe {
            let block = make_drop(&paths);
            assert!(!block.is_null());
            assert_eq!(read_paths(block), paths);
            GlobalFree(block);
        }
    }
}
