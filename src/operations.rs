//! Capture the actual output selected by the Shell, including numbered duplicates
//! and the exact Recycle Bin item. Never infer a name by scanning the destination.
use std::{
    cell::RefCell,
    path::{Path, PathBuf},
    rc::Rc,
};
use windows::{
    core::*,
    Win32::{Foundation::HWND, System::Com::*, UI::Shell::*},
};

pub enum Op<'a> {
    Copy(&'a Path),
    Move(&'a Path),
    MoveTo(&'a Path),
    Rename(&'a str),
    Recycle,
    Restore(&'a IShellItem),
}

pub enum Output {
    Path(PathBuf),
    Recycled(IShellItem),
}

struct Report {
    source: IShellItem,
    result: RefCell<Option<Output>>,
}

#[implement(IFileOperationProgressSink)]
struct Sink(Rc<Report>);

impl Sink_Impl {
    fn save(
        &self,
        src: Ref<IShellItem>,
        hr: HRESULT,
        new: Ref<IShellItem>,
        recycled: bool,
    ) -> Result<()> {
        if hr.is_err() || matches!(hr, COPYENGINE_S_USER_IGNORED | COPYENGINE_S_MERGE) {
            return Ok(());
        }
        // Folder transfers report descendants to the same per-item sink. Only
        // the selected root belongs in the history, regardless of callback order.
        let Ok(source) = src.ok() else { return Ok(()) };
        if unsafe { self.0.source.Compare(source, SICHINT_CANONICAL.0 as u32) }.ok() != Some(0) {
            return Ok(());
        }
        let Ok(item) = new.ok() else { return Ok(()) };
        let output = if recycled {
            Output::Recycled(item.clone())
        } else {
            unsafe {
                let Ok(p) = item.GetDisplayName(SIGDN_FILESYSPATH) else {
                    return Ok(());
                };
                let path = PathBuf::from(std::ffi::OsString::from_wide(p.as_wide()));
                CoTaskMemFree(Some(p.0.cast()));
                Output::Path(path)
            }
        };
        *self.0.result.borrow_mut() = Some(output);
        Ok(())
    }
}
use std::os::windows::ffi::OsStringExt;

impl IFileOperationProgressSink_Impl for Sink_Impl {
    fn StartOperations(&self) -> Result<()> {
        Ok(())
    }
    fn FinishOperations(&self, _: HRESULT) -> Result<()> {
        Ok(())
    }
    fn PreRenameItem(&self, _: u32, _: Ref<IShellItem>, _: &PCWSTR) -> Result<()> {
        Ok(())
    }
    fn PostRenameItem(
        &self,
        _: u32,
        src: Ref<IShellItem>,
        _: &PCWSTR,
        hr: HRESULT,
        new: Ref<IShellItem>,
    ) -> Result<()> {
        self.save(src, hr, new, false)
    }
    fn PreMoveItem(
        &self,
        _: u32,
        _: Ref<IShellItem>,
        _: Ref<IShellItem>,
        _: &PCWSTR,
    ) -> Result<()> {
        Ok(())
    }
    fn PostMoveItem(
        &self,
        _: u32,
        src: Ref<IShellItem>,
        _: Ref<IShellItem>,
        _: &PCWSTR,
        hr: HRESULT,
        new: Ref<IShellItem>,
    ) -> Result<()> {
        self.save(src, hr, new, false)
    }
    fn PreCopyItem(
        &self,
        _: u32,
        _: Ref<IShellItem>,
        _: Ref<IShellItem>,
        _: &PCWSTR,
    ) -> Result<()> {
        Ok(())
    }
    fn PostCopyItem(
        &self,
        _: u32,
        src: Ref<IShellItem>,
        _: Ref<IShellItem>,
        _: &PCWSTR,
        hr: HRESULT,
        new: Ref<IShellItem>,
    ) -> Result<()> {
        self.save(src, hr, new, false)
    }
    fn PreDeleteItem(&self, _: u32, _: Ref<IShellItem>) -> Result<()> {
        Ok(())
    }
    fn PostDeleteItem(
        &self,
        _: u32,
        src: Ref<IShellItem>,
        hr: HRESULT,
        new: Ref<IShellItem>,
    ) -> Result<()> {
        self.save(src, hr, new, true)
    }
    fn PreNewItem(&self, _: u32, _: Ref<IShellItem>, _: &PCWSTR) -> Result<()> {
        Ok(())
    }
    fn PostNewItem(
        &self,
        _: u32,
        _: Ref<IShellItem>,
        _: &PCWSTR,
        _: &PCWSTR,
        _: u32,
        _: HRESULT,
        _: Ref<IShellItem>,
    ) -> Result<()> {
        Ok(())
    }
    fn UpdateProgress(&self, _: u32, _: u32) -> Result<()> {
        Ok(())
    }
    fn ResetTimer(&self) -> Result<()> {
        Ok(())
    }
    fn PauseTimer(&self) -> Result<()> {
        Ok(())
    }
    fn ResumeTimer(&self) -> Result<()> {
        Ok(())
    }
}

fn item(path: &Path) -> Result<IShellItem> {
    unsafe { SHCreateItemFromParsingName(&HSTRING::from(path), None) }
}

// Use one Shell operation for a multi-selection. Per-item callbacks also allow
// completed parts of a cancelled batch to be undone as a group.
pub fn run(
    owner: *mut std::ffi::c_void,
    paths: &[PathBuf],
    op: Op,
    replay: bool,
) -> Result<Vec<Option<Output>>> {
    unsafe {
        let fo: IFileOperation = CoCreateInstance(&FileOperation, None, CLSCTX_ALL)?;
        fo.SetOwnerWindow(HWND(owner))?;
        let mut flags = FOF_ALLOWUNDO | FOF_WANTNUKEWARNING | FOFX_RECYCLEONDELETE;
        if matches!(op, Op::Copy(_) | Op::Move(_)) {
            flags |= FOF_RENAMEONCOLLISION;
        }
        if (replay || cfg!(test)) && matches!(op, Op::Recycle) {
            flags |= FOF_NOCONFIRMATION;
        }
        fo.SetOperationFlags(flags)?;
        let mut reports = Vec::new();
        for path in paths {
            let source = match op {
                Op::Restore(bin) => bin.clone(),
                _ => item(path)?,
            };
            let report = Rc::new(Report {
                source,
                result: RefCell::new(None),
            });
            let sink: IFileOperationProgressSink = Sink(report.clone()).into();
            match op {
                Op::Copy(dir) => fo.CopyItem(&report.source, &item(dir)?, PCWSTR::null(), &sink)?,
                Op::Move(dir) => fo.MoveItem(&report.source, &item(dir)?, PCWSTR::null(), &sink)?,
                Op::Rename(name) => fo.RenameItem(&report.source, &HSTRING::from(name), &sink)?,
                Op::Recycle => fo.DeleteItem(&report.source, &sink)?,
                Op::MoveTo(to) => {
                    let dir = item(to.parent().ok_or_else(Error::empty)?)?;
                    let name = HSTRING::from(to.file_name().ok_or_else(Error::empty)?);
                    fo.MoveItem(&report.source, &dir, &name, &sink)?;
                }
                Op::Restore(bin) => {
                    let dir = item(path.parent().ok_or_else(Error::empty)?)?;
                    let name = HSTRING::from(path.file_name().ok_or_else(Error::empty)?);
                    fo.MoveItem(bin, &dir, &name, &sink)?;
                }
            }
            reports.push(report);
        }
        let result = fo.PerformOperations();
        let results: Vec<_> = reports.into_iter().map(|r| r.result.take()).collect();
        if results.iter().all(Option::is_none) {
            result?;
        }
        Ok(results)
    }
}
