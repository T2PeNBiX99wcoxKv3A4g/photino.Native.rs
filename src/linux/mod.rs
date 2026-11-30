// Linux backend: a GTK window and a WebKitGTK page behind the same ABI as the other platforms.
//
// This file is the part every other file in the folder shares: the window map, the browser
// context each window's page runs in, the scope that says which window the running code is
// about, the callbacks built on top of them, and the re-exports the export layer and the
// submodules use.

use super::*;
use gtk::prelude::*;
use std::cell::{Cell, RefCell};
use std::sync::atomic::AtomicU64;
use tray::Tray;
use webkit2gtk::{SettingsExt, WebContextExt};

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
            context: webkit2gtk::WebContext::default().unwrap_or_else(webkit2gtk::WebContext::new),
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
            serde_json::Value::String(value) if wanted == String::static_type() => value.to_value(),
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

pub fn register_hotkey(id: c_int, combination: &str, callback: HotkeyCallback) -> bool {
    hotkeys::register(id, combination, callback)
}

pub fn unregister_hotkey(id: c_int) {
    hotkeys::unregister(id);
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

// The rest of the backend, one concern per file. Everything they expose is re-exported here, so the
// export layer keeps naming this module only, and the files find each other through these names.
mod create;
mod dialogs;
mod hotkeys;
mod notifications;
mod resources;
mod shortcuts;
mod tray;
mod webview;
mod window;

pub use create::{create, destroy, quit, run};

/// Releasing the browser is what gives a hidden WebView2 window its memory back on Windows; WebKitGTK
/// keeps one web process per context, so there is nothing to tear down here yet.
pub fn release_browser() -> bool {
    false
}

pub fn attach_browser() -> bool {
    false
}
pub use dialogs::{show_message, show_open_file, show_open_folder, show_save_file};
pub use notifications::{configure_notifications, show_notification, show_notification_ex};
pub use resources::{register_schemes, reply_resource, set_resource_handler};
pub use shortcuts::{create_shortcut, shortcut_app_id, shortcut_target};
pub use tray::{remove_tray_icon, set_tray_icon};
pub use webview::{
    clear_browser_autofill, execute_script, invoke, navigate_to_string, navigate_to_url, prewarm,
    send_web_message, set_browser_accelerator_keys, set_context_menu, set_dev_tools,
    set_grant_browser_permissions, set_page_suspended,
};
pub use window::{
    center, close, focus, get_full_screen, get_maximized, get_minimized, get_position,
    get_resizable, get_size, get_title, get_topmost, get_zoom, handle, monitors, restore,
    screen_dpi, set_full_screen, set_icon_file, set_max_size, set_maximized, set_min_size,
    set_minimized, set_position, set_resizable, set_size, set_title, set_topmost, set_transparent,
    set_zoom, start_dragging, start_resizing,
};
