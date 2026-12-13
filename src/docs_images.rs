//! Generates the pictures of the fork's README (`docs/fork/*.png`) from demo data: a synthetic
//! desktop and synthetic window contents, with the switcher drawn by pivot's real layout and
//! rendering code. Run with `cargo test docs_images -- --ignored`; needs the Papirus icon theme
//! for the app icons (letter avatars otherwise).

use std::path::Path;

use resvg::tiny_skia::{Color, FillRule, LineJoin, Paint, PathBuilder, Pixmap, PixmapPaint, Rect as SkRect, Stroke, Transform};

use crate::config::{Config, HoverSelect, Palette};
use crate::layout::{self, Rect};
use crate::render::{CaptionPos, Item, Renderer};

/// Logical screen size and scale of the pictures (1920x1080 pixels).
const W: f32 = 1280.0;
const H: f32 = 720.0;
const SCALE: f32 = 1.5;

#[derive(Clone, Copy)]
enum Kind {
    Terminal,
    Browser,
    Editor,
    Video,
    Photo,
    Files,
    Document,
}

struct Win {
    title: &'static str,
    app_id: &'static str,
    kind: Kind,
    aspect: f32,
}

const fn win(title: &'static str, app_id: &'static str, kind: Kind, aspect: f32) -> Win {
    Win { title, app_id, kind, aspect }
}

/// Demo apps: .desktop files with a name and a Papirus icon, in a temporary XDG_DATA_HOME.
const APPS: [(&str, &str, &str); 8] = [
    ("vlc", "VLC media player", "vlc"),
    ("firefox", "Firefox Web Browser", "firefox"),
    ("com.system76.CosmicTerm", "COSMIC Terminal", "utilities-terminal"),
    ("com.system76.CosmicEdit", "COSMIC Text Editor", "accessories-text-editor"),
    ("com.system76.CosmicFiles", "COSMIC Files", "system-file-manager"),
    ("org.gnome.eog", "Image Viewer", "eog"),
    ("thunderbird", "Thunderbird Mail", "thunderbird"),
    ("libreoffice-writer", "LibreOffice Writer", "libreoffice-writer"),
];

fn demo_apps() {
    let dir = std::env::temp_dir().join("pivot-docs-images");
    let apps = dir.join("applications");
    std::fs::create_dir_all(&apps).unwrap();
    for (id, name, icon) in APPS {
        let entry = format!("[Desktop Entry]\nType=Application\nName={name}\nIcon={icon}\nExec=true\n");
        std::fs::write(apps.join(format!("{id}.desktop")), entry).unwrap();
    }
    // The generator runs on its own (--ignored), so changing the environment is safe here.
    std::env::set_var("XDG_DATA_HOME", &dir);
}

fn rgb(r: u8, g: u8, b: u8) -> Color {
    Color::from_rgba8(r, g, b, 255)
}

fn fill(pm: &mut Pixmap, x: f32, y: f32, w: f32, h: f32, c: Color) {
    if let Some(r) = SkRect::from_xywh(x, y, w.max(0.5), h.max(0.5)) {
        let mut p = Paint::default();
        p.set_color(c);
        p.anti_alias = true;
        pm.fill_rect(r, &p, Transform::identity(), None);
    }
}

fn poly(pm: &mut Pixmap, pts: &[(f32, f32)], c: Color) {
    let mut pb = PathBuilder::new();
    pb.move_to(pts[0].0, pts[0].1);
    for &(x, y) in &pts[1..] {
        pb.line_to(x, y);
    }
    pb.close();
    if let Some(path) = pb.finish() {
        let mut p = Paint::default();
        p.set_color(c);
        p.anti_alias = true;
        pm.fill_path(&path, &p, FillRule::Winding, Transform::identity(), None);
    }
}

/// Vertical gradient from colour `upper` to colour `lower`, one pixel row at a time.
fn gradient(pm: &mut Pixmap, x: f32, y: f32, w: f32, h: f32, upper: [u8; 3], lower: [u8; 3]) {
    let n = h.ceil().max(1.0) as usize;
    for i in 0..n {
        let t = i as f32 / n as f32;
        let m = |a: u8, b: u8| (a as f32 + (b as f32 - a as f32) * t) as u8;
        // Rows overlap by half a pixel so nothing behind shows through anti-aliased edges.
        let h_row = if i + 1 == n { (y + h - (y + i as f32)).max(0.5) } else { 1.5 };
        fill(pm, x, y + i as f32, w, h_row, rgb(m(upper[0], lower[0]), m(upper[1], lower[1]), m(upper[2], lower[2])));
    }
}

/// Small deterministic number source for the text-like bars.
struct Lcg(u32);

impl Lcg {
    fn next(&mut self) -> f32 {
        self.0 = self.0.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
        (self.0 >> 8) as f32 / (1u32 << 24) as f32
    }
}

