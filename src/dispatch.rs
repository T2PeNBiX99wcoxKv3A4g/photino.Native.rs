// The application lifetime and the dispatcher: the one place that knows whether the message loop is
// running, which callbacks the managed side installed, and what is waiting to run on the loop
// thread.
//
// Callbacks arrive on whatever thread the platform's backend produced them on. Everything the
// dispatcher hands to a handler is therefore either already on the loop thread or queued to it; a
// handler is never called from a worker thread by accident.

use std::collections::VecDeque;
use std::ffi::{c_int, c_void};
use std::sync::atomic::{AtomicBool, AtomicI32, AtomicU32, AtomicU64, Ordering};
use std::sync::Mutex;

use crate::abi::*;

#[cfg(target_os = "linux")]
use crate::platform as host;

#[cfg(target_os = "windows")]
use crate::windows_backend as host;

#[cfg(target_os = "macos")]
use crate::macos_backend as host;

#[cfg(not(any(target_os = "linux", target_os = "windows", target_os = "macos")))]
mod unsupported_host {
    use super::*;

    pub fn post_wakeup() {}
    pub fn invoke_state(callback: StateCallback, state: *mut c_void) {
        callback(state);
    }
    pub fn on_ui_thread() -> bool {
        true
    }
    pub fn run_loop() -> c_int {
        0
    }
    pub fn claim_loop(_id: u64) {}
    pub fn quit_loop(_code: c_int) {}
    pub fn notify_session_shutdown(_reason: u8) -> bool {
        false
    }
}

#[cfg(not(any(target_os = "linux", target_os = "windows", target_os = "macos")))]
use unsupported_host as host;

/// One callback the managed side asked to run on the loop thread.
struct Pending {
    callback: StateCallback,
    release: ReleaseCallback,
    state: usize,
}

// SAFETY: the pointers are opaque values the managed side owns; they are only dereferenced by the
// handler, which runs on the loop thread exactly as the managed side asked.
unsafe impl Send for Pending {}

static QUEUE: Mutex<VecDeque<Pending>> = Mutex::new(VecDeque::new());

static RUNNING: AtomicBool = AtomicBool::new(false);
static SHUTTING_DOWN: AtomicBool = AtomicBool::new(false);
static EXIT_CODE: AtomicI32 = AtomicI32::new(0);

static PICKUPS: AtomicU64 = AtomicU64::new(0);
static INVOKE_FAILURES: AtomicU64 = AtomicU64::new(0);
static BEGIN_INVOKE_FAILURES: AtomicU64 = AtomicU64::new(0);
static NEXT_NOTIFICATION: AtomicU32 = AtomicU32::new(1);

#[derive(Clone, Copy, Default)]
struct AppCallbacks {
    startup: Option<StateCallback>,
    shutdown_requested: Option<ShutdownRequestedCallback>,
    exit: Option<ExitCallback>,
    state: usize,
}

// SAFETY: the callbacks are plain function pointers and an opaque state value owned by the managed
// side; the mutex serialises access.
unsafe impl Send for AppCallbacks {}

#[derive(Clone, Copy, Default)]
struct NotificationCallbacks {
    activated: Option<NotificationIdCallback>,
    action_activated: Option<NotificationActionCallback>,
    #[cfg_attr(not(target_os = "windows"), allow(dead_code))]
    input_activated: Option<NotificationInputCallback>,
    #[cfg_attr(target_os = "macos", allow(dead_code))]
    dismissed: Option<NotificationDismissedCallback>,
    #[cfg_attr(target_os = "macos", allow(dead_code))]
    failed: Option<NotificationIdCallback>,
    state: usize,
}

// SAFETY: as above.
unsafe impl Send for NotificationCallbacks {}

