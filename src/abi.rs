// The contract between the managed library and this native layer.
//
// Everything that crosses the boundary lives here: the versioned parameter records, the callback
// shapes, the value ranges the two sides share, and the allocation helpers that make one side own
// the memory the other reads.

use std::ffi::{c_char, c_int, c_void, CStr};
use std::ptr;

/// The version of the boundary described by this file. A managed build that was compiled against a
/// different value is refused instead of being read through the wrong layout.
pub const ABI_VERSION: u32 = 2;

/// Values of `PhotinoWindowState`.
pub const STATE_NORMAL: u8 = 0;
pub const STATE_MINIMIZED: u8 = 1;
pub const STATE_MAXIMIZED: u8 = 2;
pub const STATE_FULL_SCREEN: u8 = 3;

/// Values of `reason` in the shutdown-requested callback.
pub const SHUTDOWN_APPLICATION: u8 = 0;
pub const SHUTDOWN_LOGOFF: u8 = 1;
pub const SHUTDOWN_SYSTEM: u8 = 2;
pub const SHUTDOWN_UNKNOWN: u8 = 3;

/// Values of `reason` in the notification-dismissed callback.
pub const DISMISS_USER: u8 = 0;
pub const DISMISS_APPLICATION: u8 = 1;
pub const DISMISS_TIMEOUT: u8 = 2;
pub const DISMISS_UNKNOWN: u8 = 3;

/// Values of `PhotinoRuntimeInfo::platform`.
pub const PLATFORM_UNKNOWN: c_int = 0;
pub const PLATFORM_WINDOWS: c_int = 1;
pub const PLATFORM_LINUX: c_int = 2;
pub const PLATFORM_MACOS: c_int = 3;

// Callbacks. Every one of them carries the `state` the managed side stored with the window or the
// application, so a handler never has to look the caller up again.
pub type StateCallback = extern "C" fn(*mut c_void);
pub type ReleaseCallback = extern "C" fn(*mut c_void);
/// Returns 1 to keep the window open.
pub type ClosingCallback = extern "C" fn(*mut c_void) -> u8;
pub type FlagsCallback = extern "C" fn(u8, *mut c_void);
pub type SizeCallbackState = extern "C" fn(c_int, c_int, *mut c_void);
pub type TextCallbackState = extern "C" fn(*const c_char, *mut c_void);
/// A web message with the page it came from.
pub type MessageCallbackState = extern "C" fn(*const c_char, *const c_char, *mut c_void);
/// Returns 1 to cancel or to say the request was handled.
pub type TextDecisionCallback = extern "C" fn(*const c_char, *mut c_void) -> u8;
pub type StateChangedCallback = extern "C" fn(u8, u8, *mut c_void);
/// Returns 1 to cancel the shutdown.
pub type ShutdownRequestedCallback = extern "C" fn(u8, *mut c_void) -> u8;
/// Returns the exit code the process should end with.
pub type ExitCallback = extern "C" fn(c_int, *mut c_void) -> c_int;
pub type NotificationIdCallback = extern "C" fn(c_int, *mut c_void);
pub type NotificationActionCallback = extern "C" fn(c_int, c_int, *mut c_void);
pub type NotificationInputCallback = extern "C" fn(c_int, *const c_char, *mut c_void);
pub type NotificationDismissedCallback = extern "C" fn(c_int, u8, *mut c_void);
/// Returns one of the `PERMISSION_*` states for the request.
pub type PermissionCallback = extern "C" fn(u8, *const c_char, *mut c_void) -> u8;
/// Reports the result of a script, already JSON when the engine gives JSON.
pub type ScriptCallback = extern "C" fn(u8, *const c_char, *mut c_void);
/// Reports the kind of process that failed.
pub type ProcessFailedCallback = extern "C" fn(u8, *mut c_void);

