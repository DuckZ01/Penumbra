use crate::config::{Config, EXPANDED_HEIGHT, EXPANDED_WIDTH, ModuleId};
use crate::hardware::{FullscreenWatcher, HardwareProfile, NotchGeometry};
use crate::ipc::{HudTrigger, IpcCommand, TabTarget};
use crate::island::state::{IslandState, SmartContext};
use crate::modules::audio::AudioVisualizer;
use crate::modules::camera::CameraViews;
use crate::modules::checklist::ChecklistViews;
use crate::modules::clipboard::ClipboardViews;
use crate::modules::colorpicker::ColorPickerViews;
use crate::modules::hud::{HudKind, HudViews};
use crate::modules::media::{MediaBackend, MediaViews};
use crate::modules::notes::NotesViews;
use crate::modules::shelf::ShelfViews;
use crate::modules::timer::TimerViews;
use gtk4::cairo;
use gtk4::glib;
use gtk4::prelude::*;
use gtk4_layer_shell::{Edge, KeyboardMode, Layer, LayerShell};
use libadwaita as adw;
use libadwaita::prelude::*;
use std::cell::RefCell;
use std::rc::Rc;

/// Maximum canvas size for the transparent layer-shell window.
/// Input region is dynamically masked to the exact animated pill bounds so
/// pointer events outside the pill pass straight through to windows below.
const MAX_CANVAS_WIDTH: i32 = 640;
const MAX_CANVAS_HEIGHT: i32 = 380;
const AMBIENT_MEDIA_EXTRA_WIDTH: i32 = 104;
const AMBIENT_TIMER_EXTRA_WIDTH: i32 = 128;
const AMBIENT_HUD_EXTRA_WIDTH: i32 = 192;
/// Invisible forgiving hover deadzone around the pill ONLY while expanded.
const EXPANDED_DEADZONE_PX: i32 = 14;

struct SharedState {
    config: Config,
    profile: HardwareProfile,
    detected_geom: NotchGeometry,
    island_state: IslandState,
    active_module: ModuleId,
    smart_ctx: SmartContext,
    current_width: f64,
    current_height: f64,
    target_width: f64,
    open_timer: Option<glib::SourceId>,
    close_timer: Option<glib::SourceId>,
    morph_anim: Option<adw::TimedAnimation>,
    pinned: bool,
}

impl SharedState {
    fn base_notch(&self) -> (i32, i32, i32) {
        if self.config.notch_override.enabled {
            (
                self.config.notch_override.width.max(120),
                self.config.notch_override.height.max(24),
                self.config.notch_override.top_offset.max(0),
            )
        } else {
            (
                self.detected_geom.width,
                self.detected_geom.height,
                self.detected_geom.top_offset,
            )
        }
    }

    fn auto_hide_from_zero(&self) -> bool {
        self.config.hide_when_idle && !self.detected_geom.has_physical_cutout
    }

    fn target_dimensions(&self, state: IslandState) -> (f64, f64) {
        let (nw, nh, _) = self.base_notch();
        match state {
            IslandState::Idle => {
                if self.auto_hide_from_zero() {
                    (nw as f64, 0.0)
                } else {
                    (nw as f64, nh as f64)
                }
            }
            IslandState::Ambient => {
                let (extra, min_w) = if self.config.hud_enabled && self.smart_ctx.hud_active {
                    (AMBIENT_HUD_EXTRA_WIDTH, 310)
                } else if self.smart_ctx.timer_running {
                    (AMBIENT_TIMER_EXTRA_WIDTH, 224)
                } else {
                    (AMBIENT_MEDIA_EXTRA_WIDTH, 188)
                };
                ((nw + extra).max(min_w) as f64, nh as f64)
            }
            IslandState::Expanded => (EXPANDED_WIDTH as f64, EXPANDED_HEIGHT as f64),
        }
    }
}

