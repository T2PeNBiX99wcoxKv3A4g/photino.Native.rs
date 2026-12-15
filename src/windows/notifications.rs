// Windows toasts: the registry entry and Start Menu shortcut Windows attributes them to, the WinRT
// notification itself, and the click it reports. Any thread with COM can raise one, so a
// notification no longer waits for a window.

use std::ffi::c_char;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Mutex;

use windows::core::{IInspectable, Interface, HSTRING};
use windows::ApplicationModel::Activation::ToastNotificationActivatedEventArgs;
use windows::Foundation::TypedEventHandler;
use windows::Win32::Foundation::ERROR_SUCCESS;
use windows::Win32::System::Com::{CoInitializeEx, COINIT_APARTMENTTHREADED};
use windows::Win32::System::Registry::{
    RegCloseKey, RegCreateKeyExW, RegSetValueExW, HKEY, HKEY_CURRENT_USER, KEY_WRITE, REG_DWORD,
    REG_OPTION_NON_VOLATILE, REG_SZ,
};
use windows::UI::Notifications::IToastActivatedEventArgs;
use windows::UI::Notifications::{ToastNotification, ToastNotificationManager};

use super::shortcuts;
use super::{trace, with};
use crate::dispatch;
use crate::NotificationCallback;

/// The application id Windows attributes toasts to, set from the managed side. Empty means "ask the
/// window", which is what an app that never configured notifications still gets.
static APP_ID: Mutex<Option<String>> = Mutex::new(None);
/// Set once the managed side configures notifications; the constructor only seeds before that.
static CONFIGURED: AtomicBool = AtomicBool::new(false);
static ICON: Mutex<Option<String>> = Mutex::new(None);
static ENABLED: AtomicBool = AtomicBool::new(true);

/// One toast on its way to the platform: the plain notification carries empty extras.
pub(super) struct Notification {
    /// The application-level identifier, or 0 for a notification that predates them.
    pub id: i32,
    pub title: String,
    pub body: String,
    pub action: String,
    pub button: String,
    /// A text field the reply reports; empty when there is none.
    pub input_placeholder: String,
    /// The button that sends the text field.
    pub input_button: String,
    pub image: String,
    pub attribution: String,
    pub callback: Option<NotificationCallback>,
}

impl Notification {
    pub fn plain(title: &str, body: &str) -> Self {
        Self {
            id: 0,
            title: title.to_string(),
            body: body.to_string(),
            action: String::new(),
            button: String::new(),
            input_placeholder: String::new(),
            input_button: String::new(),
            image: String::new(),
            attribution: String::new(),
            callback: None,
        }
    }
}

/// Shows a notification the application owns, reporting its events through the dispatcher.
pub fn show_app(id: i32, title: &str, body: &str, icon: &str, button: &str, input_placeholder: &str, input_button: &str) -> Result<(), i32> {
    if !ENABLED.load(Ordering::Relaxed) {
        return Err(0);
    }

    // SAFETY: no window is needed; a toast only needs the application id.
    let app_id = crate::dispatch::notification_id();

    let app_id = if app_id.is_empty() {
        crate::dispatch::app_name()
    } else {
        app_id
    };

    if app_id.is_empty() {
        return Err(-2);
    }

    let _ = unsafe { CoInitializeEx(None, COINIT_APARTMENTTHREADED) };

    let icon = if icon.is_empty() {
        crate::dispatch::app_icon()
    } else {
        icon.to_string()
    };

    if !register_app_id(&app_id, &app_id, Some(icon.as_str()).filter(|value| !value.is_empty())) {
        trace("toast: the application id could not be registered");
    }

    let mut notification = Notification::plain(title, body);
    notification.id = id;
    notification.image = icon;

    if !button.is_empty() {
        notification.button = button.to_string();
        notification.action = "action".to_string();
    }

    if !input_placeholder.is_empty() {
        notification.input_placeholder = input_placeholder.to_string();
        notification.input_button = input_button.to_string();
    }

    if show_toast(&app_id, &notification) {
        Ok(())
    } else {
        Err(-3)
    }
}

