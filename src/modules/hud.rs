use gtk4::glib;
use gtk4::prelude::*;
use std::fs;
use std::io::{BufRead, BufReader};
use std::path::PathBuf;
use std::process::{Command, Stdio};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::{Duration, Instant};

const HUD_HOLD_MS: u64 = 1600;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum HudKind {
    Volume,
    Brightness,
}

#[derive(Debug, Clone)]
pub struct HudSnapshot {
    pub kind: HudKind,
    pub fraction: f64,
    pub muted: bool,
    pub active: bool,
}

struct HudInternal {
    kind: HudKind,
    fraction: f64,
    muted: bool,
    last_change: Option<Instant>,
}

/// Watches Volume (`wpctl`) and Screen Brightness (`/sys/class/backlight/*`),
/// triggering a sleek Live Activity bar + percentage readout whenever either changes.
#[derive(Clone)]
pub struct HudViews {
    pub left_box: gtk4::Box,
    left_stack: gtk4::Stack,
    kind_label: gtk4::Label,
    pub right_box: gtk4::Box,
    right_bar: gtk4::DrawingArea,
    pct_label: gtk4::Label,
    state: Arc<Mutex<HudInternal>>,
    /// Latest system (volume 0..=1, muted) updated event-driven off the UI thread.
    latest_vol: Arc<Mutex<Option<(f64, bool)>>>,
    /// (kind, target_frac, display_frac, muted)
    draw_state: Arc<Mutex<(HudKind, f64, f64, bool)>>,
}

impl HudViews {
    pub fn start() -> Self {
        let state = Arc::new(Mutex::new(HudInternal {
            kind: HudKind::Volume,
            fraction: 0.0,
            muted: false,
            last_change: None,
        }));
        let latest_vol = Arc::new(Mutex::new(None));
        let draw_state = Arc::new(Mutex::new((HudKind::Volume, 0.0f64, 0.0f64, false)));

        {
            let state_bg = state.clone();
            let vol_bg = latest_vol.clone();
            thread::spawn(move || hud_watcher(state_bg, vol_bg));
        }

        // Crossfading icon stack + label ("Volume" / "Muted" / "Brightness") on the left ear.
        let left_box = gtk4::Box::new(gtk4::Orientation::Horizontal, 6);
        left_box.set_valign(gtk4::Align::Center);
        left_box.set_visible(false);

        let left_stack = gtk4::Stack::new();
        left_stack.set_transition_type(gtk4::StackTransitionType::Crossfade);
        left_stack.set_transition_duration(160);
        left_stack.set_hhomogeneous(true);
        left_stack.set_vhomogeneous(true);
        left_stack.set_valign(gtk4::Align::Center);

        for (key, icon_name, css_cls) in [
            ("vol-muted", "audio-volume-muted-symbolic", "hud-muted"),
            ("vol-low", "audio-volume-low-symbolic", "hud-vol"),
            ("vol-med", "audio-volume-medium-symbolic", "hud-vol"),
            ("vol-high", "audio-volume-high-symbolic", "hud-vol"),
            ("brightness", "display-brightness-symbolic", "hud-bright"),
        ] {
            let img = gtk4::Image::from_icon_name(icon_name);
            img.add_css_class("hud-icon");
            img.add_css_class(css_cls);
            img.set_pixel_size(15);
            left_stack.add_named(&img, Some(key));
        }
        left_stack.set_visible_child_name("vol-high");

        let kind_label = gtk4::Label::new(Some("Volume"));
        kind_label.add_css_class("hud-label");
        kind_label.set_valign(gtk4::Align::Center);

        left_box.append(&left_stack);
        left_box.append(&kind_label);

        let right_box = gtk4::Box::new(gtk4::Orientation::Horizontal, 6);
        right_box.set_valign(gtk4::Align::Center);
        right_box.set_visible(false);

        let right_bar = gtk4::DrawingArea::new();
        right_bar.set_content_width(46);
        right_bar.set_content_height(18);
        right_bar.set_valign(gtk4::Align::Center);

        let pct_label = gtk4::Label::new(Some("0%"));
        pct_label.add_css_class("hud-pct");
        pct_label.set_width_chars(4);
        pct_label.set_xalign(1.0);

        right_box.append(&right_bar);
        right_box.append(&pct_label);

        let draw_ref = draw_state.clone();
        right_bar.set_draw_func(move |_, cr, w, h| {
            let (kind, _target, frac, muted) = draw_ref
                .lock()
                .map(|g| *g)
                .unwrap_or((HudKind::Volume, 0.0, 0.0, false));

            let bar_h = 5.0;
            let y = (h as f64 - bar_h) / 2.0;
            let r = bar_h / 2.0;
            let full_w = (w as f64).max(8.0);

            // Background track.
            cr.set_source_rgba(1.0, 1.0, 1.0, 0.18);
            draw_pill(cr, 0.0, y, full_w, bar_h, r);
            let _ = cr.fill();

            // Smoothly filled level.
            let fill_w =
                (full_w * frac.clamp(0.0, 1.0)).max(if frac > 0.005 { bar_h } else { 0.0 });
            if fill_w > 0.1 {
                let (red, green, blue) = if muted {
                    (1.0, 0.38, 0.38)
                } else {
                    match kind {
                        HudKind::Volume => (0.62, 0.49, 1.0),
                        HudKind::Brightness => (1.0, 0.80, 0.38),
                    }
                };
                cr.set_source_rgba(red, green, blue, 0.96);
                draw_pill(cr, 0.0, y, fill_w, bar_h, r);
                let _ = cr.fill();
            }
        });

        // 60fps smooth interpolation tick while HUD bar is visible.
        {
            let draw_tick = draw_state.clone();
            let bar_weak = right_bar.downgrade();
            let box_weak = right_box.downgrade();
            glib::timeout_add_local(Duration::from_millis(16), move || {
                let (Some(bar), Some(rbox)) = (bar_weak.upgrade(), box_weak.upgrade()) else {
                    return glib::ControlFlow::Break;
                };
                if !rbox.is_visible() {
                    return glib::ControlFlow::Continue;
                }
                let mut needs_draw = false;
                if let Ok(mut d) = draw_tick.lock() {
                    let diff = d.1 - d.2;
                    if diff.abs() > 0.002 {
                        d.2 += diff * 0.28;
                        needs_draw = true;
                    } else if diff.abs() > 0.0 {
                        d.2 = d.1;
                        needs_draw = true;
                    }
                }
                if needs_draw {
                    bar.queue_draw();
                }
                glib::ControlFlow::Continue
            });
        }

        Self {
            left_box,
            left_stack,
            kind_label,
            right_box,
            right_bar,
            pct_label,
            state,
            latest_vol,
            draw_state,
        }
    }

