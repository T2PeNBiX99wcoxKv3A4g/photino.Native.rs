// macOS callback registration: one setter per callback the delegate reads.

use super::*;

pub fn set_closing_callback(callback: Option<ClosingCallback>) {
    update(|callbacks| callbacks.closing = callback);
}

pub fn set_focus_in_callback(callback: Option<VoidCallback>) {
    update(|callbacks| callbacks.focus_in = callback);
}

pub fn set_focus_out_callback(callback: Option<VoidCallback>) {
    update(|callbacks| callbacks.focus_out = callback);
}

pub fn set_moved_callback(callback: Option<SizeCallback>) {
    update(|callbacks| callbacks.moved = callback);
}

pub fn set_resized_callback(callback: Option<SizeCallback>) {
    update(|callbacks| callbacks.resized = callback);
}

pub fn set_maximized_callback(callback: Option<VoidCallback>) {
    update(|callbacks| callbacks.maximized = callback);
}

pub fn set_restored_callback(callback: Option<VoidCallback>) {
    update(|callbacks| callbacks.restored = callback);
}

pub fn set_minimized_callback(callback: Option<VoidCallback>) {
    update(|callbacks| callbacks.minimized = callback);
}

pub fn set_web_message_callback(callback: Option<MessageCallback>) {
    update(|callbacks| callbacks.web_message = callback);
}

/// Replaces one callback, which the delegates read on the next event.
fn update(change: impl FnOnce(&mut Callbacks)) {
    let Some(id) = active() else {
        return;
    };

    if let Ok(mut guard) = CALLBACKS.lock() {
        if let Some(callbacks) = guard.as_mut().and_then(|map| map.get_mut(&id)) {
            change(callbacks);
        }
    }
}
