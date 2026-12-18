// The custom-scheme bridge: a page request is handed to managed code, and the answer, or the
// deferred reply that follows it, becomes a WebKit response.

use super::*;
use std::ffi::{CStr, CString};
/// Registers the caller's schemes with WebKit, answering through the window that asked.
///
/// Every window shares one web context, so a scheme is registered once; the handler is looked up
/// per request from the web view that made it.
pub fn register_schemes(names: &[*const c_char; 16], handler: Option<ResourceCallback>) {
    use webkit2gtk::URISchemeRequestExt;

    // The constructor's handler belongs to this window, and the shared scheme looks it up again.
    if let Some(handler) = handler {
        with_mut(|window| window.legacy_handler = Some(handler));
    }

    let context_key = with(|window| window.context_key.clone()).unwrap_or_default();

    CONTEXTS.with(|slot| {
        let mut contexts = slot.borrow_mut();
        let entry = contexts
            .entry(context_key.clone())
            .or_insert_with(|| make_context(&context_key));

        for name in names.iter().filter(|name| !name.is_null()) {
            let scheme = text(*name).unwrap_or_default();

            if !entry.registered.insert(scheme.clone()) {
                continue;
            }

            entry.context.register_uri_scheme(&scheme, move |request| {
                let (rich, legacy) = match request.web_view().as_ref().and_then(id_of_view) {
                    Some(id) => WINDOWS.with(|slot| {
                        let windows = slot.borrow();
                        let window = windows.get(&id);

                        (
                            window.and_then(|window| window.resource_handler),
                            window.and_then(|window| window.legacy_handler),
                        )
                    }),
                    None => (None, None),
                };

                let uri = request.uri().unwrap_or_default();
                let method = request
                    .http_method()
                    .map(|method| method.to_string())
                    .unwrap_or_else(|| "GET".into());

                // A body is only there for methods that carry one; reading the whole stream is what
                // the ABI expects, and it is small for the calls an interface makes.
                let body: Vec<u8> = match request.http_body() {
                    Some(stream) => {
                        let mut buffer = Vec::new();
                        let mut chunk = [0u8; 8192];

                        loop {
                            let read = stream
                                .read(&mut chunk, None::<&gtk::gio::Cancellable>)
                                .unwrap_or(0);

                            if read <= 0 {
                                break;
                            }

                            buffer.extend_from_slice(&chunk[..read as usize]);
                        }

                        buffer
                    }
                    None => Vec::new(),
                };

                // The request headers travel to managed code exactly like the response ones: one
                // "Name: value" per line. WebKit only exposes them since 2.36.
                let mut header_text = String::new();

                if let Some(headers) = request.http_headers() {
                    headers.foreach(|name, value| {
                        header_text.push_str(name);
                        header_text.push_str(": ");
                        header_text.push_str(value);
                        header_text.push_str("\r\n");
                    });
                }

                let uri_c = CString::new(uri.as_bytes()).unwrap_or_default();
                let method_c = CString::new(method.as_bytes()).unwrap_or_default();
                let headers_c = CString::new(header_text).unwrap_or_default();

                let Some(rich) = rich else {
                    // The managed side reads its arguments during the call only.
                    let answer = legacy.map(|legacy| legacy(uri_c.as_ptr(), headers_c.as_ptr()));
                    finish_scheme(&request, answer.unwrap_or(ptr::null_mut()));
                    return;
                };

                let id = next_resource_id();

                // The managed side reads its arguments during the call only.
                let answer = rich(
                    id,
                    uri_c.as_ptr(),
                    method_c.as_ptr(),
                    headers_c.as_ptr(),
                    body.as_ptr(),
                    body.len(),
                );

                if answer.is_null() {
                    // The managed side answers later; the request waits for it.
                    DEFERRED.with(|slot| {
                        slot.borrow_mut().insert(id, request.clone());
                    });

                    return;
                }

                finish_scheme(&request, answer);
            });
        }
    });
}

