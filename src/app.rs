//! The daemon: tracks toplevels + MRU order while idle (event-driven, ~0% CPU), and builds the
//! switcher overlay on demand.
//!
//! Surface tree while open:
//!   root layer-shell surface (fullscreen, 1x1 backdrop buffer stretched by wp_viewport)
//!   ├── panel subsurface   (shm, CPU-drawn chrome; redrawn only on selection/title changes)
//!   └── preview subsurface × N (captured dmabufs, scaled by wp_viewport -> composited on the GPU)

use std::collections::{HashMap, HashSet};
use std::io::Read;
use std::os::fd::AsFd;
use std::os::unix::net::UnixListener;
use std::time::{Duration, Instant};

use rustix::event::{poll, PollFd, PollFlags, Timespec};
use wayland_client::backend::{ObjectId, WaylandError};
use wayland_client::globals::{registry_queue_init, GlobalList, GlobalListContents};
use wayland_client::protocol::{
    wl_buffer::{self, WlBuffer},
    wl_compositor::WlCompositor,
    wl_data_device::{self, WlDataDevice},
    wl_data_device_manager::WlDataDeviceManager,
    wl_data_offer::WlDataOffer,
    wl_data_source::{self, WlDataSource},
    wl_keyboard::{self, WlKeyboard},
    wl_pointer::{self, WlPointer},
    wl_touch::{self, WlTouch},
    wl_region::WlRegion,
    wl_registry::{self, WlRegistry},
    wl_seat::{self, WlSeat},
    wl_shm::{self, WlShm},
    wl_shm_pool::WlShmPool,
    wl_subcompositor::WlSubcompositor,
    wl_subsurface::WlSubsurface,
    wl_surface::{self, WlSurface},
};
use wayland_client::{
    delegate_noop, event_created_child, Connection, Dispatch, EventQueue, Proxy, QueueHandle, WEnum,
};

use cosmic_protocols::toplevel_info::v1::client::{
    zcosmic_toplevel_handle_v1::{self, ZcosmicToplevelHandleV1},
    zcosmic_toplevel_info_v1::{self, ZcosmicToplevelInfoV1},
};
use cosmic_protocols::toplevel_management::v1::client::zcosmic_toplevel_manager_v1::ZcosmicToplevelManagerV1;
use wayland_protocols::ext::foreign_toplevel_list::v1::client::{
    ext_foreign_toplevel_handle_v1::{self, ExtForeignToplevelHandleV1},
    ext_foreign_toplevel_list_v1::{self, ExtForeignToplevelListV1},
};
use wayland_protocols::ext::image_capture_source::v1::client::{
    ext_foreign_toplevel_image_capture_source_manager_v1::ExtForeignToplevelImageCaptureSourceManagerV1,
    ext_image_capture_source_v1::ExtImageCaptureSourceV1,
};
use wayland_protocols::ext::image_copy_capture::v1::client::{
    ext_image_copy_capture_frame_v1::{self, ExtImageCopyCaptureFrameV1},
    ext_image_copy_capture_manager_v1::{self, ExtImageCopyCaptureManagerV1},
    ext_image_copy_capture_session_v1::{self, ExtImageCopyCaptureSessionV1},
};
use wayland_protocols::wp::cursor_shape::v1::client::{
    wp_cursor_shape_device_v1::{self, WpCursorShapeDeviceV1},
    wp_cursor_shape_manager_v1::WpCursorShapeManagerV1,
};
use wayland_protocols::wp::fractional_scale::v1::client::{
    wp_fractional_scale_manager_v1::WpFractionalScaleManagerV1,
    wp_fractional_scale_v1::{self, WpFractionalScaleV1},
};
use wayland_protocols::wp::linux_dmabuf::zv1::client::{
    zwp_linux_buffer_params_v1::{self, ZwpLinuxBufferParamsV1},
    zwp_linux_dmabuf_v1::{self, ZwpLinuxDmabufV1},
};
use wayland_protocols::wp::viewporter::client::{wp_viewport::WpViewport, wp_viewporter::WpViewporter};
use wayland_protocols_wlr::layer_shell::v1::client::{
    zwlr_layer_shell_v1::{self, ZwlrLayerShellV1},
    zwlr_layer_surface_v1::{self, ZwlrLayerSurfaceV1},
};

use crate::buffers::{self, BusyFlag, GbmAllocator, Mmap};
use crate::capture::{Capture, Constraints, Slot};
use crate::config::{self, Config, HoverSelect, KeepOpen, Palette};
use crate::ipc::Command;
use crate::layout::{self, Layout, Rect};
use crate::niri::Niri;
use crate::render::{CaptionPos, Item, Renderer};

type Res<T> = Result<T, Box<dyn std::error::Error>>;

/// Identifies a toplevel by its ext_foreign_toplevel_handle_v1 object id.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct Key(pub ObjectId);

// evdev key codes (layout independent, which is what we want for Tab/arrows).
mod key {
    pub const ESC: u32 = 1;
    pub const BACKSPACE: u32 = 14;
    pub const TAB: u32 = 15;
    pub const Q: u32 = 16;
    pub const W: u32 = 17;
    pub const C: u32 = 46;
    pub const ENTER: u32 = 28;
    pub const LEFTCTRL: u32 = 29;
    pub const H: u32 = 35;
    pub const J: u32 = 36;
    pub const K: u32 = 37;
    pub const L: u32 = 38;
    pub const LEFTSHIFT: u32 = 42;
    pub const RIGHTSHIFT: u32 = 54;
    pub const LEFTALT: u32 = 56;
    pub const SPACE: u32 = 57;
    pub const KPENTER: u32 = 96;
    pub const RIGHTCTRL: u32 = 97;
    pub const RIGHTALT: u32 = 100;
    pub const HOME: u32 = 102;
    pub const UP: u32 = 103;
    pub const LEFT: u32 = 105;
    pub const RIGHT: u32 = 106;
    pub const END: u32 = 107;
    pub const DOWN: u32 = 108;
    pub const DELETE: u32 = 111;
    pub const LEFTMETA: u32 = 125;
    pub const RIGHTMETA: u32 = 126;
    pub const HOLD_KEYS: [u32; 6] = [LEFTALT, RIGHTALT, LEFTCTRL, RIGHTCTRL, LEFTMETA, RIGHTMETA];
    /// Keys that move the selection and repeat while held.
    pub const REPEATING: [u32; 9] = [TAB, LEFT, RIGHT, UP, DOWN, H, J, K, L];
    /// Pressed while the grid stays open, these start a new hold: Tab then switches on release,
    /// a press and release alone closes the grid.
    pub const CONFIRM_TAP: [u32; 4] = [LEFTALT, RIGHTALT, LEFTMETA, RIGHTMETA];
    pub const MODIFIERS: [u32; 8] = [LEFTALT, RIGHTALT, LEFTCTRL, RIGHTCTRL, LEFTMETA, RIGHTMETA, LEFTSHIFT, RIGHTSHIFT];
}
const MOD_SHIFT: u32 = 1 << 0;
const MOD_CTRL: u32 = 1 << 2;
const MOD_ALT: u32 = 1 << 3;
const MOD_SUPER: u32 = 1 << 6;
/// Backdrop tints in a fade: enough to look smooth at 144 Hz over ~120 ms.
const FADE_STEPS: usize = 12;
const BTN_LEFT: u32 = 0x110;
const BTN_MIDDLE: u32 = 0x112;
/// Position of previews scrolled out of view: far off every output.
const OFFSCREEN: f32 = -100_000.0;

pub struct Toplevel {
    pub ext: ExtForeignToplevelHandleV1,
    pub cosmic: Option<ZcosmicToplevelHandleV1>,
    /// The ext handle's compositor-specific identifier (niri: its IPC window id).
    pub identifier: String,
    pub title: String,
    pub app_id: String,
    pub activated: bool,
    pub minimized: bool,
    pub size: Option<(i32, i32)>,
}

struct ShmBuf {
    buffer: WlBuffer,
    map: Mmap,
    width: u32,
    height: u32,
    busy: BusyFlag,
}

struct Panel {
    surface: WlSurface,
    sub: WlSubsurface,
    viewport: WpViewport,
    bufs: Vec<ShmBuf>,
}

struct Entry {
    key: Key,
    surface: WlSurface,
    sub: WlSubsurface,
    viewport: WpViewport,
    cap: Option<Capture>,
    /// Preview rect in root coordinates (logical px).
    placed: Option<Rect>,
    /// Whether the cell is in the rows the panel shows. Hidden previews are moved off the
    /// output and stop capturing new frames until they scroll back into view.
    in_view: bool,
}

/// A finger on the switcher. A short touch is a tap (like a click); moving it vertically
/// scrolls the rows, on the scrollbar it moves the bar.
#[derive(Clone, Copy)]
struct TouchState {
    id: i32,
    x: f32,
    y: f32,
    first_row: usize,
    on_bar: bool,
    /// The finger went down on the caption: it selects text instead of scrolling or tapping.
    on_caption: bool,
    dragging: bool,
}

/// Finger travel (logical px) before a touch counts as a drag instead of a tap.
const TOUCH_SLOP: f32 = 12.0;

struct Overlay {
    root: WlSurface,
    layer: ZwlrLayerSurfaceV1,
    root_viewport: WpViewport,
    fractional: Option<WpFractionalScaleV1>,
    /// 1x1 backdrop tints from transparent (index 0) to the configured tint (last), so the
    /// fade only ever swaps buffers and never destroys one the compositor may still show.
    backdrops: Vec<WlBuffer>,
    /// Index of the tint attached to the root surface.
    backdrop_step: usize,
    /// When the backdrop starts fading in (set when the grid becomes visible).
    fade_from: Option<Instant>,
    panel: Panel,
    entries: Vec<Entry>,
    configured: bool,
    size: (i32, i32),
    scale120: Option<u32>,
    int_scale: i32,
    layout: Option<Layout>,
    /// First grid row shown when the grid scrolls; follows the selection.
    first_row: usize,
    selected: usize,
    close_hover: bool,
    visible: bool,
    show_at: Instant,
    /// When the switcher was asked for, for the first-frame timings in the debug log.
    opened: Instant,
    sticky: bool,
    has_focus: bool,
    pressed: HashSet<u32>,
    mods: u32,
    /// Held key that repeats, when it fires next, and when it went down (for acceleration).
    repeat: Option<(u32, Instant, Instant)>,
    /// Selection moves by keys (Tab, arrows, wheel, Alt+Tab) in the current Alt hold. Releasing
    /// Alt after a move switches; releasing it without one may keep the grid open.
    moves: u32,
    /// While the grid stays open: Alt (or Super) is down again.
    alt_down: bool,
    /// The selection changed: scroll the grid so it is visible.
    follow: bool,
    /// Finger on the grid: id, where it went down, first row then, and whether it is dragging.
    touch: Option<TouchState>,
    /// The left mouse button is dragging the scrollbar.
    bar_drag: bool,
    /// Caption text selected with the mouse: (anchor, head), and whether the button is held.
    cap_sel: Option<(CaptionPos, CaptionPos)>,
    cap_drag: bool,
    /// Window under the pointer that is not selected (yet), and when resting selects it
    /// (`hover_select = "rest"`; None with "off").
    hover: Option<(usize, Option<Instant>)>,
    needs_layout: bool,
    needs_render: bool,
    scroll_acc: f64,
}

