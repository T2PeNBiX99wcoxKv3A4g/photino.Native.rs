// Windows shell links: the .lnk the Start Menu and the Startup folder hold, created through the
// same shell objects Explorer uses, so the link resolves the way Windows expects.

use windows::core::BSTR;
use windows::core::{Interface, GUID, HSTRING};
use windows::Win32::System::Com::StructuredStorage::PROPVARIANT;
use windows::Win32::System::Com::{
    CoCreateInstance, IPersistFile, CLSCTX_INPROC_SERVER, STGM_READ,
};
use windows::Win32::UI::Shell::PropertiesSystem::IPropertyStore;
use windows::Win32::UI::Shell::{IShellLinkW, SLGP_RAWPATH};

use super::trace;

/// The class id shobjidl.h gives the shell link object.
pub(super) const CLSID_SHELL_LINK: GUID = GUID::from_u128(0x00021401_0000_0000_c000_000000000046);

/// The AppUserModelID a shell link carries, from propkey.h.
pub(super) const PKEY_APP_USER_MODEL_ID: windows::Win32::Foundation::PROPERTYKEY =
    windows::Win32::Foundation::PROPERTYKEY {
        fmtid: GUID::from_u128(0x9f4c2855_9f79_4b39_a8d0_e1d42de1d5f3),
        pid: 5,
    };

/// Writes a shell link at `link` pointing at `target`, with the arguments, working directory,
/// description, icon and AppUserModelID it should carry. An empty icon file means the target's own.
#[allow(clippy::too_many_arguments)]
pub fn create(
    link: &str,
    target: &str,
    arguments: &str,
    working: &str,
    description: &str,
    app_id: &str,
    icon: &str,
    icon_index: i32,
) -> bool {
    if link.is_empty() || target.is_empty() {
        return false;
    }

    if let Some(directory) = std::path::Path::new(link).parent() {
        let _ = std::fs::create_dir_all(directory);
    }

    // SAFETY: every object is created and released inside this call, on the caller's apartment.
    unsafe {
        let Ok(shell) =
            CoCreateInstance::<_, IShellLinkW>(&CLSID_SHELL_LINK, None, CLSCTX_INPROC_SERVER)
        else {
            trace("shortcut: could not create the shell link object");
            return false;
        };

        let _ = shell.SetPath(&HSTRING::from(target));
        let _ = shell.SetArguments(&HSTRING::from(arguments));
        let _ = shell.SetWorkingDirectory(&HSTRING::from(working));
        let _ = shell.SetDescription(&HSTRING::from(description));

        let icon = if icon.is_empty() { target } else { icon };
        let _ = shell.SetIconLocation(&HSTRING::from(icon), icon_index);

        if !app_id.is_empty() {
            if let Ok(store) = shell.cast::<IPropertyStore>() {
                let value = PROPVARIANT::from(app_id);
                let _ = store.SetValue(&PKEY_APP_USER_MODEL_ID, &value);
                let _ = store.Commit();
            }
        }

        let Ok(persist) = shell.cast::<IPersistFile>() else {
            trace("shortcut: the shell link is not persistable");
            return false;
        };

        let saved = persist.Save(&HSTRING::from(link), true).is_ok();

        if !saved {
            trace(&format!("shortcut: could not write {link:?}"));
        }

        saved
    }
}

/// The executable a link starts, or `None` when the file cannot be read.
pub fn target(link: &str) -> Option<String> {
    let shell = load(link)?;

    // The shell resolves the stored item list here, so the buffer is generous: a long path is
    // longer than MAX_PATH.
    let mut buffer = vec![0u16; 32_768];

    // SAFETY: the shell link is loaded, and the buffer lives for the call.
    unsafe {
        shell
            .GetPath(&mut buffer, std::ptr::null_mut(), SLGP_RAWPATH.0 as u32)
            .ok()?;
    }

    // SAFETY: GetPath wrote a terminated string into the buffer.
    Some(wide_to_string(&buffer))
}

/// The AppUserModelID the link carries, or `None` when it carries none.
pub fn app_id(link: &str) -> Option<String> {
    let shell = load(link)?;

    // SAFETY: the shell link is loaded and the property store is read on this apartment.
    unsafe {
        let store = shell.cast::<IPropertyStore>().ok()?;
        let value = store.GetValue(&PKEY_APP_USER_MODEL_ID).ok()?;
        let text = BSTR::try_from(&value).ok()?;

        let origin = text.display().to_string();
        Some(origin)
    }
}

/// Loads a link from disk, leaving it ready for the reads above.
fn load(link: &str) -> Option<IShellLinkW> {
    // SAFETY: the object is released when the returned interface is dropped.
    unsafe {
        let shell =
            CoCreateInstance::<_, IShellLinkW>(&CLSID_SHELL_LINK, None, CLSCTX_INPROC_SERVER)
                .ok()?;

        let persist = shell.cast::<IPersistFile>().ok()?;

        persist.Load(&HSTRING::from(link), STGM_READ).ok()?;

        Some(shell)
    }
}

/// The text a UTF-16 buffer holds, up to its terminator.
fn wide_to_string(buffer: &[u16]) -> String {
    let length = buffer
        .iter()
        .position(|unit| *unit == 0)
        .unwrap_or(buffer.len());

    String::from_utf16_lossy(&buffer[..length])
}
