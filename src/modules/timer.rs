use gtk4::cairo;
use gtk4::glib;
use gtk4::prelude::*;
use std::cell::RefCell;
use std::f32::consts::PI;
use std::io::Write;
use std::process::{Command, Stdio};
use std::rc::Rc;
use std::thread;
use std::time::{Duration, Instant};

struct TimerState {
    // Countdown timer state
    set_mins: u64,
    set_secs: u64,
    total_secs: u64,
    remaining_secs: u64,
    timer_running: bool,
    timer_finished: bool,
    // Stopwatch state
    sw_accum_ms: u64,
    sw_started_at: Option<Instant>,
    sw_splits: Vec<u64>,
}

impl TimerState {
    fn configured_secs(&self) -> u64 {
        self.set_mins * 60 + self.set_secs
    }

    fn is_countdown_active(&self) -> bool {
        self.timer_running
            || self.timer_finished
            || (self.total_secs > 0 && self.remaining_secs > 0 && self.remaining_secs < self.total_secs)
    }

    fn sw_elapsed_ms(&self) -> u64 {
        let extra = self
            .sw_started_at
            .map(|t| t.elapsed().as_millis() as u64)
            .unwrap_or(0);
        self.sw_accum_ms + extra
    }

    fn sw_running(&self) -> bool {
        self.sw_started_at.is_some()
    }
}

/// Continuous physics state for an Apple-style linear freespin drum wheel (0..=max_val).
struct WheelPhys {
    pos: f64,
    vel: f64,
    max_val: f64,
    dragging: bool,
    scrolling: bool,
    drag_start_pos: f64,
    drag_last_y: f64,
    drag_moved: f64,
    last_input_at: Instant,
    last_tick_at: Instant,
    snap_target: Option<f64>,
    committed: u64,
}

impl WheelPhys {
    fn new(max_val: u64) -> Self {
        let now = Instant::now();
        Self {
            pos: 0.0,
            vel: 0.0,
            max_val: max_val as f64,
            dragging: false,
            scrolling: false,
            drag_start_pos: 0.0,
            drag_last_y: 0.0,
            drag_moved: 0.0,
            last_input_at: now,
            last_tick_at: now,
            snap_target: None,
            committed: 0,
        }
    }

    fn clamp_rubber(&self, raw: f64) -> f64 {
        // Gentle rubber-band overscroll past 0 or max_val, never wrapping around.
        if raw < 0.0 {
            let over = -raw;
            -(over / (1.0 + over * 3.2)).min(0.28)
        } else if raw > self.max_val {
            let over = raw - self.max_val;
            self.max_val + (over / (1.0 + over * 3.2)).min(0.28)
        } else {
            raw
        }
    }

    fn current_int(&self) -> u64 {
        self.pos.round().clamp(0.0, self.max_val) as u64
    }
}

#[derive(Clone)]
struct DrumWheel {
    area: gtk4::DrawingArea,
    phys: Rc<RefCell<WheelPhys>>,
}

impl DrumWheel {
    fn build<F: Fn(u64) + 'static>(max_val: u64, on_change: F) -> Self {
        let on_change = Rc::new(on_change);
        let phys = Rc::new(RefCell::new(WheelPhys::new(max_val)));
        let font_family = detect_ui_font_family();

        let area = gtk4::DrawingArea::new();
        area.add_css_class("wheel-canvas");
        area.set_size_request(104, 110);
        area.set_vexpand(true);
        area.set_halign(gtk4::Align::Center);
        area.set_valign(gtk4::Align::Fill);
        area.set_cursor_from_name(Some("ns-resize"));

        // 60fps cylindrical perspective renderer in pure Cairo.
        {
            let phys = phys.clone();
            let family = font_family.clone();
            area.set_draw_func(move |_, cr, w, h| {
                let (pos, max_v) = {
                    let p = phys.borrow();
                    (p.pos, p.max_val as i64)
                };
                let cx = w as f64 * 0.5;
                let cy = h as f64 * 0.5;
                let start = ((pos.floor() as i64) - 3).max(0);
                let end = ((pos.ceil() as i64) + 3).min(max_v);

                for n in start..=end {
                    let d = (n as f64) - pos;
                    let ad = d.abs();
                    if ad > 2.55 {
                        continue;
                    }

                    // Smooth cylindrical curve: keeps ±1 cleanly outside the 40px center band.
                    let radius = (h as f64 * 0.54).clamp(58.0, 68.0);
                    let y = cy + (d * 0.48).sin() * radius;
                    let center_t = (-d * d * 1.65).exp();
                    let font_size = 12.5 + 22.5 * center_t;
                    let edge_fade = (1.0 - (ad / 2.65).powf(2.8)).clamp(0.0, 1.0);
                    let alpha = (0.16 + 0.82 * center_t) * edge_fade;
                    if alpha < 0.015 {
                        continue;
                    }
                    let y_scale = (d * 0.36).cos().clamp(0.68, 1.0);

                    let weight = if ad < 0.55 {
                        cairo::FontWeight::Bold
                    } else {
                        cairo::FontWeight::Normal
                    };

                    let _ = cr.save();
                    cr.translate(cx, y);
                    cr.scale(1.0, y_scale);
                    cr.select_font_face(&family, cairo::FontSlant::Normal, weight);
                    cr.set_font_size(font_size);
                    cr.set_source_rgba(0.97, 0.97, 0.99, alpha);

                    // Draw each digit in a fixed tabular slot so numbers never wobble horizontally.
                    let Ok(ext0) = cr.text_extents("0") else {
                        let _ = cr.restore();
                        continue;
                    };
                    let step = ext0.x_advance() * 0.96;
                    let base_y = -(ext0.y_bearing() + ext0.height() * 0.5);

                    let d1 = [b'0' + ((n / 10) % 10) as u8];
                    let d2 = [b'0' + (n % 10) as u8];
                    let s1 = std::str::from_utf8(&d1).unwrap_or("0");
                    let s2 = std::str::from_utf8(&d2).unwrap_or("0");

                    if let Ok(e1) = cr.text_extents(s1) {
                        let x1 = -step * 0.5 - (e1.x_bearing() + e1.width() * 0.5);
                        cr.move_to(x1, base_y);
                        let _ = cr.show_text(s1);
                    }
                    if let Ok(e2) = cr.text_extents(s2) {
                        let x2 = step * 0.5 - (e2.x_bearing() + e2.width() * 0.5);
                        cr.move_to(x2, base_y);
                        let _ = cr.show_text(s2);
                    }

                    let _ = cr.restore();
                }
            });
        }

