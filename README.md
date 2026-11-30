# photino.Native.rs

An **unofficial** Rust implementation of the Photino native ABI — the C interface
`Photino.NET` calls. It is not affiliated with, or endorsed by, the Photino project.

The point is a drop-in replacement: same exports, same struct, same callbacks, so the managed
library and every application built on it keep working unchanged.

## State

Linux and Windows are running: Yet Another File Manager's picker window opens, loads its page,
renders it and talks to the managed side over the same message bridge. macOS compiles and is
wired, but has only been built by CI, never run.

Every release ships one library per platform: `Photino.Native.dll`, `Photino.Native.so` and
`Photino.Native.dylib`. The macOS file is a universal binary (`arm64` and `x86_64`), so an Intel
Mac and an Apple Silicon one load the same file.

The same files are published as the `Photino.Native.Rs` NuGet package, under
`runtimes/<rid>/native/`, for a project that would rather restore them than copy them with
`build-and-copy`.

**It is not the official `Photino.Native` package, and it is not a fork of it.** The package carries
this Rust implementation; it matches the official native library at the ABI only, never in code.
`Photino.NET` loads either one, but they are different projects with different maintainers.

A process can own several windows on every platform: each constructor returns an id the managed side
passes back with every call, and the window procedure, the delegate callbacks and the browser
callbacks re-establish it while they run, so a call, a callback and a scheme answer always reach the
window they belong to. Closing the window that pumps the message loop ends the process; closing any
other window only closes that window.

A profile is the browser data directory: cookies, cache and storage. Windows with the same
`TemporaryFilesPath` share one profile and one WebView2 environment; setting a different path (or
`IsolateBrowserProfile` on the managed side) gives a window its own. Linux and macOS implement the
same split with a per-profile `WebContext` and `WKWebsiteDataStore`. On Windows, WebView2 fixes the
custom scheme list when a profile's environment is created, so a window that adds a scheme no other
window in that profile has needs its own profile.

`AddBrowserArgument` / `SetBrowserArguments` expose WebView2's additional browser arguments without
changing any default. They are Windows-only and must be set before the window is created.

| Area | Linux | Windows | macOS |
|---|---|---|---|
| Window, title, size, position, resizable, topmost, min/max, full screen | done | done | done |
| Several windows per process | done | done | done, built only |
| Native window handle for the managed side | done | done | n/a |
| WebView, navigation, scripts, web messages | done | done | done |
| Window icons, zoom, dpi, monitors, dragging, centring | done | done | done, app icon |
| Native dialogs (open/save/folder/message) | done | done | done |
| Custom schemes, answered by managed code | done | done | done |
| Notifications, and the click an action reports | done | done | done, bundled apps |
| Maximized/minimized/restored callbacks | done | done | done |
| Granting a page's permission requests, and changing that live | done | done | done |
| Releasing the browser of a hidden window, and attaching it again | n/a | done | n/a |
| Resizing from a web-drawn edge (`StartResizing`) | done | done | by hand |
| Clearing the browser's autofill data | n/a | done | n/a |
| Shell links (`CreateShortcut`, `ReadTarget`, `ReadAppUserModelId`) | n/a | done | n/a |
| Tray icon and its menu | done | done | done |
| Global hot keys | X11 and portal | done | monitor |

The Linux backend applies the browser flags the managed side passes — file access, web security,
clipboard, media stream and autoplay, certificate errors and permission requests — to WebKitGTK
settings, so a page does not have to behave differently from the Windows build.

`GrantBrowserPermissions` answers the page's permission requests (camera, microphone, …) itself
instead of leaving them to the browser: Windows sets WebView2's permission state to allow, macOS
answers WKWebView's media capture request with a grant, and Linux allows the request WebKitGTK
raises. `Photino_SetGrantBrowserPermissions` changes the flag on a window that already exists, and
every later request follows it.

The window has to be created on a single-threaded apartment (STA) thread on Windows: WebView2 is a
COM control and refuses to start elsewhere, and the backend reports the failed
`CoInitializeEx`/environment creation in the trace log. A GUI framework already puts its UI thread
in an STA; a console host has to mark its entry point `[STAThread]`, since a .NET console's main
thread is MTA by default.

`Photino_ReleaseBrowser` is for the window an app keeps hidden for a long time. Suspending the page
freezes it but keeps the browser processes, which are most of its memory; releasing closes the
controller, forgets the page and, when no other window is attached, drops the environment that holds
the browser alive. The window, its message loop and its callbacks stay; `Photino_AttachBrowser`
builds the browser again and loads the constructor's start URL or string. Measured on a 520x340
window with a small page: the process tree (6 processes, ~330 MB working set) is gone within about a
second of the release, and the page reports ready again 381-551 ms after the attach, which is what a
cold start of the same page costs. Neither call happens on its own.

