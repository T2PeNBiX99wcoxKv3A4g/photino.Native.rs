// The application-level entry points: the lifetime of the message loop, the dispatcher, the
// notifications that outlive a window, and the diagnostics about the runtime underneath.

use super::*;
use crate::dispatch;

/// Whether the record the managed side marshalled matches this build.
fn accepts_app(params: &PhotinoAppInitParams) -> bool {
    accepts(
        params.size,
        params.abi_version,
        std::mem::size_of::<PhotinoAppInitParams>(),
    )
}

/// Installs the application callbacks and identity. Returns 1 when the record was accepted.
///
/// This is the first call the managed side makes; it may run before the loop starts.
#[no_mangle]
pub extern "C" fn Photino_App_Initialize(params: *const PhotinoAppInitParams) -> u8 {
    if params.is_null() {
        return 0;
    }

    // SAFETY: the managed side passes the record it marshalled for this call.
    let params = unsafe { &*params };

    if !accepts_app(params) {
        return 0;
    }

    dispatch::install_app_callbacks(&params.callbacks);
    dispatch::set_app_identity(
        &text(params.app_name).unwrap_or_default(),
        &text(params.app_icon).unwrap_or_default(),
        &text(params.notification_registration_id).unwrap_or_default(),
        params.notifications_enabled != 0,
    );

    host::configure_notifications(
        &dispatch::app_name(),
        &dispatch::app_icon(),
        params.notifications_enabled != 0,
    );

    1
}

/// Installs the callbacks notification events report through.
#[no_mangle]
pub extern "C" fn Photino_App_SetNotificationCallbacks(
    callbacks: *const PhotinoNotificationCallbacks,
) -> u8 {
    if callbacks.is_null() {
        return 0;
    }

    // SAFETY: the managed side passes a record it marshalled for this call.
    dispatch::install_notification_callbacks(unsafe { &*callbacks });
    1
}

/// Runs the message loop until the application quits and returns its exit code. `instance` names
/// the window that pumps the loop, which is the one whose destruction ends the process.
#[no_mangle]
pub extern "C" fn Photino_App_Run(instance: *mut c_void) -> c_int {
    dispatch::run(instance)
}

/// Asks the application to quit. Returns 0 when the managed side cancelled the request.
#[no_mangle]
pub extern "C" fn Photino_App_Shutdown(exit_code: c_int, force: u8) -> u8 {
    u8::from(dispatch::request_shutdown(exit_code, force != 0))
}

#[no_mangle]
pub extern "C" fn Photino_App_IsRunning() -> u8 {
    u8::from(dispatch::is_running())
}

#[no_mangle]
pub extern "C" fn Photino_App_ExitCode() -> c_int {
    dispatch::exit_code()
}

/// Runs a callback on the loop thread, blocking until it has run. Returns 0 when it could not be
/// scheduled, in which case the managed side still owns everything the callback would have used.
#[no_mangle]
pub extern "C" fn Photino_App_Invoke(
    callback: Option<StateCallback>,
    state: *mut c_void,
) -> u8 {
    match callback {
        Some(callback) => u8::from(dispatch::invoke(callback, state)),
        None => 0,
    }
}

/// Queues a callback for the loop thread. Returns 0 when it could not be queued, in which case the
/// managed side must free `state` itself.
#[no_mangle]
pub extern "C" fn Photino_App_BeginInvoke(
    callback: Option<StateCallback>,
    release: Option<ReleaseCallback>,
    state: *mut c_void,
) -> u8 {
    match (callback, release) {
        (Some(callback), Some(release)) => {
            u8::from(dispatch::begin_invoke(callback, release, state))
        }
        _ => 0,
    }
}

/// Whether the calling thread is the loop thread.
#[no_mangle]
pub extern "C" fn Photino_App_CheckAccess() -> u8 {
    u8::from(dispatch::check_access())
}

/// Fills the dispatcher statistics the managed side asked for.
#[no_mangle]
pub extern "C" fn Photino_App_GetDispatchStats(out: *mut PhotinoDispatchStats) -> u8 {
    if out.is_null() {
        return 0;
    }

    dispatch::fill_stats(out);
    1
}

/// Shows a notification and returns its identifier, or one of the negative reasons below:
/// `0` when notifications are disabled, `-1` for an invalid request, `-2` when the platform
/// backend could not be started, `-3` when the platform refused to show it.
#[no_mangle]
pub extern "C" fn Photino_App_ShowNotification(
    title: *const c_char,
    body: *const c_char,
    icon: *const c_char,
) -> c_int {
    let title = string(title);
    let body = string(body);
    let icon = string(icon);

    if title.is_empty() && body.is_empty() {
        return -1;
    }

    if !dispatch::notifications_enabled() {
        return 0;
    }

    if !dispatch::is_running() {
        return 0;
    }

    let id = dispatch::next_notification_id();

    match host::show_app_notification(id, &title, &body, &icon, "", "", "") {
        Ok(()) => id,
        Err(code) => code,
    }
}

/// Fills the runtime information record. The strings are allocated here and freed by the managed
/// side with `Photino_FreeString`.
#[no_mangle]
pub extern "C" fn Photino_GetRuntimeInfo(out: *mut PhotinoRuntimeInfo) -> u8 {
    if out.is_null() {
        return 0;
    }

    // SAFETY: the caller passes a record it allocated for this call.
    let record = unsafe { &mut *out };

    if !accepts(
        record.size,
        record.abi_version,
        std::mem::size_of::<PhotinoRuntimeInfo>(),
    ) {
        return 0;
    }

    let details = host::runtime_details();

    record.platform = details.platform;
    record.os_name = alloc_string(&details.os_name);
    record.os_version = alloc_string(&details.os_version);
    record.os_arch = alloc_string(&details.os_arch);
    record.native_version = alloc_string(NATIVE_VERSION);
    record.webview_engine = alloc_string(&details.webview_engine);
    record.webview_version = alloc_string(&details.webview_version);
    record.detail = alloc_string(&details.detail);

    1
}

/// Shows a notification with the options the managed side asked for. Returns the identifier, or
/// one of the same negative reasons as `Photino_App_ShowNotification`.
#[no_mangle]
pub extern "C" fn Photino_App_ShowNotificationEx(
    params: *const PhotinoNotificationShowParams,
) -> c_int {
    if params.is_null() {
        return -1;
    }

    // SAFETY: the managed side passes the record it marshalled for this call.
    let params = unsafe { &*params };

    if !accepts(
        params.size,
        params.abi_version,
        std::mem::size_of::<PhotinoNotificationShowParams>(),
    ) {
        return -1;
    }

    let title = string(params.title);
    let body = string(params.body);
    let icon = string(params.icon);
    let button = string(params.button_label);

    if title.is_empty() && body.is_empty() {
        return -1;
    }

    if !dispatch::notifications_enabled() || !dispatch::is_running() {
        return 0;
    }

    let id = dispatch::next_notification_id();

    match host::show_app_notification(
        id,
        &title,
        &body,
        &icon,
        &button,
        &string(params.input_placeholder),
        &string(params.input_button_label),
    ) {
        Ok(()) => id,
        Err(code) => code,
    }
}