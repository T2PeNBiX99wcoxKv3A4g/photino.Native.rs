// macOS callback registration: one setter per callback the delegate reads.

use super::*;

pub fn set_closing_callback(callback: Option<ClosingCallback>) {
    update(|callbacks| callbacks.closing = callback);
}

pub fn set_focus_in_callback(callback: Option<StateCallback>) {
    update(|callbacks| callbacks.focus_in = callback);
}

pub fn set_focus_out_callback(callback: Option<StateCallback>) {
    update(|callbacks| callbacks.focus_out = callback);
}

pub fn set_moved_callback(callback: Option<SizeCallbackState>) {
    update(|callbacks| callbacks.moved = callback);
}

pub fn set_resized_callback(callback: Option<SizeCallbackState>) {
    update(|callbacks| callbacks.resized = callback);
}

pub fn set_maximized_callback(callback: Option<StateCallback>) {
    update(|callbacks| callbacks.maximized = callback);
}

pub fn set_restored_callback(callback: Option<StateCallback>) {
    update(|callbacks| callbacks.restored = callback);
}

pub fn set_minimized_callback(callback: Option<StateCallback>) {
    update(|callbacks| callbacks.minimized = callback);
}

pub fn set_closed_callback(callback: Option<StateCallback>) {
    update(|callbacks| callbacks.closed = callback);
}

pub fn set_state_changed_callback(callback: Option<StateChangedCallback>) {
    update(|callbacks| callbacks.state_changed = callback);
}

pub fn set_full_screen_changed_callback(callback: Option<FlagsCallback>) {
    update(|callbacks| callbacks.full_screen_changed = callback);
}

pub fn set_web_message_callback(callback: Option<MessageCallbackState>) {
    update(|callbacks| callbacks.web_message = callback);
}

pub fn set_navigation_starting_callback(callback: Option<TextDecisionCallback>) {
    update(|callbacks| callbacks.navigation_starting = callback);
}

pub fn set_new_window_requested_callback(callback: Option<TextDecisionCallback>) {
    update(|callbacks| callbacks.new_window_requested = callback);
}

pub fn set_content_loading_callback(callback: Option<TextCallbackState>) {
    update(|callbacks| callbacks.content_loading = callback);
}

pub fn set_content_loaded_callback(callback: Option<TextCallbackState>) {
    update(|callbacks| callbacks.content_loaded = callback);
}

pub fn set_initial_content_loaded_callback(callback: Option<TextCallbackState>) {
    update(|callbacks| callbacks.initial_content_loaded = callback);
}

 macOS callback registration: one setter per callback the delegate reads.

use super::*;

pub fn set_closing_callback(callback: Option<ClosingCallback>) {
    update(|callbacks| callbacks.closing = callback);
}

pub fn set_focus_in_callback(callback: Option<StateCallback>) {
    update(|callbacks| callbacks.focus_in = callback);
}

pub fn set_focus_out_callback(callback: Option<StateCallback>) {
    update(|callbacks| callbacks.focus_out = callback);
}

pub fn set_moved_callback(callback: Option<SizeCallbackState>) {
    update(|callbacks| callbacks.moved = callback);
}

pub fn set_resized_callback(callback: Option<SizeCallbackState>) {
    update(|callbacks| callbacks.resized = callback);
}

pub fn set_maximized_callback(callback: Option<StateCallback>) {
    update(|callbacks| callbacks.maximized = callback);
}

pub fn set_restored_callback(callback: Option<StateCallback>) {
    update(|callbacks| callbacks.restored = callback);
}

pub fn set_minimized_callback(callback: Option<StateCallback>) {
    update(|callbacks| callbacks.minimized = callback);
}

pub fn set_closed_callback(callback: Option<StateCallback>) {
    update(|callbacks| callbacks.closed = callback);
}

pub fn set_state_changed_callback(callback: Option<StateChangedCallback>) {
    update(|callbacks| callbacks.state_changed = callback);
}

pub fn set_full_screen_changed_callback(callback: Option<FlagsCallback>) {
    update(|callbacks| callbacks.full_screen_changed = callback);
}

pub fn set_web_message_callback(callback: Option<MessageCallbackState>) {
    update(|callbacks| callbacks.web_message = callback);
}

pub fn set_navigation_starting_callback(callback: Option<TextDecisionCallback>) {
    update(|callbacks| callbacks.navigation_starting = callback);
}

pub fn set_new_window_requested_callback(callback: Option<TextDecisionCallback>) {
    update(|callbacks| callbacks.new_window_requested = callback);
}

pub fn set_content_loading_callback(callback: Option<TextCallbackState>) {
    update(|callbacks| callbacks.content_loading = callback);
}

pub fn set_content_loaded_callback(callback: Option<TextCallbackState>) {
    update(|callbacks| callbacks.content_loaded = callback);
}

pub fn set_initial_content_loaded_callback(callback: Option<TextCallbackState>) {
    update(|callbacks| callbacks.initial_content_loaded = callback);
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
