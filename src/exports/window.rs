// Lifecycle, geometry, icon, and the callbacks the managed side installs on a window.

use super::*;

#[no_mangle]
pub extern "C" fn Photino_ctor(params: *mut PhotinoInitParams) -> *mut c_void {
    if params.is_null() {
        return ptr::null_mut();
    }

    // SAFETY: the managed side passes the struct it marshalled for this call.
    let params = unsafe { &*params };

    // A record from a managed build that disagrees with this one is refused before it is read.
    if !accepts(
        params.size,
        params.abi_version,
        std::mem::size_of::<PhotinoInitParams>(),
    ) {
        return ptr::null_mut();
    }

    store_settings(params);

    let id = host::create(params);

    if id == 0 {
        return ptr::null_mut();
    }

    // The schemes and the handler that answers them belong to the window just created.
    {
        let _scope = host::scope(id as usize as *mut c_void);
        host::register_schemes(&params.custom_scheme_names, params.custom_scheme_handler);
    }

    // The window's id, which the managed side holds as its native instance. It starts at 1, so the
    // managed side's "has the window been created yet" test on a null pointer keeps working, and
    // every later call names the window it is about.
    id as usize as *mut c_void
}

/// Starts the browser environment/context for the settings in `params`, before a window exists.
/// Returns 1 when this platform started (or already has) the usable environment.
#[no_mangle]
pub extern "C" fn Photino_Prewarm(params: *mut PhotinoInitParams) -> u8 {
    if params.is_null() {
        return 0;
    }

    // SAFETY: the managed side passes the struct it marshalled for this call.
    let params = unsafe { &*params };

    if !accepts(
        params.size,
        params.abi_version,
        std::mem::size_of::<PhotinoInitParams>(),
    ) {
        return 0;
    }

    u8::from(host::prewarm(params))
}

#[no_mangle]
pub extern "C" fn Photino_dtor(instance: *mut c_void) {
    let _scope = host::scope(instance);

    host::destroy();
}

/// Lets the browser behind a window go: the page, the controller and the browser processes, while
/// the window itself stays. `Photino_AttachBrowser` builds it again and loads the same page.
#[no_mangle]
pub extern "C" fn Photino_ReleaseBrowser(instance: *mut c_void) -> u8 {
    let _scope = host::scope(instance);

    u8::from(host::release_browser())
}

/// Builds the browser for a window that released it, and loads its page again.
#[no_mangle]
pub extern "C" fn Photino_AttachBrowser(instance: *mut c_void) -> u8 {
    let _scope = host::scope(instance);

    u8::from(host::attach_browser())
}

#[no_mangle]
pub extern "C" fn Photino_register_win32(_hinstance: *mut c_void) {
    #[cfg(windows)]
    crate::windows_backend::trace_export("Photino_register_win32 entered");
}

#[no_mangle]
pub extern "C" fn Photino_getHwnd_win32(instance: *mut c_void) -> *mut c_void {
    let _scope = host::scope(instance);

    host::handle()
}

#[no_mangle]
pub extern "C" fn Photino_setWebView2RuntimePath_win32(instance: *mut c_void, path: *const c_char) {
    let _scope = host::scope(instance);

    #[cfg(windows)]
    crate::windows_backend::set_webview2_runtime_path(&string(path));

    #[cfg(not(windows))]
    let _ = path;
}

#[no_mangle]
pub extern "C" fn Photino_register_mac() {}

#[no_mangle]
pub extern "C" fn Photino_getGtkWindow_linux(instance: *mut c_void) -> *mut c_void {
    let _scope = host::scope(instance);

    host::handle()
}

#[no_mangle]
pub extern "C" fn Photino_WaitForExit(instance: *mut c_void) {
    let _scope = host::scope(instance);

    host::run();
}

#[no_mangle]
pub extern "C" fn Photino_Center(instance: *mut c_void) {
    let _scope = host::scope(instance);

    host::center();
}

#[no_mangle]
pub extern "C" fn Photino_Focus(instance: *mut c_void) {
    let _scope = host::scope(instance);

    host::focus();
}

