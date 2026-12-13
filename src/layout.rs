//! Windows-style switcher grid: uniform-height thumbnails whose widths follow each window's
//! aspect ratio, wrapped into centered rows that shrink until everything fits on screen.
//! When even the smallest thumbnails do not fit, the panel shows as many whole rows as fit and
//! scrolls by rows, with a scrollbar on its right edge.

use crate::config::Config;

#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Rect {
    pub x: f32,
    pub y: f32,
    pub w: f32,
    pub h: f32,
}

impl Rect {
    pub fn contains(&self, px: f32, py: f32) -> bool {
        px >= self.x && py >= self.y && px < self.x + self.w && py < self.y + self.h
    }
    pub fn offset(&self, dx: f32, dy: f32) -> Rect {
        Rect { x: self.x + dx, y: self.y + dy, ..*self }
    }
    pub fn center_x(&self) -> f32 {
        self.x + self.w / 2.0
    }
}

#[derive(Clone, Debug)]
pub struct Cell {
    /// Whole cell (selection highlight), panel-local.
    pub rect: Rect,
    /// Icon + title strip, panel-local.
    pub header: Rect,
    /// Preview rect fitted to the window's aspect ratio inside `slot`, panel-local, pixel-snapped.
    pub thumb: Rect,
    /// Close button (shown on the selected cell), panel-local.
    pub close: Rect,
}

#[derive(Clone, Debug)]
pub struct Layout {
    /// Panel rect in output (root surface) logical coordinates, pixel-snapped.
    pub panel: Rect,
    /// Cells in panel-local coordinates of the current view: rows above the view have negative
    /// y, rows below it lie past the panel's lower edge. Use `in_view` before drawing one.
    pub cells: Vec<Cell>,
    pub rows: Vec<std::ops::Range<usize>>,
    /// First row shown in the panel.
    pub first_row: usize,
    /// Number of whole rows the panel shows (= `rows.len()` when nothing scrolls).
    pub page_rows: usize,
    /// Scrollbar track and thumb, panel-local; `None` when everything fits.
    pub scrollbar: Option<(Rect, Rect)>,
    /// Vertical distance from one row to the next.
    pub pitch: f32,
    /// Area under the grid for the selected window's path and name (`caption = true`),
    /// panel-local.
    pub caption: Option<Rect>,
}

pub const PANEL_PAD: f32 = 16.0;
pub const CELL_PAD: f32 = 8.0;
pub const GAP: f32 = 6.0;
/// Scrollbar width and the space between it and the cells.
pub const SCROLLBAR_W: f32 = 6.0;
pub const SCROLLBAR_GAP: f32 = 8.0;

pub fn header_height(cfg: &Config) -> f32 {
    (cfg.icon_size.max(cfg.font_size * 1.45) + 8.0).round()
}

