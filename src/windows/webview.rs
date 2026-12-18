// What managed code does to the page: navigation, scripts, messages, zoom, and the browser
// settings that have nothing to do with the window frame.

use super::*;

use webview2_com::Microsoft::Web::WebView2::Win32::{
    ICoreWebView2Controller2, ICoreWebView2Controller3,
    ICoreWebView2ExecuteScriptCompletedHandler, ICoreWebView2Profile2, ICoreWebView2Settings,
    ICoreWebView2Settings3, ICoreWebView2Settings4, ICoreWebView2Settings8, ICoreWebView2_13,
    ICoreWebView2_19, ICoreWebView2_3, COREWEBVIEW2_BROWSING_DATA_KINDS_GENERAL_AUTOFILL,
    COREWEBVIEW2_BROWSING_DATA_KINDS_PASSWORD_AUTOSAVE, COREWEBVIEW2_COLOR,
    COREWEBVIEW2_MEMORY_USAGE_TARGET_LEVEL_LOW, COREWEBVIEW2_MEMORY_USAGE_TARGET_LEVEL_NORMAL,
};
use webview2_com::{ClearBrowsingDataCompletedHandler, TrySuspendCompletedHandler};
use webview2_com::ExecuteScriptCompletedHandler;
use windows::core::Interface;

pub fn navigate_to_url(url: &str) {
    let Some(webview) = webview() else {
        return;
    };

    let url = wide(url);

    // SAFETY: the copy above keeps the web view alive for this call.
    unsafe {
        let _ = webview.Navigate(PWSTR(url.as_ptr() as *mut u16));
    }
}

pub fn navigate_to_string(content: &str) {
    let Some(webview) = webview() else {
        return;
    };

    let content = wide(content);

    // SAFETY: same as above.
    unsafe {
        let _ = webview.NavigateToString(PWSTR(content.as_ptr() as *mut u16));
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

    let Ok(suspender) = webview.cast::<ICoreWebView2_3>() else {
        return 0;
    };

    if suspended {
        // The frozen page is not coming back soon, so the browser is also told to give back the
        // memory it can rebuild: caches, discarded images and the like.
        set_memory_target(&webview, true);

        // WebView2 only suspends a web view that is not visible; a hidden window does not tell it.
        // SAFETY: the controller is alive for the call.
        let _ = unsafe { controller.SetIsVisible(false) };

        let handler = TrySuspendCompletedHandler::create(Box::new(|_, _| Ok(())));

        // SAFETY: the web view is alive for the call; WebView2 keeps the handler until it answers.
        match unsafe { suspender.TrySuspend(&handler) }.ok() {
            Ok(()) => 1,
            Err(_) => {
                // Nothing was suspended, so the view has to stay visible for the next show.
                set_memory_target(&webview, false);
                // SAFETY: same as above.
                let _ = unsafe { controller.SetIsVisible(true) };
                0
            }
        }
    } else {
        // SAFETY: same as above.
        let resumed = unsafe { suspender.Resume().is_ok() };
        set_memory_target(&webview, false);
        // SAFETY: same as above.
        let _ = unsafe { controller.SetIsVisible(true) };
        u8::from(resumed)
    }
}

/// Tells the browser how hard to hold on to memory. The target level arrived with WebView2 1.0.1901,
/// so a runtime older than that keeps its own policy and the call is simply skipped.
fn set_memory_target(webview: &ICoreWebView2, low: bool) {
    let Ok(webview) = webview.cast::<ICoreWebView2_19>() else {
        return;
    };

    let level = if low {
        COREWEBVIEW2_MEMORY_USAGE_TARGET_LEVEL_LOW
    } else {
        COREWEBVIEW2_MEMORY_USAGE_TARGET_LEVEL_NORMAL
    };

    // SAFETY: the caller keeps the web view alive for this call.
    unsafe {
        let _ = webview.SetMemoryUsageTargetLevel(level);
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
                let message = wide(message);
                let _ = webview.PostWebMessageAsString(PWSTR(message.as_ptr() as *mut u16));
            }
            return;
        }

        let boxed = Box::into_raw(Box::new(message.to_string()));

        if PostMessageW(
            Some(hwnd),
            WM_SEND_MESSAGE,
            WPARAM(0),
            LPARAM(boxed as isize),
        )
        .is_err()
        {
            // The window is gone, so the posted string was never handed over.
            drop(Box::from_raw(boxed));
        }
    }
}

pub fn execute_script(script: &str) -> bool {
    let Some(webview) = webview() else {
        return false;
    };

    let script = wide(script);

    // SAFETY: the copy above keeps the web view alive for this call.
    unsafe {
        webview
            .ExecuteScript(
                PWSTR(script.as_ptr() as *mut u16),
                None::<&ICoreWebView2ExecuteScriptCompletedHandler>,
            )
            .is_ok()
    }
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
        if let Some(settings) = settings_of(&webview) {
            let _ = settings.SetAreDefaultContextMenusEnabled(enabled);
        }
    }
}