#[no_mangle]
pub extern "C" fn Photino_Close(instance: *mut c_void) {
    let _scope = host::scope(instance);

    host::close();
}

#[no_mangle]
pub extern "C" fn Photino_Restore(instance: *mut c_void) {
    let _scope = host::scope(instance);

    host::restore();
}

#[no_mangle]
pub extern "C" fn Photino_SetTitle(instance: *mut c_void, title: *const c_char) {
    let _scope = host::scope(instance);

    host::set_title(&string(title));
}

#[no_mangle]
pub extern "C" fn Photino_GetTitle(instance: *mut c_void) -> *mut c_char {
    let _scope = host::scope(instance);

    to_c(host::get_title())
}

#[no_mangle]
pub extern "C" fn Photino_SetSize(instance: *mut c_void, width: c_int, height: c_int) {
    let _scope = host::scope(instance);

    host::set_size(width, height);
}

#[no_mangle]
pub extern "C" fn Photino_SetMinSize(instance: *mut c_void, width: c_int, height: c_int) {
    let _scope = host::scope(instance);

    host::set_min_size(width, height);
}

#[no_mangle]
pub extern "C" fn Photino_SetMaxSize(instance: *mut c_void, width: c_int, height: c_int) {
    let _scope = host::scope(instance);

    host::set_max_size(width, height);
}

#[no_mangle]
pub extern "C" fn Photino_SetPosition(instance: *mut c_void, x: c_int, y: c_int) {
    let _scope = host::scope(instance);

    host::set_position(x, y);
}

#[no_mangle]
pub extern "C" fn Photino_GetSize(instance: *mut c_void, width: *mut c_int, height: *mut c_int) {
    let _scope = host::scope(instance);

    let (w, h) = host::get_size();
    if !width.is_null() {
        unsafe { *width = w };
    }
    if !height.is_null() {
        unsafe { *height = h };
    }
}

#[no_mangle]
pub extern "C" fn Photino_GetPosition(instance: *mut c_void, x: *mut c_int, y: *mut c_int) {
    let _scope = host::scope(instance);

    let (px, py) = host::get_position();
    if !x.is_null() {
        unsafe { *x = px };
    }
    if !y.is_null() {
        unsafe { *y = py };
    }
}

#[no_mangle]
pub extern "C" fn Photino_SetResizable(instance: *mut c_void, resizable: u8) {
    let _scope = host::scope(instance);

    host::set_resizable(resizable != 0);
}

#[no_mangle]
pub extern "C" fn Photino_GetResizable(instance: *mut c_void, resizable: *mut u8) {
    let _scope = host::scope(instance);

    if !resizable.is_null() {
        unsafe { *resizable = u8::from(host::get_resizable()) };
    }
}

#[no_mangle]
pub extern "C" fn Photino_SetTopmost(instance: *mut c_void, topmost: u8) {
    let _scope = host::scope(instance);

    host::set_topmost(topmost != 0);
}

#[no_mangle]
pub extern "C" fn Photino_GetTopmost(instance: *mut c_void, topmost: *mut u8) {
    let _scope = host::scope(instance);

    if !topmost.is_null() {
        unsafe { *topmost = u8::from(host::get_topmost()) };
    }
}

#[no_mangle]
pub extern "C" fn Photino_SetMinimized(instance: *mut c_void, minimized: u8) {
    let _scope = host::scope(instance);

    host::set_minimized(minimized != 0);
}

#[no_mangle]
pub extern "C" fn Photino_GetMinimized(instance: *mut c_void, minimized: *mut u8) {
    let _scope = host::scope(instance);

    if !minimized.is_null() {
        unsafe { *minimized = u8::from(host::get_minimized()) };
    }
}

/// Whether the platform has a minimize request of its own. Where it does not, minimizing hides the
/// window instead, which is what an application needs to know to offer the user a way back.
#[no_mangle]
pub extern "C" fn Photino_GetCanMinimize(instance: *mut c_void, can_minimize: *mut u8) {
    let _scope = host::scope(instance);

    flag(host::can_minimize(), can_minimize);
}