        // Smooth trackpad / mouse-wheel glide + freespin inertia.
        {
            let scroll = gtk4::EventControllerScroll::new(
                gtk4::EventControllerScrollFlags::VERTICAL,
            );
            {
                let phys = phys.clone();
                scroll.connect_scroll_begin(move |_| {
                    let mut p = phys.borrow_mut();
                    p.scrolling = true;
                    p.snap_target = None;
                    p.vel = 0.0;
                    p.last_input_at = Instant::now();
                });
            }
            {
                let phys = phys.clone();
                let area_cb = area.clone();
                let on_change = on_change.clone();
                scroll.connect_scroll(move |_, _, dy| {
                    if dy.abs() < 0.0005 {
                        return glib::Propagation::Proceed;
                    }
                    let changed_to = {
                        let mut p = phys.borrow_mut();
                        let now = Instant::now();
                        let dt = now
                            .duration_since(p.last_input_at)
                            .as_secs_f64()
                            .clamp(0.004, 0.08);
                        p.last_input_at = now;
                        p.scrolling = true;
                        p.snap_target = None;

                        // Weighty 1:1 continuous glide; builds smooth inertia velocity on flicks.
                        const SCROLL_GAIN: f64 = 0.30;
                        let delta = dy * SCROLL_GAIN;
                        let raw_next = p.pos + delta;
                        p.pos = p.clamp_rubber(raw_next);

                        let inst_vel = (delta / dt).clamp(-26.0, 26.0);
                        p.vel = p.vel * 0.45 + inst_vel * 0.55;

                        let cur = p.current_int();
                        if cur != p.committed {
                            p.committed = cur;
                            Some(cur)
                        } else {
                            None
                        }
                    };
                    area_cb.queue_draw();
                    if let Some(v) = changed_to {
                        on_change(v);
                    }
                    glib::Propagation::Stop
                });
            }
            {
                let phys = phys.clone();
                scroll.connect_scroll_end(move |_| {
                    let mut p = phys.borrow_mut();
                    p.scrolling = false;
                    // If user stopped fingers gently, snap cleanly without drifting further.
                    if p.vel.abs() < 1.8 {
                        p.vel = 0.0;
                        p.snap_target = Some(p.pos.round().clamp(0.0, p.max_val));
                    }
                });
            }
            area.add_controller(scroll);
        }

        // Click-and-drag freespin + tap neighbor row to glide directly to it.
        {
            let drag = gtk4::GestureDrag::new();
            {
                let phys = phys.clone();
                drag.connect_drag_begin(move |_, _, _| {
                    let mut p = phys.borrow_mut();
                    p.dragging = true;
                    p.scrolling = false;
                    p.snap_target = None;
                    p.vel = 0.0;
                    p.drag_start_pos = p.pos;
                    p.drag_last_y = 0.0;
                    p.drag_moved = 0.0;
                    p.last_input_at = Instant::now();
                });
            }
            {
                let phys = phys.clone();
                let area_cb = area.clone();
                let on_change = on_change.clone();
                drag.connect_drag_update(move |_, _, offset_y| {
                    let changed_to = {
                        let mut p = phys.borrow_mut();
                        let now = Instant::now();
                        let dt = now
                            .duration_since(p.last_input_at)
                            .as_secs_f64()
                            .clamp(0.004, 0.08);
                        p.last_input_at = now;
                        p.drag_moved = p.drag_moved.max(offset_y.abs());

                        const PX_PER_ROW: f64 = 34.0;
                        let raw_next = p.drag_start_pos - offset_y / PX_PER_ROW;
                        let step_dy = -(offset_y - p.drag_last_y) / PX_PER_ROW;
                        p.drag_last_y = offset_y;
                        p.pos = p.clamp_rubber(raw_next);

                        let inst_vel = (step_dy / dt).clamp(-28.0, 28.0);
                        p.vel = p.vel * 0.4 + inst_vel * 0.6;

                        let cur = p.current_int();
                        if cur != p.committed {
                            p.committed = cur;
                            Some(cur)
                        } else {
                            None
                        }
                    };
                    area_cb.queue_draw();
                    if let Some(v) = changed_to {
                        on_change(v);
                    }
                });
            }
            {
                let phys = phys.clone();
                let area_cb = area.clone();
                drag.connect_drag_end(move |g, _, _| {
                    let h = area_cb.height().max(1) as f64;
                    let mut p = phys.borrow_mut();
                    p.dragging = false;
                    if p.drag_moved < 5.0 {
                        // Treat as a tap on a visible neighbor row -> smoothly glide to it.
                        if let Some((_, start_y)) = g.start_point() {
                            let rel_y = start_y - h * 0.5;
                            let row_delta: i64 = if rel_y < -42.0 {
                                -2
                            } else if rel_y < -18.0 {
                                -1
                            } else if rel_y > 42.0 {
                                2
                            } else if rel_y > 18.0 {
                                1
                            } else {
                                0
                            };
                            if row_delta != 0 {
                                let base = p.pos.round();
                                let target = (base + row_delta as f64).clamp(0.0, p.max_val);
                                p.vel = 0.0;
                                p.snap_target = Some(target);
                                area_cb.queue_draw();
                                return;
                            }
                        }
                    }
                    if p.vel.abs() < 1.5 {
                        p.vel = 0.0;
                        p.snap_target = Some(p.pos.round().clamp(0.0, p.max_val));
                    }
                });
            }
            area.add_controller(drag);
        }

