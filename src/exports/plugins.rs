// The platform extras: notifications, the tray icon, global hot keys, and shell shortcuts.

use super::*;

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