/// Whether the platform has a maximize request of its own.
#[no_mangle]
pub extern "C" fn Photino_GetCanMaximize(instance: *mut c_void, can_maximize: *mut u8) {
    let _scope = host::scope(instance);

    flag(host::can_maximize(), can_maximize);
}

#[no_mangle]
pub extern "C" fn Photino_SetMaximized(instance: *mut c_void, maximized: u8) {
    let _scope = host::scope(instance);

    host::set_maximized(maximized != 0);
}

#[no_mangle]
pub extern "C" fn Photino_GetMaximized(instance: *mut c_void, maximized: *mut u8) {
    let _scope = host::scope(instance);

    if !maximized.is_null() {
        unsafe { *maximized = u8::from(host::get_maximized()) };
    }
}

#[no_mangle]
pub extern "C" fn Photino_SetFullScreen(instance: *mut c_void, full_screen: u8) {
    let _scope = host::scope(instance);

    host::set_full_screen(full_screen != 0);
}

#[no_mangle]
pub extern "C" fn Photino_GetFullScreen(instance: *mut c_void, full_screen: *mut u8) {
    let _scope = host::scope(instance);

    flag(host::get_full_screen(), full_screen);
}

#[no_mangle]
pub extern "C" fn Photino_SetIconFile(instance: *mut c_void, filename: *const c_char) {
    let _scope = host::scope(instance);

    host::set_icon_file(&string(filename));
}

#[no_mangle]
pub extern "C" fn Photino_GetScreenDpi(instance: *mut c_void) -> u32 {
    let _scope = host::scope(instance);

    host::screen_dpi()
}

#[no_mangle]
pub extern "C" fn Photino_GetAllMonitors(
    instance: *mut c_void,
    callback: Option<MonitorsCallback>,
) {
    let _scope = host::scope(instance);

    if let Some(callback) = callback {
        host::monitors(callback);
    }
}

#[no_mangle]
pub extern "C" fn Photino_StartDragging(instance: *mut c_void) {
    let _scope = host::scope(instance);

    host::start_dragging();
}

#[no_mangle]
pub extern "C" fn Photino_StartResizing(instance: *mut c_void, hit_test: c_int) {
    let _scope = host::scope(instance);

    host::start_resizing(hit_test);
}

#[no_mangle]
pub extern "C" fn Photino_SetClosingCallback(
    instance: *mut c_void,
    callback: Option<ClosingCallback>,
) {
    let _scope = host::scope(instance);

    host::set_closing_callback(callback);
}

#[no_mangle]
pub extern "C" fn Photino_SetFocusInCallback(
    instance: *mut c_void,
    callback: Option<StateCallback>,
) {
    let _scope = host::scope(instance);

    host::set_focus_in_callback(callback);
}

#[no_mangle]
pub extern "C" fn Photino_SetFocusOutCallback(
    instance: *mut c_void,
    callback: Option<StateCallback>,
) {
    let _scope = host::scope(instance);

    host::set_focus_out_callback(callback);
}

#[no_mangle]
pub extern "C" fn Photino_SetMovedCallback(instance: *mut c_void, callback: Option<SizeCallbackState>) {
    let _scope = host::scope(instance);

    host::set_moved_callback(callback);
}

#[no_mangle]
pub extern "C" fn Photino_SetResizedCallback(
    instance: *mut c_void,
    callback: Option<SizeCallbackState>,
) {
    let _scope = host::scope(instance);

    host::set_resized_callback(callback);
}

#[no_mangle]
pub extern "C" fn Photino_SetMaximizedCallback(
    instance: *mut c_void,
    callback: Option<StateCallback>,
) {
    let _scope = host::scope(instance);

    host::set_maximized_callback(callback);
}

#[no_mangle]
pub extern "C" fn Photino_SetRestoredCallback(
    instance: *mut c_void,
    callback: Option<StateCallback>,
) {
    let _scope = host::scope(instance);

    host::set_restored_callback(callback);
}

