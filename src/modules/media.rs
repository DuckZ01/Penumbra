use crate::modules::audio::AudioVisualizer;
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
        let upgraded = upgrade_art_url(url);
        if upgraded != url
            && let Some(bytes) = fetch_url_bytes(&upgraded)
        {
            return Some(bytes);
        }
        return fetch_url_bytes(url);
    }
    None
}

fn fetch_url_bytes(url: &str) -> Option<Vec<u8>> {
    let resp = ureq::get(url)
        .header("User-Agent", "Penumbra/0.1 (Wayland Dynamic Island)")
        .config()
        .timeout_global(Some(Duration::from_secs(4)))
        .build()
        .call()
        .ok()?;
    let bytes = resp.into_body().read_to_vec().ok()?;
    if bytes.is_empty() { None } else { Some(bytes) }
}

/// Rewrites known small CDN thumbnail URLs (Apple Music, Spotify, YouTube Music) to hi-res variants.
fn upgrade_art_url(url: &str) -> String {
    // Spotify small album art (300px) -> full 640px
    if url.contains("i.scdn.co/image/ab67616d00001e02") {
        return url.replace("ab67616d00001e02", "ab67616d0000b273");
    }
    // Apple Music / iTunes CDN (`.../100x100bb.jpg`, `.../200x200bb.webp`, etc.) -> 600x600
    if url.contains("mzstatic.com/") {
        for small in [
            "60x60bb", "100x100bb", "120x120bb", "150x150bb", "170x170bb", "200x200bb",
            "250x250bb", "300x300bb", "100x100cc", "200x200cc",
        ] {
            if url.contains(small) {
                return url.replace(small, "600x600bb");
            }
        }
    }
    // Google / YouTube Music thumbnails (`=w120-h120-...` or `=s120-...`) -> 600x600
    if url.contains("googleusercontent.com/")
        && let Some(eq_idx) = url.rfind('=')
    {
        let suffix = &url[eq_idx + 1..];
        if suffix.starts_with('w') || suffix.starts_with('s') {
            return format!("{}=w600-h600-l90-rj", &url[..eq_idx]);
        }
    }
    url.to_string()
}

/// Fetches crisp hi-res album art (500-1000px) when MPRIS only gave a blurry thumbnail
/// (e.g. Chromium's 150x150 PNG). Tries Deezer's structured `artist:"..." track:"..."` API first
/// (highest accuracy for exact studio covers), then falls back to iTunes Search API.
fn fetch_hires_art(title: &str, artist: &str) -> Option<Vec<u8>> {
    let clean_title = clean_search_term(title);
    let clean_artist = clean_search_term(artist);
    if clean_title.len() < 2 || clean_artist.len() < 2 {
        return None;
    }
    if let Some(bytes) = fetch_hires_art_deezer(&clean_title, &clean_artist) {
        return Some(bytes);
    }
    fetch_hires_art_itunes(&clean_title, &clean_artist)
}

fn fetch_hires_art_deezer(clean_title: &str, clean_artist: &str) -> Option<Vec<u8>> {
    // Take primary artist before `&`, `,`, or `feat.` so collab tracks still match cleanly.
    let primary_artist = clean_artist
        .split(['&', ','])
        .next()
        .unwrap_or(clean_artist)
        .trim();
    if primary_artist.len() < 2 {
        return None;
    }
    let query = format!("artist:\"{primary_artist}\" track:\"{clean_title}\"");
    let url = format!(
        "https://api.deezer.com/search?q={}&limit=6",
        url_encode(&query)
    );
    let resp = ureq::get(&url)
        .header("User-Agent", "Penumbra/0.1 (Wayland Dynamic Island)")
        .config()
        .timeout_global(Some(Duration::from_secs(4)))
        .build()
        .call()
        .ok()?;
    let body = resp.into_body().read_to_string().ok()?;
    let cover_url = match_deezer_artwork(&body, clean_title, primary_artist)?;
    fetch_url_bytes(&cover_url)
}

