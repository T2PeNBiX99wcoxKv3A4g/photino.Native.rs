// Windows backend: an HWND and WebView2 behind the same ABI as the other platforms.
//
// This file is the part every other file in the folder shares: the window map, the scope that says
// which window the running code is about, the lookups and callbacks built on top of them, the
// message loop's window procedure, and the re-exports the export layer and the submodules use.

use std::cell::Cell;
use std::collections::HashMap;
use std::ffi::c_int;
use std::sync::atomic::AtomicU64;
use std::sync::Mutex;

use webview2_com::Microsoft::Web::WebView2::Win32::{ICoreWebView2, ICoreWebView2Controller};
use windows::core::{HSTRING, PWSTR};
use windows::Win32::Foundation::*;
use windows::Win32::System::Com::CoTaskMemFree;
use windows::Win32::System::Threading::GetCurrentThreadId;
use windows::Win32::UI::WindowsAndMessaging::*;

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
    /// The last state `WM_SIZE` reported, so a restore is only announced once.
    pub maximized_seen: bool,
    pub minimized_seen: bool,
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
fn call(name: fn(&Callbacks) -> Option<VoidCallback>) {
    if let Some(callback) = callbacks().and_then(|callbacks| name(&callbacks)) {
        // SAFETY: the pointer was stored from a live managed delegate for the process.
        callback();
    }
}

fn closing_allowed() -> bool {
    match callbacks().and_then(|callbacks| callbacks.closing) {
        // The managed side returns 1 to keep the window open and 0 to let it close.
        Some(callback) => callback() == 0,
        None => true,
    }
}

fn on_web_message(message: &str) {
    use std::sync::atomic::{AtomicBool, Ordering};

    static FIRST: AtomicBool = AtomicBool::new(true);

    if FIRST.swap(false, Ordering::Relaxed) {
        mark("first web message");
    }

    if let Some(callback) = callbacks().and_then(|callbacks| callbacks.web_message) {
        // The managed delegate reads this as UTF-16, which is what CharSet.Auto means here.
        let units: Vec<u16> = message.encode_utf16().chain(std::iter::once(0)).collect();

        callback(units.as_ptr() as *const c_char);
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
            let owned_loop = id.and_then(forget).unwrap_or(false);

            if owned_loop {
                PostQuitMessage(0);
            }

            LRESULT(0)
        }
        WM_SIZE => {
            let mut rect = RECT::default();
            let _ = GetClientRect(hwnd, &mut rect);

            if let Some(controller) = controller() {
                let _ = controller.SetBounds(rect);
            }

            if let Some(callback) = callbacks().and_then(|callbacks| callbacks.resized) {
                callback(rect.right - rect.left, rect.bottom - rect.top);
            }

            // Every ordinary resize arrives as SIZE_RESTORED too, so a restore is only announced
            // when the window really left the maximized or minimized state.
            let maximized = wparam.0 as u32 == SIZE_MAXIMIZED;
            let minimized = wparam.0 as u32 == SIZE_MINIMIZED;

            let (was_maximized, was_minimized) = with_mut(|window| {
                let seen = (window.maximized_seen, window.minimized_seen);
                window.maximized_seen = maximized;
                window.minimized_seen = minimized;
                seen
            })
            .unwrap_or((false, false));

            if maximized && !was_maximized {
                call(|callbacks| callbacks.maximized);
            }

            if minimized && !was_minimized {
                call(|callbacks| callbacks.minimized);
            }

            if (was_maximized || was_minimized) && !maximized && !minimized {
                call(|callbacks| callbacks.restored);
            }

            LRESULT(0)
        }
        WM_MOVE => {
            if let Some(callback) = callbacks().and_then(|callbacks| callbacks.moved) {
                let mut rect = RECT::default();
                let _ = GetWindowRect(hwnd, &mut rect);

                callback(rect.left, rect.top);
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
                // SAFETY: the copy above keeps the web view alive for this call.
                unsafe {
                    let _ = webview.PostWebMessageAsString(&HSTRING::from(text.as_str()));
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
        WM_WINDOWPOSCHANGED => DefWindowProcW(hwnd, message, wparam, lparam),
        WM_GETMINMAXINFO => {
            // SAFETY: the system passes a MINMAXINFO for this message.
            let limits = unsafe { &mut *(lparam.0 as *mut MINMAXINFO) };

            with(|window| {
                if window.minimum.0 > 0 {
                    limits.ptMinTrackSize.x = window.minimum.0;
                }
                if window.minimum.1 > 0 {
                    limits.ptMinTrackSize.y = window.minimum.1;
                }
                if window.maximum.0 > 0 {
                    limits.ptMaxTrackSize.x = window.maximum.0.max(window.minimum.0);
                }
                if window.maximum.1 > 0 {
                    limits.ptMaxTrackSize.y = window.maximum.1.max(window.minimum.1);
                }
            });

            LRESULT(0)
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
    attach_browser, create, destroy, prewarm, release_browser, run, set_webview2_runtime_path,
};
pub use dialogs::{show_message, show_open_file, show_open_folder, show_save_file};
pub use resources::{register_schemes, reply_resource, set_resource_handler};
pub use webview::{
    clear_browser_autofill, execute_script, get_zoom, invoke, navigate_to_string, navigate_to_url,
    send_web_message, set_browser_accelerator_keys, set_context_menu, set_dev_tools,
    set_grant_browser_permissions, set_page_suspended, set_transparent, set_zoom,
};
pub use window::{
    center, close, focus, get_full_screen, get_maximized, get_minimized, get_position,
    get_resizable, get_size, get_title, get_topmost, handle, monitors, restore, screen_dpi,
    set_full_screen, set_icon_file, set_max_size, set_maximized, set_min_size, set_minimized,
    set_position, set_resizable, set_size, set_title, set_topmost, start_dragging, start_resizing,
};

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
        title: title.to_string(),
        body: body.to_string(),
        action: action.to_string(),
        button: button.to_string(),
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
