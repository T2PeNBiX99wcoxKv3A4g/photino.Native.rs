// macOS shortcuts: the calls with no macOS equivalent, and the AppleScript escaping the
// notification fallback shares.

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
    // macOS has aliases and `.webloc` files, neither of which the managed side asks for.
    false
}

pub fn shortcut_target(_link: &str) -> Option<String> {
    None
}

pub fn shortcut_app_id(_link: &str) -> Option<String> {
    None
}

/// The text an AppleScript string literal carries, with the characters it would otherwise read.
pub(super) fn escape_applescript(value: &str) -> String {
    value.replace('\\', "\\\\").replace('"', "\\\"")
}
