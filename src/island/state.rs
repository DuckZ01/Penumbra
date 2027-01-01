use crate::config::{Config, ModuleId};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum IslandState {
    Idle,
    Ambient,
    Expanded,
}

#[derive(Debug, Clone, Default)]
pub struct SmartContext {
    pub media_playing: bool,
    pub timer_running: bool,
    pub shelf_has_items: bool,
    pub dragging_file: bool,
    pub hud_active: bool,
    pub privacy_active: bool,
    pub fullscreen_active: bool,
}

impl SmartContext {
    /// Picks which module to open when the user hovers/activates the island.
    /// Priority: active drag > running timer > parked shelf items > user default.
    pub fn resolve_open_module(&self, config: &Config) -> ModuleId {
        if self.dragging_file {
            return ModuleId::Shelf;
        }
        if config.smart_overrides && self.timer_running {
            return ModuleId::Timer;
        }
        if config.smart_overrides && self.shelf_has_items {
            return ModuleId::Shelf;
        }
        match config.default_module {
            ModuleId::Menu | ModuleId::Settings => ModuleId::Media,
            other => other,
        }
    }

    /// Picks whether the collapsed island should rest in Idle or Ambient (Live Activities) state.
    pub fn resting_state(&self, config: &Config) -> IslandState {
        if self.fullscreen_active {
            return IslandState::Idle;
        }
        if config.hud_enabled && self.hud_active {
            return IslandState::Ambient;
        }
        if config.privacy_dots_enabled && self.privacy_active {
            return IslandState::Ambient;
        }
        if config.ambient_ears_enabled && (self.media_playing || self.timer_running) {
            IslandState::Ambient
        } else {
            IslandState::Idle
        }
    }
}
