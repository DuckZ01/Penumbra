use gtk4::gdk;
use gtk4::glib;
use gtk4::prelude::*;
use libadwaita as adw;
use libadwaita::prelude::AnimationExt;
use std::cell::{Cell, RefCell};
use std::collections::HashMap;
use std::fs;
use std::process::Command;
use std::rc::Rc;
use std::sync::mpsc::{self, Receiver, Sender};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::{Duration, Instant};
use zbus::blocking::{Connection, Proxy};
use zbus::zvariant::{ObjectPath, OwnedValue};

#[derive(Debug, Clone, Default)]
pub struct MediaSnapshot {
    pub available: bool,
    pub playing: bool,
    pub player_name: String,
    pub player_count: usize,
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
    CyclePlayer,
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
    let mut pinned_bus: Option<String> = None;
    let mut active_track_id: Option<String> = None;

    loop {
        let mut cycle_requested = false;
        // Process any pending UI commands immediately.
        while let Ok(cmd) = cmd_rx.try_recv() {
            match cmd {
                MediaCommand::CyclePlayer => cycle_requested = true,
                other => {
                    if let Some(ref bus) = active_bus {
                        execute_command(&conn, bus, active_track_id.as_deref(), other);
                    }
                }
            }
        }

        let players = list_mpris_players(&conn);
        let active_players = collect_active_players(&conn, &players);

        if cycle_requested && active_players.len() > 1 {
            let cur_idx = active_bus
                .as_deref()
                .and_then(|b| active_players.iter().position(|(bus, _)| bus == b))
                .unwrap_or(0);
            let next_idx = (cur_idx + 1) % active_players.len();
            pinned_bus = Some(active_players[next_idx].0.clone());
        }

        let chosen = if let Some(ref pb) = pinned_bus {
            if let Some(found) = active_players.iter().find(|(bus, _)| bus == pb) {
                Some(found.clone())
            } else {
                pinned_bus = None;
                pick_best_from(&active_players)
            }
        } else {
            pick_best_from(&active_players)
        };

        let snap = if let Some((bus, playing)) = chosen {
            active_bus = Some(bus.clone());
            let mut s = read_player_state(&conn, &bus, playing);
            s.player_count = active_players.len();
            active_track_id = s.track_id.clone();

            if s.art_url != cached_art_url {
                cached_art_url = s.art_url.clone();
                cached_art_bytes = load_art_bytes(&cached_art_url).map(Arc::new);
            }
            s.art_bytes = cached_art_bytes.clone();
            s
        } else {
            active_bus = None;
            pinned_bus = None;
            active_track_id = None;
            MediaSnapshot::default()
        };

        if let Ok(mut guard) = latest.lock() {
            *guard = snap;
        }

        // Wait up to 350ms, waking up immediately if a user clicks a button.
        if let Ok(cmd) = cmd_rx.recv_timeout(Duration::from_millis(350)) {
            match cmd {
                MediaCommand::CyclePlayer => {
                    if active_players.len() > 1 {
                        let cur_idx = active_bus
                            .as_deref()
                            .and_then(|b| active_players.iter().position(|(bus, _)| bus == b))
                            .unwrap_or(0);
                        let next_idx = (cur_idx + 1) % active_players.len();
                        pinned_bus = Some(active_players[next_idx].0.clone());
                    }
                }
                other => {
                    if let Some(ref bus) = active_bus {
                        execute_command(&conn, bus, active_track_id.as_deref(), other);
                    }
                }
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

fn collect_active_players(conn: &Connection, players: &[String]) -> Vec<(String, bool)> {
    let mut out = Vec::new();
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
            out.push((bus.clone(), true));
        } else if status == "Paused" {
            out.push((bus.clone(), false));
        }
    }
    out.sort_by(|a, b| a.0.cmp(&b.0));
    out
}

fn pick_best_from(active: &[(String, bool)]) -> Option<(String, bool)> {
    active
        .iter()
        .find(|(_, playing)| *playing)
        .or_else(|| active.first())
        .cloned()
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
        player_count: 1,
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
        MediaCommand::CyclePlayer => {}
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

fn fetch_lrclib_lyrics(title: &str, artist: &str, duration_secs: i64) -> LyricsData {
    if title.is_empty() || title == "Unknown Track" {
        return LyricsData::NotFound;
    }
    let mut url = format!(
        "https://lrclib.net/api/get?track_name={}&artist_name={}",
        url_encode(title),
        url_encode(artist),
    );
    if duration_secs > 5 {
        url.push_str(&format!("&duration={duration_secs}"));
    }

    let Ok(resp) = ureq::get(&url)
        .header("User-Agent", "Penumbra/0.1 (Wayland Dynamic Island)")
        .config()
        .timeout_global(Some(Duration::from_secs(4)))
        .build()
        .call()
    else {
        return LyricsData::NotFound;
    };

    let Ok(body) = resp.into_body().read_to_string() else {
        return LyricsData::NotFound;
    };

    if let Some(synced_raw) = extract_json_string(&body, "syncedLyrics") {
        let parsed = parse_lrc(&synced_raw);
        if !parsed.is_empty() {
            return LyricsData::Synced(parsed);
        }
    }

    if let Some(plain_raw) = extract_json_string(&body, "plainLyrics") {
        let lines: Vec<String> = plain_raw
            .lines()
            .map(str::trim)
            .filter(|l| !l.is_empty())
            .map(String::from)
            .collect();
        if !lines.is_empty() {
            return LyricsData::Plain(lines);
        }
    }

    LyricsData::NotFound
}

fn url_encode(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for b in s.bytes() {
        if b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.' | b'~') {
            out.push(b as char);
        } else if b == b' ' {
            out.push('+');
        } else {
            out.push_str(&format!("%{b:02X}"));
        }
    }
    out
}

/// Extracts a JSON string field (handling `\"`, `\\`, `\n`, `\r`, `\t`) without needing serde_json.
fn extract_json_string(json: &str, key: &str) -> Option<String> {
    let needle = format!("\"{key}\":");
    let start = json.find(&needle)? + needle.len();
    let rest = json[start..].trim_start();
    if !rest.starts_with('"') {
        return None;
    }
    let mut chars = rest[1..].chars();
    let mut out = String::new();
    while let Some(c) = chars.next() {
        match c {
            '"' => return Some(out),
            '\\' => match chars.next()? {
                'n' => out.push('\n'),
                'r' => {}
                't' => out.push('\t'),
                '"' => out.push('"'),
                '\\' => out.push('\\'),
                '/' => out.push('/'),
                other => out.push(other),
            },
            other => out.push(other),
        }
    }
    None
}

fn parse_lrc(raw: &str) -> Vec<(i64, String)> {
    let mut out = Vec::new();
    for line in raw.lines() {
        let trimmed = line.trim();
        if !trimmed.starts_with('[') {
            continue;
        }
        let Some(end) = trimmed.find(']') else {
            continue;
        };
        let ts_str = &trimmed[1..end];
        let text = trimmed[end + 1..].trim();
        let Some((m_str, s_str)) = ts_str.split_once(':') else {
            continue;
        };
        let (Ok(mins), Ok(secs)) = (m_str.parse::<f64>(), s_str.parse::<f64>()) else {
            continue;
        };
        let us = ((mins * 60.0 + secs) * 1_000_000.0) as i64;
        out.push((
            us,
            if text.is_empty() {
                "♪".to_string()
            } else {
                text.to_string()
            },
        ));
    }
    out.sort_by_key(|(ts, _)| *ts);
    out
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

#[derive(Debug, Clone, Default)]
enum LyricsData {
    #[default]
    Idle,
    Loading,
    Synced(Vec<(i64, String)>),
    Plain(Vec<String>),
    NotFound,
}

fn target_scroll_for_label(
    scroller: &gtk4::ScrolledWindow,
    list: &gtk4::Box,
    label: &gtk4::Label,
) -> Option<f64> {
    let bounds = label.compute_bounds(list)?;
    let vadj = scroller.vadjustment();
    let page = vadj.page_size();
    let upper = vadj.upper();
    if page <= 1.0 || upper <= page {
        return None;
    }
    let center = bounds.y() as f64 + bounds.height() as f64 * 0.5;
    Some((center - page * 0.5).clamp(0.0, (upper - page).max(0.0)))
}

/// UI handles for updating both the expanded Media card and the left ambient ear thumbnail.
pub struct MediaViews {
    pub page: gtk4::Box,
    pub ear_art: gtk4::Picture,
    pub ear_fallback: gtk4::Image,
    backend: MediaBackend,
    art_frame: gtk4::Overlay,
    art_picture: gtk4::Picture,
    art_fallback: gtk4::Image,
    right_col: gtk4::Box,
    title_label: gtk4::Label,
    artist_label: gtk4::Label,
    prev_btn: gtk4::Button,
    play_btn: gtk4::Button,
    next_btn: gtk4::Button,
    player_btn: gtk4::Button,
    lyrics_btn: gtk4::ToggleButton,
    right_stack: gtk4::Stack,
    lyrics_scroller: gtk4::ScrolledWindow,
    lyrics_list: gtk4::Box,
    lyric_labels: RefCell<Vec<gtk4::Label>>,
    lyric_active_idx: Cell<Option<usize>>,
    lyric_rendered_sig: RefCell<String>,
    lyric_scroll_anim: RefCell<Option<adw::TimedAnimation>>,
    lyric_needs_snap: Rc<Cell<bool>>,
    scrub_scale: gtk4::Scale,
    pos_label: gtk4::Label,
    len_label: gtk4::Label,
    vol_mute_btn: gtk4::Button,
    vol_scale: gtk4::Scale,
    vol_pct_label: gtk4::Label,
    last_art_url: RefCell<String>,
    last_lyrics_key: RefCell<String>,
    lyrics_state: Arc<Mutex<LyricsData>>,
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

        let title_row = gtk4::Box::new(gtk4::Orientation::Horizontal, 8);
        title_row.set_hexpand(true);
        title_row.set_valign(gtk4::Align::Start);

        let title_box = gtk4::Box::new(gtk4::Orientation::Vertical, 2);
        title_box.set_hexpand(true);
        title_box.set_valign(gtk4::Align::Center);

        let title_label = gtk4::Label::new(Some("Nothing Playing"));
        title_label.add_css_class("media-title");
        title_label.set_halign(gtk4::Align::Start);
        title_label.set_ellipsize(gtk4::pango::EllipsizeMode::End);
        title_label.set_max_width_chars(22);

        let artist_label = gtk4::Label::new(Some("Play music or a video to control it here"));
        artist_label.add_css_class("media-artist");
        artist_label.set_halign(gtk4::Align::Start);
        artist_label.set_ellipsize(gtk4::pango::EllipsizeMode::End);
        artist_label.set_max_width_chars(26);

        title_box.append(&title_label);
        title_box.append(&artist_label);

        let title_actions = gtk4::Box::new(gtk4::Orientation::Horizontal, 5);
        title_actions.set_valign(gtk4::Align::Start);
        title_actions.set_halign(gtk4::Align::End);

        let player_btn = gtk4::Button::from_icon_name("media-playlist-shuffle-symbolic");
        player_btn.add_css_class("media-lyrics-btn");
        player_btn.set_valign(gtk4::Align::Start);
        player_btn.set_halign(gtk4::Align::End);
        player_btn.set_visible(false);
        player_btn.set_tooltip_text(Some("Switch active player"));
        {
            let b = backend.clone();
            player_btn.connect_clicked(move |_| b.send(MediaCommand::CyclePlayer));
        }

        let lyrics_btn = gtk4::ToggleButton::new();
        lyrics_btn.set_icon_name("audio-input-microphone-symbolic");
        lyrics_btn.add_css_class("media-lyrics-btn");
        lyrics_btn.set_valign(gtk4::Align::Start);
        lyrics_btn.set_halign(gtk4::Align::End);
        lyrics_btn.set_sensitive(false);
        lyrics_btn.set_tooltip_text(Some("Lyrics"));

        title_actions.append(&player_btn);
        title_actions.append(&lyrics_btn);

        title_row.append(&title_box);
        title_row.append(&title_actions);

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

        right_col.append(&title_row);
        right_col.append(&controls);
        right_col.append(&bottom_bars);

        // Continuous scrolling lyrics reel with top & bottom fade masks.
        let lyrics_page = gtk4::Box::new(gtk4::Orientation::Vertical, 4);
        lyrics_page.set_hexpand(true);
        lyrics_page.set_vexpand(true);
        lyrics_page.set_valign(gtk4::Align::Fill);

        let lyrics_header = gtk4::Box::new(gtk4::Orientation::Horizontal, 6);
        let lyrics_hdr_lbl = gtk4::Label::new(Some("Lyrics"));
        lyrics_hdr_lbl.add_css_class("media-title");
        lyrics_hdr_lbl.set_hexpand(true);
        lyrics_hdr_lbl.set_halign(gtk4::Align::Start);
        lyrics_hdr_lbl.set_valign(gtk4::Align::Center);

        let lyrics_back_btn = gtk4::Button::from_icon_name("go-previous-symbolic");
        lyrics_back_btn.add_css_class("media-lyrics-btn");
        lyrics_back_btn.set_tooltip_text(Some("Back to controls"));
        lyrics_header.append(&lyrics_hdr_lbl);
        lyrics_header.append(&lyrics_back_btn);

        let lyrics_list = gtk4::Box::new(gtk4::Orientation::Vertical, 6);
        lyrics_list.set_hexpand(true);
        lyrics_list.set_halign(gtk4::Align::Fill);

        let lyrics_scroller = gtk4::ScrolledWindow::new();
        lyrics_scroller.set_policy(gtk4::PolicyType::Never, gtk4::PolicyType::External);
        lyrics_scroller.set_vexpand(true);
        lyrics_scroller.set_hexpand(true);
        lyrics_scroller.set_child(Some(&lyrics_list));

        let fade_top = gtk4::Box::new(gtk4::Orientation::Vertical, 0);
        fade_top.add_css_class("lyrics-fade-top");
        fade_top.set_size_request(-1, 20);
        fade_top.set_valign(gtk4::Align::Start);
        fade_top.set_hexpand(true);
        fade_top.set_can_target(false);

        let fade_bottom = gtk4::Box::new(gtk4::Orientation::Vertical, 0);
        fade_bottom.add_css_class("lyrics-fade-bottom");
        fade_bottom.set_size_request(-1, 20);
        fade_bottom.set_valign(gtk4::Align::End);
        fade_bottom.set_hexpand(true);
        fade_bottom.set_can_target(false);

        let lyrics_overlay = gtk4::Overlay::new();
        lyrics_overlay.set_vexpand(true);
        lyrics_overlay.set_hexpand(true);
        lyrics_overlay.set_child(Some(&lyrics_scroller));
        lyrics_overlay.add_overlay(&fade_top);
        lyrics_overlay.add_overlay(&fade_bottom);

        lyrics_page.append(&lyrics_header);
        lyrics_page.append(&lyrics_overlay);

        let right_stack = gtk4::Stack::new();
        right_stack.set_transition_type(gtk4::StackTransitionType::Crossfade);
        right_stack.set_transition_duration(150);
        right_stack.set_hexpand(true);
        right_stack.set_vexpand(true);
        right_stack.add_named(&right_col, Some("controls"));
        right_stack.add_named(&lyrics_page, Some("lyrics"));
        right_stack.set_visible_child_name("controls");

        let lyric_needs_snap = Rc::new(Cell::new(true));
        {
            let rs = right_stack.clone();
            let snap_flag = lyric_needs_snap.clone();
            lyrics_btn.connect_toggled(move |tb| {
                let active = tb.is_active();
                if active {
                    snap_flag.set(true);
                }
                rs.set_visible_child_name(if active { "lyrics" } else { "controls" });
            });
        }
        {
            let lb = lyrics_btn.clone();
            lyrics_back_btn.connect_clicked(move |_| lb.set_active(false));
        }

        // Two-finger horizontal trackpad swipe on the Media card skips Next / Previous track.
        {
            let scroll = gtk4::EventControllerScroll::new(
                gtk4::EventControllerScrollFlags::HORIZONTAL,
            );
            let accum = Rc::new(Cell::new(0.0f64));
            let last_skip = Rc::new(RefCell::new(Instant::now() - Duration::from_secs(2)));
            let b = backend.clone();
            scroll.connect_scroll(move |_, dx, _| {
                if dx.abs() < 0.01 {
                    return glib::Propagation::Proceed;
                }
                let mut last = last_skip.borrow_mut();
                if last.elapsed() < Duration::from_millis(450) {
                    accum.set(0.0);
                    return glib::Propagation::Stop;
                }
                let total = accum.get() + dx;
                if total >= 1.8 {
                    accum.set(0.0);
                    *last = Instant::now();
                    b.send(MediaCommand::Next);
                    return glib::Propagation::Stop;
                } else if total <= -1.8 {
                    accum.set(0.0);
                    *last = Instant::now();
                    b.send(MediaCommand::Previous);
                    return glib::Propagation::Stop;
                }
                accum.set(total);
                glib::Propagation::Stop
            });
            card.add_controller(scroll);
        }

        card.append(&art_frame);
        card.append(&right_stack);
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
            backend,
            art_frame,
            art_picture,
            art_fallback,
            right_col,
            title_label,
            artist_label,
            prev_btn,
            play_btn,
            next_btn,
            player_btn,
            lyrics_btn,
            right_stack,
            lyrics_scroller,
            lyrics_list,
            lyric_labels: RefCell::new(Vec::new()),
            lyric_active_idx: Cell::new(None),
            lyric_rendered_sig: RefCell::new(String::new()),
            lyric_scroll_anim: RefCell::new(None),
            lyric_needs_snap,
            scrub_scale,
            pos_label,
            len_label,
            vol_mute_btn,
            vol_scale,
            vol_pct_label,
            last_art_url: RefCell::new(String::new()),
            last_lyrics_key: RefCell::new(String::new()),
            lyrics_state: Arc::new(Mutex::new(LyricsData::Idle)),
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
        // Keep system volume bar in sync ONLY while the Media page is visible (zero idle forks).
        if self.page.is_mapped()
            && let Some((vol, muted)) = read_system_volume()
        {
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
            self.player_btn.set_visible(false);
            self.lyrics_btn.set_sensitive(false);
            self.pos_label.set_text("0:00");
            self.len_label.set_text("0:00");
            self.scrub_scale.set_sensitive(false);
            self.art_picture.set_visible(false);
            self.art_fallback.set_visible(true);
            self.ear_art.set_visible(false);
            self.ear_fallback.set_visible(true);
            self.last_art_url.borrow_mut().clear();
            self.last_lyrics_key.borrow_mut().clear();
            if let Ok(mut g) = self.lyrics_state.lock() {
                *g = LyricsData::Idle;
            }
            if self.lyrics_btn.is_active() {
                self.lyrics_btn.set_active(false);
                self.right_stack.set_visible_child_name("controls");
            }
            return;
        }

        self.prev_btn.set_sensitive(true);
        self.play_btn.set_sensitive(true);
        self.next_btn.set_sensitive(true);
        self.player_btn.set_visible(snap.player_count > 1);

        // Trigger background lrclib.net lookup when track changes.
        let lyrics_key = format!("{}|{}", snap.title, snap.artist);
        if *self.last_lyrics_key.borrow() != lyrics_key {
            *self.last_lyrics_key.borrow_mut() = lyrics_key;
            if let Ok(mut g) = self.lyrics_state.lock() {
                *g = LyricsData::Loading;
            }
            let title = snap.title.clone();
            let artist = snap.artist.clone();
            let duration_secs = (snap.length_us / 1_000_000).max(0);
            let state_bg = self.lyrics_state.clone();
            thread::spawn(move || {
                let data = fetch_lrclib_lyrics(&title, &artist, duration_secs);
                if let Ok(mut g) = state_bg.lock() {
                    *g = data;
                }
            });
        }

        let lyrics_guard = self.lyrics_state.lock().map(|g| g.clone()).unwrap_or_default();
        let has_lyrics = matches!(lyrics_guard, LyricsData::Synced(_) | LyricsData::Plain(_));
        self.lyrics_btn.set_sensitive(has_lyrics);
        if !has_lyrics && !matches!(lyrics_guard, LyricsData::Loading) && self.lyrics_btn.is_active() {
            self.lyrics_btn.set_active(false);
            self.right_stack.set_visible_child_name("controls");
        }

        // Update continuous scrolling lyrics reel when active.
        if self.lyrics_btn.is_active() {
            let guard = lyrics_guard;
            let sig = match &guard {
                LyricsData::Idle => "idle".to_string(),
                LyricsData::Loading => format!("loading:{}", *self.last_lyrics_key.borrow()),
                LyricsData::NotFound => format!("notfound:{}", *self.last_lyrics_key.borrow()),
                LyricsData::Plain(l) => format!("plain:{}:{}", *self.last_lyrics_key.borrow(), l.len()),
                LyricsData::Synced(e) => format!("synced:{}:{}", *self.last_lyrics_key.borrow(), e.len()),
            };

            let mut just_populated = false;
            if *self.lyric_rendered_sig.borrow() != sig {
                *self.lyric_rendered_sig.borrow_mut() = sig;
                just_populated = true;
                self.lyric_active_idx.set(None);
                if let Some(old) = self.lyric_scroll_anim.borrow_mut().take() {
                    old.pause();
                }

                while let Some(child) = self.lyrics_list.first_child() {
                    self.lyrics_list.remove(&child);
                }
                let mut labels = Vec::new();

                let add_spacer = |list: &gtk4::Box| {
                    let s = gtk4::Box::new(gtk4::Orientation::Vertical, 0);
                    s.set_size_request(-1, 56);
                    list.append(&s);
                };

                match &guard {
                    LyricsData::Idle | LyricsData::Loading | LyricsData::NotFound => {
                        let msg = match &guard {
                            LyricsData::Idle => "Play a track to load lyrics",
                            LyricsData::Loading => "Loading lyrics…",
                            _ => "No lyrics found for this track",
                        };
                        let spacer_top = gtk4::Box::new(gtk4::Orientation::Vertical, 0);
                        spacer_top.set_size_request(-1, 36);
                        self.lyrics_list.append(&spacer_top);

                        let lbl = gtk4::Label::new(Some(msg));
                        lbl.add_css_class("lyric-line");
                        lbl.add_css_class("active");
                        lbl.set_halign(gtk4::Align::Start);
                        lbl.set_xalign(0.0);
                        lbl.set_wrap(true);
                        self.lyrics_list.append(&lbl);
                    }
                    LyricsData::Plain(lines) => {
                        let pad = gtk4::Box::new(gtk4::Orientation::Vertical, 0);
                        pad.set_size_request(-1, 14);
                        self.lyrics_list.append(&pad);
                        for line in lines {
                            let lbl = gtk4::Label::new(Some(line));
                            lbl.add_css_class("lyric-line");
                            lbl.add_css_class("active");
                            lbl.set_halign(gtk4::Align::Fill);
                            lbl.set_xalign(0.0);
                            lbl.set_wrap(true);
                            self.lyrics_list.append(&lbl);
                        }
                        let pad_b = gtk4::Box::new(gtk4::Orientation::Vertical, 0);
                        pad_b.set_size_request(-1, 20);
                        self.lyrics_list.append(&pad_b);
                    }
                    LyricsData::Synced(entries) => {
                        add_spacer(&self.lyrics_list);
                        for (ts, text) in entries {
                            let lbl = gtk4::Label::new(Some(text));
                            lbl.add_css_class("lyric-line");
                            lbl.add_css_class("clickable");
                            lbl.set_halign(gtk4::Align::Fill);
                            lbl.set_xalign(0.0);
                            lbl.set_wrap(true);
                            lbl.set_cursor_from_name(Some("pointer"));
                            let click = gtk4::GestureClick::new();
                            let b = self.backend.clone();
                            let seek_us = *ts;
                            click.connect_released(move |_, _, _, _| {
                                b.send(MediaCommand::SetPosition(seek_us));
                            });
                            lbl.add_controller(click);
                            self.lyrics_list.append(&lbl);
                            labels.push(lbl);
                        }
                        add_spacer(&self.lyrics_list);
                    }
                }
                *self.lyric_labels.borrow_mut() = labels;
                self.lyrics_scroller.vadjustment().set_value(0.0);
            }

            if let LyricsData::Synced(entries) = &guard {
                let pos = snap.position_us;
                let idx = entries.iter().rposition(|(ts, _)| *ts <= pos).unwrap_or(0);
                let prev_idx = self.lyric_active_idx.get();
                let needs_snap = just_populated || self.lyric_needs_snap.replace(false);

                if prev_idx != Some(idx) || needs_snap {
                    let labels = self.lyric_labels.borrow();
                    if let Some(old_i) = prev_idx
                        && let Some(old_lbl) = labels.get(old_i)
                    {
                        old_lbl.remove_css_class("active");
                    }
                    if let Some(new_lbl) = labels.get(idx) {
                        new_lbl.add_css_class("active");
                        self.lyric_active_idx.set(Some(idx));

                        if needs_snap {
                            let scroller = self.lyrics_scroller.clone();
                            let list = self.lyrics_list.clone();
                            let lbl = new_lbl.clone();
                            glib::idle_add_local_once(move || {
                                if let Some(target_y) = target_scroll_for_label(&scroller, &list, &lbl) {
                                    scroller.vadjustment().set_value(target_y);
                                } else {
                                    glib::timeout_add_local_once(Duration::from_millis(40), move || {
                                        if let Some(target_y) = target_scroll_for_label(&scroller, &list, &lbl) {
                                            scroller.vadjustment().set_value(target_y);
                                        }
                                    });
                                }
                            });
                        } else if let Some(target_y) =
                            target_scroll_for_label(&self.lyrics_scroller, &self.lyrics_list, new_lbl)
                        {
                            let vadj = self.lyrics_scroller.vadjustment();
                            let from_y = vadj.value();
                            if (target_y - from_y).abs() > 0.5 {
                                let vadj_cb = vadj.clone();
                                let target = adw::CallbackAnimationTarget::new(move |val| {
                                    vadj_cb.set_value(val);
                                });
                                let anim = adw::TimedAnimation::new(
                                    &self.lyrics_scroller,
                                    from_y,
                                    target_y,
                                    340,
                                    target,
                                );
                                anim.set_easing(adw::Easing::EaseOutCubic);
                                let old = self.lyric_scroll_anim.borrow_mut().replace(anim.clone());
                                if let Some(prev_anim) = old {
                                    prev_anim.pause();
                                }
                                anim.play();
                            }
                        }
                    }
                }
            }
        }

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
