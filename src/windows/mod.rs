// Windows backend: an HWND and WebView2 behind the same ABI as the other platforms.
//
// This file is the part every other file in the folder shares: the window map, the scope that says
// which window the running code is about, the lookups and callbacks built on top of them, the
// message loop's window procedure, and the re-exports the export layer and the submodules use.

use std::cell::Cell;
use std::collections::HashMap;
use std::ffi::c_int;
use std::sync::atomic::{AtomicIsize, AtomicU32, AtomicU64, Ordering};
use std::sync::Mutex;

use webview2_com::Microsoft::Web::WebView2::Win32::{
    self as wv, ICoreWebView2, ICoreWebView2Controller,
};
use windows::core::{HSTRING, PWSTR};
use windows::Win32::Foundation::*;
use windows::Win32::System::Com::CoTaskMemFree;
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::System::Threading::GetCurrentThreadId;
use windows::Win32::Graphics::Gdi::{GetMonitorInfoW, MonitorFromWindow, MONITORINFO, MONITOR_DEFAULTTONEAREST};
use windows::Win32::UI::WindowsAndMessaging::*;

use crate::dispatch;
use crate::*;

pub struct Window {
    pub hwnd: HWND,
    pub webview: Option<ICoreWebView2>,
    pub controller: Option<ICoreWebView2Controller>,
    pub title: String,
    /// The handler that answers this window's scheme requests; the constructor's handler is the
    /// fallback while none has been set.
    pub resource_handler: Option<ResourceRequestCallback>,
    pub legacy_handler: Option<ResourceCallback>,
    pub minimum: (c_int, c_int),
    pub maximum: (c_int, c_int),
    /// The AppUserModelID toasts are attributed to: the constructor's id, or the window title.
    pub app_id: String,
    pub icon: Option<String>,
    /// Whether the page's permission requests (camera, microphone, …) are granted without asking.
    pub grant_permissions: bool,
    /// Whether the window is covering its monitor as a borderless popup.
    pub fullscreen: bool,
    /// The style and frame a full-screen window goes back to.
    pub windowed_style: WINDOW_STYLE,
    pub windowed_rect: RECT,
    /// The last state the window was reported in, so a transition is only announced once.
    pub state: u8,
    /// Whether the window should stay above normal windows. Kept so a later WebView2 attach can
    /// restore the style it clears while creating the controller.
    pub topmost: bool,
    /// Whether the window was created but not shown yet (see `Initialize`/`Show`).
    pub shown: bool,
    /// Chromeless with the platform frame kept: only the non-client area is dropped.
    pub chromeless_keep_frame: bool,
    /// Whether the initial page load already reported `initial_content_loaded`.
    pub initial_loaded: bool,
    /// Whether destroying this window ends the process. The window that pumps the message loop
    /// owns it; a popup or a floating button does not.
    pub owns_loop: bool,
    /// Whether a browser is attached, so a second attach while one is on its way changes nothing.
    pub attached: bool,
    /// What the browser was built with, kept so a released browser can load the same page again.
    pub config: browser::WebViewConfig,
    /// The profile, arguments and schemes the environment was started for.
    pub key: browser::EnvironmentKey,
}

/// One window and its WebView2 objects. Every WebView2 call is made on the thread that owns the
/// window, so sharing them between threads is safe as long as that holds.
///
/// SAFETY: every access goes through `WINDOWS`, and the calls that follow either touch only plain
/// data (title, size, flags) or are made on the thread that owns the window — the managed layer
/// marshals through `Photino_Invoke`, and `webview()`/`controller()` refuse to hand out an object
/// anywhere else. Sharing is what the command surface needs (a worker thread asks for a size, the
/// message loop answers), not permission to call WebView2 from anywhere.
struct Shared(Window);
unsafe impl Send for Shared {}
unsafe impl Sync for Shared {}

/// The windows this process owns, keyed by the id the constructor hands the managed side.
static WINDOWS: Mutex<Option<HashMap<u64, Shared>>> = Mutex::new(None);

/// The id the next window gets. The managed side keeps it as its native instance, so it is never 0.
static NEXT_ID: AtomicU64 = AtomicU64::new(1);

