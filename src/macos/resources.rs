// macOS scheme handling: the handlers that answer the app's own URL schemes from managed code.

use super::*;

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

        let mut names = vec![NSString::from_str("Content-Type")];
        let mut values = vec![NSString::from_str(if answer.content_type.is_empty() {
            "application/octet-stream"
        } else {
            &answer.content_type
        })];

        if answer.file.is_some() {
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
                    let data = NSData::initWithBytes_length(
                        NSData::alloc(),
                        answer.body.as_ptr().cast(),
                        answer.body.len() as NSUInteger,
                    );

                    task.didReceiveData(&data);
                }
            }
        }

        task.didFinish();
    }
}

/// Sends a file in chunks, so a large download never passes through this process's heap at once.
fn stream_file(task: &ProtocolObject<dyn WKURLSchemeTask>, path: &str) {
    use objc2_foundation::NSFileHandle;

    // SAFETY: the handle reads a file the app named and is closed when it is dropped.
    unsafe {
        let Some(handle) = NSFileHandle::fileHandleForReadingAtPath(&NSString::from_str(path))
        else {
            return;
        };

        loop {
            #[allow(deprecated)]
            let chunk = handle.readDataOfLength(64 * 1024);

            if chunk.length() == 0 {
                break;
            }

            task.didReceiveData(&chunk);
        }

        #[allow(deprecated)]
        handle.closeFile();
    }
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
