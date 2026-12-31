use gtk4::gdk;
use gtk4::glib;
use gtk4::prelude::*;
use std::cell::Cell;
use std::collections::HashMap;
use std::fs;
use std::process::Command;
use std::rc::Rc;
use std::sync::mpsc::{self, Receiver, Sender};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::Duration;
use zbus::blocking::{Connection, Proxy};
use zbus::zvariant::{ObjectPath, OwnedValue};

#[derive(Debug, Clone, Default)]
pub struct MediaSnapshot {
    pub available: bool,
    pub playing: bool,
    pub player_name: String,
    pub title: String,
    pub artist: String,
    pub art_url: String,
    pub art_bytes: Option<Arc<Vec<u8>>>,
    pub track_id: Option<String>,
    pub position_us: i64,
    pub length_us: i64,
}

#[derive(Debug)]
pub enum MediaCommand {
    PlayPause,
    Next,
    Previous,
    SetPosition(i64),
}

#[derive(Clone)]
pub struct MediaBackend {
    latest: Arc<Mutex<MediaSnapshot>>,
    cmd_tx: Sender<MediaCommand>,
}

impl MediaBackend {
    pub fn start() -> Self {
        let latest = Arc::new(Mutex::new(MediaSnapshot::default()));
        let (cmd_tx, cmd_rx) = mpsc::channel::<MediaCommand>();

        let latest_bg = latest.clone();
        thread::spawn(move || mpris_worker(latest_bg, cmd_rx));

        Self { latest, cmd_tx }
    }

    pub fn snapshot(&self) -> MediaSnapshot {
        self.latest.lock().map(|g| g.clone()).unwrap_or_default()
    }

    pub fn send(&self, cmd: MediaCommand) {
        let _ = self.cmd_tx.send(cmd);
    }
}

fn mpris_worker(latest: Arc<Mutex<MediaSnapshot>>, cmd_rx: Receiver<MediaCommand>) {
    let Ok(conn) = Connection::session() else {
        eprintln!("[penumbra::media] failed to connect to session D-Bus");
        return;
    };

    let mut cached_art_url = String::new();
    let mut cached_art_bytes: Option<Arc<Vec<u8>>> = None;
    let mut active_bus: Option<String> = None;
    let mut active_track_id: Option<String> = None;

    loop {
        // Process any pending UI commands immediately.
        while let Ok(cmd) = cmd_rx.try_recv() {
            if let Some(ref bus) = active_bus {
                execute_command(&conn, bus, active_track_id.as_deref(), cmd);
            }
        }

        let players = list_mpris_players(&conn);
        let chosen = pick_best_player(&conn, &players);

        let snap = if let Some((bus, playing)) = chosen {
            active_bus = Some(bus.clone());
            let mut s = read_player_state(&conn, &bus, playing);
            active_track_id = s.track_id.clone();

            if s.art_url != cached_art_url {
                cached_art_url = s.art_url.clone();
                cached_art_bytes = load_art_bytes(&cached_art_url).map(Arc::new);
            }
            s.art_bytes = cached_art_bytes.clone();
            s
        } else {
            active_bus = None;
            active_track_id = None;
            MediaSnapshot::default()
        };

        if let Ok(mut guard) = latest.lock() {
            *guard = snap;
        }

        // Wait up to 350ms, waking up immediately if a user clicks a button.
        if let Ok(cmd) = cmd_rx.recv_timeout(Duration::from_millis(350)) {
            if let Some(ref bus) = active_bus {
                execute_command(&conn, bus, active_track_id.as_deref(), cmd);
            }
        }
    }
}

fn list_mpris_players(conn: &Connection) -> Vec<String> {
    let Ok(proxy) = Proxy::new(
        conn,
        "org.freedesktop.DBus",
        "/org/freedesktop/DBus",
        "org.freedesktop.DBus",
    ) else {
        return Vec::new();
    };
    let names: Vec<String> = proxy.call("ListNames", &()).unwrap_or_default();
    names
        .into_iter()
        .filter(|n| n.starts_with("org.mpris.MediaPlayer2."))
        .collect()
}

