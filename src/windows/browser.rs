// The WebView2 environment and the window it serves: starting the browser for a profile,
// attaching a controller to a window, and creating, running and destroying the window.

use super::*;

use std::sync::atomic::Ordering;
use webview2_com::Microsoft::Web::WebView2::Win32::{
    CreateCoreWebView2EnvironmentWithOptions, ICoreWebView2AddScriptToExecuteOnDocumentCreatedCompletedHandler,
    ICoreWebView2Controller2, ICoreWebView2Controller3,
    ICoreWebView2CustomSchemeRegistration, ICoreWebView2Environment,
    ICoreWebView2EnvironmentOptions, ICoreWebView2PermissionRequestedEventArgs,
    ICoreWebView2Settings3, ICoreWebView2Settings4, ICoreWebView2Settings8, COREWEBVIEW2_COLOR,
    COREWEBVIEW2_PERMISSION_KIND,
    COREWEBVIEW2_PERMISSION_KIND_CAMERA,
    COREWEBVIEW2_PERMISSION_KIND_CLIPBOARD_READ,
    COREWEBVIEW2_PERMISSION_KIND_GEOLOCATION,
    COREWEBVIEW2_PERMISSION_KIND_MICROPHONE,
    COREWEBVIEW2_PERMISSION_KIND_NOTIFICATIONS,
    COREWEBVIEW2_PROCESS_FAILED_KIND,
    COREWEBVIEW2_PROCESS_FAILED_KIND_BROWSER_PROCESS_EXITED,
    COREWEBVIEW2_PROCESS_FAILED_KIND_GPU_PROCESS_EXITED,
    COREWEBVIEW2_PROCESS_FAILED_KIND_RENDER_PROCESS_EXITED,
    COREWEBVIEW2_PROCESS_FAILED_KIND_RENDER_PROCESS_UNRESPONSIVE,
    COREWEBVIEW2_PROCESS_FAILED_KIND_UTILITY_PROCESS_EXITED,
    COREWEBVIEW2_PERMISSION_STATE_ALLOW, COREWEBVIEW2_PERMISSION_STATE_DENY,
    COREWEBVIEW2_WEB_RESOURCE_CONTEXT_ALL,
};
use webview2_com::{
    ContentLoadingEventHandler, CreateCoreWebView2ControllerCompletedHandler,
    CreateCoreWebView2EnvironmentCompletedHandler, NavigationCompletedEventHandler,
    NavigationStartingEventHandler, NewWindowRequestedEventHandler,
    ProcessFailedEventHandler,
};
use windows::core::Interface;
use windows::Win32::System::Com::{CoInitializeEx, COINIT_APARTMENTTHREADED};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;

/// Drops the windows that are still waiting for an environment, once their window is gone.
pub(super) fn forget(hwnd: HWND) {
    if let Ok(mut slot) = WAITING.lock() {
        if let Some(waiting) = slot.as_mut() {
            waiting.0.retain(|_, (_, waiting, _)| *waiting != hwnd);
        }
    }
}

/// Answers a permission request the page made. The managed side decides per window; without a
/// handler the constructor's flag decides, and a window that grants nothing leaves the request to
/// WebView2's own prompt.
fn requested_permission(args: &ICoreWebView2PermissionRequestedEventArgs) {
    let mut raw = PWSTR::null();
    let origin = if unsafe { args.Uri(&mut raw) }.is_ok() {
        take_string(raw)
    } else {
        String::new()
    };

    // SAFETY: the request and its arguments are alive for this callback.
    let mut raw_kind = 0;
    let kind = if unsafe { args.PermissionKind(&mut raw_kind) }.is_ok() { permission_kind(raw_kind) } else { PERMISSION_UNKNOWN };

    let decision = match report_permission(kind, &origin) {
        PERMISSION_DEFAULT => {
            if with(|window| window.grant_permissions).unwrap_or(false) {
                PERMISSION_ALLOW
            } else {
                PERMISSION_DEFAULT
            }
        }
        decision => decision,
    };

    // SAFETY: same as above.
    unsafe {
        match decision {
            PERMISSION_ALLOW => {
                let _ = args.SetState(COREWEBVIEW2_PERMISSION_STATE_ALLOW);
            }
            PERMISSION_DENY => {
                let _ = args.SetState(COREWEBVIEW2_PERMISSION_STATE_DENY);
            }
            _ => {}
        }
    }
}

/// The kind a WebView2 permission request names, in the values both sides share.
fn permission_kind(kind: COREWEBVIEW2_PERMISSION_KIND) -> u8 {
    if kind == COREWEBVIEW2_PERMISSION_KIND_CAMERA || kind == COREWEBVIEW2_PERMISSION_KIND_MICROPHONE {
        PERMISSION_MEDIA
    } else if kind == COREWEBVIEW2_PERMISSION_KIND_GEOLOCATION {
        PERMISSION_GEOLOCATION
    } else if kind == COREWEBVIEW2_PERMISSION_KIND_NOTIFICATIONS {
        PERMISSION_NOTIFICATIONS
    } else if kind == COREWEBVIEW2_PERMISSION_KIND_CLIPBOARD_READ {
        PERMISSION_CLIPBOARD
    } else {
        PERMISSION_OTHER
    }
}