/// The toasts that are still on screen or in the notification centre. Windows raises a click long
/// after `Show` returned, on an event that only fires while the object is alive.
struct Live {
    /// The toast itself: dropping it removes the object WinRT would raise the click on.
    #[allow(dead_code)]
    notification: ToastNotification,
    #[allow(dead_code)]
    handler: Option<TypedEventHandler<ToastNotification, IInspectable>>,
    #[allow(dead_code)]
    dismissed: Option<
        TypedEventHandler<
            ToastNotification,
            windows::UI::Notifications::ToastDismissedEventArgs,
        >,
    >,
    #[allow(dead_code)]
    failed:
        Option<TypedEventHandler<ToastNotification, windows::UI::Notifications::ToastFailedEventArgs>>,
}

// SAFETY: both are agile WinRT objects. The handler only ever calls a managed function, which is
// the managed side's own responsibility to marshal.
unsafe impl Send for Live {}

/// Enough for a session's notifications without holding every toast forever.
const LIVE_LIMIT: usize = 64;

static LIVE: Mutex<Vec<Live>> = Mutex::new(Vec::new());

pub fn configure(app_id: &str, icon: &str, enabled: bool) {
    if let Ok(mut slot) = APP_ID.lock() {
        *slot = Some(app_id.to_string());
    }

    if let Ok(mut slot) = ICON.lock() {
        *slot = Some(icon.to_string());
    }

    ENABLED.store(enabled, Ordering::Relaxed);
    CONFIGURED.store(true, Ordering::Relaxed);
}

/// The window's own setting, used only until the managed side configures notifications itself.
pub fn seed(enabled: bool) {
    if !CONFIGURED.load(Ordering::Relaxed) {
        ENABLED.store(enabled, Ordering::Relaxed);
    }
}

pub fn show_notification_ex(notification: Notification) -> bool {
    if !ENABLED.load(Ordering::Relaxed) {
        return false;
    }

    let Some(app_id) = app_id() else {
        trace("toast: no application id");
        return false;
    };

    // A toast needs COM on the thread that shows it. The window thread already has it; a worker
    // thread that asks for one does not, and initialising here is what makes that work. The call
    // fails with RPC_E_CHANGED_MODE when the thread is already in the other apartment, which is
    // just as good.
    let _ = unsafe { CoInitializeEx(None, COINIT_APARTMENTTHREADED) };

    let icon = ICON
        .lock()
        .ok()
        .and_then(|icon| icon.clone())
        .filter(|icon| !icon.is_empty())
        .or_else(|| with(|window| window.icon.clone()).flatten());

    if !register_app_id(&app_id, &app_id, icon.as_deref()) {
        trace("toast: the application id could not be registered");
    }

    show_toast(&app_id, &notification)
}

/// The application id to attribute a toast to: the configured one, or the window's.
fn app_id() -> Option<String> {
    let configured = APP_ID.lock().ok().and_then(|id| id.clone());

    configured
        .filter(|id| !id.is_empty())
        .or_else(|| with(|window| window.app_id.clone()))
        .filter(|id| !id.is_empty())
}

