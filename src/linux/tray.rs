// The notification-area icon: GTK's status icon or libappindicator, the menu it shows, and
// the callback each entry reports through.

use super::*;
use glib::translate::{from_glib_none, ToGlibPtr};
use std::ffi::CString;
/// Adds the notification-area icon through GTK's status icon, which the toolkit still exposes
/// in C even though its own bindings dropped it. The menu is "id=label" per line, with "-" for
/// a separator.
pub fn set_tray_icon(
    tooltip: &str,
    icon_file: &str,
    menu: &str,
    callback: Option<TrayCallback>,
) -> bool {
    let Some(callback) = callback else {
        return false;
    };

    if let Ok(mut slot) = TRAY_REQUEST.lock() {
        *slot = Some(TrayRequest {
            tooltip: tooltip.to_string(),
            icon_file: icon_file.to_string(),
            menu: menu.to_string(),
            callback,
        });
    }

    // An icon is a GTK object, so it is built on the thread that owns the toolkit. An app can ask
    // for one while it is still starting, before that thread exists; the request then waits for
    // the window and is built as it is created, which means nothing exists yet to report: answering
    // "yes" there would be a claim the icon cannot back, and an app that guards its window close
    // with this answer would be told a tray icon it does not have is waiting for it.
    if on_gtk_thread() {
        return build_pending_tray();
    }

    if gtk_thread_known() {
        let (sender, receiver) = std::sync::mpsc::channel();

        glib::MainContext::default().invoke(move || {
            let _ = sender.send(build_pending_tray());
        });

        // The invoke above returned only once the closure had run, so the answer is already here.
        return receiver.try_recv().unwrap_or(false);
    }

    false
}

/// Whether a request is waiting for the toolkit to be up, which is what `build_pending_tray` builds.
pub(super) fn pending() -> bool {
    TRAY_REQUEST
        .lock()
        .map(|slot| slot.is_some())
        .unwrap_or(false)
}

pub fn remove_tray_icon() {
    if let Ok(mut slot) = TRAY_REQUEST.lock() {
        *slot = None;
    }

    if on_gtk_thread() {
        hide_tray();
    } else if gtk_thread_known() {
        glib::MainContext::default().invoke(hide_tray);
    }
}

struct TrayRequest {
    tooltip: String,
    icon_file: String,
    menu: String,
    callback: TrayCallback,
}

/// A tray request from any thread, built once the toolkit is up.
static TRAY_REQUEST: std::sync::Mutex<Option<TrayRequest>> = std::sync::Mutex::new(None);

/// The thread GTK was initialised on, which is the only one allowed to build widgets.
pub(super) static GTK_THREAD: std::sync::Mutex<Option<std::thread::ThreadId>> =
    std::sync::Mutex::new(None);

fn gtk_thread_known() -> bool {
    GTK_THREAD.lock().ok().and_then(|slot| *slot).is_some()
}

fn on_gtk_thread() -> bool {
    GTK_THREAD
        .lock()
        .ok()
        .and_then(|slot| *slot)
        .is_some_and(|id| id == std::thread::current().id())
}

/// Builds whatever tray request is waiting; returns whether an icon really exists afterwards.
/// Called as the window is created, and whenever a later request arrives on the toolkit's thread.
pub(super) fn build_pending_tray() -> bool {
    let Some(request) = TRAY_REQUEST.lock().ok().and_then(|mut slot| slot.take()) else {
        return false;
    };

    build_tray(
        &request.tooltip,
        &request.icon_file,
        &request.menu,
        request.callback,
    )
}

/// The icon a desktop is showing, whichever protocol got it there.
pub(super) struct Tray {
    item: glib::Object,
    /// Kept alive: the indicator exports it over D-Bus, and the status icon pops it up.
    menu: gtk::Menu,
    /// True for a StatusNotifierItem, false for GTK's own status icon.
    indicator: bool,
}

