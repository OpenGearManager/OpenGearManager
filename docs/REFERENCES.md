# References

Every external project, spec or document consulted for OpenGearManager is listed here.

Usage column:
- **dep**: used as a library dependency
- **code**: code ported or adapted (license must be compatible with the target crate)
- **facts**: read only for protocol facts / behavior; no code copied
- **idea**: design inspiration only

License status: ✅ verified from the repo's LICENSE file (commit noted) · ⚠ unverified (check before relying on it).

Those for a kind of hardware are in the repository of its plugin, in docs/REFERENCES.md.

## General / architecture

| Project | URL | License | Usage | Notes |
|---|---|---|---|---|
| OpenRGB | https://gitlab.com/CalcProgrammer1/OpenRGB | GPL-2.0 ⚠ | facts, idea | Device protocol knowledge for many RGB devices |
| libratbag / ratbagd | https://github.com/libratbag/libratbag | MIT ✅ (`f77322f`) | facts | Mouse config daemon; DBus API design, HID++ implementation |
| Piper | https://github.com/libratbag/piper | GPL-2.0 ⚠ | idea | UI for libratbag |
| GPUI | https://github.com/zed-industries/gpui | Apache-2.0 ✅ | dep | UI framework of the app and its browser build |
| gpui-kit, gpui-component | https://github.com/longbridge/gpui-kit | Apache-2.0 ✅ | dep | Controls, theme and tests for GPUI; its Lucide icons (ISC) |
| tao, wry | https://github.com/tauri-apps/wry | Apache-2.0 / MIT ✅ | dep | Window and web view of `ogm-plugin-page` |
| IBM Plex Sans, JetBrains Mono | https://github.com/IBM/plex, https://github.com/JetBrains/JetBrainsMono | OFL-1.1 ✅ | copied | Fonts in the app (`ui-native/web/fonts`) |

## Rust dependencies of note

All dependencies are license-checked in CI by `cargo deny` (see `deny.toml`).

| Crate | License | Used for |
|---|---|---|
| interprocess | MIT OR Apache-2.0 | local socket / named pipe |
| notify | CC0-1.0 | config hot reload |
| toml / toml_edit | MIT OR Apache-2.0 | config files |
| windows-service | MIT OR Apache-2.0 | Windows service |
| windows-sys | MIT OR Apache-2.0 | Win32 calls (pipe caller checks, input injection) |
| libloading | ISC | loading plugin libraries |
| image, base64 | MIT OR Apache-2.0 | pictures of actions in `data:` URIs |
| evdev | Apache-2.0 OR MIT | uinput virtual keyboard (Linux) |

## Desktop actions

| Project | URL | License | Usage | Notes |
|---|---|---|---|---|
| Linux input event codes | https://github.com/torvalds/linux/blob/master/include/uapi/linux/input-event-codes.h | GPL-2.0 WITH Linux-syscall-note | facts | Key codes for uinput |
| Microsoft Virtual-Key Codes | https://learn.microsoft.com/windows/win32/inputdev/virtual-key-codes | n/a (docs) | facts | Key codes for SendInput |
