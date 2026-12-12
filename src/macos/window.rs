// The window itself: caption, geometry, state, icon, the resize edges and the monitor queries.

use super::*;

pub fn set_title(title: &str) {
    with_mut(|window| window.title = title.to_string());

    if let Some(window) = window() {
        window.setTitle(&NSString::from_str(title));
    }
}

pub fn get_title() -> String {
    with(|window| window.title.clone()).unwrap_or_default()
}

pub fn set_size(width: c_int, height: c_int) {
    if let Some(window) = window() {
        window.setContentSize(NSSize::new(width as f64, height as f64));
    }
}

pub fn set_min_size(width: c_int, height: c_int) {
    with_mut(|window| window.minimum = (width, height));

    if let Some(window) = window() {
        window.setContentMinSize(NSSize::new(width as f64, height as f64));
    }
}

pub fn set_max_size(width: c_int, height: c_int) {
    with_mut(|window| window.maximum = (width, height));

    if let Some(window) = window() {
        window.setContentMaxSize(NSSize::new(width as f64, height as f64));
    }
}

pub fn set_position(x: c_int, y: c_int) {
    let Some(window) = window() else {
        return;
    };

    let Some(mtm) = MainThreadMarker::new() else {
        return;
    };
    let frame = window.frame();
    let top = screen_height(mtm) - frame.size.height;

    window.setFrameTopLeftPoint(NSPoint::new(x as f64, top - y as f64));
}

pub fn get_size() -> (c_int, c_int) {
    let Some(window) = window() else {
        return (0, 0);
    };

    let size = window.contentRectForFrameRect(window.frame()).size;
    (size.width as c_int, size.height as c_int)
}

pub fn get_position() -> (c_int, c_int) {
    let Some(window) = window() else {
        return (0, 0);
    };

    window_position(&window)
}

pub fn set_resizable(resizable: bool) {
    let Some(window) = window() else {
        return;
    };

    let mut mask = window.styleMask();

    if resizable {
        mask |= NSWindowStyleMask::Resizable;
    } else {
        mask &= !NSWindowStyleMask::Resizable;
    }

    window.setStyleMask(mask);
}

pub fn get_resizable() -> bool {
    window()
        .map(|window| window.styleMask().contains(NSWindowStyleMask::Resizable))
        .unwrap_or(false)
}

pub fn set_topmost(topmost: bool) {
    if let Some(window) = window() {
        window.setLevel(if topmost {
            NSFloatingWindowLevel
        } else {
            NSNormalWindowLevel
        });
    }
}

pub fn get_topmost() -> bool {
    window()
        .map(|window| window.level() == NSFloatingWindowLevel)
        .unwrap_or(false)
}

pub fn set_minimized(minimized: bool) {
    let Some(window) = window() else {
        return;
    };

    if minimized {
        window.miniaturize(None);
    } else {
        window.deminiaturize(None);
    }
}

pub fn get_minimized() -> bool {
    window()
        .map(|window| window.isMiniaturized())
        .unwrap_or(false)
}

pub fn set_maximized(maximized: bool) {
    let Some(window) = window() else {
        return;
    };

    if window.isZoomed() != maximized {
        window.zoom(None);
    }
}

pub fn get_maximized() -> bool {
    window().map(|window| window.isZoomed()).unwrap_or(false)
}

/// Every window this backend creates carries the miniaturize button.
pub fn can_minimize() -> bool {
    window().is_some()
}

/// Zooming is what the green button does, and it needs the resizable style.
pub fn can_maximize() -> bool {
    window()
        .map(|window| window.styleMask().contains(NSWindowStyleMask::Resizable))
        .unwrap_or(false)
}

pub fn set_full_screen(full: bool) {
    let Some(window) = window() else {
        return;
    };

    let is_full = window.styleMask().contains(NSWindowStyleMask::FullScreen);

    if is_full != full {
        window.toggleFullScreen(None);
    }
}