    pub fn current_volume(&self) -> Option<(f64, bool)> {
        self.latest_vol.lock().ok().and_then(|g| *g)
    }

    pub fn trigger_synthetic(&self, kind: HudKind, fraction: f64, muted: bool) {
        record_event(&self.state, kind, fraction, muted);
    }

    pub fn snapshot(&self) -> HudSnapshot {
        let g = self.state.lock().unwrap();
        let active = g
            .last_change
            .is_some_and(|t| t.elapsed() < Duration::from_millis(HUD_HOLD_MS));
        HudSnapshot {
            kind: g.kind,
            fraction: g.fraction,
            muted: g.muted,
            active,
        }
    }

    pub fn apply_snapshot(&self, snap: &HudSnapshot, show: bool) {
        self.left_box.set_visible(show);
        self.right_box.set_visible(show);
        if !show {
            return;
        }

        let (icon_key, label_txt) = match snap.kind {
            HudKind::Volume => {
                if snap.muted || snap.fraction <= 0.005 {
                    ("vol-muted", if snap.muted { "Muted" } else { "Volume" })
                } else if snap.fraction < 0.35 {
                    ("vol-low", "Volume")
                } else if snap.fraction < 0.70 {
                    ("vol-med", "Volume")
                } else {
                    ("vol-high", "Volume")
                }
            }
            HudKind::Brightness => ("brightness", "Brightness"),
        };
        if self.left_stack.visible_child_name().as_deref() != Some(icon_key) {
            self.left_stack.set_visible_child_name(icon_key);
        }
        if self.kind_label.text() != label_txt {
            self.kind_label.set_text(label_txt);
        }

        let target = if snap.muted { 0.0 } else { snap.fraction };
        let pct = (target * 100.0).round() as i32;
        self.pct_label.set_text(&format!("{pct}%"));

        if let Ok(mut d) = self.draw_state.lock() {
            // If switching between Volume <-> Brightness, jump display_frac immediately.
            let display = if d.0 != snap.kind { target } else { d.2 };
            *d = (snap.kind, target, display, snap.muted);
        }
        self.right_bar.queue_draw();
    }
}

