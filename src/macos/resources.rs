// macOS scheme handling: the handlers that answer the app's own URL schemes from managed code.

use super::*;
use objc2_foundation::{NSError, NSPOSIXErrorDomain};
use std::io::Read;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;

/// One file answer being streamed off the main thread, kept here so the task only receives calls
/// on the main thread and a stop request can cancel the transfer.
struct ActiveStream {
    task: Retained<ProtocolObject<dyn WKURLSchemeTask>>,
    cancelled: Arc<AtomicBool>,
}

/// Stores the handler that answers the active window's scheme requests.
pub fn set_resource_handler(handler: Option<ResourceRequestCallback>) {
    with_mut(|window| window.resource_handler = handler);
}

/// The handlers of the window whose page made a scheme request.
fn resource_handlers(
    id: Option<u64>,
) -> (Option<ResourceRequestCallback>, Option<ResourceCallback>) {
    let Some(id) = id else {
        return (None, None);
    };

    WINDOWS
        .with(|slot| {
            let windows = slot.borrow();
            let window = windows.get(&id)?;

            Some((window.resource_handler, window.legacy_handler))
        })
        .unwrap_or((None, None))
}

thread_local! {
    /// The scheme handlers of every window, kept alive while the window is.
    pub(super) static SCHEME_HANDLERS: RefCell<std::collections::HashMap<u64, Vec<Retained<SchemeHandler>>>> =
        RefCell::new(std::collections::HashMap::new());

    /// Scheme requests waiting for an answer that arrives later.
    static DEFERRED: RefCell<std::collections::HashMap<u64, Retained<ProtocolObject<dyn WKURLSchemeTask>>>> =
        RefCell::new(std::collections::HashMap::new());

    /// File answers being streamed in the background.
    static STREAMS: RefCell<std::collections::HashMap<u64, ActiveStream>> =
        RefCell::new(std::collections::HashMap::new());
}

// Answers the app's own schemes from managed code. WebKit hands over one task per request and the
// task is completed with a response, the bytes and a finish.
define_class!(
    #[unsafe(super(NSObject))]
    #[thread_kind = MainThreadOnly]
    #[name = "PhotinoSchemeHandler"]
    pub(super) struct SchemeHandler;

    unsafe impl NSObjectProtocol for SchemeHandler {}

    unsafe impl WKURLSchemeHandler for SchemeHandler {
        #[unsafe(method(webView:startURLSchemeTask:))]
        unsafe fn start(&self, web_view: &WKWebView, task: &ProtocolObject<dyn WKURLSchemeTask>) {
            answer(id_of_view(web_view), task);
        }

        #[unsafe(method(webView:stopURLSchemeTask:))]
        unsafe fn stop(&self, _web_view: &WKWebView, task: &ProtocolObject<dyn WKURLSchemeTask>) {
            // WebKit cancelled the request, so the task is dropped and a later reply finds nothing
            // to deliver; the answer it carries is freed by reply_resource then.
            let asked = std::ptr::from_ref(task) as usize;

            DEFERRED.with(|slot| {
                slot.borrow_mut()
                    .retain(|_, known| std::ptr::from_ref(&**known) as usize != asked);
            });

            // A file that is still streaming is stopped before another chunk reaches the task.
            STREAMS.with(|slot| {
                let mut streams = slot.borrow_mut();
                let cancelled: Vec<u64> = streams
                    .iter()
                    .filter(|(_, stream)| std::ptr::from_ref(&*stream.task) as usize == asked)
                    .map(|(id, _)| *id)
                    .collect();

                for id in cancelled {
                    if let Some(stream) = streams.remove(&id) {
                        stream.cancelled.store(true, Ordering::Release);
                    }
                }
            });
        }
    }
);

impl SchemeHandler {
    pub(super) fn new(mtm: MainThreadMarker) -> Retained<Self> {
        let this = Self::alloc(mtm);
        // SAFETY: NSObject's init takes no arguments and returns the object.
        unsafe { msg_send![this, init] }
    }
}

