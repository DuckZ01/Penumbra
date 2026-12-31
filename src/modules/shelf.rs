use gtk4::gdk;
use gtk4::gio;
use gtk4::glib;
use gtk4::prelude::*;
use std::cell::RefCell;
use std::fs;
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::time::{SystemTime, UNIX_EPOCH};

#[derive(Debug, Clone)]
pub struct ShelfItem {
    pub id: u64,
    pub path: PathBuf,
    pub display_name: String,
    /// True if Penumbra created a temp copy (e.g. dragged browser image or text snippet)
    /// that should be deleted when removed from the shelf.
    pub is_temp: bool,
}

#[derive(Clone)]
pub struct ShelfViews {
    pub page: gtk4::Box,
    items: Rc<RefCell<Vec<ShelfItem>>>,
    next_id: Rc<RefCell<u64>>,
    list_box: gtk4::Box,
    empty_box: gtk4::Box,
    clear_btn: gtk4::Button,
    count_label: gtk4::Label,
    on_drag_out_done: Rc<RefCell<Option<Rc<dyn Fn()>>>>,
}

impl ShelfViews {
    pub fn build() -> Self {
        let page = gtk4::Box::new(gtk4::Orientation::Vertical, 6);
        page.set_vexpand(true);
        page.set_hexpand(true);

        // Top mini-bar inside shelf: item count + Clear button.
        let top_bar = gtk4::Box::new(gtk4::Orientation::Horizontal, 8);
        let count_label = gtk4::Label::new(Some("Drop files, images, or text onto the notch"));
        count_label.add_css_class("shelf-hint");
        count_label.set_halign(gtk4::Align::Start);
        count_label.set_hexpand(true);

        let clear_btn = gtk4::Button::with_label("Clear");
        clear_btn.add_css_class("pill-btn");
        clear_btn.set_visible(false);

        top_bar.append(&count_label);
        top_bar.append(&clear_btn);
        page.append(&top_bar);

        // Empty drop-zone prompt.
        let empty_box = gtk4::Box::new(gtk4::Orientation::Vertical, 4);
        empty_box.add_css_class("shelf-dropzone");
        empty_box.set_vexpand(true);
        empty_box.set_valign(gtk4::Align::Fill);
        empty_box.set_halign(gtk4::Align::Fill);
        empty_box.set_margin_top(2);
        empty_box.set_margin_bottom(6);

        let drop_icon = gtk4::Image::from_icon_name("document-send-symbolic");
        drop_icon.set_pixel_size(24);
        drop_icon.add_css_class("shelf-drop-icon");
        drop_icon.set_valign(gtk4::Align::End);
        drop_icon.set_vexpand(true);

        let drop_lbl = gtk4::Label::new(Some("Drop here to park • Drag out anywhere"));
        drop_lbl.add_css_class("shelf-drop-label");
        drop_lbl.set_valign(gtk4::Align::Start);
        drop_lbl.set_vexpand(true);

        empty_box.append(&drop_icon);
        empty_box.append(&drop_lbl);

        // Horizontal scrollable strip of parked item tiles filling the tray height cleanly.
        let list_box = gtk4::Box::new(gtk4::Orientation::Horizontal, 10);
        list_box.set_valign(gtk4::Align::Fill);
        list_box.set_vexpand(true);
        list_box.set_halign(gtk4::Align::Start);
        list_box.set_margin_top(10);
        list_box.set_margin_bottom(10);
        list_box.set_margin_start(10);
        list_box.set_margin_end(10);

        let scroller = gtk4::ScrolledWindow::builder()
            .hscrollbar_policy(gtk4::PolicyType::Automatic)
            .vscrollbar_policy(gtk4::PolicyType::Never)
            .vexpand(true)
            .hexpand(true)
            .child(&list_box)
            .build();
        scroller.add_css_class("shelf-tray");

        // Overlay empty state vs populated strip cleanly via a Stack.
        let content_stack = gtk4::Stack::new();
        content_stack.set_vexpand(true);
        content_stack.add_named(&empty_box, Some("empty"));
        content_stack.add_named(&scroller, Some("items"));
        content_stack.set_visible_child_name("empty");
        page.append(&content_stack);

        let views = Self {
            page,
            items: Rc::new(RefCell::new(Vec::new())),
            next_id: Rc::new(RefCell::new(1)),
            list_box,
            empty_box,
            clear_btn: clear_btn.clone(),
            count_label,
            on_drag_out_done: Rc::new(RefCell::new(None)),
        };

        // Wire Clear button.
        {
            let v = views.clone();
            let content_stack = content_stack.clone();
            clear_btn.connect_clicked(move |_| {
                let removed: Vec<ShelfItem> = v.items.borrow_mut().drain(..).collect();
                for item in removed {
                    if item.is_temp {
                        let _ = fs::remove_file(&item.path);
                    }
                }
                v.rebuild_list(&content_stack);
            });
        }

        // Store content_stack reference on the page via widget data? Simpler: attach via helper method.
        let _ = content_stack;
        views
    }

