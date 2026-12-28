//! Zero-dependency in-app updater via Windows WinHTTP (`winhttp.dll`).
//! Checks GitHub Releases (`shiscool/RustShelf`), shows release notes before upgrading,
//! downloads `RustShelf.exe` locally, and swaps + restarts in place.

use crate::{model::px, surface::wide};
use std::{
    ffi::c_void,
    fs,
    os::windows::process::CommandExt,
    path::{Path, PathBuf},
    process::Command,
    ptr::{null, null_mut},
};
use windows_sys::Win32::{
    Foundation::*,
    Graphics::Gdi::*,
    System::LibraryLoader::GetModuleHandleW,
    UI::{HiDpi::GetDpiForWindow, WindowsAndMessaging::*},
};

pub const APP_VERSION: &str = env!("CARGO_PKG_VERSION");
pub const WM_UPDATE_RESULT: u32 = WM_APP + 50;

const REPO_MANIFEST_URL: &str =
    "https://raw.githubusercontent.com/shiscool/RustShelf/main/latest.json";
const REPO_LATEST_API: &str = "https://api.github.com/repos/shiscool/RustShelf/releases/latest";
const CREATE_NO_WINDOW: u32 = 0x0800_0000;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ReleaseInfo {
    pub version: String,      // e.g. "1.1.0"
    pub tag: String,          // e.g. "v1.1.0"
    pub notes: String,        // full release changelog
    pub download_url: String, // direct URL to RustShelf.exe
}

#[derive(Debug)]
pub enum CheckOutcome {
    Available(ReleaseInfo),
    UpToDate,
    Error(String),
}

// ---------- Semver & Lightweight JSON Parsing ----------

pub fn parse_semver(s: &str) -> Option<(u32, u32, u32)> {
    let trimmed = s.trim().trim_start_matches(['v', 'V']);
    let core = trimmed.split(['-', '+']).next()?;
    let mut parts = core.split('.');
    let maj = parts.next()?.parse().ok()?;
    let min = parts.next().unwrap_or("0").parse().ok()?;
    let pat = parts.next().unwrap_or("0").parse().ok()?;
    Some((maj, min, pat))
}

pub fn is_newer(remote: &str, current: &str) -> bool {
    match (parse_semver(remote), parse_semver(current)) {
        (Some(r), Some(c)) => r > c,
        _ => false,
    }
}

fn unescape_json_str(raw: &str) -> String {
    let mut out = String::with_capacity(raw.len());
    let mut chars = raw.chars().peekable();
    while let Some(c) = chars.next() {
        if c != '\\' {
            out.push(c);
            continue;
        }
        match chars.next() {
            Some('n') => out.push('\n'),
            Some('r') => out.push('\r'),
            Some('t') => out.push('\t'),
            Some('"') => out.push('"'),
            Some('\\') => out.push('\\'),
            Some('/') => out.push('/'),
            Some('u') => {
                let mut hex = String::with_capacity(4);
                for _ in 0..4 {
                    if let Some(h) = chars.next() {
                        hex.push(h);
                    }
                }
                if let Ok(code) = u32::from_str_radix(&hex, 16) {
                    if let Some(ch) = char::from_u32(code) {
                        out.push(ch);
                    }
                }
            }
            Some(other) => out.push(other),
            None => break,
        }
    }
    out
}

fn find_json_string_after(json: &str, key: &str, start_pos: usize) -> Option<(String, usize)> {
    let needle = format!("\"{key}\"");
    let slice = json.get(start_pos..)?;
    let key_idx = slice.find(&needle)?;
    let mut i = start_pos + key_idx + needle.len();
    let bytes = json.as_bytes();
    while i < bytes.len() && matches!(bytes[i], b' ' | b'\t' | b'\r' | b'\n' | b':') {
        i += 1;
    }
    if i >= bytes.len() || bytes[i] != b'"' {
        return None;
    }
    i += 1;
    let val_start = i;
    while i < bytes.len() {
        if bytes[i] == b'\\' {
            i += 2;
            continue;
        }
        if bytes[i] == b'"' {
            let raw = &json[val_start..i];
            return Some((unescape_json_str(raw), i + 1));
        }
        i += 1;
    }
    None
}

