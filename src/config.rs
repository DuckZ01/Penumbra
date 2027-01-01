use serde::{Deserialize, Serialize};
use std::fs;
use std::path::PathBuf;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum ModuleId {
    Media,
    Shelf,
    Timer,
    Camera,
    Notes,
    Clipboard,
    Checklist,
    ColorPicker,
    Menu,
    Settings,
}

impl ModuleId {
    pub fn as_stack_name(&self) -> &'static str {
        match self {
            Self::Media => "media",
            Self::Shelf => "shelf",
            Self::Timer => "timer",
            Self::Camera => "camera",
            Self::Notes => "notes",
            Self::Clipboard => "clipboard",
            Self::Checklist => "checklist",
            Self::ColorPicker => "colorpicker",
            Self::Menu => "menu",
            Self::Settings => "settings",
        }
    }

    pub fn label(&self) -> &'static str {
        match self {
            Self::Media => "Media",
            Self::Shelf => "File Shelf",
            Self::Timer => "Timer",
            Self::Camera => "Camera",
            Self::Notes => "Notes",
            Self::Clipboard => "Clipboard",
            Self::Checklist => "Checklist",
            Self::ColorPicker => "Color Picker",
            Self::Menu => "Apps",
            Self::Settings => "Settings",
        }
    }
}

pub const EXPANDED_WIDTH: i32 = 520;
pub const EXPANDED_HEIGHT: i32 = 300;

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct NotchOverride {
    pub enabled: bool,
    pub width: i32,
    pub height: i32,
    pub top_offset: i32,
}

impl Default for NotchOverride {
    fn default() -> Self {
        Self {
            enabled: false,
            width: 200,
            height: 36,
            top_offset: 0,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct Config {
    pub default_module: ModuleId,
    pub smart_overrides: bool,
    pub ambient_ears_enabled: bool,
    pub hud_enabled: bool,
    pub hide_when_idle: bool,
    pub hover_open_delay_ms: u64,
    pub hover_close_delay_ms: u64,
    pub notch_override: NotchOverride,
}

impl Default for Config {
    fn default() -> Self {
        Self {
            default_module: ModuleId::Media,
            smart_overrides: true,
            ambient_ears_enabled: true,
            hud_enabled: true,
            hide_when_idle: true,
            hover_open_delay_ms: 110,
            hover_close_delay_ms: 260,
            notch_override: NotchOverride::default(),
        }
    }
}

impl Config {
    pub fn config_path() -> PathBuf {
        let mut dir = dirs::config_dir().unwrap_or_else(|| PathBuf::from("."));
        dir.push("penumbra");
        dir.push("config.toml");
        dir
    }

    pub fn load() -> Self {
        let path = Self::config_path();
        if let Ok(contents) = fs::read_to_string(&path)
            && let Ok(cfg) = toml::from_str::<Config>(&contents)
        {
            return cfg;
        }
        let cfg = Self::default();
        let _ = cfg.save();
        cfg
    }

    pub fn save(&self) -> Result<(), String> {
        let path = Self::config_path();
        if let Some(parent) = path.parent() {
            fs::create_dir_all(parent).map_err(|e| e.to_string())?;
        }
        let raw = toml::to_string_pretty(self).map_err(|e| e.to_string())?;
        fs::write(&path, raw).map_err(|e| e.to_string())
    }
}
