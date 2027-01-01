use gtk4::gdk;
use gtk4::gio;
use gtk4::glib;
use gtk4::prelude::*;
use std::cell::RefCell;
use std::fs;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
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
    selected_id: Rc<RefCell<Option<u64>>>,
    next_id: Rc<RefCell<u64>>,
    list_box: gtk4::Box,
    empty_box: gtk4::Box,
    clear_btn: gtk4::Button,
    count_label: gtk4::Label,
    action_bar: gtk4::Box,
    convert_box: gtk4::Box,
    on_drag_out_done: Rc<RefCell<Option<Rc<dyn Fn()>>>>,
}

impl ShelfViews {
    pub fn build() -> Self {
        let page = gtk4::Box::new(gtk4::Orientation::Vertical, 6);
        page.set_vexpand(true);
        page.set_hexpand(true);

        // Top mini-bar inside shelf: item count + Paste + Clear buttons.
        let top_bar = gtk4::Box::new(gtk4::Orientation::Horizontal, 6);
        let count_label = gtk4::Label::new(Some("Drop files, images, or text onto the notch"));
        count_label.add_css_class("shelf-hint");
        count_label.set_halign(gtk4::Align::Start);
        count_label.set_hexpand(true);

        let paste_btn = gtk4::Button::with_label("Paste");
        paste_btn.add_css_class("pill-btn");
        paste_btn.set_tooltip_text(Some("Park copied file, image, or text from clipboard"));

        let clear_btn = gtk4::Button::with_label("Clear");
        clear_btn.add_css_class("pill-btn");
        clear_btn.set_visible(false);

        top_bar.append(&count_label);
        top_bar.append(&paste_btn);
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

        // Inline quick-actions strip (shown when a parked file is clicked/selected;
        // avoids Wayland popups that would trigger `leave` and close the island).
        let action_bar = gtk4::Box::new(gtk4::Orientation::Horizontal, 6);
        action_bar.add_css_class("shelf-action-bar");
        action_bar.set_visible(false);

        let copy_path_btn = gtk4::Button::with_label("Copy Path");
        copy_path_btn.add_css_class("shelf-act-btn");

        let zip_btn = gtk4::Button::with_label("Zip");
        zip_btn.add_css_class("shelf-act-btn");

        let convert_box = gtk4::Box::new(gtk4::Orientation::Horizontal, 4);
        convert_box.set_visible(false);
        let to_png_btn = gtk4::Button::with_label("PNG");
        to_png_btn.add_css_class("shelf-act-btn");
        let to_jpg_btn = gtk4::Button::with_label("JPG");
        to_jpg_btn.add_css_class("shelf-act-btn");
        let to_webp_btn = gtk4::Button::with_label("WebP");
        to_webp_btn.add_css_class("shelf-act-btn");
        convert_box.append(&to_png_btn);
        convert_box.append(&to_jpg_btn);
        convert_box.append(&to_webp_btn);

        action_bar.append(&copy_path_btn);
        action_bar.append(&zip_btn);
        action_bar.append(&convert_box);
        page.append(&action_bar);

        let views = Self {
            page,
            items: Rc::new(RefCell::new(Vec::new())),
            selected_id: Rc::new(RefCell::new(None)),
            next_id: Rc::new(RefCell::new(1)),
            list_box,
            empty_box,
            clear_btn: clear_btn.clone(),
            count_label,
            action_bar,
            convert_box,
            on_drag_out_done: Rc::new(RefCell::new(None)),
        };

        // Wire Paste button (parks copied file, image/screenshot, or text from clipboard).
        {
            let v = views.clone();
            let content_stack = content_stack.clone();
            paste_btn.connect_clicked(move |_| {
                let pasted = paste_from_clipboard();
                if pasted.is_empty() {
                    v.flash_status("Clipboard empty");
                    return;
                }
                let mut label = "Pasted!";
                for (path, is_temp, kind_msg) in pasted {
                    v.add_item(path, is_temp);
                    label = kind_msg;
                }
                v.rebuild_list(&content_stack);
                v.flash_status(label);
            });
        }

        // Wire Clear button.
        {
            let v = views.clone();
            let content_stack = content_stack.clone();
            clear_btn.connect_clicked(move |_| {
                *v.selected_id.borrow_mut() = None;
                let removed: Vec<ShelfItem> = v.items.borrow_mut().drain(..).collect();
                for item in removed {
                    if item.is_temp {
                        let _ = fs::remove_file(&item.path);
                    }
                }
                v.rebuild_list(&content_stack);
            });
        }

        // Wire Copy Path action.
        {
            let v = views.clone();
            copy_path_btn.connect_clicked(move |_| {
                if let Some(item) = v.selected_item() {
                    let s = item.path.to_string_lossy().into_owned();
                    if copy_to_clipboard(&s) {
                        v.flash_status("Path copied!");
                    }
                }
            });
        }

        // Wire Zip action (uses `bsdtar -a -cf` into `/tmp/penumbra-shelf/` and parks the zip).
        {
            let v = views.clone();
            let content_stack = content_stack.clone();
            zip_btn.connect_clicked(move |_| {
                let Some(item) = v.selected_item() else {
                    return;
                };
                if let Some(zip_path) = zip_item_to_temp(&item.path) {
                    v.add_item(zip_path, true);
                    v.rebuild_list(&content_stack);
                    v.flash_status("Zipped & parked!");
                } else {
                    v.flash_status("Zip failed");
                }
            });
        }

        // Wire image format conversions (PNG / JPG / WebP via ffmpeg).
        for (btn, ext) in [
            (to_png_btn, "png"),
            (to_jpg_btn, "jpg"),
            (to_webp_btn, "webp"),
        ] {
            let v = views.clone();
            let content_stack = content_stack.clone();
            btn.connect_clicked(move |_| {
                let Some(item) = v.selected_item() else {
                    return;
                };
                if let Some(out_path) = convert_image_to_temp(&item.path, ext) {
                    v.add_item(out_path, true);
                    v.rebuild_list(&content_stack);
                    v.flash_status(&format!("Converted to {}!", ext.to_uppercase()));
                } else {
                    v.flash_status("Convert failed");
                }
            });
        }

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
        let mut child = self.page.first_child();
        while let Some(w) = child {
            if let Ok(stack) = w.clone().downcast::<gtk4::Stack>() {
                return Some(stack);
            }
            child = w.next_sibling();
        }
        None
    }

