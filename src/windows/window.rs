// The window itself: caption, geometry, state, icon, the non-client drag loops and the
// monitor queries.

use super::*;

use windows::core::BOOL;
use windows::Win32::Graphics::Gdi::{
    UpdateWindow,
    EnumDisplayMonitors, GetMonitorInfoW, MonitorFromWindow, HDC, HMONITOR, MONITORINFO,
    MONITORINFOEXW, MONITOR_DEFAULTTONEAREST,
};
use windows::Win32::UI::HiDpi::{GetDpiForMonitor, GetDpiForWindow, MDT_EFFECTIVE_DPI};
use windows::Win32::UI::Input::KeyboardAndMouse::{ReleaseCapture, SetFocus};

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

/// The DPI of the monitor this window is on, with the default for a window that is not there yet.
fn dpi() -> u32 {
    // SAFETY: reading the DPI of this window.
    hwnd()
        .map(|hwnd| unsafe { GetDpiForWindow(hwnd) })
        .filter(|dpi| *dpi != 0)
        .unwrap_or(96)
}

/// A size in 96-DPI logical units turned into the pixels the window API works in.
fn to_physical(value: c_int, dpi: u32) -> c_int {
    ((value as i64 * dpi as i64 + 48) / 96) as c_int
}

/// A pixel size turned back into the 96-DPI logical units the managed side sees.
fn to_logical(value: c_int, dpi: u32) -> c_int {
    ((value as i64 * 96 + dpi as i64 / 2) / dpi as i64) as c_int
}

pub fn set_size(width: c_int, height: c_int) {
    if let Some(hwnd) = hwnd() {
        let dpi = dpi();

        // SAFETY: resizing this window.
        unsafe {
            let _ = SetWindowPos(
                hwnd,
                None,
                0,
                0,
                to_physical(width, dpi),
                to_physical(height, dpi),
                SWP_NOMOVE | SWP_NOZORDER,
            );
        }
    }
}