        // Vsync-locked 60fps physics ticker: handles freespin deceleration + smooth snap settle.
        // Completely idle (zero redraws) once settled.
        {
            let phys = phys.clone();
            let on_change = on_change.clone();
            area.add_tick_callback(move |area, _| {
                if !area.is_mapped() {
                    return glib::ControlFlow::Continue;
                }
                let (needs_draw, changed_to) = {
                    let mut p = phys.borrow_mut();
                    let now = Instant::now();
                    let dt = now
                        .duration_since(p.last_tick_at)
                        .as_secs_f64()
                        .clamp(0.001, 0.05);
                    p.last_tick_at = now;

                    // Mice without `scroll_end`: release scrolling state after 95ms of silence.
                    if p.scrolling && now.duration_since(p.last_input_at) > Duration::from_millis(95) {
                        p.scrolling = false;
                        if p.vel.abs() < 1.6 {
                            p.vel = 0.0;
                            p.snap_target = Some(p.pos.round().clamp(0.0, p.max_val));
                        }
                    }

                    if p.dragging || p.scrolling {
                        (false, None)
                    } else if let Some(target) = p.snap_target {
                        // Critically-damped smooth glide into the exact target integer.
                        let diff = target - p.pos;
                        if diff.abs() < 0.002 {
                            p.pos = target;
                            p.vel = 0.0;
                            p.snap_target = None;
                        } else {
                            let alpha = 1.0 - (-16.0 * dt).exp();
                            p.pos += diff * alpha;
                        }
                        let cur = p.current_int();
                        let ch = if cur != p.committed {
                            p.committed = cur;
                            Some(cur)
                        } else {
                            None
                        };
                        (true, ch)
                    } else if p.vel.abs() > 0.01 || p.pos < 0.0 || p.pos > p.max_val {
                        // Freespin inertia with smooth exponential friction.
                        p.pos += p.vel * dt;
                        p.vel *= (-4.6 * dt).exp();

                        // Hit bounds cleanly with soft bounce-back (never wrap around).
                        if p.pos < 0.0 {
                            p.pos = p.pos.max(-0.22);
                            p.vel = 0.0;
                            p.snap_target = Some(0.0);
                        } else if p.pos > p.max_val {
                            p.pos = p.pos.min(p.max_val + 0.22);
                            p.vel = 0.0;
                            p.snap_target = Some(p.max_val);
                        } else if p.vel.abs() < 1.35 {
                            // Slowed down enough -> slide smoothly onto the nearest integer!
                            let target = (p.pos + p.vel * 0.14).round().clamp(0.0, p.max_val);
                            p.vel = 0.0;
                            p.snap_target = Some(target);
                        }

                        let cur = p.current_int();
                        let ch = if cur != p.committed {
                            p.committed = cur;
                            Some(cur)
                        } else {
                            None
                        };
                        (true, ch)
                    } else {
                        // Ensure exact integer rest if slightly off.
                        let nearest = p.pos.round().clamp(0.0, p.max_val);
                        if (p.pos - nearest).abs() > 0.002 {
                            p.snap_target = Some(nearest);
                            (true, None)
                        } else {
                            (false, None)
                        }
                    }
                };

                if needs_draw {
                    area.queue_draw();
                }
                if let Some(v) = changed_to {
                    on_change(v);
                }
                glib::ControlFlow::Continue
            });
        }

        Self { area, phys }
    }

    fn animate_to(&self, val: u64) {
        let mut p = self.phys.borrow_mut();
        let target = (val as f64).clamp(0.0, p.max_val);
        p.vel = 0.0;
        p.dragging = false;
        p.scrolling = false;
        p.committed = target as u64;
        if (p.pos - target).abs() > 0.002 {
            p.snap_target = Some(target);
            self.area.queue_draw();
        }
    }
}

#[derive(Clone)]
pub struct TimerViews {
    pub page: gtk4::Box,
    pub ear_label: gtk4::Label,
    state: Rc<RefCell<TimerState>>,
    mode_stack: gtk4::Stack,
    timer_tab_btn: gtk4::ToggleButton,
    sw_tab_btn: gtk4::ToggleButton,
    timer_inner_stack: gtk4::Stack,
    min_wheel: DrumWheel,
    sec_wheel: DrumWheel,
    picker_start_btn: gtk4::Button,
    picker_reset_btn: gtk4::Button,
    active_readout: gtk4::Label,
    active_total_lbl: gtk4::Label,
    active_progress: gtk4::ProgressBar,
    active_pause_btn: gtk4::Button,
    sw_readout: gtk4::Label,
    sw_splits_label: gtk4::Label,
    sw_start_btn: gtk4::Button,
    sw_split_btn: gtk4::Button,
    sw_reset_btn: gtk4::Button,
    on_mode_changed: Rc<RefCell<Option<Rc<dyn Fn(bool)>>>>,
}

