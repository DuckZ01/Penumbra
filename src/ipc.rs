use gtk4::glib;
use std::cell::RefCell;
use std::fs;
use std::io::{BufRead, BufReader, Write};
use std::os::unix::fs::PermissionsExt;
use std::os::unix::net::{UnixListener, UnixStream};
use std::path::PathBuf;
use std::rc::Rc;
use std::sync::mpsc;
use std::thread;
use std::time::Duration;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TabTarget {
    Media,
    Shelf,
    Timer,
    Stopwatch,
    Camera,
    Notes,
    Clipboard,
    Checklist,
    ColorPicker,
    Menu,
    Settings,
}

impl TabTarget {
    pub fn parse(s: &str) -> Option<Self> {
        match s.trim().to_ascii_lowercase().as_str() {
            "media" => Some(Self::Media),
            "shelf" => Some(Self::Shelf),
            "timer" => Some(Self::Timer),
            "stopwatch" => Some(Self::Stopwatch),
            "camera" => Some(Self::Camera),
            "notes" => Some(Self::Notes),
            "clipboard" => Some(Self::Clipboard),
            "checklist" => Some(Self::Checklist),
            "colorpicker" => Some(Self::ColorPicker),
            "menu" => Some(Self::Menu),
            "settings" => Some(Self::Settings),
            _ => None,
        }
    }