// The permission kinds both sides agree on.
pub const PERMISSION_UNKNOWN: u8 = 0;
pub const PERMISSION_MEDIA: u8 = 1;
pub const PERMISSION_GEOLOCATION: u8 = 2;
pub const PERMISSION_NOTIFICATIONS: u8 = 3;
pub const PERMISSION_CLIPBOARD: u8 = 4;
pub const PERMISSION_OTHER: u8 = 5;

// What the application decided about a request.
pub const PERMISSION_DEFAULT: u8 = 0;
pub const PERMISSION_ALLOW: u8 = 1;
pub const PERMISSION_DENY: u8 = 2;

// The process kinds a failure can name.
pub const PROCESS_UNKNOWN: u8 = 0;
pub const PROCESS_RENDERER: u8 = 1;
pub const PROCESS_GPU: u8 = 2;
pub const PROCESS_UTILITY: u8 = 3;

/// What the managed side hands over for the window, in the order the native side reads it.
///
/// `size` and `abi_version` are the first two fields on purpose: the native side refuses a record it
/// was not compiled against before it looks at anything else.
#[repr(C)]
pub struct PhotinoInitParams {
    pub size: u32,
    pub abi_version: u32,
    /// Handed back to every window callback below.
    pub state: *mut c_void,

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
    pub focus_in_handler: Option<StateCallback>,
    pub focus_out_handler: Option<StateCallback>,
    pub resized_handler: Option<SizeCallbackState>,
    pub moved_handler: Option<SizeCallbackState>,
    pub maximized_handler: Option<StateCallback>,
    pub restored_handler: Option<StateCallback>,
    pub minimized_handler: Option<StateCallback>,
    pub closed_handler: Option<StateCallback>,
    pub state_changed_handler: Option<StateChangedCallback>,
    pub full_screen_changed_handler: Option<FlagsCallback>,
    pub web_message_received_handler: Option<MessageCallbackState>,
    /// The page asked for a window of its own; returns 1 when the application took care of it.
    pub popup_requested_handler: Option<TextDecisionCallback>,

    pub custom_scheme_names: [*const c_char; 16],
    pub custom_scheme_handler: Option<super::ResourceCallback>,

    /// Top-level navigation is about to start; returns 1 to cancel it.
    pub navigation_starting_handler: Option<TextDecisionCallback>,
    /// The page wants to open a new window; returns 1 when the application handled it.
    pub new_window_requested_handler: Option<TextDecisionCallback>,
    pub content_loading_handler: Option<TextCallbackState>,
    pub content_loaded_handler: Option<TextCallbackState>,
    pub initial_content_loaded_handler: Option<TextCallbackState>,
    /// The page asked for a permission; returns what the application decided.
    pub permission_requested_handler: Option<PermissionCallback>,
    /// A browser process failed.
    pub process_failed_handler: Option<ProcessFailedCallback>,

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

    /// Create the window and its browser without showing the window; `Photino_Show` shows it.
    pub show_on_initialize: u8,
    pub zoom_enabled: u8,
    pub status_bar_enabled: u8,
    pub general_autofill_enabled: u8,
    pub password_autosave_enabled: u8,
    pub reputation_checking_required: u8,

    /// Chromeless, but keep the platform frame: the shell and tiling window managers still see a
    /// normal window, and only the title bar goes away. Windows only for now.
    pub chromeless_keep_frame: u8,
}

/// The application lifetime callbacks, handed over once.
#[repr(C)]
pub struct PhotinoAppCallbacks {
    pub startup: Option<StateCallback>,
    pub shutdown_requested: Option<ShutdownRequestedCallback>,
    pub exit: Option<ExitCallback>,
    /// The set of open windows changed; the managed side re-reads its own list.
    pub windows_changed: Option<StateCallback>,
    pub state: *mut c_void,
}

#[repr(C)]
pub struct PhotinoAppInitParams {
    pub size: u32,
    pub abi_version: u32,
    pub app_name: *const c_char,
    pub app_icon: *const c_char,
    pub notification_registration_id: *const c_char,
    pub notifications_enabled: u8,
    pub callbacks: PhotinoAppCallbacks,
}