/// The kind a failed WebView2 process names, in the values both sides share.
fn process_kind(kind: COREWEBVIEW2_PROCESS_FAILED_KIND) -> u8 {
    if kind == COREWEBVIEW2_PROCESS_FAILED_KIND_RENDER_PROCESS_EXITED
        || kind == COREWEBVIEW2_PROCESS_FAILED_KIND_RENDER_PROCESS_UNRESPONSIVE
    {
        PROCESS_RENDERER
    } else if kind == COREWEBVIEW2_PROCESS_FAILED_KIND_GPU_PROCESS_EXITED {
        PROCESS_GPU
    } else if kind == COREWEBVIEW2_PROCESS_FAILED_KIND_UTILITY_PROCESS_EXITED
        || kind == COREWEBVIEW2_PROCESS_FAILED_KIND_BROWSER_PROCESS_EXITED
    {
        PROCESS_UTILITY
    } else {
        PROCESS_UNKNOWN
    }
}

/// What the controller needs from the constructor's parameters, owned so the window can be built
/// before the browser is ready — and kept on the window, so the page can be loaded again after the
/// browser was released.
#[derive(Clone)]
pub(crate) struct WebViewConfig {
    title: String,
    start_url: Option<String>,
    start_string: Option<String>,
    zoom: c_int,
    zoom_enabled: bool,
    dev_tools: bool,
    context_menu: bool,
    browser_accelerator_keys: bool,
    transparent: bool,
    status_bar: bool,
    general_autofill: bool,
    password_autosave: bool,
    reputation_checking: bool,
}

/// What decides whether an existing environment can serve a window: the profile folder, the
/// browser arguments and every scheme the window needs. A second window with the same profile can
/// reuse the environment instead of starting another browser environment.
#[derive(Clone, PartialEq, Eq)]
pub(crate) struct EnvironmentKey {
    folder: String,
    arguments: Option<String>,
    schemes: Vec<String>,
}

impl EnvironmentKey {
    fn from_params(params: &PhotinoInitParams) -> Self {
        Self {
            folder: text(params.temporary_files_path).unwrap_or_default(),
            arguments: text(params.browser_control_init_parameters)
                .filter(|value| !value.is_empty()),
            schemes: scheme_names(params),
        }
    }

    /// Whether an environment started for `self` can serve a window that needs `other`.
    fn serves(&self, other: &Self) -> bool {
        self.folder == other.folder
            && self.arguments == other.arguments
            && other
                .schemes
                .iter()
                .all(|scheme| self.schemes.contains(scheme))
    }
}

/// Starts the browser process for the profile a window will use. Safe to call before any window
/// exists; the constructor then reuses the environment.
pub fn prewarm(params: &PhotinoInitParams) -> bool {
    // SAFETY: the caller runs this on the thread that will pump the message loop. If that thread
    // already uses another COM apartment, the environment would not be usable from the window
    // thread, so leave the normal constructor to start it.
    // SAFETY: the caller runs this on the thread that will pump the message loop. WebView2 is a COM
    // control, so that thread has to be in a single-threaded apartment; a console host whose main
    // thread is MTA lands here, and this is the only place that says so.
    if unsafe { CoInitializeEx(None, COINIT_APARTMENTTHREADED) }.is_err() {
        trace(
            "prewarm: the thread is not in a single-threaded apartment, so WebView2 cannot start \
             (a console host needs [STAThread])",
        );
        return false;
    }

    let key = EnvironmentKey::from_params(params);
    let ready = ENVIRONMENT
        .lock()
        .ok()
        .and_then(|slot| slot.0.as_ref().map(|(known, _)| known.serves(&key)))
        .unwrap_or(false);
    let pending = ENVIRONMENT_PENDING
        .lock()
        .ok()
        .and_then(|slot| slot.clone())
        .is_some_and(|pending| pending.serves(&key));

    if !ready && !pending {
        request_environment(key);
    }

    true
}

/// The environment for one profile. A second window with the same needs reuses it instead of
/// starting another browser environment.
struct EnvironmentSlot(Option<(EnvironmentKey, ICoreWebView2Environment)>);

// SAFETY: the environment is created on the window thread and only ever read there (create() and
// the waiting slot are both driven by the message loop); the mutex is what keeps the handle itself
// from being touched by two threads at once.
unsafe impl Send for EnvironmentSlot {}
unsafe impl Sync for EnvironmentSlot {}

static ENVIRONMENT: Mutex<EnvironmentSlot> = Mutex::new(EnvironmentSlot(None));

/// The environment request that is still starting, so a window created while it runs waits for it
/// instead of starting a second one for the same profile.
static ENVIRONMENT_PENDING: Mutex<Option<EnvironmentKey>> = Mutex::new(None);

/// The fixed-version WebView2 runtime path, set before the window is created.
static RUNTIME_PATH: Mutex<Option<String>> = Mutex::new(None);

/// Remembers the WebView2 runtime a fixed-version deployment ships, which the environment is
/// created with. It only applies to environments created afterwards.
pub fn set_webview2_runtime_path(path: &str) {
    if let Ok(mut slot) = RUNTIME_PATH.lock() {
        *slot = (!path.is_empty()).then(|| path.to_string());
    }
}

/// The windows waiting for the environment. The environment can finish before or after a window
/// exists, so both orders have to work — and a second window can be waiting while the first one is
/// already attached.
struct WaitingSlot(HashMap<u64, (EnvironmentKey, HWND, WebViewConfig)>);

// SAFETY: plain data (a window handle, the startup values) moved between the message loop and the
// environment callback; nothing in it is dereferenced off the window thread.
unsafe impl Send for WaitingSlot {}
unsafe impl Sync for WaitingSlot {}

static WAITING: Mutex<Option<WaitingSlot>> = Mutex::new(None);

