// Derived from Photino.Native (https://github.com/tryphotino/photino.Native),
// licensed under the Apache License, Version 2.0. Rewritten in Rust; see NOTICE.

//! A Rust implementation of the native half of Photino, behind the same C ABI the managed
//! library already speaks. Linux first: the window and the page are GTK 3 and WebKitGTK 4.1.

#[cfg(target_os = "linux")]
use std::cell::{Cell, RefCell};
#[cfg(target_os = "linux")]
use std::ffi::CString;
use std::ffi::{c_char, c_int, c_void, CStr};
use std::ptr;

pub type ClosingCallback = extern "C" fn() -> u8;
pub type VoidCallback = extern "C" fn();
pub type SizeCallback = extern "C" fn(c_int, c_int);
pub type MessageCallback = extern "C" fn(*const c_char);
pub type NotificationCallback = extern "C" fn(*const c_char);
/// Called with the id of the tray menu entry that was chosen, or "default" for a click on the icon.
pub type TrayCallback = extern "C" fn(*const c_char);
/// Called when a registered global hot key is pressed.
pub type HotkeyCallback = extern "C" fn();
pub type PopupCallback =
    extern "C" fn(*const c_char, *const c_char, c_int, c_int, c_int, c_int) -> u8;
pub type Action = extern "C" fn();
pub type MonitorsCallback = extern "C" fn(*const Monitor) -> c_int;

#[repr(C)]
pub struct Monitor {
    pub monitor: [c_int; 4],
    pub work: [c_int; 4],
    pub scale: f64,
}

#[repr(C)]
pub struct WebResourceResponse {
    pub status_code: c_int,
    pub content_type: *mut c_char,
    pub headers: *mut c_char,
    pub body: *const c_void,
    pub body_length: c_int,
    /// A file to stream instead of `body`; null means the body carries the content.
    pub file_path: *mut c_char,
}

pub type ResourceCallback = extern "C" fn(*const c_char, *const c_char) -> *mut WebResourceResponse;

/// Answers one request for one of the app's custom schemes, with the method, the headers and the
/// body of the request as well. This is what lets managed code serve a whole interface — pages,
/// scripts, images and calls with a body — without a local server.
///
/// Returning null means "later": the request waits for `Photino_ReplyResource(request_id, …)`, so
/// the caller is free to do its work off the thread the request arrived on.
pub type ResourceRequestCallback = extern "C" fn(
    request_id: u64,
    url: *const c_char,
    method: *const c_char,
    headers: *const c_char,
    body: *const u8,
    body_length: usize,
) -> *mut WebResourceResponse;

/// Handed out in order, one per request, so a reply can name the request it answers.
pub fn next_resource_id() -> u64 {
    static NEXT: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(1);

    NEXT.fetch_add(1, std::sync::atomic::Ordering::Relaxed)
}

/// One answer from the managed side, read out of the record it allocated.
pub struct Answer {
    pub status: c_int,
    pub content_type: String,
    pub headers: String,
    pub body: Vec<u8>,
    /// A file to stream instead of the body.
    pub file: Option<String>,
}

/// Reads one `WebResourceResponse` and frees it with the allocator the managed side used `free`
/// for; `decode` turns its strings into Rust ones, which are UTF-16 on Windows and UTF-8 elsewhere.
///
/// # Safety
///
/// `answer` must be a record the managed side allocated and handed over, and it is freed here.
pub unsafe fn take_answer(
    answer: *mut WebResourceResponse,
    decode: fn(*const c_char) -> String,
    free: unsafe fn(*mut c_void),
) -> Option<Answer> {
    if answer.is_null() {
        return None;
    }

    let record = &*answer;

    let status = if record.status_code > 0 {
        record.status_code
    } else {
        200
    };

    let content_type = if record.content_type.is_null() {
        String::new()
    } else {
        decode(record.content_type)
    };

    let headers = if record.headers.is_null() {
        String::new()
    } else {
        decode(record.headers)
    };

    let file = if record.file_path.is_null() {
        None
    } else {
        Some(decode(record.file_path))
    }
    .filter(|path| !path.is_empty());

    let body = if record.body.is_null() || record.body_length <= 0 {
        Vec::new()
    } else {
        std::slice::from_raw_parts(record.body.cast::<u8>(), record.body_length as usize).to_vec()
    };

    free(record.content_type.cast());
    free(record.headers.cast());
    free(record.body as *mut c_void);
    free(record.file_path.cast());
    free(answer.cast());

    Some(Answer {
        status,
        content_type,
        headers,
        body,
        file,
    })
}

/// Frees a record for a request that no longer exists, without reading it.
///
/// # Safety
///
/// Same as `take_answer`.
pub unsafe fn free_answer(answer: *mut WebResourceResponse, free: unsafe fn(*mut c_void)) {
    if answer.is_null() {
        return;
    }

    let record = &*answer;

    free(record.content_type.cast());
    free(record.headers.cast());
    free(record.body as *mut c_void);
    free(record.file_path.cast());
    free(answer.cast());
}

/// The handler set with `Photino_SetResourceHandler`, per window: a scheme request is answered by
/// the window whose page asked, and the constructor's legacy handler is the fallback.
#[repr(C)]
pub struct PhotinoInitParams {
    pub start_string: *const c_char,
    pub start_url: *const c_char,
    pub title: *const c_char,
    pub window_icon_file: *const c_char,
    pub temporary_files_path: *const c_char,
    pub user_agent: *const c_char,
    pub browser_control_init_parameters: *const c_char,
    pub notification_registration_id: *const c_char,
    pub native_parent: *mut c_void,
    pub closing_handler: Option<ClosingCallback>,
    pub focus_in_handler: Option<VoidCallback>,
    pub focus_out_handler: Option<VoidCallback>,
    pub resized_handler: Option<SizeCallback>,
    pub maximized_handler: Option<VoidCallback>,
    pub restored_handler: Option<VoidCallback>,
    pub minimized_handler: Option<VoidCallback>,
    pub moved_handler: Option<SizeCallback>,
    pub web_message_received_handler: Option<MessageCallback>,
    pub popup_requested_handler: Option<PopupCallback>,
    pub custom_scheme_names: [*const c_char; 16],
    pub custom_scheme_handler: Option<ResourceCallback>,
    pub left: c_int,
    pub top: c_int,
    pub width: c_int,
    pub height: c_int,
    pub zoom: c_int,
    pub min_width: c_int,
    pub min_height: c_int,
    pub max_width: c_int,
    pub max_height: c_int,
    pub center_on_initialize: u8,
    pub chromeless: u8,
    pub transparent: u8,
    pub context_menu_enabled: u8,
    pub dev_tools_enabled: u8,
    pub full_screen: u8,
    pub maximized: u8,
    pub minimized: u8,
    pub resizable: u8,
    pub topmost: u8,
    pub use_os_default_location: u8,
    pub use_os_default_size: u8,
    pub grant_browser_permissions: u8,
    pub media_autoplay_enabled: u8,
    pub file_system_access_enabled: u8,
    pub web_security_enabled: u8,
    pub javascript_clipboard_access_enabled: u8,
    pub media_stream_enabled: u8,
    pub smooth_scrolling_enabled: u8,
    pub ignore_certificate_errors_enabled: u8,
    pub notifications_enabled: u8,
}

fn text(value: *const c_char) -> Option<String> {
    if value.is_null() {
        return None;
    }

    // SAFETY: the managed side always passes a NUL-terminated UTF-8 string.
    Some(
        unsafe { CStr::from_ptr(value) }
            .to_string_lossy()
            .into_owned(),
    )
}

/// Everything the constructor was told, for the getters the managed side may call later.
#[derive(Clone, Default)]
pub struct Settings {
    pub user_agent: String,
    pub transparent: bool,
    pub context_menu: bool,
    pub dev_tools: bool,
    pub grant_browser_permissions: bool,
    pub media_autoplay: bool,
    pub file_system_access: bool,
    pub web_security: bool,
    pub javascript_clipboard: bool,
    pub media_stream: bool,
    pub smooth_scrolling: bool,
    pub ignore_certificate_errors: bool,
    pub notifications: bool,
}

static SETTINGS: std::sync::Mutex<Option<Settings>> = std::sync::Mutex::new(None);

