// Creating the window, the page inside it, and the delegate that reports its events.

use super::notifications::NOTIFICATION_ENABLED;
use super::resources::{SchemeHandler, SCHEME_HANDLERS};
use super::webview::apply_preferences;
use super::*;
use objc2_app_kit::{
    NSApplicationActivationPolicy, NSAutoresizingMaskOptions, NSBackingStoreType, NSWindowDelegate,
};
use objc2_foundation::{NSNotification, NSRect};
use objc2_web_kit::{WKUserScript, WKUserScriptInjectionTime, WKWebViewConfiguration};
use std::sync::atomic::Ordering;

define_class!(
    #[unsafe(super(NSObject))]
    #[thread_kind = MainThreadOnly]
    #[name = "PhotinoWindowDelegate"]
    struct WindowDelegate;

    unsafe impl NSObjectProtocol for WindowDelegate {}

    unsafe impl NSWindowDelegate for WindowDelegate {
        #[unsafe(method(windowShouldClose:))]
        fn should_close(&self, sender: &NSWindow) -> bool {
            let _scope = id_of_window(sender).map(scope_id);

            closing_allowed()
        }

        #[unsafe(method(windowDidResize:))]
        fn did_resize(&self, notification: &NSNotification) {
            let Some(window) = notification
                .object()
                .and_then(|object| object.downcast::<NSWindow>().ok())
            else {
                return;
            };

            let _scope = id_of_window(&window).map(scope_id);

            let size = window.contentRectForFrameRect(window.frame()).size;

            if let Some(callbacks) = callbacks() {
                if let Some(callback) = callbacks.resized {
                    callback(
                        size.width as c_int,
                        size.height as c_int,
                        callbacks.state as *mut c_void,
                    );
                }
            }

            // AppKit has no "maximize", only zoom, so a change in that state is what the maximized
            // and restored callbacks report.
            let zoomed = window.isZoomed();
            let was_zoomed =
                with_mut(|window| std::mem::replace(&mut window.zoomed, zoomed)).unwrap_or(zoomed);

            if was_zoomed != zoomed {
                if let Some(callbacks) = callbacks() {
                    let callback = if zoomed {
                        callbacks.maximized
                    } else {
                        callbacks.restored
                    };

                    if let Some(callback) = callback {
                        callback(callbacks.state as *mut c_void);
                    }
                }
            }
        }

        #[unsafe(method(windowDidMiniaturize:))]
        fn did_miniaturize(&self, notification: &NSNotification) {
            let Some(window) = notification
                .object()
                .and_then(|object| object.downcast::<NSWindow>().ok())
            else {
                return;
            };

            let _scope = id_of_window(&window).map(scope_id);

            if let Some(callbacks) = callbacks() {
                if let Some(callback) = callbacks.minimized {
                    callback(callbacks.state as *mut c_void);
                }
            }
        }

        #[unsafe(method(windowDidDeminiaturize:))]
        fn did_deminiaturize(&self, notification: &NSNotification) {
            let Some(window) = notification
                .object()
                .and_then(|object| object.downcast::<NSWindow>().ok())
            else {
                return;
            };

            let _scope = id_of_window(&window).map(scope_id);

            if let Some(callbacks) = callbacks() {
                if let Some(callback) = callbacks.restored {
                    callback(callbacks.state as *mut c_void);
                }
            }
        }

        #[unsafe(method(windowDidMove:))]
        fn did_move(&self, notification: &NSNotification) {
            let Some(window) = notification
                .object()
                .and_then(|object| object.downcast::<NSWindow>().ok())
            else {
                return;
            };

            let _scope = id_of_window(&window).map(scope_id);

            let (x, y) = window_position(&window);

            if let Some(callbacks) = callbacks() {
                if let Some(callback) = callbacks.moved {
                    callback(x, y, callbacks.state as *mut c_void);
                }
            }
        }

        #[unsafe(method(windowDidBecomeKey:))]
        fn did_become_key(&self, notification: &NSNotification) {
            let Some(window) = notification
                .object()
                .and_then(|object| object.downcast::<NSWindow>().ok())
            else {
                return;
            };

            let _scope = id_of_window(&window).map(scope_id);

            if let Some(callbacks) = callbacks() {
                if let Some(callback) = callbacks.focus_in {
                    callback(callbacks.state as *mut c_void);
                }
            }
        }

        #[unsafe(method(windowDidResignKey:))]
        fn did_resign_key(&self, notification: &NSNotification) {
            let Some(window) = notification
                .object()
                .and_then(|object| object.downcast::<NSWindow>().ok())
            else {
                return;
            };

            let _scope = id_of_window(&window).map(scope_id);

            if let Some(callbacks) = callbacks() {
                if let Some(callback) = callbacks.focus_out {
                    callback(callbacks.state as *mut c_void);
                }
            }
        }

        #[unsafe(method(windowWillClose:))]
        fn will_close(&self, notification: &NSNotification) {
            let window = notification
                .object()
                .and_then(|object| object.downcast::<NSWindow>().ok());
            let id = window.as_ref().and_then(|window| id_of_window(window));

            let owns_loop = id
                .and_then(|id| {
                    WINDOWS.with(|slot| slot.borrow().get(&id).map(|window| window.owns_loop))
                })
                .unwrap_or(true);

            if let Some(id) = id {
                // The delegate is only kept alive by this module, so dropping it from inside its own
                // callback could deallocate `self` before the method returns; clean up right after.
                dispatch2::DispatchQueue::main().exec_async(move || {
                    WINDOWS.with(|slot| {
                        slot.borrow_mut().remove(&id);
                    });

                    if let Ok(mut slot) = CALLBACKS.lock() {
                        if let Some(map) = slot.as_mut() {
                            map.remove(&id);
                        }
                    }

                    CONTROLLERS.with(|slot| slot.borrow_mut().retain(|(_, known)| *known != id));
                    SCHEME_HANDLERS.with(|slot| {
                        slot.borrow_mut().remove(&id);
                    });
                    DELEGATES.with(|slot| {
                        slot.borrow_mut().remove(&id);
                    });
                    HANDLERS.with(|slot| {
                        slot.borrow_mut().remove(&id);
                    });
                    webview::forget_permission_delegate(id);
                    webview::forget_navigation_delegate(id);
                });
            }

            // Ending the application takes every window down, so only the window that pumps the
            // main run loop does that; closing a popup only closes the popup.
            if owns_loop {
                // SAFETY: the application is on the main thread with us.
                NSApplication::sharedApplication(self.mtm()).stop(None);
            }
        }
    }
);