impl Overlay {
    fn scale(&self) -> f32 {
        match self.scale120 {
            Some(s) => s as f32 / 120.0,
            None => self.int_scale.max(1) as f32,
        }
    }

    fn holding(&self) -> bool {
        self.mods & (MOD_ALT | MOD_CTRL | MOD_SUPER) != 0 || key::HOLD_KEYS.iter().any(|k| self.pressed.contains(k))
    }

    fn ctrl(&self) -> bool {
        self.mods & MOD_CTRL != 0 || self.pressed.contains(&key::LEFTCTRL) || self.pressed.contains(&key::RIGHTCTRL)
    }

    fn shift(&self) -> bool {
        self.mods & MOD_SHIFT != 0 || self.pressed.contains(&key::LEFTSHIFT) || self.pressed.contains(&key::RIGHTSHIFT)
    }

    fn select(&mut self, idx: usize) {
        if idx < self.entries.len() && idx != self.selected {
            self.selected = idx;
            self.cap_sel = None;
            self.hover = None;
            self.close_hover = false;
            self.needs_render = true;
            self.follow = true;
        }
    }

    /// Move the selection by keys; counts as a move of the current Alt hold.
    fn step(&mut self, delta: isize) {
        let n = self.entries.len() as isize;
        if n > 0 {
            self.moves += 1;
            self.select((self.selected as isize + delta).rem_euclid(n) as usize);
        }
    }

    /// Show the rows at the scrollbar position `y` (root coordinates).
    fn scroll_to_bar(&mut self, y: f32) {
        if let Some(l) = &self.layout {
            let row = l.first_row_at(y);
            if row != self.first_row {
                self.first_row = row;
                self.needs_layout = true;
            }
        }
    }
}

/// Who provides window state, MRU order, activation and closing. The window list and previews
/// come from the ext protocols either way.
enum Backend {
    /// cosmic-comp's toplevel-info (activated/minimized state, geometry) and toplevel-management.
    Cosmic { info: ZcosmicToplevelInfoV1, manager: ZcosmicToplevelManagerV1 },
    /// niri IPC, keyed by the ext handle identifier (= niri window id).
    Niri(Niri),
}

impl Backend {
    fn detect(globals: &GlobalList, qh: &QueueHandle<App>) -> Res<Self> {
        let has_cosmic = globals.contents().with_list(|l| l.iter().any(|g| g.interface == ZcosmicToplevelInfoV1::interface().name));
        if !has_cosmic && std::env::var_os("NIRI_SOCKET").is_some() {
            let niri = Niri::connect().map_err(|e| format!("cannot connect to niri IPC ($NIRI_SOCKET): {e}"))?;
            log::info!("using the niri backend");
            return Ok(Self::Niri(niri));
        }
        let info: ZcosmicToplevelInfoV1 = need(globals, qh, 2..=3, "window state")?;
        let manager: ZcosmicToplevelManagerV1 = need(globals, qh, 1..=4, "window activation")?;
        Ok(Self::Cosmic { info, manager })
    }
}

pub struct App {
    qh: QueueHandle<App>,
    compositor: WlCompositor,
    subcompositor: WlSubcompositor,
    shm: WlShm,
    shm_abgr: bool,
    viewporter: WpViewporter,
    layer_shell: ZwlrLayerShellV1,
    fractional_mgr: Option<WpFractionalScaleManagerV1>,
    dmabuf: Option<ZwpLinuxDmabufV1>,
    cursor_shape_mgr: Option<WpCursorShapeManagerV1>,
    seat: Option<WlSeat>,
    keyboard: Option<WlKeyboard>,
    /// Key repeat from `wl_keyboard.repeat_info`: (keys per second, delay in ms). Rate 0 = off.
    key_repeat: (i32, i32),
    pointer: Option<WlPointer>,
    touch: Option<WlTouch>,
    cursor_device: Option<WpCursorShapeDeviceV1>,
    pointer_pos: Option<(f32, f32)>,
    _toplevel_list: ExtForeignToplevelListV1,
    backend: Backend,
    capture_mgr: Option<ExtImageCopyCaptureManagerV1>,
    source_mgr: Option<ExtForeignToplevelImageCaptureSourceManagerV1>,

    toplevels: HashMap<Key, Toplevel>,
    /// Most-recently-used order, front = currently/last focused.
    mru: Vec<Key>,
    /// The MRU order was taken over from the file of the previous daemon; from then on every
    /// change is written back, so a restart (e.g. an update) keeps the order.
    mru_restored: bool,
    /// Full paths of media files named by window titles, found in /proc (per opening of the grid).
    media_paths: HashMap<String, Option<std::path::PathBuf>>,
    data_device_mgr: Option<WlDataDeviceManager>,
    data_device: Option<WlDataDevice>,
    /// The clipboard content pivot offers until another client takes the selection.
    clip: Option<(WlDataSource, String)>,
    /// Serial of the last key event, needed to set the selection.
    key_serial: u32,

    cfg: Config,
    palette: Palette,
    renderer: Renderer,
    gbm: HashMap<u64, Option<GbmAllocator>>,
    overlay: Option<Overlay>,
    running: bool,
}

pub fn run(listener: UnixListener) -> Res<()> {
    let conn = Connection::connect_to_env().map_err(|e| format!("cannot connect to Wayland: {e}"))?;
    let (globals, mut queue) = registry_queue_init::<App>(&conn)?;
    let qh = queue.handle();
    let mut app = App::new(&globals, &qh)?;
    // First roundtrip: the window list; second: the windows' cosmic state (activated).
    queue.roundtrip(&mut app)?;
    queue.roundtrip(&mut app)?;
    app.restore_mru();
    log::info!("tracking {} windows; waiting for commands", app.toplevels.len());
    app.event_loop(&conn, &mut queue, &listener)
}

fn need<I: Proxy + 'static>(
    globals: &GlobalList,
    qh: &QueueHandle<App>,
    versions: std::ops::RangeInclusive<u32>,
    what: &str,
) -> Res<I>
where
    App: Dispatch<I, ()>,
{
    globals
        .bind::<I, App, ()>(qh, versions, ())
        .map_err(|e| format!("compositor lacks {} ({what}): {e}. Is this COSMIC?", I::interface().name).into())
}

impl App {
    fn new(globals: &GlobalList, qh: &QueueHandle<App>) -> Res<Self> {
        let compositor: WlCompositor = need(globals, qh, 4..=6, "surfaces")?;
        let subcompositor: WlSubcompositor = need(globals, qh, 1..=1, "subsurfaces")?;
        let shm: WlShm = need(globals, qh, 1..=1, "shared memory")?;
        let viewporter: WpViewporter = need(globals, qh, 1..=1, "scaled previews")?;
        let layer_shell: ZwlrLayerShellV1 = need(globals, qh, 3..=4, "overlay surface")?;
        let toplevel_list: ExtForeignToplevelListV1 = need(globals, qh, 1..=1, "window list")?;
        let backend = Backend::detect(globals, qh)?;
        let seat: Option<WlSeat> = globals.bind(qh, 1..=8, ()).ok();
        let data_device_mgr: Option<WlDataDeviceManager> = globals.bind(qh, 1..=3, ()).ok();
        let fractional_mgr = globals.bind(qh, 1..=1, ()).ok();
        let dmabuf = globals.bind(qh, 3..=4, ()).ok();
        let cursor_shape_mgr = globals.bind(qh, 1..=1, ()).ok();
        let capture_mgr: Option<ExtImageCopyCaptureManagerV1> = globals.bind(qh, 1..=1, ()).ok();
        let source_mgr: Option<ExtForeignToplevelImageCaptureSourceManagerV1> = globals.bind(qh, 1..=1, ()).ok();
        if capture_mgr.is_none() || source_mgr.is_none() {
            log::warn!("compositor lacks ext-image-copy-capture / toplevel capture sources: previews disabled (icons only)");
        }
        if dmabuf.is_none() {
            log::warn!("compositor lacks linux-dmabuf: previews will use slow shared-memory capture");
        }
        let cfg = Config::load();
        let palette = Palette::resolve(&cfg);
        let renderer = Renderer::new(cfg.icon_theme.clone());
        Ok(Self {
            qh: qh.clone(),
            compositor,
            subcompositor,
            shm,
            shm_abgr: false,
            viewporter,
            layer_shell,
            fractional_mgr,
            dmabuf,
            cursor_shape_mgr,
            seat,
            keyboard: None,
            key_repeat: (25, 600),
            pointer: None,
            touch: None,
            cursor_device: None,
            pointer_pos: None,
            _toplevel_list: toplevel_list,
            backend,
            capture_mgr,
            source_mgr,
            toplevels: HashMap::new(),
            mru: Vec::new(),
            mru_restored: false,
            media_paths: HashMap::new(),
            data_device_mgr,
            data_device: None,
            clip: None,
            key_serial: 0,
            cfg,
            palette,
            renderer,
            gbm: HashMap::new(),
            overlay: None,
            running: true,
        })
    }

