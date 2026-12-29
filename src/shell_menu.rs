use crate::surface::wide;
use std::{
    cell::Cell,
    ffi::c_void,
    path::PathBuf,
    ptr::{null, null_mut},
};
use windows_sys::{
    core::GUID,
    Win32::{
        Foundation::{HWND, LPARAM, LRESULT, POINT, WPARAM},
        System::Com::CoTaskMemFree,
        UI::{
            Shell::{
                Common::ITEMIDLIST, ILFindLastID, SHBindToParent, SHParseDisplayName, CMF_EXPLORE, CMF_NORMAL,
                CMINVOKECOMMANDINFOEX,
            },
            WindowsAndMessaging::*,
        },
    },
};

const IID_FOLDER: GUID = GUID::from_u128(0x000214e6_0000_0000_c000_000000000046);
const IID_MENU: GUID = GUID::from_u128(0x000214e4_0000_0000_c000_000000000046);
const IID_MENU2: GUID = GUID::from_u128(0x000214f4_0000_0000_c000_000000000046);
const IID_MENU3: GUID = GUID::from_u128(0xbcfce0a0_ec17_11d0_8d10_00a0c90f2719);

const CMD_RELEASE_ID: usize = 0x7F00;

thread_local! {
    static ACTIVE: Cell<*mut c_void> = const { Cell::new(null_mut()) };
    static IS3: Cell<bool> = const { Cell::new(false) };
}

unsafe fn slot(obj: *mut c_void, index: usize) -> *const c_void {
    *(*(obj as *const *const *const c_void)).add(index)
}

unsafe fn release(obj: *mut c_void) {
    if !obj.is_null() {
        let f: unsafe extern "system" fn(*mut c_void) -> u32 = std::mem::transmute(slot(obj, 2));
        f(obj);
    }
}

unsafe fn query(obj: *mut c_void, iid: &GUID) -> *mut c_void {
    let f: unsafe extern "system" fn(*mut c_void, *const GUID, *mut *mut c_void) -> i32 =
        std::mem::transmute(slot(obj, 0));
    let mut out = null_mut();
    if f(obj, iid, &mut out) < 0 {
        null_mut()
    } else {
        out
    }
}

pub unsafe fn forward(msg: u32, w: WPARAM, l: LPARAM) -> Option<LRESULT> {
    if !matches!(
        msg,
        WM_INITMENUPOPUP | WM_DRAWITEM | WM_MEASUREITEM | WM_MENUCHAR
    ) {
        return None;
    }
    let obj = ACTIVE.with(|v| v.get());
    if obj.is_null() {
        return None;
    }
    if IS3.with(|v| v.get()) {
        let f: unsafe extern "system" fn(*mut c_void, u32, WPARAM, LPARAM, *mut LRESULT) -> i32 =
            std::mem::transmute(slot(obj, 7));
        let mut result = 0;
        if f(obj, msg, w, l, &mut result) >= 0 {
            return Some(result);
        }
    } else if msg != WM_MENUCHAR {
        let f: unsafe extern "system" fn(*mut c_void, u32, WPARAM, LPARAM) -> i32 =
            std::mem::transmute(slot(obj, 6));
        if f(obj, msg, w, l) >= 0 {
            return Some(0);
        }
    }
    None
}

