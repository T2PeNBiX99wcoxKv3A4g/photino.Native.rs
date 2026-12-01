// macOS notifications: the UserNotificationCentre request and the osascript fallback.

use super::shortcuts::escape_applescript;
use super::*;

pub fn configure_notifications(app_id: &str, icon: &str, enabled: bool) {
    let _ = (app_id, icon);
    NOTIFICATION_ENABLED.with(|slot| slot.set(enabled));
}

thread_local! {
    pub(super) static NOTIFICATION_ENABLED: Cell<bool> = const { Cell::new(true) };
}

/// The action a delivered notification reports when it is clicked, keyed by its identifier.
static NOTIFICATION_CALLBACKS: std::sync::LazyLock<
    Mutex<std::collections::HashMap<String, (String, NotificationCallback)>>,
> = std::sync::LazyLock::new(|| Mutex::new(std::collections::HashMap::new()));

/// The identifiers still waiting for a click, oldest first, so the list cannot grow forever.
static NOTIFICATION_ORDER: std::sync::LazyLock<Mutex<std::collections::VecDeque<String>>> =
    std::sync::LazyLock::new(|| Mutex::new(std::collections::VecDeque::new()));

static NOTIFICATION_NEXT: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(1);

define_class!(
    #[unsafe(super(NSObject))]
    #[thread_kind = MainThreadOnly]
    #[name = "PhotinoNotificationDelegate"]
    struct NotificationDelegate;

    unsafe impl NSObjectProtocol for NotificationDelegate {}

    unsafe impl UNUserNotificationCenterDelegate for NotificationDelegate {
        #[unsafe(method(userNotificationCenter:willPresentNotification:withCompletionHandler:))]
        fn will_present(
            &self,
            _center: &UNUserNotificationCenter,
            _notification: &UNNotification,
            completion_handler: &DynBlock<dyn Fn(UNNotificationPresentationOptions)>,
        ) {
            // A notification from an app that is in front is otherwise swallowed.
            completion_handler.call((UNNotificationPresentationOptions::Banner
                | UNNotificationPresentationOptions::List
                | UNNotificationPresentationOptions::Sound,));
        }

        #[unsafe(method(userNotificationCenter:didReceiveNotificationResponse:withCompletionHandler:))]
        fn did_receive(
            &self,
            _center: &UNUserNotificationCenter,
            response: &UNNotificationResponse,
            completion_handler: &DynBlock<dyn Fn()>,
        ) {
            let identifier = response.notification().request().identifier().to_string();

            // Application notifications carry their id in the identifier; the older per-notification
            // callback keeps an entry in the map and is answered from it.
            if let Some(id) = identifier
                .strip_prefix("photino-notification-")
                .and_then(|rest| rest.split('-').next())
                .and_then(|id| id.parse::<i32>().ok())
            {
                match response.actionIdentifier().to_string().as_str() {
                    "action0" => crate::dispatch::notification_action(id, 0),
                    "input" => {
                        // SAFETY: an input action produces an UNTextInputNotificationResponse.
                        let input: &UNTextInputNotificationResponse = unsafe {
                            &*(response as *const UNNotificationResponse).cast()
                        };
                        crate::dispatch::notification_input(id, &input.userText().to_string());
                    }
                    _ => crate::dispatch::notification_activated(id),
                }

                completion_handler.call(());
                return;
            }

            let entry = NOTIFICATION_CALLBACKS
                .lock()
                .ok()
                .and_then(|mut map| map.remove(&identifier));

            if let Ok(mut order) = NOTIFICATION_ORDER.lock() {
                order.retain(|id| id != &identifier);
            }

            if let Some((action, callback)) = entry {
                if let Ok(action) = std::ffi::CString::new(action) {
                    callback(action.as_ptr());
                }
            }

            completion_handler.call(());
        }
    }
);

impl NotificationDelegate {
    fn new(mtm: MainThreadMarker) -> Retained<Self> {
        let this = Self::alloc(mtm);
        // SAFETY: NSObject's init takes no arguments and returns the object.
        unsafe { msg_send![this, init] }
    }
}

thread_local! {
    static NOTIFICATION_DELEGATE: RefCell<Option<Retained<NotificationDelegate>>> =
        const { RefCell::new(None) };
    static NOTIFICATION_AUTHORIZED: Cell<bool> = const { Cell::new(false) };
}

/// The application's notification centre with this process's delegate installed.
fn user_notification_center(mtm: MainThreadMarker) -> Retained<UNUserNotificationCenter> {
    let center = UNUserNotificationCenter::currentNotificationCenter();

    let delegate = NOTIFICATION_DELEGATE.with(|slot| {
        let mut slot = slot.borrow_mut();
        let delegate = slot.get_or_insert_with(|| NotificationDelegate::new(mtm));
        delegate.clone()
    });

    center.setDelegate(Some(ProtocolObject::from_ref(&*delegate)));
    center
}

pub fn show_notification(title: &str, body: &str) {
    let _ = show_notification_ex(title, body, "", "", "", "", None);
}

