use gtk4::glib;
use gtk4::prelude::*;
use std::cell::RefCell;
use std::fs;
use std::io::Write;
use std::path::PathBuf;
use std::process::{Command, Stdio};
use std::rc::Rc;
use std::time::Duration;

#[derive(Clone)]
pub struct NotesViews {
    pub page: gtk4::Box,
}

impl NotesViews {
    pub fn build() -> Self {
        let page = gtk4::Box::new(gtk4::Orientation::Vertical, 6);
        page.set_vexpand(true);
        page.set_hexpand(true);

        // Mini toolbar: status + Copy + Clear.
        let top_bar = gtk4::Box::new(gtk4::Orientation::Horizontal, 6);
        let status_lbl = gtk4::Label::new(Some("Auto-saved scratchpad"));
        status_lbl.add_css_class("shelf-hint");
        status_lbl.set_halign(gtk4::Align::Start);
        status_lbl.set_hexpand(true);

        let copy_btn = gtk4::Button::with_label("Copy");
        copy_btn.add_css_class("pill-btn");

        let clear_btn = gtk4::Button::with_label("Clear");
        clear_btn.add_css_class("pill-btn");

        top_bar.append(&status_lbl);
        top_bar.append(&copy_btn);
        top_bar.append(&clear_btn);
        page.append(&top_bar);

        let buffer = gtk4::TextBuffer::new(None);
        if let Ok(existing) = fs::read_to_string(notes_path()) {
            buffer.set_text(&existing);
        }

        let text_view = gtk4::TextView::with_buffer(&buffer);
        text_view.add_css_class("notes-view");
        text_view.set_wrap_mode(gtk4::WrapMode::WordChar);
        text_view.set_top_margin(8);
        text_view.set_bottom_margin(8);
        text_view.set_left_margin(10);
        text_view.set_right_margin(10);

        let scroller = gtk4::ScrolledWindow::builder()
            .hscrollbar_policy(gtk4::PolicyType::Never)
            .vscrollbar_policy(gtk4::PolicyType::Automatic)
            .vexpand(true)
            .hexpand(true)
            .child(&text_view)
            .build();
        scroller.add_css_class("notes-frame");
        page.append(&scroller);

        // Debounced auto-save to ~/.config/penumbra/notes.txt.
        let save_timer: Rc<RefCell<Option<glib::SourceId>>> = Rc::new(RefCell::new(None));
        {
            let save_timer = save_timer.clone();
            let status_lbl = status_lbl.clone();
            buffer.connect_changed(move |buf| {
                if let Some(old) = save_timer.borrow_mut().take() {
                    old.remove();
                }
                status_lbl.set_text("Saving…");
                let text = buf
                    .text(&buf.start_iter(), &buf.end_iter(), false)
                    .to_string();
                let save_timer_inner = save_timer.clone();
                let status_inner = status_lbl.clone();
                let src = glib::timeout_add_local_once(Duration::from_millis(350), move || {
                    save_timer_inner.borrow_mut().take();
                    save_notes(&text);
                    status_inner.set_text("Saved");
                });
                *save_timer.borrow_mut() = Some(src);
            });
        }

        // Copy button.
        {
            let buffer = buffer.clone();
            let status_lbl = status_lbl.clone();
            copy_btn.connect_clicked(move |_| {
                let text = buffer
                    .text(&buffer.start_iter(), &buffer.end_iter(), false)
                    .to_string();
                if copy_to_clipboard(&text) {
                    status_lbl.set_text("Copied to clipboard");
                }
            });
        }

        // Clear button.
        {
            let buffer = buffer.clone();
            clear_btn.connect_clicked(move |_| {
                buffer.set_text("");
            });
        }

        Self { page }
    }
}

fn notes_path() -> PathBuf {
    let mut dir = dirs::config_dir().unwrap_or_else(|| PathBuf::from("."));
    dir.push("penumbra");
    dir.push("notes.txt");
    dir
}

fn save_notes(text: &str) {
    let path = notes_path();
    if let Some(parent) = path.parent() {
        let _ = fs::create_dir_all(parent);
    }
    let _ = fs::write(path, text);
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
