// The stored constructor settings the managed side reads back, plus scheme and resource handling.

use super::*;

/// Answers a scheme request that the handler left open, as `Photino_ReplyResource` describes.
#[no_mangle]
pub extern "C" fn Photino_ReplyResource(
    instance: *mut c_void,
    request_id: u64,
    answer: *mut WebResourceResponse,
) {
    let _scope = host::scope(instance);

    host::reply_resource(request_id, answer);
}

#[no_mangle]
pub extern "C" fn Photino_GetNotificationsEnabled(instance: *mut c_void, enabled: *mut u8) {
    let _scope = host::scope(instance);

    flag(setting(|settings| settings.notifications), enabled);
}

#[no_mangle]
pub extern "C" fn Photino_GetGrantBrowserPermissions(instance: *mut c_void, enabled: *mut u8) {
    let _scope = host::scope(instance);

    flag(
        setting(|settings| settings.grant_browser_permissions),
        enabled,
    );
}

/// Grants or stops granting the page's permission requests (camera, microphone, …). Unlike the
/// constructor's flag, this takes effect on a window that already exists.
#[no_mangle]
pub extern "C" fn Photino_SetGrantBrowserPermissions(instance: *mut c_void, grant: u8) {
    let _scope = host::scope(instance);

    let grant = grant != 0;

    // The getter reads the stored settings, so they follow the window.
    update_settings(|settings| settings.grant_browser_permissions = grant);
    host::set_grant_browser_permissions(grant);
}

#[no_mangle]
pub extern "C" fn Photino_GetMediaAutoplayEnabled(instance: *mut c_void, enabled: *mut u8) {
    let _scope = host::scope(instance);

    flag(setting(|settings| settings.media_autoplay), enabled);
}

#[no_mangle]
pub extern "C" fn Photino_GetFileSystemAccessEnabled(instance: *mut c_void, enabled: *mut u8) {
    let _scope = host::scope(instance);

    flag(setting(|settings| settings.file_system_access), enabled);
}

#[no_mangle]
pub extern "C" fn Photino_GetWebSecurityEnabled(instance: *mut c_void, enabled: *mut u8) {
    let _scope = host::scope(instance);

    flag(setting(|settings| settings.web_security), enabled);
}

#[no_mangle]
pub extern "C" fn Photino_GetJavascriptClipboardAccessEnabled(
    instance: *mut c_void,
    enabled: *mut u8,
) {
    let _scope = host::scope(instance);

    flag(setting(|settings| settings.javascript_clipboard), enabled);
}

#[no_mangle]
pub extern "C" fn Photino_GetMediaStreamEnabled(instance: *mut c_void, enabled: *mut u8) {
    let _scope = host::scope(instance);

    flag(setting(|settings| settings.media_stream), enabled);
}

#[no_mangle]
pub extern "C" fn Photino_GetSmoothScrollingEnabled(instance: *mut c_void, enabled: *mut u8) {
    let _scope = host::scope(instance);

    flag(setting(|settings| settings.smooth_scrolling), enabled);
}

#[no_mangle]
pub extern "C" fn Photino_GetIgnoreCertificateErrorsEnabled(
    instance: *mut c_void,
    enabled: *mut u8,
) {
    let _scope = host::scope(instance);

    flag(
        setting(|settings| settings.ignore_certificate_errors),
        enabled,
    );
}

#[no_mangle]
pub extern "C" fn Photino_GetUserAgent(instance: *mut c_void) -> *mut c_char {
    let _scope = host::scope(instance);

    to_c(
        settings()
            .map(|settings| settings.user_agent)
            .unwrap_or_default(),
    )
}

/// Registers one scheme after the window exists. Kept so the old managed API still links; a scheme
/// has to be known when the browser environment is created, so this cannot do anything on any
/// platform.
#[deprecated(
    note = "a scheme must be registered before the window is created; the constructor's list is the only place that works"
)]
#[no_mangle]
pub extern "C" fn Photino_AddCustomSchemeName(instance: *mut c_void, _scheme: *const c_char) {
    let _scope = host::scope(instance);
}

