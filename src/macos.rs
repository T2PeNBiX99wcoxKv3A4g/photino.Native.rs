// macOS backend: an NSWindow and a WKWebView behind the same ABI as the other platforms.

use std::cell::{Cell, RefCell};
use std::ffi::c_int;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Mutex;

use block2::{DynBlock, RcBlock};
use objc2::rc::Retained;
use objc2::runtime::{Bool, ProtocolObject};
use objc2::{define_class, msg_send, AllocAnyThread, MainThreadMarker, MainThreadOnly};
use objc2_app_kit::{
    NSAlert, NSAlertFirstButtonReturn, NSAlertSecondButtonReturn, NSAlertStyle, NSApplication,
    NSApplicationActivationPolicy, NSAutoresizingMaskOptions, NSBackingStoreType, NSEvent,
    NSFloatingWindowLevel, NSImage, NSModalResponse, NSModalResponseOK, NSNormalWindowLevel,
    NSOpenPanel, NSSavePanel, NSScreen, NSView, NSWindow, NSWindowDelegate, NSWindowStyleMask,
};
use objc2_foundation::{
    ns_string, NSArray, NSBundle, NSCopying, NSData, NSDictionary, NSHTTPURLResponse,
    NSNotification, NSObject, NSObjectProtocol, NSPoint, NSRect, NSSize, NSString, NSUInteger,
    NSURLRequest, NSURL, NSUUID,
};
use objc2_user_notifications::{
    UNAuthorizationOptions, UNMutableNotificationContent, UNNotification,
    UNNotificationPresentationOptions, UNNotificationRequest, UNNotificationResponse,
    UNUserNotificationCenter, UNUserNotificationCenterDelegate,
};
use objc2_web_kit::{
    WKScriptMessage, WKScriptMessageHandler, WKURLSchemeHandler, WKURLSchemeTask,
    WKUserContentController, WKUserScript, WKUserScriptInjectionTime, WKWebView,
    WKWebViewConfiguration, WKWebsiteDataStore,
};

use crate::*;

#[path = "macos/hotkeys.rs"]
mod hotkeys;

#[path = "macos/tray.rs"]
mod tray;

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

/// Stores the handler that answers the active window's scheme requests.
pub fn set_resource_handler(handler: Option<ResourceRequestCallback>) {
    with_mut(|window| window.resource_handler = handler);
}

/// The handlers of the window whose page made a scheme request.
fn resource_handlers(
    id: Option<u64>,
) -> (Option<ResourceRequestCallback>, Option<ResourceCallback>) {
    let Some(id) = id else {
        return (None, None);
    };

    WINDOWS
        .with(|slot| {
            let windows = slot.borrow();
            let window = windows.get(&id)?;

            Some((window.resource_handler, window.legacy_handler))
        })
        .unwrap_or((None, None))
}

thread_local! {
    /// The scheme handlers of every window, kept alive while the window is.
    static SCHEME_HANDLERS: RefCell<std::collections::HashMap<u64, Vec<Retained<SchemeHandler>>>> =
        RefCell::new(std::collections::HashMap::new());

    /// Scheme requests waiting for an answer that arrives later.
    static DEFERRED: RefCell<std::collections::HashMap<u64, Retained<ProtocolObject<dyn WKURLSchemeTask>>>> =
        RefCell::new(std::collections::HashMap::new());
}

// Answers the app's own schemes from managed code. WebKit hands over one task per request and the
// task is completed with a response, the bytes and a finish.
define_class!(
    #[unsafe(super(NSObject))]
    #[thread_kind = MainThreadOnly]
    #[name = "PhotinoSchemeHandler"]
    struct SchemeHandler;

    unsafe impl NSObjectProtocol for SchemeHandler {}

    unsafe impl WKURLSchemeHandler for SchemeHandler {
        #[unsafe(method(webView:startURLSchemeTask:))]
        unsafe fn start(&self, web_view: &WKWebView, task: &ProtocolObject<dyn WKURLSchemeTask>) {
            answer(id_of_view(web_view), task);
        }

        #[unsafe(method(webView:stopURLSchemeTask:))]
        unsafe fn stop(&self, _web_view: &WKWebView, task: &ProtocolObject<dyn WKURLSchemeTask>) {
            // WebKit cancelled the request, so the task is dropped and a later reply finds nothing
            // to deliver; the answer it carries is freed by reply_resource then.
            let asked = std::ptr::from_ref(task) as usize;

            DEFERRED.with(|slot| {
                slot.borrow_mut()
                    .retain(|_, known| std::ptr::from_ref(&**known) as usize != asked);
            });
        }
    }
);

impl SchemeHandler {
    fn new(mtm: MainThreadMarker) -> Retained<Self> {
        let this = Self::alloc(mtm);
        // SAFETY: NSObject's init takes no arguments and returns the object.
        unsafe { msg_send![this, init] }
    }
}

