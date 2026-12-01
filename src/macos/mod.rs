// macOS backend: an NSWindow and a WKWebView behind the same ABI as the other platforms.

use std::cell::{Cell, RefCell};
use std::ffi::c_int;
use std::sync::atomic::AtomicU64;
use std::sync::Mutex;

use block2::{DynBlock, RcBlock};
use objc2::rc::Retained;
use objc2::runtime::{Bool, ProtocolObject};
use objc2::{define_class, msg_send, AllocAnyThread, MainThreadMarker, MainThreadOnly};
use objc2_app_kit::{
    NSAlert, NSAlertFirstButtonReturn, NSAlertSecondButtonReturn, NSAlertStyle, NSApplication,
    NSEvent, NSFloatingWindowLevel, NSImage, NSModalResponse, NSModalResponseOK,
    NSNormalWindowLevel, NSOpenPanel, NSSavePanel, NSScreen, NSView, NSWindow, NSWindowStyleMask,
};
use objc2_foundation::{
    ns_string, NSArray, NSBundle, NSCopying, NSData, NSDictionary, NSHTTPURLResponse, NSObject,
    NSObjectProtocol, NSPoint, NSSize, NSString, NSUInteger, NSURLRequest, NSURL, NSUUID,
};
use objc2_user_notifications::{
    UNAuthorizationOptions, UNMutableNotificationContent, UNNotification, UNNotificationAction,
    UNNotificationActionOptions, UNNotificationCategory, UNNotificationCategoryOptions,
    UNNotificationPresentationOptions, UNNotificationRequest, UNNotificationResponse,
    UNTextInputNotificationAction, UNTextInputNotificationResponse, UNUserNotificationCenter,
    UNUserNotificationCenterDelegate,
};
use objc2_web_kit::{
    WKScriptMessage, WKScriptMessageHandler, WKURLSchemeHandler, WKURLSchemeTask,
    WKUserContentController, WKWebView, WKWebsiteDataStore,
};

use crate::*;

/// A stable identifier for a browser profile path. WebKit stores one website data store per
/// UUID, so hashing the path keeps cookies and storage attached to the same profile across
/// launches.
pub(super) fn profile_identifier(profile: &str) -> Retained<NSUUID> {
    let mut first: u64 = 0xcbf2_9ce4_8422_2325;
    let mut second: u64 = 0x9e37_79b9_7f4a_7c15;

    for byte in profile.as_bytes() {
        first ^= u64::from(*byte);
        first = first.wrapping_mul(0x100_0000_01b3);
        second ^= u64::from(*byte).wrapping_add(first);
        second = second.wrapping_mul(0x100_0000_01b3);
    }

    let mut bytes = [0u8; 16];
    bytes[..8].copy_from_slice(&first.to_be_bytes());
    bytes[8..].copy_from_slice(&second.to_be_bytes());
    bytes[6] = (bytes[6] & 0x0f) | 0x40;
    bytes[8] = (bytes[8] & 0x3f) | 0x80;

    NSUUID::from_bytes(bytes)
}

/// The height of the main screen, so the top-left coordinates the managed side uses can be turned
/// into the bottom-left ones Cocoa works in.
fn screen_height(mtm: MainThreadMarker) -> f64 {
    NSScreen::mainScreen(mtm)
        .map(|screen| screen.frame().size.height)
        .unwrap_or(0.0)
}

fn window_position(window: &NSWindow) -> (c_int, c_int) {
    let frame = window.frame();

    let Some(mtm) = MainThreadMarker::new() else {
        return (0, 0);
    };
    let top = screen_height(mtm) - frame.origin.y - frame.size.height;
    (frame.origin.x as c_int, top as c_int)
}

fn style_mask(resizable: bool, title_bar: bool) -> NSWindowStyleMask {
    let mut mask = NSWindowStyleMask::Closable | NSWindowStyleMask::Miniaturizable;

    if title_bar {
        mask |= NSWindowStyleMask::Titled;
    }

    if resizable {
        mask |= NSWindowStyleMask::Resizable;
    }

    mask
}

mod callbacks;
mod create;

mod dialogs;

mod hotkeys;

mod notifications;

mod resources;

mod shortcuts;

mod tray;

mod webview;

mod window;

pub use callbacks::*;
pub use create::*;

/// Releasing the browser is what gives a hidden WebView2 window its memory back on Windows; WKWebView
/// has no equivalent switch here yet, so the calls report that nothing was released.
pub fn release_browser() -> bool {
    false
}

