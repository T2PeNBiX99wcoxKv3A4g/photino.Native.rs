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

/// A body buffer the managed side allocated for one answer. Ownership moves here, so it is read in
/// place and freed with the allocator the managed side used when the answer is dropped.
pub struct OwnedBytes {
    pointer: *mut u8,
    length: usize,
    free: unsafe fn(*mut c_void),
}

impl OwnedBytes {
    pub fn as_slice(&self) -> &[u8] {
        if self.pointer.is_null() || self.length == 0 {
            &[]
        } else {
            // SAFETY: the managed side allocated `length` readable bytes through `pointer`.
            unsafe { std::slice::from_raw_parts(self.pointer, self.length) }
        }
    }

    pub fn len(&self) -> usize {
        self.length
    }

    pub fn is_empty(&self) -> bool {
        self.length == 0
    }
}

impl Drop for OwnedBytes {
    fn drop(&mut self) {
        if !self.pointer.is_null() {
            // SAFETY: the pointer came from the allocator the managed side used.
            unsafe { (self.free)(self.pointer.cast()) };
        }
    }
}

/// One answer from the managed side, read out of the record it allocated.
pub struct Answer {
    pub status: c_int,
    pub content_type: String,
    pub headers: String,
    pub body: OwnedBytes,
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

    let body = OwnedBytes {
        pointer: record.body.cast::<u8>() as *mut u8,
        length: if record.body.is_null() || record.body_length <= 0 {
            0
        } else {
            record.body_length as usize
        },
        free,
    };

    free(record.content_type.cast());
    free(record.headers.cast());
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

#[cfg(test)]
mod answer_tests {
    use super::*;
    use std::ffi::CStr;
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::sync::Mutex;

    static SERIAL: Mutex<()> = Mutex::new(());
    static FREES: AtomicUsize = AtomicUsize::new(0);
    static BODY: AtomicUsize = AtomicUsize::new(0);
    static BODY_FREES: AtomicUsize = AtomicUsize::new(0);

    fn decode(value: *const c_char) -> String {
        if value.is_null() {
            return String::new();
        }

        // SAFETY: the test allocations are NUL-terminated UTF-8 strings.
        unsafe { CStr::from_ptr(value) }
            .to_string_lossy()
            .into_owned()
    }

    unsafe fn counting_free(pointer: *mut c_void) {
        if pointer.is_null() {
            return;
        }

        FREES.fetch_add(1, Ordering::SeqCst);

        if pointer as usize == BODY.load(Ordering::SeqCst) {
            BODY_FREES.fetch_add(1, Ordering::SeqCst);
        }

        // SAFETY: every test allocation comes from libc::malloc.
        unsafe { libc::free(pointer) };
    }

    fn reset() {
        FREES.store(0, Ordering::SeqCst);
        BODY.store(0, Ordering::SeqCst);
        BODY_FREES.store(0, Ordering::SeqCst);
    }

    fn alloc_bytes(bytes: &[u8]) -> *mut u8 {
        // SAFETY: the allocation is checked before it is written to.
        unsafe {
            let pointer = libc::malloc(bytes.len().max(1)).cast::<u8>();
            assert!(!pointer.is_null());

            if !bytes.is_empty() {
                std::ptr::copy_nonoverlapping(bytes.as_ptr(), pointer, bytes.len());
            }

            pointer
        }
    }

    fn alloc_cstr(value: &str) -> *mut c_char {
        // SAFETY: the allocation includes room for the terminating NUL.
        unsafe {
            let pointer = libc::malloc(value.len() + 1).cast::<u8>();
            assert!(!pointer.is_null());
            std::ptr::copy_nonoverlapping(value.as_ptr(), pointer, value.len());
            *pointer.add(value.len()) = 0;
            pointer.cast()
        }
    }

    fn make_record(
        status: c_int,
        content_type: Option<&str>,
        headers: Option<&str>,
        body: *mut u8,
        body_length: c_int,
        file: Option<&str>,
    ) -> *mut WebResourceResponse {
        let record = WebResourceResponse {
            status_code: status,
            content_type: content_type.map(alloc_cstr).unwrap_or(ptr::null_mut()),
            headers: headers.map(alloc_cstr).unwrap_or(ptr::null_mut()),
            body: body.cast(),
            body_length,
            file_path: file.map(alloc_cstr).unwrap_or(ptr::null_mut()),
        };

        // SAFETY: the record is allocated with the same allocator counting_free releases.
        unsafe {
            let pointer = libc::malloc(std::mem::size_of::<WebResourceResponse>())
                .cast::<WebResourceResponse>();
            assert!(!pointer.is_null());
            std::ptr::write(pointer, record);
            pointer
        }
    }