pub fn store_settings(params: &PhotinoInitParams) {
    let settings = Settings {
        user_agent: text(params.user_agent).unwrap_or_default(),
        transparent: params.transparent != 0,
        context_menu: params.context_menu_enabled != 0,
        dev_tools: params.dev_tools_enabled != 0,
        grant_browser_permissions: params.grant_browser_permissions != 0,
        media_autoplay: params.media_autoplay_enabled != 0,
        file_system_access: params.file_system_access_enabled != 0,
        web_security: params.web_security_enabled != 0,
        javascript_clipboard: params.javascript_clipboard_access_enabled != 0,
        media_stream: params.media_stream_enabled != 0,
        smooth_scrolling: params.smooth_scrolling_enabled != 0,
        ignore_certificate_errors: params.ignore_certificate_errors_enabled != 0,
        notifications: params.notifications_enabled != 0,
    };

    if let Ok(mut slot) = SETTINGS.lock() {
        *slot = Some(settings);
    }
}

pub fn settings() -> Option<Settings> {
    SETTINGS.lock().ok()?.clone()
}

pub fn update_settings(change: impl FnOnce(&mut Settings)) {
    if let Ok(mut slot) = SETTINGS.lock() {
        if let Some(settings) = slot.as_mut() {
            change(settings);
        }
    }
}

#[cfg(target_os = "windows")]
#[path = "windows.rs"]
mod windows_backend;

#[cfg(target_os = "macos")]
#[path = "macos.rs"]
mod macos_backend;

#[cfg(target_os = "linux")]
#[path = "linux/hotkeys.rs"]
mod hotkeys;

#[cfg(target_os = "linux")]
mod platform {
    use super::*;
    use gtk::prelude::*;
    use javascriptcore::ValueExt;
    use std::sync::atomic::{AtomicU64, Ordering};
    use webkit2gtk::{SettingsExt, UserContentManagerExt, WebContextExt, WebViewExt};

    /// The id the next window gets. The managed side keeps it as its native instance, so it is
    /// never 0.
    static NEXT_ID: AtomicU64 = AtomicU64::new(1);

    pub struct Window {
        pub window: gtk::Window,
        pub view: webkit2gtk::WebView,
        pub title: String,
        /// The page this window last loaded, so it can be loaded again after the renderer was
        /// dropped while the window was hidden. Empty when the page came from HTML rather than a URL.
        pub url: String,
        /// Whether the renderer was dropped: the next resume has to load `url` again.
        pub page_dropped: bool,
        /// The handler that answers this window's scheme requests; the constructor's handler is the
        /// fallback while none has been set.
        pub resource_handler: Option<ResourceRequestCallback>,
        pub legacy_handler: Option<ResourceCallback>,
        /// The maximized and minimized state the last change reported.
        pub state: (bool, bool),
        /// Whether the web view may open its own context menu.
        pub context_menu: bool,
        /// The size limits the window asks its window manager for.
        pub minimum: (c_int, c_int),
        pub maximum: (c_int, c_int),
        /// The last full-screen state, which a window manager updates asynchronously.
        pub fullscreen: bool,
        /// Whether WebKit may grant the page's permission requests (camera, microphone, …).
        pub grant_permissions: bool,
        /// Whether destroying this window ends the process. The window that pumps the main loop
        /// owns it; a popup or a floating button does not.
        pub owns_loop: bool,
        /// The browser profile this window uses, which is also its `WebContext`.
        pub context_key: String,
    }

    /// One browser profile: a WebKit context, the data manager behind it and the schemes already
    /// registered on it. Windows with the same profile share this entry.
    struct ContextEntry {
        context: webkit2gtk::WebContext,
        /// Kept alive for as long as the context exists.
        _data: Option<webkit2gtk::WebsiteDataManager>,
        registered: std::collections::HashSet<String>,
    }

    fn make_context(key: &str) -> ContextEntry {
        if key.is_empty() {
            return ContextEntry {
                context: webkit2gtk::WebContext::default()
                    .unwrap_or_else(webkit2gtk::WebContext::new),
                _data: None,
                registered: std::collections::HashSet::new(),
            };
        }

        let data = webkit2gtk::WebsiteDataManager::builder()
            .base_data_directory(key)
            .base_cache_directory(format!("{key}/cache"))
            .build();
        let context = webkit2gtk::WebContext::with_website_data_manager(&data);

        ContextEntry {
            context,
            _data: Some(data),
            registered: std::collections::HashSet::new(),
        }
    }

    /// The context for a profile, shared by every window that asks for the same one.
    fn context_for(key: &str) -> webkit2gtk::WebContext {
        CONTEXTS.with(|slot| {
            slot.borrow_mut()
                .entry(key.to_string())
                .or_insert_with(|| make_context(key))
                .context
                .clone()
        })
    }

    /// The callbacks the managed side hands over. They are copied out before each call, so a handler
    /// that replaces one cannot panic on a borrow that is still alive.
    #[derive(Clone, Copy, Default)]
    struct Callbacks {
        closing: Option<ClosingCallback>,
        focus_in: Option<VoidCallback>,
        focus_out: Option<VoidCallback>,
        resized: Option<SizeCallback>,
        moved: Option<SizeCallback>,
        maximized: Option<VoidCallback>,
        restored: Option<VoidCallback>,
        minimized: Option<VoidCallback>,
        web_message: Option<MessageCallback>,
    }

    thread_local! {
        /// The windows this thread owns, keyed by the id the constructor hands the managed side.
        static WINDOWS: RefCell<std::collections::HashMap<u64, Window>> =
            RefCell::new(std::collections::HashMap::new());

        /// The callbacks of every window, by the same id.
        static CALLBACKS: RefCell<std::collections::HashMap<u64, Callbacks>> =
            RefCell::new(std::collections::HashMap::new());

        /// The window the code running on this thread is about: set for the duration of an export,
        /// a GTK signal handler and a browser callback, and cleared afterwards.
        static ACTIVE: Cell<Option<u64>> = const { Cell::new(None) };

        /// The browser profile of every context, keyed by its folder (empty is the default one).
        static CONTEXTS: RefCell<std::collections::HashMap<String, ContextEntry>> =
            RefCell::new(std::collections::HashMap::new());

        /// What notifications are attributed to, and whether they are allowed.
        static NOTIFICATION_APP_ID: RefCell<Option<String>> = const { RefCell::new(None) };
        static NOTIFICATION_ICON: RefCell<Option<String>> = const { RefCell::new(None) };
        static NOTIFICATION_ENABLED: std::cell::Cell<bool> = const { std::cell::Cell::new(true) };

        /// Scheme requests waiting for an answer that arrives later.
        static DEFERRED: RefCell<std::collections::HashMap<u64, webkit2gtk::URISchemeRequest>> =
            RefCell::new(std::collections::HashMap::new());

        /// The status icon and its menu, kept alive while the icon is shown.
        static TRAY: RefCell<Option<Tray>> = const { RefCell::new(None) };


    }

    /// Restores the window the thread was about when the scope was opened.
    pub struct Scope(Option<u64>);

    impl Drop for Scope {
        fn drop(&mut self) {
            ACTIVE.with(|slot| slot.set(self.0));
        }
    }

    /// Marks the window the managed side named as the one the code inside the scope is about.
    pub fn scope(instance: *mut c_void) -> Scope {
        let id = instance as u64;
        let previous = ACTIVE.with(|slot| slot.replace((id != 0).then_some(id)));
        Scope(previous)
    }

    /// The same, for a callback that knows the window's id rather than the pointer.
    fn scope_id(id: u64) -> Scope {
        let previous = ACTIVE.with(|slot| slot.replace(Some(id)));
        Scope(previous)
    }

    /// The window this thread is about.
    fn active() -> Option<u64> {
        ACTIVE.with(|slot| slot.get())
    }

    fn with<R>(work: impl FnOnce(&Window) -> R) -> Option<R> {
        let id = active()?;
        WINDOWS.with(|slot| slot.borrow().get(&id).map(work))
    }

    fn with_mut<R>(work: impl FnOnce(&mut Window) -> R) -> Option<R> {
        let id = active()?;
        WINDOWS.with(|slot| slot.borrow_mut().get_mut(&id).map(work))
    }

    /// The window whose page made a scheme request, found through the web view that asked.
    fn id_of_view(view: &webkit2gtk::WebView) -> Option<u64> {
        use glib::translate::ToGlibPtr;

        let asked = ToGlibPtr::<*mut webkit2gtk::ffi::WebKitWebView>::to_glib_none(view).0;

        WINDOWS.with(|slot| {
            slot.borrow()
                .iter()
                .find(|(_, window)| {
                    ToGlibPtr::<*mut webkit2gtk::ffi::WebKitWebView>::to_glib_none(&window.view).0
                        == asked
                })
                .map(|(id, _)| *id)
        })
    }