pub fn set_min_size(width: c_int, height: c_int) {
    with_mut(|window| window.minimum = (width, height));

    // The new limit only takes effect on the next resize, so the window is asked to reconsider.
    if let Some(hwnd) = hwnd() {
        let dpi = dpi();

        // SAFETY: reading and resizing this window.
        unsafe {
            let mut rect = RECT::default();
            let _ = GetWindowRect(hwnd, &mut rect);
            let _ = SetWindowPos(
                hwnd,
                None,
                0,
                0,
                (rect.right - rect.left).max(to_physical(width, dpi)),
                (rect.bottom - rect.top).max(to_physical(height, dpi)),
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
            let dpi = dpi();

            (
                to_logical(rect.right - rect.left, dpi),
                to_logical(rect.bottom - rect.top, dpi),
            )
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
    with_mut(|window| window.topmost = topmost);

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

/// Windows always has both requests: `ShowWindow(SW_MINIMIZE)` and `ShowWindow(SW_MAXIMIZE)`.
pub fn can_minimize() -> bool {
    true
}

/// The same for maximizing.
pub fn can_maximize() -> bool {
    true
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

/// Shows a window that was created without being shown, applying the state it was asked for.
pub fn show() {
    let Some(hwnd) = hwnd() else {
        return;
    };

    let (state, shown) = with(|window| (window.state, window.shown)).unwrap_or((STATE_NORMAL, false));
    let topmost = with(|window| window.topmost).unwrap_or(false);

    with_mut(|window| window.shown = true);

    // SAFETY: showing or reactivating this window.
    unsafe {
        if shown {
            let _ = ShowWindow(hwnd, SW_SHOW);
            let _ = SetForegroundWindow(hwnd);
            if topmost {
                set_topmost(true);
            }
            return;
        }

        let _ = ShowWindow(hwnd, SW_SHOW);
        let _ = UpdateWindow(hwnd);

        match state {
            STATE_MAXIMIZED => {
                let _ = ShowWindow(hwnd, SW_MAXIMIZE);
            }
            STATE_MINIMIZED => {
                let _ = ShowWindow(hwnd, SW_MINIMIZE);
            }
            STATE_FULL_SCREEN => set_full_screen(true),
            _ => {}
        }

        if topmost {
            set_topmost(true);
        }
    }

    super::report_state();
}

pub fn hide() {
    if let Some(hwnd) = hwnd() {
        // SAFETY: hiding this window; it keeps its browser and can be shown again.
        unsafe {
            let _ = ShowWindow(hwnd, SW_HIDE);
        }
    }
}

pub fn get_visible() -> bool {
    match hwnd() {
        // SAFETY: reading this window's visibility.
        Some(hwnd) => unsafe { IsWindowVisible(hwnd).as_bool() },
        None => false,
    }
}

pub fn activate() {
    if let Some(hwnd) = hwnd() {
        // SAFETY: bringing this window to the front.
        unsafe {
            let _ = ShowWindow(hwnd, SW_SHOW);
            let _ = SetForegroundWindow(hwnd);
            let _ = SetFocus(Some(hwnd));
        }
    }
}

/// The state the window is in, as one of the `STATE_*` values.
pub fn get_window_state() -> u8 {
    with(super::current_state).unwrap_or(STATE_NORMAL)
}

pub fn set_window_state(state: u8) {
    match state {
        STATE_MAXIMIZED => set_maximized(true),
        STATE_MINIMIZED => set_minimized(true),
        STATE_FULL_SCREEN => set_full_screen(true),
        STATE_NORMAL => restore(),
        _ => {}
    }
}

pub fn maximize() {
    set_maximized(true);
}

pub fn minimize() {
    set_minimized(true);
}

/// Stretches the window over the monitor it is on, keeping the frame out of the way.
pub(super) fn cover_monitor(hwnd: HWND) {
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
        let insert_after = if with(|window| window.topmost).unwrap_or(false) {
            HWND_TOPMOST
        } else {
            HWND_TOP
        };
        let _ = SetWindowPos(
            hwnd,
            Some(insert_after),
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

    // Both sizes are set, like the original C++ layer did: the small icon is the title bar and the
    // taskbar thumbnail, the big one is Alt+Tab and the taskbar button. The window class carries no
    // icon of its own, so a size left alone keeps showing the generic application icon.
    for (kind, horizontal, vertical) in [
        (ICON_SMALL, SM_CXSMICON, SM_CYSMICON),
        (ICON_BIG, SM_CXICON, SM_CYICON),
    ] {
        // SAFETY: reading the system icon size, then loading an icon of that size from a file and
        // setting it on this window. LR_SHARED keeps the handle for the process, so it is not
        // destroyed here and the file can be replaced on disk later.
        unsafe {
            let icon = LoadImageW(
                None,
                &HSTRING::from(path),
                IMAGE_ICON,
                GetSystemMetrics(horizontal),
                GetSystemMetrics(vertical),
                LR_LOADFROMFILE | LR_SHARED,
            );

            let Ok(icon) = icon else {
                trace("set_icon_file: the file could not be loaded");
                continue;
            };

            let _ = SendMessageW(
                hwnd,
                WM_SETICON,
                Some(WPARAM(kind as usize)),
                Some(LPARAM(icon.0 as isize)),
            );
        }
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

/// Opens a URL in the user's default browser.
pub fn open_external(url: &str) -> bool {
    use windows::core::w;
    use windows::Win32::UI::Shell::ShellExecuteW;
    use windows::Win32::UI::WindowsAndMessaging::SW_SHOWNORMAL;

    // SAFETY: the call only starts the shell and returns at once.
    let result = unsafe { ShellExecuteW(None, w!("open"), &HSTRING::from(url), None, None, SW_SHOWNORMAL) };

    result.0 as isize > 32
}
