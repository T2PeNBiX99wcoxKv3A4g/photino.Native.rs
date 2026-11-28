// Windows dialogs: the shell's own file and folder pickers, and the message box. Every one of them
// is owned by the window and runs on its thread.

use windows::core::{Interface, GUID, HSTRING, PCWSTR};
use windows::Win32::System::Com::{
    CoCreateInstance, CoInitializeEx, CoTaskMemFree, CLSCTX_INPROC_SERVER, COINIT_APARTMENTTHREADED,
};
use windows::Win32::UI::Shell::Common::COMDLG_FILTERSPEC;
use windows::Win32::UI::Shell::{
    IFileDialog, IFileOpenDialog, IFileSaveDialog, IModalWindow, IShellItem, IShellItemArray,
    SHCreateItemFromParsingName, FILEOPENDIALOGOPTIONS, FOS_ALLOWMULTISELECT, FOS_FILEMUSTEXIST,
    FOS_NOCHANGEDIR, FOS_PICKFOLDERS, SIGDN_FILESYSPATH,
};
use windows::Win32::UI::WindowsAndMessaging::{
    MessageBoxW, IDABORT, IDIGNORE, IDNO, IDOK, IDRETRY, IDYES, MB_ABORTRETRYIGNORE, MB_ICONERROR,
    MB_ICONINFORMATION, MB_ICONQUESTION, MB_ICONWARNING, MB_OK, MB_OKCANCEL, MB_RETRYCANCEL,
    MB_YESNO, MB_YESNOCANCEL,
};

use super::with;
use crate::*;
/// The GUIDs are the ones shobjidl.h declares; the windows crate does not export them.
const CLSID_FILE_OPEN_DIALOG: GUID = GUID::from_u128(0xdc1c5a9c_e88a_4dde_a5a1_60f82a20aef7);
const CLSID_FILE_SAVE_DIALOG: GUID = GUID::from_u128(0xc0b4e2f3_ba21_4773_8dba_335ec946eb8b);

fn create_dialog(save: bool, title: &str, default_path: &str) -> Option<IFileDialog> {
    // SAFETY: the dialog is created on the thread that owns the window and is dropped here.
    unsafe {
        let _ = CoInitializeEx(None, COINIT_APARTMENTTHREADED);

        let clsid = if save {
            CLSID_FILE_SAVE_DIALOG
        } else {
            CLSID_FILE_OPEN_DIALOG
        };
        let dialog: IFileDialog = CoCreateInstance(&clsid, None, CLSCTX_INPROC_SERVER).ok()?;

        if !title.is_empty() {
            let _ = dialog.SetTitle(&HSTRING::from(title));
        }

        if !default_path.is_empty() {
            if let Ok(item) =
                SHCreateItemFromParsingName::<_, _, IShellItem>(&HSTRING::from(default_path), None)
            {
                let _ = dialog.SetFolder(&item);
            }
        }

        Some(dialog)
    }
}

/// "Name|*.ext;*.other" is what the managed side sends; the dialog wants the two halves as two
/// pointers into one buffer, so the buffers are kept together until the dialog has read them.
fn set_filters(dialog: &IFileDialog, filters: &[*const c_char]) {
    let mut buffers: Vec<Vec<u16>> = Vec::new();

    for spec in filters.iter().filter_map(|spec| text(*spec)) {
        let (name, patterns) = spec.split_once('|').unwrap_or((spec.as_str(), ""));
        let name = if name.is_empty() { patterns } else { name };
        let mut units: Vec<u16> = name.encode_utf16().collect();

        units.push(0);
        units.extend(patterns.encode_utf16());
        units.push(0);
        buffers.push(units);
    }

    if buffers.is_empty() {
        return;
    }

    let specs: Vec<COMDLG_FILTERSPEC> = buffers
        .iter()
        .map(|buffer| {
            let split = buffer.iter().position(|unit| *unit == 0).unwrap_or(0);

            COMDLG_FILTERSPEC {
                pszName: PCWSTR(buffer.as_ptr()),
                pszSpec: PCWSTR(unsafe { buffer.as_ptr().add(split + 1) }),
            }
        })
        .collect();

    // SAFETY: every pointer in specs points into buffers, which is alive for this call.
    unsafe {
        let _ = dialog.SetFileTypes(&specs);
    }
}

