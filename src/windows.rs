// Windows backend: an HWND and WebView2 behind the same ABI as the other platforms.

use std::cell::Cell;
use std::collections::HashMap;
use std::ffi::c_int;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Mutex;

use webview2_com::Microsoft::Web::WebView2::Win32::*;
use webview2_com::{
    ClearBrowsingDataCompletedHandler, CreateCoreWebView2ControllerCompletedHandler,
    CreateCoreWebView2EnvironmentCompletedHandler, TrySuspendCompletedHandler,
};
use windows::core::{Interface, BOOL, HSTRING, PCWSTR, PWSTR};
use windows::Win32::Foundation::*;
use windows::Win32::Graphics::Gdi::{
    EnumDisplayMonitors, GetMonitorInfoW, MonitorFromWindow, HDC, HMONITOR, MONITORINFO,
    MONITORINFOEXW, MONITOR_DEFAULTTONEAREST,
};
use windows::Win32::System::Com::{
    CoInitializeEx, CoTaskMemFree, COINIT_APARTMENTTHREADED, STGM_READ, STGM_SHARE_DENY_NONE,
};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::System::Threading::GetCurrentThreadId;
use windows::Win32::UI::HiDpi::{GetDpiForMonitor, GetDpiForWindow, MDT_EFFECTIVE_DPI};
use windows::Win32::UI::Input::KeyboardAndMouse::{ReleaseCapture, SetFocus};
use windows::Win32::UI::Shell::{SHCreateMemStream, SHCreateStreamOnFileEx};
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
    if let Ok(mut slot) = WAITING.lock() {
        if let Some(waiting) = slot.as_mut() {
            waiting.0.retain(|_, (_, waiting, _)| *waiting != hwnd);
        }
    }

    if let Ok(mut slot) = DEFERRED.lock() {
        if let Some(map) = slot.as_mut() {
            map.retain(|_, deferred| deferred.hwnd != hwnd);
        }
    }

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
            complete_resource(wparam.0 as u64, lparam.0 as *mut WebResourceResponse);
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

/// What the controller needs from the constructor's parameters, owned so the window can be built
/// before the browser is ready.
struct WebViewConfig {
    title: String,
    start_url: Option<String>,
    start_string: Option<String>,
    zoom: c_int,
    dev_tools: bool,
    context_menu: bool,
    transparent: bool,
}

/// What decides whether an existing environment can serve a window: the profile folder, the
/// browser arguments and every scheme the window needs. A second window with the same profile can
/// reuse the environment instead of starting another browser environment.
#[derive(Clone, PartialEq, Eq)]
struct EnvironmentKey {
    folder: String,
    arguments: Option<String>,
    schemes: Vec<String>,
}

impl EnvironmentKey {
    fn from_params(params: &PhotinoInitParams) -> Self {
        Self {
            folder: text(params.temporary_files_path).unwrap_or_default(),
            arguments: text(params.browser_control_init_parameters)
                .filter(|value| !value.is_empty()),
            schemes: scheme_names(params),
        }
    }

    /// Whether an environment started for `self` can serve a window that needs `other`.
    fn serves(&self, other: &Self) -> bool {
        self.folder == other.folder
            && self.arguments == other.arguments
            && other
                .schemes
                .iter()
                .all(|scheme| self.schemes.contains(scheme))
    }
}

/// Starts the browser process for the profile a window will use. Safe to call before any window
/// exists; the constructor then reuses the environment.
pub fn prewarm(params: &PhotinoInitParams) -> bool {
    // SAFETY: the caller runs this on the thread that will pump the message loop. If that thread
    // already uses another COM apartment, the environment would not be usable from the window
    // thread, so leave the normal constructor to start it.
    if unsafe { CoInitializeEx(None, COINIT_APARTMENTTHREADED) }.is_err() {
        return false;
    }

    let key = EnvironmentKey::from_params(params);
    let ready = ENVIRONMENT
        .lock()
        .ok()
        .and_then(|slot| slot.0.as_ref().map(|(known, _)| known.serves(&key)))
        .unwrap_or(false);
    let pending = ENVIRONMENT_PENDING
        .lock()
        .ok()
        .and_then(|slot| slot.clone())
        .is_some_and(|pending| pending.serves(&key));

    if !ready && !pending {
        request_environment(key);
    }

    true
}

/// The environment for one profile. A second window with the same needs reuses it instead of
/// starting another browser environment.
struct EnvironmentSlot(Option<(EnvironmentKey, ICoreWebView2Environment)>);

// SAFETY: the environment is created on the window thread and only ever read there (create() and
// the waiting slot are both driven by the message loop); the mutex is what keeps the handle itself
// from being touched by two threads at once.
unsafe impl Send for EnvironmentSlot {}
unsafe impl Sync for EnvironmentSlot {}

static ENVIRONMENT: Mutex<EnvironmentSlot> = Mutex::new(EnvironmentSlot(None));

/// The environment request that is still starting, so a window created while it runs waits for it
/// instead of starting a second one for the same profile.
static ENVIRONMENT_PENDING: Mutex<Option<EnvironmentKey>> = Mutex::new(None);

/// The fixed-version WebView2 runtime path, set before the window is created.
static RUNTIME_PATH: Mutex<Option<String>> = Mutex::new(None);

/// Remembers the WebView2 runtime a fixed-version deployment ships, which the environment is
/// created with. It only applies to environments created afterwards.
pub fn set_webview2_runtime_path(path: &str) {
    if let Ok(mut slot) = RUNTIME_PATH.lock() {
        *slot = (!path.is_empty()).then(|| path.to_string());
    }
}

/// The windows waiting for the environment. The environment can finish before or after a window
/// exists, so both orders have to work — and a second window can be waiting while the first one is
/// already attached.
struct WaitingSlot(HashMap<u64, (EnvironmentKey, HWND, WebViewConfig)>);

// SAFETY: plain data (a window handle, the startup values) moved between the message loop and the
// environment callback; nothing in it is dereferenced off the window thread.
unsafe impl Send for WaitingSlot {}
unsafe impl Sync for WaitingSlot {}

static WAITING: Mutex<Option<WaitingSlot>> = Mutex::new(None);