    #[test]
    fn null_answer_is_ignored() {
        let _guard = SERIAL.lock().unwrap_or_else(|error| error.into_inner());
        reset();

        assert!(unsafe { take_answer(ptr::null_mut(), decode, counting_free) }.is_none());
        unsafe { free_answer(ptr::null_mut(), counting_free) };

        assert_eq!(FREES.load(Ordering::SeqCst), 0);
    }

    #[test]
    fn take_answer_reads_body_in_place_and_frees_each_allocation_once() {
        let _guard = SERIAL.lock().unwrap_or_else(|error| error.into_inner());
        reset();

        let bytes = [b'a', b'b', b'c', 0, 0xff];
        let body = alloc_bytes(&bytes);
        BODY.store(body as usize, Ordering::SeqCst);

        let record = make_record(
            201,
            Some("text/plain"),
            Some("X-Test: yes\r\n"),
            body,
            bytes.len() as c_int,
            Some("/tmp/file"),
        );

        let answer = unsafe { take_answer(record, decode, counting_free) }.expect("answer");

        assert_eq!(answer.status, 201);
        assert_eq!(answer.content_type, "text/plain");
        assert_eq!(answer.headers, "X-Test: yes\r\n");
        assert_eq!(answer.file.as_deref(), Some("/tmp/file"));
        assert_eq!(answer.body.as_slice(), &bytes);
        assert_eq!(answer.body.len(), bytes.len());
        assert!(!answer.body.is_empty());

        // The record and its three owned strings are released; the body stays with the answer.
        assert_eq!(FREES.load(Ordering::SeqCst), 4);
        assert_eq!(BODY_FREES.load(Ordering::SeqCst), 0);

        drop(answer);

        assert_eq!(BODY_FREES.load(Ordering::SeqCst), 1);
        assert_eq!(FREES.load(Ordering::SeqCst), 5);
    }

    #[test]
    fn zero_length_and_null_bodies_are_empty_and_freed_correctly() {
        let _guard = SERIAL.lock().unwrap_or_else(|error| error.into_inner());

        reset();
        let body = alloc_bytes(&[]);
        BODY.store(body as usize, Ordering::SeqCst);
        let record = make_record(200, None, None, body, 0, None);
        let answer = unsafe { take_answer(record, decode, counting_free) }.expect("answer");

        assert!(answer.body.as_slice().is_empty());
        assert_eq!(answer.body.len(), 0);
        assert!(answer.body.is_empty());
        assert_eq!(BODY_FREES.load(Ordering::SeqCst), 0);

        drop(answer);

        assert_eq!(FREES.load(Ordering::SeqCst), 2);
        assert_eq!(BODY_FREES.load(Ordering::SeqCst), 1);

        reset();
        let record = make_record(200, None, None, ptr::null_mut(), 7, None);
        let answer = unsafe { take_answer(record, decode, counting_free) }.expect("answer");

        assert!(answer.body.as_slice().is_empty());
        assert_eq!(answer.body.len(), 0);
        assert!(answer.body.is_empty());

        drop(answer);

        assert_eq!(FREES.load(Ordering::SeqCst), 1);
        assert_eq!(BODY_FREES.load(Ordering::SeqCst), 0);
    }

    #[test]
    fn free_answer_releases_the_record_and_body() {
        let _guard = SERIAL.lock().unwrap_or_else(|error| error.into_inner());
        reset();

        let body = alloc_bytes(&[1, 2, 3]);
        BODY.store(body as usize, Ordering::SeqCst);

        let record = make_record(
            200,
            Some("text/plain"),
            Some("X: y"),
            body,
            3,
            Some("/tmp/other"),
        );

        unsafe { free_answer(record, counting_free) };

        assert_eq!(FREES.load(Ordering::SeqCst), 5);
        assert_eq!(BODY_FREES.load(Ordering::SeqCst), 1);
    }
}