    pub fn as_str(&self) -> &'static str {
        match self {
            Self::Media => "media",
            Self::Shelf => "shelf",
            Self::Timer => "timer",
            Self::Stopwatch => "stopwatch",
            Self::Camera => "camera",
            Self::Notes => "notes",
            Self::Clipboard => "clipboard",
            Self::Checklist => "checklist",
            Self::ColorPicker => "colorpicker",
            Self::Menu => "menu",
            Self::Settings => "settings",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum HudTrigger {
    Volume,
    Muted,
    Brightness,
}

impl HudTrigger {
    pub fn parse(s: &str) -> Option<Self> {
        match s.trim().to_ascii_lowercase().as_str() {
            "volume" => Some(Self::Volume),
            "muted" => Some(Self::Muted),
            "brightness" => Some(Self::Brightness),
            _ => None,
        }
    }

    pub fn as_str(&self) -> &'static str {
        match self {
            Self::Volume => "volume",
            Self::Muted => "muted",
            Self::Brightness => "brightness",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum IpcCommand {
    Open,
    Close,
    Toggle,
    Pin,
    Unpin,
    Tab(TabTarget),
    Hud { kind: HudTrigger, percent: u8 },
    State,
}

impl IpcCommand {
    pub fn parse_tokens(tokens: &[&str]) -> Result<Self, String> {
        match tokens {
            ["open"] => Ok(Self::Open),
            ["close"] => Ok(Self::Close),
            ["toggle"] => Ok(Self::Toggle),
            ["pin"] => Ok(Self::Pin),
            ["unpin"] => Ok(Self::Unpin),
            ["state"] => Ok(Self::State),
            ["tab", name] => TabTarget::parse(name)
                .map(Self::Tab)
                .ok_or_else(|| format!("unknown tab '{name}' (expected: media, shelf, timer, stopwatch, camera, notes, clipboard, checklist, colorpicker, menu, settings)")),
            ["hud", kind_str, pct_str] => {
                let kind = HudTrigger::parse(kind_str).ok_or_else(|| {
                    format!("unknown hud kind '{kind_str}' (expected: volume, muted, brightness)")
                })?;
                let pct: u8 = pct_str
                    .parse::<u8>()
                    .ok()
                    .filter(|&v| v <= 100)
                    .ok_or_else(|| format!("invalid hud percentage '{pct_str}' (expected 0-100)"))?;
                Ok(Self::Hud { kind, percent: pct })
            }
            _ => Err(usage_text().to_string()),
        }
    }

    fn to_wire(self) -> String {
        match self {
            Self::Open => "open".to_string(),
            Self::Close => "close".to_string(),
            Self::Toggle => "toggle".to_string(),
            Self::Pin => "pin".to_string(),
            Self::Unpin => "unpin".to_string(),
            Self::State => "state".to_string(),
            Self::Tab(t) => format!("tab {}", t.as_str()),
            Self::Hud { kind, percent } => format!("hud {} {}", kind.as_str(), percent),
        }
    }
}

fn usage_text() -> &'static str {
    "Usage: penumbra ctl <command>\n\
     Commands:\n\
       open | close | toggle\n\
       pin | unpin\n\
       tab <media|shelf|timer|stopwatch|camera|notes|clipboard|checklist|colorpicker|menu|settings>\n\
       hud <volume|muted|brightness> <0-100>\n\
       state"
}

pub fn socket_path() -> PathBuf {
    if let Some(dir) = std::env::var_os("XDG_RUNTIME_DIR") {
        let mut p = PathBuf::from(dir);
        p.push("penumbra.sock");
        return p;
    }
    let uid = unsafe { libc::getuid() };
    PathBuf::from(format!("/tmp/penumbra-{uid}.sock"))
}

/// Client entry point for `penumbra ctl ...`. Connects directly to the Unix socket
/// without initializing GTK4 or Wayland, prints any response, and returns an exit code.
pub fn run_cli(args: &[String]) -> glib::ExitCode {
    if args.is_empty() || matches!(args[0].as_str(), "-h" | "--help" | "help") {
        println!("{}", usage_text());
        return glib::ExitCode::SUCCESS;
    }

    let refs: Vec<&str> = args.iter().map(String::as_str).collect();
    let cmd = match IpcCommand::parse_tokens(&refs) {
        Ok(c) => c,
        Err(msg) => {
            eprintln!("{msg}");
            return glib::ExitCode::FAILURE;
        }
    };

    let path = socket_path();
    let mut stream = match UnixStream::connect(&path) {
        Ok(s) => s,
        Err(e) => {
            eprintln!(
                "penumbra ctl: failed to connect to {} ({e}) — is penumbra running?",
                path.display()
            );
            return glib::ExitCode::FAILURE;
        }
    };
    let _ = stream.set_read_timeout(Some(Duration::from_secs(3)));
    let _ = stream.set_write_timeout(Some(Duration::from_secs(3)));

    let wire = format!("{}\n", cmd.to_wire());
    if let Err(e) = stream.write_all(wire.as_bytes()) {
        eprintln!("penumbra ctl: write failed: {e}");
        return glib::ExitCode::FAILURE;
    }
    let _ = stream.shutdown(std::net::Shutdown::Write);

    let mut line = String::new();
    let mut reader = BufReader::new(stream);
    if let Err(e) = reader.read_line(&mut line) {
        eprintln!("penumbra ctl: read failed: {e}");
        return glib::ExitCode::FAILURE;
    }

    let trimmed = line.trim_end_matches(['\r', '\n']);
    if trimmed == "OK" {
        glib::ExitCode::SUCCESS
    } else if let Some(payload) = trimmed.strip_prefix("OK ") {
        println!("{payload}");
        glib::ExitCode::SUCCESS
    } else if let Some(err) = trimmed.strip_prefix("ERR ") {
        eprintln!("penumbra ctl: {err}");
        glib::ExitCode::FAILURE
    } else {
        eprintln!("penumbra ctl: unexpected response '{trimmed}'");
        glib::ExitCode::FAILURE
    }
}

type MainThreadHandler = Rc<dyn Fn(IpcCommand) -> Result<String, String>>;

thread_local! {
    static HANDLER: RefCell<Option<MainThreadHandler>> = RefCell::new(None);
}

/// Registers the GTK main-thread command handler and starts the Unix socket listener.
pub fn start_server<F>(handler: F)
where
    F: Fn(IpcCommand) -> Result<String, String> + 'static,
{
    HANDLER.with(|slot| {
        *slot.borrow_mut() = Some(Rc::new(handler));
    });

    let path = socket_path();
    let _ = fs::remove_file(&path);

    let listener = match UnixListener::bind(&path) {
        Ok(l) => l,
        Err(e) => {
            eprintln!("[penumbra] failed to bind IPC socket {}: {e}", path.display());
            return;
        }
    };
    let _ = fs::set_permissions(&path, fs::Permissions::from_mode(0o600));

    thread::spawn(move || {
        for incoming in listener.incoming() {
            let Ok(mut stream) = incoming else {
                continue;
            };
            let _ = stream.set_read_timeout(Some(Duration::from_secs(2)));
            let _ = stream.set_write_timeout(Some(Duration::from_secs(2)));

            let mut line = String::new();
            {
                let mut reader = BufReader::new(&stream);
                if reader.read_line(&mut line).is_err() {
                    continue;
                }
            }

            let tokens: Vec<&str> = line.split_whitespace().collect();
            let response = match IpcCommand::parse_tokens(&tokens) {
                Ok(cmd) => {
                    let (tx, rx) = mpsc::sync_channel::<Result<String, String>>(1);
                    glib::MainContext::default().invoke(move || {
                        let res = HANDLER.with(|slot| match slot.borrow().as_ref() {
                            Some(f) => f(cmd),
                            None => Err("IPC handler not initialized".to_string()),
                        });
                        let _ = tx.send(res);
                    });
                    match rx.recv_timeout(Duration::from_secs(3)) {
                        Ok(Ok(body)) if body.is_empty() => "OK\n".to_string(),
                        Ok(Ok(body)) => format!("OK {}\n", body.replace('\n', " ")),
                        Ok(Err(err)) => format!("ERR {}\n", err.replace('\n', " ")),
                        Err(_) => "ERR main thread timed out\n".to_string(),
                    }
                }
                Err(err) => format!("ERR {}\n", err.replace('\n', " ")),
            };

            let _ = stream.write_all(response.as_bytes());
        }
    });
}

pub fn cleanup_socket() {
    let path = socket_path();
    let _ = fs::remove_file(path);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_all_commands() {
        assert_eq!(IpcCommand::parse_tokens(&["open"]), Ok(IpcCommand::Open));
        assert_eq!(IpcCommand::parse_tokens(&["close"]), Ok(IpcCommand::Close));
        assert_eq!(IpcCommand::parse_tokens(&["toggle"]), Ok(IpcCommand::Toggle));
        assert_eq!(IpcCommand::parse_tokens(&["pin"]), Ok(IpcCommand::Pin));
        assert_eq!(IpcCommand::parse_tokens(&["unpin"]), Ok(IpcCommand::Unpin));
        assert_eq!(IpcCommand::parse_tokens(&["state"]), Ok(IpcCommand::State));
        assert_eq!(
            IpcCommand::parse_tokens(&["tab", "settings"]),
            Ok(IpcCommand::Tab(TabTarget::Settings))
        );
        assert_eq!(
            IpcCommand::parse_tokens(&["tab", "stopwatch"]),
            Ok(IpcCommand::Tab(TabTarget::Stopwatch))
        );
        assert_eq!(
            IpcCommand::parse_tokens(&["hud", "volume", "75"]),
            Ok(IpcCommand::Hud {
                kind: HudTrigger::Volume,
                percent: 75,
            })
        );
        assert_eq!(
            IpcCommand::parse_tokens(&["hud", "muted", "0"]),
            Ok(IpcCommand::Hud {
                kind: HudTrigger::Muted,
                percent: 0,
            })
        );
        assert_eq!(
            IpcCommand::parse_tokens(&["hud", "brightness", "100"]),
            Ok(IpcCommand::Hud {
                kind: HudTrigger::Brightness,
                percent: 100,
            })
        );
        assert!(IpcCommand::parse_tokens(&["hud", "volume", "101"]).is_err());
        assert!(IpcCommand::parse_tokens(&["tab", "nope"]).is_err());
    }
}
