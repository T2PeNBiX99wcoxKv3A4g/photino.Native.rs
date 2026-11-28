// Windows backend: an HWND and WebView2 behind the same ABI as the other platforms.

use std::ffi::c_int;
use std::sync::Mutex;

use webview2_com::Microsoft::Web::WebView2::Win32::*;
use webview2_com::{
    CreateCoreWebView2ControllerCompletedHandler, CreateCoreWebView2EnvironmentCompletedHandler,
};
use windows::core::{Interface, BOOL, GUID, HSTRING, PCWSTR, PWSTR};
use windows::Win32::Foundation::*;
use windows::Win32::Graphics::Gdi::{
    EnumDisplayMonitors, GetMonitorInfoW, MonitorFromWindow, HDC, HMONITOR, MONITORINFO,
    MONITORINFOEXW, MONITOR_DEFAULTTONEAREST,
};
use windows::Win32::System::Com::{
    CoCreateInstance, CoInitializeEx, CoTaskMemFree, CLSCTX_INPROC_SERVER, COINIT_APARTMENTTHREADED,
};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::System::Threading::GetCurrentThreadId;
use windows::Win32::UI::HiDpi::{GetDpiForMonitor, GetDpiForWindow, MDT_EFFECTIVE_DPI};
use windows::Win32::UI::Input::KeyboardAndMouse::{ReleaseCapture, SetFocus};
use windows::Win32::UI::Shell::Common::COMDLG_FILTERSPEC;
use windows::Win32::UI::Shell::{
    IFileDialog, IFileOpenDialog, IFileSaveDialog, IModalWindow, IShellItem, IShellItemArray,
    SHCreateItemFromParsingName, FILEOPENDIALOGOPTIONS, FOS_ALLOWMULTISELECT, FOS_FILEMUSTEXIST, FOS_NOCHANGEDIR,
    FOS_PICKFOLDERS, SIGDN_FILESYSPATH,
};
use windows::Win32::UI::WindowsAndMessaging::*;

use crate::*;

pub struct Window {
    pub hwnd: HWND,
    pub webview: Option<ICoreWebView2>,
    pub controller: Option<ICoreWebView2Controller>,
    pub title: String,
    pub minimum: (c_int, c_int),
    pub maximum: (c_int, c_int),
}

/// The window and its WebView2 objects. Every WebView2 call is made on the thread that owns the
/// window, so sharing them between threads is safe as long as that holds.
struct Shared(Window);
unsafe impl Send for Shared {}
unsafe impl Sync for Shared {}

static CURRENT: Mutex<Option<Shared>> = Mutex::new(None);

struct Callbacks {
    closing: Option<ClosingCallback>,
    focus_in: Option<VoidCallback>,
    focus_out: Option<VoidCallback>,
    resized: Option<SizeCallback>,
    moved: Option<SizeCallback>,
    web_message: Option<MessageCallback>,
}

static CALLBACKS: Mutex<Option<Callbacks>> = Mutex::new(None);
static INVOKE_DONE: Mutex<Option<std::sync::mpsc::Sender<()>>> = Mutex::new(None);
const WM_INVOKE: u32 = WM_USER + 2;
const WM_SEND_MESSAGE: u32 = WM_USER + 3;

fn with<R>(work: impl FnOnce(&Window) -> R) -> Option<R> {
    let guard = CURRENT.lock().ok()?;
    guard.as_ref().map(|shared| work(&shared.0))
}

fn with_mut<R>(work: impl FnOnce(&mut Window) -> R) -> Option<R> {
    let mut guard = CURRENT.lock().ok()?;
    guard.as_mut().map(|shared| work(&mut shared.0))
}

/// The window handle, copied out so nothing holds the lock while a Win32 call can send messages
/// back into `wnd_proc` (a move or a resize does, and the lock is not reentrant).
fn hwnd() -> Option<HWND> {
    with(|window| window.hwnd)
}

fn webview() -> Option<ICoreWebView2> {
    with(|window| window.webview.clone()).flatten()
}

fn controller() -> Option<ICoreWebView2Controller> {
    with(|window| window.controller.clone()).flatten()
}