    fn event_loop(&mut self, conn: &Connection, queue: &mut EventQueue<App>, listener: &UnixListener) -> Res<()> {
        listener.set_nonblocking(true)?;
        while self.running {
            queue.dispatch_pending(self)?;
            self.update();
            conn.flush()?;
            let Some(guard) = queue.prepare_read() else { continue };
            let timeout = self.next_deadline().map(|d| {
                let d = d.saturating_duration_since(Instant::now());
                Timespec { tv_sec: d.as_secs() as _, tv_nsec: d.subsec_nanos() as _ }
            });
            let (wl_ready, ipc_ready, niri_ready) = {
                let wl_fd = guard.connection_fd();
                let mut fds = vec![PollFd::new(&wl_fd, PollFlags::IN), PollFd::new(listener, PollFlags::IN)];
                if let Backend::Niri(niri) = &self.backend {
                    fds.push(PollFd::from_borrowed_fd(niri.fd(), PollFlags::IN));
                }
                match poll(&mut fds, timeout.as_ref()) {
                    Ok(_) => {}
                    Err(rustix::io::Errno::INTR) => continue,
                    Err(e) => return Err(e.into()),
                }
                let bad = PollFlags::ERR | PollFlags::HUP;
                (
                    fds[0].revents().intersects(PollFlags::IN | bad),
                    fds[1].revents().contains(PollFlags::IN),
                    fds.get(2).is_some_and(|f| f.revents().intersects(PollFlags::IN | bad)),
                )
            };
            if wl_ready {
                match guard.read() {
                    Ok(_) => {}
                    Err(WaylandError::Io(e)) if e.kind() == std::io::ErrorKind::WouldBlock => {}
                    Err(e) => return Err(format!("wayland connection lost: {e}").into()),
                }
            } else {
                drop(guard);
            }
            if niri_ready {
                if let Backend::Niri(niri) = &mut self.backend {
                    niri.dispatch().map_err(|e| format!("niri IPC: {e}"))?;
                }
            }
            if ipc_ready {
                self.accept_ipc(listener);
            }
        }
        self.hide();
        conn.flush()?;
        Ok(())
    }

    fn accept_ipc(&mut self, listener: &UnixListener) {
        while let Ok((mut stream, _)) = listener.accept() {
            let _ = stream.set_read_timeout(Some(Duration::from_millis(100)));
            let mut buf = [0u8; 64];
            let mut len = 0;
            while len < buf.len() {
                match stream.read(&mut buf[len..]) {
                    Ok(0) => break,
                    Ok(n) => {
                        len += n;
                        if buf[..len].contains(&b'\n') {
                            break;
                        }
                    }
                    Err(_) => break,
                }
            }
            let text = String::from_utf8_lossy(&buf[..len]);
            for line in text.lines() {
                match Command::parse(line.trim()) {
                    Some(cmd) => self.command(cmd),
                    None => log::warn!("unknown command {line:?}"),
                }
            }
        }
    }

    fn command(&mut self, cmd: Command) {
        log::debug!("command {cmd:?}");
        match cmd {
            Command::Next => self.show(1, false),
            Command::Prev => self.show(-1, false),
            Command::Show => self.show(1, true),
            Command::Toggle => {
                if self.overlay.is_some() {
                    self.hide()
                } else {
                    self.show(1, true)
                }
            }
            Command::Hide => self.hide(),
            Command::Quit => self.running = false,
        }
    }

    fn next_deadline(&self) -> Option<Instant> {
        let ov = self.overlay.as_ref()?;
        let now = Instant::now();
        let mut d: Option<Instant> = None;
        let mut consider = |t: Instant| {
            if t > now {
                d = Some(d.map_or(t, |x: Instant| x.min(t)));
            }
        };
        if ov.configured && !ov.visible {
            consider(ov.show_at);
        }
        if let Some(t) = self.next_fade_step(ov) {
            consider(t);
        }
        if let Some((_, t, _)) = ov.repeat {
            consider(t);
        }
        if let Some((_, Some(t))) = ov.hover {
            consider(t);
        }
        for e in &ov.entries {
            if let Some(t) = e.cap.as_ref().filter(|c| c.frame.is_none() && !c.stopped).and_then(|c| c.next_at) {
                consider(t);
            }
        }
        d
    }

    // ------------------------------------------------------------------------------------------
    // Overlay lifecycle
    // ------------------------------------------------------------------------------------------

    fn show(&mut self, dir: isize, sticky: bool) {
        if let Some(ov) = self.overlay.as_mut() {
            ov.sticky |= sticky;
            if !sticky {
                ov.step(dir);
            }
            return;
        }
        self.cfg = Config::load();
        self.media_paths.clear();
        self.palette = Palette::resolve(&self.cfg);
        self.renderer.icons.set_theme(self.cfg.icon_theme.clone());
        self.renderer.icons.refresh_desktop_index();

        let mut keys: Vec<Key> = self
            .mru
            .iter()
            .filter(|k| self.toplevels.get(k).is_some_and(|t| self.cfg.include_minimized || !t.minimized))
            .cloned()
            .collect();
        if let Backend::Niri(niri) = &self.backend {
            // Stable sort: windows niri hasn't reported yet keep the order they appeared in.
            keys.sort_by_key(|k| niri_id(&self.toplevels[k]).map_or(usize::MAX, |id| niri.recency(id)));
        }
        if keys.is_empty() {
            log::info!("no windows to switch to");
            return;
        }
        let qh = &self.qh;

        let root = self.compositor.create_surface(qh, ());
        let layer = self.layer_shell.get_layer_surface(
            &root,
            None,
            zwlr_layer_shell_v1::Layer::Overlay,
            "pivot".into(),
            qh,
            (),
        );
        use zwlr_layer_surface_v1::Anchor;
        layer.set_anchor(Anchor::Top | Anchor::Bottom | Anchor::Left | Anchor::Right);
        layer.set_size(0, 0);
        layer.set_exclusive_zone(-1);
        layer.set_keyboard_interactivity(zwlr_layer_surface_v1::KeyboardInteractivity::Exclusive);
        let root_viewport = self.viewporter.get_viewport(&root, qh, ());
        let fractional = self.fractional_mgr.as_ref().map(|m| m.get_fractional_scale(&root, qh, ()));

        let empty = self.compositor.create_region(qh, ());
        let mk_child = |app: &App| {
            let surface = app.compositor.create_surface(qh, ());
            let sub = app.subcompositor.get_subsurface(&surface, &root, qh, ());
            sub.set_desync();
            surface.set_input_region(Some(&empty));
            let viewport = app.viewporter.get_viewport(&surface, qh, ());
            (surface, sub, viewport)
        };
        // Panel first so previews stack above it.
        let (ps, psub, pvp) = mk_child(self);
        let panel = Panel { surface: ps, sub: psub, viewport: pvp, bufs: Vec::new() };
        let mut entries = Vec::with_capacity(keys.len());
        for k in keys {
            let (surface, sub, viewport) = mk_child(self);
            let cap = self.start_capture(&k);
            entries.push(Entry { key: k, surface, sub, viewport, cap, placed: None, in_view: true });
        }
        empty.destroy();
        root.commit();

        let n = entries.len();
        let selected = if n < 2 { 0 } else if dir < 0 { n - 1 } else { 1 };
        let delay = if sticky { 0 } else { self.cfg.show_delay_ms };
        self.overlay = Some(Overlay {
            root,
            layer,
            root_viewport,
            fractional,
            backdrops: Vec::new(),
            backdrop_step: 0,
            fade_from: None,
            panel,
            entries,
            configured: false,
            size: (0, 0),
            scale120: None,
            int_scale: 1,
            layout: None,
            first_row: 0,
            selected,
            close_hover: false,
            visible: false,
            show_at: Instant::now() + Duration::from_millis(delay),
            opened: Instant::now(),
            sticky,
            has_focus: false,
            pressed: HashSet::new(),
            mods: 0,
            repeat: None,
            moves: 0,
            alt_down: false,
            follow: true,
            touch: None,
            bar_drag: false,
            cap_sel: None,
            cap_drag: false,
            hover: None,
            needs_layout: true,
            needs_render: true,
            scroll_acc: 0.0,
        });
    }

    fn start_capture(&self, k: &Key) -> Option<Capture> {
        let (mgr, src_mgr) = (self.capture_mgr.as_ref()?, self.source_mgr.as_ref()?);
        let t = self.toplevels.get(k)?;
        let source = src_mgr.create_source(&t.ext, &self.qh, ());
        let opts = if self.cfg.paint_cursors {
            ext_image_copy_capture_manager_v1::Options::PaintCursors
        } else {
            ext_image_copy_capture_manager_v1::Options::empty()
        };
        let session = mgr.create_session(&source, opts, &self.qh, k.clone());
        Some(Capture::new(source, session))
    }

    fn hide(&mut self) {
        let Some(ov) = self.overlay.take() else { return };
        for e in ov.entries {
            destroy_entry(e);
        }
        ov.panel.viewport.destroy();
        ov.panel.sub.destroy();
        ov.panel.surface.destroy();
        for b in ov.panel.bufs {
            b.buffer.destroy();
        }
        ov.root_viewport.destroy();
        if let Some(f) = ov.fractional {
            f.destroy();
        }
        ov.layer.destroy();
        ov.root.destroy();
        for b in ov.backdrops {
            b.destroy();
        }
        self.renderer.trim();
    }

    fn activate_selected(&mut self) {
        let Some(key) = self.overlay.as_ref().and_then(|ov| ov.entries.get(ov.selected)).map(|e| e.key.clone()) else {
            self.hide();
            return;
        };
        self.hide();
        let Some(t) = self.toplevels.get(&key) else { return };
        match &mut self.backend {
            Backend::Cosmic { manager, .. } => {
                if let (Some(c), Some(seat)) = (&t.cosmic, self.seat.as_ref()) {
                    manager.activate(c, seat);
                    // Optimistic MRU bump; the compositor's activated state confirms it shortly.
                    self.touch_mru(&key);
                }
            }
            Backend::Niri(niri) => {
                if let Some(id) = niri_id(t) {
                    niri.focus(id);
                }
            }
        }
    }

    fn close_selected(&mut self, idx: Option<usize>) {
        let Some(ov) = self.overlay.as_ref() else { return };
        let Some(e) = ov.entries.get(idx.unwrap_or(ov.selected)) else { return };
        let Some(t) = self.toplevels.get(&e.key) else { return };
        // The entry disappears when the compositor reports the window closed.
        match &self.backend {
            Backend::Cosmic { manager, .. } => {
                if let Some(c) = &t.cosmic {
                    manager.close(c);
                }
            }
            Backend::Niri(niri) => {
                if let Some(id) = niri_id(t) {
                    niri.close(id);
                }
            }
        }
    }

    fn window_size(&self, key: &Key) -> Option<(i32, i32)> {
        let t = self.toplevels.get(key)?;
        match &self.backend {
            Backend::Cosmic { .. } => t.size,
            Backend::Niri(niri) => niri.size(niri_id(t)?),
        }
    }

    fn touch_mru(&mut self, key: &Key) {
        if let Some(i) = self.mru.iter().position(|k| k == key) {
            let k = self.mru.remove(i);
            self.mru.insert(0, k);
            self.save_mru();
        }
    }

