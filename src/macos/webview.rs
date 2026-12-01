// macOS web view calls: navigation, scripts, zoom and the preferences the managed side sets.

use super::profile_identifier;
use super::*;
use objc2_web_kit::{
    WKFrameInfo, WKMediaCaptureType, WKNavigation, WKNavigationAction, WKNavigationActionPolicy,
    WKNavigationDelegate, WKPermissionDecision, WKSecurityOrigin, WKUIDelegate,
};

define_class!(
    #[unsafe(super(NSObject))]
    #[thread_kind = MainThreadOnly]
    #[name = "PhotinoPermissionDelegate"]
    struct PermissionDelegate;

    unsafe impl NSObjectProtocol for PermissionDelegate {}

    unsafe impl WKUIDelegate for PermissionDelegate {
        #[unsafe(method(webView:requestMediaCapturePermissionForOrigin:initiatedByFrame:type:decisionHandler:))]
        unsafe fn media_capture(
            &self,
            web_view: &WKWebView,
            origin: &WKSecurityOrigin,
            _frame: &WKFrameInfo,
            _capture: WKMediaCaptureType,
            decision: &DynBlock<dyn Fn(WKPermissionDecision)>,
        ) {
            let _scope = id_of_view(web_view).map(scope_id);

            let origin_text = format!(
                "{}://{}:{}",
                origin.protocol().to_string(),
                origin.host().to_string(),
                origin.port()
            );

            // A window that grants nothing is answered with the prompt WebKit would have shown for
            // an unhandled request, so the user still decides.
            let answer = match report_permission(PERMISSION_MEDIA, &origin_text) {
                PERMISSION_ALLOW => WKPermissionDecision::Grant,
                PERMISSION_DENY => WKPermissionDecision::Deny,
                _ => {
                    if with(|window| window.grant_permissions).unwrap_or(false) {
                        WKPermissionDecision::Grant
                    } else {
                        WKPermissionDecision::Prompt
                    }
                }
            };

            decision.call((answer,));
        }
    }
);

impl PermissionDelegate {
    fn new(mtm: MainThreadMarker) -> Retained<Self> {
        let this = Self::alloc(mtm);
        // SAFETY: NSObject's init takes no arguments and returns the object.
        unsafe { msg_send![this, init] }
    }
}

thread_local! {
    /// The permission delegate of every window. A web view refers to its UI delegate weakly, so the
    /// object is kept alive here, the same way the window delegate and the message handler are.
    static PERMISSION_DELEGATES:
        RefCell<std::collections::HashMap<u64, Retained<PermissionDelegate>>> =
        RefCell::new(std::collections::HashMap::new());
}

/// Gives the web view the delegate that answers camera and microphone requests, before it loads.
pub(super) fn attach_permission_delegate(id: u64, web_view: &WKWebView) {
    let Some(mtm) = MainThreadMarker::new() else {
        return;
    };

    let delegate = PermissionDelegate::new(mtm);

    // SAFETY: the web view only refers to the delegate weakly, and the map below keeps it alive.
    unsafe { web_view.setUIDelegate(Some(ProtocolObject::from_ref(&*delegate))) };

    PERMISSION_DELEGATES.with(|slot| {
        slot.borrow_mut().insert(id, delegate);
    });
}

/// Grants or stops granting the page's permission requests (camera, microphone, …) from now on.
pub fn set_grant_browser_permissions(grant: bool) {
    with_mut(|window| window.grant_permissions = grant);
}