pub fn parse_release_json(json: &str) -> Option<ReleaseInfo> {
    let (tag, _) = find_json_string_after(json, "tag_name", 0)?;
    let version = tag.trim().trim_start_matches(['v', 'V']).to_string();
    let notes = find_json_string_after(json, "body", 0)
        .map(|(s, _)| s)
        .unwrap_or_default();

    // Find browser_download_url ending with .exe (matches RustShelf.exe or RustShelf-vX.Y.Z.exe)
    let mut pos = 0;
    let mut exe_url = None;
    while let Some((url, next)) = find_json_string_after(json, "browser_download_url", pos) {
        let lower = url.to_ascii_lowercase();
        if lower.ends_with(".exe") && lower.contains("rustshelf") {
            exe_url = Some(url);
            break;
        }
        pos = next;
    }
    let download_url = exe_url?;
    Some(ReleaseInfo {
        version,
        tag,
        notes,
        download_url,
    })
}

// ---------- WinHTTP HTTPS Client ----------

const WINHTTP_ACCESS_TYPE_AUTOMATIC_PROXY: u32 = 4;
const WINHTTP_FLAG_SECURE: u32 = 0x0080_0000;
const WINHTTP_QUERY_STATUS_CODE: u32 = 19;
const WINHTTP_QUERY_FLAG_NUMBER: u32 = 0x2000_0000;

#[repr(C)]
struct URL_COMPONENTS {
    dw_struct_size: u32,
    lpsz_scheme: *mut u16,
    dw_scheme_length: u32,
    n_scheme: i32,
    lpsz_host_name: *mut u16,
    dw_host_name_length: u32,
    n_port: u16,
    lpsz_user_name: *mut u16,
    dw_user_name_length: u32,
    lpsz_password: *mut u16,
    dw_password_length: u32,
    lpsz_url_path: *mut u16,
    dw_url_path_length: u32,
    lpsz_extra_info: *mut u16,
    dw_extra_info_length: u32,
}

#[link(name = "winhttp")]
extern "system" {
    fn WinHttpOpen(
        agent: *const u16,
        access_type: u32,
        proxy: *const u16,
        proxy_bypass: *const u16,
        flags: u32,
    ) -> *mut c_void;
    fn WinHttpSetTimeouts(
        handle: *mut c_void,
        resolve: i32,
        connect: i32,
        send: i32,
        receive: i32,
    ) -> i32;
    fn WinHttpCrackUrl(
        url: *const u16,
        url_len: u32,
        flags: u32,
        components: *mut URL_COMPONENTS,
    ) -> i32;
    fn WinHttpConnect(
        session: *mut c_void,
        server_name: *const u16,
        server_port: u16,
        reserved: u32,
    ) -> *mut c_void;
    fn WinHttpOpenRequest(
        connect: *mut c_void,
        verb: *const u16,
        object_name: *const u16,
        version: *const u16,
        referrer: *const u16,
        accept_types: *const *const u16,
        flags: u32,
    ) -> *mut c_void;
    fn WinHttpSendRequest(
        request: *mut c_void,
        headers: *const u16,
        headers_len: u32,
        optional: *const c_void,
        optional_len: u32,
        total_len: u32,
        context: usize,
    ) -> i32;
    fn WinHttpReceiveResponse(request: *mut c_void, reserved: *mut c_void) -> i32;
    fn WinHttpQueryHeaders(
        request: *mut c_void,
        info_level: u32,
        name: *const u16,
        buffer: *mut c_void,
        buffer_len: *mut u32,
        index: *mut u32,
    ) -> i32;
    fn WinHttpQueryDataAvailable(request: *mut c_void, bytes_avail: *mut u32) -> i32;
    fn WinHttpReadData(
        request: *mut c_void,
        buffer: *mut c_void,
        to_read: u32,
        bytes_read: *mut u32,
    ) -> i32;
    fn WinHttpCloseHandle(handle: *mut c_void) -> i32;
}

