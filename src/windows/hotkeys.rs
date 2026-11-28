// Windows global hot keys: RegisterHotKey on the window's queue, and the WM_HOTKEY it sends.
//
// RegisterHotKey is bound to the thread that owns the window, so a call from a worker thread is
// posted to the window and answered there; the caller waits for the result, like Photino_Invoke.

use std::collections::HashMap;
use std::sync::mpsc;
use std::sync::Mutex;

use windows::Win32::Foundation::{LPARAM, WPARAM};
use windows::Win32::UI::Input::KeyboardAndMouse::{
    RegisterHotKey, UnregisterHotKey, HOT_KEY_MODIFIERS, MOD_ALT, MOD_CONTROL, MOD_SHIFT, MOD_WIN,
    VK_ADD, VK_BACK, VK_DECIMAL, VK_DELETE, VK_DIVIDE, VK_DOWN, VK_END, VK_ESCAPE, VK_F1, VK_HOME,
    VK_INSERT, VK_LEFT, VK_MULTIPLY, VK_NEXT, VK_PRIOR, VK_RETURN, VK_RIGHT, VK_SPACE, VK_SUBTRACT,
    VK_TAB, VK_UP,
};
use windows::Win32::UI::WindowsAndMessaging::{PostMessageW, WM_APP};

use super::{any_hwnd, on_window_thread, trace};
use crate::HotkeyCallback;

/// Carries a registration to the window thread, which is the only thread Windows accepts it from.
pub(super) const WM_REGISTER_HOTKEY: u32 = WM_APP + 2;
pub(super) const WM_UNREGISTER_HOTKEY: u32 = WM_APP + 3;

static HOTKEYS: Mutex<Option<HashMap<i32, HotkeyCallback>>> = Mutex::new(None);

struct Request {
    id: i32,
    combination: String,
    callback: Option<HotkeyCallback>,
    reply: Option<mpsc::Sender<bool>>,
}

/// Combinations an app asked for before the window existed, registered as it is created.
static PENDING: Mutex<Vec<(i32, String, HotkeyCallback)>> = Mutex::new(Vec::new());

/// Registers whatever waited for the window.
pub(super) fn apply_pending() {
    let requests = PENDING
        .lock()
        .map(|mut slot| std::mem::take(&mut *slot))
        .unwrap_or_default();

    for (id, combination, callback) in requests {
        trace(&format!("hotkey: pending {id} {combination:?}"));
        let _ = register(id, &combination, callback);
    }
}

pub fn register(id: i32, combination: &str, callback: HotkeyCallback) -> bool {
    let Some(hwnd) = any_hwnd() else {
        // Registering the same id twice before the window exists must leave one entry, not two:
        // apply_pending registers them in order and the last one is what the id should end up with.
        if let Ok(mut slot) = PENDING.lock() {
            slot.retain(|(pending, _, _)| *pending != id);
            slot.push((id, combination.to_string(), callback));
        }

        return true;
    };

    if on_window_thread() {
        return register_now(id, combination, callback);
    }

    let (sender, receiver) = mpsc::channel();
    let request = Box::into_raw(Box::new(Request {
        id,
        combination: combination.to_string(),
        callback: Some(callback),
        reply: Some(sender),
    }));

    // SAFETY: the window procedure frees the box and answers through it.
    unsafe {
        if PostMessageW(
            Some(hwnd),
            WM_REGISTER_HOTKEY,
            WPARAM(0),
            LPARAM(request as isize),
        )
        .is_err()
        {
            drop(Box::from_raw(request));
            return false;
        }
    }

    receiver.recv().unwrap_or(false)
}

pub fn unregister(id: i32) {
    let Some(hwnd) = any_hwnd() else {
        // Nothing is registered yet, but a registration may be waiting for the window; dropping it
        // here is what makes "apply, then stop" before the window exists leave nothing behind.
        if let Ok(mut slot) = PENDING.lock() {
            slot.retain(|(pending, _, _)| *pending != id);
        }

        return;
    };

    if on_window_thread() {
        unregister_now(id);
        return;
    }

    // SAFETY: the id travels in the message parameters; nothing is allocated.
    unsafe {
        let _ = PostMessageW(
            Some(hwnd),
            WM_UNREGISTER_HOTKEY,
            WPARAM(id as usize),
            LPARAM(0),
        );
    }
}

/// The WM_HOTKEY the window received.
pub(super) fn handle(wparam: WPARAM) {
    let id = wparam.0 as i32;

    let callback = HOTKEYS
        .lock()
        .ok()
        .and_then(|slot| slot.as_ref().and_then(|map| map.get(&id)).copied());

    if let Some(callback) = callback {
        callback();
    }
}