    pub fn has_items(&self) -> bool {
        !self.items.borrow().is_empty()
    }

    pub fn set_on_drag_out_done<F: Fn() + 'static>(&self, cb: F) {
        *self.on_drag_out_done.borrow_mut() = Some(Rc::new(cb));
    }

    /// Attaches a DropTarget to `target_widget` (the whole island pill) so dragging
    /// files, browser images, or text over the notch auto-opens the shelf and parks them.
    pub fn attach_drop_target<FEnter, FLeave>(
        &self,
        target_widget: &impl IsA<gtk4::Widget>,
        on_drag_enter: FEnter,
        on_drag_leave: FLeave,
    ) where
        FEnter: Fn() + 'static,
        FLeave: Fn() + 'static,
    {
        let drop_target = gtk4::DropTarget::new(glib::Type::INVALID, gdk::DragAction::COPY);
        drop_target.set_types(&[
            gdk::FileList::static_type(),
            gdk::Texture::static_type(),
            String::static_type(),
        ]);

        let empty_box_enter = self.empty_box.clone();
        drop_target.connect_enter(move |_, _, _| {
            empty_box_enter.add_css_class("drag-active");
            on_drag_enter();
            gdk::DragAction::COPY
        });

        let empty_box_leave = self.empty_box.clone();
        drop_target.connect_leave(move |_| {
            empty_box_leave.remove_css_class("drag-active");
            on_drag_leave();
        });

        let views = self.clone();
        let empty_box_drop = self.empty_box.clone();
        drop_target.connect_drop(move |_, value, _, _| {
            empty_box_drop.remove_css_class("drag-active");
            views.handle_drop_value(value)
        });

        target_widget.add_controller(drop_target);
    }

    fn content_stack(&self) -> Option<gtk4::Stack> {
        self.page
            .last_child()
            .and_then(|w| w.downcast::<gtk4::Stack>().ok())
    }

    fn handle_drop_value(&self, value: &glib::Value) -> bool {
        let mut added_any = false;

        // 1. Local file(s): store as path references (preferred, zero copy!).
        if let Ok(file_list) = value.get::<gdk::FileList>() {
            for file in file_list.files() {
                if let Some(path) = file.path() {
                    self.add_item(path, false);
                    added_any = true;
                }
            }
        }
        // 2. Dropped image texture (e.g. dragged directly from a web browser): temp PNG fallback.
        else if let Ok(texture) = value.get::<gdk::Texture>() {
            if let Some(tmp_path) = save_temp_texture(&texture) {
                self.add_item(tmp_path, true);
                added_any = true;
            }
        }
        // 3. Dropped text or URI string: if it's a file:// URI use ref, else save temp .txt.
        else if let Ok(text) = value.get::<String>() {
            let trimmed = text.trim();
            if !trimmed.is_empty() {
                if let Some(path_str) = trimmed.strip_prefix("file://") {
                    let path = PathBuf::from(path_str);
                    if path.exists() {
                        self.add_item(path, false);
                        added_any = true;
                    }
                }
                if !added_any {
                    if let Some(tmp_path) = save_temp_text(trimmed) {
                        self.add_item(tmp_path, true);
                        added_any = true;
                    }
                }
            }
        }

        if added_any && let Some(stack) = self.content_stack() {
            self.rebuild_list(&stack);
        }
        added_any
    }

    fn add_item(&self, path: PathBuf, is_temp: bool) {
        // Avoid duplicate references to the exact same path.
        if !is_temp && self.items.borrow().iter().any(|it| it.path == path) {
            return;
        }
        let id = {
            let mut n = self.next_id.borrow_mut();
            let cur = *n;
            *n += 1;
            cur
        };
        let display_name = path
            .file_name()
            .map(|s| s.to_string_lossy().into_owned())
            .unwrap_or_else(|| "Item".to_string());

        self.items.borrow_mut().push(ShelfItem {
            id,
            path,
            display_name,
            is_temp,
        });
    }

    fn remove_item(&self, id: u64) {
        let mut removed_temp: Option<PathBuf> = None;
        self.items.borrow_mut().retain(|it| {
            if it.id == id {
                if it.is_temp {
                    removed_temp = Some(it.path.clone());
                }
                false
            } else {
                true
            }
        });
        if let Some(path) = removed_temp {
            let _ = fs::remove_file(path);
        }
        if let Some(stack) = self.content_stack() {
            self.rebuild_list(&stack);
        }
    }

    fn rebuild_list(&self, stack: &gtk4::Stack) {
        while let Some(child) = self.list_box.first_child() {
            self.list_box.remove(&child);
        }

        let snapshot = self.items.borrow().clone();
        if snapshot.is_empty() {
            stack.set_visible_child_name("empty");
            self.clear_btn.set_visible(false);
            self.count_label
                .set_text("Drop files, images, or text onto the notch");
            return;
        }

        stack.set_visible_child_name("items");
        self.clear_btn.set_visible(true);
        let plural = if snapshot.len() == 1 { "item" } else { "items" };
        self.count_label.set_text(&format!(
            "{} {} parked • drag out to any app",
            snapshot.len(),
            plural
        ));

        for item in snapshot {
            let card = self.build_item_card(&item);
            self.list_box.append(&card);
        }
    }

    fn build_item_card(&self, item: &ShelfItem) -> gtk4::Overlay {
        let overlay = gtk4::Overlay::new();
        overlay.add_css_class("shelf-card");
        overlay.set_vexpand(true);
        overlay.set_valign(gtk4::Align::Fill);
        overlay.set_size_request(104, 100);

        let vbox = gtk4::Box::new(gtk4::Orientation::Vertical, 6);
        vbox.set_halign(gtk4::Align::Center);
        vbox.set_valign(gtk4::Align::Center);
        vbox.set_margin_top(8);
        vbox.set_margin_bottom(8);
        vbox.set_margin_start(8);
        vbox.set_margin_end(8);

        // Render a crisp thumbnail for image files, or a native symbolic icon otherwise.
        if is_image_path(&item.path)
            && let Ok(texture) = gdk::Texture::from_filename(&item.path)
        {
            let pic = gtk4::Picture::for_paintable(&texture);
            pic.add_css_class("shelf-thumb");
            pic.set_content_fit(gtk4::ContentFit::Cover);
            pic.set_size_request(60, 60);
            pic.set_overflow(gtk4::Overflow::Hidden);
            vbox.append(&pic);
        } else {
            let icon_name = if item.path.is_dir() {
                "folder-symbolic"
            } else {
                "text-x-generic-symbolic"
            };
            let icon = gtk4::Image::from_icon_name(icon_name);
            icon.set_pixel_size(36);
            icon.add_css_class("shelf-file-icon");
            vbox.append(&icon);
        }

        let lbl = gtk4::Label::new(Some(&item.display_name));
        lbl.add_css_class("shelf-card-name");
        lbl.set_ellipsize(gtk4::pango::EllipsizeMode::Middle);
        lbl.set_max_width_chars(12);
        vbox.append(&lbl);

        overlay.set_child(Some(&vbox));

        // Tiny top-right remove button.
        let close_btn = gtk4::Button::from_icon_name("window-close-symbolic");
        close_btn.add_css_class("shelf-remove-btn");
        close_btn.set_halign(gtk4::Align::End);
        close_btn.set_valign(gtk4::Align::Start);
        let views = self.clone();
        let item_id = item.id;
        close_btn.connect_clicked(move |_| views.remove_item(item_id));
        overlay.add_overlay(&close_btn);

        // DragSource so the user can drag this parked file right out into any Wayland app!
        let drag_source = gtk4::DragSource::new();
        drag_source.set_actions(gdk::DragAction::COPY);
        let drag_path = item.path.clone();
        drag_source.connect_prepare(move |_, _, _| {
            let file = gio::File::for_path(&drag_path);
            let file_list = gdk::FileList::from_array(&[file]);
            Some(gdk::ContentProvider::for_value(&file_list.to_value()))
        });
        let done_cb = self.on_drag_out_done.clone();
        drag_source.connect_drag_end(move |_, _, _| {
            if let Some(cb) = done_cb.borrow().as_ref() {
                cb();
            }
        });
        let cancel_cb = self.on_drag_out_done.clone();
        drag_source.connect_drag_cancel(move |_, _, _| {
            if let Some(cb) = cancel_cb.borrow().as_ref() {
                cb();
            }
            false
        });
        overlay.add_controller(drag_source);

        overlay
    }
}

fn shelf_temp_dir() -> Option<PathBuf> {
    let mut dir = std::env::temp_dir();
    dir.push("penumbra-shelf");
    fs::create_dir_all(&dir).ok()?;
    Some(dir)
}

fn unique_stamp() -> u128 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis())
        .unwrap_or(0)
}

fn save_temp_texture(texture: &gdk::Texture) -> Option<PathBuf> {
    let mut path = shelf_temp_dir()?;
    path.push(format!("image-{}.png", unique_stamp()));
    texture.save_to_png(&path).ok()?;
    Some(path)
}

fn save_temp_text(text: &str) -> Option<PathBuf> {
    let mut path = shelf_temp_dir()?;
    path.push(format!("snippet-{}.txt", unique_stamp()));
    fs::write(&path, text).ok()?;
    Some(path)
}

fn is_image_path(path: &Path) -> bool {
    let Some(ext) = path.extension().and_then(|e| e.to_str()) else {
        return false;
    };
    matches!(
        ext.to_ascii_lowercase().as_str(),
        "png" | "jpg" | "jpeg" | "webp" | "gif" | "bmp" | "svg"
    )
}