/// Drops the permission delegate of a window that no longer exists.
pub(super) fn forget_permission_delegate(id: u64) {
    PERMISSION_DELEGATES.with(|slot| {
        slot.borrow_mut().remove(&id);
    });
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

/// WKWebView has no browser chrome, so there are no browser accelerators to turn off: Cmd+R and F5
/// never reloaded this view to begin with.
pub fn set_browser_accelerator_keys(_enabled: bool) {}

pub fn clear_browser_autofill() {
    // WKWebView has no API that drops the saved form values; the managed side only asks on Windows.
}

// Navigation events. WebKitGTK and WebView2 report these per page; AppKit reports them through a
// delegate, so this one carries the window state the callbacks hand back.

define_class!(
    #[unsafe(super(NSObject))]
    #[thread_kind = MainThreadOnly]
    #[name = "PhotinoNavigationDelegate"]
    struct NavigationDelegate;

    unsafe impl NSObjectProtocol for NavigationDelegate {}

    unsafe impl WKNavigationDelegate for NavigationDelegate {
        #[unsafe(method(webView:decidePolicyForNavigationAction:decisionHandler:))]
        unsafe fn decide_policy(
            &self,
            web_view: &WKWebView,
            action: &WKNavigationAction,
            decision: &DynBlock<dyn Fn(WKNavigationActionPolicy)>,
        ) {
            let _scope = id_of_view(web_view).map(scope_id);

            let uri = action
                .request()
                .URL()
                .and_then(|url| url.absoluteString())
                .map(|uri| uri.to_string())
                .unwrap_or_default();

            let cancel = report_navigation_starting(&uri);

            decision.call((if cancel {
                WKNavigationActionPolicy::Cancel
            } else {
                WKNavigationActionPolicy::Allow
            },));
        }

        #[unsafe(method(webViewWebContentProcessDidTerminate:))]
        unsafe fn did_terminate(&self, web_view: &WKWebView) {
            let _scope = id_of_view(web_view).map(scope_id);

            report_process_failed(PROCESS_RENDERER);
        }

        #[unsafe(method(webView:didCommitNavigation:))]
        unsafe fn did_commit(&self, web_view: &WKWebView, _navigation: Option<&WKNavigation>) {
            let _scope = id_of_view(web_view).map(scope_id);

            let uri = web_view
                .URL()
                .and_then(|url| url.absoluteString())
                .map(|uri| uri.to_string())
                .unwrap_or_default();

            report_content_loading(&uri);
        }

        #[unsafe(method(webView:didFinishNavigation:))]
        unsafe fn did_finish(&self, web_view: &WKWebView, _navigation: Option<&WKNavigation>) {
            let _scope = id_of_view(web_view).map(scope_id);

            let uri = web_view
                .URL()
                .and_then(|url| url.absoluteString())
                .map(|uri| uri.to_string())
                .unwrap_or_default();

            report_content_loaded(&uri);
        }
    }
);

impl NavigationDelegate {
    fn new(mtm: MainThreadMarker) -> Retained<Self> {
        let this = Self::alloc(mtm);
        // SAFETY: NSObject's init takes no arguments and returns the object.
        unsafe { msg_send![this, init] }
    }
}

thread_local! {
    /// The navigation delegate of every window, kept alive the way the other delegates are.
    static NAVIGATION_DELEGATES:
        RefCell<std::collections::HashMap<u64, Retained<NavigationDelegate>>> =
        RefCell::new(std::collections::HashMap::new());
}

/// Gives the web view the delegate that reports navigation, before it loads.
pub(super) fn attach_navigation_delegate(id: u64, web_view: &WKWebView) {
    let Some(mtm) = MainThreadMarker::new() else {
        return;
    };

    let delegate = NavigationDelegate::new(mtm);

    // SAFETY: the web view is alive for this call, and the delegate is kept alive in the map below.
    unsafe { web_view.setNavigationDelegate(Some(ProtocolObject::from_ref(&*delegate))) };

    NAVIGATION_DELEGATES.with(|slot| {
        slot.borrow_mut().insert(id, delegate);
    });
}

/// Forgets the delegate of a window that is gone.
pub(super) fn forget_navigation_delegate(id: u64) {
    NAVIGATION_DELEGATES.with(|slot| {
        slot.borrow_mut().remove(&id);
    });
}

/// Makes the web view inspectable from Safari's Web Inspector. AppKit has no call that opens the
/// inspector itself, so this only makes it possible; the return value says whether it was enabled.
pub fn open_dev_tools() -> bool {
    let Some(view) = webview() else {
        return false;
    };

    // SAFETY: the web view is alive for this call.
    unsafe { view.setInspectable(true) };

    false
}

/// Runs a script and hands its result to `callback`, which runs on the main thread. The result is
/// the JSON the script produced, so the managed side sees the same shape as on the other engines.
pub fn execute_script_async(script: &str, callback: ScriptCallback, state: *mut c_void) {
    let Some(view) = webview() else {
        callback(0, std::ptr::null(), state);
        return;
    };

    let state = state as usize;
    let wrapped = format!("JSON.stringify((function() {{ return ({script}); }})())");

    let handler = block2::RcBlock::new(
        move |result: *mut objc2::runtime::AnyObject, error: *mut objc2_foundation::NSError| {
            if !error.is_null() || result.is_null() {
                callback(0, std::ptr::null(), state as *mut c_void);
                return;
            }

            // SAFETY: the script is wrapped in JSON.stringify, so the result is an NSString.
            let text = unsafe { (&*result.cast::<NSString>()).to_string() };

            match std::ffi::CString::new(text) {
                Ok(text) => callback(1, text.as_ptr(), state as *mut c_void),
                Err(_) => callback(0, std::ptr::null(), state as *mut c_void),
            }
        },
    );

    // SAFETY: the web view is alive and keeps the block until it answers.
    unsafe {
        view.evaluateJavaScript_completionHandler(&NSString::from_str(&wrapped), Some(&handler));
    }
}