// The window itself: caption, geometry, state, icon, the non-client drag loops and the
// monitor queries.

use super::*;
pub fn set_title(title: &str) {
    // The GTK call first, then the copy the managed side reads back: no borrow is held across
    // either, and the stored string keeps its own length.
    with(|window| window.window.set_title(title));
    with_mut(|window| window.title = title.to_string());
}

pub fn get_title() -> String {
    with(|window| window.title.clone()).unwrap_or_default()
}

pub fn set_size(width: c_int, height: c_int) {
    with(|window| window.window.resize(width, height));
}

pub fn set_min_size(width: c_int, height: c_int) {
    with_mut(|window| {
        window.minimum = (width, height);
        apply_size_limits(&window.window, window.minimum, window.maximum);
    });
}

pub fn set_max_size(width: c_int, height: c_int) {
    with_mut(|window| {
        window.maximum = (width, height);
        apply_size_limits(&window.window, window.minimum, window.maximum);

        // The hints only apply to the next resize the window manager makes, so a window that
        // is already larger is brought back under the limit here.
        let (current_width, current_height) = window.window.size();
        let (min_width, min_height) = window.minimum;
        let target_width = if width > 0 {
            current_width.min(width).max(min_width.max(0))
        } else {
            current_width
        };
        let target_height = if height > 0 {
            current_height.min(height).max(min_height.max(0))
        } else {
            current_height
        };

        if (target_width, target_height) != (current_width, current_height) {
            window.window.resize(target_width, target_height);
        }
    });
}

pub fn set_position(x: c_int, y: c_int) {
    with(|window| window.window.move_(x, y));
}

pub fn get_size() -> (c_int, c_int) {
    with(|window| window.window.size()).unwrap_or((0, 0))
}

pub fn get_position() -> (c_int, c_int) {
    with(|window| window.window.position()).unwrap_or((0, 0))
}

pub fn set_resizable(resizable: bool) {
    with(|window| window.window.set_resizable(resizable));
}

pub fn get_resizable() -> bool {
    with(|window| window.window.is_resizable()).unwrap_or(false)
}

pub fn set_topmost(topmost: bool) {
    with(|window| window.window.set_keep_above(topmost));
}

pub fn get_topmost() -> bool {
    with(|window| {
        window
            .window
            .window()
            .map(|gdk| gdk.state().contains(gtk::gdk::WindowState::ABOVE))
            .unwrap_or(false)
    })
    .unwrap_or(false)
}

pub fn set_minimized(minimized: bool) {
    with(|window| {
        if minimized {
            window.window.iconify();
        } else {
            window.window.deiconify();
        }
    });
}

pub fn get_minimized() -> bool {
    with(|window| {
        window
            .window
            .window()
            .map(|gdk| gdk.state().contains(gtk::gdk::WindowState::ICONIFIED))
            .unwrap_or(false)
    })
    .unwrap_or(false)
}

pub fn set_maximized(maximized: bool) {
    with(|window| {
        if maximized {
            window.window.maximize();
        } else {
            window.window.unmaximize();
        }
    });
}

pub fn get_maximized() -> bool {
    with(|window| {
        window
            .window
            .window()
            .map(|gdk| gdk.state().contains(gtk::gdk::WindowState::MAXIMIZED))
            .unwrap_or(false)
    })
    .unwrap_or(false)
}

pub fn set_full_screen(full: bool) {
    with_mut(|window| {
        window.fullscreen = full;

        if full {
            window.window.fullscreen();
        } else {
            window.window.unfullscreen();
        }
    });
}

pub fn get_full_screen() -> bool {
    // The window manager may take a moment to apply the change, so the requested state is what
    // the managed side reads back; a state event updates it when the window manager reports.
    with(|window| window.fullscreen).unwrap_or(false)
}

pub fn restore() {
    with(|window| window.window.present());
}

pub fn close() {
    let owns_loop = with(|window| window.owns_loop).unwrap_or(true);

    with(|window| window.window.close());

    // Ending the main loop takes the whole process down, so only the window that started it
    // does that; a popup or a floating button just closes.
    if owns_loop {
        quit();
    }
}

pub fn focus() {
    with(|window| window.window.present());
}

pub fn set_zoom(zoom: c_int) {
    with(|window| webkit2gtk::WebViewExt::set_zoom_level(&window.view, zoom as f64 / 100.0));
}

pub fn get_zoom() -> c_int {
    with(|window| (webkit2gtk::WebViewExt::zoom_level(&window.view) * 100.0) as c_int)
        .unwrap_or(100)
}

pub fn handle() -> *mut c_void {
    use glib::translate::ToGlibPtr;

    with(|window| {
        let pointer = ToGlibPtr::<*mut gtk::ffi::GtkWindow>::to_glib_none(&window.window);
        pointer.0 as *mut c_void
    })
    .unwrap_or(ptr::null_mut())
}

