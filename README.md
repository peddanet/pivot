# pivot

A Windows-style Alt+Tab switcher for the **COSMIC** desktop and **niri**: a grid of **live window previews**
that update at your monitor's refresh rate, with the preview pixels kept entirely on the GPU.

![pivot mockup](docs/mockup.png)
<sub>Mockup. The switcher is drawn by pivot's real layout and rendering code; the app windows behind it are synthetic.</sub>

> **Status: early.** pivot builds and its layout code is unit-tested, but it has not yet had
> much real-world use on COSMIC. Bug reports with `RUST_LOG=pivot=debug` logs are very welcome.

```
Alt+Tab            open / next          Release Alt      switch to selection
Alt+Shift+Tab      previous             Esc              cancel
Arrows / hjkl      move in the grid     Enter / click    switch
W/Q/Del/Backspace  close selected window (also middle-click or the × button)
Scroll wheel       move selection       Click outside    cancel
Ctrl+C             copy the caption (or the text selected in it) to the clipboard
Drag over caption  select part of the caption (mouse or finger)
```

A quick Alt+Tab tap (released before `show_delay_ms`) flips to the previous window without
showing the grid, like Windows does.

## This fork

This is [peddanet/pivot](https://github.com/peddanet/pivot), a fork of
[Sigma-studios/pivot](https://github.com/Sigma-studios/pivot); the additions live on the branch
`feature/scroll-repeat-keep-open` and are offered upstream in
[issue #3](https://github.com/Sigma-studios/pivot/issues/3). Each one can be switched off in
`~/.config/pivot/config.toml`. With the shipped defaults pivot behaves as upstream, except that a
held Tab runs through the windows, a long list scrolls, touch works and the window order survives
a restart of the daemon.

| Addition | What it does | Setting (default) |
|---|---|---|
| Scrolling grid | More windows than fit on screen: the grid scrolls by rows and follows the selection; a scrollbar on the right can be dragged. Alt+Shift+Tab goes backwards and wraps from the first window to the last; the view scrolls along. | always on |
| Held Tab | Holding Tab or an arrow key runs through the windows, slowly at first, faster after a second. | `key_repeat` (`true`), `repeat_rate` (8/s), `repeat_max_rate` (30/s), `repeat_accel_after_ms` (1000), `repeat_ramp_ms` (1500) |
| Keep the grid open | A quick tap still flips to the previous window; held a little longer, the grid stays open after Alt is released. | `keep_open` (`"never"`), `show_delay_ms` (70) |
| Pointer rests | The pointer selects a window only after resting on it, so the mouse can cross the grid to the caption; windows passed over get a thin frame. | `hover_select` (`"instant"`), `hover_rest_ms` (200) |
| Caption | Lines under the grid with the selected window in full: App, then Path and Name, or Title. | `caption` (`false`), `caption_find_files` (`true`) |
| Select and copy | Drag over the caption to select; Ctrl+C copies the selection, or all lines. | `caption_copy` (`true`) |
| Touch | Tap a window to switch, drag the grid or the scrollbar to scroll, drag over the caption to select. | `touch` (`true`) |
| Window order kept | The most-recently-used order is kept in `$XDG_RUNTIME_DIR/pivot-<display>.mru`, so a daemon restarted by an update continues with it; the file ends with the login session. | `remember_order` (`true`) |

### How it is used

```mermaid
flowchart TD
    A[Alt+Tab] --> B{Alt released before<br/>show_delay_ms?}
    B -- yes --> C[switch to the previous window]
    B -- no --> D[grid appears]
    D --> E{Tab or arrows moved<br/>the selection?}
    E -- yes --> F[release Alt: switch to it]
    E -- no --> G{keep_open}
    G -- never --> F
    G -- "when-shown / always" --> H[grid stays open]
    H --> I[click or tap a window: switch]
    H --> J[Alt+Tab, release Alt: move and switch]
    H --> K[Alt alone or Esc: close]
    H --> L[drag over the caption, Ctrl+C: copy]
```

1. **Flip back:** tap Alt+Tab quickly to go to the previous window; nothing is shown.
2. **Pick:** hold Alt, press Tab (Shift+Tab backwards) until the window is selected, release Alt.
   Hold Tab to run through the windows; with many windows the grid scrolls along.
3. **Look and keep it open** (`keep_open = "when-shown"`): hold Alt+Tab a little longer than
   `show_delay_ms`; the grid stays open when you let go. Now pick a window with the mouse or by
   touch, or press Alt+Tab again to move and switch on release. Alt alone or Esc closes it.
4. **Read and copy** (`caption = true`): the caption shows the selected window in full. Rest the
   pointer on a window to select it (`hover_select = "rest"`), drag over the caption to select
   text, press Ctrl+C.

![A long list: the grid scrolls by rows](docs/fork/scroll.png)
<sub>Forty windows: the grid scrolls by rows and shows a scrollbar; the caption names the
selected window.</sub>

![Caption of a video with part of its folder selected](docs/fork/caption-select.png)
<sub>A video: pivot found its folder, part of the path is selected with the mouse for Ctrl+C. The
pointer passed over "Videos" on its way down, which only framed it (`hover_select = "rest"`).</sub>

![Caption of an editor window with path and name](docs/fork/caption-path.png)
<sub>An editor names its folder in the title: App, Path and Name. The pointer rests on the
terminal, which is framed and becomes the selection after `hover_rest_ms`.</sub>

![Caption of a window without a path](docs/fork/caption-title.png)
<sub>A window without a path: App and the full Title.</sub>

All pictures use demo data: a synthetic desktop and synthetic window contents, with the switcher
drawn by pivot's real layout and rendering code (`cargo test docs_images -- --ignored`, needs the
Papirus icon theme).

### Where the caption comes from

Wayland tells pivot only the title and the app id of a window. The app name comes from the app's
.desktop file, the path from the title (editors, terminals and file managers write it there). For
a title that names an image or video (`clip.mp4 - VLC media player`) pivot looks the file up, in
this order: the files your own processes hold open (`/proc/<pid>/fd`), their command-line
arguments, then the recent-file lists of GTK (`recently-used.xbel`) and VLC
(`vlc-qt-interface.conf`), also those of Flatpak and Snap apps. Nothing leaves the machine;
`caption_find_files = false` turns the lookup off.

### The configuration this fork is used with

```toml
show_delay_ms = 250          # a tap shorter than this flips back, longer keeps the grid open
keep_open = "when-shown"
hover_select = "rest"
caption = true
```

### Trying the fork

```sh
git clone https://github.com/peddanet/pivot.git
cd pivot
git switch feature/scroll-repeat-keep-open
./dist/install.sh
```

`install.sh` stops a running daemon and starts the new build at once; `./dist/uninstall.sh`
removes it again.

## How it stays fast

| State  | Cost |
|--------|------|
| Idle   | One sleeping process blocked in `poll()`. It only tracks the window list and most-recently-used (MRU) order from Wayland events. No timers, no rendering, no GPU memory. |
| Open   | Each window is captured with `ext-image-copy-capture-v1` into a **GBM dmabuf** (a GPU-to-GPU blit done by the compositor). That same buffer is attached to a `wl_subsurface` and scaled with `wp_viewport`, so the compositor downsamples it during its normal composite pass. Window pixels never reach the CPU or this process. |
| Closed | Every capture session, buffer and surface is destroyed, so all the VRAM is freed. |

**Frame rate:** a window gets a new frame only when it actually redraws (the compositor reports
damage). So a playing video or game updates at up to your monitor's refresh rate (60, 144 or
240 Hz), and a static window costs nothing. Set `max_fps` if you want a cap.

The titles, icons and highlight are a small shared-memory buffer drawn with tiny-skia. It is
redrawn only when the selection or a title changes, never per video frame.

If a GPU path is missing (no GBM, or the driver rejects the dmabuf), pivot falls back to
shared-memory capture for that window automatically. That fallback works but is slower.

## Requirements

- COSMIC (epoch 1 or later). cosmic-comp must expose `ext_foreign_toplevel_list_v1`,
  `zcosmic_toplevel_info_v1` v2+, `zcosmic_toplevel_manager_v1`, `zwlr_layer_shell_v1`,
  `ext_image_copy_capture_manager_v1` and `ext_foreign_toplevel_image_capture_source_manager_v1`.
  Without the two capture globals, pivot still works but shows icons instead of previews.
- Or niri (see [niri](#niri)). Previews need per-window `ext-image-copy-capture`, which niri
  gained after 26.04 (main branch from commit `59351300`); niri 26.04 itself gets icons only.
- Building from source: Rust ≥ 1.88 and libgbm (`sudo apt install libgbm-dev` on Pop!_OS).

## Install

### NixOS (flake)

```nix
# flake.nix
inputs.pivot = {
  url = "github:Sigma-studios/pivot";
  inputs.nixpkgs.follows = "nixpkgs";
};

# in your nixosSystem modules
modules = [
  inputs.pivot.nixosModules.default
  { programs.pivot.enable = true; }
];
```

That's all: no manual step. The module installs pivot, autostarts the daemon in COSMIC, and binds
Alt+Tab, Alt+Shift+Tab, Super+Tab and Super+Shift+Tab. It binds the keys by shipping a
system-wide COSMIC shortcut file in `/run/current-system/sw/share/cosmic/`, next to COSMIC's own
default bindings.

There is one COSMIC quirk to know about. Your personal shortcut file
(`~/.config/cosmic/com.system76.CosmicSettings.Shortcuts/v1/custom`, created the first time you
change any shortcut in COSMIC Settings) **replaces** the system-wide file rather than merging with
it. To cover that case, the daemon adds the pivot bindings to your personal file at startup if
they're missing, after making a backup (`patchUserShortcuts`, on by default).

| Option | Default | |
|---|---|---|
| `programs.pivot.autostart` | `true` | Start the daemon with the session (otherwise it starts on the first Alt+Tab) |
| `programs.pivot.bindAltTab` | `true` | Ship the system-wide Alt/Super+Tab bindings |
| `programs.pivot.patchUserShortcuts` | `= bindAltTab` | Add the bindings to your personal shortcut file if you have one |

**With [cosmic-manager](https://github.com/HeitorAugustoLN/cosmic-manager)** (home-manager), set
`programs.pivot.patchUserShortcuts = false` and declare the bindings alongside your others:

```nix
wayland.desktopManager.cosmic.shortcuts = let
  spawn = cmd: cosmicLib.cosmic.mkRON "enum" { variant = "Spawn"; value = [ cmd ]; };
in [
  { key = "Alt+Tab";         action = spawn "pivot next"; }
  { key = "Alt+Shift+Tab";   action = spawn "pivot prev"; }
  { key = "Super+Tab";       action = spawn "pivot next"; }
  { key = "Super+Shift+Tab"; action = spawn "pivot prev"; }
];
```

**Uninstalling:** if the daemon ever patched your personal file, run `pivot remove-shortcuts`
before removing pivot. Otherwise Alt+Tab keeps calling a program that's gone.

To try it without installing: `nix run github:Sigma-studios/pivot -- daemon`.

### Other distributions

```sh
./dist/install.sh
```

This does the following:

1. Builds the binary and installs it to `~/.local/bin/pivot`.
2. Adds the autostart entry `~/.config/autostart/pivot.desktop`.
3. Writes a default `~/.config/pivot/config.toml`.
4. Binds Alt+Tab, Alt+Shift+Tab, Super+Tab and Super+Shift+Tab via `pivot setup-shortcuts`.
5. Starts the daemon.

`./dist/uninstall.sh` removes everything except your config.

### Binding the keys by hand

Custom shortcuts override COSMIC's built-in `WindowSwitcher` bindings for the same keys. Add this
to `~/.config/cosmic/com.system76.CosmicSettings.Shortcuts/v1/custom` (RON):

```ron
{
    (modifiers: [Alt], key: "Tab"): Spawn("pivot next"),
    (modifiers: [Alt, Shift], key: "Tab"): Spawn("pivot prev"),
}
```

To get COSMIC's own switcher back, remove those lines (or run `pivot remove-shortcuts`).

### niri

pivot picks niri automatically when the COSMIC protocols are missing and `$NIRI_SOCKET` is set.
The window list and previews use the same ext protocols as on COSMIC; focus order, switching and
closing go through niri's IPC socket. Add the bindings to your niri config (`~/.config/niri/config.kdl`):

```kdl
spawn-at-startup "pivot" "daemon"

binds {
    Alt+Tab       { spawn "pivot" "next"; }
    Alt+Shift+Tab { spawn "pivot" "prev"; }
}
```

These take precedence over niri's own recent-windows switcher, which keeps its other bindings
(Mod+Tab, and Alt/Mod+\` for the focused app's windows) unless you bind those too or turn it off
with `recent-windows { off; }`. `Mod+Tab` and `Mod+Shift+Tab` can run pivot the same way. As on COSMIC, the
switcher takes the keyboard while open, so releasing Alt switches and the other keys work as
listed above. `setup-shortcuts` and the NixOS module's shortcut options are COSMIC-only.

## Commands

`pivot daemon [--ensure-shortcuts] | next | prev | show | toggle | hide | quit | setup-shortcuts [CMD] | remove-shortcuts [CMD]`

`next` and `prev` start the daemon if it isn't running. `show` and `toggle` open a "sticky"
switcher that doesn't close when you release Alt, which suits mouse or gesture bindings.

## Configuration

See [`dist/config.toml`](dist/config.toml). The file is re-read every time the switcher opens.
Colors follow COSMIC's dark/light mode and accent color unless you override them (dark elsewhere).

The default look is no panel, a dimmed desktop and a glowing selection. The look is fully
configurable: panel opacity, outline, per-window cards, five selection styles, and contrast aids
for light backgrounds (title halo, thumbnail shadows, title pills, and a feathered scrim behind
the grid). Preset comparisons:

- [`docs/styles.png`](docs/styles.png): eight looks
- [`docs/light-backgrounds.png`](docs/light-backgrounds.png): the default against contrast aids,
  over a dark and a white desktop

There is no blur behind the switcher: pivot can't see what's underneath it, so transparency
shows the desktop unblurred.

## Debugging

```sh
pivot quit; RUST_LOG=pivot=debug pivot daemon
```

The log shows which DRM render node the preview buffers are allocated on. It also warns if
dmabuf capture falls back to shared memory.

## Layout of the code

| File | Purpose |
|------|---------|
| `src/app.rs` | Wayland state, toplevel/MRU tracking, overlay lifecycle, input, capture scheduling |
| `src/capture.rs` | Per-window capture session, buffer slots and the frame pipeline |
| `src/buffers.rs` | GBM dmabuf allocation, render-node lookup, memfd/shm |
| `src/layout.rs` | Grid layout (uniform height, aspect-correct widths, balanced rows) |
| `src/render.rs` | Switcher chrome drawing (tiny-skia + cosmic-text) |
| `src/icons.rs` | app_id → .desktop → icon theme → pixmap |
| `src/niri.rs` | niri backend: focus order, activation and closing over niri's IPC socket |
| `src/ipc.rs` | Control socket (`$XDG_RUNTIME_DIR/pivot-$WAYLAND_DISPLAY.sock`) |
| `src/shortcuts.rs` | `setup-shortcuts`: merges bindings into COSMIC's RON shortcut file |
| `src/caption.rs` | Caption lines from a window's title, app name and found file (fork) |
| `src/procfind.rs` | Looks up the file of an image or video title in /proc and recent-file lists (fork) |
| `src/docs_images.rs` | Generates the fork's README pictures from demo data (test, ignored) |
| `nix/` | Nix package and NixOS module |

## License

MIT
