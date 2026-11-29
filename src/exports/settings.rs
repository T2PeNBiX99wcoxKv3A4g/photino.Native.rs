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
