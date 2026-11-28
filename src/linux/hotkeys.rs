// Global hot keys on Linux.
//
// X11 has passive grabs: a dedicated connection grabs the combination on the root window and reads
// the key presses from it. Wayland has no such thing, so the desktop's own portal is asked through
// D-Bus: the compositor owns the shortcut and tells us when it fires.

use std::ffi::{c_char, c_int, c_long, c_uint, c_ulong, c_void, CString};
use std::sync::mpsc;
use std::sync::Mutex;
use std::time::Duration;

use crate::HotkeyCallback;

pub fn register(id: c_int, combination: &str, callback: HotkeyCallback) -> bool {
    match session() {
        Session::Wayland => portal::register(id, combination, callback),
        Session::X11 => x11::register(id, combination, callback),
        Session::Unknown => false,
    }
}

pub fn unregister(id: c_int) {
    match session() {
        Session::Wayland => portal::unregister(id),
        Session::X11 => x11::unregister(id),
        Session::Unknown => {}
    }
}

enum Session {
    Wayland,
    X11,
    Unknown,
}

fn session() -> Session {
    if std::env::var_os("WAYLAND_DISPLAY").is_some() {
        Session::Wayland
    } else if std::env::var_os("DISPLAY").is_some() {
        Session::X11
    } else {
        Session::Unknown
    }
}

mod x11 {
    use super::*;

    // The few Xlib entry points a passive grab needs. The toolkit links X11 already, so the symbols
    // are there; declaring them keeps a graphics stack out of the dependency list.
    type Display = c_void;
    type Window = c_ulong;

    #[link(name = "X11")]
    extern "C" {
        fn XOpenDisplay(name: *const c_char) -> *mut Display;
        fn XCloseDisplay(display: *mut Display) -> c_int;
        fn XDefaultRootWindow(display: *mut Display) -> Window;
        fn XStringToKeysym(name: *const c_char) -> c_ulong;
        fn XKeysymToKeycode(display: *mut Display, keysym: c_ulong) -> u8;
        fn XGrabKey(
            display: *mut Display,
            keycode: c_int,
            modifiers: c_uint,
            grab_window: Window,
            owner_events: c_int,
            pointer_mode: c_int,
            keyboard_mode: c_int,
        ) -> c_int;
        fn XUngrabKey(
            display: *mut Display,
            keycode: c_int,
            modifiers: c_uint,
            grab_window: Window,
        ) -> c_int;
        fn XSelectInput(display: *mut Display, window: Window, mask: c_long);
        fn XPending(display: *mut Display) -> c_int;
        fn XNextEvent(display: *mut Display, event: *mut c_void) -> c_int;
        fn XSync(display: *mut Display, discard: c_int) -> c_int;
    }

    const SHIFT_MASK: c_uint = 1;
    const LOCK_MASK: c_uint = 2;
    const CONTROL_MASK: c_uint = 4;
    const MOD1_MASK: c_uint = 8;
    const MOD2_MASK: c_uint = 16;
    const MOD4_MASK: c_uint = 64;

    const KEY_PRESS_MASK: c_long = 1;
    const GRAB_MODE_ASYNC: c_int = 1;

    /// The start of `XKeyEvent`, which is what a grabbed key press is.
    #[repr(C)]
    struct KeyEvent {
        kind: c_int,
        serial: c_ulong,
        send_event: c_int,
        display: *mut Display,
        window: Window,
        root: Window,
        subwindow: Window,
        time: c_ulong,
        x: c_int,
        y: c_int,
        x_root: c_int,
        y_root: c_int,
        state: c_uint,
        keycode: c_uint,
        same_screen: c_int,
    }

    struct Grab {
        keycode: u8,
        modifiers: c_uint,
        callback: HotkeyCallback,
    }

    enum Command {
        Register {
            id: c_int,
            combination: String,
            callback: HotkeyCallback,
            reply: mpsc::Sender<bool>,
        },
        Unregister {
            id: c_int,
        },
    }

    static COMMANDS: Mutex<Option<mpsc::Sender<Command>>> = Mutex::new(None);

    pub fn register(id: c_int, combination: &str, callback: HotkeyCallback) -> bool {
        let (reply, answer) = mpsc::channel();

        if !send(Command::Register {
            id,
            combination: combination.to_string(),
            callback,
            reply,
        }) {
            return false;
        }

        answer.recv_timeout(Duration::from_secs(2)).unwrap_or(false)
    }

    pub fn unregister(id: c_int) {
        send(Command::Unregister { id });
    }