fn http_get(url: &str, timeout_ms: i32, accept: &str) -> Result<Vec<u8>, String> {
    unsafe {
        let agent = wide(&format!("RustShelf/{APP_VERSION}"));
        let session = WinHttpOpen(
            agent.as_ptr(),
            WINHTTP_ACCESS_TYPE_AUTOMATIC_PROXY,
            null(),
            null(),
            0,
        );
        if session.is_null() {
            return Err("无法初始化网络会话".into());
        }
        WinHttpSetTimeouts(session, timeout_ms, timeout_ms, timeout_ms, timeout_ms);

        let wurl = wide(url);
        let mut host_buf = [0u16; 256];
        let mut path_buf = [0u16; 2048];
        let mut extra_buf = [0u16; 1024];
        let mut uc: URL_COMPONENTS = std::mem::zeroed();
        uc.dw_struct_size = std::mem::size_of::<URL_COMPONENTS>() as u32;
        uc.lpsz_host_name = host_buf.as_mut_ptr();
        uc.dw_host_name_length = host_buf.len() as u32;
        uc.lpsz_url_path = path_buf.as_mut_ptr();
        uc.dw_url_path_length = path_buf.len() as u32;
        uc.lpsz_extra_info = extra_buf.as_mut_ptr();
        uc.dw_extra_info_length = extra_buf.len() as u32;

        if WinHttpCrackUrl(wurl.as_ptr(), 0, 0, &mut uc) == 0 {
            WinHttpCloseHandle(session);
            return Err("无效的下载地址".into());
        }
        let host = String::from_utf16_lossy(&host_buf[..uc.dw_host_name_length as usize]);
        let mut object = String::from_utf16_lossy(&path_buf[..uc.dw_url_path_length as usize]);
        if uc.dw_extra_info_length > 0 {
            object.push_str(&String::from_utf16_lossy(
                &extra_buf[..uc.dw_extra_info_length as usize],
            ));
        }
        if object.is_empty() {
            object.push('/');
        }
        let whost = wide(&host);
        let wobj = wide(&object);
        let port = if uc.n_port == 0 { 443 } else { uc.n_port };
        let conn = WinHttpConnect(session, whost.as_ptr(), port, 0);
        if conn.is_null() {
            WinHttpCloseHandle(session);
            return Err("无法连接到 GitHub 服务器".into());
        }
        let wverb = wide("GET");
        let flags = if uc.n_scheme == 2 || port == 443 {
            WINHTTP_FLAG_SECURE
        } else {
            0
        };
        let req = WinHttpOpenRequest(
            conn,
            wverb.as_ptr(),
            wobj.as_ptr(),
            null(),
            null(),
            null(),
            flags,
        );
        if req.is_null() {
            WinHttpCloseHandle(conn);
            WinHttpCloseHandle(session);
            return Err("无法创建网络请求".into());
        }

        let headers = wide(&format!("Accept: {accept}\r\n"));
        let ok = WinHttpSendRequest(
            req,
            headers.as_ptr(),
            u32::MAX,
            null(),
            0,
            0,
            0,
        ) != 0
            && WinHttpReceiveResponse(req, null_mut()) != 0;

        if !ok {
            WinHttpCloseHandle(req);
            WinHttpCloseHandle(conn);
            WinHttpCloseHandle(session);
            return Err("网络请求超时或无法访问 GitHub".into());
        }

        let mut status: u32 = 0;
        let mut status_sz = std::mem::size_of::<u32>() as u32;
        WinHttpQueryHeaders(
            req,
            WINHTTP_QUERY_STATUS_CODE | WINHTTP_QUERY_FLAG_NUMBER,
            null(),
            &mut status as *mut _ as *mut c_void,
            &mut status_sz,
            null_mut(),
        );
        if status != 200 {
            WinHttpCloseHandle(req);
            WinHttpCloseHandle(conn);
            WinHttpCloseHandle(session);
            return Err(format!("服务器返回 HTTP {status}"));
        }

        let mut data = Vec::new();
        loop {
            let mut avail: u32 = 0;
            if WinHttpQueryDataAvailable(req, &mut avail) == 0 || avail == 0 {
                break;
            }
            let start = data.len();
            data.resize(start + avail as usize, 0);
            let mut read: u32 = 0;
            if WinHttpReadData(
                req,
                data[start..].as_mut_ptr() as *mut c_void,
                avail,
                &mut read,
            ) == 0
                || read == 0
            {
                data.truncate(start);
                break;
            }
            data.truncate(start + read as usize);
        }

        WinHttpCloseHandle(req);
        WinHttpCloseHandle(conn);
        WinHttpCloseHandle(session);
        Ok(data)
    }
}

