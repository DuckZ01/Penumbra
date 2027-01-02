use gtk4::glib;
use gtk4::prelude::*;
use serde::{Deserialize, Serialize};
use std::cell::{Cell, RefCell};
use std::collections::HashMap;
use std::fs;
use std::io::Write;
use std::path::PathBuf;
use std::process::{Command, Stdio};
use std::rc::Rc;
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::Duration;
use zbus::blocking::{Connection, Proxy};
use zbus::zvariant::{OwnedObjectPath, OwnedValue, Value};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
struct Rgb {
    r: u8,
    g: u8,
    b: u8,
}

impl Rgb {
    fn hex(&self) -> String {
        format!("#{:02x}{:02x}{:02x}", self.r, self.g, self.b)
    }

    fn rgb_css(&self) -> String {
        format!("rgb({}, {}, {})", self.r, self.g, self.b)
    }

    fn rgb_compact(&self) -> String {
        format!("{}, {}, {}", self.r, self.g, self.b)
    }

    fn hsl_values(&self) -> (i32, i32, i32) {
        let r = self.r as f64 / 255.0;
        let g = self.g as f64 / 255.0;
        let b = self.b as f64 / 255.0;
        let max = r.max(g).max(b);
        let min = r.min(g).min(b);
        let l = (max + min) / 2.0;
        let d = max - min;
        let (h, s) = if d.abs() < 1e-6 {
            (0.0, 0.0)
        } else {
            let s = if l > 0.5 {
                d / (2.0 - max - min)
            } else {
                d / (max + min)
            };
            let mut h = if (max - r).abs() < 1e-6 {
                (g - b) / d + if g < b { 6.0 } else { 0.0 }
            } else if (max - g).abs() < 1e-6 {
                (b - r) / d + 2.0
            } else {
                (r - g) / d + 4.0
            };
            h *= 60.0;
            (h, s)
        };
        (
            h.round() as i32,
            (s * 100.0).round() as i32,
            (l * 100.0).round() as i32,
        )
    }

    fn hsl_css(&self) -> String {
        let (h, s, l) = self.hsl_values();
        format!("hsl({h}, {s}%, {l}%)")
    }

    fn hsl_compact(&self) -> String {
        let (h, s, l) = self.hsl_values();
        format!("{h}° {s}% {l}%")
    }

    fn relative_luminance(&self) -> f64 {
        let lin = |c: u8| {
            let v = c as f64 / 255.0;
            if v <= 0.03928 {
                v / 12.92
            } else {
                ((v + 0.055) / 1.055).powf(2.4)
            }
        };
        0.2126 * lin(self.r) + 0.7152 * lin(self.g) + 0.0722 * lin(self.b)
    }

    fn contrast_on_black(&self) -> f64 {
        (self.relative_luminance() + 0.05) / 0.05
    }

    fn contrast_on_white(&self) -> f64 {
        1.05 / (self.relative_luminance() + 0.05)
    }

