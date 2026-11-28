// Windows toasts: the registry entry, the Start Menu shortcut Windows attributes them to, and the
// WinRT notification itself. Called from the window thread.

use windows::core::{Interface, GUID, HSTRING};
use windows::Win32::Foundation::{ERROR_SUCCESS, LPARAM, WPARAM};
use windows::Win32::System::Com::StructuredStorage::PROPVARIANT;
use windows::Win32::System::Com::{CoCreateInstance, IPersistFile, CLSCTX_INPROC_SERVER};
use windows::Win32::System::Registry::{
    RegCloseKey, RegCreateKeyExW, RegSetValueExW, HKEY, HKEY_CURRENT_USER, KEY_WRITE, REG_DWORD,
    REG_OPTION_NON_VOLATILE, REG_SZ,
};
use windows::Win32::System::Threading::GetCurrentThreadId;
use windows::Win32::UI::Shell::IShellLinkW;
use windows::Win32::UI::Shell::PropertiesSystem::IPropertyStore;
use windows::Win32::UI::WindowsAndMessaging::{GetWindowThreadProcessId, PostMessageW};
use windows::UI::Notifications::{ToastNotification, ToastNotificationManager};

use super::{hwnd, trace, with, WM_NOTIFY};

/// The class id shobjidl.h gives the shell link object.
const CLSID_SHELL_LINK: GUID = GUID::from_u128(0x00021401_0000_0000_c000_000000000046);

/// The AppUserModelID a shell link carries, from propkey.h.
const PKEY_APP_USER_MODEL_ID: windows::Win32::Foundation::PROPERTYKEY =
    windows::Win32::Foundation::PROPERTYKEY {
        fmtid: GUID::from_u128(0x9f4c2855_9f79_4b39_a8d0_e1d42de1d5f3),
        pid: 5,
    };
pub fn show_notification(title: &str, body: &str) {
    let Some(hwnd) = hwnd() else {
        return;
    };

    // A toast needs COM on the thread that shows it, which is the window's own thread.
    let on_window_thread = unsafe { GetWindowThreadProcessId(hwnd, None) == GetCurrentThreadId() };

    if on_window_thread {
        show_toast(title, body);
        return;
    }

    let message = Box::into_raw(Box::new((title.to_string(), body.to_string())));

    // SAFETY: posted to this thread's queue, where the window procedure frees it.
    unsafe {
        let _ = PostMessageW(Some(hwnd), WM_NOTIFY, WPARAM(0), LPARAM(message as isize));
    }
}

/// Raises one toast for the window's AppUserModelID.
pub(super) fn show_toast(title: &str, body: &str) {
    trace("show_toast: enter");
    let Some((app_id, notifications, icon)) = with(|window| {
        (
            window.app_id.clone(),
            window.notifications,
            window.icon.clone(),
        )
    }) else {
        return;
    };

    if !notifications || app_id.is_empty() {
        return;
    }

    trace(&format!(
        "show_toast: app_id={app_id:?} enabled={notifications}"
    ));
    register_app_id(&app_id, &app_id, icon.as_deref());
    trace("show_toast: registered");

    let xml = format!(
        "<toast><visual><binding template=\"ToastGeneric\"><text>{}</text><text>{}</text></binding></visual></toast>",
        escape_xml(title),
        escape_xml(body)
    );

    // The WinRT calls are safe wrappers; the thread was prepared by CoInitializeEx in create().
    #[allow(unused_unsafe)]
    unsafe {
        let Ok(document) = windows::Data::Xml::Dom::XmlDocument::new() else {
            trace("toast: could not create the document");
            return;
        };

        if let Err(error) = document.LoadXml(&HSTRING::from(xml.as_str())) {
            trace(&format!("toast: invalid xml ({error:?})"));
            return;
        }

        let Ok(notification) = ToastNotification::CreateToastNotification(&document) else {
            trace("toast: could not create the notification");
            return;
        };

        let id = HSTRING::from(app_id.as_str());

        trace("show_toast: notifier");
        match ToastNotificationManager::CreateToastNotifierWithId(&id) {
            Ok(notifier) => {
                trace("show_toast: showing");
                if let Err(error) = notifier.Show(&notification) {
                    trace(&format!("toast: Show failed ({error:?})"));
                }
            }
            Err(error) => trace(&format!("toast: no notifier for {app_id:?} ({error:?})")),
        }
    }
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

    create_shortcut(app_id, display_name, &exe);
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

fn create_shortcut(app_id: &str, display_name: &str, exe: &str) {
    let Some(app_data) = std::env::var_os("APPDATA") else {
        return;
    };

    let directory = std::path::Path::new(&app_data)
        .join("Microsoft")
        .join("Windows")
        .join("Start Menu")
        .join("Programs");

    let _ = std::fs::create_dir_all(&directory);

    let file = directory.join(format!("{}.lnk", sanitize(app_id)));
    let path = HSTRING::from(file.to_string_lossy().as_ref());

    // SAFETY: a shell link on this thread's COM apartment.
    unsafe {
        let Ok(link) =
            CoCreateInstance::<_, IShellLinkW>(&CLSID_SHELL_LINK, None, CLSCTX_INPROC_SERVER)
        else {
            return;
        };

        let _ = link.SetPath(&HSTRING::from(exe));
        let _ = link.SetIconLocation(&HSTRING::from(exe), 0);
        let _ = link.SetDescription(&HSTRING::from(display_name));

        if let Ok(store) = link.cast::<IPropertyStore>() {
            let value = PROPVARIANT::from(app_id);
            let _ = store.SetValue(&PKEY_APP_USER_MODEL_ID, &value);
            let _ = store.Commit();
        }

        if let Ok(persist) = link.cast::<IPersistFile>() {
            let _ = persist.Save(&path, true);
        }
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
