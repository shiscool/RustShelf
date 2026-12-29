//! Session-local, grouped undo and redo. A batch always stores the inverse of
//! what actually happened, even if the user cancelled partway through.
use crate::operations::{self, Op, Output};
use std::{
    cell::{Cell, RefCell},
    fs,
    os::windows::fs::MetadataExt,
    path::{Path, PathBuf},
};
use windows::Win32::UI::Shell::IShellItem;
use windows_sys::Win32::Foundation::HWND;
const LIMIT: usize = 64;

#[derive(PartialEq)]
struct Stamp(Vec<(PathBuf, u64, u64, u64)>);

fn stamp(root: &Path) -> Option<Stamp> {
    let mut pending = vec![root.to_owned()];
    let mut entries = vec![];
    while let Some(path) = pending.pop() {
        let m = fs::symlink_metadata(&path).ok()?;
        // Never traverse junctions or download cloud file contents.
        if m.is_dir() && m.file_attributes() & 0x400 == 0 {
            for child in fs::read_dir(&path).ok()? {
                pending.push(child.ok()?.path());
            }
        }
        entries.push((path, m.creation_time(), m.last_write_time(), m.len()));
    }
    entries.sort_unstable();
    Some(Stamp(entries))
}

enum Step {
    Move(PathBuf, PathBuf, Stamp),
    Recycle(PathBuf, Stamp),
    Restore(PathBuf, IShellItem),
}

fn vacant(path: &Path) -> bool {
    path.parent().is_some_and(Path::is_dir)
        && fs::symlink_metadata(path).is_err_and(|e| e.kind() == std::io::ErrorKind::NotFound)
}

impl Step {
    fn run(&self, h: HWND) -> Option<Self> {
        let (src, operation) = match self {
            Self::Move(src, to, old) if vacant(to) && stamp(src).as_ref() == Some(old) => {
                (src, Op::MoveTo(to))
            }
            Self::Recycle(src, old) if stamp(src).as_ref() == Some(old) => (src, Op::Recycle),
            Self::Restore(to, bin) if vacant(to) => (to, Op::Restore(bin)),
            _ => return None,
        };
        let out = operations::run(h, std::slice::from_ref(src), operation, true)
            .ok()?
            .pop()??;
        match (self, out) {
            (Self::Move(..), Output::Path(p)) => {
                Some(Self::Move(p.clone(), src.clone(), stamp(&p)?))
            }
            (Self::Recycle(..), Output::Recycled(item)) => Some(Self::Restore(src.clone(), item)),
            (Self::Restore(..), Output::Path(p)) => Some(Self::Recycle(p.clone(), stamp(&p)?)),
            _ => None,
        }
    }
}

type Stack = Vec<Vec<Step>>;
thread_local! {
    static STACKS: RefCell<[Stack; 2]> = const { RefCell::new([vec![], vec![]]) };
    static BUSY: Cell<bool> = const { Cell::new(false) };
}

pub fn clear() {
    STACKS.with_borrow_mut(|s| {
        s[0].clear();
        s[1].clear();
    });
}

struct Guard;
impl Guard {
    fn enter() -> Option<Self> {
        (!BUSY.replace(true)).then(|| Self)
    }
}
impl Drop for Guard {
    fn drop(&mut self) {
        BUSY.set(false);
    }
}

pub fn execute(h: HWND, paths: &[PathBuf], op: Op) -> bool {
    let Some(_guard) = Guard::enter() else {
        return false;
    };
    let copy = matches!(op, Op::Copy(_));
    let result = match operations::run(h, paths, op, false) {
        Ok(v) => v,
        Err(e) => {
            if !cfg!(test) {
                crate::files::warn(h, &e.message());
            }
            return false;
        }
    };
    let completed = result.iter().filter(|r| r.is_some()).count();
    let mut batch = vec![];
    for (src, output) in paths.iter().zip(result) {
        match output {
            Some(Output::Recycled(item)) => batch.push(Step::Restore(src.clone(), item)),
            Some(Output::Path(p)) => {
                if let Some(state) = stamp(&p) {
                    if copy {
                        batch.push(Step::Recycle(p, state));
                    } else {
                        batch.push(Step::Move(p, src.clone(), state));
                    }
                }
            }
            None => {}
        }
    }
    let done = completed == paths.len();
    // A completed operation without a reliable snapshot must never let the
    // next Ctrl+Z fall through to an unrelated older operation.
    if batch.len() != completed {
        clear();
        if !cfg!(test) {
            crate::files::warn(h, "有项目无法记录完整状态，无法撤销这些项目。");
        }
    }
    if !batch.is_empty() {
        STACKS.with_borrow_mut(|s| {
            s[1].clear();
            if s[0].len() == LIMIT {
                s[0].remove(0);
            }
            s[0].push(batch);
        });
    } else if paths.iter().any(|p| !p.exists()) {
        clear();
    }
    done
}