fn match_deezer_artwork(json: &str, title: &str, primary_artist: &str) -> Option<String> {
    let want_title = normalize_match(title);
    let want_artist = normalize_match(primary_artist);
    if want_title.is_empty() || want_artist.is_empty() {
        return None;
    }

    let mut rest = json;
    let mut best_url: Option<String> = None;
    let mut best_score = 0u32;

    while let Some(pos) = rest.find("\"cover_big\"") {
        // Walk back to the start of the enclosing track item (`"readable":` marks each Deezer result).
        let item_start = rest[..pos].rfind("\"readable\":").unwrap_or(0);
        let after = &rest[pos + 11..];
        let item_end = after.find('}').map(|i| pos + 11 + i + 1).unwrap_or(rest.len());
        let chunk = &rest[item_start..item_end];
        rest = &rest[item_end.min(rest.len())..];

        // Prefer 500x500 (`cover_big`): 1.5x sharper than 333px retina display at 1/4 the GPU cost of 1000x1000.
        let Some(cover_url) = extract_json_string(chunk, "cover_big")
            .or_else(|| extract_json_string(chunk, "cover_xl"))
        else {
            continue;
        };
        let raw_title = extract_json_string(chunk, "title_short")
            .or_else(|| extract_json_string(chunk, "title"))
            .unwrap_or_default();
        let track_norm = normalize_match(&clean_search_term(&raw_title));
        let artist_norm = normalize_match(&extract_json_string(chunk, "name").unwrap_or_default());

        let title_match = !track_norm.is_empty()
            && (track_norm == want_title
                || track_norm.contains(&want_title)
                || want_title.contains(&track_norm));
        let artist_match = !artist_norm.is_empty()
            && (artist_norm.contains(&want_artist) || want_artist.contains(&artist_norm));

        if title_match && artist_match {
            let mut score: u32 = 12;
            if track_norm == want_title {
                score += 6;
            }
            if normalize_match(&raw_title) == want_title {
                score += 6;
            }
            let raw_lc = raw_title.to_lowercase();
            let title_lc = title.to_lowercase();
            for variant in ["instrumental", "acapella", "a cappella", "karaoke", "live", "remix"] {
                if raw_lc.contains(variant) && !title_lc.contains(variant) {
                    score = score.saturating_sub(8);
                }
            }
            if score > best_score {
                best_score = score;
                best_url = Some(cover_url);
            }
        }
    }

    best_url
}

fn fetch_hires_art_itunes(clean_title: &str, clean_artist: &str) -> Option<Vec<u8>> {
    let query = format!("{clean_artist} {clean_title}");
    let url = format!(
        "https://itunes.apple.com/search?term={}&entity=song&limit=6",
        url_encode(&query)
    );
    let resp = ureq::get(&url)
        .header("User-Agent", "Penumbra/0.1 (Wayland Dynamic Island)")
        .config()
        .timeout_global(Some(Duration::from_secs(4)))
        .build()
        .call()
        .ok()?;
    let body = resp.into_body().read_to_string().ok()?;
    let art_url = match_itunes_artwork(&body, clean_title, clean_artist)?;
    let hires_url = art_url
        .replace("100x100bb", "600x600bb")
        .replace("100x100cc", "600x600bb");
    fetch_url_bytes(&hires_url)
}

fn clean_search_term(s: &str) -> String {
    // Strip bracketed suffixes like "(Official Video)", "[feat. ...]", etc.
    let mut out = String::with_capacity(s.len());
    let mut depth = 0u32;
    for ch in s.chars() {
        match ch {
            '(' | '[' => depth = depth.saturating_add(1),
            ')' | ']' => depth = depth.saturating_sub(1),
            _ if depth == 0 => out.push(ch),
            _ => {}
        }
    }
    out.split_whitespace().collect::<Vec<_>>().join(" ")
}

fn normalize_match(s: &str) -> String {
    s.chars()
        .map(|c| {
            if c.is_alphanumeric() {
                c.to_ascii_lowercase()
            } else {
                ' '
            }
        })
        .collect::<String>()
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
}