impl TimerViews {
    pub fn build() -> Self {
        let state = Rc::new(RefCell::new(TimerState {
            set_mins: 0,
            set_secs: 0,
            total_secs: 0,
            remaining_secs: 0,
            timer_running: false,
            timer_finished: false,
            sw_accum_ms: 0,
            sw_started_at: None,
            sw_splits: Vec::new(),
        }));

        let page = gtk4::Box::new(gtk4::Orientation::Vertical, 6);
        page.set_vexpand(true);
        page.set_hexpand(true);
        page.set_valign(gtk4::Align::Fill);
        page.set_halign(gtk4::Align::Fill);

        // Compact centered pill switcher (Timer | Stopwatch).
        let mode_row = gtk4::Box::new(gtk4::Orientation::Horizontal, 3);
        mode_row.add_css_class("seg-track");
        mode_row.set_homogeneous(true);
        mode_row.set_halign(gtk4::Align::Center);
        mode_row.set_hexpand(false);
        mode_row.set_margin_bottom(2);

        let timer_tab_btn = gtk4::ToggleButton::with_label("Timer");
        timer_tab_btn.add_css_class("seg-btn");
        timer_tab_btn.add_css_class("seg-track-btn");
        timer_tab_btn.set_active(true);

        let sw_tab_btn = gtk4::ToggleButton::with_label("Stopwatch");
        sw_tab_btn.add_css_class("seg-btn");
        sw_tab_btn.add_css_class("seg-track-btn");
        sw_tab_btn.set_group(Some(&timer_tab_btn));

        mode_row.append(&timer_tab_btn);
        mode_row.append(&sw_tab_btn);

        // --- Page 1A: Apple-style Freespin Cylindrical Drum Wheel Picker ---
        let picker_page = gtk4::Box::new(gtk4::Orientation::Vertical, 8);
        picker_page.set_hexpand(true);
        picker_page.set_vexpand(true);

        let picker_hero = gtk4::Box::new(gtk4::Orientation::Vertical, 2);
        picker_hero.add_css_class("timer-picker-hero");
        picker_hero.set_hexpand(true);
        picker_hero.set_vexpand(true);
        picker_hero.set_valign(gtk4::Align::Fill);

        // Symmetrical MIN / SEC column headers matching exact drum geometry (104 | 10 | 24 | 10 | 104).
        let units_row = gtk4::Box::new(gtk4::Orientation::Horizontal, 10);
        units_row.set_halign(gtk4::Align::Center);
        units_row.set_margin_top(4);

        let min_unit_lbl = gtk4::Label::new(Some("MIN"));
        min_unit_lbl.add_css_class("wheel-unit");
        min_unit_lbl.set_size_request(104, -1);
        min_unit_lbl.set_halign(gtk4::Align::Center);

        let unit_spacer = gtk4::Box::new(gtk4::Orientation::Horizontal, 0);
        unit_spacer.set_size_request(24, -1);

        let sec_unit_lbl = gtk4::Label::new(Some("SEC"));
        sec_unit_lbl.add_css_class("wheel-unit");
        sec_unit_lbl.set_size_request(104, -1);
        sec_unit_lbl.set_halign(gtk4::Align::Center);

        units_row.append(&min_unit_lbl);
        units_row.append(&unit_spacer);
        units_row.append(&sec_unit_lbl);

        let picker_overlay = gtk4::Overlay::new();
        picker_overlay.set_hexpand(true);
        picker_overlay.set_vexpand(true);
        picker_overlay.set_valign(gtk4::Align::Fill);

        // Subtle horizontal glass selection band centered behind the active middle row.
        let wheel_band = gtk4::Box::new(gtk4::Orientation::Horizontal, 0);
        wheel_band.add_css_class("wheel-band");
        wheel_band.set_size_request(-1, 40);
        wheel_band.set_halign(gtk4::Align::Fill);
        wheel_band.set_valign(gtk4::Align::Center);
        wheel_band.set_margin_start(14);
        wheel_band.set_margin_end(14);
        wheel_band.set_can_target(false);
        picker_overlay.set_child(Some(&wheel_band));

        let sync_trigger: Rc<RefCell<Option<Rc<dyn Fn()>>>> = Rc::new(RefCell::new(None));

        let min_wheel = {
            let st = state.clone();
            let trig = sync_trigger.clone();
            DrumWheel::build(60, move |val| {
                {
                    let mut s = st.borrow_mut();
                    s.set_mins = val;
                    s.total_secs = s.configured_secs();
                    s.remaining_secs = s.total_secs;
                    s.timer_finished = false;
                }
                if let Some(cb) = trig.borrow().as_ref() {
                    cb();
                }
            })
        };

        let colon_lbl = gtk4::Label::new(Some(":"));
        colon_lbl.add_css_class("wheel-colon");
        colon_lbl.set_size_request(24, -1);
        colon_lbl.set_halign(gtk4::Align::Center);
        colon_lbl.set_valign(gtk4::Align::Center);
        colon_lbl.set_margin_bottom(3);

        let sec_wheel = {
            let st = state.clone();
            let trig = sync_trigger.clone();
            DrumWheel::build(59, move |val| {
                {
                    let mut s = st.borrow_mut();
                    s.set_secs = val;
                    s.total_secs = s.configured_secs();
                    s.remaining_secs = s.total_secs;
                    s.timer_finished = false;
                }
                if let Some(cb) = trig.borrow().as_ref() {
                    cb();
                }
            })
        };

        let wheels_row = gtk4::Box::new(gtk4::Orientation::Horizontal, 10);
        wheels_row.set_halign(gtk4::Align::Center);
        wheels_row.set_valign(gtk4::Align::Fill);
        wheels_row.set_vexpand(true);
        wheels_row.append(&min_wheel.area);
        wheels_row.append(&colon_lbl);
        wheels_row.append(&sec_wheel.area);
        picker_overlay.add_overlay(&wheels_row);

        picker_hero.append(&units_row);
        picker_hero.append(&picker_overlay);

        let picker_actions = gtk4::Box::new(gtk4::Orientation::Horizontal, 8);
        picker_actions.set_hexpand(true);

        let picker_start_btn = gtk4::Button::with_label("Start");
        picker_start_btn.add_css_class("timer-start-btn");
        picker_start_btn.set_hexpand(true);
        picker_start_btn.set_height_request(36);
        picker_start_btn.set_sensitive(false);

        let picker_reset_btn = gtk4::Button::with_label("Reset");
        picker_reset_btn.add_css_class("timer-reset-btn");
        picker_reset_btn.set_height_request(36);
        picker_reset_btn.set_sensitive(false);

        picker_actions.append(&picker_start_btn);
        picker_actions.append(&picker_reset_btn);

        picker_page.append(&picker_hero);
        picker_page.append(&picker_actions);

        // --- Page 1B: Focused Active Countdown View ---
        let active_page = gtk4::Box::new(gtk4::Orientation::Vertical, 8);
        active_page.set_hexpand(true);
        active_page.set_vexpand(true);

        let active_hero = gtk4::Box::new(gtk4::Orientation::Vertical, 6);
        active_hero.add_css_class("timer-hero");
        active_hero.set_hexpand(true);
        active_hero.set_vexpand(true);
        active_hero.set_valign(gtk4::Align::Fill);

        let active_center = gtk4::Box::new(gtk4::Orientation::Vertical, 2);
        active_center.set_vexpand(true);
        active_center.set_valign(gtk4::Align::Center);
        active_center.set_halign(gtk4::Align::Center);

        let active_readout = gtk4::Label::new(None);
        active_readout.add_css_class("timer-readout");
        active_readout.add_css_class("stopwatch");
        apply_tabular_nums(&active_readout);
        active_readout.set_halign(gtk4::Align::Center);

        let active_total_lbl = gtk4::Label::new(None);
        active_total_lbl.add_css_class("timer-laps-label");
        apply_tabular_nums(&active_total_lbl);
        active_total_lbl.set_halign(gtk4::Align::Center);

        active_center.append(&active_readout);
        active_center.append(&active_total_lbl);

        let active_progress = gtk4::ProgressBar::new();
        active_progress.add_css_class("timer-progress");
        active_progress.set_fraction(1.0);
        active_progress.set_hexpand(true);

        active_hero.append(&active_center);
        active_hero.append(&active_progress);

        let active_actions = gtk4::Box::new(gtk4::Orientation::Horizontal, 8);
        active_actions.set_hexpand(true);

        let active_pause_btn = gtk4::Button::with_label("Pause");
        active_pause_btn.add_css_class("timer-start-btn");
        active_pause_btn.set_hexpand(true);
        active_pause_btn.set_height_request(36);

        let active_plus1_btn = gtk4::Button::with_label("+1m");
        active_plus1_btn.add_css_class("timer-reset-btn");
        active_plus1_btn.set_size_request(68, 36);

        let active_reset_btn = gtk4::Button::with_label("Reset");
        active_reset_btn.add_css_class("timer-reset-btn");
        active_reset_btn.set_height_request(36);

        active_actions.append(&active_pause_btn);
        active_actions.append(&active_plus1_btn);
        active_actions.append(&active_reset_btn);

        active_page.append(&active_hero);
        active_page.append(&active_actions);

        let timer_inner_stack = gtk4::Stack::new();
        timer_inner_stack.set_transition_type(gtk4::StackTransitionType::Crossfade);
        timer_inner_stack.set_transition_duration(150);
        timer_inner_stack.set_hexpand(true);
        timer_inner_stack.set_vexpand(true);
        timer_inner_stack.add_named(&picker_page, Some("picker"));
        timer_inner_stack.add_named(&active_page, Some("active"));
        timer_inner_stack.set_visible_child_name("picker");

        // --- Page 2: Stopwatch ---
        let sw_page = gtk4::Box::new(gtk4::Orientation::Vertical, 8);
        sw_page.set_hexpand(true);
        sw_page.set_vexpand(true);

        let sw_hero = gtk4::Box::new(gtk4::Orientation::Vertical, 6);
        sw_hero.add_css_class("timer-hero");
        sw_hero.set_hexpand(true);
        sw_hero.set_vexpand(true);
        sw_hero.set_valign(gtk4::Align::Fill);

        let sw_readout = gtk4::Label::new(None);
        sw_readout.add_css_class("timer-readout");
        sw_readout.add_css_class("stopwatch");
        apply_tabular_nums(&sw_readout);
        sw_readout.set_hexpand(true);
        sw_readout.set_vexpand(true);
        sw_readout.set_halign(gtk4::Align::Center);
        sw_readout.set_valign(gtk4::Align::Center);

        let sw_splits_label = gtk4::Label::new(None);
        sw_splits_label.add_css_class("timer-laps-label");
        apply_tabular_nums(&sw_splits_label);
        sw_splits_label.set_hexpand(true);
        sw_splits_label.set_halign(gtk4::Align::Center);
        sw_splits_label.set_ellipsize(gtk4::pango::EllipsizeMode::Start);
        sw_splits_label.set_visible(false);

        sw_hero.append(&sw_readout);
        sw_hero.append(&sw_splits_label);

        let sw_actions = gtk4::Box::new(gtk4::Orientation::Horizontal, 8);
        sw_actions.set_hexpand(true);

        let sw_start_btn = gtk4::Button::with_label("Start");
        sw_start_btn.add_css_class("timer-start-btn");
        sw_start_btn.add_css_class("sw-start-btn");
        sw_start_btn.set_hexpand(true);
        sw_start_btn.set_height_request(36);

        let sw_split_btn = gtk4::Button::with_label("Split");
        sw_split_btn.add_css_class("timer-reset-btn");
        sw_split_btn.set_height_request(36);
        sw_split_btn.set_sensitive(false);

        let sw_reset_btn = gtk4::Button::with_label("Reset");
        sw_reset_btn.add_css_class("timer-reset-btn");
        sw_reset_btn.set_height_request(36);
        sw_reset_btn.set_sensitive(false);

        sw_actions.append(&sw_start_btn);
        sw_actions.append(&sw_split_btn);
        sw_actions.append(&sw_reset_btn);

        sw_page.append(&sw_hero);
        sw_page.append(&sw_actions);

        // Smooth Crossfade stack between Timer and Stopwatch.
        let mode_stack = gtk4::Stack::new();
        mode_stack.set_transition_type(gtk4::StackTransitionType::Crossfade);
        mode_stack.set_transition_duration(140);
        mode_stack.set_hexpand(true);
        mode_stack.set_vexpand(true);
        mode_stack.add_named(&timer_inner_stack, Some("timer"));
        mode_stack.add_named(&sw_page, Some("stopwatch"));
        mode_stack.set_visible_child_name("timer");

        page.append(&mode_row);
        page.append(&mode_stack);

        let ear_label = gtk4::Label::new(Some("00:00"));
        ear_label.add_css_class("ear-timer");
        apply_tabular_nums(&ear_label);
        ear_label.set_visible(false);

        let views = Self {
            page,
            ear_label,
            state,
            mode_stack,
            timer_tab_btn: timer_tab_btn.clone(),
            sw_tab_btn: sw_tab_btn.clone(),
            timer_inner_stack,
            min_wheel,
            sec_wheel,
            picker_start_btn: picker_start_btn.clone(),
            picker_reset_btn: picker_reset_btn.clone(),
            active_readout,
            active_total_lbl,
            active_progress,
            active_pause_btn: active_pause_btn.clone(),
            sw_readout,
            sw_splits_label,
            sw_start_btn: sw_start_btn.clone(),
            sw_split_btn: sw_split_btn.clone(),
            sw_reset_btn: sw_reset_btn.clone(),
            on_mode_changed: Rc::new(RefCell::new(None)),
        };

        {
            let v = views.clone();
            *sync_trigger.borrow_mut() = Some(Rc::new(move || v.sync_ui()));
        }

        // Wire mode toggle buttons.
        {
            let v = views.clone();
            timer_tab_btn.connect_toggled(move |tb| {
                if tb.is_active() {
                    v.mode_stack.set_visible_child_name("timer");
                    if let Some(cb) = v.on_mode_changed.borrow().as_ref() {
                        cb(false);
                    }
                }
            });
        }
        {
            let v = views.clone();
            sw_tab_btn.connect_toggled(move |tb| {
                if tb.is_active() {
                    v.mode_stack.set_visible_child_name("stopwatch");
                    if let Some(cb) = v.on_mode_changed.borrow().as_ref() {
                        cb(true);
                    }
                }
            });
        }

        // Picker Start & Reset.
        {
            let v = views.clone();
            picker_start_btn.connect_clicked(move |_| {
                {
                    let mut st = v.state.borrow_mut();
                    let secs = st.configured_secs();
                    if secs == 0 {
                        return;
                    }
                    st.total_secs = secs;
                    st.remaining_secs = secs;
                    st.timer_running = true;
                    st.timer_finished = false;
                }
                v.sync_ui();
            });
        }
        {
            let v = views.clone();
            picker_reset_btn.connect_clicked(move |_| {
                {
                    let mut st = v.state.borrow_mut();
                    st.set_mins = 0;
                    st.set_secs = 0;
                    st.total_secs = 0;
                    st.remaining_secs = 0;
                    st.timer_running = false;
                    st.timer_finished = false;
                }
                v.min_wheel.animate_to(0);
                v.sec_wheel.animate_to(0);
                v.sync_ui();
            });
        }

        // Active Countdown Pause/Resume, +1m, & Reset.
        {
            let v = views.clone();
            active_pause_btn.connect_clicked(move |_| {
                {
                    let mut st = v.state.borrow_mut();
                    if st.timer_finished {
                        let secs = st.configured_secs().max(st.total_secs);
                        if secs > 0 {
                            st.total_secs = secs;
                            st.remaining_secs = secs;
                            st.timer_finished = false;
                            st.timer_running = true;
                        }
                    } else if st.remaining_secs > 0 {
                        st.timer_running = !st.timer_running;
                    }
                }
                v.sync_ui();
            });
        }
        {
            let v = views.clone();
            active_plus1_btn.connect_clicked(move |_| {
                {
                    let mut st = v.state.borrow_mut();
                    let next = (st.remaining_secs + 60).min(60 * 60);
                    st.remaining_secs = next;
                    if next > st.total_secs {
                        st.total_secs = next;
                    }
                    if st.timer_finished {
                        st.timer_finished = false;
                        st.timer_running = true;
                    }
                }
                v.sync_ui();
            });
        }
        {
            let v = views.clone();
            active_reset_btn.connect_clicked(move |_| {
                {
                    let mut st = v.state.borrow_mut();
                    st.timer_running = false;
                    st.timer_finished = false;
                    st.total_secs = st.configured_secs();
                    st.remaining_secs = st.total_secs;
                }
                v.sync_ui();
            });
        }

        // Stopwatch Start / Pause, Split, & Reset.
        {
            let v = views.clone();
            sw_start_btn.connect_clicked(move |_| {
                {
                    let mut st = v.state.borrow_mut();
                    if let Some(started) = st.sw_started_at.take() {
                        st.sw_accum_ms += started.elapsed().as_millis() as u64;
                    } else {
                        st.sw_started_at = Some(Instant::now());
                    }
                }
                v.sync_ui();
            });
        }
        {
            let v = views.clone();
            sw_split_btn.connect_clicked(move |_| {
                {
                    let mut st = v.state.borrow_mut();
                    if st.sw_running() {
                        let ms = st.sw_elapsed_ms();
                        st.sw_splits.push(ms);
                        if st.sw_splits.len() > 20 {
                            st.sw_splits.remove(0);
                        }
                    }
                }
                v.sync_ui();
            });
        }
        {
            let v = views.clone();
            sw_reset_btn.connect_clicked(move |_| {
                {
                    let mut st = v.state.borrow_mut();
                    st.sw_accum_ms = 0;
                    st.sw_started_at = None;
                    st.sw_splits.clear();
                }
                v.sync_ui();
            });
        }

        // 1-second tick for countdown timer.
        {
            let v = views.clone();
            glib::timeout_add_local(Duration::from_secs(1), move || {
                let mut just_finished = false;
                let mut ticked = false;
                {
                    let mut st = v.state.borrow_mut();
                    if st.timer_running {
                        ticked = true;
                        if st.remaining_secs > 1 {
                            st.remaining_secs -= 1;
                        } else {
                            st.remaining_secs = 0;
                            st.timer_running = false;
                            st.timer_finished = true;
                            just_finished = true;
                        }
                    }
                }
                if ticked {
                    v.sync_ui();
                }
                if just_finished {
                    play_finish_chime();
                    let _ = Command::new("notify-send")
                        .args(["Penumbra Timer", "Time's up!"])
                        .spawn();
                }
                glib::ControlFlow::Continue
            });
        }

        // 100ms tick for stopwatch tenths (no-op when stopwatch isn't running).
        {
            let v = views.clone();
            glib::timeout_add_local(Duration::from_millis(100), move || {
                if v.state.borrow().sw_running() {
                    v.sync_ui();
                }
                glib::ControlFlow::Continue
            });
        }

        views.sync_ui();
        views
    }