    fn contrast_summary(&self) -> String {
        format!(
            "{:.1}:1 black · {:.1}:1 white",
            self.contrast_on_black(),
            self.contrast_on_white()
        )
    }
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
struct ColorStore {
    recent: Vec<Rgb>,
}

#[derive(Clone)]
pub struct ColorPickerViews {
    pub page: gtk4::Box,
    current: Rc<RefCell<Rgb>>,
    recent: Rc<RefCell<Vec<Rgb>>>,
    glow_provider: gtk4::CssProvider,
    swatch_area: gtk4::DrawingArea,
    hex_label: gtk4::Label,
    status_label: gtk4::Label,
    hex_val_label: gtk4::Label,
    rgb_val_label: gtk4::Label,
    hsl_val_label: gtk4::Label,
    recent_row: gtk4::Box,
    on_pick_start: Rc<RefCell<Option<Rc<dyn Fn()>>>>,
    on_pick_done: Rc<RefCell<Option<Rc<dyn Fn()>>>>,
}

impl ColorPickerViews {
    pub fn build() -> Self {
        let mut recent_loaded = load_colors();
        let initial = recent_loaded
            .first()
            .copied()
            .unwrap_or(Rgb { r: 59, g: 130, b: 246 });
        if recent_loaded.is_empty() {
            recent_loaded.push(initial);
        }

        let current = Rc::new(RefCell::new(initial));
        let recent = Rc::new(RefCell::new(recent_loaded));
        let picked_channel: Arc<Mutex<Option<Rgb>>> = Arc::new(Mutex::new(None));

        let glow_provider = gtk4::CssProvider::new();
        if let Some(display) = gtk4::gdk::Display::default() {
            gtk4::style_context_add_provider_for_display(
                &display,
                &glow_provider,
                gtk4::STYLE_PROVIDER_PRIORITY_APPLICATION + 1,
            );
        }

        let page = gtk4::Box::new(gtk4::Orientation::Vertical, 0);
        page.set_vexpand(true);
        page.set_hexpand(true);
        page.set_valign(gtk4::Align::Fill);
        page.set_halign(gtk4::Align::Fill);

        // Sits directly on the pitch-black island canvas with a subtle ambient glow behind the swatch.
        let card = gtk4::Box::new(gtk4::Orientation::Horizontal, 14);
        card.add_css_class("color-card");
        card.set_vexpand(true);
        card.set_hexpand(true);
        card.set_valign(gtk4::Align::Fill);

        let swatch_area = gtk4::DrawingArea::new();
        swatch_area.set_size_request(184, 184);
        swatch_area.set_vexpand(false);
        swatch_area.set_valign(gtk4::Align::Center);
        {
            let cur = current.clone();
            swatch_area.set_draw_func(move |_, cr, w, h| {
                let c = *cur.borrow();
                let wf = w as f64;
                let hf = h as f64;
                let r = 15.0;

                // Main color fill
                draw_rounded_rect(cr, 0.5, 0.5, wf - 1.0, hf - 1.0, r);
                cr.set_source_rgba(
                    c.r as f64 / 255.0,
                    c.g as f64 / 255.0,
                    c.b as f64 / 255.0,
                    1.0,
                );
                let _ = cr.fill();

                // Subtle machined inner hairline so very dark swatches stay crisp against #000000
                draw_rounded_rect(cr, 0.5, 0.5, wf - 1.0, hf - 1.0, r);
                cr.set_source_rgba(1.0, 1.0, 1.0, 0.16);
                cr.set_line_width(1.0);
                let _ = cr.stroke();
            });
        }

        let right_col = gtk4::Box::new(gtk4::Orientation::Vertical, 14);
        right_col.set_hexpand(true);
        right_col.set_vexpand(true);
        right_col.set_valign(gtk4::Align::Center);

        // Top row: Hex readout + contrast metric + Pick Color button.
        let top_row = gtk4::Box::new(gtk4::Orientation::Horizontal, 8);
        top_row.set_hexpand(true);

        let info_col = gtk4::Box::new(gtk4::Orientation::Vertical, 2);
        info_col.set_hexpand(true);
        info_col.set_valign(gtk4::Align::Center);

        let hex_label = gtk4::Label::new(Some(&initial.hex().to_uppercase()));
        hex_label.add_css_class("color-hex-title");
        apply_tabular_nums(&hex_label);
        hex_label.set_halign(gtk4::Align::Start);

        let status_label = gtk4::Label::new(Some(&initial.contrast_summary()));
        status_label.add_css_class("color-status");
        apply_tabular_nums(&status_label);
        status_label.set_halign(gtk4::Align::Start);
        status_label.set_ellipsize(gtk4::pango::EllipsizeMode::End);

        info_col.append(&hex_label);
        info_col.append(&status_label);

        let pick_btn = gtk4::Button::new();
        pick_btn.add_css_class("color-pick-btn");
        pick_btn.set_valign(gtk4::Align::Center);
        let pick_inner = gtk4::Box::new(gtk4::Orientation::Horizontal, 6);
        let pick_icon = gtk4::Image::from_icon_name("color-select-symbolic");
        pick_icon.set_pixel_size(13);
        let pick_lbl = gtk4::Label::new(Some("Pick"));
        pick_inner.append(&pick_icon);
        pick_inner.append(&pick_lbl);
        pick_btn.set_child(Some(&pick_inner));

        top_row.append(&info_col);
        top_row.append(&pick_btn);

        // Middle row: one-click live value chips (HEX / RGB / HSL).
        let copy_row = gtk4::Box::new(gtk4::Orientation::Horizontal, 6);
        copy_row.set_homogeneous(false);
        copy_row.set_hexpand(true);

        let (copy_hex_btn, hex_tag_label, hex_val_label) =
            build_format_chip("HEX", &initial.hex().to_uppercase());
        let (copy_rgb_btn, rgb_tag_label, rgb_val_label) =
            build_format_chip("RGB", &initial.rgb_compact());
        let (copy_hsl_btn, hsl_tag_label, hsl_val_label) =
            build_format_chip("HSL", &initial.hsl_compact());
        copy_hex_btn.set_hexpand(true);
        copy_rgb_btn.set_hexpand(true);
        copy_hsl_btn.set_hexpand(true);

        copy_row.append(&copy_hex_btn);
        copy_row.append(&copy_rgb_btn);
        copy_row.append(&copy_hsl_btn);

        // Bottom row: labeled Recent picked swatches.
        let recent_section = gtk4::Box::new(gtk4::Orientation::Vertical, 6);
        let recent_lbl = gtk4::Label::new(Some("RECENT"));
        recent_lbl.add_css_class("color-section-lbl");
        recent_lbl.set_halign(gtk4::Align::Start);

        let recent_row = gtk4::Box::new(gtk4::Orientation::Horizontal, 8);
        recent_row.set_halign(gtk4::Align::Start);
        recent_row.set_valign(gtk4::Align::Center);

        recent_section.append(&recent_lbl);
        recent_section.append(&recent_row);

        right_col.append(&top_row);
        right_col.append(&copy_row);
        right_col.append(&recent_section);

        card.append(&swatch_area);
        card.append(&right_col);
        page.append(&card);

        let views = Self {
            page,
            current,
            recent,
            glow_provider,
            swatch_area,
            hex_label,
            status_label,
            hex_val_label,
            rgb_val_label,
            hsl_val_label,
            recent_row,
            on_pick_start: Rc::new(RefCell::new(None)),
            on_pick_done: Rc::new(RefCell::new(None)),
        };

        views.apply_glow(initial);

        // Wire Pick button (retracts notch immediately, picks a pixel via niri / hyprpicker /
        // XDG Desktop Portal on a background thread, then re-expands to Color Picker once picked).
        {
            let ch = picked_channel.clone();
            let v = views.clone();
            pick_btn.connect_clicked(move |_| {
                v.status_label.set_text("Click any pixel on screen…");
                if let Some(cb) = v.on_pick_start.borrow().as_ref() {
                    cb();
                }
                let ch_bg = ch.clone();
                thread::spawn(move || {
                    if let Some(rgb) = pick_screen_color() {
                        copy_to_clipboard(&rgb.hex());
                        if let Ok(mut slot) = ch_bg.lock() {
                            *slot = Some(rgb);
                        }
                    }
                });
            });
        }

        // Poll picked channel lightly (120ms, no-op unless a color just arrived).
        {
            let ch = picked_channel.clone();
            let v = views.clone();
            glib::timeout_add_local(Duration::from_millis(120), move || {
                let maybe = ch.lock().ok().and_then(|mut g| g.take());
                if let Some(rgb) = maybe {
                    v.select_color(rgb, true);
                    v.flash_status(&format!("Picked & copied {}", rgb.hex()));
                    if let Some(cb) = v.on_pick_done.borrow().as_ref() {
                        cb();
                    }
                }
                glib::ControlFlow::Continue
            });
        }

        // Wire Copy HEX / RGB / HSL buttons with tactile per-chip `COPIED` flash.
        {
            let v = views.clone();
            let btn_cb = copy_hex_btn.clone();
            let tag_cb = hex_tag_label.clone();
            let seq = Rc::new(Cell::new(0u64));
            copy_hex_btn.connect_clicked(move |_| {
                let s = v.current.borrow().hex();
                if copy_to_clipboard(&s) {
                    v.flash_status(&format!("Copied {s}"));
                    flash_chip(&btn_cb, &tag_cb, "HEX", &seq);
                }
            });
        }
        {
            let v = views.clone();
            let btn_cb = copy_rgb_btn.clone();
            let tag_cb = rgb_tag_label.clone();
            let seq = Rc::new(Cell::new(0u64));
            copy_rgb_btn.connect_clicked(move |_| {
                let s = v.current.borrow().rgb_css();
                if copy_to_clipboard(&s) {
                    v.flash_status(&format!("Copied {s}"));
                    flash_chip(&btn_cb, &tag_cb, "RGB", &seq);
                }
            });
        }
        {
            let v = views.clone();
            let btn_cb = copy_hsl_btn.clone();
            let tag_cb = hsl_tag_label.clone();
            let seq = Rc::new(Cell::new(0u64));
            copy_hsl_btn.connect_clicked(move |_| {
                let s = v.current.borrow().hsl_css();
                if copy_to_clipboard(&s) {
                    v.flash_status(&format!("Copied {s}"));
                    flash_chip(&btn_cb, &tag_cb, "HSL", &seq);
                }
            });
        }

        views.rebuild_recent();
        views
    }