fn match_itunes_artwork(json: &str, title: &str, artist: &str) -> Option<String> {
    let want_title = normalize_match(title);
    let want_artist = normalize_match(artist);
    let artist_words: Vec<&str> = want_artist
        .split_whitespace()
        .filter(|w| w.len() >= 2 && *w != "and" && *w != "feat" && *w != "ft")
        .collect();
    if want_title.is_empty() || artist_words.is_empty() {
        return None;
    }

    // Split top-level objects inside `"results":[ ... ]` by scanning for `"wrapperType"` entries.
    let mut rest = json;
    let mut best_url: Option<String> = None;
    let mut best_score = 0u32;

    while let Some(pos) = rest.find("\"artworkUrl100\"") {
        let obj_start = rest[..pos].rfind('{').unwrap_or(0);
        let after = &rest[pos + 15..];
        let obj_end = after.find('}').map(|i| pos + 15 + i + 1).unwrap_or(rest.len());
        let chunk = &rest[obj_start..obj_end];
        rest = &rest[obj_end.min(rest.len())..];

        let Some(art_url) = extract_json_string(chunk, "artworkUrl100") else {
            continue;
        };
        let raw_track = extract_json_string(chunk, "trackName").unwrap_or_default();
        let raw_collection = extract_json_string(chunk, "collectionName").unwrap_or_default();
        let track_name = normalize_match(&clean_search_term(&raw_track));
        let artist_name = normalize_match(&extract_json_string(chunk, "artistName").unwrap_or_default());

        let title_match = !track_name.is_empty()
            && (track_name == want_title
                || track_name.contains(&want_title)
                || want_title.contains(&track_name));
        let artist_hits = artist_words
            .iter()
            .filter(|w| artist_name.contains(*w))
            .count() as u32;

        if title_match && artist_hits > 0 {
            let mut score: u32 = 10 + artist_hits * 2;
            if track_name == want_title {
                score += 6;
            }
            if normalize_match(&raw_track) == want_title {
                score += 6;
            }
            // Prefer original studio release over instrumental/acapella/karaoke/live/remix variants
            // unless the playing title explicitly asks for that variant.
            let raw_meta_lc = format!("{} {}", raw_track.to_lowercase(), raw_collection.to_lowercase());
            let title_lc = title.to_lowercase();
            for variant in [
                "instrumental",
                "a cappella",
                "acapella",
                "karaoke",
                "live",
                "remix",
                "sped up",
                "slowed",
                "8-bit",
                "tribute",
            ] {
                if raw_meta_lc.contains(variant) && !title_lc.contains(variant) {
                    score = score.saturating_sub(8);
                }
            }
            if score > best_score {
                best_score = score;
                best_url = Some(art_url);
            }
        }
    }

    best_url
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
    audio_viz: AudioVisualizer,
    card: gtk4::Box,
    tint_provider: gtk4::CssProvider,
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
    last_hires_key: RefCell<String>,
    hires_art_slot: Arc<Mutex<Option<(String, Vec<u8>)>>>,
    last_lyrics_key: RefCell<String>,
    lyrics_state: Arc<Mutex<LyricsData>>,
    updating_scale: Rc<Cell<bool>>,
    updating_vol: Rc<Cell<bool>>,
    cached_title: RefCell<String>,
    cached_subtitle: RefCell<String>,
    cached_pos_str: RefCell<String>,
    cached_len_str: RefCell<String>,
    cached_len_secs: Cell<f64>,
    cached_playing: Cell<Option<bool>>,
    cached_vol_pct: Cell<i32>,
    cached_vol_icon: Cell<&'static str>,
}

