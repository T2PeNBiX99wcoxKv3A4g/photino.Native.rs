// Derived from Photino.Native (https://github.com/tryphotino/photino.Native),
// licensed under the Apache License, Version 2.0. Rewritten in Rust; see NOTICE.

use super::*;
#[cfg(not(windows))]
use std::ffi::CString;

#[cfg(target_os = "linux")]
use platform as host;

#[cfg(target_os = "windows")]
use crate::windows_backend as host;

#[cfg(target_os = "macos")]
use crate::macos_backend as host;

#[cfg(not(any(target_os = "linux", target_os = "windows", target_os = "macos")))]
mod unsupported {
    use super::*;

    /// Stands in for the platform's window scope, which this build has no windows for.
    pub struct Scope;

    pub fn scope(_instance: *mut c_void) -> Scope {
        Scope
    }

    pub fn prewarm(_params: &PhotinoInitParams) -> bool {
        false
    }

    pub fn create(_params: &PhotinoInitParams) -> u64 {
        0
    }

    pub fn set_resource_handler(_handler: Option<ResourceRequestCallback>) {}

    pub fn destroy() {}
    pub fn run() {}
    pub fn navigate_to_url(_url: &str) {}
    pub fn navigate_to_string(_content: &str) {}
    pub fn send_web_message(_message: &str) {}
    pub fn center() {}
    pub fn execute_script(_script: &str) -> bool {
        false
    }
    pub fn invoke(_action: Action) {}
    pub fn quit() {}
    pub fn set_title(_title: &str) {}
    pub fn get_title() -> String {
        String::new()
    }
    pub fn set_size(_width: c_int, _height: c_int) {}
    pub fn set_min_size(_width: c_int, _height: c_int) {}
    pub fn set_max_size(_width: c_int, _height: c_int) {}
    pub fn set_position(_x: c_int, _y: c_int) {}
    pub fn get_size() -> (c_int, c_int) {
        (0, 0)
    }
    pub fn get_position() -> (c_int, c_int) {
        (0, 0)
    }
    pub fn set_resizable(_resizable: bool) {}
    pub fn get_resizable() -> bool {
        false
    }
    pub fn set_topmost(_topmost: bool) {}
    pub fn get_topmost() -> bool {
        false
    }
    pub fn set_minimized(_minimized: bool) {}
    pub fn get_minimized() -> bool {
        false
    }
    pub fn set_maximized(_maximized: bool) {}
    pub fn get_maximized() -> bool {
        false
    }
    pub fn set_full_screen(_full: bool) {}
    pub fn get_full_screen() -> bool {
        false
    }
    pub fn restore() {}
    pub fn close() {}
    pub fn focus() {}
    pub fn set_zoom(_zoom: c_int) {}
    pub fn get_zoom() -> c_int {
        100
    }
    pub fn screen_dpi() -> u32 {
        96
    }
    pub fn set_icon_file(_path: &str) {}
    pub fn set_transparent(_transparent: bool) {}
    pub fn set_context_menu(_enabled: bool) {}
    pub fn set_dev_tools(_enabled: bool) {}
    pub fn start_dragging() {}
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
    pub fn show_save_file(
        _title: &str,
        _default_path: &str,
        _filters: &[*const c_char],
    ) -> Option<String> {
        None
    }
    pub fn show_message(_title: &str, _text: &str, _buttons: c_int, _icon: c_int) -> c_int {
        -1
    }
    pub fn show_notification(_title: &str, _body: &str) {}

    pub fn configure_notifications(_app_id: &str, _icon: &str, _enabled: bool) {}

    pub fn show_notification_ex(
        _title: &str,
        _body: &str,
        _action: &str,
        _button: &str,
        _image: &str,
        _attribution: &str,
        _callback: Option<NotificationCallback>,
    ) -> bool {
        false
    }

    pub fn create_shortcut(
        _link: &str,
        _target: &str,
        _arguments: &str,
        _working: &str,
        _description: &str,
        _app_id: &str,
        _icon: &str,
        _icon_index: c_int,
    ) -> bool {
        false
    }

    pub fn shortcut_target(_link: &str) -> Option<String> {
        None
    }

    pub fn shortcut_app_id(_link: &str) -> Option<String> {
        None
    }

    pub fn reply_resource(_request_id: u64, _answer: *mut WebResourceResponse) {}