pub fn attach_browser() -> bool {
    false
}
pub use dialogs::*;
pub use notifications::*;
pub use resources::*;
pub use shortcuts::*;
pub use webview::*;
pub use window::*;

#[derive(Clone, Copy)]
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

static CALLBACKS: Mutex<Option<std::collections::HashMap<u64, Callbacks>>> = Mutex::new(None);
static MAIN_THREAD: Mutex<Option<std::thread::ThreadId>> = Mutex::new(None);

/// One window and what the calls about it remember.
pub struct Window {
    pub window: Retained<NSWindow>,
    pub view: Retained<WKWebView>,
    pub title: String,
    pub zoom: c_int,
    pub minimum: (c_int, c_int),
    pub maximum: (c_int, c_int),
    /// The zoomed (maximized) state the delegate last reported.
    pub zoomed: bool,
    /// Whether the page may open its own context menu.
    pub context_menu: bool,
    /// Whether the page's permission requests (camera, microphone, …) are granted without asking.
    pub grant_permissions: bool,
    /// The handler that answers this window's scheme requests; the constructor's handler is the
    /// fallback while none has been set.
    pub resource_handler: Option<ResourceRequestCallback>,
    pub legacy_handler: Option<ResourceCallback>,
    /// Whether closing this window ends the process.
    pub owns_loop: bool,
    /// Whether the window was created but never shown.
    pub shown: bool,
    /// Whether the initial page load already reported `initial_content_loaded`.
    pub initial_loaded: bool,
    /// The state the last transition reported.
    pub reported_state: u8,
}

/// The id the next window gets. The managed side keeps it as its native instance, so it is never 0.
static NEXT_ID: AtomicU64 = AtomicU64::new(1);

