// Derived from Photino.Native (https://github.com/tryphotino/photino.Native),
// licensed under the Apache License, Version 2.0. Rewritten in Rust; see NOTICE.

//! A Rust implementation of the native half of Photino, behind the same C ABI the managed
//! library already speaks. Linux first: the window and the page are GTK 3 and WebKitGTK 4.1.

use std::ffi::{c_char, c_int, c_void, CStr};
use std::ptr;

pub type ClosingCallback = extern "C" fn() -> u8;
pub type VoidCallback = extern "C" fn();
pub type SizeCallback = extern "C" fn(c_int, c_int);
pub type MessageCallback = extern "C" fn(*const c_char);
pub type NotificationCallback = extern "C" fn(*const c_char);
/// Called with the id of the tray menu entry that was chosen, or "default" for a click on the icon.
pub type TrayCallback = extern "C" fn(*const c_char);
/// Called when a registered global hot key is pressed.
pub type HotkeyCallback = extern "C" fn();
pub type PopupCallback =
    extern "C" fn(*const c_char, *const c_char, c_int, c_int, c_int, c_int) -> u8;
pub type Action = extern "C" fn();
pub type MonitorsCallback = extern "C" fn(*const Monitor) -> c_int;

#[repr(C)]
pub struct Monitor {
    pub monitor: [c_int; 4],
    pub work: [c_int; 4],
    pub scale: f64,
}

#[repr(C)]
pub struct WebResourceResponse {
    pub status_code: c_int,
    pub content_type: *mut c_char,
    pub headers: *mut c_char,
    pub body: *const c_void,
    pub body_length: c_int,
    /// A file to stream instead of `body`; null means the body carries the content.
    pub file_path: *mut c_char,
}

pub type ResourceCallback = extern "C" fn(*const c_char, *const c_char) -> *mut WebResourceResponse;

/// Answers one request for one of the app's custom schemes, with the method, the headers and the
/// body of the request as well. This is what lets managed code serve a whole interface — pages,
/// scripts, images and calls with a body — without a local server.
///
/// Returning null means "later": the request waits for `Photino_ReplyResource(request_id, …)`, so
/// the caller is free to do its work off the thread the request arrived on.
pub type ResourceRequestCallback = extern "C" fn(
    request_id: u64,
    url: *const c_char,
    method: *const c_char,
    headers: *const c_char,
    body: *const u8,
    body_length: usize,
) -> *mut WebResourceResponse;

/// Handed out in order, one per request, so a reply can name the request it answers.
pub fn next_resource_id() -> u64 {
    static NEXT: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(1);

    NEXT.fetch_add(1, std::sync::atomic::Ordering::Relaxed)
}

/// One answer from the managed side, read out of the record it allocated.
pub struct Answer {
    pub status: c_int,
    pub content_type: String,
    pub headers: String,
    pub body: Vec<u8>,
    /// A file to stream instead of the body.
    pub file: Option<String>,
}

/// Reads one `WebResourceResponse` and frees it with the allocator the managed side used `free`
/// for; `decode` turns its strings into Rust ones, which are UTF-16 on Windows and UTF-8 elsewhere.
///
/// # Safety
///
/// `answer` must be a record the managed side allocated and handed over, and it is freed here.
pub unsafe fn take_answer(
    answer: *mut WebResourceResponse,
    decode: fn(*const c_char) -> String,
    free: unsafe fn(*mut c_void),
) -> Option<Answer> {
    if answer.is_null() {
        return None;
    }

    let record = &*answer;

    let status = if record.status_code > 0 {
        record.status_code
    } else {
        200
    };

    let content_type = if record.content_type.is_null() {
        String::new()
    } else {
        decode(record.content_type)
    };

    let headers = if record.headers.is_null() {
        String::new()
    } else {
        decode(record.headers)
    };

    let file = if record.file_path.is_null() {
        None
    } else {
        Some(decode(record.file_path))
    }
    .filter(|path| !path.is_empty());

    let body = if record.body.is_null() || record.body_length <= 0 {
        Vec::new()
    } else {
        std::slice::from_raw_parts(record.body.cast::<u8>(), record.body_length as usize).to_vec()
    };

    free(record.content_type.cast());
    free(record.headers.cast());
    free(record.body as *mut c_void);
    free(record.file_path.cast());
    free(answer.cast());

    Some(Answer {
        status,
        content_type,
        headers,
        body,
        file,
    })
}

/// Frees a record for a request that no longer exists, without reading it.
///
/// # Safety
///
/// Same as `take_answer`.
pub unsafe fn free_answer(answer: *mut WebResourceResponse, free: unsafe fn(*mut c_void)) {
    if answer.is_null() {
        return;
    }

    let record = &*answer;

    free(record.content_type.cast());
    free(record.headers.cast());
    free(record.body as *mut c_void);
    free(record.file_path.cast());
    free(answer.cast());
}

