use gtk4::glib;
use gtk4::prelude::*;
use std::io::{BufRead, BufReader, Write};
use std::process::{Command, Stdio};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::Duration;

const MAX_HISTORY: usize = 12;

#[derive(Default)]
struct ClipboardState {
    items: Vec<String>,
    version: u64,
}

#[derive(Clone)]
pub struct ClipboardViews {
    pub page: gtk4::Box,
}

impl ClipboardViews {
    pub fn build() -> Self {
        let shared = Arc::new(Mutex::new(ClipboardState::default()));

        // Event-driven Wayland clipboard watcher via `wl-paste --watch` (0% CPU when idle).
        {
            let shared_bg = shared.clone();
            thread::spawn(move || clipboard_worker(shared_bg));
        }

        let page = gtk4::Box::new(gtk4::Orientation::Vertical, 6);
        page.set_vexpand(true);
        page.set_hexpand(true);

        let top_bar = gtk4::Box::new(gtk4::Orientation::Horizontal, 6);
        top_bar.set_visible(false);
        let hint_lbl = gtk4::Label::new(Some("Click any entry to copy"));
        hint_lbl.add_css_class("shelf-hint");
        hint_lbl.set_halign(gtk4::Align::Start);
        hint_lbl.set_hexpand(true);

        let clear_btn = gtk4::Button::with_label("Clear");
        clear_btn.add_css_class("pill-btn");

        top_bar.append(&hint_lbl);
        top_bar.append(&clear_btn);
        page.append(&top_bar);

        let list_box = gtk4::Box::new(gtk4::Orientation::Vertical, 5);
        list_box.set_vexpand(true);
        list_box.set_margin_top(8);
        list_box.set_margin_bottom(8);
        list_box.set_margin_start(8);
        list_box.set_margin_end(8);

        let scroller = gtk4::ScrolledWindow::builder()
            .hscrollbar_policy(gtk4::PolicyType::Never)
            .vscrollbar_policy(gtk4::PolicyType::Automatic)
            .vexpand(true)
            .hexpand(true)
            .child(&list_box)
            .build();
        scroller.add_css_class("shelf-tray");

        // Styled empty-state card matching File Shelf's visual language.
        let empty_card = gtk4::Box::new(gtk4::Orientation::Vertical, 5);
        empty_card.add_css_class("clip-empty-card");
        empty_card.set_vexpand(true);
        empty_card.set_hexpand(true);
        empty_card.set_valign(gtk4::Align::Fill);
        empty_card.set_halign(gtk4::Align::Fill);

        let empty_icon = gtk4::Image::from_icon_name("edit-paste-symbolic");
        empty_icon.add_css_class("clip-empty-icon");
        empty_icon.set_pixel_size(22);
        empty_icon.set_vexpand(true);
        empty_icon.set_valign(gtk4::Align::End);

        let empty_title = gtk4::Label::new(Some("Clipboard is empty"));
        empty_title.add_css_class("clip-empty-title");

        let empty_sub = gtk4::Label::new(Some("Copy text anywhere to save it here"));
        empty_sub.add_css_class("shelf-drop-label");
        empty_sub.set_vexpand(true);
        empty_sub.set_valign(gtk4::Align::Start);

        empty_card.append(&empty_icon);
        empty_card.append(&empty_title);
        empty_card.append(&empty_sub);

        let content_stack = gtk4::Stack::new();
        content_stack.set_vexpand(true);
        content_stack.set_hexpand(true);
        content_stack.add_named(&empty_card, Some("empty"));
        content_stack.add_named(&scroller, Some("items"));
        content_stack.set_visible_child_name("empty");
        page.append(&content_stack);

        // Clear history button.
        {
            let shared = shared.clone();
            clear_btn.connect_clicked(move |_| {
                if let Ok(mut g) = shared.lock() {
                    g.items.clear();
                    g.version = g.version.wrapping_add(1);
                }
            });
        }

        // Sync UI whenever clipboard history version changes.
        {
            let shared = shared.clone();
            let list_weak = list_box.downgrade();
            let top_weak = top_bar.downgrade();
            let stack_weak = content_stack.downgrade();
            let hint_weak = hint_lbl.downgrade();
            let mut last_ver = u64::MAX;

            glib::timeout_add_local(Duration::from_millis(300), move || {
                let (Some(list_box), Some(top_bar), Some(content_stack), Some(hint_lbl)) = (
                    list_weak.upgrade(),
                    top_weak.upgrade(),
                    stack_weak.upgrade(),
                    hint_weak.upgrade(),
                ) else {
                    return glib::ControlFlow::Break;
                };

                let maybe_items = if let Ok(g) = shared.lock() {
                    if g.version != last_ver {
                        last_ver = g.version;
                        Some(g.items.clone())
                    } else {
                        None
                    }
                } else {
                    None
                };

                if let Some(items) = maybe_items {
                    while let Some(child) = list_box.first_child() {
                        list_box.remove(&child);
                    }
                    top_bar.set_visible(!items.is_empty());

                    if items.is_empty() {
                        content_stack.set_visible_child_name("empty");
                    } else {
                        content_stack.set_visible_child_name("items");
                        for entry in items {
                            let preview = entry
                                .lines()
                                .map(str::trim)
                                .filter(|l| !l.is_empty())
                                .collect::<Vec<_>>()
                                .join(" ");

                            let row_btn = gtk4::Button::new();
                            row_btn.add_css_class("clip-row");
                            let lbl = gtk4::Label::new(Some(&preview));
                            lbl.set_halign(gtk4::Align::Start);
                            lbl.set_ellipsize(gtk4::pango::EllipsizeMode::End);
                            lbl.set_max_width_chars(46);
                            row_btn.set_child(Some(&lbl));

                            let text_to_copy = entry.clone();
                            let hint_for_click = hint_lbl.clone();
                            row_btn.connect_clicked(move |_| {
                                if copy_text(&text_to_copy) {
                                    hint_for_click.set_text("Copied!");
                                    let h = hint_for_click.clone();
                                    glib::timeout_add_local_once(
                                        Duration::from_millis(1200),
                                        move || h.set_text("Click any entry to copy"),
                                    );
                                }
                            });

                            list_box.append(&row_btn);
                        }
                    }
                }

                glib::ControlFlow::Continue
            });
        }

        Self { page }
    }
}