    /// Stores the handler that answers the active window's scheme requests.
    pub fn set_resource_handler(handler: Option<ResourceRequestCallback>) {
        with_mut(|window| window.resource_handler = handler);
    }

    fn callbacks() -> Callbacks {
        let Some(id) = active() else {
            return Callbacks::default();
        };

        CALLBACKS.with(|slot| slot.borrow().get(&id).copied().unwrap_or_default())
    }

    fn update(change: impl FnOnce(&mut Callbacks)) {
        let Some(id) = active() else {
            return;
        };

        CALLBACKS.with(|slot| {
            if let Some(callbacks) = slot.borrow_mut().get_mut(&id) {
                change(callbacks);
            }
        });
    }

    /// Applies the JSON the managed side passes as browser-control init parameters to WebKit
    /// settings. Keys may be GObject property names (`enable-media-stream`) or the `set_`-prefixed
    /// underscore form the managed documentation shows (`set_enable_media_stream`).
    fn apply_web_settings(settings: &webkit2gtk::Settings, raw: &str) {
        use glib::prelude::*;

        let Ok(serde_json::Value::Object(entries)) = serde_json::from_str(raw) else {
            return;
        };

        for (name, value) in entries {
            let key = name.trim_start_matches("set_").replace('_', "-");

            let Some(spec) = settings.find_property(&key) else {
                continue;
            };

            let wanted = spec.value_type();
            let gvalue = match value {
                serde_json::Value::Bool(value) if wanted == bool::static_type() => value.to_value(),
                serde_json::Value::Number(value) if wanted == i32::static_type() => {
                    (value.as_i64().unwrap_or_default() as i32).to_value()
                }
                serde_json::Value::Number(value) if wanted == u32::static_type() => {
                    (value.as_u64().unwrap_or_default() as u32).to_value()
                }
                serde_json::Value::Number(value) if wanted == i64::static_type() => {
                    value.as_i64().unwrap_or_default().to_value()
                }
                serde_json::Value::Number(value) if wanted == u64::static_type() => {
                    value.as_u64().unwrap_or_default().to_value()
                }
                serde_json::Value::Number(value) if wanted == f64::static_type() => {
                    value.as_f64().unwrap_or_default().to_value()
                }
                serde_json::Value::Number(value) if wanted == f32::static_type() => {
                    (value.as_f64().unwrap_or_default() as f32).to_value()
                }
                serde_json::Value::String(value) if wanted == String::static_type() => {
                    value.to_value()
                }
                _ => continue,
            };

            settings.set_property_from_value(&key, &gvalue);
        }
    }

    /// Gives the window manager the smallest and largest size the window may take. GDK replaces the
    /// whole hint set on every call, so both limits are always written together.
    fn apply_size_limits(window: &gtk::Window, minimum: (c_int, c_int), maximum: (c_int, c_int)) {
        let (min_width, min_height) = minimum;
        let (max_width, max_height) = maximum;

        // Zero means "no limit" in the ABI, while GDK wants a real maximum. A maximum below the
        // minimum is raised to it, as the Windows backend does.
        let max_width = if max_width > 0 { max_width } else { c_int::MAX };
        let max_height = if max_height > 0 {
            max_height
        } else {
            c_int::MAX
        };
        let max_width = max_width.max(min_width.max(0));
        let max_height = max_height.max(min_height.max(0));

        let hints = gtk::gdk::Geometry::new(
            min_width.max(0),
            min_height.max(0),
            max_width,
            max_height,
            0,
            0,
            0,
            0,
            0.0,
            0.0,
            gtk::gdk::Gravity::NorthWest,
        );

        window.set_geometry_hints(
            None::<&gtk::Widget>,
            Some(&hints),
            gtk::gdk::WindowHints::MIN_SIZE | gtk::gdk::WindowHints::MAX_SIZE,
        );
    }

    /// Initializes GTK and the profile's WebKit context before the window exists.
    pub fn prewarm(params: &PhotinoInitParams) -> bool {
        if gtk::init().is_err() {
            return false;
        }

        let key = text(params.temporary_files_path).unwrap_or_default();
        let _ = context_for(&key);
        true
    }