#[no_mangle]
pub extern "C" fn Photino_SetMinimizedCallback(
    instance: *mut c_void,
    callback: Option<StateCallback>,
) {
    let _scope = host::scope(instance);

    host::set_minimized_callback(callback);
}

#[no_mangle]
pub extern "C" fn Photino_SetWebMessageReceivedCallback(
    instance: *mut c_void,
    callback: Option<MessageCallbackState>,
) {
    let _scope = host::scope(instance);

    host::set_web_message_callback(callback);
}

// State and visibility. A window created with `show_on_initialize` false exists, has its page
// loading, and is shown by `Photino_Show` when the application is ready.

#[no_mangle]
pub extern "C" fn Photino_Show(instance: *mut c_void) {
    let _scope = host::scope(instance);

    host::show();
}

#[no_mangle]
pub extern "C" fn Photino_Hide(instance: *mut c_void) {
    let _scope = host::scope(instance);

    host::hide();
}

#[no_mangle]
pub extern "C" fn Photino_GetVisible(instance: *mut c_void, visible: *mut u8) {
    let _scope = host::scope(instance);

    flag(host::get_visible(), visible);
}

#[no_mangle]
pub extern "C" fn Photino_Activate(instance: *mut c_void) {
    let _scope = host::scope(instance);

    host::activate();
}

/// One of the `STATE_*` values.
#[no_mangle]
pub extern "C" fn Photino_GetWindowState(instance: *mut c_void, state: *mut u8) {
    let _scope = host::scope(instance);

    if !state.is_null() {
        unsafe { *state = host::get_window_state() };
    }
}

#[no_mangle]
pub extern "C" fn Photino_SetWindowState(instance: *mut c_void, state: u8) {
    let _scope = host::scope(instance);

    host::set_window_state(state);
}

#[no_mangle]
pub extern "C" fn Photino_Maximize(instance: *mut c_void) {
    let _scope = host::scope(instance);

    host::maximize();
}

#[no_mangle]
pub extern "C" fn Photino_Minimize(instance: *mut c_void) {
    let _scope = host::scope(instance);

    host::minimize();
}

/// The platform handle: HWND, GtkWidget* or NSWindow*, depending on where this runs.
#[no_mangle]
pub extern "C" fn Photino_GetWindowHandle(instance: *mut c_void) -> *mut c_void {
    let _scope = host::scope(instance);

    host::handle()
}

/// Starts the platform's own move loop for a window whose title bar is drawn by the page.
#[no_mangle]
pub extern "C" fn Photino_BeginWindowDrag(instance: *mut c_void) {
    let _scope = host::scope(instance);

    host::start_dragging();
}

/// Starts the platform's own resize loop for one edge, in the same order as the managed
/// `PhotinoWindowHitTestCode`.
#[no_mangle]
pub extern "C" fn Photino_BeginWindowResize(instance: *mut c_void, edge: c_int) {
    let _scope = host::scope(instance);

    host::start_resizing(edge);
}

// Callbacks the managed side can still replace after the window exists.

#[no_mangle]
pub extern "C" fn Photino_SetClosedCallback(instance: *mut c_void, callback: Option<StateCallback>) {
    let _scope = host::scope(instance);

    host::set_closed_callback(callback);
}

#[no_mangle]
pub extern "C" fn Photino_SetStateChangedCallback(
    instance: *mut c_void,
    callback: Option<StateChangedCallback>,
) {
    let _scope = host::scope(instance);

    host::set_state_changed_callback(callback);
}

#[no_mangle]
pub extern "C" fn Photino_SetFullScreenChangedCallback(
    instance: *mut c_void,
    callback: Option<FlagsCallback>,
) {
    let _scope = host::scope(instance);

    host::set_full_screen_changed_callback(callback);
}

#[no_mangle]
pub extern "C" fn Photino_SetNavigationStartingCallback(
    instance: *mut c_void,
    callback: Option<TextDecisionCallback>,
) {
    let _scope = host::scope(instance);

    host::set_navigation_starting_callback(callback);
}