/// The notification callbacks the application installs. Notifications outlive the window that
/// asked for them, so they report here rather than on a window.
#[repr(C)]
pub struct PhotinoNotificationCallbacks {
    pub activated: Option<NotificationIdCallback>,
    pub action_activated: Option<NotificationActionCallback>,
    pub input_activated: Option<NotificationInputCallback>,
    pub dismissed: Option<NotificationDismissedCallback>,
    pub failed: Option<NotificationIdCallback>,
    pub state: *mut c_void,
}

/// Diagnostic information about this build and the runtime it is driving. The strings are
/// allocated here and freed by the managed side with `Photino_FreeString`.
#[repr(C)]
pub struct PhotinoRuntimeInfo {
    pub size: u32,
    pub abi_version: u32,
    pub platform: c_int,
    pub os_name: *mut c_char,
    pub os_version: *mut c_char,
    pub os_arch: *mut c_char,
    pub native_version: *mut c_char,
    pub webview_engine: *mut c_char,
    pub webview_version: *mut c_char,
    /// Platform-specific details, one `key=value` per line.
    pub detail: *mut c_char,
}

/// What the dispatcher has queued and how often scheduling failed.
#[repr(C)]
pub struct PhotinoDispatchStats {
    pub size: u32,
    pub abi_version: u32,
    pub pending: u32,
    pub pickups: u64,
    pub invoke_failures: u64,
    pub begin_invoke_failures: u64,
}

/// The version of this build, from the crate metadata.
pub const NATIVE_VERSION: &str = env!("CARGO_PKG_VERSION");

/// What a platform backend reports about itself, before it is turned into a `PhotinoRuntimeInfo`.
#[derive(Clone, Default)]
pub struct RuntimeDetails {
    pub platform: c_int,
    pub os_name: String,
    pub os_version: String,
    pub os_arch: String,
    pub webview_engine: String,
    pub webview_version: String,
    /// One `key=value` per line, for whatever the platform knows beyond the fields above.
    pub detail: String,
}

/// Whether a parameter record can be read through this build's layout.
pub fn accepts(size: u32, abi_version: u32, expected: usize) -> bool {
    size as usize == expected && abi_version == ABI_VERSION
}

/// A string argument from the managed side: always UTF-8, always NUL-terminated.
pub fn text(value: *const c_char) -> Option<String> {
    if value.is_null() {
        return None;
    }

    // SAFETY: the managed side NUL-terminates every string it passes.
    Some(
        unsafe { CStr::from_ptr(value) }
            .to_string_lossy()
            .into_owned(),
    )
}

/// Allocates a string that the managed side frees with `Photino_FreeString`.
pub fn alloc_string(value: &str) -> *mut c_char {
    let bytes = value.as_bytes();

    // SAFETY: the allocation is checked before it is written to.
    unsafe {
        let memory = libc::malloc(bytes.len() + 1).cast::<u8>();

        if memory.is_null() {
            return ptr::null_mut();
        }

        ptr::copy_nonoverlapping(bytes.as_ptr(), memory, bytes.len());
        *memory.add(bytes.len()) = 0;

        memory.cast()
    }
}

/// Frees one of the strings this layer handed out. A null pointer is ignored.
///
/// # Safety
///
/// `value` must come from `alloc_string` and must not be freed twice.
pub unsafe fn free_string(value: *mut c_char) {
    if !value.is_null() {
        libc::free(value.cast());
    }
}

/// A string returned to the managed side, in the encoding that side reads it with.
///
/// The window getters still hand back UTF-16 on Windows because the managed side reads them with
/// `CharSet.Auto`; everything added by the current ABI is UTF-8 and freed natively.
#[cfg(windows)]
pub fn to_auto(value: String) -> *mut c_char {
    let units: Vec<u16> = value.encode_utf16().chain(std::iter::once(0)).collect();

    // SAFETY: the allocation is checked before it is written to.
    unsafe {
        let memory = libc::malloc(units.len() * 2).cast::<u16>();

        if memory.is_null() {
            return ptr::null_mut();
        }

        ptr::copy_nonoverlapping(units.as_ptr(), memory, units.len());
        memory as *mut c_char
    }
}