/// Starts the browser process. Called before the window is created, so that work overlaps with it.
fn request_environment(key: EnvironmentKey) {
    mark("environment requested");

    let requested = key.clone();
    let folder = key.folder.clone();
    let arguments = key.arguments.clone();
    let schemes = key.schemes.clone();

    if let Ok(mut slot) = ENVIRONMENT_PENDING.lock() {
        *slot = Some(key.clone());
    }

    let handler = CreateCoreWebView2EnvironmentCompletedHandler::create(Box::new(
        move |result, environment| {
            if let Err(error) = &result {
                trace(&format!("environment failed: {:?}", error));
            }

            if let Ok(mut slot) = ENVIRONMENT_PENDING.lock() {
                if slot.as_ref() == Some(&requested) {
                    *slot = None;
                }
            }

            result?;

            mark("environment ready");
            let Some(environment) = environment else {
                trace("environment missing");
                return Ok(());
            };

            if let Ok(mut slot) = ENVIRONMENT.lock() {
                slot.0 = Some((requested.clone(), environment.clone()));
            }

            // Every window this environment can serve is attached now; a window that needs another
            // profile or another scheme stays queued for the request its own constructor started.
            let mut unmatched = HashMap::new();
            let waiting: Vec<(EnvironmentKey, HWND, WebViewConfig)> = WAITING
                .lock()
                .ok()
                .map(|mut slot| {
                    slot.get_or_insert_with(|| WaitingSlot(HashMap::new()))
                        .0
                        .drain()
                        .collect::<Vec<_>>()
                })
                .unwrap_or_default()
                .into_iter()
                .filter_map(|(id, waiting)| {
                    if requested.serves(&waiting.0) {
                        Some(waiting)
                    } else {
                        unmatched.insert(id, waiting);
                        None
                    }
                })
                .collect();

            if let Ok(mut slot) = WAITING.lock() {
                if let Some(waiting) = slot.as_mut() {
                    waiting.0.extend(unmatched);
                }
            }

            for (key, hwnd, config) in waiting {
                create_controller(&environment, hwnd, config, key.schemes);
            }

            Ok(())
        },
    ));

    // SAFETY: this is the entry point for everything above.
    unsafe {
        let folder = HSTRING::from(folder.as_str());
        let runtime = RUNTIME_PATH
            .lock()
            .ok()
            .and_then(|slot| slot.clone())
            .map(HSTRING::from);

        let options = webview2_com::CoreWebView2EnvironmentOptions::default();

        if let Some(arguments) = arguments.filter(|arguments| !arguments.is_empty()) {
            options.set_additional_browser_arguments(arguments);
        }

        // WebView2 refuses a scheme it was not told about, so every one is registered as secure,
        // with an authority component, and readable by any page: a scheme only serves this app.
        if !schemes.is_empty() {
            let mut registrations = Vec::new();

            for scheme in &schemes {
                let registration =
                    webview2_com::CoreWebView2CustomSchemeRegistration::new(scheme.clone());
                registration.set_treat_as_secure(true);
                registration.set_allowed_origins(vec!["*".to_string()]);

                let interface: ICoreWebView2CustomSchemeRegistration = registration.into();
                let _ = interface.SetHasAuthorityComponent(true);

                registrations.push(Some(interface));
            }

            options.set_scheme_registrations(registrations);
        }

        let options: ICoreWebView2EnvironmentOptions = options.into();
        let browser_executable = runtime
            .as_ref()
            .map(|path| PCWSTR::from_raw(path.as_ptr()))
            .unwrap_or_else(PCWSTR::null);

        let result = CreateCoreWebView2EnvironmentWithOptions(
            browser_executable,
            &folder,
            Some(&options),
            &handler,
        );

        if let Err(error) = result {
            trace(&format!(
                "CreateCoreWebView2EnvironmentWithOptions failed: {:?}",
                error
            ));
        }
    }
}

/// The schemes the constructor asked for, lowercased.
fn scheme_names(params: &PhotinoInitParams) -> Vec<String> {
    params
        .custom_scheme_names
        .iter()
        .filter(|name| !name.is_null())
        .filter_map(|name| text(*name))
        .map(|name| name.to_lowercase())
        .collect()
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

/// One scheme request waiting for its answer from managed code.
struct Deferred {
    environment: ICoreWebView2Environment,
    args: ICoreWebView2WebResourceRequestedEventArgs,
    deferral: ICoreWebView2Deferral,
    /// The window the request came from: the answer is completed on its thread, and the managed
    /// side names no window when it replies.
    hwnd: HWND,
}

// SAFETY: the map and its objects are only touched on the window's thread — the handler and the
// posted reply both run there — and the mutex keeps the map itself sound.
unsafe impl Send for Deferred {}

static DEFERRED: Mutex<Option<std::collections::HashMap<u64, Deferred>>> = Mutex::new(None);

/// Frees what managed code allocated: `AllocCoTaskMem` on that side is `CoTaskMemAlloc` here.
unsafe fn free_managed(pointer: *mut c_void) {
    CoTaskMemFree(Some(pointer as *const c_void));
}

/// Turns the record managed code returned into a WebView2 response, streaming a file when the
/// answer names one, and completes the deferral that held the request.
fn finish(
    environment: &ICoreWebView2Environment,
    args: &ICoreWebView2WebResourceRequestedEventArgs,
    answer: *mut WebResourceResponse,
    deferral: Option<&ICoreWebView2Deferral>,
) {
    // SAFETY: the managed side allocated every pointer for exactly one read, and the allocator it
    // used is the one this frees with.
    let Some(answer) = (unsafe { take_answer(answer, auto_string, free_managed) }) else {
        if let Some(deferral) = deferral {
            unsafe {
                let _ = deferral.Complete();
            }
        }

        return;
    };

    let mut headers = String::new();

    if !answer.content_type.is_empty()
        && !answer
            .headers
            .to_ascii_lowercase()
            .contains("content-type:")
    {
        headers.push_str(&format!("Content-Type: {}\r\n", answer.content_type));
    }

    if !answer.headers.is_empty() {
        headers.push_str(&answer.headers);

        if !headers.ends_with("\r\n") {
            headers.push_str("\r\n");
        }
    }

    // A file is handed to WebView2 as a stream over the file, so a large download never passes
    // through this process's heap.
    let file_stream = answer.file.as_deref().and_then(|path| {
        // SAFETY: opening a readable stream over a file the app named.
        unsafe {
            SHCreateStreamOnFileEx(
                &HSTRING::from(path),
                STGM_READ.0 | STGM_SHARE_DENY_NONE.0,
                0,
                false,
                None,
            )
            .ok()
        }
    });

    if answer.file.is_some() && file_stream.is_none() {
        trace(&format!("resource: could not open {:?}", answer.file));
    }

    if !headers.to_ascii_lowercase().contains("content-length:") && answer.file.is_none() {
        headers.push_str(&format!("Content-Length: {}\r\n", answer.body.len()));
    }

    trace(&format!(
        "reply status {} headers {:?}",
        answer.status, headers
    ));

    // SAFETY: the body outlives the stream, which copies nothing until it is read.
    let stream = file_stream.or_else(|| unsafe { SHCreateMemStream(Some(&answer.body)) });

    if let Some(stream) = stream {
        // SAFETY: the environment and args belong to this request; the response is set before the
        // deferral completes.
        unsafe {
            if let Ok(response) = environment.CreateWebResourceResponse(
                &stream,
                answer.status,
                &HSTRING::from(reason_phrase(answer.status)),
                &HSTRING::from(headers),
            ) {
                let _ = args.SetResponse(&response);
            }
        }
    }

    if let Some(deferral) = deferral {
        // SAFETY: this is the deferral the request was held with.
        unsafe {
            let _ = deferral.Complete();
        }
    }
}

/// The answer to a request that was left open: set it on the window thread, where WebView2 expects
/// it, and complete the request there.
pub fn reply_resource(id: u64, answer: *mut WebResourceResponse) {
    // The managed side names no window when it answers, so the request says which one it came from.
    let owner = DEFERRED.lock().ok().and_then(|slot| {
        slot.as_ref()
            .and_then(|map| map.get(&id))
            .map(|deferred| deferred.hwnd)
    });

    let Some(hwnd) = hwnd().or(owner) else {
        // SAFETY: nothing will read the answer, so it is just freed.
        unsafe { free_answer(answer, free_managed) };
        return;
    };

    // SAFETY: only reads the thread that owns the handle.
    if unsafe { GetWindowThreadProcessId(hwnd, None) == GetCurrentThreadId() } {
        complete_resource(id, answer);
        return;
    }

    // SAFETY: the window procedure frees the pointer, which came from managed code with
    // CoTaskMemAlloc and stays valid until it does.
    unsafe {
        if PostMessageW(
            Some(hwnd),
            WM_RESOURCE_REPLY,
            WPARAM(id as usize),
            LPARAM(answer as isize),
        )
        .is_err()
        {
            free_answer(answer, free_managed);
        }
    }
}

/// Runs on the window thread: takes the waiting request and answers it.
pub(super) fn complete_resource(id: u64, answer: *mut WebResourceResponse) {
    let deferred = DEFERRED
        .lock()
        .ok()
        .and_then(|mut slot| slot.as_mut().and_then(|map| map.remove(&id)));

    let Some(deferred) = deferred else {
        // SAFETY: the request is gone, so the answer is only freed.
        unsafe { free_answer(answer, free_managed) };
        return;
    };

    finish(
        &deferred.environment,
        &deferred.args,
        answer,
        Some(&deferred.deferral),
    );
}

/// The reason phrase for the status codes an app is likely to answer with.
fn reason_phrase(status: i32) -> &'static str {
    match status {
        200 => "OK",
        201 => "Created",
        204 => "No Content",
        206 => "Partial Content",
        301 => "Moved Permanently",
        302 => "Found",
        304 => "Not Modified",
        400 => "Bad Request",
        401 => "Unauthorized",
        403 => "Forbidden",
        404 => "Not Found",
        405 => "Method Not Allowed",
        409 => "Conflict",
        416 => "Range Not Satisfiable",
        500 => "Internal Server Error",
        503 => "Service Unavailable",
        _ => "",
    }
}