/// Sets the handler that answers one window's custom-scheme requests. Photino.NET calls this before
/// that window is created, and the scheme requests its page makes come back to it.
#[no_mangle]
pub extern "C" fn Photino_SetResourceHandler(
    instance: *mut c_void,
    handler: Option<ResourceRequestCallback>,
) {
    let _scope = host::scope(instance);

    host::set_resource_handler(handler);
}

// The WebView2 runtime, which only Windows has: on the other platforms the checks answer what is
// true there instead of failing.

/// Whether the WebView2 runtime this build would use is installed.
#[no_mangle]
pub extern "C" fn Photino_IsWebView2RuntimeAvailable() -> u8 {
    u8::from(host::webview2_available())
}

/// Makes sure a runtime is available, installing it when the managed side allowed that.
#[no_mangle]
pub extern "C" fn Photino_EnsureWebView2RuntimeAvailable() -> u8 {
    u8::from(host::ensure_webview2_runtime())
}

/// Allows the runtime to be installed when it is missing. Disabled by default.
#[no_mangle]
pub extern "C" fn Photino_SetWebView2RuntimeInstallAllowed(allowed: u8) {
    host::set_webview2_runtime_install_allowed(allowed != 0);
}

/// Points the runtime at a fixed-version deployment instead of the installed one.
#[no_mangle]
pub extern "C" fn Photino_SetWebView2RuntimePath(path: *const c_char) {
    host::set_webview2_runtime_path(&string(path));
}

#[no_mangle]
pub extern "C" fn Photino_SetZoomEnabled(instance: *mut c_void, enabled: u8) {
    let _scope = host::scope(instance);

    let enabled = enabled != 0;
    update_settings(|settings| settings.zoom_enabled = enabled);
    host::set_zoom_enabled(enabled);
}

#[no_mangle]
pub extern "C" fn Photino_GetZoomEnabled(instance: *mut c_void, enabled: *mut u8) {
    let _scope = host::scope(instance);

    flag(setting(|settings| settings.zoom_enabled), enabled);
}

#[no_mangle]
pub extern "C" fn Photino_SetStatusBarEnabled(instance: *mut c_void, enabled: u8) {
    let _scope = host::scope(instance);

    let enabled = enabled != 0;
    update_settings(|settings| settings.status_bar = enabled);
    host::set_status_bar(enabled);
}

#[no_mangle]
pub extern "C" fn Photino_GetStatusBarEnabled(instance: *mut c_void, enabled: *mut u8) {
    let _scope = host::scope(instance);

    flag(setting(|settings| settings.status_bar), enabled);
}

#[no_mangle]
pub extern "C" fn Photino_SetGeneralAutofillEnabled(instance: *mut c_void, enabled: u8) {
    let _scope = host::scope(instance);

    let enabled = enabled != 0;
    update_settings(|settings| settings.general_autofill = enabled);
    host::set_general_autofill(enabled);
}

#[no_mangle]
pub extern "C" fn Photino_GetGeneralAutofillEnabled(instance: *mut c_void, enabled: *mut u8) {
    let _scope = host::scope(instance);

    flag(setting(|settings| settings.general_autofill), enabled);
}

#[no_mangle]
pub extern "C" fn Photino_SetPasswordAutosaveEnabled(instance: *mut c_void, enabled: u8) {
    let _scope = host::scope(instance);

    let enabled = enabled != 0;
    update_settings(|settings| settings.password_autosave = enabled);
    host::set_password_autosave(enabled);
}

#[no_mangle]
pub extern "C" fn Photino_GetPasswordAutosaveEnabled(instance: *mut c_void, enabled: *mut u8) {
    let _scope = host::scope(instance);

    flag(setting(|settings| settings.password_autosave), enabled);
}

#[no_mangle]
pub extern "C" fn Photino_SetReputationCheckingRequired(instance: *mut c_void, required: u8) {
    let _scope = host::scope(instance);

    let required = required != 0;
    update_settings(|settings| settings.reputation_checking = required);
    host::set_reputation_checking(required);
}

#[no_mangle]
pub extern "C" fn Photino_GetReputationCheckingRequired(instance: *mut c_void, required: *mut u8) {
    let _scope = host::scope(instance);

    flag(setting(|settings| settings.reputation_checking), required);
}