pub fn build_island_window(app: &adw::Application) -> gtk4::ApplicationWindow {
    let profile = HardwareProfile::detect();
    let config = Config::load();

    // Detect primary monitor scale and logical dimensions for accurate notch & fullscreen sizing.
    let (scale, screen_w, screen_h) = gtk4::gdk::Display::default()
        .and_then(|d| d.monitors().item(0))
        .and_then(|obj| obj.downcast::<gtk4::gdk::Monitor>().ok())
        .map(|m| {
            let g = m.geometry();
            (m.scale(), g.width(), g.height())
        })
        .unwrap_or((1.0, 1920, 1080));

    let fullscreen_watcher = FullscreenWatcher::start(screen_w, screen_h);

    let detected_geom = profile.resolve_geometry(scale, screen_h);
    let initial_w = if config.notch_override.enabled {
        config.notch_override.width
    } else {
        detected_geom.width
    };
    let initial_h = if config.notch_override.enabled {
        config.notch_override.height
    } else {
        detected_geom.height
    };

    let initial_hide = config.hide_when_idle;
    let initial_slide_zero = initial_hide && !detected_geom.has_physical_cutout;

    let shared = Rc::new(RefCell::new(SharedState {
        config,
        profile,
        detected_geom,
        island_state: IslandState::Idle,
        active_module: ModuleId::Media,
        smart_ctx: SmartContext::default(),
        current_width: initial_w as f64,
        current_height: if initial_slide_zero { 0.0 } else { initial_h as f64 },
        target_width: initial_w as f64,
        open_timer: None,
        close_timer: None,
        morph_anim: None,
        pinned: false,
    }));

    let window = gtk4::ApplicationWindow::builder()
        .application(app)
        .title("Penumbra")
        .decorated(false)
        .resizable(false)
        .default_width(MAX_CANVAS_WIDTH)
        .default_height(MAX_CANVAS_HEIGHT)
        .build();
    window.add_css_class("penumbra-window");

    // Configure Wayland layer-shell: floating top-center overlay, zero exclusive zone.
    window.init_layer_shell();
    window.set_namespace(Some("penumbra"));
    window.set_layer(Layer::Overlay);
    window.set_anchor(Edge::Top, true);
    window.set_exclusive_zone(-1);
    window.set_keyboard_mode(KeyboardMode::None);
    window.set_margin(
        Edge::Top,
        if initial_slide_zero {
            0
        } else {
            shared.borrow().base_notch().2
        },
    );

    // Outer transparent canvas that centers the pill horizontally at the top edge.
    let canvas = gtk4::Box::new(gtk4::Orientation::Vertical, 0);
    canvas.set_halign(gtk4::Align::Fill);
    canvas.set_valign(gtk4::Align::Start);
    canvas.set_size_request(MAX_CANVAS_WIDTH, MAX_CANVAS_HEIGHT);

    // The visible black island pill.
    let pill = gtk4::Box::new(gtk4::Orientation::Vertical, 0);
    pill.add_css_class("penumbra-pill");
    if initial_hide {
        pill.add_css_class("idle");
    }
    if shared.borrow().detected_geom.flush_with_notch || initial_slide_zero {
        pill.add_css_class("flush-notch");
    } else if shared.borrow().detected_geom.is_floating_island {
        pill.add_css_class("floating-island");
    }
    pill.set_halign(gtk4::Align::Center);
    pill.set_valign(gtk4::Align::Start);
    pill.set_overflow(gtk4::Overflow::Hidden);
    pill.set_size_request(initial_w, if initial_slide_zero { 12 } else { initial_h });

    // Start background modules: MPRIS media, PipeWire audio waves, Shelf, Timer, Camera,
    // Notes scratchpad, Clipboard history, and Hardware HUD (volume/brightness).
    let media_backend = MediaBackend::start();
    let audio_viz = AudioVisualizer::start("#f2f2f6");
    let media_views = Rc::new(MediaViews::build(media_backend.clone(), audio_viz.clone()));
    {
        let st = shared.borrow();
        let (_, th) = st.target_dimensions(IslandState::Expanded);
        media_views.update_for_content_height(th.round() as i32 - st.base_notch().1);
    }
    let shelf_views = ShelfViews::build();
    let timer_views = TimerViews::build();
    let camera_views = CameraViews::build();
    let notes_views = NotesViews::build();
    let clipboard_views = ClipboardViews::build();
    let checklist_views = ChecklistViews::build();
    let colorpicker_views = ColorPickerViews::build();
    let hud_views = HudViews::start();

    // --- Top bar inside the pill (flanks the physical notch cutout!) ---
    // When Ambient: shows Live Activities (HUD / album art + waves / timer).
    // When Expanded: shows active module title on the left of the notch,
    //                and Settings + Menu buttons on the right of the notch!
    let ambient_row = gtk4::Box::new(gtk4::Orientation::Horizontal, 0);
    ambient_row.add_css_class("ambient-row");
    ambient_row.set_height_request(if initial_slide_zero { 0 } else { initial_h });

    let left_ear = gtk4::Box::new(gtk4::Orientation::Horizontal, 4);
    left_ear.add_css_class("ambient-ear");
    left_ear.set_halign(gtk4::Align::Start);
    left_ear.set_valign(gtk4::Align::Center);
    left_ear.set_visible(false);

    let ear_art_frame = gtk4::Overlay::new();
    ear_art_frame.add_css_class("ear-art-frame");
    ear_art_frame.set_size_request(22, 22);
    ear_art_frame.set_overflow(gtk4::Overflow::Hidden);
    ear_art_frame.set_child(Some(&media_views.ear_fallback));
    ear_art_frame.add_overlay(&media_views.ear_art);

    let ear_timer_icon = gtk4::Image::from_icon_name("preferences-system-time-symbolic");
    ear_timer_icon.add_css_class("ear-timer-icon");
    ear_timer_icon.set_pixel_size(15);
    ear_timer_icon.set_visible(false);

    left_ear.append(&hud_views.left_box);
    left_ear.append(&ear_art_frame);
    left_ear.append(&ear_timer_icon);

    // Expanded top-left title (sits left of the physical notch, crossfades on change).
    let title_header = TitleHeader::new("Media");

    let notch_spacer = gtk4::Box::new(gtk4::Orientation::Horizontal, 0);
    notch_spacer.set_hexpand(true);

    let right_ear = gtk4::Box::new(gtk4::Orientation::Horizontal, 6);
    right_ear.add_css_class("ambient-ear");
    right_ear.set_halign(gtk4::Align::End);
    right_ear.set_valign(gtk4::Align::Center);
    right_ear.set_visible(false);
    let wave_widget = audio_viz.create_widget(30, 18);
    right_ear.append(&hud_views.right_box);
    right_ear.append(&timer_views.ear_label);
    right_ear.append(&wave_widget);

    // Expanded top-right controls (sits right of the physical notch): Pin + Settings gear + Menu.
    let header_actions = gtk4::Box::new(gtk4::Orientation::Horizontal, 6);
    header_actions.set_halign(gtk4::Align::End);
    header_actions.set_valign(gtk4::Align::Center);
    header_actions.set_visible(false);

    let pin_btn = gtk4::ToggleButton::new();
    pin_btn.set_icon_name("view-pin-symbolic");
    pin_btn.add_css_class("pill-icon-btn");
    pin_btn.set_valign(gtk4::Align::Center);
    pin_btn.set_halign(gtk4::Align::Center);
    pin_btn.set_size_request(24, 24);
    pin_btn.set_tooltip_text(Some("Pin open"));

    let settings_btn = gtk4::Button::from_icon_name("emblem-system-symbolic");
    settings_btn.add_css_class("pill-icon-btn");
    settings_btn.set_valign(gtk4::Align::Center);
    settings_btn.set_halign(gtk4::Align::Center);
    settings_btn.set_size_request(24, 24);
    settings_btn.set_tooltip_text(Some("Settings"));

    let menu_btn = gtk4::Button::from_icon_name("view-grid-symbolic");
    menu_btn.add_css_class("pill-icon-btn");
    menu_btn.set_valign(gtk4::Align::Center);
    menu_btn.set_halign(gtk4::Align::Center);
    menu_btn.set_size_request(24, 24);
    menu_btn.set_tooltip_text(Some("Apps"));

    header_actions.append(&pin_btn);
    header_actions.append(&settings_btn);
    header_actions.append(&menu_btn);

    {
        let shared_pin = shared.clone();
        pin_btn.connect_toggled(move |tb| {
            let mut st = shared_pin.borrow_mut();
            st.pinned = tb.is_active();
            if st.pinned {
                if let Some(id) = st.close_timer.take() {
                    id.remove();
                }
            }
        });
    }

    ambient_row.append(&left_ear);
    ambient_row.append(&title_header.container);
    ambient_row.append(&notch_spacer);
    ambient_row.append(&right_ear);
    ambient_row.append(&header_actions);
    pill.append(&ambient_row);

    // --- Expanded content container (starts right below the notch strip!) ---
    let expanded_box = gtk4::Box::new(gtk4::Orientation::Vertical, 4);
    expanded_box.add_css_class("expanded-content");
    expanded_box.set_halign(gtk4::Align::Center);
    expanded_box.set_vexpand(true);
    expanded_box.set_size_request(EXPANDED_WIDTH, -1);

    // Module stack.
    let stack = gtk4::Stack::new();
    stack.set_transition_type(gtk4::StackTransitionType::Crossfade);
    stack.set_transition_duration(140);
    stack.set_vhomogeneous(false);
    stack.set_hhomogeneous(false);
    stack.set_vexpand(true);

    stack.add_named(&media_views.page, Some("media"));
    stack.add_named(&shelf_views.page, Some("shelf"));
    stack.add_named(&timer_views.page, Some("timer"));
    stack.add_named(&camera_views.page, Some("camera"));
    stack.add_named(&notes_views.page, Some("notes"));
    stack.add_named(&clipboard_views.page, Some("clipboard"));
    stack.add_named(&checklist_views.page, Some("checklist"));
    stack.add_named(&colorpicker_views.page, Some("colorpicker"));

    // Non-propagating clip container kept always visible (at 0x0 + opacity 0 when closed)
    // so GTK never hits a first-layout hitch on frame 1 of opening.
    let expanded_clip = gtk4::ScrolledWindow::builder()
        .hscrollbar_policy(gtk4::PolicyType::External)
        .vscrollbar_policy(gtk4::PolicyType::External)
        .propagate_natural_width(false)
        .propagate_natural_height(false)
        .vexpand(false)
        .hexpand(false)
        .visible(true)
        .opacity(0.0)
        .child(&expanded_box)
        .build();
    expanded_clip.set_size_request(0, 0);
    expanded_box.set_visible(true);

    let menu_page = build_menu_page(
        &shared,
        &window,
        &stack,
        &title_header,
        &settings_btn,
        &menu_btn,
        &camera_views,
        &timer_views,
    );
    stack.add_named(&menu_page, Some("menu"));

    // Directionally roll the top-left header when toggling Timer <-> Stopwatch.
    {
        let shared = shared.clone();
        let title_header = title_header.clone();
        timer_views.set_on_mode_changed(move |is_sw| {
            if shared.borrow().active_module == ModuleId::Timer {
                // Timer -> Stopwatch rolls gently up (-1.0); Stopwatch -> Timer rolls gently down (+1.0).
                title_header.set_title_dir(
                    if is_sw { "Stopwatch" } else { "Timer" },
                    if is_sw { -1.0 } else { 1.0 },
                );
            }
        });
    }

    let settings_page = build_settings_page(
        app,
        &shared,
        &window,
        &pill,
        &ambient_row,
    );
    stack.add_named(&settings_page, Some("settings"));

    expanded_box.append(&stack);
    pill.append(&expanded_clip);

    canvas.append(&pill);
    window.set_child(Some(&canvas));

    // Helper: update Wayland input region to match the current animated pill bounds,
    // adding a forgiving invisible deadzone on left/right/bottom while Expanded.
    let update_input_region = {
        let window = window.clone();
        let shared = shared.clone();
        move |w: f64, h: f64| {
            if let Some(surface) = window.surface() {
                let pad = if shared.borrow().island_state == IslandState::Expanded {
                    EXPANDED_DEADZONE_PX
                } else {
                    0
                };
                let iw = ((w.ceil() as i32) + pad * 2).clamp(40, MAX_CANVAS_WIDTH);
                let ih = ((h.ceil() as i32) + pad).clamp(20, MAX_CANVAS_HEIGHT);
                let x = (MAX_CANVAS_WIDTH - iw) / 2;
                let rect = cairo::RectangleInt::new(x, 0, iw, ih);
                let region = cairo::Region::create_rectangle(&rect);
                surface.set_input_region(Some(&region));
            }
        }
    };

    // Set initial input region once mapped.
    {
        let shared = shared.clone();
        let update_input_region = update_input_region.clone();
        window.connect_map(move |_| {
            let st = shared.borrow();
            update_input_region(st.current_width, st.current_height);
        });
    }

    // Core transition helper.
    let transition_to = {
        let shared = shared.clone();
        let window = window.clone();
        let pill = pill.clone();
        let ambient_row = ambient_row.clone();
        let expanded_clip = expanded_clip.clone();
        let expanded_box = expanded_box.clone();
        let left_ear = left_ear.clone();
        let right_ear = right_ear.clone();
        let header_actions = header_actions.clone();
        let stack = stack.clone();
        let title_header = title_header.clone();
        let settings_btn = settings_btn.clone();
        let menu_btn = menu_btn.clone();
        let camera_views = camera_views.clone();
        let timer_views = timer_views.clone();
        let update_input_region = update_input_region.clone();

        Rc::new(move |next_state: IslandState| {
            let (from_w, from_h, to_w, to_h, open_mod) = {
                let mut st = shared.borrow_mut();
                let (tw, th) = st.target_dimensions(next_state);
                if st.island_state == next_state
                    && (st.target_width - tw).abs() < 0.5
                    && (st.current_height - th).abs() < 0.5
                {
                    return;
                }
                st.island_state = next_state;
                st.target_width = tw;
                let open_mod = if next_state == IslandState::Expanded {
                    let m = st.smart_ctx.resolve_open_module(&st.config);
                    st.active_module = m;
                    Some(m)
                } else {
                    None
                };
                (st.current_width, st.current_height, tw, th, open_mod)
            };

            if let Some(m) = open_mod {
                stack.set_visible_child_name(m.as_stack_name());
                title_header.set_title_immediate(module_title(m, &timer_views));
                sync_header_active(&settings_btn, &menu_btn, m);
                camera_views.set_active(m == ModuleId::Camera);
                sync_keyboard_mode(&window, m);
            } else {
                // Immediately shut off camera & release keyboard focus when collapsing.
                camera_views.set_active(false);
                window.set_keyboard_mode(KeyboardMode::None);
            }

            match next_state {
                IslandState::Idle => {
                    // Stay solid black while smoothly shrinking back into the notch;
                    // `.idle` (transparent) is applied in `connect_done` once tucked away.
                    pill.remove_css_class("expanded");
                    pill.remove_css_class("ambient");
                    left_ear.set_visible(false);
                    right_ear.set_visible(false);
                    title_header.set_visible(false);
                    header_actions.set_visible(false);
                }
                IslandState::Ambient => {
                    pill.remove_css_class("idle");
                    pill.remove_css_class("expanded");
                    pill.add_css_class("ambient");
                    left_ear.set_visible(true);
                    right_ear.set_visible(true);
                    title_header.set_visible(false);
                    header_actions.set_visible(false);
                }
                IslandState::Expanded => {
                    let target_w = to_w.round() as i32;
                    let nh = shared.borrow().base_notch().1;
                    let target_ch = (to_h.round() as i32 - nh).max(100);
                    expanded_box.set_size_request(target_w, target_ch);
                    pill.remove_css_class("idle");
                    pill.remove_css_class("ambient");
                    pill.add_css_class("expanded");
                    left_ear.set_visible(false);
                    right_ear.set_visible(false);
                    title_header.set_visible(true);
                    header_actions.set_visible(true);
                }
            }

            let expanding = next_state == IslandState::Expanded;
            let (notch_h, slide_zero) = {
                let st = shared.borrow();
                (st.base_notch().1 as f64, st.auto_hide_from_zero())
            };
            let target_w = to_w;

            // Update Wayland input region immediately to target bounds so collapsing
            // never leaves a lingering invisible hover zone below the notch.
            update_input_region(to_w, to_h);

            let morph_target = adw::CallbackAnimationTarget::new({
                let shared = shared.clone();
                let pill = pill.clone();
                let ambient_row = ambient_row.clone();
                let expanded_clip = expanded_clip.clone();
                move |t| {
                    let w = from_w + (to_w - from_w) * t;
                    let h = from_h + (to_h - from_h) * t;
                    {
                        let mut st = shared.borrow_mut();
                        st.current_width = w;
                        st.current_height = h;
                    }
                    let iw = w.round() as i32;
                    let ih = h.round() as i32;
                    if slide_zero {
                        ambient_row.set_height_request(ih.min(notch_h.round() as i32).max(0));
                    }
                    let content_h = (h - notch_h).max(0.0).round() as i32;
                    expanded_clip.set_size_request(iw, content_h);
                    // Keep inner content dead-center on screen while the pill widens symmetrically.
                    let h_offset = ((target_w - w) / 2.0).max(0.0);
                    expanded_clip.hadjustment().set_value(h_offset);
                    expanded_clip.set_opacity(if expanding {
                        ((t - 0.25) / 0.75).clamp(0.0, 1.0)
                    } else {
                        (1.0 - t * 2.2).clamp(0.0, 1.0)
                    });
                    pill.set_size_request(iw, ih.max(0));
                }
            });

            let anim = adw::TimedAnimation::new(&pill, 0.0, 1.0, 220, morph_target);
            anim.set_easing(adw::Easing::EaseOutCubic);
            if next_state == IslandState::Idle {
                let pill_done = pill.clone();
                let shared_done = shared.clone();
                anim.connect_done(move |_| {
                    let st = shared_done.borrow();
                    if st.island_state == IslandState::Idle {
                        if st.config.hide_when_idle {
                            pill_done.add_css_class("idle");
                        }
                        if st.auto_hide_from_zero() {
                            // Keep a 12px invisible hit-test strip at the top edge so hovering
                            // still triggers open, while current_height stays 0.0 for the next slide-out.
                            let nw = st.base_notch().0;
                            pill_done.set_size_request(nw, 12);
                        }
                    }
                });
            }

            // Take old animation out and drop the borrow BEFORE pausing/playing,
            // since libadwaita animation methods can synchronously invoke callbacks.
            let old_anim = shared.borrow_mut().morph_anim.replace(anim.clone());
            if let Some(old) = old_anim {
                old.pause();
            }
            anim.play();
        })
    };

    // Settings gear button toggles directly between Settings and current default module.
    {
        let shared = shared.clone();
        let window = window.clone();
        let stack = stack.clone();
        let title_header = title_header.clone();
        let settings_btn_cb = settings_btn.clone();
        let menu_btn_cb = menu_btn.clone();
        let camera_views = camera_views.clone();
        let timer_views = timer_views.clone();
        settings_btn.connect_clicked(move |_| {
            let next = {
                let mut st = shared.borrow_mut();
                let next = if st.active_module == ModuleId::Settings {
                    st.smart_ctx.resolve_open_module(&st.config)
                } else {
                    ModuleId::Settings
                };
                st.active_module = next;
                next
            };
            stack.set_visible_child_name(next.as_stack_name());
            title_header.set_title(module_title(next, &timer_views));
            sync_header_active(&settings_btn_cb, &menu_btn_cb, next);
            camera_views.set_active(next == ModuleId::Camera);
            sync_keyboard_mode(&window, next);
        });
    }

    // Menu button toggles between current module and the Apps grid.
    {
        let shared = shared.clone();
        let window = window.clone();
        let stack = stack.clone();
        let title_header = title_header.clone();
        let settings_btn_cb = settings_btn.clone();
        let menu_btn_cb = menu_btn.clone();
        let camera_views = camera_views.clone();
        let timer_views = timer_views.clone();
        menu_btn.connect_clicked(move |_| {
            let next = {
                let mut st = shared.borrow_mut();
                let next = if st.active_module == ModuleId::Menu {
                    st.smart_ctx.resolve_open_module(&st.config)
                } else {
                    ModuleId::Menu
                };
                st.active_module = next;
                next
            };
            stack.set_visible_child_name(next.as_stack_name());
            title_header.set_title(module_title(next, &timer_views));
            sync_header_active(&settings_btn_cb, &menu_btn_cb, next);
            camera_views.set_active(next == ModuleId::Camera);
            sync_keyboard_mode(&window, next);
        });
    }

    // Periodic UI sync (80ms for snappy Volume/Brightness/Keyboard HUD response):
    // pulls latest HUD, MPRIS, Timer, and Shelf state, and pops Live Activities automatically.
    {
        let shared = shared.clone();
        let media_backend = media_backend.clone();
        let media_views = media_views.clone();
        let audio_viz = audio_viz.clone();
        let shelf_views = shelf_views.clone();
        let timer_views = timer_views.clone();
        let hud_views = hud_views.clone();
        let fullscreen_watcher = fullscreen_watcher.clone();
        let wave_widget = wave_widget.clone();
        let ear_art_frame = ear_art_frame.clone();
        let ear_timer_icon = ear_timer_icon.clone();
        let transition_to = transition_to.clone();
        let tick_counter = std::cell::Cell::new(0u32);
        glib::timeout_add_local(std::time::Duration::from_millis(80), move || {
            let count = tick_counter.get().wrapping_add(1);
            tick_counter.set(count);

            let is_fullscreen = fullscreen_watcher.is_fullscreen();
            let hud_snap = hud_views.snapshot();
            let hud_enabled = shared.borrow().config.hud_enabled;
            let show_hud = hud_enabled && hud_snap.active;

            // Update MPRIS/media every 3rd tick (~240ms) to stay lightweight.
            let (media_playing, timer_on, shelf_items) = if count % 3 == 1 {
                let snap = media_backend.snapshot();
                media_views.apply_snapshot(&snap, hud_views.current_volume());
                audio_viz.set_active(snap.playing && !is_fullscreen);
                (snap.playing, timer_views.is_running(), shelf_views.has_items())
            } else {
                let st = shared.borrow();
                if is_fullscreen {
                    audio_viz.set_active(false);
                }
                (
                    st.smart_ctx.media_playing,
                    timer_views.is_running(),
                    shelf_views.has_items(),
                )
            };

            // Hardware HUD temporarily takes over Live Activities while active, then hands back.
            hud_views.apply_snapshot(&hud_snap, show_hud);
            ear_art_frame.set_visible(!is_fullscreen && !show_hud && media_playing);
            ear_timer_icon.set_visible(!is_fullscreen && !show_hud && timer_on && !media_playing);
            timer_views.ear_label.set_visible(!is_fullscreen && !show_hud && timer_on);
            wave_widget.set_visible(!is_fullscreen && !show_hud && media_playing);

            let maybe_next_rest = {
                let mut st = shared.borrow_mut();
                st.smart_ctx.media_playing = media_playing;
                st.smart_ctx.timer_running = timer_on;
                st.smart_ctx.shelf_has_items = shelf_items;
                st.smart_ctx.hud_active = show_hud;
                st.smart_ctx.fullscreen_active = is_fullscreen;
                if st.island_state != IslandState::Expanded {
                    let rest = st.smart_ctx.resting_state(&st.config);
                    let (tw, _) = st.target_dimensions(rest);
                    if rest != st.island_state || (st.target_width - tw).abs() > 0.5 {
                        Some(rest)
                    } else {
                        None
                    }
                } else {
                    None
                }
            };

            if let Some(next_state) = maybe_next_rest {
                transition_to(next_state);
            }

            glib::ControlFlow::Continue
        });
    }

    // Hover controller on `canvas` (bounded by the Wayland input_region, which includes
    // the forgiving 14px deadzone when expanded): expands on hover, collapses after cooldown.
    let motion = gtk4::EventControllerMotion::new();
    {
        let shared = shared.clone();
        let transition_to = transition_to.clone();
        motion.connect_enter(move |_, _, _| {
            let delay = {
                let mut st = shared.borrow_mut();
                if let Some(id) = st.close_timer.take() {
                    id.remove();
                }
                if st.island_state == IslandState::Expanded || st.open_timer.is_some() {
                    return;
                }
                st.config.hover_open_delay_ms
            };

            let shared_inner = shared.clone();
            let transition_inner = transition_to.clone();
            let src = glib::timeout_add_local_once(
                std::time::Duration::from_millis(delay),
                move || {
                    shared_inner.borrow_mut().open_timer = None;
                    transition_inner(IslandState::Expanded);
                },
            );
            shared.borrow_mut().open_timer = Some(src);
        });
    }
    {
        let shared = shared.clone();
        let transition_to = transition_to.clone();
        motion.connect_leave(move |_| {
            let delay = {
                let mut st = shared.borrow_mut();
                if let Some(id) = st.open_timer.take() {
                    id.remove();
                }
                if st.pinned || st.close_timer.is_some() {
                    return;
                }
                st.config.hover_close_delay_ms
            };

            let shared_inner = shared.clone();
            let transition_inner = transition_to.clone();
            let src = glib::timeout_add_local_once(
                std::time::Duration::from_millis(delay),
                move || {
                    let rest = {
                        let mut st = shared_inner.borrow_mut();
                        st.close_timer = None;
                        if st.pinned {
                            return;
                        }
                        st.smart_ctx.resting_state(&st.config)
                    };
                    transition_inner(rest);
                },
            );
            shared.borrow_mut().close_timer = Some(src);
        });
    }
    canvas.add_controller(motion);

    // Drag-and-drop controller on the whole canvas/notch: dragging a file/image onto the notch
    // immediately opens the File Shelf so the user can drop it in one fluid gesture.
    {
        let shared_enter = shared.clone();
        let transition_enter = transition_to.clone();
        let stack_enter = stack.clone();
        let title_enter = title_header.clone();
        let settings_enter = settings_btn.clone();
        let menu_enter = menu_btn.clone();

        let shared_leave = shared.clone();
        shelf_views.attach_drop_target(
            &canvas,
            move || {
                let already_expanded = {
                    let mut st = shared_enter.borrow_mut();
                    if let Some(id) = st.close_timer.take() {
                        id.remove();
                    }
                    st.smart_ctx.dragging_file = true;
                    st.active_module = ModuleId::Shelf;
                    st.island_state == IslandState::Expanded
                };
                stack_enter.set_visible_child_name(ModuleId::Shelf.as_stack_name());
                title_enter.set_title(ModuleId::Shelf.label());
                sync_header_active(&settings_enter, &menu_enter, ModuleId::Shelf);
                if !already_expanded {
                    transition_enter(IslandState::Expanded);
                }
            },
            move || {
                shared_leave.borrow_mut().smart_ctx.dragging_file = false;
            },
        );
    }

    // Wire Shelf click-to-browse portal file chooser: retracts out of the way (unless pinned)
    // while browsing, then expands straight back to Shelf once files are picked.
    {
        let shared_start = shared.clone();
        let transition_start = transition_to.clone();

        let shared_done = shared.clone();
        let transition_done = transition_to.clone();
        let stack_done = stack.clone();
        let title_done = title_header.clone();
        let settings_done = settings_btn.clone();
        let menu_done = menu_btn.clone();
        let camera_done = camera_views.clone();
        let window_done = window.clone();

        shelf_views.set_on_browse_callbacks(
            move || {
                let maybe_rest = {
                    let mut st = shared_start.borrow_mut();
                    if st.pinned {
                        None
                    } else {
                        if let Some(id) = st.open_timer.take() {
                            id.remove();
                        }
                        if let Some(id) = st.close_timer.take() {
                            id.remove();
                        }
                        Some(st.smart_ctx.resting_state(&st.config))
                    }
                };
                if let Some(rest) = maybe_rest {
                    transition_start(rest);
                }
            },
            move || {
                {
                    let mut st = shared_done.borrow_mut();
                    if let Some(id) = st.close_timer.take() {
                        id.remove();
                    }
                    st.active_module = ModuleId::Shelf;
                }
                transition_done(IslandState::Expanded);
                shared_done.borrow_mut().active_module = ModuleId::Shelf;
                stack_done.set_visible_child_name(ModuleId::Shelf.as_stack_name());
                title_done.set_title_immediate(ModuleId::Shelf.label());
                sync_header_active(&settings_done, &menu_done, ModuleId::Shelf);
                camera_done.set_active(false);
                sync_keyboard_mode(&window_done, ModuleId::Shelf);
            },
        );
    }

    // Collapse smoothly after the user finishes dragging a parked file OUT to another app.
    {
        let shared_done = shared.clone();
        let transition_done = transition_to.clone();
        shelf_views.set_on_drag_out_done(move || {
            let shared_inner = shared_done.clone();
            let transition_inner = transition_done.clone();
            glib::timeout_add_local_once(std::time::Duration::from_millis(160), move || {
                let rest = {
                    let st = shared_inner.borrow();
                    if st.pinned {
                        return;
                    }
                    st.smart_ctx.resting_state(&st.config)
                };
                transition_inner(rest);
            });
        });
    }

    // Color Picker workflow: retract immediately when Pick is clicked so the screen is clear,
    // then auto-expand straight back to Color Picker once a pixel is sampled (staying open
    // until the user hovers onto the notch and leaves again).
    {
        let shared_start = shared.clone();
        let transition_start = transition_to.clone();

        let shared_done = shared.clone();
        let transition_done = transition_to.clone();
        let stack_done = stack.clone();
        let title_done = title_header.clone();
        let settings_done = settings_btn.clone();
        let menu_done = menu_btn.clone();
        let camera_done = camera_views.clone();
        let window_done = window.clone();

        colorpicker_views.set_on_pick_callbacks(
            move || {
                let rest = {
                    let mut st = shared_start.borrow_mut();
                    if let Some(id) = st.open_timer.take() {
                        id.remove();
                    }
                    if let Some(id) = st.close_timer.take() {
                        id.remove();
                    }
                    st.smart_ctx.resting_state(&st.config)
                };
                transition_start(rest);
            },
            move || {
                {
                    let mut st = shared_done.borrow_mut();
                    if let Some(id) = st.close_timer.take() {
                        id.remove();
                    }
                    st.active_module = ModuleId::ColorPicker;
                }
                transition_done(IslandState::Expanded);
                // Override default view so we land directly on Color Picker with the new swatch.
                shared_done.borrow_mut().active_module = ModuleId::ColorPicker;
                stack_done.set_visible_child_name(ModuleId::ColorPicker.as_stack_name());
                title_done.set_title(ModuleId::ColorPicker.label());
                sync_header_active(&settings_done, &menu_done, ModuleId::ColorPicker);
                camera_done.set_active(false);
                sync_keyboard_mode(&window_done, ModuleId::ColorPicker);
            },
        );
    }

    // Lightweight Unix socket IPC server (`penumbra ctl <cmd>`) for scripting and automated visual testing.
    {
        let shared = shared.clone();
        let window = window.clone();
        let stack = stack.clone();
        let title_header = title_header.clone();
        let pin_btn = pin_btn.clone();
        let settings_btn = settings_btn.clone();
        let menu_btn = menu_btn.clone();
        let camera_views = camera_views.clone();
        let timer_views = timer_views.clone();
        let hud_views = hud_views.clone();
        let ear_art_frame = ear_art_frame.clone();
        let ear_timer_icon = ear_timer_icon.clone();
        let wave_widget = wave_widget.clone();
        let transition_to = transition_to.clone();

        crate::ipc::start_server(move |cmd| {
            let cancel_timers = |shared: &Rc<RefCell<SharedState>>| {
                let mut st = shared.borrow_mut();
                if let Some(id) = st.open_timer.take() {
                    id.remove();
                }
                if let Some(id) = st.close_timer.take() {
                    id.remove();
                }
            };

            match cmd {
                IpcCommand::Open => {
                    cancel_timers(&shared);
                    transition_to(IslandState::Expanded);
                    Ok(String::new())
                }
                IpcCommand::Close => {
                    let rest = {
                        let mut st = shared.borrow_mut();
                        if let Some(id) = st.open_timer.take() {
                            id.remove();
                        }
                        if let Some(id) = st.close_timer.take() {
                            id.remove();
                        }
                        st.smart_ctx.resting_state(&st.config)
                    };
                    transition_to(rest);
                    Ok(String::new())
                }
                IpcCommand::Toggle => {
                    let maybe_rest = {
                        let mut st = shared.borrow_mut();
                        if let Some(id) = st.open_timer.take() {
                            id.remove();
                        }
                        if let Some(id) = st.close_timer.take() {
                            id.remove();
                        }
                        if st.island_state == IslandState::Expanded {
                            Some(st.smart_ctx.resting_state(&st.config))
                        } else {
                            None
                        }
                    };
                    match maybe_rest {
                        Some(rest) => transition_to(rest),
                        None => transition_to(IslandState::Expanded),
                    }
                    Ok(String::new())
                }
                IpcCommand::Pin => {
                    pin_btn.set_active(true);
                    Ok(String::new())
                }
                IpcCommand::Unpin => {
                    pin_btn.set_active(false);
                    Ok(String::new())
                }
                IpcCommand::Tab(target) => {
                    let (module, sw_mode) = match target {
                        TabTarget::Media => (ModuleId::Media, None),
                        TabTarget::Shelf => (ModuleId::Shelf, None),
                        TabTarget::Timer => (ModuleId::Timer, Some(false)),
                        TabTarget::Stopwatch => (ModuleId::Timer, Some(true)),
                        TabTarget::Camera => (ModuleId::Camera, None),
                        TabTarget::Notes => (ModuleId::Notes, None),
                        TabTarget::Clipboard => (ModuleId::Clipboard, None),
                        TabTarget::Checklist => (ModuleId::Checklist, None),
                        TabTarget::ColorPicker => (ModuleId::ColorPicker, None),
                        TabTarget::Menu => (ModuleId::Menu, None),
                        TabTarget::Settings => (ModuleId::Settings, None),
                    };

                    let already_expanded = {
                        let mut st = shared.borrow_mut();
                        if let Some(id) = st.open_timer.take() {
                            id.remove();
                        }
                        if let Some(id) = st.close_timer.take() {
                            id.remove();
                        }
                        st.island_state == IslandState::Expanded
                    };
                    if !already_expanded {
                        transition_to(IslandState::Expanded);
                    }

                    shared.borrow_mut().active_module = module;
                    if let Some(is_sw) = sw_mode {
                        timer_views.set_stopwatch_mode(is_sw);
                    }
                    stack.set_visible_child_name(module.as_stack_name());
                    title_header.set_title(module_title(module, &timer_views));
                    sync_header_active(&settings_btn, &menu_btn, module);
                    camera_views.set_active(module == ModuleId::Camera);
                    sync_keyboard_mode(&window, module);
                    Ok(String::new())
                }
                IpcCommand::Hud { kind, percent } => {
                    let (hud_kind, muted) = match kind {
                        HudTrigger::Volume => (HudKind::Volume, false),
                        HudTrigger::Muted => (HudKind::Volume, true),
                        HudTrigger::Brightness => (HudKind::Brightness, false),
                    };
                    hud_views.trigger_synthetic(hud_kind, percent as f64 / 100.0, muted);
                    let snap = hud_views.snapshot();
                    let should_ambient = {
                        let mut st = shared.borrow_mut();
                        st.smart_ctx.hud_active = true;
                        st.island_state != IslandState::Expanded
                    };
                    if should_ambient {
                        hud_views.apply_snapshot(&snap, true);
                        ear_art_frame.set_visible(false);
                        ear_timer_icon.set_visible(false);
                        timer_views.ear_label.set_visible(false);
                        wave_widget.set_visible(false);
                        transition_to(IslandState::Ambient);
                    }
                    Ok(String::new())
                }
                IpcCommand::State => {
                    let st = shared.borrow();
                    let state_str = match st.island_state {
                        IslandState::Idle => "idle",
                        IslandState::Ambient => "ambient",
                        IslandState::Expanded => "expanded",
                    };
                    let active_mod = if st.active_module == ModuleId::Timer
                        && timer_views.is_stopwatch_mode()
                    {
                        "stopwatch"
                    } else {
                        st.active_module.as_stack_name()
                    };
                    let (tw, th) = st.target_dimensions(st.island_state);
                    let (nw, nh, top_off) = st.base_notch();
                    Ok(format!(
                        "{{\"state\":\"{}\",\"active_module\":\"{}\",\"pinned\":{},\"target_width\":{},\"target_height\":{},\"current_width\":{:.1},\"current_height\":{:.1},\"notch_width\":{},\"notch_height\":{},\"notch_top_offset\":{},\"flush_with_notch\":{}}}",
                        state_str,
                        active_mod,
                        st.pinned,
                        tw.round() as i32,
                        th.round() as i32,
                        st.current_width,
                        st.current_height,
                        nw,
                        nh,
                        top_off,
                        st.detected_geom.flush_with_notch
                    ))
                }
            }
        });
    }

    // Log detected hardware for quick debugging.
    {
        let st = shared.borrow();
        let kind = if st.detected_geom.is_floating_island {
            "dynamic-island"
        } else if st.detected_geom.flush_with_notch {
            "notch"
        } else {
            "floating"
        };
        eprintln!(
            "[penumbra] model='{}' scale={:.2} detected={}x{}+{} kind={} source={}",
            st.profile.model_name,
            scale,
            st.detected_geom.width,
            st.detected_geom.height,
            st.detected_geom.top_offset,
            kind,
            if st.profile.from_devicetree {
                "devicetree"
            } else {
                "fallback"
            }
        );
    }

    window
}