/// The handler set with `Photino_SetResourceHandler`, per window: a scheme request is answered by
/// the window whose page asked, and the constructor's legacy handler is the fallback.
#[repr(C)]
pub struct PhotinoInitParams {
    pub start_string: *const c_char,
    pub start_url: *const c_char,
    pub title: *const c_char,
    pub window_icon_file: *const c_char,
    pub temporary_files_path: *const c_char,
    pub user_agent: *const c_char,
    pub browser_control_init_parameters: *const c_char,
    pub notification_registration_id: *const c_char,
    pub native_parent: *mut c_void,
    pub closing_handler: Option<ClosingCallback>,
    pub focus_in_handler: Option<VoidCallback>,
    pub focus_out_handler: Option<VoidCallback>,
    pub resized_handler: Option<SizeCallback>,
    pub maximized_handler: Option<VoidCallback>,
    pub restored_handler: Option<VoidCallback>,
    pub minimized_handler: Option<VoidCallback>,
    pub moved_handler: Option<SizeCallback>,
    pub web_message_received_handler: Option<MessageCallback>,
    pub popup_requested_handler: Option<PopupCallback>,
    pub custom_scheme_names: [*const c_char; 16],
    pub custom_scheme_handler: Option<ResourceCallback>,
    pub left: c_int,
    pub top: c_int,
    pub width: c_int,
    pub height: c_int,
    pub zoom: c_int,
    pub min_width: c_int,
    pub min_height: c_int,
    pub max_width: c_int,
    pub max_height: c_int,
    pub center_on_initialize: u8,
    pub chromeless: u8,
    pub transparent: u8,
    pub context_menu_enabled: u8,
    pub dev_tools_enabled: u8,
    pub full_screen: u8,
    pub maximized: u8,
    pub minimized: u8,
    pub resizable: u8,
    pub topmost: u8,
    pub use_os_default_location: u8,
    pub use_os_default_size: u8,
    pub grant_browser_permissions: u8,
    pub media_autoplay_enabled: u8,
    pub file_system_access_enabled: u8,
    pub web_security_enabled: u8,
    pub javascript_clipboard_access_enabled: u8,
    pub media_stream_enabled: u8,
    pub smooth_scrolling_enabled: u8,
    pub ignore_certificate_errors_enabled: u8,
    pub notifications_enabled: u8,
    pub browser_accelerator_keys_enabled: u8,
}

fn text(value: *const c_char) -> Option<String> {
    if value.is_null() {
        return None;
    }

    // SAFETY: the managed side always passes a NUL-terminated UTF-8 string.
    Some(
        unsafe { CStr::from_ptr(value) }
            .to_string_lossy()
            .into_owned(),
    )
}

/// Everything the constructor was told, for the getters the managed side may call later.
#[derive(Clone, Default)]
pub struct Settings {
    pub user_agent: String,
    pub transparent: bool,
    pub context_menu: bool,
    pub dev_tools: bool,
    pub grant_browser_permissions: bool,
    pub media_autoplay: bool,
    pub file_system_access: bool,
    pub web_security: bool,
    pub javascript_clipboard: bool,
    pub media_stream: bool,
    pub smooth_scrolling: bool,
    pub ignore_certificate_errors: bool,
    pub notifications: bool,
    pub browser_accelerator_keys: bool,
}

static SETTINGS: std::sync::Mutex<Option<Settings>> = std::sync::Mutex::new(None);

pub fn store_settings(params: &PhotinoInitParams) {
    let settings = Settings {
        user_agent: text(params.user_agent).unwrap_or_default(),
        transparent: params.transparent != 0,
        context_menu: params.context_menu_enabled != 0,
        dev_tools: params.dev_tools_enabled != 0,
        grant_browser_permissions: params.grant_browser_permissions != 0,
        media_autoplay: params.media_autoplay_enabled != 0,
        file_system_access: params.file_system_access_enabled != 0,
        web_security: params.web_security_enabled != 0,
        javascript_clipboard: params.javascript_clipboard_access_enabled != 0,
        media_stream: params.media_stream_enabled != 0,
        smooth_scrolling: params.smooth_scrolling_enabled != 0,
        ignore_certificate_errors: params.ignore_certificate_errors_enabled != 0,
        notifications: params.notifications_enabled != 0,
        browser_accelerator_keys: params.browser_accelerator_keys_enabled != 0,
    };

    if let Ok(mut slot) = SETTINGS.lock() {
        *slot = Some(settings);
    }
}

pub fn settings() -> Option<Settings> {
    SETTINGS.lock().ok()?.clone()
}

pub fn update_settings(change: impl FnOnce(&mut Settings)) {
    if let Ok(mut slot) = SETTINGS.lock() {
        if let Some(settings) = slot.as_mut() {
            change(settings);
        }
    }
}

#[cfg(target_os = "windows")]
#[path = "windows/mod.rs"]
mod windows_backend;

#[cfg(target_os = "macos")]
#[path = "macos/mod.rs"]
mod macos_backend;

#[cfg(target_os = "linux")]
#[path = "linux/mod.rs"]
mod platform;

mod exports;
