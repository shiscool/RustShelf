use crate::{
    app, desktop_host, fence, save_prefs,
    surface::{lower_fence, wide},
    updater, FRAME_CLASS,
};
use std::{
    cell::{Cell, RefCell},
    ptr::{null, null_mut},
};
use windows_sys::Win32::{
    Foundation::*,
    Graphics::Gdi::*,
    System::{LibraryLoader::GetModuleHandleW, Registry::*},
    UI::{
        Shell::{
            Shell_NotifyIconW, NIF_ICON, NIF_INFO, NIF_MESSAGE, NIF_TIP, NIIF_INFO, NIM_ADD,
            NIM_DELETE, NIM_MODIFY, NOTIFYICONDATAW,
        },
        WindowsAndMessaging::*,
    },
};

const CALLBACK: u32 = WM_APP + 40;
const NIN_BALLOONUSERCLICK: u32 = 0x0405;
const RUN_KEY: &str = r"Software\Microsoft\Windows\CurrentVersion\Run";
const RUN_VALUE: &str = "DesktopFrames";

thread_local! {
    static TASKBAR_MSG: Cell<u32> = const { Cell::new(0) };
    static PENDING_UPDATE: RefCell<Option<updater::ReleaseInfo>> = const { RefCell::new(None) };
}

pub unsafe fn startup_enabled() -> bool {
    let mut size = 0u32;
    RegGetValueW(
        HKEY_CURRENT_USER,
        wide(RUN_KEY).as_ptr(),
        wide(RUN_VALUE).as_ptr(),
        RRF_RT_REG_SZ,
        null_mut(),
        null_mut(),
        &mut size,
    ) == 0
        && size > 2
}

pub unsafe fn set_startup(enabled: bool) -> bool {
    if enabled {
        let Ok(exe) = std::env::current_exe() else {
            return false;
        };
        let value = wide(&format!("\"{}\"", exe.display()));
        RegSetKeyValueW(
            HKEY_CURRENT_USER,
            wide(RUN_KEY).as_ptr(),
            wide(RUN_VALUE).as_ptr(),
            REG_SZ,
            value.as_ptr() as _,
            (value.len() * 2) as u32,
        ) == 0
    } else if !startup_enabled() {
        true
    } else {
        RegDeleteKeyValueW(
            HKEY_CURRENT_USER,
            wide(RUN_KEY).as_ptr(),
            wide(RUN_VALUE).as_ptr(),
        ) == 0
    }
}

unsafe fn set_tray_icon(hwnd: HWND, add: bool) {
    let mut data: NOTIFYICONDATAW = std::mem::zeroed();
    data.cbSize = std::mem::size_of_val(&data) as u32;
    data.hWnd = hwnd;
    data.uID = 1;
    data.uFlags = NIF_MESSAGE | NIF_ICON | NIF_TIP;
    data.uCallbackMessage = CALLBACK;
    let inst = GetModuleHandleW(null());
    let app_icon = LoadIconW(inst, 1 as *const u16);
    data.hIcon = if !app_icon.is_null() {
        app_icon
    } else {
        LoadIconW(null_mut(), IDI_APPLICATION)
    };
    let tip = wide(&format!("RustShelf v{}", updater::APP_VERSION));
    let n = tip.len().min(data.szTip.len());
    data.szTip[..n].copy_from_slice(&tip[..n]);
    Shell_NotifyIconW(if add { NIM_ADD } else { NIM_DELETE }, &data);
}

unsafe fn show_update_balloon(hwnd: HWND, info: &updater::ReleaseInfo) {
    let mut data: NOTIFYICONDATAW = std::mem::zeroed();
    data.cbSize = std::mem::size_of_val(&data) as u32;
    data.hWnd = hwnd;
    data.uID = 1;
    data.uFlags = NIF_INFO;
    data.dwInfoFlags = NIIF_INFO;
    let title = wide(&format!("RustShelf 发现新版本 {}", info.tag));
    let n1 = title.len().min(data.szInfoTitle.len());
    data.szInfoTitle[..n1].copy_from_slice(&title[..n1]);
    let msg = wide("点击此处或在托盘菜单中查看更新内容并一键升级。");
    let n2 = msg.len().min(data.szInfo.len());
    data.szInfo[..n2].copy_from_slice(&msg[..n2]);
    Shell_NotifyIconW(NIM_MODIFY, &data);
}

unsafe fn prompt_and_upgrade(hwnd: HWND, info: &updater::ReleaseInfo) {
    if updater::show_update_dialog(hwnd, info) {
        updater::download_and_apply(hwnd, info);
    }
}