/// Raises one toast for an application id.
pub(super) fn show_toast(app_id: &str, notification: &Notification) -> bool {
    let xml = toast_xml(notification);

    // The WinRT calls are safe wrappers; the thread's COM apartment was prepared above.
    let Ok(document) = windows::Data::Xml::Dom::XmlDocument::new() else {
        trace("toast: could not create the document");
        return false;
    };

    if let Err(error) = document.LoadXml(&HSTRING::from(xml.as_str())) {
        trace(&format!("toast: invalid xml ({error:?})"));
        return false;
    }

    let Ok(toast) = ToastNotification::CreateToastNotification(&document) else {
        trace("toast: could not create the notification");
        return false;
    };

    let mut handler = None;
    let mut dismissed = None;
    let mut failed = None;

    if notification.id != 0 || notification.callback.is_some() {
        let id = notification.id;
        let legacy = notification.callback;
        let has_button = !notification.button.is_empty();
        let action = notification.action.clone();

        let activated =
            TypedEventHandler::<ToastNotification, IInspectable>::new(move |_, args| {
                let argument = activation_argument(args.as_ref());

                trace(&format!(
                    "toast: activated class={:?} argument={argument:?}",
                    args.as_ref()
                        .and_then(|args| args.GetRuntimeClassName().ok())
                        .map(|name| name.to_string_lossy())
                        .unwrap_or_default()
                ));

                if id != 0 {
                    if let Some(text) = user_input(args.as_ref()) {
                        dispatch::notification_input(id, &text);
                    } else if has_button && argument == action {
                        dispatch::notification_action(id, 0);
                    } else if argument.is_empty() {
                        dispatch::notification_activated(id);
                    } else {
                        dispatch::notification_input(id, &argument);
                    }
                } else if let Some(callback) = legacy {
                    invoke(callback, &argument);
                }

                Ok(())
            });

        match toast.Activated(&activated) {
            Ok(_) => handler = Some(activated),
            Err(error) => trace(&format!("toast: could not listen for a click ({error:?})")),
        }

        if id != 0 {
            let dismissed_handler = TypedEventHandler::<
                ToastNotification,
                windows::UI::Notifications::ToastDismissedEventArgs,
            >::new(move |_, args| {
                let reason = match &*args {
                    Some(args) => args
                        .Reason()
                        .map(dismissal_reason)
                        .unwrap_or(crate::abi::DISMISS_UNKNOWN),
                    None => crate::abi::DISMISS_UNKNOWN,
                };

                dispatch::notification_dismissed(id, reason);

                Ok(())
            });

            match toast.Dismissed(&dismissed_handler) {
                Ok(_) => dismissed = Some(dismissed_handler),
                Err(error) => {
                    trace(&format!("toast: could not listen for a dismissal ({error:?})"))
                }
            }

            let failed_handler = TypedEventHandler::<
                ToastNotification,
                windows::UI::Notifications::ToastFailedEventArgs,
            >::new(move |_, args| {
                if let Some(args) = &*args {
                    trace(&format!("toast: failed {:?}", args.ErrorCode()));
                }

                dispatch::notification_failed(id);

                Ok(())
            });

            match toast.Failed(&failed_handler) {
                Ok(_) => failed = Some(failed_handler),
                Err(error) => trace(&format!("toast: could not listen for a failure ({error:?})")),
            }
        }
    }

    let id = HSTRING::from(app_id);

    match ToastNotificationManager::CreateToastNotifierWithId(&id) {
        Ok(notifier) => {
            if let Err(error) = notifier.Show(&toast) {
                trace(&format!("toast: Show failed ({error:?})"));
                return false;
            }
        }
        Err(error) => {
            trace(&format!("toast: no notifier for {app_id:?} ({error:?})"));
            return false;
        }
    }

    // Held so the click can still arrive; the oldest goes once the list is long.
    if let Ok(mut live) = LIVE.lock() {
        if live.len() >= LIVE_LIMIT {
            live.remove(0);
        }

        live.push(Live {
            notification: toast,
            handler,
            dismissed,
            failed,
        });
    }

    true
}