pub fn screen_dpi() -> u32 {
    // `resolution` is already in dots per inch, which is what the ABI reports on every
    // platform; it is negative when the display does not say.
    with(|window| {
        gtk::prelude::GtkWindowExt::screen(&window.window)
            .map(|screen| {
                let dpi = screen.resolution();
                if dpi > 0.0 {
                    dpi as u32
                } else {
                    96
                }
            })
            .unwrap_or(96)
    })
    .unwrap_or(96)
}

pub fn set_icon_file(path: &str) {
    with(|window| {
        let _ = window.window.set_icon_from_file(path);
    });
}

pub fn set_transparent(transparent: bool) {
    with(|window| {
        window.window.set_app_paintable(transparent);
        let screen = gtk::prelude::GtkWindowExt::screen(&window.window);
        if transparent {
            if let Some(screen) = screen {
                if let Some(visual) = screen.rgba_visual() {
                    window.window.set_visual(Some(&visual));
                }
            }
        }
    });
    // WebKit needs the document background cleared for the transparency to show.
    let script = if transparent {
        "document.documentElement.style.background='transparent';document.body.style.background='transparent';"
    } else {
        ""
    };

    if !script.is_empty() {
        let _ = execute_script(script);
    }
}

pub fn start_dragging() {
    with(|window| {
        let (x, y, time) = pointer();
        window.window.begin_move_drag(1, x, y, time);
    });
}

pub fn start_resizing(hit_test: c_int) {
    let Some(edge) = resize_edge(hit_test) else {
        return;
    };

    with(|window| {
        let (x, y, time) = pointer();
        window.window.begin_resize_drag(edge, 1, x, y, time);
    });
}

/// The edge each `PhotinoWindowHitTestCode` asks for, in the order the managed enum declares it.
fn resize_edge(hit_test: c_int) -> Option<gtk::gdk::WindowEdge> {
    use gtk::gdk::WindowEdge;

    Some(match hit_test {
        0 => WindowEdge::West,
        1 => WindowEdge::East,
        2 => WindowEdge::North,
        3 => WindowEdge::South,
        4 => WindowEdge::NorthWest,
        5 => WindowEdge::NorthEast,
        6 => WindowEdge::SouthWest,
        7 => WindowEdge::SouthEast,
        _ => return None,
    })
}

/// The pointer in root coordinates, and the event time the compositor expects. The position only
/// matters on X11: Wayland turns the request into a grab and ignores the coordinates.
fn pointer() -> (i32, i32, u32) {
    let (x, y) = gtk::gdk::Display::default()
        .and_then(|display| display.default_seat())
        .and_then(|seat| seat.pointer())
        .map(|device| device.position())
        .map(|(_, x, y)| (x, y))
        .unwrap_or((0, 0));

    // Zero is "now", which is what the compositor takes when there is no event behind the call.
    let time = unsafe { gtk::ffi::gtk_get_current_event_time() };

    (x, y, time)
}

/// Moves the window to the middle of the monitor it is on.
pub fn center() {
    with(|window| {
        let Some(screen) = gtk::prelude::GtkWindowExt::screen(&window.window) else {
            return;
        };

        // The monitor the window already sits on, so a second window does not jump to the
        // primary display when it is opened elsewhere.
        let display = screen.display();
        let monitor = window
            .window
            .window()
            .and_then(|gdk| display.monitor_at_window(&gdk))
            .or_else(|| display.primary_monitor());

        let Some(monitor) = monitor else {
            return;
        };

        let area = monitor.workarea();
        let (width, height) = window.window.size();

        window.window.move_(
            area.x() + (area.width() - width) / 2,
            area.y() + (area.height() - height) / 2,
        );
    });
}

pub fn monitors(callback: MonitorsCallback) {
    with(|window| {
        if let Some(screen) = gtk::prelude::GtkWindowExt::screen(&window.window) {
            let display = screen.display();
            {
                let count = display.n_monitors();
                for index in 0..count {
                    if let Some(monitor) = display.monitor(index) {
                        let geometry = monitor.geometry();
                        let workarea = monitor.workarea();
                        let info = Monitor {
                            monitor: [
                                geometry.x(),
                                geometry.y(),
                                geometry.width(),
                                geometry.height(),
                            ],
                            work: [
                                workarea.x(),
                                workarea.y(),
                                workarea.width(),
                                workarea.height(),
                            ],
                            scale: monitor.scale_factor() as f64,
                        };

                        if callback(&info) == 0 {
                            break;
                        }
                    }
                }
            }
        }
    });
}

/// Shows a window that was created without being shown, applying the state it was asked for.
pub fn show() {
    let Some((window, state, shown)) = with(|window| {
        (
            window.window.clone(),
            super::current_state(window),
            window.shown,
        )
    }) else {
        return;
    };

    with_mut(|window| window.shown = true);

    window.show_all();

    if !shown {
        match state {
            STATE_MAXIMIZED => window.maximize(),
            STATE_MINIMIZED => window.iconify(),
            STATE_FULL_SCREEN => window.fullscreen(),
            _ => {}
        }
    }

    window.present();

    super::report_state();
}

pub fn hide() {
    if let Some(window) = with(|window| window.window.clone()) {
        window.hide();
    }
}