/// Reads a request back to managed code, copies the answer into an NSHTTPURLResponse, and frees
/// everything managed code allocated for it.
fn answer(window_id: Option<u64>, task: &ProtocolObject<dyn WKURLSchemeTask>) {
    let _scope = window_id.map(scope_id);

    // SAFETY: the task and the request it returns are alive for the length of this call.
    let (id, url_c, method_c, headers_c, body) = unsafe {
        let request = task.request();

        let url = request
            .URL()
            .and_then(|url| url.absoluteString())
            .map(|url| url.to_string())
            .unwrap_or_default();
        let method = request
            .HTTPMethod()
            .map(|method| method.to_string())
            .unwrap_or_else(|| "GET".to_string());

        let header_text = match request.allHTTPHeaderFields() {
            Some(fields) => {
                let (names, values) = fields.to_vecs();

                names
                    .iter()
                    .zip(values.iter())
                    .map(|(name, value)| format!("{}: {}\r\n", name, value))
                    .collect::<String>()
            }
            None => String::new(),
        };

        let body = request
            .HTTPBody()
            .map(|data| data.to_vec())
            .unwrap_or_default();

        (
            next_resource_id(),
            std::ffi::CString::new(url).unwrap_or_default(),
            std::ffi::CString::new(method).unwrap_or_default(),
            std::ffi::CString::new(header_text).unwrap_or_default(),
            body,
        )
    };

    let (rich, legacy) = resource_handlers(window_id);

    let Some(rich) = rich else {
        let answer = match legacy {
            Some(legacy) => legacy(url_c.as_ptr(), headers_c.as_ptr()),
            None => std::ptr::null_mut(),
        };

        deliver(task, answer);
        return;
    };

    // SAFETY: the managed side reads its arguments during the call only.
    let answer = rich(
        id,
        url_c.as_ptr(),
        method_c.as_ptr(),
        headers_c.as_ptr(),
        body.as_ptr(),
        body.len(),
    );

    if answer.is_null() {
        // The managed side answers later; WebKit keeps the task alive for it.
        if let Some(retained) = retain(task) {
            DEFERRED.with(|slot| {
                slot.borrow_mut().insert(id, retained);
            });
        }

        return;
    }

    deliver(task, answer);
}

/// The answer to a request that was left open, delivered on the main thread.
pub fn reply_resource(id: u64, answer: *mut WebResourceResponse) {
    // A pointer is not `Send`, and WebKit is only driven from the main thread.
    let answer = answer as usize;

    dispatch2::DispatchQueue::main().exec_async(move || {
        let task = DEFERRED.with(|slot| slot.borrow_mut().remove(&id));

        match task {
            Some(task) => deliver(&task, answer as *mut WebResourceResponse),
            // SAFETY: nothing will read the answer, so it is only freed.
            None => unsafe { free_answer(answer as *mut WebResourceResponse, free_managed) },
        }
    });
}

/// Keeps a WebKit task alive after the callback that handed it over returns.
fn retain(
    task: &ProtocolObject<dyn WKURLSchemeTask>,
) -> Option<Retained<ProtocolObject<dyn WKURLSchemeTask>>> {
    // SAFETY: the object is a live WebKit task; retaining it adds one reference.
    unsafe {
        Retained::retain(
            task as *const ProtocolObject<dyn WKURLSchemeTask>
                as *mut ProtocolObject<dyn WKURLSchemeTask>,
        )
    }
}

/// Copies one answer into the task WebKit is waiting on, streaming a file when the answer names one.
fn deliver(task: &ProtocolObject<dyn WKURLSchemeTask>, answer: *mut WebResourceResponse) {
    // SAFETY: the managed side allocated the record for one read, and this frees it with the
    // allocator it used.
    let Some(answer) = (unsafe { take_answer(answer, managed_string, free_managed) }) else {
        return;
    };

    let status = answer.status as isize;
    let length = match answer.file.as_deref().and_then(file_length) {
        Some(length) => length,
        None => answer.body.len(),
    };

    // SAFETY: building the response from values that outlive the call.
    unsafe {
        let request = task.request();

        let has_content_type_header = answer
            .headers
            .lines()
            .filter_map(|line| line.split_once(':'))
            .any(|(name, _)| name.trim().eq_ignore_ascii_case("content-type"));

        let mut names = Vec::new();
        let mut values = Vec::new();

        if !answer.content_type.is_empty()
            && !matches!(answer.status, 204 | 304)
            && !has_content_type_header
        {
            names.push(NSString::from_str("Content-Type"));
            values.push(NSString::from_str(&answer.content_type));
        }

        if answer.file.is_some() && !matches!(answer.status, 204 | 304) {
            names.push(NSString::from_str("Content-Length"));
            values.push(NSString::from_str(&length.to_string()));
        }

        for line in answer.headers.split("\r\n").filter(|line| !line.is_empty()) {
            if let Some((name, value)) = line.split_once(':') {
                names.push(NSString::from_str(name.trim()));
                values.push(NSString::from_str(value.trim()));
            }
        }

        let mut keys: Vec<std::ptr::NonNull<ProtocolObject<dyn NSCopying>>> = names
            .iter()
            .map(|key| std::ptr::NonNull::from(ProtocolObject::from_ref(&**key)))
            .collect();

        let mut objects: Vec<std::ptr::NonNull<NSString>> = values
            .iter()
            .map(|value| std::ptr::NonNull::from(&**value))
            .collect();

        let fields = NSDictionary::<NSString, NSString>::dictionaryWithObjects_forKeys_count(
            objects.as_mut_ptr(),
            keys.as_mut_ptr(),
            values.len() as NSUInteger,
        );

        let Some(url) = request.URL() else {
            return;
        };

        let Some(response) = NSHTTPURLResponse::initWithURL_statusCode_HTTPVersion_headerFields(
            NSHTTPURLResponse::alloc(),
            &url,
            status,
            Some(ns_string!("HTTP/1.1")),
            Some(&fields),
        ) else {
            return;
        };

        task.didReceiveResponse(&response);

        match answer.file.as_deref() {
            Some(path) => stream_file(task, path),
            None => {
                if !answer.body.is_empty() {
                    let body = answer.body.as_slice();
                    let data = NSData::initWithBytes_length(
                        NSData::alloc(),
                        body.as_ptr().cast(),
                        body.len() as NSUInteger,
                    );

                    task.didReceiveData(&data);
                }

                task.didFinish();
            }
        }
    }
}

