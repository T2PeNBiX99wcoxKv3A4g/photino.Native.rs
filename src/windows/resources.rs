// The custom-scheme bridge: a page request is handed to managed code, and the answer, or the
// deferred reply that follows it, becomes a WebView2 response.

use super::*;

use webview2_com::Microsoft::Web::WebView2::Win32::{
    self as wv, ICoreWebView2Deferral, ICoreWebView2Environment,
    ICoreWebView2WebResourceRequestedEventArgs,
};
use windows::core::{Interface, BOOL};
use windows::Win32::System::Com::{STGM_READ, STGM_SHARE_DENY_NONE};
use windows::Win32::UI::Shell::{SHCreateMemStream, SHCreateStreamOnFileEx};

/// Drops the answers that are still waiting for a window that no longer exists.
pub(super) fn forget(hwnd: HWND) {
    if let Ok(mut slot) = DEFERRED.lock() {
        if let Some(map) = slot.as_mut() {
            map.retain(|_, deferred| deferred.hwnd != hwnd);
        }
    }
}

/// One scheme request waiting for its answer from managed code.
struct Deferred {
    environment: ICoreWebView2Environment,
    args: ICoreWebView2WebResourceRequestedEventArgs,
    deferral: ICoreWebView2Deferral,
    /// The window the request came from: the answer is completed on its thread, and the managed
    /// side names no window when it replies.
    hwnd: HWND,
}

// SAFETY: the map and its objects are only touched on the window's thread — the handler and the
// posted reply both run there — and the mutex keeps the map itself sound.
unsafe impl Send for Deferred {}

static DEFERRED: Mutex<Option<std::collections::HashMap<u64, Deferred>>> = Mutex::new(None);

/// Frees what managed code allocated: `AllocCoTaskMem` on that side is `CoTaskMemAlloc` here.
unsafe fn free_managed(pointer: *mut c_void) {
    CoTaskMemFree(Some(pointer as *const c_void));
}

/// Turns the record managed code returned into a WebView2 response, streaming a file when the
/// answer names one, and completes the deferral that held the request.
fn finish(
    environment: &ICoreWebView2Environment,
    args: &ICoreWebView2WebResourceRequestedEventArgs,
    answer: *mut WebResourceResponse,
    deferral: Option<&ICoreWebView2Deferral>,
) {
    // SAFETY: the managed side allocated every pointer for exactly one read, and the allocator it
    // used is the one this frees with.
    let Some(answer) = (unsafe { take_answer(answer, auto_string, free_managed) }) else {
        if let Some(deferral) = deferral {
            unsafe {
                let _ = deferral.Complete();
            }
        }

        return;
    };

    let mut headers = String::new();

    if !answer.content_type.is_empty()
        && !answer
            .headers
            .to_ascii_lowercase()
            .contains("content-type:")
    {
        headers.push_str(&format!("Content-Type: {}\r\n", answer.content_type));
    }

    if !answer.headers.is_empty() {
        headers.push_str(&answer.headers);

        if !headers.ends_with("\r\n") {
            headers.push_str("\r\n");
        }
    }

    // A file is handed to WebView2 as a stream over the file, so a large download never passes
    // through this process's heap.
    let file_stream = answer.file.as_deref().and_then(|path| {
        // SAFETY: opening a readable stream over a file the app named.
        unsafe {
            SHCreateStreamOnFileEx(
                &HSTRING::from(path),
                STGM_READ.0 | STGM_SHARE_DENY_NONE.0,
                0,
                false,
                None,
            )
            .ok()
        }
    });

    if answer.file.is_some() && file_stream.is_none() {
        trace(&format!("resource: could not open {:?}", answer.file));
    }

    if !headers.to_ascii_lowercase().contains("content-length:") && answer.file.is_none() {
        headers.push_str(&format!("Content-Length: {}\r\n", answer.body.len()));
    }

    trace(&format!(
        "reply status {} headers {:?}",
        answer.status, headers
    ));

    // SAFETY: the body outlives the stream, which copies nothing until it is read.
    let stream = file_stream.or_else(|| unsafe { SHCreateMemStream(Some(&answer.body)) });

    if let Some(stream) = stream {
        let reason = wide(reason_phrase(answer.status));
        let headers_wide = wide(&headers);
        let mut response = None;

        // SAFETY: the environment and args belong to this request; the response is set before the
        // deferral completes.
        unsafe {
            let stream = wv::IStream::from_raw(stream.into_raw());
            if environment
                .CreateWebResourceResponse(
                    &stream,
                    answer.status,
                    PWSTR(reason.as_ptr() as *mut u16),
                    PWSTR(headers_wide.as_ptr() as *mut u16),
                    &mut response,
                )
                .is_ok()
            {
                if let Some(response) = response {
                    let _ = args.SetResponse(&response);
                }
            }
        }
    }

    if let Some(deferral) = deferral {
        // SAFETY: this is the deferral the request was held with.
        unsafe {
            let _ = deferral.Complete();
        }
    }
}