fn hud_watcher(
    state: Arc<Mutex<HudInternal>>,
    latest_vol: Arc<Mutex<Option<(f64, bool)>>>,
) {
    // 1. Event-driven Volume watcher via `pactl subscribe` (0% idle CPU, zero polling forks).
    {
        let state_vol = state.clone();
        let latest_vol_bg = latest_vol.clone();
        thread::spawn(move || {
            let mut last_vol = read_volume();
            if let Ok(mut g) = latest_vol_bg.lock() {
                *g = last_vol;
            }
            loop {
                let mut cmd = Command::new("pactl");
                cmd.arg("subscribe")
                    .stdout(Stdio::piped())
                    .stderr(Stdio::null());
                crate::process::die_with_parent(&mut cmd);
                let Ok(mut child) = cmd.spawn() else {
                    // Fallback if pactl is unavailable.
                    thread::sleep(Duration::from_millis(250));
                    if let Some((vol, muted)) = read_volume() {
                        if let Ok(mut g) = latest_vol_bg.lock() {
                            *g = Some((vol, muted));
                        }
                        let changed = match last_vol {
                            Some((pv, pm)) => (vol - pv).abs() > 0.004 || muted != pm,
                            None => false,
                        };
                        last_vol = Some((vol, muted));
                        if changed {
                            record_event(&state_vol, HudKind::Volume, vol, muted);
                        }
                    }
                    continue;
                };

                if let Some(stdout) = child.stdout.take() {
                    let reader = BufReader::new(stdout);
                    for line in reader.lines().map_while(Result::ok) {
                        if line.contains("on sink") || line.contains("on server") {
                            if let Some((vol, muted)) = read_volume() {
                                if let Ok(mut g) = latest_vol_bg.lock() {
                                    *g = Some((vol, muted));
                                }
                                let changed = match last_vol {
                                    Some((pv, pm)) => (vol - pv).abs() > 0.004 || muted != pm,
                                    None => false,
                                };
                                last_vol = Some((vol, muted));
                                if changed {
                                    record_event(&state_vol, HudKind::Volume, vol, muted);
                                }
                            }
                        }
                    }
                }
                let _ = child.kill();
                let _ = child.wait();
                thread::sleep(Duration::from_secs(2));
            }
        });
    }

    // 2. Zero-fork sysfs backlight watcher (caches max_brightness once, reads one kernel int).
    let Some(bl_dir) = find_first_backlight() else {
        return;
    };
    let max_bl: f64 = fs::read_to_string(bl_dir.join("max_brightness"))
        .ok()
        .and_then(|s| s.trim().parse().ok())
        .unwrap_or(0.0);
    if max_bl <= 0.0 {
        return;
    }
    let bl_file = bl_dir.join("brightness");
    let read_bl = || -> Option<f64> {
        let cur: f64 = fs::read_to_string(&bl_file).ok()?.trim().parse().ok()?;
        Some((cur / max_bl).clamp(0.0, 1.0))
    };

    let mut last_bl = read_bl();
    loop {
        thread::sleep(Duration::from_millis(100));
        if let Some(val) = read_bl() {
            let changed = last_bl.is_some_and(|prev| (val - prev).abs() > 0.004);
            last_bl = Some(val);
            if changed {
                record_event(&state, HudKind::Brightness, val, false);
            }
        }
    }
}

fn record_event(state: &Arc<Mutex<HudInternal>>, kind: HudKind, fraction: f64, muted: bool) {
    if let Ok(mut g) = state.lock() {
        g.kind = kind;
        g.fraction = fraction.clamp(0.0, 1.0);
        g.muted = muted;
        g.last_change = Some(Instant::now());
    }
}

fn read_volume() -> Option<(f64, bool)> {
    let out = Command::new("wpctl")
        .args(["get-volume", "@DEFAULT_AUDIO_SINK@"])
        .output()
        .ok()?;
    if !out.status.success() {
        return None;
    }
    let text = String::from_utf8_lossy(&out.stdout);
    let muted = text.contains("MUTED");
    let num_str = text.split_whitespace().nth(1)?;
    let vol: f64 = num_str.parse().ok()?;
    Some((vol.clamp(0.0, 1.0), muted))
}

fn find_first_backlight() -> Option<PathBuf> {
    let entries = fs::read_dir("/sys/class/backlight").ok()?;
    for entry in entries.flatten() {
        let path = entry.path();
        if path.join("brightness").exists() && path.join("max_brightness").exists() {
            return Some(path);
        }
    }
    None
}

fn draw_pill(cr: &gtk4::cairo::Context, x: f64, y: f64, w: f64, h: f64, r: f64) {
    let r = r.min(w / 2.0).min(h / 2.0);
    let deg = std::f64::consts::PI / 180.0;
    cr.new_sub_path();
    cr.arc(x + w - r, y + r, r, -90.0 * deg, 0.0 * deg);
    cr.arc(x + w - r, y + h - r, r, 0.0 * deg, 90.0 * deg);
    cr.arc(x + r, y + h - r, r, 90.0 * deg, 180.0 * deg);
    cr.arc(x + r, y + r, r, 180.0 * deg, 270.0 * deg);
    cr.close_path();
}
