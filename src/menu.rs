use crate::{
    model::{px, AppPrefs, SortBy, View},
    paint::draw_text_pargb,
    surface::{argb, rgb, wide, Surface},
};
use std::{
    cell::RefCell,
    ptr::{null, null_mut},
    sync::atomic::{AtomicBool, Ordering},
};
use windows_sys::Win32::{
    Foundation::{HWND, LPARAM, LRESULT, POINT, RECT, WPARAM},
    Graphics::Gdi::{GetMonitorInfoW, MonitorFromPoint, MONITORINFO, MONITOR_DEFAULTTONEAREST},
    System::LibraryLoader::GetModuleHandleW,
    UI::{
        Input::KeyboardAndMouse::{
            TrackMouseEvent, TME_LEAVE, TRACKMOUSEEVENT, VK_ESCAPE,
        },
        Controls::WM_MOUSELEAVE,
        WindowsAndMessaging::*,
    },
};

pub const CMD_PASTE: usize = 40;
pub const CMD_NEW_SHEET: usize = 1;
pub const CMD_DEL_SHEET: usize = 2;
pub const CMD_NEW_FENCE: usize = 3;
pub const CMD_MAP_FOLDER: usize = 4;
pub const CMD_UNMAP_FOLDER: usize = 12;
pub const CMD_VIEW_ICONS: usize = 5;
pub const CMD_VIEW_LIST: usize = 6;
pub const CMD_SIZE_75: usize = 7;
pub const CMD_SIZE_85: usize = 8;
pub const CMD_SIZE_100: usize = 9;
pub const CMD_SIZE_125: usize = 10;
pub const CMD_SORT_NAME: usize = 30;
pub const CMD_SORT_DATE: usize = 31;
pub const CMD_SORT_SIZE: usize = 32;
pub const CMD_SORT_TYPE: usize = 33;
pub const CMD_SORT_ASC: usize = 34;
pub const CMD_SORT_DESC: usize = 35;
pub const CMD_DISSOLVE: usize = 11;

const MENU_CLASS: &str = "DesktopFramesGlassMenuV20";
const SHADOW_DIP: i32 = 12;
const CARD_PAD_Y_DIP: i32 = 7;
const ROW_H_DIP: i32 = 36;
const SEP_H_DIP: i32 = 11;
const MAIN_W_DIP: i32 = 212;
const SUB_W_DIP: i32 = 168;
const CARD_RADIUS_DIP: i32 = 10;

#[derive(Clone)]
struct MenuItem {
    id: usize,
    glyph: &'static str,
    label: &'static str,
    checked: bool,
    separator: bool,
    children: Vec<MenuItem>,
}

impl MenuItem {
    fn action(id: usize, glyph: &'static str, label: &'static str, checked: bool) -> Self {
        Self {
            id,
            glyph,
            label,
            checked,
            separator: false,
            children: Vec::new(),
        }
    }
    fn sep() -> Self {
        Self {
            id: 0,
            glyph: "",
            label: "",
            checked: false,
            separator: true,
            children: Vec::new(),
        }
    }
    fn submenu(glyph: &'static str, label: &'static str, children: Vec<MenuItem>) -> Self {
        Self {
            id: 0,
            glyph,
            label,
            checked: false,
            separator: false,
            children,
        }
    }
}

struct MenuSession {
    dpi: u32,
    dark: bool,
    main_hwnd: usize,
    sub_hwnd: usize,
    main_items: Vec<MenuItem>,
    sub_items: Vec<MenuItem>,
    main_hover: Option<usize>,
    sub_hover: Option<usize>,
    open_sub_row: Option<usize>,
    result: usize,
    done: bool,
}

thread_local! {
    static SESSION: RefCell<Option<MenuSession>> = const { RefCell::new(None) };
}

static CLASS_REGISTERED: AtomicBool = AtomicBool::new(false);

