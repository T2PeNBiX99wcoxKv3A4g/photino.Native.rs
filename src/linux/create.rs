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
    manager.connect_script_message_received(Some("Photinointerop"), |_, result| {
        if let Some(value) = result.js_value() {
            let text = value.to_str();
            if let Ok(message) = CString::new(text.as_bytes()) {
                if let Some(callback) = callbacks().web_message {
                    callback(message.as_ptr());
                }
            }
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

        if with(|window| window.grant_permissions).unwrap_or(grant_permissions) {
            webkit2gtk::PermissionRequestExt::allow(request);
        } else {
            webkit2gtk::PermissionRequestExt::deny(request);
        }

        true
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
                closing: params.closing_handler,
                focus_in: params.focus_in_handler,
                focus_out: params.focus_out_handler,
                resized: params.resized_handler,
                moved: params.moved_handler,
                maximized: params.maximized_handler,
                restored: params.restored_handler,
                minimized: params.minimized_handler,
                web_message: params.web_message_received_handler,
            },
        );
    });

    window.connect_delete_event(move |_, _| {
        let _scope = scope_id(id);

        // The managed side returns 1 to keep the window open and 0 to let it close.
        match callbacks().closing {
            Some(callback) if callback() != 0 => glib::Propagation::Stop,
            _ => glib::Propagation::Proceed,
        }
    });

    window.connect_focus_in_event(move |_, _| {
        let _scope = scope_id(id);

        if let Some(callback) = callbacks().focus_in {
            callback();
        }

        glib::Propagation::Proceed
    });

    window.connect_focus_out_event(move |_, _| {
        let _scope = scope_id(id);

        if let Some(callback) = callbacks().focus_out {
            callback();
        }

        glib::Propagation::Proceed
    });

    // GTK destroys a window after the delete event lets it through, whether the close came from
    // the title bar or from the managed side. Drop everything that belonged to it there, and end
    // the loop only for the window that owns it.
    window.connect_destroy(move |_| {
        let _scope = scope_id(id);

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

        if let Some(callback) = stored.moved {
            callback(x, y);
        }

        if let Some(callback) = stored.resized {
            callback(width, height);
        }

        false.into()
    });

    window.connect_window_state_event(move |_, event| {
        use gtk::gdk::WindowState;

        let _scope = scope_id(id);

        let state = event.new_window_state();
        let now_maximized = state.contains(WindowState::MAXIMIZED);
        let now_minimized = state.contains(WindowState::ICONIFIED);
        let fullscreen = state.contains(WindowState::FULLSCREEN);

        let (was_maximized, was_minimized) = with_mut(|window| {
            window.fullscreen = fullscreen;
            std::mem::replace(&mut window.state, (now_maximized, now_minimized))
        })
        .unwrap_or((false, false));

        if now_maximized != was_maximized {
            let callback = if now_maximized {
                callbacks().maximized
            } else {
                callbacks().restored
            };

            if let Some(callback) = callback {
                callback();
            }
        }

        if now_minimized != was_minimized {
            let callback = if now_minimized {
                callbacks().minimized
            } else {
                callbacks().restored
            };

            if let Some(callback) = callback {
                callback();
            }
        }

        glib::Propagation::Proceed
    });

    let start_url = text(params.start_url).unwrap_or_default();

    if let Some(start_string) = text(params.start_string) {
        view.load_html(&start_string, None);
    } else if !start_url.is_empty() {
        view.load_uri(&start_url);
    }

    window.show_all();

    if params.full_screen != 0 {
        window.fullscreen();
    }

    if params.maximized != 0 {
        window.maximize();
    }

    if params.minimized != 0 {
        window.iconify();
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
                context_menu,
                minimum,
                maximum,
                fullscreen: params.full_screen != 0,
                grant_permissions,
                owns_loop: false,
                context_key,
            },
        );
    });

    // A tray icon requested while the app was starting can be built now that the toolkit is
    // up and this thread owns it.
    let _ = tray::build_pending_tray();

    id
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

pub fn run() {
    // The window that pumps the main loop owns it: the process ends when that window is closed,
    // and closing any other window only closes that window.
    if let Some(id) = active() {
        WINDOWS.with(|slot| {
            if let Some(window) = slot.borrow_mut().get_mut(&id) {
                window.owns_loop = true;
            }
        });
    }

    gtk::main();
}

pub fn quit() {
    gtk::main_quit();
}