static APP: Mutex<AppCallbacks> = Mutex::new(AppCallbacks {
    startup: None,
    shutdown_requested: None,
    exit: None,
    state: 0,
});
static NOTIFICATION_CALLBACKS: Mutex<NotificationCallbacks> = Mutex::new(NotificationCallbacks {
    activated: None,
    action_activated: None,
    input_activated: None,
    dismissed: None,
    failed: None,
    state: 0,
});
static APP_NAME: Mutex<String> = Mutex::new(String::new());
static APP_ICON: Mutex<String> = Mutex::new(String::new());
static NOTIFICATION_ID: Mutex<String> = Mutex::new(String::new());
static NOTIFICATIONS_ENABLED: AtomicBool = AtomicBool::new(true);

/// Installs the application callbacks. Replacing them is allowed; the last one wins.
pub fn install_app_callbacks(callbacks: &PhotinoAppCallbacks) {
    if let Ok(mut slot) = APP.lock() {
        *slot = AppCallbacks {
            startup: callbacks.startup,
            shutdown_requested: callbacks.shutdown_requested,
            exit: callbacks.exit,
            state: callbacks.state as usize,
        };
    }
}

/// Installs the notification callbacks.
pub fn install_notification_callbacks(callbacks: &PhotinoNotificationCallbacks) {
    if let Ok(mut slot) = NOTIFICATION_CALLBACKS.lock() {
        *slot = NotificationCallbacks {
            activated: callbacks.activated,
            action_activated: callbacks.action_activated,
            input_activated: callbacks.input_activated,
            dismissed: callbacks.dismissed,
            failed: callbacks.failed,
            state: callbacks.state as usize,
        };
    }
}

pub fn set_app_identity(name: &str, icon: &str, notification_id: &str, notifications: bool) {
    if let Ok(mut slot) = APP_NAME.lock() {
        *slot = name.to_string();
    }
    if let Ok(mut slot) = APP_ICON.lock() {
        *slot = icon.to_string();
    }
    if let Ok(mut slot) = NOTIFICATION_ID.lock() {
        *slot = notification_id.to_string();
    }
    NOTIFICATIONS_ENABLED.store(notifications, Ordering::Release);
}

pub fn app_name() -> String {
    APP_NAME.lock().map(|slot| slot.clone()).unwrap_or_default()
}

pub fn app_icon() -> String {
    APP_ICON.lock().map(|slot| slot.clone()).unwrap_or_default()
}

#[cfg_attr(not(target_os = "windows"), allow(dead_code))]
pub fn notification_id() -> String {
    NOTIFICATION_ID
        .lock()
        .map(|slot| slot.clone())
        .unwrap_or_default()
}

pub fn notifications_enabled() -> bool {
    NOTIFICATIONS_ENABLED.load(Ordering::Acquire)
}

pub fn next_notification_id() -> c_int {
    let id = NEXT_NOTIFICATION.fetch_add(1, Ordering::Relaxed);

    if id == 0 {
        NEXT_NOTIFICATION.fetch_add(1, Ordering::Relaxed) as c_int
    } else {
        id as c_int
    }
}

pub fn is_running() -> bool {
    RUNNING.load(Ordering::Acquire)
}

pub fn is_shutting_down() -> bool {
    SHUTTING_DOWN.load(Ordering::Acquire)
}

pub fn exit_code() -> c_int {
    EXIT_CODE.load(Ordering::Acquire)
}

fn set_exit_code(code: c_int) {
    EXIT_CODE.store(code, Ordering::Release);
}

/// Whether the calling thread is the one that owns the message loop.
pub fn check_access() -> bool {
    host::on_ui_thread()
}

/// Runs `callback` now when the caller is the loop thread, and on the loop thread otherwise. The
/// caller blocks until the work has run, so it can free whatever the callback borrowed afterwards.
pub fn invoke(callback: StateCallback, state: *mut c_void) -> bool {
    if check_access() {
        callback(state);
        return true;
    }

    if !is_running() || is_shutting_down() {
        INVOKE_FAILURES.fetch_add(1, Ordering::Relaxed);
        return false;
    }

    host::invoke_state(callback, state);
    true
}

