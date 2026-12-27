use crate::{
    model::*,
    surface::{argb, rgb, wide, Surface},
};
use std::{
    cell::RefCell,
    collections::HashMap,
    path::Path,
    ptr::null_mut,
};
use windows_sys::Win32::{
    Foundation::{HWND, POINT, RECT},
    Graphics::{Gdi::*, GdiPlus::*},
    UI::{
        Controls::ImageList_GetIcon,
        Shell::{
            SHGetFileInfoW, SHGetImageList, SHFILEINFOW, SHGFI_ICON, SHGFI_LARGEICON,
            SHGFI_SYSICONINDEX, SHIL_EXTRALARGE, SHIL_LARGE,
        },
        WindowsAndMessaging::{DestroyIcon, GetClientRect, GetIconInfo, HICON, ICONINFO},
    },
};

const PIXEL_FORMAT_32BPP_ARGB: i32 = 0x0026_200A;
const PIXEL_FORMAT_32BPP_PARGB: i32 = 0x000E_200B;

thread_local! {
    static GDIPLUS_TOKEN: RefCell<usize> = const { RefCell::new(0) };
    static ICON_CACHE: RefCell<HashMap<(i32, i32), Vec<u32>>> = RefCell::new(HashMap::new());
    static SYS_INDEX_CACHE: RefCell<HashMap<String, i32>> = RefCell::new(HashMap::new());
}

pub unsafe fn init_gdiplus() {
    let input = GdiplusStartupInput {
        GdiplusVersion: 1,
        DebugEventCallback: 0,
        SuppressBackgroundThread: 0,
        SuppressExternalCodecs: 0,
    };
    let mut token = 0;
    if GdiplusStartup(&mut token, &input, null_mut()) == 0 {
        GDIPLUS_TOKEN.with(|t| *t.borrow_mut() = token);
    }
}

pub unsafe fn shutdown_gdiplus() {
    ICON_CACHE.with(|c| c.borrow_mut().clear());
    SYS_INDEX_CACHE.with(|c| c.borrow_mut().clear());
    let token = GDIPLUS_TOKEN.with(|t| t.replace(0));
    if token != 0 {
        GdiplusShutdown(token);
    }
}

pub struct Palette {
    pub body: u32,
    pub tab_inactive: u32,
    pub tab_active: u32,
    pub tab_indicator: u32,
    pub line: u32,
    pub text: u32,
    pub text_inactive: u32,
    pub dim: u32,
    pub sel: u32,
    pub accent: u32,
}

pub fn palette(prefs: AppPrefs) -> Palette {
    let body_a = ((prefs.opacity_pct as u32 * 255) / 100).clamp(24, 245) as u8;
    if prefs.dark {
        Palette {
            body: argb(body_a, rgb(22, 24, 30)),
            tab_inactive: argb((body_a / 2).clamp(28, 85), rgb(16, 18, 24)),
            tab_active: argb((body_a.saturating_add(115)).clamp(155, 225), rgb(24, 27, 34)),
            tab_indicator: argb(240, rgb(120, 180, 255)),
            line: argb(52, rgb(255, 255, 255)),
            text: argb(255, rgb(248, 249, 252)),
            text_inactive: argb(210, rgb(222, 226, 236)),
            dim: argb(215, rgb(224, 228, 238)),
            sel: argb(76, rgb(255, 255, 255)),
            accent: argb(255, rgb(96, 165, 250)),
        }
    } else {
        // Soft warm-frosted translucent glass matching WinRust's panel
        Palette {
            body: argb(body_a, rgb(244, 241, 236)),
            tab_inactive: argb((body_a / 2).clamp(18, 56), rgb(0, 0, 0)),
            tab_active: argb((body_a.saturating_add(105)).clamp(150, 232), rgb(255, 255, 255)),
            tab_indicator: argb(230, rgb(186, 134, 62)),
            line: argb((body_a.saturating_add(45)).clamp(70, 155), rgb(255, 255, 255)),
            text: argb(255, rgb(22, 22, 24)),
            text_inactive: argb(185, rgb(58, 56, 54)),
            dim: argb(210, rgb(76, 74, 72)),
            sel: argb(52, rgb(24, 24, 28)),
            accent: argb(255, rgb(0, 120, 212)),
        }
    }
}