#[derive(Clone)]
struct TitleHeader {
    container: gtk4::Fixed,
    lbl_a: gtk4::Label,
    lbl_b: gtk4::Label,
    current: Rc<RefCell<String>>,
    use_a: Rc<std::cell::Cell<bool>>,
    anim: Rc<RefCell<Option<adw::TimedAnimation>>>,
}

impl TitleHeader {
    fn new(initial: &str) -> Self {
        let container = gtk4::Fixed::new();
        container.set_overflow(gtk4::Overflow::Hidden);
        container.set_size_request(132, 24);
        container.set_halign(gtk4::Align::Start);
        container.set_valign(gtk4::Align::Center);
        container.set_visible(false);

        let make_lbl = |text: &str| {
            let l = gtk4::Label::new(Some(text));
            l.add_css_class("island-title");
            l.set_halign(gtk4::Align::Start);
            l.set_valign(gtk4::Align::Center);
            l.set_size_request(130, 24);
            l.set_xalign(0.0);
            l
        };

        let lbl_a = make_lbl(initial);
        let lbl_b = make_lbl(initial);
        lbl_b.set_visible(false);
        lbl_b.set_opacity(0.0);

        container.put(&lbl_a, 0.0, 0.0);
        container.put(&lbl_b, 0.0, 0.0);

        Self {
            container,
            lbl_a,
            lbl_b,
            current: Rc::new(RefCell::new(initial.to_string())),
            use_a: Rc::new(std::cell::Cell::new(true)),
            anim: Rc::new(RefCell::new(None)),
        }
    }

