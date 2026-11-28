// Windows toasts: the registry entry, the Start Menu shortcut Windows attributes them to, and the
// WinRT notification itself. Called from the window thread.

use std::sync::Mutex;

use windows::core::{Interface, HSTRING, IInspectable};
use windows::Foundation::TypedEventHandler;
use windows::Win32::Foundation::{ERROR_SUCCESS, LPARAM, WPARAM};
use windows::Win32::System::Registry::{
    RegCloseKey, RegCreateKeyExW, HKEY, HKEY_CURRENT_USER, KEY_WRITE, REG_OPTION_NON_VOLATILE,
};
use windows::Win32::System::Threading::GetCurrentThreadId;
use windows::Win32::UI::WindowsAndMessaging::{GetWindowThreadProcessId, PostMessageW};
use windows::ApplicationModel::Activation::ToastNotificationActivatedEventArgs;
use windows::UI::Notifications::{ToastNotification, ToastNotificationManager};

use super::shortcuts;
use super::{hwnd, trace, with, WM_NOTIFY};
use crate::NotificationCallback;

/// One toast on its way to the window thread: the plain notification carries empty extras.
pub(super) struct Notification {
    pub title: String,
    pub body: String,
    pub action: String,
    pub button: String,
    pub image: String,
    pub attribution: String,
    pub callback: Option<NotificationCallback>,
}

impl Notification {
    pub fn plain(title: &str, body: &str) -> Self {
        Self {
            title: title.to_string(),
            body: body.to_string(),
            action: String::new(),
            button: String::new(),
            image: String::new(),
            attribution: String::new(),
            callback: None,
        }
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
}

// SAFETY: both are agile WinRT objects. They are created, shown and dropped on the window thread;
// the handler is only ever invoked by WinRT, and it does nothing but call a managed function.
unsafe impl Send for Live {}

/// Enough for a session's notifications without holding every toast forever.
const LIVE_LIMIT: usize = 64;

static LIVE: Mutex<Vec<Live>> = Mutex::new(Vec::new());

pub fn show_notification_ex(notification: Notification) -> bool {
    let Some(hwnd) = hwnd() else {
        return false;
    };

    // A toast needs COM on the thread that shows it, which is the window's own thread.
    let on_window_thread = unsafe { GetWindowThreadProcessId(hwnd, None) == GetCurrentThreadId() };

    if on_window_thread {
        return show_toast(&notification);
    }

    let message = Box::into_raw(Box::new(notification));

    // SAFETY: posted to this thread's queue, where the window procedure frees it. A toast that is
    // still on its way counts as shown.
    unsafe { PostMessageW(Some(hwnd), WM_NOTIFY, WPARAM(0), LPARAM(message as isize)).is_ok() }
}

/// Raises one toast for the window's AppUserModelID.
pub(super) fn show_toast(notification: &Notification) -> bool {
    let Some((app_id, notifications, icon)) = with(|window| {
        (
            window.app_id.clone(),
            window.notifications,
            window.icon.clone(),
        )
    }) else {
        return false;
    };

    if !notifications || app_id.is_empty() {
        return false;
    }

    register_app_id(&app_id, &app_id, icon.as_deref());

    let xml = toast_xml(notification);

    // The WinRT calls are safe wrappers; the thread was prepared by CoInitializeEx in create().
    #[allow(unused_unsafe)]
    unsafe {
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

        let handler = match notification.callback {
            Some(callback) => {
                let handler = TypedEventHandler::<ToastNotification, IInspectable>::new(
                    move |_, args| {
                        let argument = args
                            .as_ref()
                            .and_then(|args| args.cast::<ToastNotificationActivatedEventArgs>().ok())
                            .and_then(|args| args.Argument().ok())
                            .map(|argument| argument.to_string())
                            .unwrap_or_default();

                        invoke(callback, &argument);

                        Ok(())
                    },
                );

                match toast.Activated(&handler) {
                    Ok(_) => Some(handler),
                    Err(error) => {
                        trace(&format!("toast: could not listen for a click ({error:?})"));
                        None
                    }
                }
            }
            None => None,
        };

        let id = HSTRING::from(app_id.as_str());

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
            });
        }

        true
    }
}

/// Calls the managed side back with the action, in the encoding the other callback strings use.
fn invoke(callback: NotificationCallback, action: &str) {
    let units: Vec<u16> = action.encode_utf16().chain(std::iter::once(0)).collect();

    // SAFETY: the callback is a managed delegate the managed side keeps alive for the process.
    callback(units.as_ptr() as *const std::ffi::c_char);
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

    if !notification.button.is_empty() && !notification.action.is_empty() {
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
/// Start Menu shortcut is what Windows attributes an unpackaged app's toasts to.
fn register_app_id(app_id: &str, display_name: &str, icon: Option<&str>) {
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
            return;
        }

        set_registry_string(key, "DisplayName", display_name);
        set_registry_string(key, "IconUri", icon);
        set_registry_dword(key, "ShowInSettings", 1);

        let _ = RegCloseKey(key);
    }

    let Some(app_data) = std::env::var_os("APPDATA") else {
        return;
    };

    let link = std::path::Path::new(&app_data)
        .join("Microsoft")
        .join("Windows")
        .join("Start Menu")
        .join("Programs")
        .join(format!("{}.lnk", sanitize(app_id)));

    // The same link `create_shortcut` writes for the app id, kept next to the code that needs it.
    let _ = shortcuts::create(
        &link.to_string_lossy(),
        &exe,
        "",
        "",
        display_name,
        app_id,
        &exe,
        0,
    );
}

fn set_registry_string(key: windows::Win32::System::Registry::HKEY, name: &str, value: &str) {
    use windows::Win32::System::Registry::{RegSetValueExW, REG_SZ};

    let units: Vec<u16> = value.encode_utf16().chain(std::iter::once(0)).collect();

    // SAFETY: the units are alive for the length of the call.
    let bytes = unsafe { std::slice::from_raw_parts(units.as_ptr().cast::<u8>(), units.len() * 2) };

    // SAFETY: the bytes live for the length of the call.
    unsafe {
        let _ = RegSetValueExW(key, &HSTRING::from(name), None, REG_SZ, Some(bytes));
    }
}

fn set_registry_dword(key: windows::Win32::System::Registry::HKEY, name: &str, value: u32) {
    use windows::Win32::System::Registry::{RegSetValueExW, REG_DWORD};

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