pub fn get_full_screen() -> bool {
    window()
        .map(|window| window.styleMask().contains(NSWindowStyleMask::FullScreen))
        .unwrap_or(false)
}

pub fn restore() {
    let Some(window) = window() else {
        return;
    };

    if window.isMiniaturized() {
        window.deminiaturize(None);
    }

    if window.isZoomed() {
        window.zoom(None);
    }

    if window.styleMask().contains(NSWindowStyleMask::FullScreen) {
        window.toggleFullScreen(None);
    }
}

pub fn close() {
    if let Some(window) = window() {
        window.close();
    }
}

pub fn focus() {
    let Some(window) = window() else {
        return;
    };

    let Some(mtm) = MainThreadMarker::new() else {
        return;
    };
    let app = NSApplication::sharedApplication(mtm);

    #[allow(deprecated)]
    app.activateIgnoringOtherApps(true);

    window.makeKeyAndOrderFront(None);
}

pub fn handle() -> *mut c_void {
    // NSView handles are not part of the ABI; the managed side only asks on Windows and Linux.
    std::ptr::null_mut()
}

pub fn screen_dpi() -> u32 {
    window()
        .map(|window| (window.backingScaleFactor() * 96.0) as u32)
        .unwrap_or(96)
}

pub fn set_icon_file(path: &str) {
    // A window has no icon of its own on macOS, but the managed side's icon can still replace the
    // image the Dock and the application switcher show.
    let Some(mtm) = MainThreadMarker::new() else {
        return;
    };

    let image = NSImage::initWithContentsOfFile(NSImage::alloc(), &NSString::from_str(path));
    let Some(image) = image else {
        return;
    };

    // SAFETY: the image was just loaded and the application is live on the main thread.
    unsafe { NSApplication::sharedApplication(mtm).setApplicationIconImage(Some(&image)) };
}

pub fn set_transparent(transparent: bool) {
    if let Some(window) = window() {
        let color = if transparent {
            objc2_app_kit::NSColor::clearColor()
        } else {
            objc2_app_kit::NSColor::windowBackgroundColor()
        };

        window.setOpaque(!transparent);
        window.setBackgroundColor(Some(&color));
    }

    if let Some(webview) = webview() {
        // SAFETY: `drawsBackground` is what WKWebView has instead of a public property.
        let key = NSString::from_str("drawsBackground");
        let value: Retained<NSObject> =
            unsafe { msg_send![objc2::class!(NSNumber), numberWithBool: !transparent] };
        let _: () = unsafe { msg_send![&*webview, setValue: &*value, forKey: &*key] };
    }
}

pub fn start_dragging() {
    let Some(window) = window() else {
        return;
    };

    let Some(mtm) = MainThreadMarker::new() else {
        return;
    };

    if let Some(event) = NSApplication::sharedApplication(mtm).currentEvent() {
        window.performWindowDragWithEvent(&event);
    }
}

pub fn start_resizing(hit_test: c_int) {
    let Some(window) = window() else {
        return;
    };

    let Some(edge) = resize_edge(hit_test) else {
        return;
    };

    // AppKit has no "begin resize" call: a borderless window is resized by following the mouse
    // until the button comes up. The frame is the outer one, which is what the edges move.
    if NSEvent::pressedMouseButtons() & 1 == 0 {
        return;
    }

    let frame = window.frame();
    let start = NSEvent::mouseLocation();
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(60);

    while NSEvent::pressedMouseButtons() & 1 != 0 && std::time::Instant::now() < deadline {
        let now = NSEvent::mouseLocation();
        let (dx, dy) = (now.x - start.x, now.y - start.y);

        // Cocoa counts y upwards from the bottom, so "top" grows the height while "bottom" moves the
        // origin up with it.
        let mut rect = frame;
        let mut width = frame.size.width;
        let mut height = frame.size.height;

        if edge.left {
            rect.origin.x += dx;
            width -= dx;
        } else if edge.right {
            width += dx;
        }

        if edge.top {
            height += dy;
        } else if edge.bottom {
            rect.origin.y += dy;
            height -= dy;
        }

        let minimum = with(|window| window.minimum).unwrap_or((0, 0));
        rect.size = NSSize::new(
            width.max(minimum.0.max(1) as f64),
            height.max(minimum.1.max(1) as f64),
        );

        window.setFrame_display(rect, true);

        std::thread::sleep(std::time::Duration::from_millis(8));
    }
}