/// Renders crisp true-alpha text onto a 32bpp PARGB GDI+ bitmap (avoiding the GDI+ HDC white-text alpha bug!)
/// and composites it onto `surf`.
pub unsafe fn draw_text_pargb(
    surf: &mut Surface,
    text: &str,
    rect: RECT,
    argb_color: u32,
    face: &str,
    font_px: f32,
    bold: bool,
    align_left: bool,
    wrap: bool,
    clip: RECT,
) {
    let w = (rect.right - rect.left).max(1);
    let h = (rect.bottom - rect.top).max(1);
    let mut buf = vec![0u32; (w * h) as usize];
    let mut bmp = null_mut();
    if GdipCreateBitmapFromScan0(
        w,
        h,
        w * 4,
        PIXEL_FORMAT_32BPP_PARGB,
        buf.as_mut_ptr() as *mut u8,
        &mut bmp,
    ) != 0
        || bmp.is_null()
    {
        return;
    }
    let mut g = null_mut();
    if GdipGetImageGraphicsContext(bmp as _, &mut g) == 0 && !g.is_null() {
        GdipSetTextRenderingHint(g, TextRenderingHintAntiAlias);
        GdipSetSmoothingMode(g, SmoothingModeHighQuality);

        let family_name = wide(face);
        let mut family = null_mut();
        if GdipCreateFontFamilyFromName(family_name.as_ptr(), null_mut(), &mut family) != 0
            || family.is_null()
        {
            let fallback = wide("Segoe UI");
            GdipCreateFontFamilyFromName(fallback.as_ptr(), null_mut(), &mut family);
        }
        let mut font = null_mut();
        if !family.is_null() {
            let style = if bold { FontStyleBold } else { FontStyleRegular };
            GdipCreateFont(family, font_px, style, UnitPixel, &mut font);
        }
        let mut brush = null_mut();
        GdipCreateSolidFill(argb_color, &mut brush);
        let mut fmt = null_mut();
        GdipCreateStringFormat(
            if wrap {
                0x0000_2000 // StringFormatFlagsLineLimit: never draw a half-clipped bottom line
            } else {
                StringFormatFlagsNoWrap as i32
            },
            0,
            &mut fmt,
        );
        if !fmt.is_null() {
            GdipSetStringFormatAlign(
                fmt,
                if align_left {
                    StringAlignmentNear
                } else {
                    StringAlignmentCenter
                },
            );
            GdipSetStringFormatLineAlign(
                fmt,
                if wrap {
                    StringAlignmentNear
                } else {
                    StringAlignmentCenter
                },
            );
            GdipSetStringFormatTrimming(fmt, StringTrimmingEllipsisCharacter);
        }
        if !font.is_null() && !brush.is_null() {
            let wtext: Vec<u16> = text.encode_utf16().collect();
            let layout = RectF {
                X: 0.0,
                Y: 0.0,
                Width: w as f32,
                Height: h as f32,
            };
            GdipDrawString(
                g,
                wtext.as_ptr(),
                wtext.len() as i32,
                font,
                &layout,
                fmt,
                brush as _,
            );
        }
        if !fmt.is_null() {
            GdipDeleteStringFormat(fmt);
        }
        if !brush.is_null() {
            GdipDeleteBrush(brush as _);
        }
        if !font.is_null() {
            GdipDeleteFont(font);
        }
        if !family.is_null() {
            GdipDeleteFontFamily(family);
        }
        GdipDeleteGraphics(g);
    }
    GdipDisposeImage(bmp as _);
    surf.over_premultiplied_clipped(&buf, w, h, rect.left, rect.top, clip);
}