impl MediaViews {
    pub fn build(backend: MediaBackend, audio_viz: AudioVisualizer) -> Self {
        let tint_provider = gtk4::CssProvider::new();
        if let Some(display) = gdk::Display::default() {
            gtk4::style_context_add_provider_for_display(
                &display,
                &tint_provider,
                gtk4::STYLE_PROVIDER_PRIORITY_APPLICATION + 1,
            );
        }

        let page = gtk4::Box::new(gtk4::Orientation::Vertical, 0);
        page.set_vexpand(true);
        page.set_hexpand(true);
        page.set_valign(gtk4::Align::Fill);
        page.set_halign(gtk4::Align::Fill);

        // Side-by-side Now Playing layout directly on the pitch-black island canvas.
        let card = gtk4::Box::new(gtk4::Orientation::Horizontal, 16);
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

        let artist_label = gtk4::Label::new(Some("No active media"));
        artist_label.add_css_class("media-artist");
        artist_label.set_halign(gtk4::Align::Start);
        artist_label.set_ellipsize(gtk4::pango::EllipsizeMode::End);
        artist_label.set_max_width_chars(26);

        title_box.append(&title_label);
        title_box.append(&artist_label);

        let title_actions = gtk4::Box::new(gtk4::Orientation::Horizontal, 5);
        title_actions.set_valign(gtk4::Align::Start);
        title_actions.set_halign(gtk4::Align::End);

        let player_btn = gtk4::Button::from_icon_name("object-flip-horizontal-symbolic");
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
        apply_tabular_nums(&pos_label);

        let scrub_scale = gtk4::Scale::with_range(gtk4::Orientation::Horizontal, 0.0, 1.0, 1.0);
        scrub_scale.add_css_class("media-scrub");
        scrub_scale.set_draw_value(false);
        scrub_scale.set_hexpand(true);
        scrub_scale.set_value(0.0);
        scrub_scale.set_sensitive(false);

        let len_label = gtk4::Label::new(Some("0:00"));
        len_label.add_css_class("media-time");
        apply_tabular_nums(&len_label);

        scrub_row.append(&pos_label);
        scrub_row.append(&scrub_scale);
        scrub_row.append(&len_label);

        // Volume row: clickable mute button + sleek 4px volume bar + live % readout.
        let vol_row = gtk4::Box::new(gtk4::Orientation::Horizontal, 8);
        vol_row.set_valign(gtk4::Align::End);

        let vol_mute_btn = gtk4::Button::from_icon_name("audio-volume-high-symbolic");
        vol_mute_btn.add_css_class("media-vol-btn");
        vol_mute_btn.set_valign(gtk4::Align::Center);
        vol_mute_btn.set_tooltip_text(Some("Mute / Unmute"));

        let vol_scale = gtk4::Scale::with_range(gtk4::Orientation::Horizontal, 0.0, 100.0, 2.0);
        vol_scale.add_css_class("media-scrub");
        vol_scale.add_css_class("media-vol");
        vol_scale.set_draw_value(false);
        vol_scale.set_hexpand(true);

        let vol_pct_label = gtk4::Label::new(Some("0%"));
        vol_pct_label.add_css_class("media-time");
        apply_tabular_nums(&vol_pct_label);
        vol_pct_label.set_width_chars(4);
        vol_pct_label.set_xalign(1.0);

        vol_row.append(&vol_mute_btn);
        vol_row.append(&vol_scale);
        vol_row.append(&vol_pct_label);

        let bottom_bars = gtk4::Box::new(gtk4::Orientation::Vertical, 4);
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
            audio_viz,
            card,
            tint_provider,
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
            last_hires_key: RefCell::new(String::new()),
            hires_art_slot: Arc::new(Mutex::new(None)),
            last_lyrics_key: RefCell::new(String::new()),
            lyrics_state: Arc::new(Mutex::new(LyricsData::Idle)),
            updating_scale,
            updating_vol,
            cached_title: RefCell::new("Nothing Playing".to_string()),
            cached_subtitle: RefCell::new("No active media".to_string()),
            cached_pos_str: RefCell::new("0:00".to_string()),
            cached_len_str: RefCell::new("0:00".to_string()),
            cached_len_secs: Cell::new(-1.0),
            cached_playing: Cell::new(None),
            cached_vol_pct: Cell::new(-1),
            cached_vol_icon: Cell::new("audio-volume-high-symbolic"),
        }
    }

    /// Sizes the square album art and right-column vertical rhythm for the fixed expanded canvas.
    pub fn update_for_content_height(&self, content_h: i32) {
        let size = (content_h - 46).clamp(112, 208);
        self.art_frame.set_size_request(size, size);
        self.art_picture.set_size_request(size, size);
        self.art_fallback.set_size_request(size, size);
        self.art_fallback.set_pixel_size((size / 3).clamp(32, 60));

        let spacing = ((content_h - 178) / 2).clamp(8, 28);
        self.right_col.set_spacing(spacing);
    }

    fn apply_art_tint(&self, rgb: Option<(u8, u8, u8)>) {
        if let Some((r, g, b)) = rgb {
            // Elliptical ambient wash centered along the cover's right edge so it blooms softly
            // behind the title/controls while fading to 0.0 before touching any box edge.
            // Keep `.media-art-frame` shadow-free (no per-frame FBO Gaussian blur during open/close).
            let css = format!(
                ".media-card.art-tinted {{\n    background: radial-gradient(ellipse 46% 50% at 46% 50%, rgba({r}, {g}, {b}, 0.28) 0%, rgba({r}, {g}, {b}, 0.13) 48%, rgba({r}, {g}, {b}, 0.03) 76%, rgba(0, 0, 0, 0) 100%);\n}}\n.media-art-frame.art-tinted {{\n    border-color: rgba({r}, {g}, {b}, 0.28);\n}}\n"
            );
            self.tint_provider.load_from_string(&css);
            self.card.add_css_class("art-tinted");
            self.art_frame.add_css_class("art-tinted");
            self.audio_viz.set_color(&format!("#{r:02x}{g:02x}{b:02x}"));
        } else {
            self.card.remove_css_class("art-tinted");
            self.art_frame.remove_css_class("art-tinted");
            self.audio_viz.set_color("#f2f2f6");
        }
    }

    fn apply_texture(&self, texture: &gdk::Texture) {
        let tint = extract_vibrant_rgb(texture);
        self.apply_art_tint(tint);
        self.art_picture.set_paintable(Some(texture));
        self.art_picture.set_visible(true);
        self.art_fallback.set_visible(false);

        self.ear_art.set_paintable(Some(texture));
        self.ear_art.set_visible(true);
        self.ear_fallback.set_visible(false);
    }

    pub fn apply_snapshot(&self, snap: &MediaSnapshot, sys_vol: Option<(f64, bool)>) {
        // Keep system volume bar in sync using HudViews' off-thread cached volume (only touch widgets on change).
        if let Some((vol, muted)) = sys_vol {
            let pct = if muted {
                0.0
            } else {
                (vol * 100.0).clamp(0.0, 100.0)
            };
            let pct_i = pct.round() as i32;
            if self.cached_vol_pct.get() != pct_i {
                self.cached_vol_pct.set(pct_i);
                self.updating_vol.set(true);
                self.vol_scale.set_value(pct);
                self.updating_vol.set(false);
                self.vol_pct_label.set_text(&format!("{pct_i}%"));
            }
            let icon = if muted || pct <= 0.5 {
                "audio-volume-muted-symbolic"
            } else if pct < 35.0 {
                "audio-volume-low-symbolic"
            } else if pct < 70.0 {
                "audio-volume-medium-symbolic"
            } else {
                "audio-volume-high-symbolic"
            };
            if self.cached_vol_icon.get() != icon {
                self.cached_vol_icon.set(icon);
                self.vol_mute_btn.set_icon_name(icon);
            }
        }
        if !snap.available {
            if *self.cached_title.borrow() != "Nothing Playing" {
                *self.cached_title.borrow_mut() = "Nothing Playing".to_string();
                self.title_label.set_text("Nothing Playing");
            }
            if *self.cached_subtitle.borrow() != "No active media" {
                *self.cached_subtitle.borrow_mut() = "No active media".to_string();
                self.artist_label.set_text("No active media");
            }
            if self.cached_playing.get() != Some(false) {
                self.cached_playing.set(Some(false));
                self.play_btn.set_icon_name("media-playback-start-symbolic");
            }
            self.prev_btn.set_sensitive(false);
            self.play_btn.set_sensitive(false);
            self.next_btn.set_sensitive(false);
            self.player_btn.set_visible(false);
            self.lyrics_btn.set_sensitive(false);
            if *self.cached_pos_str.borrow() != "0:00" {
                *self.cached_pos_str.borrow_mut() = "0:00".to_string();
                self.pos_label.set_text("0:00");
            }
            if *self.cached_len_str.borrow() != "0:00" {
                *self.cached_len_str.borrow_mut() = "0:00".to_string();
                self.len_label.set_text("0:00");
            }
            if self.cached_len_secs.get() != 0.0 {
                self.cached_len_secs.set(0.0);
                self.updating_scale.set(true);
                self.scrub_scale.set_range(0.0, 1.0);
                self.scrub_scale.set_value(0.0);
                self.updating_scale.set(false);
            }
            self.scrub_scale.set_sensitive(false);
            self.art_picture.set_visible(false);
            self.art_fallback.set_visible(true);
            self.ear_art.set_visible(false);
            self.ear_fallback.set_visible(true);
            if !self.last_art_url.borrow().is_empty() {
                self.last_art_url.borrow_mut().clear();
                self.apply_art_tint(None);
            }
            self.last_hires_key.borrow_mut().clear();
            if let Ok(mut g) = self.hires_art_slot.lock() {
                *g = None;
            }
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

        if *self.cached_title.borrow() != snap.title {
            *self.cached_title.borrow_mut() = snap.title.clone();
            self.title_label.set_text(&snap.title);
        }
        let subtitle = if snap.artist.eq_ignore_ascii_case(&snap.player_name) {
            snap.artist.clone()
        } else {
            format!("{} • {}", snap.artist, snap.player_name)
        };
        if *self.cached_subtitle.borrow() != subtitle {
            *self.cached_subtitle.borrow_mut() = subtitle.clone();
            self.artist_label.set_text(&subtitle);
        }
        if self.cached_playing.get() != Some(snap.playing) {
            self.cached_playing.set(Some(snap.playing));
            self.play_btn.set_icon_name(if snap.playing {
                "media-playback-pause-symbolic"
            } else {
                "media-playback-start-symbolic"
            });
        }

        let len_secs = (snap.length_us as f64 / 1_000_000.0).max(0.0);
        let pos_secs = (snap.position_us as f64 / 1_000_000.0).clamp(0.0, len_secs.max(1.0));

        let pos_str = format_time(snap.position_us);
        if *self.cached_pos_str.borrow() != pos_str {
            *self.cached_pos_str.borrow_mut() = pos_str.clone();
            self.pos_label.set_text(&pos_str);
        }
        let len_str = format_time(snap.length_us);
        if *self.cached_len_str.borrow() != len_str {
            *self.cached_len_str.borrow_mut() = len_str.clone();
            self.len_label.set_text(&len_str);
        }

        self.updating_scale.set(true);
        if len_secs > 0.5 {
            self.scrub_scale.set_sensitive(true);
            if (self.cached_len_secs.get() - len_secs).abs() > 0.25 {
                self.cached_len_secs.set(len_secs);
                self.scrub_scale.set_range(0.0, len_secs);
            }
            if (self.scrub_scale.value() - pos_secs).abs() > 0.25 {
                self.scrub_scale.set_value(pos_secs);
            }
        } else {
            self.scrub_scale.set_sensitive(false);
            if self.cached_len_secs.get() != 0.0 {
                self.cached_len_secs.set(0.0);
                self.scrub_scale.set_range(0.0, 1.0);
                self.scrub_scale.set_value(0.0);
            }
        }
        self.updating_scale.set(false);

        // Apply any freshly downloaded hi-res artwork that just arrived for the current track.
        let track_key = format!("{}|{}", snap.title, snap.artist);
        if let Ok(mut slot) = self.hires_art_slot.lock()
            && let Some((key, bytes)) = slot.take()
            && key == track_key
            && let Ok(texture) = gdk::Texture::from_bytes(&glib::Bytes::from(bytes.as_slice()))
        {
            self.apply_texture(&texture);
        }

        // Decode and apply album art texture only when URL changes.
        let mut last_url = self.last_art_url.borrow_mut();
        let url_changed = *last_url != snap.art_url;
        let mut needs_hires = false;
        if url_changed {
            *last_url = snap.art_url.clone();
            if let Some(ref bytes) = snap.art_bytes
                && let Ok(texture) = gdk::Texture::from_bytes(&glib::Bytes::from(bytes.as_slice()))
            {
                needs_hires = texture.width() < 320 || texture.height() < 320;
                self.apply_texture(&texture);
            } else {
                needs_hires = true;
                self.apply_art_tint(None);
                self.art_picture.set_visible(false);
                self.art_fallback.set_visible(true);
                self.ear_art.set_visible(false);
                self.ear_fallback.set_visible(true);
            }
        }
        drop(last_url);

        // If MPRIS only supplied a blurry thumbnail (e.g. Chromium 150x150), fetch crisp 600x600 art.
        let key_changed = *self.last_hires_key.borrow() != track_key;
        if (needs_hires || key_changed)
            && !snap.title.is_empty()
            && snap.title != "Unknown Track"
            && !snap.artist.eq_ignore_ascii_case(&snap.player_name)
            && (needs_hires || snap.art_url.starts_with("file://") || snap.art_url.is_empty())
        {
            if key_changed {
                *self.last_hires_key.borrow_mut() = track_key.clone();
                let title = snap.title.clone();
                let artist = snap.artist.clone();
                let slot_bg = self.hires_art_slot.clone();
                thread::spawn(move || {
                    if let Some(bytes) = fetch_hires_art(&title, &artist)
                        && let Ok(mut guard) = slot_bg.lock()
                    {
                        *guard = Some((track_key, bytes));
                    }
                });
            }
        }
    }
}

