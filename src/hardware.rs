use std::fs;
use std::io::{BufRead, BufReader};
use std::path::Path;
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::thread;
use std::time::Duration;

const DT_BASE: &str = "/sys/firmware/devicetree/base";

/// Physical display cutout specifications in native panel pixels for Apple Silicon MacBooks.
/// Supports both top-edge notches (`cutout_y == 0`) and floating OLED Dynamic Island pills (`cutout_y > 0`).
#[derive(Debug, Clone)]
pub struct HardwareProfile {
    pub model_name: String,
    pub is_notched_macbook: bool,
    /// True when physical cutout dimensions were read directly from the Linux Device Tree.
    pub from_devicetree: bool,
    /// Native physical width of the cutout in pixels.
    pub phys_notch_width: i32,
    /// Native physical height of the cutout in pixels.
    pub phys_notch_height: i32,
    /// Native physical distance from top edge of panel to top of cutout (`0` for notch, `> 0` for Dynamic Island).
    pub phys_cutout_y: i32,
    /// Native panel height when the cutout area is exposed (e.g. 1664 on 13" Air, 1986 on 14" OLED MBP).
    pub expected_full_height: i32,
    /// Explicit notch exposure flag from Device Tree (`chosen/asahi,show-notch`) or kernel cmdline.
    pub dt_show_notch: Option<bool>,
}

/// Resolved logical geometry (in GTK logical pixels) for the active monitor.
#[derive(Debug, Clone, Copy)]
pub struct NotchGeometry {
    pub width: i32,
    pub height: i32,
    pub top_offset: i32,
    /// True when the active display has a physical cutout (either top-edge notch or floating Dynamic Island).
    pub has_physical_cutout: bool,
    /// True when the physical cutout meets y=0 (classic MacBook notch, flat top corners).
    pub flush_with_notch: bool,
    /// True when the physical cutout floats below y=0 (OLED MacBook Dynamic Island capsule).
    pub is_floating_island: bool,
}

impl HardwareProfile {
    pub fn detect() -> Self {
        let raw_model = fs::read_to_string(format!("{DT_BASE}/model"))
            .unwrap_or_else(|_| "Unknown Linux Machine".to_string());
        let model = raw_model.trim_matches(char::from(0)).trim().to_string();

        // Preferred path: read exact hardware cutout geometry straight from the Linux Device Tree
        // (`soc/dcp@*/apple,panel-cutout` -> `soc/dcp@*/apple,notch-height`).
        if let Some(profile) = detect_from_devicetree(&model) {
            return profile;
        }

        // Fallback for older kernels without cutout DT properties or non-MacBook Linux machines.
        let lower = model.to_lowercase();
        if lower.contains("macbook air") && lower.contains("13-inch") {
            Self {
                model_name: model,
                is_notched_macbook: true,
                from_devicetree: false,
                phys_notch_width: 310,
                phys_notch_height: 58,
                phys_cutout_y: 0,
                expected_full_height: 1664,
                dt_show_notch: read_show_notch_flag(),
            }
        } else if lower.contains("macbook air") && lower.contains("15-inch") {
            Self {
                model_name: model,
                is_notched_macbook: true,
                from_devicetree: false,
                phys_notch_width: 308,
                phys_notch_height: 55,
                phys_cutout_y: 0,
                expected_full_height: 1864,
                dt_show_notch: read_show_notch_flag(),
            }
        } else if lower.contains("macbook pro") && lower.contains("14-inch") {
            Self {
                model_name: model,
                is_notched_macbook: true,
                from_devicetree: false,
                phys_notch_width: 368,
                phys_notch_height: 63,
                phys_cutout_y: 0,
                expected_full_height: 1964,
                dt_show_notch: read_show_notch_flag(),
            }
        } else if lower.contains("macbook pro") && lower.contains("16-inch") {
            Self {
                model_name: model,
                is_notched_macbook: true,
                from_devicetree: false,
                phys_notch_width: 368,
                phys_notch_height: 63,
                phys_cutout_y: 0,
                expected_full_height: 2234,
                dt_show_notch: read_show_notch_flag(),
            }
        } else {
            // Non-notched MacBook or other Linux laptop: floating pill defaults.
            Self {
                model_name: model,
                is_notched_macbook: false,
                from_devicetree: false,
                phys_notch_width: 190,
                phys_notch_height: 36,
                phys_cutout_y: 0,
                expected_full_height: 0,
                dt_show_notch: None,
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
                has_physical_cutout: false,
                flush_with_notch: false,
                is_floating_island: false,
            };
        }

        let width = (self.phys_notch_width as f64 / scale).round() as i32;
        // For top-edge LCD notches, floor `(h - 1) / scale` so fractional scaling (e.g. 1.6x)
        // never rounds the pill 1px past the physical glass cutout bottom.
        let height = if self.phys_cutout_y == 0 {
            (((self.phys_notch_height - 1).max(1) as f64) / scale).floor() as i32
        } else {
            (self.phys_notch_height as f64 / scale).round() as i32
        };

        // Check whether the active display actually exposes the physical cutout area.
        let phys_height = (logical_screen_height as f64 * scale).round() as i32;
        let cutout_exposed = match self.dt_show_notch {
            Some(false) => false,
            Some(true) if self.expected_full_height > 0 => {
                (phys_height - self.expected_full_height).abs() <= 16
            }
            Some(true) => true,
            None if self.expected_full_height > 0 => {
                (phys_height - self.expected_full_height).abs() <= 16
            }
            None => false,
        };

        // `phys_cutout_y > 0` indicates a floating Dynamic Island pill (OLED MacBook Pro);
        // `phys_cutout_y == 0` indicates a classic top-edge MacBook notch.
        let is_floating_island = cutout_exposed && self.phys_cutout_y > 0;
        let flush_with_notch = cutout_exposed && self.phys_cutout_y == 0;
        let top_offset = if is_floating_island {
            ((self.phys_cutout_y as f64) / scale).round().max(1.0) as i32
        } else if flush_with_notch {
            0
        } else {
            4
        };

        NotchGeometry {
            width: width.max(48),
            height: height.max(26),
            top_offset,
            has_physical_cutout: cutout_exposed,
            flush_with_notch,
            is_floating_island,
        }
    }
}