    pub fn create(params: &PhotinoInitParams) -> u64 {
        if gtk::init().is_err() {
            return 0;
        }

        let id = NEXT_ID.fetch_add(1, Ordering::Relaxed);
        let _scope = scope_id(id);

        if let Ok(mut slot) = GTK_THREAD.lock() {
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
            settings
                .set_allow_universal_access_from_file_urls(params.file_system_access_enabled != 0);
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
            settings.set_javascript_can_access_clipboard(
                params.javascript_clipboard_access_enabled != 0,
            );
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
        let _ = build_pending_tray();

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

    pub fn navigate_to_url(url: &str) {
        with_mut(|window| {
            window.url = url.to_string();
            window.page_dropped = false;
            window.view.load_uri(url);
        });
    }

    pub fn navigate_to_string(content: &str) {
        with_mut(|window| {
            // A page loaded from HTML has no address to load again, so it is never dropped.
            window.url.clear();
            window.page_dropped = false;
            window.view.load_html(content, None);
        });
    }

    /// Drops the renderer while the window is out of sight, or loads the page again on the way back.
    /// A dropped page costs nothing in the background; a resume costs one page load.
    ///
    /// Returns 0 when nothing was done, 1 when the page was dropped or is still there, and 2 when the
    /// resume has to load it again (the caller has to wait for the page to report ready).
    pub fn set_page_suspended(suspended: bool) -> u8 {
        if suspended {
            with_mut(|window| {
                if window.url.is_empty() || window.page_dropped {
                    return 0;
                }

                window.page_dropped = true;
                window.view.terminate_web_process();
                1
            })
            .unwrap_or(0)
        } else {
            with_mut(|window| {
                if !window.page_dropped {
                    return 1;
                }

                window.page_dropped = false;
                window.view.load_uri(&window.url);
                2
            })
            .unwrap_or(0)
        }
    }

    pub fn send_web_message(message: &str) {
        let escaped = serde_escape(message);
        let script = format!("__dispatchMessageCallback(\"{escaped}\")");
        with(|window| {
            webkit2gtk::WebViewExt::evaluate_javascript(
                &window.view,
                &script,
                None,
                None,
                None::<&gtk::gio::Cancellable>,
                |_| {},
            );
        });
    }

    pub fn execute_script(script: &str) -> bool {
        match with(|window| {
            webkit2gtk::WebViewExt::evaluate_javascript(
                &window.view,
                script,
                None,
                None,
                None::<&gtk::gio::Cancellable>,
                |_| {},
            );
        }) {
            Some(()) => true,
            None => false,
        }
    }

    pub fn invoke(action: Action) {
        // Called on the main thread, the work is simply done. From another thread it is queued and
        // waited for, so the caller's delegate stays alive for as long as it is used.
        if glib::MainContext::default().is_owner() {
            action();
            return;
        }

        let (sender, receiver) = std::sync::mpsc::channel();

        glib::MainContext::default().invoke(move || {
            action();
            let _ = sender.send(());
        });

        let _ = receiver.recv();
    }

    pub fn quit() {
        gtk::main_quit();
    }

    pub fn set_title(title: &str) {
        // The GTK call first, then the copy the managed side reads back: no borrow is held across
        // either, and the stored string keeps its own length.
        with(|window| window.window.set_title(title));
        with_mut(|window| window.title = title.to_string());
    }

    pub fn get_title() -> String {
        with(|window| window.title.clone()).unwrap_or_default()
    }

    pub fn set_size(width: c_int, height: c_int) {
        with(|window| window.window.resize(width, height));
    }

    pub fn set_min_size(width: c_int, height: c_int) {
        with_mut(|window| {
            window.minimum = (width, height);
            apply_size_limits(&window.window, window.minimum, window.maximum);
        });
    }

    pub fn set_max_size(width: c_int, height: c_int) {
        with_mut(|window| {
            window.maximum = (width, height);
            apply_size_limits(&window.window, window.minimum, window.maximum);

            // The hints only apply to the next resize the window manager makes, so a window that
            // is already larger is brought back under the limit here.
            let (current_width, current_height) = window.window.size();
            let (min_width, min_height) = window.minimum;
            let target_width = if width > 0 {
                current_width.min(width).max(min_width.max(0))
            } else {
                current_width
            };
            let target_height = if height > 0 {
                current_height.min(height).max(min_height.max(0))
            } else {
                current_height
            };

            if (target_width, target_height) != (current_width, current_height) {
                window.window.resize(target_width, target_height);
            }
        });
    }

    pub fn set_position(x: c_int, y: c_int) {
        with(|window| window.window.move_(x, y));
    }

    pub fn get_size() -> (c_int, c_int) {
        with(|window| window.window.size()).unwrap_or((0, 0))
    }

    pub fn get_position() -> (c_int, c_int) {
        with(|window| window.window.position()).unwrap_or((0, 0))
    }

    pub fn set_resizable(resizable: bool) {
        with(|window| window.window.set_resizable(resizable));
    }

    pub fn get_resizable() -> bool {
        with(|window| window.window.is_resizable()).unwrap_or(false)
    }

    pub fn set_topmost(topmost: bool) {
        with(|window| window.window.set_keep_above(topmost));
    }

    pub fn get_topmost() -> bool {
        with(|window| {
            window
                .window
                .window()
                .map(|gdk| gdk.state().contains(gtk::gdk::WindowState::ABOVE))
                .unwrap_or(false)
        })
        .unwrap_or(false)
    }

    pub fn set_minimized(minimized: bool) {
        with(|window| {
            if minimized {
                window.window.iconify();
            } else {
                window.window.deiconify();
            }
        });
    }

    pub fn get_minimized() -> bool {
        with(|window| {
            window
                .window
                .window()
                .map(|gdk| gdk.state().contains(gtk::gdk::WindowState::ICONIFIED))
                .unwrap_or(false)
        })
        .unwrap_or(false)
    }

    pub fn set_maximized(maximized: bool) {
        with(|window| {
            if maximized {
                window.window.maximize();
            } else {
                window.window.unmaximize();
            }
        });
    }

    pub fn get_maximized() -> bool {
        with(|window| {
            window
                .window
                .window()
                .map(|gdk| gdk.state().contains(gtk::gdk::WindowState::MAXIMIZED))
                .unwrap_or(false)
        })
        .unwrap_or(false)
    }

    pub fn set_full_screen(full: bool) {
        with_mut(|window| {
            window.fullscreen = full;

            if full {
                window.window.fullscreen();
            } else {
                window.window.unfullscreen();
            }
        });
    }

    pub fn get_full_screen() -> bool {
        // The window manager may take a moment to apply the change, so the requested state is what
        // the managed side reads back; a state event updates it when the window manager reports.
        with(|window| window.fullscreen).unwrap_or(false)
    }

    pub fn restore() {
        with(|window| window.window.present());
    }

    pub fn close() {
        let owns_loop = with(|window| window.owns_loop).unwrap_or(true);

        with(|window| window.window.close());

        // Ending the main loop takes the whole process down, so only the window that started it
        // does that; a popup or a floating button just closes.
        if owns_loop {
            quit();
        }
    }

    pub fn focus() {
        with(|window| window.window.present());
    }

    pub fn set_zoom(zoom: c_int) {
        with(|window| webkit2gtk::WebViewExt::set_zoom_level(&window.view, zoom as f64 / 100.0));
    }

    pub fn get_zoom() -> c_int {
        with(|window| (webkit2gtk::WebViewExt::zoom_level(&window.view) * 100.0) as c_int)
            .unwrap_or(100)
    }

    pub fn handle() -> *mut c_void {
        use glib::translate::ToGlibPtr;

        with(|window| {
            let pointer = ToGlibPtr::<*mut gtk::ffi::GtkWindow>::to_glib_none(&window.window);
            pointer.0 as *mut c_void
        })
        .unwrap_or(ptr::null_mut())
    }

    pub fn screen_dpi() -> u32 {
        // `resolution` is already in dots per inch, which is what the ABI reports on every
        // platform; it is negative when the display does not say.
        with(|window| {
            gtk::prelude::GtkWindowExt::screen(&window.window)
                .map(|screen| {
                    let dpi = screen.resolution();
                    if dpi > 0.0 {
                        dpi as u32
                    } else {
                        96
                    }
                })
                .unwrap_or(96)
        })
        .unwrap_or(96)
    }

    pub fn set_icon_file(path: &str) {
        with(|window| {
            let _ = window.window.set_icon_from_file(path);
        });
    }

    pub fn set_transparent(transparent: bool) {
        with(|window| {
            window.window.set_app_paintable(transparent);
            let screen = gtk::prelude::GtkWindowExt::screen(&window.window);
            if transparent {
                if let Some(screen) = screen {
                    if let Some(visual) = screen.rgba_visual() {
                        window.window.set_visual(Some(&visual));
                    }
                }
            }
        });
        // WebKit needs the document background cleared for the transparency to show.
        let script = if transparent {
            "document.documentElement.style.background='transparent';document.body.style.background='transparent';"
        } else {
            ""
        };

        if !script.is_empty() {
            let _ = execute_script(script);
        }
    }

    pub fn create_shortcut(
        _link: &str,
        _target: &str,
        _arguments: &str,
        _working: &str,
        _description: &str,
        _app_id: &str,
        _icon: &str,
        _icon_index: c_int,
    ) -> bool {
        // Linux has no shell links; the desktop entry this library writes is a different file.
        false
    }

    pub fn shortcut_target(_link: &str) -> Option<String> {
        None
    }

    pub fn shortcut_app_id(_link: &str) -> Option<String> {
        None
    }

    /// Adds the notification-area icon through GTK's status icon, which the toolkit still exposes
    /// in C even though its own bindings dropped it. The menu is "id=label" per line, with "-" for
    /// a separator.
    pub fn set_tray_icon(
        tooltip: &str,
        icon_file: &str,
        menu: &str,
        callback: Option<TrayCallback>,
    ) -> bool {
        let Some(callback) = callback else {
            return false;
        };

        if let Ok(mut slot) = TRAY_REQUEST.lock() {
            *slot = Some(TrayRequest {
                tooltip: tooltip.to_string(),
                icon_file: icon_file.to_string(),
                menu: menu.to_string(),
                callback,
            });
        }

        // An icon is a GTK object, so it is built on the thread that owns the toolkit. An app can ask
        // for one while it is still starting, before that thread exists; the request then waits for
        // the window and is built as it is created, so only a request from a thread that can reach
        // the toolkit can answer whether the icon really appeared.
        if on_gtk_thread() {
            return build_pending_tray();
        }

        if gtk_thread_known() {
            let (sender, receiver) = std::sync::mpsc::channel();

            glib::MainContext::default().invoke(move || {
                let _ = sender.send(build_pending_tray());
            });

            // The invoke above returned only once the closure had run, so the answer is already here.
            return receiver.try_recv().unwrap_or(true);
        }

        true
    }

    pub fn remove_tray_icon() {
        if let Ok(mut slot) = TRAY_REQUEST.lock() {
            *slot = None;
        }

        if on_gtk_thread() {
            hide_tray();
        } else if gtk_thread_known() {
            glib::MainContext::default().invoke(hide_tray);
        }
    }

    struct TrayRequest {
        tooltip: String,
        icon_file: String,
        menu: String,
        callback: TrayCallback,
    }

    /// A tray request from any thread, built once the toolkit is up.
    static TRAY_REQUEST: std::sync::Mutex<Option<TrayRequest>> = std::sync::Mutex::new(None);

    /// The thread GTK was initialised on, which is the only one allowed to build widgets.
    static GTK_THREAD: std::sync::Mutex<Option<std::thread::ThreadId>> =
        std::sync::Mutex::new(None);

    fn gtk_thread_known() -> bool {
        GTK_THREAD.lock().ok().and_then(|slot| *slot).is_some()
    }

    fn on_gtk_thread() -> bool {
        GTK_THREAD
            .lock()
            .ok()
            .and_then(|slot| *slot)
            .is_some_and(|id| id == std::thread::current().id())
    }

    /// Builds whatever tray request is waiting; returns whether an icon really exists afterwards.
    /// Called as the window is created, and whenever a later request arrives on the toolkit's thread.
    fn build_pending_tray() -> bool {
        let Some(request) = TRAY_REQUEST.lock().ok().and_then(|mut slot| slot.take()) else {
            return false;
        };

        build_tray(
            &request.tooltip,
            &request.icon_file,
            &request.menu,
            request.callback,
        )
    }

    /// The icon a desktop is showing, whichever protocol got it there.
    struct Tray {
        item: glib::Object,
        /// Kept alive: the indicator exports it over D-Bus, and the status icon pops it up.
        menu: gtk::Menu,
        /// True for a StatusNotifierItem, false for GTK's own status icon.
        indicator: bool,
    }

    /// Withdraws the icon; nothing happens when none is shown.
    fn hide_tray() {
        TRAY.with(|slot| {
            let Some(tray) = slot.borrow_mut().take() else {
                return;
            };

            // SAFETY: the object is the one this module created, and this only hides it. The menu goes
            // with it: once the tray is dropped, nothing refers to the menu any more.
            unsafe {
                if tray.indicator {
                    if let Some(api) = indicator_api() {
                        (api.set_status)(tray.item.as_ptr() as *mut c_void, INDICATOR_PASSIVE);
                    }
                } else {
                    gtk::ffi::gtk_status_icon_set_visible(
                        tray.item.as_ptr() as *mut gtk::ffi::GtkStatusIcon,
                        0,
                    );
                }
            }

            drop(tray.menu);
        });
    }

    /// Shows the icon where the desktop will actually display one.
    ///
    /// The StatusNotifierItem protocol comes first, because it is the only tray that exists under
    /// Wayland: GTK's own status icon is X11-only and its Wayland build has no image widget at all.
    /// The status icon stays as the fallback for a system without libayatana-appindicator.
    fn build_tray(tooltip: &str, icon_file: &str, menu: &str, callback: TrayCallback) -> bool {
        hide_tray();

        let menu_widget = build_menu(menu, callback);

        if let Some(api) = indicator_api() {
            if build_indicator(api, tooltip, icon_file, &menu_widget, callback) {
                return true;
            }
        }

        if !status_icon_supported() {
            return false;
        }

        build_status_icon(tooltip, icon_file, menu_widget, callback)
    }

    /// One entry per line of the menu description, wired to the callback the managed side handed over.
    fn build_menu(menu: &str, callback: TrayCallback) -> gtk::Menu {
        let menu_widget = gtk::Menu::new();

        for entry in parse_menu(menu) {
            if entry.separator {
                menu_widget.append(&gtk::SeparatorMenuItem::new());
                continue;
            }

            let item = gtk::MenuItem::with_label(&entry.label);
            let id = entry.id;

            item.connect_activate(move |_| notify(callback, &id));
            menu_widget.append(&item);
        }

        // A menu item starts hidden; the host exports whatever is visible, so an unshown menu would
        // reach the bar empty.
        menu_widget.show_all();

        menu_widget
    }

    /// A StatusNotifierItem through libayatana-appindicator, which KDE, GNOME's extension and every
    /// Wayland bar host speak. The icon has to be a name in the icon theme, not a path, so an
    /// extracted file is installed into the user's hicolor theme first.
    fn build_indicator(
        api: &IndicatorApi,
        tooltip: &str,
        icon_file: &str,
        menu: &gtk::Menu,
        callback: TrayCallback,
    ) -> bool {
        use glib::object::ObjectExt;
        use glib::translate::FromGlibPtrFull;

        let Some(id) = CString::new(tray_id()).ok() else {
            return false;
        };
        let Some(icon) = CString::new(tray_icon_name(icon_file)).ok() else {
            return false;
        };

        // SAFETY: the library builds the indicator on the toolkit's thread, which is where this runs.
        let raw = unsafe { (api.new)(id.as_ptr(), icon.as_ptr(), INDICATOR_CATEGORY) };

        if raw.is_null() {
            return false;
        }

        let item: glib::Object =
            unsafe { glib::Object::from_glib_full(raw as *mut glib::gobject_ffi::GObject) };

        if let Ok(text) = CString::new(tooltip) {
            // SAFETY: both strings live for the call; the library copies what it keeps.
            unsafe {
                (api.set_icon_full)(raw, icon.as_ptr(), text.as_ptr());

                if let Some(set_title) = api.set_title {
                    set_title(raw, text.as_ptr());
                }
            }
        }

        // SAFETY: the menu and the indicator outlive this call and are both kept in `TRAY`.
        unsafe {
            (api.set_menu)(raw, menu.as_ptr() as *mut c_void);
            (api.set_status)(raw, INDICATOR_ACTIVE);
        }

        // A primary click only arrives as "activate" while a handler is connected; without one the
        // library pops the menu instead, which is what the other hosts do anyway.
        item.connect_local("activate", false, move |_| {
            notify(callback, "default");
            None
        });

        TRAY.with(|slot| {
            *slot.borrow_mut() = Some(Tray {
                item,
                menu: menu.clone(),
                indicator: true,
            })
        });

        true
    }

    /// GTK's own status icon: an XEmbed tray, which only an X11 display can host.
    fn build_status_icon(
        tooltip: &str,
        icon_file: &str,
        menu_widget: gtk::Menu,
        callback: TrayCallback,
    ) -> bool {
        use glib::object::ObjectExt;
        use glib::translate::FromGlibPtrFull;

        // SAFETY: GTK constructs the icon on its own thread and hands over one reference.
        let raw = unsafe {
            if icon_file.is_empty() {
                gtk::ffi::gtk_status_icon_new()
            } else {
                match CString::new(icon_file) {
                    Ok(path) => gtk::ffi::gtk_status_icon_new_from_file(path.as_ptr()),
                    Err(_) => return false,
                }
            }
        };

        if raw.is_null() {
            return false;
        }

        let icon: glib::Object =
            unsafe { glib::Object::from_glib_full(raw as *mut glib::gobject_ffi::GObject) };

        if let Ok(text) = CString::new(tooltip) {
            // SAFETY: the string lives for the call; GTK copies it.
            unsafe { gtk::ffi::gtk_status_icon_set_tooltip_text(raw, text.as_ptr()) };
        }

        icon.connect_local("activate", false, move |_| {
            notify(callback, "default");
            None
        });

        {
            let menu_for_click = menu_widget.clone();

            icon.connect_local("popup-menu", false, move |values| {
                let button = values
                    .get(1)
                    .and_then(|value| value.get::<u32>().ok())
                    .unwrap_or(0);
                let time = values
                    .get(2)
                    .and_then(|value| value.get::<u32>().ok())
                    .unwrap_or(0);

                menu_for_click.show_all();
                menu_for_click.popup_easy(button, time);

                None
            });
        }

        // SAFETY: the same object created above.
        unsafe { gtk::ffi::gtk_status_icon_set_visible(raw, 1) };

        TRAY.with(|slot| {
            *slot.borrow_mut() = Some(Tray {
                item: icon,
                menu: menu_widget,
                indicator: false,
            })
        });

        true
    }

    /// True when the toolkit can host an XEmbed tray, which only an X11 display can.
    ///
    /// `GtkStatusIcon` creates the image widget it draws into only for an X11 display. Under Wayland
    /// there is none, so every image update asks a null widget for its scale factor (a GLib critical)
    /// and nothing is ever shown. The display is read from a window because Photino never opens the
    /// process-wide default one.
    fn status_icon_supported() -> bool {
        WINDOWS.with(|slot| {
            slot.borrow()
                .values()
                .next()
                .map(|window| window.window.display().type_().name().to_string() == "GdkX11Display")
                .unwrap_or(false)
        })
    }

    /// The application id the indicator registers under, which also names its icon.
    fn tray_id() -> String {
        glib::prgname()
            .map(|name| sanitize_id(&name))
            .filter(|name| !name.is_empty())
            .unwrap_or_else(|| "photino-tray".to_string())
    }

    /// The theme icon name the indicator can show for this application.
    ///
    /// libayatana-appindicator resolves a name through the icon theme, not a path, and it has no
    /// fallback that a bar would display, so a file the app extracted is installed into the user's
    /// hicolor theme and that name is returned instead.
    fn tray_icon_name(icon_file: &str) -> String {
        const FALLBACK: &str = "application-x-executable";

        if icon_file.is_empty() {
            return FALLBACK.to_string();
        }

        let source = std::path::Path::new(icon_file);
        if !source.is_file() {
            return FALLBACK.to_string();
        }

        let name = tray_id();
        let theme = glib::user_data_dir().join("icons").join("hicolor");
        let apps = theme.join("256x256").join("apps");
        let target = apps.join(format!("{name}.png"));

        let installed = std::fs::create_dir_all(&apps).is_ok() && install_icon(source, &target);

        if !installed && !target.is_file() {
            return FALLBACK.to_string();
        }

        // A theme directory is only a theme with its index; hosts look the name up through it.
        let index = theme.join("index.theme");
        if !index.is_file() {
            let _ = std::fs::copy("/usr/share/icons/hicolor/index.theme", &index);
        }

        refresh_icon_cache(&theme);

        name
    }

    /// Copies the icon when it changed, so a rebuild that moved the icon is picked up.
    fn install_icon(source: &std::path::Path, target: &std::path::Path) -> bool {
        let same = match (std::fs::read(source), std::fs::read(target)) {
            (Ok(new), Ok(old)) => new == old,
            _ => false,
        };

        if same {
            return true;
        }

        std::fs::copy(source, target).is_ok()
    }

    /// Rebuilds the GTK icon cache; a bar that reads the cache would otherwise keep the old icon.
    fn refresh_icon_cache(theme: &std::path::Path) {
        let _ = std::process::Command::new("gtk-update-icon-cache")
            .args(["-f", "-t"])
            .arg(theme)
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null())
            .status();
    }

    /// A file-name-safe application id, which is also a valid icon name.
    fn sanitize_id(value: &str) -> String {
        value
            .chars()
            .filter(|character| {
                character.is_ascii_alphanumeric() || *character == '-' || *character == '_'
            })
            .flat_map(|character| character.to_lowercase())
            .collect()
    }

    /// `AppIndicatorStatus`: a passive indicator is withdrawn, an active one is shown.
    const INDICATOR_PASSIVE: c_int = 0;
    const INDICATOR_ACTIVE: c_int = 1;

    /// `AppIndicatorCategory`: APPLICATION_STATUS, the category of an application's own icon.
    const INDICATOR_CATEGORY: c_int = 0;

    /// The part of libayatana-appindicator this uses, resolved at run time so a build needs neither
    /// the library nor its headers, and a system without it simply falls back to GTK's status icon.
    struct IndicatorApi {
        new: unsafe extern "C" fn(*const c_char, *const c_char, c_int) -> *mut c_void,
        set_status: unsafe extern "C" fn(*mut c_void, c_int),
        set_menu: unsafe extern "C" fn(*mut c_void, *mut c_void),
        set_icon_full: unsafe extern "C" fn(*mut c_void, *const c_char, *const c_char),
        set_title: Option<unsafe extern "C" fn(*mut c_void, *const c_char)>,
    }

    /// The library, loaded once and kept for the life of the process because its objects outlive the
    /// call that made them.
    fn indicator_api() -> Option<&'static IndicatorApi> {
        static API: std::sync::OnceLock<Option<IndicatorApi>> = std::sync::OnceLock::new();

        API.get_or_init(|| {
            // The Ayatana fork is the maintained one; distributions may still ship the original.
            for library in ["libayatana-appindicator3.so.1", "libappindicator3.so.1"] {
                let Ok(name) = CString::new(library) else {
                    continue;
                };

                // SAFETY: the name is a valid C string and the handle stays loaded for the process.
                let handle = unsafe { libc::dlopen(name.as_ptr(), libc::RTLD_NOW) };

                if handle.is_null() {
                    continue;
                }

                // SAFETY: every symbol is used with the signature the library exports.
                unsafe {
                    let new = symbol(handle, "app_indicator_new");
                    let set_status = symbol(handle, "app_indicator_set_status");
                    let set_menu = symbol(handle, "app_indicator_set_menu");
                    let set_icon_full = symbol(handle, "app_indicator_set_icon_full");

                    if [new, set_status, set_menu, set_icon_full]
                        .iter()
                        .any(|symbol| symbol.is_null())
                    {
                        continue;
                    }

                    let set_title = symbol(handle, "app_indicator_set_title");

                    return Some(IndicatorApi {
                        new: std::mem::transmute::<
                            *mut c_void,
                            unsafe extern "C" fn(
                                *const c_char,
                                *const c_char,
                                c_int,
                            ) -> *mut c_void,
                        >(new),
                        set_status: std::mem::transmute::<
                            *mut c_void,
                            unsafe extern "C" fn(*mut c_void, c_int),
                        >(set_status),
                        set_menu: std::mem::transmute::<
                            *mut c_void,
                            unsafe extern "C" fn(*mut c_void, *mut c_void),
                        >(set_menu),
                        set_icon_full: std::mem::transmute::<
                            *mut c_void,
                            unsafe extern "C" fn(*mut c_void, *const c_char, *const c_char),
                        >(set_icon_full),
                        set_title: if set_title.is_null() {
                            None
                        } else {
                            Some(std::mem::transmute::<
                                *mut c_void,
                                unsafe extern "C" fn(*mut c_void, *const c_char),
                            >(set_title))
                        },
                    });
                }
            }

            None
        })
        .as_ref()
    }

