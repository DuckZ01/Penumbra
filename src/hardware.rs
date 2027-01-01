use std::fs;
use std::io::{BufRead, BufReader};
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::thread;
use std::time::Duration;

/// Physical notch specifications in native panel pixels for Apple Silicon MacBooks.
#[derive(Debug, Clone)]
pub struct HardwareProfile {
    pub model_name: String,
    pub is_notched_macbook: bool,
    /// Native physical width of the notch cutout in pixels.
    pub phys_notch_width: i32,
    /// Native physical height of the notch cutout in pixels.
    pub phys_notch_height: i32,
    /// Native panel height when the notch area is exposed (e.g. 1664 on 13" Air).
    pub expected_full_height: i32,
}

/// Resolved logical geometry (in GTK logical pixels) for the active monitor.
#[derive(Debug, Clone, Copy)]
pub struct NotchGeometry {
    pub width: i32,
    pub height: i32,
    pub top_offset: i32,
    /// True when the compositor exposes the physical notch strip at y=0.
    pub flush_with_notch: bool,
}

impl HardwareProfile {
    pub fn detect() -> Self {
        let raw_model = fs::read_to_string("/sys/firmware/devicetree/base/model")
            .unwrap_or_else(|_| "Unknown Linux Machine".to_string());
        let model = raw_model.trim_matches(char::from(0)).trim().to_string();
        let lower = model.to_lowercase();

        if lower.contains("macbook air") && lower.contains("13-inch") {
            // M2 / M3 / M4 MacBook Air 13" (2560x1664)
            Self {
                model_name: model,
                is_notched_macbook: true,
                phys_notch_width: 320,
                phys_notch_height: 58,
                expected_full_height: 1664,
            }
        } else if lower.contains("macbook air") && lower.contains("15-inch") {
            // M2 / M3 / M4 MacBook Air 15" (2880x1864)
            Self {
                model_name: model,
                is_notched_macbook: true,
                phys_notch_width: 320,
                phys_notch_height: 58,
                expected_full_height: 1864,
            }
        } else if lower.contains("macbook pro") && lower.contains("14-inch") {
            // M1 / M2 / M3 / M4 MacBook Pro 14" (3024x1964, 74px tall notch)
            Self {
                model_name: model,
                is_notched_macbook: true,
                phys_notch_width: 376,
                phys_notch_height: 74,
                expected_full_height: 1964,
            }
        } else if lower.contains("macbook pro") && lower.contains("16-inch") {
            // M1 / M2 / M3 / M4 MacBook Pro 16" (3456x2234, 74px tall notch)
            Self {
                model_name: model,
                is_notched_macbook: true,
                phys_notch_width: 376,
                phys_notch_height: 74,
                expected_full_height: 2234,
            }
        } else {
            // Non-notched MacBook or other Linux laptop: floating pill defaults
            Self {
                model_name: model,
                is_notched_macbook: false,
                phys_notch_width: 190,
                phys_notch_height: 36,
                expected_full_height: 0,
            }
        }
    }

    pub fn resolve_geometry(&self, scale: f64, logical_screen_height: i32) -> NotchGeometry {
        let scale = if scale > 0.1 { scale } else { 1.0 };

        if !self.is_notched_macbook {
            return NotchGeometry {
                width: self.phys_notch_width,
                height: self.phys_notch_height,
                top_offset: 6,
                flush_with_notch: false,
            };
        }

        let width = (self.phys_notch_width as f64 / scale).round() as i32;
        let height = (self.phys_notch_height as f64 / scale).round() as i32;

        // Check if the display's physical height includes the notch area.
        let phys_height = (logical_screen_height as f64 * scale).round() as i32;
        let flush_with_notch = (phys_height - self.expected_full_height).abs() <= 16;

        NotchGeometry {
            width: width.max(120),
            height: height.max(28),
            top_offset: if flush_with_notch { 0 } else { 4 },
            flush_with_notch,
        }
    }
}

/// Background watcher that detects when the focused window is fullscreen across
/// Wayland compositors (`niri`, `hyprland`, `sway`), staying idle on others.
#[derive(Clone)]
pub struct FullscreenWatcher {
    fullscreen: Arc<AtomicBool>,
}

impl FullscreenWatcher {
    pub fn start(screen_w: i32, screen_h: i32) -> Self {
        let fullscreen = Arc::new(AtomicBool::new(false));
        let flag_bg = fullscreen.clone();

        thread::spawn(move || {
            if std::env::var_os("NIRI_SOCKET").is_some() {
                watch_niri_fullscreen(flag_bg, screen_w, screen_h);
            } else if std::env::var_os("HYPRLAND_INSTANCE_SIGNATURE").is_some() {
                watch_hyprland_fullscreen(flag_bg);
            } else if std::env::var_os("SWAYSOCK").is_some() {
                watch_sway_fullscreen(flag_bg);
            }
        });

        Self { fullscreen }
    }

