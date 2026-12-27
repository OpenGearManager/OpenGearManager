# OpenGearManager — Plan

Status: draft v0.1 (2026-12-12). Named OpenPeripheralsManager (`opm`) until 2026-12-26 (§9).

## 1. Goals

- One app to configure peripherals and hardware. **Linux is the primary platform**; **Windows is
  supported from the start** wherever the hardware/OS allows. Other systems (macOS, FreeBSD, ...) are
  not targeted yet, but nothing may block them later (see §3.12). Replacing vendor
  suites (G HUB, SteelSeries GG, Elgato Stream Deck app, NVIDIA App) where possible.
- **Generic core** knows nothing about specific devices. All device support comes from **plugins** ("drivers").
- Each plugin **describes its settings declaratively** (schema + UI hints). The UI renders them with
  generic components; no device-specific UI code is required (custom widgets are optional).
- Same settings usable from **config files** (TOML) and a **CLI**.
- **Headless "core" build**: daemon + CLI compile with no UI or webview dependencies.
- Licensing: core MIT. Plugins MIT by default; a plugin may use a stricter license (e.g. GPL) when it
  derives from GPL code. The architecture must keep that clean (see §7).

Non-goals (for now): shipping macOS/BSD builds, RGB sync across vendors (OpenRGB does this), mobile.

## 2. Target hardware (first drivers)

| Driver | Device | Linux | Windows | Transport | Notes |
|---|---|---|---|---|---|
| `logitech-hidpp` | G910 keyboard | yes | yes | HID (hidraw / HID API), HID++ 2.0 | per-key RGB, G-keys (G1–G9), M-keys, game mode |
| `logitech-hidpp` | G502 Proteus Spectrum (pre-HERO, wired) | yes | yes | HID++ 2.0 | DPI stages, report rate, button remap, onboard profiles, 2 RGB zones |
| `steelseries-arctis` | Arctis Nova Pro Wireless + GameDAC/base station | yes | yes | HID | EQ, sidetone, ANC/transparency, ChatMix, OLED, battery, mic |
| `elgato-streamdeck` | Stream Deck + XL | yes | yes | HID | key images, dials, touch strip; needs a runtime (actions router + providers) |
| `nvidia` | RTX 3080 Ti | yes | yes | NVML (both), NVAPI (Windows) | clocks/offsets, power limit, fans, monitoring; privileged |

Platform support is declared per plugin in its manifest (`platforms = ["linux", "windows"]`; empty =
any OS), and the build skips plugins not supported on the target OS. Rule: implement Windows together
with Linux whenever the device/API allows; if Windows is impossible or much harder, ship Linux first and
note the gap in the plugin README.

## 3. Architecture overview

```
                 ┌──────────────┐   ┌──────────────┐
                 │  ogm-ui      │   │  ogm (CLI)   │
                 │ GPUI         │   │              │
                 └──────┬───────┘   └──────┬───────┘
                        │  client API (JSON-RPC over local socket)
                 ┌──────┴──────────────────┴───────┐
                 │           ogm-daemon            │
                 │  device registry · config store │
                 │  profiles · event bus · perms   │
                 └──────┬──────────────────┬───────┘
          plugin protocol (in-process or out-of-process, same API)
          ┌─────────────┴──┐   ┌───────────┴────┐   ┌────────────────┐
          │ logitech-hidpp │   │ elgato-sd      │   │ nvidia (priv.) │ ...
          └────────────────┘   └────────────────┘   └────────────────┘
```

### 3.1 Crates

Those marked (ogm-sdk) are in the repository of that name, drivers in one each (§9.1).