    fn selected_item(&self) -> Option<ShelfItem> {
        let sel = (*self.selected_id.borrow())?;
        self.items.borrow().iter().find(|it| it.id == sel).cloned()
    }

    fn flash_status(&self, msg: &str) {
        self.count_label.set_text(msg);
        let lbl = self.count_label.clone();
        let count = self.items.borrow().len();
        glib::timeout_add_local_once(std::time::Duration::from_millis(1400), move || {
            if count == 0 {
                lbl.set_text("Drop files, images, or text onto the notch");
            } else {
                let plural = if count == 1 { "item" } else { "items" };
                lbl.set_text(&format!("{count} {plural} parked • click for actions"));
            }
        });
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
        if *self.selected_id.borrow() == Some(id) {
            *self.selected_id.borrow_mut() = None;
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
            *self.selected_id.borrow_mut() = None;
            stack.set_visible_child_name("empty");
            self.clear_btn.set_visible(false);
            self.action_bar.set_visible(false);
            self.count_label
                .set_text("Drop files, images, or text onto the notch");
            return;
        }

        stack.set_visible_child_name("items");
        self.clear_btn.set_visible(true);
        let plural = if snapshot.len() == 1 { "item" } else { "items" };
        self.count_label.set_text(&format!(
            "{} {} parked • click for actions",
            snapshot.len(),
            plural
        ));

        let sel_id = *self.selected_id.borrow();
        let selected_item = sel_id.and_then(|id| snapshot.iter().find(|it| it.id == id));
        if let Some(it) = selected_item {
            self.action_bar.set_visible(true);
            self.convert_box.set_visible(is_image_path(&it.path));
        } else {
            self.action_bar.set_visible(false);
        }

        for item in snapshot {
            let is_sel = sel_id == Some(item.id);
            let card = self.build_item_card(&item, is_sel);
            self.list_box.append(&card);
        }
    }

