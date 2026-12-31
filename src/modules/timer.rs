use gtk4::glib;
use gtk4::prelude::*;
use std::cell::RefCell;
use std::process::Command;
use std::rc::Rc;
use std::time::Duration;

struct TimerState {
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
    start_btn: gtk4::Button,
}

impl TimerViews {
    pub fn build() -> Self {
        let state = Rc::new(RefCell::new(TimerState {
            remaining_secs: 5 * 60,
            running: false,
            finished: false,
        }));

        let page = gtk4::Box::new(gtk4::Orientation::Vertical, 10);
        page.set_vexpand(true);
        page.set_valign(gtk4::Align::Center);
        page.set_halign(gtk4::Align::Center);

        // Top row: -1m | 05:00 | +1m
        let readout_row = gtk4::Box::new(gtk4::Orientation::Horizontal, 16);
        readout_row.set_halign(gtk4::Align::Center);
        readout_row.set_valign(gtk4::Align::Center);

        let minus_btn = gtk4::Button::with_label("-1m");
        minus_btn.add_css_class("pill-btn");

        let readout = gtk4::Label::new(Some("05:00"));
        readout.add_css_class("timer-readout");

        let plus_btn = gtk4::Button::with_label("+1m");
        plus_btn.add_css_class("pill-btn");

        readout_row.append(&minus_btn);
        readout_row.append(&readout);
        readout_row.append(&plus_btn);

        // Preset row: 1m / 5m / 10m / 25m
        let presets_row = gtk4::Box::new(gtk4::Orientation::Horizontal, 6);
        presets_row.set_halign(gtk4::Align::Center);

        // Action row: Start/Pause + Reset
        let actions_row = gtk4::Box::new(gtk4::Orientation::Horizontal, 10);
        actions_row.set_halign(gtk4::Align::Center);

        let start_btn = gtk4::Button::with_label("Start");
        start_btn.add_css_class("timer-start-btn");

        let reset_btn = gtk4::Button::with_label("Reset");
        reset_btn.add_css_class("pill-btn");

        actions_row.append(&start_btn);
        actions_row.append(&reset_btn);

        page.append(&readout_row);
        page.append(&presets_row);
        page.append(&actions_row);

        let ear_label = gtk4::Label::new(Some("05:00"));
        ear_label.add_css_class("ear-timer");
        ear_label.set_visible(false);

        let views = Self {
            page,
            ear_label,
            state,
            readout,
            start_btn: start_btn.clone(),
        };

        for (label, secs) in [("1m", 60u64), ("5m", 300), ("10m", 600), ("25m", 1500)] {
            let btn = gtk4::Button::with_label(label);
            btn.add_css_class("timer-preset-btn");
            let v = views.clone();
            btn.connect_clicked(move |_| {
                {
                    let mut st = v.state.borrow_mut();
                    st.remaining_secs = secs;
                    st.running = false;
                    st.finished = false;
                }
                v.sync_ui();
            });
            presets_row.append(&btn);
        }

        {
            let v = views.clone();
            minus_btn.connect_clicked(move |_| {
                {
                    let mut st = v.state.borrow_mut();
                    st.remaining_secs = st.remaining_secs.saturating_sub(60).max(60);
                    st.finished = false;
                }
                v.sync_ui();
            });
        }

        {
            let v = views.clone();
            plus_btn.connect_clicked(move |_| {
                {
                    let mut st = v.state.borrow_mut();
                    st.remaining_secs = (st.remaining_secs + 60).min(99 * 60);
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
                        st.remaining_secs = 5 * 60;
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
                    st.remaining_secs = 5 * 60;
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
    }
}

fn format_mmss(secs: u64) -> String {
    let m = secs / 60;
    let s = secs % 60;
    format!("{m:02}:{s:02}")
}
