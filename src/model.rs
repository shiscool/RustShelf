use std::{
    cmp::Ordering,
    path::{Path, PathBuf},
};
use windows_sys::Win32::{
    Foundation::{POINT, RECT},
    UI::WindowsAndMessaging::{
        HTBOTTOM, HTBOTTOMLEFT, HTBOTTOMRIGHT, HTCLIENT, HTLEFT, HTRIGHT, HTTOP, HTTOPLEFT,
        HTTOPRIGHT,
    },
};

pub const MAX_SHEETS: usize = 32;
pub const EDGE_DIP: i32 = 6;
pub const PAD_DIP: i32 = 8;
pub const ROW_DIP: i32 = 24;
pub const TITLE_H_DIP: i32 = 34;
pub const TITLE_INSET_DIP: i32 = 8;
pub const TAB_GAP_DIP: i32 = 4;
pub const PLUS_W_DIP: i32 = 24;
pub const PLUS_TRAILING_DIP: i32 = 24;

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum View {
    Icons,
    List,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum SortBy {
    Name,
    Date,
    Size,
    Type,
}

#[derive(Clone, PartialEq, Eq, Debug)]
pub struct Entry {
    pub path: PathBuf,
    pub name: String,
    pub dir: bool,
    pub size: u64,
    pub modified: u64,
}

#[derive(Clone, Default, Debug)]
pub struct Selection {
    pub items: Vec<usize>,
    pub anchor: Option<usize>,
}

impl Selection {
    pub fn clear(&mut self) {
        self.items.clear();
        self.anchor = None;
    }
    pub fn contains(&self, k: usize) -> bool {
        self.items.contains(&k)
    }
    pub fn select_only(&mut self, k: usize) {
        self.items.clear();
        self.items.push(k);
        self.anchor = Some(k);
    }
    pub fn toggle(&mut self, k: usize) {
        if let Some(p) = self.items.iter().position(|&v| v == k) {
            self.items.remove(p);
        } else {
            self.items.push(k);
            self.items.sort_unstable();
        }
        self.anchor = Some(k);
    }
    pub fn extend_to(&mut self, k: usize) {
        let anchor = self.anchor.unwrap_or(k);
        self.items = (anchor.min(k)..=anchor.max(k)).collect();
        self.anchor = Some(anchor);
    }
    pub fn select_all(&mut self, n: usize) {
        self.items = (0..n).collect();
        self.anchor = (n > 0).then_some(0);
    }
}

#[derive(Clone, Debug)]
pub struct Sheet {
    pub id: String,
    pub title: String,
    pub folder: Option<PathBuf>,
    pub view: View,
    pub scale: u32, // 75 | 85 | 100 | 125
    pub sort: SortBy,
    pub ascending: bool,
    pub entries: Vec<Entry>,
    pub scroll: i32,
}

impl Sheet {
    pub fn new(id: String, title: String) -> Self {
        Self {
            id,
            title,
            folder: None,
            view: View::Icons,
            scale: 100,
            sort: SortBy::Name,
            ascending: true,
            entries: Vec::new(),
            scroll: 0,
        }
    }
}

#[derive(Clone, Debug)]
pub struct Fence {
    pub sheets: Vec<Sheet>,
    pub active: usize,
    pub x: i32,
    pub y: i32,
    pub w: i32,
    pub h: i32,
    pub dpi: u32,
    pub locked: bool,
    pub hwnd: usize,
    pub sel: Selection,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct AppPrefs {
    /// Body alpha percentage: 0..=100 (default 25 -> "透透的" translucent glass)
    pub opacity_pct: u8,
    /// false = light glass (like Image 2), true = dark glass
    pub dark: bool,
}

impl Default for AppPrefs {
    fn default() -> Self {
        Self {
            opacity_pct: 25,
            dark: false,
        }
    }
}

impl AppPrefs {
    pub fn load(text: &str) -> Self {
        let mut p = Self::default();
        for line in text.lines() {
            let Some((k, v)) = line.trim().split_once('=') else {
                continue;
            };
            match k {
                "opacity_pct" => {
                    if let Ok(n) = v.parse::<u8>() {
                        p.opacity_pct = n.clamp(10, 95);
                    }
                }
                "dark" => p.dark = v == "1",
                _ => (),
            }
        }
        p
    }
    pub fn save_text(&self) -> String {
        format!(
            "opacity_pct={}\ndark={}\n",
            self.opacity_pct,
            u8::from(self.dark)
        )
    }
}

pub fn px(v: i32, dpi: u32) -> i32 {
    ((v as i64 * dpi.max(96) as i64 + 48) / 96) as i32
}

pub fn desktop_metrics(scale: u32) -> (i32, i32, i32) {
    // Returns (icon_px_dip, cell_w_dip, cell_h_dip) matching WinRust desktop presets
    match scale {
        75 => (28, 66, 74),
        85 => (34, 74, 84),
        125 => (52, 96, 108),
        _ => (42, 82, 94),
    }
}

pub fn parse_scale(s: &str) -> u32 {
    match s.parse::<u32>().unwrap_or(100) {
        75 | 85 | 100 | 125 => s.parse::<u32>().unwrap_or(100),
        0..=79 => 75,
        80..=92 => 85,
        93..=112 => 100,
        _ => 125,
    }
}

pub fn tab_width(title: &str, dpi: u32) -> i32 {
    let chars = title.chars().count() as i32;
    let est = (chars * 10 + 24).clamp(64, 150);
    px(est, dpi)
}

pub fn plus_left(sheets: &[Sheet], dpi: u32) -> i32 {
    let gap = px(TAB_GAP_DIP, dpi);
    px(TITLE_INSET_DIP, dpi)
        + sheets
            .iter()
            .map(|s| tab_width(&s.title, dpi) + gap)
            .sum::<i32>()
}

pub fn lock_button_rect(client_w: i32, dpi: u32) -> RECT {
    let title_h = px(TITLE_H_DIP, dpi);
    let w = px(22, dpi);
    let right = client_w - px(TITLE_INSET_DIP, dpi);
    RECT {
        left: (right - w).max(0),
        top: px(5, dpi),
        right,
        bottom: title_h - px(5, dpi),
    }
}

pub fn min_fence_width(sheets: &[Sheet], dpi: u32) -> i32 {
    (plus_left(sheets, dpi)
        + px(PLUS_W_DIP, dpi)
        + px(PLUS_TRAILING_DIP, dpi)
        + px(24, dpi)
        + px(EDGE_DIP, dpi).max(6))
    .max(px(220, dpi))
}

pub fn icon_slot(index: usize, client_w: i32, scale: u32, dpi: u32, scroll: i32) -> (i32, i32, i32, i32) {
    let (_, cw_dip, ch_dip) = desktop_metrics(scale);
    let cw = px(cw_dip, dpi).max(1);
    let ch = px(ch_dip, dpi).max(1);
    let pad = px(PAD_DIP, dpi);
    let title_h = px(TITLE_H_DIP, dpi);
    let cols = ((client_w - pad * 2) / cw).max(1);
    let col = index as i32 % cols;
    let row = index as i32 / cols;
    (col * cw + pad, row * ch + pad + title_h - scroll, cw, ch)
}

pub fn list_slot(index: usize, client_w: i32, dpi: u32, scroll: i32) -> (i32, i32, i32, i32) {
    let pad = px(PAD_DIP, dpi);
    let title_h = px(TITLE_H_DIP, dpi);
    let row_h = px(ROW_DIP, dpi);
    (
        pad,
        pad + title_h + index as i32 * row_h - scroll,
        (client_w - pad * 2).max(1),
        row_h,
    )
}

pub fn content_height(sheet: &Sheet, client_w: i32, dpi: u32) -> i32 {
    let n = sheet.entries.len();
    if n == 0 {
        return 0;
    }
    let pad = px(PAD_DIP, dpi);
    match sheet.view {
        View::Icons => {
            let (_, cw_dip, ch_dip) = desktop_metrics(sheet.scale);
            let cw = px(cw_dip, dpi).max(1);
            let ch = px(ch_dip, dpi).max(1);
            let cols = ((client_w - pad * 2) / cw).max(1) as usize;
            let rows = (n + cols - 1) / cols;
            rows as i32 * ch + pad * 2
        }
        View::List => n as i32 * px(ROW_DIP, dpi) + pad * 2,
    }
}

pub fn max_scroll(sheet: &Sheet, client_w: i32, client_h: i32, dpi: u32) -> i32 {
    let view_h = (client_h - px(TITLE_H_DIP, dpi)).max(1);
    (content_height(sheet, client_w, dpi) - view_h).max(0)
}

fn approx_label_width(label: &str, dpi: u32) -> i32 {
    let units: i32 = label
        .chars()
        .map(|c| if c.is_ascii() { 7 } else { 13 })
        .sum();
    px((units + 12).max(24), dpi)
}

pub fn item_at(pt: POINT, sheet: &Sheet, client_w: i32, dpi: u32) -> Option<usize> {
    let title_h = px(TITLE_H_DIP, dpi);
    if pt.y < title_h {
        return None;
    }
    let (icon_dip, _, _) = desktop_metrics(sheet.scale);
    for (i, entry) in sheet.entries.iter().enumerate() {
        let label = shown_name(&entry.name);
        match sheet.view {
            View::Icons => {
                let (x, y, cw, ch) = icon_slot(i, client_w, sheet.scale, dpi, sheet.scroll);
                if pt.x < x || pt.x >= x + cw || pt.y < y || pt.y >= y + ch {
                    continue;
                }
                let icon_px = px(icon_dip, dpi);
                let pad = px(4, dpi);
                let ix = x + (cw - icon_px) / 2;
                let iy = y + px(6, dpi);
                let in_icon = pt.x >= ix - pad
                    && pt.x < ix + icon_px + pad
                    && pt.y >= iy - pad
                    && pt.y < iy + icon_px + pad;
                if in_icon {
                    return Some(i);
                }
                let max_lw = (cw - px(4, dpi)).max(icon_px);
                let est_w = approx_label_width(&label, dpi);
                let lines = if est_w > max_lw { 2 } else { 1 };
                let lw = est_w.min(max_lw);
                let lx = x + (cw - lw) / 2;
                let ly = iy + icon_px + px(4, dpi);
                let lh = (lines * px(17, dpi)).min((y + ch - ly).max(px(16, dpi)));
                let in_label =
                    pt.x >= lx && pt.x < lx + lw && pt.y >= ly && pt.y < ly + lh;
                if in_label {
                    return Some(i);
                }
            }
            View::List => {
                let (x, y, cw, ch) = list_slot(i, client_w, dpi, sheet.scroll);
                if pt.y < y || pt.y >= y + ch {
                    continue;
                }
                let icon_px = px(16, dpi);
                let hit_w = (px(4, dpi) + icon_px + px(10, dpi) + approx_label_width(&label, dpi))
                    .min(cw);
                if pt.x >= x && pt.x < x + hit_w {
                    return Some(i);
                }
            }
        }
    }
    None
}

pub fn marquee_hits(
    sheet: &Sheet,
    client_w: i32,
    dpi: u32,
    start: POINT,
    end: POINT,
) -> Vec<usize> {
    let l = start.x.min(end.x);
    let r = start.x.max(end.x);
    let t = start.y.min(end.y);
    let b = start.y.max(end.y);
    if l == r || t == b {
        return Vec::new();
    }
    let mut hits = Vec::new();
    for i in 0..sheet.entries.len() {
        let (x, y, cw, ch) = match sheet.view {
            View::Icons => icon_slot(i, client_w, sheet.scale, dpi, sheet.scroll),
            View::List => list_slot(i, client_w, dpi, sheet.scroll),
        };
        if x < r && x + cw > l && y < b && y + ch > t {
            hits.push(i);
        }
    }
    hits
}

pub fn fence_hit_test(screen: POINT, origin: POINT, w: i32, h: i32, edge: i32) -> u32 {
    let x = screen.x - origin.x;
    let y = screen.y - origin.y;
    let left = x < edge;
    let right = x >= w - edge;
    let top = y < edge;
    let bottom = y >= h - edge;
    match (left, right, top, bottom) {
        (true, _, true, _) => HTTOPLEFT,
        (_, true, true, _) => HTTOPRIGHT,
        (true, _, _, true) => HTBOTTOMLEFT,
        (_, true, _, true) => HTBOTTOMRIGHT,
        (true, _, _, _) => HTLEFT,
        (_, true, _, _) => HTRIGHT,
        (_, _, true, _) => HTTOP,
        (_, _, _, true) => HTBOTTOM,
        _ => HTCLIENT,
    }
}

pub fn shown_name(name: &str) -> String {
    let lower = name.to_ascii_lowercase();
    if lower.ends_with(".lnk") || lower.ends_with(".url") {
        name[..name.len() - 4].to_string()
    } else {
        name.to_string()
    }
}

pub fn compare_entries(a: &Entry, b: &Entry, sort: SortBy, ascending: bool) -> Ordering {
    let by_name = || {
        let x = crate::surface::wide(&a.name);
        let y = crate::surface::wide(&b.name);
        unsafe { windows_sys::Win32::UI::Shell::StrCmpLogicalW(x.as_ptr(), y.as_ptr()).cmp(&0) }
    };
    let ext = |e: &Entry| if e.dir { String::new() } else {
        e.path.extension().unwrap_or_default().to_string_lossy().to_lowercase()
    };
    let primary = match sort {
        SortBy::Name => Ordering::Equal,
        SortBy::Type => ext(a).cmp(&ext(b)),
        SortBy::Date => a.modified.cmp(&b.modified),
        SortBy::Size => a.size.cmp(&b.size),
    };
    let order = primary.then_with(by_name).then_with(|| a.name.cmp(&b.name));
    b.dir.cmp(&a.dir).then(if ascending { order } else { order.reverse() })
}

pub fn default_sheet_title(n: usize) -> String {
    format!("收纳格 {n}")
}

fn sanitize(s: &str) -> String {
    s.replace(['\t', '\r', '\n'], " ")
}

pub fn save_text(fences: &[Fence]) -> String {
    let mut out = String::new();
    for f in fences {
        out.push_str(&format!(
            "fence\t{}\t{}\t{}\t{}\t{}\n",
            f.x, f.y, f.w, f.h, f.dpi
        ));
        out.push_str(&format!("active\t{}\n", f.active));
        if f.locked {
            out.push_str("locked\t1\n");
        }
        for sh in &f.sheets {
            let view = match sh.view {
                View::Icons => "icons",
                View::List => "list",
            };
            let sort = match sh.sort {
                SortBy::Name => "name",
                SortBy::Date => "date",
                SortBy::Size => "size",
                SortBy::Type => "type",
            };
            let folder_s = sh
                .folder
                .as_ref()
                .map(|p| sanitize(&p.to_string_lossy()))
                .unwrap_or_default();
            out.push_str(&format!(
                "sheet\t{}\t{}\t{}\t{}\t{}\t{}\t{}\n",
                sanitize(&sh.id),
                sanitize(&sh.title),
                view,
                sh.scale,
                sort,
                folder_s,
                if sh.ascending { "asc" } else { "desc" }
            ));
        }
    }
    out
}

pub fn load_text(s: &str) -> Vec<Fence> {
    let mut out: Vec<(Fence, Option<usize>)> = Vec::new();
    for line in s.lines() {
        let p: Vec<&str> = line.split('\t').collect();
        if p.is_empty() {
            continue;
        }
        match p[0] {
            "fence" if p.len() >= 5 => {
                let n = |idx: usize, def: i32| p.get(idx).and_then(|v| v.parse().ok()).unwrap_or(def);
                let dpi = p
                    .get(5)
                    .and_then(|v| v.parse::<u32>().ok())
                    .unwrap_or(96)
                    .clamp(96, 480);
                out.push((
                    Fence {
                        sheets: Vec::new(),
                        active: 0,
                        x: n(1, 160),
                        y: n(2, 120),
                        w: n(3, 340).clamp(200, 3000),
                        h: n(4, 280).clamp(120, 3000),
                        dpi,
                        locked: false,
                        hwnd: 0,
                        sel: Selection::default(),
                    },
                    None,
                ));
            }
            "active" if p.len() >= 2 => {
                if let Some((_, saved)) = out.last_mut() {
                    *saved = p[1].parse::<usize>().ok();
                }
            }
            "locked" if p.len() >= 2 => {
                if let Some((last, _)) = out.last_mut() {
                    last.locked = p[1].trim() == "1";
                }
            }
            "sheet" if p.len() >= 5 => {
                if let Some((last, _)) = out.last_mut() {
                    if last.sheets.len() >= MAX_SHEETS {
                        continue;
                    }
                    let id = p[1].trim().to_string();
                    if id.is_empty() {
                        continue;
                    }
                    let title = p[2].to_string();
                    let view = if p[3] == "list" {
                        View::List
                    } else {
                        View::Icons
                    };
                    let scale = parse_scale(p[4]);
                    let sort = match p.get(5).copied().unwrap_or("name") {
                        "date" => SortBy::Date,
                        "size" => SortBy::Size,
                        "type" => SortBy::Type,
                        _ => SortBy::Name,
                    };
                    let folder = p
                        .get(6)
                        .copied()
                        .map(str::trim)
                        .filter(|s| !s.is_empty())
                        .map(PathBuf::from);
                    last.sheets.push(Sheet {
                        id,
                        title,
                        folder,
                        view,
                        scale,
                        sort,
                        ascending: match p.get(7).copied() {
                            Some("asc") => true,
                            Some("desc") => false,
                            _ => !matches!(sort, SortBy::Size | SortBy::Date),
                        },
                        entries: Vec::new(),
                        scroll: 0,
                    });
                }
            }
            _ => (),
        }
    }
    out.retain(|(f, _)| !f.sheets.is_empty());
    out.into_iter()
        .map(|(mut f, saved)| {
            f.active = saved.unwrap_or(0).min(f.sheets.len() - 1);
            f.w = f.w.max(min_fence_width(&f.sheets, f.dpi));
            f
        })
        .collect()
}

pub fn load_file(path: &Path) -> Vec<Fence> {
    std::fs::read_to_string(path)
        .map(|s| load_text(&s))
        .unwrap_or_default()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fences_roundtrip() {
        let mut sh = Sheet::new("s_1".into(), "收纳格 1".into());
        sh.folder = Some(PathBuf::from(r"D:\Work\Docs"));
        sh.view = View::List;
        sh.scale = 125;
        sh.sort = SortBy::Type;
        sh.ascending = false;
        let f = Fence {
            sheets: vec![sh, Sheet::new("s_2".into(), "工作".into())],
            active: 1,
            x: 120,
            y: 80,
            w: 360,
            h: 280,
            dpi: 144,
            locked: true,
            hwnd: 0,
            sel: Selection::default(),
        };
        let text = save_text(&[f]);
        let loaded = load_text(&text);
        assert_eq!(loaded.len(), 1);
        assert_eq!(loaded[0].active, 1);
        assert_eq!(loaded[0].dpi, 144);
        assert!(loaded[0].locked);
        assert_eq!(loaded[0].sheets.len(), 2);
        assert_eq!(
            loaded[0].sheets[0].folder.as_deref(),
            Some(Path::new(r"D:\Work\Docs"))
        );
        assert_eq!(loaded[0].sheets[1].folder, None);
        assert_eq!(loaded[0].sheets[0].view, View::List);
        assert_eq!(loaded[0].sheets[0].scale, 125);
        assert_eq!(loaded[0].sheets[0].sort, SortBy::Type);
        assert!(!loaded[0].sheets[0].ascending);
        assert!(loaded[0].sheets[1].ascending);
        assert_eq!(loaded[0].sheets[1].title, "工作");
    }

    #[test]
    fn type_sort_keeps_folders_first_and_groups_extensions_naturally() {
        let mut entries = ["a.txt", "b2.PNG", "b10.png", "folder.txt"].map(|name| Entry {
            path: name.into(), name: name.to_owned(), size: 0, modified: 0, dir: name.starts_with("folder")
        });
        entries.sort_by(|a,b| compare_entries(a,b,SortBy::Type,true));
        assert_eq!(entries.each_ref().map(|e| e.name.as_str()), ["folder.txt", "b2.PNG", "b10.png", "a.txt"]);
        entries.sort_by(|a,b| compare_entries(a,b,SortBy::Type,false));
        assert_eq!(entries.each_ref().map(|e| e.name.as_str()), ["folder.txt", "a.txt", "b10.png", "b2.PNG"]);
    }

    #[test]
    fn prefs_roundtrip() {
        let p = AppPrefs {
            opacity_pct: 40,
            dark: true,
        };
        assert_eq!(AppPrefs::load(&p.save_text()), p);
    }

    #[test]
    fn shown_name_strips_lnk_and_url() {
        assert_eq!(shown_name("Chrome.lnk"), "Chrome");
        assert_eq!(shown_name("Game.URL"), "Game");
        assert_eq!(shown_name("report.docx"), "report.docx");
    }

    #[test]
    fn blank_space_does_not_hit_items() {
        let mut sh = Sheet::new("s_1".into(), "收纳格 1".into());
        sh.entries.push(Entry {
            path: PathBuf::from("申请"),
            name: "申请".into(),
            dir: true,
            size: 0,
            modified: 0,
        });
        // Icon view: center of icon hits, far corner/below short label misses
        assert_eq!(item_at(POINT { x: 49, y: 65 }, &sh, 340, 96), Some(0));
        assert_eq!(item_at(POINT { x: 10, y: 120 }, &sh, 340, 96), None);
        assert_eq!(item_at(POINT { x: 250, y: 65 }, &sh, 340, 96), None);

        // List view: clicking on text hits, clicking far right blank space misses
        sh.view = View::List;
        assert_eq!(item_at(POINT { x: 40, y: 50 }, &sh, 340, 96), Some(0));
        assert_eq!(item_at(POINT { x: 260, y: 50 }, &sh, 340, 96), None);
    }
}