/// Queues `callback` for the loop thread. The managed side keeps ownership of `state` until either
/// the callback runs (and it releases it in its own completion path) or `release` is called for it,
/// which happens here when the entry cannot be queued or when the loop ends with it still pending.
pub fn begin_invoke(
    callback: StateCallback,
    release: ReleaseCallback,
    state: *mut c_void,
) -> bool {
    if !is_running() || is_shutting_down() {
        BEGIN_INVOKE_FAILURES.fetch_add(1, Ordering::Relaxed);
        return false;
    }

    let queued = {
        let Ok(mut queue) = QUEUE.lock() else {
            BEGIN_INVOKE_FAILURES.fetch_add(1, Ordering::Relaxed);
            return false;
        };

        if is_shutting_down() {
            false
        } else {
            queue.push_back(Pending {
                callback,
                release,
                state: state as usize,
            });
            true
        }
    };

    if !queued {
        BEGIN_INVOKE_FAILURES.fetch_add(1, Ordering::Relaxed);
        return false;
    }

    host::post_wakeup();
    true
}

/// Runs everything queued. Called from the loop thread, by the platform's wake-up.
pub fn drain() {
    if !check_access() {
        return;
    }

    let mut batch = VecDeque::new();

    if let Ok(mut queue) = QUEUE.lock() {
        std::mem::swap(&mut batch, &mut *queue);
    }

    if batch.is_empty() {
        return;
    }

    let mut iterator = batch.into_iter();

    while let Some(pending) = iterator.next() {
        if is_shutting_down() {
            // The rest never ran: give their state back to the managed side.
            release(pending.release, pending.state);
            for pending in iterator.by_ref() {
                release(pending.release, pending.state);
            }
            return;
        }

        (pending.callback)(pending.state as *mut c_void);
        PICKUPS.fetch_add(1, Ordering::Relaxed);
    }
}

fn release(release: ReleaseCallback, state: usize) {
    release(state as *mut c_void);
}

/// Frees everything that is still queued, for the end of the loop.
pub fn release_pending() {
    let mut batch = VecDeque::new();

    if let Ok(mut queue) = QUEUE.lock() {
        std::mem::swap(&mut batch, &mut *queue);
    }

    for pending in batch {
        release(pending.release, pending.state);
    }
}

/// Fills the statistics record the managed side asked for.
pub fn fill_stats(out: *mut PhotinoDispatchStats) {
    if out.is_null() {
        return;
    }

    let pending = QUEUE.lock().map(|queue| queue.len()).unwrap_or(0);

    // SAFETY: the caller passes a record it allocated for this call.
    unsafe {
        *out = PhotinoDispatchStats {
            size: std::mem::size_of::<PhotinoDispatchStats>() as u32,
            abi_version: ABI_VERSION,
            pending: pending.min(u32::MAX as usize) as u32,
            pickups: PICKUPS.load(Ordering::Relaxed),
            invoke_failures: INVOKE_FAILURES.load(Ordering::Relaxed),
            begin_invoke_failures: BEGIN_INVOKE_FAILURES.load(Ordering::Relaxed),
        };
    }
}

fn startup() {
    let callbacks = APP.lock().map(|slot| *slot).unwrap_or_default();

    if let Some(callback) = callbacks.startup {
        callback(callbacks.state as *mut c_void);
    }
}

fn apply_exit(code: c_int) -> c_int {
    let callbacks = APP.lock().map(|slot| *slot).unwrap_or_default();

    match callbacks.exit {
        Some(callback) => callback(code, callbacks.state as *mut c_void),
        None => code,
    }
}