pub fn check_latest_sync() -> CheckOutcome {
    // 1. Prefer raw.githubusercontent.com CDN manifest (no 60/hr GitHub API rate limit on shared/VPN IPs)
    let text_res = http_get(REPO_MANIFEST_URL, 8000, "application/json")
        .or_else(|_| http_get(REPO_LATEST_API, 8000, "application/vnd.github+json"));
    match text_res {
        Ok(bytes) => {
            let text = String::from_utf8_lossy(&bytes);
            let Some(info) = parse_release_json(&text) else {
                return CheckOutcome::Error("无法解析最新版本信息".into());
            };
            if is_newer(&info.version, APP_VERSION) {
                CheckOutcome::Available(info)
            } else {
                CheckOutcome::UpToDate
            }
        }
        Err(e) => CheckOutcome::Error(e),
    }
}

/// Checks for updates asynchronously and posts `WM_UPDATE_RESULT` to `controller`.
pub fn check_async(controller: usize, manual: bool) {
    std::thread::spawn(move || {
        let outcome = check_latest_sync();
        let boxed = Box::into_raw(Box::new(outcome)) as LPARAM;
        unsafe {
            PostMessageW(controller as HWND, WM_UPDATE_RESULT, usize::from(manual), boxed);
        }
    });
}

// ---------- Update Preview Dialog ----------

struct UpdateDlgData {
    info: ReleaseInfo,
    font: HFONT,
    bold_font: HFONT,
}

unsafe fn create_ui_font(height_px: i32, bold: bool) -> HFONT {
    let mut lf: LOGFONTW = std::mem::zeroed();
    lf.lfHeight = -height_px;
    lf.lfWeight = if bold { FW_SEMIBOLD as i32 } else { FW_NORMAL as i32 };
    lf.lfQuality = CLEARTYPE_QUALITY as u8;
    let face = wide("Microsoft YaHei UI");
    lf.lfFaceName[..face.len()].copy_from_slice(&face);
    CreateFontIndirectW(&lf)
}