/// Runs the callbacks the managed side handed over, if any were stored for this kind.
fn call(name: fn(&Callbacks) -> Option<usize>) {
    if let Ok(guard) = CALLBACKS.lock() {
        if let Some(callbacks) = guard.as_ref() {
            if let Some(pointer) = name(callbacks) {
                // SAFETY: the pointer was stored from a live managed delegate for the process.
                unsafe { std::mem::transmute::<usize, VoidCallback>(pointer)() };
            }
        }
    }
}

fn closing_allowed() -> bool {
    if let Ok(guard) = CALLBACKS.lock() {
        if let Some(callbacks) = guard.as_ref() {
            if let Some(callback) = callbacks.closing {
                return callback() != 0;
            }
        }
    }

    true
}

fn on_web_message(message: &str) {
    use std::sync::atomic::{AtomicBool, Ordering};

    static FIRST: AtomicBool = AtomicBool::new(true);

    if FIRST.swap(false, Ordering::Relaxed) {
        mark("first web message");
    }

    if let Ok(guard) = CALLBACKS.lock() {
        if let Some(callbacks) = guard.as_ref() {
            if let Some(callback) = callbacks.web_message {
                // The managed delegate reads this as UTF-16, which is what CharSet.Auto means here.
                let units: Vec<u16> = message.encode_utf16().chain(std::iter::once(0)).collect();
                callback(units.as_ptr() as *const c_char);
            }
        }
    }
}

