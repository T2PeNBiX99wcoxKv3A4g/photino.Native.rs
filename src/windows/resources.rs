// The custom-scheme bridge: a page request is handed to managed code, and the answer, or the
// deferred reply that follows it, becomes a WebView2 response.

use super::*;

use std::collections::{HashMap, VecDeque};
use std::sync::MutexGuard;

use webview2_com::Microsoft::Web::WebView2::Win32::{
    self as wv, ICoreWebView2Deferral, ICoreWebView2Environment,
    ICoreWebView2WebResourceRequestedEventArgs,
};
use windows::core::{Interface, BOOL};
use windows::Win32::System::Com::{STGM_READ, STGM_SHARE_DENY_NONE};
use windows::Win32::UI::Shell::{SHCreateMemStream, SHCreateStreamOnFileEx};

/// Upper bound on early replies kept until their deferral registers. Normal replies resolve
/// immediately; this only bounds truly orphaned answers.
const MAX_PENDING_REPLIES: usize = 256;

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

/// An answer that arrived before the request's deferral was registered.
struct PendingReply {
    id: u64,
    answer: *mut WebResourceResponse,
    /// The window whose request was in flight, when known, so teardown can release the answer.
    hwnd: Option<HWND>,
}

// SAFETY: the pointer is owned by the state machine and only read or freed while the state lock is
// held or after it has been removed under that lock; freeing is allocator-thread-safe.
unsafe impl Send for PendingReply {}

/// The outcome of registering a deferral under the state lock.
enum DeferralOutcome {
    Pending(PendingReply),
    Registered,
}

/// The deferred-request state: registered deferrals, early replies waiting for their registration,
/// and requests whose managed handler is still running.
struct ResourceState<D> {
    deferred: HashMap<u64, D>,
    pending: VecDeque<PendingReply>,
    inflight: HashMap<u64, HWND>,
}

impl<D> Default for ResourceState<D> {
    fn default() -> Self {
        Self {
            deferred: HashMap::new(),
            pending: VecDeque::new(),
            inflight: HashMap::new(),
        }
    }
}

// SAFETY: all fields are accessed under the state mutex; window handles are only compared and the
// deferred COM objects are moved out on the thread that completes them.
unsafe impl<D: Send> Send for ResourceState<D> {}

impl<D> ResourceState<D> {
    fn start_inflight(&mut self, id: u64, hwnd: HWND) {
        self.inflight.insert(id, hwnd);
    }

    fn deferred(&self, id: u64) -> Option<&D> {
        self.deferred.get(&id)
    }

    fn take_deferred(&mut self, id: u64) -> Option<D> {
        self.deferred.remove(&id)
    }

    /// Removes the in-flight marker and any duplicate pending answer for an immediate response or
    /// a request that could not obtain a deferral.
    fn discard_inflight(&mut self, id: u64) -> Option<PendingReply> {
        self.inflight.remove(&id);
        self.take_pending(id)
    }

    /// Registers a deferral unless an early answer is waiting for it. Must be called under the
    /// state lock so a reply either lands in `pending` first or sees the registered deferral.
    fn register_deferral(&mut self, id: u64, make_deferred: impl FnOnce() -> D) -> DeferralOutcome {
        self.inflight.remove(&id);

        match self.take_pending(id) {
            Some(pending) => DeferralOutcome::Pending(pending),
            None => {
                self.deferred.insert(id, make_deferred());
                DeferralOutcome::Registered
            }
        }
    }

    fn insert_pending(&mut self, id: u64, answer: *mut WebResourceResponse) -> Vec<PendingReply> {
        let hwnd = self.inflight.get(&id).copied();
        let mut discarded = Vec::new();

        if let Some(index) = self.pending.iter().position(|pending| pending.id == id) {
            if let Some(old) = self.pending.remove(index) {
                discarded.push(old);
            }
        }

        self.pending.push_back(PendingReply { id, answer, hwnd });

        while self.pending.len() > MAX_PENDING_REPLIES {
            if let Some(old) = self.pending.pop_front() {
                discarded.push(old);
            }
        }

        discarded
    }

    fn take_pending(&mut self, id: u64) -> Option<PendingReply> {
        let index = self.pending.iter().position(|pending| pending.id == id)?;
        self.pending.remove(index)
    }

