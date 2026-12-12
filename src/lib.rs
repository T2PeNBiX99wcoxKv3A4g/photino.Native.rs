// Derived from Photino.Native (https://github.com/tryphotino/photino.Native),
// licensed under the Apache License, Version 2.0. Rewritten in Rust; see NOTICE.

//! A Rust implementation of the native half of Photino, behind the same C ABI the managed
//! library already speaks. Linux first: the window and the page are GTK 3 and WebKitGTK 4.1.

use std::ffi::{c_char, c_int, c_void};
use std::ptr;

mod abi;
mod dispatch;
// The maximize and minimize state machine, which only the Linux backend needs so far; every
// platform builds and tests it, because it is plain logic with no toolkit behind it.
#[cfg_attr(not(target_os = "linux"), allow(dead_code))]
mod window_state;

pub use abi::*;

// The callbacks that are still shaped like a plain C function: they are registered per feature
// (tray, hot key, monitors, resource answer) rather than per window, so they carry no handler state.
/// The legacy notification click, which carries the activation argument as a string.
pub type NotificationCallback = extern "C" fn(*const c_char);
pub type Action = extern "C" fn();
/// Called with the id of the tray menu entry that was chosen, or "default" for a click on the icon.
pub type TrayCallback = extern "C" fn(*const c_char);
/// Called when a registered global hot key is pressed.
pub type HotkeyCallback = extern "C" fn();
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
    pub zoom_enabled: bool,
    pub status_bar: bool,
    pub general_autofill: bool,
    pub password_autosave: bool,
    pub reputation_checking: bool,
    pub zoom: c_int,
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
        zoom_enabled: params.zoom_enabled != 0,
        status_bar: params.status_bar_enabled != 0,
        general_autofill: params.general_autofill_enabled != 0,
        password_autosave: params.password_autosave_enabled != 0,
        reputation_checking: params.reputation_checking_required != 0,
        zoom: if params.zoom > 0 { params.zoom } else { 100 },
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
