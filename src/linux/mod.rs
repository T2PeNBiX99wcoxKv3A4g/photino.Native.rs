// Linux backend: a GTK window and a WebKitGTK page behind the same ABI as the other platforms.
//
// This file is the part every other file in the folder shares: the window map, the browser
// context each window's page runs in, the scope that says which window the running code is
// about, the callbacks built on top of them, and the re-exports the export layer and the
// submodules use.

use super::*;
use crate::window_state::RequestedState;
use gtk::prelude::*;
use std::cell::{Cell, RefCell};
use std::sync::atomic::AtomicU64;
use tray::Tray;
use webkit2gtk::{SettingsExt, WebContextExt};

/// The id the next window gets. The managed side keeps it as its native instance, so it is
/// never 0.
static NEXT_ID: AtomicU64 = AtomicU64::new(1);

/// The code the main loop was asked to quit with.
static QUIT_CODE: std::sync::atomic::AtomicI32 = std::sync::atomic::AtomicI32::new(0);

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
    /// The maximized and minimized state the last change reported, in the terms the getters use:
    /// what the window asked for, corrected by a real transition since it settled on screen.
    pub state: (bool, bool),
    /// Whether the window asked to be maximized, and the last state the compositor reported.
    pub maximize: RequestedState,
    /// The same, for being minimized. Wayland has no minimize request, so this is also what says
    /// whether the window was hidden to stand in for one.
    pub minimize: RequestedState,
    /// Whether this window is currently hidden because the platform could not minimize it.
    pub minimized_by_hide: bool,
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
    /// Whether the page may draw its own frame, and the regions its title bar uses.
    pub chromeless: bool,
    pub drag_regions: Vec<LayoutRegion>,
    pub no_drag_regions: Vec<LayoutRegion>,
    pub resize_border: c_int,
    /// Whether the window was created but never shown.
    pub shown: bool,
    /// Whether the initial page load already reported `initial_content_loaded`.
    pub initial_loaded: bool,
    /// The state the last transition reported, so it is only announced once.
    pub reported_state: u8,
}

/// Asks the application what to do about a permission request.
pub(crate) fn report_permission(kind: u8, origin: &str) -> u8 {
    let callbacks = callbacks();
    let Some(callback) = callbacks.permission_requested else {
        return PERMISSION_DEFAULT;
    };

    let Ok(origin) = std::ffi::CString::new(origin) else {
        return PERMISSION_DEFAULT;
    };

    callback(kind, origin.as_ptr(), callbacks.state as *mut c_void)
}

/// Reports a browser process that failed.
pub(crate) fn report_process_failed(kind: u8) {
    let callbacks = callbacks();
    if let Some(callback) = callbacks.process_failed {
        callback(kind, callbacks.state as *mut c_void);
    }
}

/// The state a window is really in, read from what the window manager reported.
pub(crate) fn current_state(window: &Window) -> u8 {
    if window.fullscreen {
        STATE_FULL_SCREEN
    } else if window.state.1 {
        STATE_MINIMIZED
    } else if window.state.0 {
        STATE_MAXIMIZED
    } else {
        STATE_NORMAL
    }
}