pub fn get_visible() -> bool {
    with(|window| window.window.is_visible()).unwrap_or(false)
}

pub fn activate() {
    if let Some(window) = with(|window| window.window.clone()) {
        window.present();
    }
}

pub fn get_window_state() -> u8 {
    with(super::current_state).unwrap_or(STATE_NORMAL)
}

pub fn set_window_state(state: u8) {
    match state {
        STATE_MAXIMIZED => set_maximized(true),
        STATE_MINIMIZED => set_minimized(true),
        STATE_FULL_SCREEN => set_full_screen(true),
        STATE_NORMAL => restore(),
        _ => {}
    }
}

/// Opens a URL in the user's default browser.
pub fn open_external(url: &str) -> bool {
    gtk::gio::AppInfo::launch_default_for_uri(url, None::<&gtk::gio::AppLaunchContext>).is_ok()
}

pub fn maximize() {
    set_maximized(true);
}

pub fn minimize() {
    set_minimized(true);
}

/// Leaves the resize border out of the web view's input region, so the window underneath receives
/// the pointer there and can start its own resize. Wayland needs this: the compositor starts a
/// resize from a real pointer event on the toplevel, and the web view would otherwise swallow it.
pub fn update_input_shape() {
    let Some((view, chromeless, border)) = with(|window| {
        (
            window.view.clone(),
            window.chromeless,
            window.resize_border,
        )
    }) else {
        return;
    };

    if !chromeless || border <= 0 {
        view.input_shape_combine_region(None);
        return;
    }

    let width = view.allocated_width();
    let height = view.allocated_height();
    let border = border
        .min((width - 1).max(0) / 2)
        .min((height - 1).max(0) / 2);

    if border <= 0 {
        view.input_shape_combine_region(None);
        return;
    }

    let rectangle = gtk::cairo::RectangleInt::new(
        border,
        border,
        width - 2 * border,
        height - 2 * border,
    );
    let region = gtk::cairo::Region::create_rectangle(&rectangle);

    view.input_shape_combine_region(Some(&region));
}

/// Window-level drag and resize, for a window whose frame is drawn by the page.
pub fn install_chromeless_handlers(id: u64) {
    with(|window| window.window.clone()).map(|window| {
        window.add_events(
            gtk::gdk::EventMask::BUTTON_PRESS_MASK
                | gtk::gdk::EventMask::POINTER_MOTION_MASK
                | gtk::gdk::EventMask::LEAVE_NOTIFY_MASK,
        );

        window.connect_button_press_event(move |window, event| {
            let _scope = scope_id(id);

            if event.button() != 1 || !super::can_start_resize() {
                return glib::Propagation::Proceed;
            }

            let (x, y) = event.position();

            let Some(edge) = super::hit_test_resize(x as c_int, y as c_int) else {
                return glib::Propagation::Proceed;
            };

            let (root_x, root_y) = event.root_coords().unwrap_or((x, y));

            window.begin_resize_drag(edge, 1, root_x as c_int, root_y as c_int, event.time());
            glib::Propagation::Stop
        });

        window.connect_motion_notify_event(move |window, event| {
            let _scope = scope_id(id);

            let Some(gdk_window) = window.window() else {
                return glib::Propagation::Proceed;
            };

            let (x, y) = event.position();
            let edge = super::hit_test_resize(x as c_int, y as c_int);

            let Some(name) = super::resize_cursor(edge) else {
                gdk_window.set_cursor(None);
                return glib::Propagation::Proceed;
            };

            if let Some(display) = gtk::gdk::Display::default() {
                if let Some(cursor) = gtk::gdk::Cursor::from_name(&display, name) {
                    gdk_window.set_cursor(Some(&cursor));
                }
            }

            glib::Propagation::Proceed
        });

        window.connect_leave_notify_event(move |window, _| {
            if let Some(gdk_window) = window.window() {
                gdk_window.set_cursor(None);
            }

            glib::Propagation::Proceed
        });
    });

    with(|window| window.view.clone()).map(|view| {
        view.add_events(gtk::gdk::EventMask::BUTTON_PRESS_MASK);

        view.connect_button_press_event(move |_, event| {
            let _scope = scope_id(id);

            if event.button() != 1 {
                return glib::Propagation::Proceed;
            }

            let (x, y) = event.position();

            if !super::hit_test_drag(x as c_int, y as c_int) || !super::can_start_drag() {
                return glib::Propagation::Proceed;
            }

            if event.event_type() == gtk::gdk::EventType::DoubleButtonPress {
                if get_maximized() {
                    restore();
                } else {
                    set_maximized(true);
                }

                return glib::Propagation::Stop;
            }

            let Some(window) = with(|window| window.window.clone()) else {
                return glib::Propagation::Proceed;
            };

            let (root_x, root_y) = event.root_coords().unwrap_or((x, y));

            window.begin_move_drag(1, root_x as c_int, root_y as c_int, event.time());
            glib::Propagation::Stop
        });

        view.connect_size_allocate(move |_, _| {
            let _scope = scope_id(id);
            update_input_shape();
        });
    });
}
