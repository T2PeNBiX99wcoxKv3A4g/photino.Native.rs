// Desktop notifications through the org.freedesktop.Notifications service.

use super::*;
use std::ffi::CString;
pub fn configure_notifications(app_id: &str, icon: &str, enabled: bool) {
    NOTIFICATION_APP_ID.with(|slot| *slot.borrow_mut() = Some(app_id.to_string()));
    NOTIFICATION_ICON.with(|slot| *slot.borrow_mut() = Some(icon.to_string()));
    NOTIFICATION_ENABLED.with(|slot| slot.set(enabled));
}

/// The name a notification is attributed to: the configured id, or the window's when there is
/// no configuration at all.
fn notification_app_id() -> Option<String> {
    NOTIFICATION_APP_ID
        .with(|slot| slot.borrow().clone())
        .filter(|id| !id.is_empty())
        .or_else(|| with(|window| window.title.clone()))
}

pub fn show_notification(title: &str, body: &str) {
    show_notification_ex(title, body, "", "", "", "", None);
}

pub fn show_notification_ex(
    title: &str,
    body: &str,
    action: &str,
    button: &str,
    image: &str,
    _attribution: &str,
    callback: Option<NotificationCallback>,
) -> bool {
    if !NOTIFICATION_ENABLED.with(|slot| slot.get()) {
        return false;
    }

    let title = title.to_string();
    let body = body.to_string();
    let action = action.to_string();
    let button = button.to_string();
    let image = NOTIFICATION_ICON
        .with(|slot| slot.borrow().clone())
        .filter(|icon| !icon.is_empty())
        .unwrap_or_else(|| image.to_string());
    let app_id = notification_app_id();

    // The call goes over D-Bus, which must not run on the GTK loop.
    std::thread::spawn(move || {
        let mut notification = notify_rust::Notification::new();
        notification.summary(&title).body(&body);

        if let Some(app_id) = app_id.filter(|id| !id.is_empty()) {
            notification.appname(&app_id);
        }

        if !image.is_empty() {
            notification.icon(&image);
        }

        if !button.is_empty() {
            notification.action("default", &button);
        }

        let Ok(handle) = notification.show() else {
            return;
        };

        // The daemon reports the click on this thread, which is why the wait lives here and not
        // on the window's.
        let Some(callback) = callback else {
            return;
        };

        let _ = handle.wait_for_action(|pressed| {
            if pressed != "default" {
                return;
            }

            if let Ok(action) = CString::new(action.as_str()) {
                callback(action.as_ptr());
            }
        });
    });

    true
}