fn pick_best_player(conn: &Connection, players: &[String]) -> Option<(String, bool)> {
    let mut fallback: Option<(String, bool)> = None;
    for bus in players {
        let Ok(proxy) = Proxy::new(
            conn,
            bus.as_str(),
            "/org/mpris/MediaPlayer2",
            "org.mpris.MediaPlayer2.Player",
        ) else {
            continue;
        };
        let status: String = proxy
            .get_property("PlaybackStatus")
            .unwrap_or_else(|_| "Stopped".to_string());
        if status == "Playing" {
            return Some((bus.clone(), true));
        }
        if status == "Paused" && fallback.is_none() {
            fallback = Some((bus.clone(), false));
        }
    }
    fallback
}

fn read_player_state(conn: &Connection, bus: &str, playing: bool) -> MediaSnapshot {
    let Ok(proxy) = Proxy::new(
        conn,
        bus,
        "/org/mpris/MediaPlayer2",
        "org.mpris.MediaPlayer2.Player",
    ) else {
        return MediaSnapshot::default();
    };

    let meta: HashMap<String, OwnedValue> = proxy.get_property("Metadata").unwrap_or_default();
    let position_us: i64 = proxy.get_property("Position").unwrap_or(0);

    let title = meta
        .get("xesam:title")
        .and_then(|v| String::try_from(v.clone()).ok())
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| "Unknown Track".to_string());

    let artist = meta
        .get("xesam:artist")
        .and_then(|v| Vec::<String>::try_from(v.clone()).ok())
        .map(|list| list.join(", "))
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| clean_bus_name(bus));

    let art_url = meta
        .get("mpris:artUrl")
        .and_then(|v| String::try_from(v.clone()).ok())
        .unwrap_or_default();

    let track_id = meta
        .get("mpris:trackid")
        .and_then(|v| ObjectPath::try_from(v.clone()).ok())
        .map(|p| p.to_string())
        .or_else(|| {
            meta.get("mpris:trackid")
                .and_then(|v| String::try_from(v.clone()).ok())
        });

    let length_us = meta
        .get("mpris:length")
        .and_then(|v| {
            i64::try_from(v.clone())
                .ok()
                .or_else(|| u64::try_from(v.clone()).ok().map(|u| u as i64))
        })
        .unwrap_or(0);

    MediaSnapshot {
        available: true,
        playing,
        player_name: clean_bus_name(bus),
        title,
        artist,
        art_url,
        art_bytes: None,
        track_id,
        position_us: position_us.max(0),
        length_us: length_us.max(0),
    }
}

fn execute_command(conn: &Connection, bus: &str, track_id: Option<&str>, cmd: MediaCommand) {
    let Ok(proxy) = Proxy::new(
        conn,
        bus,
        "/org/mpris/MediaPlayer2",
        "org.mpris.MediaPlayer2.Player",
    ) else {
        return;
    };

    match cmd {
        MediaCommand::PlayPause => {
            let _: Result<(), _> = proxy.call("PlayPause", &());
        }
        MediaCommand::Next => {
            let _: Result<(), _> = proxy.call("Next", &());
        }
        MediaCommand::Previous => {
            let _: Result<(), _> = proxy.call("Previous", &());
        }
        MediaCommand::SetPosition(pos_us) => {
            if let Some(tid) = track_id
                && let Ok(obj_path) = ObjectPath::try_from(tid)
            {
                let _: Result<(), _> = proxy.call("SetPosition", &(obj_path, pos_us));
            }
        }
    }
}

fn clean_bus_name(bus: &str) -> String {
    let raw = bus
        .strip_prefix("org.mpris.MediaPlayer2.")
        .unwrap_or(bus)
        .split('.')
        .next()
        .unwrap_or("Media");
    let mut chars = raw.chars();
    match chars.next() {
        Some(c) => format!("{}{}", c.to_uppercase(), chars.as_str()),
        None => "Media".to_string(),
    }
}