    /// One exported function of an already loaded library.
    unsafe fn symbol(handle: *mut c_void, name: &str) -> *mut c_void {
        match CString::new(name) {
            Ok(symbol) => unsafe { libc::dlsym(handle, symbol.as_ptr()) },
            Err(_) => std::ptr::null_mut(),
        }
    }

    pub fn register_hotkey(id: c_int, combination: &str, callback: HotkeyCallback) -> bool {
        hotkeys::register(id, combination, callback)
    }

    pub fn unregister_hotkey(id: c_int) {
        hotkeys::unregister(id);
    }

    fn notify(callback: TrayCallback, id: &str) {
        if let Ok(text) = CString::new(id) {
            callback(text.as_ptr());
        }
    }

    fn parse_menu(menu: &str) -> Vec<MenuEntry> {
        menu.lines()
            .filter(|line| !line.trim().is_empty())
            .map(|line| {
                let line = line.trim();

                if line == "-" {
                    return MenuEntry {
                        id: String::new(),
                        label: String::new(),
                        separator: true,
                    };
                }

                match line.split_once('=') {
                    Some((id, label)) => MenuEntry {
                        id: id.trim().to_string(),
                        label: label.trim().to_string(),
                        separator: false,
                    },
                    None => MenuEntry {
                        id: line.to_string(),
                        label: line.to_string(),
                        separator: false,
                    },
                }
            })
            .collect()
    }