    fn set_visible(&self, visible: bool) {
        self.container.set_visible(visible);
    }

    /// Snaps title immediately with zero motion (used when opening from Idle/Ambient).
    fn set_title_immediate(&self, title: &str) {
        let old_anim = self.anim.borrow_mut().take();
        if let Some(a) = old_anim {
            a.pause();
        }
        *self.current.borrow_mut() = title.to_string();
        let active = if self.use_a.get() { &self.lbl_a } else { &self.lbl_b };
        let inactive = if self.use_a.get() { &self.lbl_b } else { &self.lbl_a };
        active.set_text(title);
        active.set_opacity(1.0);
        active.set_visible(true);
        self.container.move_(active, 0.0, 0.0);
        inactive.set_visible(false);
        inactive.set_opacity(0.0);
    }

    /// Clean vertical slide-and-fade roll (`dir = -1.0` rolls up, `+1.0` rolls down)
    /// with staggered opacity so old and new text never smear over each other.
    fn set_title(&self, title: &str) {
        self.set_title_dir(title, -1.0);
    }

    fn set_title_dir(&self, title: &str, dir: f64) {
        if *self.current.borrow() == title {
            return;
        }
        if !self.container.is_visible() {
            self.set_title_immediate(title);
            return;
        }
        *self.current.borrow_mut() = title.to_string();

        let prev_is_a = self.use_a.get();
        self.use_a.set(!prev_is_a);
        let (outgoing, incoming) = if prev_is_a {
            (self.lbl_a.clone(), self.lbl_b.clone())
        } else {
            (self.lbl_b.clone(), self.lbl_a.clone())
        };

        incoming.set_text(title);
        incoming.set_opacity(0.0);
        incoming.set_visible(true);
        outgoing.set_visible(true);

        const TRAVEL_PX: f64 = 11.0;
        let container_cb = self.container.clone();
        let out_cb = outgoing.clone();
        let in_cb = incoming.clone();
        let target = adw::CallbackAnimationTarget::new(move |t| {
            // Outgoing clears quickly (0.0 -> 0.42) so letters never overlap mid-flight.
            let out_alpha = (1.0 - t * 2.4).clamp(0.0, 1.0);
            let out_y = dir * TRAVEL_PX * (t * 1.4).min(1.0);
            out_cb.set_opacity(out_alpha);
            container_cb.move_(&out_cb, 0.0, out_y);

            // Incoming glides smoothly into place with EaseOutCubic from the opposite edge.
            let in_alpha = ((t - 0.16) / 0.84).clamp(0.0, 1.0);
            let in_y = -dir * TRAVEL_PX * (1.0 - t);
            in_cb.set_opacity(in_alpha);
            container_cb.move_(&in_cb, 0.0, in_y);
        });

        let anim = adw::TimedAnimation::new(&self.container, 0.0, 1.0, 210, target);
        anim.set_easing(adw::Easing::EaseOutCubic);
        {
            let out_done = outgoing.clone();
            let in_done = incoming.clone();
            let container_done = self.container.clone();
            anim.connect_done(move |_| {
                out_done.set_visible(false);
                out_done.set_opacity(0.0);
                in_done.set_opacity(1.0);
                container_done.move_(&in_done, 0.0, 0.0);
            });
        }

        // Swap animation out and drop RefMut BEFORE pausing/playing.
        let old = self.anim.borrow_mut().replace(anim.clone());
        if let Some(prev) = old {
            prev.pause();
        }
        anim.play();
    }
}