pub fn show_notification_ex(
    title: &str,
    body: &str,
    action: &str,
    _button: &str,
    _image: &str,
    _attribution: &str,
    callback: Option<NotificationCallback>,
) -> bool {
    // UserNotifications needs an application bundle with an identifier, which an unbundled binary
    // does not have. `osascript` goes through the same notification centre and works either way,
    // but it cannot report a click back.
    if !NOTIFICATION_ENABLED.with(|slot| slot.get()) {
        return false;
    }

    let Some(mtm) = MainThreadMarker::new() else {
        return false;
    };

    if NSBundle::mainBundle().bundleIdentifier().is_none() {
        return show_notification_via_osascript(title, body);
    }

    let center = user_notification_center(mtm);

    if !NOTIFICATION_AUTHORIZED.with(|slot| slot.replace(true)) {
        let handler = RcBlock::new(|_granted: Bool, _error: *mut objc2_foundation::NSError| {});
        center.requestAuthorizationWithOptions_completionHandler(
            UNAuthorizationOptions::Alert | UNAuthorizationOptions::Sound,
            &handler,
        );
    }

    let content = UNMutableNotificationContent::new();
    content.setTitle(&NSString::from_str(title));
    content.setBody(&NSString::from_str(body));

    let identifier = format!(
        "photino-notification-{}",
        NOTIFICATION_NEXT.fetch_add(1, std::sync::atomic::Ordering::Relaxed)
    );

    let request = UNNotificationRequest::requestWithIdentifier_content_trigger(
        &NSString::from_str(&identifier),
        &content,
        None,
    );

    if let Some(callback) = callback {
        if let Ok(mut map) = NOTIFICATION_CALLBACKS.lock() {
            map.insert(identifier.clone(), (action.to_string(), callback));

            if let Ok(mut order) = NOTIFICATION_ORDER.lock() {
                order.push_back(identifier);

                // A session keeps the newest 64, like the Windows toast store, so a click that
                // never comes cannot keep an entry forever.
                while order.len() > 64 {
                    if let Some(oldest) = order.pop_front() {
                        map.remove(&oldest);
                    }
                }
            }
        }
    }

    center.addNotificationRequest_withCompletionHandler(&request, None);
    true
}

fn show_notification_via_osascript(title: &str, body: &str) -> bool {
    let script = format!(
        "display notification \"{}\" with title \"{}\"",
        escape_applescript(body),
        escape_applescript(title)
    );

    std::process::Command::new("osascript")
        .arg("-e")
        .arg(script)
        .spawn()
        .is_ok()
}

/// Shows a notification the application owns, reporting its events through the dispatcher.
pub fn show_app(id: i32, title: &str, body: &str, icon: &str, button: &str, input_placeholder: &str, input_button: &str) -> Result<(), i32> {
    let _ = icon;

    if !NOTIFICATION_ENABLED.with(|slot| slot.get()) {
        return Err(0);
    }

    let Some(mtm) = MainThreadMarker::new() else {
        return Err(-2);
    };

    // An unbundled binary cannot use UserNotifications; the fallback cannot report a click.
    if NSBundle::mainBundle().bundleIdentifier().is_none() {
        return if show_notification_via_osascript(title, body) {
            Ok(())
        } else {
            Err(-3)
        };
    }

    let center = user_notification_center(mtm);

    if !NOTIFICATION_AUTHORIZED.with(|slot| slot.replace(true)) {
        let handler = RcBlock::new(|_granted: Bool, _error: *mut objc2_foundation::NSError| {});
        center.requestAuthorizationWithOptions_completionHandler(
            UNAuthorizationOptions::Alert | UNAuthorizationOptions::Sound,
            &handler,
        );
    }

    let content = UNMutableNotificationContent::new();
    content.setTitle(&NSString::from_str(title));
    content.setBody(&NSString::from_str(body));

    // A button or a text field needs a category; AppKit shows the actions it was registered with.
    if !button.is_empty() || !input_placeholder.is_empty() {
        let mut actions: Vec<&UNNotificationAction> = Vec::new();
        let button_action;

        if !button.is_empty() {
            button_action = UNNotificationAction::actionWithIdentifier_title_options(
                &NSString::from_str("action0"),
                &NSString::from_str(button),
                UNNotificationActionOptions::Foreground,
            );
            actions.push(&button_action);
        }

        let input_action;

        if !input_placeholder.is_empty() {
            let send = if input_button.is_empty() {
                "Send"
            } else {
                input_button
            };

            input_action = UNTextInputNotificationAction::actionWithIdentifier_title_options_textInputButtonTitle_textInputPlaceholder(
                &NSString::from_str("input"),
                &NSString::from_str(send),
                UNNotificationActionOptions::Foreground,
                &NSString::from_str(send),
                &NSString::from_str(input_placeholder),
            );
            actions.push(&input_action);
        }

        let category = UNNotificationCategory::categoryWithIdentifier_actions_intentIdentifiers_options(
            &NSString::from_str("photino"),
            &NSArray::from_slice(&actions),
            &NSArray::<NSString>::new(),
            UNNotificationCategoryOptions::empty(),
        );

        center.setNotificationCategories(&NSSet::from_slice(&[&*category]));
        content.setCategoryIdentifier(&NSString::from_str("photino"));
    }

    let identifier = format!(
        "photino-notification-{id}-{}",
        NOTIFICATION_NEXT.fetch_add(1, std::sync::atomic::Ordering::Relaxed)
    );

    let request = UNNotificationRequest::requestWithIdentifier_content_trigger(
        &NSString::from_str(&identifier),
        &content,
        None,
    );

    if let Ok(mut map) = NOTIFICATION_CALLBACKS.lock() {
        if let Ok(mut order) = NOTIFICATION_ORDER.lock() {
            order.push_back(identifier.clone());
            map.insert(identifier, (String::new(), no_report));

            while order.len() > 64 {
                if let Some(oldest) = order.pop_front() {
                    map.remove(&oldest);
                }
            }
        }
    }

    center.addNotificationRequest_withCompletionHandler(&request, None);

    Ok(())
}

/// The map entry for an application notification: the click is reported by the delegate, which
/// reads the identifier, so there is nothing for this placeholder to do.
extern "C" fn no_report(_action: *const std::ffi::c_char) {}