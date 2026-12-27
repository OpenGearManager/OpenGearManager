# OpenGearManager

Configure peripherals and hardware on Linux and Windows from one place: a generic core,
drivers as plugins, a CLI, config files, and an optional app that also runs in a browser.
OGM for short; the command is `ogm`.

Until 2026-12-26 it was named OpenPeripheralsManager (`opm`). Settings from then are moved at the
first start; [packaging/README.md](packaging/README.md#upgrading-from-openperipheralsmanager) says
what to do by hand.

Status: early development. Core, daemon, CLI, app and the plugins below are written, and
actions are linked to the controls of any device ([docs/ACTIONS.md](docs/ACTIONS.md)); drivers still await tests on real hardware. See [docs/PLAN.md](docs/PLAN.md).

## Supported hardware

| Device | Plugin | What |
|---|---|---|
| Logitech G502 Proteus Spectrum, G910 Orion Spectrum | [`logitech`](https://github.com/OpenGearManager/ogm-plugin-logitech) | DPI, report rate, lighting, per-key RGB, G/M keys as controls (G-key lights for actions) |
| Elgato Stream Deck + XL / Stream Deck + | [`streamdeck`](https://github.com/OpenGearManager/ogm-plugin-streamdeck) | Keys, dials and strip segments as controls with animated screens; brightness |
| SteelSeries Arctis Nova Pro Wireless | [`steelseries`](https://github.com/OpenGearManager/ogm-plugin-steelseries) | Noise control, sidetone, mic, EQ, battery, ChatMix dial (for the audio mixer, or as two outputs; Linux), base-station screen as a control (not yet tried on hardware) |
| NVIDIA GeForce (NVML) | [`nvidia`](https://github.com/OpenGearManager/ogm-plugin-nvidia) | Monitoring; power limit, clock offsets, clock limit, fan curve with revert-unless-confirmed |

OGM comes without them: install those you need in the app under Plugins, or with
`ogm plugin install logitech`. You can also add plugins of others by the address of their
repository. A plugin is a program that can do what you can, so read
[docs/STORE.md](docs/STORE.md#2-trust) first. Each has a repository of its own, with its protocol
notes and releases.

**Audio mixer** ([ogm-plugin-mixer](https://github.com/OpenGearManager/ogm-plugin-mixer), Linux with PipeWire; tested with
test devices only so far):
channels you create, each with its own volume, equalizer and output devices, and programs
mapped to them. A ChatMix dial can balance two groups of channels, and dials, keys and
screens can show and change volume, mute, output device and balance. It is off until you
manage its device (`ogm mixer on`). It can run in a process of its own, apart from the daemon.

**Actions** ([docs/ACTIONS.md](docs/ACTIONS.md)): any key, dial, touch area, screen or light
of any device links to actions (keys, text, media, commands, URLs, pages, device settings,
labels and images, key groups, and what plugins add). One action can use
controls of several devices (next/previous on a dial, its value on a deck key); press,
release, hold and double press; pages per device; animated key images. Edited in the app's Actions section or with `ogm actions`.

## Layout

| Path | What |
|---|---|
| `crates/ogm-platform` | All OS-specific code: paths, socket/pipe IPC, Windows service, udev rules |
| `crates/ogm-actions` | Actions router: links providers' ports to device controls, gestures, pages |
| `crates/ogm-core` | Opens devices, applies/persists config files (and `actions.toml`), hot reload, runs the router, implements `Api` |
| `crates/ogm-desktop` | Desktop actions: key presses, text, media keys (uinput / SendInput), commands, URLs |
| `crates/ogm-plugins` | Finds and starts plugins: loads plugin libraries (an executable plugin comes with a proxy library) |
| `crates/ogm-store` | Lists, downloads, checks, installs and removes plugins; looks for new versions ([docs/STORE.md](docs/STORE.md)) |
| `crates/ogm-store-api` | The same as clients see it: methods and types |
| `crates/ogm-daemon` | `ogmd` daemon |
| `crates/ogm-cli` | `ogm` command-line tool |
| `crates/ogm-web` | `ogm-web`: serves the browser build, with a login, and connects it to the daemon |
| `plugins/actions` | Built-in actions (an action provider): keys, text, media, command, URL, open/focus program, multi action, toggle, now playing, time and date, timer, counter, device value, system monitor, lock/sleep/log out, page, device setting/action, label/image, key group |
| `plugins/dummy-stdio` | The dummy plugin in a process of its own: a proxy library and the executable `ogm-dummy-stdio` (example, and used by tests) |
| `ui-native/` | `ogm-ui`, the app (Rust, GPUI): native and as a browser build, see [docs/GUI.md](docs/GUI.md) |
| `ui-native/plugin-page` | `ogm-plugin-page`: shows settings pages of plugins in a window of their own |
| `tools/ui-fixture` | Makes the recorded devices of the app's mock |
| `packaging/` | systemd units, Arch PKGBUILD, install notes ([packaging/README.md](packaging/README.md)) |

Other repositories ([docs/PLAN.md §9.1](docs/PLAN.md#91-repositories)):

| Repository | What |
|---|---|
| [ogm-sdk](https://github.com/OpenGearManager/ogm-sdk) | What plugins compile with: descriptions of devices, the plugin API and protocol, HID, drawing, a test host, and the `dummy` plugin |
| [ogm-plugin-template](https://github.com/OpenGearManager/ogm-plugin-template) | To start a plugin from |
| [ogm-plugin-index](https://github.com/OpenGearManager/ogm-plugin-index) | The list of plugins that OGM offers |
| `ogm-plugin-…` | The plugins above |

## Build & try

Drivers and action providers are plugin libraries (`libogm_plugin_*.so`,
`ogm_plugin_*.dll`) that OGM loads at start from next to its executable, its plugin folders
and your own (`~/.local/share/ogm/plugins`); see
[docs/PLUGINS.md](https://github.com/OpenGearManager/ogm-sdk/blob/main/docs/PLUGINS.md) of ogm-sdk. Those of this repository and the dummy driver
can be linked in instead, so this works from the checkout:

```sh
cargo build --features ogm-plugins/dummy,ogm-plugins/actions
cargo test --workspace

# Two virtual devices, no daemon needed:
mkdir -p ~/.config/ogm && printf '[plugins]\ndummy_devices = 2\n' >> ~/.config/ogm/ogm.toml
target/debug/ogm --direct devices        # found, but not managed yet
target/debug/ogm --direct manage 1
target/debug/ogm --direct show 1
target/debug/ogm --direct set 1 pointer.dpi=800 lighting.color=#00ff00
target/debug/ogm --direct schema 1

# Actions: a label on key k1, "copy" on k4 with its light as status.
target/debug/ogm --direct actions types
target/debug/ogm --direct actions add actions/display --on 1 k1
target/debug/ogm --direct actions add actions/keys --on 1 k4
target/debug/ogm --direct actions set keys_1 keys=ctrl+c
target/debug/ogm --direct actions list


# Or with the daemon (Linux: user service; Windows: `ogm service install` as admin):
target/debug/ogmd &
target/debug/ogm devices
target/debug/ogm watch          # live events
target/debug/ogm plugins        # loaded plugins and the file each came from

# Drivers: from their releases, or one you built.
target/debug/ogm plugin available
target/debug/ogm plugin install logitech --restart
target/debug/ogm plugin install --file ../ogm-plugin-logitech/target/release/libogm_plugin_logitech.so
target/debug/ogm mixer status   # audio mixer (its plugin); `ogm mixer on` turns it on
```

OGM only controls devices you choose to manage (`ogm manage`, or "Manage this device" in
the app); everything else it finds is listed but left alone. `ogm pause` releases a managed
device for a while (for the vendor's software, say) and keeps its settings; `ogm resume`
takes it back; `ogm unmanage` stops managing it (its settings file stays). The choice is
stored under `[devices]` in `ogm.toml`.

Config lives in `~/.config/ogm/` (Linux) or `%ProgramData%\ogm\config` (Windows service);
`ogm paths` prints the locations. Device files, `actions.toml` and
`plugins/mixer/mixer.toml` are plain TOML and are hot-reloaded. Plugin settings go in `ogm.toml`:

```toml
[plugins]
disabled = ["nvidia"]           # never started
dirs = ["/opt/ogm-plugins"]     # more folders with plugin libraries

[plugins.config.dummy]          # handed to the plugin when it starts
devices = 2
```

### The app

`ui-native/` is a workspace of its own. The app needs the daemon (`ogmd`) and offers to start
its service; with `--mock` it shows made-up devices instead. On Linux, building it takes the
headers of xcb and xkbcommon (`libxkbcommon-x11-dev`; Arch: `libxkbcommon-x11`), and running it
a driver for Vulkan or OpenGL.

```sh
cd ui-native
cargo run                       # ogm-ui; talks to the running daemon
cargo run -- --mock             # made-up devices; '#page=mixer' opens on that page
cargo run -- --hidden           # only the tray icon at first

# Settings pages of plugins; needs the headers of webkit2gtk-4.1.
cargo build -p ogm-plugin-page
```

**In a browser.** `ogm-web` serves the same app and passes on what it asks the daemon. Who logs
in can do everything the app can, and actions run commands: the password is worth a shell. It
listens on this machine only and has no TLS; for other devices use an SSH tunnel or a reverse
proxy ([docs/GUI.md §5](docs/GUI.md#5-the-bridge-ogm-web), threat model in §6).

```sh
rustup target add wasm32-unknown-unknown
cargo install wasm-bindgen-cli --locked --version 0.2.131    # the version in ui-native/Cargo.lock
ui-native/scripts/build-web.sh                               # into ui-native/dist

cargo run -p ogm-web -- set-password                         # once; without one nobody gets in
cargo run -p ogm-web -- --files ui-native/dist               # http://127.0.0.1:7890/
# http://127.0.0.1:7890/?mock shows made-up devices, without a password or a daemon
```

The Arch package ([packaging/README.md](packaging/README.md)) has all of it; `ogm-web` is a
user service there that is not enabled.

### Several repositories at once

The repositories depend on each other by git tag. To change two together, clone them into one folder
and patch the dependencies there, in a `.cargo/config.toml` that belongs to no repository:

```toml
[patch."https://github.com/OpenGearManager/ogm-sdk"]
ogm-protocol = { path = "ogm-sdk/crates/ogm-protocol" }   # and so on, every crate that is used
```

## License

Core: MIT (see [LICENSE](LICENSE)). Plugins are MIT unless their repository says otherwise;
see [docs/PLAN.md §7](docs/PLAN.md#7-licensing-policy). References used are listed in
[docs/REFERENCES.md](docs/REFERENCES.md).