fn module_title(module: ModuleId, timer_views: &TimerViews) -> &'static str {
    if module == ModuleId::Timer && timer_views.is_stopwatch_mode() {
        "Stopwatch"
    } else {
        module.label()
    }
}

fn sync_keyboard_mode(window: &gtk4::ApplicationWindow, module: ModuleId) {
    if matches!(module, ModuleId::Notes | ModuleId::Checklist) {
        window.set_keyboard_mode(KeyboardMode::OnDemand);
    } else {
        window.set_keyboard_mode(KeyboardMode::None);
    }
}

fn sync_header_active(
    settings_btn: &gtk4::Button,
    menu_btn: &gtk4::Button,
    module: ModuleId,
) {
    if module == ModuleId::Settings {
        settings_btn.add_css_class("active");
    } else {
        settings_btn.remove_css_class("active");
    }
    if module == ModuleId::Menu {
        menu_btn.add_css_class("active");
    } else {
        menu_btn.remove_css_class("active");
    }
}

fn build_menu_page(
    shared: &Rc<RefCell<SharedState>>,
    window: &gtk4::ApplicationWindow,
    stack: &gtk4::Stack,
    title_header: &TitleHeader,
    settings_btn: &gtk4::Button,
    menu_btn: &gtk4::Button,
    camera_views: &CameraViews,
    timer_views: &TimerViews,
) -> gtk4::Box {
    let grid = gtk4::Grid::new();
    grid.set_row_spacing(10);
    grid.set_column_spacing(10);
    grid.set_column_homogeneous(true);
    grid.set_row_homogeneous(true);
    grid.set_halign(gtk4::Align::Fill);
    grid.set_valign(gtk4::Align::Fill);
    grid.set_hexpand(true);
    grid.set_vexpand(true);
    grid.set_margin_top(4);

    let items = [
        (ModuleId::Media, "audio-x-generic-symbolic", "Media", "tile-media"),
        (ModuleId::Shelf, "folder-documents-symbolic", "Shelf", "tile-shelf"),
        (ModuleId::Timer, "preferences-system-time-symbolic", "Timer", "tile-timer"),
        (ModuleId::Camera, "camera-web-symbolic", "Camera", "tile-camera"),
        (ModuleId::Notes, "document-edit-symbolic", "Notes", "tile-notes"),
        (ModuleId::Checklist, "object-select-symbolic", "Checklist", "tile-checklist"),
        (ModuleId::Clipboard, "edit-paste-symbolic", "Clipboard", "tile-clipboard"),
        (ModuleId::ColorPicker, "color-select-symbolic", "Color", "tile-colorpicker"),
    ];

    for (idx, (module, icon_name, label_text, tone_class)) in items.into_iter().enumerate() {
        let col = (idx % 4) as i32;
        let row = (idx / 4) as i32;

        let btn = gtk4::Button::new();
        btn.add_css_class("menu-tile");
        btn.set_hexpand(true);
        btn.set_vexpand(true);

        let content = gtk4::Box::new(gtk4::Orientation::Vertical, 9);
        content.set_halign(gtk4::Align::Center);
        content.set_valign(gtk4::Align::Center);

        let icon_badge = gtk4::Box::new(gtk4::Orientation::Horizontal, 0);
        icon_badge.add_css_class("menu-tile-badge");
        icon_badge.add_css_class(tone_class);
        icon_badge.set_halign(gtk4::Align::Center);
        icon_badge.set_valign(gtk4::Align::Center);
        icon_badge.set_size_request(38, 38);

        let icon = gtk4::Image::from_icon_name(icon_name);
        icon.set_pixel_size(18);
        icon.set_hexpand(true);
        icon.set_halign(gtk4::Align::Center);
        icon.set_valign(gtk4::Align::Center);
        icon_badge.append(&icon);

        let lbl = gtk4::Label::new(Some(label_text));
        lbl.add_css_class("menu-tile-label");
        lbl.set_halign(gtk4::Align::Center);

        content.append(&icon_badge);
        content.append(&lbl);
        btn.set_child(Some(&content));

        let shared = shared.clone();
        let window = window.clone();
        let stack = stack.clone();
        let title_header = title_header.clone();
        let settings_btn = settings_btn.clone();
        let menu_btn = menu_btn.clone();
        let camera_views = camera_views.clone();
        let timer_views = timer_views.clone();
        btn.connect_clicked(move |_| {
            shared.borrow_mut().active_module = module;
            stack.set_visible_child_name(module.as_stack_name());
            title_header.set_title(module_title(module, &timer_views));
            sync_header_active(&settings_btn, &menu_btn, module);
            camera_views.set_active(module == ModuleId::Camera);
            sync_keyboard_mode(&window, module);
        });

        grid.attach(&btn, col, row, 1, 1);
    }

    let wrapper = gtk4::Box::new(gtk4::Orientation::Vertical, 0);
    wrapper.set_vexpand(true);
    wrapper.set_hexpand(true);
    wrapper.set_valign(gtk4::Align::Fill);
    wrapper.append(&grid);
    wrapper
}

