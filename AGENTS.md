# AGENTS.md — Penumbra Engineering Reference

Guidance for AI coding agents working on **Penumbra**, a native Wayland Dynamic Island built in Rust with GTK4, `libadwaita`, and `gtk4-layer-shell`, designed primarily for Apple Silicon MacBooks running Linux (`aarch64`, Aurora Silicon / Asahi Linux, `niri`).

## Product & Feature Specification

Penumbra sits flush with the physical MacBook notch cutout (and degrades cleanly to a top-center floating pill on non-notched displays). It operates as a 3-state machine:

1. **Idle (`IslandState::Idle`)**:
   - Sized to the physical display cutout read directly from the Linux Device Tree: prefers the 8-cell `/sys/firmware/devicetree/base/soc/dcp@*/apple,panel-cutout` (`<panel_w panel_h cutout_x cutout_y cutout_w cutout_h top_r bottom_r>`), which unambiguously distinguishes top-edge notches (`cutout_y == 0`, `.flush-notch`) from floating OLED Dynamic Island pills (`cutout_y > 0`, `.floating-island` anchored at `top_offset = cutout_y / scale` with rounded capsule corners and `26px` expanded corners all around). Falls back to `apple,notch-height` + `chosen/asahi,show-notch` + `chosen/framebuffer@*/height`, then model-name defaults.
   - `background-color: rgba(0, 0, 0, 0.01)` once tucked away so even slight pixel differences across MacBook models are invisible while still being hit-tested by Wayland.
   - Wayland `input_region` is locked tightly to the notch box so nearby window titlebars remain clickable.
2. **Live Activities (`IslandState::Ambient`)**:
   - Automatically widens symmetrically left and right of the physical notch with dynamic width per activity (`+104px` media, `+128px` timer/stopwatch, `+192px` hardware HUD) and smoothly re-morphs width whenever one Live Activity hands off to another (tracked via `SharedState::target_width`).
   - Uses `10px` side padding in `.penumbra-pill.ambient .ambient-row` so icons are equidistant from left, top, and bottom edges.
   - Automatically suppresses media/timer Live Activities (staying in `Idle` + pausing `pw-cat`) when `FullscreenWatcher` detects a fullscreen window (`niri` event-stream, `hyprland`, or `sway`), while keeping the Hardware HUD active in fullscreen.
   - Priority order:
     - **Hardware HUD** (highest priority for 1.6s on change): Volume / Mute (event-driven via `pactl subscribe` + `wpctl`) or Display Brightness (zero-fork sysfs reader on `/sys/class/backlight/*`). Left ear shows a `160ms` `Crossfade` `GtkStack` icon + `Volume`/`Muted`/`Brightness` label; right ear shows a smooth 60fps interpolated bar + `%` readout. Colors: volume `#9b7bff`, muted `#ff6b6b`, brightness `#ffd166`.
     - **Media Playback**: Left ear shows a rounded `22x22` album art thumbnail (or symbolic music icon fallback); right ear shows 5 live frequency bars dynamically tinted to the current track's dominant album art color (falling back to `#f2f2f6`).
     - **Running Timer / Stopwatch**: Left ear shows an amber clock icon (`preferences-system-time-symbolic`, `#ffb86c`) when media isn't playing; right ear shows the live `MM:SS` countdown or elapsed time.
3. **Expanded (`IslandState::Expanded`)**:
   - Fixed opinionated expanded geometry of **`520x300`** logical px (`EXPANDED_WIDTH x EXPANDED_HEIGHT` in `src/config.rs`) so every module's proportions and typography are pixel-tuned to one canvas.
   - Opens on hover (`110ms` debounce) or drag-over with a `220ms` `EaseOutCubic` reveal.
   - Top strip flanks the physical notch: active module title on the **left** of the notch (`TitleHeader`, a clipped `gtk4::Fixed` with `210ms` `EaseOutCubic` directional vertical roll + staggered fade when switching views or toggling `Timer` <-> `Stopwatch`, snapping immediately on open from Idle/Ambient); three unified circular `24x24` icon buttons on the **right** of the notch: **Pin (`view-pin-symbolic`)**, **Settings (`emblem-system-symbolic`)**, and **Apps Grid (`view-grid-symbolic`)** (frosted machined glass active/checked highlights).
   - Pinning locks the island open (ignores hover-leave and drag-out collapse) until unpinned.
   - Adds an invisible `14px` forgiving hover deadzone around left/right/bottom while open, plus a configurable close cooldown (`hover_close_delay_ms`, default `260ms`).