/// Starts the browser process. Called before the window is created, so that work overlaps with it.
fn request_environment(key: EnvironmentKey) {
    mark("environment requested");

    let requested = key.clone();
    let folder = key.folder.clone();
    let arguments = key.arguments.clone();
    let schemes = key.schemes.clone();

    if let Ok(mut slot) = ENVIRONMENT_PENDING.lock() {
        *slot = Some(key.clone());
    }

    let handler = CreateCoreWebView2EnvironmentCompletedHandler::create(Box::new(
        move |result, environment| {
            if let Err(error) = &result {
                trace(&format!("environment failed: {:?}", error));
            }

            if let Ok(mut slot) = ENVIRONMENT_PENDING.lock() {
                if slot.as_ref() == Some(&requested) {
                    *slot = None;
                }
            }

            result?;

            mark("environment ready");
            let Some(environment) = environment else {
                trace("environment missing");
                return Ok(());
            };

            if let Ok(mut slot) = ENVIRONMENT.lock() {
                slot.0 = Some((requested.clone(), environment.clone()));
            }

            // Every window this environment can serve is attached now; a window that needs another
            // profile or another scheme stays queued for the request its own constructor started.
            let mut unmatched = HashMap::new();
            let waiting: Vec<(EnvironmentKey, HWND, WebViewConfig)> = WAITING
                .lock()
                .ok()
                .map(|mut slot| {
                    slot.get_or_insert_with(|| WaitingSlot(HashMap::new()))
                        .0
                        .drain()
                        .collect::<Vec<_>>()
                })
                .unwrap_or_default()
                .into_iter()
                .filter_map(|(id, waiting)| {
                    if requested.serves(&waiting.0) {
                        Some(waiting)
                    } else {
                        unmatched.insert(id, waiting);
                        None
                    }
                })
                .collect();

            if let Ok(mut slot) = WAITING.lock() {
                if let Some(waiting) = slot.as_mut() {
                    waiting.0.extend(unmatched);
                }
            }

            for (key, hwnd, config) in waiting {
                create_controller(&environment, hwnd, config, key.schemes);
            }

            Ok(())
        },
    ));

    // SAFETY: this is the entry point for everything above.
    unsafe {
        let folder = wide(&folder);
        let runtime = RUNTIME_PATH
            .lock()
            .ok()
            .and_then(|slot| slot.clone())
            .map(|path| wide(&path));

        let options = webview2_com::CoreWebView2EnvironmentOptions::default();

        if let Some(arguments) = arguments.filter(|arguments| !arguments.is_empty()) {
            options.set_additional_browser_arguments(arguments);
        }

        // WebView2 refuses a scheme it was not told about, so every one is registered as secure,
        // with an authority component, and readable by any page: a scheme only serves this app.
        if !schemes.is_empty() {
            let mut registrations = Vec::new();

            for scheme in &schemes {
                let registration =
                    webview2_com::CoreWebView2CustomSchemeRegistration::new(scheme.clone());
                registration.set_treat_as_secure(true);
                registration.set_allowed_origins(vec!["*".to_string()]);

                let interface: ICoreWebView2CustomSchemeRegistration = registration.into();
                let _ = interface.SetHasAuthorityComponent(true);

                registrations.push(Some(interface));
            }

            options.set_scheme_registrations(registrations);
        }

        let options: ICoreWebView2EnvironmentOptions = options.into();
        let browser_executable = runtime
            .as_ref()
            .map(|path| PWSTR(path.as_ptr() as *mut u16))
            .unwrap_or_else(PWSTR::null);

        let result = CreateCoreWebView2EnvironmentWithOptions(
            browser_executable,
            PWSTR(folder.as_ptr() as *mut u16),
            &options,
            &handler,
        );

        if let Err(error) = result.ok() {
            trace(&format!(
                "CreateCoreWebView2EnvironmentWithOptions failed: {:?}",
                error
            ));
        }
    }
}

/// The schemes the constructor asked for, lowercased.
fn scheme_names(params: &PhotinoInitParams) -> Vec<String> {
    params
        .custom_scheme_names
        .iter()
        .filter(|name| !name.is_null())
        .filter_map(|name| text(*name))
        .map(|name| name.to_lowercase())
        .collect()
}