thread_local! {
    /// The windows this thread owns, keyed by the id the constructor hands the managed side.
    static WINDOWS: RefCell<std::collections::HashMap<u64, Window>> =
        RefCell::new(std::collections::HashMap::new());

    /// The window the code running on this thread is about: set for the duration of an export, a
    /// delegate callback and a browser callback, and cleared afterwards.
    static ACTIVE: Cell<Option<u64>> = const { Cell::new(None) };

    /// The message handler of every window, by the content controller it was installed on, so a
    /// script message finds the window that sent it.
    static CONTROLLERS: RefCell<Vec<(usize, u64)>> = const { RefCell::new(Vec::new()) };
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

/// The id of the window with this native window.
fn id_of_window(window: &NSWindow) -> Option<u64> {
    let asked = window as *const NSWindow as usize;

    WINDOWS.with(|slot| {
        slot.borrow()
            .iter()
            .find(|(_, window)| Retained::as_ptr(&window.window) as usize == asked)
            .map(|(id, _)| *id)
    })
}

/// The id of the window whose web view this is.
fn id_of_view(view: &WKWebView) -> Option<u64> {
    let asked = view as *const WKWebView as usize;

    WINDOWS.with(|slot| {
        slot.borrow()
            .iter()
            .find(|(_, window)| Retained::as_ptr(&window.view) as usize == asked)
            .map(|(id, _)| *id)
    })
}

/// The id of the window whose script message handler this controller belongs to.
fn id_of_controller(controller: &WKUserContentController) -> Option<u64> {
    let asked = std::ptr::from_ref(controller) as usize;

    CONTROLLERS.with(|slot| {
        slot.borrow()
            .iter()
            .find(|(known, _)| *known == asked)
            .map(|(_, id)| *id)
    })
}

fn on_main_thread() -> bool {
    let Ok(guard) = MAIN_THREAD.lock() else {
        return false;
    };

    *guard == Some(std::thread::current().id())
}

fn window() -> Option<Retained<NSWindow>> {
    with(|window| window.window.clone())
}

fn webview() -> Option<Retained<WKWebView>> {
    with(|window| window.view.clone())
}

fn closing_allowed() -> bool {
    match callbacks() {
        // The managed side returns 1 to keep the window open and 0 to let it close.
        Some(callbacks) => match callbacks.closing {
            Some(callback) => callback(callbacks.state as *mut c_void) == 0,
            None => true,
        },
        None => true,
    }
}

fn on_web_message(message: &str) {
    let Some(callbacks) = callbacks() else {
        return;
    };

    let Some(callback) = callbacks.web_message else {
        return;
    };

    // SAFETY: the web view is alive for this call.
    let uri = with(|window| unsafe { window.view.URL() })
        .flatten()
        .and_then(|url| url.absoluteString())
        .map(|uri| uri.to_string())
        .unwrap_or_default();

    if let (Ok(text), Ok(uri)) = (
        std::ffi::CString::new(message),
        std::ffi::CString::new(uri),
    ) {
        callback(
            text.as_ptr(),
            uri.as_ptr(),
            callbacks.state as *mut c_void,
        );
    }
}

/// Asks the application what to do about a permission request.
pub(crate) fn report_permission(kind: u8, origin: &str) -> u8 {
    let Some(callbacks) = callbacks() else {
        return PERMISSION_DEFAULT;
    };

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
    let Some(callbacks) = callbacks() else {
        return;
    };

    if let Some(callback) = callbacks.process_failed {
        callback(kind, callbacks.state as *mut c_void);
    }
}

/// The state a window is really in, asked from AppKit.
pub(crate) fn current_state(window: &Window) -> u8 {
    if window.window.isZoomed() {
        STATE_MAXIMIZED
    } else if window.window.isMiniaturized() {
        STATE_MINIMIZED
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

    let Some(callbacks) = callbacks() else {
        return;
    };

    let state = callbacks.state as *mut c_void;

    if let Some(callback) = callbacks.state_changed {
        callback(previous, current, state);
    }

    match current {
        STATE_MAXIMIZED => {
            if let Some(callback) = callbacks.maximized {
                callback(state);
            }
        }
        STATE_MINIMIZED => {
            if let Some(callback) = callbacks.minimized {
                callback(state);
            }
        }
        STATE_NORMAL => {
            if let Some(callback) = callbacks.restored {
                callback(state);
            }
        }
        _ => {}
    }
}

/// A snapshot of one window's callbacks; the lock is released before any of them runs, so a handler
/// that registers another one cannot deadlock.
fn callbacks() -> Option<Callbacks> {
    let id = active()?;

    CALLBACKS
        .lock()
        .ok()
        .and_then(|guard| guard.as_ref().and_then(|map| map.get(&id).copied()))
}

fn escape(value: &str) -> String {
    let mut out = String::with_capacity(value.len());

    for character in value.chars() {
        match character {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            character if (character as u32) < 0x20 => {
                out.push_str(&format!("\\u{:04x}", character as u32))
            }
            character => out.push(character),
        }
    }

    out
}

fn dispatch(message: &str) -> String {
    format!("window.__dispatchMessageCallback(\"{}\");", escape(message))
}

/// The shim the managed side expects: the same `window.external` object the other platforms make,
/// with the `external` script message handler behind it.
const BRIDGE: &str = "window.__receiveMessageCallbacks = [];\
window.__dispatchMessageCallback = function(message) {\
    window.__receiveMessageCallbacks.forEach(function(callback) { callback(message); });\
};\
window.external = {\
    sendMessage: function(message) { window.webkit.messageHandlers.external.postMessage(message); },\
    receiveMessage: function(callback) { window.__receiveMessageCallbacks.push(callback); }\
};";

define_class!(
    #[unsafe(super(NSObject))]
    #[thread_kind = MainThreadOnly]
    #[name = "PhotinoMessageHandler"]
    struct MessageHandler;

    unsafe impl NSObjectProtocol for MessageHandler {}

    unsafe impl WKScriptMessageHandler for MessageHandler {
        #[unsafe(method(userContentController:didReceiveScriptMessage:))]
        unsafe fn received(&self, controller: &WKUserContentController, message: &WKScriptMessage) {
            let _scope = id_of_controller(controller).map(scope_id);

            let body = message.body();

            if let Ok(text) = body.downcast::<NSString>() {
                on_web_message(&text.to_string());
            }
        }
    }
);

impl MessageHandler {
    fn new(mtm: MainThreadMarker) -> Retained<Self> {
        let this = Self::alloc(mtm);
        // SAFETY: NSObject's init takes no arguments and returns the object.
        unsafe { msg_send![this, init] }
    }
}

pub fn set_tray_icon(
    tooltip: &str,
    icon_file: &str,
    menu: &str,
    callback: Option<TrayCallback>,
) -> bool {
    tray::set(tooltip, icon_file, menu, callback)
}

pub fn remove_tray_icon() {
    tray::remove();
}

pub fn register_hotkey(id: c_int, combination: &str, callback: HotkeyCallback) -> bool {
    hotkeys::register(id, combination, callback)
}

pub fn unregister_hotkey(id: c_int) {
    hotkeys::unregister(id);
}

// Silence unused-import warnings for helpers only some platforms use.
#[allow(dead_code)]
fn unused(_: &NSView) {}

/// The code the run loop was asked to end with.
static QUIT_CODE: std::sync::atomic::AtomicI32 = std::sync::atomic::AtomicI32::new(0);

/// AppKit already knows which thread owns the run loop.
pub fn on_ui_thread() -> bool {
    on_main_thread()
}

/// A pointer moved to the main queue: the value is only dereferenced by the callback that owns it.
struct SendPtr(usize);

// SAFETY: the pointer is an opaque value the managed side owns; the closure that carries it only
// hands it back to the callback it was queued with.
unsafe impl Send for SendPtr {}

/// Queues the dispatcher's drain on the main queue.
pub fn post_wakeup() {
    dispatch2::DispatchQueue::main().exec_async(|| crate::dispatch::drain());
}

/// Runs work on the main thread and waits for it.
pub fn invoke_state(callback: StateCallback, state: *mut c_void) {
    if on_ui_thread() {
        callback(state);
        return;
    }

    let pointer = SendPtr(state as usize);

    dispatch2::DispatchQueue::main().exec_sync(move || {
        callback(pointer.0 as *mut c_void);
    });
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
    let read = |flag: &str| {
        std::process::Command::new("sw_vers")
            .arg(flag)
            .output()
            .ok()
            .and_then(|output| String::from_utf8(output.stdout).ok())
            .map(|text| text.trim().to_string())
            .unwrap_or_default()
    };

    let product = read("-productVersion");
    let build = read("-buildVersion");

    RuntimeDetails {
        platform: PLATFORM_MACOS,
        os_name: "macOS".to_string(),
        os_version: if build.is_empty() {
            product
        } else {
            format!("{product} (build {build})")
        },
        os_arch: std::env::consts::ARCH.to_string(),
        webview_engine: "WKWebView".to_string(),
        webview_version: String::new(),
        detail: String::new(),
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

// Chromeless drag and resize regions are a Linux mechanism: AppKit starts its own move loop from
// the hit test the page asks for, so these do nothing here.

pub fn set_chromeless_drag_region(_height: c_int, _left: c_int, _top: c_int, _right: c_int) {}

pub fn set_chromeless_drag_regions(
    _drag_regions: *const LayoutRegion,
    _drag_count: c_int,
    _no_drag_regions: *const LayoutRegion,
    _no_drag_count: c_int,
) {
}

pub fn set_chromeless_resize_border(_thickness: c_int) {}

/// Asks the managed side whether a top-level navigation may start. Returns true to cancel.
pub(crate) fn report_navigation_starting(uri: &str) -> bool {
    let Some(callbacks) = callbacks() else {
        return false;
    };

    let Some(callback) = callbacks.navigation_starting else {
        return false;
    };

    let Ok(uri) = std::ffi::CString::new(uri) else {
        return false;
    };

    callback(uri.as_ptr(), callbacks.state as *mut c_void) != 0
}

/// Asks the managed side whether it handled a request for a new window.
pub(crate) fn report_new_window_requested(uri: &str) -> bool {
    let Some(callbacks) = callbacks() else {
        return false;
    };

    let Some(callback) = callbacks.new_window_requested else {
        return false;
    };

    let Ok(uri) = std::ffi::CString::new(uri) else {
        return false;
    };

    callback(uri.as_ptr(), callbacks.state as *mut c_void) != 0
}

pub(crate) fn report_content_loading(uri: &str) {
    let Some(callbacks) = callbacks() else {
        return;
    };

    let Some(callback) = callbacks.content_loading else {
        return;
    };

    let Ok(uri) = std::ffi::CString::new(uri) else {
        return;
    };

    callback(uri.as_ptr(), callbacks.state as *mut c_void);
}

/// Reports a completed top-level load, and the first one separately.
pub(crate) fn report_content_loaded(uri: &str) {
    let Some(callbacks) = callbacks() else {
        return;
    };

    let first = with_mut(|window| {
        let first = !window.initial_loaded;
        window.initial_loaded = true;
        first
    })
    .unwrap_or(false);

    let Ok(uri) = std::ffi::CString::new(uri) else {
        return;
    };

    if let Some(callback) = callbacks.content_loaded {
        callback(uri.as_ptr(), callbacks.state as *mut c_void);
    }

    if first {
        if let Some(callback) = callbacks.initial_content_loaded {
            callback(uri.as_ptr(), callbacks.state as *mut c_void);
        }
    }
}
