use gtk4::glib;
use gtk4::prelude::*;
use std::cell::RefCell;
use std::process::Command;
use std::rc::Rc;
use std::time::{Duration, Instant};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ClockMode {
    Timer,
    Stopwatch,
}

struct TimerState {
    mode: ClockMode,
    // Countdown timer state
    total_secs: u64,
    remaining_secs: u64,
    timer_running: bool,
    timer_finished: bool,
    // Stopwatch state
    sw_accum_ms: u64,
    sw_started_at: Option<Instant>,
    sw_laps: Vec<u64>,
}

impl TimerState {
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

#[derive(Clone)]
pub struct TimerViews {
    pub page: gtk4::Box,
    pub ear_label: gtk4::Label,
    state: Rc<RefCell<TimerState>>,
    readout: gtk4::Label,
    progress: gtk4::ProgressBar,
    left_steps: gtk4::Box,
    right_steps: gtk4::Box,
    middle_stack: gtk4::Stack,
    laps_label: gtk4::Label,
    start_btn: gtk4::Button,
    lap_btn: gtk4::Button,
}

impl TimerViews {
    pub fn build() -> Self {
        let state = Rc::new(RefCell::new(TimerState {
            mode: ClockMode::Timer,
            total_secs: 0,
            remaining_secs: 0,
            timer_running: false,
            timer_finished: false,
            sw_accum_ms: 0,
            sw_started_at: None,
            sw_laps: Vec::new(),
        }));

        let page = gtk4::Box::new(gtk4::Orientation::Vertical, 6);
        page.set_vexpand(true);
        page.set_hexpand(true);
        page.set_valign(gtk4::Align::Fill);
        page.set_halign(gtk4::Align::Fill);

        // Mode switcher: Timer | Stopwatch
        let mode_row = gtk4::Box::new(gtk4::Orientation::Horizontal, 6);
        mode_row.set_homogeneous(true);
        mode_row.set_hexpand(true);

        let timer_tab_btn = gtk4::ToggleButton::with_label("Timer");
        timer_tab_btn.add_css_class("seg-btn");
        timer_tab_btn.set_active(true);

        let sw_tab_btn = gtk4::ToggleButton::with_label("Stopwatch");
        sw_tab_btn.add_css_class("seg-btn");
        sw_tab_btn.set_group(Some(&timer_tab_btn));

        mode_row.append(&timer_tab_btn);
        mode_row.append(&sw_tab_btn);

        // Row 1: Full-width hero card with (-10m -1m | readout | +1m +10m) + bottom progress bar.
        let hero = gtk4::Box::new(gtk4::Orientation::Vertical, 6);
        hero.add_css_class("timer-hero");
        hero.set_hexpand(true);
        hero.set_vexpand(true);
        hero.set_valign(gtk4::Align::Fill);

        let hero_row = gtk4::Box::new(gtk4::Orientation::Horizontal, 8);
        hero_row.set_hexpand(true);
        hero_row.set_vexpand(true);
        hero_row.set_valign(gtk4::Align::Center);

        let left_steps = gtk4::Box::new(gtk4::Orientation::Horizontal, 5);
        left_steps.set_valign(gtk4::Align::Center);

        let minus10_btn = gtk4::Button::with_label("-10m");
        minus10_btn.add_css_class("timer-step-btn");

        let minus1_btn = gtk4::Button::with_label("-1m");
        minus1_btn.add_css_class("timer-step-btn");

        left_steps.append(&minus10_btn);
        left_steps.append(&minus1_btn);

        let readout = gtk4::Label::new(Some("00:00"));
        readout.add_css_class("timer-readout");
        readout.set_hexpand(true);
        readout.set_halign(gtk4::Align::Center);
        readout.set_valign(gtk4::Align::Center);

        let right_steps = gtk4::Box::new(gtk4::Orientation::Horizontal, 5);
        right_steps.set_valign(gtk4::Align::Center);

        let plus1_btn = gtk4::Button::with_label("+1m");
        plus1_btn.add_css_class("timer-step-btn");

        let plus10_btn = gtk4::Button::with_label("+10m");
        plus10_btn.add_css_class("timer-step-btn");

        right_steps.append(&plus1_btn);
        right_steps.append(&plus10_btn);

        hero_row.append(&left_steps);
        hero_row.append(&readout);
        hero_row.append(&right_steps);

        let progress = gtk4::ProgressBar::new();
        progress.add_css_class("timer-progress");
        progress.set_fraction(0.0);
        progress.set_hexpand(true);

        hero.append(&hero_row);
        hero.append(&progress);

        // Row 2: Presets strip (Timer mode) or Laps readout strip (Stopwatch mode).
        let presets_row = gtk4::Box::new(gtk4::Orientation::Horizontal, 6);
        presets_row.set_homogeneous(true);
        presets_row.set_hexpand(true);
        presets_row.set_vexpand(true);

        let laps_box = gtk4::Box::new(gtk4::Orientation::Horizontal, 6);
        laps_box.add_css_class("timer-laps-strip");
        laps_box.set_hexpand(true);
        laps_box.set_vexpand(true);
        laps_box.set_halign(gtk4::Align::Fill);
        laps_box.set_valign(gtk4::Align::Fill);

        let laps_label = gtk4::Label::new(Some("Press Lap while running"));
        laps_label.add_css_class("timer-laps-label");
        laps_label.set_hexpand(true);
        laps_label.set_halign(gtk4::Align::Center);
        laps_label.set_valign(gtk4::Align::Center);
        laps_label.set_ellipsize(gtk4::pango::EllipsizeMode::Start);
        laps_box.append(&laps_label);

        let middle_stack = gtk4::Stack::new();
        middle_stack.set_transition_type(gtk4::StackTransitionType::Crossfade);
        middle_stack.set_transition_duration(120);
        middle_stack.set_hexpand(true);
        middle_stack.set_vexpand(true);
        middle_stack.add_named(&presets_row, Some("timer"));
        middle_stack.add_named(&laps_box, Some("stopwatch"));
        middle_stack.set_visible_child_name("timer");

        // Row 3: Full-width action bar (Start/Pause + optional Lap + Reset).
        let actions_row = gtk4::Box::new(gtk4::Orientation::Horizontal, 8);
        actions_row.set_hexpand(true);
        actions_row.set_vexpand(true);

        let start_btn = gtk4::Button::with_label("Start");
        start_btn.add_css_class("timer-start-btn");
        start_btn.set_hexpand(true);
        start_btn.set_vexpand(true);
        start_btn.set_sensitive(false);

        let lap_btn = gtk4::Button::with_label("Lap");
        lap_btn.add_css_class("timer-reset-btn");
        lap_btn.set_vexpand(true);
        lap_btn.set_visible(false);
        lap_btn.set_sensitive(false);

        let reset_btn = gtk4::Button::with_label("Reset");
        reset_btn.add_css_class("timer-reset-btn");
        reset_btn.set_vexpand(true);

        actions_row.append(&start_btn);
        actions_row.append(&lap_btn);
        actions_row.append(&reset_btn);

        page.append(&mode_row);
        page.append(&hero);
        page.append(&middle_stack);
        page.append(&actions_row);

        let ear_label = gtk4::Label::new(Some("00:00"));
        ear_label.add_css_class("ear-timer");
        ear_label.set_visible(false);

        let views = Self {
            page,
            ear_label,
            state,
            readout,
            progress,
            left_steps,
            right_steps,
            middle_stack,
            laps_label,
            start_btn: start_btn.clone(),
            lap_btn: lap_btn.clone(),
        };

        // Wire mode toggle buttons.
        {
            let v = views.clone();
            timer_tab_btn.connect_toggled(move |tb| {
                if tb.is_active() {
                    v.state.borrow_mut().mode = ClockMode::Timer;
                    v.sync_ui();
                }
            });
        }
        {
            let v = views.clone();
            sw_tab_btn.connect_toggled(move |tb| {
                if tb.is_active() {
                    v.state.borrow_mut().mode = ClockMode::Stopwatch;
                    v.sync_ui();
                }
            });
        }

        // Wire countdown presets.
        for (label, secs) in [
            ("1m", 60u64),
            ("5m", 300),
            ("10m", 600),
            ("15m", 900),
            ("25m", 1500),
        ] {
            let btn = gtk4::Button::with_label(label);
            btn.add_css_class("timer-preset-btn");
            btn.set_vexpand(true);
            let v = views.clone();
            btn.connect_clicked(move |_| {
                {
                    let mut st = v.state.borrow_mut();
                    st.total_secs = secs;
                    st.remaining_secs = secs;
                    st.timer_running = false;
                    st.timer_finished = false;
                }
                v.sync_ui();
            });
            presets_row.append(&btn);
        }

        // Wire countdown step buttons.
        for (btn, delta_secs) in [
            (minus10_btn, -600i64),
            (minus1_btn, -60),
            (plus1_btn, 60),
            (plus10_btn, 600),
        ] {
            let v = views.clone();
            btn.connect_clicked(move |_| {
                {
                    let mut st = v.state.borrow_mut();
                    let next = (st.remaining_secs as i64 + delta_secs).clamp(0, 99 * 60) as u64;
                    st.remaining_secs = next;
                    if !st.timer_running || next > st.total_secs {
                        st.total_secs = next;
                    }
                    if st.remaining_secs == 0 {
                        st.timer_running = false;
                    }
                    st.timer_finished = false;
                }
                v.sync_ui();
            });
        }

        // Start / Pause button (handles both Timer and Stopwatch).
        {
            let v = views.clone();
            start_btn.connect_clicked(move |_| {
                {
                    let mut st = v.state.borrow_mut();
                    match st.mode {
                        ClockMode::Timer => {
                            if st.remaining_secs == 0 {
                                return;
                            }
                            if st.total_secs < st.remaining_secs {
                                st.total_secs = st.remaining_secs;
                            }
                            st.timer_running = !st.timer_running;
                            st.timer_finished = false;
                        }
                        ClockMode::Stopwatch => {
                            if let Some(started) = st.sw_started_at.take() {
                                st.sw_accum_ms += started.elapsed().as_millis() as u64;
                            } else {
                                st.sw_started_at = Some(Instant::now());
                            }
                        }
                    }
                }
                v.sync_ui();
            });
        }

        // Lap button (Stopwatch mode).
        {
            let v = views.clone();
            lap_btn.connect_clicked(move |_| {
                {
                    let mut st = v.state.borrow_mut();
                    if st.sw_running() {
                        let ms = st.sw_elapsed_ms();
                        st.sw_laps.push(ms);
                        if st.sw_laps.len() > 20 {
                            st.sw_laps.remove(0);
                        }
                    }
                }
                v.sync_ui();
            });
        }

        // Reset button (resets active mode).
        {
            let v = views.clone();
            reset_btn.connect_clicked(move |_| {
                {
                    let mut st = v.state.borrow_mut();
                    match st.mode {
                        ClockMode::Timer => {
                            st.timer_running = false;
                            st.timer_finished = false;
                            st.total_secs = 0;
                            st.remaining_secs = 0;
                        }
                        ClockMode::Stopwatch => {
                            st.sw_accum_ms = 0;
                            st.sw_started_at = None;
                            st.sw_laps.clear();
                        }
                    }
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

        views
    }

    pub fn is_running(&self) -> bool {
        let st = self.state.borrow();
        st.timer_running || st.sw_running()
    }

    fn sync_ui(&self) {
        let st = self.state.borrow();

        // Ear label shows whichever clock is actively running (Timer takes priority if both run).
        let ear_text = if st.timer_running {
            format_mmss(st.remaining_secs)
        } else if st.sw_running() {
            format_mmss(st.sw_elapsed_ms() / 1000)
        } else if st.timer_finished {
            "Done!".to_string()
        } else {
            "00:00".to_string()
        };
        self.ear_label.set_text(&ear_text);

        match st.mode {
            ClockMode::Timer => {
                self.left_steps.set_visible(true);
                self.right_steps.set_visible(true);
                self.progress.set_visible(true);
                self.middle_stack.set_visible_child_name("timer");
                self.lap_btn.set_visible(false);

                let text = if st.timer_finished {
                    "Done!".to_string()
                } else {
                    format_mmss(st.remaining_secs)
                };
                self.readout.set_text(&text);

                if st.timer_finished {
                    self.readout.add_css_class("done");
                } else {
                    self.readout.remove_css_class("done");
                }

                self.start_btn
                    .set_label(if st.timer_running { "Pause" } else { "Start" });
                self.start_btn.set_sensitive(st.remaining_secs > 0);

                let frac = if st.total_secs > 0 {
                    (st.remaining_secs as f64 / st.total_secs as f64).clamp(0.0, 1.0)
                } else {
                    0.0
                };
                self.progress.set_fraction(frac);
            }
            ClockMode::Stopwatch => {
                self.left_steps.set_visible(false);
                self.right_steps.set_visible(false);
                self.progress.set_visible(false);
                self.middle_stack.set_visible_child_name("stopwatch");
                self.lap_btn.set_visible(true);
                self.lap_btn.set_sensitive(st.sw_running());
                self.readout.remove_css_class("done");

                let ms = st.sw_elapsed_ms();
                self.readout.set_text(&format_mmss_tenth(ms));

                self.start_btn
                    .set_label(if st.sw_running() { "Pause" } else { "Start" });
                self.start_btn.set_sensitive(true);

                if st.sw_laps.is_empty() {
                    self.laps_label.set_text("Press Lap while running");
                } else {
                    let start_idx = st.sw_laps.len().saturating_sub(3);
                    let parts: Vec<String> = st.sw_laps[start_idx..]
                        .iter()
                        .enumerate()
                        .map(|(i, &lap_ms)| {
                            format!("L{} {}", start_idx + i + 1, format_mmss_tenth(lap_ms))
                        })
                        .collect();
                    self.laps_label.set_text(&parts.join("   •   "));
                }
            }
        }
    }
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