/// Draws text with a subtle contrast shadow/halo so it stays readable over varying wallpapers
/// without making thin CJK strokes look fuzzy or blocky.
unsafe fn draw_text_with_shadow(
    surf: &mut Surface,
    text: &str,
    rect: RECT,
    argb_color: u32,
    dark_mode: bool,
    with_shadow: bool,
    font_px: f32,
    bold: bool,
    align_left: bool,
    wrap: bool,
    clip: RECT,
) {
    if with_shadow {
        let shadow_col = if dark_mode {
            argb(76, rgb(0, 0, 0))
        } else {
            argb(90, rgb(255, 255, 255))
        };
        let sr = RECT {
            left: rect.left,
            top: rect.top + 1,
            right: rect.right,
            bottom: rect.bottom + 1,
        };
        draw_text_pargb(
            surf,
            text,
            sr,
            shadow_col,
            "Microsoft YaHei UI",
            font_px,
            bold,
            align_left,
            wrap,
            clip,
        );
    }
    draw_text_pargb(
        surf,
        text,
        rect,
        argb_color,
        "Microsoft YaHei UI",
        font_px,
        bold,
        align_left,
        wrap,
        clip,
    );
}

unsafe fn sys_icon_index(path: &Path) -> Option<i32> {
    let key = path.to_string_lossy().into_owned();
    if let Some(idx) = SYS_INDEX_CACHE.with(|c| c.borrow().get(&key).copied()) {
        return Some(idx);
    }
    let wp = wide(&key);
    let mut sfi: SHFILEINFOW = std::mem::zeroed();
    let res = SHGetFileInfoW(
        wp.as_ptr(),
        0,
        &mut sfi,
        std::mem::size_of::<SHFILEINFOW>() as u32,
        SHGFI_SYSICONINDEX,
    );
    if res != 0 && sfi.iIcon >= 0 {
        SYS_INDEX_CACHE.with(|c| {
            let mut map = c.borrow_mut();
            if map.len() > 1024 {
                map.clear();
            }
            map.insert(key, sfi.iIcon);
        });
        return Some(sfi.iIcon);
    }
    None
}

unsafe fn extract_hicon(path: &Path, idx: i32, want_px: i32) -> HICON {
    let shil = if want_px > 32 {
        SHIL_EXTRALARGE
    } else {
        SHIL_LARGE
    };
    const IID_IIMAGELIST: windows_sys::core::GUID =
        windows_sys::core::GUID::from_u128(0x46eb5926_582e_4017_9fdf_e8998daa0950);
    let mut il_ptr: *mut std::ffi::c_void = null_mut();
    if SHGetImageList(shil as i32, &IID_IIMAGELIST, &mut il_ptr) >= 0 && !il_ptr.is_null() {
        let icon = ImageList_GetIcon(il_ptr as _, idx, 0x0001);
        let vtable = *(il_ptr as *const *const *const std::ffi::c_void);
        let release: unsafe extern "system" fn(*mut std::ffi::c_void) -> u32 =
            std::mem::transmute(*vtable.add(2));
        release(il_ptr);
        if !icon.is_null() {
            return icon;
        }
    }
    let wp = wide(&path.to_string_lossy());
    let mut sfi: SHFILEINFOW = std::mem::zeroed();
    if SHGetFileInfoW(
        wp.as_ptr(),
        0,
        &mut sfi,
        std::mem::size_of::<SHFILEINFOW>() as u32,
        SHGFI_ICON | SHGFI_LARGEICON,
    ) != 0
    {
        return sfi.hIcon;
    }
    null_mut()
}