/// Reads a request back to managed code, copies the answer into an NSHTTPURLResponse, and frees
/// everything managed code allocated for it.
fn answer(window_id: Option<u64>, task: &ProtocolObject<dyn WKURLSchemeTask>) {
    let _scope = window_id.map(scope_id);

    // SAFETY: the task and the request it returns are alive for the length of this call.
    let (id, url_c, method_c, headers_c, body) = unsafe {
        let request = task.request();

        let url = request
            .URL()
            .and_then(|url| url.absoluteString())
            .map(|url| url.to_string())
            .unwrap_or_default();
        let method = request
            .HTTPMethod()
            .map(|method| method.to_string())
            .unwrap_or_else(|| "GET".to_string());

        let header_text = match request.allHTTPHeaderFields() {
            Some(fields) => {
                let (names, values) = fields.to_vecs();

                names
                    .iter()
                    .zip(values.iter())
                    .map(|(name, value)| format!("{}: {}\r\n", name, value))
                    .collect::<String>()
            }
            None => String::new(),
        };

        let body = request
            .HTTPBody()
            .map(|data| data.to_vec())
            .unwrap_or_default();

        (
            next_resource_id(),
            std::ffi::CString::new(url).unwrap_or_default(),
            std::ffi::CString::new(method).unwrap_or_default(),
            std::ffi::CString::new(header_text).unwrap_or_default(),
            body,
        )
    };

    let (rich, legacy) = resource_handlers(window_id);

    let Some(rich) = rich else {
        let answer = match legacy {
            Some(legacy) => legacy(url_c.as_ptr(), headers_c.as_ptr()),
            None => std::ptr::null_mut(),
        };

        deliver(task, answer);
        return;
    };

    // SAFETY: the managed side reads its arguments during the call only.
    let answer = rich(
        id,
        url_c.as_ptr(),
        method_c.as_ptr(),
        headers_c.as_ptr(),
        body.as_ptr(),
        body.len(),
    );

    if answer.is_null() {
        // The managed side answers later; WebKit keeps the task alive for it.
        if let Some(retained) = retain(task) {
            DEFERRED.with(|slot| {
                slot.borrow_mut().insert(id, retained);
            });
        }

        return;
    }

    deliver(task, answer);
}

/// The answer to a request that was left open, delivered on the main thread.
pub fn reply_resource(id: u64, answer: *mut WebResourceResponse) {
    // A pointer is not `Send`, and WebKit is only driven from the main thread.
    let answer = answer as usize;

    dispatch2::DispatchQueue::main().exec_async(move || {
        let task = DEFERRED.with(|slot| slot.borrow_mut().remove(&id));

        match task {
            Some(task) => deliver(&task, answer as *mut WebResourceResponse),
            // SAFETY: nothing will read the answer, so it is only freed.
            None => unsafe { free_answer(answer as *mut WebResourceResponse, free_managed) },
        }
    });
}

/// Keeps a WebKit task alive after the callback that handed it over returns.
fn retain(
    task: &ProtocolObject<dyn WKURLSchemeTask>,
) -> Option<Retained<ProtocolObject<dyn WKURLSchemeTask>>> {
    // SAFETY: the object is a live WebKit task; retaining it adds one reference.
    unsafe {
        Retained::retain(
            task as *const ProtocolObject<dyn WKURLSchemeTask>
                as *mut ProtocolObject<dyn WKURLSchemeTask>,
        )
    }
}

/// Copies one answer into the task WebKit is waiting on, streaming a file when the answer names one.
fn deliver(task: &ProtocolObject<dyn WKURLSchemeTask>, answer: *mut WebResourceResponse) {
    // SAFETY: the managed side allocated the record for one read, and this frees it with the
    // allocator it used.
    let Some(answer) = (unsafe { take_answer(answer, managed_string, free_managed) }) else {
        return;
    };

    let status = answer.status as isize;
    let length = match answer.file.as_deref().and_then(file_length) {
        Some(length) => length,
        None => answer.body.len(),
    };

    // SAFETY: building the response from values that outlive the call.
    unsafe {
        let request = task.request();

        let mut names = vec![NSString::from_str("Content-Type")];
        let mut values = vec![NSString::from_str(if answer.content_type.is_empty() {
            "application/octet-stream"
        } else {
            &answer.content_type
        })];

        if answer.file.is_some() {
            names.push(NSString::from_str("Content-Length"));
            values.push(NSString::from_str(&length.to_string()));
        }

        for line in answer.headers.split("\r\n").filter(|line| !line.is_empty()) {
            if let Some((name, value)) = line.split_once(':') {
                names.push(NSString::from_str(name.trim()));
                values.push(NSString::from_str(value.trim()));
            }
        }

        let mut keys: Vec<std::ptr::NonNull<ProtocolObject<dyn NSCopying>>> = names
            .iter()
            .map(|key| std::ptr::NonNull::from(ProtocolObject::from_ref(&**key)))
            .collect();

        let mut objects: Vec<std::ptr::NonNull<NSString>> = values
            .iter()
            .map(|value| std::ptr::NonNull::from(&**value))
            .collect();

        let fields = NSDictionary::<NSString, NSString>::dictionaryWithObjects_forKeys_count(
            objects.as_mut_ptr(),
            keys.as_mut_ptr(),
            values.len() as NSUInteger,
        );

        let Some(url) = request.URL() else {
            return;
        };

        let Some(response) = NSHTTPURLResponse::initWithURL_statusCode_HTTPVersion_headerFields(
            NSHTTPURLResponse::alloc(),
            &url,
            status,
            Some(ns_string!("HTTP/1.1")),
            Some(&fields),
        ) else {
            return;
        };

        task.didReceiveResponse(&response);

        match answer.file.as_deref() {
            Some(path) => stream_file(task, path),
            None => {
                if !answer.body.is_empty() {
                    let data = NSData::initWithBytes_length(
                        NSData::alloc(),
                        answer.body.as_ptr().cast(),
                        answer.body.len() as NSUInteger,
                    );

                    task.didReceiveData(&data);
                }
            }
        }

        task.didFinish();
    }
}

