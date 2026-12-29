use crate::{
    app, desktop_host, dpi_for_rect, menu,
    model::*,
    ole_drop, paint, save_all, shell_menu, storage,
    surface::{lower_fence, rgb, wide},
    FRAME_CLASS,
};
use std::{
    cell::RefCell,
    path::PathBuf,
    ptr::{null, null_mut},
};
use windows_sys::Win32::{
    Foundation::*,
    Graphics::Gdi::*,
    System::{
        Com::{CoCreateInstance, CoTaskMemFree, CLSCTX_INPROC_SERVER},
        LibraryLoader::GetModuleHandleW,
    },
    UI::{
        Input::KeyboardAndMouse::*,
        Shell::{
            DefSubclassProc, DragFinish, DragQueryFileW, SHBrowseForFolderW,
            SHGetPathFromIDListW, SetWindowSubclass, ShellExecuteW, BIF_NEWDIALOGSTYLE,
            BIF_RETURNONLYFSDIRS, BROWSEINFOW, HDROP,
        },
        WindowsAndMessaging::*,
    },
};

const WM_RENAME_COMMIT: u32 = WM_APP + 21;
const WM_REFRESH_NOW: u32 = WM_APP + 22;

#[derive(Clone, Copy)]
struct MoveDrag {
    fence_idx: usize,
    start_screen: POINT,
    orig_rect: RECT,
}

#[derive(Clone, Copy)]
struct ItemDrag {
    fence_idx: usize,
    start_screen: POINT,
    dragging: bool,
    clicked_item: usize,
    collapse_on_up: bool,
    tab_target: Option<(usize, usize)>,
}

#[derive(Clone, Copy)]
struct Marquee {
    fence_idx: usize,
    start: POINT,
    current: POINT,
}

#[derive(Default)]
struct RenameBox {
    file: Option<PathBuf>,
    edit: usize,
    fence_hwnd: usize,
    fence_idx: usize,
    sheet_idx: usize,
    font: usize,
    brush: usize,
}

thread_local! {
    static MOVE_DRAG: RefCell<Option<MoveDrag>> = const { RefCell::new(None) };
    static ITEM_DRAG: RefCell<Option<ItemDrag>> = const { RefCell::new(None) };
    static MARQUEE: RefCell<Option<Marquee>> = const { RefCell::new(None) };
    static RENAME: RefCell<RenameBox> = RefCell::new(RenameBox::default());
    static DROP_HOVER_HWND: RefCell<usize> = const { RefCell::new(0) };
}

pub unsafe fn register_class() {
    let cls = wide(FRAME_CLASS);
    let wc = WNDCLASSEXW {
        cbSize: std::mem::size_of::<WNDCLASSEXW>() as u32,
        style: CS_DBLCLKS,
        lpfnWndProc: Some(fence_proc),
        cbClsExtra: 0,
        cbWndExtra: 0,
        hInstance: GetModuleHandleW(null()),
        hIcon: null_mut(),
        hCursor: LoadCursorW(null_mut(), IDC_ARROW),
        hbrBackground: null_mut(),
        lpszMenuName: null(),
        lpszClassName: cls.as_ptr(),
        hIconSm: null_mut(),
    };
    RegisterClassExW(&wc);
}

fn find_fence_index(hwnd: HWND) -> Option<usize> {
    let target = hwnd as usize;
    app(|a| a.fences.iter().position(|f| f.hwnd == target))
}

pub unsafe fn refresh_sheet(fence_idx: usize, sheet_idx: usize) {
    let (dir, sort, ascending, hwnd) = app(|a| {
        let Some(f) = a.fences.get(fence_idx) else {
            return (PathBuf::new(), SortBy::Name, true, 0);
        };
        let Some(s) = f.sheets.get(sheet_idx) else {
            return (PathBuf::new(), SortBy::Name, true, 0);
        };
        let dir = s
            .folder
            .clone()
            .unwrap_or_else(|| storage::sheet_dir(&a.storage_root, &s.id));
        (dir, s.sort, s.ascending, f.hwnd)
    });
    if dir.as_os_str().is_empty() {
        return;
    }
    let entries = storage::list_entries(&dir, sort, ascending);
    let changed = app(|a| {
        let Some(f) = a.fences.get_mut(fence_idx) else {
            return false;
        };
        let Some(s) = f.sheets.get_mut(sheet_idx) else {
            return false;
        };
        if s.entries == entries {
            false
        } else {
            s.entries = entries;
            s.scroll = s.scroll.clamp(0, max_scroll(s, f.w, f.h, f.dpi));
            if f.active == sheet_idx {
                f.sel.clear();
            }
            true
        }
    });
    if changed && hwnd != 0 {
        repaint(hwnd as HWND);
    }
}

pub unsafe fn refresh_fence(fence_idx: usize) {
    let active = app(|a| a.fences.get(fence_idx).map(|f| f.active));
    if let Some(s) = active {
        refresh_sheet(fence_idx, s);
    }
}

pub unsafe fn repaint(hwnd: HWND) {
    let Some(idx) = find_fence_index(hwnd) else {
        return;
    };
    let (fence, prefs) = app(|a| (a.fences[idx].clone(), a.prefs));
    let marquee = MARQUEE.with(|m| {
        m.borrow()
            .filter(|q| q.fence_idx == idx)
            .map(|q| (q.start, q.current))
    });
    let drop_hl = DROP_HOVER_HWND.with(|h| *h.borrow() == hwnd as usize);
    let tab_drop_target = ITEM_DRAG.with(|d| {
        d.borrow()
            .filter(|d| d.dragging)
            .and_then(|d| d.tab_target)
            .filter(|&(f, _)| f == idx)
            .map(|(_, s)| s)
    });
    paint::paint_fence(hwnd, &fence, prefs, marquee, drop_hl, tab_drop_target);
}

unsafe fn item_tab_target(src_idx: usize, screen: POINT) -> Option<(usize, usize)> {
    let (other, target) = fence_at_screen_point(screen)?;
    let hit = WindowFromPoint(screen);
    let root = GetAncestor(hit, GA_ROOT);
    if root.is_null() || root != target {
        return None;
    }
    let mut cp = screen;
    ScreenToClient(target, &mut cp);
    app(|a| {
        let f = a.fences.get(other)?;
        let dpi = f.dpi;
        let title_h = px(TITLE_H_DIP, dpi);
        if cp.y < 0 || cp.y >= title_h {
            return None;
        }
        let gap = px(TAB_GAP_DIP, dpi);
        let mut x = px(TITLE_INSET_DIP, dpi);
        for (k, sh) in f.sheets.iter().enumerate() {
            let tw = tab_width(&sh.title, dpi);
            if cp.x >= x && cp.x < x + tw {
                return (other != src_idx || k != f.active).then_some((other, k));
            }
            x += tw + gap;
        }
        None
    })
}

pub unsafe fn repaint_all() {
    let hwnds: Vec<usize> = app(|a| {
        a.fences
            .iter()
            .filter(|f| f.hwnd != 0)
            .map(|f| f.hwnd)
            .collect()
    });
    for h in hwnds {
        lower_fence(h as HWND);
        repaint(h as HWND);
    }
}