/// The answer to a request that was left open: set it on the window thread, where WebView2 expects
/// it, and complete the request there.
pub fn reply_resource(id: u64, answer: *mut WebResourceResponse) {
    // The managed side names no window when it answers, so the request says which one it came from.
    let owner = DEFERRED.lock().ok().and_then(|slot| {
        slot.as_ref()
            .and_then(|map| map.get(&id))
            .map(|deferred| deferred.hwnd)
    });

    let Some(hwnd) = hwnd().or(owner) else {
        // SAFETY: nothing will read the answer, so it is just freed.
        unsafe { free_answer(answer, free_managed) };
        return;
    };

    // SAFETY: only reads the thread that owns the handle.
    if unsafe { GetWindowThreadProcessId(hwnd, None) == GetCurrentThreadId() } {
        complete_resource(id, answer);
        return;
    }

    // SAFETY: the window procedure frees the pointer, which came from managed code with
    // CoTaskMemAlloc and stays valid until it does.
    unsafe {
        if PostMessageW(
            Some(hwnd),
            WM_RESOURCE_REPLY,
            WPARAM(id as usize),
            LPARAM(answer as isize),
        )
        .is_err()
        {
            free_answer(answer, free_managed);
        }
    }
}

/// Runs on the window thread: takes the waiting request and answers it.
pub(super) fn complete_resource(id: u64, answer: *mut WebResourceResponse) {
    let deferred = DEFERRED
        .lock()
        .ok()
        .and_then(|mut slot| slot.as_mut().and_then(|map| map.remove(&id)));

    let Some(deferred) = deferred else {
        // SAFETY: the request is gone, so the answer is only freed.
        unsafe { free_answer(answer, free_managed) };
        return;
    };

    finish(
        &deferred.environment,
        &deferred.args,
        answer,
        Some(&deferred.deferral),
    );
}

/// The reason phrase for the status codes an app is likely to answer with.
fn reason_phrase(status: i32) -> &'static str {
    match status {
        200 => "OK",
        201 => "Created",
        204 => "No Content",
        206 => "Partial Content",
        301 => "Moved Permanently",
        302 => "Found",
        304 => "Not Modified",
        400 => "Bad Request",
        401 => "Unauthorized",
        403 => "Forbidden",
        404 => "Not Found",
        405 => "Method Not Allowed",
        409 => "Conflict",
        416 => "Range Not Satisfiable",
        500 => "Internal Server Error",
        503 => "Service Unavailable",
        _ => "",
    }
}