    struct MenuEntry {
        id: String,
        label: String,
        separator: bool,
    }

    pub fn clear_browser_autofill() {
        // WebKitGTK keeps its form data in the web context; there is no per-view switch, and the managed
        // side only asks on Windows.
    }

    pub fn start_dragging() {
        with(|window| {
            let (x, y, time) = pointer();
            window.window.begin_move_drag(1, x, y, time);
        });
    }

    pub fn start_resizing(hit_test: c_int) {
        let Some(edge) = resize_edge(hit_test) else {
            return;
        };

        with(|window| {
            let (x, y, time) = pointer();
            window.window.begin_resize_drag(edge, 1, x, y, time);
        });
    }

    /// The edge each `PhotinoWindowHitTestCode` asks for, in the order the managed enum declares it.
    fn resize_edge(hit_test: c_int) -> Option<gtk::gdk::WindowEdge> {
        use gtk::gdk::WindowEdge;

        Some(match hit_test {
            0 => WindowEdge::West,
            1 => WindowEdge::East,
            2 => WindowEdge::North,
            3 => WindowEdge::South,
            4 => WindowEdge::NorthWest,
            5 => WindowEdge::NorthEast,
            6 => WindowEdge::SouthWest,
            7 => WindowEdge::SouthEast,
            _ => return None,
        })
    }

    /// The pointer in root coordinates, and the event time the compositor expects. The position only
    /// matters on X11: Wayland turns the request into a grab and ignores the coordinates.
    fn pointer() -> (i32, i32, u32) {
        let (x, y) = gtk::gdk::Display::default()
            .and_then(|display| display.default_seat())
            .and_then(|seat| seat.pointer())
            .map(|device| device.position())
            .map(|(_, x, y)| (x, y))
            .unwrap_or((0, 0));

        // Zero is "now", which is what the compositor takes when there is no event behind the call.
        let time = unsafe { gtk::ffi::gtk_get_current_event_time() };

        (x, y, time)
    }

    pub fn set_context_menu(enabled: bool) {
        with_mut(|window| window.context_menu = enabled);
    }

