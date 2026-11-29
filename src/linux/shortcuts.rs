// Shell shortcuts, which Linux does not have: the desktop entry this library writes is a
// different file.

use super::*;
pub fn create_shortcut(
    _link: &str,
    _target: &str,
    _arguments: &str,
    _working: &str,
    _description: &str,
    _app_id: &str,
    _icon: &str,
    _icon_index: c_int,
) -> bool {
    // Linux has no shell links; the desktop entry this library writes is a different file.
    false
}

pub fn shortcut_target(_link: &str) -> Option<String> {
    None
}

pub fn shortcut_app_id(_link: &str) -> Option<String> {
    None
}