    pub fn set_on_pick_callbacks<FStart, FDone>(&self, on_start: FStart, on_done: FDone)
    where
        FStart: Fn() + 'static,
        FDone: Fn() + 'static,
    {
        *self.on_pick_start.borrow_mut() = Some(Rc::new(on_start));
        *self.on_pick_done.borrow_mut() = Some(Rc::new(on_done));
    }

    fn apply_glow(&self, rgb: Rgb) {
        // Elliptical Media-style ambient wash centered along the swatch's right edge so the
        // picked color blooms softly across the readout/chips while fading cleanly to 0 before any edge.
        let (r, g, b) = (rgb.r, rgb.g, rgb.b);
        let css = format!(
            ".color-card {{\n    background: radial-gradient(ellipse 46% 50% at 44% 50%, rgba({r}, {g}, {b}, 0.28) 0%, rgba({r}, {g}, {b}, 0.13) 48%, rgba({r}, {g}, {b}, 0.03) 76%, rgba(0, 0, 0, 0) 100%);\n}}\n"
        );
        self.glow_provider.load_from_string(&css);
    }

    fn select_color(&self, rgb: Rgb, record: bool) {
        *self.current.borrow_mut() = rgb;
        let hex_up = rgb.hex().to_uppercase();
        self.hex_label.set_text(&hex_up);
        self.hex_val_label.set_text(&hex_up);
        self.rgb_val_label.set_text(&rgb.rgb_compact());
        self.hsl_val_label.set_text(&rgb.hsl_compact());
        self.status_label.set_text(&rgb.contrast_summary());
        self.apply_glow(rgb);
        self.swatch_area.queue_draw();

        if record {
            let mut list = self.recent.borrow_mut();
            list.retain(|&c| c != rgb);
            list.insert(0, rgb);
            list.truncate(8);
            save_colors(&list);
        }
        self.rebuild_recent();
    }