pub unsafe fn show_fence(fence_idx: usize) {
    let host = app(|a| a.host as HWND);
    let owner = if !host.is_null() && IsWindow(host) != 0 {
        host
    } else {
        let h = desktop_host();
        app(|a| a.host = h as usize);
        h
    };
    let (x, y, w, h, hidden) = app(|a| {
        let f = &mut a.fences[fence_idx];
        let dpi = dpi_for_rect(RECT {
            left: f.x,
            top: f.y,
            right: f.x + f.w,
            bottom: f.y + f.h,
        });
        f.dpi = dpi;
        f.w = f.w.max(min_fence_width(&f.sheets, dpi));
        (f.x, f.y, f.w, f.h, a.hidden)
    });

    // Owned WS_POPUP | WS_EX_LAYERED: works cleanly on both WinRust (rs-desktop) and Windows Explorer!
    let hwnd = CreateWindowExW(
        WS_EX_LAYERED | WS_EX_TOOLWINDOW,
        wide(FRAME_CLASS).as_ptr(),
        wide("桌面收纳格").as_ptr(),
        WS_POPUP | WS_CLIPSIBLINGS | WS_CLIPCHILDREN,
        x,
        y,
        w,
        h,
        owner,
        null_mut(),
        GetModuleHandleW(null()),
        null(),
    );
    if hwnd.is_null() {
        return;
    }
    app(|a| a.fences[fence_idx].hwnd = hwnd as usize);
    ole_drop::register(hwnd);
    SetTimer(hwnd, 1, 3000, None);
    refresh_fence(fence_idx);
    repaint(hwnd);
    if !hidden {
        ShowWindow(hwnd, SW_SHOWNOACTIVATE);
        lower_fence(hwnd);
    }
}

pub unsafe fn create_new_fence(at: Option<POINT>) {
    let (idx, storage_root) = app(|a| {
        let count = a.fences.len() + 1;
        let pt = at.unwrap_or_else(|| {
            let offset = ((count - 1) % 6) as i32 * 36;
            POINT {
                x: 160 + offset,
                y: 120 + offset,
            }
        });
        let dpi = dpi_for_rect(RECT {
            left: pt.x,
            top: pt.y,
            right: pt.x + 340,
            bottom: pt.y + 280,
        });
        let w = px(340, dpi);
        let h = px(280, dpi);
        let sid = storage::new_sheet_id();
        let sheet = Sheet::new(sid.clone(), default_sheet_title(count));
        a.fences.push(Fence {
            sheets: vec![sheet],
            active: 0,
            x: pt.x,
            y: pt.y,
            w,
            h,
            dpi,
            locked: false,
            hwnd: 0,
            sel: Selection::default(),
        });
        (a.fences.len() - 1, a.storage_root.clone())
    });
    if let Some(sid) = app(|a| a.fences.get(idx).and_then(|f| f.sheets.first()).map(|s| s.id.clone())) {
        let _ = storage::ensure_sheet_dir(&storage_root, &sid);
    }
    show_fence(idx);
    save_all();
}

unsafe fn fit_min_width(hwnd: HWND, idx: usize) {
    let grown = app(|a| {
        let f = a.fences.get_mut(idx)?;
        let min_w = min_fence_width(&f.sheets, f.dpi);
        if f.w >= min_w {
            return None;
        }
        f.w = min_w;
        Some((f.w, f.h))
    });
    if let Some((w, h)) = grown {
        SetWindowPos(
            hwnd,
            null_mut(),
            0,
            0,
            w,
            h,
            SWP_NOMOVE | SWP_NOZORDER | SWP_NOACTIVATE,
        );
    }
}

unsafe fn open_path(hwnd: HWND, path: &PathBuf) {
    let verb = wide("open");
    let wp = wide(&path.to_string_lossy());
    ShellExecuteW(hwnd, verb.as_ptr(), wp.as_ptr(), null(), null(), SW_SHOWNORMAL);
}

/// Opens the modern Windows 10/11 folder picker (IFileOpenDialog + FOS_PICKFOLDERS)
/// with `hwndOwner = null` so it stays in the foreground instead of inheriting the fence's
/// bottom-most desktop Z-order. Falls back to SHBrowseForFolderW if needed.
unsafe fn pick_folder() -> Option<PathBuf> {
    use std::ffi::c_void;
    use windows_sys::core::GUID;

    const CLSID_FILE_OPEN_DIALOG: GUID =
        GUID::from_u128(0xdc1c5a9c_e88a_4dde_a5a1_60f82a20aef7);
    const IID_IFILE_OPEN_DIALOG: GUID =
        GUID::from_u128(0xd57c7288_d4ad_4768_be02_9d969532d960);
    const FOS_PICKFOLDERS: u32 = 0x0000_0020;
    const FOS_FORCEFILESYSTEM: u32 = 0x0000_0040;
    const SIGDN_FILESYSPATH: u32 = 0x8005_8000;

    unsafe fn vslot(obj: *mut c_void, idx: usize) -> *const c_void {
        *(*(obj as *const *const *const c_void)).add(idx)
    }

    let mut dlg: *mut c_void = null_mut();
    if CoCreateInstance(
        &CLSID_FILE_OPEN_DIALOG,
        null_mut(),
        CLSCTX_INPROC_SERVER,
        &IID_IFILE_OPEN_DIALOG,
        &mut dlg,
    ) >= 0
        && !dlg.is_null()
    {
        let get_opts: unsafe extern "system" fn(*mut c_void, *mut u32) -> i32 =
            std::mem::transmute(vslot(dlg, 10));
        let set_opts: unsafe extern "system" fn(*mut c_void, u32) -> i32 =
            std::mem::transmute(vslot(dlg, 9));
        let set_title: unsafe extern "system" fn(*mut c_void, *const u16) -> i32 =
            std::mem::transmute(vslot(dlg, 17));
        let show: unsafe extern "system" fn(*mut c_void, HWND) -> i32 =
            std::mem::transmute(vslot(dlg, 3));
        let get_res: unsafe extern "system" fn(*mut c_void, *mut *mut c_void) -> i32 =
            std::mem::transmute(vslot(dlg, 20));
        let release: unsafe extern "system" fn(*mut c_void) -> u32 =
            std::mem::transmute(vslot(dlg, 2));

        let mut opts = 0u32;
        if get_opts(dlg, &mut opts) >= 0 {
            set_opts(dlg, opts | FOS_PICKFOLDERS | FOS_FORCEFILESYSTEM);
        }
        let title = wide("选择要映射的文件夹");
        set_title(dlg, title.as_ptr());

        let mut picked = None;
        if show(dlg, null_mut()) >= 0 {
            let mut item: *mut c_void = null_mut();
            if get_res(dlg, &mut item) >= 0 && !item.is_null() {
                let get_name: unsafe extern "system" fn(*mut c_void, u32, *mut *mut u16) -> i32 =
                    std::mem::transmute(vslot(item, 5));
                let item_rel: unsafe extern "system" fn(*mut c_void) -> u32 =
                    std::mem::transmute(vslot(item, 2));
                let mut psz: *mut u16 = null_mut();
                if get_name(item, SIGDN_FILESYSPATH, &mut psz) >= 0 && !psz.is_null() {
                    let mut len = 0usize;
                    while *psz.add(len) != 0 {
                        len += 1;
                    }
                    let s = String::from_utf16_lossy(std::slice::from_raw_parts(psz, len));
                    CoTaskMemFree(psz as _);
                    if !s.is_empty() {
                        picked = Some(PathBuf::from(s));
                    }
                }
                item_rel(item);
            }
        }
        release(dlg);
        return picked;
    }

    // Fallback to SHBrowseForFolderW with null owner
    let title = wide("选择要映射的文件夹");
    let mut display = [0u16; 260];
    let bi = BROWSEINFOW {
        hwndOwner: null_mut(),
        pidlRoot: null_mut(),
        pszDisplayName: display.as_mut_ptr(),
        lpszTitle: title.as_ptr(),
        ulFlags: BIF_RETURNONLYFSDIRS | BIF_NEWDIALOGSTYLE,
        lpfn: None,
        lParam: 0,
        iImage: 0,
    };
    let pidl = SHBrowseForFolderW(&bi);
    if pidl.is_null() {
        return None;
    }
    let mut buf = [0u16; 260];
    let ok = SHGetPathFromIDListW(pidl, buf.as_mut_ptr());
    CoTaskMemFree(pidl as _);
    if ok == 0 {
        return None;
    }
    let len = buf.iter().position(|&c| c == 0).unwrap_or(buf.len());
    Some(PathBuf::from(String::from_utf16_lossy(&buf[..len])))
}

