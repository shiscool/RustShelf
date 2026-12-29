use crate::model::*;
use windows_sys::Win32::UI::Input::KeyboardAndMouse::*;

pub fn navigate(f: &mut Fence, vk: u16, shift: bool) {
    let Some(s) = f.sheets.get_mut(f.active) else {
        return;
    };
    let n = s.entries.len();
    if n == 0 {
        return;
    }
    let (_, _, cw, _) = icon_slot(0, f.w, s.scale, f.dpi, 0);
    let pad = px(PAD_DIP, f.dpi);
    let cols = if s.view == View::List {
        1
    } else {
        ((f.w - pad * 2) / cw).max(1) as usize
    };
    let sel = &mut f.sel;
    let edge = if sel.anchor == sel.items.last().copied() {
        sel.items.first()
    } else {
        sel.items.last()
    };
    let k = edge.map_or(0, |&k| match vk {
        VK_LEFT => k.saturating_sub(1),
        VK_RIGHT => (k + 1).min(n - 1),
        VK_UP => k.checked_sub(cols).unwrap_or(k),
        _ => {
            if k / cols == (n - 1) / cols {
                k
            } else {
                (k + cols).min(n - 1)
            }
        }
    });
    if shift {
        sel.extend_to(k);
    } else {
        sel.select_only(k);
    }
    let (_, y, _, h) = match s.view {
        View::List => list_slot(k, f.w, f.dpi, 0),
        View::Icons => icon_slot(k, f.w, s.scale, f.dpi, 0),
    };
    let top = y - px(TITLE_H_DIP, f.dpi) - pad;
    let bottom = y + h + pad - f.h;
    s.scroll = s
        .scroll
        .max(bottom)
        .min(top)
        .clamp(0, max_scroll(s, f.w, f.h, f.dpi));
}

#[test]
fn arrows_extend_and_scroll_in_both_views() {
    let mut f = load_text("fence\t0\t0\t360\t240\t96\nsheet\tid\ttest\ticons\t100\tname\t\tasc\n")
        .remove(0);
    f.sheets[0].entries = (0..32)
        .map(|i| Entry {
            path: format!("{i}.txt").into(),
            name: format!("{i}.txt"),
            dir: false,
            size: 1,
            modified: 0,
        })
        .collect();
    navigate(&mut f, VK_RIGHT, false);
    navigate(&mut f, VK_RIGHT, true);
    assert_eq!(f.sel.items, [0, 1]);
    navigate(&mut f, VK_DOWN, false);
    assert!(f.sel.items[0] > 2);
    f.sheets[0].view = View::List;
    f.sel.select_only(30);
    navigate(&mut f, VK_DOWN, true);
    assert_eq!(f.sel.items, [30, 31]);
    assert!(f.sheets[0].scroll > 0);
    navigate(&mut f, VK_UP, true);
    assert_eq!(f.sel.items, [30]);
}
