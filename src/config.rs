//! User configuration (`$XDG_CONFIG_HOME/pivot/config.toml`) and color palette resolution.

use serde::Deserialize;
use std::path::PathBuf;

#[derive(Deserialize, Clone, Debug, PartialEq, Eq, Default)]
#[serde(rename_all = "lowercase")]
pub enum ThemeMode {
    #[default]
    Auto,
    Dark,
    Light,
}

/// How the selected window is highlighted.
#[derive(Deserialize, Clone, Copy, Debug, PartialEq, Eq, Default)]
#[serde(rename_all = "kebab-case")]
pub enum SelectionStyle {
    /// Accent outline + soft accent fill.
    #[default]
    Both,
    Outline,
    Fill,
    /// Accent bar under the selected window.
    Underline,
    /// Outline with a soft outer glow.
    Glow,
}

/// What releasing Alt does when the selection was not moved after the opening Alt+Tab.
/// Once Tab (or an arrow) moved the selection, releasing Alt always switches to it.
#[derive(Deserialize, Clone, Copy, Debug, PartialEq, Eq, Default)]
#[serde(rename_all = "kebab-case")]
pub enum KeepOpen {
    /// Switch to the selected window (Windows behaviour: a quick tap flips to the previous one).
    #[default]
    Never,
    /// Quick tap still flips; if the grid was already visible, it stays open.
    WhenShown,
    /// The grid stays open: pick with the mouse, touch or keys.
    Always,
}

/// What resting the mouse pointer on a window does.
#[derive(Deserialize, Clone, Copy, Debug, PartialEq, Eq, Default)]
#[serde(rename_all = "kebab-case")]
pub enum HoverSelect {
    /// Select the window under the pointer at once.
    #[default]
    Instant,
    /// Select it once the pointer has rested on it for `hover_rest_ms`; passing over windows
    /// (on the way to the caption, say) only frames them.
    Rest,
    /// Never: only a click selects (and switches).
    Off,
}

/// Steps per second of a held Tab or arrow key, `held` after it went down. Starts at
/// `repeat_rate`, then after `repeat_accel_after_ms` rises linearly over `repeat_ramp_ms` to
/// `repeat_max_rate`. `repeat_rate = 0` uses the keyboard's own rate, without acceleration.
pub fn repeat_rate(cfg: &Config, held: std::time::Duration, keyboard_rate: f32) -> f32 {
    if cfg.repeat_rate <= 0.0 {
        return keyboard_rate;
    }
    let start = cfg.repeat_rate;
    let max = cfg.repeat_max_rate.max(start);
    let after = std::time::Duration::from_millis(cfg.repeat_accel_after_ms);
    let Some(extra) = held.checked_sub(after) else { return start };
    let t = if cfg.repeat_ramp_ms == 0 { 1.0 } else { (extra.as_secs_f32() * 1000.0 / cfg.repeat_ramp_ms as f32).min(1.0) };
    start + (max - start) * t
}

