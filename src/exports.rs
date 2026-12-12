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
    pub fn release_browser() -> bool {
        false
    }
    pub fn attach_browser() -> bool {
        false
    }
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
    pub fn can_minimize() -> bool {
        false
    }
    pub fn can_maximize() -> bool {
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
    pub fn set_browser_accelerator_keys(_enabled: bool) {}
    pub fn set_grant_browser_permissions(_grant: bool) {}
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

// The entry points keep their `#[no_mangle]` names, so the cdylib exports them straight out of
// these modules; nothing in the crate calls them by name.
pub mod app;
pub mod dialogs;
pub mod plugins;
pub mod settings;
pub mod webview;
pub mod window;