fn apply_tabular_nums(label: &gtk4::Label) {
    let attrs = gtk4::pango::AttrList::new();
    attrs.insert(gtk4::pango::AttrFontFeatures::new("tnum"));
    label.set_attributes(Some(&attrs));
}

/// Samples a `gdk::Texture` (downloaded as little-endian BGRA8) to pick a pleasant ambient tint.
/// Prefers vibrant album colors, and gracefully falls back to the cover's average tone for muted art.
fn extract_vibrant_rgb(texture: &gdk::Texture) -> Option<(u8, u8, u8)> {
    let w = texture.width() as usize;
    let h = texture.height() as usize;
    if w == 0 || h == 0 || w > 4096 || h > 4096 {
        return None;
    }
    let stride = w * 4;
    let mut data = vec![0u8; stride * h];
    texture.download(&mut data, stride);

    let step_x = (w / 20).max(1);
    let step_y = (h / 20).max(1);
    let mut best_score = 0.0f64;
    let mut best_rgb = (210u8, 210u8, 220u8);
    let mut sum_r = 0.0f64;
    let mut sum_g = 0.0f64;
    let mut sum_b = 0.0f64;
    let mut count = 0.0f64;

    for y in (0..h).step_by(step_y) {
        for x in (0..w).step_by(step_x) {
            let idx = y * stride + x * 4;
            let b = data[idx] as f64 / 255.0;
            let g = data[idx + 1] as f64 / 255.0;
            let r = data[idx + 2] as f64 / 255.0;
            let a = data[idx + 3] as f64 / 255.0;
            if a < 0.5 {
                continue;
            }
            let max = r.max(g).max(b);
            let min = r.min(g).min(b);
            let lum = (max + min) * 0.5;
            if lum > 0.08 && lum < 0.94 {
                sum_r += r;
                sum_g += g;
                sum_b += b;
                count += 1.0;
            }
            let sat = if max > 0.01 { (max - min) / max } else { 0.0 };
            let lum_weight = 1.0 - ((lum - 0.52).abs() * 1.9).min(1.0);
            let score = sat * 0.78 + lum_weight * 0.32;
            if sat > 0.16 && lum > 0.14 && lum < 0.88 && score > best_score {
                best_score = score;
                let lift = if max < 0.68 { 0.76 / max.max(0.01) } else { 1.0 };
                best_rgb = (
                    ((r * lift).min(1.0) * 255.0).round() as u8,
                    ((g * lift).min(1.0) * 255.0).round() as u8,
                    ((b * lift).min(1.0) * 255.0).round() as u8,
                );
            }
        }
    }

    if best_score > 0.24 {
        return Some(best_rgb);
    }

    // Fallback for monochrome / muted album art: use lifted average cover tone.
    if count > 0.0 {
        let mut r = sum_r / count;
        let mut g = sum_g / count;
        let mut b = sum_b / count;
        let max = r.max(g).max(b).max(0.01);
        let lift = (0.72 / max).clamp(0.9, 2.2);
        r = (r * lift).min(1.0);
        g = (g * lift).min(1.0);
        b = (b * lift).min(1.0);
        return Some((
            (r * 255.0).round() as u8,
            (g * 255.0).round() as u8,
            (b * 255.0).round() as u8,
        ));
    }

    None
}