/// Answers one scheme request from managed code and hands the result back to WebView2.
fn serve_resource(
    id: Option<u64>,
    environment: &ICoreWebView2Environment,
    args: &ICoreWebView2WebResourceRequestedEventArgs,
) {
    trace("resource requested");
    // SAFETY: the request and its strings are alive for the length of this callback.
    unsafe {
        let Ok(request) = args.Request() else {
            return;
        };

        let mut uri_raw = PWSTR::null();
        let uri = if request.Uri(&mut uri_raw).is_ok() {
            take_string(uri_raw)
        } else {
            String::new()
        };

        let mut method_raw = PWSTR::null();
        let method = if request.Method(&mut method_raw).is_ok() {
            take_string(method_raw)
        } else {
            String::new()
        };

        trace(&format!("resource {method} {uri}"));
        let mut header_text = String::new();

        if let Ok(headers) = request.Headers() {
            if let Ok(iterator) = headers.GetIterator() {
                let mut current = BOOL(1);

                while current.as_bool() {
                    let mut name = PWSTR::null();
                    let mut value = PWSTR::null();

                    if iterator.GetCurrentHeader(&mut name, &mut value).is_ok() {
                        header_text.push_str(&take_string(name));
                        header_text.push_str(": ");
                        header_text.push_str(&take_string(value));
                        header_text.push_str("\r\n");
                    }

                    let mut next = BOOL(0);

                    if iterator.MoveNext(&mut next).is_err() || !next.as_bool() {
                        break;
                    }

                    current = next;
                }
            }
        }

        let mut body = Vec::new();

        if let Ok(content) = request.Content() {
            let mut chunk = [0u8; 16384];

            loop {
                let mut read = 0u32;

                if content
                    .Read(
                        chunk.as_mut_ptr().cast(),
                        chunk.len() as u32,
                        Some(&mut read),
                    )
                    .is_err()
                    || read == 0
                {
                    break;
                }

                body.extend_from_slice(&chunk[..read as usize]);
            }
        }

        // The request belongs to the window whose page asked, not to whichever window exists.
        let (handler, legacy) = match id {
            Some(id) => {
                let windows = WINDOWS.lock().ok();
                let windows = windows.as_ref().and_then(|slot| slot.as_ref());

                match windows.and_then(|windows| windows.get(&id)) {
                    Some(window) => (window.0.resource_handler, window.0.legacy_handler),
                    None => (None, None),
                }
            }
            None => (None, None),
        };

        trace(&format!(
            "resource handler installed: {}",
            handler.is_some() || legacy.is_some()
        ));

        let Some(handler) = handler else {
            let Some(legacy) = legacy else {
                return;
            };

            let uri_c = wide(&uri);
            let headers_c = wide(&header_text);

            let answer = legacy(
                uri_c.as_ptr() as *const c_char,
                headers_c.as_ptr() as *const c_char,
            );
            finish(environment, args, answer, None);

            return;
        };

        let uri_c = wide(&uri);
        let method_c = wide(&method);
        let headers_c = wide(&header_text);

        let id = next_resource_id();

        let answer = handler(
            id,
            uri_c.as_ptr() as *const c_char,
            method_c.as_ptr() as *const c_char,
            headers_c.as_ptr() as *const c_char,
            body.as_ptr(),
            body.len(),
        );

        if answer.is_null() {
            // The managed side answers later, so the request is held open until it does.
            // SAFETY: the deferral belongs to this event, and the args stay valid while it is held.
            match args.GetDeferral() {
                Ok(deferral) => {
                    if let Ok(mut slot) = DEFERRED.lock() {
                        slot.get_or_insert_with(std::collections::HashMap::new)
                            .insert(
                                id,
                                Deferred {
                                    environment: environment.clone(),
                                    args: args.clone(),
                                    deferral,
                                    hwnd: hwnd().unwrap_or_default(),
                                },
                            );
                    }
                }
                Err(error) => trace(&format!("resource: no deferral ({error:?})")),
            }

            return;
        }

        trace(&format!("resource answer {:?}", answer));
        finish(environment, args, answer, None);
    }
}