fn build_settings_page(
    app: &adw::Application,
    shared: &Rc<RefCell<SharedState>>,
    window: &gtk4::ApplicationWindow,
    pill: &gtk4::Box,
    ambient_row: &gtk4::Box,
) -> gtk4::Box {
    let vbox = gtk4::Box::new(gtk4::Orientation::Vertical, 10);
    vbox.set_margin_top(6);
    vbox.set_margin_start(0);
    vbox.set_margin_end(2);
    vbox.set_margin_bottom(24);

    let (
        model_text,
        default_mod,
        smart_overrides,
        ambient_ears,
        close_delay,
        override_enabled,
        cur_w,
        cur_h,
    ) = {
        let st = shared.borrow();
        let (w, h, _) = st.base_notch();
        (
            format!(
                "{} · {}×{} logical",
                st.profile.model_name, st.detected_geom.width, st.detected_geom.height
            ),
            st.config.default_module,
            st.config.smart_overrides,
            st.config.ambient_ears_enabled,
            st.config.hover_close_delay_ms,
            st.config.notch_override.enabled,
            w,
            h,
        )
    };

    let hw_label = gtk4::Label::new(Some(&model_text));
    hw_label.add_css_class("settings-hint");
    hw_label.set_halign(gtk4::Align::Start);
    hw_label.set_ellipsize(gtk4::pango::EllipsizeMode::End);
    vbox.append(&hw_label);

    // --- Section 1: Default View ---
    let card_general = settings_card();

    let seg_grid = gtk4::Grid::new();
    seg_grid.set_row_spacing(5);
    seg_grid.set_column_spacing(5);
    seg_grid.set_column_homogeneous(true);
    seg_grid.set_hexpand(true);
    let mut group_first: Option<gtk4::ToggleButton> = None;
    let mut seg_buttons: Vec<(ModuleId, gtk4::ToggleButton)> = Vec::new();
    for (idx, (m, label)) in [
        (ModuleId::Media, "Media"),
        (ModuleId::Shelf, "Shelf"),
        (ModuleId::Timer, "Timer"),
        (ModuleId::Camera, "Camera"),
        (ModuleId::Notes, "Notes"),
        (ModuleId::Checklist, "Checklist"),
        (ModuleId::Clipboard, "Clipboard"),
        (ModuleId::ColorPicker, "Color"),
    ]
    .into_iter()
    .enumerate()
    {
        let tb = gtk4::ToggleButton::with_label(label);
        tb.add_css_class("seg-btn");
        if let Some(ref first) = group_first {
            tb.set_group(Some(first));
        } else {
            group_first = Some(tb.clone());
        }
        if m == default_mod {
            tb.set_active(true);
        }
        let shared = shared.clone();
        tb.connect_toggled(move |btn| {
            if btn.is_active() {
                let mut st = shared.borrow_mut();
                st.config.default_module = m;
                let _ = st.config.save();
            }
        });
        let col = (idx % 4) as i32;
        let row = (idx / 4) as i32;
        seg_grid.attach(&tb, col, row, 1, 1);
        seg_buttons.push((m, tb));
    }
    let default_row = gtk4::Box::new(gtk4::Orientation::Horizontal, 10);
    let default_lbl = gtk4::Label::new(Some("Default view"));
    default_lbl.add_css_class("settings-label");
    default_lbl.set_width_chars(11);
    default_lbl.set_halign(gtk4::Align::Start);
    default_lbl.set_valign(gtk4::Align::Center);
    default_row.append(&default_lbl);
    default_row.append(&seg_grid);
    card_general.append(&default_row);
    vbox.append(&card_general);

    // --- Section 2: Behavior Toggles ---
    let card_toggles = settings_card();

    let smart_sw = gtk4::Switch::new();
    smart_sw.set_active(smart_overrides);
    {
        let shared = shared.clone();
        smart_sw.connect_active_notify(move |sw| {
            let mut st = shared.borrow_mut();
            st.config.smart_overrides = sw.is_active();
            let _ = st.config.save();
        });
    }
    let smart_row = switch_row("Auto-open active timer / parked shelf", &smart_sw);
    smart_row.set_tooltip_text(Some(
        "Open a running timer or non-empty file shelf instead of your default view",
    ));
    card_toggles.append(&smart_row);

    let live_sw = gtk4::Switch::new();
    live_sw.set_active(ambient_ears);
    {
        let shared = shared.clone();
        live_sw.connect_active_notify(move |sw| {
            let mut st = shared.borrow_mut();
            st.config.ambient_ears_enabled = sw.is_active();
            let _ = st.config.save();
        });
    }
    card_toggles.append(&switch_row(
        "Live Activities (media / timer / stopwatch)",
        &live_sw,
    ));

    let hud_sw = gtk4::Switch::new();
    hud_sw.set_active(shared.borrow().config.hud_enabled);
    {
        let shared = shared.clone();
        hud_sw.connect_active_notify(move |sw| {
            let mut st = shared.borrow_mut();
            st.config.hud_enabled = sw.is_active();
            let _ = st.config.save();
        });
    }
    card_toggles.append(&switch_row("Hardware HUD (volume / brightness)", &hud_sw));

    let hide_idle_sw = gtk4::Switch::new();
    hide_idle_sw.set_active(shared.borrow().config.hide_when_idle);
    {
        let shared = shared.clone();
        let pill = pill.clone();
        let window = window.clone();
        let ambient_row = ambient_row.clone();
        hide_idle_sw.connect_active_notify(move |sw| {
            let (slide_zero, flush, top_margin, nh) = {
                let mut st = shared.borrow_mut();
                st.config.hide_when_idle = sw.is_active();
                let _ = st.config.save();
                let (_, nh, top) = st.base_notch();
                (
                    st.auto_hide_from_zero(),
                    st.detected_geom.flush_with_notch,
                    top,
                    nh,
                )
            };
            if flush || slide_zero {
                pill.add_css_class("flush-notch");
            } else {
                pill.remove_css_class("flush-notch");
            }
            window.set_margin(Edge::Top, if slide_zero { 0 } else { top_margin });
            ambient_row.set_height_request(nh);
        });
    }
    card_toggles.append(&switch_row("Hide when idle", &hide_idle_sw));
    vbox.append(&card_toggles);

    // --- Section 3: Timing & Custom Notch Alignment ---
    let card_notch = settings_card();
    let defaults = Config::default();

    let close_scale = gtk4::Scale::with_range(gtk4::Orientation::Horizontal, 100.0, 900.0, 20.0);
    close_scale.set_value(close_delay as f64);
    close_scale.set_draw_value(false);
    {
        let shared = shared.clone();
        close_scale.connect_value_changed(move |sc| {
            let mut st = shared.borrow_mut();
            st.config.hover_close_delay_ms = sc.value().round() as u64;
            let _ = st.config.save();
        });
    }
    card_notch.append(&slider_row_with_reset(
        "Close delay",
        &close_scale,
        defaults.hover_close_delay_ms as f64,
        "ms",
    ));

    let toggle = gtk4::Switch::new();
    toggle.set_active(override_enabled);
    card_notch.append(&switch_row("Custom notch size override", &toggle));

    let (det_w, det_h) = {
        let st = shared.borrow();
        (st.detected_geom.width as f64, st.detected_geom.height as f64)
    };

    let width_scale = gtk4::Scale::with_range(gtk4::Orientation::Horizontal, 140.0, 320.0, 2.0);
    width_scale.set_value(cur_w as f64);
    width_scale.set_draw_value(false);
    width_scale.set_sensitive(override_enabled);
    let (width_row, width_reset_btn) =
        slider_row_with_reset_handle("Notch width", &width_scale, det_w, "px");
    width_reset_btn.set_sensitive(override_enabled);
    card_notch.append(&width_row);

    let height_scale = gtk4::Scale::with_range(gtk4::Orientation::Horizontal, 24.0, 72.0, 1.0);
    height_scale.set_value(cur_h as f64);
    height_scale.set_draw_value(false);
    height_scale.set_sensitive(override_enabled);
    let (height_row, height_reset_btn) =
        slider_row_with_reset_handle("Notch height", &height_scale, det_h, "px");
    height_reset_btn.set_sensitive(override_enabled);
    card_notch.append(&height_row);
    vbox.append(&card_notch);

    {
        let shared = shared.clone();
        let width_scale = width_scale.clone();
        let height_scale = height_scale.clone();
        let width_reset_btn = width_reset_btn.clone();
        let height_reset_btn = height_reset_btn.clone();
        let window = window.clone();
        let ambient_row = ambient_row.clone();
        toggle.connect_active_notify(move |sw| {
            let active = sw.is_active();
            width_scale.set_sensitive(active);
            height_scale.set_sensitive(active);
            width_reset_btn.set_sensitive(active);
            height_reset_btn.set_sensitive(active);
            let mut st = shared.borrow_mut();
            st.config.notch_override.enabled = active;
            let _ = st.config.save();
            let (_, nh, top) = st.base_notch();
            ambient_row.set_height_request(nh);
            window.set_margin(Edge::Top, top);
        });
    }

    {
        let shared = shared.clone();
        let pill = pill.clone();
        width_scale.connect_value_changed(move |sc| {
            let mut st = shared.borrow_mut();
            st.config.notch_override.width = sc.value().round() as i32;
            let _ = st.config.save();
            if st.island_state == IslandState::Idle {
                let (w, h, _) = st.base_notch();
                pill.set_size_request(w, h);
            }
        });
    }

    {
        let shared = shared.clone();
        let ambient_row = ambient_row.clone();
        height_scale.connect_value_changed(move |sc| {
            let mut st = shared.borrow_mut();
            let h = sc.value().round() as i32;
            st.config.notch_override.height = h;
            let _ = st.config.save();
            ambient_row.set_height_request(h);
        });
    }

    // Bottom footer row: Quit on the left, Reset Settings on the right.
    let footer_row = gtk4::Box::new(gtk4::Orientation::Horizontal, 8);
    footer_row.set_margin_top(6);

    let quit_btn = gtk4::Button::with_label("Quit");
    quit_btn.add_css_class("pill-btn");
    quit_btn.add_css_class("danger-btn");
    quit_btn.set_halign(gtk4::Align::Start);
    {
        let app = app.clone();
        quit_btn.connect_clicked(move |_| app.quit());
    }

    let spacer = gtk4::Box::new(gtk4::Orientation::Horizontal, 0);
    spacer.set_hexpand(true);

    let reset_all_btn = gtk4::Button::with_label("Reset Settings");
    reset_all_btn.add_css_class("pill-btn");
    reset_all_btn.set_halign(gtk4::Align::End);
    {
        let shared = shared.clone();
        let smart_sw = smart_sw.clone();
        let live_sw = live_sw.clone();
        let hud_sw = hud_sw.clone();
        let hide_idle_sw = hide_idle_sw.clone();
        let close_scale = close_scale.clone();
        let toggle = toggle.clone();
        let width_scale = width_scale.clone();
        let height_scale = height_scale.clone();
        reset_all_btn.connect_clicked(move |_| {
            let defs = Config::default();
            let (dw, dh) = {
                let mut st = shared.borrow_mut();
                st.config = defs.clone();
                let _ = st.config.save();
                (st.detected_geom.width as f64, st.detected_geom.height as f64)
            };
            for (m, tb) in &seg_buttons {
                if *m == defs.default_module {
                    tb.set_active(true);
                }
            }
            smart_sw.set_active(defs.smart_overrides);
            live_sw.set_active(defs.ambient_ears_enabled);
            hud_sw.set_active(defs.hud_enabled);
            hide_idle_sw.set_active(defs.hide_when_idle);
            close_scale.set_value(defs.hover_close_delay_ms as f64);
            toggle.set_active(false);
            width_scale.set_value(dw);
            height_scale.set_value(dh);
        });
    }

    footer_row.append(&quit_btn);
    footer_row.append(&spacer);
    footer_row.append(&reset_all_btn);
    vbox.append(&footer_row);

    let scroller = gtk4::ScrolledWindow::builder()
        .hscrollbar_policy(gtk4::PolicyType::Never)
        .vscrollbar_policy(gtk4::PolicyType::Automatic)
        .propagate_natural_width(false)
        .propagate_natural_height(false)
        .vexpand(true)
        .hexpand(true)
        .child(&vbox)
        .build();

    let scroll_fade_top = gtk4::Box::new(gtk4::Orientation::Horizontal, 0);
    scroll_fade_top.add_css_class("scroll-fade-top");
    scroll_fade_top.set_halign(gtk4::Align::Fill);
    scroll_fade_top.set_valign(gtk4::Align::Start);
    scroll_fade_top.set_height_request(14);
    scroll_fade_top.set_can_target(false);

    let scroll_fade = gtk4::Box::new(gtk4::Orientation::Horizontal, 0);
    scroll_fade.add_css_class("scroll-fade-bottom");
    scroll_fade.set_halign(gtk4::Align::Fill);
    scroll_fade.set_valign(gtk4::Align::End);
    scroll_fade.set_height_request(24);
    scroll_fade.set_can_target(false);

    let overlay = gtk4::Overlay::new();
    overlay.set_vexpand(true);
    overlay.set_hexpand(true);
    overlay.set_child(Some(&scroller));
    overlay.add_overlay(&scroll_fade_top);
    overlay.add_overlay(&scroll_fade);

    let wrapper = gtk4::Box::new(gtk4::Orientation::Vertical, 0);
    wrapper.set_vexpand(true);
    wrapper.set_hexpand(true);
    wrapper.append(&overlay);
    wrapper
}

