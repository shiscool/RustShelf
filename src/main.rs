#![windows_subsystem = "windows"]
mod fence;
mod files;
mod keys;
mod history;
mod operations;
mod menu;
mod model;
mod ole_drop;
mod paint;
mod shell_menu;
mod storage;
mod surface;
mod tray;
mod updater;

use model::{AppPrefs, Fence};
use std::{
    cell::RefCell,
    fs,
    path::PathBuf,
    ptr::{null, null_mut},
};
use surface::wide;
use windows_sys::Win32::{
    Foundation::*,
    Graphics::Gdi::{MonitorFromRect, MONITOR_DEFAULTTONEAREST},
    UI::{
        HiDpi::{
            GetDpiForMonitor, GetDpiForWindow, SetProcessDpiAwarenessContext,
            DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2, MDT_EFFECTIVE_DPI,
        },
        Shell::SHGetFolderPathW,
        WindowsAndMessaging::*,
    },
};

pub const FRAME_CLASS: &str = "DesktopFramesFenceV20";

#[derive(Default)]
pub struct State {
    pub fences: Vec<Fence>,
    pub prefs: AppPrefs,
    pub config_path: PathBuf,
    pub prefs_path: PathBuf,
    pub storage_root: PathBuf,
    pub desktop: PathBuf,
    pub host: usize,
    pub controller: usize,
    pub hidden: bool,
}

thread_local! {
    static APP: RefCell<State> = RefCell::new(State::default());
}

pub fn app<T>(f: impl FnOnce(&mut State) -> T) -> T {
    APP.with(|s| f(&mut s.borrow_mut()))
}

pub fn save_all() {
    let (path, text) = app(|a| (a.config_path.clone(), model::save_text(&a.fences)));
    if let Some(parent) = path.parent() {
        if fs::create_dir_all(parent).is_ok() {
            let tmp = path.with_extension("tmp");
            if fs::write(&tmp, text).is_ok() {
                let _ = fs::rename(&tmp, &path).or_else(|_| {
                    fs::copy(&tmp, &path)
                        .map(|_| ())
                        .and_then(|_| fs::remove_file(&tmp))
                });
            }
        }
    }
}

pub fn save_prefs() {
    let (path, text) = app(|a| (a.prefs_path.clone(), a.prefs.save_text()));
    if let Some(parent) = path.parent() {
        let _ = fs::create_dir_all(parent);
    }
    let _ = fs::write(path, text);
}

pub unsafe fn dpi_for_rect(r: RECT) -> u32 {
    let mon = MonitorFromRect(&r, MONITOR_DEFAULTTONEAREST);
    let (mut x, mut y) = (96, 96);
    if !mon.is_null() && GetDpiForMonitor(mon, MDT_EFFECTIVE_DPI, &mut x, &mut y) >= 0 && x >= 96 {
        return x.min(480);
    }
    let host = app(|a| a.host as HWND);
    if !host.is_null() {
        return GetDpiForWindow(host).clamp(96, 480);
    }
    96
}

/// Finds the desktop owner window compatible with BOTH WinRust (`Progman` / `rs-desktop`)
/// and native Windows Explorer (`SHELLDLL_DefView`'s parent `Progman`/`WorkerW`).
pub unsafe fn desktop_host() -> HWND {
    // 1. Prefer WinRust's live desktop window (`rust-explorer --desktop`)
    let winrust_desk = FindWindowW(wide("Progman").as_ptr(), wide("rs-desktop").as_ptr());
    if !winrust_desk.is_null() && IsWindowVisible(winrust_desk) != 0 {
        return winrust_desk;
    }

    // 2. Standard Windows Explorer desktop (Progman or WorkerW owning SHELLDLL_DefView)
    unsafe extern "system" fn visit(hwnd: HWND, param: LPARAM) -> BOOL {
        let view = FindWindowExW(hwnd, null_mut(), wide("SHELLDLL_DefView").as_ptr(), null());
        if !view.is_null() && IsWindowVisible(hwnd) != 0 {
            *(param as *mut HWND) = hwnd;
            return 0;
        }
        1
    }
    let mut host: HWND = null_mut();
    EnumWindows(Some(visit), &mut host as *mut _ as LPARAM);
    if !host.is_null() {
        return host;
    }

    // 3. Fallback to any Progman window
    FindWindowW(wide("Progman").as_ptr(), null())
}