    fn build_item_card(&self, item: &ShelfItem, is_selected: bool) -> gtk4::Overlay {
        let overlay = gtk4::Overlay::new();
        overlay.add_css_class("shelf-card");
        if is_selected {
            overlay.add_css_class("selected");
        }
        overlay.set_vexpand(true);
        overlay.set_valign(gtk4::Align::Fill);
        overlay.set_size_request(104, 100);

        // Click to select/deselect for inline quick actions (Copy Path / Zip / Convert).
        let click = gtk4::GestureClick::new();
        {
            let views = self.clone();
            let item_id = item.id;
            click.connect_released(move |_, _, _, _| {
                {
                    let mut sel = views.selected_id.borrow_mut();
                    if *sel == Some(item_id) {
                        *sel = None;
                    } else {
                        *sel = Some(item_id);
                    }
                }
                if let Some(stack) = views.content_stack() {
                    views.rebuild_list(&stack);
                }
            });
        }
        overlay.add_controller(click);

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

fn zip_item_to_temp(src: &Path) -> Option<PathBuf> {
    let parent = src.parent()?;
    let base = src.file_name()?.to_string_lossy();
    let stem = src.file_stem()?.to_string_lossy();
    let mut out = shelf_temp_dir()?;
    out.push(format!("{stem}.zip"));

    let status = Command::new("bsdtar")
        .args(["-a", "-cf"])
        .arg(&out)
        .arg("-C")
        .arg(parent)
        .arg(base.as_ref())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status()
        .ok()?;
    if status.success() && out.exists() {
        Some(out)
    } else {
        None
    }
}

fn convert_image_to_temp(src: &Path, ext: &str) -> Option<PathBuf> {
    let stem = src.file_stem()?.to_string_lossy();
    let mut out = shelf_temp_dir()?;
    out.push(format!("{stem}-{}.{ext}", unique_stamp() % 10_000));

    let status = Command::new("ffmpeg")
        .args(["-y", "-loglevel", "error", "-i"])
        .arg(src)
        .arg(&out)
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status()
        .ok()?;
    if status.success() && out.exists() {
        Some(out)
    } else {
        None
    }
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

/// Reads the Wayland clipboard via `wl-paste` and returns `(path, is_temp, status_msg)` items.
fn paste_from_clipboard() -> Vec<(PathBuf, bool, &'static str)> {
    let Ok(types_out) = Command::new("wl-paste").arg("--list-types").output() else {
        return Vec::new();
    };
    if !types_out.status.success() {
        return Vec::new();
    }
    let types = String::from_utf8_lossy(&types_out.stdout);

    // 1. Copied local files (`text/uri-list`).
    if types.lines().any(|t| t.trim() == "text/uri-list") {
        if let Ok(out) = Command::new("wl-paste")
            .args(["--type", "text/uri-list"])
            .output()
            && out.status.success()
        {
            let mut results = Vec::new();
            for line in String::from_utf8_lossy(&out.stdout).lines() {
                let trimmed = line.trim();
                if let Some(raw_path) = trimmed.strip_prefix("file://") {
                    let decoded = percent_decode_uri(raw_path);
                    let p = PathBuf::from(decoded);
                    if p.exists() {
                        results.push((p, false, "Pasted file!"));
                    }
                }
            }
            if !results.is_empty() {
                return results;
            }
        }
    }

    // 2. Copied image or screenshot (`image/png`, `image/jpeg`, `image/webp`).
    for (mime, ext) in [
        ("image/png", "png"),
        ("image/jpeg", "jpg"),
        ("image/webp", "webp"),
    ] {
        if types.lines().any(|t| t.trim() == mime) {
            if let Ok(out) = Command::new("wl-paste").args(["--type", mime]).output()
                && out.status.success()
                && !out.stdout.is_empty()
                && let Some(mut path) = shelf_temp_dir()
            {
                path.push(format!("clip-{}.{ext}", unique_stamp()));
                if fs::write(&path, &out.stdout).is_ok() {
                    return vec![(path, true, "Pasted image!")];
                }
            }
        }
    }

    // 3. Copied plain text snippet.
    if let Ok(out) = Command::new("wl-paste").arg("--no-newline").output()
        && out.status.success()
    {
        let text = String::from_utf8_lossy(&out.stdout);
        if !text.trim().is_empty()
            && let Some(path) = save_temp_text(&text)
        {
            return vec![(path, true, "Pasted snippet!")];
        }
    }

    Vec::new()
}

fn percent_decode_uri(input: &str) -> String {
    let mut out = Vec::with_capacity(input.len());
    let bytes = input.as_bytes();
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%' && i + 2 < bytes.len() {
            if let Ok(hex) = std::str::from_utf8(&bytes[i + 1..i + 3])
                && let Ok(val) = u8::from_str_radix(hex, 16)
            {
                out.push(val);
                i += 3;
                continue;
            }
        }
        out.push(bytes[i]);
        i += 1;
    }
    String::from_utf8_lossy(&out).into_owned()
}