/// Puts the page's shim in place and answers the managed side over WebView2's channel.
fn create_controller(
    environment: &ICoreWebView2Environment,
    hwnd: HWND,
    config: WebViewConfig,
    schemes: Vec<String>,
) {
    let WebViewConfig {
        title,
        start_url,
        start_string,
        zoom,
        zoom_enabled,
        dev_tools,
        context_menu,
        browser_accelerator_keys,
        transparent,
        status_bar,
        general_autofill,
        password_autosave,
        reputation_checking,
    } = config;

    let environment = environment.clone();
    let controller_environment = environment.clone();

    // The completion handler runs after other windows may have been created, so the id is resolved
    // from the handle and re-established for the whole callback.
    let id = id_of(hwnd);

    let controller_handler = CreateCoreWebView2ControllerCompletedHandler::create(Box::new(
        move |result, controller| {
            let _scope = id.map(scope_id);

            if let Err(error) = &result {
                trace(&format!("controller failed: {:?}", error));
            }

            result?;

            mark("controller ready, navigated");
            let Some(controller) = controller else {
                trace("controller missing");
                return Ok(());
            };

            // SAFETY: both objects are live for the length of this callback.
            unsafe {
                let mut client = RECT::default();
                let _ = GetClientRect(hwnd, &mut client);
                let _ = controller.SetBounds(webview_rect(client));
                let _ = controller.SetIsVisible(true);

                let mut core_webview = None;
                controller.CoreWebView2(&mut core_webview).ok()?;
                let Some(webview) = core_webview else {
                    trace("webview missing");
                    return Ok(());
                };

                let mut settings = None;
                if webview.Settings(&mut settings).is_ok() {
                    if let Some(settings) = settings {
                        let _ = settings.SetAreDevToolsEnabled(dev_tools);
                        let _ = settings.SetAreDefaultScriptDialogsEnabled(true);
                        let _ = settings.SetIsScriptEnabled(true);
                        let _ = settings.SetIsWebMessageEnabled(true);
                        let _ = settings.SetAreDefaultContextMenusEnabled(context_menu);
                        let _ = settings.SetIsStatusBarEnabled(status_bar);
                        let _ = settings.SetIsZoomControlEnabled(zoom_enabled);

                        if let Ok(settings3) = settings.cast::<ICoreWebView2Settings3>() {
                            let _ = settings3
                                .SetAreBrowserAcceleratorKeysEnabled(browser_accelerator_keys);
                        }

                        if let Ok(settings4) = settings.cast::<ICoreWebView2Settings4>() {
                            let _ = settings4.SetIsGeneralAutofillEnabled(general_autofill);
                            let _ = settings4.SetIsPasswordAutosaveEnabled(password_autosave);
                        }

                        if let Ok(settings8) = settings.cast::<ICoreWebView2Settings8>() {
                            let _ =
                                settings8.SetIsReputationCheckingRequired(reputation_checking);
                        }
                    }
                }

                if transparent {
                    if let Ok(controller2) = controller.cast::<ICoreWebView2Controller2>() {
                        let _ = controller2.SetDefaultBackgroundColor(COREWEBVIEW2_COLOR {
                            A: 0,
                            R: 0,
                            G: 0,
                            B: 0,
                        });
                    }
                }

                if zoom > 0 {
                    if let Ok(controller3) = controller.cast::<ICoreWebView2Controller3>() {
                        let _ = controller3.SetZoomFactor(zoom as f64 / 100.0);
                    }
                }

                for scheme in &schemes {
                    let filter = wide(&format!("{scheme}://*/*"));
                    let added = webview.AddWebResourceRequestedFilter(
                        PWSTR(filter.as_ptr() as *mut u16),
                        COREWEBVIEW2_WEB_RESOURCE_CONTEXT_ALL,
                    );
                    trace(&format!("filter {scheme} -> {:?}", added.ok()));
                }

                if !schemes.is_empty() {
                    let mut resource_token = Default::default();
                    let served = environment.clone();
                    let resource_handler = webview2_com::WebResourceRequestedEventHandler::create(
                        Box::new(move |_sender, args| {
                            let _scope = id.map(scope_id);

                            if let Some(args) = args {
                                resources::serve_resource(id, &served, &args);
                            }

                            Ok(())
                        }),
                    );
                    let registered =
                        webview.add_WebResourceRequested(&resource_handler, &mut resource_token);
                    trace(&format!("resource handler -> {:?}", registered));
                }

                let bridge = wide(
                "window.external = {\
                    sendMessage: function(message) { window.chrome.webview.postMessage(message); },\
                    receiveMessage: function(callback) { window.chrome.webview.addEventListener('message', function(e) { callback(e.data); }); }\
                 };",
            );
                let _ = webview.AddScriptToExecuteOnDocumentCreated(
                    PWSTR(bridge.as_ptr() as *mut u16),
                    None::<&ICoreWebView2AddScriptToExecuteOnDocumentCreatedCompletedHandler>,
                );

                let mut token = Default::default();
                let message_handler = webview2_com::WebMessageReceivedEventHandler::create(
                    Box::new(move |_sender, args| {
                        let _scope = id.map(scope_id);

                        if let Some(args) = args {
                            let mut raw = PWSTR::null();
                            if args.TryGetWebMessageAsString(&mut raw).is_ok() {
                                on_web_message(&take_string(raw));
                            }
                        }
                        Ok(())
                    }),
                );
                let _ = webview.add_WebMessageReceived(&message_handler, &mut token);

                let mut permission_token = Default::default();
                let permission_handler = webview2_com::PermissionRequestedEventHandler::create(
                    Box::new(move |_sender, args| {
                        let _scope = id.map(scope_id);

                        if let Some(args) = args {
                            requested_permission(&args);
                        }

                        Ok(())
                    }),
                );
                let _ = webview.add_PermissionRequested(&permission_handler, &mut permission_token);

                // A renderer or the browser process itself can go away; the application decides
                // whether to reload or to show a message.
                let mut process_token = Default::default();
                let process_handler = ProcessFailedEventHandler::create(Box::new(move |_sender, args| {
                    let _scope = id.map(scope_id);

                    if let Some(args) = args {
                        let mut raw_kind = 0;
                        if args.ProcessFailedKind(&mut raw_kind).is_ok() {
                            report_process_failed(process_kind(raw_kind));
                        }
                    }

                    Ok(())
                }));
                let _ = webview.add_ProcessFailed(&process_handler, &mut process_token);

                // Top-level navigation: the managed side can refuse it, cancel it after the fact,
                // and hear about the pages that come and go.
                let mut navigation_token = Default::default();
                let navigation_handler = NavigationStartingEventHandler::create(Box::new(
                    move |_sender, args| {
                        let _scope = id.map(scope_id);

                        if let Some(args) = args {
                            let mut raw = PWSTR::null();

                            if args.Uri(&mut raw).is_ok() {
                                let uri = take_string(raw);

                                if report_navigation_starting(&uri) {
                                    let _ = args.SetCancel(true);
                                }
                            }
                        }

                        Ok(())
                    },
                ));
                let _ = webview.add_NavigationStarting(&navigation_handler, &mut navigation_token);

                // `target="_blank"` and `window.open`: the application decides what happens.
                let mut new_window_token = Default::default();
                let new_window_handler = NewWindowRequestedEventHandler::create(Box::new(
                    move |_sender, args| {
                        let _scope = id.map(scope_id);

                        if let Some(args) = args {
                            let mut raw = PWSTR::null();

                            if args.Uri(&mut raw).is_ok() {
                                let uri = take_string(raw);

                                if report_new_window_requested(&uri) {
                                    let _ = args.SetHandled(true);
                                }
                            }
                        }

                        Ok(())
                    },
                ));
                let _ = webview.add_NewWindowRequested(&new_window_handler, &mut new_window_token);

                let mut loading_token = Default::default();
                let loading_handler =
                    ContentLoadingEventHandler::create(Box::new(move |sender, _args| {
                        let _scope = id.map(scope_id);

                        if let Some(webview) = sender {
                            report_content_loading(&source_of(&webview));
                        }

                        Ok(())
                    }));
                let _ = webview.add_ContentLoading(&loading_handler, &mut loading_token);

                let mut completed_token = Default::default();
                let completed_handler =
                    NavigationCompletedEventHandler::create(Box::new(move |sender, _args| {
                        let _scope = id.map(scope_id);

                        if let Some(webview) = sender {
                            report_content_loaded(&source_of(&webview));
                        }

                        Ok(())
                    }));
                let _ =
                    webview.add_NavigationCompleted(&completed_handler, &mut completed_token);

                if let Some(url) = start_url.as_deref() {
                    let url_pwstr = wide(url);
                    let navigated =
                        webview.Navigate(PWSTR(url_pwstr.as_ptr() as *mut u16));
                    trace(&format!("navigate {url} -> {:?}", navigated.ok()));
                } else if let Some(html) = start_string.as_deref() {
                    let html_pwstr = wide(html);
                    let _ = webview.NavigateToString(PWSTR(html_pwstr.as_ptr() as *mut u16));
                }

                with_mut(|window| {
                    window.webview = Some(webview);
                    window.controller = Some(controller);
                    window.title = title;
                });

                // The controller's creation resets the host window's topmost style; put it back
                // when the window asked to stay on top.
                if with(|window| window.topmost).unwrap_or(false) {
                    super::window::set_topmost(true);
                }
            }

            Ok(())
        },
    ));

    // SAFETY: the controller is created on this thread, which owns the window.
    unsafe {
        let _ =
            controller_environment.CreateCoreWebView2Controller(hwnd.0, &controller_handler);
    }
}