impl WindowDelegate {
    fn new(mtm: MainThreadMarker) -> Retained<Self> {
        let this = Self::alloc(mtm);
        // SAFETY: NSObject's init takes no arguments and returns the object.
        unsafe { msg_send![this, init] }
    }
}

thread_local! {
    /// The window delegate and script-message handler of every window, kept alive while it is.
    static DELEGATES: RefCell<std::collections::HashMap<u64, Retained<WindowDelegate>>> =
        RefCell::new(std::collections::HashMap::new());
    static HANDLERS: RefCell<std::collections::HashMap<u64, Retained<MessageHandler>>> =
        RefCell::new(std::collections::HashMap::new());
}

pub fn create(params: &PhotinoInitParams) -> u64 {
    let Some(mtm) = MainThreadMarker::new() else {
        return 0;
    };

    // The window setting applies until the managed side configures notifications.
    NOTIFICATION_ENABLED.with(|slot| slot.set(params.notifications_enabled != 0));

    if let Ok(mut slot) = MAIN_THREAD.lock() {
        *slot = Some(std::thread::current().id());
    }

    let id = NEXT_ID.fetch_add(1, Ordering::Relaxed);

    // The window does not exist yet, but everything below is about it.
    let _scope = scope_id(id);

    if let Ok(mut guard) = CALLBACKS.lock() {
        guard
            .get_or_insert_with(std::collections::HashMap::new)
            .insert(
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
    }

    let title = text(params.title).unwrap_or_else(|| "Photino".into());
    let width = if params.use_os_default_size != 0 {
        800.0
    } else {
        params.width.max(1) as f64
    };
    let height = if params.use_os_default_size != 0 {
        600.0
    } else {
        params.height.max(1) as f64
    };
    let left = params.left as f64;
    let top = params.top as f64;

    let screen = screen_height(mtm);
    let origin = NSPoint::new(left, screen - top - height);

    // SAFETY: the window is created on the main thread and released when the application ends.
    let window = unsafe {
        NSWindow::initWithContentRect_styleMask_backing_defer(
            NSWindow::alloc(mtm),
            NSRect::new(origin, NSSize::new(width, height)),
            style_mask(params.resizable != 0, params.chromeless == 0),
            NSBackingStoreType::Buffered,
            false,
        )
    };

    unsafe { window.setReleasedWhenClosed(false) };
    window.setTitle(&NSString::from_str(&title));

    if let Some(icon) = text(params.window_icon_file) {
        set_icon_file(&icon);
    }
    window.setLevel(if params.topmost != 0 {
        NSFloatingWindowLevel
    } else {
        NSNormalWindowLevel
    });

    if params.min_width > 0 || params.min_height > 0 {
        window.setContentMinSize(NSSize::new(
            params.min_width.max(0) as f64,
            params.min_height.max(0) as f64,
        ));
    }

    if params.max_width > 0 || params.max_height > 0 {
        window.setContentMaxSize(NSSize::new(
            params.max_width.max(0) as f64,
            params.max_height.max(0) as f64,
        ));
    }

    let configuration = unsafe { WKWebViewConfiguration::new(mtm) };

    // A profile path gives the window a persistent website data store of its own. WebKit identifies
    // those stores by UUID, so the path is hashed into a stable one instead of creating a random
    // store on every launch.
    let profile = text(params.temporary_files_path).unwrap_or_default();
    if !profile.is_empty() {
        let identifier = profile_identifier(&profile);
        let store = unsafe { WKWebsiteDataStore::dataStoreForIdentifier(&identifier, mtm) };
        unsafe { configuration.setWebsiteDataStore(&store) };
    }

    // Every scheme the constructor asked for is answered by a handler, registered before the web
    // view exists: WebKit only accepts a scheme handler on the configuration. The handler answers
    // for the window whose page asked, so the constructor's one is kept with the window below.
    let mut scheme_handlers = Vec::new();

    for name in params
        .custom_scheme_names
        .iter()
        .filter(|name| !name.is_null())
    {
        let scheme = text(*name).unwrap_or_default();
        let scheme_handler = SchemeHandler::new(mtm);

        unsafe {
            configuration.setURLSchemeHandler_forURLScheme(
                Some(ProtocolObject::from_ref(&*scheme_handler)),
                &NSString::from_str(&scheme),
            );
        }

        scheme_handlers.push(scheme_handler);
    }

    SCHEME_HANDLERS.with(|slot| {
        slot.borrow_mut().insert(id, scheme_handlers);
    });
    let controller = unsafe { WKUserContentController::new(mtm) };
    let handler = MessageHandler::new(mtm);

    unsafe {
        controller.addScriptMessageHandler_name(
            ProtocolObject::from_ref(&*handler),
            ns_string!("external"),
        )
    };

    let script = unsafe {
        WKUserScript::initWithSource_injectionTime_forMainFrameOnly(
            WKUserScript::alloc(mtm),
            &NSString::from_str(BRIDGE),
            WKUserScriptInjectionTime::AtDocumentStart,
            false,
        )
    };

    unsafe { controller.addUserScript(&script) };

    // The interface may draw its own title bar, so a context menu WebKit adds by itself is the one
    // thing the page cannot suppress. The listener is installed once and reads a flag, so the
    // managed side can change it later without another load.
    let menu = format!(
        "window.__photinoContextMenu = {};document.addEventListener('contextmenu', function (event) {{\
         if (!window.__photinoContextMenu) event.preventDefault(); }}, true);",
        params.context_menu_enabled != 0
    );

    let menu_script = unsafe {
        WKUserScript::initWithSource_injectionTime_forMainFrameOnly(
            WKUserScript::alloc(mtm),
            &NSString::from_str(&menu),
            WKUserScriptInjectionTime::AtDocumentStart,
            false,
        )
    };

    unsafe { controller.addUserScript(&menu_script) };
    unsafe { configuration.setUserContentController(&controller) };

    if params.dev_tools_enabled == 0 {
        // SAFETY: WKPreferences exposes this setter on every macOS this ships to; the bindings
        // leave it out, so the selector is sent directly.
        unsafe {
            let preferences = configuration.preferences();
            let _: () = msg_send![&preferences, setDeveloperExtrasEnabled: false];
        }
    }

    let frame = window.contentRectForFrameRect(window.frame());
    let webview = unsafe {
        WKWebView::initWithFrame_configuration(WKWebView::alloc(mtm), frame, &configuration)
    };

    if let Some(raw) = text(params.browser_control_init_parameters) {
        // SAFETY: reading the preferences of the live configuration created above.
        let preferences = unsafe { webview.configuration().preferences() };
        apply_preferences(&preferences, &raw);
    }

    webview.setAutoresizingMask(
        NSAutoresizingMaskOptions::ViewWidthSizable | NSAutoresizingMaskOptions::ViewHeightSizable,
    );

    if let Some(agent) = text(params.user_agent) {
        // SAFETY: setting the user agent before the first load.
        unsafe { webview.setCustomUserAgent(Some(&NSString::from_str(&agent))) };
    }

    window.setContentView(Some(&webview));

    // The delegates have to be in place before the page loads: one answers the camera and the
    // microphone, the other reports navigation and content loads.
    webview::attach_permission_delegate(id, &webview);
    webview::attach_navigation_delegate(id, &webview);

    match (text(params.start_url), text(params.start_string)) {
        (Some(url), _) => {
            if let Some(url) = NSURL::URLWithString(&NSString::from_str(&url)) {
                let request = NSURLRequest::requestWithURL(&url);
                // SAFETY: loading a request the web view owns.
                unsafe { webview.loadRequest(&request) };
            }
        }
        (None, Some(html)) => {
            // SAFETY: loading a string the web view copies.
            unsafe { webview.loadHTMLString_baseURL(&NSString::from_str(&html), None) };
        }
        _ => {
            // SAFETY: same as above.
            unsafe { webview.loadHTMLString_baseURL(ns_string!("<html>Photino</html>"), None) };
        }
    }

    if params.zoom > 0 && params.zoom != 100 {
        // SAFETY: setting the zoom of a live web view.
        unsafe { webview.setPageZoom(params.zoom as f64 / 100.0) };
    }

    HANDLERS.with(|slot| {
        slot.borrow_mut().insert(id, handler);
    });
    DELEGATES.with(|slot| {
        slot.borrow_mut().insert(id, WindowDelegate::new(mtm));
    });

    if let Some(delegate) = DELEGATES.with(|slot| slot.borrow().get(&id).cloned()) {
        window.setDelegate(Some(ProtocolObject::from_ref(&*delegate)));
    }

    CONTROLLERS.with(|slot| {
        slot.borrow_mut()
            .push((Retained::as_ptr(&controller) as usize, id));
    });

    let show_now = params.show_on_initialize != 0;

    WINDOWS.with(|slot| {
        slot.borrow_mut().insert(
            id,
            Window {
                window: window.clone(),
                view: webview.clone(),
                title,
                zoom: params.zoom.max(100),
                minimum: (params.min_width.max(0), params.min_height.max(0)),
                maximum: (params.max_width.max(0), params.max_height.max(0)),
                zoomed: params.maximized != 0,
                context_menu: params.context_menu_enabled != 0,
                grant_permissions: params.grant_browser_permissions != 0,
                resource_handler: None,
                legacy_handler: params.custom_scheme_handler,
                owns_loop: false,
                shown: show_now,
                initial_loaded: false,
                reported_state: if params.maximized != 0 {
                    STATE_MAXIMIZED
                } else if params.minimized != 0 {
                    STATE_MINIMIZED
                } else {
                    STATE_NORMAL
                },
            },
        );
    });

    if params.center_on_initialize != 0 {
        window.center();
    }

    if show_now {
        if params.maximized != 0 {
            window.zoom(None);
        }

        if params.minimized != 0 {
            window.miniaturize(None);
        }

        if params.full_screen != 0 {
            window.toggleFullScreen(None);
        }

        window.makeKeyAndOrderFront(None);
    }

    let app = NSApplication::sharedApplication(mtm);
    app.setActivationPolicy(NSApplicationActivationPolicy::Regular);

    if show_now {
        #[allow(deprecated)]
        app.activateIgnoringOtherApps(true);
    }

    id
}

pub fn destroy() {
    if let Some(window) = window() {
        window.close();
    }
}

/// Marks the window that pumps the run loop: the process ends when that window closes, and closing
/// any other window only closes that window. The managed side names it when the loop starts,
/// because only it knows which window asked to run.
pub fn claim_loop(id: u64) {
    WINDOWS.with(|slot| {
        if let Some(window) = slot.borrow_mut().get_mut(&id) {
            window.owns_loop = true;
        }
    });
}

/// Runs the application's run loop and returns the code it was asked to end with.
pub fn run_loop() -> c_int {
    let Some(mtm) = MainThreadMarker::new() else {
        return -1;
    };

    NSApplication::sharedApplication(mtm).run();

    QUIT_CODE.load(Ordering::Acquire)
}

pub fn run() {
    if let Some(id) = active() {
        claim_loop(id);
    }

    let _ = run_loop();
}

/// Ends the run loop with `code`, from the main thread or from a worker.
pub fn quit_loop(code: c_int) {
    QUIT_CODE.store(code, Ordering::Release);

    let stop = move || {
        if let Some(mtm) = MainThreadMarker::new() {
            NSApplication::sharedApplication(mtm).stop(None);
        }
    };

    if crate::macos_backend::on_ui_thread() {
        stop();
    } else {
        dispatch2::DispatchQueue::main().exec_async(stop);
    }
}