    /// Removes everything owned by a window that is going away. Pending answers with no known
    /// window are treated as orphans and released here as well.
    fn remove_window(
        &mut self,
        hwnd: HWND,
        hwnd_of: impl Fn(&D) -> HWND,
    ) -> (Vec<D>, Vec<PendingReply>) {
        let keys: Vec<u64> = self
            .deferred
            .iter()
            .filter(|(_, deferred)| hwnd_of(deferred) == hwnd)
            .map(|(id, _)| *id)
            .collect();
        let deferred = keys
            .into_iter()
            .filter_map(|id| self.deferred.remove(&id))
            .collect();

        let mut pending = Vec::new();
        let mut kept = VecDeque::with_capacity(self.pending.len());

        while let Some(reply) = self.pending.pop_front() {
            if reply.hwnd == Some(hwnd) || reply.hwnd.is_none() {
                pending.push(reply);
            } else {
                kept.push_back(reply);
            }
        }

        self.pending = kept;
        self.inflight.retain(|_, owner| *owner != hwnd);

        (deferred, pending)
    }
}

static STATE: Mutex<Option<ResourceState<Deferred>>> = Mutex::new(None);

fn lock_state() -> MutexGuard<'static, Option<ResourceState<Deferred>>> {
    STATE
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
}

/// Frees what managed code allocated: `AllocCoTaskMem` on that side is `CoTaskMemAlloc` here.
unsafe fn free_managed(pointer: *mut c_void) {
    CoTaskMemFree(Some(pointer as *const c_void));
}