fn load_art_bytes(url: &str) -> Option<Vec<u8>> {
    if url.is_empty() {
        return None;
    }
    if let Some(path) = url.strip_prefix("file://") {
        let decoded = percent_decode(path);
        return fs::read(decoded).ok();
    }
    if url.starts_with("http://") || url.starts_with("https://") {
        let resp = ureq::get(url)
            .config()
            .timeout_global(Some(Duration::from_secs(4)))
            .build()
            .call()
            .ok()?;
        let bytes = resp.into_body().read_to_vec().ok()?;
        return Some(bytes);
    }
    None
}

fn percent_decode(input: &str) -> String {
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

fn read_system_volume() -> Option<(f64, bool)> {
    let out = Command::new("wpctl")
        .args(["get-volume", "@DEFAULT_AUDIO_SINK@"])
        .output()
        .ok()?;
    if !out.status.success() {
        return None;
    }
    let text = String::from_utf8_lossy(&out.stdout);
    let muted = text.contains("MUTED");
    let vol: f64 = text.split_whitespace().nth(1)?.parse().ok()?;
    Some((vol.clamp(0.0, 1.0), muted))
}

fn format_time(us: i64) -> String {
    let total_secs = (us / 1_000_000).max(0);
    let mins = total_secs / 60;
    let secs = total_secs % 60;
    format!("{mins}:{secs:02}")
}

/// UI handles for updating both the expanded Media card and the left ambient ear thumbnail.
pub struct MediaViews {
    pub page: gtk4::Box,
    pub ear_art: gtk4::Picture,
    pub ear_fallback: gtk4::Image,
    art_frame: gtk4::Overlay,
    art_picture: gtk4::Picture,
    art_fallback: gtk4::Image,
    right_col: gtk4::Box,
    title_label: gtk4::Label,
    artist_label: gtk4::Label,
    prev_btn: gtk4::Button,
    play_btn: gtk4::Button,
    next_btn: gtk4::Button,
    scrub_scale: gtk4::Scale,
    pos_label: gtk4::Label,
    len_label: gtk4::Label,
    vol_mute_btn: gtk4::Button,
    vol_scale: gtk4::Scale,
    vol_pct_label: gtk4::Label,
    last_art_url: std::cell::RefCell<String>,
    updating_scale: Rc<Cell<bool>>,
    updating_vol: Rc<Cell<bool>>,
}

impl MediaViews {
    pub fn build(backend: MediaBackend) -> Self {
        let page = gtk4::Box::new(gtk4::Orientation::Vertical, 0);
        page.set_vexpand(true);
        page.set_hexpand(true);
        page.set_valign(gtk4::Align::Fill);
        page.set_halign(gtk4::Align::Fill);

        // Side-by-side Now Playing card: full-height square album art on the left,
        // Title/Artist -> Scrub bar -> Centered Controls -> Volume bar stacked on the right.
        let card = gtk4::Box::new(gtk4::Orientation::Horizontal, 14);
        card.add_css_class("media-card");
        card.set_vexpand(true);
        card.set_hexpand(true);
        card.set_valign(gtk4::Align::Fill);

        let art_frame = gtk4::Overlay::new();
        art_frame.add_css_class("media-art-frame");
        art_frame.set_size_request(140, 140);
        art_frame.set_valign(gtk4::Align::Center);
        art_frame.set_overflow(gtk4::Overflow::Hidden);

        let art_fallback = gtk4::Image::from_icon_name("audio-x-generic-symbolic");
        art_fallback.add_css_class("media-art-fallback");
        art_fallback.set_pixel_size(44);
        art_fallback.set_size_request(140, 140);

        let art_picture = gtk4::Picture::new();
        art_picture.set_content_fit(gtk4::ContentFit::Cover);
        art_picture.set_size_request(140, 140);
        art_picture.set_visible(false);

        art_frame.set_child(Some(&art_fallback));
        art_frame.add_overlay(&art_picture);

        let right_col = gtk4::Box::new(gtk4::Orientation::Vertical, 24);
        right_col.set_hexpand(true);
        right_col.set_vexpand(true);
        right_col.set_valign(gtk4::Align::Center);

        let title_box = gtk4::Box::new(gtk4::Orientation::Vertical, 2);
        title_box.set_valign(gtk4::Align::Start);

        let title_label = gtk4::Label::new(Some("Nothing Playing"));
        title_label.add_css_class("media-title");
        title_label.set_halign(gtk4::Align::Start);
        title_label.set_ellipsize(gtk4::pango::EllipsizeMode::End);
        title_label.set_max_width_chars(24);

        let artist_label = gtk4::Label::new(Some("Play music or a video to control it here"));
        artist_label.add_css_class("media-artist");
        artist_label.set_halign(gtk4::Align::Start);
        artist_label.set_ellipsize(gtk4::pango::EllipsizeMode::End);
        artist_label.set_max_width_chars(28);

        title_box.append(&title_label);
        title_box.append(&artist_label);

        let controls = gtk4::Box::new(gtk4::Orientation::Horizontal, 10);
        controls.set_halign(gtk4::Align::Center);
        controls.set_valign(gtk4::Align::Center);

        let prev_btn = gtk4::Button::from_icon_name("media-skip-backward-symbolic");
        prev_btn.add_css_class("media-ctrl-btn");
        prev_btn.set_valign(gtk4::Align::Center);
        prev_btn.set_halign(gtk4::Align::Center);

        let play_btn = gtk4::Button::from_icon_name("media-playback-start-symbolic");
        play_btn.add_css_class("media-ctrl-btn");
        play_btn.add_css_class("media-play-btn");
        play_btn.set_valign(gtk4::Align::Center);
        play_btn.set_halign(gtk4::Align::Center);

        let next_btn = gtk4::Button::from_icon_name("media-skip-forward-symbolic");
        next_btn.add_css_class("media-ctrl-btn");
        next_btn.set_valign(gtk4::Align::Center);
        next_btn.set_halign(gtk4::Align::Center);

        controls.append(&prev_btn);
        controls.append(&play_btn);
        controls.append(&next_btn);

        // Scrub bar row.
        let scrub_row = gtk4::Box::new(gtk4::Orientation::Horizontal, 8);
        scrub_row.set_valign(gtk4::Align::Center);

        let pos_label = gtk4::Label::new(Some("0:00"));
        pos_label.add_css_class("media-time");

        let scrub_scale = gtk4::Scale::with_range(gtk4::Orientation::Horizontal, 0.0, 1.0, 1.0);
        scrub_scale.add_css_class("media-scrub");
        scrub_scale.set_draw_value(false);
        scrub_scale.set_hexpand(true);

        let len_label = gtk4::Label::new(Some("0:00"));
        len_label.add_css_class("media-time");

        scrub_row.append(&pos_label);
        scrub_row.append(&scrub_scale);
        scrub_row.append(&len_label);

        // Volume row: clickable mute button + sleek 3px volume bar + live % readout.
        let vol_row = gtk4::Box::new(gtk4::Orientation::Horizontal, 8);
        vol_row.set_valign(gtk4::Align::End);

        let vol_mute_btn = gtk4::Button::from_icon_name("audio-volume-high-symbolic");
        vol_mute_btn.add_css_class("media-vol-btn");
        vol_mute_btn.set_valign(gtk4::Align::Center);
        vol_mute_btn.set_tooltip_text(Some("Mute / Unmute"));

        let vol_scale = gtk4::Scale::with_range(gtk4::Orientation::Horizontal, 0.0, 100.0, 2.0);
        vol_scale.add_css_class("media-scrub");
        vol_scale.set_draw_value(false);
        vol_scale.set_hexpand(true);

        let vol_pct_label = gtk4::Label::new(Some("0%"));
        vol_pct_label.add_css_class("media-time");
        vol_pct_label.set_width_chars(4);
        vol_pct_label.set_xalign(1.0);

        vol_row.append(&vol_mute_btn);
        vol_row.append(&vol_scale);
        vol_row.append(&vol_pct_label);

        let bottom_bars = gtk4::Box::new(gtk4::Orientation::Vertical, 2);
        bottom_bars.set_valign(gtk4::Align::End);
        bottom_bars.append(&scrub_row);
        bottom_bars.append(&vol_row);

        right_col.append(&title_box);
        right_col.append(&controls);
        right_col.append(&bottom_bars);

        card.append(&art_frame);
        card.append(&right_col);
        page.append(&card);

        // Left ambient ear miniature album art.
        let ear_art = gtk4::Picture::new();
        ear_art.add_css_class("ear-art");
        ear_art.set_content_fit(gtk4::ContentFit::Cover);
        ear_art.set_size_request(22, 22);
        ear_art.set_visible(false);

        let ear_fallback = gtk4::Image::from_icon_name("audio-x-generic-symbolic");
        ear_fallback.add_css_class("ear-icon");
        ear_fallback.set_pixel_size(13);

        // Wire transport buttons.
        {
            let b = backend.clone();
            prev_btn.connect_clicked(move |_| b.send(MediaCommand::Previous));
        }
        {
            let b = backend.clone();
            play_btn.connect_clicked(move |_| b.send(MediaCommand::PlayPause));
        }
        {
            let b = backend.clone();
            next_btn.connect_clicked(move |_| b.send(MediaCommand::Next));
        }

        // Wire interactive scrubbing (ignore programmatic updates).
        let updating_scale = Rc::new(Cell::new(false));
        {
            let b = backend.clone();
            let updating = updating_scale.clone();
            scrub_scale.connect_change_value(move |_, _, val| {
                if !updating.get() {
                    b.send(MediaCommand::SetPosition((val * 1_000_000.0) as i64));
                }
                glib::Propagation::Proceed
            });
        }

        // Wire interactive volume mute + slider via wpctl.
        let updating_vol = Rc::new(Cell::new(false));
        {
            vol_mute_btn.connect_clicked(move |_| {
                let _ = Command::new("wpctl")
                    .args(["set-mute", "@DEFAULT_AUDIO_SINK@", "toggle"])
                    .spawn();
            });
        }
        {
            let updating = updating_vol.clone();
            let pct_lbl = vol_pct_label.clone();
            vol_scale.connect_change_value(move |_, _, val| {
                if !updating.get() {
                    let snapped = ((val.clamp(0.0, 100.0) / 2.0).round() as i32) * 2;
                    pct_lbl.set_text(&format!("{snapped}%"));
                    let _ = Command::new("wpctl")
                        .args(["set-volume", "@DEFAULT_AUDIO_SINK@", &format!("{snapped}%")])
                        .spawn();
                }
                glib::Propagation::Proceed
            });
        }

        Self {
            page,
            ear_art,
            ear_fallback,
            art_frame,
            art_picture,
            art_fallback,
            right_col,
            title_label,
            artist_label,
            prev_btn,
            play_btn,
            next_btn,
            scrub_scale,
            pos_label,
            len_label,
            vol_mute_btn,
            vol_scale,
            vol_pct_label,
            last_art_url: std::cell::RefCell::new(String::new()),
            updating_scale,
            updating_vol,
        }
    }

    /// Dynamically sizes the square album art AND right-column vertical spacing
    /// so Media fits cleanly with zero clipping at every Open height (180..300px).
    pub fn update_for_content_height(&self, content_h: i32) {
        let size = (content_h - 42).clamp(96, 192);
        self.art_frame.set_size_request(size, size);
        self.art_picture.set_size_request(size, size);
        self.art_fallback.set_size_request(size, size);
        self.art_fallback.set_pixel_size((size / 3).clamp(28, 58));

        let spacing = ((content_h - 166) / 2).clamp(6, 26);
        self.right_col.set_spacing(spacing);
    }

    pub fn apply_snapshot(&self, snap: &MediaSnapshot) {
        // Keep system volume bar in sync even when nothing is playing.
        if let Some((vol, muted)) = read_system_volume() {
            let pct = if muted {
                0.0
            } else {
                (vol * 100.0).clamp(0.0, 100.0)
            };
            self.updating_vol.set(true);
            self.vol_scale.set_value(pct);
            self.updating_vol.set(false);
            self.vol_pct_label.set_text(&format!("{}%", pct.round() as i32));
            let icon = if muted || pct <= 0.5 {
                "audio-volume-muted-symbolic"
            } else if pct < 35.0 {
                "audio-volume-low-symbolic"
            } else if pct < 70.0 {
                "audio-volume-medium-symbolic"
            } else {
                "audio-volume-high-symbolic"
            };
            self.vol_mute_btn.set_icon_name(icon);
        }
        if !snap.available {
            self.title_label.set_text("Nothing Playing");
            self.artist_label
                .set_text("Play music or a video to control it here");
            self.play_btn.set_icon_name("media-playback-start-symbolic");
            self.prev_btn.set_sensitive(false);
            self.play_btn.set_sensitive(false);
            self.next_btn.set_sensitive(false);
            self.pos_label.set_text("0:00");
            self.len_label.set_text("0:00");
            self.scrub_scale.set_sensitive(false);
            self.art_picture.set_visible(false);
            self.art_fallback.set_visible(true);
            self.ear_art.set_visible(false);
            self.ear_fallback.set_visible(true);
            self.last_art_url.borrow_mut().clear();
            return;
        }

        self.prev_btn.set_sensitive(true);
        self.play_btn.set_sensitive(true);
        self.next_btn.set_sensitive(true);

        self.title_label.set_text(&snap.title);
        let subtitle = if snap.artist.eq_ignore_ascii_case(&snap.player_name) {
            snap.artist.clone()
        } else {
            format!("{} • {}", snap.artist, snap.player_name)
        };
        self.artist_label.set_text(&subtitle);
        self.play_btn.set_icon_name(if snap.playing {
            "media-playback-pause-symbolic"
        } else {
            "media-playback-start-symbolic"
        });

        let len_secs = (snap.length_us as f64 / 1_000_000.0).max(0.0);
        let pos_secs = (snap.position_us as f64 / 1_000_000.0).clamp(0.0, len_secs.max(1.0));

        self.pos_label.set_text(&format_time(snap.position_us));
        self.len_label.set_text(&format_time(snap.length_us));

        self.updating_scale.set(true);
        if len_secs > 0.5 {
            self.scrub_scale.set_sensitive(true);
            self.scrub_scale.set_range(0.0, len_secs);
            self.scrub_scale.set_value(pos_secs);
        } else {
            self.scrub_scale.set_sensitive(false);
            self.scrub_scale.set_range(0.0, 1.0);
            self.scrub_scale.set_value(0.0);
        }
        self.updating_scale.set(false);

        // Decode and apply album art texture only when URL changes.
        let mut last_url = self.last_art_url.borrow_mut();
        if *last_url != snap.art_url {
            *last_url = snap.art_url.clone();
            if let Some(ref bytes) = snap.art_bytes
                && let Ok(texture) = gdk::Texture::from_bytes(&glib::Bytes::from(bytes.as_slice()))
            {
                self.art_picture.set_paintable(Some(&texture));
                self.art_picture.set_visible(true);
                self.art_fallback.set_visible(false);

                self.ear_art.set_paintable(Some(&texture));
                self.ear_art.set_visible(true);
                self.ear_fallback.set_visible(false);
            } else {
                self.art_picture.set_visible(false);
                self.art_fallback.set_visible(true);
                self.ear_art.set_visible(false);
                self.ear_fallback.set_visible(true);
            }
        }
    }
}