/// `aspects[i]` = width / height of window i. `first_row` is the requested first visible row;
/// it is clamped so the last page is full.
pub fn compute(cfg: &Config, out_w: f32, out_h: f32, aspects: &[f32], first_row: usize) -> Layout {
    let header = header_height(cfg);
    let max_w = (out_w * cfg.max_width_fraction).max(200.0);
    let max_h = (out_h * cfg.max_height_fraction).max(150.0);
    let full_inner = max_w - 2.0 * PANEL_PAD;
    let rows_h = |n: usize, cell_h: f32| n as f32 * cell_h + n.saturating_sub(1) as f32 * GAP;
    // The caption lines under the grid take their height from the grid's share.
    let caption_h = if cfg.caption { (CAPTION_LINES * caption_line_height(cfg) + 2.0 * GAP).round() } else { 0.0 };
    let max_h = (max_h - caption_h).max(cfg.min_thumbnail_height + 2.0 * PANEL_PAD);

    let mut th = cfg.thumbnail_height;
    let mut inner_max = full_inner;
    let (widths, rows) = loop {
        let widths = cell_widths(aspects, th, inner_max);
        let rows = balanced_rows(&widths, inner_max);
        let cell_h = 2.0 * CELL_PAD + header + th;
        let fits = rows_h(rows.len(), cell_h) + 2.0 * PANEL_PAD <= max_h;
        if fits {
            break (widths, rows);
        }
        if th > cfg.min_thumbnail_height {
            th = (th * 0.92).max(cfg.min_thumbnail_height).floor();
            continue;
        }
        // Smallest thumbnails and still too tall: the grid scrolls. Make room for the scrollbar
        // once and pack again with the narrower width.
        if inner_max == full_inner {
            inner_max = full_inner - SCROLLBAR_W - SCROLLBAR_GAP;
            continue;
        }
        break (widths, rows);
    };

    let cell_h = (2.0 * CELL_PAD + header + th).round();
    let pitch = cell_h + GAP;
    let page_rows = if rows_h(rows.len(), cell_h) + 2.0 * PANEL_PAD <= max_h {
        rows.len()
    } else {
        (((max_h - 2.0 * PANEL_PAD + GAP) / pitch).floor() as usize).clamp(1, rows.len().max(1))
    };
    let scrolls = page_rows < rows.len();
    let first_row = first_row.min(rows.len().saturating_sub(page_rows));
    let bar_w = if scrolls { SCROLLBAR_W + SCROLLBAR_GAP } else { 0.0 };

    let row_w = |r: &std::ops::Range<usize>| widths[r.clone()].iter().sum::<f32>() + GAP * (r.len().saturating_sub(1)) as f32;
    // With a caption a narrow grid (few windows) still leaves room to read a path.
    let min_inner = if cfg.caption { CAPTION_MIN_W.min(full_inner) } else { 160.0 };
    let inner_w = rows.iter().map(row_w).fold(0.0f32, f32::max).max(min_inner);
    let panel_w = (inner_w + bar_w + 2.0 * PANEL_PAD).round();
    let grid_h = rows_h(page_rows, cell_h);
    let panel_h = (grid_h + caption_h + 2.0 * PANEL_PAD).round();
    let panel = Rect {
        x: ((out_w - panel_w) / 2.0).round().max(0.0),
        y: ((out_h - panel_h) / 2.0).round().max(0.0),
        w: panel_w,
        h: panel_h,
    };

    let mut cells = Vec::with_capacity(aspects.len());
    for (ri, r) in rows.iter().enumerate() {
        let mut x = (PANEL_PAD + (inner_w - row_w(r)) / 2.0).round();
        let y = PANEL_PAD + (ri as f32 - first_row as f32) * pitch;
        for i in r.clone() {
            let rect = Rect { x, y, w: widths[i], h: cell_h };
            let header_r = Rect { x: x + CELL_PAD, y: y + CELL_PAD, w: widths[i] - 2.0 * CELL_PAD, h: header };
            let slot = Rect { x: x + CELL_PAD, y: y + CELL_PAD + header, w: widths[i] - 2.0 * CELL_PAD, h: th };
            let thumb = fit(slot, aspects[i]);
            let cs = (header - 6.0).max(14.0);
            let close = Rect { x: header_r.x + header_r.w - cs, y: header_r.y + (header - cs) / 2.0 - 2.0, w: cs, h: cs };
            cells.push(Cell { rect, header: header_r, thumb, close });
            x += widths[i] + GAP;
        }
    }

    let scrollbar = scrolls.then(|| {
        let track = Rect {
            x: panel_w - PANEL_PAD - SCROLLBAR_W,
            y: PANEL_PAD,
            w: SCROLLBAR_W,
            h: grid_h,
        };
        let n = rows.len() as f32;
        let thumb_h = (track.h * page_rows as f32 / n).max(SCROLLBAR_W * 3.0).min(track.h);
        let travel = track.h - thumb_h;
        let max_first = (rows.len() - page_rows) as f32;
        let thumb_y = track.y + travel * first_row as f32 / max_first;
        (track, Rect { y: thumb_y.round(), h: thumb_h.round(), ..track })
    });
    let caption = cfg.caption.then_some(Rect {
        x: PANEL_PAD,
        y: PANEL_PAD + grid_h + 2.0 * GAP,
        w: inner_w + bar_w,
        h: caption_h - 2.0 * GAP,
    });
    Layout { panel, cells, rows, first_row, page_rows, scrollbar, pitch, caption }
}

