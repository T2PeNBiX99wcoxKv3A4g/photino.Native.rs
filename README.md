# photino.Native.rs

A Rust implementation of the native half of Photino: it owns the window, the WebView and the
message loop, and exposes them to `Photino.NET` over a versioned C ABI.

It is an unofficial project, not affiliated with the Photino organization. It is not a fork of
`Photino.Native` and does not claim compatibility with it: the managed and native halves here are
developed together, and the native side refuses a window record it was not compiled against.

## Platforms

| OS | Engine | Target |
|---|---|---|
| Windows | WebView2 | `x86_64-pc-windows-msvc`, `aarch64-pc-windows-msvc` |
| Linux | WebKitGTK 4.1 | `x86_64-unknown-linux-gnu`, `aarch64-unknown-linux-gnu` |
| macOS | WKWebView | universal `x86_64` + `aarch64` |

Every release attaches `Photino.Native.dll`, `Photino.Native.so` and `Photino.Native.dylib`. The
same files are published as the `Photino.Native.Rs` NuGet package under `runtimes/<rid>/native/`.

macOS is built by CI on every change; it has not been run on a Mac yet.

## What it covers

- Windows, several per process, with the usual state, size, position, icon, zoom and monitor calls.
- WebView navigation, scripts, web messages, custom schemes, and resource requests answered with a
  status, headers, a body or a file streamed from disk.
- Page navigation and content events, and a permission request the application can answer.
- An application lifetime on top of the loop: startup, a cancellable shutdown, an exit code, and a
  dispatcher that runs work on the loop thread.
- Notifications with an action, tray icon, global hot keys and Windows shell shortcuts.
- A browser that can be released while its window stays hidden, and attached again.

## Build

Linux needs GTK 3, WebKitGTK 4.1 and JavaScriptCore development files:

```sh
sudo apt-get install libwebkit2gtk-4.1-dev libgtk-3-dev libjavascriptcoregtk-4.1-dev
cargo build --release
cp target/release/libphotino_native.so Photino.Native.so
```

Windows and macOS need no system package beyond the toolchain:

```powershell
cargo build --release
copy target\release\photino_native.dll Photino.Native.dll
```

```sh
cargo build --release
cp target/release/libphotino_native.dylib Photino.Native.dylib
```

`build-and-copy.ps1` / `build-and-copy.sh` take the libraries from a release and put them into the
projects listed in `build-and-copy.config.json`, so a checkout needs no Rust toolchain.

A push to `main` releases: the version is bumped from the commits since the last tag, `CHANGELOG.md`
is regenerated, and the three libraries are attached to the GitHub release.

## Notes

- Windows needs the WebView2 runtime. The managed side can check for it, install it from
  Microsoft's bootstrapper, or show the download page.
- The window must be created on a single-threaded apartment thread on Windows. `Photino.NET` moves
  the window and the loop to one when the caller is not already there.
- A page-drawn title bar works on Wayland through the Linux chromeless regions: the web view leaves
  the resize border out of its input region and the window starts the move from the real pointer
  event.
- A custom scheme must be known when the window's browser environment is created. Windows fixes the
  list per profile, so a window that adds a scheme needs its own profile.
- The ABI carries its size and version in the first two fields of each record, so a mismatch is
  reported instead of read through the wrong layout.

## Layout

```
src/abi.rs         the records, callbacks and values both sides share
src/dispatch.rs    the application lifetime and the loop-thread dispatcher
src/exports/       the C ABI entry points, one file per concern
src/windows/       Win32 and WebView2
src/linux/         GTK and WebKitGTK
src/macos/         AppKit and WKWebView
```

## License

Apache-2.0.