unsafe fn map_active_sheet_to_folder(hwnd: HWND, idx: usize) {
    let Some(folder) = pick_folder() else {
        return;
    };
    // If the active sheet was previously a storage sheet with files, safely move them back to Desktop first!
    let prev_storage = app(|a| {
        let f = a.fences.get(idx)?;
        let s = f.sheets.get(f.active)?;
        if s.folder.is_none() {
            Some((a.storage_root.clone(), s.id.clone(), a.desktop.clone()))
        } else {
            None
        }
    });
    if let Some((root, sid, desktop)) = prev_storage {
        storage::release_all_to_desktop(&root, &sid, &desktop);
    }
    let title = folder
        .file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .filter(|s| !s.is_empty());
    app(|a| {
        if let Some(f) = a.fences.get_mut(idx) {
            if let Some(s) = f.sheets.get_mut(f.active) {
                s.folder = Some(folder);
                if let Some(t) = title {
                    s.title = t;
                }
                s.scroll = 0;
            }
            f.sel.clear();
        }
    });
    fit_min_width(hwnd, idx);
    refresh_fence(idx);
    repaint(hwnd);
    save_all();
}

unsafe fn unmap_active_sheet(hwnd: HWND, idx: usize) {
    let info = app(|a| {
        let f = a.fences.get_mut(idx)?;
        let pos = f.active + 1;
        let s = f.sheets.get_mut(f.active)?;
        if s.folder.take().is_none() {
            return None;
        }
        s.title = default_sheet_title(pos);
        s.entries.clear();
        s.scroll = 0;
        let sid = s.id.clone();
        f.sel.clear();
        Some((a.storage_root.clone(), sid))
    });
    if let Some((root, sid)) = info {
        let _ = storage::ensure_sheet_dir(&root, &sid);
        fit_min_width(hwnd, idx);
        refresh_fence(idx);
        repaint(hwnd);
        save_all();
    }
}

unsafe fn dissolve_fence(hwnd: HWND, idx: usize) {
    close_rename_box(false);
    let (storage_root, desktop, storage_sheet_ids) = app(|a| {
        let ids = a
            .fences
            .get(idx)
            .map(|f| {
                f.sheets
                    .iter()
                    .filter(|s| s.folder.is_none())
                    .map(|s| s.id.clone())
                    .collect::<Vec<_>>()
            })
            .unwrap_or_default();
        (a.storage_root.clone(), a.desktop.clone(), ids)
    });
    for sid in storage_sheet_ids {
        storage::release_all_to_desktop(&storage_root, &sid, &desktop);
    }
    app(|a| {
        if idx < a.fences.len() {
            a.fences.remove(idx);
        }
    });
    DestroyWindow(hwnd);
    save_all();
}

unsafe fn delete_active_sheet(hwnd: HWND, idx: usize) {
    close_rename_box(false);
    let info = app(|a| {
        let f = a.fences.get(idx)?;
        if f.sheets.len() <= 1 {
            return None;
        }
        let s = f.sheets.get(f.active)?;
        let sid = s.folder.is_none().then(|| s.id.clone());
        Some((a.storage_root.clone(), a.desktop.clone(), sid))
    });
    let Some((storage_root, desktop, sid)) = info else {
        return;
    };
    if let Some(sid) = sid {
        storage::release_all_to_desktop(&storage_root, &sid, &desktop);
    }
    app(|a| {
        if let Some(f) = a.fences.get_mut(idx) {
            if f.sheets.len() > 1 {
                f.sheets.remove(f.active);
                f.active = f.active.saturating_sub(1);
                f.sel.clear();
            }
        }
    });
    refresh_fence(idx);
    repaint(hwnd);
    save_all();
}

unsafe fn add_new_sheet(hwnd: HWND, idx: usize) {
    close_rename_box(true);
    let created = app(|a| {
        let f = a.fences.get_mut(idx)?;
        if f.sheets.len() >= MAX_SHEETS {
            return None;
        }
        let n = f.sheets.len() + 1;
        let sid = storage::new_sheet_id();
        f.sheets.push(Sheet::new(sid.clone(), default_sheet_title(n)));
        f.active = f.sheets.len() - 1;
        f.sel.clear();
        Some((a.storage_root.clone(), sid))
    });
    if let Some((root, sid)) = created {
        let _ = storage::ensure_sheet_dir(&root, &sid);
        fit_min_width(hwnd, idx);
        repaint(hwnd);
        save_all();
    }
}

pub unsafe fn on_ole_drag_over(hwnd: HWND, screen_pt: POINT) {
    let Some(idx) = find_fence_index(hwnd) else {
        return;
    };
    let mut need_repaint = DROP_HOVER_HWND.with(|h| {
        let mut b = h.borrow_mut();
        if *b != hwnd as usize {
            *b = hwnd as usize;
            true
        } else {
            false
        }
    });

    // If dragging over a different sheet tab in the title bar, switch to it automatically!
    let mut cp = screen_pt;
    ScreenToClient(hwnd, &mut cp);
    let switched = app(|a| {
        let f = a.fences.get_mut(idx)?;
        let title_h = px(TITLE_H_DIP, f.dpi);
        if cp.y < 0 || cp.y >= title_h {
            return None;
        }
        let gap = px(TAB_GAP_DIP, f.dpi);
        let mut x = px(TITLE_INSET_DIP, f.dpi);
        for (k, sh) in f.sheets.iter().enumerate() {
            let tw = tab_width(&sh.title, f.dpi);
            if cp.x >= x && cp.x < x + tw {
                if f.active != k {
                    f.active = k;
                    f.sel.clear();
                    return Some(k);
                }
                break;
            }
            x += tw + gap;
        }
        None
    });
    if switched.is_some() {
        refresh_fence(idx);
        need_repaint = true;
    }
    if need_repaint {
        repaint(hwnd);
    }
}

pub unsafe fn on_ole_drag_leave(hwnd: HWND) {
    let was = DROP_HOVER_HWND.with(|h| {
        let mut b = h.borrow_mut();
        if *b == hwnd as usize {
            *b = 0;
            true
        } else {
            false
        }
    });
    if was {
        repaint(hwnd);
    }
}

pub unsafe fn on_ole_drop(hwnd: HWND, screen_pt: POINT, paths: Vec<PathBuf>, copy_mode: bool) -> bool {
    on_ole_drag_leave(hwnd);
    let Some(idx) = find_fence_index(hwnd) else {
        return false;
    };
    if paths.is_empty() {
        return false;
    }

    // Check if dropped directly onto a folder icon inside the active sheet
    let mut cp = screen_pt;
    ScreenToClient(hwnd, &mut cp);
    let mut rc: RECT = std::mem::zeroed();
    GetClientRect(hwnd, &mut rc);
    let subfolder_target = app(|a| {
        let f = a.fences.get(idx)?;
        let sh = f.sheets.get(f.active)?;
        let k = item_at(cp, sh, rc.right - rc.left, f.dpi)?;
        let entry = sh.entries.get(k)?;
        entry.dir.then(|| entry.path.clone())
    });

    if let Some(dir) = subfolder_target.or_else(|| crate::files::target(idx)) {
        return crate::files::transfer(hwnd, &paths, &dir, !copy_mode);
    }
    false
}