Full screen is a real full-screen window on every platform: Windows swaps a borderless
`WS_POPUP` over the monitor instead of only maximizing, and `FullScreen` reads the live state
back, so leaving it works. macOS has no per-window icon, so `SetIconFile` replaces the application
icon shown in the Dock and the application switcher, and the zoom value is remembered rather than
read back from the web view. AppKit has no "begin resize" call, so `StartResizing` on macOS
follows the mouse itself while the button is held — the only part of the macOS backend written
without a Mac to try it on.

`BrowserControlInitParameters` is applied on Linux (to WebKitGTK settings) and on macOS (to
WKPreferences). Keys may be the WebKit property names, with or without the `set_` prefix and with
underscores or dashes. On Windows it was already passed as the browser's extra arguments.

`Win32SetWebView2Path` is honoured: the path is remembered and passed to
`CreateCoreWebView2EnvironmentWithOptions`, which is what a fixed-version WebView2 deployment
needs.

A notification can carry an action: `Photino_ShowNotificationEx` puts it in the toast, listens for
the click and calls the managed side back with it, and on Linux it is the notification daemon's
default action. Windows reports the click through `ToastNotification.Activated`, which needs the
toast object to stay alive — a session keeps the newest 64 and drops the oldest. macOS uses
`UNUserNotificationCenter` for a bundled app, so its delegate receives the click and reports the
action back; an unbundled binary has no bundle identifier to attribute a notification to, so it
falls back to `osascript`, which shows it but cannot report a click.

`Photino_CreateShortcut` and its two readers use the shell's own `IShellLink` objects, which is the
only way to write a link Windows resolves and attributes notifications to. The other platforms have
no `.lnk` and return zero/null.

The tray icon is `Shell_NotifyIcon` on the window's message queue on Windows, and GTK's status icon
on Linux. Both accept a request before the window exists — an app sets its tray up at startup — and
build it as the window is created. Windows hot keys are `RegisterHotKey` on the same queue, also
queued until the window exists. Linux uses a passive grab on a dedicated X connection under X11,
and the desktop portal's GlobalShortcuts under Wayland (the compositor owns the shortcut there, so
it may choose a different trigger). macOS watches for the key with an AppKit event monitor, which
needs Accessibility permission.

The callbacks the managed side can replace after the window exists (`Photino_Set…Callback`) write
to the same slot the constructor fills, so a later registration takes effect on the next event
instead of being ignored.

The backends are laid out one concern per file, so a file stays readable:

```
src/lib.rs                    shared types, settings, the platform modules
src/exports.rs                the C ABI entry points, one file per concern
src/linux/mod.rs              the GTK/WebKitGTK backend: windows, contexts, callbacks
src/linux/create.rs           building the window and the page, and ending them
src/linux/window.rs           caption, geometry, state, icon and the drag loops
src/linux/webview.rs          navigation, scripts, messages and browser settings
src/linux/tray.rs             the notification-area icon and its menu
src/linux/dialogs.rs          the GTK file and message dialogs
src/linux/notifications.rs    desktop notifications over D-Bus
src/linux/resources.rs        the custom-scheme bridge
src/linux/shortcuts.rs        the shell-shortcut calls, which Linux does not have
src/linux/hotkeys.rs          X11 grabs and the desktop portal's GlobalShortcuts
src/windows/mod.rs            the Win32/WebView2 backend: windows, callbacks, wnd_proc
src/windows/browser.rs        the WebView2 environment and the window lifecycle
src/windows/window.rs         caption, geometry, state, icon and the drag loops
src/windows/webview.rs        navigation, scripts, messages and browser settings
src/windows/resources.rs      the custom-scheme bridge
src/windows/dialogs.rs        the shell dialogs and the message box
src/windows/notifications.rs  the toast, its app id and the click it reports
src/windows/shortcuts.rs      shell links: writing one, and reading its target and app id
src/windows/tray.rs           the notification-area icon and its menu
src/windows/hotkeys.rs        global hot keys, queued until the window exists
src/macos/mod.rs              the AppKit/WKWebView backend: windows, callbacks, message handler
src/macos/create.rs           building the window, the page and the window delegate
src/macos/window.rs           caption, geometry, state, icon and the drag loops
src/macos/webview.rs          navigation, scripts, messages and browser settings
src/macos/resources.rs        the custom-scheme bridge
src/macos/callbacks.rs        the callback slots the managed side replaces
src/macos/dialogs.rs          the open/save panels and the message box
src/macos/notifications.rs    UserNotifications, with the osascript fallback
src/macos/shortcuts.rs        the shell-shortcut calls, which macOS does not have
src/macos/tray.rs             the status-bar item and its menu
src/macos/hotkeys.rs          the AppKit event monitor behind global hot keys
```


`Photino_Invoke` blocks until the main loop ran the work, which is what keeps the managed delegate
alive for the duration of the call; a call from the main thread runs it directly.

Three details of the ABI are easy to get wrong, and each cost time once already:

- Managed arguments are UTF-8 on every platform (`StringMarshalling.Utf8`, and `CharSet.Ansi` is
  UTF-8 on .NET too), but strings returned to the managed side and the callback parameters are
  UTF-16 on Windows (`CharSet.Auto`) and UTF-8 elsewhere.