/// Hands the window over: straight to a ready environment, or to whichever one arrives next.
fn attach_webview(key: EnvironmentKey, config: WebViewConfig, hwnd: HWND) {
    let environment = ENVIRONMENT.lock().ok().and_then(|slot| {
        slot.0
            .as_ref()
            .filter(|(known, _)| known.serves(&key))
            .map(|(_, environment)| environment.clone())
    });

    if let Some(environment) = environment {
        create_controller(&environment, hwnd, config, key.schemes.clone());
    } else if let (Some(id), Ok(mut slot)) = (id_of(hwnd), WAITING.lock()) {
        slot.get_or_insert_with(|| WaitingSlot(HashMap::new()))
            .0
            .insert(id, (key, hwnd, config));
    }
}

/// Releases the browser behind the window: the page, the controller, and — when no other window
/// still uses it — the environment and its browser processes. The window and its message loop stay,
/// so `attach_browser` can build them again; the page is loaded from the constructor's start URL or
/// string, which is what makes showing the window again cost a page load rather than nothing.
pub fn release_browser() -> bool {
    let Some((webview, controller)) = with_mut(|window| {
        window.attached = false;
        (window.webview.take(), window.controller.take())
    }) else {
        return false;
    };

    if webview.is_none() && controller.is_none() {
        return false;
    }

    if let Some(controller) = &controller {
        // SAFETY: the controller belongs to this window and nothing refers to it any more.
        unsafe {
            let _ = controller.Close();
        }
    }

    // A request still waiting for an environment belongs to the page that is going away.
    if let (Some(id), Ok(mut slot)) = (active(), WAITING.lock()) {
        if let Some(waiting) = slot.as_mut() {
            waiting.0.remove(&id);
        }
    }

    drop((webview, controller));

    // The environment is what keeps the browser processes alive, so it only stays while another
    // window is still attached to it.
    if !any_window_attached() {
        if let Ok(mut slot) = ENVIRONMENT.lock() {
            slot.0 = None;
        }

        if let Ok(mut slot) = ENVIRONMENT_PENDING.lock() {
            *slot = None;
        }
    }

    mark("browser released");
    true
}

/// Builds the browser for a window whose browser was released, and loads its page again.
pub fn attach_browser() -> bool {
    let Some((hwnd, key, config, attached)) = with(|window| {
        (
            window.hwnd,
            window.key.clone(),
            window.config.clone(),
            window.webview.is_some(),
        )
    }) else {
        return false;
    };

    if attached {
        return true;
    }

    // Nothing is ready for this profile any more, so the browser has to be started again; the window
    // is then either attached to it or queued for the environment that is on its way.
    let ready = ENVIRONMENT
        .lock()
        .ok()
        .and_then(|slot| slot.0.as_ref().map(|(known, _)| known.serves(&key)))
        .unwrap_or(false);
    let pending = ENVIRONMENT_PENDING
        .lock()
        .ok()
        .and_then(|slot| slot.clone())
        .is_some_and(|pending| pending.serves(&key));

    if !ready && !pending {
        request_environment(key.clone());
        mark("attach: environment requested");
    }

    with_mut(|window| window.attached = true);
    attach_webview(key, config, hwnd);
    mark("browser attached");
    true
}

/// The id of the window this thread is about, for the maps that are keyed by it.
fn any_window_attached() -> bool {
    let Ok(windows) = WINDOWS.lock() else {
        return false;
    };

    windows
        .as_ref()
        .is_some_and(|windows| windows.values().any(|shared| shared.0.webview.is_some()))
}