unsafe fn handle_drop_files(hwnd: HWND, idx: usize, hdrop: HDROP) {
    let count = DragQueryFileW(hdrop, u32::MAX, null_mut(), 0);
    let mut paths = Vec::new();
    for i in 0..count {
        let len = DragQueryFileW(hdrop, i, null_mut(), 0);
        if len == 0 {
            continue;
        }
        let mut buf = vec![0u16; len as usize + 1];
        DragQueryFileW(hdrop, i, buf.as_mut_ptr(), len + 1);
        paths.push(PathBuf::from(String::from_utf16_lossy(&buf[..len as usize])));
    }
    DragFinish(hdrop);
    if paths.is_empty() {
        return;
    }

    if let Some(dir) = crate::files::target(idx) {
        crate::files::transfer(hwnd, &paths, &dir, GetKeyState(VK_CONTROL as i32) >= 0);
    }
}

unsafe fn fence_at_screen_point(pt: POINT) -> Option<(usize, HWND)> {
    app(|a| {
        for (i, f) in a.fences.iter().enumerate() {
            if f.hwnd == 0 {
                continue;
            }
            let mut rc: RECT = std::mem::zeroed();
            if GetWindowRect(f.hwnd as HWND, &mut rc) != 0
                && pt.x >= rc.left
                && pt.x < rc.right
                && pt.y >= rc.top
                && pt.y < rc.bottom
            {
                return Some((i, f.hwnd as HWND));
            }
        }
        None
    })
}

unsafe fn snap_rect(idx: usize, mut r: RECT, dpi: u32) -> RECT {
    let mut xs = Vec::new();
    let mut ys = Vec::new();
    app(|a| {
        for (i, f) in a.fences.iter().enumerate() {
            if i == idx || f.hwnd == 0 {
                continue;
            }
            xs.extend([f.x, f.x + f.w]);
            ys.extend([f.y, f.y + f.h]);
        }
    });
    let mon = MonitorFromRect(&r, MONITOR_DEFAULTTONEAREST);
    let mut mi: MONITORINFO = std::mem::zeroed();
    mi.cbSize = std::mem::size_of::<MONITORINFO>() as u32;
    if GetMonitorInfoW(mon, &mut mi) != 0 {
        xs.extend([mi.rcWork.left, mi.rcWork.right]);
        ys.extend([mi.rcWork.top, mi.rcWork.bottom]);
    }
    let threshold = px(10, dpi);
    let nearest = |a: i32, b: i32, targets: &[i32]| -> i32 {
        let mut best = threshold + 1;
        let mut delta = 0;
        for &t in targets {
            for v in [a, b] {
                let diff = t - v;
                if diff.abs() < best {
                    best = diff.abs();
                    delta = diff;
                }
            }
        }
        if best <= threshold {
            delta
        } else {
            0
        }
    };
    let sx = nearest(r.left, r.right, &xs);
    let sy = nearest(r.top, r.bottom, &ys);
    r.left += sx;
    r.right += sx;
    r.top += sy;
    r.bottom += sy;
    r
}

/// Snaps the actively dragged edge(s) during WM_SIZING to sibling fences and monitor work-area edges.
unsafe fn snap_sizing(idx: usize, edge: usize, r: &mut RECT, dpi: u32, min_w: i32, min_h: i32) {
    let mut xs = Vec::new();
    let mut ys = Vec::new();
    app(|a| {
        for (i, f) in a.fences.iter().enumerate() {
            if i == idx || f.hwnd == 0 {
                continue;
            }
            xs.extend([f.x, f.x + f.w]);
            ys.extend([f.y, f.y + f.h]);
        }
    });
    let mon = MonitorFromRect(r, MONITOR_DEFAULTTONEAREST);
    let mut mi: MONITORINFO = std::mem::zeroed();
    mi.cbSize = std::mem::size_of::<MONITORINFO>() as u32;
    if GetMonitorInfoW(mon, &mut mi) != 0 {
        xs.extend([mi.rcWork.left, mi.rcWork.right]);
        ys.extend([mi.rcWork.top, mi.rcWork.bottom]);
    }
    let threshold = px(10, dpi);
    let snap_val = |v: i32, targets: &[i32]| -> i32 {
        let mut best = threshold + 1;
        let mut delta = 0;
        for &t in targets {
            let diff = t - v;
            if diff.abs() < best {
                best = diff.abs();
                delta = diff;
            }
        }
        if best <= threshold {
            delta
        } else {
            0
        }
    };
    let e = edge as u32;
    let left_edge = matches!(e, WMSZ_LEFT | WMSZ_TOPLEFT | WMSZ_BOTTOMLEFT);
    let right_edge = matches!(e, WMSZ_RIGHT | WMSZ_TOPRIGHT | WMSZ_BOTTOMRIGHT);
    let top_edge = matches!(e, WMSZ_TOP | WMSZ_TOPLEFT | WMSZ_TOPRIGHT);
    let bottom_edge = matches!(e, WMSZ_BOTTOM | WMSZ_BOTTOMLEFT | WMSZ_BOTTOMRIGHT);

    if left_edge {
        let d = snap_val(r.left, &xs);
        if r.right - (r.left + d) >= min_w {
            r.left += d;
        }
    }
    if right_edge {
        let d = snap_val(r.right, &xs);
        if (r.right + d) - r.left >= min_w {
            r.right += d;
        }
    }
    if top_edge {
        let d = snap_val(r.top, &ys);
        if r.bottom - (r.top + d) >= min_h {
            r.top += d;
        }
    }
    if bottom_edge {
        let d = snap_val(r.bottom, &ys);
        if (r.bottom + d) - r.top >= min_h {
            r.bottom += d;
        }
    }
}

// ---------- Inline Tab Rename ----------

unsafe extern "system" fn rename_edit_proc(
    hwnd: HWND,
    msg: u32,
    w: WPARAM,
    l: LPARAM,
    _: usize,
    fence_hwnd: usize,
) -> LRESULT {
    match msg {
        WM_KEYDOWN if w == VK_RETURN as usize || w == VK_ESCAPE as usize => {
            PostMessageW(
                fence_hwnd as HWND,
                WM_RENAME_COMMIT,
                usize::from(w == VK_RETURN as usize),
                0,
            );
            0
        }
        WM_KILLFOCUS => {
            PostMessageW(fence_hwnd as HWND, WM_RENAME_COMMIT, 1, 0);
            DefSubclassProc(hwnd, msg, w, l)
        }
        _ => DefSubclassProc(hwnd, msg, w, l),
    }
}

unsafe fn open_rename_box(hwnd: HWND, idx: usize, sheet_idx: usize, tab_rect: RECT, file: Option<PathBuf>) {
    close_rename_box(true);
    let (title, dpi, dark) = app(|a| {
        let f = &a.fences[idx];
        (
            f.sheets
                .get(sheet_idx)
                .map(|s| s.title.clone())
                .unwrap_or_default(),
            f.dpi,
            a.prefs.dark,
        )
    });
    let title = file.as_ref().and_then(|p| p.file_name()).map(|s| s.to_string_lossy().into_owned()).unwrap_or(title);
    let mut tl = POINT {
        x: tab_rect.left,
        y: tab_rect.top,
    };
    ClientToScreen(hwnd, &mut tl);
    let w = (tab_rect.right - tab_rect.left).max(px(90, dpi));
    let h = (tab_rect.bottom - tab_rect.top).max(px(22, dpi));
    let edit = CreateWindowExW(
        WS_EX_TOOLWINDOW,
        wide("EDIT").as_ptr(),
        wide(&title).as_ptr(),
        WS_POPUP | WS_VISIBLE | WS_BORDER | ES_AUTOHSCROLL as u32,
        tl.x,
        tl.y,
        w,
        h,
        hwnd,
        null_mut(),
        GetModuleHandleW(null()),
        null(),
    );
    if edit.is_null() {
        return;
    }
    let mut lf: LOGFONTW = std::mem::zeroed();
    lf.lfHeight = -px(13, dpi);
    lf.lfQuality = CLEARTYPE_QUALITY as u8;
    let face = wide("Microsoft YaHei UI");
    lf.lfFaceName[..face.len()].copy_from_slice(&face);
    let font = CreateFontIndirectW(&lf);
    let brush = CreateSolidBrush(if dark {
        rgb(48, 52, 60)
    } else {
        rgb(245, 244, 240)
    });
    if !font.is_null() {
        SendMessageW(edit, WM_SETFONT, font as usize, 1);
    }
    SetWindowSubclass(edit, Some(rename_edit_proc), 1, hwnd as usize);
    let end = file.as_ref().filter(|p| !p.is_dir()).and_then(|p| p.file_stem())
        .map_or(-1, |s| s.to_string_lossy().encode_utf16().count() as isize);
    SendMessageW(edit, 0x00B1 /* EM_SETSEL */, 0, end);
    SetFocus(edit);
    RENAME.with(|r| {
        *r.borrow_mut() = RenameBox {
            file,
            edit: edit as usize,
            fence_hwnd: hwnd as usize,
            fence_idx: idx,
            sheet_idx,
            font: font as usize,
            brush: brush as usize,
        };
    });
}

