// The native file and message dialogs the managed side asks a window to show.

use super::*;

#[no_mangle]
pub extern "C" fn Photino_ShowOpenFile(
    instance: *mut c_void,
    title: *const c_char,
    default_path: *const c_char,
    multi_select: u8,
    filters: *mut *const c_char,
    filter_count: c_int,
    result_count: *mut c_int,
) -> *mut *mut c_char {
    let _scope = host::scope(instance);

    let filters = filter_list(filters, filter_count);
    let paths = host::show_open_file(
        &string(title),
        &string(default_path),
        multi_select != 0,
        &filters,
    );
    to_c_array(paths, result_count)
}

#[no_mangle]
pub extern "C" fn Photino_ShowOpenFolder(
    instance: *mut c_void,
    title: *const c_char,
    default_path: *const c_char,
    multi_select: u8,
    result_count: *mut c_int,
) -> *mut *mut c_char {
    let _scope = host::scope(instance);

    let paths = host::show_open_folder(&string(title), &string(default_path), multi_select != 0);
    to_c_array(paths, result_count)
}

#[no_mangle]
pub extern "C" fn Photino_ShowSaveFile(
    instance: *mut c_void,
    title: *const c_char,
    default_path: *const c_char,
    filters: *mut *const c_char,
    filter_count: c_int,
) -> *mut c_char {
    let _scope = host::scope(instance);

    let filters = filter_list(filters, filter_count);

    match host::show_save_file(&string(title), &string(default_path), &filters) {
        Some(path) => to_c(path),
        None => ptr::null_mut(),
    }
}

#[no_mangle]
pub extern "C" fn Photino_ShowMessage(
    instance: *mut c_void,
    title: *const c_char,
    text: *const c_char,
    buttons: c_int,
    icon: c_int,
) -> c_int {
    let _scope = host::scope(instance);

    host::show_message(&string(title), &string(text), buttons, icon)
}
