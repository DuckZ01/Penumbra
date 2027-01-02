use gtk4::cairo;
use gtk4::gdk;
use gtk4::glib;
use gtk4::prelude::*;
use std::cell::Cell;
use std::f64::consts::TAU;
use std::fs;
use std::io::Read;
use std::path::PathBuf;
use std::process::{Child, Command, Stdio};
use std::rc::Rc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::{Duration, Instant};

const FRAME_W: i32 = 320;
const FRAME_H: i32 = 240;
const FRAME_BYTES: usize = (FRAME_W as usize) * (FRAME_H as usize) * 4;

#[derive(Clone, Default)]
struct CameraFrameState {
    frame: Option<Vec<u8>>,
    frame_seq: u64,
    error: Option<String>,
}

#[derive(Clone)]
pub struct CameraViews {
    pub page: gtk4::Box,
    stack: gtk4::Stack,
    active: Arc<AtomicBool>,
    retry_flag: Arc<AtomicBool>,
}

impl CameraViews {
    pub fn build() -> Self {
        let active = Arc::new(AtomicBool::new(false));
        let retry_flag = Arc::new(AtomicBool::new(false));
        let shared_frame = Arc::new(Mutex::new(CameraFrameState::default()));

        // Background camera capture worker (ONLY runs gst-launch-1.0 while Camera tab is visible).
        {
            let active_bg = active.clone();
            let retry_bg = retry_flag.clone();
            let frame_bg = shared_frame.clone();
            thread::spawn(move || camera_worker(active_bg, retry_bg, frame_bg));
        }

        let page = gtk4::Box::new(gtk4::Orientation::Vertical, 0);
        page.set_vexpand(true);
        page.set_hexpand(true);
        page.set_valign(gtk4::Align::Fill);
        page.set_halign(gtk4::Align::Fill);

        let stack = gtk4::Stack::new();
        stack.add_css_class("camera-frame");
        stack.set_overflow(gtk4::Overflow::Hidden);
        stack.set_vexpand(true);
        stack.set_hexpand(true);

        // Live preview view: responsive rounded viewport with ContentFit::Cover (no stretching).
        let preview_overlay = gtk4::Overlay::new();
        preview_overlay.set_hexpand(true);
        preview_overlay.set_vexpand(true);
        preview_overlay.set_halign(gtk4::Align::Fill);
        preview_overlay.set_valign(gtk4::Align::Fill);
        preview_overlay.set_overflow(gtk4::Overflow::Hidden);

        let picture = gtk4::Picture::new();
        picture.set_content_fit(gtk4::ContentFit::Cover);
        picture.set_hexpand(true);
        picture.set_vexpand(true);
        preview_overlay.set_child(Some(&picture));

        // Loading view: crisp 60fps Cairo arc spinner + status caption (0% CPU when hidden).
        let loading_box = gtk4::Box::new(gtk4::Orientation::Vertical, 10);
        loading_box.set_halign(gtk4::Align::Center);
        loading_box.set_valign(gtk4::Align::Center);
        let spinner = build_loading_spinner();
        let loading_lbl = gtk4::Label::new(Some("Starting camera…"));
        loading_lbl.add_css_class("placeholder-body");
        loading_box.append(&spinner);
        loading_box.append(&loading_lbl);

        // Error view (when no camera exists or stream fails).
        let error_box = gtk4::Box::new(gtk4::Orientation::Vertical, 6);
        error_box.set_halign(gtk4::Align::Center);
        error_box.set_valign(gtk4::Align::Center);
        let err_icon = gtk4::Image::from_icon_name("camera-disabled-symbolic");
        err_icon.set_pixel_size(26);
        err_icon.add_css_class("camera-error-icon");
        let err_title = gtk4::Label::new(Some("Camera Error"));
        err_title.add_css_class("placeholder-title");
        let err_detail = gtk4::Label::new(Some("Unable to access webcam"));
        err_detail.add_css_class("placeholder-body");
        err_detail.set_wrap(true);
        err_detail.set_justify(gtk4::Justification::Center);
        let retry_btn = gtk4::Button::with_label("Retry");
        retry_btn.add_css_class("pill-btn");

        error_box.append(&err_icon);
        error_box.append(&err_title);
        error_box.append(&err_detail);
        error_box.append(&retry_btn);

        stack.add_named(&loading_box, Some("loading"));
        stack.add_named(&preview_overlay, Some("preview"));
        stack.add_named(&error_box, Some("error"));
        stack.set_visible_child_name("loading");
        page.append(&stack);

        {
            let retry_flag = retry_flag.clone();
            let frame_reset = shared_frame.clone();
            let stack = stack.clone();
            retry_btn.connect_clicked(move |_| {
                if let Ok(mut g) = frame_reset.lock() {
                    g.error = None;
                }
                stack.set_visible_child_name("loading");
                retry_flag.store(true, Ordering::Relaxed);
            });
        }

        // UI frame poller (~24fps only when camera tab is active).
        {
            let active_ui = active.clone();
            let frame_ui = shared_frame.clone();
            let stack_weak = stack.downgrade();
            let pic_weak = picture.downgrade();
            let err_weak = err_detail.downgrade();
            let mut last_seq = 0u64;

            glib::timeout_add_local(Duration::from_millis(42), move || {
                let (Some(stack), Some(pic), Some(err_lbl)) = (
                    stack_weak.upgrade(),
                    pic_weak.upgrade(),
                    err_weak.upgrade(),
                ) else {
                    return glib::ControlFlow::Break;
                };

                if !active_ui.load(Ordering::Relaxed) {
                    return glib::ControlFlow::Continue;
                }

                let (maybe_err, maybe_frame) = if let Ok(g) = frame_ui.lock() {
                    if let Some(ref e) = g.error {
                        (Some(e.clone()), None)
                    } else if g.frame_seq != last_seq {
                        last_seq = g.frame_seq;
                        (None, g.frame.clone())
                    } else {
                        (None, None)
                    }
                } else {
                    (None, None)
                };

                if let Some(err) = maybe_err {
                    err_lbl.set_text(&err);
                    stack.set_visible_child_name("error");
                } else if let Some(raw) = maybe_frame {
                    let bytes = glib::Bytes::from_owned(raw);
                    let tex = gdk::MemoryTexture::new(
                        FRAME_W,
                        FRAME_H,
                        gdk::MemoryFormat::R8g8b8a8,
                        &bytes,
                        (FRAME_W * 4) as usize,
                    );
                    pic.set_paintable(Some(&tex));
                    stack.set_visible_child_name("preview");
                }

                glib::ControlFlow::Continue
            });
        }

        Self {
            page,
            stack,
            active,
            retry_flag,
        }
    }