/// Lines reserved for the caption (App, Path, Name), also when a window needs only two, so
/// the grid does not jump while the selection moves.
pub const CAPTION_LINES: f32 = 3.0;

/// Least inner width of the panel while the caption is shown.
pub const CAPTION_MIN_W: f32 = 560.0;

/// Height of one caption line in logical px.
pub fn caption_line_height(cfg: &Config) -> f32 {
    (cfg.font_size * 1.3).ceil() + 2.0
}

fn cell_widths(aspects: &[f32], th: f32, inner_max: f32) -> Vec<f32> {
    aspects
        .iter()
        .map(|&a| {
            let a = if a.is_finite() && a > 0.0 { a } else { 16.0 / 9.0 };
            // Keep very tall/narrow windows readable and very wide ones bounded.
            ((th * a).clamp(th * 0.75, th * 2.6) + 2.0 * CELL_PAD).min(inner_max).round()
        })
        .collect()
}

/// Greedy packing decides how many rows are needed; then find the narrowest row limit that still
/// fits in that many rows, so rows come out evenly filled (3+3 rather than 5+1).
fn balanced_rows(widths: &[f32], max: f32) -> Vec<std::ops::Range<usize>> {
    let greedy = pack_rows(widths, max);
    let n = greedy.len();
    if n <= 1 {
        return greedy;
    }
    let total: f32 = widths.iter().sum::<f32>() + GAP * (widths.len() - 1) as f32;
    let widest = widths.iter().copied().fold(0.0, f32::max);
    let (mut lo, mut hi) = ((total / n as f32).max(widest), max);
    for _ in 0..24 {
        let mid = (lo + hi) / 2.0;
        if pack_rows(widths, mid).len() <= n {
            hi = mid;
        } else {
            lo = mid;
        }
    }
    pack_rows(widths, hi)
}

fn pack_rows(widths: &[f32], max: f32) -> Vec<std::ops::Range<usize>> {
    let mut rows = Vec::new();
    let mut start = 0;
    let mut w = 0.0;
    for (i, &cw) in widths.iter().enumerate() {
        let next = if i == start { cw } else { w + GAP + cw };
        if i > start && next > max {
            rows.push(start..i);
            start = i;
            w = cw;
        } else {
            w = next;
        }
    }
    if start < widths.len() {
        rows.push(start..widths.len());
    }
    rows
}

/// Largest rect with the given aspect ratio centered inside `slot`, snapped to whole pixels.
pub fn fit(slot: Rect, aspect: f32) -> Rect {
    let a = if aspect.is_finite() && aspect > 0.0 { aspect } else { 16.0 / 9.0 };
    let (w, h) = if slot.w / slot.h > a { (slot.h * a, slot.h) } else { (slot.w, slot.w / a) };
    let w = w.round().max(1.0);
    let h = h.round().max(1.0);
    Rect { x: (slot.x + (slot.w - w) / 2.0).round(), y: (slot.y + (slot.h - h) / 2.0).round(), w, h }
}

impl Layout {
    pub fn row_of(&self, idx: usize) -> usize {
        self.rows.iter().position(|r| r.contains(&idx)).unwrap_or(0)
    }

    /// Index of the cell in the row `delta` rows away whose center is closest horizontally.
    pub fn vertical_neighbor(&self, idx: usize, delta: isize) -> usize {
        if self.rows.is_empty() || idx >= self.cells.len() {
            return idx;
        }
        let n = self.rows.len() as isize;
        let row = (self.row_of(idx) as isize + delta).rem_euclid(n) as usize;
        let cx = self.cells[idx].rect.center_x();
        self.rows[row]
            .clone()
            .min_by(|&a, &b| {
                let da = (self.cells[a].rect.center_x() - cx).abs();
                let db = (self.cells[b].rect.center_x() - cx).abs();
                da.total_cmp(&db)
            })
            .unwrap_or(idx)
    }