/// Sends a file in chunks: reading happens on a background queue and each chunk is delivered to
/// the task on the main queue, so a large download neither blocks the run loop nor passes through
/// this process's heap at once.
fn posix_error(code: i32) -> Retained<NSError> {
    // SAFETY: Foundation copies the domain and code into a new error object.
    unsafe {
        NSError::errorWithDomain_code_userInfo(NSPOSIXErrorDomain, code as isize, None)
    }
}

/// Reports a file answer that could not be read on the main thread.
fn fail_task(task: &ProtocolObject<dyn WKURLSchemeTask>, code: i32) {
    let error = posix_error(code);

    // SAFETY: the task came from WebKit on the main thread and was not completed or stopped.
    unsafe { task.didFailWithError(&error) };
}

fn stream_file(task: &ProtocolObject<dyn WKURLSchemeTask>, path: &str) {
    let Some(retained) = retain(task) else {
        fail_task(task, libc::EIO);
        return;
    };

    let id = next_resource_id();
    let cancelled = Arc::new(AtomicBool::new(false));

    STREAMS.with(|slot| {
        slot.borrow_mut().insert(
            id,
            ActiveStream {
                task: retained,
                cancelled: cancelled.clone(),
            },
        );
    });

    let path = path.to_string();
    let queue = dispatch2::DispatchQueue::global_queue(dispatch2::GlobalQueueIdentifier::Priority(
        dispatch2::DispatchQueueGlobalPriority::Default,
    ));

    queue.exec_async(move || {
        let mut buffer = vec![0u8; 64 * 1024];
        let mut failure = None;

        match std::fs::File::open(&path) {
            Ok(mut file) => loop {
                if cancelled.load(Ordering::Acquire) {
                    return;
                }

                let read = match file.read(&mut buffer) {
                    Ok(0) => break,
                    Ok(read) => read,
                    Err(error) => {
                        failure = Some(error.raw_os_error().unwrap_or(libc::EIO));
                        break;
                    }
                };
                let chunk = buffer[..read].to_vec();
                let main_cancelled = cancelled.clone();

                dispatch2::DispatchQueue::main().exec_sync(move || {
                    if main_cancelled.load(Ordering::Acquire) {
                        return;
                    }

                    let task = STREAMS.with(|slot| {
                        slot.borrow().get(&id).map(|stream| stream.task.clone())
                    });

                    if let Some(task) = task {
                        // SAFETY: the task lives in STREAMS while this runs on the main thread.
                        unsafe {
                            let data = NSData::initWithBytes_length(
                                NSData::alloc(),
                                chunk.as_ptr().cast(),
                                chunk.len() as NSUInteger,
                            );

                            task.didReceiveData(&data);
                        }
                    }
                });
            },
            Err(error) => failure = Some(error.raw_os_error().unwrap_or(libc::EIO)),
        }

        dispatch2::DispatchQueue::main().exec_sync(move || {
            if cancelled.load(Ordering::Acquire) {
                return;
            }

            let Some(stream) = STREAMS.with(|slot| slot.borrow_mut().remove(&id)) else {
                return;
            };

            match failure {
                Some(code) => {
                    let error = posix_error(code);
                    // SAFETY: the task lives in STREAMS and is failed on the main thread.
                    unsafe { stream.task.didFailWithError(&error) };
                }
                None => {
                    // SAFETY: the task lives in STREAMS and is completed on the main thread.
                    unsafe { stream.task.didFinish() };
                }
            }
        });
    });
}

fn file_length(path: &str) -> Option<usize> {
    std::fs::metadata(path).ok().map(|meta| meta.len() as usize)
}

/// A string the managed side allocated: UTF-8 here, and it stays alive for the call.
fn managed_string(value: *const c_char) -> String {
    if value.is_null() {
        return String::new();
    }

    // SAFETY: the managed side NUL-terminates the string.
    unsafe { std::ffi::CStr::from_ptr(value) }
        .to_string_lossy()
        .into_owned()
}

/// Frees what managed code allocated: `AllocCoTaskMem` is `malloc` here.
unsafe fn free_managed(pointer: *mut c_void) {
    libc::free(pointer);
}

pub fn register_schemes(_names: &[*const c_char; 16], handler: Option<ResourceCallback>) {
    // The schemes were registered on the web view's configuration in create(): WebKit does not let
    // a scheme be added to a view that already exists. The handler belongs to this window.
    if let Some(handler) = handler {
        with_mut(|window| window.legacy_handler = Some(handler));
    }
}