unsafe fn close_previous_instances() {
    let existing = FindWindowW(wide("DesktopFramesTrayControllerV20").as_ptr(), null());
    if !existing.is_null() {
        // Already running this version: show existing fences and exit
        PostMessageW(existing, WM_APP + 40, 0, WM_LBUTTONDBLCLK as LPARAM);
        std::process::exit(0);
    }
    // Close older DesktopFrames versions if any are still running
    let legacy_tray = FindWindowW(wide("DesktopFramesControllerV9").as_ptr(), null());
    if !legacy_tray.is_null() {
        PostMessageW(legacy_tray, WM_CLOSE, 0, 0);
    }
    let host = desktop_host();
    if !host.is_null() {
        let view = FindWindowExW(host, null_mut(), wide("SHELLDLL_DefView").as_ptr(), null());
        for parent in [host, view] {
            if parent.is_null() {
                continue;
            }
            for ver in 6..=19 {
                let cls = wide(&format!("DesktopFramesWindowV{ver}"));
                let old = FindWindowExW(parent, null_mut(), cls.as_ptr(), null());
                if !old.is_null() {
                    PostMessageW(old, WM_CLOSE, 0, 0);
                }
            }
        }
    }
}

fn desktop_path() -> PathBuf {
    let mut buf = [0u16; 260];
    unsafe {
        if SHGetFolderPathW(null_mut(), 0x10 /* CSIDL_DESKTOPDIRECTORY */, null_mut(), 0, buf.as_mut_ptr())
            >= 0
        {
            let n = buf.iter().position(|&c| c == 0).unwrap_or(buf.len());
            return PathBuf::from(String::from_utf16_lossy(&buf[..n]));
        }
    }
    PathBuf::from(std::env::var_os("USERPROFILE").unwrap_or_default()).join("Desktop")
}

fn main() {
    unsafe {
        SetProcessDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2);
        close_previous_instances();
        ole_drop::init_ole();
        paint::init_gdiplus();

        let host = desktop_host();
        let data_dir = PathBuf::from(std::env::var_os("LOCALAPPDATA").unwrap_or_default())
            .join("DesktopFrames");
        let config_path = data_dir.join("fences.tsv");
        let prefs_path = data_dir.join("prefs.ini");
        let storage_root = data_dir.join("storage");
        let _ = fs::create_dir_all(&storage_root);

        let prefs = AppPrefs::load(&fs::read_to_string(&prefs_path).unwrap_or_default());
        let desktop = desktop_path();

        app(|a| {
            a.host = host as usize;
            a.desktop = desktop;
            a.config_path = config_path.clone();
            a.prefs_path = prefs_path;
            a.storage_root = storage_root.clone();
            a.prefs = prefs;
        });

        fence::register_class();
        tray::init();

        let loaded = model::load_file(&config_path);
        if loaded.is_empty() {
            // First launch: create one clean translucent empty fence ("收纳格 1")
            fence::create_new_fence(None);
        } else {
            app(|a| a.fences = loaded);
            let count = app(|a| a.fences.len());
            for i in 0..count {
                let sids: Vec<String> = app(|a| {
                    a.fences[i]
                        .sheets
                        .iter()
                        .filter(|s| s.folder.is_none())
                        .map(|s| s.id.clone())
                        .collect()
                });
                for sid in sids {
                    let _ = storage::ensure_sheet_dir(&storage_root, &sid);
                }
                fence::show_fence(i);
            }
        }

        let mut msg: MSG = std::mem::zeroed();
        while GetMessageW(&mut msg, null_mut(), 0, 0) > 0 {
            TranslateMessage(&msg);
            DispatchMessageW(&msg);
        }

        fence::close_rename_box(true);
        tray::shutdown();
        paint::shutdown_gdiplus();
        ole_drop::shutdown_ole();
    }
}