fn show_dialog(dialog: &IFileDialog, options: FILEOPENDIALOGOPTIONS) -> bool {
    // SAFETY: the dialog is shown on the thread that owns the window.
    unsafe {
        let _ = dialog.SetOptions(options);

        let owner = with(|window| window.hwnd);
        let Ok(modal) = dialog.cast::<IModalWindow>() else {
            return false;
        };

        modal.Show(owner).is_ok()
    }
}

fn item_path(item: &IShellItem) -> Option<String> {
    // SAFETY: the string is CoTaskMem-allocated by the shell and freed here.
    unsafe {
        let name = item.GetDisplayName(SIGDN_FILESYSPATH).ok()?;
        let value = name.to_string().ok();
        CoTaskMemFree(Some(name.0 as *const c_void));
        value
    }
}

fn result_paths(items: &IShellItemArray) -> Vec<String> {
    let mut paths = Vec::new();

    // SAFETY: the array is alive for the length of this call.
    unsafe {
        for index in 0..items.GetCount().unwrap_or(0) {
            if let Ok(item) = items.GetItemAt(index) {
                if let Some(path) = item_path(&item) {
                    paths.push(path);
                }
            }
        }
    }

    paths
}

pub fn show_open_file(
    title: &str,
    default_path: &str,
    multi_select: bool,
    filters: &[*const c_char],
) -> Vec<String> {
    let Some(dialog) = create_dialog(false, title, default_path) else {
        return Vec::new();
    };

    set_filters(&dialog, filters);

    let mut options = FOS_FILEMUSTEXIST | FOS_NOCHANGEDIR;

    if multi_select {
        options |= FOS_ALLOWMULTISELECT;
    }

    if !show_dialog(&dialog, options) {
        return Vec::new();
    }

    // SAFETY: the dialog outlives the call that reads its results.
    unsafe {
        dialog
            .cast::<IFileOpenDialog>()
            .and_then(|open| open.GetResults())
            .map(|items| result_paths(&items))
            .unwrap_or_default()
    }
}

pub fn show_open_folder(title: &str, default_path: &str, multi_select: bool) -> Vec<String> {
    let Some(dialog) = create_dialog(false, title, default_path) else {
        return Vec::new();
    };

    let mut options = FOS_PICKFOLDERS | FOS_NOCHANGEDIR;

    if multi_select {
        options |= FOS_ALLOWMULTISELECT;
    }

    if !show_dialog(&dialog, options) {
        return Vec::new();
    }

    // SAFETY: same as above.
    unsafe {
        dialog
            .cast::<IFileOpenDialog>()
            .and_then(|open| open.GetResults())
            .map(|items| result_paths(&items))
            .unwrap_or_default()
    }
}

pub fn show_save_file(
    title: &str,
    default_path: &str,
    filters: &[*const c_char],
) -> Option<String> {
    let dialog = create_dialog(true, title, default_path)?;

    set_filters(&dialog, filters);

    if !show_dialog(&dialog, FOS_NOCHANGEDIR) {
        return None;
    }

    // SAFETY: same as above.
    unsafe {
        dialog
            .cast::<IFileSaveDialog>()
            .ok()
            .and_then(|save| save.GetResult().ok())
            .and_then(|item| item_path(&item))
    }
}

/// The answer values are the ones in Photino's header: Cancel is -1, Ok counts up from zero.
pub fn show_message(title: &str, text: &str, buttons: c_int, icon: c_int) -> c_int {
    let icon = match icon {
        1 => MB_ICONWARNING,
        2 => MB_ICONERROR,
        3 => MB_ICONQUESTION,
        _ => MB_ICONINFORMATION,
    };

    let buttons = match buttons {
        1 => MB_OKCANCEL,
        2 => MB_YESNO,
        3 => MB_YESNOCANCEL,
        4 => MB_RETRYCANCEL,
        5 => MB_ABORTRETRYIGNORE,
        _ => MB_OK,
    };

    let owner = with(|window| window.hwnd);

    // SAFETY: a modal message box owned by this window.
    let answer = unsafe {
        MessageBoxW(
            owner,
            &HSTRING::from(text),
            &HSTRING::from(title),
            icon | buttons,
        )
    };

    match answer {
        IDOK => 0,
        IDYES => 1,
        IDNO => 2,
        IDABORT => 3,
        IDRETRY => 4,
        IDIGNORE => 5,
        _ => -1,
    }
}