/// Answers one scheme request from managed code and hands the result back to WebView2.
pub(super) fn serve_resource(
    id: Option<u64>,
    environment: &ICoreWebView2Environment,
    args: &ICoreWebView2WebResourceRequestedEventArgs,
) {
    trace("resource requested");
    // SAFETY: the request and its strings are alive for the length of this callback.
    unsafe {
        let mut request = None;
        if args.Request(&mut request).is_err() {
            return;
        }
        let Some(request) = request else {
            return;
        };

        let mut uri_raw = PWSTR::null();
        let uri = if request.Uri(&mut uri_raw).is_ok() {
            take_string(uri_raw)
        } else {
            String::new()
        };

        let mut method_raw = PWSTR::null();
        let method = if request.Method(&mut method_raw).is_ok() {
            take_string(method_raw)
        } else {
            String::new()
        };

        trace(&format!("resource {method} {uri}"));
        let mut header_text = String::new();

        let mut headers = None;
        if request.Headers(&mut headers).is_ok() {
            if let Some(headers) = headers {
                let mut iterator = None;
                if headers.GetIterator(&mut iterator).is_ok() {
                    if let Some(iterator) = iterator {
                        let mut current = BOOL(1);

                        while current.as_bool() {
                            let mut name = PWSTR::null();
                            let mut value = PWSTR::null();

                            if iterator.GetCurrentHeader(&mut name, &mut value).is_ok() {
                                header_text.push_str(&take_string(name));
                                header_text.push_str(": ");
                                header_text.push_str(&take_string(value));
                                header_text.push_str("\r\n");
                            }

                            let mut next = BOOL(0);

                            if iterator.MoveNext(&mut next).ok().is_err() || !next.as_bool() {
                                break;
                            }

                            current = next;
                        }
                    }
                }
            }
        }

        let mut body = Vec::new();

        let mut content = None;
        if request.Content(&mut content).is_ok() {
            if let Some(content) = content {
                let mut chunk = [0u8; 16384];

                loop {
                    let mut read = 0u32;

                    if content
                        .Read(
                            chunk.as_mut_ptr().cast(),
                            chunk.len() as u32,
                            Some(&mut read),
                        )
                        .ok()
                        .is_err()
                        || read == 0
                    {
                        break;
                    }

                    body.extend_from_slice(&chunk[..read as usize]);
                }
            }
        }

        // The request belongs to the window whose page asked, not to whichever window exists.
        let (handler, legacy) = match id {
            Some(id) => {
                let windows = WINDOWS.lock().ok();
                let windows = windows.as_ref().and_then(|slot| slot.as_ref());

                match windows.and_then(|windows| windows.get(&id)) {
                    Some(window) => (window.0.resource_handler, window.0.legacy_handler),
                    None => (None, None),
                }
            }
            None => (None, None),
        };

        trace(&format!(
            "resource handler installed: {}",
            handler.is_some() || legacy.is_some()
        ));

        let Some(handler) = handler else {
            let Some(legacy) = legacy else {
                return;
            };

            let uri_c = wide(&uri);
            let headers_c = wide(&header_text);

            let answer = legacy(
                uri_c.as_ptr() as *const c_char,
                headers_c.as_ptr() as *const c_char,
            );
            finish(environment, args, answer, None);

            return;
        };

        let uri_c = wide(&uri);
        let method_c = wide(&method);
        let headers_c = wide(&header_text);

        let id = next_resource_id();

        let answer = handler(
            id,
            uri_c.as_ptr() as *const c_char,
            method_c.as_ptr() as *const c_char,
            headers_c.as_ptr() as *const c_char,
            body.as_ptr(),
            body.len(),
        );

        if answer.is_null() {
            // The managed side answers later, so the request is held open until it does.
            // SAFETY: the deferral belongs to this event, and the args stay valid while it is held.
            let mut deferral = None;
            if let Err(error) = args.GetDeferral(&mut deferral).ok() {
                trace(&format!("resource: no deferral ({error:?})"));
            } else if let Some(deferral) = deferral {
                if let Ok(mut slot) = DEFERRED.lock() {
                    slot.get_or_insert_with(std::collections::HashMap::new)
                        .insert(
                            id,
                            Deferred {
                                environment: environment.clone(),
                                args: args.clone(),
                                deferral,
                                hwnd: hwnd().unwrap_or_default(),
                            },
                        );
                }
            }

            return;
        }

        trace(&format!("resource answer {:?}", answer));
        finish(environment, args, answer, None);
    }
}

pub fn register_schemes(_names: &[*const c_char; 16], handler: Option<ResourceCallback>) {
    // Windows registers every scheme when the environment is created, which create() does from the
    // same list in the constructor. WebView2 cannot add a scheme to a live environment, so a name
    // that only arrives here cannot be honoured; the handler it carries belongs to this window.
    if let Some(handler) = handler {
        with_mut(|window| window.legacy_handler = Some(handler));
    }
}

/// Stores the handler that answers the active window's scheme requests.
pub fn set_resource_handler(handler: Option<ResourceRequestCallback>) {
    with_mut(|window| window.resource_handler = handler);
}
