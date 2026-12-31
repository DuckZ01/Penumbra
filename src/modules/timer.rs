use gtk4::glib;
use gtk4::prelude::*;
use std::cell::RefCell;
use std::process::Command;
use std::rc::Rc;
use std::time::Duration;

struct TimerState {
    total_secs: u64,
    remaining_secs: u64,
    running: bool,
    finished: bool,
}

#[derive(Clone)]
pub struct TimerViews {
    pub page: gtk4::Box,
    pub ear_label: gtk4::Label,
    state: Rc<RefCell<TimerState>>,
    readout: gtk4::Label,
    progress: gtk4::ProgressBar,
    start_btn: gtk4::Button,
}

impl TimerViews {
    pub fn build() -> Self {
        let state = Rc::new(RefCell::new(TimerState {
            total_secs: 0,
            remaining_secs: 0,
            running: false,
            finished: false,
        }));

        let page = gtk4::Box::new(gtk4::Orientation::Vertical, 8);
        page.set_vexpand(true);
        page.set_hexpand(true);
        page.set_valign(gtk4::Align::Fill);
        page.set_halign(gtk4::Align::Fill);

        // Row 1: Full-width hero card with (-10m -1m | 00:00 | +1m +10m) + sleek bottom progress bar.
        let hero = gtk4::Box::new(gtk4::Orientation::Vertical, 8);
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

        // Row 2: Full-width homogeneous presets strip (shares vertical growth cleanly).
        let presets_row = gtk4::Box::new(gtk4::Orientation::Horizontal, 6);
        presets_row.set_homogeneous(true);
        presets_row.set_hexpand(true);
        presets_row.set_vexpand(true);

        // Row 3: Full-width action bar (Start/Pause + Reset, shares vertical growth cleanly).
        let actions_row = gtk4::Box::new(gtk4::Orientation::Horizontal, 8);
        actions_row.set_hexpand(true);
        actions_row.set_vexpand(true);

        let start_btn = gtk4::Button::with_label("Start");
        start_btn.add_css_class("timer-start-btn");
        start_btn.set_hexpand(true);
        start_btn.set_vexpand(true);
        start_btn.set_sensitive(false);

        let reset_btn = gtk4::Button::with_label("Reset");
        reset_btn.add_css_class("timer-reset-btn");
        reset_btn.set_vexpand(true);

        actions_row.append(&start_btn);
        actions_row.append(&reset_btn);

        page.append(&hero);
        page.append(&presets_row);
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
            start_btn: start_btn.clone(),
        };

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
                    st.running = false;
                    st.finished = false;
                }
                v.sync_ui();
            });
            presets_row.append(&btn);
        }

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
                    if !st.running || next > st.total_secs {
                        st.total_secs = next;
                    }
                    if st.remaining_secs == 0 {
                        st.running = false;
                    }
                    st.finished = false;
                }
                v.sync_ui();
            });
        }

        {
            let v = views.clone();
            start_btn.connect_clicked(move |_| {
                {
                    let mut st = v.state.borrow_mut();
                    if st.remaining_secs == 0 {
                        return;
                    }
                    if st.total_secs < st.remaining_secs {
                        st.total_secs = st.remaining_secs;
                    }
                    st.running = !st.running;
                    st.finished = false;
                }
                v.sync_ui();
            });
        }

        {
            let v = views.clone();
            reset_btn.connect_clicked(move |_| {
                {
                    let mut st = v.state.borrow_mut();
                    st.running = false;
                    st.finished = false;
                    st.total_secs = 0;
                    st.remaining_secs = 0;
                }
                v.sync_ui();
            });
        }

        // 1-second tick loop.
        {
            let v = views.clone();
            glib::timeout_add_local(Duration::from_secs(1), move || {
                let mut just_finished = false;
                {
                    let mut st = v.state.borrow_mut();
                    if st.running {
                        if st.remaining_secs > 1 {
                            st.remaining_secs -= 1;
                        } else {
                            st.remaining_secs = 0;
                            st.running = false;
                            st.finished = true;
                            just_finished = true;
                        }
                    }
                }
                v.sync_ui();
                if just_finished {
                    let _ = Command::new("notify-send")
                        .args(["Penumbra Timer", "Time's up!"])
                        .spawn();
                }
                glib::ControlFlow::Continue
            });
        }

        views
    }

    pub fn is_running(&self) -> bool {
        self.state.borrow().running
    }

    fn sync_ui(&self) {
        let st = self.state.borrow();
        let text = if st.finished {
            "Done!".to_string()
        } else {
            format_mmss(st.remaining_secs)
        };
        self.readout.set_text(&text);
        self.ear_label.set_text(&text);

        if st.finished {
            self.readout.add_css_class("done");
        } else {
            self.readout.remove_css_class("done");
        }

        self.start_btn
            .set_label(if st.running { "Pause" } else { "Start" });
        self.start_btn.set_sensitive(st.remaining_secs > 0);

        let frac = if st.total_secs > 0 {
            (st.remaining_secs as f64 / st.total_secs as f64).clamp(0.0, 1.0)
        } else {
            0.0
        };
        self.progress.set_fraction(frac);
    }
}

fn format_mmss(secs: u64) -> String {
    let m = secs / 60;
    let s = secs % 60;
    format!("{m:02}:{s:02}")
}
