// Windows notification-area icon: Shell_NotifyIcon on the window's own message queue, and the
// shell's popup menu for the right-click.

use std::ffi::c_char;
use std::sync::Mutex;

use windows::core::{HSTRING, PCWSTR};
use windows::Win32::Foundation::{HWND, LPARAM, POINT, WPARAM};
use windows::Win32::UI::Shell::{
    Shell_NotifyIconW, NIF_ICON, NIF_MESSAGE, NIF_TIP, NIM_ADD, NIM_DELETE, NIM_MODIFY,
    NOTIFYICONDATAW,
};
use windows::Win32::UI::WindowsAndMessaging::{
    AppendMenuW, CreatePopupMenu, DestroyMenu, GetCursorPos, LoadIconW, LoadImageW, PostMessageW,
    SetForegroundWindow, TrackPopupMenu, IDI_APPLICATION, IMAGE_ICON, LR_DEFAULTSIZE,
    LR_LOADFROMFILE, MF_SEPARATOR, MF_STRING, TPM_NONOTIFY, TPM_RETURNCMD, WM_APP, WM_CONTEXTMENU,
    WM_LBUTTONDBLCLK, WM_LBUTTONUP, WM_NULL, WM_RBUTTONUP,
};

use super::{any_hwnd, trace};
use crate::TrayCallback;

/// The message the shell sends for the icon: clicks and menu requests.
pub(super) const WM_TRAY: u32 = WM_APP + 1;

const ICON_ID: u32 = 1;

#[derive(Clone)]
struct Entry {
    id: String,
    label: String,
    separator: bool,
}

struct Tray {
    callback: Option<TrayCallback>,
    menu: Vec<Entry>,
    added: bool,
}

static TRAY: Mutex<Tray> = Mutex::new(Tray {
    callback: None,
    menu: Vec::new(),
    added: false,
});

/// A tray request that arrived before the window existed, built once it does.
static PENDING: Mutex<Option<(String, String, String, TrayCallback)>> = Mutex::new(None);

/// Adds the icon, or updates the one already there. The menu is "id=label" per line, with a line
/// that is just "-" for a separator.
pub fn set(tooltip: &str, icon_file: &str, menu: &str, callback: Option<TrayCallback>) -> bool {
    let Some(callback) = callback else {
        return false;
    };

    // An app usually asks for its tray icon while it is still starting, before the window exists;
    // the icon is built as the window is created. The callback is a function pointer the managed
    // side keeps for the process, so holding it is safe.
    let Some(hwnd) = any_hwnd() else {
        if let Ok(mut slot) = PENDING.lock() {
            *slot = Some((
                tooltip.to_string(),
                icon_file.to_string(),
                menu.to_string(),
                callback,
            ));
        }

        return true;
    };

    build(hwnd, tooltip, icon_file, menu, callback)
}

/// Builds the request that waited for the window.
pub(super) fn build_pending() {
    let Some(hwnd) = any_hwnd() else {
        return;
    };

    let Some((tooltip, icon_file, menu, callback)) =
        PENDING.lock().ok().and_then(|mut slot| slot.take())
    else {
        return;
    };

    let _ = build(hwnd, &tooltip, &icon_file, &menu, callback);
}

fn build(hwnd: HWND, tooltip: &str, icon_file: &str, menu: &str, callback: TrayCallback) -> bool {
    let entries = parse_menu(menu);

    let was_added = match TRAY.lock() {
        Ok(mut tray) => {
            tray.callback = Some(callback);
            tray.menu = entries;
            tray.added
        }
        Err(_) => return false,
    };

    let mut data = NOTIFYICONDATAW {
        cbSize: std::mem::size_of::<NOTIFYICONDATAW>() as u32,
        hWnd: hwnd,
        uID: ICON_ID,
        uFlags: NIF_MESSAGE | NIF_ICON | NIF_TIP,
        uCallbackMessage: WM_TRAY,
        hIcon: load_icon(icon_file),
        ..Default::default()
    };

    copy_wide(&mut data.szTip, tooltip);

    // SAFETY: the structure lives for the call and the window outlives the icon.
    let added = unsafe {
        let first = if was_added { NIM_MODIFY } else { NIM_ADD };

        if Shell_NotifyIconW(first, &data).as_bool() {
            true
        } else if was_added {
            // The icon can disappear when Explorer restarts; adding it again brings it back.
            Shell_NotifyIconW(NIM_ADD, &data).as_bool()
        } else {
            false
        }
    };

    if let Ok(mut tray) = TRAY.lock() {
        tray.added = added;
    }

    if !added {
        trace("tray: the icon could not be added");
    }

    added
}