#[derive(Deserialize, Clone, Debug)]
#[serde(default)]
pub struct Config {
    /// Upper bound on preview refresh rate. 0 = no cap: every preview updates as fast as its
    /// window redraws, which is bounded by the monitor refresh rate (60/144/... Hz).
    pub max_fps: u32,
    /// How long Alt must stay held before the switcher becomes visible. A quick Alt+Tab tap
    /// switches to the previous window without flashing the UI (like Windows).
    pub show_delay_ms: u64,
    /// Show the grid as soon as every preview has its first frame, without waiting for
    /// `show_delay_ms` (which is then only the latest it appears). Quick Alt+Tab taps may
    /// flash the grid.
    pub show_when_ready: bool,
    /// Keep the grid open after an Alt+Tab whose selection was not moved. An open grid
    /// switches on a click, a touch, Enter or Alt+Tab (released); Alt alone or Esc closes it.
    pub keep_open: KeepOpen,
    /// Whether the pointer resting on a window selects it, and after how long (`rest`).
    pub hover_select: HoverSelect,
    pub hover_rest_ms: u64,
    /// Two lines under the grid for the selected window: its path and name when the title
    /// carries a path, else its app and the full title.
    pub caption: bool,
    /// Look the folder of an image or video up in /proc and the recent-file lists.
    pub caption_find_files: bool,
    /// Select caption text with the mouse or a finger; Ctrl+C copies it.
    pub caption_copy: bool,
    /// Run through the windows while Tab or an arrow key is held.
    pub key_repeat: bool,
    /// Touchscreen: tap to switch, drag to scroll or to select caption text.
    pub touch: bool,
    /// Keep the window order in XDG_RUNTIME_DIR so a restarted daemon continues with it.
    pub remember_order: bool,
    /// Held Tab/arrow: steps per second at first (0 = keyboard repeat rate, no acceleration),
    pub repeat_rate: f32,
    /// ... the rate it speeds up to,
    pub repeat_max_rate: f32,
    /// ... how long the key must be held before it speeds up,
    pub repeat_accel_after_ms: u64,
    /// ... and how long the speed-up takes. The first repeat waits for the keyboard's delay.
    pub repeat_ramp_ms: u64,
    /// How long the backdrop takes to fade from nothing to its full tint once the switcher
    /// appears. 0 = no fade.
    pub fade_ms: u64,
    /// Start dimming as soon as Alt+Tab is pressed instead of when the grid appears, for
    /// immediate feedback. Quick taps then dim the screen briefly too.
    pub dim_on_press: bool,
    /// Preferred thumbnail height in logical pixels. Shrinks automatically to fit many windows.
    pub thumbnail_height: f32,
    pub min_thumbnail_height: f32,
    /// Maximum fraction of the output the panel may cover.
    pub max_width_fraction: f32,
    pub max_height_fraction: f32,
    pub font_size: f32,
    pub icon_size: f32,
    pub corner_radius: f32,
    /// Panel background opacity (0 = no panel at all, windows float over the backdrop).
    pub panel_opacity: f32,
    /// Panel outline width in logical px (0 = none).
    pub border_width: f32,
    pub border_color: Option<String>,
    /// Opacity of a rounded card drawn behind every window (0 = none). Useful with a
    /// transparent or absent panel so titles stay readable.
    pub card_opacity: f32,
    pub selection: SelectionStyle,
    /// Contrast aids for transparent styles, all 0 = off (0..1 opacity):
    /// dark halo around title text,
    pub text_shadow: f32,
    /// soft drop shadow under each preview,
    pub thumb_shadow: f32,
    /// dark pill behind each icon + title,
    pub title_pill: f32,
    /// and a feathered dark scrim behind the whole grid (fades out over `scrim_feather` px).
    pub scrim: f32,
    pub scrim_feather: f32,
    /// Outline width of the selection highlight in logical px.
    pub selection_width: f32,
    pub theme: ThemeMode,
    /// Hex colors (`#rrggbb` or `#rrggbbaa`). Unset = derived from the COSMIC theme.
    pub accent: Option<String>,
    pub panel_color: Option<String>,
    pub text_color: Option<String>,
    /// Color drawn over the whole screen behind the panel.
    pub backdrop: String,
    /// GPU buffers per preview (2 or 3). 3 gives smoother high refresh rates at more VRAM.
    pub capture_buffers: usize,
    pub include_minimized: bool,
    pub paint_cursors: bool,
    /// Skip dmabuf and capture through shared memory (slow; for debugging driver issues).
    pub force_shm: bool,
    pub icon_theme: Option<String>,
}

impl Default for Config {
    fn default() -> Self {
        Self {
            max_fps: 0,
            show_delay_ms: 70,
            show_when_ready: false,
            keep_open: KeepOpen::Never,
            hover_select: HoverSelect::Instant,
            hover_rest_ms: 200,
            caption: false,
            caption_find_files: true,
            caption_copy: true,
            key_repeat: true,
            touch: true,
            remember_order: true,
            repeat_rate: 8.0,
            repeat_max_rate: 30.0,
            repeat_accel_after_ms: 1000,
            repeat_ramp_ms: 1500,
            fade_ms: 120,
            dim_on_press: false,
            thumbnail_height: 190.0,
            min_thumbnail_height: 70.0,
            max_width_fraction: 0.92,
            max_height_fraction: 0.86,
            font_size: 13.0,
            icon_size: 20.0,
            corner_radius: 14.0,
            panel_opacity: 0.0,
            border_width: 0.0,
            border_color: None,
            card_opacity: 0.0,
            selection: SelectionStyle::Glow,
            text_shadow: 0.0,
            thumb_shadow: 0.0,
            title_pill: 0.0,
            scrim: 0.0,
            scrim_feather: 72.0,
            selection_width: 2.0,
            theme: ThemeMode::Auto,
            accent: None,
            panel_color: None,
            text_color: None,
            backdrop: "#000000a8".into(),
            capture_buffers: 2,
            include_minimized: true,
            paint_cursors: false,
            force_shm: false,
            icon_theme: None,
        }
    }
}

pub fn config_dir() -> PathBuf {
    std::env::var_os("XDG_CONFIG_HOME")
        .map(PathBuf::from)
        .filter(|p| p.is_absolute())
        .unwrap_or_else(|| home().join(".config"))
}

pub fn home() -> PathBuf {
    std::env::var_os("HOME").map(PathBuf::from).unwrap_or_else(|| "/".into())
}

