// macOS tray icon: an NSStatusItem in the menu bar, with the menu AppKit draws for it.

use std::cell::{Cell, RefCell};
use std::ffi::c_char;

use objc2::rc::Retained;
use objc2::runtime::AnyObject;
use objc2::{define_class, msg_send, sel, AllocAnyThread, MainThreadMarker, MainThreadOnly};
use objc2_app_kit::{
    NSImage, NSMenu, NSMenuItem, NSStatusBar, NSStatusItem, NSVariableStatusItemLength,
};
use objc2_foundation::{NSObject, NSObjectProtocol, NSString};

use crate::TrayCallback;

thread_local! {
    /// The item, its menu and the action target have to outlive the call that built them.
    static TRAY: RefCell<Option<(Retained<NSStatusItem>, Retained<NSMenu>, Retained<TrayTarget>)>> =
        const { RefCell::new(None) };
    static CALLBACK: Cell<Option<TrayCallback>> = const { Cell::new(None) };
    static IDS: RefCell<Vec<String>> = const { RefCell::new(Vec::new()) };
}

define_class!(
    #[unsafe(super(NSObject))]
    #[thread_kind = MainThreadOnly]
    #[name = "PhotinoTrayTarget"]
    struct TrayTarget;

    unsafe impl NSObjectProtocol for TrayTarget {}

    impl TrayTarget {
        /// Every menu entry has this action; the tag says which id it belongs to.
        #[unsafe(method(menuItemChosen:))]
        fn chosen(&self, sender: &NSMenuItem) {
            let Some(callback) = CALLBACK.with(|slot| slot.get()) else {
                return;
            };

            let id = IDS.with(|ids| {
                let ids = ids.borrow();
                ids.get(sender.tag() as usize).cloned()
            });

            if let Some(id) = id {
                if let Ok(text) = std::ffi::CString::new(id) {
                    callback(text.as_ptr() as *const c_char);
                }
            }
        }
    }
);

impl TrayTarget {
    fn new(mtm: MainThreadMarker) -> Retained<Self> {
        let this = Self::alloc(mtm);

        // SAFETY: NSObject's init takes no arguments.
        unsafe { msg_send![this, init] }
    }
}

struct Entry {
    id: String,
    label: String,
    separator: bool,
}

pub fn set(tooltip: &str, icon_file: &str, menu: &str, callback: Option<TrayCallback>) -> bool {
    let Some(callback) = callback else {
        return false;
    };

    let Some(mtm) = MainThreadMarker::new() else {
        return false;
    };

    remove();

    let item = NSStatusBar::systemStatusBar().statusItemWithLength(NSVariableStatusItemLength);

    if let Some(button) = item.button(mtm) {
        button.setToolTip(Some(&NSString::from_str(tooltip)));

        if !icon_file.is_empty() {
            // The image is created from a path and kept by the button.
            if let Some(image) =
                NSImage::initWithContentsOfFile(NSImage::alloc(), &NSString::from_str(icon_file))
            {
                // A template image follows the menu bar's light and dark appearance.
                image.setTemplate(true);
                button.setImage(Some(&image));
            }
        }
    }

    let menu_widget = NSMenu::new(mtm);
    let target = TrayTarget::new(mtm);

    {
        let mut ids = Vec::new();

        for entry in parse_menu(menu) {
            if entry.separator {
                menu_widget.addItem(&NSMenuItem::separatorItem(mtm));
                continue;
            }

            let index = ids.len();
            ids.push(entry.id);

            // SAFETY: the selector belongs to the target the item is pointed at.
            let option = unsafe {
                NSMenuItem::initWithTitle_action_keyEquivalent(
                    NSMenuItem::alloc(mtm),
                    &NSString::from_str(&entry.label),
                    Some(sel!(menuItemChosen:)),
                    &NSString::new(),
                )
            };

            // SAFETY: the item keeps the target unowned, and the target outlives the menu here.
            unsafe { option.setTarget(Some(&*target as &AnyObject)) };

            option.setTag(index as isize);
            menu_widget.addItem(&option);
        }

        IDS.with(|slot| *slot.borrow_mut() = ids);
    }

    item.setMenu(Some(&menu_widget));

    CALLBACK.with(|slot| slot.set(Some(callback)));
    TRAY.with(|slot| *slot.borrow_mut() = Some((item, menu_widget, target)));

    true
}

pub fn remove() {
    TRAY.with(|slot| {
        if let Some((item, _, _)) = slot.borrow_mut().take() {
            item.setMenu(None);
            NSStatusBar::systemStatusBar().removeStatusItem(&item);
        }
    });

    CALLBACK.with(|slot| slot.set(None));
    IDS.with(|slot| slot.borrow_mut().clear());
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