fn detect_from_devicetree(model: &str) -> Option<HardwareProfile> {
    let soc_dir = Path::new(DT_BASE).join("soc");
    let entries = fs::read_dir(soc_dir).ok()?;

    let mut fallback_notch_height: Option<i32> = None;
    let mut fallback_notch_width: Option<i32> = None;

    for entry in entries.flatten() {
        let name = entry.file_name();
        let Some(name_str) = name.to_str() else {
            continue;
        };
        if !name_str.starts_with("dcp@") {
            continue;
        }
        let dcp_path = entry.path();

        // Priority 1: `apple,panel-cutout` (8 big-endian u32 cells from aurora-silicon/linux):
        // `<panel_w panel_h cutout_x cutout_y cutout_w cutout_h top_radius bottom_radius>`.
        // Unambiguously distinguishes top-edge notches (`cutout_y == 0`) from floating OLED
        // Dynamic Island pills (`cutout_y > 0`).
        if let Some(cells) = read_dt_u32_vec(&dcp_path.join("apple,panel-cutout"), 8) {
            let panel_h = cells[1] as i32;
            let cutout_y = cells[3] as i32;
            let cutout_w = cells[4] as i32;
            let cutout_h = cells[5] as i32;
            if panel_h > 400 && cutout_w > 40 && cutout_h > 10 && cutout_h < 300 {
                return Some(HardwareProfile {
                    model_name: model.to_string(),
                    is_notched_macbook: true,
                    from_devicetree: true,
                    phys_notch_width: cutout_w,
                    phys_notch_height: cutout_h,
                    phys_cutout_y: cutout_y.max(0),
                    expected_full_height: panel_h,
                    dt_show_notch: read_show_notch_flag(),
                });
            }
        }

        // Priority 2: `apple,notch-height` (present on current/older Aurora & Asahi kernels).
        if fallback_notch_height.is_none()
            && let Some(h) = read_dt_u32(&dcp_path.join("apple,notch-height"))
            && h > 0
            && h < 300
        {
            fallback_notch_height = Some(h as i32);
            fallback_notch_width = read_dt_u32(&dcp_path.join("apple,notch-width"))
                .filter(|&w| w > 40 && w < 1200)
                .map(|w| w as i32);
        }
    }

    let raw_menubar_height = fallback_notch_height?;
    // `apple,notch-height` in older kernels is the desktop menu-bar reservation (64px Air, 74px Pro),
    // which extends ~6-11 physical px below the actual camera housing. When `apple,panel-cutout`
    // isn't present yet, map it to the exact physical camera cutout dimensions from aurora-silicon/linux.
    let lower = model.to_lowercase();
    let (phys_notch_width, phys_notch_height) = if raw_menubar_height == 64 {
        if lower.contains("15-inch") {
            (fallback_notch_width.unwrap_or(308), 55)
        } else {
            (fallback_notch_width.unwrap_or(310), 58)
        }
    } else if raw_menubar_height == 74 {
        (fallback_notch_width.unwrap_or(368), 63)
    } else {
        let h = ((raw_menubar_height as f64) * 0.88).round() as i32;
        let w = fallback_notch_width.unwrap_or_else(|| ((h as f64) * 5.4).round() as i32);
        (w, h)
    };

    let dt_show_notch = read_show_notch_flag();
    let expected_full_height = read_dt_framebuffer_height()
        .map(|fb_h| {
            // If boot framebuffer already excluded the notch (`show-notch=0`), add menu-bar height
            // so `expected_full_height` always represents the full notched panel height.
            if dt_show_notch == Some(false) {
                fb_h + raw_menubar_height
            } else {
                fb_h
            }
        })
        .unwrap_or(0);

    Some(HardwareProfile {
        model_name: model.to_string(),
        is_notched_macbook: true,
        from_devicetree: true,
        phys_notch_width,
        phys_notch_height,
        phys_cutout_y: 0,
        expected_full_height,
        dt_show_notch,
    })
}