    /// Whether cell `idx` lies in the rows the panel currently shows.
    pub fn in_view(&self, idx: usize) -> bool {
        let r = self.row_of(idx);
        idx < self.cells.len() && r >= self.first_row && r < self.first_row + self.page_rows
    }

    /// The first row to show so that cell `idx` is visible, scrolling as little as possible.
    pub fn first_row_showing(&self, idx: usize) -> usize {
        let r = self.row_of(idx);
        if r < self.first_row {
            r
        } else if r >= self.first_row + self.page_rows {
            r + 1 - self.page_rows
        } else {
            self.first_row
        }
    }

    /// Largest valid first row.
    pub fn max_first_row(&self) -> usize {
        self.rows.len().saturating_sub(self.page_rows)
    }

    /// Whether root-surface point (x, y) is on the scrollbar. The hit area is widened to the
    /// gap left of the bar, so a finger finds it too.
    pub fn on_scrollbar(&self, x: f32, y: f32) -> bool {
        self.scrollbar.is_some_and(|(track, _)| {
            let wide = Rect { x: track.x - SCROLLBAR_GAP, w: track.w + SCROLLBAR_GAP + PANEL_PAD, ..track };
            wide.contains(x - self.panel.x, y - self.panel.y)
        })
    }

    /// First row that puts the scrollbar thumb's centre at root-surface height `y`.
    pub fn first_row_at(&self, y: f32) -> usize {
        let Some((track, thumb)) = self.scrollbar else { return 0 };
        let travel = (track.h - thumb.h).max(1.0);
        let frac = ((y - self.panel.y - track.y - thumb.h / 2.0) / travel).clamp(0.0, 1.0);
        (frac * self.max_first_row() as f32).round() as usize
    }

    /// Hit test in root-surface coordinates; only cells in view can be hit.
    pub fn hit(&self, x: f32, y: f32) -> Option<usize> {
        let (px, py) = (x - self.panel.x, y - self.panel.y);
        (0..self.cells.len()).find(|&i| self.in_view(i) && self.cells[i].rect.contains(px, py))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fits_on_screen() {
        let cfg = Config::default();
        for n in [1usize, 2, 5, 12, 40, 120] {
            let aspects: Vec<f32> = (0..n).map(|i| [1.78, 1.33, 0.6, 2.4][i % 4]).collect();
            let l = compute(&cfg, 1920.0, 1080.0, &aspects, 0);
            assert_eq!(l.cells.len(), n);
            assert!(l.panel.w <= 1920.0 * cfg.max_width_fraction + 1.0, "n={n} w={}", l.panel.w);
            assert!(l.panel.h <= 1080.0 * cfg.max_height_fraction + 1.0, "n={n} h={}", l.panel.h);
            for c in &l.cells {
                assert!(c.rect.x >= 0.0 && c.rect.x + c.rect.w <= l.panel.w + 0.5);
                assert!(c.rect.x <= c.thumb.x && c.thumb.x + c.thumb.w <= c.rect.x + c.rect.w + 0.5);
            }
        }
    }

    #[test]
    fn neighbors() {
        let cfg = Config::default();
        let l = compute(&cfg, 1000.0, 2000.0, &[1.78; 9], 0);
        assert!(l.rows.len() > 1);
        let below = l.vertical_neighbor(0, 1);
        assert_eq!(l.row_of(below), 1);
        assert_eq!(l.vertical_neighbor(below, -1), 0);
    }
}

#[cfg(test)]
mod scroll_tests {
    use super::*;

    fn many(n: usize, first_row: usize) -> Layout {
        compute(&Config::default(), 1920.0, 1080.0, &vec![1.78; n], first_row)
    }

    #[test]
    fn few_windows_do_not_scroll() {
        let l = many(12, 5);
        assert_eq!(l.page_rows, l.rows.len());
        assert_eq!(l.first_row, 0);
        assert!(l.scrollbar.is_none());
        assert!((0..12).all(|i| l.in_view(i)));
    }