/// Shows the native Windows Shell context menu for `path`.
/// When `allow_release` is true, prepends a "移出到桌面" entry and returns `true` if chosen.
pub unsafe fn show_with_release(hwnd: HWND, idx: usize, paths: &[PathBuf], pt: POINT, allow_release: bool) -> bool {
    let Some(first) = paths.first() else { return false };
    struct Ids(Vec<*mut ITEMIDLIST>);
    impl Drop for Ids {
        fn drop(&mut self) {
            for &p in &self.0 { unsafe { CoTaskMemFree(p as _); } }
        }
    }
    let mut ids = Ids(Vec::new());
    let mut children = vec![];
    for path in paths {
        if path.parent() != first.parent() { return false; }
        let mut pidl = null_mut();
        let wp = wide(&path.to_string_lossy());
        if SHParseDisplayName(wp.as_ptr(), null_mut(), &mut pidl, 0, null_mut()) < 0 || pidl.is_null() {
            return false;
        }
        ids.0.push(pidl);
        children.push(ILFindLastID(pidl) as *const ITEMIDLIST);
    }
    let mut folder: *mut c_void = null_mut();
    let mut child: *mut ITEMIDLIST = null_mut();
    if SHBindToParent(ids.0[0], &IID_FOLDER, &mut folder, &mut child) < 0 || folder.is_null() {
        return false;
    }
    let get_ui: unsafe extern "system" fn(
        *mut c_void,
        HWND,
        u32,
        *const *const ITEMIDLIST,
        *const GUID,
        *mut u32,
        *mut *mut c_void,
    ) -> i32 = std::mem::transmute(slot(folder, 10));
    let mut cm: *mut c_void = null_mut();
    let hr = get_ui(
        folder,
        hwnd,
        children.len() as u32,
        children.as_ptr(),
        &IID_MENU,
        null_mut(),
        &mut cm,
    );
    release(folder);
    if hr < 0 || cm.is_null() {
        return false;
    }

    let menu = CreatePopupMenu();
    if menu.is_null() {
        release(cm);
        return false;
    }

    let first_pos = if allow_release {
        AppendMenuW(menu, MF_STRING, CMD_RELEASE_ID, wide("移出到桌面").as_ptr());
        AppendMenuW(menu, MF_SEPARATOR, 0, null());
        2
    } else {
        0
    };

    let query_cm: unsafe extern "system" fn(*mut c_void, HMENU, u32, u32, u32, u32) -> i32 =
        std::mem::transmute(slot(cm, 3));
    query_cm(cm, menu, first_pos, 1, 0x7EFF, CMF_NORMAL | CMF_EXPLORE);

    let mut ext = query(cm, &IID_MENU3);
    let is3 = !ext.is_null();
    if ext.is_null() {
        ext = query(cm, &IID_MENU2);
    }
    ACTIVE.with(|v| v.set(ext));
    IS3.with(|v| v.set(is3));

    SetForegroundWindow(hwnd);
    let cmd = TrackPopupMenu(
        menu,
        TPM_RETURNCMD | TPM_LEFTALIGN | TPM_TOPALIGN | TPM_RIGHTBUTTON,
        pt.x,
        pt.y,
        0,
        hwnd,
        null(),
    ) as usize;
    PostMessageW(hwnd, WM_NULL, 0, 0);

    ACTIVE.with(|v| v.set(null_mut()));
    IS3.with(|v| v.set(false));

    // Ask for the canonical verb. Localized captions and third-party menu IDs vary.
    let mut buf = [0u16; 64];
    let verb = if (1..=0x7EFF).contains(&cmd) {
        let get: unsafe extern "system" fn(*mut c_void, usize, u32, *mut u32, *mut u8, u32) -> i32 =
            std::mem::transmute(slot(cm, 5));
        if get(cm, cmd - 1, 4, null_mut(), buf.as_mut_ptr().cast(), buf.len() as u32) >= 0 {
            String::from_utf16_lossy(&buf[..buf.iter().position(|c| *c == 0).unwrap_or(buf.len())]).to_ascii_lowercase()
        } else { String::new() }
    } else { String::new() };
    let released = if verb == "delete" {
        crate::files::delete(hwnd, paths);
        false
    } else if verb == "rename" && paths.len() == 1 {
        crate::fence::rename_file(hwnd, idx);
        false
    } else if cmd == CMD_RELEASE_ID {
        true
    } else if (1..=0x7EFF).contains(&cmd) {
        let mut ici: CMINVOKECOMMANDINFOEX = std::mem::zeroed();
        ici.cbSize = std::mem::size_of::<CMINVOKECOMMANDINFOEX>() as u32;
        ici.fMask = 0x0000_4000; // CMIC_MASK_UNICODE
        ici.hwnd = hwnd;
        ici.lpVerb = (cmd - 1) as *const u8;
        ici.lpVerbW = (cmd - 1) as *const u16;
        ici.nShow = SW_SHOWNORMAL;
        ici.ptInvoke = pt;
        let invoke: unsafe extern "system" fn(*mut c_void, *const CMINVOKECOMMANDINFOEX) -> i32 =
            std::mem::transmute(slot(cm, 4));
        invoke(cm, &ici);
        false
    } else {
        false
    };

    DestroyMenu(menu);
    release(ext);
    release(cm);
    released
}