/// Runs the message loop until something quits it, then reports the exit code the managed side
/// chose. The first caller becomes the application and names the window that pumps the loop; a
/// window's `WaitForExit` goes through here too.
pub fn run(owner: *mut c_void) -> c_int {
    if RUNNING.swap(true, Ordering::AcqRel) {
        // Already running: this is a window that asked to wait, and the loop belongs to someone
        // else. Waiting on it is the best available answer.
        while RUNNING.load(Ordering::Acquire) {
            std::thread::sleep(std::time::Duration::from_millis(10));
        }
        return exit_code();
    }

    SHUTTING_DOWN.store(false, Ordering::Release);
    set_exit_code(0);

    // The window that pumps the loop owns it: destroying that one ends the process, while a popup
    // or a floating button only closes. Only the managed side knows which window asked to run, so
    // it names it here; without it the loop could only be ended by an explicit shutdown.
    host::claim_loop(owner as u64);

    startup();

    let code = host::run_loop();

    RUNNING.store(false, Ordering::Release);
    SHUTTING_DOWN.store(true, Ordering::Release);

    // A hot key or a notification that arrived in the last moments is not going to run.
    release_pending();

    let code = apply_exit(code);
    set_exit_code(code);
    code
}

/// Asks the application to quit. The managed side can refuse once, through the shutdown callback.
pub fn request_shutdown(code: c_int, force: bool) -> bool {
    if !force {
        let callbacks = APP.lock().map(|slot| *slot).unwrap_or_default();

        if let Some(callback) = callbacks.shutdown_requested {
            if callback(SHUTDOWN_APPLICATION, callbacks.state as *mut c_void) != 0 {
                return false;
            }
        }
    }

    SHUTTING_DOWN.store(true, Ordering::Release);
    set_exit_code(code);
    host::quit_loop(code);
    true
}

/// The platform tells the session is ending. Returns false when the managed side asked to cancel.
#[cfg_attr(not(target_os = "windows"), allow(dead_code))]
pub fn session_shutdown(reason: u8) -> bool {
    let callbacks = APP.lock().map(|slot| *slot).unwrap_or_default();

    match callbacks.shutdown_requested {
        Some(callback) => callback(reason, callbacks.state as *mut c_void) == 0,
        None => true,
    }
}

/// Reports a notification event on the loop thread. Used by the platform backends.
pub fn notification_activated(id: c_int) {
    let callbacks = NOTIFICATION_CALLBACKS
        .lock()
        .map(|slot| *slot)
        .unwrap_or_default();

    if let Some(callback) = callbacks.activated {
        callback(id, callbacks.state as *mut c_void);
    }
}

pub fn notification_action(id: c_int, index: c_int) {
    let callbacks = NOTIFICATION_CALLBACKS
        .lock()
        .map(|slot| *slot)
        .unwrap_or_default();

    if let Some(callback) = callbacks.action_activated {
        callback(id, index, callbacks.state as *mut c_void);
    }
}

#[cfg_attr(not(target_os = "windows"), allow(dead_code))]
pub fn notification_input(id: c_int, response: &str) {
    let callbacks = NOTIFICATION_CALLBACKS
        .lock()
        .map(|slot| *slot)
        .unwrap_or_default();

    if let Some(callback) = callbacks.input_activated {
        let text = alloc_string(response);
        callback(id, text, callbacks.state as *mut c_void);
        // SAFETY: the string was allocated just above for this call.
        unsafe { free_string(text) };
    }
}

#[cfg_attr(target_os = "macos", allow(dead_code))]
pub fn notification_dismissed(id: c_int, reason: u8) {
    let callbacks = NOTIFICATION_CALLBACKS
        .lock()
        .map(|slot| *slot)
        .unwrap_or_default();

    if let Some(callback) = callbacks.dismissed {
        callback(id, reason, callbacks.state as *mut c_void);
    }
}

#[cfg_attr(target_os = "macos", allow(dead_code))]
pub fn notification_failed(id: c_int) {
    let callbacks = NOTIFICATION_CALLBACKS
        .lock()
        .map(|slot| *slot)
        .unwrap_or_default();

    if let Some(callback) = callbacks.failed {
        callback(id, callbacks.state as *mut c_void);
    }
}