fn clipboard_worker(shared: Arc<Mutex<ClipboardState>>) {
    // Capture initial clipboard text if present.
    if let Some(initial) = read_clipboard_text() {
        push_entry(&shared, initial);
    }

    loop {
        // `wl-paste --watch` blocks with 0% CPU until the Wayland clipboard changes.
        let mut cmd = Command::new("wl-paste");
        cmd.args(["--type", "text", "--watch", "echo", "changed"])
            .stdout(Stdio::piped())
            .stderr(Stdio::null());
        crate::process::die_with_parent(&mut cmd);
        let Ok(mut child) = cmd.spawn() else {
            thread::sleep(Duration::from_secs(3));
            continue;
        };

        if let Some(stdout) = child.stdout.take() {
            let reader = BufReader::new(stdout);
            for line in reader.lines() {
                if line.is_err() {
                    break;
                }
                if let Some(text) = read_clipboard_text() {
                    push_entry(&shared, text);
                }
            }
        }
        let _ = child.kill();
        let _ = child.wait();
        thread::sleep(Duration::from_secs(1));
    }
}

fn read_clipboard_text() -> Option<String> {
    let out = Command::new("wl-paste")
        .args(["--no-newline", "--type", "text"])
        .stderr(Stdio::null())
        .output()
        .ok()?;
    if !out.status.success() {
        return None;
    }
    let text = String::from_utf8_lossy(&out.stdout).into_owned();
    if text.trim().is_empty() {
        return None;
    }
    Some(text)
}

fn push_entry(shared: &Arc<Mutex<ClipboardState>>, text: String) {
    if let Ok(mut g) = shared.lock() {
        if g.items.first().is_some_and(|first| first == &text) {
            return;
        }
        g.items.retain(|it| it != &text);
        g.items.insert(0, text);
        g.items.truncate(MAX_HISTORY);
        g.version = g.version.wrapping_add(1);
    }
}

fn copy_text(text: &str) -> bool {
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
