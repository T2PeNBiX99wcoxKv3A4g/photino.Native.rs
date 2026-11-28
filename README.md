# photino.Native.rs

An **unofficial** Rust implementation of the Photino native ABI — the C interface
`Photino.NET` calls. It is not affiliated with, or endorsed by, the Photino project.

The point is a drop-in replacement: same exports, same struct, same callbacks, so the managed
library and every application built on it keep working unchanged.

## State

Linux is the first backend and runs: this app's picker window opens, loads its page and talks to
the managed side over the same message bridge.

| Area | State |
|---|---|
| Window, title, size, position, resizable, topmost, min/max | done |
| WebView, navigation, scripts, web messages, custom schemes | done |
| Window icons, zoom, dpi, monitors, dragging | done |
| Maximized/minimized/restored callbacks | not wired |
| Native dialogs (open/save/folder/message) | stubs |
| Notifications | stub |
| Windows and macOS backends | not started |

`Photino_Invoke` blocks until the main loop ran the work, which is what keeps the managed delegate
alive for the duration of the call; a call from the main thread runs it directly.

## Build

Linux needs GTK 3 and WebKitGTK 4.1 development files:

```
sudo apt-get install libwebkit2gtk-4.1-dev libgtk-3-dev libjavascriptcoregtk-4.1-dev
cargo build --release
cp target/release/libphotino_native.so Photino.Native.so
```

The result replaces the `Photino.Native` library that `Photino.NET` loads.

## Licence

Apache-2.0. See `LICENSE` and `NOTICE`; the ABI and parts of the behaviour come from
[Photino.Native](https://github.com/tryphotino/photino.Native), also Apache-2.0.