/// Bars that look like lines of text.
fn text_lines(pm: &mut Pixmap, r: (f32, f32, f32, f32), line: f32, colors: &[Color], seed: u32) {
    let (x, y, w, h) = r;
    let mut rng = Lcg(seed);
    let mut yy = y;
    while yy + line * 0.5 < y + h {
        let indent = if rng.next() < 0.3 { w * 0.06 } else { 0.0 };
        let len = (0.25 + rng.next() * 0.65) * (w - indent);
        let c = colors[(rng.next() * colors.len() as f32) as usize % colors.len()];
        fill(pm, x + indent, yy, len, line * 0.45, c);
        yy += line;
    }
}

/// A synthetic window content in the pixel rectangle `r`.
fn window(pm: &mut Pixmap, r: Rect, kind: Kind, seed: u32) {
    let (x, y, w, h) = (r.x, r.y, r.w, r.h);
    let bar = (h * 0.07).max(6.0);
    let dark_bar = rgb(36, 36, 40);
    match kind {
        Kind::Terminal => {
            fill(pm, x, y, w, h, rgb(24, 24, 28));
            fill(pm, x, y, w, bar, dark_bar);
            text_lines(pm, (x + w * 0.04, y + bar * 1.6, w * 0.9, h - bar * 2.0), h * 0.055, &[rgb(120, 200, 120), rgb(200, 200, 205), rgb(110, 160, 230)], seed);
        }
        Kind::Editor => {
            fill(pm, x, y, w, h, rgb(30, 32, 38));
            fill(pm, x, y, w, bar, dark_bar);
            fill(pm, x, y + bar, w * 0.07, h - bar, rgb(26, 27, 32));
            text_lines(pm, (x + w * 0.1, y + bar * 1.5, w * 0.85, h - bar * 2.0), h * 0.05, &[rgb(198, 120, 221), rgb(152, 195, 121), rgb(97, 175, 239), rgb(171, 178, 191)], seed);
        }
        Kind::Browser => {
            fill(pm, x, y, w, h, rgb(250, 250, 252));
            fill(pm, x, y, w, bar * 2.0, rgb(43, 42, 51));
            fill(pm, x + w * 0.15, y + bar * 1.15, w * 0.7, bar * 0.6, rgb(28, 27, 34));
            fill(pm, x + w * 0.12, y + bar * 3.0, w * 0.45, h * 0.06, rgb(40, 40, 48));
            text_lines(pm, (x + w * 0.12, y + bar * 3.0 + h * 0.11, w * 0.76, h * 0.6), h * 0.045, &[rgb(120, 120, 130), rgb(150, 150, 160)], seed);
        }
        Kind::Document => {
            fill(pm, x, y, w, h, rgb(214, 214, 220));
            fill(pm, x, y, w, bar * 1.4, rgb(240, 240, 244));
            fill(pm, x + w * 0.2, y + bar * 2.0, w * 0.6, h - bar * 2.4, rgb(255, 255, 255));
            text_lines(pm, (x + w * 0.25, y + bar * 3.0, w * 0.5, h - bar * 4.0), h * 0.04, &[rgb(90, 90, 100)], seed);
        }
        Kind::Files => {
            fill(pm, x, y, w, h, rgb(32, 33, 38));
            fill(pm, x, y, w, bar, dark_bar);
            fill(pm, x, y + bar, w * 0.22, h - bar, rgb(27, 28, 33));
            text_lines(pm, (x + w * 0.03, y + bar * 1.8, w * 0.16, h * 0.6), h * 0.07, &[rgb(150, 150, 160)], seed);
            let s = w * 0.09;
            for row in 0..3 {
                for col in 0..5 {
                    let fx = x + w * 0.28 + col as f32 * s * 1.45;
                    let fy = y + bar * 2.0 + row as f32 * s * 1.5;
                    fill(pm, fx, fy, s, s * 0.75, rgb(98, 160, 234));
                }
            }
        }
        Kind::Video => {
            gradient(pm, x, y, w, h * 0.75, [44, 32, 78], [236, 133, 84]);
            poly(pm, &[(x, y + h * 0.75), (x + w * 0.3, y + h * 0.55), (x + w * 0.6, y + h * 0.7), (x + w, y + h * 0.5), (x + w, y + h), (x, y + h)], rgb(52, 34, 66));
            let sun = (x + w * 0.62, y + h * 0.58, h * 0.1);
            poly(pm, &(0..24).map(|i| {
                let a = i as f32 / 24.0 * std::f32::consts::TAU;
                (sun.0 + sun.2 * a.cos(), sun.1 + sun.2 * a.sin())
            }).collect::<Vec<_>>(), rgb(255, 214, 140));
            fill(pm, x, y + h * 0.88, w, h * 0.12, rgb(20, 20, 24));
            fill(pm, x + w * 0.1, y + h * 0.935, w * 0.8, 2.0, rgb(90, 90, 96));
            fill(pm, x + w * 0.1, y + h * 0.935, w * 0.36, 2.0, rgb(255, 136, 0));
        }
        Kind::Photo => {
            fill(pm, x, y, w, h, rgb(28, 28, 32));
            let (px, py, pw, ph) = (x + w * 0.1, y + bar * 1.3, w * 0.8, h - bar * 2.2);
            gradient(pm, px, py, pw, ph * 0.6, [96, 160, 220], [190, 222, 240]);
            gradient(pm, px, py + ph * 0.6, pw, ph * 0.4, [40, 110, 150], [20, 60, 90]);
            poly(pm, &[(px, py + ph * 0.62), (px + pw * 0.35, py + ph * 0.2), (px + pw * 0.6, py + ph * 0.62)], rgb(90, 100, 110));
            poly(pm, &[(px + pw * 0.3, py + ph * 0.62), (px + pw * 0.7, py + ph * 0.3), (px + pw, py + ph * 0.62)], rgb(70, 80, 92));
        }
    }
}