pub fn replay(h: HWND, redo: bool) -> bool {
    let Some(_guard) = Guard::enter() else {
        return false;
    };
    let side = usize::from(redo);
    let Some(mut batch) = STACKS.with_borrow_mut(|s| s[side].pop()) else {
        return false;
    };
    let mut next = vec![];
    let mut failed = vec![];
    while let Some(step) = batch.pop() {
        if let Some(inverse) = step.run(h) {
            next.push(inverse);
        } else {
            failed.push(step);
        }
    }
    let ok = failed.is_empty();
    STACKS.with_borrow_mut(|s| {
        if !ok {
            failed.reverse();
            s[side].push(failed);
        }
        if !next.is_empty() {
            s[1 - side].push(next);
        }
    });
    if !ok && !cfg!(test) {
        crate::files::warn(
            h,
            "有文件已更改、原位置被占用或回收站项目不可用。未完成的操作可以重试。",
        );
    }
    ok
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::ptr::null_mut;

    struct Session(PathBuf);
    impl Session {
        fn start() -> Self {
            unsafe {
                crate::ole_drop::init_ole();
            }
            let dir = std::env::temp_dir()
                .join(format!("rustshelf-undo-{}", crate::storage::new_sheet_id()));
            fs::create_dir(&dir).unwrap();
            Self(dir)
        }
    }
    impl Drop for Session {
        fn drop(&mut self) {
            unsafe {
                crate::ole_drop::shutdown_ole();
            }
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    #[test]
    fn copied_folder_is_restorable_and_protects_later_edits() {
        let dir = Session::start();
        let dest = dir.0.join("dest");
        let folder = dir.0.join("project");
        fs::create_dir(&dest).unwrap();
        fs::create_dir(&folder).unwrap();
        fs::write(folder.join("nested.txt"), b"nested").unwrap();
        let h = null_mut();
        assert!(execute(h, &[folder], Op::Copy(&dest)));
        assert!(replay(h, false));
        let out = dest.join("project");
        assert!(!out.exists());
        assert!(replay(h, true));
        assert_eq!(fs::read(out.join("nested.txt")).unwrap(), b"nested");
        fs::write(out.join("added.txt"), b"later").unwrap();
        assert!(!replay(h, false));
        assert!(out.join("added.txt").exists());
    }

    #[test]
    fn delete_restore_repeat() {
        let dir = Session::start();
        let path = dir.0.join("可恢复.txt");
        fs::write(&path, b"sample").unwrap();
        let h = null_mut();
        assert!(execute(h, std::slice::from_ref(&path), Op::Recycle));
        assert!(!path.exists());
        for redo in [false, true, false] {
            assert!(replay(h, redo));
            assert_eq!(path.exists(), !redo);
        }
        assert_eq!(fs::read(path).unwrap(), b"sample");
    }

    #[test]
    fn multi_copy_undo_redo_respects_existing_and_edited_files() {
        let dir = Session::start();
        let dest = dir.0.join("dest");
        fs::create_dir(&dest).unwrap();
        let a = dir.0.join("a.txt");
        let b = dir.0.join("b.txt");
        fs::write(&a, "one").unwrap();
        fs::write(&b, "two").unwrap();
        fs::write(dest.join("a.txt"), "prior").unwrap();
        let h = null_mut();
        assert!(execute(h, &[a.clone(), b.clone()], Op::Copy(&dest)));
        assert_eq!(fs::read_dir(&dest).unwrap().count(), 3);
        assert!(replay(h, false));
        assert_eq!(fs::read_dir(&dest).unwrap().count(), 1);
        assert!(replay(h, true));
        assert_eq!(fs::read_dir(&dest).unwrap().count(), 3);
        fs::write(dest.join("b.txt"), "edited").unwrap();
        assert!(!replay(h, false));
        assert_eq!(fs::read(dest.join("b.txt")).unwrap(), b"edited");
        assert_eq!(fs::read(dest.join("a.txt")).unwrap(), b"prior");
        assert_eq!(fs::read(a).unwrap(), b"one");
        assert_eq!(fs::read(b).unwrap(), b"two");
        assert!(replay(h, true));
    }

    #[test]
    fn move_rejects_occupied_original_and_new_work_clears_redo() {
        let dir = Session::start();
        let dest = dir.0.join("dest");
        fs::create_dir(&dest).unwrap();
        let p = dir.0.join("one.txt");
        fs::write(&p, "first").unwrap();
        let h = null_mut();
        assert!(execute(h, std::slice::from_ref(&p), Op::Move(&dest)));
        fs::write(&p, "later").unwrap();
        assert!(!replay(h, false));
        assert_eq!(fs::read(&p).unwrap(), b"later");
        fs::remove_file(&p).unwrap();
        assert!(replay(h, false));
        assert_eq!(fs::read(&p).unwrap(), b"first");
        assert!(replay(h, true));
        assert!(replay(h, false));
        assert!(execute(h, std::slice::from_ref(&p), Op::Rename("改名.txt")));
        assert!(!replay(h, true));
        assert!(replay(h, false));
        assert_eq!(fs::read(p).unwrap(), b"first");
    }
}