/// A registration posted from another thread, answered on this one.
pub(super) fn handle_register(lparam: LPARAM) {
    // SAFETY: the pointer was boxed by register() on the caller's side.
    let request = unsafe { Box::from_raw(lparam.0 as *mut Request) };

    let Some(callback) = request.callback else {
        return;
    };

    let registered = register_now(request.id, &request.combination, callback);

    if let Some(reply) = request.reply {
        let _ = reply.send(registered);
    }
}

pub(super) fn handle_unregister(wparam: WPARAM) {
    unregister_now(wparam.0 as i32);
}

fn register_now(id: i32, combination: &str, callback: HotkeyCallback) -> bool {
    let Some(hwnd) = any_hwnd() else {
        return false;
    };

    let Some((modifiers, key)) = parse(combination) else {
        trace(&format!("hotkey: {combination:?} is not a combination"));
        return false;
    };

    // SAFETY: registering a hot key for this window, on the window's own thread.
    if let Err(error) = unsafe { RegisterHotKey(Some(hwnd), id, modifiers, key) } {
        trace(&format!("hotkey: {combination:?} was refused ({error:?})"));
        return false;
    }

    if let Ok(mut slot) = HOTKEYS.lock() {
        slot.get_or_insert_with(HashMap::new).insert(id, callback);
    }

    trace(&format!("hotkey: registered {id}"));
    true
}

fn unregister_now(id: i32) {
    let Some(hwnd) = any_hwnd() else {
        return;
    };

    // SAFETY: the same id it was registered with, on the thread that registered it.
    unsafe {
        let _ = UnregisterHotKey(Some(hwnd), id);
    }

    if let Ok(mut slot) = HOTKEYS.lock() {
        if let Some(map) = slot.as_mut() {
            map.remove(&id);
        }
    }
}

/// "ctrl+alt+space" becomes the modifier flags and the virtual key Windows wants.
fn parse(combination: &str) -> Option<(HOT_KEY_MODIFIERS, u32)> {
    let mut modifiers = HOT_KEY_MODIFIERS(0);
    let mut key = None;

    for token in combination
        .split('+')
        .map(|token| token.trim().to_lowercase())
    {
        match token.as_str() {
            "" => continue,
            "ctrl" | "control" => modifiers |= MOD_CONTROL,
            "alt" => modifiers |= MOD_ALT,
            "shift" => modifiers |= MOD_SHIFT,
            "win" | "super" | "meta" | "cmd" => modifiers |= MOD_WIN,
            _ => {
                if key.is_some() {
                    // Two keys in one combination, which RegisterHotKey cannot express.
                    return None;
                }

                key = Some(virtual_key(&token)?);
            }
        }
    }

    Some((modifiers, key?))
}

/// The virtual key code for a key name.
fn virtual_key(name: &str) -> Option<u32> {
    let mut characters = name.chars();

    if let (Some(character), None) = (characters.next(), characters.next()) {
        if character.is_ascii_alphanumeric() {
            return Some(character.to_ascii_uppercase() as u32);
        }
    }

    if let Some(number) = name
        .strip_prefix('f')
        .and_then(|rest| rest.parse::<u32>().ok())
    {
        if (1..=24).contains(&number) {
            return Some(VK_F1.0 as u32 + number - 1);
        }
    }

    Some(match name {
        "space" => VK_SPACE.0 as u32,
        "tab" => VK_TAB.0 as u32,
        "enter" | "return" => VK_RETURN.0 as u32,
        "escape" | "esc" => VK_ESCAPE.0 as u32,
        "backspace" => VK_BACK.0 as u32,
        "insert" | "ins" => VK_INSERT.0 as u32,
        "delete" | "del" => VK_DELETE.0 as u32,
        "home" => VK_HOME.0 as u32,
        "end" => VK_END.0 as u32,
        "pageup" | "pgup" => VK_PRIOR.0 as u32,
        "pagedown" | "pgdn" => VK_NEXT.0 as u32,
        "up" => VK_UP.0 as u32,
        "down" => VK_DOWN.0 as u32,
        "left" => VK_LEFT.0 as u32,
        "right" => VK_RIGHT.0 as u32,
        "add" | "plus" => VK_ADD.0 as u32,
        "subtract" | "minus" => VK_SUBTRACT.0 as u32,
        "multiply" => VK_MULTIPLY.0 as u32,
        "divide" | "slash" => VK_DIVIDE.0 as u32,
        "decimal" | "period" => VK_DECIMAL.0 as u32,
        _ => return None,
    })
}