    pub fn set_active(&self, on: bool) {
        let was = self.active.swap(on, Ordering::Relaxed);
        if on && !was {
            self.stack.set_visible_child_name("loading");
            self.retry_flag.store(true, Ordering::Relaxed);
        } else if !on && was {
            self.stack.set_visible_child_name("loading");
        }
    }
}

fn build_loading_spinner() -> gtk4::DrawingArea {
    let area = gtk4::DrawingArea::new();
    area.set_size_request(24, 24);
    area.set_halign(gtk4::Align::Center);
    area.set_valign(gtk4::Align::Center);

    let started = Instant::now();
    let angle = Rc::new(Cell::new(0.0f64));

    {
        let angle = angle.clone();
        area.set_draw_func(move |_, cr, w, h| {
            let cx = w as f64 * 0.5;
            let cy = h as f64 * 0.5;
            let r = (w.min(h) as f64 * 0.5) - 2.5;
            let a = angle.get();

            // Subtle track ring
            cr.set_line_width(2.0);
            cr.set_source_rgba(1.0, 1.0, 1.0, 0.14);
            cr.arc(cx, cy, r, 0.0, TAU);
            let _ = cr.stroke();

            // Smooth round-capped rotating arc
            cr.set_line_cap(cairo::LineCap::Round);
            cr.set_source_rgba(0.95, 0.95, 0.97, 0.86);
            cr.arc(cx, cy, r, a, a + TAU * 0.28);
            let _ = cr.stroke();
        });
    }

    {
        let angle = angle.clone();
        area.add_tick_callback(move |a, _| {
            if a.is_mapped() {
                angle.set((started.elapsed().as_secs_f64() * 1.15 * TAU) % TAU);
                a.queue_draw();
            }
            glib::ControlFlow::Continue
        });
    }

    area
}