/// Extracts true 32-bit straight-ARGB pixels from an HICON via GetIconInfo + GetDIBits,
/// avoiding the notorious GdipCreateBitmapFromHICON bug that turns transparent pixels opaque black.
unsafe fn hicon_to_argb(hicon: HICON) -> Option<(i32, i32, Vec<u32>)> {
    let mut ii: ICONINFO = std::mem::zeroed();
    if GetIconInfo(hicon, &mut ii) == 0 {
        return None;
    }
    let result = (|| {
        if ii.hbmColor.is_null() {
            return None;
        }
        let mut bm: BITMAP = std::mem::zeroed();
        if GetObjectW(
            ii.hbmColor as _,
            std::mem::size_of::<BITMAP>() as i32,
            &mut bm as *mut _ as _,
        ) == 0
        {
            return None;
        }
        let w = bm.bmWidth.max(1);
        let h = bm.bmHeight.abs().max(1);
        let mut bmi: BITMAPINFO = std::mem::zeroed();
        bmi.bmiHeader.biSize = std::mem::size_of::<BITMAPINFOHEADER>() as u32;
        bmi.bmiHeader.biWidth = w;
        bmi.bmiHeader.biHeight = -h; // top-down
        bmi.bmiHeader.biPlanes = 1;
        bmi.bmiHeader.biBitCount = 32;
        bmi.bmiHeader.biCompression = BI_RGB;

        let mut color_px = vec![0u32; (w * h) as usize];
        let screen = GetDC(null_mut());
        let ok = GetDIBits(
            screen,
            ii.hbmColor,
            0,
            h as u32,
            color_px.as_mut_ptr() as _,
            &mut bmi,
            DIB_RGB_COLORS,
        );
        if ok == 0 {
            ReleaseDC(null_mut(), screen);
            return None;
        }

        // Check if the icon carries a real 8-bit alpha channel
        let has_alpha = color_px.iter().any(|&p| (p >> 24) != 0);
        if !has_alpha && !ii.hbmMask.is_null() {
            // Legacy 24-bit icon: derive alpha from 1-bit hbmMask (white/non-zero = transparent)
            let mut mask_px = vec![0u32; (w * h) as usize];
            if GetDIBits(
                screen,
                ii.hbmMask,
                0,
                h as u32,
                mask_px.as_mut_ptr() as _,
                &mut bmi,
                DIB_RGB_COLORS,
            ) != 0
            {
                for (c, &m) in color_px.iter_mut().zip(mask_px.iter()) {
                    if (m & 0x00FF_FFFF) == 0 {
                        *c |= 0xFF00_0000;
                    } else {
                        *c = 0;
                    }
                }
            }
        }
        ReleaseDC(null_mut(), screen);
        Some((w, h, color_px))
    })();

    if !ii.hbmColor.is_null() {
        DeleteObject(ii.hbmColor as _);
    }
    if !ii.hbmMask.is_null() {
        DeleteObject(ii.hbmMask as _);
    }
    result
}

unsafe fn render_icon_pixels(path: &Path, size: i32) -> Option<Vec<u32>> {
    let idx = sys_icon_index(path)?;
    if let Some(cached) = ICON_CACHE.with(|c| c.borrow().get(&(idx, size)).cloned()) {
        return Some(cached);
    }
    let hicon = extract_hicon(path, idx, size);
    if hicon.is_null() {
        return None;
    }
    let extracted = hicon_to_argb(hicon);
    DestroyIcon(hicon);
    let (src_w, src_h, mut src_px) = extracted?;

    let mut src_bmp = null_mut();
    if GdipCreateBitmapFromScan0(
        src_w,
        src_h,
        src_w * 4,
        PIXEL_FORMAT_32BPP_ARGB,
        src_px.as_mut_ptr() as *mut u8,
        &mut src_bmp,
    ) != 0
        || src_bmp.is_null()
    {
        return None;
    }

    let mut buf = vec![0u32; (size * size) as usize];
    let mut dst_bmp = null_mut();
    if GdipCreateBitmapFromScan0(
        size,
        size,
        size * 4,
        PIXEL_FORMAT_32BPP_PARGB,
        buf.as_mut_ptr() as *mut u8,
        &mut dst_bmp,
    ) == 0
        && !dst_bmp.is_null()
    {
        let mut g = null_mut();
        if GdipGetImageGraphicsContext(dst_bmp as _, &mut g) == 0 && !g.is_null() {
            GdipSetInterpolationMode(g, InterpolationModeHighQualityBicubic);
            GdipSetSmoothingMode(g, SmoothingModeHighQuality);
            GdipSetPixelOffsetMode(g, PixelOffsetModeHighQuality);
            GdipDrawImageRectI(g, src_bmp as _, 0, 0, size, size);
            GdipDeleteGraphics(g);
        }
        GdipDisposeImage(dst_bmp as _);
    }
    GdipDisposeImage(src_bmp as _);

    ICON_CACHE.with(|c| {
        let mut map = c.borrow_mut();
        if map.len() > 512 {
            map.clear();
        }
        map.insert((idx, size), buf.clone());
    });
    Some(buf)
}

