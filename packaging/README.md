# Packaging

## Upgrading from OpenPeripheralsManager

Until 2026-12-26 OGM was called OpenPeripheralsManager (`opm`). The Arch package
`opengearmanager-git` replaces `openperipheralsmanager-git`; pacman asks whether to remove the old
one. Packages cannot stop or enable the services of users, so after installing, close the old app
and run:

```sh
# If you used the NVIDIA helper:
sudo systemctl stop opm-nvidia-helper.socket opm-nvidia-helper.service
sudo systemctl disable opm-nvidia-helper.socket opm-nvidia-helper.service
sudo systemctl enable --now ogm-nvidia-helper.socket

systemctl --user stop opm.service opm-web.service
systemctl --user disable opm.service opm-web.service
systemctl --user enable --now ogm.service

# If you used the UI in a browser:
systemctl --user enable --now ogm-web.service
```

`disable` says that the unit does not exist, as its file is gone with the old package, and removes
what `enable` had made all the same. `stop` comes first because the old daemon runs on, and the new
one does not move settings that are in use: it ends and says so.

- **Settings and data** move by themselves when the daemon starts: `~/.config/opm` →
  `~/.config/ogm` (with `opm.toml` → `ogm.toml`), `~/.local/share/opm` → `~/.local/share/ogm`
  (Windows: the `opm` folder in `%APPDATA%` or `%ProgramData%`). If that fails, everything stays
  where it was and the daemon does not start; `journalctl --user -u ogm.service` says why. If both
  folders have something in them, the new one is used and the old one is left alone.
- **The NVIDIA helper** copies the confirmed tuning from `/var/lib/opm-nvidia` to
  `/var/lib/ogm-nvidia`. The old folder can be removed then.
- **What you changed on the units** (`systemctl edit`) is in folders with the old names, such as
  `~/.config/systemd/user/opm.service.d`: make the changes again for the new units.
- **A reverse proxy** in front of `ogm-web` must send its secret as `X-Ogm-Proxy-Secret`. The
  secret and the password stay the same; browsers have to log in once more.
- **Environment variables** begin with `OGM_`. The old names of `OGM_CONFIG_DIR`, `OGM_DATA_DIR`,
  `OGM_RUNTIME_DIR`, `OGM_SOCKET` and `OGM_PLUGIN_PATH` still work, with a warning; about others
  the daemon only warns.
- **Plugins of others** built for OPM still load, with a warning (docs/PLUGINS.md of ogm-sdk, §3).
- **Windows**: remove the old service with the old program first (`opm service uninstall`), then
  `ogm service install`.
- **Pins and shortcuts** of the app (`opm-ui.desktop`) have to be made again.

## Plugin libraries