/// Withdraws the icon; nothing happens when none is shown.
fn hide_tray() {
    TRAY.with(|slot| {
        let Some(tray) = slot.borrow_mut().take() else {
            return;
        };

        // SAFETY: the object is the one this module created, and this only hides it. The menu goes
        // with it: once the tray is dropped, nothing refers to the menu any more.
        unsafe {
            if tray.indicator {
                if let Some(api) = indicator_api() {
                    (api.set_status)(tray.item.as_ptr() as *mut c_void, INDICATOR_PASSIVE);
                }
            } else {
                gtk::ffi::gtk_status_icon_set_visible(
                    tray.item.as_ptr() as *mut gtk::ffi::GtkStatusIcon,
                    0,
                );
            }
        }

        drop(tray.menu);
    });
}

/// Shows the icon where the desktop will actually display one.
///
/// The StatusNotifierItem protocol comes first, because it is the only tray that exists under
/// Wayland: GTK's own status icon is X11-only and its Wayland build has no image widget at all.
/// The status icon stays as the fallback for a system without libayatana-appindicator.
fn build_tray(tooltip: &str, icon_file: &str, menu: &str, callback: TrayCallback) -> bool {
    hide_tray();

    let menu_widget = build_menu(menu, callback);

    if let Some(api) = indicator_api() {
        if build_indicator(api, tooltip, icon_file, &menu_widget, callback) {
            return true;
        }
    }

    if !status_icon_supported() {
        return false;
    }

    build_status_icon(tooltip, icon_file, menu_widget, callback)
}

/// One entry per line of the menu description, wired to the callback the managed side handed over.
fn build_menu(menu: &str, callback: TrayCallback) -> gtk::Menu {
    let menu_widget = gtk::Menu::new();

    for entry in parse_menu(menu) {
        if entry.separator {
            menu_widget.append(&gtk::SeparatorMenuItem::new());
            continue;
        }

        let item = gtk::MenuItem::with_label(&entry.label);
        let id = entry.id;

        item.connect_activate(move |_| notify(callback, &id));
        menu_widget.append(&item);
    }

    // A menu item starts hidden; the host exports whatever is visible, so an unshown menu would
    // reach the bar empty.
    menu_widget.show_all();

    menu_widget
}

/// A StatusNotifierItem through libayatana-appindicator, which KDE, GNOME's extension and every
/// Wayland bar host speak. The icon has to be a name in the icon theme, not a path, so an
/// extracted file is installed into the user's hicolor theme first.
fn build_indicator(
    api: &IndicatorApi,
    tooltip: &str,
    icon_file: &str,
    menu: &gtk::Menu,
    callback: TrayCallback,
) -> bool {
    use glib::object::ObjectExt;
    use glib::translate::FromGlibPtrFull;

    let Some(id) = CString::new(tray_id()).ok() else {
        return false;
    };
    let Some(icon) = CString::new(tray_icon_name(icon_file)).ok() else {
        return false;
    };

    // SAFETY: the library builds the indicator on the toolkit's thread, which is where this runs.
    let raw = unsafe { (api.new)(id.as_ptr(), icon.as_ptr(), INDICATOR_CATEGORY) };

    if raw.is_null() {
        return false;
    }

    let item: glib::Object =
        unsafe { glib::Object::from_glib_full(raw as *mut glib::gobject_ffi::GObject) };

    if let Ok(text) = CString::new(tooltip) {
        // SAFETY: both strings live for the call; the library copies what it keeps.
        unsafe {
            (api.set_icon_full)(raw, icon.as_ptr(), text.as_ptr());

            if let Some(set_title) = api.set_title {
                set_title(raw, text.as_ptr());
            }
        }
    }

    // SAFETY: the menu and the indicator outlive this call and are both kept in `TRAY`.
    unsafe {
        (api.set_menu)(raw, menu.as_ptr() as *mut c_void);
        (api.set_status)(raw, INDICATOR_ACTIVE);
    }

    // A primary click only arrives as "activate" while a handler is connected; without one the
    // library pops the menu instead, which is what the other hosts do anyway.
    item.connect_local("activate", false, move |_| {
        notify(callback, "default");
        None
    });

    TRAY.with(|slot| {
        *slot.borrow_mut() = Some(Tray {
            item,
            menu: menu.clone(),
            indicator: true,
        })
    });

    install_activate_filter(&format!("/org/ayatana/NotificationItem/{}", tray_id()), callback);

    true
}