unsafe fn ensure_class() {
    if CLASS_REGISTERED.swap(true, Ordering::Relaxed) {
        return;
    }
    let cls = wide(MENU_CLASS);
    let wc = WNDCLASSEXW {
        cbSize: std::mem::size_of::<WNDCLASSEXW>() as u32,
        style: 0,
        lpfnWndProc: Some(menu_proc),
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

fn measure_card(items: &[MenuItem], card_w_dip: i32, dpi: u32) -> (i32, i32) {
    let w = px(card_w_dip, dpi);
    let pad = px(CARD_PAD_Y_DIP, dpi);
    let mut h = pad * 2;
    for item in items {
        h += px(if item.separator { SEP_H_DIP } else { ROW_H_DIP }, dpi);
    }
    (w, h)
}

fn row_rect(items: &[MenuItem], idx: usize, card_left: i32, card_top: i32, card_w: i32, dpi: u32) -> RECT {
    let mut y = card_top + px(CARD_PAD_Y_DIP, dpi);
    for (k, item) in items.iter().enumerate() {
        let rh = px(if item.separator { SEP_H_DIP } else { ROW_H_DIP }, dpi);
        if k == idx {
            return RECT {
                left: card_left,
                top: y,
                right: card_left + card_w,
                bottom: y + rh,
            };
        }
        y += rh;
    }
    RECT {
        left: card_left,
        top: y,
        right: card_left + card_w,
        bottom: y,
    }
}

fn hit_row(items: &[MenuItem], pt: POINT, card_left: i32, card_top: i32, card_w: i32, dpi: u32) -> Option<usize> {
    if pt.x < card_left || pt.x >= card_left + card_w {
        return None;
    }
    let mut y = card_top + px(CARD_PAD_Y_DIP, dpi);
    for (k, item) in items.iter().enumerate() {
        let rh = px(if item.separator { SEP_H_DIP } else { ROW_H_DIP }, dpi);
        if pt.y >= y && pt.y < y + rh {
            return if item.separator { None } else { Some(k) };
        }
        y += rh;
    }
    None
}

unsafe fn paint_menu_window(
    hwnd: HWND,
    items: &[MenuItem],
    hover: Option<usize>,
    card_w_dip: i32,
    dpi: u32,
    dark: bool,
) {
    let shadow = px(SHADOW_DIP, dpi);
    let (card_w, card_h) = measure_card(items, card_w_dip, dpi);
    let total_w = card_w + shadow * 2;
    let total_h = card_h + shadow * 2;
    let card = RECT {
        left: shadow,
        top: shadow,
        right: shadow + card_w,
        bottom: shadow + card_h,
    };
    let radius = px(CARD_RADIUS_DIP, dpi);
    let mut surf = Surface::new(total_w, total_h);

    // 1. Soft rounded drop shadow
    surf.draw_card_shadow(card, radius, px(10, dpi));

    // 2. Subtle 1px outer border + creamy warm-ivory card fill (matching Image 1!)
    let border_col = if dark {
        argb(255, rgb(62, 65, 74))
    } else {
        argb(255, rgb(228, 225, 218))
    };
    let bg_col = if dark {
        argb(252, rgb(38, 40, 46))
    } else {
        argb(253, rgb(247, 246, 242))
    };
    let hover_col = if dark {
        argb(255, rgb(56, 59, 68))
    } else {
        argb(255, rgb(236, 234, 228))
    };
    let sep_col = if dark {
        argb(255, rgb(60, 63, 72))
    } else {
        argb(255, rgb(232, 229, 223))
    };
    let icon_col = if dark {
        argb(230, rgb(188, 192, 202))
    } else {
        argb(230, rgb(104, 102, 98))
    };
    let text_col = if dark {
        argb(255, rgb(244, 245, 248))
    } else {
        argb(255, rgb(24, 24, 26))
    };
    let tick_col = if dark {
        argb(255, rgb(224, 184, 118))
    } else {
        argb(255, rgb(184, 134, 62))
    };

    surf.fill_round(card, border_col, radius);
    let inner = RECT {
        left: card.left + 1,
        top: card.top + 1,
        right: card.right - 1,
        bottom: card.bottom - 1,
    };
    surf.fill_round(inner, bg_col, (radius - 1).max(1));

    // 3. Rows
    let mut y = card.top + px(CARD_PAD_Y_DIP, dpi);
    let font_px = px(13, dpi) as f32;
    let icon_px = px(15, dpi) as f32;
    let chevron_px = px(11, dpi) as f32;

    for (k, item) in items.iter().enumerate() {
        let rh = px(if item.separator { SEP_H_DIP } else { ROW_H_DIP }, dpi);
        let r = RECT {
            left: card.left,
            top: y,
            right: card.right,
            bottom: y + rh,
        };
        if item.separator {
            let cy = (r.top + r.bottom) / 2;
            surf.fill_round(
                RECT {
                    left: card.left + px(12, dpi),
                    top: cy,
                    right: card.right - px(12, dpi),
                    bottom: cy + 1,
                },
                sep_col,
                0,
            );
            y += rh;
            continue;
        }

        if hover == Some(k) {
            let pad_x = px(6, dpi);
            let pad_y = px(2, dpi);
            surf.fill_round(
                RECT {
                    left: r.left + pad_x,
                    top: r.top + pad_y,
                    right: r.right - pad_x,
                    bottom: r.bottom - pad_y,
                },
                hover_col,
                px(6, dpi),
            );
        }

        // Left glyph icon
        if !item.glyph.is_empty() {
            let ir = RECT {
                left: r.left + px(14, dpi),
                top: r.top,
                right: r.left + px(38, dpi),
                bottom: r.bottom,
            };
            draw_text_pargb(
                &mut surf,
                item.glyph,
                ir,
                icon_col,
                "Segoe Fluent Icons",
                icon_px,
                false,
                false,
                false,
                card,
            );
        }

        // Label text
        let tr = RECT {
            left: r.left + px(44, dpi),
            top: r.top,
            right: r.right - px(32, dpi),
            bottom: r.bottom,
        };
        draw_text_pargb(
            &mut surf,
            item.label,
            tr,
            text_col,
            "Microsoft YaHei UI",
            font_px,
            false,
            true,
            false,
            card,
        );

        // Right checkmark or sleek submenu chevron ">"
        if item.checked {
            let cr = RECT {
                left: r.right - px(32, dpi),
                top: r.top,
                right: r.right - px(12, dpi),
                bottom: r.bottom,
            };
            draw_text_pargb(
                &mut surf,
                "\u{E73E}",
                cr,
                tick_col,
                "Segoe Fluent Icons",
                px(12, dpi) as f32,
                false,
                false,
                false,
                card,
            );
        } else if !item.children.is_empty() {
            let cr = RECT {
                left: r.right - px(30, dpi),
                top: r.top,
                right: r.right - px(12, dpi),
                bottom: r.bottom,
            };
            draw_text_pargb(
                &mut surf,
                "\u{E76C}",
                cr,
                icon_col,
                "Segoe Fluent Icons",
                chevron_px,
                false,
                false,
                false,
                card,
            );
        }

        y += rh;
    }

    surf.present(hwnd);
}

unsafe fn clamp_to_monitor(pt: POINT, w: i32, h: i32) -> (i32, i32) {
    let mon = MonitorFromPoint(pt, MONITOR_DEFAULTTONEAREST);
    let mut mi: MONITORINFO = std::mem::zeroed();
    mi.cbSize = std::mem::size_of::<MONITORINFO>() as u32;
    if !mon.is_null() && GetMonitorInfoW(mon, &mut mi) != 0 {
        let area = mi.rcWork;
        let x = pt.x.clamp(area.left, (area.right - w).max(area.left));
        let y = pt.y.clamp(area.top, (area.bottom - h).max(area.top));
        return (x, y);
    }
    (pt.x, pt.y)
}

unsafe fn open_submenu(row_idx: usize) {
    let info = SESSION.with(|s| {
        let mut b = s.borrow_mut();
        let sess = b.as_mut()?;
        if sess.open_sub_row == Some(row_idx) && sess.sub_hwnd != 0 {
            return None;
        }
        let old_sub = std::mem::replace(&mut sess.sub_hwnd, 0);
        let children = sess.main_items.get(row_idx)?.children.clone();
        if children.is_empty() {
            sess.open_sub_row = None;
            sess.sub_items.clear();
            sess.sub_hover = None;
            return Some((old_sub, None));
        }
        sess.open_sub_row = Some(row_idx);
        sess.sub_items = children.clone();
        sess.sub_hover = None;
        Some((
            old_sub,
            Some((
                sess.main_hwnd as HWND,
                sess.dpi,
                sess.dark,
                sess.main_items.clone(),
                children,
            )),
        ))
    });

    let Some((old_sub, next)) = info else {
        return;
    };
    if old_sub != 0 && IsWindow(old_sub as HWND) != 0 {
        DestroyWindow(old_sub as HWND);
    }
    let Some((main_hwnd, dpi, dark, main_items, sub_items)) = next else {
        return;
    };

    let shadow = px(SHADOW_DIP, dpi);
    let (main_w, _) = measure_card(&main_items, MAIN_W_DIP, dpi);
    let (sub_w, sub_h) = measure_card(&sub_items, SUB_W_DIP, dpi);
    let total_w = sub_w + shadow * 2;
    let total_h = sub_h + shadow * 2;

    let mut mrc: RECT = std::mem::zeroed();
    GetWindowRect(main_hwnd, &mut mrc);
    let rr = row_rect(&main_items, row_idx, shadow, shadow, main_w, dpi);
    let want_right = mrc.left + shadow + main_w - px(4, dpi) - shadow;
    let want_y = mrc.top + rr.top - px(CARD_PAD_Y_DIP, dpi) - shadow;

    // Flip to left side if right side overflows monitor
    let mon = MonitorFromPoint(POINT { x: mrc.left, y: mrc.top }, MONITOR_DEFAULTTONEAREST);
    let mut mi: MONITORINFO = std::mem::zeroed();
    mi.cbSize = std::mem::size_of::<MONITORINFO>() as u32;
    let x = if !mon.is_null()
        && GetMonitorInfoW(mon, &mut mi) != 0
        && want_right + total_w - shadow > mi.rcWork.right
    {
        mrc.left + shadow - sub_w + px(4, dpi) - shadow
    } else {
        want_right
    };
    let (fx, fy) = clamp_to_monitor(POINT { x, y: want_y }, total_w, total_h);

    let sub_hwnd = CreateWindowExW(
        WS_EX_LAYERED | WS_EX_TOPMOST | WS_EX_TOOLWINDOW | WS_EX_NOACTIVATE,
        wide(MENU_CLASS).as_ptr(),
        null(),
        WS_POPUP,
        fx,
        fy,
        total_w,
        total_h,
        main_hwnd,
        null_mut(),
        GetModuleHandleW(null()),
        null(),
    );
    if sub_hwnd.is_null() {
        return;
    }
    SESSION.with(|s| {
        if let Some(sess) = s.borrow_mut().as_mut() {
            sess.sub_hwnd = sub_hwnd as usize;
        }
    });
    paint_menu_window(sub_hwnd, &sub_items, None, SUB_W_DIP, dpi, dark);
    ShowWindow(sub_hwnd, SW_SHOWNOACTIVATE);
}

unsafe fn close_submenu() {
    let old = SESSION.with(|s| {
        let mut b = s.borrow_mut();
        let sess = b.as_mut()?;
        sess.open_sub_row = None;
        sess.sub_items.clear();
        sess.sub_hover = None;
        Some(std::mem::replace(&mut sess.sub_hwnd, 0))
    });
    if let Some(h) = old {
        if h != 0 && IsWindow(h as HWND) != 0 {
            DestroyWindow(h as HWND);
        }
    }
}

unsafe extern "system" fn menu_proc(hwnd: HWND, msg: u32, w: WPARAM, l: LPARAM) -> LRESULT {
    match msg {
        WM_MOUSEACTIVATE => MA_NOACTIVATE as LRESULT,
        WM_MOUSEMOVE => {
            let mut tme = TRACKMOUSEEVENT {
                cbSize: std::mem::size_of::<TRACKMOUSEEVENT>() as u32,
                dwFlags: TME_LEAVE,
                hwndTrack: hwnd,
                dwHoverTime: 0,
            };
            TrackMouseEvent(&mut tme);
            let pt = POINT {
                x: (l as u32 & 0xFFFF) as i16 as i32,
                y: ((l as u32 >> 16) & 0xFFFF) as i16 as i32,
            };
            let action = SESSION.with(|s| {
                let mut b = s.borrow_mut();
                let sess = b.as_mut()?;
                let shadow = px(SHADOW_DIP, sess.dpi);
                if hwnd as usize == sess.main_hwnd {
                    let (cw, _) = measure_card(&sess.main_items, MAIN_W_DIP, sess.dpi);
                    let hit = hit_row(&sess.main_items, pt, shadow, shadow, cw, sess.dpi);
                    if hit != sess.main_hover {
                        sess.main_hover = hit;
                        let has_sub = hit
                            .and_then(|k| sess.main_items.get(k))
                            .is_some_and(|it| !it.children.is_empty());
                        return Some((
                            true,
                            hit,
                            has_sub,
                            sess.main_items.clone(),
                            sess.dpi,
                            sess.dark,
                        ));
                    }
                } else if hwnd as usize == sess.sub_hwnd {
                    let (cw, _) = measure_card(&sess.sub_items, SUB_W_DIP, sess.dpi);
                    let hit = hit_row(&sess.sub_items, pt, shadow, shadow, cw, sess.dpi);
                    if hit != sess.sub_hover {
                        sess.sub_hover = hit;
                        return Some((
                            false,
                            hit,
                            false,
                            sess.sub_items.clone(),
                            sess.dpi,
                            sess.dark,
                        ));
                    }
                }
                None
            });
            if let Some((is_main, hit, has_sub, items, dpi, dark)) = action {
                paint_menu_window(
                    hwnd,
                    &items,
                    hit,
                    if is_main { MAIN_W_DIP } else { SUB_W_DIP },
                    dpi,
                    dark,
                );
                if is_main {
                    if let Some(row) = hit.filter(|_| has_sub) {
                        open_submenu(row);
                    } else if hit.is_some() {
                        close_submenu();
                    }
                }
            }
            0
        }
        WM_MOUSELEAVE => {
            let repaint = SESSION.with(|s| {
                let mut b = s.borrow_mut();
                let sess = b.as_mut()?;
                if hwnd as usize == sess.sub_hwnd && sess.sub_hover.is_some() {
                    sess.sub_hover = None;
                    return Some((false, sess.sub_items.clone(), sess.dpi, sess.dark));
                }
                if hwnd as usize == sess.main_hwnd && sess.open_sub_row.is_none() && sess.main_hover.is_some() {
                    sess.main_hover = None;
                    return Some((true, sess.main_items.clone(), sess.dpi, sess.dark));
                }
                None
            });
            if let Some((is_main, items, dpi, dark)) = repaint {
                paint_menu_window(
                    hwnd,
                    &items,
                    None,
                    if is_main { MAIN_W_DIP } else { SUB_W_DIP },
                    dpi,
                    dark,
                );
            }
            0
        }
        WM_LBUTTONUP => {
            let pt = POINT {
                x: (l as u32 & 0xFFFF) as i16 as i32,
                y: ((l as u32 >> 16) & 0xFFFF) as i16 as i32,
            };
            let picked = SESSION.with(|s| {
                let mut b = s.borrow_mut();
                let sess = b.as_mut()?;
                let shadow = px(SHADOW_DIP, sess.dpi);
                if hwnd as usize == sess.main_hwnd {
                    let (cw, _) = measure_card(&sess.main_items, MAIN_W_DIP, sess.dpi);
                    let k = hit_row(&sess.main_items, pt, shadow, shadow, cw, sess.dpi)?;
                    let item = sess.main_items.get(k)?;
                    if item.children.is_empty() && item.id != 0 {
                        sess.result = item.id;
                        sess.done = true;
                        return Some(true);
                    }
                } else if hwnd as usize == sess.sub_hwnd {
                    let (cw, _) = measure_card(&sess.sub_items, SUB_W_DIP, sess.dpi);
                    let k = hit_row(&sess.sub_items, pt, shadow, shadow, cw, sess.dpi)?;
                    let item = sess.sub_items.get(k)?;
                    if item.id != 0 {
                        sess.result = item.id;
                        sess.done = true;
                        return Some(true);
                    }
                }
                None
            });
            let _ = picked;
            0
        }
        WM_KEYDOWN if w == VK_ESCAPE as usize => {
            SESSION.with(|s| {
                if let Some(sess) = s.borrow_mut().as_mut() {
                    sess.done = true;
                }
            });
            0
        }
        WM_ACTIVATE if (w & 0xFFFF) == 0 => {
            // Focus moved outside our menu & submenu -> dismiss
            let other = l as usize;
            SESSION.with(|s| {
                if let Some(sess) = s.borrow_mut().as_mut() {
                    if other != sess.main_hwnd && other != sess.sub_hwnd {
                        sess.done = true;
                    }
                }
            });
            0
        }
        _ => DefWindowProcW(hwnd, msg, w, l),
    }
}

/// Shows a modern Win11/WinRust-style rounded glass popup menu matching Image 1.
pub unsafe fn show_fence_menu(
    owner: HWND,
    at: POINT,
    dpi: u32,
    prefs: AppPrefs,
    sheet_count: usize,
    is_mirror: bool,
    view: View,
    scale: u32,
    sort: SortBy,
    ascending: bool,
) -> usize {
    ensure_class();

    let mut items = vec![MenuItem::action(CMD_NEW_SHEET, "\u{E710}", "新建 sheet", false)];
    if crate::files::can_paste() {
        items.insert(0, MenuItem::action(CMD_PASTE, "\u{E77F}", "粘贴", false));
    }
    if sheet_count > 1 {
        items.push(MenuItem::action(
            CMD_DEL_SHEET,
            "\u{E74D}",
            "删除这个 sheet",
            false,
        ));
    }
    items.push(MenuItem::action(
        CMD_NEW_FENCE,
        "\u{E710}",
        "新建收纳格",
        false,
    ));
    items.push(MenuItem::sep());
    items.push(MenuItem::action(
        CMD_MAP_FOLDER,
        "\u{E8B7}",
        "映射文件夹…",
        false,
    ));
    if is_mirror {
        items.push(MenuItem::action(
            CMD_UNMAP_FOLDER,
            "\u{E892}",
            "恢复为收纳格",
            false,
        ));
    }
    items.push(MenuItem::sep());
    items.push(MenuItem::action(
        CMD_VIEW_ICONS,
        "\u{E8A9}",
        "图标视图",
        view == View::Icons,
    ));
    items.push(MenuItem::action(
        CMD_VIEW_LIST,
        "\u{EA37}",
        "列表视图",
        view == View::List,
    ));
    items.push(MenuItem::submenu(
        "\u{E740}",
        "图标大小",
        vec![
            MenuItem::action(CMD_SIZE_75, "\u{E740}", "小图标", scale == 75),
            MenuItem::action(CMD_SIZE_85, "\u{E740}", "紧凑", scale == 85),
            MenuItem::action(CMD_SIZE_100, "\u{E740}", "中图标", scale == 100),
            MenuItem::action(CMD_SIZE_125, "\u{E740}", "大图标", scale == 125),
        ],
    ));
    items.push(MenuItem::submenu(
        "\u{E8CB}",
        "排序方式",
        vec![
            MenuItem::action(CMD_SORT_NAME, "\u{E8D2}", "按名称排列", sort == SortBy::Name),
            MenuItem::action(CMD_SORT_DATE, "\u{E787}", "按日期排列", sort == SortBy::Date),
            MenuItem::action(CMD_SORT_SIZE, "\u{E9D9}", "按大小排列", sort == SortBy::Size),
            MenuItem::action(CMD_SORT_TYPE, "\u{E8A5}", "按类型排列", sort == SortBy::Type),
            MenuItem::sep(),
            MenuItem::action(CMD_SORT_ASC, "\u{E74A}", "升序", ascending),
            MenuItem::action(CMD_SORT_DESC, "\u{E74B}", "降序", !ascending),
        ],
    ));
    items.push(MenuItem::sep());
    items.push(MenuItem::action(CMD_DISSOLVE, "\u{E74D}", "解散格子", false));

    let shadow = px(SHADOW_DIP, dpi);
    let (card_w, card_h) = measure_card(&items, MAIN_W_DIP, dpi);
    let total_w = card_w + shadow * 2;
    let total_h = card_h + shadow * 2;
    let (x, y) = clamp_to_monitor(
        POINT {
            x: at.x - shadow,
            y: at.y - shadow,
        },
        total_w,
        total_h,
    );

    let main_hwnd = CreateWindowExW(
        WS_EX_LAYERED | WS_EX_TOPMOST | WS_EX_TOOLWINDOW,
        wide(MENU_CLASS).as_ptr(),
        null(),
        WS_POPUP,
        x,
        y,
        total_w,
        total_h,
        owner,
        null_mut(),
        GetModuleHandleW(null()),
        null(),
    );
    if main_hwnd.is_null() {
        return 0;
    }

    SESSION.with(|s| {
        *s.borrow_mut() = Some(MenuSession {
            dpi,
            dark: prefs.dark,
            main_hwnd: main_hwnd as usize,
            sub_hwnd: 0,
            main_items: items.clone(),
            sub_items: Vec::new(),
            main_hover: None,
            sub_hover: None,
            open_sub_row: None,
            result: 0,
            done: false,
        });
    });

    paint_menu_window(main_hwnd, &items, None, MAIN_W_DIP, dpi, prefs.dark);
    ShowWindow(main_hwnd, SW_SHOW);
    SetForegroundWindow(main_hwnd);

    let mut msg: MSG = std::mem::zeroed();
    loop {
        let done = SESSION.with(|s| s.borrow().as_ref().is_none_or(|sess| sess.done));
        if done {
            break;
        }
        if GetMessageW(&mut msg, null_mut(), 0, 0) <= 0 {
            PostQuitMessage(msg.wParam as i32);
            break;
        }
        // Clicking outside both menu windows dismisses the menu cleanly
        if matches!(
            msg.message,
            WM_LBUTTONDOWN | WM_RBUTTONDOWN | WM_MBUTTONDOWN | WM_NCLBUTTONDOWN | WM_NCRBUTTONDOWN
        ) {
            let inside = SESSION.with(|s| {
                s.borrow().as_ref().is_some_and(|sess| {
                    msg.hwnd as usize == sess.main_hwnd || msg.hwnd as usize == sess.sub_hwnd
                })
            });
            if !inside {
                SESSION.with(|s| {
                    if let Some(sess) = s.borrow_mut().as_mut() {
                        sess.done = true;
                    }
                });
                break;
            }
        }
        TranslateMessage(&msg);
        DispatchMessageW(&msg);
    }

    let (result, sub_hwnd) = SESSION.with(|s| {
        s.borrow_mut()
            .take()
            .map(|sess| (sess.result, sess.sub_hwnd))
            .unwrap_or((0, 0))
    });
    if sub_hwnd != 0 && IsWindow(sub_hwnd as HWND) != 0 {
        DestroyWindow(sub_hwnd as HWND);
    }
    if IsWindow(main_hwnd) != 0 {
        DestroyWindow(main_hwnd);
    }
    result
}
