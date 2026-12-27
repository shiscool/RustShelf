use std::ptr::null_mut;
use windows_sys::Win32::{
    Foundation::{HWND, POINT, RECT, SIZE},
    Graphics::Gdi::*,
    UI::WindowsAndMessaging::*,
};

#[inline]
pub fn argb(a: u8, rgb_colorref: u32) -> u32 {
    let r = rgb_colorref & 0xFF;
    let g = (rgb_colorref >> 8) & 0xFF;
    let b = (rgb_colorref >> 16) & 0xFF;
    ((a as u32) << 24) | (r << 16) | (g << 8) | b
}

#[inline]
pub fn rgb(r: u8, g: u8, b: u8) -> u32 {
    (r as u32) | ((g as u32) << 8) | ((b as u32) << 16)
}

pub struct Surface {
    pub w: i32,
    pub h: i32,
    pub px: Vec<u32>, // straight-alpha 0xAARRGGBB until premultiply()
}

impl Surface {
    pub fn new(w: i32, h: i32) -> Self {
        let w = w.max(1);
        let h = h.max(1);
        Self {
            w,
            h,
            px: vec![0u32; (w * h) as usize],
        }
    }

    #[inline]
    pub fn blend(&mut self, x: i32, y: i32, sa: u32, sr: u32, sg: u32, sb: u32) {
        if x < 0 || y < 0 || x >= self.w || y >= self.h || sa == 0 {
            return;
        }
        let k = (y * self.w + x) as usize;
        let d = self.px[k];
        let da = (d >> 24) & 255;
        let oa = sa + da * (255 - sa) / 255;
        if oa == 0 {
            self.px[k] = 0;
            return;
        }
        let mix = |s: u32, dv: u32| {
            if sa == 255 {
                s
            } else {
                (s * sa + dv * da * (255 - sa) / 255) / oa
            }
        };
        self.px[k] = (oa << 24)
            | (mix(sr, (d >> 16) & 255) << 16)
            | (mix(sg, (d >> 8) & 255) << 8)
            | mix(sb, d & 255);
    }

    /// Anti-aliased rounded rectangle fill.
    pub fn fill_round(&mut self, r: RECT, color_argb: u32, radius: i32) {
        let l = r.left.max(0);
        let t = r.top.max(0);
        let rr = r.right.min(self.w);
        let b = r.bottom.min(self.h);
        if rr <= l || b <= t {
            return;
        }
        let sa = (color_argb >> 24) & 255;
        if sa == 0 {
            return;
        }
        let sr = (color_argb >> 16) & 255;
        let sg = (color_argb >> 8) & 255;
        let sb = color_argb & 255;
        let rad = (radius as f32)
            .min((rr - l) as f32 * 0.5)
            .min((b - t) as f32 * 0.5);
        if rad <= 0.5 {
            for y in t..b {
                for x in l..rr {
                    self.blend(x, y, sa, sr, sg, sb);
                }
            }
            return;
        }
        let lx = l as f32 + rad;
        let rx = rr as f32 - rad;
        let ty = t as f32 + rad;
        let by = b as f32 - rad;
        for y in t..b {
            let yf = y as f32 + 0.5;
            for x in l..rr {
                let xf = x as f32 + 0.5;
                let cx = xf.clamp(lx, rx);
                let cy = yf.clamp(ty, by);
                let dx = xf - cx;
                let dy = yf - cy;
                let dist = (dx * dx + dy * dy).sqrt();
                if dist <= rad - 0.5 {
                    self.blend(x, y, sa, sr, sg, sb);
                } else if dist < rad + 0.5 {
                    let cov = (rad + 0.5 - dist).clamp(0.0, 1.0);
                    let aa = ((sa as f32) * cov).round() as u32;
                    if aa > 0 {
                        self.blend(x, y, aa, sr, sg, sb);
                    }
                }
            }
        }
    }

    /// Soft layered drop shadow for floating cards (like context menus).
    pub fn draw_card_shadow(&mut self, card: RECT, radius: i32, spread: i32) {
        let layers = spread.clamp(4, 12);
        for i in (1..=layers).rev() {
            let frac = 1.0 - (i as f32 / (layers as f32 + 1.0));
            let a = (frac * frac * 11.0).round() as u8;
            if a == 0 {
                continue;
            }
            let dy = (i / 2).max(1);
            let r = RECT {
                left: card.left - i,
                top: card.top - i + dy,
                right: card.right + i,
                bottom: card.bottom + i + dy,
            };
            self.fill_round(r, argb(a, rgb(0, 0, 0)), radius + i / 2);
        }
    }