    pub fn is_running(&self) -> bool {
        let st = self.state.borrow();
        st.timer_running || st.sw_running()
    }

    pub fn set_on_mode_changed<F: Fn(bool) + 'static>(&self, cb: F) {
        *self.on_mode_changed.borrow_mut() = Some(Rc::new(cb));
    }

    pub fn set_stopwatch_mode(&self, stopwatch: bool) {
        if stopwatch {
            self.sw_tab_btn.set_active(true);
            self.mode_stack.set_visible_child_name("stopwatch");
        } else {
            self.timer_tab_btn.set_active(true);
            self.mode_stack.set_visible_child_name("timer");
        }
        if let Some(cb) = self.on_mode_changed.borrow().as_ref() {
            cb(stopwatch);
        }
    }

    pub fn is_stopwatch_mode(&self) -> bool {
        self.mode_stack.visible_child_name().as_deref() == Some("stopwatch")
    }

    fn sync_ui(&self) {
        let st = self.state.borrow();

        // Ear label shows whichever clock is actively running (Timer takes priority if both run).
        let ear_text = if st.timer_running {
            format_mmss(st.remaining_secs)
        } else if st.sw_running() {
            format_mmss(st.sw_elapsed_ms() / 1000)
        } else if st.timer_finished {
            "Done".to_string()
        } else {
            "00:00".to_string()
        };
        self.ear_label.set_text(&ear_text);

        // Sync Drum Picker action buttons.
        let cfg_secs = st.configured_secs();
        self.picker_start_btn.set_sensitive(cfg_secs > 0);
        self.picker_reset_btn.set_sensitive(cfg_secs > 0);

        // Switch cleanly between Drum Picker and Active Countdown view.
        if st.is_countdown_active() {
            self.timer_inner_stack.set_visible_child_name("active");
        } else {
            self.timer_inner_stack.set_visible_child_name("picker");
        }

        // Sync Active Countdown page.
        if st.timer_finished {
            self.active_readout.set_markup("Done");
            self.active_readout.add_css_class("done");
            self.active_total_lbl
                .set_text(&format!("{} timer finished", format_mmss(st.total_secs)));
            self.active_pause_btn.set_label("Restart");
            self.active_pause_btn.remove_css_class("running");
        } else {
            let m = st.remaining_secs / 60;
            let s = st.remaining_secs % 60;
            self.active_readout
                .set_markup(&format!("{m:02}<span alpha=\"46%\">:</span>{s:02}"));
            self.active_readout.remove_css_class("done");
            self.active_total_lbl.set_text(&format!(
                "{} · {}",
                if st.timer_running { "Running" } else { "Paused" },
                format_mmss(st.total_secs)
            ));
            self.active_pause_btn
                .set_label(if st.timer_running { "Pause" } else { "Resume" });
            if st.timer_running {
                self.active_pause_btn.add_css_class("running");
            } else {
                self.active_pause_btn.remove_css_class("running");
            }
        }
        let frac = if st.total_secs > 0 {
            (st.remaining_secs as f64 / st.total_secs as f64).clamp(0.0, 1.0)
        } else {
            0.0
        };
        self.active_progress.set_fraction(frac);

        // Sync Stopwatch page.
        let ms = st.sw_elapsed_ms();
        let total_tenths = ms / 100;
        let tenths = total_tenths % 10;
        let total_secs = total_tenths / 10;
        let secs = total_secs % 60;
        let mins = total_secs / 60;
        self.sw_readout.set_markup(&format!(
            "{mins:02}<span alpha=\"46%\">:</span>{secs:02}<span size=\"66%\" alpha=\"46%\">.{tenths}</span>"
        ));
        let sw_on = st.sw_running();
        self.sw_start_btn
            .set_label(if sw_on { "Pause" } else { "Start" });
        if sw_on {
            self.sw_start_btn.add_css_class("running");
        } else {
            self.sw_start_btn.remove_css_class("running");
        }
        self.sw_split_btn.set_sensitive(sw_on);
        self.sw_reset_btn
            .set_sensitive(ms > 0 || sw_on || !st.sw_splits.is_empty());
        if st.sw_splits.is_empty() {
            self.sw_splits_label.set_visible(false);
        } else {
            let start_idx = st.sw_splits.len().saturating_sub(3);
            let parts: Vec<String> = st.sw_splits[start_idx..]
                .iter()
                .enumerate()
                .map(|(i, &split_ms)| {
                    format!("S{} {}", start_idx + i + 1, format_mmss_tenth(split_ms))
                })
                .collect();
            self.sw_splits_label.set_text(&parts.join("   •   "));
            self.sw_splits_label.set_visible(true);
        }
    }
}