pub fn create(params: &PhotinoInitParams) -> u64 {
    mark("create: entry");

    let id = NEXT_ID.fetch_add(1, Ordering::Relaxed);

    // SAFETY: the caller runs this on the thread that will pump the message loop. WebView2 is a COM
    // control and needs a single-threaded apartment; when the thread is MTA the window still opens,
    // but no page ever arrives, so the failure is worth a line in the trace log.
    unsafe {
        if CoInitializeEx(None, COINIT_APARTMENTTHREADED).is_err() {
            trace(
                "create: the thread is not in a single-threaded apartment, so WebView2 will not start \
                 (a console host needs [STAThread])",
            );
        }

        // The window does not exist yet, but everything below is about it; `center()` and the
        // browser attachment both find it through the scope.
        let _scope = scope_id(id);

        if let Ok(mut guard) = CALLBACKS.lock() {
            guard.get_or_insert_with(HashMap::new).insert(
                id,
                Callbacks {
                    state: params.state as usize,
                    closing: params.closing_handler,
                    focus_in: params.focus_in_handler,
                    focus_out: params.focus_out_handler,
                    resized: params.resized_handler,
                    moved: params.moved_handler,
                    maximized: params.maximized_handler,
                    restored: params.restored_handler,
                    minimized: params.minimized_handler,
                    closed: params.closed_handler,
                    state_changed: params.state_changed_handler,
                    full_screen_changed: params.full_screen_changed_handler,
                    web_message: params.web_message_received_handler,
                    navigation_starting: params.navigation_starting_handler,
                    new_window_requested: params.new_window_requested_handler,
                    content_loading: params.content_loading_handler,
                    content_loaded: params.content_loaded_handler,
                    initial_content_loaded: params.initial_content_loaded_handler,
                    permission_requested: params.permission_requested_handler,
                    process_failed: params.process_failed_handler,
                },
            );
        }

        let instance = GetModuleHandleW(None).unwrap_or_default();

        let class = windows::core::w!("PhotinoNativeRs");
        let cursor = LoadCursorW(None, IDC_ARROW).unwrap_or_default();

        let definition = WNDCLASSEXW {
            cbSize: std::mem::size_of::<WNDCLASSEXW>() as u32,
            style: CS_HREDRAW | CS_VREDRAW,
            lpfnWndProc: Some(wnd_proc),
            hInstance: instance.into(),
            hCursor: cursor,
            lpszClassName: class,
            ..Default::default()
        };

        // The class is process-wide, so a second window only needs the first registration.
        static CLASS: std::sync::OnceLock<()> = std::sync::OnceLock::new();
        CLASS.get_or_init(|| {
            RegisterClassExW(&definition);
        });
        mark("create: class registered");

        // The browser process takes the longest, so it is started before the window is built and
        // its startup overlaps with the window's. The controller is attached once both are ready.
        // A later window with the same profile and schemes reuses the environment.
        let key = EnvironmentKey::from_params(params);
        let ready = ENVIRONMENT
            .lock()
            .ok()
            .and_then(|slot| slot.0.as_ref().map(|(known, _)| known.serves(&key)))
            .unwrap_or(false);
        let pending = ENVIRONMENT_PENDING
            .lock()
            .ok()
            .and_then(|slot| slot.clone())
            .is_some_and(|pending| pending.serves(&key));

        if ready || pending {
            mark("create: environment reused");
        } else {
            request_environment(key.clone());
            mark("create: environment requested");
        }

        // The window's own setting applies until the managed side configures notifications.
        notifications::seed(params.notifications_enabled != 0);

        let title = text(params.title).unwrap_or_else(|| "Photino".into());
        let app_id = text(params.notification_registration_id)
            .filter(|id| !id.is_empty())
            .unwrap_or_else(|| title.clone());

        // Kept on the window as well: the browser can be released and attached again later, and it
        // reloads this page when it is.
        let config = WebViewConfig {
            title: title.clone(),
            start_url: text(params.start_url),
            start_string: text(params.start_string),
            zoom: params.zoom,
            zoom_enabled: params.zoom_enabled != 0,
            dev_tools: params.dev_tools_enabled != 0,
            context_menu: params.context_menu_enabled != 0,
            browser_accelerator_keys: params.browser_accelerator_keys_enabled != 0,
            transparent: params.transparent != 0,
            status_bar: params.status_bar_enabled != 0,
            general_autofill: params.general_autofill_enabled != 0,
            password_autosave: params.password_autosave_enabled != 0,
            reputation_checking: params.reputation_checking_required != 0,
        };
        let width = if params.use_os_default_size != 0 {
            800
        } else {
            params.width.max(1)
        };
        let height = if params.use_os_default_size != 0 {
            600
        } else {
            params.height.max(1)
        };

        let fullscreen = params.full_screen != 0;
        // A chromeless window is a popup, which the shell does not manage; keeping the frame is
        // what a tiling window manager needs, and the non-client area is dropped in WM_NCCALCSIZE.
        let windowed_style = if params.chromeless != 0 && params.chromeless_keep_frame == 0 {
            WS_POPUP
        } else {
            WS_OVERLAPPEDWINDOW
        };
        let style = if fullscreen { WS_POPUP } else { windowed_style };

        let mut extended = if params.transparent != 0 {
            WS_EX_LAYERED
        } else {
            WINDOW_EX_STYLE::default()
        };

        if params.topmost != 0 {
            extended |= WS_EX_TOPMOST;
        }

        let hwnd = CreateWindowExW(
            extended,
            class,
            &HSTRING::from(title.as_str()),
            style,
            params.left,
            params.top,
            width,
            height,
            None,
            None,
            None,
            None,
        );

        mark("window created");
        let Ok(hwnd) = hwnd else {
            trace("create: CreateWindowExW failed");

            if let Ok(mut slot) = CALLBACKS.lock() {
                if let Some(map) = slot.as_mut() {
                    map.remove(&id);
                }
            }

            return 0;
        };

        let _ = SetWindowLongPtrW(hwnd, GWLP_USERDATA, id as isize);

        if let Ok(mut slot) = WINDOWS.lock() {
            slot.get_or_insert_with(HashMap::new).insert(
                id,
                Shared(Window {
                    hwnd,
                    webview: None,
                    controller: None,
                    title,
                    resource_handler: None,
                    legacy_handler: params.custom_scheme_handler,
                    minimum: (params.min_width, params.min_height),
                    maximum: (params.max_width, params.max_height),
                    app_id,
                    icon: text(params.window_icon_file),
                    grant_permissions: params.grant_browser_permissions != 0,
                    fullscreen,
                    windowed_style,
                    windowed_rect: RECT {
                        left: params.left,
                        top: params.top,
                        right: params.left + width,
                        bottom: params.top + height,
                    },
                    state: if fullscreen {
                        STATE_FULL_SCREEN
                    } else if params.maximized != 0 {
                        STATE_MAXIMIZED
                    } else if params.minimized != 0 {
                        STATE_MINIMIZED
                    } else {
                        STATE_NORMAL
                    },
                    topmost: params.topmost != 0,
                    shown: false,
                    chromeless_keep_frame: params.chromeless != 0 && params.chromeless_keep_frame != 0,
                    initial_loaded: false,
                    owns_loop: false,
                    attached: true,
                    config: config.clone(),
                    key: key.clone(),
                }),
            );
        }

        // The constructor's icon was only kept for notifications; the window itself has to be told
        // before its first paint, or the class's generic icon is what ends up in the title bar and
        // the taskbar.
        if let Some(icon) = text(params.window_icon_file).filter(|value| !value.is_empty()) {
            window::set_icon_file(&icon);
        }

        // A frame-keeping chromeless window keeps WS_OVERLAPPEDWINDOW, and the title bar goes away in
        // WM_NCCALCSIZE. That message is sent while CreateWindowExW runs, before the window is in the
        // map and its id is on the handle, so the frame was measured with its caption. Asking for the
        // frame again now that the window procedure recognises this window drops it.
        if params.chromeless != 0 && params.chromeless_keep_frame != 0 {
            let _ = SetWindowPos(
                hwnd,
                None,
                0,
                0,
                0,
                0,
                SWP_NOMOVE | SWP_NOSIZE | SWP_NOZORDER | SWP_NOACTIVATE | SWP_FRAMECHANGED,
            );
            mark("create: frame recalculated");
        }

        if fullscreen {
            window::cover_monitor(hwnd);
            mark("create: full screen");
        } else if params.center_on_initialize != 0 {
            center();
            mark("create: centered");
        }

        // The controller is asked for before the window is shown, so the browser's startup and the
        // window's first paint overlap instead of queueing.
        attach_webview(key, config, hwnd);
        mark("create: attached");

        if params.show_on_initialize != 0 {
            // Showing applies the startup state once, and the callbacks it causes are the ones a
            // user-visible transition would report.
            window::show();
            mark("create: shown");
        } else {
            mark("create: initialized without showing");
        }
    }

    // A tray icon or a hot key asked for while the app was starting can be set up now.
    tray::build_pending();
    hotkeys::apply_pending();

    id
}