    #[test]
    fn many_windows_scroll_by_rows() {
        let l = many(300, 0);
        assert!(l.page_rows < l.rows.len(), "300 windows must overflow 1080 px");
        let (track, thumb) = l.scrollbar.expect("scrollbar");
        assert!(thumb.y >= track.y && thumb.y + thumb.h <= track.y + track.h + 0.5);
        // Every visible cell lies inside the panel, every hidden one outside it.
        for (i, c) in l.cells.iter().enumerate() {
            let inside = c.rect.y >= 0.0 && c.rect.y + c.rect.h <= l.panel.h + 0.5;
            assert_eq!(inside, l.in_view(i), "cell {i}");
            assert!(c.rect.x + c.rect.w <= track.x, "cell {i} overlaps the scrollbar");
        }
    }

    #[test]
    fn last_window_scrolls_into_view() {
        let l = many(300, 0);
        let last = l.cells.len() - 1;
        assert!(!l.in_view(last));
        let first = l.first_row_showing(last);
        assert_eq!(first, l.max_first_row());
        let l = many(300, first);
        assert!(l.in_view(last));
        let (track, thumb) = l.scrollbar.unwrap();
        assert!((thumb.y + thumb.h - (track.y + track.h)).abs() <= 1.0, "thumb at the end of the track");
        // Wrapping back to the first window scrolls to the first row again.
        assert_eq!(l.first_row_showing(0), 0);
    }

    #[test]
    fn first_row_is_clamped() {
        let l = many(300, usize::MAX);
        assert_eq!(l.first_row, l.max_first_row());
    }

    #[test]
    fn scrollbar_position_maps_to_rows() {
        let l = many(300, 0);
        let (track, _) = l.scrollbar.unwrap();
        let (x, upper, lower) = (l.panel.x + track.x + 1.0, l.panel.y + track.y, l.panel.y + track.y + track.h);
        assert!(l.on_scrollbar(x, upper + 5.0));
        assert!(!l.on_scrollbar(l.panel.x + 20.0, upper + 5.0));
        assert_eq!(l.first_row_at(upper - 50.0), 0);
        assert_eq!(l.first_row_at(lower + 50.0), l.max_first_row());
        let mid = l.first_row_at((upper + lower) / 2.0);
        assert!(mid > 0 && mid < l.max_first_row());
    }

    #[test]
    fn caption_sits_under_the_grid() {
        let cfg = Config { caption: true, ..Config::default() };
        for n in [2usize, 12, 300] {
            let l = compute(&cfg, 1920.0, 1080.0, &vec![1.78; n], 0);
            let c = l.caption.expect("caption area");
            assert!(l.panel.h <= 1080.0 * cfg.max_height_fraction + 1.0, "n={n} h={}", l.panel.h);
            assert!(l.panel.w >= CAPTION_MIN_W, "n={n}: room for a path");
            let grid_end = (0..n).filter(|&i| l.in_view(i)).map(|i| l.cells[i].rect.y + l.cells[i].rect.h).fold(0.0, f32::max);
            assert!(c.y >= grid_end && c.y + c.h <= l.panel.h + 0.5, "n={n}");
            assert!(c.h >= CAPTION_LINES * caption_line_height(&cfg) - 0.5);
        }
        assert!(compute(&Config::default(), 1920.0, 1080.0, &[1.78; 2], 0).caption.is_none());
    }

    #[test]
    fn hidden_cells_are_not_hit() {
        let l = many(300, 0);
        let hidden = (0..l.cells.len()).find(|&i| !l.in_view(i)).unwrap();
        let c = &l.cells[hidden].rect;
        assert_ne!(l.hit(l.panel.x + c.x + 1.0, l.panel.y + c.y + 1.0), Some(hidden));
    }
}

#[cfg(test)]
mod balance_tests {
    use super::*;

    #[test]
    fn rows_are_balanced() {
        let widths = [300.0; 6];
        let rows = balanced_rows(&widths, 1600.0); // greedy would give 5 + 1
        assert_eq!(rows, vec![0..3, 3..6]);
        assert_eq!(balanced_rows(&widths, 2000.0), vec![0..6]);
    }
}