/// Announces a real state transition once, and the older callbacks derived from it.
pub(crate) fn report_state() {
    let previous = with_mut(|window| {
        let previous = window.reported_state;
        window.reported_state = current_state(window);
        (previous, window.reported_state)
    });

    let Some((previous, current)) = previous else {
        return;
    };

    if previous == current {
        return;
    }

    let stored = callbacks();
    let state = stored.state as *mut c_void;

    if let Some(callback) = stored.state_changed {
        callback(previous, current, state);
    }

    let was_full_screen = previous == STATE_FULL_SCREEN;
    let is_full_screen = current == STATE_FULL_SCREEN;

    if was_full_screen != is_full_screen {
        if let Some(callback) = stored.full_screen_changed {
            callback(u8::from(is_full_screen), state);
        }
    }

    match current {
        STATE_MAXIMIZED => {
            if let Some(callback) = stored.maximized {
                callback(state);
            }
        }
        STATE_MINIMIZED => {
            if let Some(callback) = stored.minimized {
                callback(state);
            }
        }
        STATE_NORMAL => {
            if let Some(callback) = stored.restored {
                callback(state);
            }
        }
        _ => {}
    }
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
    state: usize,
    closing: Option<ClosingCallback>,
    focus_in: Option<StateCallback>,
    focus_out: Option<StateCallback>,
    resized: Option<SizeCallbackState>,
    moved: Option<SizeCallbackState>,
    maximized: Option<StateCallback>,
    restored: Option<StateCallback>,
    minimized: Option<StateCallback>,
    closed: Option<StateCallback>,
    state_changed: Option<StateChangedCallback>,
    full_screen_changed: Option<FlagsCallback>,
    web_message: Option<MessageCallbackState>,
    navigation_starting: Option<TextDecisionCallback>,
    new_window_requested: Option<TextDecisionCallback>,
    content_loading: Option<TextCallbackState>,
    content_loaded: Option<TextCallbackState>,
    initial_content_loaded: Option<TextCallbackState>,
    permission_requested: Option<PermissionCallback>,
    process_failed: Option<ProcessFailedCallback>,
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

pub fn set_focus_in_callback(callback: Option<StateCallback>) {
    update(|callbacks| callbacks.focus_in = callback);
}

pub fn set_focus_out_callback(callback: Option<StateCallback>) {
    update(|callbacks| callbacks.focus_out = callback);
}

pub fn set_moved_callback(callback: Option<SizeCallbackState>) {
    update(|callbacks| callbacks.moved = callback);
}

pub fn set_resized_callback(callback: Option<SizeCallbackState>) {
    update(|callbacks| callbacks.resized = callback);
}

pub fn set_maximized_callback(callback: Option<StateCallback>) {
    update(|callbacks| callbacks.maximized = callback);
}

pub fn set_restored_callback(callback: Option<StateCallback>) {
    update(|callbacks| callbacks.restored = callback);
}

pub fn set_minimized_callback(callback: Option<StateCallback>) {
    update(|callbacks| callbacks.minimized = callback);
}

pub fn set_closed_callback(callback: Option<StateCallback>) {
    update(|callbacks| callbacks.closed = callback);
}

pub fn set_state_changed_callback(callback: Option<StateChangedCallback>) {
    update(|callbacks| callbacks.state_changed = callback);
}

pub fn set_full_screen_changed_callback(callback: Option<FlagsCallback>) {
    update(|callbacks| callbacks.full_screen_changed = callback);
}

pub fn set_web_message_callback(callback: Option<MessageCallbackState>) {
    update(|callbacks| callbacks.web_message = callback);
}

pub fn set_navigation_starting_callback(callback: Option<TextDecisionCallback>) {
    update(|callbacks| callbacks.navigation_starting = callback);
}

pub fn set_new_window_requested_callback(callback: Option<TextDecisionCallback>) {
    update(|callbacks| callbacks.new_window_requested = callback);
}

pub fn set_content_loading_callback(callback: Option<TextCallbackState>) {
    update(|callbacks| callbacks.content_loading = callback);
}

pub fn set_content_loaded_callback(callback: Option<TextCallbackState>) {
    update(|callbacks| callbacks.content_loaded = callback);
}

pub fn set_initial_content_loaded_callback(callback: Option<TextCallbackState>) {
    update(|callbacks| callbacks.initial_content_loaded = callback);
}

pub fn set_permission_requested_callback(callback: Option<PermissionCallback>) {
    update(|callbacks| callbacks.permission_requested = callback);
}

pub fn set_process_failed_callback(callback: Option<ProcessFailedCallback>) {
    update(|callbacks| callbacks.process_failed = callback);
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

pub use create::{claim_loop, create, destroy, quit_loop, run, run_loop};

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
    clear_browser_autofill, execute_script, execute_script_async, invoke, navigate_to_string,
    navigate_to_url, open_dev_tools, prewarm, send_web_message, set_browser_accelerator_keys,
    set_context_menu, set_dev_tools, set_grant_browser_permissions, set_page_suspended,
};
pub use window::{
    activate, can_maximize, can_minimize, center, close, focus, get_full_screen, get_maximized,
    get_minimized, get_position, get_resizable, get_size, get_title, get_topmost, get_visible,
    get_window_state, get_zoom, handle, hide, maximize, minimize, monitors, open_external, restore,
    screen_dpi, set_full_screen, set_icon_file, set_max_size, set_maximized, set_min_size,
    set_minimized, set_position, set_resizable, set_size, set_title, set_topmost, set_window_state,
    set_transparent, set_zoom, show, start_dragging, start_resizing,
};

/// A pointer moved to the loop thread: the value is only dereferenced by the callback that owns it.
struct SendPtr(usize);

// SAFETY: the pointer is an opaque value the managed side owns; the closure that carries it only
// hands it back to the callback it was queued with.
unsafe impl Send for SendPtr {}

/// GTK already knows which thread owns the loop.
pub fn on_ui_thread() -> bool {
    glib::MainContext::default().is_owner()
}

/// Queues the dispatcher's drain on the GTK loop.
pub fn post_wakeup() {
    glib::MainContext::default().invoke(|| crate::dispatch::drain());
}

/// Runs work on the loop thread and waits for it.
pub fn invoke_state(callback: StateCallback, state: *mut c_void) {
    if on_ui_thread() {
        callback(state);
        return;
    }

    let pointer = SendPtr(state as usize);
    let (sender, receiver) = std::sync::mpsc::channel();

    glib::MainContext::default().invoke(move || {
        callback(pointer.0 as *mut c_void);
        let _ = sender.send(());
    });

    let _ = receiver.recv();
}

pub fn set_zoom_enabled(_enabled: bool) {}

pub fn set_status_bar(_enabled: bool) {}

pub fn set_general_autofill(_enabled: bool) {}

pub fn set_password_autosave(_enabled: bool) {}

pub fn set_reputation_checking(_required: bool) {}

/// WebView2 is a Windows runtime; there is nothing to check here.
pub fn webview2_available() -> bool {
    false
}

pub fn ensure_webview2_runtime() -> bool {
    true
}

pub fn set_webview2_runtime_install_allowed(_allowed: bool) {}

pub fn set_webview2_runtime_path(_path: &str) {}

/// What this build and the runtime under it are, for the diagnostics record.
pub fn runtime_details() -> RuntimeDetails {
    let os_version = std::fs::read_to_string("/etc/os-release")
        .ok()
        .and_then(|contents| {
            contents
                .lines()
                .find(|line| line.starts_with("PRETTY_NAME="))
                .map(|line| line["PRETTY_NAME=".len()..].trim_matches('"').to_string())
        })
        .unwrap_or_default();

    // SAFETY: the version accessors only read constants compiled into the library.
    let webkit = unsafe {
        format!(
            "{}.{}.{}",
            webkit2gtk::ffi::webkit_get_major_version(),
            webkit2gtk::ffi::webkit_get_minor_version(),
            webkit2gtk::ffi::webkit_get_micro_version()
        )
    };

    let session = std::env::var("XDG_SESSION_TYPE").unwrap_or_default();
    let desktop = std::env::var("XDG_CURRENT_DESKTOP").unwrap_or_default();

    RuntimeDetails {
        platform: PLATFORM_LINUX,
        os_name: "Linux".to_string(),
        os_version,
        os_arch: std::env::consts::ARCH.to_string(),
        webview_engine: "WebKitGTK".to_string(),
        webview_version: webkit,
        detail: format!("session_type={session}\ndesktop={desktop}\n"),
    }
}

/// Shows a notification the application owns, reporting its events through the dispatcher.
pub fn show_app_notification(
    id: c_int,
    title: &str,
    body: &str,
    icon: &str,
    button: &str,
    input_placeholder: &str,
    input_button: &str,
) -> Result<(), c_int> {
    notifications::show_app(id, title, body, icon, button, input_placeholder, input_button)
}

fn in_layout_range(
    position: c_int,
    available: c_int,
    length: c_int,
    start_margin: c_int,
    end_margin: c_int,
    alignment: u8,
) -> bool {
    let room = (available - start_margin - end_margin).max(0);

    let (start, resolved) = match alignment {
        1 => (start_margin + (room - length) / 2, length),
        2 => (available - end_margin - length, length),
        3 => (start_margin, room),
        _ => (start_margin, length),
    };

    let resolved = resolved.max(0);

    position >= start && position < start + resolved
}

fn in_layout_region(region: &LayoutRegion, x: c_int, y: c_int, width: c_int, height: c_int) -> bool {
    in_layout_range(
        x,
        width,
        region.width,
        region.margin_left,
        region.margin_right,
        region.horizontal_alignment,
    ) && in_layout_range(
        y,
        height,
        region.height,
        region.margin_top,
        region.margin_bottom,
        region.vertical_alignment,
    )
}

fn in_any_region(regions: &[LayoutRegion], x: c_int, y: c_int, width: c_int, height: c_int) -> bool {
    regions
        .iter()
        .any(|region| in_layout_region(region, x, y, width, height))
}

/// Replaces the drag and no-drag regions of a chromeless window.
pub fn set_chromeless_drag_regions(
    drag_regions: *const LayoutRegion,
    drag_count: c_int,
    no_drag_regions: *const LayoutRegion,
    no_drag_count: c_int,
) {
    if drag_count < 0 || no_drag_count < 0 {
        return;
    }

    if (drag_count > 0 && drag_regions.is_null()) || (no_drag_count > 0 && no_drag_regions.is_null()) {
        return;
    }

    let drag = if drag_count > 0 {
        // SAFETY: the caller passes `drag_count` records for the length of this call.
        unsafe { std::slice::from_raw_parts(drag_regions, drag_count as usize).to_vec() }
    } else {
        Vec::new()
    };

    let no_drag = if no_drag_count > 0 {
        // SAFETY: same as above.
        unsafe { std::slice::from_raw_parts(no_drag_regions, no_drag_count as usize).to_vec() }
    } else {
        Vec::new()
    };

    with_mut(|window| {
        window.drag_regions = drag;
        window.no_drag_regions = no_drag;
    });

    window::update_input_shape();
}

/// Replaces the drag regions with one band across the top, which is the usual title bar.
pub fn set_chromeless_drag_region(height: c_int, left: c_int, top: c_int, right: c_int) {
    let region = LayoutRegion {
        width: 0,
        height: height.max(0),
        margin_left: left.max(0),
        margin_top: top.max(0),
        margin_right: right.max(0),
        margin_bottom: 0,
        horizontal_alignment: 3,
        vertical_alignment: 0,
        _padding: [0; 2],
    };

    with_mut(|window| {
        window.drag_regions = vec![region];
        window.no_drag_regions.clear();
    });

    window::update_input_shape();
}

pub fn set_chromeless_resize_border(thickness: c_int) {
    with_mut(|window| window.resize_border = thickness.max(0));
    window::update_input_shape();
}

/// Whether the pointer is over a drag region of the active window. The coordinates are the web
/// view's own.
pub(crate) fn hit_test_drag(x: c_int, y: c_int) -> bool {
    let Some((chromeless, regions, no_drag, border, width, height)) = with(|window| {
        (
            window.chromeless,
            window.drag_regions.clone(),
            window.no_drag_regions.clone(),
            window.resize_border,
            window.view.allocated_width(),
            window.view.allocated_height(),
        )
    }) else {
        return false;
    };

    if !chromeless || regions.is_empty() {
        return false;
    }

    if border > 0 && (x < border || x >= width - border || y < border || y >= height - border) {
        return false;
    }

    if in_any_region(&no_drag, x, y, width, height) {
        return false;
    }

    in_any_region(&regions, x, y, width, height)
}

/// The resize edge for a point in the web view, or None when it is not on one.
pub(crate) fn hit_test_resize(x: c_int, y: c_int) -> Option<gtk::gdk::WindowEdge> {
    use gtk::gdk::WindowEdge;

    let Some((chromeless, border, width, height)) = with(|window| {
        (
            window.chromeless,
            window.resize_border,
            window.view.allocated_width(),
            window.view.allocated_height(),
        )
    }) else {
        return None;
    };

    if !chromeless || border <= 0 {
        return None;
    }

    let left = x < border;
    let right = x >= width - border;
    let top = y < border;
    let bottom = y >= height - border;

    Some(match (top, bottom, left, right) {
        (true, _, true, _) => WindowEdge::NorthWest,
        (true, _, _, true) => WindowEdge::NorthEast,
        (_, true, true, _) => WindowEdge::SouthWest,
        (_, true, _, true) => WindowEdge::SouthEast,
        (true, _, _, _) => WindowEdge::North,
        (_, true, _, _) => WindowEdge::South,
        (_, _, true, _) => WindowEdge::West,
        (_, _, _, true) => WindowEdge::East,
        _ => return None,
    })
}

/// The cursor name a resize edge shows.
pub(crate) fn resize_cursor(edge: Option<gtk::gdk::WindowEdge>) -> Option<&'static str> {
    use gtk::gdk::WindowEdge;

    Some(match edge? {
        WindowEdge::North => "n-resize",
        WindowEdge::South => "s-resize",
        WindowEdge::West => "w-resize",
        WindowEdge::East => "e-resize",
        WindowEdge::NorthWest => "nw-resize",
        WindowEdge::NorthEast => "ne-resize",
        WindowEdge::SouthWest => "sw-resize",
        WindowEdge::SouthEast => "se-resize",
        _ => return None,
    })
}

pub(crate) fn can_start_drag() -> bool {
    with(|window| {
        window.chromeless
            && !window.drag_regions.is_empty()
            && window.window.is_visible()
            && !window.fullscreen
            && !window.state.1
    })
    .unwrap_or(false)
}

pub(crate) fn can_start_resize() -> bool {
    with(|window| {
        window.chromeless
            && window.resize_border > 0
            && window.window.is_visible()
            && !window.fullscreen
            && !window.state.0
            && !window.state.1
    })
    .unwrap_or(false)
}