/// Mouse pointer with its tip at (x, y) pixels: black arrow with a white outline.
fn pointer(pm: &mut Pixmap, x: f32, y: f32) {
    let s = 1.3 * SCALE;
    let shape = [(0.0, 0.0), (0.0, 17.0), (4.2, 13.2), (7.0, 19.5), (9.6, 18.4), (6.9, 12.2), (12.2, 12.2)];
    let mut pb = PathBuilder::new();
    pb.move_to(x, y);
    for &(a, b) in &shape[1..] {
        pb.line_to(x + a * s, y + b * s);
    }
    pb.close();
    let path = pb.finish().unwrap();
    let mut p = Paint { anti_alias: true, ..Default::default() };
    p.set_color(rgb(255, 255, 255));
    let stroke = Stroke { width: 2.2 * SCALE, line_join: LineJoin::Round, ..Default::default() };
    pm.stroke_path(&path, &p, &stroke, Transform::identity(), None);
    p.set_color(rgb(15, 15, 18));
    pm.fill_path(&path, &p, FillRule::Winding, Transform::identity(), None);
}

/// Desktop: gradient, a large window behind the switcher, upper panel and dock, all dimmed.
fn desktop() -> Pixmap {
    let (pw, ph) = ((W * SCALE) as u32, (H * SCALE) as u32);
    let mut pm = Pixmap::new(pw, ph).unwrap();
    gradient(&mut pm, 0.0, 0.0, pw as f32, ph as f32, [22, 34, 58], [44, 26, 52]);
    let s = SCALE;
    // A large terminal behind the switcher, with lines of normal size.
    let (bx, by, bw, bh) = (150.0 * s, 70.0 * s, 980.0 * s, 560.0 * s);
    fill(&mut pm, bx, by, bw, bh, rgb(24, 24, 28));
    fill(&mut pm, bx, by, bw, 26.0 * s, rgb(36, 36, 40));
    text_lines(&mut pm, (bx + 24.0 * s, by + 44.0 * s, bw * 0.7, bh - 60.0 * s), 20.0 * s, &[rgb(70, 120, 70), rgb(110, 110, 115)], 7);
    fill(&mut pm, 0.0, 0.0, pw as f32, 22.0 * s, rgb(14, 14, 16));
    fill(&mut pm, 480.0 * s, 680.0 * s, 320.0 * s, 34.0 * s, rgb(28, 28, 32));
    // pivot dims the desktop behind the grid.
    fill(&mut pm, 0.0, 0.0, pw as f32, ph as f32, Color::from_rgba8(0, 0, 0, 170));
    pm
}

struct Shot<'a> {
    file: &'a str,
    wins: &'a [Win],
    selected: usize,
    first_row: usize,
    cfg: Config,
    files: Vec<Option<&'a Path>>,
    sel: Option<(CaptionPos, CaptionPos)>,
    hovered: Option<usize>,
    /// Pointer: at the end of the caption selection, or over this cell.
    pointer_on_cell: Option<usize>,
}

