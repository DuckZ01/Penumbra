mod config;
mod hardware;
mod island;
mod modules;
mod process;

use gtk4::gdk;
use gtk4::prelude::*;
use libadwaita as adw;

const APP_ID: &str = "dev.penumbra.Island";

fn main() -> gtk4::glib::ExitCode {
    // Default to GTK4's unified GL renderer unless the user explicitly chose one.
    // Avoids noisy Mesa Vulkan ICD probing warnings on Apple Silicon and uses less VRAM.
    if std::env::var_os("GSK_RENDERER").is_none() {
        // SAFETY: Called at the very start of main() before any threads are spawned.
        unsafe {
            std::env::set_var("GSK_RENDERER", "gl");
        }
    }

    let app = adw::Application::builder().application_id(APP_ID).build();

    app.connect_startup(|_| {
        load_css();
    });

    app.connect_activate(|app| {
        if let Some(win) = app.active_window() {
            win.present();
            return;
        }
        let win = island::shell::build_island_window(app);
        win.present();
    });

    app.run()
}

fn load_css() {
    let provider = gtk4::CssProvider::new();
    provider.load_from_string(include_str!("style.css"));

    if let Some(display) = gdk::Display::default() {
        gtk4::style_context_add_provider_for_display(
            &display,
            &provider,
            gtk4::STYLE_PROVIDER_PRIORITY_APPLICATION,
        );

        // If the user's desktop icon theme is missing standard symbolic icons,
        // fall back cleanly to Adwaita so UI buttons never show missing-icon placeholders.
        let theme = gtk4::IconTheme::for_display(&display);
        if !theme.has_icon("view-pin-symbolic") || !theme.has_icon("color-select-symbolic") {
            let settings = gtk4::Settings::for_display(&display);
            settings.set_gtk_icon_theme_name(Some("Adwaita"));
        }
    }
}