### Modules

- **Media (`src/modules/media.rs`, `src/modules/audio.rs`)**:
  - Background `zbus` blocking D-Bus worker monitoring `org.mpris.MediaPlayer2.*` (prefers `Playing` over `Paused`), with multi-player cycle button when >1 player is active.
  - Sits directly on the `#000000` island canvas (no nested `#0d0d0d` card box): large square rounded album art (`~208x208`) on the left with a seamless elliptical ambient glow pulled from the album cover (falling back to average cover tone for desaturated art), and Title/Artist + top-right player-switch (`object-flip-horizontal-symbolic`) & lyrics toggles -> centered circular transport buttons -> `4px` hover-reveal scrub bar (transparent highlight when idle/disabled) + slimmer/quieter `3px` 2%-step system volume slider (`.media-vol`) & mute button (`wpctl`, synced via off-thread cached volume) on the right.
  - **Hi-res Album Art Upgrade**: auto-upgrades known small CDN URLs (Spotify, Apple Music/iTunes, YouTube Music/Google), and when MPRIS supplies a low-res thumbnail (`<320px`, e.g., Chromium's `150x150` PNG), fetches crisp `500-1000px` studio artwork in the background via Deezer structured search (`artist:"..." track:"..."`) with iTunes Search fallback (penalizing instrumental/acapella/karaoke/live/remix mismatches).
  - Two-finger horizontal trackpad swipe (`EventControllerScroll`, `450ms` cooldown) skips Next / Previous track.
  - **Synced Lyrics (`lrclib.net`)**: top-right mic toggle (`audio-input-microphone-symbolic`, disabled when nothing is playing or no lyrics exist) flips the right column to a continuous scrolling `ScrolledWindow` reel with `#000000` top/bottom fade masks, `340ms` `EaseOutCubic` scroll animation, bold `Lyrics` header, and **click-to-seek** (`SetPosition`) on any synced line.
  - **Audio Visualizer (`src/modules/audio.rs`)**: `stdbuf -o0 pw-cat -r --raw --format=f32 --rate=48000 --channels=1 --latency=10ms -P '{ stream.capture.sink=true }' -` (`512` samples = ~94Hz unbuffered stream, bypassing glibc's 8KB stdout block buffer) + 5-band Goertzel analysis + vsync-locked `add_tick_callback` display interpolation. Strictly gated to `Playing && !fullscreen`, and dynamically tinted from the active album cover.
- **File Shelf (`src/modules/shelf.rs`)**:
  - Whole-canvas `DropTarget` auto-opens the island straight to Shelf on drag-over; outbound `DragSource` collapses on `drag_end`/`drag_cancel` (unless pinned).
  - Minimal top bar with live parked item count (`0 parked` / `N parked`) + **Add** (shown once `>= 1` file is parked) + **Paste** from clipboard + **Zip All** (shown when `> 1` file is parked, archives all items via `bsdtar`) + **Clear**.
  - Clicking the empty drop zone (`Drop files or click to browse`) or **Add** invokes `org.freedesktop.portal.FileChooser.OpenFile` directly over `zbus` on a background thread (with `zenity` fallback), retracting the island while browsing (unless pinned) and re-expanding straight back to Shelf once files are picked.
  - Local files stored as zero-copy refs with thumbnails; web drops saved to `/tmp/penumbra-shelf/` and auto-cleaned. Local files are deduplicated by canonical path (`same_file_path`, catching symlinks too); re-adding an already-parked file highlights its existing card and flashes `"Already parked"`.
  - Automatically prunes parked items whose underlying file/directory was deleted from disk (`prune_missing()` on a 1s tick with zero syscalls when empty, plus before actions and drag-out).
  - Clicking a parked card toggles an inline quick-action bar (`Copy Path`, `Zip` via `bsdtar`, and `PNG`/`JPG`/`WebP` image conversion via `ffmpeg`).
- **Timer & Stopwatch (`src/modules/timer.rs`)**:
  - Compact centered pill switcher (`Timer | Stopwatch`) with calm elevated graphite active state; toggling rolls the top-left header title between `Timer` and `Stopwatch`.
  - **Timer Setup (`DrumWheel`)**: two symmetric linear non-wrapping **60fps Cairo cylindrical freespin drum wheels** (`MIN` `00..=60`, `SEC` `00..=59`) centered around `:` inside a `40px` horizontal glass selection band. Supports trackpad smooth scrolling & click-drag inertia with soft rubber-band end stops, smooth glide-into-place settling via vsync `add_tick_callback` (0% idle CPU when settled), and tap-to-glide on visible neighbor rows (`±1`, `±2`).
  - **Active Countdown View**: crossfades smoothly from the drum wheels when running/paused/finished into a focused tabular sans readout (`MM:SS` with dimmed colon), status/total caption, `4px` warm amber (`#ffb86c`) progress bar, and `Pause`/`Resume` (amber glass pill while running), `+1m` (capped at `60:00`), and `Reset`. Plays a synthesized two-note PipeWire chime + `notify-send` alert on completion.
  - **Stopwatch**: tabular sans `MM:SS.t` readout with dimmed colon & smaller dimmed tenths, frosted glass `Start`/amber `Pause`, `Split` + lap strip, `Reset`, and Live Activity readout while running.
- **Camera Preview (`src/modules/camera.rs`)**:
  - Auto-detects `/dev/video*` (`apple-isp`), streams mirrored `320x240` RGBA via `gst-launch-1.0` into a recessed `.camera-frame` `ContentFit::Cover` viewport (no redundant software live dot since the MacBook notch has a hardware camera LED), with a custom 60fps Cairo arc loading spinner above `"Starting camera…"` while warming up (0% CPU when hidden). Strictly privacy-gated to `Expanded && active_module == Camera`.
- **Notes (`src/modules/notes.rs`)**:
  - Scrollable `gtk4::TextView` with 350ms debounced auto-save to `~/.config/penumbra/notes.txt`, live word/character counter (`Empty` / `N words · M chars`), Copy/Clear (auto-disabled/dimmed when empty, no placeholder text), and `KeyboardMode::OnDemand` only while active.
- **Clipboard History (`src/modules/clipboard.rs`)**:
  - Event-driven `wl-paste --type text --watch` (0% idle CPU), 12 unique entries, live item count + Clear, floating hairline rows directly on `#000000` with hover copy icon (`edit-copy-symbolic`) and one-click `wl-copy`.
- **Checklist (`src/modules/checklist.rs`)**:
  - Persistent daily task list (`~/.config/penumbra/checklist.toml`) with quick-add input (`KeyboardMode::OnDemand`), floating hairline rows directly on `#000000`, circular `#32d76b` checkboxes, strikethrough done state, per-row delete, and `Clear Done`.
- **Color Picker (`src/modules/colorpicker.rs`)**:
  - Compositor-agnostic Wayland screen eyedropper (`niri msg pick-color` -> `hyprpicker -n` -> XDG Desktop Portal `org.freedesktop.portal.Screenshot.PickColor` via `zbus`): clicking the frosted glass **Pick** button retracts the island immediately, samples the pixel on a background thread, auto-copies HEX (`wl-copy`), and auto-expands straight back onto Color Picker (staying open until hovered and exited).
  - Sits directly on `#000000` with a Media-style elliptical radial ambient glow (`ellipse 46% 50% at 44% 50%`) radiating from the `184x184` rounded swatch across the right column, tabular HEX title + WCAG black & white contrast ratios (`x.x:1 black · x.x:1 white`), live value copy chips (`HEX` / `RGB` / `HSL`) with green `COPIED` flash feedback, and a persisted 8-color recent palette (`~/.config/penumbra/colors.toml`).
- **Apps Menu & Settings (`src/island/shell.rs`)**:
  - **Apps Menu**: 4×2 Control-Center squircle icon grid (`16px` radius machined dark glass tiles) with subtle per-module tinted `38x38` icon badges.
  - **Settings**: lives inside its own internal `ScrolledWindow` + top/bottom fade overlays (`scroll-fade-top` / `scroll-fade-bottom`) so crossfades to/from Settings match every other tab cleanly. Persists live to `~/.config/penumbra/config.toml` across 3 hairline cards (**Default view** matching Apps grid names `Checklist`/`Clipboard`, **Behavior** toggles `Auto-open active timer / parked shelf` / `Live Activities (media / timer / stopwatch)` / `Hardware HUD` / `Hide when idle`, **Timing & Custom Notch Override**) + Quit / Reset Settings footer. No accent color picker or expanded size sliders (curated fixed palette + fixed `520x300` expanded geometry).

## UI & Visual Design Rules

- **Pitch-black borderless OLED outer shell**: `#000000` outer `.penumbra-pill` with **zero outer border (`border: none`)** fading directly into its layered drop shadow (`0 14px 36px rgba(0, 0, 0, 0.76), 0 4px 12px rgba(0, 0, 0, 0.52)`), flat top corners when flush with the notch, `26px` rounded bottom corners when expanded.
- **Curated fixed palette (no user-selectable accent)**:
  - Primary ink: soft alabaster `@penumbra_ink` (`#f2f2f6`) / `@penumbra_ink_dark` (`#0a0a0d`)
  - Semantic accents only where meaningful: Apple-dark-mode green `@penumbra_green` (`#32d76b`) on active switches & completed checklist checks, warm amber `@penumbra_amber` (`#ffb86c`) on Timer progress/running state/ear, Hardware HUD colors (volume `#9b7bff`, muted `#ff6b6b`, brightness `#ffd166`), album-art reactive ambient glow & wave tint on Media, picked-color ambient glow on Color Picker, and muted pastel icon badges on the 4×2 Apps grid.
- **Machined inner surfaces**: avoid redundant `#0d0d0d` card-in-card wrappers on hero views (Media, Color Picker) and lists (Clipboard, Checklist). Use translucent dark glass (`rgba(255,255,255,0.036..0.065)`) with crisp `1px solid rgba(255,255,255,0.07..0.085)` hairlines and subtle top inner highlights (`inset 0 1px 0 rgba(255,255,255,0.05)`) on inner cards, inputs, and buttons.
- **Calm controls & active states**: active segmented tabs, checked Pin button, Stopwatch `Start`, and Color Picker `Pick` use elevated frosted graphite (`rgba(255,255,255,0.15..0.22)` with hairline border + top inner highlight) instead of blinding flat `#ffffff`.
- **Tabular numerals (`tnum`)** via Pango `AttrFontFeatures` (and fixed-slot Cairo digits on the Timer drum wheels) on all time/percentage/hex readouts.
- **Native symbolic icons only**: no unicode symbols or emojis for UI icons.
- **Custom minimalist controls**: `32x18` switches (`rgba(255,255,255,0.13)` off, `@penumbra_green` on with white thumb), `4px` Settings sliders with `draw_value = false` + inline values + per-slider reset buttons.

## Architecture Overview

```text
src/
├── main.rs            # Defaults GSK_RENDERER=gl if unset, loads base CSS, icon fallback check, launches AdwApplication
├── config.rs          # ~/.config/penumbra/config.toml (serde/toml), EXPANDED_WIDTH/HEIGHT (520x300), ModuleId enum
├── hardware.rs        # Device Tree (`apple,panel-cutout`, `apple,notch-height`, `asahi,show-notch`) cutout detection + event-driven niri/hyprland/sway FullscreenWatcher
├── ipc.rs             # Lightweight Unix socket IPC (`$XDG_RUNTIME_DIR/penumbra.sock`) & `penumbra ctl` CLI
├── process.rs         # `die_with_parent` (`PR_SET_PDEATHSIG`) helper so long-lived child watchers never orphan
├── island/
│   ├── state.rs       # IslandState + SmartContext priority & resting state resolution
│   └── shell.rs       # Layer-shell window, input masking, TimedAnimation reveal, Pin, 4×2 Apps Grid & Settings
├── modules/
│   ├── audio.rs       # Unbuffered 48kHz PipeWire monitor (`stdbuf -o0 pw-cat`) + vsync Goertzel visualizer
│   ├── camera.rs      # V4L2/GStreamer mirrored preview (`apple-isp`) + error fallback
│   ├── checklist.rs   # Persistent task list (`~/.config/penumbra/checklist.toml`)
│   ├── clipboard.rs   # `wl-paste --watch` history + hover copy rows + `wl-copy`
│   ├── colorpicker.rs # Compositor-agnostic eyedropper + radial swatch glow + live HEX/RGB/HSL chips + recent palette
│   ├── hud.rs         # Event-driven Volume (`pactl subscribe` + `wpctl`) + sysfs Brightness HUD
│   ├── media.rs       # MPRIS D-Bus worker (`zbus`), hi-res Deezer/iTunes art upgrade, album glow, volume bar, trackpad swipe, Lyrics
│   ├── notes.rs       # Debounced auto-saved scratchpad (`~/.config/penumbra/notes.txt`) + live word/char count
│   ├── shelf.rs       # Wayland DND in/out + Paste from clipboard + inline Copy Path / Zip / Image Convert actions
│   └── timer.rs       # 60fps Cairo freespin drum wheels (00..=60 / 00..=59), active countdown + PipeWire chime, Stopwatch with Splits
└── style.css          # Curated OLED pitch-black pill styling with machined hairline inner surfaces
```

## Critical Invariants & GTK4 / Wayland Gotchas

1. **Never pause/play `AdwAnimation` while holding `shared.borrow_mut()`**: swap the animation out, drop the `RefMut`, *then* call `old.pause()` / `anim.play()`.
2. **Zero-reflow reveal & smooth Settings crossfade**:
   - `expanded_clip` stays `visible(true)` at `0x0` + `opacity(0.0)` when closed and ALWAYS uses `PolicyType::External` (never swaps scrollbar policies).
   - `expanded_box` stays locked to exact `(EXPANDED_WIDTH, EXPANDED_HEIGHT - notch_height)` for every module (Settings scrolls inside its own inner `ScrolledWindow`).
   - Use `adw::TimedAnimation` (`220ms`, `EaseOutCubic`) and only apply `.idle` in `connect_done`.
3. **Wayland input region (`surface.set_input_region`)**:
   - Transparent layer-shell canvas is fixed at `640x380` (`MAX_CANVAS_WIDTH x MAX_CANVAS_HEIGHT`) for generous drop shadow headroom.
   - Update `set_input_region` *immediately* on state transitions (`Idle`/`Ambient` -> tight pill bounds; `Expanded` -> pill + `14px` deadzone on left/right/bottom).
4. **GTK4 renderer on Apple Silicon**: default `GSK_RENDERER=gl` in `main.rs` when unset.
5. **No `gtk4::DropDown` or `gtk4::FileDialog` inside the island**:
   - `xdg_popup` surfaces (`DropDown`) trigger `motion.connect_leave` and close the island.
   - `gtk4::FileDialog` parented to a `gtk4-layer-shell` window crashes inside GTK4's Wayland backend when attempting to export an `xdg_toplevel` parent handle on a `zwlr_layer_surface_v1`. Always invoke `org.freedesktop.portal.FileChooser.OpenFile` directly via `zbus` with `parent_window = ""` on a background thread (with `zenity` fallback).
6. **Event-driven background workers (0% idle CPU) & no orphaned children**:
   - `FullscreenWatcher` uses `niri msg -j event-stream` (not polling `niri msg`).
   - `HudViews` uses `pactl subscribe` for volume and a cached-max sysfs reader for brightness.
   - `MediaViews` uses off-thread cached volume from `HudViews` (zero UI blocking).
   - `AudioVisualizer` uses `stdbuf -o0 pw-cat` (preventing glibc 8KB pipe buffering stalls) and only runs when `Playing && !fullscreen`.
   - `DrumWheel` tick callback does zero redraws once settled (`!dragging && !scrolling && vel == 0 && snap_target.is_none()`).
   - Every long-lived child process (`wl-paste --watch`, `pactl subscribe`, `niri msg -j event-stream`, `swaymsg -m -t subscribe`, `stdbuf -o0 pw-cat`, `gst-launch-1.0`) MUST be configured with `crate::process::die_with_parent` (`PR_SET_PDEATHSIG(SIGTERM)` + `getppid()` race check) from a long-lived worker thread, and call `child.kill()` before `child.wait()` on pipe break so children never orphan on exit, crash, or restart.
7. **GTK4 CSS quirks**:
   - `.penumbra-pill.idle` MUST keep `background-color: rgba(0, 0, 0, 0.01)` when `border: none` so Wayland hover hit-testing works.
   - No `transition: border-color` on `.penumbra-pill` (prevents white border flash on open).
   - `window.penumbra-window *:drop(active) { outline: none; box-shadow: none; }` suppresses the giant cyan DND outline.
   - `margin: 0px; padding: 0px;` on `scale slider` prevents negative gizmo min-size warnings.
   - `gtk4::ToggleButton` CSS node is `button`, not `togglebutton`.
   - Keep radial ambient glows bounded inside their container (`closest-side` or matched ellipse radii) so glows fade to `0.0` before touching any box edge.

## Visual & Automated Testing

Penumbra exposes a lightweight Unix domain socket IPC at `$XDG_RUNTIME_DIR/penumbra.sock` (cleaned up on exit) driven via `penumbra ctl <cmd>`. The CLI client talks directly to the socket without initializing GTK4/Wayland, so it never steals focus or spawns a second window.

### `penumbra ctl` Commands

- `penumbra ctl open` / `close` / `toggle` — transition between `Expanded` and resting (`Idle`/`Ambient`).
- `penumbra ctl pin` / `unpin` — toggle pinned state (keeps the island open for screenshots without mouse hover).
- `penumbra ctl tab <name>` — open and switch directly to a module/view: `media`, `shelf`, `timer`, `stopwatch`, `camera`, `notes`, `clipboard`, `checklist`, `colorpicker`, `menu`, `settings`.
- `penumbra ctl hud <volume|muted|brightness> <0-100>` — trigger the Ambient hardware HUD for 1.6s (closes/morphs into `Ambient` when not expanded).
- `penumbra ctl state` — print current state as JSON (`state`, `active_module`, `pinned`, `target_width`, `target_height`, `current_width`, `current_height`, `notch_width`, `notch_height`, `notch_top_offset`, `flush_with_notch`).

### `grim` Screenshot Workflow

Use `grim` for silent Wayland screenshots that do not touch the clipboard or hijack the cursor:

```fish
# 1. Pin open and switch to the view under test
penumbra ctl pin; and penumbra ctl tab settings

# 2. Wait ~350ms for the 220ms EaseOutCubic reveal + 140ms crossfade to settle
sleep 0.35

# 3. Capture full screen (or crop top-center around the notch, e.g. `-g "450,0 700x380"` at 1600x1040 logical)
grim -g "450,0 700x380" /tmp/penumbra-test.png

# 4. Always unpin, close, and delete temporary PNGs when done
penumbra ctl unpin; and penumbra ctl close; and rm -f /tmp/penumbra-test.png
```

## Dev & Install Commands

```fish
# Fast dev build & run
cd ~/Projects/penumbra; and cargo run

# Release build & local install
cd ~/Projects/penumbra; and cargo build --release; and install -Dm755 target/release/penumbra ~/.local/bin/penumbra
```