fn shot(r: &mut Renderer, s: &Shot) {
    let pal = Palette::resolve(&s.cfg);
    let aspects: Vec<f32> = s.wins.iter().map(|w| w.aspect).collect();
    let l = layout::compute(&s.cfg, W, H, &aspects, s.first_row);
    let items: Vec<Item> = s
        .wins
        .iter()
        .enumerate()
        .map(|(i, w)| Item {
            title: w.title,
            app_id: w.app_id,
            has_preview: true,
            file: s.files.get(i).copied().flatten(),
            sel: s.sel.filter(|_| i == s.selected),
            hovered: s.hovered == Some(i),
        })
        .collect();
    let panel = r.render(&s.cfg, &pal, &l, &items, s.selected, false, SCALE).expect("panel");
    let mut pm = desktop();
    let (ox, oy) = (l.panel.x * SCALE, l.panel.y * SCALE);
    pm.draw_pixmap(ox as i32, oy as i32, panel.as_ref(), &PixmapPaint::default(), Transform::identity(), None);
    for (i, (cell, w)) in l.cells.iter().zip(s.wins).enumerate().filter(|(i, _)| l.in_view(*i)) {
        let t = cell.thumb;
        let px = Rect { x: ox + t.x * SCALE, y: oy + t.y * SCALE, w: t.w * SCALE, h: t.h * SCALE };
        window(&mut pm, px, w.kind, 11 + i as u32 * 7);
    }
    if let Some(i) = s.pointer_on_cell {
        let c = l.cells[i].thumb;
        pointer(&mut pm, ox + (c.x + c.w * 0.55) * SCALE, oy + (c.y + c.h * 0.45) * SCALE);
    } else if let Some((_, end)) = s.sel {
        let row = &r.caption_rows[end.0];
        pointer(&mut pm, ox + row.x + row.x_of(end.1), oy + (row.y0 + row.y1) / 2.0);
    }
    let out = Path::new(env!("CARGO_MANIFEST_DIR")).join("docs/fork").join(s.file);
    std::fs::create_dir_all(out.parent().unwrap()).unwrap();
    pm.save_png(&out).unwrap();
}

#[test]
#[ignore = "writes docs/fork/*.png; run on purpose"]
fn docs_images() {
    demo_apps();
    let base = Config { caption: true, icon_theme: Some("Papirus".into()), ..Config::default() };
    let mut r = Renderer::new(base.icon_theme.clone());
    r.icons.refresh_desktop_index();
    use Kind::*;

    // 1. Many windows: the grid scrolls by rows, with a scrollbar.
    let titles = [
        ("demo@laptop: ~/Projects/pivot", "com.system76.CosmicTerm", Terminal),
        ("pivot: live Alt+Tab previews — Mozilla Firefox", "firefox", Browser),
        ("app.rs — ~/Projects/pivot/src — COSMIC Text Editor", "com.system76.CosmicEdit", Editor),
        ("sunset.mp4 - VLC media player", "vlc", Video),
        ("Pictures", "com.system76.CosmicFiles", Files),
        ("lake.jpg", "org.gnome.eog", Photo),
        ("Inbox — Thunderbird", "thunderbird", Document),
        ("report.odt - LibreOffice Writer", "libreoffice-writer", Document),
    ];
    let many: Vec<Win> = (0..40).map(|i| {
        let (t, a, k) = titles[i % titles.len()];
        win(t, a, k, [1.6, 1.78, 1.5, 1.33][i % 4])
    }).collect();
    shot(&mut r, &Shot {
        file: "scroll.png", wins: &many, selected: 17, first_row: 2, cfg: base.clone(),
        files: vec![], sel: None, hovered: None, pointer_on_cell: None,
    });

    // 2. Caption of a video: its folder found by pivot, part of the path selected with the
    //    mouse; the pointer passed over another window, which only got a frame.
    let six = [
        win("holiday-2026.mp4 - VLC media player", "vlc", Video, 1.78),
        win("demo@laptop: ~/Projects/pivot", "com.system76.CosmicTerm", Terminal, 1.6),
        win("lake.jpg", "org.gnome.eog", Photo, 1.5),
        win("pivot: live Alt+Tab previews — Mozilla Firefox", "firefox", Browser, 1.6),
        win("Videos", "com.system76.CosmicFiles", Files, 1.6),
        win("notes.md — ~/Documents — COSMIC Text Editor", "com.system76.CosmicEdit", Editor, 1.6),
    ];
    let video = Path::new("/home/demo/Videos/Holiday 2026/holiday-2026.mp4");
    let rest = Config { hover_select: HoverSelect::Rest, ..base.clone() };
    shot(&mut r, &Shot {
        file: "caption-select.png", wins: &six, selected: 0, first_row: 0, cfg: rest.clone(),
        files: vec![Some(video)], sel: Some(((1, 6), (1, 25))), hovered: Some(4), pointer_on_cell: None,
    });

    // 3. Path from the title of an editor; the pointer resting on another window frames it.
    shot(&mut r, &Shot {
        file: "caption-path.png", wins: &six, selected: 5, first_row: 0, cfg: rest,
        files: vec![], sel: None, hovered: Some(1), pointer_on_cell: Some(1),
    });

    // 4. A window without a path: App and Title.
    shot(&mut r, &Shot {
        file: "caption-title.png", wins: &six, selected: 3, first_row: 0, cfg: base,
        files: vec![], sel: None, hovered: None, pointer_on_cell: None,
    });
}