/// Sends a file in chunks, so a large download never passes through this process's heap at once.
fn stream_file(task: &ProtocolObject<dyn WKURLSchemeTask>, path: &str) {
    use objc2_foundation::NSFileHandle;

    // SAFETY: the handle reads a file the app named and is closed when it is dropped.
    unsafe {
        let Some(handle) = NSFileHandle::fileHandleForReadingAtPath(&NSString::from_str(path))
        else {
            return;
        };

        loop {
            #[allow(deprecated)]
            let chunk = handle.readDataOfLength(64 * 1024);

            if chunk.length() == 0 {
                break;
            }

            task.didReceiveData(&chunk);
        }

        #[allow(deprecated)]
        handle.closeFile();
    }
}

fn file_length(path: &str) -> Option<usize> {
    std::fs::metadata(path).ok().map(|meta| meta.len() as usize)
}

/// A string the managed side allocated: UTF-8 here, and it stays alive for the call.
fn managed_string(value: *const c_char) -> String {
    if value.is_null() {
        return String::new();
    }

    // SAFETY: the managed side NUL-terminates the string.
    unsafe { std::ffi::CStr::from_ptr(value) }
        .to_string_lossy()
        .into_owned()
}

/// Frees what managed code allocated: `AllocCoTaskMem` is `malloc` here.
unsafe fn free_managed(pointer: *mut c_void) {
    libc::free(pointer);
}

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

            if let Some(callback) = callbacks().and_then(|callbacks| callbacks.resized) {
                callback(size.width as c_int, size.height as c_int);
            }

            // AppKit has no "maximize", only zoom, so a change in that state is what the maximized
            // and restored callbacks report.
            let zoomed = window.isZoomed();
            let was_zoomed =
                with_mut(|window| std::mem::replace(&mut window.zoomed, zoomed)).unwrap_or(zoomed);

            if was_zoomed != zoomed {
                let name: fn(&Callbacks) -> Option<VoidCallback> = if zoomed {
                    |callbacks| callbacks.maximized
                } else {
                    |callbacks| callbacks.restored
                };

                if let Some(callback) = callbacks().and_then(|callbacks| name(&callbacks)) {
                    callback();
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

            if let Some(callback) = callbacks().and_then(|callbacks| callbacks.minimized) {
                callback();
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

            if let Some(callback) = callbacks().and_then(|callbacks| callbacks.restored) {
                callback();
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

            if let Some(callback) = callbacks().and_then(|callbacks| callbacks.moved) {
                callback(x, y);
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

            if let Some(callback) = callbacks().and_then(|callbacks| callbacks.focus_in) {
                callback();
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

            if let Some(callback) = callbacks().and_then(|callbacks| callbacks.focus_out) {
                callback();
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

/// A stable identifier for a browser profile path. WebKit stores one website data store per UUID,
/// so hashing the path keeps cookies and storage attached to the same profile across launches.
fn profile_identifier(profile: &str) -> Retained<NSUUID> {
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

/// Initializes the application and the profile's website data store before the window exists.
pub fn prewarm(params: &PhotinoInitParams) -> bool {
    let Some(mtm) = MainThreadMarker::new() else {
        return false;
    };

    let _ = NSApplication::sharedApplication(mtm);

    let profile = text(params.temporary_files_path).unwrap_or_default();
    if !profile.is_empty() {
        let identifier = profile_identifier(&profile);
        let _ = unsafe { WKWebsiteDataStore::dataStoreForIdentifier(&identifier, mtm) };
    }

    true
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
                resource_handler: None,
                legacy_handler: params.custom_scheme_handler,
                owns_loop: false,
            },
        );
    });

    if params.center_on_initialize != 0 {
        window.center();
    }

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

    let app = NSApplication::sharedApplication(mtm);
    app.setActivationPolicy(NSApplicationActivationPolicy::Regular);

    #[allow(deprecated)]
    app.activateIgnoringOtherApps(true);

    id
}

pub fn destroy() {
    if let Some(window) = window() {
        window.close();
    }
}

pub fn run() {
    let Some(mtm) = MainThreadMarker::new() else {
        return;
    };

    // The window that pumps the run loop owns it: the process ends when that window closes, and
    // closing any other window only closes that window.
    with_mut(|window| window.owns_loop = true);

    NSApplication::sharedApplication(mtm).run();
}

pub fn navigate_to_url(url: &str) {
    let Some(webview) = webview() else {
        return;
    };

    if let Some(url) = NSURL::URLWithString(&NSString::from_str(url)) {
        let request = NSURLRequest::requestWithURL(&url);
        // SAFETY: loading a request the web view owns.
        unsafe { webview.loadRequest(&request) };
    }
}

pub fn navigate_to_string(content: &str) {
    let Some(webview) = webview() else {
        return;
    };

    // SAFETY: loading a string the web view copies.
    unsafe { webview.loadHTMLString_baseURL(&NSString::from_str(content), None) };
}

/// macOS has no way to drop the page while keeping the window, so nothing is suspended here.
pub fn set_page_suspended(_suspended: bool) -> u8 {
    0
}

pub fn send_web_message(message: &str) {
    if on_main_thread() {
        if let Some(webview) = webview() {
            // SAFETY: evaluating on the main thread, where the web view lives.
            unsafe {
                webview.evaluateJavaScript_completionHandler(
                    &NSString::from_str(&dispatch(message)),
                    None,
                )
            };
        }
        return;
    }

    let script = dispatch(message);

    // The main queue drains on the application's run loop, which is where the web view lives.
    dispatch2::DispatchQueue::main().exec_async(move || {
        if let Some(webview) = webview() {
            // SAFETY: this runs on the main thread.
            unsafe {
                webview.evaluateJavaScript_completionHandler(&NSString::from_str(&script), None)
            };
        }
    });
}

pub fn execute_script(script: &str) -> bool {
    let Some(webview) = webview() else {
        return false;
    };

    // SAFETY: evaluating on the main thread, where the web view lives.
    unsafe { webview.evaluateJavaScript_completionHandler(&NSString::from_str(script), None) };

    true
}

pub fn invoke(action: Action) {
    if on_main_thread() {
        action();
        return;
    }

    // Running the work on the main queue and waiting for it is what keeps the managed delegate
    // alive for the length of the call.
    dispatch2::DispatchQueue::main().exec_sync(move || action());
}

pub fn set_title(title: &str) {
    with_mut(|window| window.title = title.to_string());

    if let Some(window) = window() {
        window.setTitle(&NSString::from_str(title));
    }
}

pub fn get_title() -> String {
    with(|window| window.title.clone()).unwrap_or_default()
}

pub fn set_size(width: c_int, height: c_int) {
    if let Some(window) = window() {
        window.setContentSize(NSSize::new(width as f64, height as f64));
    }
}

pub fn set_min_size(width: c_int, height: c_int) {
    with_mut(|window| window.minimum = (width, height));

    if let Some(window) = window() {
        window.setContentMinSize(NSSize::new(width as f64, height as f64));
    }
}

pub fn set_max_size(width: c_int, height: c_int) {
    with_mut(|window| window.maximum = (width, height));

    if let Some(window) = window() {
        window.setContentMaxSize(NSSize::new(width as f64, height as f64));
    }
}

pub fn set_position(x: c_int, y: c_int) {
    let Some(window) = window() else {
        return;
    };

    let Some(mtm) = MainThreadMarker::new() else {
        return;
    };
    let frame = window.frame();
    let top = screen_height(mtm) - frame.size.height;

    window.setFrameTopLeftPoint(NSPoint::new(x as f64, top - y as f64));
}

pub fn get_size() -> (c_int, c_int) {
    let Some(window) = window() else {
        return (0, 0);
    };

    let size = window.contentRectForFrameRect(window.frame()).size;
    (size.width as c_int, size.height as c_int)
}

pub fn get_position() -> (c_int, c_int) {
    let Some(window) = window() else {
        return (0, 0);
    };

    window_position(&window)
}

pub fn set_resizable(resizable: bool) {
    let Some(window) = window() else {
        return;
    };

    let mut mask = window.styleMask();

    if resizable {
        mask |= NSWindowStyleMask::Resizable;
    } else {
        mask &= !NSWindowStyleMask::Resizable;
    }

    window.setStyleMask(mask);
}

pub fn get_resizable() -> bool {
    window()
        .map(|window| window.styleMask().contains(NSWindowStyleMask::Resizable))
        .unwrap_or(false)
}

pub fn set_topmost(topmost: bool) {
    if let Some(window) = window() {
        window.setLevel(if topmost {
            NSFloatingWindowLevel
        } else {
            NSNormalWindowLevel
        });
    }
}

pub fn get_topmost() -> bool {
    window()
        .map(|window| window.level() == NSFloatingWindowLevel)
        .unwrap_or(false)
}

pub fn set_minimized(minimized: bool) {
    let Some(window) = window() else {
        return;
    };

    if minimized {
        window.miniaturize(None);
    } else {
        window.deminiaturize(None);
    }
}

pub fn get_minimized() -> bool {
    window()
        .map(|window| window.isMiniaturized())
        .unwrap_or(false)
}

pub fn set_maximized(maximized: bool) {
    let Some(window) = window() else {
        return;
    };

    if window.isZoomed() != maximized {
        window.zoom(None);
    }
}

pub fn get_maximized() -> bool {
    window().map(|window| window.isZoomed()).unwrap_or(false)
}

pub fn set_full_screen(full: bool) {
    let Some(window) = window() else {
        return;
    };

    let is_full = window.styleMask().contains(NSWindowStyleMask::FullScreen);

    if is_full != full {
        window.toggleFullScreen(None);
    }
}

pub fn get_full_screen() -> bool {
    window()
        .map(|window| window.styleMask().contains(NSWindowStyleMask::FullScreen))
        .unwrap_or(false)
}

pub fn restore() {
    let Some(window) = window() else {
        return;
    };

    if window.isMiniaturized() {
        window.deminiaturize(None);
    }

    if window.isZoomed() {
        window.zoom(None);
    }

    if window.styleMask().contains(NSWindowStyleMask::FullScreen) {
        window.toggleFullScreen(None);
    }
}

pub fn close() {
    if let Some(window) = window() {
        window.close();
    }
}

pub fn focus() {
    let Some(window) = window() else {
        return;
    };

    let Some(mtm) = MainThreadMarker::new() else {
        return;
    };
    let app = NSApplication::sharedApplication(mtm);

    #[allow(deprecated)]
    app.activateIgnoringOtherApps(true);

    window.makeKeyAndOrderFront(None);
}

pub fn set_zoom(zoom: c_int) {
    with_mut(|window| window.zoom = zoom);

    if let Some(webview) = webview() {
        // SAFETY: setting the zoom of a live web view.
        unsafe { webview.setPageZoom(zoom as f64 / 100.0) };
    }
}

pub fn get_zoom() -> c_int {
    with(|window| window.zoom).unwrap_or(100)
}

pub fn handle() -> *mut c_void {
    // NSView handles are not part of the ABI; the managed side only asks on Windows and Linux.
    std::ptr::null_mut()
}

pub fn screen_dpi() -> u32 {
    window()
        .map(|window| (window.backingScaleFactor() * 96.0) as u32)
        .unwrap_or(96)
}

pub fn set_icon_file(path: &str) {
    // A window has no icon of its own on macOS, but the managed side's icon can still replace the
    // image the Dock and the application switcher show.
    let Some(mtm) = MainThreadMarker::new() else {
        return;
    };

    let image = NSImage::initWithContentsOfFile(NSImage::alloc(), &NSString::from_str(path));
    let Some(image) = image else {
        return;
    };

    // SAFETY: the image was just loaded and the application is live on the main thread.
    unsafe { NSApplication::sharedApplication(mtm).setApplicationIconImage(Some(&image)) };
}

pub fn set_transparent(transparent: bool) {
    if let Some(window) = window() {
        let color = if transparent {
            objc2_app_kit::NSColor::clearColor()
        } else {
            objc2_app_kit::NSColor::windowBackgroundColor()
        };

        window.setOpaque(!transparent);
        window.setBackgroundColor(Some(&color));
    }

    if let Some(webview) = webview() {
        // SAFETY: `drawsBackground` is what WKWebView has instead of a public property.
        let key = NSString::from_str("drawsBackground");
        let value: Retained<NSObject> =
            unsafe { msg_send![objc2::class!(NSNumber), numberWithBool: !transparent] };
        let _: () = unsafe { msg_send![&*webview, setValue: &*value, forKey: &*key] };
    }
}

pub fn set_context_menu(enabled: bool) {
    with_mut(|window| window.context_menu = enabled);

    // The listener installed at document start reads this flag; setting it here makes the change
    // take effect on the page that is already loaded.
    if let Some(view) = webview() {
        let script = format!("window.__photinoContextMenu = {enabled}");
        // SAFETY: evaluating a script the web view copies.
        unsafe { view.evaluateJavaScript_completionHandler(&NSString::from_str(&script), None) };
    }
}

/// Applies the JSON the managed side passes as browser-control init parameters to WKPreferences,
/// which reads them through the same keys its Objective-C properties use.
fn apply_preferences(preferences: &objc2_web_kit::WKPreferences, raw: &str) {
    let Ok(serde_json::Value::Object(entries)) = serde_json::from_str(raw) else {
        return;
    };

    for (name, value) in entries {
        let key = NSString::from_str(&name);

        // SAFETY: `setValue:forKey:` is what the WKPreferences properties are exposed through; the
        // value objects are the ones AppKit expects for the JSON types.
        unsafe {
            match value {
                serde_json::Value::Bool(value) => {
                    let number: Retained<NSObject> =
                        msg_send![objc2::class!(NSNumber), numberWithBool: value];
                    let _: () = msg_send![preferences, setValue: &*number, forKey: &*key];
                }
                serde_json::Value::Number(value) => {
                    if let Some(value) = value.as_i64() {
                        let number: Retained<NSObject> = msg_send![
                            objc2::class!(NSNumber),
                            numberWithInteger: value as isize
                        ];
                        let _: () = msg_send![preferences, setValue: &*number, forKey: &*key];
                    } else if let Some(value) = value.as_f64() {
                        let number: Retained<NSObject> =
                            msg_send![objc2::class!(NSNumber), numberWithDouble: value];
                        let _: () = msg_send![preferences, setValue: &*number, forKey: &*key];
                    }
                }
                serde_json::Value::String(value) => {
                    let value = NSString::from_str(&value);
                    let _: () = msg_send![preferences, setValue: &*value, forKey: &*key];
                }
                _ => {}
            }
        }
    }
}

pub fn set_dev_tools(enabled: bool) {
    let Some(view) = webview() else {
        return;
    };

    // SAFETY: the same setter create() uses; the bindings leave it out, so the selector is sent
    // directly.
    unsafe {
        let preferences = view.configuration().preferences();
        let _: () = msg_send![&*preferences, setDeveloperExtrasEnabled: enabled];
    }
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

/// Replaces one callback, which the delegates read on the next event.
fn update(change: impl FnOnce(&mut Callbacks)) {
    let Some(id) = active() else {
        return;
    };

    if let Ok(mut guard) = CALLBACKS.lock() {
        if let Some(callbacks) = guard.as_mut().and_then(|map| map.get_mut(&id)) {
            change(callbacks);
        }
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

pub fn clear_browser_autofill() {
    // WKWebView has no API that drops the saved form values; the managed side only asks on Windows.
}

pub fn start_dragging() {
    let Some(window) = window() else {
        return;
    };

    let Some(mtm) = MainThreadMarker::new() else {
        return;
    };

    if let Some(event) = NSApplication::sharedApplication(mtm).currentEvent() {
        window.performWindowDragWithEvent(&event);
    }
}

pub fn start_resizing(hit_test: c_int) {
    let Some(window) = window() else {
        return;
    };

    let Some(edge) = resize_edge(hit_test) else {
        return;
    };

    // AppKit has no "begin resize" call: a borderless window is resized by following the mouse
    // until the button comes up. The frame is the outer one, which is what the edges move.
    if NSEvent::pressedMouseButtons() & 1 == 0 {
        return;
    }

    let frame = window.frame();
    let start = NSEvent::mouseLocation();
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(60);

    while NSEvent::pressedMouseButtons() & 1 != 0 && std::time::Instant::now() < deadline {
        let now = NSEvent::mouseLocation();
        let (dx, dy) = (now.x - start.x, now.y - start.y);

        // Cocoa counts y upwards from the bottom, so "top" grows the height while "bottom" moves the
        // origin up with it.
        let mut rect = frame;
        let mut width = frame.size.width;
        let mut height = frame.size.height;

        if edge.left {
            rect.origin.x += dx;
            width -= dx;
        } else if edge.right {
            width += dx;
        }

        if edge.top {
            height += dy;
        } else if edge.bottom {
            rect.origin.y += dy;
            height -= dy;
        }

        let minimum = with(|window| window.minimum).unwrap_or((0, 0));
        rect.size = NSSize::new(
            width.max(minimum.0.max(1) as f64),
            height.max(minimum.1.max(1) as f64),
        );

        window.setFrame_display(rect, true);

        std::thread::sleep(std::time::Duration::from_millis(8));
    }
}

/// The edges each `PhotinoWindowHitTestCode` moves, in the order the managed enum declares it.
struct Edges {
    left: bool,
    right: bool,
    top: bool,
    bottom: bool,
}

fn resize_edge(hit_test: c_int) -> Option<Edges> {
    Some(match hit_test {
        0 => Edges {
            left: true,
            right: false,
            top: false,
            bottom: false,
        },
        1 => Edges {
            left: false,
            right: true,
            top: false,
            bottom: false,
        },
        2 => Edges {
            left: false,
            right: false,
            top: true,
            bottom: false,
        },
        3 => Edges {
            left: false,
            right: false,
            top: false,
            bottom: true,
        },
        4 => Edges {
            left: true,
            right: false,
            top: true,
            bottom: false,
        },
        5 => Edges {
            left: false,
            right: true,
            top: true,
            bottom: false,
        },
        6 => Edges {
            left: true,
            right: false,
            top: false,
            bottom: true,
        },
        7 => Edges {
            left: false,
            right: true,
            top: false,
            bottom: true,
        },
        _ => return None,
    })
}

pub fn center() {
    if let Some(window) = window() {
        window.center();
    }
}

pub fn monitors(callback: MonitorsCallback) {
    let Some(mtm) = MainThreadMarker::new() else {
        return;
    };
    let screen_height = screen_height(mtm);

    let screens = NSScreen::screens(mtm);

    for screen in screens.iter() {
        let frame = screen.frame();
        let visible = screen.visibleFrame();

        let monitor = Monitor {
            monitor: [
                frame.origin.x as c_int,
                (screen_height - frame.origin.y - frame.size.height) as c_int,
                frame.size.width as c_int,
                frame.size.height as c_int,
            ],
            work: [
                visible.origin.x as c_int,
                (screen_height - visible.origin.y - visible.size.height) as c_int,
                visible.size.width as c_int,
                visible.size.height as c_int,
            ],
            scale: screen.backingScaleFactor(),
        };

        if callback(&monitor) == 0 {
            break;
        }
    }
}

pub fn register_schemes(_names: &[*const c_char; 16], handler: Option<ResourceCallback>) {
    // The schemes were registered on the web view's configuration in create(): WebKit does not let
    // a scheme be added to a view that already exists. The handler belongs to this window.
    if let Some(handler) = handler {
        with_mut(|window| window.legacy_handler = Some(handler));
    }
}

fn file_types(filters: &[*const c_char]) -> Option<Retained<NSArray<NSString>>> {
    let mut types = Vec::new();

    for spec in filters.iter().filter_map(|spec| text(*spec)) {
        let (_, patterns) = spec.split_once('|').unwrap_or(("", spec.as_str()));

        for pattern in patterns.split(';').filter(|pattern| !pattern.is_empty()) {
            types.push(NSString::from_str(pattern.trim_start_matches("*.")));
        }
    }

    (!types.is_empty()).then(|| NSArray::from_retained_slice(&types))
}

pub fn show_open_file(
    title: &str,
    default_path: &str,
    multi_select: bool,
    filters: &[*const c_char],
) -> Vec<String> {
    let Some(mtm) = MainThreadMarker::new() else {
        return Vec::new();
    };

    let panel = NSOpenPanel::openPanel(mtm);
    panel.setTitle(Some(&NSString::from_str(title)));
    panel.setCanChooseFiles(true);
    panel.setCanChooseDirectories(false);
    panel.setAllowsMultipleSelection(multi_select);

    if !default_path.is_empty() {
        let url = NSURL::fileURLWithPath(&NSString::from_str(default_path));
        panel.setDirectoryURL(Some(&url));
    }

    if let Some(types) = file_types(filters) {
        #[allow(deprecated)]
        panel.setAllowedFileTypes(Some(&types));
    }

    if panel.runModal() != NSModalResponseOK {
        return Vec::new();
    }

    let mut paths = Vec::new();

    let urls = panel.URLs();

    {
        for url in urls.iter() {
            if let Some(path) = url.path() {
                paths.push(path.to_string());
            }
        }
    }

    paths
}

pub fn show_open_folder(title: &str, default_path: &str, multi_select: bool) -> Vec<String> {
    let Some(mtm) = MainThreadMarker::new() else {
        return Vec::new();
    };

    let panel = NSOpenPanel::openPanel(mtm);
    panel.setTitle(Some(&NSString::from_str(title)));
    panel.setCanChooseFiles(false);
    panel.setCanChooseDirectories(true);
    panel.setAllowsMultipleSelection(multi_select);

    if !default_path.is_empty() {
        let url = NSURL::fileURLWithPath(&NSString::from_str(default_path));
        panel.setDirectoryURL(Some(&url));
    }

    if panel.runModal() != NSModalResponseOK {
        return Vec::new();
    }

    let mut paths = Vec::new();

    let urls = panel.URLs();

    {
        for url in urls.iter() {
            if let Some(path) = url.path() {
                paths.push(path.to_string());
            }
        }
    }

    paths
}

pub fn show_save_file(
    title: &str,
    default_path: &str,
    filters: &[*const c_char],
) -> Option<String> {
    let mtm = MainThreadMarker::new()?;

    let panel = NSSavePanel::savePanel(mtm);
    panel.setTitle(Some(&NSString::from_str(title)));

    if !default_path.is_empty() {
        let url = NSURL::fileURLWithPath(&NSString::from_str(default_path));
        panel.setDirectoryURL(Some(&url));
    }

    if let Some(types) = file_types(filters) {
        #[allow(deprecated)]
        panel.setAllowedFileTypes(Some(&types));
    }

    if panel.runModal() != NSModalResponseOK {
        return None;
    }

    panel
        .URL()
        .and_then(|url| url.path())
        .map(|path| path.to_string())
}

/// The answer values are the ones in Photino's header: Cancel is -1, Ok counts up from zero.
pub fn show_message(title: &str, text: &str, buttons: c_int, icon: c_int) -> c_int {
    let Some(mtm) = MainThreadMarker::new() else {
        return -1;
    };

    let alert = NSAlert::new(mtm);
    alert.setMessageText(&NSString::from_str(title));
    alert.setInformativeText(&NSString::from_str(text));

    let (labels, ok_index): (&[&str], c_int) = match buttons {
        1 => (&["OK", "Cancel"], 0),
        2 => (&["Yes", "No"], 1),
        3 => (&["Yes", "No", "Cancel"], 1),
        4 => (&["Retry", "Cancel"], 4),
        5 => (&["Abort", "Retry", "Ignore"], 3),
        _ => (&["OK"], 0),
    };

    for label in labels {
        alert.addButtonWithTitle(&NSString::from_str(label));
    }

    alert.setAlertStyle(match icon {
        1 => NSAlertStyle::Warning,
        2 => NSAlertStyle::Critical,
        3 => NSAlertStyle::Informational,
        _ => NSAlertStyle::Informational,
    });

    let answer: NSModalResponse = alert.runModal();

    if answer == NSAlertFirstButtonReturn {
        ok_index
    } else if answer == NSAlertSecondButtonReturn {
        match buttons {
            2 | 3 => 2,
            4 => 4,
            5 => 5,
            _ => -1,
        }
    } else {
        -1
    }
}

pub fn configure_notifications(app_id: &str, icon: &str, enabled: bool) {
    let _ = (app_id, icon);
    NOTIFICATION_ENABLED.with(|slot| slot.set(enabled));
}

thread_local! {
    static NOTIFICATION_ENABLED: Cell<bool> = const { Cell::new(true) };
}

/// The action a delivered notification reports when it is clicked, keyed by its identifier.
static NOTIFICATION_CALLBACKS: std::sync::LazyLock<
    Mutex<std::collections::HashMap<String, (String, NotificationCallback)>>,
> = std::sync::LazyLock::new(|| Mutex::new(std::collections::HashMap::new()));

/// The identifiers still waiting for a click, oldest first, so the list cannot grow forever.
static NOTIFICATION_ORDER: std::sync::LazyLock<Mutex<std::collections::VecDeque<String>>> =
    std::sync::LazyLock::new(|| Mutex::new(std::collections::VecDeque::new()));

static NOTIFICATION_NEXT: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(1);

define_class!(
    #[unsafe(super(NSObject))]
    #[thread_kind = MainThreadOnly]
    #[name = "PhotinoNotificationDelegate"]
    struct NotificationDelegate;

    unsafe impl NSObjectProtocol for NotificationDelegate {}

    unsafe impl UNUserNotificationCenterDelegate for NotificationDelegate {
        #[unsafe(method(userNotificationCenter:willPresentNotification:withCompletionHandler:))]
        fn will_present(
            &self,
            _center: &UNUserNotificationCenter,
            _notification: &UNNotification,
            completion_handler: &DynBlock<dyn Fn(UNNotificationPresentationOptions)>,
        ) {
            // A notification from an app that is in front is otherwise swallowed.
            completion_handler.call((UNNotificationPresentationOptions::Banner
                | UNNotificationPresentationOptions::List
                | UNNotificationPresentationOptions::Sound,));
        }

        #[unsafe(method(userNotificationCenter:didReceiveNotificationResponse:withCompletionHandler:))]
        fn did_receive(
            &self,
            _center: &UNUserNotificationCenter,
            response: &UNNotificationResponse,
            completion_handler: &DynBlock<dyn Fn()>,
        ) {
            let identifier = response.notification().request().identifier().to_string();
            let entry = NOTIFICATION_CALLBACKS
                .lock()
                .ok()
                .and_then(|mut map| map.remove(&identifier));

            if let Ok(mut order) = NOTIFICATION_ORDER.lock() {
                order.retain(|id| id != &identifier);
            }

            if let Some((action, callback)) = entry {
                if let Ok(action) = std::ffi::CString::new(action) {
                    callback(action.as_ptr());
                }
            }

            completion_handler.call(());
        }
    }
);

impl NotificationDelegate {
    fn new(mtm: MainThreadMarker) -> Retained<Self> {
        let this = Self::alloc(mtm);
        // SAFETY: NSObject's init takes no arguments and returns the object.
        unsafe { msg_send![this, init] }
    }
}

thread_local! {
    static NOTIFICATION_DELEGATE: RefCell<Option<Retained<NotificationDelegate>>> =
        const { RefCell::new(None) };
    static NOTIFICATION_AUTHORIZED: Cell<bool> = const { Cell::new(false) };
}

/// The application's notification centre with this process's delegate installed.
fn user_notification_center(mtm: MainThreadMarker) -> Retained<UNUserNotificationCenter> {
    let center = UNUserNotificationCenter::currentNotificationCenter();

    let delegate = NOTIFICATION_DELEGATE.with(|slot| {
        let mut slot = slot.borrow_mut();
        let delegate = slot.get_or_insert_with(|| NotificationDelegate::new(mtm));
        delegate.clone()
    });

    center.setDelegate(Some(ProtocolObject::from_ref(&*delegate)));
    center
}

pub fn show_notification(title: &str, body: &str) {
    let _ = show_notification_ex(title, body, "", "", "", "", None);
}

pub fn show_notification_ex(
    title: &str,
    body: &str,
    action: &str,
    _button: &str,
    _image: &str,
    _attribution: &str,
    callback: Option<NotificationCallback>,
) -> bool {
    // UserNotifications needs an application bundle with an identifier, which an unbundled binary
    // does not have. `osascript` goes through the same notification centre and works either way,
    // but it cannot report a click back.
    if !NOTIFICATION_ENABLED.with(|slot| slot.get()) {
        return false;
    }

    let Some(mtm) = MainThreadMarker::new() else {
        return false;
    };

    if NSBundle::mainBundle().bundleIdentifier().is_none() {
        return show_notification_via_osascript(title, body);
    }

    let center = user_notification_center(mtm);

    if !NOTIFICATION_AUTHORIZED.with(|slot| slot.replace(true)) {
        let handler = RcBlock::new(|_granted: Bool, _error: *mut objc2_foundation::NSError| {});
        center.requestAuthorizationWithOptions_completionHandler(
            UNAuthorizationOptions::Alert | UNAuthorizationOptions::Sound,
            &handler,
        );
    }

    let content = UNMutableNotificationContent::new();
    content.setTitle(&NSString::from_str(title));
    content.setBody(&NSString::from_str(body));

    let identifier = format!(
        "photino-notification-{}",
        NOTIFICATION_NEXT.fetch_add(1, std::sync::atomic::Ordering::Relaxed)
    );

    let request = UNNotificationRequest::requestWithIdentifier_content_trigger(
        &NSString::from_str(&identifier),
        &content,
        None,
    );

    if let Some(callback) = callback {
        if let Ok(mut map) = NOTIFICATION_CALLBACKS.lock() {
            map.insert(identifier.clone(), (action.to_string(), callback));

            if let Ok(mut order) = NOTIFICATION_ORDER.lock() {
                order.push_back(identifier);

                // A session keeps the newest 64, like the Windows toast store, so a click that
                // never comes cannot keep an entry forever.
                while order.len() > 64 {
                    if let Some(oldest) = order.pop_front() {
                        map.remove(&oldest);
                    }
                }
            }
        }
    }

    center.addNotificationRequest_withCompletionHandler(&request, None);
    true
}

fn show_notification_via_osascript(title: &str, body: &str) -> bool {
    let script = format!(
        "display notification \"{}\" with title \"{}\"",
        escape_applescript(body),
        escape_applescript(title)
    );

    std::process::Command::new("osascript")
        .arg("-e")
        .arg(script)
        .spawn()
        .is_ok()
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
    // macOS has aliases and `.webloc` files, neither of which the managed side asks for.
    false
}

pub fn shortcut_target(_link: &str) -> Option<String> {
    None
}

pub fn shortcut_app_id(_link: &str) -> Option<String> {
    None
}

/// The text an AppleScript string literal carries, with the characters it would otherwise read.
fn escape_applescript(value: &str) -> String {
    value.replace('\\', "\\\\").replace('"', "\\\"")
}

// Silence unused-import warnings for helpers only some platforms use.
#[allow(dead_code)]
fn unused(_: &NSView) {}
