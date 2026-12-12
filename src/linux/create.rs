// Creating the window and the page inside it, and ending both.

use super::*;
use javascriptcore::ValueExt;
use std::ffi::CString;
use std::sync::atomic::Ordering;
use webkit2gtk::{SettingsExt, UserContentManagerExt, WebViewExt};
pub fn create(params: &PhotinoInitParams) -> u64 {
    if gtk::init().is_err() {
        return 0;
    }

    let id = NEXT_ID.fetch_add(1, Ordering::Relaxed);
    let _scope = scope_id(id);

    if let Ok(mut slot) = tray::GTK_THREAD.lock() {
        *slot = Some(std::thread::current().id());
    }

    // The window setting applies until the managed side configures notifications.
    NOTIFICATION_ENABLED.with(|slot| slot.set(params.notifications_enabled != 0));

    let window = gtk::Window::new(gtk::WindowType::Toplevel);
    window.set_decorated(params.chromeless == 0);
    window.set_resizable(params.resizable != 0);
    window.set_keep_above(params.topmost != 0);

    if params.use_os_default_size == 0 && params.width > 0 && params.height > 0 {
        window.set_default_size(params.width, params.height);
    }

    let minimum = (params.min_width, params.min_height);
    let maximum = (params.max_width, params.max_height);

    if params.min_width > 0
        || params.min_height > 0
        || params.max_width > 0
        || params.max_height > 0
    {
        apply_size_limits(&window, minimum, maximum);
    }

    if params.use_os_default_location == 0 && (params.left != 0 || params.top != 0) {
        window.move_(params.left, params.top);
    }

    if params.center_on_initialize != 0 {
        window.set_position(gtk::WindowPosition::Center);
    }

    let title = text(params.title).unwrap_or_else(|| "Photino".into());
    window.set_title(&title);

    if let Some(icon) = text(params.window_icon_file) {
        let _ = window.set_icon_from_file(&icon);
    }

    // The message channel the managed library expects: a script that turns window.external
    // into the same object the other platforms provide, and a handler that receives it.
    let manager = webkit2gtk::UserContentManager::new();
    let script = webkit2gtk::UserScript::new(
        "window.__receiveMessageCallbacks = [];\
         window.__dispatchMessageCallback = function(message) {\
             window.__receiveMessageCallbacks.forEach(function(callback) { callback(message); });\
         };\
         window.external = {\
             sendMessage: function(message) {\
                 window.webkit.messageHandlers.Photinointerop.postMessage(message);\
             },\
             receiveMessage: function(callback) {\
                 window.__receiveMessageCallbacks.push(callback);\
             }\
         };",
        webkit2gtk::UserContentInjectedFrames::AllFrames,
        webkit2gtk::UserScriptInjectionTime::Start,
        &[],
        &[],
    );
    manager.add_script(&script);

    // Connected even when the constructor carried no handler: the managed side can replace one
    // later with Photino_Set…Callback, and the slot is what each event reads.
    manager.connect_script_message_received(Some("Photinointerop"), move |_, result| {
        let _scope = scope_id(id);

        let Some(value) = result.js_value() else {
            return;
        };

        let Some(callbacks) = Some(callbacks()).filter(|callbacks| callbacks.web_message.is_some())
        else {
            return;
        };

        let callback = callbacks.web_message.expect("checked above");
        let text = value.to_str();
        let uri = with(|window| window.view.uri())
            .flatten()
            .map(|uri| uri.to_string())
            .unwrap_or_default();

        if let (Ok(message), Ok(uri)) = (CString::new(text.as_bytes()), CString::new(uri)) {
            callback(
                message.as_ptr(),
                uri.as_ptr(),
                callbacks.state as *mut c_void,
            );
        }
    });

    manager.register_script_message_handler("Photinointerop");

    let context_key = text(params.temporary_files_path).unwrap_or_default();
    let context = context_for(&context_key);

    let view: webkit2gtk::WebView = glib::Object::builder()
        .property("user-content-manager", &manager)
        .property("web-context", &context)
        .build();

    // The page may draw its own title bar, so the context menu is the only one WebKitGTK still
    // adds by itself; the flag is read per event, which lets the setting change after creation.
    let context_menu = params.context_menu_enabled != 0;
    view.connect_context_menu(move |_, _, _, _| {
        let _scope = scope_id(id);
        !with(|window| window.context_menu).unwrap_or(true)
    });

    // The defaults WebKit ships with are narrower than what Photino promises: pages fail to
    // load local files, write the clipboard or ask for a camera unless these are turned on.
    // The constructor's flags are authoritative for the ones the managed side can set.
    if let Some(settings) = webkit2gtk::WebViewExt::settings(&view) {
        settings.set_allow_modal_dialogs(true);
        settings.set_allow_top_navigation_to_data_urls(true);
        settings.set_allow_universal_access_from_file_urls(params.file_system_access_enabled != 0);
        settings.set_allow_file_access_from_file_urls(params.file_system_access_enabled != 0);
        settings.set_enable_back_forward_navigation_gestures(true);
        settings.set_enable_media_capabilities(true);
        settings.set_enable_mock_capture_devices(true);
        settings.set_enable_page_cache(true);
        settings.set_enable_webrtc(true);
        settings.set_javascript_can_open_windows_automatically(true);

        settings.set_disable_web_security(params.web_security_enabled == 0);
        settings.set_enable_developer_extras(params.dev_tools_enabled != 0);
        settings.set_enable_media_stream(params.media_stream_enabled != 0);
        settings.set_enable_smooth_scrolling(params.smooth_scrolling_enabled != 0);
        settings
            .set_javascript_can_access_clipboard(params.javascript_clipboard_access_enabled != 0);
        settings.set_media_playback_requires_user_gesture(params.media_autoplay_enabled == 0);

        if let Some(agent) = text(params.user_agent) {
            settings.set_user_agent(Some(&agent));
        }

        if let Some(raw) = text(params.browser_control_init_parameters) {
            apply_web_settings(&settings, &raw);
        }
    }

    if let Some(manager) = webkit2gtk::WebViewExt::website_data_manager(&view) {
        webkit2gtk::WebsiteDataManagerExt::set_tls_errors_policy(
            &manager,
            if params.ignore_certificate_errors_enabled != 0 {
                webkit2gtk::TLSErrorsPolicy::Ignore
            } else {
                webkit2gtk::TLSErrorsPolicy::Fail
            },
        );
    }

    // Permission requests (camera, microphone, location, …) are answered here instead of
    // letting WebKit show a dialog the app cannot control.
    let grant_permissions = params.grant_browser_permissions != 0;
    webkit2gtk::WebViewExt::connect_permission_request(&view, move |_, request| {
        let _scope = scope_id(id);

        let kind = if request.is::<webkit2gtk::UserMediaPermissionRequest>()
            || request.is::<webkit2gtk::DeviceInfoPermissionRequest>()
        {
            PERMISSION_MEDIA
        } else if request.is::<webkit2gtk::GeolocationPermissionRequest>() {
            PERMISSION_GEOLOCATION
        } else if request.is::<webkit2gtk::NotificationPermissionRequest>() {
            PERMISSION_NOTIFICATIONS
        } else {
            PERMISSION_OTHER
        };

        let origin = with(|window| window.view.uri())
            .flatten()
            .map(|uri| uri.to_string())
            .unwrap_or_default();

        let decision = match report_permission(kind, &origin) {
            PERMISSION_DEFAULT => {
                if with(|window| window.grant_permissions).unwrap_or(grant_permissions) {
                    PERMISSION_ALLOW
                } else {
                    PERMISSION_DENY
                }
            }
            decision => decision,
        };

        if decision == PERMISSION_ALLOW {
            webkit2gtk::PermissionRequestExt::allow(request);
        } else {
            webkit2gtk::PermissionRequestExt::deny(request);
        }

        true
    });

    // A renderer that crashes is reported to the application, which decides whether to reload.
    view.connect_web_process_terminated(move |_, reason| {
        let _scope = scope_id(id);

        let kind = match reason {
            webkit2gtk::WebProcessTerminationReason::Crashed
            | webkit2gtk::WebProcessTerminationReason::ExceededMemoryLimit => PROCESS_RENDERER,
            _ => PROCESS_UNKNOWN,
        };

        report_process_failed(kind);
    });

    if params.zoom > 0 {
        webkit2gtk::WebViewExt::set_zoom_level(&view, params.zoom as f64 / 100.0);
    }

    window.add(&view);

    // The constructor's callbacks land in the slot; the handlers below read it per event, so a
    // later Photino_Set…Callback replaces one without reconnecting anything.
    CALLBACKS.with(|slot| {
        slot.borrow_mut().insert(
            id,
            Callbacks {
                state: params.state as usize,
                closing: params.closing_handler,
                focus_in: params.focus_in_handler,
                focus_out: params.focus_out_handler,
                resized: params.resized_handler,
                moved: params.moved_handler,
                maximized: params.maximized_handler,
                restored: params.restored_handler,
                minimized: params.minimized_handler,
                closed: params.closed_handler,
                state_changed: params.state_changed_handler,
                full_screen_changed: params.full_screen_changed_handler,
                web_message: params.web_message_received_handler,
                navigation_starting: params.navigation_starting_handler,
                new_window_requested: params.new_window_requested_handler,
                content_loading: params.content_loading_handler,
                content_loaded: params.content_loaded_handler,
                initial_content_loaded: params.initial_content_loaded_handler,
                    permission_requested: params.permission_requested_handler,
                    process_failed: params.process_failed_handler,
            },
        );
    });

    window.connect_delete_event(move |_, _| {
        let _scope = scope_id(id);

        // The managed side returns 1 to keep the window open and 0 to let it close.
        match callbacks().closing {
            Some(callback) if callback(callbacks().state as *mut c_void) != 0 => {
                glib::Propagation::Stop
            }
            _ => glib::Propagation::Proceed,
        }
    });

    window.connect_focus_in_event(move |_, _| {
        let _scope = scope_id(id);

        if let Some(callbacks) = Some(callbacks()).filter(|callbacks| callbacks.focus_in.is_some()) {
            (callbacks.focus_in.expect("checked above"))(callbacks.state as *mut c_void);
        }

        glib::Propagation::Proceed
    });

    window.connect_focus_out_event(move |_, _| {
        let _scope = scope_id(id);

        if let Some(callbacks) = Some(callbacks()).filter(|callbacks| callbacks.focus_out.is_some())
        {
            (callbacks.focus_out.expect("checked above"))(callbacks.state as *mut c_void);
        }

        glib::Propagation::Proceed
    });

    // GTK destroys a window after the delete event lets it through, whether the close came from
    // the title bar or from the managed side. Drop everything that belonged to it there, and end
    // the loop only for the window that owns it.
    window.connect_destroy(move |_| {
        let _scope = scope_id(id);

        if let Some(callbacks) = Some(callbacks()).filter(|callbacks| callbacks.closed.is_some()) {
            (callbacks.closed.expect("checked above"))(callbacks.state as *mut c_void);
        }

        let owns_loop = WINDOWS
            .with(|slot| slot.borrow_mut().remove(&id))
            .map(|window| window.owns_loop)
            .unwrap_or(false);

        CALLBACKS.with(|slot| {
            slot.borrow_mut().remove(&id);
        });

        if owns_loop {
            quit();
        }
    });

    window.connect_configure_event(move |_, event| {
        let _scope = scope_id(id);

        let (x, y) = (event.position().0, event.position().1);
        let (width, height) = (event.size().0 as i32, event.size().1 as i32);
        let stored = callbacks();
        let state = stored.state as *mut c_void;

        if let Some(callback) = stored.moved {
            callback(x, y, state);
        }

        if let Some(callback) = stored.resized {
            callback(width, height, state);
        }

        false.into()
    });

    window.connect_window_state_event(move |_, event| {
        use gtk::gdk::WindowState;

        let _scope = scope_id(id);

        let flags = event.new_window_state();
        let now_maximized = flags.contains(WindowState::MAXIMIZED);
        let now_minimized = flags.contains(WindowState::ICONIFIED);
        let fullscreen = flags.contains(WindowState::FULLSCREEN);

        with_mut(|window| {
            window.fullscreen = fullscreen;
            // Before the window settles these are the state it was created in — a tiling
            // compositor calls the window it just tiled maximized — so they only become the
            // baseline; afterwards a change is a transition and is reported as one.
            window.maximize.observe(now_maximized);
            window.minimize.observe(now_minimized);
            window.state = (window.maximize.get(), window.minimize.get());
        });

        report_state();

        glib::Propagation::Proceed
    });

    // Top-level navigation: the managed side can refuse it, and hears about the pages that come
    // and go. WebKitGTK reports a committed and a finished load for every document.
    view.connect_decide_policy(move |_, decision, kind| {
        use webkit2gtk::NavigationPolicyDecisionExt;

        let _scope = scope_id(id);

        if kind != webkit2gtk::PolicyDecisionType::NavigationAction {
            return false;
        }

        let Some(decision) = decision.downcast_ref::<webkit2gtk::NavigationPolicyDecision>()
        else {
            return false;
        };
        let Some(action) = decision.navigation_action() else {
            return false;
        };
        let Some(request) = action.request() else {
            return false;
        };
        let Some(uri) = webkit2gtk::URIRequestExt::uri(&request) else {
            return false;
        };

        let stored = callbacks();
        let Some(callback) = stored.navigation_starting else {
            return false;
        };

        let Ok(uri) = CString::new(uri.to_string()) else {
            return false;
        };

        if callback(uri.as_ptr(), stored.state as *mut c_void) != 0 {
            webkit2gtk::PolicyDecisionExt::ignore(decision);
            return true;
        }

        false
    });

    view.connect_create(move |_, action| {
        let _scope = scope_id(id);

        let stored = callbacks();

        if let (Some(callback), Some(request)) = (stored.new_window_requested, action.request()) {
            if let Some(uri) = webkit2gtk::URIRequestExt::uri(&request) {
                if let Ok(uri) = CString::new(uri.to_string()) {
                    if callback(uri.as_ptr(), stored.state as *mut c_void) != 0 {
                        return None;
                    }
                }
            }
        }

        // A window the page opens on its own is never created: the application decides.
        None
    });

    view.connect_load_changed(move |view, event| {
        let _scope = scope_id(id);

        let stored = callbacks();
        let state = stored.state as *mut c_void;
        let uri = view
            .uri()
            .map(|uri| uri.to_string())
            .unwrap_or_default();
        let Ok(uri) = CString::new(uri) else {
            return;
        };

        match event {
            webkit2gtk::LoadEvent::Committed => {
                if let Some(callback) = stored.content_loading {
                    callback(uri.as_ptr(), state);
                }
            }
            webkit2gtk::LoadEvent::Finished => {
                let first = with_mut(|window| {
                    let first = !window.initial_loaded;
                    window.initial_loaded = true;
                    first
                })
                .unwrap_or(false);

                if let Some(callback) = stored.content_loaded {
                    callback(uri.as_ptr(), state);
                }

                if first {
                    if let Some(callback) = stored.initial_content_loaded {
                        callback(uri.as_ptr(), state);
                    }
                }
            }
            _ => {}
        }
    });

    let start_url = text(params.start_url).unwrap_or_default();

    if let Some(start_string) = text(params.start_string) {
        view.load_html(&start_string, None);
    } else if !start_url.is_empty() {
        view.load_uri(&start_url);
    }

    let show_now = params.show_on_initialize != 0;

    if show_now {
        window.show_all();
        window.present();
    }

    WINDOWS.with(|slot| {
        slot.borrow_mut().insert(
            id,
            Window {
                window,
                view,
                title,
                url: start_url,
                page_dropped: false,
                resource_handler: None,
                legacy_handler: params.custom_scheme_handler,
                state: (params.maximized != 0, params.minimized != 0),
                maximize: RequestedState::new(params.maximized != 0),
                minimize: RequestedState::new(params.minimized != 0),
                minimized_by_hide: false,
                context_menu,
                minimum,
                maximum,
                fullscreen: params.full_screen != 0,
                grant_permissions,
                owns_loop: false,
                context_key,
                chromeless: params.chromeless != 0,
                drag_regions: Vec::new(),
                no_drag_regions: Vec::new(),
                resize_border: if params.chromeless != 0 { 8 } else { 0 },
                shown: show_now,
                initial_loaded: false,
                reported_state: if params.full_screen != 0 {
                    STATE_FULL_SCREEN
                } else if params.maximized != 0 {
                    STATE_MAXIMIZED
                } else if params.minimized != 0 {
                    STATE_MINIMIZED
                } else {
                    STATE_NORMAL
                },
            },
        );
    });

    // The state the constructor asked for goes through the same setters the managed side uses, so
    // the reported state, the fallbacks and the window manager all agree on it.
    if show_now {
        if params.full_screen != 0 {
            super::window::set_full_screen(true);
        }

        if params.maximized != 0 {
            super::window::set_maximized(true);
        }

        if params.minimized != 0 {
            super::window::set_minimized(true);
        }

        super::window::settle_state_later(id);
    }

    // A frame drawn by the page needs the window to start its own move and resize from real pointer
    // events, which is what Wayland requires.
    if params.chromeless != 0 {
        super::window::install_chromeless_handlers(id);
    }

    // A transparent window needs an RGBA visual before it is shown; the setter would otherwise have
    // to be called from managed code after the window exists.
    if params.transparent != 0 {
        super::window::set_transparent(true);
    }

    // A tray icon requested while the app was starting can be built now that the toolkit is up
    // and this thread owns it. The request that queued it could not answer whether an icon exists,
    // so the outcome is reported here instead of being dropped.
    if tray::pending() {
        report_tray_build(tray::build_pending_tray());
    }

    // `keepFrame` is the Windows split between "no title bar" and "no window-manager frame": GTK
    // has only `decorated`, so a Linux window loses the frame as well. Saying so once is better
    // than pretending the flag applied.
    if params.chromeless != 0 && params.chromeless_keep_frame != 0 {
        warn_once(
            "keepFrame is not supported on Linux: the window has no frame to keep and nothing draws a title bar",
        );
    }

    id
}