fn detect_ui_font_family() -> String {
    if let Some(settings) = gtk4::Settings::default()
        && let Some(font_name) = settings.gtk_font_name()
    {
        // Strip trailing font size (e.g. "Adwaita Sans 11" -> "Adwaita Sans").
        let raw = font_name.as_str().trim();
        let trimmed = raw
            .rsplit_once(' ')
            .filter(|(_, size)| size.chars().all(|c| c.is_ascii_digit() || c == '.'))
            .map(|(fam, _)| fam.trim())
            .unwrap_or(raw);
        if !trimmed.is_empty() {
            return trimmed.to_string();
        }
    }
    "sans-serif".to_string()
}

fn apply_tabular_nums(label: &gtk4::Label) {
    let attrs = gtk4::pango::AttrList::new();
    attrs.insert(gtk4::pango::AttrFontFeatures::new("tnum"));
    label.set_attributes(Some(&attrs));
}

fn format_mmss(secs: u64) -> String {
    let m = secs / 60;
    let s = secs % 60;
    format!("{m:02}:{s:02}")
}

fn format_mmss_tenth(ms: u64) -> String {
    let total_tenths = ms / 100;
    let tenths = total_tenths % 10;
    let total_secs = total_tenths / 10;
    let secs = total_secs % 60;
    let mins = total_secs / 60;
    format!("{mins:02}:{secs:02}.{tenths}")
}