    /// Sends a command, starting the worker the first time.
    fn send(command: Command) -> bool {
        let mut slot = match COMMANDS.lock() {
            Ok(slot) => slot,
            Err(_) => return false,
        };

        if slot.is_none() {
            let (sender, receiver) = mpsc::channel();

            match std::thread::Builder::new()
                .name("photino-hotkeys".into())
                .spawn(move || run(receiver))
            {
                Ok(_) => *slot = Some(sender),
                Err(_) => return false,
            }
        }

        slot.as_ref()
            .is_some_and(|sender| sender.send(command).is_ok())
    }

    /// Owns the X connection: grabs are made here and the key presses are read here.
    fn run(receiver: mpsc::Receiver<Command>) {
        // SAFETY: a private connection, closed when the process ends.
        let display = unsafe { XOpenDisplay(std::ptr::null()) };

        if display.is_null() {
            return;
        }

        let root = unsafe { XDefaultRootWindow(display) };

        // SAFETY: the root window belongs to this connection.
        unsafe {
            XSelectInput(display, root, KEY_PRESS_MASK);
        }

        let mut grabs: Vec<(c_int, Grab)> = Vec::new();
        let mut event = [0u64; 32];

        loop {
            while let Ok(command) = receiver.try_recv() {
                match command {
                    Command::Register {
                        id,
                        combination,
                        callback,
                        reply,
                    } => {
                        let registered = match parse(display, &combination) {
                            Some((keycode, modifiers)) => {
                                grab(display, root, keycode, modifiers);
                                grabs.push((
                                    id,
                                    Grab {
                                        keycode,
                                        modifiers,
                                        callback,
                                    },
                                ));
                                true
                            }
                            None => false,
                        };

                        let _ = reply.send(registered);
                    }
                    Command::Unregister { id } => {
                        if let Some(index) = grabs.iter().position(|(entry, _)| *entry == id) {
                            let (_, grab) = grabs.remove(index);
                            release(display, root, grab.keycode, grab.modifiers);
                        }
                    }
                }
            }

            while unsafe { XPending(display) } > 0 {
                // SAFETY: XNextEvent writes an XEvent into the buffer; the struct at its start is
                // the key event that was selected above.
                unsafe {
                    XNextEvent(display, event.as_mut_ptr().cast());
                }

                let key = unsafe { &*(event.as_ptr() as *const KeyEvent) };

                if key.kind == 2 {
                    let state = key.state & !(LOCK_MASK | MOD2_MASK);

                    if let Some((_, grab)) = grabs.iter().find(|(_, grab)| {
                        grab.keycode as c_uint == key.keycode && grab.modifiers == state
                    }) {
                        (grab.callback)();
                    }
                }
            }

            // The worker is also where a new command is noticed, so it has to wake up even when
            // nothing is pressed.
            std::thread::sleep(Duration::from_millis(25));
        }
    }

    /// Grabs the key with the modifier variations a keyboard can produce: Caps Lock and Num Lock
    /// change the state bits without changing the combination.
    fn grab(display: *mut Display, root: Window, keycode: u8, modifiers: c_uint) {
        for extra in [0, LOCK_MASK, MOD2_MASK, LOCK_MASK | MOD2_MASK] {
            // SAFETY: the connection and window are this worker's.
            unsafe {
                XGrabKey(
                    display,
                    keycode as c_int,
                    modifiers | extra,
                    root,
                    0,
                    GRAB_MODE_ASYNC,
                    GRAB_MODE_ASYNC,
                );
            }
        }

        unsafe {
            XSync(display, 0);
        }
    }

    fn release(display: *mut Display, root: Window, keycode: u8, modifiers: c_uint) {
        for extra in [0, LOCK_MASK, MOD2_MASK, LOCK_MASK | MOD2_MASK] {
            // SAFETY: the same combination that was grabbed.
            unsafe {
                XUngrabKey(display, keycode as c_int, modifiers | extra, root);
            }
        }

        unsafe {
            XSync(display, 0);
        }
    }

    /// "ctrl+alt+space" becomes the keycode X assigned and the modifier mask a grab uses.
    fn parse(display: *mut Display, combination: &str) -> Option<(u8, c_uint)> {
        let mut modifiers = 0u32;
        let mut key = None;

        for token in combination
            .split('+')
            .map(|token| token.trim().to_lowercase())
        {
            match token.as_str() {
                "" => continue,
                "ctrl" | "control" => modifiers |= CONTROL_MASK,
                "alt" => modifiers |= MOD1_MASK,
                "shift" => modifiers |= SHIFT_MASK,
                "win" | "super" | "meta" | "cmd" => modifiers |= MOD4_MASK,
                _ => {
                    if key.is_some() {
                        return None;
                    }

                    key = Some(keysym(&token)?);
                }
            }
        }

        let name = CString::new(key?).ok()?;

        // SAFETY: both calls only read the connection.
        let symbol = unsafe { XStringToKeysym(name.as_ptr()) };

        if symbol == 0 {
            return None;
        }

        let keycode = unsafe { XKeysymToKeycode(display, symbol) };

        (keycode != 0).then_some((keycode, modifiers as c_uint))
    }