    /// No page to suspend on a platform this build has no windows for.
    pub fn set_page_suspended(_suspended: bool) -> u8 {
        0
    }

    pub fn set_tray_icon(
        _tooltip: &str,
        _icon_file: &str,
        _menu: &str,
        _callback: Option<TrayCallback>,
    ) -> bool {
        false
    }

    pub fn remove_tray_icon() {}

    pub fn register_hotkey(_id: c_int, _combination: &str, _callback: HotkeyCallback) -> bool {
        false
    }

    pub fn unregister_hotkey(_id: c_int) {}

    pub fn set_closing_callback(_callback: Option<ClosingCallback>) {}
    pub fn set_focus_in_callback(_callback: Option<VoidCallback>) {}
    pub fn set_focus_out_callback(_callback: Option<VoidCallback>) {}
    pub fn set_moved_callback(_callback: Option<SizeCallback>) {}
    pub fn set_resized_callback(_callback: Option<SizeCallback>) {}
    pub fn set_maximized_callback(_callback: Option<VoidCallback>) {}
    pub fn set_restored_callback(_callback: Option<VoidCallback>) {}
    pub fn set_minimized_callback(_callback: Option<VoidCallback>) {}
    pub fn set_web_message_callback(_callback: Option<MessageCallback>) {}

    pub fn clear_browser_autofill() {}
}

#[cfg(not(any(target_os = "linux", target_os = "windows", target_os = "macos")))]
use unsupported as host;

/// A string arriving from the managed side. Photino.NET marshals every argument as UTF-8
/// (`StringMarshalling.Utf8`, and `CharSet.Ansi` is UTF-8 on .NET too), on every platform.
fn string(value: *const c_char) -> String {
    text(value).unwrap_or_default()
}

/// A string handed back to the managed side. Returned pointers are read with
/// `Marshal.PtrToStringAuto`, and the callbacks are `CharSet.Auto`, so Windows wants UTF-16 and
/// the other platforms UTF-8.
#[cfg(windows)]
fn to_c(value: String) -> *mut c_char {
    let units: Vec<u16> = value.encode_utf16().chain(std::iter::once(0)).collect();

    // SAFETY: the copy outlives the call; the managed side reads it and does not free it.
    unsafe {
        let memory = libc::malloc(units.len() * 2).cast::<u16>();

        if memory.is_null() {
            return ptr::null_mut();
        }

        std::ptr::copy_nonoverlapping(units.as_ptr(), memory, units.len());
        memory as *mut c_char
    }
}

#[cfg(not(windows))]
fn to_c(value: String) -> *mut c_char {
    match CString::new(value) {
        Ok(value) => value.into_raw(),
        Err(_) => ptr::null_mut(),
    }
}

#[no_mangle]
pub extern "C" fn Photino_ctor(params: *mut PhotinoInitParams) -> *mut c_void {
    if params.is_null() {
        return ptr::null_mut();
    }

    // SAFETY: the managed side passes the struct it marshalled for this call.
    let params = unsafe { &*params };

    store_settings(params);

    let id = host::create(params);

    if id == 0 {
        return ptr::null_mut();
    }

    // The schemes and the handler that answers them belong to the window just created.
    {
        let _scope = host::scope(id as usize as *mut c_void);
        host::register_schemes(&params.custom_scheme_names, params.custom_scheme_handler);
    }

    // The window's id, which the managed side holds as its native instance. It starts at 1, so the
    // managed side's "has the window been created yet" test on a null pointer keeps working, and
    // every later call names the window it is about.
    id as usize as *mut c_void
}

/// Starts the browser environment/context for the settings in `params`, before a window exists.
/// Returns 1 when this platform started (or already has) the usable environment.
#[no_mangle]
pub extern "C" fn Photino_Prewarm(params: *mut PhotinoInitParams) -> u8 {
    if params.is_null() {
        return 0;
    }

    // SAFETY: the managed side passes the struct it marshalled for this call.
    let params = unsafe { &*params };

    u8::from(host::prewarm(params))
}

#[no_mangle]
pub extern "C" fn Photino_dtor(instance: *mut c_void) {
    let _scope = host::scope(instance);

    host::destroy();
}