/// The primary click on a StatusNotifierItem.
///
/// libayatana-appindicator 0.6.0 does not export the SNI Activate method, so a host's left click
/// never reaches the indicator. The session connection GDBus caches for the process is the one the
/// library exports on, so a filter there sees the call and reports it as a click.
static TRAY_ACTIVATE: std::sync::Mutex<Option<(String, TrayCallback)>> =
    std::sync::Mutex::new(None);

static TRAY_ACTIVATE_FILTER: std::sync::OnceLock<()> = std::sync::OnceLock::new();

fn install_activate_filter(path: &str, callback: TrayCallback) {
    if let Ok(mut slot) = TRAY_ACTIVATE.lock() {
        *slot = Some((path.to_string(), callback));
    }

    TRAY_ACTIVATE_FILTER.get_or_init(|| {
        let Ok(connection) = gtk::gio::bus_get_sync(
            gtk::gio::BusType::Session,
            None::<&gtk::gio::Cancellable>,
        ) else {
            return;
        };

        // SAFETY: the filter stays on the process-wide connection for as long as it does, and it
        // returns the message it was given.
        unsafe {
            gtk::gio::ffi::g_dbus_connection_add_filter(
                connection.to_glib_none().0,
                Some(activate_filter),
                std::ptr::null_mut(),
                None,
            );
        }
    });
}

/// The D-Bus filter: sees an incoming SNI Activate for the tray and reports it as a click.
unsafe extern "C" fn activate_filter(
    _connection: *mut gtk::gio::ffi::GDBusConnection,
    message: *mut gtk::gio::ffi::GDBusMessage,
    incoming: glib::ffi::gboolean,
    _user_data: *mut c_void,
) -> *mut gtk::gio::ffi::GDBusMessage {
    if incoming == 0 || message.is_null() {
        return message;
    }

    let parsed: gtk::gio::DBusMessage = from_glib_none(message);

    if parsed.message_type() != gtk::gio::DBusMessageType::MethodCall
        || parsed.interface().as_deref() != Some("org.kde.StatusNotifierItem")
        || !matches!(
            parsed.member().as_deref(),
            Some("Activate") | Some("SecondaryActivate")
        )
    {
        return message;
    }

    let Some((expected, callback)) = TRAY_ACTIVATE.lock().ok().and_then(|slot| slot.clone()) else {
        return message;
    };

    if parsed.path().as_deref() == Some(expected.as_str()) {
        notify(callback, "default");
    }

    message
}

/// GTK's own status icon: an XEmbed tray, which only an X11 display can host.
fn build_status_icon(
    tooltip: &str,
    icon_file: &str,
    menu_widget: gtk::Menu,
    callback: TrayCallback,
) -> bool {
    use glib::object::ObjectExt;
    use glib::translate::FromGlibPtrFull;

    // SAFETY: GTK constructs the icon on its own thread and hands over one reference.
    let raw = unsafe {
        if icon_file.is_empty() {
            gtk::ffi::gtk_status_icon_new()
        } else {
            match CString::new(icon_file) {
                Ok(path) => gtk::ffi::gtk_status_icon_new_from_file(path.as_ptr()),
                Err(_) => return false,
            }
        }
    };

    if raw.is_null() {
        return false;
    }

    let icon: glib::Object =
        unsafe { glib::Object::from_glib_full(raw as *mut glib::gobject_ffi::GObject) };

    if let Ok(text) = CString::new(tooltip) {
        // SAFETY: the string lives for the call; GTK copies it.
        unsafe { gtk::ffi::gtk_status_icon_set_tooltip_text(raw, text.as_ptr()) };
    }

    icon.connect_local("activate", false, move |_| {
        notify(callback, "default");
        None
    });

    {
        let menu_for_click = menu_widget.clone();

        icon.connect_local("popup-menu", false, move |values| {
            let button = values
                .get(1)
                .and_then(|value| value.get::<u32>().ok())
                .unwrap_or(0);
            let time = values
                .get(2)
                .and_then(|value| value.get::<u32>().ok())
                .unwrap_or(0);

            menu_for_click.show_all();
            menu_for_click.popup_easy(button, time);

            None
        });
    }

    // SAFETY: the same object created above.
    unsafe { gtk::ffi::gtk_status_icon_set_visible(raw, 1) };

    TRAY.with(|slot| {
        *slot.borrow_mut() = Some(Tray {
            item: icon,
            menu: menu_widget,
            indicator: false,
        })
    });

    true
}

