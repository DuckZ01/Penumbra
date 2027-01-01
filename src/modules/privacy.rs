use gtk4::prelude::*;
use std::fs;
use std::process::Command;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::thread;
use std::time::Duration;

#[derive(Debug, Clone, Copy, Default)]
pub struct PrivacySnapshot {
    pub mic_active: bool,
    pub cam_active: bool,
}

impl PrivacySnapshot {
    pub fn any_active(&self) -> bool {
        self.mic_active || self.cam_active
    }
}

/// Watches for active microphone capture (PipeWire via `pactl`) and webcam usage
/// (`/dev/video0` via `/proc`), displaying macOS-style orange/green privacy dots.
#[derive(Clone)]
pub struct PrivacyViews {
    pub dots_box: gtk4::Box,
    mic_dot: gtk4::Box,
    cam_dot: gtk4::Box,
    mic_flag: Arc<AtomicBool>,
    cam_flag: Arc<AtomicBool>,
}

impl PrivacyViews {
    pub fn start() -> Self {
        let mic_flag = Arc::new(AtomicBool::new(false));
        let cam_flag = Arc::new(AtomicBool::new(false));

        {
            let mic_bg = mic_flag.clone();
            let cam_bg = cam_flag.clone();
            let self_pid = std::process::id();
            thread::spawn(move || {
                loop {
                    mic_bg.store(detect_mic_in_use(), Ordering::Relaxed);
                    cam_bg.store(detect_camera_in_use(self_pid), Ordering::Relaxed);
                    thread::sleep(Duration::from_millis(650));
                }
            });
        }

        let dots_box = gtk4::Box::new(gtk4::Orientation::Horizontal, 5);
        dots_box.set_valign(gtk4::Align::Center);
        dots_box.set_visible(false);

        let mic_dot = gtk4::Box::new(gtk4::Orientation::Horizontal, 0);
        mic_dot.add_css_class("privacy-dot");
        mic_dot.add_css_class("privacy-mic");
        mic_dot.set_size_request(7, 7);
        mic_dot.set_valign(gtk4::Align::Center);
        mic_dot.set_tooltip_text(Some("Microphone in use"));
        mic_dot.set_visible(false);

        let cam_dot = gtk4::Box::new(gtk4::Orientation::Horizontal, 0);
        cam_dot.add_css_class("privacy-dot");
        cam_dot.add_css_class("privacy-cam");
        cam_dot.set_size_request(7, 7);
        cam_dot.set_valign(gtk4::Align::Center);
        cam_dot.set_tooltip_text(Some("Camera in use"));
        cam_dot.set_visible(false);

        dots_box.append(&mic_dot);
        dots_box.append(&cam_dot);

        Self {
            dots_box,
            mic_dot,
            cam_dot,
            mic_flag,
            cam_flag,
        }
    }

    pub fn snapshot(&self) -> PrivacySnapshot {
        PrivacySnapshot {
            mic_active: self.mic_flag.load(Ordering::Relaxed),
            cam_active: self.cam_flag.load(Ordering::Relaxed),
        }
    }

    pub fn apply_snapshot(&self, snap: PrivacySnapshot, show: bool) {
        let visible = show && snap.any_active();
        self.dots_box.set_visible(visible);
        self.mic_dot.set_visible(visible && snap.mic_active);
        self.cam_dot.set_visible(visible && snap.cam_active);
    }
}

/// Parses `pactl list source-outputs` for real, uncorked app mic streams while ignoring:
/// - corked (idle) streams
/// - virtual/internal Apple Silicon DSP filter chains (`Client: n/a` or `node.virtual = "true"`)
/// - sink monitor captures (`stream.capture.sink = "true"`, such as Penumbra's own `pw-cat`)
fn detect_mic_in_use() -> bool {
    let Ok(out) = Command::new("pactl")
        .args(["list", "source-outputs"])
        .output()
    else {
        return false;
    };
    if !out.status.success() {
        return false;
    }

    let text = String::from_utf8_lossy(&out.stdout);
    for block in text.split("Source Output #").skip(1) {
        let corked = block.contains("Corked: yes");
        let no_client = block.contains("Client: n/a");
        let is_virtual = block.contains("node.virtual = \"true\"");
        let is_sink_monitor = block.contains("stream.capture.sink = \"true\"");
        let is_pw_cat = block.contains("application.process.binary = \"pw-cat\"");

        if !corked && !no_client && !is_virtual && !is_sink_monitor && !is_pw_cat {
            return true;
        }
    }
    false
}

/// Checks if any process other than Penumbra (or its own child `gst-launch-1.0`)
/// currently has `/dev/video0` open.
fn detect_camera_in_use(self_pid: u32) -> bool {
    let Ok(entries) = fs::read_dir("/proc") else {
        return false;
    };

    for entry in entries.flatten() {
        let name = entry.file_name();
        let Some(pid_str) = name.to_str() else {
            continue;
        };
        let Ok(pid) = pid_str.parse::<u32>() else {
            continue;
        };
        if pid == self_pid {
            continue;
        }

        // Skip Penumbra's own camera preview subprocess.
        if let Ok(stat) = fs::read_to_string(entry.path().join("stat"))
            && let Some(after_comm) = stat.rsplit_once(')').map(|(_, r)| r)
            && let Some(ppid_str) = after_comm.split_whitespace().nth(1)
            && ppid_str.parse::<u32>().ok() == Some(self_pid)
        {
            continue;
        }

        let fd_dir = entry.path().join("fd");
        let Ok(fds) = fs::read_dir(fd_dir) else {
            continue;
        };
        for fd in fds.flatten() {
            if let Ok(target) = fs::read_link(fd.path())
                && target.to_string_lossy() == "/dev/video0"
            {
                return true;
            }
        }
    }

    false
}