    /// Take over the MRU order the previous daemon left (same login session only: the file lies
    /// in XDG_RUNTIME_DIR). Order: the active window, then windows the file does not know
    /// (opened while pivot was not running), then the order of the file.
    fn restore_mru(&mut self) {
        if !self.cfg.remember_order {
            // Turned on later (the config is read again at every Alt+Tab): start saving then.
            self.mru_restored = true;
            return;
        }
        let saved = std::fs::read_to_string(mru_path()).unwrap_or_default();
        if !saved.is_empty() {
            let toplevels = &self.toplevels;
            let windows: Vec<(Key, &str, bool)> = self
                .mru
                .iter()
                .filter_map(|k| toplevels.get(k).map(|t| (k.clone(), t.identifier.as_str(), t.activated)))
                .collect();
            self.mru = restored_order(windows, &saved);
            log::info!("window order taken over from the previous run");
        }
        self.mru_restored = true;
        self.save_mru();
    }

    /// Write the MRU order as one window identifier per line.
    fn save_mru(&self) {
        if !self.mru_restored || !self.cfg.remember_order {
            return;
        }
        let text: String = self
            .mru
            .iter()
            .filter_map(|k| self.toplevels.get(k))
            .filter(|t| !t.identifier.is_empty())
            .map(|t| format!("{}\n", t.identifier))
            .collect();
        let path = mru_path();
        let tmp = path.with_extension("tmp");
        if let Err(e) = std::fs::write(&tmp, text).and_then(|()| std::fs::rename(&tmp, &path)) {
            log::warn!("cannot write {}: {e}", path.display());
        }
    }

    /// Full path of the media file the title names, looked up once per opening of the grid.
    fn media_path(&mut self, title: &str) -> Option<std::path::PathBuf> {
        if let Some(p) = self.media_paths.get(title) {
            return p.clone();
        }
        let found = if self.cfg.caption_find_files {
            crate::caption::media_name(title).and_then(|n| crate::procfind::find(&n))
        } else {
            None
        };
        log::info!("media file for {title:?}: {found:?}");
        self.media_paths.insert(title.to_string(), found.clone());
        found
    }

    /// Ctrl+C on the grid: put the caption of the selected window on the clipboard.
    fn copy_caption(&mut self) {
        let Some(ov) = self.overlay.as_ref() else { return };
        let Some(t) = ov.entries.get(ov.selected).and_then(|e| self.toplevels.get(&e.key)) else { return };
        let (title, app_id) = (t.title.clone(), t.app_id.clone());
        let sel = ov.cap_sel;
        let file = self.media_path(&title);
        let app_name = self.renderer.icons.app_name(&app_id);
        let text = match sel.filter(|(a, b)| a != b) {
            Some((a, b)) => self.renderer.caption_text(a, b),
            None => crate::caption::plain(&crate::caption::rows(&title, &app_id, app_name.as_deref(), file.as_deref())),
        };
        let (Some(mgr), Some(dev)) = (self.data_device_mgr.as_ref(), self.data_device.as_ref()) else {
            log::warn!("compositor offers no clipboard (wl_data_device)");
            return;
        };
        let src = mgr.create_data_source(&self.qh, ());
        for mime in ["text/plain;charset=utf-8", "text/plain", "UTF8_STRING", "STRING", "TEXT"] {
            src.offer(mime.into());
        }
        dev.set_selection(Some(&src), self.key_serial);
        if let Some((old, _)) = self.clip.replace((src, text)) {
            old.destroy();
        }
        log::info!("caption copied to the clipboard");
    }

    fn remove_entry(&mut self, key: &Key) {
        let Some(ov) = self.overlay.as_mut() else { return };
        let Some(i) = ov.entries.iter().position(|e| &e.key == key) else { return };
        let e = ov.entries.remove(i);
        destroy_entry(e);
        if ov.entries.is_empty() {
            self.hide();
            return;
        }
        if ov.selected > i || ov.selected >= ov.entries.len() {
            ov.selected = ov.selected.saturating_sub(1);
        }
        ov.needs_layout = true;
    }

    /// Runs after every batch of events: show/layout/render/capture scheduling.
    fn update(&mut self) {
        self.fire_key_repeat();
        let Some(mut ov) = self.overlay.take() else { return };
        let now = Instant::now();

        // Captures negotiate in parallel with the layer-surface configure roundtrip.
        if !ov.configured {
            self.pump_captures(&mut ov, now);
            self.overlay = Some(ov);
            return;
        }
        let all_ready = || ov.entries.iter().all(|e| e.cap.as_ref().is_none_or(|c| c.has_frame || c.stopped));
        if !ov.visible && (now >= ov.show_at || (self.cfg.show_when_ready && all_ready())) {
            log::debug!("grid shown {:?} after Alt+Tab", now.saturating_duration_since(ov.opened));
            ov.visible = true;
            ov.needs_layout = true;
            ov.needs_render = true;
            ov.fade_from.get_or_insert(now);
        }
        if self.cfg.dim_on_press {
            ov.fade_from.get_or_insert(now);
        }
        self.step_fade(&mut ov, now);
        if let Some((i, Some(at))) = ov.hover {
            if now >= at {
                ov.select(i);
            }
        }
        // Follow the selection, but leave rows scrolled by touch or the scrollbar alone.
        if let Some(l) = ov.layout.as_ref().filter(|_| ov.follow) {
            ov.follow = false;
            let want = l.first_row_showing(ov.selected);
            if want != l.first_row {
                ov.first_row = want;
                ov.needs_layout = true;
            }
        }
        if ov.needs_layout {
            self.apply_layout(&mut ov);
        }
        if ov.visible {
            if ov.needs_render {
                ov.needs_render = false;
                self.render_panel(&mut ov);
            }
            // Present frames captured before the panel was visible.
            for e in &mut ov.entries {
                if let Some(cap) = e.cap.as_mut() {
                    if let Some(slot) = cap.pending.take() {
                        present(e.surface.clone(), &e.viewport, e.placed, cap, slot);
                    }
                }
            }
        }
        self.pump_captures(&mut ov, now);
        self.overlay = Some(ov);
    }

    fn apply_layout(&mut self, ov: &mut Overlay) {
        ov.needs_layout = false;
        let aspects: Vec<f32> = ov
            .entries
            .iter()
            .map(|e| {
                e.cap
                    .as_ref()
                    .and_then(Capture::aspect)
                    .or_else(|| {
                        let (w, h) = self.window_size(&e.key)?;
                        (w > 0 && h > 0).then(|| w as f32 / h as f32)
                    })
                    .unwrap_or(16.0 / 9.0)
            })
            .collect();
        let l = layout::compute(&self.cfg, ov.size.0 as f32, ov.size.1 as f32, &aspects, ov.first_row);
        ov.first_row = l.first_row;
        if ov.layout.as_ref().is_some_and(|old| {
            old.panel == l.panel
                && old.first_row == l.first_row
                && old.cells.len() == l.cells.len()
                && old.cells.iter().zip(&l.cells).all(|(a, b)| a.thumb == b.thumb)
        }) {
            return;
        }
        let b = crate::render::bleed(&self.cfg);
        ov.panel.sub.set_position((l.panel.x - b) as i32, (l.panel.y - b) as i32);
        for (i, (e, cell)) in ov.entries.iter_mut().zip(&l.cells).enumerate() {
            e.in_view = l.in_view(i);
            let r = if e.in_view {
                cell.thumb.offset(l.panel.x, l.panel.y)
            } else {
                // Off the output: the compositor draws nothing there, and the attached buffer
                // stays, so the preview reappears at once when it scrolls back into view.
                Rect { x: OFFSCREEN, y: OFFSCREEN, ..cell.thumb }
            };
            e.sub.set_position(r.x as i32, r.y as i32);
            if e.placed.map(|p| (p.w, p.h)) != Some((r.w, r.h)) {
                e.viewport.set_destination(r.w as i32, r.h as i32);
                e.surface.commit();
            } else if e.placed.map(|p| (p.x, p.y)) != Some((r.x, r.y)) {
                // smithay (cosmic-comp, niri) applies a desync subsurface's new position on that
                // subsurface's own commit, not the parent's. Without this, the preview of a
                // window that isn't redrawing stays put when the grid reflows.
                e.surface.commit();
            }
            e.placed = Some(r);
        }
        ov.root.commit();
        ov.layout = Some(l);
        ov.needs_render = true;
    }

    fn render_panel(&mut self, ov: &mut Overlay) {
        let selected_title = ov.entries.get(ov.selected).and_then(|e| self.toplevels.get(&e.key)).map(|t| t.title.clone());
        let file = match (self.cfg.caption, selected_title) {
            (true, Some(title)) => self.media_path(&title),
            _ => None,
        };
        let Some(l) = ov.layout.as_ref() else { return };
        let items: Vec<Item> = ov
            .entries
            .iter()
            .enumerate()
            .map(|(i, e)| {
                let t = self.toplevels.get(&e.key);
                Item {
                    title: t.map(|t| t.title.as_str()).unwrap_or(""),
                    app_id: t.map(|t| t.app_id.as_str()).unwrap_or(""),
                    has_preview: e.cap.as_ref().is_some_and(|c| c.has_frame && !c.stopped),
                    file: if i == ov.selected { file.as_deref() } else { None },
                    sel: ov.cap_sel.filter(|_| i == ov.selected).map(|(a, b)| if a <= b { (a, b) } else { (b, a) }),
                    hovered: ov.hover.is_some_and(|h| h.0 == i),
                }
            })
            .collect();
        let scale = ov.scale();
        let Some(pm) = self.renderer.render(&self.cfg, &self.palette, l, &items, ov.selected, ov.close_hover, scale)
        else {
            return;
        };
        let (w, h) = (pm.width(), pm.height());
        ov.panel.bufs.retain(|b| {
            let keep = b.busy.get() || (b.width == w && b.height == h);
            if !keep {
                b.buffer.destroy();
            }
            keep
        });
        let idx = match ov.panel.bufs.iter().position(|b| !b.busy.get()) {
            Some(i) => i,
            None => match self.create_shm_buf(w, h) {
                Some(b) => {
                    ov.panel.bufs.push(b);
                    ov.panel.bufs.len() - 1
                }
                None => return,
            },
        };
        let buf = &mut ov.panel.bufs[idx];
        let dst = buf.map.as_mut_slice();
        let src = pm.data();
        if self.shm_abgr {
            dst[..src.len()].copy_from_slice(src);
        } else {
            for (d, s) in dst.as_chunks_mut::<4>().0.iter_mut().zip(src.as_chunks::<4>().0) {
                d[0] = s[2];
                d[1] = s[1];
                d[2] = s[0];
                d[3] = s[3];
            }
        }
        ov.panel.surface.attach(Some(&buf.buffer), 0, 0);
        ov.panel.surface.damage_buffer(0, 0, w as i32, h as i32);
        let b = crate::render::bleed(&self.cfg);
        ov.panel.viewport.set_destination((l.panel.w + 2.0 * b) as i32, (l.panel.h + 2.0 * b) as i32);
        ov.panel.surface.commit();
        buf.busy.set(true);
    }