pub fn destroy() {
    if let Some(hwnd) = hwnd() {
        // SAFETY: the handle belongs to this thread's window.
        unsafe {
            let _ = DestroyWindow(hwnd);
        }
    }
}

/// Marks the window that pumps the loop: the process ends when it is destroyed. The managed side
/// names it when the loop starts, because only it knows which window asked to run.
pub fn claim_loop(id: u64) {
    if let Ok(mut slot) = WINDOWS.lock() {
        if let Some(window) = slot.as_mut().and_then(|map| map.get_mut(&id)) {
            window.0.owns_loop = true;
        }
    }
}

/// Runs the message loop and returns the exit code it ended with.
pub fn run_loop() -> c_int {
    set_ui_thread();
    let _ = ensure_dispatch_window();

    // SAFETY: the standard message loop for the windows created above.
    unsafe {
        let mut message = MSG::default();

        trace("run: loop");

        loop {
            let result = GetMessageW(&mut message, None, 0, 0);

            if result.0 == -1 {
                trace("run: GetMessageW failed");
                return -1;
            }

            if result.0 == 0 {
                // WM_QUIT carries the exit code.
                trace("run: loop ended");
                return message.wParam.0 as c_int;
            }

            let _ = TranslateMessage(&message);
            DispatchMessageW(&message);
        }
    }
}

pub fn run() {
    if let Some(id) = active() {
        claim_loop(id);
    }

    let _ = run_loop();
}

/// Ends the message loop with `code`, from the loop thread or from a worker.
pub fn quit_loop(code: c_int) {
    if on_ui_thread() {
        // SAFETY: posting the quit to this thread's own queue.
        unsafe { PostQuitMessage(code) };
        return;
    }

    let owner = UI_THREAD.load(Ordering::Acquire);

    if owner != 0 {
        // SAFETY: posting to the thread that owns the loop.
        unsafe {
            let _ = PostThreadMessageW(owner, WM_QUIT, WPARAM(code as usize), LPARAM(0));
        }
    }
}