#[no_mangle]
pub extern "C" fn Photino_SetNewWindowRequestedCallback(
    instance: *mut c_void,
    callback: Option<TextDecisionCallback>,
) {
    let _scope = host::scope(instance);

    host::set_new_window_requested_callback(callback);
}

#[no_mangle]
pub extern "C" fn Photino_SetContentLoadingCallback(
    instance: *mut c_void,
    callback: Option<TextCallbackState>,
) {
    let _scope = host::scope(instance);

    host::set_content_loading_callback(callback);
}

#[no_mangle]
pub extern "C" fn Photino_SetContentLoadedCallback(
    instance: *mut c_void,
    callback: Option<TextCallbackState>,
) {
    let _scope = host::scope(instance);

    host::set_content_loaded_callback(callback);
}

#[no_mangle]
pub extern "C" fn Photino_SetInitialContentLoadedCallback(
    instance: *mut c_void,
    callback: Option<TextCallbackState>,
) {
    let _scope = host::scope(instance);

    host::set_initial_content_loaded_callback(callback);
}

// Chromeless windows: the frame is drawn by the page, so the regions that start a move and the
// border that starts a resize are configured from the managed side. They only mean something on
// Linux, where the compositor needs a real pointer event; the calls exist everywhere so a
// cross-platform application can make them.

#[no_mangle]
pub extern "C" fn Photino_SetLinuxChromelessDragRegion(
    instance: *mut c_void,
    height: c_int,
    left: c_int,
    top: c_int,
    right: c_int,
) {
    let _scope = host::scope(instance);

    host::set_chromeless_drag_region(height, left, top, right);
}

#[no_mangle]
pub extern "C" fn Photino_SetLinuxChromelessDragRegions(
    instance: *mut c_void,
    drag_regions: *const LayoutRegion,
    drag_count: c_int,
    no_drag_regions: *const LayoutRegion,
    no_drag_count: c_int,
) {
    let _scope = host::scope(instance);

    host::set_chromeless_drag_regions(drag_regions, drag_count, no_drag_regions, no_drag_count);
}

#[no_mangle]
pub extern "C" fn Photino_SetLinuxChromelessResizeBorderThickness(
    instance: *mut c_void,
    thickness: c_int,
) {
    let _scope = host::scope(instance);

    host::set_chromeless_resize_border(thickness);
}

/// Opens the browser's developer tools for this window.
#[no_mangle]
pub extern "C" fn Photino_OpenDevTools(instance: *mut c_void) -> u8 {
    let _scope = host::scope(instance);

    u8::from(host::open_dev_tools())
}

/// Swallows a script result when the managed side asked for none.
extern "C" fn ignore_script_result(_success: u8, _result: *const c_char, _state: *mut c_void) {}

/// Opens a URL in the user's default browser. Returns 1 when the platform started it.
#[no_mangle]
pub extern "C" fn Photino_OpenExternal(instance: *mut c_void, url: *const c_char) -> u8 {
    let _scope = host::scope(instance);

    u8::from(host::open_external(&string(url)))
}

/// Runs a script and reports its result through `callback`, which runs on the loop thread and
/// is called exactly once: with success 0 when the script could not be started.
#[no_mangle]
pub extern "C" fn Photino_ExecuteScriptAsync(
    instance: *mut c_void,
    script: *const c_char,
    callback: Option<ScriptCallback>,
    state: *mut c_void,
) {
    let _scope = host::scope(instance);

    let script = string(script);

    match callback {
        Some(callback) => host::execute_script_async(&script, callback, state),
        None => host::execute_script_async(&script, ignore_script_result, ptr::null_mut()),
    }
}

#[no_mangle]
pub extern "C" fn Photino_SetPermissionRequestedCallback(
    instance: *mut c_void,
    callback: Option<PermissionCallback>,
) {
    let _scope = host::scope(instance);

    host::set_permission_requested_callback(callback);
}

#[no_mangle]
pub extern "C" fn Photino_SetProcessFailedCallback(
    instance: *mut c_void,
    callback: Option<ProcessFailedCallback>,
) {
    let _scope = host::scope(instance);

    host::set_process_failed_callback(callback);
}