fn read_dt_u32(path: &Path) -> Option<u32> {
    let bytes = fs::read(path).ok()?;
    let arr: [u8; 4] = bytes.get(0..4)?.try_into().ok()?;
    Some(u32::from_be_bytes(arr))
}

fn read_dt_u32_vec(path: &Path, count: usize) -> Option<Vec<u32>> {
    let bytes = fs::read(path).ok()?;
    if bytes.len() < count * 4 {
        return None;
    }
    let mut out = Vec::with_capacity(count);
    for i in 0..count {
        let arr: [u8; 4] = bytes[i * 4..(i + 1) * 4].try_into().ok()?;
        out.push(u32::from_be_bytes(arr));
    }
    Some(out)
}

fn read_dt_framebuffer_height() -> Option<i32> {
    let chosen = Path::new(DT_BASE).join("chosen");
    let entries = fs::read_dir(chosen).ok()?;
    for entry in entries.flatten() {
        let name = entry.file_name();
        if name.to_str().is_some_and(|s| s.starts_with("framebuffer@"))
            && let Some(h) = read_dt_u32(&entry.path().join("height"))
            && h > 400
        {
            return Some(h as i32);
        }
    }
    None
}

/// Checks kernel cmdline (`apple_dcp.show_notch=0/1`) and Device Tree (`chosen/asahi,show-notch`).
fn read_show_notch_flag() -> Option<bool> {
    if let Ok(cmdline) = fs::read_to_string("/proc/cmdline") {
        for token in cmdline.split_whitespace() {
            if let Some(val) = token
                .strip_prefix("apple_dcp.show_notch=")
                .or_else(|| token.strip_prefix("show_notch="))
            {
                if val == "1" || val.eq_ignore_ascii_case("true") {
                    return Some(true);
                } else if val == "0" || val.eq_ignore_ascii_case("false") {
                    return Some(false);
                }
            }
        }
    }
    if let Ok(raw) = fs::read_to_string(format!("{DT_BASE}/chosen/asahi,show-notch")) {
        let s = raw.trim_matches(char::from(0)).trim();
        if s == "1" {
            return Some(true);
        } else if s == "0" {
            return Some(false);
        }
    }
    None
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn resolves_lcd_notch_from_panel_cutout() {
        let profile = HardwareProfile {
            model_name: "Apple MacBook Air (13-inch, M4, 2025)".to_string(),
            is_notched_macbook: true,
            from_devicetree: true,
            phys_notch_width: 310,
            phys_notch_height: 58,
            phys_cutout_y: 0,
            expected_full_height: 1664,
            dt_show_notch: Some(true),
        };
        let geom = profile.resolve_geometry(1.6, 1040);
        assert!(geom.has_physical_cutout);
        assert!(geom.flush_with_notch);
        assert!(!geom.is_floating_island);
        assert_eq!(geom.top_offset, 0);
        assert_eq!(geom.width, 194);
        assert_eq!(geom.height, 35);
    }

    #[test]
    fn resolves_oled_dynamic_island_from_panel_cutout() {
        // K114 14" OLED MacBook Pro: apple,panel-cutout = <3024 1986 1453 16 118 64 32 32>
        let profile = HardwareProfile {
            model_name: "Apple MacBook Pro (14-inch, OLED)".to_string(),
            is_notched_macbook: true,
            from_devicetree: true,
            phys_notch_width: 118,
            phys_notch_height: 64,
            phys_cutout_y: 16,
            expected_full_height: 1986,
            dt_show_notch: Some(true),
        };
        let geom = profile.resolve_geometry(2.0, 993);
        assert!(geom.has_physical_cutout);
        assert!(!geom.flush_with_notch);
        assert!(geom.is_floating_island);
        assert_eq!(geom.top_offset, 8);
        assert_eq!(geom.width, 59);
        assert_eq!(geom.height, 32);
    }

    #[test]
    fn external_monitor_disables_physical_cutout() {
        let profile = HardwareProfile {
            model_name: "Apple MacBook Pro (14-inch, OLED)".to_string(),
            is_notched_macbook: true,
            from_devicetree: true,
            phys_notch_width: 118,
            phys_notch_height: 64,
            phys_cutout_y: 16,
            expected_full_height: 1986,
            dt_show_notch: Some(true),
        };
        let geom = profile.resolve_geometry(1.0, 1080);
        assert!(!geom.has_physical_cutout);
        assert!(!geom.flush_with_notch);
        assert!(!geom.is_floating_island);
    }
}
