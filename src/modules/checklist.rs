use gtk4::prelude::*;
use serde::{Deserialize, Serialize};
use std::cell::RefCell;
use std::fs;
use std::path::PathBuf;
use std::rc::Rc;

#[derive(Debug, Clone, Serialize, Deserialize)]
struct TodoItem {
    text: String,
    done: bool,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
struct TodoStore {
    items: Vec<TodoItem>,
}

#[derive(Clone)]
pub struct ChecklistViews {
    pub page: gtk4::Box,
    items: Rc<RefCell<Vec<TodoItem>>>,
    list_box: gtk4::Box,
    content_stack: gtk4::Stack,
    clear_done_btn: gtk4::Button,
}

impl ChecklistViews {
    pub fn build() -> Self {
        let loaded = load_todos();
        let items = Rc::new(RefCell::new(loaded));

        let page = gtk4::Box::new(gtk4::Orientation::Vertical, 6);
        page.set_vexpand(true);
        page.set_hexpand(true);
        page.set_valign(gtk4::Align::Fill);
        page.set_halign(gtk4::Align::Fill);

        // Top quick-add row: minimalist input + Add + Clear Done.
        let top_row = gtk4::Box::new(gtk4::Orientation::Horizontal, 6);
        top_row.set_hexpand(true);

        let entry = gtk4::Entry::new();
        entry.add_css_class("todo-entry");
        entry.set_placeholder_text(Some("Add a task…"));
        entry.set_hexpand(true);

        let add_btn = gtk4::Button::from_icon_name("list-add-symbolic");
        add_btn.add_css_class("pill-icon-btn");
        add_btn.set_valign(gtk4::Align::Center);
        add_btn.set_tooltip_text(Some("Add task"));

        let clear_done_btn = gtk4::Button::with_label("Clear Done");
        clear_done_btn.add_css_class("pill-btn");
        clear_done_btn.set_visible(false);

        top_row.append(&entry);
        top_row.append(&add_btn);
        top_row.append(&clear_done_btn);
        page.append(&top_row);

        // Empty state card.
        let empty_box = gtk4::Box::new(gtk4::Orientation::Vertical, 4);
        empty_box.add_css_class("clip-empty-card");
        empty_box.set_hexpand(true);
        empty_box.set_vexpand(true);
        empty_box.set_halign(gtk4::Align::Fill);
        empty_box.set_valign(gtk4::Align::Fill);

        let empty_icon = gtk4::Image::from_icon_name("object-select-symbolic");
        empty_icon.add_css_class("clip-empty-icon");
        empty_icon.set_pixel_size(22);
        empty_icon.set_valign(gtk4::Align::End);
        empty_icon.set_vexpand(true);

        let empty_title = gtk4::Label::new(Some("All caught up"));
        empty_title.add_css_class("clip-empty-title");

        let empty_sub = gtk4::Label::new(Some("Type above and press Enter to add a task"));
        empty_sub.add_css_class("shelf-hint");
        empty_sub.set_valign(gtk4::Align::Start);
        empty_sub.set_vexpand(true);

        empty_box.append(&empty_icon);
        empty_box.append(&empty_title);
        empty_box.append(&empty_sub);

        // Scrollable list of tasks inside a clean #0d0d0d tray card.
        let list_box = gtk4::Box::new(gtk4::Orientation::Vertical, 5);
        list_box.set_hexpand(true);
        list_box.set_margin_top(8);
        list_box.set_margin_bottom(8);
        list_box.set_margin_start(8);
        list_box.set_margin_end(8);

        let scroller = gtk4::ScrolledWindow::builder()
            .hscrollbar_policy(gtk4::PolicyType::Never)
            .vscrollbar_policy(gtk4::PolicyType::Automatic)
            .propagate_natural_height(false)
            .vexpand(true)
            .hexpand(true)
            .child(&list_box)
            .build();
        scroller.add_css_class("shelf-tray");

        let content_stack = gtk4::Stack::new();
        content_stack.set_vexpand(true);
        content_stack.set_hexpand(true);
        content_stack.add_named(&empty_box, Some("empty"));
        content_stack.add_named(&scroller, Some("list"));
        page.append(&content_stack);

        let views = Self {
            page,
            items,
            list_box,
            content_stack,
            clear_done_btn: clear_done_btn.clone(),
        };

        // Add task helper shared by Enter key and `+` button.
        let do_add = {
            let v = views.clone();
            let entry = entry.clone();
            Rc::new(move || {
                let text = entry.text().trim().to_string();
                if text.is_empty() {
                    return;
                }
                entry.set_text("");
                {
                    let mut list = v.items.borrow_mut();
                    list.insert(0, TodoItem { text, done: false });
                    save_todos(&list);
                }
                v.rebuild();
            })
        };

        {
            let add = do_add.clone();
            entry.connect_activate(move |_| add());
        }
        {
            let add = do_add.clone();
            add_btn.connect_clicked(move |_| add());
        }
        {
            let v = views.clone();
            clear_done_btn.connect_clicked(move |_| {
                {
                    let mut list = v.items.borrow_mut();
                    list.retain(|item| !item.done);
                    save_todos(&list);
                }
                v.rebuild();
            });
        }

        views.rebuild();
        views
    }

