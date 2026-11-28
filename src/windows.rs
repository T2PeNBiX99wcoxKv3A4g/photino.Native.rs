// Windows backend: an HWND and WebView2 behind the same ABI as the other platforms.

use std::ffi::c_int;
use std::sync::Mutex;

use webview2_com::Microsoft::Web::WebView2::Win32::*;
use webview2_com::{
    CreateCoreWebView2ControllerCompletedHandler, CreateCoreWebView2EnvironmentCompletedHandler,
};
use windows::core::{Interface, HSTRING, PCWSTR, PWSTR};
use windows::Win32::Foundation::*;
use windows::Win32::System::Com::{CoInitializeEx, COINIT_APARTMENTTHREADED};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::System::Threading::GetCurrentThreadId;
use windows::Win32::UI::Input::KeyboardAndMouse::{ReleaseCapture, SetFocus};
use windows::Win32::UI::HiDpi::GetDpiForWindow;
use windows::Win32::UI::WindowsAndMessaging::*;

use crate::*;

pub struct Window {
    pub hwnd: HWND,
    pub webview: Option<ICoreWebView2>,
    pub controller: Option<ICoreWebView2Controller>,
    pub title: String,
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
    trace(&format!("web message: {}", &message[..message.len().min(80)]));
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
            with(|window| {
                if let Some(controller) = &window.controller {
                    let mut rect = RECT::default();
                    let _ = GetClientRect(hwnd, &mut rect);
                    let _ = controller.SetBounds(rect);
                }
            });
            LRESULT(0)
        }
        WM_MOVE => {
            with(|window| {
                if let Ok(guard) = CALLBACKS.lock() {
                    if let Some(Some(callback)) = guard.as_ref().map(|c| c.moved) {
                        let mut rect = RECT::default();
                        let _ = GetWindowRect(hwnd, &mut rect);
                        callback(rect.left, rect.top);
                    }
                }
            });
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

            with(|window| {
                if let Some(webview) = &window.webview {
                    // SAFETY: the web view is alive while the window is.
                    unsafe {
                        let _ = webview.PostWebMessageAsString(&HSTRING::from(text.as_str()));
                    }
                }
            });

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
        _ => DefWindowProcW(hwnd, message, wparam, lparam),
    }
}

/// Writes one line to the log next to the temporary files; the window has no console.
fn trace(message: &str) {
    use std::io::Write;

    let path = std::env::temp_dir().join("photino-rs.log");

    if let Ok(mut file) = std::fs::OpenOptions::new().create(true).append(true).open(path) {
        let _ = writeln!(file, "{}", message);
    }
}