/// Puts the page's shim in place and answers the managed side over WebView2's channel.
fn create_controller(
    environment: &ICoreWebView2Environment,
    hwnd: HWND,
    config: WebViewConfig,
    schemes: Vec<String>,
) {
    let WebViewConfig {
        title,
        start_url,
        start_string,
        zoom,
        dev_tools,
        context_menu,
        transparent,
    } = config;

    let environment = environment.clone();
    let controller_environment = environment.clone();

    // The completion handler runs after other windows may have been created, so the id is resolved
    // from the handle and re-established for the whole callback.
    let id = id_of(hwnd);

    let controller_handler = CreateCoreWebView2ControllerCompletedHandler::create(Box::new(
        move |result, controller| {
            let _scope = id.map(scope_id);

            if let Err(error) = &result {
                trace(&format!("controller failed: {:?}", error));
            }

            result?;

            mark("controller ready, navigated");
            let Some(controller) = controller else {
                trace("controller missing");
                return Ok(());
            };

            // SAFETY: both objects are live for the length of this callback.
            unsafe {
                let mut client = RECT::default();
                let _ = GetClientRect(hwnd, &mut client);
                let _ = controller.SetBounds(client);
                // SAFETY: same as above.\n                let _ = unsafe { controller.SetIsVisible(true) };

                let webview = controller.CoreWebView2()?;

                if let Ok(settings) = webview.Settings() {
                    let _ = settings.SetAreDevToolsEnabled(dev_tools);
                    let _ = settings.SetAreDefaultScriptDialogsEnabled(true);
                    let _ = settings.SetIsScriptEnabled(true);
                    let _ = settings.SetIsWebMessageEnabled(true);
                    let _ = settings.SetAreDefaultContextMenusEnabled(context_menu);
                }

                if transparent {
                    if let Ok(controller2) = controller.cast::<ICoreWebView2Controller2>() {
                        let _ = controller2.SetDefaultBackgroundColor(COREWEBVIEW2_COLOR {
                            A: 0,
                            R: 0,
                            G: 0,
                            B: 0,
                        });
                    }
                }

                if zoom > 0 {
                    if let Ok(controller3) = controller.cast::<ICoreWebView2Controller3>() {
                        let _ = controller3.SetZoomFactor(zoom as f64 / 100.0);
                    }
                }

                for scheme in &schemes {
                    let filter = HSTRING::from(format!("{scheme}://*/*"));
                    let added = webview.AddWebResourceRequestedFilter(
                        &filter,
                        COREWEBVIEW2_WEB_RESOURCE_CONTEXT_ALL,
                    );
                    trace(&format!("filter {scheme} -> {:?}", added));
                }

                if !schemes.is_empty() {
                    let mut resource_token = Default::default();
                    let served = environment.clone();
                    let resource_handler = webview2_com::WebResourceRequestedEventHandler::create(
                        Box::new(move |_sender, args| {
                            let _scope = id.map(scope_id);

                            if let Some(args) = args {
                                serve_resource(id, &served, &args);
                            }

                            Ok(())
                        }),
                    );
                    let registered =
                        webview.add_WebResourceRequested(&resource_handler, &mut resource_token);
                    trace(&format!("resource handler -> {:?}", registered));
                }

                let bridge = HSTRING::from(
                "window.external = {\
                    sendMessage: function(message) { window.chrome.webview.postMessage(message); },\
                    receiveMessage: function(callback) { window.chrome.webview.addEventListener('message', function(e) { callback(e.data); }); }\
                 };",
            );
                let _ = webview.AddScriptToExecuteOnDocumentCreated(&bridge, None);

                let mut token = Default::default();
                let message_handler = webview2_com::WebMessageReceivedEventHandler::create(
                    Box::new(move |_sender, args| {
                        let _scope = id.map(scope_id);

                        if let Some(args) = args {
                            let mut raw = PWSTR::null();
                            if args.TryGetWebMessageAsString(&mut raw).is_ok() {
                                on_web_message(&take_string(raw));
                            }
                        }
                        Ok(())
                    }),
                );
                let _ = webview.add_WebMessageReceived(&message_handler, &mut token);

                if let Some(url) = start_url.as_deref() {
                    let navigated = webview.Navigate(&HSTRING::from(url));
                    trace(&format!("navigate {url} -> {:?}", navigated.map(|_| ())));
                } else if let Some(html) = start_string.as_deref() {
                    let _ = webview.NavigateToString(&HSTRING::from(html));
                }

                with_mut(|window| {
                    window.webview = Some(webview);
                    window.controller = Some(controller);
                    window.title = title;
                });
            }

            Ok(())
        },
    ));

    // SAFETY: the controller is created on this thread, which owns the window.
    unsafe {
        let _ = controller_environment.CreateCoreWebView2Controller(hwnd, &controller_handler);
    }
}

/// Hands the window over: straight to a ready environment, or to whichever one arrives next.
fn attach_webview(params: &PhotinoInitParams, hwnd: HWND) {
    let key = EnvironmentKey::from_params(params);

    let config = WebViewConfig {
        title: text(params.title).unwrap_or_default(),
        start_url: text(params.start_url),
        start_string: text(params.start_string),
        zoom: params.zoom,
        dev_tools: params.dev_tools_enabled != 0,
        context_menu: params.context_menu_enabled != 0,
        transparent: params.transparent != 0,
    };

    let environment = ENVIRONMENT.lock().ok().and_then(|slot| {
        slot.0
            .as_ref()
            .filter(|(known, _)| known.serves(&key))
            .map(|(_, environment)| environment.clone())
    });

    if let Some(environment) = environment {
        create_controller(&environment, hwnd, config, scheme_names(params));
    } else if let (Some(id), Ok(mut slot)) = (id_of(hwnd), WAITING.lock()) {
        slot.get_or_insert_with(|| WaitingSlot(HashMap::new()))
            .0
            .insert(id, (key, hwnd, config));
    }
}