pub fn remove() {
    if let Ok(mut slot) = PENDING.lock() {
        *slot = None;
    }

    let Some(hwnd) = any_hwnd() else {
        return;
    };

    let was_added = TRAY.lock().map(|tray| tray.added).unwrap_or(false);

    if was_added {
        let data = NOTIFYICONDATAW {
            cbSize: std::mem::size_of::<NOTIFYICONDATAW>() as u32,
            hWnd: hwnd,
            uID: ICON_ID,
            ..Default::default()
        };

        // SAFETY: the same id the icon was added with.
        unsafe {
            let _ = Shell_NotifyIconW(NIM_DELETE, &data);
        }
    }

    if let Ok(mut tray) = TRAY.lock() {
        tray.added = false;
        tray.callback = None;
    }
}

/// One click on the icon, as the shell reported it.
pub(super) fn handle_click(lparam: LPARAM) {
    let event = (lparam.0 as u32) & 0xFFFF;

    match event {
        WM_LBUTTONUP | WM_LBUTTONDBLCLK => notify("default"),
        WM_RBUTTONUP | WM_CONTEXTMENU => show_menu(),
        _ => {}
    }
}

fn show_menu() {
    let Some(hwnd) = any_hwnd() else {
        return;
    };

    let (entries, callback) = match TRAY.lock() {
        Ok(tray) => (tray.menu.clone(), tray.callback),
        Err(_) => return,
    };

    if callback.is_none() || entries.is_empty() {
        return;
    }

    // SAFETY: the menu is created and destroyed inside this call.
    unsafe {
        let Ok(menu) = CreatePopupMenu() else {
            return;
        };

        for (index, entry) in entries.iter().enumerate() {
            if entry.separator {
                let _ = AppendMenuW(menu, MF_SEPARATOR, 0, PCWSTR::null());
            } else {
                let label = wide(&entry.label);
                let _ = AppendMenuW(menu, MF_STRING, index + 1, PCWSTR(label.as_ptr()));
            }
        }

        let mut point = POINT::default();
        let _ = GetCursorPos(&mut point);

        // A menu opened from a tray icon needs the window in front, and the shell expects the null
        // message afterwards, or the menu can stay on screen.
        let _ = SetForegroundWindow(hwnd);

        let selection = TrackPopupMenu(
            menu,
            TPM_RETURNCMD | TPM_NONOTIFY,
            point.x,
            point.y,
            Some(0),
            hwnd,
            None,
        );

        let _ = PostMessageW(Some(hwnd), WM_NULL, WPARAM(0), LPARAM(0));
        let _ = DestroyMenu(menu);

        let command = selection.0 as usize;

        if let Some(entry) = command
            .checked_sub(1)
            .and_then(|index| entries.get(index))
            .filter(|entry| !entry.separator)
        {
            notify(&entry.id);
        }
    }
}

fn notify(id: &str) {
    let Some(callback) = TRAY.lock().ok().and_then(|tray| tray.callback) else {
        return;
    };

    // The managed delegate reads this as UTF-16, which is what CharSet.Auto means here.
    let units: Vec<u16> = id.encode_utf16().chain(std::iter::once(0)).collect();

    // SAFETY: the pointer is stored from a managed delegate the managed side keeps alive.
    callback(units.as_ptr() as *const c_char);
}

/// The icon a file names, or the generic application icon when it cannot be loaded.
fn load_icon(file: &str) -> windows::Win32::UI::WindowsAndMessaging::HICON {
    // SAFETY: loading an icon from a path, then falling back to a stock one.
    unsafe {
        if !file.is_empty() {
            if let Ok(icon) = LoadImageW(
                None,
                &HSTRING::from(file),
                IMAGE_ICON,
                0,
                0,
                LR_LOADFROMFILE | LR_DEFAULTSIZE,
            ) {
                return windows::Win32::UI::WindowsAndMessaging::HICON(icon.0);
            }
        }

        LoadIconW(None, IDI_APPLICATION).unwrap_or_default()
    }
}

fn parse_menu(menu: &str) -> Vec<Entry> {
    menu.lines()
        .filter(|line| !line.trim().is_empty())
        .map(|line| {
            let line = line.trim();

            if line == "-" {
                return Entry {
                    id: String::new(),
                    label: String::new(),
                    separator: true,
                };
            }

            match line.split_once('=') {
                Some((id, label)) => Entry {
                    id: id.trim().to_string(),
                    label: label.trim().to_string(),
                    separator: false,
                },
                None => Entry {
                    id: line.to_string(),
                    label: line.to_string(),
                    separator: false,
                },
            }
        })
        .collect()
}

fn copy_wide(destination: &mut [u16], value: &str) {
    let units: Vec<u16> = value.encode_utf16().collect();
    let length = units.len().min(destination.len().saturating_sub(1));

    destination[..length].copy_from_slice(&units[..length]);
    destination[length] = 0;
}

fn wide(value: &str) -> Vec<u16> {
    value.encode_utf16().chain(std::iter::once(0)).collect()
}