Drivers and the action providers are plugin libraries that OGM loads at start
([docs/PLUGINS.md](https://github.com/OpenGearManager/ogm-sdk/blob/main/docs/PLUGINS.md) of ogm-sdk). The built-in actions
(keys, text, media, pages, device settings, ...) are in this repository:
`cargo build --release --lib -p ogm-plugin-actions`. Every other plugin has a repository,
`ogm-plugin-<id>`, where `cargo build --release` builds it; a package should have `logitech`,
`mixer` (Linux only), `nvidia`, `steelseries` and `streamdeck`. Install the libraries to the system
plugin folder, which is found relative to the executables:

| System | Executables | Plugin libraries |
|---|---|---|
| Linux (packages) | `/usr/bin/ogm`, `/usr/bin/ogmd` | `/usr/lib/opengearmanager/plugins/libogm_plugin_<id>.so` |
| Windows, portable | `ogm.exe`, `ogmd.exe` in one folder | the same folder (`ogm_plugin_<id>.dll`) or its `plugins` subfolder |

Users add their own in `~/.local/share/ogm/plugins` (Linux) or `%APPDATA%\ogm\data\plugins`
(Windows). The daemon running as root or as the Windows service only loads the system
folder and the executable's folder. Do not ship `libogm_plugin_dummy` (test device).
`ogm plugins` lists what was loaded from where.

## Linux

- `linux/ogm.service`: systemd **user** unit for `ogmd`.
- udev rules: generated from the plugins' manifests (the plugin libraries `ogm` finds, or
  the running daemon's plugins), so they always match:
  ```sh
  ogm udev-rules | sudo tee /etc/udev/rules.d/70-ogm.rules
  sudo udevadm control --reload && sudo udevadm trigger
  ```
  Rules use `TAG+="uaccess"`: only the user of the active local session gets access.
  They include `/dev/uinput`, used by the built-in actions to press keys; load the module at
  boot with `echo uinput | sudo tee /etc/modules-load.d/ogm-uinput.conf`.

### Audio mixer (PipeWire)

The plugin library `libogm_plugin_mixer.so` links `libpipewire-0.3.so.0` and is made for
PipeWire with WirePlumber. Where that library is missing, only this plugin fails to load
(a warning at start). To build: libpipewire's headers (1.0 or later) and libclang (Debian / Ubuntu
`libpipewire-0.3-dev libclang-dev`, Arch `libpipewire clang`). Its file is
`~/.config/ogm/plugins/mixer/mixer.toml`
([docs/MIXER.md](https://github.com/OpenGearManager/ogm-plugin-mixer/blob/main/docs/MIXER.md) of ogm-plugin-mixer).

It runs inside the daemon. To run it as a process of its own, so that a crash in PipeWire's
code cannot end the daemon, install `ogm-mixer` next to the plugin library
(`cargo build --release` in ogm-plugin-mixer builds it; the Arch package has it) and
set `Environment=OGM_MIXER_OWN_PROCESS=1` with `systemctl --user edit ogm` (MIXER.md §4.3).

### NVIDIA tuning (root helper)

Power limit, clock offsets and fan control need root, so a small helper does these writes. It and
its units belong to the plugin and are in its repository
([README](https://github.com/OpenGearManager/ogm-plugin-nvidia#tuning-on-linux)): `ogm-nvidia-helper` goes to
`/usr/lib/opengearmanager`, `packaging/linux/ogm-nvidia-helper.{service,socket}` to
`/usr/lib/systemd/system`. Built there with
`cargo build --release --features helper --bin ogm-nvidia-helper`. A package enables nothing:

```sh
sudo systemctl enable --now ogm-nvidia-helper.socket
systemctl --user restart ogm      # the NVIDIA plugin connects to the helper on start
```

## Windows

The daemon runs as a Windows service (LocalSystem). From an elevated prompt, with
`ogm.exe` and `ogmd.exe` in the same directory:

```powershell
ogm service install     # registers "ogm" (auto start) and starts it
ogm service uninstall
```

The client pipe `\\.\pipe\ogm` allows SYSTEM and Administrators full access and
interactive users read/write; remote clients are rejected. Only an elevated administrator or
the user at the console may change privileged settings (such as Stream Deck pages).

The service tunes NVIDIA GPUs directly (it runs as LocalSystem). Put the plugin libraries
(`ogm_plugin_*.dll`) next to `ogmd.exe` or in a `plugins` folder beside it: the service loads
plugins only from there, never from a folder users can write to.

The service runs in session 0 and cannot press keys or start programs on your desktop. The
desktop app is meant to do that for it while it runs; without the app, run `ogm agent` in your
session (for example from the Startup folder).

`ogm-ui.exe` and `ogm-plugin-page.exe` belong in one folder. The new app was type-checked for
Windows but never linked or run there (docs/GUI.md §10), and has no tray icon or icon of its own.

## The app and the browser version

Built from `ui-native/` (docs/GUI.md §3):

| Program | Where | Built with |
|---|---|---|
| `ogm-ui` | `/usr/bin` | `cargo build --release -p ogm-ui` in `ui-native` |
| `ogm-plugin-page` | `/usr/lib/opengearmanager`; the app looks beside itself, in `../lib/opengearmanager` and in `PATH` | `cargo build --release -p ogm-plugin-page` in `ui-native` |
| `ogm-web` | `/usr/bin` | `cargo build --release -p ogm-web` |
| browser build | `/usr/share/opengearmanager/web`; `ogm-web` looks in `../share/opengearmanager/web`, or where `--files` says | `ui-native/scripts/build-web.sh` |

- `linux/ogm-ui.desktop`: its name, `StartupWMClass` and icon are the app's id, `APP_ID` in
  `ui-native/src/desktop/mod.rs`. Icons are in `linux/icons`.
- `linux/ogm-web.service`: systemd **user** unit, not to be enabled by a package: it opens a port
  (on this machine only) and the user decides on a password first:
  ```sh
  ogm-web set-password
  systemctl --user enable --now ogm-web     # http://127.0.0.1:7890/
  ```

What the app needs at run time, from `readelf -d`, the names it opens itself and the libraries a
running one had loaded:

| | |
|---|---|
| Linked by `ogm-ui` | libxcb, libxkbcommon, libxkbcommon-x11, libgcc_s, glibc |
| Opened by `ogm-ui` | libwayland-client; libvulkan and libEGL, of which one must lead to a driver |
| Not needed | libfontconfig (its configuration files are read without it), GTK, WebKitGTK, libpipewire, Node.js |
| Linked by `ogm-plugin-page` | WebKitGTK 4.1, GTK 3 and what they bring. Without them the app says what is missing |
| `ogmd`, `ogm`, `ogm-web`, the plugins | glibc and libgcc_s; only the mixer links libpipewire |

## Arch Linux

`arch/PKGBUILD` builds all of the above, the daemon and the CLI from this repository's committed
state, and the five plugins from the tags of their repositories (`_plugins`). It also installs the udev rules, the user unit of the daemon and the
NVIDIA helper's units; it enables none:

```sh
cd packaging/arch && makepkg -si
systemctl --user enable --now ogm   # or let the app start it
```

- **The wasm target** comes from the package `rust-wasm`, or from rustup, which the PKGBUILD asks
  to add it.
- **`wasm-bindgen`** must be the exact version in `ui-native/Cargo.lock`. Arch's package had
  another one when this was written (0.2.130, the lock file has 0.2.131), so the PKGBUILD does not
  depend on it: it uses an installed one of the right version, and else builds that version with
  `cargo install` into the build folder.
- **Compiler flags** of `makepkg.conf` are for the native programs only; the browser build is
  made without them, as `-march` and `-C target-cpu` mean nothing there.