#[no_mangle]
pub extern "C" fn Photino_register_win32(_hinstance: *mut c_void) {
    #[cfg(windows)]
    crate::windows_backend::trace_export("Photino_register_win32 entered");
}

#[no_mangle]
pub extern "C" fn Photino_getHwnd_win32(instance: *mut c_void) -> *mut c_void {
    let _scope = host::scope(instance);

    host::handle()
}

#[no_mangle]
pub extern "C" fn Photino_setWebView2RuntimePath_win32(instance: *mut c_void, path: *const c_char) {
    let _scope = host::scope(instance);

    #[cfg(windows)]
    crate::windows_backend::set_webview2_runtime_path(&string(path));

    #[cfg(not(windows))]
    let _ = path;
}

#[no_mangle]
pub extern "C" fn Photino_register_mac() {}

#[no_mangle]
pub extern "C" fn Photino_getGtkWindow_linux(instance: *mut c_void) -> *mut c_void {
    let _scope = host::scope(instance);

    host::handle()
}

#[no_mangle]
pub extern "C" fn Photino_WaitForExit(instance: *mut c_void) {
    let _scope = host::scope(instance);

    host::run();
}

#[no_mangle]
pub extern "C" fn Photino_Center(instance: *mut c_void) {
    let _scope = host::scope(instance);

    host::center();
}

#[no_mangle]
pub extern "C" fn Photino_ClearBrowserAutoFill(instance: *mut c_void) {
    let _scope = host::scope(instance);

    host::clear_browser_autofill();
}

#[no_mangle]
pub extern "C" fn Photino_Focus(instance: *mut c_void) {
    let _scope = host::scope(instance);

    host::focus();
}

#[no_mangle]
pub extern "C" fn Photino_Close(instance: *mut c_void) {
    let _scope = host::scope(instance);

    host::close();
}

