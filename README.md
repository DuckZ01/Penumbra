# Penumbra

A native Wayland Dynamic Island for Linux — works on any desktop or laptop (`x86_64` & `aarch64`), with built-in notch fitting for Apple Silicon MacBooks.

On notched MacBooks, Penumbra hugs the physical notch cutout seamlessly. On non-notched displays, it works either as a sleek top-center floating pill or an auto-hiding top-edge drawer that slides down smoothly on hover or drag-over.

<p align="center">
  <img src="assets/media.jpg" width="49%" alt="Penumbra Media Player" />
  <img src="assets/apps.jpg" width="49%" alt="Penumbra Apps Menu" />
</p>

## Features

- **Hardware-Aware Notch Fit** — Auto-detects Apple Silicon MacBooks (13"/15" Air, 14"/16" Pro) and monitor scale, with manual overrides in Settings.
- **Live Activities** — Compact side extensions for media playback (album art + unbuffered 94Hz PipeWire audio bars with vsync interpolation), running timers/stopwatches, and volume/brightness HUD (label, crossfading icons, smooth bar, and percentage). Automatically suppressed in fullscreen (`niri`, `hyprland`, `sway`).
- **Media Player & Synced Lyrics** — MPRIS D-Bus controls with multi-player switcher, local & remote album art, hover-reveal scrub bar, 2%-step system volume bar, two-finger horizontal trackpad swipe to skip tracks, and an Apple Music-style scrolling Lyrics reel (`lrclib.net`) with click-to-seek.
- **File Shelf** — Drag local files, browser images, or text up to the notch (or hit **Paste** from clipboard) to park them and drag them back out into any app, with inline quick actions (Copy Path, Zip via `bsdtar`, and PNG/JPG/WebP conversion via `ffmpeg`).
- **Timer & Stopwatch** — Countdown timer (`-10m`/`-1m`/`+1m`/`+10m`, two-finger horizontal scroll for seconds, quick presets, PipeWire chime + `notify-send` alert) + Stopwatch mode with tenths readout and splits, both wired to Live Activities.
- **Camera Preview** — Privacy-gated mirrored webcam feed (`apple-isp` auto-detected) that only runs while the Camera tab is open.
- **Notes, Checklist & Clipboard** — Auto-saved scratchpad, persistent daily task checklist, and event-driven Wayland clipboard history (`wl-paste --watch`).
- **Color Picker** — Screen eyedropper (`niri`, `hyprpicker`, or XDG Desktop Portal) with live swatch, one-click `HEX` / `RGB` / `HSL` copy, and persisted recent palette.
- **Pin & Customization** — Top-bar pin button to keep the island open, dynamic accent color swatches, configurable default view, smart priority overrides, and per-slider resets.

## Compositors

Requires `zwlr_layer_shell_v1` via `gtk4-layer-shell`:

- **Supported**: `niri`, `hyprland`, `sway`, `river`, `labwc`, `cosmic`, KDE Plasma (`kwin_wayland`)
- **Not supported**: GNOME (`mutter` does not implement `wlr-layer-shell`)

## Build & Install

Works on any Linux distro (`aarch64` & `x86_64`) running a supported Wayland compositor.

1. Install dependencies:

**Arch:**
```bash
sudo pacman -S rust gtk4 libadwaita gtk4-layer-shell adwaita-icon-theme pipewire wireplumber libpulse libnotify gstreamer gst-plugins-base gst-plugins-good wl-clipboard ffmpeg libarchive
```

**Fedora:**
```bash
sudo dnf install rust cargo gtk4-devel libadwaita-devel gtk4-layer-shell-devel adwaita-icon-theme pipewire-utils wireplumber pulseaudio-utils libnotify gstreamer1 gstreamer1-plugins-base gstreamer1-plugins-good wl-clipboard ffmpeg bsdtar
```

2. Clone the repository:

```bash
git clone https://github.com/DuckZ01/Penumbra.git
cd Penumbra
```

3. Build and install to `~/.local/bin`:

```bash
cargo build --release
install -Dm755 target/release/penumbra ~/.local/bin/penumbra
```

4. Run it:

```bash
penumbra
```

## Configuration

Managed in-app via the Settings panel and persisted to `~/.config/penumbra/`:

- `config.toml` — settings & notch geometry
- `notes.txt` — auto-saved scratchpad
- `checklist.toml` — saved tasks
- `colors.toml` — recent color picker swatches

## License

GPL-3.0
