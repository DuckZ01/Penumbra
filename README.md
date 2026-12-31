# Penumbra

A native Wayland Dynamic Island built for Apple Silicon MacBooks running Linux (Aurora Silicon / Asahi Linux).

Penumbra hugs the physical MacBook notch cutout (and falls back cleanly to a top-center pill on non-notched displays), expanding smoothly on hover or drag-over into a modular hub of everyday utilities.

## Features

- **Hardware-Aware Notch Geometry**: Auto-detects Apple Silicon MacBook models (13"/15" Air, 14"/16" Pro) from `/sys/firmware/devicetree/base/model` and monitor scale factor, with manual width/height overrides in Settings. Completely transparent when idle so it disappears into the physical cutout.
- **Live Activities**: Widens smoothly around the notch when media is playing (album art + 60fps PipeWire audio bars), a timer is running (clock icon + live countdown), or when volume/brightness changes (smooth 60fps progress bar + percentage). Automatically stays tucked away when a window is fullscreen.
- **Media Player**: MPRIS over D-Bus (works with Spotify, Zen, Chromium, mpv, VLC, etc.) with album art (local `file://` and remote `https://`), transport controls, and an interactive scrub bar.
- **Drag-and-Drop File Shelf**: Drag local files, browser images, or text straight up to the notch to auto-open the shelf and park them. Local files are stored as zero-copy references; web drops fall back to temporary files cleaned up automatically. Drag parked items right back out into any Wayland app.
- **Timer**: Quick presets (`1m`, `5m`, `10m`, `25m`), `+/-1m` nudges, Live Activity countdown, and desktop notifications on completion.
- **Camera Preview**: Mirrored live webcam preview via V4L2/GStreamer (`apple-isp` auto-detected), active *only* while the Camera tab is open so the camera shuts off the instant you switch tabs or close the island.
- **Notes Scratchpad**: Minimal auto-saved scratchpad (`~/.config/penumbra/notes.txt`) with on-demand keyboard focus, Copy, and Clear.
- **Clipboard History**: Event-driven Wayland clipboard history via `wl-paste --watch` (0% idle CPU) with one-click re-copy.
- **Smart Priority & Settings**: Configurable default open view (all 6 modules), live accent color swatches (updates UI + music waves with zero gradients), context-aware overrides (drag -> Shelf, running timer -> Timer, parked files -> Shelf), per-slider reset buttons, Quit & Reset Settings actions, and live persistence to `~/.config/penumbra/config.toml`.

## Compositor Compatibility

Penumbra uses `zwlr_layer_shell_v1` via `gtk4-layer-shell`.

- **Supported**: `niri`, `hyprland`, `sway`, `river`, `labwc`, `cosmic`, and KDE Plasma (`kwin_wayland`)
- **Not supported**: GNOME (`mutter` does not implement `wlr-layer-shell`)

## Dependencies

Runtime & build dependencies on Arch Linux / Aurora Silicon:

```bash
sudo pacman -S gtk4 libadwaita gtk4-layer-shell pipewire wireplumber gstreamer gst-plugins-base gst-plugins-good wl-clipboard
```

## Build & Install

```bash
cargo build --release
install -Dm755 target/release/penumbra ~/.local/bin/penumbra
```

## Configuration

Settings are managed in-app via the Settings gear button and persisted to:

- `~/.config/penumbra/config.toml` — all UI, behavior, and notch override settings
- `~/.config/penumbra/notes.txt` — scratchpad contents

## License

MIT