unsafe extern "system" fn update_dlg_proc(
    hwnd: HWND,
    msg: u32,
    w: WPARAM,
    l: LPARAM,
) -> isize {
    match msg {
        WM_INITDIALOG => {
            let data = &mut *(l as *mut UpdateDlgData);
            SetWindowLongPtrW(hwnd, GWLP_USERDATA, l);
            let dpi = GetDpiForWindow(hwnd).clamp(96, 480);
            let inst = GetModuleHandleW(null());

            let dlg_w = px(460, dpi);
            let dlg_h = px(360, dpi);
            let screen_w = GetSystemMetrics(SM_CXSCREEN);
            let screen_h = GetSystemMetrics(SM_CYSCREEN);
            SetWindowPos(
                hwnd,
                HWND_TOPMOST,
                (screen_w - dlg_w) / 2,
                (screen_h - dlg_h) / 2,
                dlg_w,
                dlg_h,
                SWP_SHOWWINDOW,
            );
            // Release topmost after bringing to front
            SetWindowPos(
                hwnd,
                HWND_NOTOPMOST,
                0,
                0,
                0,
                0,
                SWP_NOMOVE | SWP_NOSIZE,
            );

            let mut rc: RECT = std::mem::zeroed();
            GetClientRect(hwnd, &mut rc);
            let cw = rc.right - rc.left;
            let ch = rc.bottom - rc.top;
            let pad = px(16, dpi);

            data.bold_font = create_ui_font(px(15, dpi), true);
            data.font = create_ui_font(px(13, dpi), false);

            let header_text = format!(
                "发现新版本 {}（当前版本 v{}）",
                data.info.tag, APP_VERSION
            );
            let header = CreateWindowExW(
                0,
                wide("STATIC").as_ptr(),
                wide(&header_text).as_ptr(),
                WS_CHILD | WS_VISIBLE,
                pad,
                pad,
                cw - pad * 2,
                px(24, dpi),
                hwnd,
                null_mut(),
                inst,
                null(),
            );
            SendMessageW(header, WM_SETFONT, data.bold_font as usize, 1);

            let sub = CreateWindowExW(
                0,
                wide("STATIC").as_ptr(),
                wide("更新内容：").as_ptr(),
                WS_CHILD | WS_VISIBLE,
                pad,
                pad + px(28, dpi),
                cw - pad * 2,
                px(20, dpi),
                hwnd,
                null_mut(),
                inst,
                null(),
            );
            SendMessageW(sub, WM_SETFONT, data.font as usize, 1);

            let normalized_notes = if data.info.notes.trim().is_empty() {
                "修复问题并优化体验。".to_string()
            } else {
                data.info
                    .notes
                    .replace("\r\n", "\n")
                    .replace('\n', "\r\n")
            };
            let edit_top = pad + px(52, dpi);
            let btn_h = px(32, dpi);
            let edit_h = (ch - edit_top - btn_h - pad * 2).max(px(120, dpi));
            let edit = CreateWindowExW(
                WS_EX_CLIENTEDGE,
                wide("EDIT").as_ptr(),
                wide(&normalized_notes).as_ptr(),
                WS_CHILD
                    | WS_VISIBLE
                    | WS_VSCROLL
                    | ES_MULTILINE as u32
                    | ES_READONLY as u32
                    | ES_AUTOVSCROLL as u32,
                pad,
                edit_top,
                cw - pad * 2,
                edit_h,
                hwnd,
                100 as _,
                inst,
                null(),
            );
            SendMessageW(edit, WM_SETFONT, data.font as usize, 1);

            let btn_y = ch - pad - btn_h;
            let cancel_w = px(96, dpi);
            let ok_w = px(138, dpi);
            let ok_btn = CreateWindowExW(
                0,
                wide("BUTTON").as_ptr(),
                wide("立即更新并重启").as_ptr(),
                WS_CHILD | WS_VISIBLE | WS_TABSTOP | BS_DEFPUSHBUTTON as u32,
                cw - pad - cancel_w - px(10, dpi) - ok_w,
                btn_y,
                ok_w,
                btn_h,
                hwnd,
                1 as _,
                inst,
                null(),
            );
            let cancel_btn = CreateWindowExW(
                0,
                wide("BUTTON").as_ptr(),
                wide("稍后再说").as_ptr(),
                WS_CHILD | WS_VISIBLE | WS_TABSTOP,
                cw - pad - cancel_w,
                btn_y,
                cancel_w,
                btn_h,
                hwnd,
                2 as _,
                inst,
                null(),
            );
            SendMessageW(ok_btn, WM_SETFONT, data.font as usize, 1);
            SendMessageW(cancel_btn, WM_SETFONT, data.font as usize, 1);
            1
        }
        WM_COMMAND => match w & 0xFFFF {
            1 => {
                EndDialog(hwnd, 1);
                1
            }
            2 => {
                EndDialog(hwnd, 0);
                1
            }
            _ => 0,
        },
        WM_CLOSE => {
            EndDialog(hwnd, 0);
            1
        }
        WM_DESTROY => {
            let ptr = GetWindowLongPtrW(hwnd, GWLP_USERDATA) as *mut UpdateDlgData;
            if !ptr.is_null() {
                if !(*ptr).font.is_null() {
                    DeleteObject((*ptr).font as _);
                    (*ptr).font = null_mut();
                }
                if !(*ptr).bold_font.is_null() {
                    DeleteObject((*ptr).bold_font as _);
                    (*ptr).bold_font = null_mut();
                }
            }
            0
        }
        _ => 0,
    }
}