    pub fn is_fullscreen(&self) -> bool {
        self.fullscreen.load(Ordering::Relaxed)
    }
}

fn watch_niri_fullscreen(flag: Arc<AtomicBool>, screen_w: i32, screen_h: i32) {
    flag.store(check_niri_fullscreen(screen_w, screen_h), Ordering::Relaxed);
    loop {
        let mut cmd = Command::new("niri");
        cmd.args(["msg", "-j", "event-stream"])
            .stdout(Stdio::piped())
            .stderr(Stdio::null());
        crate::process::die_with_parent(&mut cmd);
        let Ok(mut child) = cmd.spawn() else {
            thread::sleep(Duration::from_secs(10));
            continue;
        };

        if let Some(stdout) = child.stdout.take() {
            let reader = BufReader::new(stdout);
            for line in reader.lines().map_while(Result::ok) {
                if line.contains("WindowFocusChanged")
                    || line.contains("WindowsChanged")
                    || line.contains("WindowOpenedOrChanged")
                    || line.contains("WindowLayoutsChanged")
                    || line.contains("WindowClosed")
                    || line.contains("WorkspaceActivated")
                {
                    flag.store(check_niri_fullscreen(screen_w, screen_h), Ordering::Relaxed);
                }
            }
        }
        let _ = child.kill();
        let _ = child.wait();
        thread::sleep(Duration::from_secs(2));
    }
}

fn watch_hyprland_fullscreen(flag: Arc<AtomicBool>) {
    loop {
        let is_fs = Command::new("hyprctl")
            .args(["activewindow", "-j"])
            .output()
            .ok()
            .filter(|o| o.status.success())
            .map(|o| {
                let text = String::from_utf8_lossy(&o.stdout);
                text.contains("\"fullscreen\": 1")
                    || text.contains("\"fullscreen\": 2")
                    || text.contains("\"fullscreen\": true")
                    || text.contains("\"fullscreen\":1")
                    || text.contains("\"fullscreen\":2")
            })
            .unwrap_or(false);
        flag.store(is_fs, Ordering::Relaxed);
        thread::sleep(Duration::from_millis(500));
    }
}

fn watch_sway_fullscreen(flag: Arc<AtomicBool>) {
    let check = || -> bool {
        Command::new("swaymsg")
            .args(["-t", "get_tree"])
            .output()
            .ok()
            .filter(|o| o.status.success())
            .map(|o| {
                let text = String::from_utf8_lossy(&o.stdout);
                // Focused window with fullscreen_mode: 1
                text.contains("\"focused\": true") && text.contains("\"fullscreen_mode\": 1")
            })
            .unwrap_or(false)
    };
    flag.store(check(), Ordering::Relaxed);
    loop {
        let mut cmd = Command::new("swaymsg");
        cmd.args(["-m", "-t", "subscribe", "[\"window\"]"])
            .stdout(Stdio::piped())
            .stderr(Stdio::null());
        crate::process::die_with_parent(&mut cmd);
        let Ok(mut child) = cmd.spawn() else {
            thread::sleep(Duration::from_secs(10));
            continue;
        };
        if let Some(stdout) = child.stdout.take() {
            let reader = BufReader::new(stdout);
            for _ in reader.lines().map_while(Result::ok) {
                flag.store(check(), Ordering::Relaxed);
            }
        }
        let _ = child.kill();
        let _ = child.wait();
        thread::sleep(Duration::from_secs(2));
    }
}

fn check_niri_fullscreen(screen_w: i32, screen_h: i32) -> bool {
    if screen_w <= 0 || screen_h <= 0 {
        return false;
    }
    let Ok(out) = Command::new("niri")
        .args(["msg", "-j", "focused-window"])
        .output()
    else {
        return false;
    };
    if !out.status.success() {
        return false;
    }
    let text = String::from_utf8_lossy(&out.stdout);
    let Some(pos) = text.find("\"window_size\":[") else {
        return false;
    };
    let rest = &text[pos + "\"window_size\":[".len()..];
    let Some(end) = rest.find(']') else {
        return false;
    };
    let mut parts = rest[..end].split(',');
    let (Some(w_str), Some(h_str)) = (parts.next(), parts.next()) else {
        return false;
    };
    let (Ok(w), Ok(h)) = (w_str.trim().parse::<f64>(), h_str.trim().parse::<f64>()) else {
        return false;
    };
    w >= (screen_w as f64 - 2.0) && h >= (screen_h as f64 - 2.0)
}
