// The page itself: navigation, script and message traffic, and the browser toggles it exposes.

use super::*;

#[no_mangle]
pub extern "C" fn Photino_ClearBrowserAutoFill(instance: *mut c_void) {
    let _scope = host::scope(instance);

    host::clear_browser_autofill();
}

#[no_mangle]
pub extern "C" fn Photino_NavigateToUrl(instance: *mut c_void, url: *const c_char) {
    let _scope = host::scope(instance);

    host::navigate_to_url(&string(url));
}

#[no_mangle]
pub extern "C" fn Photino_NavigateToString(instance: *mut c_void, content: *const c_char) {
    let _scope = host::scope(instance);

    host::navigate_to_string(&string(content));
}

/// Drops the page's renderer while the window is out of sight (or brings it back), so an app that
/// sits in the tray does not keep a whole interface in memory.
///
/// Returns 0 when the platform cannot do it, 1 when the page is frozen or still there, and 2 when a
/// resume is loading the page again — the caller then has to wait for the page's next `ready`.
#[no_mangle]
pub extern "C" fn Photino_SetPageSuspended(instance: *mut c_void, suspended: u8) -> u8 {
    let _scope = host::scope(instance);

    host::set_page_suspended(suspended != 0)
}

#[no_mangle]
pub extern "C" fn Photino_SendWebMessage(instance: *mut c_void, message: *const c_char) {
    let _scope = host::scope(instance);

    host::send_web_message(&string(message));
}

#[no_mangle]
pub extern "C" fn Photino_ExecuteScript(instance: *mut c_void, script: *const c_char) -> u8 {
    let _scope = host::scope(instance);

    u8::from(host::execute_script(&string(script)))
}

#[no_mangle]
pub extern "C" fn Photino_Invoke(instance: *mut c_void, action: Option<Action>) {
    let _scope = host::scope(instance);

    if let Some(action) = action {
        host::invoke(action);
    }
}

#[no_mangle]
pub extern "C" fn Photino_SetTransparentEnabled(instance: *mut c_void, enabled: u8) {
    let _scope = host::scope(instance);

    update_settings(|settings| settings.transparent = enabled != 0);
    host::set_transparent(enabled != 0);
}

#[no_mangle]
pub extern "C" fn Photino_GetTransparentEnabled(instance: *mut c_void, enabled: *mut u8) {
    let _scope = host::scope(instance);

    flag(setting(|settings| settings.transparent), enabled);
}

#[no_mangle]
pub extern "C" fn Photino_SetContextMenuEnabled(instance: *mut c_void, enabled: u8) {
    let _scope = host::scope(instance);

    update_settings(|settings| settings.context_menu = enabled != 0);
    host::set_context_menu(enabled != 0);
}

#[no_mangle]
pub extern "C" fn Photino_GetContextMenuEnabled(instance: *mut c_void, enabled: *mut u8) {
    let _scope = host::scope(instance);

    flag(setting(|settings| settings.context_menu), enabled);
}

#[no_mangle]
pub extern "C" fn Photino_SetDevToolsEnabled(instance: *mut c_void, enabled: u8) {
    let _scope = host::scope(instance);

    update_settings(|settings| settings.dev_tools = enabled != 0);
    host::set_dev_tools(enabled != 0);
}

#[no_mangle]
pub extern "C" fn Photino_GetDevToolsEnabled(instance: *mut c_void, enabled: *mut u8) {
    let _scope = host::scope(instance);

    flag(setting(|settings| settings.dev_tools), enabled);
}

#[no_mangle]
pub extern "C" fn Photino_SetBrowserAcceleratorKeysEnabled(instance: *mut c_void, enabled: u8) {
    let _scope = host::scope(instance);

    update_settings(|settings| settings.browser_accelerator_keys = enabled != 0);
    host::set_browser_accelerator_keys(enabled != 0);
}

#[no_mangle]
pub extern "C" fn Photino_GetBrowserAcceleratorKeysEnabled(
    instance: *mut c_void,
    enabled: *mut u8,
) {
    let _scope = host::scope(instance);

    flag(
        setting(|settings| settings.browser_accelerator_keys),
        enabled,
    );
}

#[no_mangle]
pub extern "C" fn Photino_SetZoom(instance: *mut c_void, zoom: c_int) {
    let _scope = host::scope(instance);

    host::set_zoom(zoom);
}

#[no_mangle]
pub extern "C" fn Photino_GetZoom(instance: *mut c_void, zoom: *mut c_int) {
    let _scope = host::scope(instance);

    if !zoom.is_null() {
        unsafe { *zoom = host::get_zoom() };
    }
}