    fn create_shm_buf(&self, w: u32, h: u32) -> Option<ShmBuf> {
        let stride = w * 4;
        let size = (stride * h) as usize;
        let (fd, map) = buffers::shm_file(size, true).map_err(|e| log::error!("shm alloc: {e}")).ok()?;
        let busy = BusyFlag::default();
        let pool = self.shm.create_pool(fd.as_fd(), size as i32, &self.qh, ());
        let format = if self.shm_abgr { wl_shm::Format::Abgr8888 } else { wl_shm::Format::Argb8888 };
        let buffer = pool.create_buffer(0, w as i32, h as i32, stride as i32, format, &self.qh, busy.clone());
        pool.destroy();
        Some(ShmBuf { buffer, map: map?, width: w, height: h, busy })
    }

    /// Creates the backdrop tints on first configure and attaches the transparent one: the
    /// layer surface needs a buffer to be mapped, but nothing may darken the screen before
    /// the grid is visible (a quick Alt+Tab tap never shows the switcher at all).
    fn ensure_backdrop(&mut self, ov: &mut Overlay) {
        if !ov.backdrops.is_empty() {
            return;
        }
        let steps = if self.cfg.fade_ms == 0 { 1 } else { FADE_STEPS };
        let target = self.palette.backdrop;
        for i in 0..=steps {
            let tint = target.with_alpha(target.a * i as f32 / steps as f32);
            let Ok((fd, map)) = buffers::shm_file(4, true) else { break };
            if let Some(mut m) = map {
                m.as_mut_slice().copy_from_slice(&tint.to_argb_premul().to_ne_bytes());
            }
            let pool = self.shm.create_pool(fd.as_fd(), 4, &self.qh, ());
            let buffer = pool.create_buffer(0, 1, 1, 4, wl_shm::Format::Argb8888, &self.qh, BusyFlag::default());
            pool.destroy();
            ov.backdrops.push(buffer);
        }
        if let Some(first) = ov.backdrops.first() {
            ov.root.attach(Some(first), 0, 0);
            ov.root.damage_buffer(0, 0, 1, 1);
        }
        ov.backdrop_step = 0;
    }

    /// The tint the fade has reached at `now`.
    fn fade_target(&self, ov: &Overlay, now: Instant) -> usize {
        let last = ov.backdrops.len().saturating_sub(1);
        match ov.fade_from {
            None => 0,
            Some(_) if self.cfg.fade_ms == 0 => last,
            Some(t) => {
                let f = now.saturating_duration_since(t).as_secs_f32() / (self.cfg.fade_ms as f32 / 1000.0);
                ((f.clamp(0.0, 1.0) * last as f32).ceil() as usize).min(last)
            }
        }
    }

    fn step_fade(&mut self, ov: &mut Overlay, now: Instant) {
        let step = self.fade_target(ov, now);
        if step == ov.backdrop_step {
            return;
        }
        if let Some(b) = ov.backdrops.get(step) {
            if ov.backdrop_step == 0 {
                log::debug!("dimming started {:?} after Alt+Tab", now.saturating_duration_since(ov.opened));
            }
            ov.root.attach(Some(b), 0, 0);
            ov.root.damage_buffer(0, 0, 1, 1);
            ov.root.commit();
            ov.backdrop_step = step;
        }
    }

    /// When the next tint is due, while fading.
    fn next_fade_step(&self, ov: &Overlay) -> Option<Instant> {
        let start = ov.fade_from?;
        let last = ov.backdrops.len().saturating_sub(1);
        if ov.backdrop_step >= last || self.cfg.fade_ms == 0 {
            return None;
        }
        let per = Duration::from_secs_f32(self.cfg.fade_ms as f32 / 1000.0 / last as f32);
        Some(start + per * (ov.backdrop_step as u32 + 1))
    }

    // ------------------------------------------------------------------------------------------
    // Capture scheduling
    // ------------------------------------------------------------------------------------------

    fn pump_captures(&mut self, ov: &mut Overlay, now: Instant) {
        let visible = ov.visible;
        let period = (self.cfg.max_fps > 0).then(|| Duration::from_secs_f64(1.0 / self.cfg.max_fps as f64));
        for e in &mut ov.entries {
            let Some(cap) = e.cap.as_mut() else { continue };
            cap.collect_stale();
            if cap.stopped || cap.frame.is_some() {
                continue;
            }
            // Before the panel shows, grab exactly one frame so it appears instantly with content.
            if !visible && (cap.pending.is_some() || cap.has_frame) {
                continue;
            }
            // Scrolled out of view: keep the last frame, capture nothing new.
            if !e.in_view && cap.has_frame {
                continue;
            }
            if let Some(t) = cap.next_at {
                if now < t {
                    continue;
                }
                cap.next_at = None;
            }
            let Some(c) = cap.constraints.clone() else { continue };
            if c.width == 0 || c.height == 0 {
                continue;
            }
            let slot = match cap.free_slot() {
                Some(i) => i,
                None if cap.live_slots() < self.cfg.capture_buffers => {
                    match self.alloc_slot(&e.key, &c, cap.force_shm) {
                        Some(s) => cap.insert_slot(s),
                        None => {
                            cap.stopped = true;
                            continue;
                        }
                    }
                }
                // All buffers busy: a wl_buffer.release will wake us up.
                None => continue,
            };
            let s = cap.slots[slot].as_ref().unwrap();
            let frame = cap.session.create_frame(&self.qh, e.key.clone());
            frame.attach_buffer(&s.buffer);
            frame.damage_buffer(0, 0, s.width as i32, s.height as i32);
            frame.capture();
            cap.frame = Some((frame, slot));
            cap.last_start = Some(now);
            if let Some(p) = period {
                cap.next_at = Some(now + p);
            }
        }
    }

    fn alloc_slot(&mut self, key: &Key, c: &Constraints, force_shm: bool) -> Option<Slot> {
        let busy = BusyFlag::default();
        let (w, h) = (c.width, c.height);
        if let (false, false, Some(dmabuf), Some(dev)) = (force_shm, self.cfg.force_shm, self.dmabuf.as_ref(), c.dmabuf_device) {
            let gbm = self.gbm.entry(dev).or_insert_with(|| {
                GbmAllocator::open(dev).map_err(|e| log::warn!("GBM unavailable ({e}); using shared memory")).ok()
            });
            if let (Some(gbm), Some((fourcc, mods))) = (gbm.as_ref(), buffers::pick_dmabuf_format(&c.dmabuf_formats)) {
                match gbm.alloc(w, h, *fourcc, mods) {
                    Ok(d) => {
                        let params = dmabuf.create_params(&self.qh, key.clone());
                        for (i, p) in d.planes.iter().enumerate() {
                            params.add(p.fd.as_fd(), i as u32, p.offset, p.stride, (d.modifier >> 32) as u32, d.modifier as u32);
                        }
                        let buffer = params.create_immed(
                            w as i32,
                            h as i32,
                            *fourcc,
                            zwp_linux_buffer_params_v1::Flags::empty(),
                            &self.qh,
                            busy.clone(),
                        );
                        params.destroy();
                        return Some(Slot { buffer, busy, width: w, height: h, stale: false });
                    }
                    Err(e) => log::warn!("dmabuf alloc {w}x{h} failed: {e}; falling back to shm"),
                }
            }
        }
        let format = [wl_shm::Format::Argb8888, wl_shm::Format::Xrgb8888]
            .into_iter()
            .find(|f| c.shm_formats.contains(f))
            .or_else(|| c.shm_formats.first().copied())?;
        let stride = w * 4;
        let size = stride as usize * h as usize;
        let (fd, _) = buffers::shm_file(size, false).map_err(|e| log::error!("shm alloc: {e}")).ok()?;
        let pool = self.shm.create_pool(fd.as_fd(), size as i32, &self.qh, ());
        let buffer = pool.create_buffer(0, w as i32, h as i32, stride as i32, format, &self.qh, busy.clone());
        pool.destroy();
        Some(Slot { buffer, busy, width: w, height: h, stale: false })
    }

    fn with_capture(&mut self, key: &Key, f: impl FnOnce(&mut Overlay, usize)) {
        if let Some(ov) = self.overlay.as_mut() {
            if let Some(i) = ov.entries.iter().position(|e| &e.key == key && e.cap.is_some()) {
                f(ov, i);
            }
        }
    }

    // ------------------------------------------------------------------------------------------
    // Input
    // ------------------------------------------------------------------------------------------

    /// Wayland leaves key repeat to the client: a held Tab or arrow key steps again after the
    /// keyboard's repeat delay, slowly at first and faster after `repeat_accel_after_ms`
    /// (see `config::repeat_rate`). Shift is read on every step, so pressing it while Tab
    /// repeats reverses the direction.
    fn fire_key_repeat(&mut self) {
        let (kb_rate, _) = self.key_repeat;
        let Some(ov) = self.overlay.as_mut() else { return };
        let Some((k, at, since)) = ov.repeat else { return };
        let now = Instant::now();
        if now < at {
            return;
        }
        if kb_rate <= 0 || !ov.has_focus {
            ov.repeat = None;
            return;
        }
        let rate = config::repeat_rate(&self.cfg, now - since, kb_rate as f32).max(1.0);
        let interval = Duration::from_secs_f64(1.0 / rate as f64);
        // After a stall (e.g. a slow layout) continue from now instead of firing a burst.
        let next = if at + interval > now { at + interval } else { now + interval };
        ov.repeat = Some((k, next, since));
        self.key_pressed(k);
    }

    fn start_key_repeat(&mut self, k: u32) {
        let (rate, delay) = self.key_repeat;
        let Some(ov) = self.overlay.as_mut() else { return };
        if key::REPEATING.contains(&k) {
            if rate > 0 && self.cfg.key_repeat {
                let now = Instant::now();
                ov.repeat = Some((k, now + Duration::from_millis(delay.max(0) as u64), now));
            }
        } else if !key::MODIFIERS.contains(&k) {
            // Any other key ends the repeat; modifiers do not (Shift reverses a repeating Tab).
            ov.repeat = None;
        }
    }