pub unsafe fn close_rename_box(commit: bool) {
    let rb = RENAME.with(|r| std::mem::take(&mut *r.borrow_mut()));
    if rb.edit == 0 {
        return;
    }
    if commit {
        let mut buf = [0u16; 1024];
        let n = GetWindowTextW(rb.edit as HWND, buf.as_mut_ptr(), buf.len() as i32);
        let text = String::from_utf16_lossy(&buf[..n.max(0) as usize])
            .trim()
            .to_string();
        if let Some(path) = rb.file {
            if !text.is_empty() {
                ShowWindow(rb.edit as HWND, SW_HIDE);
                crate::files::rename(rb.fence_hwnd as HWND, &path, &text);
            }
        } else if !text.is_empty() {
            app(|a| {
                if let Some(f) = a.fences.get_mut(rb.fence_idx) {
                    if let Some(s) = f.sheets.get_mut(rb.sheet_idx) {
                        s.title = text;
                    }
                }
            });
            fit_min_width(rb.fence_hwnd as HWND, rb.fence_idx);
            save_all();
        }
    }
    DestroyWindow(rb.edit as HWND);
    if rb.font != 0 {
        DeleteObject(rb.font as _);
    }
    if rb.brush != 0 {
        DeleteObject(rb.brush as _);
    }
    if rb.fence_hwnd != 0 && IsWindow(rb.fence_hwnd as HWND) != 0 {
        repaint(rb.fence_hwnd as HWND);
    }
}

pub unsafe fn rename_file(hwnd: HWND, idx: usize) {
    let paths = crate::files::selected(idx);
    let [path] = paths.as_slice() else { return };
    let (sheet, rect) = app(|a| {
        let f = &a.fences[idx];
        let pad = px(PAD_DIP, f.dpi);
        (f.active, RECT { left: pad, top: 2, right: f.w - pad, bottom: px(TITLE_H_DIP, f.dpi) - 2 })
    });
    open_rename_box(hwnd, idx, sheet, rect, Some(path.clone()));
}

// ---------- Window Procedure ----------