    fn rebuild(&self) {
        while let Some(child) = self.list_box.first_child() {
            self.list_box.remove(&child);
        }

        let snapshot = self.items.borrow().clone();
        let any_done = snapshot.iter().any(|i| i.done);
        self.clear_done_btn.set_visible(any_done);

        if snapshot.is_empty() {
            self.content_stack.set_visible_child_name("empty");
            return;
        }
        self.content_stack.set_visible_child_name("list");

        for (idx, item) in snapshot.iter().enumerate() {
            let row = gtk4::Box::new(gtk4::Orientation::Horizontal, 8);
            row.add_css_class("todo-row");
            row.set_hexpand(true);

            let check = gtk4::CheckButton::new();
            check.add_css_class("todo-check");
            check.set_active(item.done);
            check.set_valign(gtk4::Align::Center);

            let lbl = gtk4::Label::new(Some(&item.text));
            lbl.add_css_class("todo-label");
            if item.done {
                lbl.add_css_class("done");
            }
            lbl.set_hexpand(true);
            lbl.set_halign(gtk4::Align::Start);
            lbl.set_ellipsize(gtk4::pango::EllipsizeMode::End);

            let del_btn = gtk4::Button::from_icon_name("window-close-symbolic");
            del_btn.add_css_class("todo-del-btn");
            del_btn.set_valign(gtk4::Align::Center);
            del_btn.set_tooltip_text(Some("Delete"));

            {
                let v = self.clone();
                check.connect_toggled(move |cb| {
                    {
                        let mut list = v.items.borrow_mut();
                        if let Some(it) = list.get_mut(idx) {
                            it.done = cb.is_active();
                        }
                        save_todos(&list);
                    }
                    v.rebuild();
                });
            }

            {
                let v = self.clone();
                del_btn.connect_clicked(move |_| {
                    {
                        let mut list = v.items.borrow_mut();
                        if idx < list.len() {
                            list.remove(idx);
                        }
                        save_todos(&list);
                    }
                    v.rebuild();
                });
            }

            row.append(&check);
            row.append(&lbl);
            row.append(&del_btn);
            self.list_box.append(&row);
        }
    }
}

fn todos_path() -> PathBuf {
    let mut dir = dirs::config_dir().unwrap_or_else(|| PathBuf::from("."));
    dir.push("penumbra");
    dir.push("checklist.toml");
    dir
}

fn load_todos() -> Vec<TodoItem> {
    let path = todos_path();
    fs::read_to_string(path)
        .ok()
        .and_then(|raw| toml::from_str::<TodoStore>(&raw).ok())
        .map(|s| s.items)
        .unwrap_or_default()
}

fn save_todos(items: &[TodoItem]) {
    let path = todos_path();
    if let Some(parent) = path.parent() {
        let _ = fs::create_dir_all(parent);
    }
    let store = TodoStore {
        items: items.to_vec(),
    };
    if let Ok(raw) = toml::to_string_pretty(&store) {
        let _ = fs::write(path, raw);
    }
}