/// The WebView2 runtime version, or an empty string when no runtime is installed.
pub fn webview2_version() -> String {
    use webview2_com::Microsoft::Web::WebView2::Win32::GetAvailableCoreWebView2BrowserVersionString;

    let folder = RUNTIME_PATH
        .lock()
        .ok()
        .and_then(|slot| slot.clone())
        .map(|path| wide(&path));
    let folder = folder
        .as_ref()
        .map(|value| PWSTR(value.as_ptr() as *mut u16))
        .unwrap_or_else(PWSTR::null);

    let mut version = PWSTR::null();

    // SAFETY: the loader fills the version string, which is freed right after it is read.
    unsafe {
        if GetAvailableCoreWebView2BrowserVersionString(folder, &mut version)
            .ok()
            .is_err()
        {
            return String::new();
        }

        take_string(version)
    }
}

/// Whether the WebView2 runtime this window would use is installed.
pub fn webview2_available() -> bool {
    !webview2_version().is_empty()
}

static RUNTIME_INSTALL_ALLOWED: std::sync::atomic::AtomicBool =
    std::sync::atomic::AtomicBool::new(false);

/// Allows (or stops allowing) the runtime to be installed when it is missing.
pub fn set_webview2_runtime_install_allowed(allowed: bool) {
    RUNTIME_INSTALL_ALLOWED.store(allowed, Ordering::Release);
}

/// The Evergreen bootstrapper Microsoft publishes for WebView2.
const WEBVIEW2_BOOTSTRAPPER_URL: &str = "https://go.microsoft.com/fwlink/p/?LinkId=2124703";

/// Where a user who wants to install it by hand is sent.
const WEBVIEW2_DOWNLOAD_PAGE: &str = "https://developer.microsoft.com/microsoft-edge/webview2/";

/// Makes sure a runtime is available. When the managed side allowed it, the bootstrapper is
/// downloaded and run; either way a missing runtime ends with a dialog that offers the download
/// page, so the application does not simply fail to open a window.
pub fn ensure_webview2_runtime() -> bool {
    if webview2_available() {
        return true;
    }

    if RUNTIME_INSTALL_ALLOWED.load(Ordering::Acquire) && install_from_network() {
        return true;
    }

    prompt_missing_runtime();
    false
}

/// Downloads the Evergreen bootstrapper into the temporary folder, runs it silently, and reports
/// whether a runtime is there afterwards. Nothing is shipped with the application.
fn install_from_network() -> bool {
    let path = std::env::temp_dir().join("MicrosoftEdgeWebView2Setup.exe");

    if !download(WEBVIEW2_BOOTSTRAPPER_URL, &path) {
        trace("webview2: the bootstrapper could not be downloaded");
        return false;
    }

    trace(&format!("webview2: installing from {}", path.display()));

    let installed = std::process::Command::new(&path)
        .args(["/silent", "/install"])
        .status()
        .map(|status| status.success())
        .unwrap_or(false);

    let _ = std::fs::remove_file(&path);

    installed && webview2_available()
}

/// Fetches one file with WinINet, which needs no COM apartment and no extra runtime.
fn download(url: &str, path: &std::path::Path) -> bool {
    use std::io::Write;
    use windows::core::w;
    use windows::Win32::Networking::WinInet::{
        InternetCloseHandle, InternetOpenUrlW, InternetOpenW, InternetReadFile,
        INTERNET_FLAG_NO_CACHE_WRITE, INTERNET_FLAG_RELOAD, INTERNET_OPEN_TYPE_DIRECT,
    };

    let Ok(mut file) = std::fs::File::create(path) else {
        return false;
    };

    // SAFETY: every handle opened here is closed before the function returns.
    unsafe {
        let session = InternetOpenW(
            w!("Photino"),
            INTERNET_OPEN_TYPE_DIRECT.0,
            None,
            None,
            0,
        );

        if session.is_null() {
            return false;
        }

        let flags = INTERNET_FLAG_RELOAD | INTERNET_FLAG_NO_CACHE_WRITE;
        let request = InternetOpenUrlW(session, &HSTRING::from(url), None, flags, None);

        if request.is_null() {
            let _ = InternetCloseHandle(session);
            return false;
        }

        let mut buffer = [0u8; 16 * 1024];
        let mut written = 0u64;

        loop {
            let mut read = 0u32;

            if InternetReadFile(
                request,
                buffer.as_mut_ptr().cast(),
                buffer.len() as u32,
                &mut read,
            )
            .is_err()
            {
                break;
            }

            if read == 0 {
                break;
            }

            if file.write_all(&buffer[..read as usize]).is_err() {
                written = 0;
                break;
            }

            written += u64::from(read);
        }

        let _ = InternetCloseHandle(request);
        let _ = InternetCloseHandle(session);

        written > 0
    }
}
/// Tells the user the runtime is missing, and offers the page they can install it from.
fn prompt_missing_runtime() {
    use windows::core::w;
    use windows::Win32::UI::Shell::ShellExecuteW;
    use windows::Win32::UI::WindowsAndMessaging::{IDYES, MB_ICONWARNING, MB_YESNO, SW_SHOWNORMAL};

    let text = HSTRING::from(
        "This application needs the Microsoft Edge WebView2 Runtime to show its window.\n\n\
         Open the download page now?",
    );
    let caption = HSTRING::from("WebView2 Runtime required");

    // SAFETY: a plain message box, owned by no window because none exists yet.
    let answer = unsafe {
        MessageBoxW(
            None,
            &text,
            &caption,
            MB_YESNO | MB_ICONWARNING,
        )
    };

    if answer == IDYES {
        let page = HSTRING::from(WEBVIEW2_DOWNLOAD_PAGE);

        // SAFETY: opening a URL in the user's browser.
        unsafe {
            ShellExecuteW(
                None,
                w!("open"),
                &page,
                None,
                None,
                SW_SHOWNORMAL,
            );
        }
    }
}