/// Puts the page's shim in place and answers the managed side over WebView2's channel.
fn attach_webview(params: &PhotinoInitParams, hwnd: HWND) {
    let title = text(params.title).unwrap_or_default();
    let start_url = text(params.start_url);
    let start_string = text(params.start_string);
    let zoom = params.zoom;
    let dev_tools = params.dev_tools_enabled != 0;
    let user_data = text(params.temporary_files_path).unwrap_or_default();
    let navigate_to = start_url.clone();

    trace(&format!("attach: hwnd={:?} user_data={:?} url={:?}", hwnd, user_data, navigate_to));

    let handler = CreateCoreWebView2EnvironmentCompletedHandler::create(Box::new(move |result, environment| {
        if let Err(error) = &result {
            trace(&format!("environment failed: {:?}", error));
        }

        result?;

        let Some(environment) = environment else {
            trace("environment missing");
            return Ok(());
        };

        let controller_handler = CreateCoreWebView2ControllerCompletedHandler::create(Box::new(move |result, controller| {
            if let Err(error) = &result {
                trace(&format!("controller failed: {:?}", error));
            }

            result?;

            let Some(controller) = controller else {
                trace("controller missing");
                return Ok(());
            };

            // SAFETY: both objects are live for the length of this callback.
            unsafe {
                let mut client = RECT::default();
                let _ = GetClientRect(hwnd, &mut client);
                let bounds = controller.SetBounds(client);
                let visible = controller.SetIsVisible(true);
                trace(&format!("bounds {:?} -> {:?}, visible -> {:?}", client, bounds, visible));

                let webview = controller.CoreWebView2()?;

                if let Ok(settings) = webview.Settings() {
                    let _ = settings.SetAreDevToolsEnabled(dev_tools);
                    let _ = settings.SetAreDefaultScriptDialogsEnabled(true);
                    let _ = settings.SetIsScriptEnabled(true);
                    let _ = settings.SetIsWebMessageEnabled(true);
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

                trace("controller ready, navigated");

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

        Ok(())
    }));

    // SAFETY: creating the environment is the entry point for everything above.
    unsafe {
        let folder = HSTRING::from(user_data.as_str());
        let result = CreateCoreWebView2EnvironmentWithOptions(PCWSTR::null(), &folder, None, &handler);

        if let Err(error) = result {
            trace(&format!("CreateCoreWebView2EnvironmentWithOptions failed: {:?}", error));
        }
    }
}

pub fn create(params: &PhotinoInitParams) -> bool {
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

        let title = text(params.title).unwrap_or_else(|| "Photino".into());
        let width = if params.use_os_default_size != 0 { 800 } else { params.width.max(1) };
        let height = if params.use_os_default_size != 0 { 600 } else { params.height.max(1) };

        let hwnd = CreateWindowExW(
            WINDOW_EX_STYLE::default(),
            class,
            &HSTRING::from(title.as_str()),
            WS_OVERLAPPEDWINDOW | WS_VISIBLE,
            params.left,
            params.top,
            width,
            height,
            None,
            None,
            None,
            None,
        );

        let Ok(hwnd) = hwnd else {
            return false;
        };

        if let Ok(mut slot) = CURRENT.lock() {
            *slot = Some(Shared(Window {
                hwnd,
                webview: None,
                controller: None,
                title,
            }));
        }

        attach_webview(params, hwnd);
    }

    true
}

pub fn destroy() {
    with(|window| {
        // SAFETY: the handle belongs to this thread's window.
        unsafe {
            let _ = DestroyWindow(window.hwnd);
        }
    });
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
    with(|window| {
        if let Some(webview) = &window.webview {
            // SAFETY: the web view is alive while the window is.
            unsafe {
                let _ = webview.Navigate(&HSTRING::from(url));
            }
        }
    });
}

pub fn navigate_to_string(content: &str) {
    with(|window| {
        if let Some(webview) = &window.webview {
            // SAFETY: same as above.
            unsafe {
                let _ = webview.NavigateToString(&HSTRING::from(content));
            }
        }
    });
}

pub fn send_web_message(message: &str) {
    trace(&format!("send entry: {}", &message[..message.len().min(40)]));
    with(|window| {
        // SAFETY: the WebView2 call is made on the thread that owns the window.
        unsafe {
            if GetWindowThreadProcessId(window.hwnd, None) == GetCurrentThreadId() {
                if let Some(webview) = &window.webview {
                    let sent = webview.PostWebMessageAsString(&HSTRING::from(message));
                    trace(&format!("send direct {:?}: {}", sent, &message[..message.len().min(60)]));
                }
                return;
            }

            trace(&format!("send posted: {}", &message[..message.len().min(60)]));
            let boxed = Box::into_raw(Box::new(message.to_string()));
            let _ = PostMessageW(Some(window.hwnd), WM_SEND_MESSAGE, WPARAM(0), LPARAM(boxed as isize));
        }
    });
}

pub fn execute_script(script: &str) -> bool {
    with(|window| {
        if let Some(webview) = &window.webview {
            // SAFETY: same as above.
            unsafe {
                return webview.ExecuteScript(&HSTRING::from(script), None).is_ok();
            }
        }

        false
    })
    .unwrap_or(false)
}

pub fn invoke(action: Action) {
    trace("invoke entry");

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
        trace("invoke direct");
        action();
        return;
    }

    let (sender, receiver) = std::sync::mpsc::channel();

    if let Ok(mut slot) = INVOKE_DONE.lock() {
        *slot = Some(sender);
    }

    trace("invoke posted");

    // On the window's own thread the work is simply done; from another thread it is posted and
    // waited for, which is also what keeps the caller's delegate alive while it runs.
    unsafe {
        let _ = PostMessageW(Some(hwnd), WM_INVOKE, WPARAM(action as usize), LPARAM(0));
    }

    let _ = receiver.recv();
}

pub fn quit() {
    with(|window| {
        // SAFETY: posting to this thread's queue.
        unsafe {
            PostMessageW(Some(window.hwnd), WM_CLOSE, WPARAM(0), LPARAM(0));
        }
    });
}

pub fn set_title(title: &str) {
    with_mut(|window| {
        window.title = title.to_string();
        // SAFETY: setting the caption of a live window.
        unsafe {
            let _ = SetWindowTextW(window.hwnd, &HSTRING::from(title));
        }
    });
}

pub fn get_title() -> String {
    with(|window| window.title.clone()).unwrap_or_default()
}

pub fn set_size(width: c_int, height: c_int) {
    with(|window| unsafe {
        let _ = SetWindowPos(window.hwnd, None, 0, 0, width, height, SWP_NOMOVE | SWP_NOZORDER);
    });
}

pub fn set_min_size(_width: c_int, _height: c_int) {}

pub fn set_max_size(_width: c_int, _height: c_int) {}

pub fn set_position(x: c_int, y: c_int) {
    with(|window| unsafe {
        let _ = SetWindowPos(window.hwnd, None, x, y, 0, 0, SWP_NOSIZE | SWP_NOZORDER);
    });
}

pub fn get_size() -> (c_int, c_int) {
    with(|window| {
        let mut rect = RECT::default();
        // SAFETY: reading this window's rectangle.
        unsafe {
            let _ = GetWindowRect(window.hwnd, &mut rect);
        }
        (rect.right - rect.left, rect.bottom - rect.top)
    })
    .unwrap_or((0, 0))
}

pub fn get_position() -> (c_int, c_int) {
    with(|window| {
        let mut rect = RECT::default();
        // SAFETY: reading this window's rectangle.
        unsafe {
            let _ = GetWindowRect(window.hwnd, &mut rect);
        }
        (rect.left, rect.top)
    })
    .unwrap_or((0, 0))
}

pub fn set_resizable(resizable: bool) {
    with(|window| {
        let mut style = WS_OVERLAPPEDWINDOW;

        if resizable {
            style |= WS_THICKFRAME | WS_MAXIMIZEBOX;
        }

        // SAFETY: changing this window's style.
        unsafe {
            let _ = SetWindowLongPtrW(window.hwnd, GWL_STYLE, style.0 as isize);
        }
    });
}

pub fn get_resizable() -> bool {
    with(|window| {
        // SAFETY: reading this window's style.
        unsafe {
            let style = GetWindowLongPtrW(window.hwnd, GWL_STYLE) as u32;
            style & WS_THICKFRAME.0 != 0
        }
    })
    .unwrap_or(false)
}

pub fn set_topmost(topmost: bool) {
    with(|window| unsafe {
        let _ = SetWindowPos(
            window.hwnd,
            Some(if topmost { HWND_TOPMOST } else { HWND_NOTOPMOST }),
            0,
            0,
            0,
            0,
            SWP_NOMOVE | SWP_NOSIZE,
        );
    });
}

pub fn get_topmost() -> bool {
    with(|window| {
        // SAFETY: reading this window's extended style.
        unsafe { GetWindowLongPtrW(window.hwnd, GWL_EXSTYLE) as u32 & WS_EX_TOPMOST.0 != 0 }
    })
    .unwrap_or(false)
}

pub fn set_minimized(minimized: bool) {
    with(|window| unsafe {
        let _ = ShowWindow(window.hwnd, if minimized { SW_MINIMIZE } else { SW_RESTORE });
    });
}

pub fn get_minimized() -> bool {
    with(|window| unsafe { IsIconic(window.hwnd).as_bool() }).unwrap_or(false)
}

pub fn set_maximized(maximized: bool) {
    with(|window| unsafe {
        let _ = ShowWindow(window.hwnd, if maximized { SW_MAXIMIZE } else { SW_RESTORE });
    });
}

pub fn get_maximized() -> bool {
    with(|window| unsafe { IsZoomed(window.hwnd).as_bool() }).unwrap_or(false)
}

pub fn set_full_screen(full: bool) {
    with(|window| unsafe {
        let _ = ShowWindow(window.hwnd, if full { SW_MAXIMIZE } else { SW_RESTORE });
    });
}

pub fn restore() {
    with(|window| unsafe {
        let _ = ShowWindow(window.hwnd, SW_RESTORE);
    });
}

pub fn close() {
    with(|window| unsafe {
        let _ = DestroyWindow(window.hwnd);
    });
}

pub fn focus() {
    with(|window| unsafe {
        let _ = SetForegroundWindow(window.hwnd);
        let _ = SetFocus(Some(window.hwnd));
    });
}

pub fn set_zoom(zoom: c_int) {
    with(|window| {
        if let Some(controller) = &window.controller {
            // SAFETY: the controller is alive while the window is.
            unsafe {
                if let Ok(controller3) = controller.cast::<ICoreWebView2Controller3>() {
                    let _ = controller3.SetZoomFactor(zoom as f64 / 100.0);
                }
            }
        }
    });
}

pub fn get_zoom() -> c_int {
    with(|window| {
        if let Some(controller) = &window.controller {
            // SAFETY: same as above.
            unsafe {
                if let Ok(controller3) = controller.cast::<ICoreWebView2Controller3>() {
                    let mut factor = 1.0f64;
                    if controller3.ZoomFactor(&mut factor).is_ok() {
                        return (factor * 100.0) as c_int;
                    }
                }
            }
        }

        100
    })
    .unwrap_or(100)
}

pub fn screen_dpi() -> u32 {
    with(|window| unsafe { GetDpiForWindow(window.hwnd) }).unwrap_or(96)
}

pub fn set_icon_file(path: &str) {
    with(|window| unsafe {
        let icon = LoadImageW(
            None,
            &HSTRING::from(path),
            IMAGE_ICON,
            0,
            0,
            LR_LOADFROMFILE | LR_DEFAULTSIZE,
        );

        if let Ok(icon) = icon {
            let _ = SendMessageW(window.hwnd, WM_SETICON, Some(WPARAM(ICON_BIG as usize)), Some(LPARAM(icon.0 as isize)));
        }
    });
}

pub fn set_transparent(_transparent: bool) {}

pub fn start_dragging() {
    with(|window| unsafe {
        let _ = ReleaseCapture();
        SendMessageW(window.hwnd, WM_NCLBUTTONDOWN, Some(WPARAM(HTCAPTION as usize)), Some(LPARAM(0)));
    });
}

pub fn monitors(_callback: MonitorsCallback) {}

pub fn register_schemes(_names: &[*const c_char; 16], _handler: Option<ResourceCallback>) {}

pub fn show_open_file(
    _title: &str,
    _default_path: &str,
    _multi_select: bool,
    _filters: &[*const c_char],
) -> Vec<String> {
    Vec::new()
}

pub fn show_open_folder(_title: &str, _default_path: &str, _multi_select: bool) -> Vec<String> {
    Vec::new()
}

pub fn show_save_file(_title: &str, _default_path: &str, _filters: &[*const c_char]) -> Option<String> {
    None
}

pub fn show_message(_title: &str, _text: &str, _buttons: c_int, _icon: c_int) -> c_int {
    -1
}

pub fn show_notification(_title: &str, _body: &str) {}
