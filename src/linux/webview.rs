// What managed code does to the page and to its browser settings: navigation, scripts,
// messages and the zoom level.

use super::*;
use javascriptcore::ValueExt;
use webkit2gtk::WebViewExt;
/// Initializes GTK and the profile's WebKit context before the window exists.
pub fn prewarm(params: &PhotinoInitParams) -> bool {
    if gtk::init().is_err() {
        return false;
    }

    let key = text(params.temporary_files_path).unwrap_or_default();
    let _ = context_for(&key);
    true
}

pub fn navigate_to_url(url: &str) {
    with_mut(|window| {
        window.url = url.to_string();
        window.page_dropped = false;
        window.view.load_uri(url);
    });
}

pub fn navigate_to_string(content: &str) {
    with_mut(|window| {
        // A page loaded from HTML has no address to load again, so it is never dropped.
        window.url.clear();
        window.page_dropped = false;
        window.view.load_html(content, None);
    });
}

/// Drops the renderer while the window is out of sight, or loads the page again on the way back.
/// A dropped page costs nothing in the background; a resume costs one page load.
///
/// Returns 0 when nothing was done, 1 when the page was dropped or is still there, and 2 when the
/// resume has to load it again (the caller has to wait for the page to report ready).
pub fn set_page_suspended(suspended: bool) -> u8 {
    if suspended {
        with_mut(|window| {
            if window.url.is_empty() || window.page_dropped {
                return 0;
            }

            window.page_dropped = true;
            window.view.terminate_web_process();
            1
        })
        .unwrap_or(0)
    } else {
        with_mut(|window| {
            if !window.page_dropped {
                return 1;
            }

            window.page_dropped = false;
            window.view.load_uri(&window.url);
            2
        })
        .unwrap_or(0)
    }
}

pub fn send_web_message(message: &str) {
    let escaped = resources::serde_escape(message);
    let script = format!("__dispatchMessageCallback(\"{escaped}\")");
    with(|window| {
        webkit2gtk::WebViewExt::evaluate_javascript(
            &window.view,
            &script,
            None,
            None,
            None::<&gtk::gio::Cancellable>,
            |_| {},
        );
    });
}

pub fn execute_script(script: &str) -> bool {
    match with(|window| {
        webkit2gtk::WebViewExt::evaluate_javascript(
            &window.view,
            script,
            None,
            None,
            None::<&gtk::gio::Cancellable>,
            |_| {},
        );
    }) {
        Some(()) => true,
        None => false,
    }
}

pub fn invoke(action: Action) {
    // Called on the main thread, the work is simply done. From another thread it is queued and
    // waited for, so the caller's delegate stays alive for as long as it is used.
    if glib::MainContext::default().is_owner() {
        action();
        return;
    }

    let (sender, receiver) = std::sync::mpsc::channel();

    glib::MainContext::default().invoke(move || {
        action();
        let _ = sender.send(());
    });

    let _ = receiver.recv();
}

pub fn clear_browser_autofill() {
    // WebKitGTK keeps its form data in the web context; there is no per-view switch, and the managed
    // side only asks on Windows.
}

pub fn set_context_menu(enabled: bool) {
    with_mut(|window| window.context_menu = enabled);
}

/// WebKitGTK has no browser chrome, so there are no browser accelerators to turn off: F5 and Ctrl+R
/// never reloaded this view to begin with.
pub fn set_browser_accelerator_keys(_enabled: bool) {}

/// Grants or stops granting the page's permission requests (camera, microphone, …) from now on.
pub fn set_grant_browser_permissions(grant: bool) {
    with_mut(|window| window.grant_permissions = grant);
}

pub fn set_dev_tools(enabled: bool) {
    with(|window| {
        if let Some(settings) = webkit2gtk::WebViewExt::settings(&window.view) {
            settings.set_enable_developer_extras(enabled);
        }
    });
}

/// Opens the WebKit inspector window. Returns false when there is no page to inspect yet.
pub fn open_dev_tools() -> bool {
    use glib::translate::ToGlibPtr;

    let Some(view) = with(|window| window.view.clone()) else {
        return false;
    };

    // SAFETY: the web view is alive for this call; the inspector belongs to it.
    unsafe {
        let inspector =
            webkit2gtk::ffi::webkit_web_view_get_inspector(view.to_glib_none().0);

        if inspector.is_null() {
            return false;
        }

        webkit2gtk::ffi::webkit_web_inspector_show(inspector);
    }

    true
}

/// Runs a script and hands its result to `callback`, which runs on the loop thread.
pub fn execute_script_async(script: &str, callback: ScriptCallback, state: *mut c_void) {
    let Some(view) = with(|window| window.view.clone()) else {
        callback(0, std::ptr::null(), state);
        return;
    };

    let state = state as usize;

    webkit2gtk::WebViewExt::evaluate_javascript(
        &view,
        script,
        None,
        None,
        None::<&gtk::gio::Cancellable>,
        move |result| {
            let Ok(value) = result else {
                callback(0, std::ptr::null(), state as *mut c_void);
                return;
            };

            let text = if value.is_string() {
                value.to_str().to_string()
            } else {
                value.to_json(0).map(|json| json.to_string()).unwrap_or_default()
            };

            match std::ffi::CString::new(text) {
                Ok(text) => callback(1, text.as_ptr(), state as *mut c_void),
                Err(_) => callback(0, std::ptr::null(), state as *mut c_void),
            }
        },
    );
}