pub fn create(params: &PhotinoInitParams) -> u64 {
    mark("create: entry");

    let id = NEXT_ID.fetch_add(1, Ordering::Relaxed);

    // SAFETY: the caller runs this on the thread that will pump the message loop.
    unsafe {
        let _ = CoInitializeEx(None, COINIT_APARTMENTTHREADED);

        // The window does not exist yet, but everything below is about it; `center()` and the
        // browser attachment both find it through the scope.
        let _scope = scope_id(id);

        if let Ok(mut guard) = CALLBACKS.lock() {
            guard.get_or_insert_with(HashMap::new).insert(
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

        let instance = GetModuleHandleW(None).unwrap_or_default();

        let class = windows::core::w!("PhotinoNativeRs");
        let cursor = LoadCursorW(None, IDC_ARROW).unwrap_or_default();

        let definition = WNDCLASSEXW {
            cbSize: std::mem::size_of::<WNDCLASSEXW>() as u32,
            style: CS_HREDRAW | CS_VREDRAW,
            lpfnWndProc: Some(wnd_proc),
            hInstance: instance.into(),
            hCursor: cursor,
            lpszClassName: class,
            ..Default::default()
        };

        // The class is process-wide, so a second window only needs the first registration.
        static CLASS: std::sync::OnceLock<()> = std::sync::OnceLock::new();
        CLASS.get_or_init(|| {
            RegisterClassExW(&definition);
        });
        mark("create: class registered");

        // The browser process takes the longest, so it is started before the window is built and
        // its startup overlaps with the window's. The controller is attached once both are ready.
        // A later window with the same profile and schemes reuses the environment.
        let key = EnvironmentKey::from_params(params);
        let ready = ENVIRONMENT
            .lock()
            .ok()
            .and_then(|slot| slot.0.as_ref().map(|(known, _)| known.serves(&key)))
            .unwrap_or(false);
        let pending = ENVIRONMENT_PENDING
            .lock()
            .ok()
            .and_then(|slot| slot.clone())
            .is_some_and(|pending| pending.serves(&key));

        if ready || pending {
            mark("create: environment reused");
        } else {
            request_environment(key);
            mark("create: environment requested");
        }

        // The window's own setting applies until the managed side configures notifications.
        notifications::seed(params.notifications_enabled != 0);

        let title = text(params.title).unwrap_or_else(|| "Photino".into());
        let app_id = text(params.notification_registration_id)
            .filter(|id| !id.is_empty())
            .unwrap_or_else(|| title.clone());
        let width = if params.use_os_default_size != 0 {
            800
        } else {
            params.width.max(1)
        };
        let height = if params.use_os_default_size != 0 {
            600
        } else {
            params.height.max(1)
        };

        let fullscreen = params.full_screen != 0;
        let windowed_style = if params.chromeless != 0 {
            WS_POPUP
        } else {
            WS_OVERLAPPEDWINDOW
        };
        let style = if fullscreen { WS_POPUP } else { windowed_style };

        let extended = if params.transparent != 0 {
            WS_EX_LAYERED
        } else {
            WINDOW_EX_STYLE::default()
        };

        let hwnd = CreateWindowExW(
            extended,
            class,
            &HSTRING::from(title.as_str()),
            style,
            params.left,
            params.top,
            width,
            height,
            None,
            None,
            None,
            None,
        );

        mark("window created");
        let Ok(hwnd) = hwnd else {
            trace("create: CreateWindowExW failed");

            if let Ok(mut slot) = CALLBACKS.lock() {
                if let Some(map) = slot.as_mut() {
                    map.remove(&id);
                }
            }

            return 0;
        };

        let _ = SetWindowLongPtrW(hwnd, GWLP_USERDATA, id as isize);

        if let Ok(mut slot) = WINDOWS.lock() {
            slot.get_or_insert_with(HashMap::new).insert(
                id,
                Shared(Window {
                    hwnd,
                    webview: None,
                    controller: None,
                    title,
                    resource_handler: None,
                    legacy_handler: params.custom_scheme_handler,
                    minimum: (params.min_width, params.min_height),
                    maximum: (params.max_width, params.max_height),
                    app_id,
                    icon: text(params.window_icon_file),
                    fullscreen,
                    windowed_style,
                    windowed_rect: RECT {
                        left: params.left,
                        top: params.top,
                        right: params.left + width,
                        bottom: params.top + height,
                    },
                    maximized_seen: params.maximized != 0,
                    minimized_seen: params.minimized != 0,
                    owns_loop: false,
                }),
            );
        }

        if fullscreen {
            cover_monitor(hwnd);
            mark("create: full screen");
        } else if params.center_on_initialize != 0 {
            center();
            mark("create: centered");
        }

        // The controller is asked for before the window is shown, so the browser's startup and the
        // window's first paint overlap instead of queueing.
        attach_webview(params, hwnd);
        mark("create: attached");

        if params.maximized != 0 {
            let _ = ShowWindow(hwnd, SW_MAXIMIZE);
        }

        if params.minimized != 0 {
            let _ = ShowWindow(hwnd, SW_MINIMIZE);
        }

        let _ = ShowWindow(hwnd, SW_SHOW);
        mark("create: shown");
    }

    // A tray icon or a hot key asked for while the app was starting can be set up now.
    tray::build_pending();
    hotkeys::apply_pending();

    id
}

pub fn destroy() {
    if let Some(hwnd) = hwnd() {
        // SAFETY: the handle belongs to this thread's window.
        unsafe {
            let _ = DestroyWindow(hwnd);
        }
    }
}

pub fn run() {
    // The window that pumps the loop owns it: the process ends when that window is destroyed, and
    // closing any other window only closes that window.
    if let Some(id) = active() {
        if let Ok(mut slot) = WINDOWS.lock() {
            if let Some(window) = slot.as_mut().and_then(|map| map.get_mut(&id)) {
                window.0.owns_loop = true;
            }
        }
    }

    // SAFETY: the standard message loop for the windows created above.
    unsafe {
        let mut message = MSG::default();

        trace("run: loop");
        while GetMessageW(&mut message, None, 0, 0).as_bool() {
            let _ = TranslateMessage(&message);
            DispatchMessageW(&message);
        }

        trace("run: loop ended");
    }
}

pub fn navigate_to_url(url: &str) {
    let Some(webview) = webview() else {
        return;
    };

    // SAFETY: the copy above keeps the web view alive for this call.
    unsafe {
        let _ = webview.Navigate(&HSTRING::from(url));
    }
}

pub fn navigate_to_string(content: &str) {
    let Some(webview) = webview() else {
        return;
    };

    // SAFETY: same as above.
    unsafe {
        let _ = webview.NavigateToString(&HSTRING::from(content));
    }
}

/// Freezes the page while the window is out of sight, or lets it run again. A frozen WebView2 keeps
/// the page and gives back its renderer memory; resuming needs no reload.
pub fn set_page_suspended(suspended: bool) -> u8 {
    let Some(controller) = controller() else {
        return 0;
    };
    let Some(webview) = webview() else {
        return 0;
    };
    let Ok(webview) = webview.cast::<ICoreWebView2_3>() else {
        return 0;
    };

    if suspended {
        // WebView2 only suspends a web view that is not visible; a hidden window does not tell it.
        // SAFETY: the controller is alive for the call.
        let _ = unsafe { controller.SetIsVisible(false) };

        let handler = TrySuspendCompletedHandler::create(Box::new(|_, _| Ok(())));

        // SAFETY: the web view is alive for the call; WebView2 keeps the handler until it answers.
        match unsafe { webview.TrySuspend(&handler) } {
            Ok(()) => 1,
            Err(_) => {
                // Nothing was suspended, so the view has to stay visible for the next show.
                // SAFETY: same as above.
                let _ = unsafe { controller.SetIsVisible(true) };
                0
            }
        }
    } else {
        // SAFETY: same as above.
        let resumed = unsafe { webview.Resume().is_ok() };
        // SAFETY: same as above.
        let _ = unsafe { controller.SetIsVisible(true) };
        u8::from(resumed)
    }
}

pub fn send_web_message(message: &str) {
    let Some(hwnd) = hwnd() else {
        return;
    };

    // SAFETY: the thread check only reads state of this thread and the window's owner.
    unsafe {
        if GetWindowThreadProcessId(hwnd, None) == GetCurrentThreadId() {
            if let Some(webview) = webview() {
                let _ = webview.PostWebMessageAsString(&HSTRING::from(message));
            }
            return;
        }

        let boxed = Box::into_raw(Box::new(message.to_string()));
        let _ = PostMessageW(
            Some(hwnd),
            WM_SEND_MESSAGE,
            WPARAM(0),
            LPARAM(boxed as isize),
        );
    }
}

pub fn execute_script(script: &str) -> bool {
    let Some(webview) = webview() else {
        return false;
    };

    // SAFETY: the copy above keeps the web view alive for this call.
    unsafe { webview.ExecuteScript(&HSTRING::from(script), None).is_ok() }
}

pub fn invoke(action: Action) {
    trace("invoke: enter");

    // Both calls only read the current thread and the window's owner, so the lock is released
    // before anything waits: the work itself needs the same lock.
    let Some((hwnd, on_window_thread)) = with(|window| unsafe {
        (
            window.hwnd,
            GetWindowThreadProcessId(window.hwnd, None) == GetCurrentThreadId(),
        )
    }) else {
        trace("invoke: no window");
        return;
    };

    trace(&format!(
        "invoke: hwnd {:?} direct={}",
        hwnd, on_window_thread
    ));

    if on_window_thread {
        action();
        trace("invoke: done direct");
        return;
    }

    let (sender, receiver) = std::sync::mpsc::channel();
    let id = INVOKE_NEXT.fetch_add(1, std::sync::atomic::Ordering::Relaxed);

    if let Ok(mut waiters) = INVOKE_WAITERS.lock() {
        waiters.insert(id, sender);
    }

    // On the window's own thread the work is simply done; from another thread it is posted and
    // waited for, which is also what keeps the caller's delegate alive while it runs.
    unsafe {
        let _ = PostMessageW(
            Some(hwnd),
            WM_INVOKE,
            WPARAM(action as usize),
            LPARAM(id as isize),
        );
    }

    let _ = receiver.recv();
}

pub fn set_title(title: &str) {
    with_mut(|window| window.title = title.to_string());

    if let Some(hwnd) = hwnd() {
        // SAFETY: setting the caption of a live window.
        unsafe {
            let _ = SetWindowTextW(hwnd, &HSTRING::from(title));
        }
    }
}

pub fn get_title() -> String {
    with(|window| window.title.clone()).unwrap_or_default()
}

pub fn set_size(width: c_int, height: c_int) {
    if let Some(hwnd) = hwnd() {
        // SAFETY: resizing this window.
        unsafe {
            let _ = SetWindowPos(hwnd, None, 0, 0, width, height, SWP_NOMOVE | SWP_NOZORDER);
        }
    }
}

pub fn set_min_size(width: c_int, height: c_int) {
    with_mut(|window| window.minimum = (width, height));

    // The new limit only takes effect on the next resize, so the window is asked to reconsider.
    if let Some(hwnd) = hwnd() {
        // SAFETY: reading and resizing this window.
        unsafe {
            let mut rect = RECT::default();
            let _ = GetWindowRect(hwnd, &mut rect);
            let _ = SetWindowPos(
                hwnd,
                None,
                0,
                0,
                (rect.right - rect.left).max(width),
                (rect.bottom - rect.top).max(height),
                SWP_NOMOVE | SWP_NOZORDER | SWP_NOACTIVATE,
            );
        }
    }
}

pub fn set_max_size(width: c_int, height: c_int) {
    with_mut(|window| window.maximum = (width, height));

    // A window that is already larger than the new limit has to be brought back under it.
    let (current_width, current_height) = get_size();
    let target_width = if width > 0 {
        current_width.min(width)
    } else {
        current_width
    };
    let target_height = if height > 0 {
        current_height.min(height)
    } else {
        current_height
    };

    if (target_width, target_height) != (current_width, current_height) {
        set_size(target_width, target_height);
    }
}

pub fn set_position(x: c_int, y: c_int) {
    if let Some(hwnd) = hwnd() {
        // SAFETY: moving this window.
        unsafe {
            let _ = SetWindowPos(hwnd, None, x, y, 0, 0, SWP_NOSIZE | SWP_NOZORDER);
        }
    }
}

pub fn get_size() -> (c_int, c_int) {
    match hwnd() {
        // SAFETY: reading this window's rectangle.
        Some(hwnd) => unsafe {
            let mut rect = RECT::default();
            let _ = GetWindowRect(hwnd, &mut rect);
            (rect.right - rect.left, rect.bottom - rect.top)
        },
        None => (0, 0),
    }
}

pub fn get_position() -> (c_int, c_int) {
    match hwnd() {
        // SAFETY: reading this window's rectangle.
        Some(hwnd) => unsafe {
            let mut rect = RECT::default();
            let _ = GetWindowRect(hwnd, &mut rect);
            (rect.left, rect.top)
        },
        None => (0, 0),
    }
}

pub fn set_resizable(resizable: bool) {
    let Some(hwnd) = hwnd() else {
        return;
    };

    // SAFETY: changing this window's style. The current style is kept, so a chromeless or
    // full-screen window does not grow a title bar when this is called.
    unsafe {
        let current = GetWindowLongPtrW(hwnd, GWL_STYLE) as u32;
        let frame = WS_THICKFRAME.0 | WS_MINIMIZEBOX.0 | WS_MAXIMIZEBOX.0;
        let style = if resizable {
            current | frame
        } else {
            current & !frame
        };

        let _ = SetWindowLongPtrW(hwnd, GWL_STYLE, style as isize);
        let _ = SetWindowPos(
            hwnd,
            None,
            0,
            0,
            0,
            0,
            SWP_NOMOVE | SWP_NOSIZE | SWP_NOZORDER | SWP_FRAMECHANGED,
        );
    }
}

pub fn get_resizable() -> bool {
    match hwnd() {
        // SAFETY: reading this window's style.
        Some(hwnd) => unsafe { GetWindowLongPtrW(hwnd, GWL_STYLE) as u32 & WS_THICKFRAME.0 != 0 },
        None => false,
    }
}

pub fn set_topmost(topmost: bool) {
    if let Some(hwnd) = hwnd() {
        // SAFETY: changing this window's place in the z-order.
        unsafe {
            let _ = SetWindowPos(
                hwnd,
                Some(if topmost {
                    HWND_TOPMOST
                } else {
                    HWND_NOTOPMOST
                }),
                0,
                0,
                0,
                0,
                SWP_NOMOVE | SWP_NOSIZE,
            );
        }
    }
}

pub fn get_topmost() -> bool {
    match hwnd() {
        // SAFETY: reading this window's extended style.
        Some(hwnd) => unsafe { GetWindowLongPtrW(hwnd, GWL_EXSTYLE) as u32 & WS_EX_TOPMOST.0 != 0 },
        None => false,
    }
}

pub fn set_minimized(minimized: bool) {
    if let Some(hwnd) = hwnd() {
        // SAFETY: showing this window in another state.
        unsafe {
            let _ = ShowWindow(hwnd, if minimized { SW_MINIMIZE } else { SW_RESTORE });
        }
    }
}

pub fn get_minimized() -> bool {
    match hwnd() {
        // SAFETY: reading this window's state.
        Some(hwnd) => unsafe { IsIconic(hwnd).as_bool() },
        None => false,
    }
}

pub fn set_maximized(maximized: bool) {
    if let Some(hwnd) = hwnd() {
        // SAFETY: showing this window in another state.
        unsafe {
            let _ = ShowWindow(hwnd, if maximized { SW_MAXIMIZE } else { SW_RESTORE });
        }
    }
}

pub fn get_maximized() -> bool {
    match hwnd() {
        // SAFETY: reading this window's state.
        Some(hwnd) => unsafe { IsZoomed(hwnd).as_bool() },
        None => false,
    }
}

pub fn set_full_screen(full: bool) {
    let Some(hwnd) = hwnd() else {
        return;
    };

    let Some((is_full, style, rect)) = with(|window| {
        (
            window.fullscreen,
            window.windowed_style,
            window.windowed_rect,
        )
    }) else {
        return;
    };

    if is_full == full {
        return;
    }

    // SAFETY: the window is live and these calls change only this window.
    unsafe {
        if full {
            let mut current = RECT::default();
            let _ = GetWindowRect(hwnd, &mut current);
            let current_style = WINDOW_STYLE(GetWindowLongPtrW(hwnd, GWL_STYLE) as u32);

            with_mut(|window| {
                window.fullscreen = true;
                window.windowed_style = current_style;
                window.windowed_rect = current;
            });

            // A borderless popup over the monitor, which is what the managed side expects a
            // full-screen window to be: no title bar and no taskbar over it.
            let style = WINDOW_STYLE((current_style.0 | WS_POPUP.0) & !WS_OVERLAPPEDWINDOW.0);
            let _ = SetWindowLongPtrW(hwnd, GWL_STYLE, style.0 as isize);
            cover_monitor(hwnd);
        } else {
            let _ = SetWindowLongPtrW(hwnd, GWL_STYLE, style.0 as isize);
            let _ = SetWindowPos(
                hwnd,
                Some(HWND_TOP),
                rect.left,
                rect.top,
                rect.right - rect.left,
                rect.bottom - rect.top,
                SWP_FRAMECHANGED | SWP_SHOWWINDOW,
            );

            with_mut(|window| window.fullscreen = false);
        }
    }
}

pub fn get_full_screen() -> bool {
    with(|window| window.fullscreen).unwrap_or(false)
}

/// Stretches the window over the monitor it is on, keeping the frame out of the way.
fn cover_monitor(hwnd: HWND) {
    // SAFETY: reading the monitor around this window and moving the window there.
    unsafe {
        let monitor = MonitorFromWindow(hwnd, MONITOR_DEFAULTTONEAREST);
        let mut info = MONITORINFO {
            cbSize: std::mem::size_of::<MONITORINFO>() as u32,
            ..Default::default()
        };

        if !GetMonitorInfoW(monitor, &mut info).as_bool() {
            return;
        }

        let area = info.rcMonitor;
        let _ = SetWindowPos(
            hwnd,
            Some(HWND_TOP),
            area.left,
            area.top,
            area.right - area.left,
            area.bottom - area.top,
            SWP_FRAMECHANGED,
        );
    }
}

pub fn restore() {
    if let Some(hwnd) = hwnd() {
        // SAFETY: restoring this window.
        unsafe {
            let _ = ShowWindow(hwnd, SW_RESTORE);
        }
    }
}

pub fn close() {
    // Closing is queued instead of done on the spot: a close is usually asked for from inside a
    // WebView2 callback, and destroying the window under that call deadlocks the web view.
    if let Some(hwnd) = hwnd() {
        // SAFETY: posting to this thread's queue.
        unsafe {
            let _ = PostMessageW(Some(hwnd), WM_CLOSE, WPARAM(0), LPARAM(0));
        }
    }
}

pub fn focus() {
    if let Some(hwnd) = hwnd() {
        // SAFETY: bringing this window forward.
        unsafe {
            let _ = SetForegroundWindow(hwnd);
            let _ = SetFocus(Some(hwnd));
        }
    }
}

pub fn set_zoom(zoom: c_int) {
    let Some(controller) = controller() else {
        return;
    };

    // SAFETY: the controller is kept alive by the copy above.
    unsafe {
        if let Ok(controller3) = controller.cast::<ICoreWebView2Controller3>() {
            let _ = controller3.SetZoomFactor(zoom as f64 / 100.0);
        }
    }
}

pub fn get_zoom() -> c_int {
    let Some(controller) = controller() else {
        return 100;
    };

    // SAFETY: same as above.
    unsafe {
        if let Ok(controller3) = controller.cast::<ICoreWebView2Controller3>() {
            let mut factor = 1.0f64;
            if controller3.ZoomFactor(&mut factor).is_ok() {
                return (factor * 100.0) as c_int;
            }
        }
    }

    100
}

pub fn handle() -> *mut c_void {
    hwnd().map(|hwnd| hwnd.0).unwrap_or(std::ptr::null_mut())
}

pub fn screen_dpi() -> u32 {
    // SAFETY: reading the DPI of this window.
    hwnd()
        .map(|hwnd| unsafe { GetDpiForWindow(hwnd) })
        .unwrap_or(96)
}

pub fn set_icon_file(path: &str) {
    let Some(hwnd) = hwnd() else {
        return;
    };

    // SAFETY: loading an icon and setting it on this window.
    unsafe {
        let icon = LoadImageW(
            None,
            &HSTRING::from(path),
            IMAGE_ICON,
            0,
            0,
            LR_LOADFROMFILE | LR_DEFAULTSIZE,
        );

        if let Ok(icon) = icon {
            let _ = SendMessageW(
                hwnd,
                WM_SETICON,
                Some(WPARAM(ICON_BIG as usize)),
                Some(LPARAM(icon.0 as isize)),
            );
        }
    }
}

pub fn set_transparent(transparent: bool) {
    let Some(controller) = controller() else {
        return;
    };

    // SAFETY: the controller is kept alive by the copy above.
    unsafe {
        if let Ok(controller2) = controller.cast::<ICoreWebView2Controller2>() {
            let _ = controller2.SetDefaultBackgroundColor(COREWEBVIEW2_COLOR {
                A: if transparent { 0 } else { 255 },
                R: 255,
                G: 255,
                B: 255,
            });
        }
    }
}

pub fn set_context_menu(enabled: bool) {
    let Some(webview) = webview() else {
        return;
    };

    // SAFETY: the copy above keeps the web view alive for this call.
    unsafe {
        if let Ok(settings) = webview.Settings() {
            let _ = settings.SetAreDefaultContextMenusEnabled(enabled);
        }
    }
}

pub fn set_dev_tools(enabled: bool) {
    let Some(webview) = webview() else {
        return;
    };

    // SAFETY: same as above.
    unsafe {
        if let Ok(settings) = webview.Settings() {
            let _ = settings.SetAreDevToolsEnabled(enabled);
        }
    }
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

pub fn clear_browser_autofill() {
    let Some(webview) = webview() else {
        return;
    };

    // SAFETY: querying the interfaces the profile hides behind, then asking it to drop the autofill
    // data. Both interfaces exist on every WebView2 runtime this ships against.
    unsafe {
        let Ok(webview) = webview.cast::<ICoreWebView2_13>() else {
            return;
        };

        let Ok(profile) = webview.Profile() else {
            return;
        };

        let Ok(profile) = profile.cast::<ICoreWebView2Profile2>() else {
            return;
        };

        let kinds = COREWEBVIEW2_BROWSING_DATA_KINDS_GENERAL_AUTOFILL
            | COREWEBVIEW2_BROWSING_DATA_KINDS_PASSWORD_AUTOSAVE;

        let handler = ClearBrowsingDataCompletedHandler::create(Box::new(|_| Ok(())));

        let _ = profile.ClearBrowsingData(kinds, &handler);
    }
}

pub fn start_dragging() {
    begin_drag(HTCAPTION);
}

pub fn start_resizing(hit_test: c_int) {
    let Some(code) = hit_test_code(hit_test) else {
        return;
    };

    begin_drag(code);
}

/// Hands the window a non-client hit test, which is how Windows starts its own move and resize
/// loops. The mouse is already captured by the page, so the system takes the drag from here.
fn begin_drag(code: u32) {
    let Some(hwnd) = hwnd() else {
        return;
    };

    // SAFETY: releasing this thread's capture and handing the hit test to the window procedure.
    unsafe {
        let _ = ReleaseCapture();
        SendMessageW(
            hwnd,
            WM_NCLBUTTONDOWN,
            Some(WPARAM(code as usize)),
            Some(LPARAM(0)),
        );
    }
}

/// The non-client hit test for each edge of the managed `PhotinoWindowHitTestCode`.
fn hit_test_code(hit_test: c_int) -> Option<u32> {
    Some(match hit_test {
        0 => HTLEFT,
        1 => HTRIGHT,
        2 => HTTOP,
        3 => HTBOTTOM,
        4 => HTTOPLEFT,
        5 => HTTOPRIGHT,
        6 => HTBOTTOMLEFT,
        7 => HTBOTTOMRIGHT,
        _ => return None,
    })
}

pub fn center() {
    let Some(hwnd) = hwnd() else {
        return;
    };

    // SAFETY: reading the window and its monitor, then moving it.
    unsafe {
        let mut rect = RECT::default();
        let _ = GetWindowRect(hwnd, &mut rect);

        let mut info = MONITORINFO {
            cbSize: std::mem::size_of::<MONITORINFO>() as u32,
            ..Default::default()
        };

        let monitor = MonitorFromWindow(hwnd, MONITOR_DEFAULTTONEAREST);

        if GetMonitorInfoW(monitor, &mut info).as_bool() {
            let width = rect.right - rect.left;
            let height = rect.bottom - rect.top;
            let left = info.rcWork.left + (info.rcWork.right - info.rcWork.left - width) / 2;
            let top = info.rcWork.top + (info.rcWork.bottom - info.rcWork.top - height) / 2;

            let _ = SetWindowPos(
                hwnd,
                None,
                left,
                top,
                0,
                0,
                SWP_NOSIZE | SWP_NOZORDER | SWP_NOACTIVATE,
            );
        }
    }
}

pub fn monitors(callback: MonitorsCallback) {
    struct Visit {
        callback: MonitorsCallback,
        stop: bool,
    }

    unsafe extern "system" fn visit_monitor(
        monitor: HMONITOR,
        _dc: HDC,
        _rect: *mut RECT,
        data: LPARAM,
    ) -> BOOL {
        // SAFETY: the data pointer is the Visit owned by monitors() for the length of the call.
        let context = &mut *(data.0 as *mut Visit);

        let mut info = MONITORINFOEXW {
            monitorInfo: MONITORINFO {
                cbSize: std::mem::size_of::<MONITORINFOEXW>() as u32,
                ..Default::default()
            },
            ..Default::default()
        };

        if !GetMonitorInfoW(monitor, &mut info.monitorInfo).as_bool() {
            return TRUE;
        }

        let mut dpi_x = 96u32;
        let mut dpi_y = 96u32;
        let _ = GetDpiForMonitor(monitor, MDT_EFFECTIVE_DPI, &mut dpi_x, &mut dpi_y);

        let area = info.monitorInfo.rcMonitor;
        let work = info.monitorInfo.rcWork;

        let answer = Monitor {
            monitor: [
                area.left,
                area.top,
                area.right - area.left,
                area.bottom - area.top,
            ],
            work: [
                work.left,
                work.top,
                work.right - work.left,
                work.bottom - work.top,
            ],
            scale: dpi_x as f64 / 96.0,
        };

        if (context.callback)(&answer) == 0 {
            context.stop = true;
            return FALSE;
        }

        TRUE
    }

    let mut context = Visit {
        callback,
        stop: false,
    };

    // SAFETY: the enumeration is synchronous and the context outlives it.
    unsafe {
        let _ = EnumDisplayMonitors(
            None,
            None,
            Some(visit_monitor),
            LPARAM(&mut context as *mut Visit as isize),
        );
    }
}

pub fn register_schemes(_names: &[*const c_char; 16], handler: Option<ResourceCallback>) {
    // Windows registers every scheme when the environment is created, which create() does from the
    // same list in the constructor. WebView2 cannot add a scheme to a live environment, so a name
    // that only arrives here cannot be honoured; the handler it carries belongs to this window.
    if let Some(handler) = handler {
        with_mut(|window| window.legacy_handler = Some(handler));
    }
}

/// Stores the handler that answers the active window's scheme requests.
pub fn set_resource_handler(handler: Option<ResourceRequestCallback>) {
    with_mut(|window| window.resource_handler = handler);
}

#[path = "windows/dialogs.rs"]
mod dialogs;

#[path = "windows/hotkeys.rs"]
mod hotkeys;

#[path = "windows/notifications.rs"]
mod notifications;

#[path = "windows/shortcuts.rs"]
mod shortcuts;

#[path = "windows/tray.rs"]
mod tray;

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

pub use dialogs::{show_message, show_open_file, show_open_folder, show_save_file};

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