/// Reports what became of a tray request that had to wait for the toolkit.
fn report_tray_build(built: bool) {
    if built {
        eprintln!("photino: the tray icon requested before the window existed is now shown");
    } else {
        eprintln!("photino: the tray icon requested before the window existed could not be created");
    }
}

/// Writes a limitation of this backend to stderr, once per process.
fn warn_once(message: &'static str) {
    static WARNED: std::sync::Mutex<Vec<&'static str>> = std::sync::Mutex::new(Vec::new());

    let first = WARNED
        .lock()
        .map(|mut warned| {
            if warned.contains(&message) {
                false
            } else {
                warned.push(message);
                true
            }
        })
        .unwrap_or(false);

    if first {
        eprintln!("photino: {message}");
    }
}

pub fn destroy() {
    let Some(id) = active() else {
        return;
    };

    let owns_loop = with(|window| window.owns_loop).unwrap_or(true);

    with(|window| window.window.close());

    WINDOWS.with(|slot| {
        slot.borrow_mut().remove(&id);
    });
    CALLBACKS.with(|slot| {
        slot.borrow_mut().remove(&id);
    });

    if owns_loop {
        quit();
    }
}

pub fn claim_loop(id: u64) {
    // The window that pumps the main loop owns it: the process ends when that window is closed,
    // and closing any other window only closes that window. The managed side names it when the
    // loop starts, because only it knows which window asked to run.
    //
    // Only the first claim counts. A window that asks to wait on a loop someone else is already
    // pumping must not take ownership from it, or closing that newcomer would end the application.
    WINDOWS.with(|slot| {
        let mut windows = slot.borrow_mut();

        if windows.values().any(|window| window.owns_loop) {
            return;
        }

        if let Some(window) = windows.get_mut(&id) {
            window.owns_loop = true;
        }
    });
}

/// Runs the GTK main loop and returns the exit code it was asked to quit with.
pub fn run_loop() -> c_int {
    gtk::main();
    QUIT_CODE.load(Ordering::Acquire)
}

/// Runs the GTK main loop for the window the caller is scoped to.
pub fn run() {
    if let Some(id) = active() {
        claim_loop(id);
    }

    let _ = run_loop();
}

/// Ends the main loop with `code`, from the loop thread or from a worker.
pub fn quit_loop(code: c_int) {
    QUIT_CODE.store(code, Ordering::Release);

    if on_ui_thread() {
        gtk::main_quit();
        return;
    }

    glib::MainContext::default().invoke(gtk::main_quit);
}

pub fn quit() {
    quit_loop(0);
}