| Crate | License | Purpose |
|---|---|---|
| `ogm-schema` (ogm-sdk) | MIT | Settings/state/action description types, serde + JSON Schema export. No I/O. |
| `ogm-plugin-api` (ogm-sdk) | MIT | `Plugin` / `Device` traits, manifest, events. |
| `ogm-plugin-sdk` (ogm-sdk) | MIT | What plugin authors depend on: the API, `export_plugin!` / `export_extension!` / `export_actions!` (loadable library), `run_stdio` / `run_extension_stdio` (executable), feature `screen` (image/animation decoding and a frame player for drivers). See [PLUGINS.md](https://github.com/OpenGearManager/ogm-sdk/blob/main/docs/PLUGINS.md). |
| `ogm-plugin-host` (ogm-sdk) | MIT | Registers plugins, discovers and opens devices, validates input. |
| `ogm-plugins` | MIT | Finds and starts plugins: libraries in the plugin folders and linked-in ones. |
| `ogm-platform` | MIT | All OS-specific code (IPC, service, paths, hotplug, input, privileges); see §3.12. |
| `ogm-capabilities` (ogm-sdk) | MIT | Standard capability specs and conformance checks (§3.13). |
| `ogm-actions` | MIT | Actions router: joins action providers' ports to device controls (`actions.toml`), gesture timing, pages ([ACTIONS.md](ACTIONS.md)). |
| `ogm-store`, `ogm-store-api` | MIT | Installs plugins from releases and looks for new versions, for the daemon; the methods and types for clients ([STORE.md](STORE.md)). |
| `ogm-core` | MIT | Device registry, config store, actions router, event bus. Library — usable without daemon. |
| `ogm-daemon` | MIT | Long-running service; exposes client API over Unix socket / Windows named pipe. |
| `ogm-agent` | MIT | Per-user helper (Windows: input injection, foreground app, tray) talking to the service. |
| `ogm-cli` (`ogm`) | MIT | CLI client; can also run in "direct mode" (embed core, no daemon). |
| `ogm-ui` (`ui-native/`) | MIT | The app: Rust and GPUI, own Cargo workspace, native and as a browser build. Talks to the daemon like any client and offers to start it. **Not** in the default build. [GUI.md](GUI.md) |
| `ogm-web` | MIT | Serves the browser build and connects it to the daemon, with a login. |
| `ogm-render` (ogm-sdk) | MIT | Draws faces of keys and dial screens, for action providers. |
| `plugins/actions` | MIT | The built-in actions. |
| `ogm-plugin-*` | MIT default | One repository per plugin, with protocol crates without OGM dependencies (e.g. `ogm-hidpp`) where that makes sense. |

Build profiles:
- `cargo build` → core, daemon, CLI, and the built-in actions as a plugin library next to
  them (loaded at start,
  [PLUGINS.md](https://github.com/OpenGearManager/ogm-sdk/blob/main/docs/PLUGINS.md)). No webview.
- `cargo build` in `ui-native/` → the app; `ui-native/scripts/build-web.sh` → its browser build.
- The plugins of this workspace linked in instead: `--features
  ogm-plugins/dummy,ogm-plugins/actions`.

### 3.2 Why a daemon

- Stream Deck needs a running loop (button presses → actions, image updates).
- Battery/temperature polling, hotplug, applying settings on device reconnect / resume from suspend.
- Single owner of HID handles (avoids two processes fighting over a device).
- UI can be closed; CLI works without the UI.

Linux: systemd **user** service (privileged parts in a separate system-level helper, §3.10).

Windows: **Windows service** (`ogm-daemon` runs as LocalSystem via `windows-service` crate).
Services live in session 0, so they cannot inject input into the user's desktop, see the foreground
window, or show a tray icon. Therefore a small **per-user agent** (`ogm-agent`, autostarted at login;
the UI process can host it when running) connects to the service and handles:
- keystroke/macro injection (`SendInput`),
- foreground-app detection for per-app profiles,
- notifications / tray.
The service does device I/O, config, profiles and privileged work (NVIDIA). The named pipe gets an ACL
so only the interactive user (and admins) can connect. Same split can be used on Linux later if the
daemon moves to a system service.

### 3.3 Plugin model

Decision: **one plugin API, two transports**.

1. **In-process (static)** – plugin crate compiled into the daemon behind a cargo feature.
   Fast, simple, used for MIT first-party plugins.
2. **Out-of-process** – plugin is a separate executable speaking the plugin protocol over stdio
   (length-prefixed MessagePack, JSON-RPC 2.0 semantics; the same messages cross the C ABI of
   plugin libraries). Used for:
   - plugins with a different license (GPL) → kept as a separate program (see §7),
   - plugins needing **elevated privileges** (NVIDIA clocks/power limit need root/admin),
   - plugins wrapping unstable native libraries → crash isolation,
   - third-party plugins in any language.

Revisited 2026-12-14: plugins are also loadable **libraries** (`.so` / `.dll` / `.dylib`) found in a
plugins folder. They do not use a Rust ABI: a small versioned C ABI carries the same protocol
messages, so this is a third transport for the same API. Design: [PLUGINS.md](https://github.com/OpenGearManager/ogm-sdk/blob/main/docs/PLUGINS.md).

The `ogm-plugin-sdk` crate gives a plugin author all transports from one trait impl:
`export_plugin!` for the library, `ogm_plugin_sdk::run_stdio(...)` for an executable's `main`
(`export_extension!` / `run_extension_stdio` for integration plugins, `export_actions!` for
action providers).
**Done (2026-12-14):** drivers and the actions engine are libraries by default (since
2026-12-15 an action provider instead of an extension). Revisited again the same day: the host has **one** transport, libraries (plus static
linking). An out-of-process plugin (item 2) comes with a small **proxy library**
(`export_proxy!`) that starts its executable or connects its socket and forwards the messages;
the uses above stay as they are.

### 3.4 Plugin API sketch

```rust
pub trait Plugin: Send + Sync {
    fn manifest(&self) -> PluginManifest;          // id, version, license, platforms, capabilities
    async fn discover(&self, ctx: &Ctx) -> Result<Vec<DeviceInfo>>;   // enumerate + hotplug events via ctx
    async fn open(&self, id: &DeviceId, ctx: &Ctx) -> Result<Box<dyn Device>>;
}

pub trait Device: Send + Sync {
    fn describe(&self) -> DeviceDescriptor;        // settings schema, state schema, actions, events
    async fn get(&self, keys: &[SettingPath]) -> Result<Values>;
    async fn apply(&self, changes: Values) -> Result<ApplyReport>;   // validated against schema by core first
    async fn invoke(&self, action: &str, args: Value) -> Result<Value>; // e.g. "calibrate", "factory_reset"
    async fn read_state(&self) -> Result<Values>;  // battery, temps, connection...
}
```

`Ctx` gives the plugin: event emitter (state changes, key presses), logger, a per-device data dir,
and HID/USB helpers that abstract hidraw vs. Windows HID.

### 3.5 Declarative settings (the "schema")

Implemented in `crates/ogm-schema` (M0); the sketch below is the original design, the code is authoritative.

`DeviceDescriptor` contains a tree of **groups → settings**. Each setting:

```rust
pub struct Setting {
    pub key: String,                 // "dpi.stages"
    pub label: Text,                 // i18n-able
    pub description: Option<Text>,
    pub kind: Kind,                  // see below
    pub default: Option<Value>,
    pub persist: Persist,            // Host (core stores + re-applies) | Device (onboard memory) | None
    pub apply: ApplyMode,            // Live | OnSave | NeedsReconnect
    pub visible_if: Option<Cond>,    // simple expression on other settings
    pub requires_privilege: bool,
}

pub enum Kind {
    Bool,
    Int    { min: i64, max: i64, step: i64, unit: Option<Unit> },   // slider/spinbox
    Float  { min: f64, max: f64, step: f64, unit: Option<Unit> },
    Enum   { options: Vec<EnumOption> },                            // select/radio
    String { max_len: Option<usize>, pattern: Option<String> },
    Color  { alpha: bool },
    Curve  { x: Axis, y: Axis, max_points: usize },                  // fan curve, EQ
    List   { item: Box<Kind>, min: usize, max: usize },              // DPI stages
    Struct { fields: Vec<Setting> },
    KeyBinding,                                                      // key/macro/action reference
    Image  { width: u32, height: u32 },                              // stream deck key
    Layout { layout: DeviceLayout, item: Box<Kind> },                // per-key RGB, deck grid
}
```

- Exported to JSON Schema (via `schemars` or a hand-written exporter) for config file validation and
  editor auto-complete; extra UI hints go in `x-ogm-*` keywords.
- `Layout` covers per-key things (keyboard RGB, Stream Deck grid). A plugin supplies a
  `DeviceLayout` (key rects + ids) and the UI renders a generic clickable board.
- **No plugin-provided UI code** (one exception: isolated web components, §8). Plugins only send descriptors; the UI owns all rendering. If a device
  needs something the generic widgets can't express, add a new generic `Kind` / layout hint to
  `ogm-schema` (reusable by every plugin) instead of a plugin-specific widget.
- Optional presentation hints (no code): `icon`, `group` ordering, `importance` (basic/advanced),
  `widget` preference (e.g. `Int` as `slider` vs `spinbox`), device image/layout asset (SVG, sanitized).

State (read-only telemetry) and Actions (buttons with optional argument schemas) reuse the same `Kind`.

### 3.5a Device management (added 2026-12-13)

OGM does not take over every device it finds. Each discovered device is in one of three states,
stored under `[devices]` in `ogm.toml` (`managed = [...]`, `paused = [...]`, ids as `ogm devices`
prints them):

| State | Opened | Settings applied | Inputs/actions | How |
|---|---|---|---|---|
| unmanaged (default) | no | no | no | listed under "Not managed" |
| managed | yes | yes, on connect and change | yes | `ogm manage`, "Manage this device" |
| paused | no (released for other software) | kept in the file, applied on resume | no | `ogm pause` / `ogm resume` |

`ogm unmanage` closes the device and keeps its settings file, so managing it again restores
them. The API call is `device.manage {device, management}` (privileged on the Windows service);
other calls on an unmanaged or paused device return `NOT_MANAGED` (-32010). Changes are sent to
clients as `management_changed` events; hand edits of `[devices]` are picked up by the config
watcher. First start after upgrading: devices that already have a config file become managed
and `[devices]` is written once.

### 3.6 Config files

- Format: TOML. Location: `$XDG_CONFIG_HOME/ogm/` (Linux), `%APPDATA%\ogm\` (Windows).
- Layout:
  ```
  ogm/
    ogm.toml                 # daemon settings, enabled plugins
    devices/<device-key>.toml
    profiles/<name>.toml     # named setting sets across devices
  ```
- Device key = `plugin:model:serial` (fallback: USB path) so multiple identical devices work.
- Precedence: plugin default < device file < active profile < runtime change.
- Daemon watches files and hot-reloads; UI/CLI changes are written back (preserving comments with `toml_edit`).
- Validated against the plugin schema; invalid keys reported, not silently dropped.

Example:
```toml
# devices/logitech-hidpp:g502:1A2B3C.toml
[dpi]
stages = [800, 1600, 3200]
default_stage = 1
[report_rate]
hz = 1000
[lighting.logo]
mode = "static"
color = "#ff6600"
```

### 3.7 CLI

```
ogm devices                         # list devices, plugin, status
ogm show <device>                   # current values + state
ogm schema <device> [--json]        # describe settings
ogm get <device> <key>
ogm set <device> <key>=<value> ...  # validated, applied, persisted (unless --no-save)
ogm action <device> <action> [json]
ogm profile list|apply|save <name>
ogm plugins                         # what is loaded, and from where
ogm plugin list|available|install|update|remove|rollback|sources|checks   # STORE.md
ogm daemon run|status|restart       # run in foreground
ogm --direct ...                    # no daemon, embed core (one-shot apply, e.g. from scripts)
```

Device selectors: full key, model name, or index; fuzzy match with confirmation.

### 3.8 Client API (daemon ↔ UI/CLI)

- JSON-RPC 2.0 over Unix domain socket (`$XDG_RUNTIME_DIR/ogm.sock`) / named pipe (`\\.\pipe\ogm`).
- Subscriptions for events (hotplug, state change, setting changed by another client).
- The app uses the same Rust types and client; its browser build talks JSON-RPC over a WebSocket
  to `ogm-web`, which passes it on.
- Same types as plugin protocol (`ogm-schema`).

### 3.9 UI

Written in Rust with GPUI since 2026-12-25 ([GUI.md](GUI.md)); before that Tauri 2 + SolidJS (removed; it is in the history).

- Device list (sidebar) → device page auto-built from descriptor groups.
- Generic components: toggle, slider/number, select, color picker, curve editor, list editor,
  key-binding picker, image picker/editor, layout board, state tiles, action buttons.
- Profiles page, plugin page (enable/disable, license, version, platform), logs.
- Tray icon: quick profile switch, battery levels.
- Stream Deck: page/key editor composed of generic `Layout` + `Image` + `KeyBinding` widgets.

### 3.10 Privileges & system integration

- Linux: ship udev rules (`70-ogm.rules`, `TAG+="uaccess"`) for HID devices so no root needed.
  NVIDIA write operations need root → `ogm-nvidia` runs as a small privileged helper
  (systemd system service or polkit-authorized), talking the plugin protocol over a socket.
- Windows: daemon is a service, so NVIDIA power limit/clock changes need no extra helper.
  Conflict detection: warn if G HUB / GG / Elgato app / NVIDIA App is running
  (they hold devices or overwrite settings).
- Resume from suspend & hotplug: core re-applies `persist = Host` settings.
- Access control (M1 state): Linux socket file `0600` in a `0700` dir (owner only). Windows service pipe:
  SYSTEM/Administrators full, interactive users read/write, remote clients rejected. That means any
  interactive user can change device settings on a shared Windows machine. Acceptable for settings, but
  **before M4** (actions such as "run command") and **M6** (GPU overclocking) the API needs per-method
  authorization: check the caller (Unix `SO_PEERCRED`, Windows pipe client impersonation) and restrict
  privileged methods to admins or the console user.
  **Done in M4:** each connection gets a `Caller`. On the Windows service pipe only an elevated
  administrator, LocalSystem or a process in the active console session is privileged; owner-only
  endpoints always are. Unprivileged callers may read and change ordinary settings, but not settings
  or actions marked `requires_privilege` (e.g. Stream Deck pages, which can run commands) and may not
  register as desktop agent.
  **Done in M6:** GPU tuning on Linux goes through `ogm-nvidia-helper`, a root process started by
  systemd socket activation that serves the NVIDIA plugin over the plugin protocol on
  `/run/ogm/nvidia-helper.sock` (group `wheel`, mode 0660 by default). The NVIDIA plugin library
  in the user daemon forwards to the helper when the socket exists (a proxy library that decides
  by itself); the helper keeps its own data directory and ignores paths and config from the
  daemon. On Windows the service tunes directly; tuning settings are `requires_privilege`.

### 3.11 Actions (needed by Stream Deck, G-keys, M-keys)

Reference: [ACTIONS.md](ACTIONS.md) (implemented 2026-12-15). In short:
- Drivers describe **controls** with parts (`press`, `turn`, `touch`, `screen`, `light`;
  capability `ogm.controls@1`), report `control` events and draw / light on request. They do
  no gesture timing and no action logic.
- **Action providers** (plugins of kind `actions`) offer action types with **ports** (inputs,
  screens, lights; repeatable **slot groups**). Built-in: `plugins/actions` (keys, text,
  media, command, URL, open program, multi action, toggle, now playing, time and date, timer, counter, device value,
  system monitor, lock/sleep/log out, go to page, device setting, device action, label/image, key group).
- The **router** (`ogm-actions`, in the core) holds instances and **links** (port ⇄ part, on
  any device, optionally per page) in `<config>/actions.toml`, derives press / release / hold /
  double, tells providers what each instance is attached to, and routes draws and lights.
- Keystroke injection: `uinput` on Linux (works on Wayland), `SendInput` on Windows (done by the
  per-user `ogm agent` or the desktop app, since the service cannot reach the desktop).
- Later: plugins exporting actions of their own (e.g. nvidia "apply OC profile") and state for
  key faces (GPU temperature on a key), multi-step macros, per-application pages.

### 3.12 Portability (Linux first, Windows from the start, others possible)

- **Core crates are OS-agnostic**: `ogm-schema`, `ogm-plugin-api`, `ogm-plugin-host`, `ogm-core` contain
  no `cfg(target_os)` code. `Platform` in the plugin API covers `linux`, `windows`, `macos`, `freebsd`
  and `Other(<std::env::consts::OS>)`.
- **All OS-specific code lives behind one crate, `ogm-platform`**, with a trait per concern and one
  backend module per OS:
  | Concern | Linux | Windows | macOS / BSD (later) |
  |---|---|---|---|
  | Client IPC | Unix socket | named pipe | Unix socket |
  | Service management | systemd (user + system) | Windows service + `ogm-agent` | launchd / rc.d |
  | Paths (config, data, runtime) | XDG | Known Folders | via `directories` crate |
  | Hotplug | udev (netlink) | `CM_Register_Notification` | IOKit / devd |
  | Input injection | uinput | `SendInput` | CGEvent / uinput (FreeBSD evdev) |
  | Foreground app | per compositor / X11 | Win32 | NSWorkspace |
  | Privilege elevation | polkit / system service | service (admin) | launchd daemon / doas |
  | Device permissions | udev rules | n/a | n/a / devfs rules |
  | Audio routing (mixer plugin, [MIXER.md](https://github.com/OpenGearManager/ogm-plugin-mixer/blob/main/docs/MIXER.md); ChatMix) | PipeWire | virtual audio driver (later) | CoreAudio (later) |
  Unknown OSes get a fallback backend returning `PluginError::Unsupported`, so the core still compiles
  and runs (CLI, config, virtual devices) everywhere.
- **Prefer cross-platform libraries** in plugins: `hidapi` (Linux/Windows/macOS/BSD), `nusb`/`rusb`,
  NVML (Linux/Windows). Platform-specific APIs only behind `cfg` in the plugin, with the manifest
  listing what is actually implemented.
- **CI**: Linux + Windows run full tests; macOS and FreeBSD get a compile-only `cargo check` from the
  Linux runner, to catch accidental Linux/Windows-only code early. Real macOS test runs come later.

### 3.13 Device classes, capabilities and integration plugins

Drivers expose devices through the generic descriptor (§3.5). On top of that sit **standard
abstractions**, so that features written once work across brands:

- **Capability**: a versioned contract (`ogm.pointer.dpi@1`, `ogm.lighting.zone@1`, `ogm.controls@1`,
  ...) that fixes setting/state/action/event **names, kinds and meaning**. A device may implement a
  capability several times, mounted at different groups (e.g. one `ogm.lighting.zone` per LED zone).
  Drivers can still add vendor-specific settings next to them.
- **Device class**: `mouse`, `keyboard`, `headset`, `macro_pad`, `gpu`, `eye_tracker`, `other`. A hint for
  the UI (icon, page layout) plus the capabilities typically expected.
- **Declaration**: the descriptor lists `class` and `capabilities: [{id, version, at, params}]`.
  `ogm-capabilities` holds the specs and checks conformance; the host refuses a device whose
  declaration does not match its descriptor, so consumers can rely on it.
- **Typed access**: `ogm-capabilities` also offers typed wire types on top of the client `Api`
  (`controls::ControlEvent`, `DrawArgs`, `LightArgs`), usable in-process or over the socket.
- **Integration plugins**: plugins that *consume* capabilities instead of talking to hardware: e.g.
  lighting sync across brands (`ogm.lighting.*`), low-battery notifications (`ogm.battery`).
  Same process model as drivers (in-process or out-of-process), but they get a client `Api`
  handle. Extensions add settings to devices; **action providers** (§3.11) offer action types
  that the router links to any device's `ogm.controls` (G910 G-keys, Stream Deck keys and
  dials, later mouse buttons and foot pedals), so an action is defined once and
  can be moved between devices. Mice must "divert" buttons to software for that (HID++
  `0x1b04`, later). Devices that can run macros on-board (G502 onboard profiles) may get an
  optional `ogm.input.onboard_macros` capability later.
- **UI**: knows capabilities, so it can show richer widgets (DPI stage editor, deck page editor) and
  falls back to generic rendering for everything else. Still no plugin-provided UI code.

Initial capabilities:

| Id | Content (relative to mount group `G`) | First users |
|---|---|---|
| `ogm.pointer.dpi@1` | setting `G.dpi` (int, unit dpi); optional `G.dpi_stages` (list of int) | G502, dummy |
| `ogm.pointer.report_rate@1` | setting `G.report_rate` (enum; values are Hz) | G502 |
| `ogm.lighting.zone@1` | settings `G.mode` (enum ⊇ off, static), `G.color` (color); optional `G.period` (int, ms), `G.brightness` (int, %) | G502, G910, headset |
| `ogm.lighting.per_key@1` | setting `G.colors` (layout of color), param `layout` | G910 |
| `ogm.controls@1` | descriptor `controls` (parts `press`, `turn`, `touch`, `screen`, `light`); event `control {control, part, gesture, phase?, count?, x?, y?}`; actions `control.draw {control, image?}`, `control.light {control, color?, level?}`, optional `control.show {control, image?, top?, hold_ms?}` ([ACTIONS.md](ACTIONS.md) §2.1) | Stream Deck keys/dials/strip, G910 G/M keys (+ key lights), dummy |
| `ogm.battery@1` | state `battery_level` (int, %), optional `charging` (bool) | headset, wireless mice |
| `ogm.audio.headset@1` | settings sidetone, mic volume/mute, EQ, ANC | Arctis Nova Pro |
| `ogm.gpu.monitor@1` | state temperature, utilisation, clocks, power, fan | NVIDIA |
| `ogm.gpu.tuning@1` | optional settings `G.power_limit` (int, W), `G.core_offset`, `G.memory_offset`, `G.max_core_clock` (int, MHz) | NVIDIA |
| `ogm.fan_control@1` | setting `G.mode` (enum ⊇ auto, fixed, curve); optional `G.speed` (int, %), `G.curve` (curve °C → %) | NVIDIA |
| `ogm.eye_tracker@1` | state `present` (bool); optional `gaze_x`, `gaze_y` (float, display fraction) | none yet |

Ids are namespaced (`ogm.` = core-defined; third parties use their own prefix). Versions: additive
changes keep the version, breaking changes bump it; a device may declare several versions.
`ogm.input.keys`, `ogm.key_display`, `ogm.dials` and `ogm.touch_strip` (until 2026-12-15) were
replaced by `ogm.controls@1` and removed; declaring them is an error.

## 4. Driver notes

### 4.1 Logitech (G910, G502) — `logitech`

Implemented in M2; protocol notes and open points: `docs/protocols/logitech-hidpp.md` of ogm-plugin-logitech.

- HID++ 2.0 feature-based protocol: query feature index (root 0x0000), then use features
  e.g. `0x8070/0x8071` color LED effects, `0x8080/0x8081` per-key lighting, `0x2201` adjustable DPI,
  `0x8060` report rate, `0x8100` onboard profiles, `0x8110` mouse button spy, `0x1b04` reprogrammable keys,
  `0x8010` G-keys, `0x8020` M-keys, `0x8030` MR key, `0x4522` disable keys (game mode).
- G502 Proteus Spectrum (USB `046d:c332`, wired only → device index 0xFF, no battery/receiver):
  HID++ 2.0, PMW3366 sensor (200–12000 DPI), up to 5 DPI stages, report rate, 11 programmable buttons,
  5 onboard profiles, RGB logo + DPI-indicator zones. libratbag supports it via its `hidpp20` driver
  (`data/devices/logitech-g502-proteus-spectrum.device`). Verify with `lsusb` — the older
  Proteus Core (`046d:c07d`) is HID++ 1.0 and would need a separate code path.
- Design the `hidpp` crate so receiver (Unifying/Lightspeed) support can be added later.
- G-keys need host-side handling (keys are reported as HID++ notifications) → controls
  (`ogm.controls`) linked to actions by the router.
- Reference: libratbag (MIT) for protocol logic; Solaar, g810-led, OpenRGB (GPL) for facts only.
- Separate reusable crate `ogm-hidpp`, in the plugin's repository.

### 4.2 SteelSeries Arctis Nova Pro Wireless — `steelseries-arctis`
- Base station (GameDAC Gen 2) exposes HID interfaces; feature set: EQ presets/custom EQ, sidetone,
  ANC/transparency level, mic volume/LED, auto-off, battery (both hot-swap batteries), ChatMix dial,
  OLED screen.
- ChatMix in this generation is implemented host-side (Sonar): the dial value is reported over HID and the
  host must create two virtual sinks and adjust volumes → Linux via PipeWire (`pipewire-rs` or `pw-cli`),
  Windows via virtual audio devices (hard — needs a virtual audio driver; mark Windows ChatMix as later/maybe).
- EQ on Linux could be done host-side via PipeWire filter-chain; hardware EQ via HID where supported.
- References: HeadsetControl (GPL-3), Arctis Sound Manager (GPL-3), nova-chatmix-linux.
  Since the main references are GPL, either do clean-room protocol notes (USB captures) or make this plugin GPL-3.

### 4.3 Stream Deck + XL — `elgato-streamdeck`
- HID protocol documented by Elgato (HID API docs) for the device family; the + XL (USB PID reportedly
  `0x00c6`) needs confirmation of report layout: key count/size, dial count, touch strip size, image format.
- Plan: generalize the "Plus" implementation by device table (keys, image size/format/rotation, dials, LCD strip).
- Rendering: keys get images generated host-side (`image`, `tiny-skia`, text via `cosmic-text`/`ab_glyph`).
- References: Elgato HID docs, `elgato-streamdeck` Rust crate (MPL-2.0 → usable as a dependency),
  python-elgato-streamdeck (MIT), streamdeck-go (lists Plus XL).

### 4.4 NVIDIA GeForce (RTX 3080 Ti) — `nvidia`
- Linux + Windows via **NVML** (`nvml-wrapper` crate): monitoring (temp, clocks, util, power, VRAM),
  power limit, locked clocks, clock offsets (`nvmlDeviceSetClockOffsets` / VF offset on newer drivers),
  fan speed control (`nvmlDeviceSetFanSpeed_v2`, driver ≥ 520) → fan curve implemented by daemon loop.
  Works on Wayland (no X11/NV-CONTROL).
- Windows extra via **NVAPI** (open-sourced headers, MIT): driver profile settings (DRS), digital vibrance,
  display settings.
- Linux display settings (vibrance etc.) only via NV-CONTROL on X11 → low priority.
- Settings are not persistent across reboot/driver reload → daemon re-applies.
- Safety: clamp to device-reported ranges, "revert in N seconds unless confirmed" for OC changes.
- Implemented in M6; details and quirks in `docs/protocols/nvidia-nvml.md` of ogm-plugin-nvidia.
- References: LACT (MIT), nvidia_oc, nvuv, nvfancontrol, GreenWithEnvy (GPL-3), NVIDIA NVML docs.

## 5. Roadmap

| Milestone | Content |
|---|---|
| **M0 Skeleton** ✅ (2026-12-12) | Workspace, `ogm-schema`, `ogm-plugin-api`, in-process host, `dummy` plugin with every `Kind`, CI (Linux + Windows), license headers, `cargo deny` for license policy. |
| **M1 Core usable** ✅ (2026-12-12) | Daemon (`ogmd`) + client API over Unix socket / named pipe, Windows service mode + `ogm service install`, CLI (`ogm`, incl. `--direct`), TOML config with comment-preserving writes and hot-reload, generated udev rules, systemd user unit, out-of-process plugin transport. Deferred: `ogm-agent` (→ M4, first needed for input injection), OS hotplug monitor (→ M2, first real USB devices), crashed external plugin restart, profiles. |
| **M2 First real drivers** ✅ code (2026-12-12), ⏳ hardware verification | Capability framework (§3.13). `ogm-hid` (pure-Rust hidapi backends), `ogm-hidpp` (HID++ 2.0 + simulator), `logitech` plugin (descriptor built from device features: DPI, report rate, LED zones, G910 per-key RGB, G/M/MR keys → `ogm.input.keys`, since 2026-12-15 `ogm.controls`), `nvidia` monitoring (NVML). Periodic rescan (hotplug). Open: real-device tests; G502 onboard-profile behaviour (docs/protocols/logitech-hidpp.md of ogm-plugin-logitech). |
| **M3 UI** ✅ (2026-12-12) | Tauri 2 + SolidJS 2 app in `ui/` (own workspace), SolidUI components on Tailwind 4, collapsible sidebar, light/dark from the system. Generic device pages from descriptors: tabs per group, a widget per `Kind` (switch, slider+number, segmented/select, color, curve editor, list, struct, key binding, image, per-key layout board), visibility conditions, every change goes through an Apply/Revert bar (user decision 2026-12-12: no live apply), per-path server errors, state tiles, actions, input event log, plugins and status pages, tray icon. Connects to the daemon, falls back to an embedded core. Browser mock with real fixtures. Later: capability-specific widgets, profiles UI, i18n, TS types generated from Rust. |
| **M4 Actions + Stream Deck** ✅ code (2026-12-12), ⏳ hardware | Per-caller authorization (§3.10). Core extensions: integration plugins add groups to the devices they work with (stored in that device's config file). `plugins/actions`: Stream Deck pages (key label/colour/image/action, dial labels and actions, strip tap = dial press, swipe = page) and key bindings (G910 G/M keys); draws keys and strip. Actions: keys, text, media, command, URL, page, device setting (cycling), device action. `ogm-desktop`: uinput (Linux) / SendInput (Windows). Windows service hands desktop actions to `ogm agent` or the desktop app in the console session. `plugins/streamdeck`: Stream Deck + / + XL (images, brightness, sleep, key/dial/strip input). Later: mouse button diversion (HID++ 0x1b04), hold/long-press actions, multi-step macros with delays, per-application pages. |
| **M5 Headset** ✅ code (2026-12-12), ⏳ hardware | `plugins/steelseries`: Arctis Nova Pro Wireless (12e0 / 12e5): noise control, transparency level, sidetone, mic volume, EQ presets and custom bands, display brightness, auto-off, headset/spare battery, ChatMix via PipeWire/PulseAudio virtual outputs on Linux. Windows ChatMix needs a virtual audio driver (not planned). Unknown: volume, OLED timeout, mic LED. |
| **M6 NVIDIA write** ✅ code (2026-12-13), ⏳ hardware | `plugins/nvidia`: power limit, graphics/memory clock offsets (P0), graphics clock limit, fan control (driver / fixed / curve driven by OGM, emergency 100 % from 90 °C). Probation: tuning changes are reverted after 20 s unless confirmed (`ApplyReport.confirm`; UI dialog, CLI prompt); a crash during probation restores the last confirmed tuning on the next start. Plugins can report their own setting changes (`SettingsChanged.by_device`), which the core writes to the config file. Plugins get data directories. Linux root helper `ogm-nvidia-helper` (socket activation), which the NVIDIA library forwards to (until 2026-12-14 the host connected plugin sockets, `plugins.connect`). Notes: docs/protocols/nvidia-nvml.md of ogm-plugin-nvidia. Later: NVAPI (vibrance, DRS profiles), memory clock lock, per-P-state offsets. |
| **Device management** ✅ (2026-12-13) | Devices are unmanaged until chosen; managed devices can be paused (released, settings kept). CLI `ogm manage/pause/resume/unmanage`, app sections "Devices" / "Not managed", migration for existing configs (§3.5a). |
| **Plugin libraries** ✅ phases 1–2 (2026-12-14) | [PLUGINS.md](https://github.com/OpenGearManager/ogm-sdk/blob/main/docs/PLUGINS.md): drivers are loadable libraries (`.so` / `.dll` / `.dylib`) behind a C ABI that carries the plugin protocol. `ogm-plugin-sdk` (`export_plugin!`, `run_stdio`, own tokio runtime, `tracing` → `log`), `plugin.init` (version negotiation, data dir, `[plugins.config.<id>]`), folder scan (next to the executable, system, user, `plugins.dirs`, `OGM_PLUGIN_PATH`; only the program's folders when elevated), disabled check before start, plugin data in `<data>/plugin-data`, `ogm plugins` / Plugins page show each plugin's source. Static linking stays as cargo features. ✅ phase 2: extensions over the protocol (`extension.*`; `host.api.*` with the owner's rights, `host.desktop.perform` through the program's desktop or the Windows agent), `export_extension!`, the actions engine as a library. |
| **Actions, ports and controls** ✅ code (2026-12-15), ⏳ hardware | [ACTIONS.md](ACTIONS.md): drivers describe controls and parts (`ogm.controls@1`, replacing four capabilities); animated screens played by the driver (SDK feature `screen`); action providers (plugin kind `actions`, `export_actions!`) with ports and slot groups; the router `ogm-actions` in the core with links across devices, per-device pages, press/release/hold/double timing, one owner per screen/light, `actions.toml`, client API `actions.*`, CLI `ogm actions`. `plugins/actions` rewritten as a provider. UI: Actions section (board, library, instance panel, link picker, slots, pages). Old `pages` / `bindings` device settings are ignored with a warning (no migration). |
| **Audio mixer** ✅ code (2026-12-25), ⏳ hardware | [MIXER.md](https://github.com/OpenGearManager/ogm-plugin-mixer/blob/main/docs/MIXER.md): `plugins/mixer`, Linux only: channels the user creates, routed to any number of PipeWire devices, with volume, EQ and headphone surround; programs mapped by rules. What is not verified yet is listed in MIXER.md §11. |
| **App in GPUI** ✅ (2026-12-25; in use on the owner's desktop, the old `ui/` removed) | [GUI.md](GUI.md): `ui-native/` replaces the Tauri app as `ogm-ui`: every page, a tray, one app per user, no embedded core. The same pages in a browser through `ogm-web`, with a login. Settings pages of plugins in `ogm-plugin-page`. The Arch package has all three. `ui/` is removed once the new app is confirmed (GUI.md §9.1); GUI.md §10 lists what nobody has checked. |
| **Repositories** ✅ (2026-12-26) | §9.1 |
| **Installing plugins** ✅ code (2026-12-27) | [STORE.md](STORE.md): browse, install, update, roll back and remove plugins in the app, the browser and with `ogm plugin`, from `ogm-plugin-index` or any repository. Updates of plugins and of OGM are shown, never installed by themselves. The package has no plugins but the built-in actions; after an upgrade the app offers those that are set up. Not done: signatures, installing for a daemon that runs as root or as the Windows service, automatic updates. |
| Later | Planned: support for eye trackers (Tobii) and for plugins made with the Stream Deck SDK. Per-application profiles (active window detection: X11/Wayland compositor-specific, Win32), plugin UI extensions, packaging (Flatpak/AUR/deb, MSI), i18n. |

## 6. Tech choices

- Rust stable, edition 2024, `tokio` runtime.
- HID: `hidapi` crate (uses hidraw on Linux, Windows HID); `rusb`/`nusb` where raw USB is needed.
- Serialization: `serde`, `toml_edit`, `serde_json`; protocol framing `tokio-util` codecs.
- IPC: `interprocess` crate (Unix sockets + named pipes).
- Logging: `tracing`.
- UI: GPUI 0.3 with gpui-kit; for the browser wasm and `axum` (`ogm-web`). Until 2026-12-25 Tauri 2 and SolidJS 2.
- Testing: device mocks (record/replay of HID traffic), schema snapshot tests.

## 7. Licensing policy

- Core crates, SDK and default plugins: **MIT**. Each crate declares `license` in `Cargo.toml`.
- A plugin may be GPL (or other) if it ports GPL code. Such plugins:
  - live in a repository with its own `LICENSE`,
  - are built as **separate out-of-process executables** (not linked into the MIT daemon),
    loaded through an MIT proxy library that contains none of their code and only forwards
    protocol messages (docs/PLUGINS.md of ogm-sdk, §7),
  - are excluded from the default feature set of the MIT binaries.
  (Process separation is the usual approach for this; not legal advice — review before distributing binaries.)
- GPL projects may be read for **protocol facts** (report IDs, command bytes) when writing MIT code;
  no code copying, record what was learned in `docs/protocols/*.md` with source attribution.
- Proprietary SDKs (NVAPI if needed beyond MIT headers) are loaded at runtime from the user's
  install, never redistributed.
- `cargo deny` enforces allowed dependency licenses per crate group.
- Every reference used is listed in [`REFERENCES.md`](REFERENCES.md).

## 8. Open questions

Resolved:
- G502 → Proteus Spectrum (pre-HERO) assumed; confirm PID `c332`.
- Windows daemon → Windows service + per-user agent (§3.2).
- Plugin UI extensions → generic UI only (§3.5), with one exception decided 2026-12-14: an
  isolated web component (separate webview, no IPC), not recommended, for settings
  pages that plugins bring (GUI.md §7.1).
- Audio routing → owned by a plugin, not by the daemon or a PipeWire config snippet (2026-12-24):
  `plugins/mixer` creates its sinks and routes itself while it is on ([MIXER.md](https://github.com/OpenGearManager/ogm-plugin-mixer/blob/main/docs/MIXER.md) §1).

Open:
1. Confirm Stream Deck + XL USB PID and report layout (capture with `usbmon`/Wireshark).
2. Per-app profile switching on Wayland (no generic API; per-compositor: KWin script, GNOME extension, Hyprland IPC, Sway IPC).

## 9. The new name (2026-12-26)

OpenPeripheralsManager (OPM, `opm`) became OpenGearManager (OGM, `ogm`): mixers and graphics cards
are gear, but hardly peripherals. The GitHub organization `OpenGearManager` holds the main
repository (`OpenGearManager`, with the built-in actions), the SDK (`ogm-sdk`) and a repository
per plugin (`ogm-plugin-logitech`, `ogm-plugin-mixer`, ...). Everything was renamed: crates,
programs, units, folders, the C ABI's names, variables, capability ids, D-Bus and PipeWire names.
Ids of plugins, devices, settings and actions and the formats of files did not change, and neither
did the versions of the ABI and the protocols, as their messages are the same.

What is kept for those who come from OPM, and where:

| What | Where | Until |
|---|---|---|
| Settings and data are moved when the daemon, the CLI with a core of its own (`--direct`) or `ogm-web` (settings only) starts. Never over existing ones, never while the old daemon runs. If it fails, nothing has changed and the program ends: starting with defaults would make the new folder, and the settings would stay behind for good | `ogm-platform`, `migrate.rs` | nobody upgrades from OPM any more |
| Paths of the old folders inside the settings (`plugins.dirs`, HRIR files, commands) and the ChatMix outputs `opm_game`, `opm_chat` are rewritten in the same step | same | same |
| `OPM_CONFIG_DIR`, `OPM_DATA_DIR`, `OPM_RUNTIME_DIR`, `OPM_SOCKET`, `OPM_PLUGIN_PATH` work with a warning: ignored, they would lead to another installation's files. The daemon warns about any other `OPM_*` | `ogm-platform`, `env.rs` | the first tagged release |
| Plugin libraries built with the old ogm-plugin-sdk load, with a warning | [PLUGINS.md §3](https://github.com/OpenGearManager/ogm-sdk/blob/main/docs/PLUGINS.md#3-c-abi-v1) | ABI V2 |
| A default sound device `opm.*` that a crash left behind is not taken for the user's choice; old ChatMix outputs are unloaded | mixer `FORMER_PREFIX`, SteelSeries `FORMER` | as the first |
| The NVIDIA helper copies the confirmed tuning from `/var/lib/opm-nvidia` | `ogm-nvidia-helper` | as the first |

What users do by hand is in
[packaging/README.md](../packaging/README.md#upgrading-from-openperipheralsmanager).

### 9.1 Repositories

One repository until 2026-12-26; its history stays with the old one. Now, in the GitHub organization
[OpenGearManager](https://github.com/OpenGearManager):

| Repository | What |
|---|---|
| `OpenGearManager` | This one: core, daemon, CLI, app, bridge, the built-in actions, packaging |
| `ogm-sdk` | What a plugin needs to compile and to be tested, and the interface between plugins and OGM (docs/PLUGINS.md there) |
| `ogm-plugin-template` | What every plugin repository looks like, and the CI and release workflows they all call |
| `ogm-plugin-index` | The list of plugins that OGM offers |
| `ogm-plugin-logitech`, `-streamdeck`, `-steelseries`, `-nvidia`, `-mixer` | A plugin each, with its protocol notes, releases and what only it needs (the NVIDIA helper with its units, `ogm-mixer`) |

- **Dependencies** go one way: ogm-sdk ← plugins ← this repository, by git tag. This repository takes
  the crate `ogm-mixer-model` from `ogm-plugin-mixer`: the mixer's document, its client API types and
  its arithmetic, for the app and `ogm mixer`. Daemon, app and that crate use the same tag of ogm-sdk.
  A plugin library may have been built with another one (README of ogm-sdk).
- **Tests of a plugin with a real core** are in its repository, in a workspace of their own (`e2e/`)
  that depends on this repository: that way no lock file depends on itself in a circle.
- **Working on several at once**: a `.cargo/config.toml` in the folder that holds the clones, with
  `[patch."https://github.com/OpenGearManager/ogm-sdk"]` and paths (not to be committed anywhere).
- **Installing plugins**: OGM installs them from the releases of their repositories, from the list in
  `ogm-plugin-index` or an address the user gives ([STORE.md](STORE.md)). The package has none but the
  built-in actions.