    fn flash_status(&self, msg: &str) {
        self.status_label.set_text(msg);
        let lbl = self.status_label.clone();
        let cur = self.current.clone();
        glib::timeout_add_local_once(Duration::from_millis(1800), move || {
            let c = *cur.borrow();
            lbl.set_text(&c.contrast_summary());
        });
    }

    fn rebuild_recent(&self) {
        while let Some(child) = self.recent_row.first_child() {
            self.recent_row.remove(&child);
        }

        let active = *self.current.borrow();
        let list = self.recent.borrow().clone();
        for rgb in list {
            let area = gtk4::DrawingArea::new();
            area.set_size_request(22, 22);
            let is_sel = rgb == active;
            area.set_draw_func(move |_, cr, w, h| {
                let cx = w as f64 / 2.0;
                let cy = h as f64 / 2.0;
                let radius = (w.min(h) as f64 / 2.0) - if is_sel { 3.0 } else { 1.5 };
                cr.arc(cx, cy, radius, 0.0, std::f64::consts::TAU);
                cr.set_source_rgba(
                    rgb.r as f64 / 255.0,
                    rgb.g as f64 / 255.0,
                    rgb.b as f64 / 255.0,
                    1.0,
                );
                let _ = cr.fill();
                // Subtle hairline around each recent dot so dark swatches remain visible.
                cr.arc(cx, cy, radius, 0.0, std::f64::consts::TAU);
                cr.set_source_rgba(1.0, 1.0, 1.0, 0.16);
                cr.set_line_width(1.0);
                let _ = cr.stroke();
                if is_sel {
                    cr.arc(cx, cy, (w.min(h) as f64 / 2.0) - 1.0, 0.0, std::f64::consts::TAU);
                    cr.set_source_rgba(1.0, 1.0, 1.0, 0.92);
                    cr.set_line_width(1.5);
                    let _ = cr.stroke();
                }
            });

            let btn = gtk4::Button::new();
            btn.add_css_class("color-recent-btn");
            btn.set_child(Some(&area));
            btn.set_tooltip_text(Some(&rgb.hex()));
            {
                let v = self.clone();
                btn.connect_clicked(move |_| {
                    v.select_color(rgb, false);
                    if copy_to_clipboard(&rgb.hex()) {
                        v.flash_status(&format!("Copied {}", rgb.hex()));
                    }
                });
            }
            self.recent_row.append(&btn);
        }
    }
}

/// Compositor-agnostic screen color picker:
/// 1. `niri msg pick-color` (when running on Niri)
/// 2. `hyprpicker -n` (Hyprland / Sway / wlroots if installed)
/// 3. XDG Desktop Portal `org.freedesktop.portal.Screenshot.PickColor` (KDE, COSMIC, Sway, etc.)
fn pick_screen_color() -> Option<Rgb> {
    if std::env::var_os("NIRI_SOCKET").is_some()
        && let Some(rgb) = run_cli_picker("niri", &["msg", "pick-color"])
    {
        return Some(rgb);
    }
    if let Some(rgb) = run_cli_picker("hyprpicker", &["-n"]) {
        return Some(rgb);
    }
    run_portal_pick_color()
}

fn run_cli_picker(bin: &str, args: &[&str]) -> Option<Rgb> {
    let out = Command::new(bin).args(args).output().ok()?;
    if !out.status.success() {
        return None;
    }
    let text = String::from_utf8_lossy(&out.stdout);
    for line in text.lines() {
        if let Some(pos) = line.find('#') {
            let hex = &line[pos + 1..];
            if hex.len() >= 6
                && let (Ok(r), Ok(g), Ok(b)) = (
                    u8::from_str_radix(&hex[0..2], 16),
                    u8::from_str_radix(&hex[2..4], 16),
                    u8::from_str_radix(&hex[4..6], 16),
                )
            {
                return Some(Rgb { r, g, b });
            }
        }
    }
    None
}

fn run_portal_pick_color() -> Option<Rgb> {
    let conn = Connection::session().ok()?;
    let proxy = Proxy::new(
        &conn,
        "org.freedesktop.portal.Desktop",
        "/org/freedesktop/portal/desktop",
        "org.freedesktop.portal.Screenshot",
    )
    .ok()?;
    let options: HashMap<&str, Value<'_>> = HashMap::new();
    let req_path: OwnedObjectPath = proxy.call("PickColor", &("", options)).ok()?;
    let req_proxy = Proxy::new(
        &conn,
        "org.freedesktop.portal.Desktop",
        req_path,
        "org.freedesktop.portal.Request",
    )
    .ok()?;
    let mut signals = req_proxy.receive_signal("Response").ok()?;
    let msg = signals.next()?;
    let (code, results): (u32, HashMap<String, OwnedValue>) = msg.body().deserialize().ok()?;
    if code != 0 {
        return None;
    }
    let color_val = results.get("color")?;
    let (r, g, b): (f64, f64, f64) = color_val.try_clone().ok()?.try_into().ok()?;
    Some(Rgb {
        r: (r.clamp(0.0, 1.0) * 255.0).round() as u8,
        g: (g.clamp(0.0, 1.0) * 255.0).round() as u8,
        b: (b.clamp(0.0, 1.0) * 255.0).round() as u8,
    })
}

fn copy_to_clipboard(text: &str) -> bool {
    let Ok(mut child) = Command::new("wl-copy")
        .stdin(Stdio::piped())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
    else {
        return false;
    };
    if let Some(mut stdin) = child.stdin.take() {
        let _ = stdin.write_all(text.as_bytes());
    }
    let _ = child.wait();
    true
}

fn colors_path() -> PathBuf {
    let mut dir = dirs::config_dir().unwrap_or_else(|| PathBuf::from("."));
    dir.push("penumbra");
    dir.push("colors.toml");
    dir
}

fn load_colors() -> Vec<Rgb> {
    let path = colors_path();
    fs::read_to_string(path)
        .ok()
        .and_then(|raw| toml::from_str::<ColorStore>(&raw).ok())
        .map(|s| s.recent)
        .unwrap_or_default()
}

fn save_colors(recent: &[Rgb]) {
    let path = colors_path();
    if let Some(parent) = path.parent() {
        let _ = fs::create_dir_all(parent);
    }
    let store = ColorStore {
        recent: recent.to_vec(),
    };
    if let Ok(raw) = toml::to_string_pretty(&store) {
        let _ = fs::write(path, raw);
    }
}

fn build_format_chip(tag: &str, value: &str) -> (gtk4::Button, gtk4::Label, gtk4::Label) {
    let btn = gtk4::Button::new();
    btn.add_css_class("color-chip-btn");
    btn.set_tooltip_text(Some(&format!("Copy {tag}")));

    let vbox = gtk4::Box::new(gtk4::Orientation::Vertical, 2);
    vbox.set_halign(gtk4::Align::Start);
    vbox.set_valign(gtk4::Align::Center);

    let tag_lbl = gtk4::Label::new(Some(tag));
    tag_lbl.add_css_class("color-chip-tag");
    tag_lbl.set_halign(gtk4::Align::Start);

    let val_lbl = gtk4::Label::new(Some(value));
    val_lbl.add_css_class("color-chip-val");
    apply_tabular_nums(&val_lbl);
    val_lbl.set_halign(gtk4::Align::Start);

    vbox.append(&tag_lbl);
    vbox.append(&val_lbl);
    btn.set_child(Some(&vbox));
    (btn, tag_lbl, val_lbl)
}

fn flash_chip(
    btn: &gtk4::Button,
    tag_lbl: &gtk4::Label,
    orig_tag: &'static str,
    seq: &Rc<Cell<u64>>,
) {
    let token = seq.get().wrapping_add(1);
    seq.set(token);
    btn.add_css_class("copied");
    tag_lbl.set_text("COPIED");

    let btn_r = btn.clone();
    let tag_r = tag_lbl.clone();
    let seq_r = seq.clone();
    glib::timeout_add_local_once(Duration::from_millis(1100), move || {
        if seq_r.get() == token {
            btn_r.remove_css_class("copied");
            tag_r.set_text(orig_tag);
        }
    });
}

fn apply_tabular_nums(label: &gtk4::Label) {
    let attrs = gtk4::pango::AttrList::new();
    attrs.insert(gtk4::pango::AttrFontFeatures::new("tnum"));
    label.set_attributes(Some(&attrs));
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