    /// Source-over a premultiplied ARGB buffer clipped to `clip`.
    pub fn over_premultiplied_clipped(
        &mut self,
        scratch: &[u32],
        sw: i32,
        sh: i32,
        x0: i32,
        y0: i32,
        clip: RECT,
    ) {
        let cl = clip.left.max(0);
        let ct = clip.top.max(0);
        let cr = clip.right.min(self.w);
        let cb = clip.bottom.min(self.h);
        for sy in 0..sh {
            let y = y0 + sy;
            if y < ct || y >= cb {
                continue;
            }
            for sx in 0..sw {
                let x = x0 + sx;
                if x < cl || x >= cr {
                    continue;
                }
                let s = scratch[(sy * sw + sx) as usize];
                let sa = (s >> 24) & 255;
                if sa == 0 {
                    continue;
                }
                let straight = |c: u32| ((c * 255 + sa / 2) / sa).min(255);
                self.blend(
                    x,
                    y,
                    sa,
                    straight((s >> 16) & 255),
                    straight((s >> 8) & 255),
                    straight(s & 255),
                );
            }
        }
    }

    pub fn premultiply(&mut self) {
        for p in &mut self.px {
            let v = *p;
            let a = (v >> 24) & 255;
            if a == 255 || a == 0 {
                continue;
            }
            let f = |c: u32| (c * a + 127) / 255;
            *p = (a << 24)
                | (f((v >> 16) & 255) << 16)
                | (f((v >> 8) & 255) << 8)
                | f(v & 255);
        }
    }

    pub unsafe fn present(&mut self, hwnd: HWND) {
        self.premultiply();
        let mut bmi: BITMAPINFO = std::mem::zeroed();
        bmi.bmiHeader.biSize = std::mem::size_of::<BITMAPINFOHEADER>() as u32;
        bmi.bmiHeader.biWidth = self.w;
        bmi.bmiHeader.biHeight = -self.h;
        bmi.bmiHeader.biPlanes = 1;
        bmi.bmiHeader.biBitCount = 32;
        bmi.bmiHeader.biCompression = BI_RGB;
        let mut bits = null_mut();
        let bmp = CreateDIBSection(null_mut(), &bmi, DIB_RGB_COLORS, &mut bits, null_mut(), 0);
        if bmp.is_null() || bits.is_null() {
            return;
        }
        std::ptr::copy_nonoverlapping(self.px.as_ptr(), bits as *mut u32, self.px.len());
        let screen = GetDC(null_mut());
        let mdc = CreateCompatibleDC(screen);
        ReleaseDC(null_mut(), screen);
        let old = SelectObject(mdc, bmp);
        let size = SIZE {
            cx: self.w,
            cy: self.h,
        };
        let pt_src = POINT { x: 0, y: 0 };
        let mut rc: RECT = std::mem::zeroed();
        GetWindowRect(hwnd, &mut rc);
        let pt_dst = POINT {
            x: rc.left,
            y: rc.top,
        };
        let blend = BLENDFUNCTION {
            BlendOp: AC_SRC_OVER as u8,
            BlendFlags: 0,
            SourceConstantAlpha: 255,
            AlphaFormat: AC_SRC_ALPHA as u8,
        };
        UpdateLayeredWindow(
            hwnd,
            null_mut(),
            &pt_dst,
            &size,
            mdc,
            &pt_src,
            0,
            &blend,
            ULW_ALPHA,
        );
        SelectObject(mdc, old);
        DeleteDC(mdc);
        DeleteObject(bmp);
    }
}

/// Finds the lowest visible non-desktop, non-sibling-fence window currently below `h`
/// (before reaching `owner`). Returns `None` if `h` is already below all normal apps.
pub unsafe fn lowest_app_below(h: HWND) -> Option<HWND> {
    let owner = GetWindow(h, GW_OWNER);
    let mut cur = GetWindow(h, GW_HWNDNEXT);
    let mut lowest_app: Option<HWND> = None;
    let mut steps = 0;
    while !cur.is_null() && steps < 256 {
        if !owner.is_null() && cur == owner {
            break;
        }
        if IsWindowVisible(cur) != 0 {
            let cur_owner = GetWindow(cur, GW_OWNER);
            let same_desktop_group = !owner.is_null() && cur_owner == owner;
            if !same_desktop_group {
                let mut rc: RECT = std::mem::zeroed();
                if GetWindowRect(cur, &mut rc) != 0
                    && (rc.right - rc.left) > 0
                    && (rc.bottom - rc.top) > 0
                {
                    // Skip desktop/taskbar shell windows themselves
                    let mut cls = [0u16; 32];
                    let n = GetClassNameW(cur, cls.as_mut_ptr(), cls.len() as i32);
                    let name = String::from_utf16_lossy(&cls[..n.max(0) as usize]);
                    if !matches!(
                        name.as_str(),
                        "Progman" | "WorkerW" | "Shell_TrayWnd" | "Shell_SecondaryTrayWnd"
                    ) {
                        lowest_app = Some(cur);
                    }
                }
            }
        }
        cur = GetWindow(cur, GW_HWNDNEXT);
        steps += 1;
    }
    lowest_app
}

/// Keeps a fence strictly below all normal application windows and strictly above its desktop owner,
/// without ever calling `HWND_BOTTOM` (which causes a 1-frame dip behind the desktop / blink!).
pub unsafe fn lower_fence(h: HWND) {
    if let Some(target) = lowest_app_below(h) {
        SetWindowPos(
            h,
            target,
            0,
            0,
            0,
            0,
            SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE,
        );
    }
}

pub fn wide(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(Some(0)).collect()
}