impl Config {
    pub fn path() -> PathBuf {
        config_dir().join("pivot").join("config.toml")
    }

    pub fn load() -> Self {
        let path = Self::path();
        let mut cfg = match std::fs::read_to_string(&path) {
            Ok(s) => match toml::from_str::<Config>(&s) {
                Ok(c) => c,
                Err(e) => {
                    log::warn!("invalid {}: {e}; using defaults", path.display());
                    Config::default()
                }
            },
            Err(_) => Config::default(),
        };
        cfg.capture_buffers = cfg.capture_buffers.clamp(2, 3);
        cfg.fade_ms = cfg.fade_ms.min(1000);
        cfg.thumbnail_height = cfg.thumbnail_height.clamp(40.0, 1000.0);
        cfg.min_thumbnail_height = cfg.min_thumbnail_height.clamp(30.0, cfg.thumbnail_height);
        cfg.max_width_fraction = cfg.max_width_fraction.clamp(0.2, 1.0);
        cfg.max_height_fraction = cfg.max_height_fraction.clamp(0.2, 1.0);
        cfg.font_size = cfg.font_size.clamp(6.0, 48.0);
        cfg.icon_size = cfg.icon_size.clamp(8.0, 96.0);
        cfg.panel_opacity = cfg.panel_opacity.clamp(0.0, 1.0);
        cfg.card_opacity = cfg.card_opacity.clamp(0.0, 1.0);
        cfg.border_width = cfg.border_width.clamp(0.0, 8.0);
        cfg.selection_width = cfg.selection_width.clamp(0.0, 8.0);
        for v in [&mut cfg.text_shadow, &mut cfg.thumb_shadow, &mut cfg.title_pill, &mut cfg.scrim] {
            *v = v.clamp(0.0, 1.0);
        }
        cfg.scrim_feather = cfg.scrim_feather.clamp(8.0, 240.0).round();
        cfg
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Rgba {
    pub r: f32,
    pub g: f32,
    pub b: f32,
    pub a: f32,
}

impl Rgba {
    pub const fn new(r: f32, g: f32, b: f32, a: f32) -> Self {
        Self { r, g, b, a }
    }

    pub fn with_alpha(self, a: f32) -> Self {
        Self { a, ..self }
    }

    pub fn parse(s: &str) -> Option<Self> {
        let h = s.trim().trim_start_matches('#');
        let byte = |i: usize| u8::from_str_radix(h.get(i..i + 2)?, 16).ok().map(|v| v as f32 / 255.0);
        match h.len() {
            6 => Some(Self::new(byte(0)?, byte(2)?, byte(4)?, 1.0)),
            8 => Some(Self::new(byte(0)?, byte(2)?, byte(4)?, byte(6)?)),
            _ => None,
        }
    }

    pub fn to_skia(self) -> tiny_skia::Color {
        tiny_skia::Color::from_rgba(
            self.r.clamp(0.0, 1.0),
            self.g.clamp(0.0, 1.0),
            self.b.clamp(0.0, 1.0),
            self.a.clamp(0.0, 1.0),
        )
        .unwrap_or(tiny_skia::Color::BLACK)
    }

    /// Premultiplied ARGB8888 pixel value (wl_shm native format).
    pub fn to_argb_premul(self) -> u32 {
        let a = self.a.clamp(0.0, 1.0);
        let c = |v: f32| ((v.clamp(0.0, 1.0) * a) * 255.0).round() as u32;
        ((a * 255.0).round() as u32) << 24 | c(self.r) << 16 | c(self.g) << 8 | c(self.b)
    }
}

#[derive(Clone, Debug)]
pub struct Palette {
    pub panel: Rgba,
    pub panel_border: Rgba,
    pub card: Rgba,
    pub text: Rgba,
    pub accent: Rgba,
    pub selected: Rgba,
    pub placeholder: Rgba,
    pub backdrop: Rgba,
    pub close_bg: Rgba,
}

impl Palette {
    pub fn resolve(cfg: &Config) -> Self {
        let dark = match cfg.theme {
            ThemeMode::Dark => true,
            ThemeMode::Light => false,
            ThemeMode::Auto => cosmic_is_dark().unwrap_or(true),
        };
        let accent = cfg
            .accent
            .as_deref()
            .and_then(Rgba::parse)
            .or_else(|| cosmic_accent(dark))
            .unwrap_or(Rgba::new(0.39, 0.82, 0.87, 1.0));
        let (panel, text, fg) = if dark {
            (Rgba::new(0.106, 0.106, 0.114, 0.975), Rgba::new(0.93, 0.93, 0.95, 1.0), 1.0)
        } else {
            (Rgba::new(0.95, 0.95, 0.96, 0.975), Rgba::new(0.08, 0.08, 0.1, 1.0), 0.0)
        };
        let panel = cfg.panel_color.as_deref().and_then(Rgba::parse).unwrap_or(panel).with_alpha(cfg.panel_opacity);
        let text = cfg.text_color.as_deref().and_then(Rgba::parse).unwrap_or(text);
        Self {
            panel,
            panel_border: cfg.border_color.as_deref().and_then(Rgba::parse).unwrap_or(Rgba::new(fg, fg, fg, 0.10)),
            card: panel.with_alpha(cfg.card_opacity),
            text,
            accent,
            selected: accent.with_alpha(0.22),
            placeholder: Rgba::new(fg, fg, fg, 0.06),
            backdrop: Rgba::parse(&cfg.backdrop).unwrap_or(Rgba::new(0.0, 0.0, 0.0, 0.0)),
            close_bg: Rgba::new(0.85, 0.22, 0.22, 0.95),
        }
    }
}

fn cosmic_config(component: &str, key: &str) -> Option<String> {
    std::fs::read_to_string(config_dir().join("cosmic").join(component).join("v1").join(key)).ok()
}

fn cosmic_is_dark() -> Option<bool> {
    cosmic_config("com.system76.CosmicTheme.Mode", "is_dark").and_then(|s| s.trim().parse().ok())
}

/// Pull the accent color out of COSMIC's RON theme file without a full RON parser:
/// the first `red:`/`green:`/`blue:` triple in `accent` is the accent's base color.
fn cosmic_accent(dark: bool) -> Option<Rgba> {
    let comp = if dark { "com.system76.CosmicTheme.Dark" } else { "com.system76.CosmicTheme.Light" };
    let s = cosmic_config(comp, "accent")?;
    let num = |key: &str| -> Option<f32> {
        let i = s.find(key)? + key.len();
        let rest = s[i..].trim_start();
        let end = rest.find(|c: char| !(c.is_ascii_digit() || c == '.' || c == '-' || c == 'e'))?;
        rest[..end].parse().ok()
    };
    Some(Rgba::new(num("red:")?, num("green:")?, num("blue:")?, 1.0))
}

/// Icon theme configured in COSMIC (`com.system76.CosmicTk/v1/icon_theme` holds a RON string).
pub fn cosmic_icon_theme() -> Option<String> {
    let s = cosmic_config("com.system76.CosmicTk", "icon_theme")?;
    let t = s.trim().trim_matches('"').to_string();
    (!t.is_empty()).then_some(t)
}

#[cfg(test)]
mod repeat_tests {
    use super::*;
    use std::time::Duration;

    #[test]
    fn repeat_speeds_up_after_a_second() {
        let cfg = Config::default();
        let r = |ms| repeat_rate(&cfg, Duration::from_millis(ms), 25.0);
        assert_eq!(r(600), 8.0);
        assert_eq!(r(1000), 8.0);
        assert!(r(1750) > 8.0 && r(1750) < 30.0);
        assert_eq!(r(2500), 30.0);
        assert_eq!(r(10_000), 30.0);
    }

    #[test]
    fn zero_rate_uses_the_keyboard() {
        let cfg = Config { repeat_rate: 0.0, ..Config::default() };
        assert_eq!(repeat_rate(&cfg, Duration::from_secs(5), 25.0), 25.0);
    }

    #[test]
    fn sample_config_matches_the_defaults() {
        let sample: Config = toml::from_str(include_str!("../dist/config.toml")).expect("dist/config.toml parses");
        let d = Config::default();
        assert_eq!(
            (sample.keep_open, sample.hover_select, sample.hover_rest_ms, sample.show_delay_ms, sample.caption),
            (d.keep_open, d.hover_select, d.hover_rest_ms, d.show_delay_ms, d.caption)
        );
        assert_eq!(
            (sample.caption_find_files, sample.caption_copy, sample.key_repeat, sample.touch, sample.remember_order),
            (d.caption_find_files, d.caption_copy, d.key_repeat, d.touch, d.remember_order)
        );
        assert_eq!((sample.repeat_rate, sample.repeat_max_rate), (d.repeat_rate, d.repeat_max_rate));
    }

    #[test]
    fn fork_options_parse() {
        let c: Config = toml::from_str("hover_select = \"rest\"\nkeep_open = \"when-shown\"\ntouch = false\n").unwrap();
        assert_eq!((c.hover_select, c.keep_open, c.touch), (HoverSelect::Rest, KeepOpen::WhenShown, false));
        assert!(toml::from_str::<Config>("hover_select = \"sometimes\"\n").is_err());
    }
}