/// True when the toolkit can host an XEmbed tray, which only an X11 display can.
///
/// `GtkStatusIcon` creates the image widget it draws into only for an X11 display. Under Wayland
/// there is none, so every image update asks a null widget for its scale factor (a GLib critical)
/// and nothing is ever shown. The display is read from a window because Photino never opens the
/// process-wide default one.
fn status_icon_supported() -> bool {
    WINDOWS.with(|slot| {
        slot.borrow()
            .values()
            .next()
            .map(|window| window.window.display().type_().name().to_string() == "GdkX11Display")
            .unwrap_or(false)
    })
}

/// The application id the indicator registers under, which also names its icon.
fn tray_id() -> String {
    glib::prgname()
        .map(|name| sanitize_id(&name))
        .filter(|name| !name.is_empty())
        .unwrap_or_else(|| "photino-tray".to_string())
}

/// The theme icon name the indicator can show for this application.
///
/// libayatana-appindicator resolves a name through the icon theme, not a path, and it has no
/// fallback that a bar would display, so a file the app extracted is installed into the user's
/// hicolor theme and that name is returned instead.
fn tray_icon_name(icon_file: &str) -> String {
    const FALLBACK: &str = "application-x-executable";

    if icon_file.is_empty() {
        return FALLBACK.to_string();
    }

    let source = std::path::Path::new(icon_file);
    if !source.is_file() {
        return FALLBACK.to_string();
    }

    let name = tray_id();
    let theme = glib::user_data_dir().join("icons").join("hicolor");
    let apps = theme.join("256x256").join("apps");
    let target = apps.join(format!("{name}.png"));

    let installed = std::fs::create_dir_all(&apps).is_ok() && install_icon(source, &target);

    if !installed && !target.is_file() {
        return FALLBACK.to_string();
    }

    // A theme directory is only a theme with its index; hosts look the name up through it.
    let index = theme.join("index.theme");
    if !index.is_file() {
        let _ = std::fs::copy("/usr/share/icons/hicolor/index.theme", &index);
    }

    refresh_icon_cache(&theme);

    name
}

/// Copies the icon when it changed, so a rebuild that moved the icon is picked up.
fn install_icon(source: &std::path::Path, target: &std::path::Path) -> bool {
    let same = match (std::fs::read(source), std::fs::read(target)) {
        (Ok(new), Ok(old)) => new == old,
        _ => false,
    };

    if same {
        return true;
    }

    std::fs::copy(source, target).is_ok()
}

/// Rebuilds the GTK icon cache; a bar that reads the cache would otherwise keep the old icon.
fn refresh_icon_cache(theme: &std::path::Path) {
    let _ = std::process::Command::new("gtk-update-icon-cache")
        .args(["-f", "-t"])
        .arg(theme)
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .status();
}

/// A file-name-safe application id, which is also a valid icon name.
fn sanitize_id(value: &str) -> String {
    value
        .chars()
        .filter(|character| {
            character.is_ascii_alphanumeric() || *character == '-' || *character == '_'
        })
        .flat_map(|character| character.to_lowercase())
        .collect()
}

/// `AppIndicatorStatus`: a passive indicator is withdrawn, an active one is shown.
const INDICATOR_PASSIVE: c_int = 0;
const INDICATOR_ACTIVE: c_int = 1;

/// `AppIndicatorCategory`: APPLICATION_STATUS, the category of an application's own icon.
const INDICATOR_CATEGORY: c_int = 0;