/// The edges each `PhotinoWindowHitTestCode` moves, in the order the managed enum declares it.
struct Edges {
    left: bool,
    right: bool,
    top: bool,
    bottom: bool,
}

fn resize_edge(hit_test: c_int) -> Option<Edges> {
    Some(match hit_test {
        0 => Edges {
            left: true,
            right: false,
            top: false,
            bottom: false,
        },
        1 => Edges {
            left: false,
            right: true,
            top: false,
            bottom: false,
        },
        2 => Edges {
            left: false,
            right: false,
            top: true,
            bottom: false,
        },
        3 => Edges {
            left: false,
            right: false,
            top: false,
            bottom: true,
        },
        4 => Edges {
            left: true,
            right: false,
            top: true,
            bottom: false,
        },
        5 => Edges {
            left: false,
            right: true,
            top: true,
            bottom: false,
        },
        6 => Edges {
            left: true,
            right: false,
            top: false,
            bottom: true,
        },
        7 => Edges {
            left: false,
            right: true,
            top: false,
            bottom: true,
        },
        _ => return None,
    })
}

pub fn center() {
    if let Some(window) = window() {
        window.center();
    }
}

pub fn monitors(callback: MonitorsCallback) {
    let Some(mtm) = MainThreadMarker::new() else {
        return;
    };
    let screen_height = screen_height(mtm);

    let screens = NSScreen::screens(mtm);

    for screen in screens.iter() {
        let frame = screen.frame();
        let visible = screen.visibleFrame();

        let monitor = Monitor {
            monitor: [
                frame.origin.x as c_int,
                (screen_height - frame.origin.y - frame.size.height) as c_int,
                frame.size.width as c_int,
                frame.size.height as c_int,
            ],
            work: [
                visible.origin.x as c_int,
                (screen_height - visible.origin.y - visible.size.height) as c_int,
                visible.size.width as c_int,
                visible.size.height as c_int,
            ],
            scale: screen.backingScaleFactor(),
        };

        if callback(&monitor) == 0 {
            break;
        }
    }
}

/// Shows a window that was created without being shown.
pub fn show() {
    if let Some(window) = window() {
        window.makeKeyAndOrderFront(None);

        // SAFETY: the application is on the main thread with us.
        if let Some(mtm) = MainThreadMarker::new() {
            #[allow(deprecated)]
            NSApplication::sharedApplication(mtm).activateIgnoringOtherApps(true);
        }

        with_mut(|window| window.shown = true);
        super::report_state();
    }
}

pub fn hide() {
    if let Some(window) = window() {
        window.orderOut(None);
    }
}

pub fn get_visible() -> bool {
    window().map(|window| window.isVisible()).unwrap_or(false)
}

pub fn activate() {
    if let Some(window) = window() {
        window.makeKeyAndOrderFront(None);
    }
}

pub fn get_window_state() -> u8 {
    with(super::current_state).unwrap_or(STATE_NORMAL)
}

pub fn set_window_state(state: u8) {
    match state {
        STATE_MAXIMIZED => maximize(),
        STATE_MINIMIZED => minimize(),
        STATE_NORMAL => restore(),
        _ => {}
    }
}

/// Opens a URL in the user's default browser.
pub fn open_external(url: &str) -> bool {
    std::process::Command::new("open")
        .arg(url)
        .spawn()
        .is_ok()
}

pub fn maximize() {
    if let Some(window) = window() {
        if !window.isZoomed() {
            window.zoom(None);
        }
    }
}

pub fn minimize() {
    if let Some(window) = window() {
        window.miniaturize(None);
    }
}