/// Drops the answers that are still waiting for a window that no longer exists.
pub(super) fn forget(hwnd: HWND) {
    let (deferred, pending) = match lock_state().as_mut() {
        Some(state) => state.remove_window(hwnd, |deferred| deferred.hwnd),
        None => (Vec::new(), Vec::new()),
    };

    drop(deferred);

    for pending in pending {
        // SAFETY: the pending answer was never read and belongs to the request being dropped.
        unsafe { free_answer(pending.answer, free_managed) };
    }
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
        && !matches!(answer.status, 204 | 304)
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

    if !matches!(answer.status, 204 | 304)
        && !headers.to_ascii_lowercase().contains("content-length:")
        && answer.file.is_none()
    {
        use std::fmt::Write;
        let _ = write!(headers, "Content-Length: {}\r\n", answer.body.len());
    }

    trace(&format!(
        "reply status {} headers {:?}",
        answer.status, headers
    ));

    let body = answer.body.as_slice();

    // SAFETY: the body outlives the stream, which copies the bytes it needs before returning.
    let stream = file_stream.or_else(|| unsafe {
        SHCreateMemStream(if body.is_empty() { None } else { Some(body) })
    });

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
    let current = hwnd();

    // Look up the owner and, when none is known yet, park the answer in the same locked step so a
    // concurrent deferral registration either sees the pending answer or registers first.
    let (target, discarded) = {
        let mut guard = lock_state();
        let state = guard.get_or_insert_with(ResourceState::default);
        let owner = state.deferred(id).map(|deferred| deferred.hwnd);

        match current.or(owner) {
            Some(hwnd) => (Some(hwnd), Vec::new()),
            None => (None, state.insert_pending(id, answer)),
        }
    };

    if target.is_none() {
        for pending in discarded {
            // SAFETY: this answer was replaced by a newer one or dropped by the pending cap.
            unsafe { free_answer(pending.answer, free_managed) };
        }

        return;
    }

    let hwnd = target.unwrap_or_default();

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
    let deferred = match lock_state().as_mut() {
        Some(state) => state.take_deferred(id),
        None => None,
    };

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

        let current_hwnd = hwnd().unwrap_or_default();
        let id = next_resource_id();

        {
            let mut guard = lock_state();
            guard
                .get_or_insert_with(ResourceState::default)
                .start_inflight(id, current_hwnd);
        }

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
            }

            if let Some(deferral) = deferral {
                let outcome = {
                    let mut guard = lock_state();
                    let state = guard.get_or_insert_with(ResourceState::default);

                    state.register_deferral(id, || Deferred {
                        environment: environment.clone(),
                        args: args.clone(),
                        deferral: deferral.clone(),
                        hwnd: current_hwnd,
                    })
                };

                if let DeferralOutcome::Pending(pending) = outcome {
                    trace("resource: reply arrived before its deferral was registered");
                    finish(environment, args, pending.answer, Some(&deferral));
                }

                return;
            }

            let pending = {
                let mut guard = lock_state();
                guard
                    .as_mut()
                    .and_then(|state| state.discard_inflight(id))
            };

            if let Some(pending) = pending {
                trace("resource: answered pending reply without deferral");
                finish(environment, args, pending.answer, None);
            }

            return;
        }

        let duplicate = {
            let mut guard = lock_state();
            guard
                .as_mut()
                .and_then(|state| state.discard_inflight(id))
        };

        if let Some(duplicate) = duplicate {
            // The immediate handler answer wins; any duplicate early reply is freed.
            free_answer(duplicate.answer, free_managed);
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

#[cfg(test)]
mod tests {
    use super::*;

    fn window(address: usize) -> HWND {
        HWND(address as *mut std::ffi::c_void)
    }

    #[test]
    fn pending_reply_is_returned_when_deferral_registers_after_it() {
        let mut state = ResourceState::<u64>::default();
        let owner = window(1);

        state.start_inflight(7, owner);
        let discarded = state.insert_pending(7, ptr::null_mut());
        assert!(discarded.is_empty());

        match state.register_deferral(7, || 99) {
            DeferralOutcome::Pending(pending) => {
                assert_eq!(pending.id, 7);
                assert_eq!(pending.hwnd, Some(owner));
                assert!(pending.answer.is_null());
            }
            DeferralOutcome::Registered => panic!("pending reply should win"),
        }

        assert!(state.deferred(7).is_none());
        assert!(state.take_pending(7).is_none());
    }

    #[test]
    fn deferral_registered_first_is_used_by_a_later_reply() {
        let mut state = ResourceState::<u64>::default();

        state.start_inflight(7, window(1));

        match state.register_deferral(7, || 42) {
            DeferralOutcome::Registered => {}
            DeferralOutcome::Pending(_) => panic!("no pending reply yet"),
        }

        assert_eq!(state.deferred(7), Some(&42));
        assert!(state.take_pending(7).is_none());
        assert_eq!(state.take_deferred(7), Some(42));
        assert!(state.take_deferred(7).is_none());
    }

    #[test]
    fn pending_cap_evicts_the_oldest_and_duplicates_replace() {
        let mut state = ResourceState::<u64>::default();

        for id in 1..=MAX_PENDING_REPLIES as u64 {
            assert!(state.insert_pending(id, ptr::null_mut()).is_empty());
        }

        let discarded = state.insert_pending(MAX_PENDING_REPLIES as u64 + 1, ptr::null_mut());
        assert_eq!(discarded.len(), 1);
        assert_eq!(discarded[0].id, 1);
        assert_eq!(state.pending.len(), MAX_PENDING_REPLIES);

        let replaced = state.insert_pending(10, ptr::null_mut());
        assert_eq!(replaced.len(), 1);
        assert_eq!(replaced[0].id, 10);
        assert_eq!(state.pending.len(), MAX_PENDING_REPLIES);

        assert!(state.take_pending(1).is_none());
        assert!(state.take_pending(MAX_PENDING_REPLIES as u64 + 1).is_some());
    }

    #[test]
    fn forget_releases_only_entries_for_that_window() {
        let mut state = ResourceState::<HWND>::default();
        let first = window(1);
        let second = window(2);

        state.deferred.insert(4, first);
        state.deferred.insert(5, second);
        state.start_inflight(1, first);
        state.insert_pending(1, ptr::null_mut());
        state.start_inflight(2, second);
        state.insert_pending(2, ptr::null_mut());
        state.insert_pending(3, ptr::null_mut());

        let (deferred, pending) = state.remove_window(first, |hwnd| *hwnd);

        assert_eq!(deferred, vec![first]);
        assert_eq!(
            pending.iter().map(|reply| reply.id).collect::<Vec<_>>(),
            vec![1, 3]
        );
        assert!(state.deferred(4).is_none());
        assert!(state.deferred(5).is_some());
        assert!(state.inflight.contains_key(&2));
        assert!(!state.inflight.contains_key(&1));
        assert!(state.take_pending(1).is_none());
        assert!(state.take_pending(3).is_none());
        assert!(state.take_pending(2).is_some());
    }
}