fn camera_worker(
    active: Arc<AtomicBool>,
    retry: Arc<AtomicBool>,
    shared: Arc<Mutex<CameraFrameState>>,
) {
    let mut child: Option<Child> = None;
    let mut buf = vec![0u8; FRAME_BYTES];
    let mut failed_until_retry = false;

    loop {
        if !active.load(Ordering::Relaxed) {
            if let Some(mut c) = child.take() {
                let _ = c.kill();
                let _ = c.wait();
            }
            failed_until_retry = false;
            thread::sleep(Duration::from_millis(120));
            continue;
        }

        if retry.swap(false, Ordering::Relaxed) {
            if let Some(mut c) = child.take() {
                let _ = c.kill();
                let _ = c.wait();
            }
            failed_until_retry = false;
            if let Ok(mut g) = shared.lock() {
                g.error = None;
            }
        }

        if failed_until_retry {
            thread::sleep(Duration::from_millis(150));
            continue;
        }

        if child.is_none() {
            let Some(dev_path) = detect_webcam_device() else {
                set_error(&shared, "No webcam device detected on this machine.");
                failed_until_retry = true;
                continue;
            };

            let dev_arg = format!("device={}", dev_path.display());
            let mut cmd = Command::new("gst-launch-1.0");
            cmd.args([
                    "-q",
                    "v4l2src",
                    &dev_arg,
                    "!",
                    "videoconvert",
                    "!",
                    "videoflip",
                    "method=horizontal-flip",
                    "!",
                    "videoscale",
                    "!",
                    &format!(
                        "video/x-raw,format=RGBA,width={FRAME_W},height={FRAME_H},framerate=24/1"
                    ),
                    "!",
                    "fdsink",
                    "fd=1",
                ])
                .stdout(Stdio::piped())
                .stderr(Stdio::null());
            crate::process::die_with_parent(&mut cmd);
            let spawned = cmd.spawn();

            match spawned {
                Ok(c) => child = Some(c),
                Err(_) => {
                    set_error(
                        &shared,
                        "Could not start GStreamer (gst-launch-1.0 missing).",
                    );
                    failed_until_retry = true;
                    continue;
                }
            }
        }

        let read_ok = if let Some(ref mut c) = child {
            if let Some(ref mut out) = c.stdout {
                out.read_exact(&mut buf).is_ok()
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
            if active.load(Ordering::Relaxed) {
                set_error(
                    &shared,
                    "Camera stream failed to open or is busy in another app.",
                );
                failed_until_retry = true;
            }
            continue;
        }

        if let Ok(mut g) = shared.lock() {
            g.error = None;
            g.frame = Some(buf.clone());
            g.frame_seq = g.frame_seq.wrapping_add(1);
        }
    }
}

fn set_error(shared: &Arc<Mutex<CameraFrameState>>, msg: &str) {
    if let Ok(mut g) = shared.lock() {
        g.error = Some(msg.to_string());
    }
}

/// Finds the primary webcam `/dev/video*` node, preferring Apple Silicon `apple-isp`
/// and skipping hardware codecs/scalers/Desk View.
fn detect_webcam_device() -> Option<PathBuf> {
    let entries = fs::read_dir("/sys/class/video4linux").ok()?;
    let mut best: Option<(i32, PathBuf)> = None;

    for entry in entries.flatten() {
        let dev_name = entry.file_name().to_string_lossy().into_owned();
        if !dev_name.starts_with("video") {
            continue;
        }
        let name_path = entry.path().join("name");
        let label = fs::read_to_string(name_path)
            .unwrap_or_default()
            .trim()
            .to_lowercase();

        // Skip non-camera V4L2 M2M/codec devices.
        if label.contains("jpeg")
            || label.contains("scaler")
            || label.contains("ave")
            || label.contains("avd")
            || label.contains("desk view")
        {
            continue;
        }

        let score = if label.contains("apple-isp") || label.contains("facetime") {
            100
        } else if label.contains("camera") || label.contains("webcam") || label.contains("uvc") {
            80
        } else {
            10
        };

        let dev_path = PathBuf::from(format!("/dev/{dev_name}"));
        if dev_path.exists() {
            if best.as_ref().is_none_or(|(s, _)| score > *s) {
                best = Some((score, dev_path));
            }
        }
    }

    best.map(|(_, p)| p)
}