    /// Alt (and every other hold key) released:
    /// - after the selection was moved in this hold (Tab, Shift+Tab, arrows): switch to it;
    /// - after a plain Alt+Tab: switch (`never`), or keep the grid open (`always`, or
    ///   `when-shown` once the grid is visible);
    /// - Alt pressed and released alone while the grid stays open: close it.
    fn maybe_commit_on_release(&mut self) {
        let keep_open = self.cfg.keep_open;
        let Some(ov) = self.overlay.as_mut() else { return };
        if !ov.has_focus || ov.holding() {
            return;
        }
        if ov.sticky {
            if !std::mem::take(&mut ov.alt_down) {
                return;
            }
            if ov.moves > 0 {
                self.activate_selected();
            } else {
                self.hide();
            }
            return;
        }
        let stay = ov.moves == 0
            && match keep_open {
                KeepOpen::Never => false,
                KeepOpen::WhenShown => ov.visible,
                KeepOpen::Always => true,
            };
        if !stay {
            self.activate_selected();
            return;
        }
        ov.sticky = true;
        // A quick tap released before show_delay_ms: show the grid now.
        ov.show_at = ov.show_at.min(Instant::now());
    }

    fn key_pressed(&mut self, k: u32) {
        let Some(ov) = self.overlay.as_mut() else { return };
        match k {
            key::ESC => self.hide(),
            key::TAB => {
                let d = if ov.shift() { -1 } else { 1 };
                ov.step(d);
            }
            key::ENTER | key::KPENTER | key::SPACE => self.activate_selected(),
            key::LEFT | key::H => ov.step(-1),
            key::RIGHT | key::L => ov.step(1),
            key::UP | key::K | key::DOWN | key::J => {
                let d = if matches!(k, key::UP | key::K) { -1 } else { 1 };
                if let Some(l) = &ov.layout {
                    let n = l.vertical_neighbor(ov.selected, d);
                    ov.moves += 1;
                    ov.select(n);
                }
            }
            key::HOME => {
                ov.moves += 1;
                ov.select(0);
            }
            key::END => {
                let n = ov.entries.len().saturating_sub(1);
                ov.moves += 1;
                ov.select(n);
            }
            key::C if ov.ctrl() && self.cfg.caption_copy => self.copy_caption(),
            key::W | key::Q | key::DELETE | key::BACKSPACE => self.close_selected(None),
            _ => {}
        }
    }

    fn pointer_moved(&mut self, x: f32, y: f32) {
        self.pointer_pos = Some((x, y));
        let Some(ov) = self.overlay.as_mut() else { return };
        if ov.cap_drag {
            if let (Some((anchor, _)), Some(head)) = (ov.cap_sel, caption_at(&self.renderer, ov, x, y, true)) {
                ov.cap_sel = Some((anchor, head));
                ov.needs_render = true;
            }
            return;
        }
        if ov.bar_drag {
            ov.scroll_to_bar(y);
            return;
        }
        let Some(l) = ov.layout.as_ref().filter(|_| ov.visible) else { return };
        if let Some(i) = l.hit(x, y) {
            let close = l.cells[i].close.offset(l.panel.x, l.panel.y).contains(x, y);
            let rest = Duration::from_millis(self.cfg.hover_rest_ms);
            match self.cfg.hover_select {
                HoverSelect::Instant => ov.select(i),
                _ if i == ov.selected => {
                    if ov.hover.take().is_some() {
                        ov.needs_render = true;
                    }
                }
                mode => {
                    // Every movement restarts the rest: only a pointer that stays still selects.
                    let at = (mode == HoverSelect::Rest).then(|| Instant::now() + rest);
                    if ov.hover.map(|h| h.0) != Some(i) {
                        ov.needs_render = true;
                    }
                    ov.hover = Some((i, at));
                }
            }
            let close = close && i == ov.selected;
            if close != ov.close_hover {
                ov.close_hover = close;
                ov.needs_render = true;
            }
        } else {
            if ov.hover.take().is_some() {
                ov.needs_render = true;
            }
            if ov.close_hover {
                ov.close_hover = false;
                ov.needs_render = true;
            }
        }
    }

    fn pointer_button(&mut self, button: u32) {
        let Some((x, y)) = self.pointer_pos else { return };
        if button == BTN_LEFT {
            if let Some(ov) = self.overlay.as_mut().filter(|ov| ov.visible) {
                if ov.layout.as_ref().is_some_and(|l| l.on_scrollbar(x, y)) {
                    ov.bar_drag = true;
                    ov.scroll_to_bar(y);
                    return;
                }
                // Press on the caption: start selecting its text (Ctrl+C copies the selection).
                let on_caption = ov.layout.as_ref().is_some_and(|l| l.caption.is_some_and(|c| c.offset(l.panel.x, l.panel.y).contains(x, y)));
                if on_caption {
                    let pos = caption_at(&self.renderer, ov, x, y, false).filter(|_| self.cfg.caption_copy);
                    ov.cap_sel = pos.map(|p| (p, p));
                    ov.cap_drag = pos.is_some();
                    ov.needs_render = true;
                    return;
                }
            }
        }
        self.press_at(x, y, button);
    }

    /// A click or a touch tap at root-surface point (x, y): switch to the window under it,
    /// close it on its × button (or middle button), or close the grid when outside the panel.
    fn press_at(&mut self, x: f32, y: f32, button: u32) {
        let Some(ov) = self.overlay.as_ref() else { return };
        let Some(l) = ov.layout.as_ref().filter(|_| ov.visible) else { return };
        let hit = l.hit(x, y);
        match (button, hit) {
            (BTN_LEFT, Some(i)) => {
                if l.cells[i].close.offset(l.panel.x, l.panel.y).contains(x, y) {
                    self.close_selected(Some(i));
                } else {
                    if let Some(ov) = self.overlay.as_mut() {
                        ov.selected = i;
                    }
                    self.activate_selected();
                }
            }
            (BTN_MIDDLE, Some(i)) => self.close_selected(Some(i)),
            (_, None) if !l.panel.contains(x, y) => self.hide(),
            _ => {}
        }
    }
}

/// Caption position under the logical surface point (x, y). Without `clamp` the point must lie
/// on the caption; with it (while dragging) the nearest row is taken.
fn caption_at(renderer: &Renderer, ov: &Overlay, x: f32, y: f32, clamp: bool) -> Option<CaptionPos> {
    let l = ov.layout.as_ref().filter(|_| ov.visible)?;
    if !clamp && !l.caption.is_some_and(|c| c.offset(l.panel.x, l.panel.y).contains(x, y)) {
        return None;
    }
    let s = ov.scale();
    renderer.caption_pos((x - l.panel.x) * s, (y - l.panel.y) * s, clamp)
}

/// Order the windows (key, identifier, activated) by a saved MRU file: the active window, then
/// windows the file does not know (opened while pivot was not running), then the file's order.
fn restored_order<K>(mut windows: Vec<(K, &str, bool)>, saved: &str) -> Vec<K> {
    let rank: HashMap<&str, usize> = saved.lines().enumerate().map(|(i, l)| (l, i)).collect();
    windows.sort_by_key(|(_, id, active)| if *active { (0, 0) } else { rank.get(id).map_or((1, 0), |&r| (2, r)) });
    windows.into_iter().map(|(k, _, _)| k).collect()
}

/// File with the MRU order of the running daemon: one window identifier per line, front first.
/// In XDG_RUNTIME_DIR, so it ends with the login session, as the identifiers do.
fn mru_path() -> std::path::PathBuf {
    let dir = std::env::var_os("XDG_RUNTIME_DIR").map(std::path::PathBuf::from).unwrap_or_else(std::env::temp_dir);
    let display = std::env::var("WAYLAND_DISPLAY").unwrap_or_else(|_| "wayland-0".into());
    let display = display.rsplit('/').next().unwrap_or("wayland-0").to_string();
    dir.join(format!("pivot-{display}.mru"))
}

/// niri's window id for a toplevel (its ext handle identifier).
fn niri_id(t: &Toplevel) -> Option<u64> {
    t.identifier.parse().ok()
}

/// Attach a captured buffer to its preview subsurface. COSMIC scales it via the viewport while
/// compositing, so the downscale happens in the compositor's GPU pass.
fn present(surface: WlSurface, viewport: &WpViewport, placed: Option<Rect>, cap: &mut Capture, slot: usize) {
    let Some(s) = cap.slots.get(slot).and_then(|s| s.as_ref()) else { return };
    if let Some(r) = placed {
        viewport.set_destination(r.w as i32, r.h as i32);
    }
    surface.attach(Some(&s.buffer), 0, 0);
    surface.damage_buffer(0, 0, s.width as i32, s.height as i32);
    surface.commit();
    s.busy.set(true);
}

fn destroy_entry(e: Entry) {
    // Surfaces first so no buffer is destroyed while attached.
    e.viewport.destroy();
    e.sub.destroy();
    e.surface.destroy();
    if let Some(c) = e.cap {
        c.destroy();
    }
}

// ----------------------------------------------------------------------------------------------
// Wayland dispatch
// ----------------------------------------------------------------------------------------------

impl Dispatch<WlRegistry, GlobalListContents> for App {
    fn event(_: &mut Self, _: &WlRegistry, _: wl_registry::Event, _: &GlobalListContents, _: &Connection, _: &QueueHandle<Self>) {}
}

delegate_noop!(App: ignore WlCompositor);
delegate_noop!(App: ignore WlSubcompositor);
delegate_noop!(App: ignore WlSubsurface);
delegate_noop!(App: ignore WlRegion);
delegate_noop!(App: ignore WlShmPool);
delegate_noop!(App: ignore WpViewporter);
delegate_noop!(App: ignore WpViewport);
delegate_noop!(App: ignore ZwlrLayerShellV1);
delegate_noop!(App: ignore WpFractionalScaleManagerV1);
delegate_noop!(App: ignore WpCursorShapeManagerV1);
delegate_noop!(App: ignore WpCursorShapeDeviceV1);
delegate_noop!(App: ignore ExtImageCopyCaptureManagerV1);
delegate_noop!(App: ignore ExtForeignToplevelImageCaptureSourceManagerV1);
delegate_noop!(App: ignore ExtImageCaptureSourceV1);

impl Dispatch<ZwpLinuxDmabufV1, ()> for App {
    fn event(_: &mut Self, _: &ZwpLinuxDmabufV1, _: zwp_linux_dmabuf_v1::Event, _: &(), _: &Connection, _: &QueueHandle<Self>) {}
}

impl Dispatch<ZwpLinuxBufferParamsV1, Key> for App {
    fn event(
        state: &mut Self,
        _: &ZwpLinuxBufferParamsV1,
        event: zwp_linux_buffer_params_v1::Event,
        key: &Key,
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        if let zwp_linux_buffer_params_v1::Event::Failed = event {
            log::warn!("compositor rejected a dmabuf; switching that preview to shared memory");
            state.with_capture(key, |ov, i| {
                let cap = ov.entries[i].cap.as_mut().unwrap();
                cap.force_shm = true;
                cap.mark_all_stale();
            });
        }
    }
}