/// The part of libayatana-appindicator this uses, resolved at run time so a build needs neither
/// the library nor its headers, and a system without it simply falls back to GTK's status icon.
struct IndicatorApi {
    new: unsafe extern "C" fn(*const c_char, *const c_char, c_int) -> *mut c_void,
    set_status: unsafe extern "C" fn(*mut c_void, c_int),
    set_menu: unsafe extern "C" fn(*mut c_void, *mut c_void),
    set_icon_full: unsafe extern "C" fn(*mut c_void, *const c_char, *const c_char),
    set_title: Option<unsafe extern "C" fn(*mut c_void, *const c_char)>,
}

/// The library, loaded once and kept for the life of the process because its objects outlive the
/// call that made them.
fn indicator_api() -> Option<&'static IndicatorApi> {
    static API: std::sync::OnceLock<Option<IndicatorApi>> = std::sync::OnceLock::new();

    API.get_or_init(|| {
        // The Ayatana fork is the maintained one; distributions may still ship the original.
        for library in ["libayatana-appindicator3.so.1", "libappindicator3.so.1"] {
            let Ok(name) = CString::new(library) else {
                continue;
            };

            // SAFETY: the name is a valid C string and the handle stays loaded for the process.
            let handle = unsafe { libc::dlopen(name.as_ptr(), libc::RTLD_NOW) };

            if handle.is_null() {
                continue;
            }

            // SAFETY: every symbol is used with the signature the library exports.
            unsafe {
                let new = symbol(handle, "app_indicator_new");
                let set_status = symbol(handle, "app_indicator_set_status");
                let set_menu = symbol(handle, "app_indicator_set_menu");
                let set_icon_full = symbol(handle, "app_indicator_set_icon_full");

                if [new, set_status, set_menu, set_icon_full]
                    .iter()
                    .any(|symbol| symbol.is_null())
                {
                    continue;
                }

                let set_title = symbol(handle, "app_indicator_set_title");

                return Some(IndicatorApi {
                    new: std::mem::transmute::<
                        *mut c_void,
                        unsafe extern "C" fn(*const c_char, *const c_char, c_int) -> *mut c_void,
                    >(new),
                    set_status: std::mem::transmute::<
                        *mut c_void,
                        unsafe extern "C" fn(*mut c_void, c_int),
                    >(set_status),
                    set_menu: std::mem::transmute::<
                        *mut c_void,
                        unsafe extern "C" fn(*mut c_void, *mut c_void),
                    >(set_menu),
                    set_icon_full: std::mem::transmute::<
                        *mut c_void,
                        unsafe extern "C" fn(*mut c_void, *const c_char, *const c_char),
                    >(set_icon_full),
                    set_title: if set_title.is_null() {
                        None
                    } else {
                        Some(std::mem::transmute::<
                            *mut c_void,
                            unsafe extern "C" fn(*mut c_void, *const c_char),
                        >(set_title))
                    },
                });
            }
        }

        None
    })
    .as_ref()
}

/// One exported function of an already loaded library.
unsafe fn symbol(handle: *mut c_void, name: &str) -> *mut c_void {
    match CString::new(name) {
        Ok(symbol) => unsafe { libc::dlsym(handle, symbol.as_ptr()) },
        Err(_) => std::ptr::null_mut(),
    }
}

fn notify(callback: TrayCallback, id: &str) {
    if let Ok(text) = CString::new(id) {
        callback(text.as_ptr());
    }
}

fn parse_menu(menu: &str) -> Vec<MenuEntry> {
    menu.lines()
        .filter(|line| !line.trim().is_empty())
        .map(|line| {
            let line = line.trim();

            if line == "-" {
                return MenuEntry {
                    id: String::new(),
                    label: String::new(),
                    separator: true,
                };
            }

            match line.split_once('=') {
                Some((id, label)) => MenuEntry {
                    id: id.trim().to_string(),
                    label: label.trim().to_string(),
                    separator: false,
                },
                None => MenuEntry {
                    id: line.to_string(),
                    label: line.to_string(),
                    separator: false,
                },
            }
        })
        .collect()
}

struct MenuEntry {
    id: String,
    label: String,
    separator: bool,
}