fn settings_card() -> gtk4::Box {
    let card = gtk4::Box::new(gtk4::Orientation::Vertical, 9);
    card.add_css_class("settings-card");
    card
}

fn slider_row_with_reset(
    name: &str,
    scale: &gtk4::Scale,
    default_val: f64,
    unit: &'static str,
) -> gtk4::Box {
    slider_row_with_reset_handle(name, scale, default_val, unit).0
}

fn slider_row_with_reset_handle(
    name: &str,
    scale: &gtk4::Scale,
    default_val: f64,
    unit: &'static str,
) -> (gtk4::Box, gtk4::Button) {
    let row = labeled_row(name, scale);

    let val_lbl = gtk4::Label::new(Some(&format!("{}{}", scale.value().round() as i32, unit)));
    val_lbl.add_css_class("slider-val");
    val_lbl.set_width_chars(5);
    val_lbl.set_xalign(1.0);
    val_lbl.set_valign(gtk4::Align::Center);
    {
        let val_lbl = val_lbl.clone();
        scale.connect_value_changed(move |sc| {
            val_lbl.set_text(&format!("{}{}", sc.value().round() as i32, unit));
        });
    }

    let reset = gtk4::Button::from_icon_name("edit-undo-symbolic");
    reset.add_css_class("slider-reset-btn");
    reset.set_valign(gtk4::Align::Center);
    reset.set_tooltip_text(Some("Reset to default"));
    let sc = scale.clone();
    reset.connect_clicked(move |_| sc.set_value(default_val));

    row.append(&val_lbl);
    row.append(&reset);
    (row, reset)
}

fn switch_row(label: &str, sw: &gtk4::Switch) -> gtk4::Box {
    let row = gtk4::Box::new(gtk4::Orientation::Horizontal, 10);
    let lbl = gtk4::Label::new(Some(label));
    lbl.add_css_class("settings-label");
    lbl.set_hexpand(true);
    lbl.set_halign(gtk4::Align::Start);
    sw.set_valign(gtk4::Align::Center);
    row.append(&lbl);
    row.append(sw);
    row
}

fn labeled_row(name: &str, widget: &impl IsA<gtk4::Widget>) -> gtk4::Box {
    let row = gtk4::Box::new(gtk4::Orientation::Horizontal, 10);
    let lbl = gtk4::Label::new(Some(name));
    lbl.add_css_class("settings-label");
    lbl.set_width_chars(11);
    lbl.set_halign(gtk4::Align::Start);
    widget.set_hexpand(true);
    row.append(&lbl);
    row.append(widget);
    row
}