/// Grants or stops granting the page's permission requests (camera, microphone, …) from now on.
pub fn set_grant_browser_permissions(grant: bool) {
    with_mut(|window| window.grant_permissions = grant);
}

pub fn set_dev_tools(enabled: bool) {
    let Some(webview) = webview() else {
        return;
    };

    // SAFETY: same as above.
    unsafe {
        if let Some(settings) = settings_of(&webview) {
            let _ = settings.SetAreDevToolsEnabled(enabled);
        }
    }
}

/// Turns the browser's own keyboard shortcuts (F5, Ctrl+R, F12, Ctrl+P, …) on or off. The page keeps
/// its own key handling; this only stops WebView2 from acting on them first.
pub fn set_browser_accelerator_keys(enabled: bool) {
    let Some(webview) = webview() else {
        return;
    };

    // SAFETY: the copy above keeps the web view alive for this call. The switch sits on
    // ICoreWebView2Settings3, which every runtime this ships against provides.
    unsafe {
        if let Some(settings) = settings_of(&webview) {
            if let Ok(settings3) = settings.cast::<ICoreWebView2Settings3>() {
                let _ = settings3.SetAreBrowserAcceleratorKeysEnabled(enabled);
            }
        }
    }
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

        let mut profile = None;
        if webview.Profile(&mut profile).is_err() {
            return;
        }

        let Some(profile) = profile else {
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

/// Settings that live on the WebView2 object, applied to a browser that already exists. The stored
/// copy is what the getters read, so a setting survives a released and re-attached browser.
fn apply_setting(change: impl FnOnce(&webview2_com::Microsoft::Web::WebView2::Win32::ICoreWebView2Settings)) {
    let Some(webview) = webview() else {
        return;
    };

    // SAFETY: the web view is alive for this call.
    if let Some(settings) = unsafe { settings_of(&webview) } {
        change(&settings);
    }
}

/// Reads the settings object off a web view.
unsafe fn settings_of(webview: &ICoreWebView2) -> Option<ICoreWebView2Settings> {
    let mut settings = None;
    if webview.Settings(&mut settings).is_err() {
        return None;
    }
    settings
}

pub fn set_zoom_enabled(enabled: bool) {
    update_settings(|settings| settings.zoom_enabled = enabled);

    apply_setting(|settings| {
        let _ = unsafe { settings.SetIsZoomControlEnabled(enabled) };
    });
}

pub fn set_status_bar(enabled: bool) {
    update_settings(|settings| settings.status_bar = enabled);

    apply_setting(|settings| {
        let _ = unsafe { settings.SetIsStatusBarEnabled(enabled) };
    });
}

pub fn set_general_autofill(enabled: bool) {
    update_settings(|settings| settings.general_autofill = enabled);

    apply_setting(|settings| {
        if let Ok(settings4) = settings.cast::<ICoreWebView2Settings4>() {
            let _ = unsafe { settings4.SetIsGeneralAutofillEnabled(enabled) };
        }
    });
}

pub fn set_password_autosave(enabled: bool) {
    update_settings(|settings| settings.password_autosave = enabled);

    apply_setting(|settings| {
        if let Ok(settings4) = settings.cast::<ICoreWebView2Settings4>() {
            let _ = unsafe { settings4.SetIsPasswordAutosaveEnabled(enabled) };
        }
    });
}

pub fn set_reputation_checking(required: bool) {
    update_settings(|settings| settings.reputation_checking = required);

    apply_setting(|settings| {
        if let Ok(settings8) = settings.cast::<ICoreWebView2Settings8>() {
            let _ = unsafe { settings8.SetIsReputationCheckingRequired(required) };
        }
    });
}

/// Opens the browser's own developer tools. Returns false when there is no page to inspect yet.
pub fn open_dev_tools() -> bool {
    let Some(webview) = webview() else {
        return false;
    };

    // SAFETY: the web view is alive for this call.
    unsafe { webview.OpenDevToolsWindow().is_ok() }
}

/// Runs a script and hands its result to `callback`, which runs on the loop thread.
pub fn execute_script_async(script: &str, callback: ScriptCallback, state: *mut c_void) {
    let Some(webview) = webview() else {
        callback(0, std::ptr::null(), state);
        return;
    };

    let handler = ExecuteScriptCompletedHandler::create(Box::new(move |error, result| {
        if error.is_ok() {
            let units: Vec<u16> = result.encode_utf16().chain(std::iter::once(0)).collect();
            callback(1, units.as_ptr() as *const c_char, state);
        } else {
            callback(0, std::ptr::null(), state);
        }

        Ok(())
    }));

    let script = wide(script);

    // SAFETY: the web view is alive for this call and keeps the handler until it answers.
    unsafe {
        let _ = webview.ExecuteScript(PWSTR(script.as_ptr() as *mut u16), &handler);
    }
}
