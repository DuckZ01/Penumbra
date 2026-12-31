# Penumbra

A native Wayland Dynamic Island for Apple Silicon MacBooks running Linux.

Penumbra hugs the physical notch cutout (falling back to a top-center pill on non-notched displays), staying invisible when idle and expanding smoothly on hover or drag-over into a modular utility hub.

## Features

- **Hardware-Aware Notch Fit** — Auto-detects Apple Silicon MacBooks (13"/15" Air, 14"/16" Pro) and monitor scale, with manual overrides in Settings.
- **Live Activities** — Compact side extensions for media playback (album art + 60fps PipeWire audio bars), running timers, and volume/brightness HUD (smooth 60fps bar, percentage, and crossfading icons). Automatically suppressed in fullscreen.
- **Media Player** — MPRIS D-Bus controls, local & remote album art, and a minimal hover-reveal scrub bar.
- **File Shelf** — Drag local files, browser images, or text up to the notch to park them (zero-copy references for local files, auto-cleaned temp files for web drops) and drag them back out into any app.
- **Timer** — Full-width countdown (`-10m`/`-1m`/`+1m`/`+10m`, quick presets, Live Activity readout, desktop alert).
- **Camera Preview** — Privacy-gated mirrored webcam feed (`apple-isp` auto-detected) that only runs while the Camera tab is open.
- **Notes & Clipboard** — Auto-saved scratchpad and event-driven Wayland clipboard history (`wl-paste --watch`, 0% idle CPU).
- **Customizable** — Dynamic accent color swatches, configurable default view, smart priority overrides (drag > timer > parked shelf > default), and per-slider resets.

## Compositors

Requires `zwlr_layer_shell_v1` via `gtk4-layer-shell`:

- **Supported**: `niri`, `hyprland`, `sway`, `river`, `labwc`, `cosmic`, KDE Plasma (`kwin_wayland`)
- **Not supported**: GNOME (`mutter` does not implement `wlr-layer-shell`)

## Build & Install

Dependencies (Arch Linux / Aurora Silicon):

```bash
sudo pacman -S gtk4 libadwaita gtk4-layer-shell pipewire wireplumber gstreamer gst-plugins-base gst-plugins-good wl-clipboard
```

Build and install:

```bash
cargo build --release
install -Dm755 target/release/penumbra ~/.local/bin/penumbra
```

## Configuration

Managed in-app via the Settings panel and persisted to:

- `~/.config/penumbra/config.toml`
- `~/.config/penumbra/notes.txt`

## License

MIT
