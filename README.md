# Penumbra

A native Wayland Dynamic Island for Linux — works on any desktop or laptop (`x86_64` & `aarch64`), with built-in notch fitting for Apple Silicon MacBooks.

On notched MacBooks, Penumbra hugs the physical notch cutout seamlessly. On non-notched displays, it works either as a sleek top-center floating pill or an auto-hiding top-edge drawer that slides down smoothly on hover or drag-over.

<p align="center">
  <img src="assets/media.jpg" width="49%" alt="Penumbra Media Player" />
  <img src="assets/apps.jpg" width="49%" alt="Penumbra Apps Menu" />
</p>

## Features

- **Hardware-Aware Notch & Dynamic Island Fit** — Reads exact physical cutout geometry straight from the Linux Device Tree (`apple,panel-cutout`, `apple,notch-height`, `asahi,show-notch`, framebuffer height) on Apple Silicon MacBooks, automatically hugging both top-edge notches (`cutout_y == 0`) and floating OLED Dynamic Island pills (`cutout_y > 0`), with model fallbacks and manual overrides in Settings.
- **Live Activities** — Compact side extensions for media playback (album art + unbuffered 94Hz PipeWire audio bars dynamically tinted from the album cover), running timers/stopwatches, and volume/brightness HUD (label, crossfading icons, smooth bar, and percentage). Media & timer activities auto-suppress in fullscreen (`niri`, `hyprland`, `sway`) while keeping the hardware HUD active.
- **Media Player & Synced Lyrics** — MPRIS D-Bus controls with multi-player switcher, automatic hi-res studio artwork upgrades (Deezer / iTunes / CDN upsizing), subtle album-art ambient glow, hover-reveal scrub bar, 2%-step system volume bar, two-finger horizontal trackpad swipe to skip tracks, and an Apple Music-style scrolling Lyrics reel (`lrclib.net`) with click-to-seek.
- **File Shelf** — Drag local files, browser images, or text up to the notch, click to browse / **Add** via the native file picker, or hit **Paste** from clipboard to park items and drag them back out into any app. Auto-prunes files deleted from disk, deduplicates local refs (including symlinks), and offers **Zip All** plus inline quick actions (Copy Path, Zip via `bsdtar`, and PNG/JPG/WebP conversion via `ffmpeg`).
- **Timer & Stopwatch** — 60fps cylindrical freespin `MIN` (`00..=60`) and `SEC` (`00..=59`) drum wheels with trackpad/drag inertia, smooth snap-to-stop settling, focused active countdown view (`Pause`, `+1m`, `Reset`, PipeWire chime + `notify-send` alert), plus Stopwatch mode with tenths readout and splits.
- **Camera Preview** — Privacy-gated mirrored webcam feed (`apple-isp` auto-detected) that only runs while the Camera tab is open.
- **Notes, Checklist & Clipboard** — Auto-saved scratchpad with live word/character count, persistent daily task checklist, and event-driven Wayland clipboard history (`wl-paste --watch`).
- **Color Picker** — Screen eyedropper (`niri`, `hyprpicker`, or XDG Desktop Portal) with live swatch + ambient color glow, WCAG black & white contrast ratios, one-click `HEX` / `RGB` / `HSL` value chips with copy confirmation, and persisted recent palette.
- **Quick Switcher & Pin** — 4×2 Control-Center apps grid, top-bar pin toggle to lock the island open, configurable default view, and smart priority overrides.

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