pub unsafe fn paint_fence(
    hwnd: HWND,
    fence: &Fence,
    prefs: AppPrefs,
    marquee: Option<(POINT, POINT)>,
    drop_highlight: bool,
) {
    let mut rc: RECT = std::mem::zeroed();
    GetClientRect(hwnd, &mut rc);
    let w = (rc.right - rc.left).max(1);
    let h = (rc.bottom - rc.top).max(1);
    let dpi = fence.dpi;
    let pal = palette(prefs);
    let mut surf = Surface::new(w, h);
    let full = RECT {
        left: 0,
        top: 0,
        right: w,
        bottom: h,
    };
    let radius = px(8, dpi);
    let title_h = px(TITLE_H_DIP, dpi);

    // 1. Clean borderless translucent rounded glass body (with smooth accent glow on drag-over)
    if drop_highlight {
        let bw = px(2, dpi).max(2);
        let glow_border = (pal.accent & 0x00FF_FFFF) | (195 << 24);
        let glow_wash = (pal.accent & 0x00FF_FFFF) | (24 << 24);
        surf.fill_round(full, glow_border, radius);
        let inner = RECT {
            left: bw,
            top: bw,
            right: (w - bw).max(bw + 1),
            bottom: (h - bw).max(bw + 1),
        };
        surf.fill_round(inner, pal.body, (radius - bw).max(2));
        surf.fill_round(inner, glow_wash, (radius - bw).max(2));
    } else {
        surf.fill_round(full, pal.body, radius);
    }

    // 2. Title bar: sheet tab pills + "+" button
    let tab_top = px(5, dpi);
    let tab_bot = title_h - px(5, dpi);
    let tab_rad = px(5, dpi);
    let gap = px(TAB_GAP_DIP, dpi);
    let mut x = px(TITLE_INSET_DIP, dpi);
    let tab_font = px(13, dpi) as f32;
    let title_clip = RECT {
        left: 0,
        top: 0,
        right: w,
        bottom: title_h,
    };

    for (k, sh) in fence.sheets.iter().enumerate() {
        let tw = tab_width(&sh.title, dpi);
        let tr = RECT {
            left: x,
            top: tab_top,
            right: (x + tw).min(w - px(EDGE_DIP, dpi)),
            bottom: tab_bot,
        };
        let active = k == fence.active;
        surf.fill_round(
            tr,
            if active {
                pal.tab_active
            } else {
                pal.tab_inactive
            },
            tab_rad,
        );
        // Subtle bottom accent indicator on active tab when multiple sheets exist
        if active && fence.sheets.len() > 1 {
            let ind_w = ((tr.right - tr.left) / 2).clamp(px(14, dpi), px(28, dpi));
            let cx = (tr.left + tr.right) / 2;
            let ind_h = px(2, dpi).max(2);
            surf.fill_round(
                RECT {
                    left: cx - ind_w / 2,
                    top: tr.bottom - ind_h,
                    right: cx + ind_w / 2,
                    bottom: tr.bottom,
                },
                pal.tab_indicator,
                ind_h / 2,
            );
        }
        let text_rect = RECT {
            left: tr.left + px(4, dpi),
            top: tr.top,
            right: tr.right - px(4, dpi),
            bottom: tr.bottom,
        };
        draw_text_with_shadow(
            &mut surf,
            &sh.title,
            text_rect,
            if active { pal.text } else { pal.text_inactive },
            prefs.dark,
            !active, // active tab pill already has strong solid contrast, keep text razor-sharp
            tab_font,
            active && fence.sheets.len() > 1,
            false,
            false,
            title_clip,
        );
        x += tw + gap;
    }

    // "+" button
    let plus_w = px(PLUS_W_DIP, dpi);
    let plus_rect = RECT {
        left: x,
        top: tab_top,
        right: (x + plus_w).min(w - px(EDGE_DIP, dpi)),
        bottom: tab_bot,
    };
    draw_text_with_shadow(
        &mut surf,
        "+",
        plus_rect,
        pal.text,
        prefs.dark,
        true,
        px(15, dpi) as f32,
        false,
        false,
        false,
        title_clip,
    );

    if fence.locked {
        let lock_w = px(18, dpi);
        let lock_right = w - px(TITLE_INSET_DIP, dpi);
        if lock_right - lock_w > plus_rect.right + px(4, dpi) {
            let lock_rect = RECT {
                left: lock_right - lock_w,
                top: tab_top,
                right: lock_right,
                bottom: tab_bot,
            };
            draw_text_pargb(
                &mut surf,
                "\u{E72E}",
                lock_rect,
                pal.dim,
                "Segoe MDL2 Assets",
                px(12, dpi) as f32,
                false,
                false,
                false,
                title_clip,
            );
        }
    }

    // Subtle horizontal separator line below tab bar
    let div_h = px(1, dpi).max(1);
    surf.fill_round(
        RECT {
            left: 0,
            top: title_h - div_h,
            right: w,
            bottom: title_h,
        },
        pal.line,
        0,
    );

    // 3. Body content
    let body_clip = RECT {
        left: 2,
        top: title_h + 1,
        right: w - 2,
        bottom: h - 2,
    };
    if let Some(sheet) = fence.sheets.get(fence.active) {
        if sheet.entries.is_empty() {
            let hint_rect = RECT {
                left: px(PAD_DIP, dpi),
                top: title_h + px(PAD_DIP, dpi),
                right: w - px(PAD_DIP, dpi),
                bottom: h - px(PAD_DIP, dpi),
            };
            let hint_owned;
            let (hint, hint_color) = if drop_highlight {
                hint_owned = format!("松开鼠标放入「{}」", sheet.title);
                (hint_owned.as_str(), pal.accent)
            } else if sheet.folder.is_some() {
                ("文件夹为空或无法访问", pal.dim)
            } else {
                ("把桌面图标拖进来", pal.dim)
            };
            draw_text_pargb(
                &mut surf,
                hint,
                hint_rect,
                hint_color,
                "Microsoft YaHei UI",
                px(13, dpi) as f32,
                drop_highlight,
                false,
                false,
                body_clip,
            );
        } else {
            let label_font = px(12, dpi) as f32;
            let (icon_dip, _, _) = desktop_metrics(sheet.scale);
            let icon_px = if sheet.view == View::Icons {
                px(icon_dip, dpi)
            } else {
                px(16, dpi)
            };

            for (k, entry) in sheet.entries.iter().enumerate() {
                let (ix, iy, cw, ch) = match sheet.view {
                    View::Icons => icon_slot(k, w, sheet.scale, dpi, sheet.scroll),
                    View::List => list_slot(k, w, dpi, sheet.scroll),
                };
                if iy + ch < title_h || iy > h {
                    continue;
                }
                if fence.sel.contains(k) {
                    surf.fill_round(
                        RECT {
                            left: ix,
                            top: iy,
                            right: ix + cw,
                            bottom: iy + ch,
                        },
                        pal.sel,
                        px(5, dpi),
                    );
                }

                let (draw_x, draw_y) = if sheet.view == View::Icons {
                    (ix + (cw - icon_px) / 2, iy + px(6, dpi))
                } else {
                    (ix + px(4, dpi), iy + (ch - icon_px) / 2)
                };

                if let Some(ipx) = render_icon_pixels(&entry.path, icon_px) {
                    surf.over_premultiplied_clipped(
                        &ipx, icon_px, icon_px, draw_x, draw_y, body_clip,
                    );
                }

                let label = shown_name(&entry.name);
                if sheet.view == View::Icons {
                    let tr = RECT {
                        left: ix + px(2, dpi),
                        top: draw_y + icon_px + px(4, dpi),
                        right: ix + cw - px(2, dpi),
                        bottom: iy + ch - px(2, dpi),
                    };
                    draw_text_with_shadow(
                        &mut surf,
                        &label,
                        tr,
                        pal.text,
                        prefs.dark,
                        true,
                        label_font,
                        false,
                        false,
                        true,
                        body_clip,
                    );
                } else {
                    let tr = RECT {
                        left: ix + icon_px + px(10, dpi),
                        top: iy,
                        right: ix + cw - px(4, dpi),
                        bottom: iy + ch,
                    };
                    draw_text_with_shadow(
                        &mut surf,
                        &label,
                        tr,
                        pal.text,
                        prefs.dark,
                        true,
                        label_font,
                        false,
                        true,
                        false,
                        body_clip,
                    );
                }
            }

            // Floating drop pill when dragging files over a populated sheet
            if drop_highlight {
                let msg = format!("松开放入「{}」", sheet.title);
                let pill_w = px(156, dpi).min((w - px(24, dpi)).max(80));
                let pill_h = px(28, dpi);
                let px0 = (w - pill_w) / 2;
                let py0 = (h - pill_h - px(10, dpi)).max(title_h + px(6, dpi));
                let pill_bg = if prefs.dark {
                    argb(230, rgb(34, 38, 46))
                } else {
                    argb(238, rgb(252, 251, 248))
                };
                let pill_rect = RECT {
                    left: px0,
                    top: py0,
                    right: px0 + pill_w,
                    bottom: py0 + pill_h,
                };
                surf.fill_round(pill_rect, pill_bg, pill_h / 2);
                draw_text_pargb(
                    &mut surf,
                    &msg,
                    pill_rect,
                    pal.accent,
                    "Microsoft YaHei UI",
                    px(12, dpi) as f32,
                    true,
                    false,
                    false,
                    body_clip,
                );
            }
        }
    }

    // 4. Rubber-band marquee rectangle
    if let Some((a, b)) = marquee {
        let mr = RECT {
            left: a.x.min(b.x).max(body_clip.left),
            top: a.y.min(b.y).max(body_clip.top),
            right: a.x.max(b.x).min(body_clip.right),
            bottom: a.y.max(b.y).min(body_clip.bottom),
        };
        if mr.right > mr.left && mr.bottom > mr.top {
            let fill = (pal.accent & 0x00FF_FFFF) | (48 << 24);
            surf.fill_round(mr, fill, 0);
            let edge = px(1, dpi).max(1);
            surf.fill_round(RECT { bottom: mr.top + edge, ..mr }, pal.accent, 0);
            surf.fill_round(RECT { top: mr.bottom - edge, ..mr }, pal.accent, 0);
            surf.fill_round(RECT { right: mr.left + edge, ..mr }, pal.accent, 0);
            surf.fill_round(RECT { left: mr.right - edge, ..mr }, pal.accent, 0);
        }
    }

    surf.present(hwnd);
}