pub unsafe fn init() {
    TASKBAR_MSG.with(|v| v.set(RegisterWindowMessageW(wide("TaskbarCreated").as_ptr())));
    let inst = GetModuleHandleW(null());
    let cls = wide("DesktopFramesTrayControllerV20");
    let wc = WNDCLASSW {
        style: 0,
        lpfnWndProc: Some(controller_proc),
        cbClsExtra: 0,
        cbWndExtra: 0,
        hInstance: inst,
        hIcon: null_mut(),
        hCursor: LoadCursorW(null_mut(), IDC_ARROW),
        hbrBackground: (COLOR_WINDOW + 1) as HBRUSH,
        lpszMenuName: null(),
        lpszClassName: cls.as_ptr(),
    };
    RegisterClassW(&wc);
    let hwnd = CreateWindowExW(
        WS_EX_TOOLWINDOW | WS_EX_LAYERED,
        cls.as_ptr(),
        wide("桌面收纳格").as_ptr(),
        WS_OVERLAPPED,
        0,
        0,
        0,
        0,
        null_mut(),
        null_mut(),
        inst,
        null(),
    );
    app(|a| a.controller = hwnd as usize);
    if !hwnd.is_null() {
        SetLayeredWindowAttributes(hwnd, 0, 0, LWA_ALPHA);
        set_tray_icon(hwnd, true);
        SetTimer(hwnd, 1, 4000, None);
        SetTimer(hwnd, 2, 5000, None); // one-shot startup update check
    }
}

pub unsafe fn shutdown() {
    let hwnd = app(|a| a.controller as HWND);
    if !hwnd.is_null() {
        KillTimer(hwnd, 1);
        set_tray_icon(hwnd, false);
        DestroyWindow(hwnd);
    }
}

pub unsafe fn hide_all() {
    let handles: Vec<usize> = app(|a| {
        a.hidden = true;
        a.fences
            .iter()
            .filter(|f| f.hwnd != 0)
            .map(|f| f.hwnd)
            .collect()
    });
    for h in handles {
        ShowWindow(h as HWND, SW_HIDE);
    }
}

pub unsafe fn show_all() {
    let handles: Vec<usize> = app(|a| {
        a.hidden = false;
        a.fences
            .iter()
            .filter(|f| f.hwnd != 0)
            .map(|f| f.hwnd)
            .collect()
    });
    for h in handles {
        ShowWindow(h as HWND, SW_SHOWNOACTIVATE);
        lower_fence(h as HWND);
    }
}

/// Checks if WinRust (`rs-desktop`) or Explorer restarted; if the desktop owner changed or
/// windows disappeared, re-creates all fences cleanly under the new desktop owner.
unsafe fn recover_desktop_host() {
    let new_host = desktop_host();
    if new_host.is_null() {
        return;
    }
    let (old_host, need_rebuild) = app(|a| {
        let old = a.host as HWND;
        let broken = a.fences.iter().any(|f| {
            let h = f.hwnd as HWND;
            h.is_null() || IsWindow(h) == 0 || GetWindow(h, GW_OWNER) != new_host
        });
        (old, old != new_host || broken)
    });
    if !need_rebuild {
        // Keep z-order cleanly behind normal apps
        let handles: Vec<usize> = app(|a| a.fences.iter().map(|f| f.hwnd).collect());
        for h in handles {
            if h != 0 {
                lower_fence(h as HWND);
            }
        }
        return;
    }
    let _ = old_host;
    app(|a| a.host = new_host as usize);
    let old_hwnds: Vec<usize> = app(|a| {
        a.fences
            .iter_mut()
            .map(|f| std::mem::replace(&mut f.hwnd, 0))
            .collect()
    });
    for h in old_hwnds {
        if h != 0 && IsWindow(h as HWND) != 0 {
            let mut cls = [0u16; 80];
            let n = GetClassNameW(h as HWND, cls.as_mut_ptr(), cls.len() as i32);
            if n > 0 && String::from_utf16_lossy(&cls[..n as usize]) == FRAME_CLASS {
                DestroyWindow(h as HWND);
            }
        }
    }
    let count = app(|a| a.fences.len());
    for i in 0..count {
        fence::show_fence(i);
    }
}