#[cfg(not(windows))]
pub fn to_auto(value: String) -> *mut c_char {
    match std::ffi::CString::new(value) {
        Ok(value) => value.into_raw(),
        Err(_) => ptr::null_mut(),
    }
}

/// The ABI version this build speaks.
#[no_mangle]
pub extern "C" fn Photino_AbiVersion() -> u32 {
    ABI_VERSION
}

/// The size of the parameter record this build reads, so the managed side can refuse to call with
/// a record it marshalled differently.
#[no_mangle]
pub extern "C" fn Photino_AbiSize() -> usize {
    std::mem::size_of::<PhotinoInitParams>()
}

/// The size of the application parameter record.
#[no_mangle]
pub extern "C" fn Photino_AbiAppSize() -> usize {
    std::mem::size_of::<PhotinoAppInitParams>()
}

/// The size of the runtime information record.
#[no_mangle]
pub extern "C" fn Photino_AbiRuntimeInfoSize() -> usize {
    std::mem::size_of::<PhotinoRuntimeInfo>()
}

/// The size of the notification request record.
#[no_mangle]
pub extern "C" fn Photino_AbiNotificationSize() -> usize {
    std::mem::size_of::<PhotinoNotificationShowParams>()
}

/// The version of this native build.
#[no_mangle]
pub extern "C" fn Photino_GetNativeVersion() -> *mut c_char {
    alloc_string(NATIVE_VERSION)
}

/// Frees a string handed out by this layer.
///
/// # Safety
///
/// `value` must be a pointer this layer allocated and not have been freed already.
#[no_mangle]
pub unsafe extern "C" fn Photino_FreeString(value: *mut c_char) {
    free_string(value);
}

/// Allocates memory the managed side can write into; freed with `Photino_FreeMemory`.
#[no_mangle]
pub extern "C" fn Photino_AllocateMemory(size: c_int) -> *mut c_void {
    if size <= 0 {
        return ptr::null_mut();
    }

    // SAFETY: size is positive and the result is checked by the caller.
    unsafe { libc::malloc(size as usize) }
}

/// Frees memory from `Photino_AllocateMemory`.
///
/// # Safety
///
/// `value` must come from `Photino_AllocateMemory`.
#[no_mangle]
pub unsafe extern "C" fn Photino_FreeMemory(value: *mut c_void) {
    if !value.is_null() {
        libc::free(value);
    }
}

/// Allocates a string buffer the managed side fills before handing it over.
#[no_mangle]
pub extern "C" fn Photino_AllocateString(size: c_int) -> *mut c_char {
    Photino_AllocateMemory(size).cast()
}

/// One area of a chromeless window's client area that starts a window move, or one that does not,
/// described relative to the current size so it follows a resize. This is what Wayland needs: the
/// compositor only starts a move or a resize from a real pointer event.
#[repr(C)]
#[derive(Clone, Copy, Debug, Default)]
pub struct LayoutRegion {
    pub width: c_int,
    pub height: c_int,
    pub margin_left: c_int,
    pub margin_top: c_int,
    pub margin_right: c_int,
    pub margin_bottom: c_int,
    /// 0 left, 1 center, 2 right, 3 stretch.
    pub horizontal_alignment: u8,
    /// 0 top, 1 center, 2 bottom, 3 stretch.
    pub vertical_alignment: u8,
    pub _padding: [u8; 2],
}

/// What the managed side asks for when it shows a notification. `button_label` adds one button,
/// and a non-empty `input_placeholder` adds a text field the reply reports.
#[repr(C)]
pub struct PhotinoNotificationShowParams {
    pub size: u32,
    pub abi_version: u32,
    pub title: *const c_char,
    pub body: *const c_char,
    pub icon: *const c_char,
    pub button_label: *const c_char,
    pub input_placeholder: *const c_char,
    pub input_button_label: *const c_char,
}