    pub fn set_closing_callback(callback: Option<ClosingCallback>) {
        update(|callbacks| callbacks.closing = callback);
    }

    pub fn set_focus_in_callback(callback: Option<VoidCallback>) {
        update(|callbacks| callbacks.focus_in = callback);
    }

    pub fn set_focus_out_callback(callback: Option<VoidCallback>) {
        update(|callbacks| callbacks.focus_out = callback);
    }

    pub fn set_moved_callback(callback: Option<SizeCallback>) {
        update(|callbacks| callbacks.moved = callback);
    }

    pub fn set_resized_callback(callback: Option<SizeCallback>) {
        update(|callbacks| callbacks.resized = callback);
    }

    pub fn set_maximized_callback(callback: Option<VoidCallback>) {
        update(|callbacks| callbacks.maximized = callback);
    }

    pub fn set_restored_callback(callback: Option<VoidCallback>) {
        update(|callbacks| callbacks.restored = callback);
    }

    pub fn set_minimized_callback(callback: Option<VoidCallback>) {
        update(|callbacks| callbacks.minimized = callback);
    }

    pub fn set_web_message_callback(callback: Option<MessageCallback>) {
        update(|callbacks| callbacks.web_message = callback);
    }

    pub fn set_dev_tools(enabled: bool) {
        with(|window| {
            if let Some(settings) = webkit2gtk::WebViewExt::settings(&window.view) {
                settings.set_enable_developer_extras(enabled);
            }
        });
    }

    /// One "Name|*.ext;*.ext" entry, as the managed side builds them, becomes a GTK filter.
    fn add_filter(dialog: &gtk::FileChooserDialog, spec: &str) {
        let (name, patterns) = match spec.split_once('|') {
            Some((name, patterns)) => (name, patterns),
            None => (spec, ""),
        };

        let filter = gtk::FileFilter::new();
        filter.set_name(Some(if name.is_empty() { patterns } else { name }));

        for pattern in patterns.split(';').filter(|pattern| !pattern.is_empty()) {
            filter.add_pattern(pattern);
        }

        dialog.add_filter(filter);
    }

    fn chooser(
        title: &str,
        default_path: &str,
        action: gtk::FileChooserAction,
        accept: &str,
        filters: &[*const c_char],
        multi_select: bool,
    ) -> Vec<String> {
        let mut paths = Vec::new();

        with(|window| {
            let dialog = gtk::FileChooserDialog::new(Some(title), Some(&window.window), action);

            dialog.add_buttons(&[
                ("_Cancel", gtk::ResponseType::Cancel),
                (accept, gtk::ResponseType::Accept),
            ]);

            dialog.set_select_multiple(multi_select);
            dialog.set_modal(true);

            if !default_path.is_empty() {
                dialog.set_current_folder(default_path);
            }

            for spec in filters {
                if let Some(spec) = text(*spec) {
                    add_filter(&dialog, &spec);
                }
            }

            if dialog.run() == gtk::ResponseType::Accept {
                for name in dialog.filenames() {
                    paths.push(name.to_string_lossy().into_owned());
                }
            }

            dialog.close();
        });

        paths
    }

    pub fn show_open_file(
        title: &str,
        default_path: &str,
        multi_select: bool,
        filters: &[*const c_char],
    ) -> Vec<String> {
        chooser(
            title,
            default_path,
            gtk::FileChooserAction::Open,
            "_Open",
            filters,
            multi_select,
        )
    }

    pub fn show_open_folder(title: &str, default_path: &str, multi_select: bool) -> Vec<String> {
        chooser(
            title,
            default_path,
            gtk::FileChooserAction::SelectFolder,
            "_Select",
            &[],
            multi_select,
        )
    }

    pub fn show_save_file(
        title: &str,
        default_path: &str,
        filters: &[*const c_char],
    ) -> Option<String> {
        chooser(
            title,
            default_path,
            gtk::FileChooserAction::Save,
            "_Save",
            filters,
            false,
        )
        .into_iter()
        .next()
    }

    /// The values are the ones in the Photino header: Cancel is -1 and the rest count up from zero.
    pub fn show_message(title: &str, text: &str, buttons: c_int, icon: c_int) -> c_int {
        let message_type = match icon {
            1 => gtk::MessageType::Warning,
            2 => gtk::MessageType::Error,
            3 => gtk::MessageType::Question,
            _ => gtk::MessageType::Info,
        };

        let buttons_type = match buttons {
            1 => gtk::ButtonsType::OkCancel,
            2 => gtk::ButtonsType::YesNo,
            3 => gtk::ButtonsType::None,
            4 => gtk::ButtonsType::OkCancel,
            5 => gtk::ButtonsType::None,
            _ => gtk::ButtonsType::Ok,
        };

        let mut answer = -1;

        with(|window| {
            let dialog = gtk::MessageDialog::new(
                Some(&window.window),
                gtk::DialogFlags::MODAL,
                message_type,
                buttons_type,
                text,
            );

            dialog.set_title(title);

            if buttons == 3 {
                dialog.add_button("_Yes", gtk::ResponseType::Yes);
                dialog.add_button("_No", gtk::ResponseType::No);
                dialog.add_button("_Cancel", gtk::ResponseType::Cancel);
            } else if buttons == 5 {
                dialog.add_button("_Abort", gtk::ResponseType::Reject);
                dialog.add_button("_Retry", gtk::ResponseType::Accept);
                dialog.add_button("_Ignore", gtk::ResponseType::Other(1));
            }

            answer = match (buttons, dialog.run()) {
                (5, gtk::ResponseType::Reject) => 3,
                (5, gtk::ResponseType::Accept) => 4,
                (5, gtk::ResponseType::Other(_)) => 5,
                (4, gtk::ResponseType::Accept) => 4,
                (_, gtk::ResponseType::Accept) => 0,
                (_, gtk::ResponseType::Yes) => 1,
                (_, gtk::ResponseType::No) => 2,
                _ => -1,
            };

            dialog.close();
        });

        answer
    }

    pub fn configure_notifications(app_id: &str, icon: &str, enabled: bool) {
        NOTIFICATION_APP_ID.with(|slot| *slot.borrow_mut() = Some(app_id.to_string()));
        NOTIFICATION_ICON.with(|slot| *slot.borrow_mut() = Some(icon.to_string()));
        NOTIFICATION_ENABLED.with(|slot| slot.set(enabled));
    }

    /// The name a notification is attributed to: the configured id, or the window's when there is
    /// no configuration at all.
    fn notification_app_id() -> Option<String> {
        NOTIFICATION_APP_ID
            .with(|slot| slot.borrow().clone())
            .filter(|id| !id.is_empty())
            .or_else(|| with(|window| window.title.clone()))
    }

    pub fn show_notification(title: &str, body: &str) {
        show_notification_ex(title, body, "", "", "", "", None);
    }

    pub fn show_notification_ex(
        title: &str,
        body: &str,
        action: &str,
        button: &str,
        image: &str,
        _attribution: &str,
        callback: Option<NotificationCallback>,
    ) -> bool {
        if !NOTIFICATION_ENABLED.with(|slot| slot.get()) {
            return false;
        }

        let title = title.to_string();
        let body = body.to_string();
        let action = action.to_string();
        let button = button.to_string();
        let image = NOTIFICATION_ICON
            .with(|slot| slot.borrow().clone())
            .filter(|icon| !icon.is_empty())
            .unwrap_or_else(|| image.to_string());
        let app_id = notification_app_id();

        // The call goes over D-Bus, which must not run on the GTK loop.
        std::thread::spawn(move || {
            let mut notification = notify_rust::Notification::new();
            notification.summary(&title).body(&body);

            if let Some(app_id) = app_id.filter(|id| !id.is_empty()) {
                notification.appname(&app_id);
            }

            if !image.is_empty() {
                notification.icon(&image);
            }

            if !button.is_empty() {
                notification.action("default", &button);
            }

            let Ok(handle) = notification.show() else {
                return;
            };

            // The daemon reports the click on this thread, which is why the wait lives here and not
            // on the window's.
            let Some(callback) = callback else {
                return;
            };

            let _ = handle.wait_for_action(|pressed| {
                if pressed != "default" {
                    return;
                }

                if let Ok(action) = CString::new(action.as_str()) {
                    callback(action.as_ptr());
                }
            });
        });

        true
    }