/// Displays the release notes dialog and returns `true` if the user chose to upgrade now.
pub unsafe fn show_update_dialog(owner: HWND, info: &ReleaseInfo) -> bool {
    let mut bytes = Vec::<u8>::new();
    let style: u32 = WS_POPUP | WS_CAPTION | WS_SYSMENU | DS_MODALFRAME as u32;
    bytes.extend(style.to_le_bytes());
    bytes.extend(0u32.to_le_bytes());
    for v in [0u16, 0, 0, 260, 190, 0, 0] {
        bytes.extend(v.to_le_bytes());
    }
    for v in wide("RustShelf 软件更新") {
        bytes.extend(v.to_le_bytes());
    }
    let mut aligned = vec![0u32; (bytes.len() + 3) / 4];
    std::ptr::copy_nonoverlapping(bytes.as_ptr(), aligned.as_mut_ptr() as *mut u8, bytes.len());

    let mut data = UpdateDlgData {
        info: info.clone(),
        font: null_mut(),
        bold_font: null_mut(),
    };
    DialogBoxIndirectParamW(
        GetModuleHandleW(null()),
        aligned.as_ptr() as *const DLGTEMPLATE,
        owner,
        Some(update_dlg_proc),
        &mut data as *mut _ as LPARAM,
    ) == 1
}

/// If the current executable has a versioned filename like `RustShelf-v1.1.3.exe`, returns the
/// updated path `RustShelf-<tag>.exe` in the same folder; otherwise keeps `cur_exe` unchanged.
pub fn target_exe_path(cur_exe: &Path, tag: &str) -> PathBuf {
    let name = cur_exe.file_name().and_then(|s| s.to_str()).unwrap_or("");
    let lower = name.to_ascii_lowercase();
    if lower.starts_with("rustshelf-v") && lower.ends_with(".exe") {
        let clean_tag = tag.trim();
        let norm_tag = if clean_tag.starts_with(['v', 'V']) {
            format!("v{}", &clean_tag[1..])
        } else {
            format!("v{clean_tag}")
        };
        cur_exe.with_file_name(format!("RustShelf-{norm_tag}.exe"))
    } else {
        cur_exe.to_path_buf()
    }
}

