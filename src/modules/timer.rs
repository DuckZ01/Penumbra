use gtk4::glib;
use gtk4::prelude::*;
use std::cell::{Cell, RefCell};
use std::f32::consts::PI;
use std::io::Write;
use std::process::{Command, Stdio};
use std::rc::Rc;
use std::thread;
use std::time::{Duration, Instant};

struct TimerState {
    // Countdown timer state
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
    mode_stack: gtk4::Stack,
    timer_tab_btn: gtk4::ToggleButton,
    sw_tab_btn: gtk4::ToggleButton,
    timer_readout: gtk4::Label,
    timer_progress: gtk4::ProgressBar,
    timer_start_btn: gtk4::Button,
    sw_readout: gtk4::Label,
    sw_splits_label: gtk4::Label,
    sw_start_btn: gtk4::Button,
    sw_split_btn: gtk4::Button,
}

impl TimerViews {
    pub fn build() -> Self {
        let state = Rc::new(RefCell::new(TimerState {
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

        // Mode switcher: sleek iOS-style segmented pill track (Timer | Stopwatch).
        let mode_row = gtk4::Box::new(gtk4::Orientation::Horizontal, 3);
        mode_row.add_css_class("seg-track");
        mode_row.set_homogeneous(true);
        mode_row.set_hexpand(true);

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

        // --- Page 1: Countdown Timer ---
        let timer_page = gtk4::Box::new(gtk4::Orientation::Vertical, 6);
        timer_page.set_hexpand(true);
        timer_page.set_vexpand(true);

        let timer_hero = gtk4::Box::new(gtk4::Orientation::Vertical, 6);
        timer_hero.add_css_class("timer-hero");
        timer_hero.set_hexpand(true);
        timer_hero.set_vexpand(true);
        timer_hero.set_valign(gtk4::Align::Fill);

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

        let timer_readout = gtk4::Label::new(Some("00:00"));
        timer_readout.add_css_class("timer-readout");
        timer_readout.set_hexpand(true);
        timer_readout.set_halign(gtk4::Align::Center);
        timer_readout.set_valign(gtk4::Align::Center);

        let right_steps = gtk4::Box::new(gtk4::Orientation::Horizontal, 5);
        right_steps.set_valign(gtk4::Align::Center);
        let plus1_btn = gtk4::Button::with_label("+1m");
        plus1_btn.add_css_class("timer-step-btn");
        let plus10_btn = gtk4::Button::with_label("+10m");
        plus10_btn.add_css_class("timer-step-btn");
        right_steps.append(&plus1_btn);
        right_steps.append(&plus10_btn);

        hero_row.append(&left_steps);
        hero_row.append(&timer_readout);
        hero_row.append(&right_steps);

        let timer_progress = gtk4::ProgressBar::new();
        timer_progress.add_css_class("timer-progress");
        timer_progress.set_fraction(0.0);
        timer_progress.set_hexpand(true);

        timer_hero.append(&hero_row);
        timer_hero.append(&timer_progress);

        let presets_row = gtk4::Box::new(gtk4::Orientation::Horizontal, 6);
        presets_row.set_homogeneous(true);
        presets_row.set_hexpand(true);
        presets_row.set_vexpand(true);

        let timer_actions = gtk4::Box::new(gtk4::Orientation::Horizontal, 8);
        timer_actions.set_hexpand(true);
        timer_actions.set_vexpand(true);

        let timer_start_btn = gtk4::Button::with_label("Start");
        timer_start_btn.add_css_class("timer-start-btn");
        timer_start_btn.set_hexpand(true);
        timer_start_btn.set_vexpand(true);
        timer_start_btn.set_sensitive(false);

        let timer_reset_btn = gtk4::Button::with_label("Reset");
        timer_reset_btn.add_css_class("timer-reset-btn");
        timer_reset_btn.set_vexpand(true);

        timer_actions.append(&timer_start_btn);
        timer_actions.append(&timer_reset_btn);

        timer_page.append(&timer_hero);
        timer_page.append(&presets_row);
        timer_page.append(&timer_actions);

        // --- Page 2: Stopwatch (one big unified hero card + Start / Split / Reset) ---
        let sw_page = gtk4::Box::new(gtk4::Orientation::Vertical, 6);
        sw_page.set_hexpand(true);
        sw_page.set_vexpand(true);

        let sw_hero = gtk4::Box::new(gtk4::Orientation::Vertical, 6);
        sw_hero.add_css_class("timer-hero");
        sw_hero.set_hexpand(true);
        sw_hero.set_vexpand(true);
        sw_hero.set_valign(gtk4::Align::Fill);

        let sw_readout = gtk4::Label::new(Some("00:00.0"));
        sw_readout.add_css_class("timer-readout");
        sw_readout.set_hexpand(true);
        sw_readout.set_vexpand(true);
        sw_readout.set_halign(gtk4::Align::Center);
        sw_readout.set_valign(gtk4::Align::Center);

        let sw_splits_label = gtk4::Label::new(None);
        sw_splits_label.add_css_class("timer-laps-label");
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
        sw_start_btn.set_hexpand(true);
        sw_start_btn.set_height_request(36);

        let sw_split_btn = gtk4::Button::with_label("Split");
        sw_split_btn.add_css_class("timer-reset-btn");
        sw_split_btn.set_height_request(36);
        sw_split_btn.set_sensitive(false);

        let sw_reset_btn = gtk4::Button::with_label("Reset");
        sw_reset_btn.add_css_class("timer-reset-btn");
        sw_reset_btn.set_height_request(36);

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
        mode_stack.add_named(&timer_page, Some("timer"));
        mode_stack.add_named(&sw_page, Some("stopwatch"));
        mode_stack.set_visible_child_name("timer");

        page.append(&mode_row);
        page.append(&mode_stack);

        let ear_label = gtk4::Label::new(Some("00:00"));
        ear_label.add_css_class("ear-timer");
        ear_label.set_visible(false);

        let views = Self {
            page,
            ear_label,
            state,
            mode_stack,
            timer_tab_btn: timer_tab_btn.clone(),
            sw_tab_btn: sw_tab_btn.clone(),
            timer_readout,
            timer_progress,
            timer_start_btn: timer_start_btn.clone(),
            sw_readout,
            sw_splits_label,
            sw_start_btn: sw_start_btn.clone(),
            sw_split_btn: sw_split_btn.clone(),
        };

        // Wire mode toggle buttons.
        {
            let v = views.clone();
            timer_tab_btn.connect_toggled(move |tb| {
                if tb.is_active() {
                    v.mode_stack.set_visible_child_name("timer");
                }
            });
        }
        {
            let v = views.clone();
            sw_tab_btn.connect_toggled(move |tb| {
                if tb.is_active() {
                    v.mode_stack.set_visible_child_name("stopwatch");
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

        // Two-finger horizontal scroll on the timer hero card scrubs seconds smoothly (±1s).
        {
            let scroll = gtk4::EventControllerScroll::new(
                gtk4::EventControllerScrollFlags::HORIZONTAL,
            );
            let accum = Rc::new(Cell::new(0.0f64));
            let v = views.clone();
            scroll.connect_scroll(move |_, dx, _| {
                if dx.abs() < 0.005 {
                    return glib::Propagation::Proceed;
                }
                const STEP: f64 = 1.4;
                let total = accum.get() + dx;
                let steps = (total / STEP).trunc() as i64;
                if steps != 0 {
                    accum.set(total - (steps as f64) * STEP);
                    let steps = steps.clamp(-2, 2);
                    {
                        let mut st = v.state.borrow_mut();
                        let next = (st.remaining_secs as i64 + steps).clamp(0, 99 * 60) as u64;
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
                } else {
                    accum.set(total);
                }
                glib::Propagation::Stop
            });
            timer_hero.add_controller(scroll);
        }

        // Timer Start / Pause & Reset.
        {
            let v = views.clone();
            timer_start_btn.connect_clicked(move |_| {
                {
                    let mut st = v.state.borrow_mut();
                    if st.remaining_secs == 0 {
                        return;
                    }
                    if st.total_secs < st.remaining_secs {
                        st.total_secs = st.remaining_secs;
                    }
                    st.timer_running = !st.timer_running;
                    st.timer_finished = false;
                }
                v.sync_ui();
            });
        }
        {
            let v = views.clone();
            timer_reset_btn.connect_clicked(move |_| {
                {
                    let mut st = v.state.borrow_mut();
                    st.timer_running = false;
                    st.timer_finished = false;
                    st.total_secs = 0;
                    st.remaining_secs = 0;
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

        views
    }

    pub fn is_running(&self) -> bool {
        let st = self.state.borrow();
        st.timer_running || st.sw_running()
    }

    pub fn set_stopwatch_mode(&self, stopwatch: bool) {
        if stopwatch {
            self.sw_tab_btn.set_active(true);
            self.mode_stack.set_visible_child_name("stopwatch");
        } else {
            self.timer_tab_btn.set_active(true);
            self.mode_stack.set_visible_child_name("timer");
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
            "Done!".to_string()
        } else {
            "00:00".to_string()
        };
        self.ear_label.set_text(&ear_text);

        // Sync Timer page.
        let timer_text = if st.timer_finished {
            "Done!".to_string()
        } else {
            format_mmss(st.remaining_secs)
        };
        self.timer_readout.set_text(&timer_text);
        if st.timer_finished {
            self.timer_readout.add_css_class("done");
        } else {
            self.timer_readout.remove_css_class("done");
        }
        self.timer_start_btn
            .set_label(if st.timer_running { "Pause" } else { "Start" });
        self.timer_start_btn.set_sensitive(st.remaining_secs > 0);
        let frac = if st.total_secs > 0 {
            (st.remaining_secs as f64 / st.total_secs as f64).clamp(0.0, 1.0)
        } else {
            0.0
        };
        self.timer_progress.set_fraction(frac);

        // Sync Stopwatch page.
        let ms = st.sw_elapsed_ms();
        self.sw_readout.set_text(&format_mmss_tenth(ms));
        self.sw_start_btn
            .set_label(if st.sw_running() { "Pause" } else { "Start" });
        self.sw_split_btn.set_sensitive(st.sw_running());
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