impl Dispatch<WlShm, ()> for App {
    fn event(state: &mut Self, _: &WlShm, event: wl_shm::Event, _: &(), _: &Connection, _: &QueueHandle<Self>) {
        if let wl_shm::Event::Format { format: WEnum::Value(wl_shm::Format::Abgr8888) } = event {
            state.shm_abgr = true;
        }
    }
}

impl Dispatch<WlBuffer, BusyFlag> for App {
    fn event(_: &mut Self, _: &WlBuffer, event: wl_buffer::Event, busy: &BusyFlag, _: &Connection, _: &QueueHandle<Self>) {
        if let wl_buffer::Event::Release = event {
            busy.set(false);
        }
    }
}

impl Dispatch<WlSurface, ()> for App {
    fn event(state: &mut Self, surface: &WlSurface, event: wl_surface::Event, _: &(), _: &Connection, _: &QueueHandle<Self>) {
        if let wl_surface::Event::PreferredBufferScale { factor } = event {
            if let Some(ov) = state.overlay.as_mut().filter(|ov| &ov.root == surface) {
                if ov.int_scale != factor {
                    ov.int_scale = factor;
                    ov.needs_render = true;
                }
            }
        }
    }
}

impl Dispatch<WpFractionalScaleV1, ()> for App {
    fn event(state: &mut Self, _: &WpFractionalScaleV1, event: wp_fractional_scale_v1::Event, _: &(), _: &Connection, _: &QueueHandle<Self>) {
        if let wp_fractional_scale_v1::Event::PreferredScale { scale } = event {
            if let Some(ov) = state.overlay.as_mut() {
                if ov.scale120 != Some(scale) {
                    ov.scale120 = Some(scale);
                    ov.needs_render = true;
                }
            }
        }
    }
}

impl Dispatch<ZwlrLayerSurfaceV1, ()> for App {
    fn event(
        state: &mut Self,
        layer: &ZwlrLayerSurfaceV1,
        event: zwlr_layer_surface_v1::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        match event {
            zwlr_layer_surface_v1::Event::Configure { serial, width, height } => {
                layer.ack_configure(serial);
                let Some(mut ov) = state.overlay.take() else { return };
                if &ov.layer == layer {
                    let size = (width.max(1) as i32, height.max(1) as i32);
                    if size != ov.size {
                        ov.size = size;
                        ov.needs_layout = true;
                    }
                    state.ensure_backdrop(&mut ov);
                    ov.root_viewport.set_destination(size.0, size.1);
                    ov.root.commit();
                    ov.configured = true;
                }
                state.overlay = Some(ov);
            }
            zwlr_layer_surface_v1::Event::Closed => state.hide(),
            _ => {}
        }
    }
}

impl Dispatch<WlSeat, ()> for App {
    fn event(state: &mut Self, seat: &WlSeat, event: wl_seat::Event, _: &(), _: &Connection, qh: &QueueHandle<Self>) {
        if let wl_seat::Event::Capabilities { capabilities: WEnum::Value(caps) } = event {
            if caps.contains(wl_seat::Capability::Keyboard) && state.keyboard.is_none() {
                state.keyboard = Some(seat.get_keyboard(qh, ()));
            }
            if state.data_device.is_none() {
                state.data_device = state.data_device_mgr.as_ref().map(|m| m.get_data_device(seat, qh, ()));
            }
            if caps.contains(wl_seat::Capability::Touch) && state.touch.is_none() {
                state.touch = Some(seat.get_touch(qh, ()));
            }
            if caps.contains(wl_seat::Capability::Pointer) && state.pointer.is_none() {
                let p = seat.get_pointer(qh, ());
                state.cursor_device = state.cursor_shape_mgr.as_ref().map(|m| m.get_pointer(&p, qh, ()));
                state.pointer = Some(p);
            }
        }
    }
}

impl Dispatch<WlKeyboard, ()> for App {
    fn event(state: &mut Self, _: &WlKeyboard, event: wl_keyboard::Event, _: &(), _: &Connection, _: &QueueHandle<Self>) {
        match event {
            wl_keyboard::Event::Enter { surface, keys, .. } => {
                if let Some(ov) = state.overlay.as_mut().filter(|ov| ov.root == surface) {
                    ov.has_focus = true;
                    ov.pressed = buffers::ne_u32s(&keys).collect();
                    // Alt+Tab opened us while Tab is still held: its press went to the compositor
                    // shortcut, but holding it should still run through the windows.
                    if ov.pressed.contains(&key::TAB) {
                        state.start_key_repeat(key::TAB);
                    }
                }
            }
            wl_keyboard::Event::Leave { .. } => {
                if let Some(ov) = state.overlay.as_mut() {
                    ov.has_focus = false;
                    ov.pressed.clear();
                    ov.repeat = None;
                }
            }
            wl_keyboard::Event::RepeatInfo { rate, delay } => {
                log::debug!("key repeat: {rate}/s after {delay} ms");
                state.key_repeat = (rate, delay);
            }
            wl_keyboard::Event::Modifiers { mods_depressed, .. } => {
                if let Some(ov) = state.overlay.as_mut() {
                    ov.mods = mods_depressed;
                }
                state.maybe_commit_on_release();
            }
            wl_keyboard::Event::Key { serial, key: k, state: WEnum::Value(ks), .. } => {
                state.key_serial = serial;
                let Some(ov) = state.overlay.as_mut() else { return };
                match ks {
                    wl_keyboard::KeyState::Pressed => {
                        ov.pressed.insert(k);
                        if ov.sticky && key::CONFIRM_TAP.contains(&k) && !ov.alt_down {
                            // A new Alt hold on the open grid: Tab now moves and switches on
                            // release, Alt alone closes.
                            ov.alt_down = true;
                            ov.moves = 0;
                        }
                        state.start_key_repeat(k);
                        state.key_pressed(k);
                    }
                    wl_keyboard::KeyState::Released => {
                        ov.pressed.remove(&k);
                        if ov.repeat.is_some_and(|(r, _, _)| r == k) {
                            ov.repeat = None;
                        }
                        state.maybe_commit_on_release();
                    }
                    _ => {}
                }
            }
            _ => {}
        }
    }
}

impl Dispatch<WlTouch, ()> for App {
    fn event(state: &mut Self, _: &WlTouch, event: wl_touch::Event, _: &(), _: &Connection, _: &QueueHandle<Self>) {
        if !state.cfg.touch {
            return;
        }
        let Some(ov) = state.overlay.as_mut() else { return };
        match event {
            wl_touch::Event::Down { surface, id, x, y, .. } => {
                let (x, y) = (x as f32, y as f32);
                if surface != ov.root || !ov.visible || ov.touch.is_some() {
                    return;
                }
                let on_bar = ov.layout.as_ref().is_some_and(|l| l.on_scrollbar(x, y));
                let cap = if state.cfg.caption_copy { caption_at(&state.renderer, ov, x, y, false) } else { None };
                let on_caption = cap.is_some();
                if let Some(p) = cap {
                    ov.cap_sel = Some((p, p));
                    ov.needs_render = true;
                }
                ov.touch = Some(TouchState { id, x, y, first_row: ov.first_row, on_bar, on_caption, dragging: on_bar });
                if on_bar {
                    ov.scroll_to_bar(y);
                }
            }
            wl_touch::Event::Motion { id, x, y, .. } => {
                let Some(mut t) = ov.touch.filter(|t| t.id == id) else { return };
                let (x, y) = (x as f32, y as f32);
                if t.on_caption {
                    if let (Some((anchor, _)), Some(head)) = (ov.cap_sel, caption_at(&state.renderer, ov, x, y, true)) {
                        ov.cap_sel = Some((anchor, head));
                        ov.needs_render = true;
                    }
                    return;
                }
                if t.on_bar {
                    ov.scroll_to_bar(y);
                    return;
                }
                if !t.dragging && ((x - t.x).abs() > TOUCH_SLOP || (y - t.y).abs() > TOUCH_SLOP) {
                    t.dragging = true;
                    ov.touch = Some(t);
                }
                if t.dragging {
                    if let Some(l) = &ov.layout {
                        // Content follows the finger: dragging up shows later rows.
                        let rows = ((t.y - y) / l.pitch).round() as isize;
                        let row = (t.first_row as isize + rows).clamp(0, l.max_first_row() as isize) as usize;
                        if row != ov.first_row {
                            ov.first_row = row;
                            ov.needs_layout = true;
                        }
                    }
                }
            }
            wl_touch::Event::Up { id, .. } => {
                let Some(t) = ov.touch.take_if(|t| t.id == id) else { return };
                if !t.dragging && !t.on_caption {
                    state.press_at(t.x, t.y, BTN_LEFT);
                }
            }
            wl_touch::Event::Cancel => ov.touch = None,
            _ => {}
        }
    }
}

impl Dispatch<WlPointer, ()> for App {
    fn event(state: &mut Self, _: &WlPointer, event: wl_pointer::Event, _: &(), _: &Connection, _: &QueueHandle<Self>) {
        match event {
            wl_pointer::Event::Enter { serial, surface_x, surface_y, .. } => {
                if let Some(d) = &state.cursor_device {
                    d.set_shape(serial, wp_cursor_shape_device_v1::Shape::Default);
                }
                // Don't select on enter: the pointer may simply be resting where the panel appeared.
                state.pointer_pos = Some((surface_x as f32, surface_y as f32));
            }
            wl_pointer::Event::Leave { .. } => {
                state.pointer_pos = None;
                if let Some(ov) = state.overlay.as_mut().filter(|ov| ov.hover.is_some()) {
                    ov.hover = None;
                    ov.needs_render = true;
                }
            }
            wl_pointer::Event::Motion { surface_x, surface_y, .. } => state.pointer_moved(surface_x as f32, surface_y as f32),
            wl_pointer::Event::Button { button, state: WEnum::Value(wl_pointer::ButtonState::Pressed), .. } => {
                state.pointer_button(button)
            }
            wl_pointer::Event::Button { button: BTN_LEFT, state: WEnum::Value(wl_pointer::ButtonState::Released), .. } => {
                if let Some(ov) = state.overlay.as_mut() {
                    ov.bar_drag = false;
                    ov.cap_drag = false;
                }
            }
            wl_pointer::Event::Axis { axis: WEnum::Value(wl_pointer::Axis::VerticalScroll), value, .. } => {
                if let Some(ov) = state.overlay.as_mut() {
                    ov.scroll_acc += value;
                    while ov.scroll_acc.abs() >= 15.0 {
                        let d = ov.scroll_acc.signum();
                        ov.scroll_acc -= d * 15.0;
                        ov.step(d as isize);
                    }
                }
            }
            _ => {}
        }
    }
}

