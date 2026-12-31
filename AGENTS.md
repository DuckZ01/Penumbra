# AGENTS.md — Penumbra Engineering Reference

Guidance for AI coding agents working on **Penumbra**, a native Wayland Dynamic Island built in Rust with GTK4, `libadwaita`, and `gtk4-layer-shell`, designed primarily for Apple Silicon MacBooks running Linux (`aarch64`, Aurora Silicon / Asahi Linux, `niri`).

## Product & Feature Specification

Penumbra sits flush with the physical MacBook notch cutout (and degrades cleanly to a top-center floating pill on non-notched displays). It operates as a 3-state machine:

1. **Idle (`IslandState::Idle`)**:
   - Sized to the detected physical notch (e.g., `200x36` logical px at 1.6x scale on a 13" M4 MacBook Air).
   - `background-color: rgba(0, 0, 0, 0.01)` once tucked away so even slight pixel differences across MacBook models are invisible while still being hit-tested by Wayland.
   - Wayland `input_region` is locked tightly to the notch box so nearby window titlebars remain clickable.
2. **Live Activities (`IslandState::Ambient`)**:
   - Automatically widens symmetrically left and right of the physical notch with dynamic width per activity (`+104px` media, `+128px` timer, `+164px` hardware HUD) when background activity is happening, and automatically suppresses itself (staying in `Idle` + pausing `pw-cat`) when `FullscreenWatcher` detects a fullscreen window on `niri` (`window_size` fills the monitor's logical dimensions):
     - **Hardware HUD** (highest priority for 1.6s on change): Volume / Mute (`wpctl`) or Display Brightness (`/sys/class/backlight/*`). Left side uses a `160ms` `Crossfade` `GtkStack` for smooth icon transitions (`muted`/`low`/`med`/`high`/`brightness`); right side shows a smooth 60fps interpolated bar + `%` readout. Colors: volume `#9b7bff`, muted `#ff6b6b`, brightness `#ffd166`.
     - **Media Playback**: Left side shows a rounded `22x22` album art thumbnail (or accent-colored symbolic music icon fallback); right side shows 5 live 60fps PipeWire frequency bars (`256` samples, `15ms` latency) tinted with the user's `accent_color`.
     - **Running Timer**: Left side shows an amber clock icon (`preferences-system-time-symbolic`, `#ffb86c`) when media isn't playing; right side shows the live `MM:SS` countdown.
3. **Expanded (`IslandState::Expanded`)**:
   - Opens on hover (`110ms` debounce) or drag-over with a `220ms` `EaseOutCubic` reveal.
   - Top strip flanks the physical notch: active module title on the **left** of the notch, lower-profile circular **Settings (`⚙`)** button + **Menu** button on the **right** of the notch.
   - Adds an invisible `14px` forgiving hover deadzone around left/right/bottom while open, plus a configurable close cooldown (`hover_close_delay_ms`, default `260ms`).

### Modules

- **Media (`src/modules/media.rs`, `src/modules/audio.rs`)**:
  - Background `zbus` blocking D-Bus worker monitoring `org.mpris.MediaPlayer2.*` (prefers `Playing` over `Paused`).
  - Loads album art from `file://` or remote `http(s)://` via `ureq` (cached per URL).
  - Side-by-side `#0d0d0d` Now Playing card: full-height square album art on the left (dynamically sized via `update_for_content_height`) and Title/Artist -> centered circular transport buttons (dimmed when idle) -> `3px` hover-reveal scrub bar + system volume bar & mute button (`wpctl`) on the right (with dynamic vertical spacing so it fits cleanly from `180..300px`).
  - Live PipeWire output monitor capture (`pw-cat -r --raw --format=f32 --rate=16000 --channels=1 --latency=15ms -P '{ stream.capture.sink=true }' -`) with 5-band Goertzel analysis + adaptive auto-gain. Only runs while `Playing` and not fullscreen (killed immediately on pause -> 0% idle CPU).
- **File Shelf (`src/modules/shelf.rs`)**:
  - Whole-canvas `DropTarget` auto-opens the island straight to Shelf when dragging files, web images, or text toward the notch.
  - Local files (`gdk::FileList`) are stored as zero-copy path references with real thumbnails for images; dragged browser textures and text snippets fall back to `/tmp/penumbra-shelf/` (auto-deleted on remove/clear).
  - Populated items sit inside a full-height `#0d0d0d` tray (`.shelf-tray`) with cards stretching vertically to fill the tray; each card has a `DragSource` advertising `gdk::FileList` and `connect_drag_end` / `connect_drag_cancel` collapses the island cleanly after dropping.
- **Timer (`src/modules/timer.rs`)**:
  - Starts and resets at **`00:00`** (`Start` button uses crisp `#1a1a1a` disabled styling until time > 0).
  - Full-width responsive 3-row layout: `#111111` hero readout card (`-10m`, `-1m` | `38px` monospace readout | `+1m`, `+10m` + `3px` accent countdown progress bar), homogeneous 5-preset row (`1m`, `5m`, `10m`, `15m`, `25m`), and full-width Start/Reset bar (all rows share vertical growth cleanly). Sends `notify-send` on completion.
- **Camera Preview (`src/modules/camera.rs`)**:
  - Auto-detects `/dev/video*` via `/sys/class/video4linux/*/name`, preferring `apple-isp` and skipping V4L2 codecs/scalers/Desk View.
  - Streams mirrored `320x240` (4:3) RGBA frames via `gst-launch-1.0` into a responsive `ContentFit::Cover` rounded viewport (`hexpand`/`vexpand`) with a subtle glowing green live dot in the top-right corner.
  - Strictly privacy-gated: pipeline only runs when `Expanded && active_module == Camera` and is killed immediately on tab switch or collapse. Shows a clean error view + Retry button if missing or busy.
- **Notes (`src/modules/notes.rs`)**:
  - Scrollable `gtk4::TextView` inside a `#0d0d0d` rounded frame with 350ms debounced auto-save to `~/.config/penumbra/notes.txt`, plus Copy (`wl-copy`) and Clear.
  - Switches layer-shell `KeyboardMode` to `OnDemand` only while Notes is active; resets to `None` everywhere else.
- **Clipboard History (`src/modules/clipboard.rs`)**:
  - Event-driven Wayland watcher using `wl-paste --type text --watch` (0% idle CPU), storing up to 12 unique text entries with one-click re-copy (`wl-copy`) and Clear.
  - Hides the top toolbar when empty and displays a `#0d0d0d` rounded empty-state card with a muted paste icon.
- **Apps Menu & Settings (`src/island/shell.rs`)**:
  - Apps Menu is a symmetric 2×3 grid of borderless `#141414` tiles (`#1f1f1f` hover, `13px` radius) with left-aligned symbolic icons inside subtle badges.
  - Settings is accessed via the top-right gear button, has a non-interactive `24px` bottom fade mask (`scroll-fade-bottom`), and persists every change immediately to `~/.config/penumbra/config.toml` across 4 `#0d0d0d` section cards:
    1. **Appearance & Default View**: 3×2 inline segmented default-view picker + 7 solid `18px` accent color swatches (`White`, `Blue`, `Cyan`, `Green`, `Amber`, `Rose`, `Violet`; default `#f4f4f6`, `3px` offset white ring on selected).
    2. **Behavior Toggles**: `smart_overrides`, `ambient_ears_enabled` (Live Activities), `hud_enabled` (Hardware HUD).
    3. **Island Timing & Size**: compact `4px` sliders with inline monospace values (`draw_value = false`) + per-slider reset buttons (`Close delay`, `Open width`, `Open height`).
    4. **Custom Notch Override**: toggle + `Notch width` / `Notch height` sliders with per-slider resets.
    - Footer row: **Quit** on the left (`app.quit()`), **Reset Settings** on the right (restores full `Config::default()`).

## UI & Visual Design Rules

Keep all future UI/CSS changes aligned with these rules:

- **Pitch-black minimalist OLED aesthetic**: `#000000` outer shell, **no outer border** on `.penumbra-pill` (even when expanded), flat top corners when flush with the notch, `24px` rounded bottom corners, soft drop shadow (`0 12px 30px rgba(0, 0, 0, 0.52)`).
- **Surface elevation hierarchy**: `#000000` shell -> `#0d0d0d` section cards / empty states / dropzones -> `#111111` hero containers -> `#141414` interactive tiles/buttons -> `#1f1f1f` hover.
- **No gradients on UI accents**: Use solid `@penumbra_accent` / `@penumbra_accent_fg` (from the dynamic `CssProvider`) everywhere except non-music Live Activities (timer amber, volume violet, muted red, brightness gold).
- **Native symbolic icons only**: Never use unicode symbols or emojis for UI icons — always use GTK symbolic icons (`*-symbolic`).
- **Custom minimalist controls**: Never fall back to default libadwaita cyan/teal switches or chunky floating-value `GtkScale` widgets. Switches are `34x18` (`#1c1c1c` off, `@penumbra_accent` on, `14px` thumb); Settings sliders are `4px` troughs with `draw_value = false` and inline monospace labels.

## Architecture Overview

```text
src/
├── main.rs            # Defaults GSK_RENDERER=gl if unset, loads base CSS, launches AdwApplication
├── config.rs          # ~/.config/penumbra/config.toml (serde/toml) + ModuleId enum
├── hardware.rs        # Apple Silicon notch detection + niri FullscreenWatcher
├── island/
│   ├── state.rs       # IslandState + SmartContext priority & resting state resolution
│   └── shell.rs       # Layer-shell window, input masking, TimedAnimation reveal, Menu & Settings
├── modules/
│   ├── audio.rs       # PipeWire monitor (`pw-cat`, 15ms/256 samples) + 60fps Goertzel visualizer
│   ├── camera.rs      # V4L2/GStreamer mirrored preview (`apple-isp`) + live dot + error fallback
│   ├── clipboard.rs   # `wl-paste --watch` history + `wl-copy` + styled empty card
│   ├── hud.rs         # Volume (`wpctl`) + Brightness (`/sys/class/backlight/*`) 60fps bar + crossfade icons
│   ├── media.rs       # MPRIS D-Bus worker (`zbus`) + album art (`ureq`/`file://`) + hover scrub bar
│   ├── notes.rs       # Debounced auto-saved scratchpad (`~/.config/penumbra/notes.txt`)
│   ├── shelf.rs       # Wayland DND in/out (`DropTarget` + `DragSource`)
│   └── timer.rs       # Full-width 00:00 countdown timer + Live Activity readout + `notify-send`
└── style.css          # OLED black pill styling using @penumbra_accent / @penumbra_accent_fg
```

## Critical Invariants & GTK4 / Wayland Gotchas

Follow these carefully — each prevents a subtle bug already diagnosed and fixed on `niri` + Apple M4:

1. **Never pause/play `AdwAnimation` while holding `shared.borrow_mut()`**:
   - `anim.pause()` / `anim.skip()` / `anim.play()` can synchronously invoke the `CallbackAnimationTarget` closure, which borrows `shared`. Always swap the animation out of `shared`, drop the `RefMut`, and *then* call `old.pause()` / `anim.play()`.
2. **Zero-reflow reveal animation**:
   - `expanded_clip` (`GtkScrolledWindow` with `PolicyType::External`, `propagate_natural_width/height = false`) stays `visible(true)` at `0x0` + `opacity(0.0)` when closed to avoid a ~50ms first-paint layout hitch.
   - `expanded_box` is locked to its final `(expanded_width, expanded_height - notch_height)` (except on `Settings`, where height is `-1` so it scrolls) and horizontally centered via `hadjustment` (`(target_w - w) / 2.0`) so text never shifts sideways or vertically during open/close.
   - Use `adw::TimedAnimation` (`220ms`, `EaseOutCubic`) and only add `.idle` (1% alpha) in `connect_done` so the closing shrink animation stays visible.
3. **Wayland input region (`surface.set_input_region`)**:
   - The transparent layer-shell window is fixed at `560x340` (`MAX_CANVAS_WIDTH x MAX_CANVAS_HEIGHT`).
   - Update `surface.set_input_region` *immediately* on state transitions (`Idle`/`Ambient` -> tight pill bounds; `Expanded` -> pill + `14px` forgiving deadzone on left/right/bottom). Do **not** spam `set_input_region` every frame, and never defer shrinking it to `connect_done` or an invisible hover trap will linger below the notch.
4. **GTK4 renderer on Apple Silicon (`GSK_RENDERER=gl`)**:
   - Defaulting `GSK_RENDERER=gl` in `main.rs` (when unset) avoids noisy Mesa Intel Vulkan ICD warnings (`anv_physical_device.c`) and `VK_SUBOPTIMAL_KHR` swapchain warnings on `mesa-aurora`. In GTK 4.24+, `ngl` was renamed to `gl`.
5. **No `gtk4::DropDown` inside the island**:
   - `DropDown` spawns a separate Wayland `xdg_popup` surface, which triggers `EventControllerMotion::leave` on `canvas` and closes the island. Use inline toggle buttons / segmented grids instead.
6. **Keyboard focus & privacy gating**:
   - Keep layer-shell `KeyboardMode::None` everywhere except `ModuleId::Notes` (`KeyboardMode::OnDemand`), resetting to `None` on collapse or module switch.
   - Keep `camera_views.set_active(true)` strictly gated to `Expanded && active_module == ModuleId::Camera`.
   - Keep `audio_viz.set_active(true)` strictly gated to MPRIS `Playing` and `!fullscreen`.
7. **Wayland DND & GTK4 CSS quirks**:
   - Outbound `DragSource` drags swallow `motion.connect_leave`; `ShelfViews::set_on_drag_out_done` hooks `connect_drag_end` and `connect_drag_cancel` to collapse cleanly.
   - Suppress GTK4's default `:drop(active)` focus rectangle via `window.penumbra-window *:drop(active) { outline: none; box-shadow: none; }`.
   - Keep `margin: 0px; padding: 0px;` on `scale slider` CSS to prevent `GtkGizmo (slider) reported min height/width -6` warnings with `libadwaita`.
   - Keep `stack.set_vhomogeneous(false)` so Settings' tall content doesn't add black padding to shorter tabs.
   - **Idle hit-testing**: `.penumbra-pill.idle` MUST keep `background-color: rgba(0, 0, 0, 0.01)` (1% alpha) when `border: none` is set — making it fully `transparent` with `border: none` causes GTK4 to emit zero render nodes, breaking Wayland pointer hover hit-testing.
   - **No `border-color` transition on `.penumbra-pill`**: when `.penumbra-pill` has `border: none`, its default `border-color` is `currentColor` (white), so transitioning `border-color` on `.expanded` flashes a bright white outline on open.
   - **`ToggleButton` CSS node**: in GTK4, `gtk4::ToggleButton`'s CSS node is `button` (not `togglebutton`), so style accent swatches with `button.accent-swatch` and use `outline` + `outline-offset` for crisp offset selection rings.

## Dev & Install Commands

```fish
# Fast dev build & run
cd ~/Projects/penumbra; and cargo run

# Release build & local install
cd ~/Projects/penumbra; and cargo build --release; and install -Dm755 target/release/penumbra ~/.local/bin/penumbra
```