unsafe fn show_tray_menu(hwnd: HWND) {
    let m = CreatePopupMenu();
    let (hidden, prefs) = app(|a| (a.hidden, a.prefs));

    AppendMenuW(m, MF_STRING, 1, wide("新建收纳格").as_ptr());
    AppendMenuW(
        m,
        MF_STRING,
        2,
        wide(if hidden {
            "显示所有收纳格"
        } else {
            "隐藏所有收纳格"
        })
        .as_ptr(),
    );
    AppendMenuW(m, MF_SEPARATOR, 0, null());

    let opacity_sub = CreatePopupMenu();
    for (id, pct, label) in [
        (10usize, 15u8, "极透 (15%)"),
        (11, 25, "清透 (25% · 默认)"),
        (12, 40, "半透 (40%)"),
        (13, 60, "磨砂 (60%)"),
        (14, 80, "柔和 (80%)"),
    ] {
        AppendMenuW(
            opacity_sub,
            MF_STRING | if prefs.opacity_pct == pct { MF_CHECKED } else { 0 },
            id,
            wide(label).as_ptr(),
        );
    }
    AppendMenuW(m, MF_POPUP, opacity_sub as usize, wide("透明度").as_ptr());

    let theme_sub = CreatePopupMenu();
    AppendMenuW(
        theme_sub,
        MF_STRING | if !prefs.dark { MF_CHECKED } else { 0 },
        20,
        wide("浅色玻璃").as_ptr(),
    );
    AppendMenuW(
        theme_sub,
        MF_STRING | if prefs.dark { MF_CHECKED } else { 0 },
        21,
        wide("深色玻璃").as_ptr(),
    );
    AppendMenuW(m, MF_POPUP, theme_sub as usize, wide("外观主题").as_ptr());

    AppendMenuW(
        m,
        MF_STRING | if startup_enabled() { MF_CHECKED } else { 0 },
        30,
        wide("开机自动启动").as_ptr(),
    );
    AppendMenuW(m, MF_SEPARATOR, 0, null());
    let pending = PENDING_UPDATE.with(|p| p.borrow().clone());
    if let Some(ref info) = pending {
        AppendMenuW(
            m,
            MF_STRING,
            40,
            wide(&format!("发现新版本 {}（查看更新…）", info.tag)).as_ptr(),
        );
    } else {
        AppendMenuW(m, MF_STRING, 41, wide("检查更新…").as_ptr());
    }
    AppendMenuW(
        m,
        MF_STRING | MF_GRAYED,
        0,
        wide(&format!("当前版本 v{}", updater::APP_VERSION)).as_ptr(),
    );
    AppendMenuW(m, MF_SEPARATOR, 0, null());
    AppendMenuW(m, MF_STRING, 99, wide("退出").as_ptr());

    let mut pt: POINT = std::mem::zeroed();
    GetCursorPos(&mut pt);
    SetForegroundWindow(hwnd);
    let cmd = TrackPopupMenu(
        m,
        TPM_RETURNCMD | TPM_RIGHTBUTTON,
        pt.x,
        pt.y,
        0,
        hwnd,
        null(),
    ) as usize;
    DestroyMenu(m);
    PostMessageW(hwnd, WM_NULL, 0, 0);

    match cmd {
        1 => fence::create_new_fence(None),
        2 => {
            if hidden {
                show_all();
            } else {
                hide_all();
            }
        }
        10..=14 => {
            let pct = match cmd {
                10 => 15,
                11 => 25,
                12 => 40,
                13 => 60,
                _ => 80,
            };
            app(|a| a.prefs.opacity_pct = pct);
            save_prefs();
            fence::repaint_all();
        }
        20 | 21 => {
            app(|a| a.prefs.dark = cmd == 21);
            save_prefs();
            fence::repaint_all();
        }
        30 => {
            let next = !startup_enabled();
            set_startup(next);
        }
        40 => {
            if let Some(info) = PENDING_UPDATE.with(|p| p.borrow().clone()) {
                prompt_and_upgrade(hwnd, &info);
            }
        }
        41 => {
            updater::check_async(hwnd as usize, true);
        }
        99 => {
            crate::save_all();
            PostQuitMessage(0);
        }
        _ => (),
    }
}

unsafe extern "system" fn controller_proc(
    hwnd: HWND,
    msg: u32,
    w: WPARAM,
    l: LPARAM,
) -> LRESULT {
    if msg == WM_TIMER && w == 1 {
        recover_desktop_host();
        return 0;
    }
    if msg == WM_TIMER && w == 2 {
        KillTimer(hwnd, 2);
        updater::check_async(hwnd as usize, false);
        return 0;
    }
    if msg == updater::WM_UPDATE_RESULT && l != 0 {
        let manual = w != 0;
        let outcome = *Box::from_raw(l as *mut updater::CheckOutcome);
        match outcome {
            updater::CheckOutcome::Available(info) => {
                PENDING_UPDATE.with(|p| *p.borrow_mut() = Some(info.clone()));
                if manual {
                    prompt_and_upgrade(hwnd, &info);
                } else {
                    show_update_balloon(hwnd, &info);
                }
            }
            updater::CheckOutcome::UpToDate if manual => {
                MessageBoxW(
                    hwnd,
                    wide(&format!("当前已是最新版本 v{}。", updater::APP_VERSION)).as_ptr(),
                    wide("RustShelf 更新").as_ptr(),
                    MB_OK | MB_ICONINFORMATION,
                );
            }
            updater::CheckOutcome::Error(err) if manual => {
                MessageBoxW(
                    hwnd,
                    wide(&format!("检查更新失败：{err}")).as_ptr(),
                    wide("RustShelf 更新").as_ptr(),
                    MB_OK | MB_ICONWARNING,
                );
            }
            _ => (),
        }
        return 0;
    }
    if msg == CALLBACK {
        match l as u32 {
            WM_RBUTTONUP | WM_CONTEXTMENU => show_tray_menu(hwnd),
            NIN_BALLOONUSERCLICK => {
                if let Some(info) = PENDING_UPDATE.with(|p| p.borrow().clone()) {
                    prompt_and_upgrade(hwnd, &info);
                }
            }
            WM_LBUTTONDBLCLK => {
                if app(|a| a.fences.is_empty()) {
                    fence::create_new_fence(None);
                } else {
                    show_all();
                }
            }
            _ => (),
        }
        return 0;
    }
    if msg == TASKBAR_MSG.with(|v| v.get()) && msg != 0 {
        set_tray_icon(hwnd, true);
        return 0;
    }
    DefWindowProcW(hwnd, msg, w, l)
}