/// Answers one request, streaming a file when the answer names one.
fn finish_scheme(request: &webkit2gtk::URISchemeRequest, answer: *mut WebResourceResponse) {
    use webkit2gtk::{URISchemeRequestExt, URISchemeResponse, URISchemeResponseExt};

    // SAFETY: the managed side allocated the record for one read, and this frees it with the
    // allocator it used.
    let Some(answer) = (unsafe { take_answer(answer, managed_string, free_managed) }) else {
        return;
    };

    let response = match answer.file {
        Some(path) => {
            let file = gtk::gio::File::for_path(&path);

            let Ok(stream) = file.read(None::<&gtk::gio::Cancellable>) else {
                return;
            };

            let length = file
                .query_info(
                    "standard::size",
                    gtk::gio::FileQueryInfoFlags::NONE,
                    None::<&gtk::gio::Cancellable>,
                )
                .map(|info| info.size())
                .unwrap_or(-1);

            URISchemeResponse::new(&stream, length)
        }
        None => {
            let body = answer.body.as_slice();
            let stream = gtk::gio::MemoryInputStream::from_bytes(&glib::Bytes::from(body));

            URISchemeResponse::new(&stream, body.len() as i64)
        }
    };

    // All response headers beyond Content-Type travel in a Soup header block; Content-Type stays on
    // the response so WebKit never sees it twice.
    let mut content_type = String::new();
    let mut has_content_type = false;
    let http_headers = soup::MessageHeaders::new(soup::MessageHeadersType::Response);
    let mut has_headers = false;

    for line in answer.headers.lines() {
        let line = line.trim();

        if line.is_empty() {
            continue;
        }

        let Some((name, value)) = line.split_once(':') else {
            continue;
        };

        let name = name.trim();
        let value = value.trim();

        if name.is_empty() {
            continue;
        }

        if name.eq_ignore_ascii_case("content-type") {
            has_content_type = true;
            if !value.is_empty() {
                content_type = value.to_string();
            }
            continue;
        }

        http_headers.append(name, value);
        has_headers = true;
    }

    if !has_content_type && !matches!(answer.status, 204 | 304) {
        content_type = answer.content_type;
    }

    if !content_type.is_empty() {
        response.set_content_type(&content_type);
    }

    if has_headers {
        response.set_http_headers(http_headers);
    }

    if answer.status > 0 {
        response.set_status(answer.status as u32, None);
    }

    request.finish_with_response(&response);
}

/// The answer to a request that was left open; the GTK thread finishes it.
pub fn reply_resource(id: u64, answer: *mut WebResourceResponse) {
    // A pointer is not `Send`, and the request must be finished where it was made.
    let answer = answer as usize;

    glib::MainContext::default().invoke(move || {
        let request = DEFERRED.with(|slot| slot.borrow_mut().remove(&id));

        match request {
            Some(request) => finish_scheme(&request, answer as *mut WebResourceResponse),
            // SAFETY: nothing will read the answer, so it is only freed.
            None => unsafe { free_answer(answer as *mut WebResourceResponse, free_managed) },
        }
    });
}

/// A string the managed side allocated: UTF-8 here, and it stays alive for the call.
fn managed_string(value: *const c_char) -> String {
    if value.is_null() {
        return String::new();
    }

    // SAFETY: the managed side NUL-terminates the string.
    unsafe { CStr::from_ptr(value) }
        .to_string_lossy()
        .into_owned()
}

/// Frees what managed code allocated: `AllocCoTaskMem` is `malloc` here.
unsafe fn free_managed(pointer: *mut c_void) {
    libc::free(pointer);
}

pub(super) fn serde_escape(value: &str) -> String {
    let mut out = String::with_capacity(value.len());

    for ch in value.chars() {
        match ch {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            ch if (ch as u32) < 0x20 => out.push_str(&format!("\\u{:04x}", ch as u32)),
            ch => out.push(ch),
        }
    }

    out
}

/// Stores the handler that answers the active window's scheme requests.
pub fn set_resource_handler(handler: Option<ResourceRequestCallback>) {
    with_mut(|window| window.resource_handler = handler);
}
