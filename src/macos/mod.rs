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
    UNAuthorizationOptions, UNMutableNotificationContent, UNNotification,
    UNNotificationPresentationOptions, UNNotificationRequest, UNNotificationResponse,
    UNUserNotificationCenter, UNUserNotificationCenterDelegate,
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
    match callbacks().and_then(|callbacks| callbacks.closing) {
        // The managed side returns 1 to keep the window open and 0 to let it close.
        Some(callback) => callback() == 0,
        None => true,
    }
}

fn on_web_message(message: &str) {
    if let Some(callback) = callbacks().and_then(|callbacks| callbacks.web_message) {
        if let Ok(text) = std::ffi::CString::new(message) {
            callback(text.as_ptr());
        }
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