thread_local! {
    /// The window the code running on this thread is about: set for the duration of an export, a
    /// window procedure and a browser callback, and cleared afterwards. Code that runs outside one
    /// therefore finds no window instead of quietly acting on another one.
    static ACTIVE: Cell<Option<u64>> = const { Cell::new(None) };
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

/// The id of the window with this handle, stored on the window itself so the window procedure and
/// every callback find it without touching the window map.
fn id_of(hwnd: HWND) -> Option<u64> {
    if hwnd.0.is_null() {
        return None;
    }

    // SAFETY: only reads this window's user data.
    let id = unsafe { GetWindowLongPtrW(hwnd, GWLP_USERDATA) } as u64;

    (id != 0).then_some(id)
}

/// Drops a window that no longer exists, and reports whether it was the one that pumped the loop.
fn forget(id: u64) -> Option<bool> {
    let removed = WINDOWS
        .lock()
        .ok()
        .and_then(|mut slot| slot.as_mut().and_then(|map| map.remove(&id)));

    let (owned_loop, hwnd) = removed
        .map(|shared| (shared.0.owns_loop, shared.0.hwnd))
        .unwrap_or((false, HWND::default()));

    if !hwnd.0.is_null() {
        // SAFETY: the window still exists while its destroy message is being handled.
        unsafe {
            let _ = SetWindowLongPtrW(hwnd, GWLP_USERDATA, 0);
        }
    }

    if let Ok(mut slot) = CALLBACKS.lock() {
        if let Some(map) = slot.as_mut() {
            map.remove(&id);
        }
    }

    // A window can disappear before the environment arrives, and a scheme request can still be
    // waiting for an answer. Neither can be completed once its window is gone.
    browser::forget(hwnd);
    resources::forget(hwnd);

    Some(owned_loop)
}

#[derive(Clone, Copy, Default)]
struct Callbacks {
    /// Handed back to every callback below.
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

/// The callbacks of every window, by the id the constructor handed out.
static CALLBACKS: Mutex<Option<HashMap<u64, Callbacks>>> = Mutex::new(None);

/// One waiter per posted invoke. Several threads can be waiting at once, so a single slot would
/// let one caller's completion wake another caller while its own work is still queued.
static INVOKE_WAITERS: std::sync::LazyLock<Mutex<HashMap<u64, std::sync::mpsc::Sender<()>>>> =
    std::sync::LazyLock::new(|| Mutex::new(HashMap::new()));
static INVOKE_NEXT: AtomicU64 = AtomicU64::new(1);
const WM_INVOKE: u32 = WM_USER + 2;
const WM_SEND_MESSAGE: u32 = WM_USER + 3;
const WM_RESOURCE_REPLY: u32 = WM_USER + 4;

fn with<R>(work: impl FnOnce(&Window) -> R) -> Option<R> {
    let id = active()?;
    let windows = WINDOWS.lock().ok()?;

    windows.as_ref()?.get(&id).map(|shared| work(&shared.0))
}

fn with_mut<R>(work: impl FnOnce(&mut Window) -> R) -> Option<R> {
    let id = active()?;
    let mut windows = WINDOWS.lock().ok()?;

    windows
        .as_mut()?
        .get_mut(&id)
        .map(|shared| work(&mut shared.0))
}

/// The window handle, copied out so nothing holds the lock while a Win32 call can send messages
/// back into `wnd_proc` (a move or a resize does, and the lock is not reentrant).
fn hwnd() -> Option<HWND> {
    with(|window| window.hwnd)
}

/// A handle of any live window, for the parts that belong to the process rather than to one window:
/// the tray icon and the global hot keys have no window of their own to report through.
fn any_hwnd() -> Option<HWND> {
    hwnd().or_else(|| {
        let windows = WINDOWS.lock().ok()?;

        let windows = windows.as_ref()?;

        // The loop-owning window outlives a popup, so the tray and the hot keys belong there.
        windows
            .values()
            .find(|shared| shared.0.owns_loop)
            .or_else(|| windows.values().next())
            .map(|shared| shared.0.hwnd)
    })
}

/// Whether the calling thread is the one that created the window. WebView2 refuses to be called
/// from anywhere else, and the managed layer marshals through `Photino_Invoke`, so a call from a
/// different thread is a bug in the caller: report it and do nothing rather than corrupt the
/// browser.
fn on_window_thread() -> bool {
    with(|window| {
        // SAFETY: only reads the thread that owns the handle.
        unsafe { GetWindowThreadProcessId(window.hwnd, None) == GetCurrentThreadId() }
    })
    .unwrap_or(false)
}

fn webview() -> Option<ICoreWebView2> {
    if !on_window_thread() {
        trace("webview: called off the window thread");
        return None;
    }

    with(|window| window.webview.clone()).flatten()
}

fn controller() -> Option<ICoreWebView2Controller> {
    if !on_window_thread() {
        trace("controller: called off the window thread");
        return None;
    }

    with(|window| window.controller.clone()).flatten()
}

/// A snapshot of the callbacks one window handed over. Copying them out releases the lock before
/// anything is called, so a handler that registers another callback (or triggers a resize) cannot
/// deadlock against the slot it is being called from.
fn callbacks() -> Option<Callbacks> {
    let id = active()?;

    CALLBACKS
        .lock()
        .ok()
        .and_then(|guard| guard.as_ref().and_then(|map| map.get(&id).copied()))
}

/// Runs the callbacks the managed side handed over, if any were stored for this kind.
fn call(name: fn(&Callbacks) -> Option<StateCallback>) {
    if let Some(callbacks) = callbacks() {
        if let Some(callback) = name(&callbacks) {
            callback(callbacks.state as *mut c_void);
        }
    }
}

fn closing_allowed() -> bool {
    match callbacks().and_then(|callbacks| callbacks.closing.map(|closing| (closing, callbacks.state)))
    {
        // The managed side returns 1 to keep the window open and 0 to let it close.
        Some((callback, state)) => callback(state as *mut c_void) == 0,
        None => true,
    }
}

fn on_web_message(message: &str) {
    use std::sync::atomic::AtomicBool;

    static FIRST: AtomicBool = AtomicBool::new(true);

    if FIRST.swap(false, Ordering::Relaxed) {
        mark("first web message");
    }

    let Some(callbacks) = callbacks() else {
        return;
    };

    let Some(callback) = callbacks.web_message else {
        return;
    };

    let uri = with(|window| window.webview.clone())
        .flatten()
        .map(|webview| source_of(&webview))
        .unwrap_or_default();

    let units: Vec<u16> = message.encode_utf16().chain(std::iter::once(0)).collect();
    let uri_units: Vec<u16> = uri.encode_utf16().chain(std::iter::once(0)).collect();

    callback(
        units.as_ptr() as *const c_char,
        uri_units.as_ptr() as *const c_char,
        callbacks.state as *mut c_void,
    );
}

/// A NUL-terminated UTF-16 copy of a string, which is what a `CharSet.Auto` callback reads.
fn units(value: &str) -> Vec<u16> {
    value.encode_utf16().chain(std::iter::once(0)).collect()
}

/// A Win32 rectangle in the shape the WebView2 bindings expect.
fn webview_rect(rect: RECT) -> wv::RECT {
    wv::RECT {
        left: rect.left,
        top: rect.top,
        right: rect.right,
        bottom: rect.bottom,
    }
}

/// Asks the application what to do about a permission request. Returns one of the
/// `PERMISSION_*` states; `PERMISSION_DEFAULT` means the constructor's flag decides.
pub(crate) fn report_permission(kind: u8, origin: &str) -> u8 {
    let Some(callbacks) = callbacks() else {
        return PERMISSION_DEFAULT;
    };

    let Some(callback) = callbacks.permission_requested else {
        return PERMISSION_DEFAULT;
    };

    let origin = units(origin);

    callback(
        kind,
        origin.as_ptr() as *const c_char,
        callbacks.state as *mut c_void,
    )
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
/// The address of the page a web view currently shows.
pub(crate) fn source_of(webview: &ICoreWebView2) -> String {
    let mut uri = PWSTR::null();

    // SAFETY: the web view is alive for this call, and WebView2 allocated the string it returns.
    unsafe {
        if webview.Source(&mut uri).is_ok() {
            take_string(uri)
        } else {
            String::new()
        }
    }
}

/// Asks the managed side whether a top-level navigation may start. Returns true to cancel.
pub(crate) fn report_navigation_starting(uri: &str) -> bool {
    let Some(callbacks) = callbacks() else {
        return false;
    };

    let Some(callback) = callbacks.navigation_starting else {
        return false;
    };

    let uri = units(uri);

    callback(uri.as_ptr() as *const c_char, callbacks.state as *mut c_void) != 0
}

/// Asks the managed side whether it handled a request for a new window.
pub(crate) fn report_new_window_requested(uri: &str) -> bool {
    let Some(callbacks) = callbacks() else {
        return false;
    };

    let Some(callback) = callbacks.new_window_requested else {
        return false;
    };

    let uri = units(uri);

    callback(uri.as_ptr() as *const c_char, callbacks.state as *mut c_void) != 0
}

pub(crate) fn report_content_loading(uri: &str) {
    let Some(callbacks) = callbacks() else {
        return;
    };

    let Some(callback) = callbacks.content_loading else {
        return;
    };

    let uri = units(uri);

    callback(uri.as_ptr() as *const c_char, callbacks.state as *mut c_void);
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

    let uri = units(uri);

    if let Some(callback) = callbacks.content_loaded {
        callback(uri.as_ptr() as *const c_char, callbacks.state as *mut c_void);
    }

    if first {
        if let Some(callback) = callbacks.initial_content_loaded {
            callback(uri.as_ptr() as *const c_char, callbacks.state as *mut c_void);
        }
    }
}

/// The state a window is really in, asked from the window itself rather than remembered.
fn current_state(window: &Window) -> u8 {
    if window.fullscreen {
        return STATE_FULL_SCREEN;
    }

    // SAFETY: both calls only read this window's state.
    unsafe {
        if IsIconic(window.hwnd).as_bool() {
            STATE_MINIMIZED
        } else if IsZoomed(window.hwnd).as_bool() {
            STATE_MAXIMIZED
        } else {
            STATE_NORMAL
        }
    }
}

/// Announces a real state transition once, and the older callbacks derived from it. Returns whether
/// anything changed.
pub(crate) fn report_state() -> bool {
    let previous = with_mut(|window| {
        let previous = window.state;
        let current = current_state(window);
        window.state = current;
        (previous, current)
    });

    let Some((previous, current)) = previous else {
        return false;
    };

    if previous == current {
        return false;
    }

    let Some(callbacks) = callbacks() else {
        return true;
    };

    let state = callbacks.state as *mut c_void;

    if let Some(callback) = callbacks.state_changed {
        callback(previous, current, state);
    }

    let was_full_screen = previous == STATE_FULL_SCREEN;
    let is_full_screen = current == STATE_FULL_SCREEN;

    if was_full_screen != is_full_screen {
        if let Some(callback) = callbacks.full_screen_changed {
            callback(u8::from(is_full_screen), state);
        }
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

    true
}

// The dispatcher's own message-only window: it exists so a worker thread has something to post the
// wake-up to before the application has a window of its own.
static DISPATCH_WINDOW: AtomicIsize = AtomicIsize::new(0);
static UI_THREAD: AtomicU32 = AtomicU32::new(0);

const WM_APP_DISPATCH: u32 = WM_APP + 20;
const WM_APP_INVOKE_STATE: u32 = WM_APP + 21;

/// Records the thread that owns the loop, so `check_access` has something to compare against.
pub fn set_ui_thread() {
    UI_THREAD.store(unsafe { GetCurrentThreadId() }, Ordering::Release);
}

pub fn on_ui_thread() -> bool {
    let owner = UI_THREAD.load(Ordering::Acquire);

    owner != 0 && owner == unsafe { GetCurrentThreadId() }
}

unsafe extern "system" fn dispatch_proc(
    hwnd: HWND,
    message: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    match message {
        WM_APP_DISPATCH => {
            dispatch::drain();
            LRESULT(0)
        }
        WM_APP_INVOKE_STATE => {
            // SAFETY: both values were posted by `invoke_state` with the caller still waiting.
            let callback: StateCallback = std::mem::transmute(wparam.0);
            let state = lparam.0 as *mut c_void;
            callback(state);
            LRESULT(1)
        }
        _ => DefWindowProcW(hwnd, message, wparam, lparam),
    }
}

/// Creates the dispatcher's window once, on the loop thread.
fn ensure_dispatch_window() -> Option<HWND> {
    let existing = DISPATCH_WINDOW.load(Ordering::Acquire);

    if existing != 0 {
        return Some(HWND(existing as *mut c_void));
    }

    // SAFETY: the class is registered once and the window is created on this thread.
    unsafe {
        let instance = GetModuleHandleW(None).ok()?;
        let class_name = windows::core::w!("PhotinoRsDispatch");

        let mut window_class = WNDCLASSW::default();
        window_class.lpfnWndProc = Some(dispatch_proc);
        window_class.hInstance = instance.into();
        window_class.lpszClassName = class_name;

        let _ = RegisterClassW(&window_class);

        let hwnd = CreateWindowExW(
            WINDOW_EX_STYLE::default(),
            class_name,
            windows::core::w!("PhotinoRsDispatch"),
            WINDOW_STYLE::default(),
            0,
            0,
            0,
            0,
            Some(HWND_MESSAGE),
            None,
            Some(instance.into()),
            None,
        )
        .ok()?;

        DISPATCH_WINDOW.store(hwnd.0 as isize, Ordering::Release);

        Some(hwnd)
    }
}

/// Runs work queued by `begin_invoke` on the loop thread.
pub fn post_wakeup() {
    if let Some(hwnd) = ensure_dispatch_window() {
        // SAFETY: the window belongs to the loop thread and lives until the process ends.
        unsafe {
            let _ = PostMessageW(Some(hwnd), WM_APP_DISPATCH, WPARAM(0), LPARAM(0));
        }
    }
}

/// Runs work on the loop thread and waits for it, for the synchronous `invoke`.
pub fn invoke_state(callback: StateCallback, state: *mut c_void) {
    let Some(hwnd) = ensure_dispatch_window() else {
        return;
    };

    // SAFETY: SendMessageW blocks until the loop thread has run the callback.
    unsafe {
        SendMessageW(
            hwnd,
            WM_APP_INVOKE_STATE,
            Some(WPARAM(callback as usize)),
            Some(LPARAM(state as isize)),
        );
    }
}

unsafe extern "system" fn wnd_proc(
    hwnd: HWND,
    message: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    // Everything below is about one window; the id is resolved once, from the handle the message
    // arrived on, and the helpers find the rest through it.
    let id = id_of(hwnd);
    let _scope = id.map(scope_id);

    match message {
        WM_CLOSE => {
            let allowed = closing_allowed();
            trace(&format!("WM_CLOSE allowed={}", allowed));

            if allowed {
                let destroyed = DestroyWindow(hwnd);
                trace(&format!("WM_CLOSE destroyed={:?}", destroyed));
            }
            LRESULT(0)
        }
        WM_DESTROY => {
            trace("WM_DESTROY");

            // The window is gone, so its state goes with it. Only the window that pumps the loop
            // ends the process; closing a popup or a floating button must not.
            let closed = callbacks();

            if let Some(callbacks) = closed {
                if let Some(callback) = callbacks.closed {
                    callback(callbacks.state as *mut c_void);
                }
            }

            let owned_loop = id.and_then(forget).unwrap_or(false);

            if owned_loop {
                PostQuitMessage(dispatch::exit_code());
            }

            LRESULT(0)
        }
        WM_SIZE => {
            let mut rect = RECT::default();
            let _ = GetClientRect(hwnd, &mut rect);

            if let Some(controller) = controller() {
                let _ = controller.SetBounds(webview_rect(rect));
            }

            if let Some(callbacks) = callbacks() {
                if let Some(callback) = callbacks.resized {
                    callback(
                        rect.right - rect.left,
                        rect.bottom - rect.top,
                        callbacks.state as *mut c_void,
                    );
                }
            }

            // The window reports ordinary resizes as SIZE_RESTORED too, so the state is read from
            // the window itself and only a real transition is announced.
            report_state();

            LRESULT(0)
        }
        WM_MOVE => {
            if let Some(callbacks) = callbacks() {
                if let Some(callback) = callbacks.moved {
                    let mut rect = RECT::default();
                    let _ = GetWindowRect(hwnd, &mut rect);

                    callback(rect.left, rect.top, callbacks.state as *mut c_void);
                }
            }
            LRESULT(0)
        }
        WM_QUERYENDSESSION => {
            // The session is ending: logoff and shutdown can be cancelled by the application.
            let reason = if lparam.0 as u32 & ENDSESSION_LOGOFF != 0 {
                SHUTDOWN_LOGOFF
            } else {
                SHUTDOWN_SYSTEM
            };

            LRESULT(if dispatch::session_shutdown(reason) { 1 } else { 0 })
        }
        WM_ENDSESSION => {
            if wparam.0 != 0 {
                dispatch::request_shutdown(0, true);
            }

            LRESULT(0)
        }
        tray::WM_TRAY => {
            tray::handle_click(lparam);
            LRESULT(0)
        }
        WM_HOTKEY => {
            hotkeys::handle(wparam);
            LRESULT(0)
        }
        hotkeys::WM_REGISTER_HOTKEY => {
            hotkeys::handle_register(lparam);
            LRESULT(0)
        }
        hotkeys::WM_UNREGISTER_HOTKEY => {
            hotkeys::handle_unregister(wparam);
            LRESULT(0)
        }
        WM_INVOKE => {
            // SAFETY: the pointer was posted by invoke() with the caller still waiting.
            unsafe {
                let action: Action = std::mem::transmute(wparam.0);
                action();
            }

            let id = lparam.0 as u64;

            if let Ok(mut waiters) = INVOKE_WAITERS.lock() {
                if let Some(done) = waiters.remove(&id) {
                    let _ = done.send(());
                }
            }

            LRESULT(0)
        }
        WM_RESOURCE_REPLY => {
            resources::complete_resource(wparam.0 as u64, lparam.0 as *mut WebResourceResponse);
            LRESULT(0)
        }
        WM_SEND_MESSAGE => {
            // SAFETY: the boxed string was handed over by send_web_message.
            let text = unsafe { Box::from_raw(lparam.0 as *mut String) };

            if let Some(webview) = webview() {
                let message = wide(text.as_str());

                // SAFETY: the copy above keeps the web view alive for this call.
                unsafe {
                    let _ =
                        webview.PostWebMessageAsString(PWSTR(message.as_ptr() as *mut u16));
                }
            }

            LRESULT(0)
        }
        WM_SETFOCUS => {
            call(|callbacks| callbacks.focus_in);
            LRESULT(0)
        }
        WM_KILLFOCUS => {
            call(|callbacks| callbacks.focus_out);
            LRESULT(0)
        }
        WM_WINDOWPOSCHANGING => {
            // WebView2 clears the topmost style of the host window while attaching its controller.
            // A window that asked to stay on top keeps its place: any z-order change that tries to
            // drop it is rewritten before Windows applies the placement. set_topmost(false) turns
            // the stored flag off before calling SetWindowPos, so removing it still works.
            if with(|window| window.topmost).unwrap_or(false) && lparam.0 != 0 {
                // SAFETY: Windows passes a live WINDOWPOS for this message.
                unsafe {
                    let position = &mut *(lparam.0 as *mut WINDOWPOS);

                    if position.flags.0 & SWP_NOZORDER.0 == 0 {
                        position.hwndInsertAfter = HWND_TOPMOST;
                    }
                }
            }

            DefWindowProcW(hwnd, message, wparam, lparam)
        }
        WM_WINDOWPOSCHANGED => DefWindowProcW(hwnd, message, wparam, lparam),
        WM_GETMINMAXINFO => {
            // SAFETY: the system passes a MINMAXINFO for this message.
            let limits = unsafe { &mut *(lparam.0 as *mut MINMAXINFO) };
            let dpi = unsafe { windows::Win32::UI::HiDpi::GetDpiForWindow(hwnd) };
            let dpi = if dpi == 0 { 96 } else { dpi };

            with(|window| {
                // The managed side works in 96-DPI logical units; the system wants pixels.
                let scale = |value: c_int| ((value as i64 * dpi as i64 + 48) / 96) as i32;

                if window.minimum.0 > 0 {
                    limits.ptMinTrackSize.x = scale(window.minimum.0);
                }
                if window.minimum.1 > 0 {
                    limits.ptMinTrackSize.y = scale(window.minimum.1);
                }
                if window.maximum.0 > 0 {
                    limits.ptMaxTrackSize.x = scale(window.maximum.0).max(scale(window.minimum.0));
                }
                if window.maximum.1 > 0 {
                    limits.ptMaxTrackSize.y = scale(window.maximum.1).max(scale(window.minimum.1));
                }
            });

            LRESULT(0)
        }
        WM_NCCALCSIZE => {
            // Chromeless with the frame kept: the client area covers the whole window, so the title
            // bar the interface draws replaces the native one while the frame stays.
            if with(|window| window.chromeless_keep_frame).unwrap_or(false) {
                if wparam.0 != 0 {
                    // A maximized window is inflated by the frame, so keep it in the work area.
                    // SAFETY: the system passes NCCALCSIZE_PARAMS for this form of the message.
                    unsafe {
                        if IsZoomed(hwnd).as_bool() {
                            let monitor = MonitorFromWindow(hwnd, MONITOR_DEFAULTTONEAREST);
                            let mut info = MONITORINFO {
                                cbSize: std::mem::size_of::<MONITORINFO>() as u32,
                                ..Default::default()
                            };

                            if !monitor.0.is_null() && GetMonitorInfoW(monitor, &mut info).as_bool() {
                                let params = &mut *(lparam.0 as *mut NCCALCSIZE_PARAMS);
                                params.rgrc[0] = info.rcWork;
                            }
                        }
                    }
                }

                return LRESULT(0);
            }

            DefWindowProcW(hwnd, message, wparam, lparam)
        }
        _ => DefWindowProcW(hwnd, message, wparam, lparam),
    }
}

/// The start of a message, cut on a character boundary so a multibyte character cannot split it.
/// Writes one line to the log next to the temporary files; the window has no console. Set
/// `PHOTINO_TRACE` to get the log while debugging.
fn trace(message: &str) {
    use std::io::Write;
    use std::sync::OnceLock;

    static ENABLED: OnceLock<bool> = OnceLock::new();

    if !*ENABLED.get_or_init(|| std::env::var_os("PHOTINO_TRACE").is_some()) {
        return;
    }

    let path = std::env::temp_dir().join("photino-rs.log");

    if let Ok(mut file) = std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(path)
    {
        let _ = writeln!(file, "{}", message);
    }
}

fn mark(label: &str) {
    use std::sync::OnceLock;
    use std::time::Instant;

    static START: OnceLock<Instant> = OnceLock::new();
    let start = START.get_or_init(Instant::now);

    trace(&format!(
        "[{:>5} ms since create, {:>5} ms since launch] {}",
        start.elapsed().as_millis(),
        millis_since_launch(),
        label
    ));
}

/// Milliseconds since this process was created, so the managed side's work shows up too.
pub fn millis_since_launch() -> u128 {
    #[cfg(windows)]
    {
        use windows::Win32::Foundation::FILETIME;
        use windows::Win32::System::Threading::{GetCurrentProcess, GetProcessTimes};

        // SAFETY: both calls only read this process's times.
        unsafe {
            let mut created = FILETIME::default();
            let mut exited = FILETIME::default();
            let mut kernel = FILETIME::default();
            let mut user = FILETIME::default();

            if GetProcessTimes(
                GetCurrentProcess(),
                &mut created,
                &mut exited,
                &mut kernel,
                &mut user,
            )
            .is_ok()
            {
                let start =
                    ((created.dwHighDateTime as u64) << 32 | created.dwLowDateTime as u64) as i64;
                let now = std::time::SystemTime::now()
                    .duration_since(std::time::UNIX_EPOCH)
                    .map(|elapsed| elapsed.as_nanos() as i64)
                    .unwrap_or(0);

                // FILETIME counts 100 ns ticks from 1601; unix time counts from 1970.
                let offset = 116_444_736_000_000_000i64;
                let elapsed = (now / 100 - (start - offset)).max(0);

                return (elapsed / 10_000) as u128;
            }
        }
    }

    0
}

/// Marks an entry point in the timing log, for the export layer.
pub fn trace_export(name: &str) {
    mark(name);
}

/// A managed string argument: `CharSet.Auto` means UTF-16 on Windows, NUL-terminated.
fn wide(value: &str) -> Vec<u16> {
    value.encode_utf16().chain(std::iter::once(0)).collect()
}

/// A string the managed side allocated with `StringToCoTaskMemAuto`, which is UTF-16 here.
fn auto_string(value: *const c_char) -> String {
    if value.is_null() {
        return String::new();
    }

    // SAFETY: the managed side NUL-terminates the string, and it stays alive for this call.
    unsafe { PWSTR(value as *mut u16).to_string() }.unwrap_or_default()
}

/// A string WebView2 allocated, which belongs to the caller and has to be freed here.
fn take_string(value: PWSTR) -> String {
    if value.is_null() {
        return String::new();
    }

    // SAFETY: WebView2 allocated the string and keeps it until this call frees it.
    let text = unsafe { value.to_string() }.unwrap_or_default();

    // SAFETY: WebView2 hands these out with CoTaskMemAlloc, so this is the matching free.
    unsafe { CoTaskMemFree(Some(value.0 as *const c_void)) };

    text
}

/// Replaces one callback the managed side owns. The window keeps them in one slot, so a later
/// registration takes effect for the next event, exactly like the constructor's callbacks.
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
mod browser;
mod dialogs;
mod hotkeys;
mod notifications;
mod resources;
mod shortcuts;
mod tray;
mod webview;
mod window;

pub use browser::{
    attach_browser, claim_loop, create, destroy, ensure_webview2_runtime, prewarm, quit_loop,
    release_browser, run, run_loop, set_webview2_runtime_install_allowed, set_webview2_runtime_path,
    webview2_available, webview2_version,
};
pub use dialogs::{show_message, show_open_file, show_open_folder, show_save_file};
pub use resources::{register_schemes, reply_resource, set_resource_handler};
pub use webview::{
    clear_browser_autofill, execute_script, get_zoom, invoke, navigate_to_string, navigate_to_url,
    send_web_message, set_browser_accelerator_keys, set_context_menu, set_dev_tools,
    open_dev_tools, set_general_autofill, set_grant_browser_permissions, set_page_suspended,
    set_password_autosave, set_reputation_checking, set_status_bar, set_transparent, set_zoom,
    set_zoom_enabled, execute_script_async,
};
pub use window::{
    activate, can_maximize, can_minimize, center, close, focus, get_full_screen, get_maximized,
    get_minimized, get_position, get_resizable, get_size, get_title, get_topmost, get_visible,
    get_window_state, handle, hide, maximize, minimize, monitors, open_external, restore, screen_dpi,
    set_full_screen, set_icon_file, set_max_size, set_maximized, set_min_size, set_minimized,
    set_position, set_resizable, set_size, set_title, set_topmost, set_window_state, show,
    start_dragging, start_resizing,
};

/// What this build and the runtime under it are, for the diagnostics record.
pub fn runtime_details() -> RuntimeDetails {
    let mut detail = String::new();

    detail.push_str(&format!(
        "webview2_runtime={}\n",
        if webview2_available() {
            "installed"
        } else {
            "missing"
        }
    ));

    let dpi = active()
        .map(|_| screen_dpi())
        .unwrap_or(96)
        .max(1);

    detail.push_str(&format!("window_dpi={dpi}\n"));

    RuntimeDetails {
        platform: PLATFORM_WINDOWS,
        os_name: "Windows".to_string(),
        os_version: windows_version(),
        os_arch: std::env::consts::ARCH.to_string(),
        webview_engine: "WebView2".to_string(),
        webview_version: webview2_version(),
        detail,
    }
}

/// The marketing name and build of this Windows, read from the registry key every version keeps.
fn windows_version() -> String {
    use windows::Win32::System::Registry::{
        RegCloseKey, RegOpenKeyExW, RegQueryValueExW, HKEY, HKEY_LOCAL_MACHINE, KEY_READ, REG_SZ,
    };

    fn read(key: HKEY, name: &str) -> String {
        let name = HSTRING::from(name);
        let mut kind = REG_SZ;
        let mut size = 0u32;

        // SAFETY: the value is read twice, first for its size and then into a buffer of that size.
        unsafe {
            if RegQueryValueExW(key, &name, None, Some(&mut kind), None, Some(&mut size))
                != windows::Win32::Foundation::ERROR_SUCCESS
            {
                return String::new();
            }

            let mut buffer = vec![0u8; size as usize];

            if RegQueryValueExW(
                key,
                &name,
                None,
                Some(&mut kind),
                Some(buffer.as_mut_ptr()),
                Some(&mut size),
            ) != windows::Win32::Foundation::ERROR_SUCCESS
            {
                return String::new();
            }

            let units: Vec<u16> = buffer
                .chunks_exact(2)
                .map(|pair| u16::from_le_bytes([pair[0], pair[1]]))
                .take_while(|unit| *unit != 0)
                .collect();

            String::from_utf16_lossy(&units)
        }
    }

    let path = HSTRING::from("SOFTWARE\\Microsoft\\Windows NT\\CurrentVersion");
    let mut key = HKEY::default();

    // SAFETY: reading a key this user can read.
    unsafe {
        if RegOpenKeyExW(
            HKEY_LOCAL_MACHINE,
            &path,
            Some(0),
            KEY_READ,
            &mut key,
        ) != windows::Win32::Foundation::ERROR_SUCCESS
        {
            return String::new();
        }

        let product = read(key, "ProductName");
        let display = read(key, "DisplayVersion");
        let build = read(key, "CurrentBuild");
        let _ = RegCloseKey(key);

        match (product.is_empty(), display.is_empty(), build.is_empty()) {
            (false, false, false) => format!("{product} {display} (build {build})"),
            (false, false, true) => format!("{product} {display}"),
            (false, _, _) => product,
            _ => String::new(),
        }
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

pub fn configure_notifications(app_id: &str, icon: &str, enabled: bool) {
    notifications::configure(app_id, icon, enabled);
}

pub fn show_notification(title: &str, body: &str) {
    let _ = notifications::show_notification_ex(notifications::Notification::plain(title, body));
}

pub fn show_notification_ex(
    title: &str,
    body: &str,
    action: &str,
    button: &str,
    image: &str,
    attribution: &str,
    callback: Option<NotificationCallback>,
) -> bool {
    notifications::show_notification_ex(notifications::Notification {
        id: 0,
        title: title.to_string(),
        body: body.to_string(),
        action: action.to_string(),
        button: button.to_string(),
        input_placeholder: String::new(),
        input_button: String::new(),
        image: image.to_string(),
        attribution: attribution.to_string(),
        callback,
    })
}

#[allow(clippy::too_many_arguments)]
pub fn create_shortcut(
    link: &str,
    target: &str,
    arguments: &str,
    working: &str,
    description: &str,
    app_id: &str,
    icon: &str,
    icon_index: c_int,
) -> bool {
    shortcuts::create(
        link,
        target,
        arguments,
        working,
        description,
        app_id,
        icon,
        icon_index,
    )
}

pub fn shortcut_target(link: &str) -> Option<String> {
    shortcuts::target(link)
}

pub fn shortcut_app_id(link: &str) -> Option<String> {
    shortcuts::app_id(link)
}

// Chromeless drag and resize regions are a Linux mechanism: Windows starts its own move loop from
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