- No lock may be held while calling into the native window, because a move or a resize sends a
  message back into the window procedure on the same thread. The callbacks are copied out of their
  slot before they run for the same reason: a handler may register another one.
- `WebResourceResponse` is this project's own extension to the ABI (stock Photino has no resource
  handler). Every pointer in it — the record, the strings, the body and the optional file path — is
  allocated by the managed side with `Marshal.AllocCoTaskMem`/`StringToCoTaskMemAuto`, so the native
  side frees it with `CoTaskMemFree` on Windows and `free` on Linux and macOS. Changing either
  side's allocator corrupts the heap.
- A request the handler does not answer returns null, which leaves it open: the native side holds
  the browser's deferral (or the task) and finishes it when `Photino_ReplyResource(request_id, …)`
  arrives, from any thread. An answer that names a file is streamed from disk — WebView2 reads it
  through an `IStream`, WebKit through a `GFileInputStream`, and WKWebView in 64 KiB pieces — so a
  large download never passes through the app's heap.

## Build

Linux needs GTK 3 and WebKitGTK 4.1 development files:

```
sudo apt-get install libwebkit2gtk-4.1-dev libgtk-3-dev libjavascriptcoregtk-4.1-dev
cargo build --release
cp target/release/libphotino_native.so Photino.Native.so
```

Windows:

```
cargo build --release
copy target\release\photino_native.dll Photino.Native.dll
```

macOS:

```
cargo build --release
cp target/release/libphotino_native.dylib Photino.Native.dylib
```

The result replaces the `Photino.Native` library that `Photino.NET` loads.

A push to `main` releases instead of just building: the version in `Cargo.toml` is bumped from the
commits since the last tag, `CHANGELOG.md` is regenerated, `Cargo.lock` follows the bumped version,
and the three libraries are attached to the GitHub release. Both halves are the shared
`Release-Workflows` presets (`rust_cdylib_release.yml`, which chains `version_change.yml`,
`rust_cdylib_build.yml` and `create_release.yml`), so a pull request builds the same three
libraries through `rust_cdylib_build.yml` without touching the version.

## Build and copy

`build-and-copy.ps1` and `build-and-copy.sh` take the libraries from a GitHub release and put them
into the projects that vendor them, so a checkout needs no Rust toolchain at all: every tag of this
repository carries `Photino.Native.dll`, `.so` and `.dylib`. Targets live in a JSON file, which
keeps machine-specific paths out of the script:

```json
{
  "libsDirectory": "Libs",
  "targets": [
    { "name": "MyApp", "path": "../MyApp/MyApp" }
  ]
}
```

Copy `build-and-copy.config.example.json` to `build-and-copy.config.json` and edit it; the local
file is ignored by git, the example is committed. The files are fetched into
`.cache/release/<tag>/` first and copied afterwards, so every target ends up on the same release.
A target whose copy already has the same bytes is skipped, so this can run on every build.

```
pwsh ./build-and-copy.ps1                    # the latest release
pwsh ./build-and-copy.ps1 -Tag v0.1.1        # a specific one
pwsh ./build-and-copy.ps1 -SkipDownload      # copy what the cache already holds
pwsh ./build-and-copy.ps1 -WhatIf            # say what would be fetched and copied
pwsh ./build-and-copy.ps1 -Build             # this checkout's host library, unreleased changes
./build-and-copy.sh                          # the same on Linux and macOS
./build-and-copy.sh --tag v0.1.1 --dry-run
```

## Startup

On Windows the browser process is started before the window is created and the window is shown
only after the controller has been asked for, so the three overlap instead of queueing. A second
window with the same profile and schemes reuses the running environment.

Measured on this machine with a warm WebView2 profile (a 500x350 window whose page sends one web
message as soon as it runs; `PHOTINO_TRACE=1` writes the timings to `%TEMP%\photino-rs.log`, the log
is silent otherwise; the clock starts at `Photino_ctor`):

| Mark | Time after the constructor |
|---|---|
| window shown | 41-51 ms |
| controller ready | 277-316 ms |
| first message from the page | 473-510 ms |

The environment is ready in about 6 ms because the browser process is already warm; a cold start
adds WebView2's own startup. After that, almost all of what is left is WebView2 creating the
controller (~280 ms) and the page loading and running (~190 ms); both are outside this library.
The managed side sees the first message 505-545 ms after `Main` starts.

`PhotinoWindow.Prewarm(options)` starts the environment/context before any window exists, on every
platform, so its startup overlaps with the rest of the app's initialization. The options must match
the window that follows (profile, browser arguments and schemes). `WaitForClose` also warms the
environment automatically once the final profile and scheme list are known; `PrewarmEnabled = false`
turns that off. A window with custom schemes should call `Prewarm` after the schemes are registered,
because WebView2 cannot add a scheme to a profile whose environment already exists.

## Licence

Apache-2.0. See `LICENSE` and `NOTICE`; the ABI and parts of the behaviour come from
[Photino.Native](https://github.com/tryphotino/photino.Native), also Apache-2.0.