    /// The X keysym name of a key the managed side can name.
    fn keysym(name: &str) -> Option<String> {
        let mut characters = name.chars();

        if let (Some(character), None) = (characters.next(), characters.next()) {
            if character.is_ascii_alphanumeric() {
                return Some(character.to_string());
            }
        }

        if let Some(number) = name
            .strip_prefix('f')
            .and_then(|rest| rest.parse::<u32>().ok())
        {
            if (1..=24).contains(&number) {
                return Some(format!("F{number}"));
            }
        }

        Some(
            match name {
                "space" => "space",
                "tab" => "Tab",
                "enter" | "return" => "Return",
                "escape" | "esc" => "Escape",
                "backspace" => "BackSpace",
                "insert" | "ins" => "Insert",
                "delete" | "del" => "Delete",
                "home" => "Home",
                "end" => "End",
                "pageup" | "pgup" => "Prior",
                "pagedown" | "pgdn" => "Next",
                "up" => "Up",
                "down" => "Down",
                "left" => "Left",
                "right" => "Right",
                "add" | "plus" => "plus",
                "subtract" | "minus" => "minus",
                "multiply" => "asterisk",
                "divide" | "slash" => "slash",
                "decimal" | "period" => "period",
                _ => return None,
            }
            .to_string(),
        )
    }
}

mod portal {
    use super::*;
    use gtk::gio;
    use gtk::glib;

    const BUS: &str = "org.freedesktop.portal.Desktop";
    const PATH: &str = "/org/freedesktop/portal/desktop";
    const INTERFACE: &str = "org.freedesktop.portal.GlobalShortcuts";

    struct Shortcut {
        callback: HotkeyCallback,
        description: String,
        trigger: String,
    }

    static SHORTCUTS: Mutex<Vec<(c_int, Shortcut)>> = Mutex::new(Vec::new());
    static SESSION: Mutex<Option<String>> = Mutex::new(None);

    pub fn register(id: c_int, combination: &str, callback: HotkeyCallback) -> bool {
        let Some(connection) = connection() else {
            return false;
        };

        let Some(session) = ensure_session(&connection) else {
            return false;
        };

        if let Ok(mut slot) = SHORTCUTS.lock() {
            slot.retain(|(existing, _)| *existing != id);
            slot.push((
                id,
                Shortcut {
                    callback,
                    description: combination.to_string(),
                    trigger: combination.to_string(),
                },
            ));
        }

        bind(&connection, &session)
    }

    pub fn unregister(id: c_int) {
        if let Ok(mut slot) = SHORTCUTS.lock() {
            slot.retain(|(existing, _)| *existing != id);
        }

        // The portal has no per-shortcut removal: binding the remaining ones replaces the list.
        let session = SESSION.lock().ok().and_then(|slot| slot.clone());

        if let (Some(connection), Some(session)) = (connection(), session) {
            let _ = bind(&connection, &session);
        }
    }

    /// One process-wide connection; a portal session belongs to it.
    fn connection() -> Option<gio::DBusConnection> {
        static CONNECTION: Mutex<Option<gio::DBusConnection>> = Mutex::new(None);

        let mut slot = CONNECTION.lock().ok()?;

        if let Some(connection) = slot.as_ref() {
            return Some(connection.clone());
        }

        let connection =
            gio::bus_get_sync(gio::BusType::Session, None::<&gio::Cancellable>).ok()?;

        *slot = Some(connection.clone());

        Some(connection)
    }

    /// Creates the session and subscribes to what the portal sends on it.
    fn ensure_session(connection: &gio::DBusConnection) -> Option<String> {
        if let Ok(slot) = SESSION.lock() {
            if let Some(session) = slot.as_ref() {
                return Some(session.clone());
            }
        }

        let token = format!("photino{}", std::process::id());

        let options = glib::VariantDict::new(None);
        options.insert("handle_token", token.as_str());
        options.insert("session_handle_token", token.as_str());

        let parameters = glib::Variant::tuple_from_iter([options.end()]);
        let request = call(connection, "CreateSession", Some(&parameters))?;

        let (_, results) = read_response(connection, &request)?;
        let session = results.lookup::<String>("session_handle").ok()??;

        subscribe_activated(connection, &session);

        if let Ok(mut slot) = SESSION.lock() {
            *slot = Some(session.clone());
        }

        Some(session)
    }