/// The action a click carries. Windows 10 hands the object over as a
/// `ToastNotificationActivatedEventArgs`, whose `Argument` is the launch string; the older
/// `IToastActivatedEventArgs` carries the same value in `Arguments`, a property the projection
/// leaves out, so that one is read through its vtable.
fn activation_argument(args: Option<&IInspectable>) -> String {
    let Some(args) = args else {
        return String::new();
    };

    if let Ok(args) = args.cast::<ToastNotificationActivatedEventArgs>() {
        if let Ok(argument) = args.Argument() {
            return argument.to_string_lossy();
        }
    }

    let Ok(args) = args.cast::<IToastActivatedEventArgs>() else {
        return String::new();
    };

    // SAFETY: the property returns an HSTRING the caller owns; taking it over as an HSTRING is the
    // same thing the projection does, and dropping it frees it.
    unsafe {
        let mut value: *mut std::ffi::c_void = std::ptr::null_mut();
        let vtable = windows::core::Interface::vtable(&args);

        if (vtable.Arguments)(windows::core::Interface::as_raw(&args), &mut value).is_ok()
            && !value.is_null()
        {
            let text: HSTRING = std::mem::transmute(value);

            return text.to_string_lossy();
        }
    }

    String::new()
}

/// Calls the managed side back with the action, in the encoding the other callback strings use.
fn invoke(callback: NotificationCallback, action: &str) {
    let units: Vec<u16> = action.encode_utf16().chain(std::iter::once(0)).collect();

    // SAFETY: the callback is a managed delegate the managed side keeps alive for the process.
    callback(units.as_ptr() as *const c_char);
}

/// The toast a notification describes: the texts, the optional attribution and image, and the
/// action a click hands back.
fn toast_xml(notification: &Notification) -> String {
    let launch = if notification.action.is_empty() {
        String::new()
    } else {
        format!(" launch=\"{}\"", escape_xml(&notification.action))
    };

    let mut xml =
        format!("<toast{launch} duration=\"long\"><visual><binding template=\"ToastGeneric\">");

    xml.push_str(&format!(
        "<text>{}</text><text>{}</text>",
        escape_xml(&notification.title),
        escape_xml(&notification.body)
    ));

    if !notification.attribution.is_empty() {
        xml.push_str(&format!(
            "<text placement=\"attribution\">{}</text>",
            escape_xml(&notification.attribution)
        ));
    }

    if !notification.image.is_empty() {
        xml.push_str(&format!(
            "<image placement=\"appLogoOverride\" hint-crop=\"circle\" src=\"{}\"/>",
            escape_xml(&file_uri(&notification.image))
        ));
    }

    xml.push_str("</binding></visual>");

    if !notification.input_placeholder.is_empty() {
        let label = if notification.input_button.is_empty() {
            "Send"
        } else {
            &notification.input_button
        };

        xml.push_str(&format!(
            "<actions><input id=\"input\" type=\"text\" placeHolderContent=\"{}\"/><action content=\"{}\" arguments=\"input\" activationType=\"foreground\" hint-inputId=\"input\"/></actions>",
            escape_xml(&notification.input_placeholder),
            escape_xml(label)
        ));
    } else if !notification.button.is_empty() && !notification.action.is_empty() {
        xml.push_str(&format!(
            "<actions><action content=\"{}\" arguments=\"{}\" activationType=\"foreground\"/></actions>",
            escape_xml(&notification.button),
            escape_xml(&notification.action)
        ));
    }

    xml.push_str("</toast>");

    xml
}

/// A file path as the URI a toast image wants.
fn file_uri(path: &str) -> String {
    let absolute = std::path::Path::new(path)
        .canonicalize()
        .map(|path| path.to_string_lossy().into_owned())
        .unwrap_or_else(|_| path.to_string());

    format!("file:///{}", absolute.replace('\\', "/"))
}