/// Plays a soft, warm two-note bell chime via PipeWire (`pw-cat -p`) on a background thread.
fn play_finish_chime() {
    thread::spawn(|| {
        const SR: usize = 48_000;
        let total_samples = (SR as f32 * 0.95) as usize;
        let mut bytes = Vec::with_capacity(total_samples * 4);

        // Two gentle overlapping harmonic bell strikes: E5 (659.25 Hz) -> B5 (987.77 Hz).
        let notes: [(f32, f32, f32); 2] = [
            (0.00, 659.25, 0.22),
            (0.18, 987.77, 0.24),
        ];

        for i in 0..total_samples {
            let t = i as f32 / SR as f32;
            let mut sample = 0.0f32;
            for &(start, freq, amp) in &notes {
                if t >= start {
                    let dt = t - start;
                    let attack = (dt / 0.008).min(1.0);
                    let env = attack * (-dt * 4.8).exp();
                    let fundamental = (2.0 * PI * freq * dt).sin();
                    let overtone = 0.28 * (2.0 * PI * (freq * 2.0) * dt).sin() * (-dt * 3.0).exp();
                    sample += amp * env * (fundamental + overtone);
                }
            }
            bytes.extend_from_slice(&sample.clamp(-0.9, 0.9).to_le_bytes());
        }

        if let Ok(mut child) = Command::new("pw-cat")
            .args([
                "-p",
                "--raw",
                "--format=f32",
                "--rate=48000",
                "--channels=1",
                "-",
            ])
            .stdin(Stdio::piped())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
        {
            if let Some(mut stdin) = child.stdin.take() {
                let _ = stdin.write_all(&bytes);
            }
            let _ = child.wait();
        }
    });
}
