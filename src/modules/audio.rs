use gtk4::glib;
use gtk4::prelude::*;
use std::f32::consts::PI;
use std::io::Read;
use std::process::{Child, Command, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::Duration;

pub const NUM_BARS: usize = 5;
const SAMPLE_RATE: f32 = 48000.0;
const CHUNK_SAMPLES: usize = 512;
const BAND_FREQS: [f32; NUM_BARS] = [95.0, 280.0, 660.0, 1600.0, 3800.0];

/// Captures the PipeWire default output sink monitor ONLY while `active` is true,
/// computing 5 smooth frequency-band amplitudes (0.0..=1.0).
#[derive(Clone)]
pub struct AudioVisualizer {
    bars: Arc<Mutex<[f32; NUM_BARS]>>,
    active: Arc<AtomicBool>,
    color: Arc<Mutex<(f64, f64, f64)>>,
}

impl AudioVisualizer {
    pub fn start(initial_hex: &str) -> Self {
        let bars = Arc::new(Mutex::new([0.0f32; NUM_BARS]));
        let active = Arc::new(AtomicBool::new(false));
        let color = Arc::new(Mutex::new(parse_hex_rgb(initial_hex)));

        let bars_bg = bars.clone();
        let active_bg = active.clone();

        thread::spawn(move || {
            let mut child: Option<Child> = None;
            let mut smoothed = [0.0f32; NUM_BARS];
            let mut peak_env = 0.015f32;
            let mut raw_buf = vec![0u8; CHUNK_SAMPLES * 4];
            let mut samples = vec![0.0f32; CHUNK_SAMPLES];

            loop {
                if !active_bg.load(Ordering::Relaxed) {
                    if let Some(mut c) = child.take() {
                        let _ = c.kill();
                        let _ = c.wait();
                    }
                    // Smoothly decay bars to zero when idle.
                    let mut any_nonzero = false;
                    for v in &mut smoothed {
                        *v *= 0.72;
                        if *v < 0.01 {
                            *v = 0.0;
                        } else {
                            any_nonzero = true;
                        }
                    }
                    if let Ok(mut guard) = bars_bg.lock() {
                        *guard = smoothed;
                    }
                    thread::sleep(Duration::from_millis(if any_nonzero { 33 } else { 150 }));
                    continue;
                }

                // Spawn unbuffered pw-cat capturing the default audio output monitor.
                // `stdbuf -o0` disables glibc's 8KB stdout block buffer so chunks arrive
                // every ~10.6ms (~94Hz) instead of stalling in 128ms bursts.
                if child.is_none() {
                    let mut cmd = Command::new("stdbuf");
                    cmd.args([
                            "-o0",
                            "pw-cat",
                            "-r",
                            "--raw",
                            "--format=f32",
                            "--rate=48000",
                            "--channels=1",
                            "--latency=10ms",
                            "-P",
                            "{ stream.capture.sink=true }",
                            "-",
                        ])
                        .stdout(Stdio::piped())
                        .stderr(Stdio::null());
                    crate::process::die_with_parent(&mut cmd);
                    child = cmd.spawn().ok();

                    if child.is_none() {
                        thread::sleep(Duration::from_millis(500));
                        continue;
                    }
                }

                let read_ok = if let Some(ref mut c) = child {
                    if let Some(ref mut out) = c.stdout {
                        out.read_exact(&mut raw_buf).is_ok()
                    } else {
                        false
                    }
                } else {
                    false
                };

                if !read_ok {
                    if let Some(mut c) = child.take() {
                        let _ = c.kill();
                        let _ = c.wait();
                    }
                    thread::sleep(Duration::from_millis(200));
                    continue;
                }

                for (i, chunk) in raw_buf.chunks_exact(4).enumerate() {
                    samples[i] = f32::from_le_bytes([chunk[0], chunk[1], chunk[2], chunk[3]]);
                }

                // Compute 5 perceptual frequency bands via Goertzel algorithm with adaptive auto-gain
                // so subtle bass booms still punch fiercely without pegging on loud drops.
                let mut raw_mags = [0.0f32; NUM_BARS];
                let mut frame_max = 0.0f32;
                for (b, &freq) in BAND_FREQS.iter().enumerate() {
                    let boost = match b {
                        0 => 1.35, // extra punch for sub/bass booms
                        1 => 1.25,
                        2 => 1.45,
                        3 => 1.95,
                        _ => 2.50,
                    };
                    let mag = goertzel(&samples, freq, SAMPLE_RATE) * boost;
                    raw_mags[b] = mag;
                    if mag > frame_max {
                        frame_max = mag;
                    }
                }

                // Track a gentle adaptive ceiling (fast rise, slow decay, low floor).
                if frame_max > peak_env {
                    peak_env = peak_env * 0.78 + frame_max * 0.22;
                } else {
                    peak_env = (peak_env * 0.992).max(0.008);
                }

                for b in 0..NUM_BARS {
                    // Combine absolute sensitivity with adaptive normalization for snappy contrast.
                    let rel = (raw_mags[b] / peak_env).clamp(0.0, 1.4);
                    let shaped = rel.powf(0.75).clamp(0.0, 1.0);
                    if shaped > smoothed[b] {
                        // Fast fierce attack.
                        smoothed[b] = smoothed[b] * 0.25 + shaped * 0.75;
                    } else {
                        // Crisp release.
                        smoothed[b] = smoothed[b] * 0.80 + shaped * 0.20;
                    }
                }

                if let Ok(mut guard) = bars_bg.lock() {
                    *guard = smoothed;
                }
            }
        });

        Self {
            bars,
            active,
            color,
        }
    }

    pub fn set_active(&self, playing: bool) {
        self.active.store(playing, Ordering::Relaxed);
    }

    pub fn set_color(&self, hex: &str) {
        if let Ok(mut g) = self.color.lock() {
            *g = parse_hex_rgb(hex);
        }
    }

    /// Creates a crisp rounded-capsule equalizer widget driven by the live PipeWire bars.
    pub fn create_widget(&self, width: i32, height: i32) -> gtk4::DrawingArea {
        let area = gtk4::DrawingArea::new();
        area.set_content_width(width);
        area.set_content_height(height);
        area.set_valign(gtk4::Align::Center);

        let displayed = std::rc::Rc::new(std::cell::RefCell::new([0.0f32; NUM_BARS]));
        let displayed_draw = displayed.clone();
        let color_draw = self.color.clone();
        area.set_draw_func(move |_, cr, w, h| {
            let values = *displayed_draw.borrow();
            let (red, green, blue) = color_draw
                .lock()
                .map(|g| *g)
                .unwrap_or((0.96, 0.96, 0.97));
            let count = NUM_BARS as f64;
            let gap = 2.5;
            let bar_w = ((w as f64) - gap * (count - 1.0)) / count;
            let max_h = (h as f64) - 2.0;
            let min_h = 3.0;
            let cy = (h as f64) / 2.0;

            cr.set_source_rgba(red, green, blue, 0.95);
            for (i, &v) in values.iter().enumerate() {
                let bh = (min_h + (v as f64) * (max_h - min_h)).clamp(min_h, max_h);
                let x = (i as f64) * (bar_w + gap);
                let y = cy - bh / 2.0;
                let r = (bar_w / 2.0).min(bh / 2.0);

                draw_rounded_rect(cr, x, y, bar_w, bh, r);
                let _ = cr.fill();
            }
        });

        // Vsync-locked frame tick: smoothly interpolates toward the 94Hz PipeWire bars
        // on every compositor frame while active (zero redraws when idle).
        let bars_tick = self.bars.clone();
        let active_tick = self.active.clone();
        area.add_tick_callback(move |area, _| {
            let is_active = active_tick.load(Ordering::Relaxed);
            let target = bars_tick.lock().map(|g| *g).unwrap_or([0.0; NUM_BARS]);
            let mut cur = displayed.borrow_mut();
            let mut changed = false;

            for i in 0..NUM_BARS {
                let dst = if is_active { target[i] } else { 0.0 };
                let alpha = if dst > cur[i] { 0.55 } else { 0.24 };
                let next = cur[i] + (dst - cur[i]) * alpha;
                let next = if next < 0.005 { 0.0 } else { next };
                if (next - cur[i]).abs() > 0.001 {
                    changed = true;
                }
                cur[i] = next;
            }
            drop(cur);

            if (is_active || changed) && area.is_mapped() {
                area.queue_draw();
            }
            glib::ControlFlow::Continue
        });

        area
    }
}

fn goertzel(samples: &[f32], target_freq: f32, sample_rate: f32) -> f32 {
    let n = samples.len() as f32;
    let k = (0.5 + (n * target_freq) / sample_rate).floor();
    let omega = (2.0 * PI * k) / n;
    let coeff = 2.0 * omega.cos();

    let mut q0;
    let mut q1 = 0.0f32;
    let mut q2 = 0.0f32;

    for &s in samples {
        q0 = coeff * q1 - q2 + s;
        q2 = q1;
        q1 = q0;
    }

    let power = q1 * q1 + q2 * q2 - q1 * q2 * coeff;
    (power.max(0.0).sqrt()) / n
}

fn parse_hex_rgb(hex: &str) -> (f64, f64, f64) {
    let h = hex.trim().trim_start_matches('#');
    if h.len() == 6
        && let (Ok(r), Ok(g), Ok(b)) = (
            u8::from_str_radix(&h[0..2], 16),
            u8::from_str_radix(&h[2..4], 16),
            u8::from_str_radix(&h[4..6], 16),
        )
    {
        return (r as f64 / 255.0, g as f64 / 255.0, b as f64 / 255.0);
    }
    (0.96, 0.96, 0.97)
}

fn draw_rounded_rect(cr: &gtk4::cairo::Context, x: f64, y: f64, w: f64, h: f64, r: f64) {
    let deg = std::f64::consts::PI / 180.0;
    cr.new_sub_path();
    cr.arc(x + w - r, y + r, r, -90.0 * deg, 0.0 * deg);
    cr.arc(x + w - r, y + h - r, r, 0.0 * deg, 90.0 * deg);
    cr.arc(x + r, y + h - r, r, 90.0 * deg, 180.0 * deg);
    cr.arc(x + r, y + r, r, 180.0 * deg, 270.0 * deg);
    cr.close_path();
}
