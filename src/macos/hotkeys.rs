// macOS global hot keys: AppKit's event monitor, which reports keys pressed in other applications
// once the user has granted Accessibility permission.

use std::cell::RefCell;
use std::ptr::NonNull;

use block2::RcBlock;
use objc2::rc::Retained;
use objc2::runtime::AnyObject;
use objc2::MainThreadMarker;
use objc2_app_kit::{NSEvent, NSEventMask, NSEventModifierFlags};

use crate::HotkeyCallback;

struct Combo {
    id: i32,
    keycode: u16,
    flags: NSEventModifierFlags,
    callback: HotkeyCallback,
}

thread_local! {
    static COMBOS: RefCell<Vec<Combo>> = const { RefCell::new(Vec::new()) };

    /// AppKit keeps the monitor only while the token is retained.
    static MONITOR: RefCell<Option<Retained<AnyObject>>> = const { RefCell::new(None) };
}

pub fn register(id: i32, combination: &str, callback: HotkeyCallback) -> bool {
    let Some(mtm) = MainThreadMarker::new() else {
        return false;
    };

    // A monitor needs an AppKit application to run in.
    let _ = mtm;

    let Some((keycode, flags)) = parse(combination) else {
        return false;
    };

    COMBOS.with(|slot| {
        let mut combos = slot.borrow_mut();
        combos.retain(|combo| combo.id != id);
        combos.push(Combo {
            id,
            keycode,
            flags,
            callback,
        });
    });

    if MONITOR.with(|slot| slot.borrow().is_some()) {
        return true;
    }

    let handler = RcBlock::new(move |event: NonNull<NSEvent>| {
        // SAFETY: AppKit passes a live event for the length of the call.
        let event = unsafe { event.as_ref() };

        let keycode = event.keyCode();
        let flags = event.modifierFlags() & NSEventModifierFlags::DeviceIndependentFlagsMask;

        let callback = COMBOS.with(|slot| {
            slot.borrow()
                .iter()
                .find(|combo| combo.keycode == keycode && combo.flags == flags)
                .map(|combo| combo.callback)
        });

        if let Some(callback) = callback {
            callback();
        }
    });

    let monitor =
        NSEvent::addGlobalMonitorForEventsMatchingMask_handler(NSEventMask::KeyDown, &handler);

    MONITOR.with(|slot| *slot.borrow_mut() = monitor);

    true
}

pub fn unregister(id: i32) {
    COMBOS.with(|slot| slot.borrow_mut().retain(|combo| combo.id != id));
}

/// "ctrl+alt+space" becomes the virtual key code and the modifier flags AppKit reports.
fn parse(combination: &str) -> Option<(u16, NSEventModifierFlags)> {
    let mut flags = NSEventModifierFlags::empty();
    let mut key = None;

    for token in combination
        .split('+')
        .map(|token| token.trim().to_lowercase())
    {
        match token.as_str() {
            "" => continue,
            "ctrl" | "control" => flags |= NSEventModifierFlags::Control,
            "alt" | "option" => flags |= NSEventModifierFlags::Option,
            "shift" => flags |= NSEventModifierFlags::Shift,
            "win" | "super" | "meta" | "cmd" | "command" => flags |= NSEventModifierFlags::Command,
            _ => {
                if key.is_some() {
                    return None;
                }

                key = Some(keycode(&token)?);
            }
        }
    }

    Some((key?, flags))
}

/// The virtual key code AppKit reports for a key name.
fn keycode(name: &str) -> Option<u16> {
    let mut characters = name.chars();

    if let (Some(character), None) = (characters.next(), characters.next()) {
        let code = match character.to_ascii_lowercase() {
            'a' => 0,
            's' => 1,
            'd' => 2,
            'f' => 3,
            'h' => 4,
            'g' => 5,
            'z' => 6,
            'x' => 7,
            'c' => 8,
            'v' => 9,
            'b' => 11,
            'q' => 12,
            'w' => 13,
            'e' => 14,
            'r' => 15,
            'y' => 16,
            't' => 17,
            '1' => 18,
            '2' => 19,
            '3' => 20,
            '4' => 21,
            '6' => 22,
            '5' => 23,
            '9' => 25,
            '7' => 26,
            '8' => 28,
            '0' => 29,
            'o' => 31,
            'u' => 32,
            'i' => 34,
            'p' => 35,
            'l' => 37,
            'j' => 38,
            'k' => 40,
            'n' => 45,
            'm' => 46,
            _ => return None,
        };

        return Some(code);
    }

    if let Some(number) = name
        .strip_prefix('f')
        .and_then(|rest| rest.parse::<u16>().ok())
    {
        let code = match number {
            1 => 122,
            2 => 120,
            3 => 99,
            4 => 118,
            5 => 96,
            6 => 97,
            7 => 98,
            8 => 100,
            9 => 101,
            10 => 109,
            11 => 103,
            12 => 111,
            13 => 105,
            14 => 107,
            15 => 113,
            16 => 106,
            17 => 64,
            18 => 79,
            19 => 80,
            20 => 90,
            _ => return None,
        };

        return Some(code);
    }

    Some(match name {
        "space" => 49,
        "tab" => 48,
        "enter" | "return" => 36,
        "escape" | "esc" => 53,
        "backspace" => 51,
        "forwarddelete" | "delete" | "del" => 117,
        "home" => 115,
        "end" => 119,
        "pageup" | "pgup" => 116,
        "pagedown" | "pgdn" => 121,
        "up" => 126,
        "down" => 125,
        "left" => 123,
        "right" => 124,
        "minus" | "subtract" => 27,
        "equal" | "plus" => 24,
        "comma" => 43,
        "period" | "decimal" => 47,
        "slash" | "divide" => 44,
        "backslash" => 42,
        "semicolon" => 41,
        "quote" | "apostrophe" => 39,
        "bracketleft" => 33,
        "bracketright" => 30,
        "backquote" | "grave" => 50,
        _ => return None,
    })
}