/// Downloads the new exe and atomically swaps + restarts the running executable in place.
pub unsafe fn download_and_apply(owner: HWND, info: &ReleaseInfo) {
    let Ok(cur_exe) = std::env::current_exe() else {
        MessageBoxW(
            owner,
            wide("无法定位当前程序路径，更新已取消。").as_ptr(),
            wide("RustShelf 更新").as_ptr(),
            MB_OK | MB_ICONWARNING,
        );
        return;
    };

    let bytes = match http_get(&info.download_url, 30_000, "*/*") {
        Ok(b) => b,
        Err(e) => {
            MessageBoxW(
                owner,
                wide(&format!("下载更新失败：{e}\n请稍后重试。")).as_ptr(),
                wide("RustShelf 更新").as_ptr(),
                MB_OK | MB_ICONWARNING,
            );
            return;
        }
    };

    if bytes.len() < 65_536 || &bytes[0..2] != b"MZ" {
        MessageBoxW(
            owner,
            wide("下载的安装文件校验失败，已取消更新。").as_ptr(),
            wide("RustShelf 更新").as_ptr(),
            MB_OK | MB_ICONWARNING,
        );
        return;
    }

    let target_exe = target_exe_path(&cur_exe, &info.tag);
    let new_exe: PathBuf = target_exe.with_extension("new.exe");
    if let Err(e) = fs::write(&new_exe, &bytes) {
        MessageBoxW(
            owner,
            wide(&format!("写入新版本文件失败：{e}\n请确认当前目录具有写入权限。")).as_ptr(),
            wide("RustShelf 更新").as_ptr(),
            MB_OK | MB_ICONWARNING,
        );
        return;
    }

    // Spawn a tiny hidden swapper script that waits for our process to exit, moves the new exe
    // into `target_exe`, removes the old versioned exe if the filename changed, and relaunches.
    let pid = std::process::id();
    let cur_str = cur_exe.to_string_lossy().replace('\'', "''");
    let target_str = target_exe.to_string_lossy().replace('\'', "''");
    let new_str = new_exe.to_string_lossy().replace('\'', "''");
    let cleanup = if target_exe != cur_exe {
        format!(
            "for ($j=0; $j -lt 20; $j++) {{ \
               try {{ if (Test-Path -LiteralPath '{cur_str}') {{ Remove-Item -LiteralPath '{cur_str}' -Force }}; break }} \
               catch {{ Start-Sleep -Milliseconds 250 }} \
             }}; "
        )
    } else {
        String::new()
    };
    let ps_cmd = format!(
        "Wait-Process -Id {pid} -ErrorAction SilentlyContinue; \
         for ($i=0; $i -lt 20; $i++) {{ \
           try {{ Move-Item -LiteralPath '{new_str}' -Destination '{target_str}' -Force; break }} \
           catch {{ Start-Sleep -Milliseconds 250 }} \
         }}; \
         {cleanup}\
         Start-Process -FilePath '{target_str}'"
    );
    let spawned = Command::new("powershell.exe")
        .args([
            "-NoProfile",
            "-WindowStyle",
            "Hidden",
            "-ExecutionPolicy",
            "Bypass",
            "-Command",
            &ps_cmd,
        ])
        .creation_flags(CREATE_NO_WINDOW)
        .spawn();

    if spawned.is_ok() {
        crate::save_all();
        PostQuitMessage(0);
    } else {
        let _ = fs::remove_file(&new_exe);
        MessageBoxW(
            owner,
            wide("无法启动更新替换进程，请稍后重试。").as_ptr(),
            wide("RustShelf 更新").as_ptr(),
            MB_OK | MB_ICONWARNING,
        );
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn semver_comparison_works() {
        assert!(is_newer("v1.1.0", "1.0.0"));
        assert!(is_newer("1.2.0", "1.1.9"));
        assert!(is_newer("2.0.0", "1.9.9"));
        assert!(!is_newer("v1.0.0", "1.0.0"));
        assert!(!is_newer("0.9.5", "1.0.0"));
    }

    #[test]
    fn parses_github_release_json() {
        let sample = r###"{
            "tag_name": "v1.1.0",
            "body": "## 更新内容\r\n- 修复深色字体清晰度\r\n- 新增应用内自动更新",
            "assets": [
                {"name": "RustShelf-v1.1.0-win64.zip", "browser_download_url": "https://github.com/shiscool/RustShelf/releases/download/v1.1.0/RustShelf-v1.1.0-win64.zip"},
                {"name": "RustShelf.exe", "browser_download_url": "https://github.com/shiscool/RustShelf/releases/download/v1.1.0/RustShelf.exe"}
            ]
        }"###;
        let info = parse_release_json(sample).unwrap();
        assert_eq!(info.tag, "v1.1.0");
        assert_eq!(info.version, "1.1.0");
        assert!(info.notes.contains("修复深色字体清晰度"));
        assert!(info.download_url.ends_with("/RustShelf.exe"));
    }

    #[test]
    fn target_exe_path_updates_versioned_filename() {
        assert_eq!(
            target_exe_path(Path::new(r"D:\Tools\RustShelf-v1.1.3.exe"), "v1.1.5"),
            PathBuf::from(r"D:\Tools\RustShelf-v1.1.5.exe")
        );
        assert_eq!(
            target_exe_path(Path::new(r"D:\Tools\RustShelf.exe"), "v1.1.5"),
            PathBuf::from(r"D:\Tools\RustShelf.exe")
        );
    }
}