/// Registers the id with Windows: the registry entry gives the toast its name and icon, and the
/// Start Menu shortcut is what Windows attributes an unpackaged app's toasts to. Writing it again is
/// how a moved executable keeps its notifications.
fn register_app_id(app_id: &str, display_name: &str, icon: Option<&str>) -> bool {
    let exe = std::env::current_exe()
        .map(|path| path.to_string_lossy().into_owned())
        .unwrap_or_default();

    let icon = icon.filter(|path| !path.is_empty()).unwrap_or(&exe);

    // SAFETY: writing this user's own registry key.
    unsafe {
        let mut key = HKEY::default();
        let path = HSTRING::from(format!("Software\\Classes\\AppUserModelId\\{app_id}"));

        let status = RegCreateKeyExW(
            HKEY_CURRENT_USER,
            &path,
            None,
            None,
            REG_OPTION_NON_VOLATILE,
            KEY_WRITE,
            None,
            &mut key,
            None,
        );

        if status != ERROR_SUCCESS {
            trace(&format!(
                "toast: could not open the app id key ({status:?})"
            ));
            return false;
        }

        set_registry_string(key, "DisplayName", display_name);
        set_registry_string(key, "IconUri", icon);
        set_registry_dword(key, "ShowInSettings", 1);

        let _ = RegCloseKey(key);
    }

    let Some(app_data) = std::env::var_os("APPDATA") else {
        return false;
    };

    let link = std::path::Path::new(&app_data)
        .join("Microsoft")
        .join("Windows")
        .join("Start Menu")
        .join("Programs")
        .join(format!("{}.lnk", sanitize(app_id)));

    shortcuts::create(
        &link.to_string_lossy(),
        &exe,
        "",
        "",
        display_name,
        app_id,
        &exe,
        0,
    )
}

fn set_registry_string(key: HKEY, name: &str, value: &str) {
    let units: Vec<u16> = value.encode_utf16().chain(std::iter::once(0)).collect();

    // SAFETY: the units are alive for the length of the call.
    let bytes = unsafe { std::slice::from_raw_parts(units.as_ptr().cast::<u8>(), units.len() * 2) };

    // SAFETY: the bytes live for the length of the call.
    unsafe {
        let _ = RegSetValueExW(key, &HSTRING::from(name), None, REG_SZ, Some(bytes));
    }
}

fn set_registry_dword(key: HKEY, name: &str, value: u32) {
    let bytes = value.to_le_bytes();

    // SAFETY: same as above.
    unsafe {
        let _ = RegSetValueExW(key, &HSTRING::from(name), None, REG_DWORD, Some(&bytes));
    }
}

/// A file name that is safe on every file system.
fn sanitize(value: &str) -> String {
    value
        .chars()
        .map(|character| match character {
            '<' | '>' | ':' | '"' | '/' | '\\' | '|' | '?' | '*' => '_',
            character if (character as u32) < 0x20 => '_',
            character => character,
        })
        .collect()
}

/// The text a toast carries, with the characters an XML document would otherwise read.
fn escape_xml(value: &str) -> String {
    value
        .replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
        .replace('"', "&quot;")
        .replace('\'', "&apos;")
}

/// The reason a toast went away, in the values the managed side knows.
fn dismissal_reason(reason: windows::UI::Notifications::ToastDismissalReason) -> u8 {
    use windows::UI::Notifications::ToastDismissalReason;

    match reason {
        ToastDismissalReason::UserCanceled => crate::abi::DISMISS_USER,
        ToastDismissalReason::ApplicationHidden => crate::abi::DISMISS_APPLICATION,
        ToastDismissalReason::TimedOut => crate::abi::DISMISS_TIMEOUT,
        _ => crate::abi::DISMISS_UNKNOWN,
    }
}
/// The text typed into a toast input field, when the toast carried one.
fn user_input(args: Option<&IInspectable>) -> Option<String> {
    use windows::Foundation::IStringable;

    let args = args?.cast::<ToastNotificationActivatedEventArgs>().ok()?;
    let values = args.UserInput().ok()?;
    let value = values.Lookup(&HSTRING::from("input")).ok()?;
    let text = value.cast::<IStringable>().ok()?.ToString().ok()?;

    Some(text.to_string_lossy())
}