    fn bind(connection: &gio::DBusConnection, session: &str) -> bool {
        let shortcuts = match SHORTCUTS.lock() {
            Ok(slot) => slot
                .iter()
                .map(|(id, shortcut)| {
                    let details = glib::VariantDict::new(None);
                    details.insert("description", shortcut.description.as_str());
                    details.insert("preferred_trigger", shortcut.trigger.as_str());

                    glib::Variant::tuple_from_iter([
                        glib::Variant::from(format!("photino-{id}")),
                        details.end(),
                    ])
                })
                .collect::<Vec<glib::Variant>>(),
            Err(_) => return false,
        };

        let token = format!("photino-bind{}", std::process::id());

        let options = glib::VariantDict::new(None);
        options.insert("handle_token", token.as_str());

        let Ok(object_path) = glib::VariantTy::new("o") else {
            return false;
        };

        let Ok(session) = glib::Variant::parse(Some(object_path), session) else {
            return false;
        };

        let Ok(shortcut_type) = glib::VariantTy::new("(sa{sv})") else {
            return false;
        };

        let list = glib::Variant::array_from_iter_with_type(shortcut_type, shortcuts.iter());

        let parameters =
            glib::Variant::tuple_from_iter([session, list, glib::Variant::from(""), options.end()]);

        let Some(request) = call(connection, "BindShortcuts", Some(&parameters)) else {
            return false;
        };

        read_response(connection, &request).is_some()
    }

    /// Subscribes to the portal's Activated signal for this session.
    fn subscribe_activated(connection: &gio::DBusConnection, session: &str) {
        let session = session.to_string();

        let subscription = connection.subscribe_to_signal(
            Some(BUS),
            Some(INTERFACE),
            Some("Activated"),
            Some(&session),
            None,
            gio::DBusSignalFlags::NONE,
            move |signal| {
                // (session_handle, shortcut_id, timestamp, options); the id is read as a string so
                // the object path in front of it does not have to be matched.
                let shortcut = signal.parameters.child_value(1);

                let Some(id) = shortcut.str() else {
                    return;
                };

                let Some(id) = id
                    .strip_prefix("photino-")
                    .and_then(|id| id.parse::<c_int>().ok())
                else {
                    return;
                };

                let callback = SHORTCUTS.lock().ok().and_then(|slot| {
                    slot.iter()
                        .find(|(existing, _)| *existing == id)
                        .map(|(_, shortcut)| shortcut.callback)
                });

                if let Some(callback) = callback {
                    callback();
                }
            },
        );

        // The registration lasts as long as the process, which is what the portal expects; a guard
        // that is dropped here would unsubscribe immediately.
        std::mem::forget(subscription);
    }

    /// One method call, returning the request object path it handed back.
    fn call(
        connection: &gio::DBusConnection,
        method: &str,
        parameters: Option<&glib::Variant>,
    ) -> Option<String> {
        let reply = connection
            .call_sync(
                Some(BUS),
                PATH,
                INTERFACE,
                method,
                parameters,
                None,
                gio::DBusCallFlags::NONE,
                5_000,
                None::<&gio::Cancellable>,
            )
            .ok()?;

        reply.child_value(0).str().map(|path| path.to_string())
    }

    /// Waits for the portal's Response signal on a request path.
    fn read_response(
        connection: &gio::DBusConnection,
        path: &str,
    ) -> Option<(u32, glib::VariantDict)> {
        let (sender, receiver) = mpsc::channel();
        let context = glib::MainContext::default();

        let subscription = connection.subscribe_to_signal(
            Some(BUS),
            Some("org.freedesktop.portal.Request"),
            Some("Response"),
            Some(path),
            None,
            gio::DBusSignalFlags::NONE,
            move |signal| {
                let parameters = signal.parameters;
                let code = parameters.child_value(0).get::<u32>().unwrap_or(2);
                let results = glib::VariantDict::new(Some(&parameters.child_value(1)));

                let _ = sender.send((code, results));
            },
        );

        let deadline = std::time::Instant::now() + Duration::from_secs(10);
        let mut answer = None;

        while answer.is_none() && std::time::Instant::now() < deadline {
            if !context.iteration(false) {
                std::thread::sleep(Duration::from_millis(10));
            }

            answer = receiver.try_recv().ok();
        }

        // Dropping the guard unsubscribes, which is the end of this wait.
        drop(subscription);

        answer.filter(|(code, _)| *code == 0)
    }
}