    /// Moves the window to the middle of the monitor it is on.
    pub fn center() {
        with(|window| {
            let Some(screen) = gtk::prelude::GtkWindowExt::screen(&window.window) else {
                return;
            };

            // The monitor the window already sits on, so a second window does not jump to the
            // primary display when it is opened elsewhere.
            let display = screen.display();
            let monitor = window
                .window
                .window()
                .and_then(|gdk| display.monitor_at_window(&gdk))
                .or_else(|| display.primary_monitor());

            let Some(monitor) = monitor else {
                return;
            };

            let area = monitor.workarea();
            let (width, height) = window.window.size();

            window.window.move_(
                area.x() + (area.width() - width) / 2,
                area.y() + (area.height() - height) / 2,
            );
        });
    }

    pub fn monitors(callback: MonitorsCallback) {
        with(|window| {
            if let Some(screen) = gtk::prelude::GtkWindowExt::screen(&window.window) {
                let display = screen.display();
                {
                    let count = display.n_monitors();
                    for index in 0..count {
                        if let Some(monitor) = display.monitor(index) {
                            let geometry = monitor.geometry();
                            let workarea = monitor.workarea();
                            let info = Monitor {
                                monitor: [
                                    geometry.x(),
                                    geometry.y(),
                                    geometry.width(),
                                    geometry.height(),
                                ],
                                work: [
                                    workarea.x(),
                                    workarea.y(),
                                    workarea.width(),
                                    workarea.height(),
                                ],
                                scale: monitor.scale_factor() as f64,
                            };

                            if callback(&info) == 0 {
                                break;
                            }
                        }
                    }
                }
            }
        });
    }

    /// Registers the caller's schemes with WebKit, answering through the window that asked.
    ///
    /// Every window shares one web context, so a scheme is registered once; the handler is looked up
    /// per request from the web view that made it.
    pub fn register_schemes(names: &[*const c_char; 16], handler: Option<ResourceCallback>) {
        use webkit2gtk::URISchemeRequestExt;

        // The constructor's handler belongs to this window, and the shared scheme looks it up again.
        if let Some(handler) = handler {
            with_mut(|window| window.legacy_handler = Some(handler));
        }

        let context_key = with(|window| window.context_key.clone()).unwrap_or_default();

        CONTEXTS.with(|slot| {
            let mut contexts = slot.borrow_mut();
            let entry = contexts
                .entry(context_key.clone())
                .or_insert_with(|| make_context(&context_key));

            for name in names.iter().filter(|name| !name.is_null()) {
                let scheme = text(*name).unwrap_or_default();

                if !entry.registered.insert(scheme.clone()) {
                    continue;
                }

                entry.context.register_uri_scheme(&scheme, move |request| {
                    let (rich, legacy) = match request.web_view().as_ref().and_then(id_of_view) {
                        Some(id) => WINDOWS.with(|slot| {
                            let windows = slot.borrow();
                            let window = windows.get(&id);

                            (
                                window.and_then(|window| window.resource_handler),
                                window.and_then(|window| window.legacy_handler),
                            )
                        }),
                        None => (None, None),
                    };

                    let uri = request.uri().unwrap_or_default();
                    let method = request
                        .http_method()
                        .map(|method| method.to_string())
                        .unwrap_or_else(|| "GET".into());

                    // A body is only there for methods that carry one; reading the whole stream is what
                    // the ABI expects, and it is small for the calls an interface makes.
                    let body: Vec<u8> = match request.http_body() {
                        Some(stream) => {
                            let mut buffer = Vec::new();
                            let mut chunk = [0u8; 8192];

                            loop {
                                let read = stream
                                    .read(&mut chunk, None::<&gtk::gio::Cancellable>)
                                    .unwrap_or(0);

                                if read <= 0 {
                                    break;
                                }

                                buffer.extend_from_slice(&chunk[..read as usize]);
                            }

                            buffer
                        }
                        None => Vec::new(),
                    };

                    // The request headers travel to managed code exactly like the response ones: one
                    // "Name: value" per line. WebKit only exposes them since 2.36.
                    let mut header_text = String::new();

                    if let Some(headers) = request.http_headers() {
                        headers.foreach(|name, value| {
                            header_text.push_str(name);
                            header_text.push_str(": ");
                            header_text.push_str(value);
                            header_text.push_str("\r\n");
                        });
                    }

                    let uri_c = CString::new(uri.as_bytes()).unwrap_or_default();
                    let method_c = CString::new(method.as_bytes()).unwrap_or_default();
                    let headers_c = CString::new(header_text).unwrap_or_default();

                    let Some(rich) = rich else {
                        // The managed side reads its arguments during the call only.
                        let answer = legacy.map(|legacy| legacy(uri_c.as_ptr(), headers_c.as_ptr()));
                        finish_scheme(&request, answer.unwrap_or(ptr::null_mut()));
                        return;
                    };

                    let id = next_resource_id();

                    // The managed side reads its arguments during the call only.
                    let answer = rich(
                        id,
                        uri_c.as_ptr(),
                        method_c.as_ptr(),
                        headers_c.as_ptr(),
                        body.as_ptr(),
                        body.len(),
                    );

                    if answer.is_null() {
                        // The managed side answers later; the request waits for it.
                        DEFERRED.with(|slot| {
                            slot.borrow_mut().insert(id, request.clone());
                        });

                        return;
                    }

                    finish_scheme(&request, answer);
                });
            }
        });
    }

    /// Answers one request, streaming a file when the answer names one.
    fn finish_scheme(request: &webkit2gtk::URISchemeRequest, answer: *mut WebResourceResponse) {
        use webkit2gtk::{URISchemeRequestExt, URISchemeResponse, URISchemeResponseExt};

        // SAFETY: the managed side allocated the record for one read, and this frees it with the
        // allocator it used.
        let Some(answer) = (unsafe { take_answer(answer, managed_string, free_managed) }) else {
            return;
        };

        let response = match answer.file {
            Some(path) => {
                let file = gtk::gio::File::for_path(&path);

                let Ok(stream) = file.read(None::<&gtk::gio::Cancellable>) else {
                    return;
                };

                let length = file
                    .query_info(
                        "standard::size",
                        gtk::gio::FileQueryInfoFlags::NONE,
                        None::<&gtk::gio::Cancellable>,
                    )
                    .map(|info| info.size())
                    .unwrap_or(-1);

                URISchemeResponse::new(&stream, length)
            }
            None => {
                let stream =
                    gtk::gio::MemoryInputStream::from_bytes(&glib::Bytes::from(&answer.body));

                URISchemeResponse::new(&stream, answer.body.len() as i64)
            }
        };

        if !answer.content_type.is_empty() {
            response.set_content_type(&answer.content_type);
        }

        if answer.status > 0 {
            response.set_status(answer.status as u32, None);
        }

        request.finish_with_response(&response);
    }

    /// The answer to a request that was left open; the GTK thread finishes it.
    pub fn reply_resource(id: u64, answer: *mut WebResourceResponse) {
        // A pointer is not `Send`, and the request must be finished where it was made.
        let answer = answer as usize;

        glib::MainContext::default().invoke(move || {
            let request = DEFERRED.with(|slot| slot.borrow_mut().remove(&id));

            match request {
                Some(request) => finish_scheme(&request, answer as *mut WebResourceResponse),
                // SAFETY: nothing will read the answer, so it is only freed.
                None => unsafe { free_answer(answer as *mut WebResourceResponse, free_managed) },
            }
        });
    }

    /// A string the managed side allocated: UTF-8 here, and it stays alive for the call.
    fn managed_string(value: *const c_char) -> String {
        if value.is_null() {
            return String::new();
        }

        // SAFETY: the managed side NUL-terminates the string.
        unsafe { CStr::from_ptr(value) }
            .to_string_lossy()
            .into_owned()
    }

    /// Frees what managed code allocated: `AllocCoTaskMem` is `malloc` here.
    unsafe fn free_managed(pointer: *mut c_void) {
        libc::free(pointer);
    }

    fn serde_escape(value: &str) -> String {
        let mut out = String::with_capacity(value.len());

        for ch in value.chars() {
            match ch {
                '"' => out.push_str("\\\""),
                '\\' => out.push_str("\\\\"),
                '\n' => out.push_str("\\n"),
                '\r' => out.push_str("\\r"),
                '\t' => out.push_str("\\t"),
                ch if (ch as u32) < 0x20 => out.push_str(&format!("\\u{:04x}", ch as u32)),
                ch => out.push(ch),
            }
        }

        out
    }
}

mod exports;