unsafe extern "system" fn fence_proc(
    hwnd: HWND,
    msg: u32,
    w: WPARAM,
    l: LPARAM,
) -> LRESULT {
    if let Some(res) = shell_menu::forward(msg, w, l) {
        return res;
    }
    match msg {
        WM_WINDOWPOSCHANGING => {
            if l != 0 {
                let pos = &mut *(l as *mut WINDOWPOS);
                if pos.flags & SWP_NOZORDER == 0 {
                    // Never allow activation/click to raise the fence over normal apps,
                    // and never use HWND_BOTTOM (which causes a 1-frame blink behind the desktop).
                    if let Some(target) = crate::surface::lowest_app_below(hwnd) {
                        pos.hwndInsertAfter = target;
                    } else {
                        pos.flags |= SWP_NOZORDER;
                    }
                }
            }
            0
        }
        WM_NCHITTEST => {
            let Some(idx) = find_fence_index(hwnd) else {
                return HTCLIENT as LRESULT;
            };
            let screen = POINT {
                x: (l as u32 & 0xFFFF) as i16 as i32,
                y: ((l as u32 >> 16) & 0xFFFF) as i16 as i32,
            };
            let mut origin = POINT { x: 0, y: 0 };
            ClientToScreen(hwnd, &mut origin);
            let mut rc: RECT = std::mem::zeroed();
            GetClientRect(hwnd, &mut rc);
            let (dpi, locked) = app(|a| (a.fences[idx].dpi, a.fences[idx].locked));
            if locked {
                return HTCLIENT as LRESULT;
            }
            fence_hit_test(
                screen,
                origin,
                rc.right - rc.left,
                rc.bottom - rc.top,
                px(EDGE_DIP, dpi).max(6),
            ) as LRESULT
        }
        WM_GETMINMAXINFO => {
            if l != 0 {
                if let Some(idx) = find_fence_index(hwnd) {
                    let mm = &mut *(l as *mut MINMAXINFO);
                    let (min_w, min_h) = app(|a| {
                        let f = &a.fences[idx];
                        (min_fence_width(&f.sheets, f.dpi), px(140, f.dpi))
                    });
                    mm.ptMinTrackSize.x = min_w;
                    mm.ptMinTrackSize.y = min_h;
                }
            }
            0
        }
        WM_SIZING => {
            if l != 0 {
                if let Some(idx) = find_fence_index(hwnd) {
                    let (dpi, min_w, min_h) = app(|a| {
                        let f = &a.fences[idx];
                        (f.dpi, min_fence_width(&f.sheets, f.dpi), px(140, f.dpi))
                    });
                    let r = &mut *(l as *mut RECT);
                    snap_sizing(idx, w, r, dpi, min_w, min_h);
                    return 1;
                }
            }
            0
        }
        WM_SIZE => {
            if let Some(idx) = find_fence_index(hwnd) {
                let mut rc: RECT = std::mem::zeroed();
                GetWindowRect(hwnd, &mut rc);
                let changed = app(|a| {
                    let Some(f) = a.fences.get_mut(idx) else {
                        return false;
                    };
                    let nw = rc.right - rc.left;
                    let nh = rc.bottom - rc.top;
                    let same = f.w == nw && f.h == nh;
                    f.x = rc.left;
                    f.y = rc.top;
                    f.w = nw;
                    f.h = nh;
                    let dpi = f.dpi;
                    if let Some(sh) = f.sheets.get_mut(f.active) {
                        sh.scroll = sh.scroll.clamp(0, max_scroll(sh, nw, nh, dpi));
                    }
                    !same
                });
                if changed {
                    repaint(hwnd);
                }
            }
            0
        }
        WM_EXITSIZEMOVE => {
            if let Some(idx) = find_fence_index(hwnd) {
                let mut rc: RECT = std::mem::zeroed();
                GetWindowRect(hwnd, &mut rc);
                let dpi = dpi_for_rect(rc);
                let dpi_changed = app(|a| {
                    if let Some(f) = a.fences.get_mut(idx) {
                        let changed = f.dpi != dpi;
                        f.x = rc.left;
                        f.y = rc.top;
                        f.w = rc.right - rc.left;
                        f.h = rc.bottom - rc.top;
                        f.dpi = dpi;
                        changed
                    } else {
                        false
                    }
                });
                if dpi_changed {
                    repaint(hwnd);
                }
                save_all();
            }
            0
        }
        WM_PAINT => {
            // UpdateLayeredWindow pushes our pixels directly to DWM; validating the region
            // without redundantly re-rendering avoids double-paint flicker on resize/focus.
            let mut ps: PAINTSTRUCT = std::mem::zeroed();
            BeginPaint(hwnd, &mut ps);
            EndPaint(hwnd, &ps);
            0
        }
        WM_ERASEBKGND => 1,
        WM_TIMER if w == 1 => {
            if let Some(idx) = find_fence_index(hwnd) {
                refresh_fence(idx);
            }
            0
        }
        x if x == WM_REFRESH_NOW => {
            if let Some(idx) = find_fence_index(hwnd) {
                refresh_fence(idx);
                repaint(hwnd);
            }
            0
        }
        x if x == WM_RENAME_COMMIT => {
            close_rename_box(w != 0);
            0
        }
        WM_CTLCOLOREDIT => {
            let dark = app(|a| a.prefs.dark);
            SetTextColor(
                w as HDC,
                if dark {
                    rgb(245, 245, 248)
                } else {
                    rgb(24, 24, 26)
                },
            );
            SetBkColor(
                w as HDC,
                if dark {
                    rgb(48, 52, 60)
                } else {
                    rgb(245, 244, 240)
                },
            );
            RENAME.with(|r| r.borrow().brush as LRESULT)
        }
        WM_DROPFILES => {
            if let Some(idx) = find_fence_index(hwnd) {
                handle_drop_files(hwnd, idx, w as HDROP);
            }
            0
        }
        WM_MOUSEWHEEL => {
            if let Some(idx) = find_fence_index(hwnd) {
                let delta = ((w >> 16) as u16 as i16) as i32;
                let mut rc: RECT = std::mem::zeroed();
                GetClientRect(hwnd, &mut rc);
                let changed = app(|a| {
                    let Some(f) = a.fences.get_mut(idx) else {
                        return false;
                    };
                    let dpi = f.dpi;
                    let Some(sh) = f.sheets.get_mut(f.active) else {
                        return false;
                    };
                    let ms = max_scroll(sh, rc.right - rc.left, rc.bottom - rc.top, dpi);
                    if ms <= 0 {
                        return false;
                    }
                    let step = px(48, dpi);
                    let next = (sh.scroll - delta * step / 120).clamp(0, ms);
                    if next != sh.scroll {
                        sh.scroll = next;
                        true
                    } else {
                        false
                    }
                });
                if changed {
                    repaint(hwnd);
                }
            }
            0
        }
        WM_LBUTTONDOWN => {
            let Some(idx) = find_fence_index(hwnd) else {
                return 0;
            };
            close_rename_box(true);
            SetFocus(hwnd);
            lower_fence(hwnd);
            let pt = POINT {
                x: (l as u32 & 0xFFFF) as i16 as i32,
                y: ((l as u32 >> 16) & 0xFFFF) as i16 as i32,
            };
            let (dpi, title_h) = app(|a| {
                let d = a.fences[idx].dpi;
                (d, px(TITLE_H_DIP, d))
            });
            if pt.y < title_h {
                let mut crc: RECT = std::mem::zeroed();
                GetClientRect(hwnd, &mut crc);
                let lock_rc = lock_button_rect(crc.right - crc.left, dpi);
                if pt.x >= lock_rc.left && pt.x < lock_rc.right && pt.y >= lock_rc.top && pt.y < lock_rc.bottom {
                    app(|a| {
                        let f = &mut a.fences[idx];
                        f.locked = !f.locked;
                    });
                    repaint(hwnd);
                    save_all();
                    return 0;
                }
                // Check tab hits and "+" button
                let hit = app(|a| {
                    let f = &a.fences[idx];
                    let gap = px(TAB_GAP_DIP, dpi);
                    let mut x = px(TITLE_INSET_DIP, dpi);
                    for (k, sh) in f.sheets.iter().enumerate() {
                        let tw = tab_width(&sh.title, dpi);
                        if pt.x >= x && pt.x < x + tw {
                            return Some(k as isize);
                        }
                        x += tw + gap;
                    }
                    let plus_w = px(PLUS_W_DIP, dpi);
                    if pt.x >= x && pt.x < x + plus_w {
                        return Some(-1);
                    }
                    None
                });
                match hit {
                    Some(-1) => {
                        add_new_sheet(hwnd, idx);
                        return 0;
                    }
                    Some(k) => {
                        let k = k as usize;
                        let switched = app(|a| {
                            let f = &mut a.fences[idx];
                            let s = f.active != k;
                            f.active = k;
                            f.sel.clear();
                            s
                        });
                        if switched {
                            refresh_fence(idx);
                            save_all();
                        }
                        repaint(hwnd);
                        return 0;
                    }
                    None => {
                        // Start dragging the fence by its title bar blank space (unless locked)
                        if !app(|a| a.fences[idx].locked) {
                            let mut sp = pt;
                            ClientToScreen(hwnd, &mut sp);
                            let mut orig: RECT = std::mem::zeroed();
                            GetWindowRect(hwnd, &mut orig);
                            MOVE_DRAG.with(|m| {
                                *m.borrow_mut() = Some(MoveDrag {
                                    fence_idx: idx,
                                    start_screen: sp,
                                    orig_rect: orig,
                                });
                            });
                            SetCapture(hwnd);
                        }
                        return 0;
                    }
                }
            }

            // Body click: item or marquee
            let mut rc: RECT = std::mem::zeroed();
            GetClientRect(hwnd, &mut rc);
            let client_w = rc.right - rc.left;
            let item_hit = app(|a| {
                let f = &a.fences[idx];
                let sh = f.sheets.get(f.active)?;
                item_at(pt, sh, client_w, dpi)
            });
            if let Some(k) = item_hit {
                let ctrl = GetKeyState(VK_CONTROL as i32) < 0;
                let shift = GetKeyState(VK_SHIFT as i32) < 0;
                let collapse_on_up = app(|a| {
                    let f = &mut a.fences[idx];
                    if ctrl {
                        f.sel.toggle(k);
                        false
                    } else if shift {
                        f.sel.extend_to(k);
                        false
                    } else if f.sel.contains(k) && f.sel.items.len() > 1 {
                        true
                    } else {
                        f.sel.select_only(k);
                        false
                    }
                });
                let mut sp = pt;
                ClientToScreen(hwnd, &mut sp);
                ITEM_DRAG.with(|d| {
                    *d.borrow_mut() = Some(ItemDrag {
                        fence_idx: idx,
                        start_screen: sp,
                        dragging: false,
                        clicked_item: k,
                        collapse_on_up,
                        tab_target: None,
                    });
                });
                SetCapture(hwnd);
                repaint(hwnd);
            } else {
                app(|a| a.fences[idx].sel.clear());
                let locked = app(|a| a.fences[idx].locked);
                if !locked {
                    // Dragging blank body space moves the fence when unlocked
                    let mut sp = pt;
                    ClientToScreen(hwnd, &mut sp);
                    let mut orig: RECT = std::mem::zeroed();
                    GetWindowRect(hwnd, &mut orig);
                    MOVE_DRAG.with(|m| {
                        *m.borrow_mut() = Some(MoveDrag {
                            fence_idx: idx,
                            start_screen: sp,
                            orig_rect: orig,
                        });
                    });
                    SetCapture(hwnd);
                } else {
                    // When locked, blank-space drag performs marquee selection
                    MARQUEE.with(|m| {
                        *m.borrow_mut() = Some(Marquee {
                            fence_idx: idx,
                            start: pt,
                            current: pt,
                        });
                    });
                    SetCapture(hwnd);
                }
                repaint(hwnd);
            }
            0
        }
        WM_LBUTTONDBLCLK => {
            let Some(idx) = find_fence_index(hwnd) else {
                return 0;
            };
            let pt = POINT {
                x: (l as u32 & 0xFFFF) as i16 as i32,
                y: ((l as u32 >> 16) & 0xFFFF) as i16 as i32,
            };
            let (dpi, title_h) = app(|a| {
                let d = a.fences[idx].dpi;
                (d, px(TITLE_H_DIP, d))
            });
            if pt.y < title_h {
                // Double-click a tab to rename it inline!
                let tab_hit = app(|a| {
                    let f = &a.fences[idx];
                    let gap = px(TAB_GAP_DIP, dpi);
                    let mut x = px(TITLE_INSET_DIP, dpi);
                    for (k, sh) in f.sheets.iter().enumerate() {
                        let tw = tab_width(&sh.title, dpi);
                        if pt.x >= x && pt.x < x + tw {
                            return Some((
                                k,
                                RECT {
                                    left: x,
                                    top: px(5, dpi),
                                    right: x + tw,
                                    bottom: title_h - px(5, dpi),
                                },
                            ));
                        }
                        x += tw + gap;
                    }
                    None
                });
                if let Some((sheet_idx, rect)) = tab_hit {
                    open_rename_box(hwnd, idx, sheet_idx, rect, None);
                }
                return 0;
            }
            let mut rc: RECT = std::mem::zeroed();
            GetClientRect(hwnd, &mut rc);
            let target = app(|a| {
                let f = &a.fences[idx];
                let sh = f.sheets.get(f.active)?;
                let k = item_at(pt, sh, rc.right - rc.left, dpi)?;
                sh.entries.get(k).map(|e| e.path.clone())
            });
            if let Some(path) = target {
                open_path(hwnd, &path);
            }
            0
        }
        WM_MOUSEMOVE => {
            let Some(idx) = find_fence_index(hwnd) else {
                return 0;
            };
            let pt = POINT {
                x: (l as u32 & 0xFFFF) as i16 as i32,
                y: ((l as u32 >> 16) & 0xFFFF) as i16 as i32,
            };

            // 1. Move fence drag
            let mv = MOVE_DRAG.with(|m| *m.borrow());
            if let Some(d) = mv.filter(|d| d.fence_idx == idx) {
                let mut sp = pt;
                ClientToScreen(hwnd, &mut sp);
                let dx = sp.x - d.start_screen.x;
                let dy = sp.y - d.start_screen.y;
                let dpi = app(|a| a.fences[idx].dpi);
                let raw = RECT {
                    left: d.orig_rect.left + dx,
                    top: d.orig_rect.top + dy,
                    right: d.orig_rect.right + dx,
                    bottom: d.orig_rect.bottom + dy,
                };
                let snapped = snap_rect(idx, raw, dpi);
                SetWindowPos(
                    hwnd,
                    null_mut(),
                    snapped.left,
                    snapped.top,
                    0,
                    0,
                    SWP_NOSIZE | SWP_NOZORDER | SWP_NOACTIVATE,
                );
                app(|a| {
                    if let Some(f) = a.fences.get_mut(idx) {
                        f.x = snapped.left;
                        f.y = snapped.top;
                    }
                });
                return 0;
            }

            // 2. Marquee selection
            let mq = MARQUEE.with(|m| {
                let mut b = m.borrow_mut();
                if let Some(q) = b.as_mut().filter(|q| q.fence_idx == idx) {
                    q.current = pt;
                    Some(*q)
                } else {
                    None
                }
            });
            if let Some(q) = mq {
                let mut rc: RECT = std::mem::zeroed();
                GetClientRect(hwnd, &mut rc);
                app(|a| {
                    let f = &mut a.fences[idx];
                    let dpi = f.dpi;
                    if let Some(sh) = f.sheets.get(f.active) {
                        f.sel.items = marquee_hits(sh, rc.right - rc.left, dpi, q.start, q.current);
                    }
                });
                repaint(hwnd);
                return 0;
            }

            // 3. Item drag threshold check & tab hover target
            let mut sp = pt;
            ClientToScreen(hwnd, &mut sp);
            let mut to_repaint: Vec<HWND> = Vec::new();
            ITEM_DRAG.with(|d| {
                if let Some(drag) = d.borrow_mut().as_mut().filter(|d| d.fence_idx == idx) {
                    if !drag.dragging {
                        if (sp.x - drag.start_screen.x).abs() > 6
                            || (sp.y - drag.start_screen.y).abs() > 6
                        {
                            drag.dragging = true;
                            SetCursor(LoadCursorW(null_mut(), IDC_SIZEALL));
                        }
                    }
                    if drag.dragging {
                        let next_tab = item_tab_target(idx, sp);
                        if drag.tab_target != next_tab {
                            let prev_tab = drag.tab_target;
                            drag.tab_target = next_tab;
                            for (fi, _) in [prev_tab, next_tab].into_iter().flatten() {
                                if let Some(fh) = app(|a| a.fences.get(fi).map(|f| f.hwnd as HWND)) {
                                    if !fh.is_null() && !to_repaint.contains(&fh) {
                                        to_repaint.push(fh);
                                    }
                                }
                            }
                        }
                    }
                }
            });
            for fh in to_repaint {
                repaint(fh);
            }
            0
        }
        WM_LBUTTONUP | WM_CAPTURECHANGED => {
            let Some(idx) = find_fence_index(hwnd) else {
                return 0;
            };
            let is_up = msg == WM_LBUTTONUP;

            if let Some(d) = MOVE_DRAG.with(|m| m.borrow_mut().take()) {
                if is_up {
                    ReleaseCapture();
                    let mut rc: RECT = std::mem::zeroed();
                    GetWindowRect(hwnd, &mut rc);
                    let dpi = dpi_for_rect(rc);
                    app(|a| {
                        if let Some(f) = a.fences.get_mut(d.fence_idx) {
                            f.x = rc.left;
                            f.y = rc.top;
                            f.dpi = dpi;
                        }
                    });
                    save_all();
                }
                return 0;
            }

            if MARQUEE.with(|m| m.borrow_mut().take()).is_some() {
                if is_up {
                    ReleaseCapture();
                }
                repaint(hwnd);
                return 0;
            }

            if let Some(d) = ITEM_DRAG.with(|m| m.borrow_mut().take()) {
                if let Some((fi, _)) = d.tab_target {
                    if fi != idx {
                        if let Some(fh) = app(|a| a.fences.get(fi).map(|f| f.hwnd as HWND)) {
                            if !fh.is_null() {
                                repaint(fh);
                            }
                        }
                    }
                }
                if is_up {
                    ReleaseCapture();
                    if d.dragging {
                        let pt = POINT {
                            x: (l as u32 & 0xFFFF) as i16 as i32,
                            y: ((l as u32 >> 16) & 0xFFFF) as i16 as i32,
                        };
                        let mut sp = pt;
                        ClientToScreen(hwnd, &mut sp);
                        let paths = crate::files::selected(idx);
                        let cut = GetKeyState(VK_CONTROL as i32) >= 0;
                        let dest = if let Some((fi, si)) = item_tab_target(idx, sp) {
                            crate::files::target_sheet(fi, si)
                        } else {
                            let hit = WindowFromPoint(sp);
                            let root = GetAncestor(hit, GA_ROOT);
                            match fence_at_screen_point(sp) {
                                Some((other, target)) if other != idx && root == target => crate::files::target(other),
                                None if !root.is_null() && root == desktop_host() => Some(app(|a| a.desktop.clone())),
                                _ => None,
                            }
                        };
                        if let Some(dir) = dest {
                            crate::files::transfer(hwnd, &paths, &dir, cut);
                        }
                        repaint(hwnd);
                    } else if d.collapse_on_up {
                        app(|a| a.fences[idx].sel.select_only(d.clicked_item));
                        repaint(hwnd);
                    }
                } else if d.dragging {
                    repaint(hwnd);
                }
                return 0;
            }
            0
        }
        WM_RBUTTONUP | WM_NCRBUTTONUP => {
            let Some(idx) = find_fence_index(hwnd) else {
                return 0;
            };
            close_rename_box(true);
            let mut sp = POINT {
                x: (l as u32 & 0xFFFF) as i16 as i32,
                y: ((l as u32 >> 16) & 0xFFFF) as i16 as i32,
            };
            let mut cp = sp;
            if msg == WM_RBUTTONUP {
                ClientToScreen(hwnd, &mut sp);
            } else {
                ScreenToClient(hwnd, &mut cp);
            }
            let mut rc: RECT = std::mem::zeroed();
            GetClientRect(hwnd, &mut rc);
            let dpi = app(|a| a.fences[idx].dpi);
            let item_hit = app(|a| {
                let f = &a.fences[idx];
                let sh = f.sheets.get(f.active)?;
                item_at(cp, sh, rc.right - rc.left, dpi)
            });

            if let Some(k) = item_hit {
                // Right-clicked an item: select it if not already in multi-selection, then show Shell menu + "移出到桌面"
                let (paths, desktop) = app(|a| {
                    let f = &mut a.fences[idx];
                    if !f.sel.contains(k) {
                        f.sel.select_only(k);
                    }
                    let paths = f
                        .sheets
                        .get(f.active)
                        .map(|sh| {
                            f.sel
                                .items
                                .iter()
                                .filter_map(|&i| sh.entries.get(i).map(|e| e.path.clone()))
                                .collect::<Vec<_>>()
                        })
                        .unwrap_or_default();
                    (paths, a.desktop.clone())
                });
                repaint(hwnd);
                if !paths.is_empty() {
                    if shell_menu::show_with_release(hwnd, idx, &paths, sp, true) {
                        crate::files::transfer(hwnd, &paths, &desktop, true);
                        refresh_fence(idx);
                        repaint(hwnd);
                    } else {
                        // Refresh after shell menu command (e.g. Delete / Rename)
                        PostMessageW(hwnd, WM_REFRESH_NOW, 0, 0);
                    }
                }
                return 0;
            }

            // Right-clicked background or title bar: clear item selection & show fence menu
            let had_sel = app(|a| {
                let f = &mut a.fences[idx];
                let had = !f.sel.items.is_empty();
                f.sel.clear();
                had
            });
            if had_sel {
                repaint(hwnd);
            }
            let (prefs, sheet_count, is_mirror, view, scale, sort, ascending) = app(|a| {
                let f = &a.fences[idx];
                let sh = &f.sheets[f.active];
                (
                    a.prefs,
                    f.sheets.len(),
                    sh.folder.is_some(),
                    sh.view,
                    sh.scale,
                    sh.sort,
                    sh.ascending,
                )
            });
            let cmd = menu::show_fence_menu(
                hwnd,
                sp,
                dpi,
                prefs,
                sheet_count,
                is_mirror,
                view,
                scale,
                sort,
                ascending,
            );
            match cmd {
                menu::CMD_PASTE => crate::files::paste(hwnd, idx),
                menu::CMD_NEW_SHEET => add_new_sheet(hwnd, idx),
                menu::CMD_DEL_SHEET => delete_active_sheet(hwnd, idx),
                menu::CMD_NEW_FENCE => create_new_fence(Some(POINT {
                    x: sp.x + 16,
                    y: sp.y + 16,
                })),
                menu::CMD_MAP_FOLDER => map_active_sheet_to_folder(hwnd, idx),
                menu::CMD_UNMAP_FOLDER => unmap_active_sheet(hwnd, idx),
                menu::CMD_VIEW_ICONS => {
                    app(|a| {
                        let f = &mut a.fences[idx];
                        f.sheets[f.active].view = View::Icons;
                        f.sheets[f.active].scroll = 0;
                    });
                    repaint(hwnd);
                    save_all();
                }
                menu::CMD_VIEW_LIST => {
                    app(|a| {
                        let f = &mut a.fences[idx];
                        f.sheets[f.active].view = View::List;
                        f.sheets[f.active].scroll = 0;
                    });
                    repaint(hwnd);
                    save_all();
                }
                menu::CMD_SIZE_75 | menu::CMD_SIZE_85 | menu::CMD_SIZE_100 | menu::CMD_SIZE_125 => {
                    let s = match cmd {
                        menu::CMD_SIZE_75 => 75,
                        menu::CMD_SIZE_85 => 85,
                        menu::CMD_SIZE_125 => 125,
                        _ => 100,
                    };
                    app(|a| {
                        let f = &mut a.fences[idx];
                        f.sheets[f.active].scale = s;
                    });
                    repaint(hwnd);
                    save_all();
                }
                menu::CMD_SORT_NAME..=menu::CMD_SORT_DESC => {
                    app(|a| {
                        let f = &mut a.fences[idx];
                        let s = &mut f.sheets[f.active];
                        match cmd {
                            menu::CMD_SORT_DATE => s.sort = SortBy::Date,
                            menu::CMD_SORT_SIZE => s.sort = SortBy::Size,
                            menu::CMD_SORT_TYPE => s.sort = SortBy::Type,
                            menu::CMD_SORT_ASC => s.ascending = true,
                            menu::CMD_SORT_DESC => s.ascending = false,
                            _ => s.sort = SortBy::Name,
                        }
                        s.scroll = 0;
                    });
                    refresh_fence(idx);
                    repaint(hwnd);
                    save_all();
                }
                menu::CMD_DISSOLVE => dissolve_fence(hwnd, idx),
                _ => (),
            }
            0
        }
        WM_KEYDOWN => {
            if let Some(idx) = find_fence_index(hwnd) {
                let vk = w as u16;
                let ctrl = GetKeyState(VK_CONTROL as i32) < 0;
                if matches!(vk, VK_LEFT | VK_RIGHT | VK_UP | VK_DOWN) {
                    let shift = GetKeyState(VK_SHIFT as i32) < 0;
                    app(|a| crate::keys::navigate(&mut a.fences[idx], vk, shift));
                    repaint(hwnd);
                    return 0;
                }
                if vk == VK_F2 || vk == VK_F5 {
                    if l & (1 << 30) == 0 {
                        if vk == VK_F2 { rename_file(hwnd, idx); }
                        else { refresh_fence(idx); repaint(hwnd); }
                    }
                    return 0;
                }
                if crate::files::key(hwnd, idx, vk, ctrl, l & (1 << 30) != 0) { return 0; }
                if vk == VK_RETURN {
                    let paths = app(|a| {
                        let f = &a.fences[idx];
                        f.sheets
                            .get(f.active)
                            .map(|sh| {
                                f.sel
                                    .items
                                    .iter()
                                    .filter_map(|&k| sh.entries.get(k).map(|e| e.path.clone()))
                                    .collect::<Vec<_>>()
                            })
                            .unwrap_or_default()
                    });
                    for p in paths {
                        open_path(hwnd, &p);
                    }
                    return 0;
                } else if vk == VK_ESCAPE {
                    app(|a| a.fences[idx].sel.clear());
                    repaint(hwnd);
                    return 0;
                } else if ctrl && vk == b'A' as u16 {
                    app(|a| {
                        let f = &mut a.fences[idx];
                        if let Some(sh) = f.sheets.get(f.active) {
                            f.sel.select_all(sh.entries.len());
                        }
                    });
                    repaint(hwnd);
                    return 0;
                }
            }
            DefWindowProcW(hwnd, msg, w, l)
        }
        WM_DESTROY => {
            ole_drop::revoke(hwnd);
            KillTimer(hwnd, 1);
            0
        }
        _ => DefWindowProcW(hwnd, msg, w, l),
    }
}