// --- Toplevel tracking ---------------------------------------------------------------------

impl Dispatch<ExtForeignToplevelListV1, ()> for App {
    fn event(
        state: &mut Self,
        _: &ExtForeignToplevelListV1,
        event: ext_foreign_toplevel_list_v1::Event,
        _: &(),
        _: &Connection,
        qh: &QueueHandle<Self>,
    ) {
        if let ext_foreign_toplevel_list_v1::Event::Toplevel { toplevel } = event {
            let key = Key(toplevel.id());
            let cosmic = match &state.backend {
                Backend::Cosmic { info, .. } => Some(info.get_cosmic_toplevel(&toplevel, qh, key.clone())),
                Backend::Niri(_) => None,
            };
            state.toplevels.insert(
                key.clone(),
                Toplevel {
                    ext: toplevel,
                    cosmic,
                    identifier: String::new(),
                    title: String::new(),
                    app_id: String::new(),
                    activated: false,
                    minimized: false,
                    size: None,
                },
            );
            state.mru.push(key);
            state.save_mru();
        }
    }

    event_created_child!(App, ExtForeignToplevelListV1, [
        ext_foreign_toplevel_list_v1::EVT_TOPLEVEL_OPCODE => (ExtForeignToplevelHandleV1, ()),
    ]);
}

impl Dispatch<ExtForeignToplevelHandleV1, ()> for App {
    fn event(
        state: &mut Self,
        handle: &ExtForeignToplevelHandleV1,
        event: ext_foreign_toplevel_handle_v1::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        let key = Key(handle.id());
        match event {
            ext_foreign_toplevel_handle_v1::Event::Title { title } => {
                if let Some(t) = state.toplevels.get_mut(&key) {
                    t.title = title;
                }
            }
            ext_foreign_toplevel_handle_v1::Event::Identifier { identifier } => {
                if let Some(t) = state.toplevels.get_mut(&key) {
                    t.identifier = identifier;
                }
            }
            ext_foreign_toplevel_handle_v1::Event::AppId { app_id } => {
                if let Some(t) = state.toplevels.get_mut(&key) {
                    t.app_id = app_id;
                }
            }
            ext_foreign_toplevel_handle_v1::Event::Done => {
                if let Some(ov) = state.overlay.as_mut() {
                    if ov.entries.iter().any(|e| e.key == key) {
                        ov.needs_render = true;
                    }
                }
            }
            ext_foreign_toplevel_handle_v1::Event::Closed => {
                state.remove_entry(&key);
                state.mru.retain(|k| k != &key);
                state.save_mru();
                if let Some(t) = state.toplevels.remove(&key) {
                    if let Some(c) = t.cosmic {
                        c.destroy();
                    }
                    t.ext.destroy();
                }
            }
            _ => {}
        }
    }
}

delegate_noop!(App: ignore ZcosmicToplevelManagerV1);
delegate_noop!(App: WlDataDeviceManager);
delegate_noop!(App: ignore WlDataOffer);

impl Dispatch<WlDataDevice, ()> for App {
    fn event(_: &mut Self, _: &WlDataDevice, event: wl_data_device::Event, _: &(), _: &Connection, _: &QueueHandle<Self>) {
        // pivot only offers the clipboard; offers from other clients are dropped right away.
        match event {
            wl_data_device::Event::Selection { id: Some(offer) } | wl_data_device::Event::Enter { id: Some(offer), .. } => {
                offer.destroy();
            }
            _ => {}
        }
    }

    event_created_child!(App, WlDataDevice, [
        wl_data_device::EVT_DATA_OFFER_OPCODE => (WlDataOffer, ()),
    ]);
}

impl Dispatch<WlDataSource, ()> for App {
    fn event(state: &mut Self, src: &WlDataSource, event: wl_data_source::Event, _: &(), _: &Connection, _: &QueueHandle<Self>) {
        match event {
            wl_data_source::Event::Send { fd, .. } => {
                if let Some((_, text)) = state.clip.as_ref().filter(|(s, _)| s == src) {
                    let mut f = std::fs::File::from(fd);
                    if let Err(e) = std::io::Write::write_all(&mut f, text.as_bytes()) {
                        log::warn!("clipboard: cannot send the text: {e}");
                    }
                }
            }
            wl_data_source::Event::Cancelled => {
                if state.clip.as_ref().is_some_and(|(s, _)| s == src) {
                    state.clip = None;
                }
                src.destroy();
            }
            _ => {}
        }
    }
}

impl Dispatch<ZcosmicToplevelInfoV1, ()> for App {
    fn event(_: &mut Self, _: &ZcosmicToplevelInfoV1, _: zcosmic_toplevel_info_v1::Event, _: &(), _: &Connection, _: &QueueHandle<Self>) {}

    // Only sent to v1 clients; declared so a stray event can't panic the dispatcher.
    event_created_child!(App, ZcosmicToplevelInfoV1, [
        zcosmic_toplevel_info_v1::EVT_TOPLEVEL_OPCODE => (ZcosmicToplevelHandleV1, Key(ObjectId::null())),
    ]);
}

impl Dispatch<ZcosmicToplevelHandleV1, Key> for App {
    fn event(
        state: &mut Self,
        _: &ZcosmicToplevelHandleV1,
        event: zcosmic_toplevel_handle_v1::Event,
        key: &Key,
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        match event {
            zcosmic_toplevel_handle_v1::Event::State { state: raw } => {
                let mut activated = false;
                let mut minimized = false;
                for s in buffers::ne_u32s(&raw) {
                    match zcosmic_toplevel_handle_v1::State::try_from(s) {
                        Ok(zcosmic_toplevel_handle_v1::State::Activated) => activated = true,
                        Ok(zcosmic_toplevel_handle_v1::State::Minimized) => minimized = true,
                        _ => {}
                    }
                }
                let Some(t) = state.toplevels.get_mut(key) else { return };
                let newly_active = activated && !t.activated;
                t.activated = activated;
                t.minimized = minimized;
                if newly_active {
                    state.touch_mru(key);
                }
            }
            zcosmic_toplevel_handle_v1::Event::Geometry { width, height, .. } => {
                if let Some(t) = state.toplevels.get_mut(key) {
                    t.size = Some((width, height));
                }
            }
            _ => {}
        }
    }
}

// --- Capture --------------------------------------------------------------------------------

impl Dispatch<ExtImageCopyCaptureSessionV1, Key> for App {
    fn event(
        state: &mut Self,
        _: &ExtImageCopyCaptureSessionV1,
        event: ext_image_copy_capture_session_v1::Event,
        key: &Key,
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        use ext_image_copy_capture_session_v1::Event as E;
        state.with_capture(key, |ov, i| {
            let cap = ov.entries[i].cap.as_mut().unwrap();
            match event {
                E::BufferSize { width, height } => {
                    cap.incoming.width = width;
                    cap.incoming.height = height;
                }
                E::ShmFormat { format: WEnum::Value(f) } => cap.incoming.shm_formats.push(f),
                E::DmabufDevice { device } => cap.incoming.dmabuf_device = buffers::dev_t_from_bytes(&device),
                E::DmabufFormat { format, modifiers } => {
                    cap.incoming.dmabuf_formats.push((format, buffers::ne_u64s(&modifiers).collect()))
                }
                E::Done => {
                    let new = std::mem::take(&mut cap.incoming);
                    if cap.constraints.as_ref() != Some(&new) {
                        let resized = cap.constraints.as_ref().map(|c| (c.width, c.height)) != Some((new.width, new.height));
                        cap.mark_all_stale();
                        cap.constraints = Some(new);
                        if resized {
                            ov.needs_layout = true;
                        }
                    }
                }
                E::Stopped => {
                    cap.stopped = true;
                    ov.needs_render = true;
                }
                _ => {}
            }
        });
    }
}

impl Dispatch<ExtImageCopyCaptureFrameV1, Key> for App {
    fn event(
        state: &mut Self,
        frame: &ExtImageCopyCaptureFrameV1,
        event: ext_image_copy_capture_frame_v1::Event,
        key: &Key,
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        use ext_image_copy_capture_frame_v1::Event as E;
        if !matches!(event, E::Ready | E::Failed { .. }) {
            return;
        }
        let mut found = false;
        state.with_capture(key, |ov, i| {
            let visible = ov.visible;
            let e = &mut ov.entries[i];
            let cap = e.cap.as_mut().unwrap();
            let Some((f, slot)) = cap.frame.take_if(|(f, _)| f == frame) else { return };
            found = true;
            f.destroy();
            match event {
                E::Ready => {
                    cap.failures = 0;
                    let first = !cap.has_frame;
                    cap.has_frame = true;
                    if first {
                        log::debug!("window {i}: first frame {:?} after Alt+Tab", ov.opened.elapsed());
                    }
                    if visible {
                        present(e.surface.clone(), &e.viewport, e.placed, cap, slot);
                    } else {
                        cap.pending = Some(slot);
                    }
                    if first {
                        ov.needs_render = true;
                    }
                }
                E::Failed { reason } => {
                    use ext_image_copy_capture_frame_v1::FailureReason as R;
                    match reason {
                        WEnum::Value(R::BufferConstraints) => cap.mark_all_stale(),
                        WEnum::Value(R::Stopped) => {
                            cap.stopped = true;
                            ov.needs_render = true;
                        }
                        _ => {
                            cap.failures += 1;
                            if cap.failures > 8 {
                                cap.stopped = true;
                                ov.needs_render = true;
                            } else {
                                cap.next_at = Some(Instant::now() + Duration::from_millis(100 * cap.failures as u64));
                            }
                        }
                    }
                }
                _ => {}
            }
        });
        if !found {
            frame.destroy();
        }
    }
}

#[cfg(test)]
mod mru_tests {
    use super::restored_order;

    #[test]
    fn order_survives_a_restart() {
        // Creation order a, b, c, d; before the restart the user used c, then a, then b.
        let w = vec![("a", "id-a", false), ("b", "id-b", false), ("c", "id-c", false), ("d", "id-d", false)];
        assert_eq!(restored_order(w.clone(), "id-c\nid-a\nid-b\nid-d\n"), vec!["c", "a", "b", "d"]);
        // The active window first, a window the file does not know right after it.
        let mut w2 = w.clone();
        w2[1].2 = true;
        assert_eq!(restored_order(w2, "id-c\nid-a\nid-b\n"), vec!["b", "d", "c", "a"]);
        assert_eq!(restored_order(w, ""), vec!["a", "b", "c", "d"]);
    }
}
