// macOS web view calls: navigation, scripts, zoom and the preferences the managed side sets.

use super::profile_identifier;
use super::*;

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
pub(super) fn apply_preferences(preferences: &objc2_web_kit::WKPreferences, raw: &str) {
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

pub fn clear_browser_autofill() {
    // WKWebView has no API that drops the saved form values; the managed side only asks on Windows.
}