unsafe extern "system" fn wnd_proc(hwnd: HWND, message: u32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
    match message {
        WM_CLOSE => {
            if closing_allowed() {
                let _ = DestroyWindow(hwnd);
            }
            LRESULT(0)
        }
        WM_DESTROY => {
            PostQuitMessage(0);
            LRESULT(0)
        }
        WM_SIZE => {
            let mut rect = RECT::default();
            let _ = GetClientRect(hwnd, &mut rect);

            if let Some(controller) = controller() {
                let _ = controller.SetBounds(rect);
            }

            if let Ok(guard) = CALLBACKS.lock() {
                if let Some(Some(callback)) = guard.as_ref().map(|c| c.resized) {
                    callback(rect.right - rect.left, rect.bottom - rect.top);
                }
            }

            LRESULT(0)
        }
        WM_MOVE => {
            if let Ok(guard) = CALLBACKS.lock() {
                if let Some(Some(callback)) = guard.as_ref().map(|c| c.moved) {
                    let mut rect = RECT::default();
                    let _ = GetWindowRect(hwnd, &mut rect);
                    callback(rect.left, rect.top);
                }
            }
            LRESULT(0)
        }
        WM_INVOKE => {
            // SAFETY: the pointer was posted by invoke() with the caller still waiting.
            unsafe {
                let action: Action = std::mem::transmute(wparam.0);
                action();
            }

            if let Ok(mut slot) = INVOKE_DONE.lock() {
                if let Some(done) = slot.take() {
                    let _ = done.send(());
                }
            }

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
            call(|callbacks| callbacks.focus_in.map(|callback| callback as usize));
            LRESULT(0)
        }
        WM_KILLFOCUS => {
            call(|callbacks| callbacks.focus_out.map(|callback| callback as usize));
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

    if let Ok(mut file) = std::fs::OpenOptions::new().create(true).append(true).open(path) {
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
        use windows::Win32::System::Threading::{GetCurrentProcess, GetProcessTimes};
        use windows::Win32::Foundation::FILETIME;

        // SAFETY: both calls only read this process's times.
        unsafe {
            let mut created = FILETIME::default();
            let mut exited = FILETIME::default();
            let mut kernel = FILETIME::default();
            let mut user = FILETIME::default();

            if GetProcessTimes(GetCurrentProcess(), &mut created, &mut exited, &mut kernel, &mut user).is_ok() {
                let start = ((created.dwHighDateTime as u64) << 32 | created.dwLowDateTime as u64) as i64;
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

/// The environment for a user data folder. A second window in the same process reuses it instead
/// of starting another browser process.
struct EnvironmentSlot(Option<(String, ICoreWebView2Environment)>);
unsafe impl Send for EnvironmentSlot {}
unsafe impl Sync for EnvironmentSlot {}

static ENVIRONMENT: Mutex<EnvironmentSlot> = Mutex::new(EnvironmentSlot(None));

/// The window waiting for the environment. The environment can finish before or after the window
/// exists, so both orders have to work.
struct WaitingSlot(Option<(HWND, WebViewConfig)>);
unsafe impl Send for WaitingSlot {}
unsafe impl Sync for WaitingSlot {}

static WAITING: Mutex<WaitingSlot> = Mutex::new(WaitingSlot(None));

/// Starts the browser process. Called before the window is created, so that work overlaps with it.
fn request_environment(folder: String, arguments: Option<String>) {
    mark("environment requested");

    let requested = folder.clone();
    let handler = CreateCoreWebView2EnvironmentCompletedHandler::create(Box::new(move |result, environment| {
        if let Err(error) = &result {
            trace(&format!("environment failed: {:?}", error));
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

        let waiting = WAITING.lock().ok().and_then(|mut slot| slot.0.take());

        if let Some((hwnd, config)) = waiting {
            create_controller(&environment, hwnd, config);
        }

        Ok(())
    }));

    // SAFETY: this is the entry point for everything above.
    unsafe {
        let folder = HSTRING::from(folder.as_str());

        let options = arguments
            .filter(|arguments| !arguments.is_empty())
            .map(|arguments| {
                let options = webview2_com::CoreWebView2EnvironmentOptions::default();
                options.set_additional_browser_arguments(arguments);

                Into::<ICoreWebView2EnvironmentOptions>::into(options)
            });

        let result = CreateCoreWebView2EnvironmentWithOptions(PCWSTR::null(), &folder, options.as_ref(), &handler);

        if let Err(error) = result {
            trace(&format!("CreateCoreWebView2EnvironmentWithOptions failed: {:?}", error));
        }
    }
}

/// Puts the page's shim in place and answers the managed side over WebView2's channel.
fn create_controller(environment: &ICoreWebView2Environment, hwnd: HWND, config: WebViewConfig) {
    let WebViewConfig {
        title,
        start_url,
        start_string,
        zoom,
        dev_tools,
        context_menu,
        transparent,
    } = config;

    let controller_handler = CreateCoreWebView2ControllerCompletedHandler::create(Box::new(move |result, controller| {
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
            let _ = controller.SetIsVisible(true);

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

            let bridge = HSTRING::from(
                "window.external = {\
                    sendMessage: function(message) { window.chrome.webview.postMessage(message); },\
                    receiveMessage: function(callback) { window.chrome.webview.addEventListener('message', function(e) { callback(e.data); }); }\
                 };",
            );
            let _ = webview.AddScriptToExecuteOnDocumentCreated(&bridge, None);

            let mut token = Default::default();
            let message_handler = webview2_com::WebMessageReceivedEventHandler::create(Box::new(|_sender, args| {
                if let Some(args) = args {
                    let mut raw = PWSTR::null();
                    if args.TryGetWebMessageAsString(&mut raw).is_ok() {
                        let text = raw.to_string().unwrap_or_default();
                        on_web_message(&text);
                    }
                }
                Ok(())
            }));
            let _ = webview.add_WebMessageReceived(&message_handler, &mut token);

            if let Some(url) = start_url.as_deref() {
                let _ = webview.Navigate(&HSTRING::from(url));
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
    }));

    // SAFETY: the controller is created on this thread, which owns the window.
    unsafe {
        let _ = environment.CreateCoreWebView2Controller(hwnd, &controller_handler);
    }
}

/// Hands the window over: straight to a ready environment, or to whichever one arrives next.
fn attach_webview(params: &PhotinoInitParams, hwnd: HWND) {
    let folder = text(params.temporary_files_path).unwrap_or_default();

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
            .filter(|(known, _)| *known == folder)
            .map(|(_, environment)| environment.clone())
    });

    if let Some(environment) = environment {
        create_controller(&environment, hwnd, config);
    } else if let Ok(mut slot) = WAITING.lock() {
        slot.0 = Some((hwnd, config));
    }
}

pub fn create(params: &PhotinoInitParams) -> bool {
    mark("create: entry");

    // SAFETY: the caller runs this on the thread that will pump the message loop.
    unsafe {
        let _ = CoInitializeEx(None, COINIT_APARTMENTTHREADED);

        if let Ok(mut guard) = CALLBACKS.lock() {
            *guard = Some(Callbacks {
                closing: params.closing_handler,
                focus_in: params.focus_in_handler,
                focus_out: params.focus_out_handler,
                resized: params.resized_handler,
                moved: params.moved_handler,
                web_message: params.web_message_received_handler,
            });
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

        RegisterClassExW(&definition);
        mark("create: class registered");

        // The browser process takes the longest, so it is started before the window is built and
        // its startup overlaps with the window's. The controller is attached once both are ready.
        request_environment(
            text(params.temporary_files_path).unwrap_or_default(),
            text(params.browser_control_init_parameters),
        );
        mark("create: environment requested");

        let title = text(params.title).unwrap_or_else(|| "Photino".into());
        let width = if params.use_os_default_size != 0 { 800 } else { params.width.max(1) };
        let height = if params.use_os_default_size != 0 { 600 } else { params.height.max(1) };

        let style = if params.chromeless != 0 || params.full_screen != 0 {
            WS_POPUP
        } else {
            WS_OVERLAPPEDWINDOW
        };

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
            return false;
        };


        if let Ok(mut slot) = CURRENT.lock() {
            *slot = Some(Shared(Window {
                hwnd,
                webview: None,
                controller: None,
                title,
                minimum: (params.min_width, params.min_height),
                maximum: (params.max_width, params.max_height),
            }));
        }

        if params.center_on_initialize != 0 {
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

    true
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
    // SAFETY: the standard message loop for the window created above.
    unsafe {
        let mut message = MSG::default();

        while GetMessageW(&mut message, None, 0, 0).as_bool() {
            let _ = TranslateMessage(&message);
            DispatchMessageW(&message);
        }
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
        let _ = PostMessageW(Some(hwnd), WM_SEND_MESSAGE, WPARAM(0), LPARAM(boxed as isize));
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
    // Both calls only read the current thread and the window's owner, so the lock is released
    // before anything waits: the work itself needs the same lock.
    let Some((hwnd, on_window_thread)) = with(|window| unsafe {
        (
            window.hwnd,
            GetWindowThreadProcessId(window.hwnd, None) == GetCurrentThreadId(),
        )
    }) else {
        return;
    };

    if on_window_thread {
        action();
        return;
    }

    let (sender, receiver) = std::sync::mpsc::channel();

    if let Ok(mut slot) = INVOKE_DONE.lock() {
        *slot = Some(sender);
    }

    // On the window's own thread the work is simply done; from another thread it is posted and
    // waited for, which is also what keeps the caller's delegate alive while it runs.
    unsafe {
        let _ = PostMessageW(Some(hwnd), WM_INVOKE, WPARAM(action as usize), LPARAM(0));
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

    let mut style = WS_OVERLAPPEDWINDOW;

    if resizable {
        style |= WS_THICKFRAME | WS_MAXIMIZEBOX;
    }

    // SAFETY: changing this window's style.
    unsafe {
        let _ = SetWindowLongPtrW(hwnd, GWL_STYLE, style.0 as isize);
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
                Some(if topmost { HWND_TOPMOST } else { HWND_NOTOPMOST }),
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
    if let Some(hwnd) = hwnd() {
        // SAFETY: showing this window in another state.
        unsafe {
            let _ = ShowWindow(hwnd, if full { SW_MAXIMIZE } else { SW_RESTORE });
        }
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
    if let Some(hwnd) = hwnd() {
        // SAFETY: destroying this window.
        unsafe {
            let _ = DestroyWindow(hwnd);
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
    hwnd().map(|hwnd| unsafe { GetDpiForWindow(hwnd) }).unwrap_or(96)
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
            let _ = SendMessageW(hwnd, WM_SETICON, Some(WPARAM(ICON_BIG as usize)), Some(LPARAM(icon.0 as isize)));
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

pub fn start_dragging() {
    let Some(hwnd) = hwnd() else {
        return;
    };

    // SAFETY: handing this window's caption to the system drag loop.
    unsafe {
        let _ = ReleaseCapture();
        SendMessageW(hwnd, WM_NCLBUTTONDOWN, Some(WPARAM(HTCAPTION as usize)), Some(LPARAM(0)));
    }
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

            let _ = SetWindowPos(hwnd, None, left, top, 0, 0, SWP_NOSIZE | SWP_NOZORDER | SWP_NOACTIVATE);
        }
    }
}

pub fn monitors(callback: MonitorsCallback) {
    struct Visit {
        callback: MonitorsCallback,
        stop: bool,
    }

    unsafe extern "system" fn visit_monitor(monitor: HMONITOR, _dc: HDC, _rect: *mut RECT, data: LPARAM) -> BOOL {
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
            monitor: [area.left, area.top, area.right - area.left, area.bottom - area.top],
            work: [work.left, work.top, work.right - work.left, work.bottom - work.top],
            scale: dpi_x as f64 / 96.0,
        };

        if (context.callback)(&answer) == 0 {
            context.stop = true;
            return FALSE;
        }

        TRUE
    }

    let mut context = Visit { callback, stop: false };

    // SAFETY: the enumeration is synchronous and the context outlives it.
    unsafe {
        let _ = EnumDisplayMonitors(None, None, Some(visit_monitor), LPARAM(&mut context as *mut Visit as isize));
    }
}

pub fn register_schemes(names: &[*const c_char; 16], _handler: Option<ResourceCallback>) {
    let registered: Vec<String> = names.iter().filter(|name| !name.is_null()).filter_map(|name| text(*name)).collect();

    if !registered.is_empty() {
        trace(&format!("custom schemes are not served on Windows yet: {:?}", registered));
    }
}

/// The GUIDs are the ones shobjidl.h declares; the windows crate does not export them.
const CLSID_FILE_OPEN_DIALOG: GUID = GUID::from_u128(0xdc1c5a9c_e88a_4dde_a5a1_60f82a20aef7);
const CLSID_FILE_SAVE_DIALOG: GUID = GUID::from_u128(0xc0b4e2f3_ba21_4773_8dba_335ec946eb8b);

fn create_dialog(save: bool, title: &str, default_path: &str) -> Option<IFileDialog> {
    // SAFETY: the dialog is created on the thread that owns the window and is dropped here.
    unsafe {
        let _ = CoInitializeEx(None, COINIT_APARTMENTTHREADED);

        let clsid = if save { CLSID_FILE_SAVE_DIALOG } else { CLSID_FILE_OPEN_DIALOG };
        let dialog: IFileDialog = CoCreateInstance(&clsid, None, CLSCTX_INPROC_SERVER).ok()?;

        if !title.is_empty() {
            let _ = dialog.SetTitle(&HSTRING::from(title));
        }

        if !default_path.is_empty() {
            if let Ok(item) = SHCreateItemFromParsingName::<_, _, IShellItem>(&HSTRING::from(default_path), None) {
                let _ = dialog.SetFolder(&item);
            }
        }

        Some(dialog)
    }
}

/// "Name|*.ext;*.other" is what the managed side sends; the dialog wants the two halves as two
/// pointers into one buffer, so the buffers are kept together until the dialog has read them.
fn set_filters(dialog: &IFileDialog, filters: &[*const c_char]) {
    let mut buffers: Vec<Vec<u16>> = Vec::new();

    for spec in filters.iter().filter_map(|spec| text(*spec)) {
        let (name, patterns) = spec.split_once('|').unwrap_or((spec.as_str(), ""));
        let name = if name.is_empty() { patterns } else { name };
        let mut units: Vec<u16> = name.encode_utf16().collect();

        units.push(0);
        units.extend(patterns.encode_utf16());
        units.push(0);
        buffers.push(units);
    }

    if buffers.is_empty() {
        return;
    }

    let specs: Vec<COMDLG_FILTERSPEC> = buffers
        .iter()
        .map(|buffer| {
            let split = buffer.iter().position(|unit| *unit == 0).unwrap_or(0);

            COMDLG_FILTERSPEC {
                pszName: PCWSTR(buffer.as_ptr()),
                pszSpec: PCWSTR(unsafe { buffer.as_ptr().add(split + 1) }),
            }
        })
        .collect();

    // SAFETY: every pointer in specs points into buffers, which is alive for this call.
    unsafe {
        let _ = dialog.SetFileTypes(&specs);
    }
}

fn show_dialog(dialog: &IFileDialog, options: FILEOPENDIALOGOPTIONS) -> bool {
    // SAFETY: the dialog is shown on the thread that owns the window.
    unsafe {
        let _ = dialog.SetOptions(options);

        let owner = with(|window| window.hwnd);
        let Ok(modal) = dialog.cast::<IModalWindow>() else {
            return false;
        };

        modal.Show(owner).is_ok()
    }
}

fn item_path(item: &IShellItem) -> Option<String> {
    // SAFETY: the string is CoTaskMem-allocated by the shell and freed here.
    unsafe {
        let name = item.GetDisplayName(SIGDN_FILESYSPATH).ok()?;
        let value = name.to_string().ok();
        CoTaskMemFree(Some(name.0 as *const c_void));
        value
    }
}

fn result_paths(items: &IShellItemArray) -> Vec<String> {
    let mut paths = Vec::new();

    // SAFETY: the array is alive for the length of this call.
    unsafe {
        for index in 0..items.GetCount().unwrap_or(0) {
            if let Ok(item) = items.GetItemAt(index) {
                if let Some(path) = item_path(&item) {
                    paths.push(path);
                }
            }
        }
    }

    paths
}

pub fn show_open_file(
    title: &str,
    default_path: &str,
    multi_select: bool,
    filters: &[*const c_char],
) -> Vec<String> {
    let Some(dialog) = create_dialog(false, title, default_path) else {
        return Vec::new();
    };

    set_filters(&dialog, filters);

    let mut options = FOS_FILEMUSTEXIST | FOS_NOCHANGEDIR;

    if multi_select {
        options |= FOS_ALLOWMULTISELECT;
    }

    if !show_dialog(&dialog, options) {
        return Vec::new();
    }

    // SAFETY: the dialog outlives the call that reads its results.
    unsafe {
        dialog
            .cast::<IFileOpenDialog>()
            .and_then(|open| open.GetResults())
            .map(|items| result_paths(&items))
            .unwrap_or_default()
    }
}

pub fn show_open_folder(title: &str, default_path: &str, multi_select: bool) -> Vec<String> {
    let Some(dialog) = create_dialog(false, title, default_path) else {
        return Vec::new();
    };

    let mut options = FOS_PICKFOLDERS | FOS_NOCHANGEDIR;

    if multi_select {
        options |= FOS_ALLOWMULTISELECT;
    }

    if !show_dialog(&dialog, options) {
        return Vec::new();
    }

    // SAFETY: same as above.
    unsafe {
        dialog
            .cast::<IFileOpenDialog>()
            .and_then(|open| open.GetResults())
            .map(|items| result_paths(&items))
            .unwrap_or_default()
    }
}

pub fn show_save_file(title: &str, default_path: &str, filters: &[*const c_char]) -> Option<String> {
    let dialog = create_dialog(true, title, default_path)?;

    set_filters(&dialog, filters);

    if !show_dialog(&dialog, FOS_NOCHANGEDIR) {
        return None;
    }

    // SAFETY: same as above.
    unsafe {
        dialog
            .cast::<IFileSaveDialog>()
            .ok()
            .and_then(|save| save.GetResult().ok())
            .and_then(|item| item_path(&item))
    }
}

/// The answer values are the ones in Photino's header: Cancel is -1, Ok counts up from zero.
pub fn show_message(title: &str, text: &str, buttons: c_int, icon: c_int) -> c_int {
    let icon = match icon {
        1 => MB_ICONWARNING,
        2 => MB_ICONERROR,
        3 => MB_ICONQUESTION,
        _ => MB_ICONINFORMATION,
    };

    let buttons = match buttons {
        1 => MB_OKCANCEL,
        2 => MB_YESNO,
        3 => MB_YESNOCANCEL,
        4 => MB_RETRYCANCEL,
        5 => MB_ABORTRETRYIGNORE,
        _ => MB_OK,
    };

    let owner = with(|window| window.hwnd);

    // SAFETY: a modal message box owned by this window.
    let answer = unsafe {
        MessageBoxW(
            owner,
            &HSTRING::from(text),
            &HSTRING::from(title),
            icon | buttons,
        )
    };

    match answer {
        IDOK => 0,
        IDYES => 1,
        IDNO => 2,
        IDABORT => 3,
        IDRETRY => 4,
        IDIGNORE => 5,
        _ => -1,
    }
}

pub fn show_notification(_title: &str, _body: &str) {
    // Toasts are WinRT and need an AppUserModelID registered with a shortcut; the managed side
    // never shows one from the applications using this backend, so nothing is raised here.
}