#[no_mangle]
pub extern "C" fn Photino_Restore(instance: *mut c_void) {
    let _scope = host::scope(instance);

    host::restore();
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
pub extern "C" fn Photino_SetTitle(instance: *mut c_void, title: *const c_char) {
    let _scope = host::scope(instance);

    host::set_title(&string(title));
}

#[no_mangle]
pub extern "C" fn Photino_GetTitle(instance: *mut c_void) -> *mut c_char {
    let _scope = host::scope(instance);

    to_c(host::get_title())
}

#[no_mangle]
pub extern "C" fn Photino_SetSize(instance: *mut c_void, width: c_int, height: c_int) {
    let _scope = host::scope(instance);

    host::set_size(width, height);
}

#[no_mangle]
pub extern "C" fn Photino_SetMinSize(instance: *mut c_void, width: c_int, height: c_int) {
    let _scope = host::scope(instance);

    host::set_min_size(width, height);
}

#[no_mangle]
pub extern "C" fn Photino_SetMaxSize(instance: *mut c_void, width: c_int, height: c_int) {
    let _scope = host::scope(instance);

    host::set_max_size(width, height);
}

#[no_mangle]
pub extern "C" fn Photino_SetPosition(instance: *mut c_void, x: c_int, y: c_int) {
    let _scope = host::scope(instance);

    host::set_position(x, y);
}

#[no_mangle]
pub extern "C" fn Photino_GetSize(instance: *mut c_void, width: *mut c_int, height: *mut c_int) {
    let _scope = host::scope(instance);

    let (w, h) = host::get_size();
    if !width.is_null() {
        unsafe { *width = w };
    }
    if !height.is_null() {
        unsafe { *height = h };
    }
}

#[no_mangle]
pub extern "C" fn Photino_GetPosition(instance: *mut c_void, x: *mut c_int, y: *mut c_int) {
    let _scope = host::scope(instance);

    let (px, py) = host::get_position();
    if !x.is_null() {
        unsafe { *x = px };
    }
    if !y.is_null() {
        unsafe { *y = py };
    }
}

#[no_mangle]
pub extern "C" fn Photino_SetResizable(instance: *mut c_void, resizable: u8) {
    let _scope = host::scope(instance);

    host::set_resizable(resizable != 0);
}

#[no_mangle]
pub extern "C" fn Photino_GetResizable(instance: *mut c_void, resizable: *mut u8) {
    let _scope = host::scope(instance);

    if !resizable.is_null() {
        unsafe { *resizable = u8::from(host::get_resizable()) };
    }
}

#[no_mangle]
pub extern "C" fn Photino_SetTopmost(instance: *mut c_void, topmost: u8) {
    let _scope = host::scope(instance);

    host::set_topmost(topmost != 0);
}

#[no_mangle]
pub extern "C" fn Photino_GetTopmost(instance: *mut c_void, topmost: *mut u8) {
    let _scope = host::scope(instance);

    if !topmost.is_null() {
        unsafe { *topmost = u8::from(host::get_topmost()) };
    }
}

#[no_mangle]
pub extern "C" fn Photino_SetMinimized(instance: *mut c_void, minimized: u8) {
    let _scope = host::scope(instance);

    host::set_minimized(minimized != 0);
}

#[no_mangle]
pub extern "C" fn Photino_GetMinimized(instance: *mut c_void, minimized: *mut u8) {
    let _scope = host::scope(instance);

    if !minimized.is_null() {
        unsafe { *minimized = u8::from(host::get_minimized()) };
    }
}

#[no_mangle]
pub extern "C" fn Photino_SetMaximized(instance: *mut c_void, maximized: u8) {
    let _scope = host::scope(instance);

    host::set_maximized(maximized != 0);
}

#[no_mangle]
pub extern "C" fn Photino_GetMaximized(instance: *mut c_void, maximized: *mut u8) {
    let _scope = host::scope(instance);

    if !maximized.is_null() {
        unsafe { *maximized = u8::from(host::get_maximized()) };
    }
}

#[no_mangle]
pub extern "C" fn Photino_SetFullScreen(instance: *mut c_void, full_screen: u8) {
    let _scope = host::scope(instance);

    host::set_full_screen(full_screen != 0);
}

#[no_mangle]
pub extern "C" fn Photino_GetFullScreen(instance: *mut c_void, full_screen: *mut u8) {
    let _scope = host::scope(instance);

    flag(host::get_full_screen(), full_screen);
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
pub extern "C" fn Photino_SetIconFile(instance: *mut c_void, filename: *const c_char) {
    let _scope = host::scope(instance);

    host::set_icon_file(&string(filename));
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

#[no_mangle]
pub extern "C" fn Photino_GetScreenDpi(instance: *mut c_void) -> u32 {
    let _scope = host::scope(instance);

    host::screen_dpi()
}

#[no_mangle]
pub extern "C" fn Photino_GetAllMonitors(
    instance: *mut c_void,
    callback: Option<MonitorsCallback>,
) {
    let _scope = host::scope(instance);

    if let Some(callback) = callback {
        host::monitors(callback);
    }
}

#[no_mangle]
pub extern "C" fn Photino_StartDragging(instance: *mut c_void) {
    let _scope = host::scope(instance);

    host::start_dragging();
}

#[no_mangle]
pub extern "C" fn Photino_StartResizing(instance: *mut c_void, hit_test: c_int) {
    let _scope = host::scope(instance);

    host::start_resizing(hit_test);
}

#[no_mangle]
pub extern "C" fn Photino_ShowNotification(
    instance: *mut c_void,
    title: *const c_char,
    body: *const c_char,
) {
    let _scope = host::scope(instance);

    host::show_notification(&string(title), &string(body));
}

/// Sets what notifications are attributed to, the icon they show, and whether they are allowed.
/// The managed side calls this before the first notification; the window is not needed.
#[no_mangle]
pub extern "C" fn Photino_ConfigureNotifications(
    instance: *mut c_void,
    app_id: *const c_char,
    icon: *const c_char,
    enabled: u8,
) {
    let _scope = host::scope(instance);

    host::configure_notifications(&string(app_id), &string(icon), enabled != 0);
}

/// Shows a notification with the extras a plain one does not carry: an action that comes back
/// through `callback` when the notification is clicked, a button for it, an image and an
/// attribution line. Returns 1 when the notification was handed to the platform.
#[no_mangle]
pub extern "C" fn Photino_ShowNotificationEx(
    instance: *mut c_void,
    title: *const c_char,
    body: *const c_char,
    action: *const c_char,
    button: *const c_char,
    image: *const c_char,
    attribution: *const c_char,
    callback: Option<NotificationCallback>,
) -> u8 {
    let _scope = host::scope(instance);

    u8::from(host::show_notification_ex(
        &string(title),
        &string(body),
        &string(action),
        &string(button),
        &string(image),
        &string(attribution),
        callback,
    ))
}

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

/// Adds or replaces the notification-area icon. The menu is one "id=label" per line, with a line
/// that is just "-" for a separator. Returns 1 when the icon exists.
#[no_mangle]
pub extern "C" fn Photino_SetTrayIcon(
    instance: *mut c_void,
    tooltip: *const c_char,
    icon_file: *const c_char,
    menu: *const c_char,
    callback: Option<TrayCallback>,
) -> u8 {
    let _scope = host::scope(instance);

    u8::from(host::set_tray_icon(
        &string(tooltip),
        &string(icon_file),
        &string(menu),
        callback,
    ))
}

#[no_mangle]
pub extern "C" fn Photino_RemoveTrayIcon(instance: *mut c_void) {
    let _scope = host::scope(instance);

    host::remove_tray_icon();
}

/// Registers a global key combination; the callback runs whenever it is pressed. Returns 1 when the
/// platform accepted it.
#[no_mangle]
pub extern "C" fn Photino_RegisterHotkey(
    instance: *mut c_void,
    id: c_int,
    combination: *const c_char,
    callback: Option<HotkeyCallback>,
) -> u8 {
    let _scope = host::scope(instance);

    match callback {
        Some(callback) => u8::from(host::register_hotkey(id, &string(combination), callback)),
        None => 0,
    }
}

#[no_mangle]
pub extern "C" fn Photino_UnregisterHotkey(instance: *mut c_void, id: c_int) {
    let _scope = host::scope(instance);

    host::unregister_hotkey(id);
}

/// Writes a shell link. Returns 1 when it was written; the platforms without `.lnk` return 0.
#[no_mangle]
pub extern "C" fn Photino_CreateShortcut(
    instance: *mut c_void,
    link: *const c_char,
    target: *const c_char,
    arguments: *const c_char,
    working: *const c_char,
    description: *const c_char,
    app_id: *const c_char,
    icon: *const c_char,
    icon_index: c_int,
) -> u8 {
    let _scope = host::scope(instance);

    u8::from(host::create_shortcut(
        &string(link),
        &string(target),
        &string(arguments),
        &string(working),
        &string(description),
        &string(app_id),
        &string(icon),
        icon_index,
    ))
}

/// The executable a shell link starts, or null when it cannot be read.
#[no_mangle]
pub extern "C" fn Photino_GetShortcutTarget(
    instance: *mut c_void,
    link: *const c_char,
) -> *mut c_char {
    let _scope = host::scope(instance);

    match host::shortcut_target(&string(link)) {
        Some(target) => to_c(target),
        None => ptr::null_mut(),
    }
}

/// The AppUserModelID a shell link carries, or null when it carries none.
#[no_mangle]
pub extern "C" fn Photino_GetShortcutAppId(
    instance: *mut c_void,
    link: *const c_char,
) -> *mut c_char {
    let _scope = host::scope(instance);

    match host::shortcut_app_id(&string(link)) {
        Some(app_id) => to_c(app_id),
        None => ptr::null_mut(),
    }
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

#[no_mangle]
pub extern "C" fn Photino_SetClosingCallback(
    instance: *mut c_void,
    callback: Option<ClosingCallback>,
) {
    let _scope = host::scope(instance);

    host::set_closing_callback(callback);
}

#[no_mangle]
pub extern "C" fn Photino_SetFocusInCallback(
    instance: *mut c_void,
    callback: Option<VoidCallback>,
) {
    let _scope = host::scope(instance);

    host::set_focus_in_callback(callback);
}

#[no_mangle]
pub extern "C" fn Photino_SetFocusOutCallback(
    instance: *mut c_void,
    callback: Option<VoidCallback>,
) {
    let _scope = host::scope(instance);

    host::set_focus_out_callback(callback);
}

#[no_mangle]
pub extern "C" fn Photino_SetMovedCallback(instance: *mut c_void, callback: Option<SizeCallback>) {
    let _scope = host::scope(instance);

    host::set_moved_callback(callback);
}

#[no_mangle]
pub extern "C" fn Photino_SetResizedCallback(
    instance: *mut c_void,
    callback: Option<SizeCallback>,
) {
    let _scope = host::scope(instance);

    host::set_resized_callback(callback);
}

#[no_mangle]
pub extern "C" fn Photino_SetMaximizedCallback(
    instance: *mut c_void,
    callback: Option<VoidCallback>,
) {
    let _scope = host::scope(instance);

    host::set_maximized_callback(callback);
}

#[no_mangle]
pub extern "C" fn Photino_SetRestoredCallback(
    instance: *mut c_void,
    callback: Option<VoidCallback>,
) {
    let _scope = host::scope(instance);

    host::set_restored_callback(callback);
}

#[no_mangle]
pub extern "C" fn Photino_SetMinimizedCallback(
    instance: *mut c_void,
    callback: Option<VoidCallback>,
) {
    let _scope = host::scope(instance);

    host::set_minimized_callback(callback);
}

#[no_mangle]
pub extern "C" fn Photino_SetWebMessageReceivedCallback(
    instance: *mut c_void,
    callback: Option<MessageCallback>,
) {
    let _scope = host::scope(instance);

    host::set_web_message_callback(callback);
}

#[no_mangle]
pub extern "C" fn Photino_ShowOpenFile(
    instance: *mut c_void,
    title: *const c_char,
    default_path: *const c_char,
    multi_select: u8,
    filters: *mut *const c_char,
    filter_count: c_int,
    result_count: *mut c_int,
) -> *mut *mut c_char {
    let _scope = host::scope(instance);

    let filters = filter_list(filters, filter_count);
    let paths = host::show_open_file(
        &string(title),
        &string(default_path),
        multi_select != 0,
        &filters,
    );
    to_c_array(paths, result_count)
}

#[no_mangle]
pub extern "C" fn Photino_ShowOpenFolder(
    instance: *mut c_void,
    title: *const c_char,
    default_path: *const c_char,
    multi_select: u8,
    result_count: *mut c_int,
) -> *mut *mut c_char {
    let _scope = host::scope(instance);

    let paths = host::show_open_folder(&string(title), &string(default_path), multi_select != 0);
    to_c_array(paths, result_count)
}

#[no_mangle]
pub extern "C" fn Photino_ShowSaveFile(
    instance: *mut c_void,
    title: *const c_char,
    default_path: *const c_char,
    filters: *mut *const c_char,
    filter_count: c_int,
) -> *mut c_char {
    let _scope = host::scope(instance);

    let filters = filter_list(filters, filter_count);

    match host::show_save_file(&string(title), &string(default_path), &filters) {
        Some(path) => to_c(path),
        None => ptr::null_mut(),
    }
}

#[no_mangle]
pub extern "C" fn Photino_ShowMessage(
    instance: *mut c_void,
    title: *const c_char,
    text: *const c_char,
    buttons: c_int,
    icon: c_int,
) -> c_int {
    let _scope = host::scope(instance);

    host::show_message(&string(title), &string(text), buttons, icon)
}

/// Reads one of the stored flags and writes it where the managed side asked for it.
fn setting(read: fn(&Settings) -> bool) -> bool {
    settings().map(|settings| read(&settings)).unwrap_or(false)
}

fn flag(value: bool, out: *mut u8) {
    if !out.is_null() {
        unsafe { *out = u8::from(value) };
    }
}

/// The filter strings the managed side builds, borrowed for the length of the call.
fn filter_list(filters: *mut *const c_char, count: c_int) -> Vec<*const c_char> {
    if filters.is_null() || count <= 0 {
        return Vec::new();
    }

    // SAFETY: the managed side passes an array of `count` NUL-terminated strings.
    unsafe { std::slice::from_raw_parts(filters, count as usize).to_vec() }
}

/// A null-terminated array of paths, in the allocator the managed side reads and never frees.
fn to_c_array(values: Vec<String>, result_count: *mut c_int) -> *mut *mut c_char {
    let count = values.len();

    if !result_count.is_null() {
        unsafe { *result_count = count as c_int };
    }

    if count == 0 {
        return ptr::null_mut();
    }

    let bytes = count * std::mem::size_of::<*mut c_char>();

    // SAFETY: the array outlives the call; the managed side keeps the strings.
    let array = unsafe { libc::malloc(bytes).cast::<*mut c_char>() };

    if array.is_null() {
        return ptr::null_mut();
    }

    for (index, value) in values.into_iter().enumerate() {
        unsafe { *array.add(index) = to_c(value) };
    }

    array
}
