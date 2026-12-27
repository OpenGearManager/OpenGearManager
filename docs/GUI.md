# The app: native and in a browser

`ogm-ui` (`ui-native/`) is the desktop app, written in Rust with GPUI. The same pages, compiled to
WebAssembly, run in a browser: the bridge `ogm-web` serves them and connects them to the daemon.
It replaced the Tauri and SolidJS app, which was removed once the new one had been used on the
owner's desktop (§9.1).

To add or change a page, read §12. What nobody has checked is in §10.

Marks used here: **[ran]** built, run and looked at; **[tested]** covered by an automated test
that passed; **[read]** only read in source or documentation, not tried.

## 1. Overview

| Program | What | Runs |
|---|---|---|
| `ogm-ui` | The app: window, tray icon, one per user | On the desktop |
| `ogm-plugin-page` | One settings page of a plugin in a window of its own (§7.1) | Started by the app |
| `ogm-web` | Serves the browser build and passes its calls on, after a login (§5, §6) | Where the daemon runs |

All of them are clients: only the daemon, `ogmd`, works with devices. The app has no core of its
own. With no daemon running it says so and offers to start its service.

The pages are the device list, one page per device made from what its plugin describes, Actions
(docs/ACTIONS.md), Mixer (docs/MIXER.md of ogm-plugin-mixer), Plugins and Status.

**Where it was run [ran]:** natively on Wayland, in private headless KWin sessions with Vulkan on
an NVIDIA card, at scale 1 and 1.5; in Firefox 162 and in Chromium's engine (Electron 39), both
with WebGL2. WebGPU works in the latter only with `--enable-unsafe-webgpu
--enable-features=Vulkan`; without them that browser offers none on this Linux machine. With those
flags on Wayland, WebGL2 stays black, a setup nobody should have. In Firefox, clicks at the scales
1.25, 1.5 and 2 hit what is drawn; the browsers' scale was emulated through their remote control.

## 2. Versions

| Crate / tool | Version | Why |
|---|---|---|
| `gpui-kit` (with `gpui-component`, `gpui-base`, `gpui-kit-assets`) | `=1.1.0`, crates.io | Exact, because it pins GPUI exactly; upgrade both together |
| `gpui`, `gpui_platform`, `gpui_platform_web` | 0.3.0, crates.io | What gpui-kit 1.1.0 asks for |
| Rust | stable (1.100.1 used) | No nightly, no git dependencies |
| `wasm-bindgen` / `wasm-bindgen-cli` | 0.2.131 | Tool and library must be the same version; `scripts/build-web.sh` checks |
| `axum` / `tower-http` | 0.8 / 0.7 | The bridge |

Features: `default-features = false, ["gpui-pre", "component", "assets", "x11"]`. The default
`web-threads` is left out: it needs nightly, a rebuilt standard library and cross-origin
isolation headers. `gpui-pre` is upstream GPUI (the alternative backend is `gpui-fast`).

Licences: `cargo deny check licenses bans sources` passes for `ui-native` with the
repository's `deny.toml` **[ran]**. The bundled fonts are OFL (`web/fonts/OFL.txt`, also
copied to the browser build), icons are Lucide (ISC).

## 3. Layout, building, running

`ui-native/` is a workspace of its own: GPUI brings about 870 locked packages, and
the core must keep compiling for macOS and FreeBSD from Linux (CI job `portability`).
`crates/ogm-web` is in the core workspace, as it needs nothing of GPUI.

```sh
cd ui-native
cargo run                                   # native, talks to the running daemon
cargo run -- --mock '#page=mixer'           # made-up devices; opens on a route
cargo test --workspace                      # no window or display needed
cargo run --example screenshots -- /tmp/x   # PNGs of pages with made-up devices

rustup target add wasm32-unknown-unknown
cargo install wasm-bindgen-cli --locked --version 0.2.131
scripts/build-web.sh                        # into ui-native/dist; --dev: quick, large
cd .. && cargo run -p ogm-web -- --files ui-native/dist   # http://127.0.0.1:7890/
```

In the browser's address: `/?mock#page=mixer` shows made-up devices, `?renderer=webgl` or
`?renderer=webgpu` picks the renderer, `&` joins them.

Linux needs `libxkbcommon-x11-dev` to build (it brings the xcb and xkbcommon headers), and
`libwebkit2gtk-4.1-dev` for `ogm-plugin-page` **[read: from the linked libraries; the CI jobs have
not run yet]**.

Measured on a 24-thread machine:

| | |
|---|---|
| Native release build, dependencies partly cached | 84 s |
| Debug build from nothing, wasm / native | 39 s / about 40 s |
| Optimized browser build from nothing | about 70 s |
| Browser download | 20.9 MB wasm (6.6 MB gzip) + 176 KB JS (25 KB gzip) |
| `ogm-ui`, `ogm-web`, `ogm-plugin-page` as packaged | 58.5 MB, 7.7 MB, 1.1 MB |
| `ui-native/target` after a while of work on it | 12 GB and more |
| The whole Arch package, from nothing | about 6 minutes, 75 MB (223 MB installed) |

### Workarounds in the code

- **Fonts.** The browser build has no system fonts. IBM Plex Sans (regular and semibold) and
  JetBrains Mono (regular) are built in and loaded before the first window (`load_fonts` in
  `assets.rs`).
- **Colors.** `theme.rs` darkens some of gpui-kit's colors in the light theme: its warning text
  could not be read there. A test checks the contrast of every text color in both themes.
- **Enter in the browser.** gpui got it twice in text fields, as a key and as a line break.
  `platform::one_enter` drops the second one.
- **Icons.** gpui-kit's own asset source downloads icons while drawing in the browser and does
  not redraw when they arrive. `assets.rs` builds in a list instead. An icon that is not on the
  list is blank, natively too: add it there, and to the test.
- **Firefox and scaling.** Firefox can report a wrong canvas size when scaled, and clicks land
  beside what is drawn (gpui-kit #3950). `web/index.html` corrects it.
- **Logging in the browser.** `web.rs` caps it at info: debug builds otherwise write out every
  step of the shader compiler.
- **Stack.** `.cargo/config.toml` gives wasm an 8 MiB stack.
- `ogm-protocol` no longer asks for tokio's `io-std` on wasm, and `run_stdio` is not compiled
  there. Nothing else in the core changed.

## 4. Data layer

```
pages  →  Store (entity)  →  Client (typed)  →  trait Backend
                                                 ├ native: tokio thread + ApiClient on the socket
                                                 ├ web:    WebSocket /ws to ogm-web
                                                 └ mock:   made-up devices: tests, --mock, ?mock
```

`Backend` (`src/backend/mod.rs`) has two methods: `call(method, params)` returns a future, and
`updates()` returns one ordered stream of connection changes and daemon events. Futures belong
to no runtime and are not `Send`, as browser objects are not. `Client` puts the types of
`ogm_protocol::api` on top.

`Store` keeps what several pages need and re-emits every event as `DaemonEvent`; a page that
needs one kind (`settings_changed`, `state_changed`, `input`) subscribes. The store also polls
the device list every 5 s. It has the plugins and the route too.

`MockBackend::demo()` answers every method of `Client` from `backend/mock/fixture.json` plus a
mixer and an Arctis base station. It checks settings, actions and mixer documents with the real
Rust code. After changes to descriptors or action types, make the fixture again:

```sh
cargo run --manifest-path tools/ui-fixture/Cargo.toml > ui-native/src/backend/mock/fixture.json
```

**The mixer's types** and its arithmetic are the crate `ogm-mixer-model` of ogm-plugin-mixer, which
the plugin itself uses: the plugin does not build for the browser, that crate does.
`ui-native/tests/data/eq_vectors.json` is a copy of the plugin's file of that name.

Rules for pages: no `cfg(target_family)` in `pages/`, never call `Backend` directly, keep the
`Task` of a call in the view (dropping it cancels the reply), and show errors with
`ui::notify_error`.

**No daemon.** A banner over every page says so (`disconnected.rs`). On Linux it offers to start
`ogm.service` with `systemctl --user` and shows how that went; with `OGM_SOCKET` set and on other
systems it says what to do by hand (`desktop/service.rs`).

**Desktop agent.** The app acts for a daemon that cannot reach the desktop (`desktop/agent.rs`).
Only the Windows service is one, so only the Windows app registers. **Do not add `ogm-desktop`
to the Linux app**: it turns on the `tokio` feature of the `zbus` GPUI shares, and file dialogs
and the color scheme then panic.

## 5. The bridge, `ogm-web`

A program of its own, not a part of `ogmd`: the daemon keeps running without an HTTP server in
it or a port open, a crash or bug in the web part does not take devices down, and headless
machines that do not want it do not install it. It is just another client of the socket.

- Serves the browser build from `--files`, and JSON-RPC at `/ws`, one message per text frame.
- One daemon connection per browser. They end together, and the page reconnects after 2 s.
- Wants a login (§6). A logged-in browser may do everything, one that is not gets the UI's files
  and nothing else.
- `--listen` defaults to `127.0.0.1:7890`, `--files` to the browser build that a package put in
  `../share/opengearmanager/web`, seen from the program's folder.
- The package has a systemd user unit, which nothing enables: `ogm-web set-password`, then
  `systemctl --user enable --now ogm-web`. Options go into it with `systemctl --user edit ogm-web`.

```sh
ogm-web set-password                       # asks for it; or on standard input
ogm-web --files ui-native/dist             # http://127.0.0.1:7890/

# With a daemon of your own, for development: another folder, another password.
echo 'only for testing' | OGM_CONFIG_DIR=/tmp/x/config ogm-web set-password
OGM_CONFIG_DIR=/tmp/x/config ogm-web --files ui-native/dist --socket /tmp/x/run/ogm.sock
```

`?mock` needs neither a password nor a daemon.

### From another device

**A tunnel** needs nothing else on the server: run `ssh -L 7890:127.0.0.1:7890 <host>` on the
other device and open `http://localhost:7890/` there.

**A reverse proxy** on the same machine does the TLS. Tell the bridge its public address and
where the proxy connects from. Every local user can connect from there too, so the proxy also
has to send a secret:

```sh
ogm-web proxy-secret                       # makes it, if there is none, and prints it
ogm-web --files … --public-url https://ogm.example.com --trusted-proxy 127.0.0.1
```

Caddy sets the other headers by itself:

```
ogm.example.com {
    reverse_proxy 127.0.0.1:7890 {
        header_up X-Ogm-Proxy-Secret <the secret>
    }
}
```

nginx has to be told **[read, neither proxy was tried; a small one written for the test was]**:

```nginx
server {
    listen 443 ssl;
    server_name ogm.example.com;
    # ssl_certificate …; ssl_certificate_key …;
    location / {
        proxy_pass http://127.0.0.1:7890;
        proxy_http_version 1.1;
        proxy_set_header Host $http_host;
        proxy_set_header Upgrade $http_upgrade;
        proxy_set_header Connection "upgrade";
        # Not $proxy_add_x_forwarded_for: what the browser sent is not to be passed on.
        proxy_set_header X-Forwarded-For $remote_addr;
        proxy_set_header X-Forwarded-Proto $scheme;
        # One line, in a file of root's with mode 0600:
        #   proxy_set_header X-Ogm-Proxy-Secret <the secret>;
        include /etc/nginx/ogm-proxy-secret;
    }
}
```

Only the proxy may be able to read the secret: check the mode of the Caddyfile too, which is
often readable by everyone. `ogm-web proxy-secret --new` replaces it; restart the bridge then.
The bridge sends `Strict-Transport-Security` for the public name, for a year, so the proxy need
not. Browsers then refuse plain HTTP for that name, on every port.

The UI needs a host name of its own, not a folder of another site.

**A proxy on another machine** needs `--listen <address>:7890 --allow-remote` too. The bridge
then answers only `--trusted-proxy`, but the way between the two is not encrypted, and the
password and the proxy's secret go over it: use it on a network you trust, such as a VPN or a
container network. Block the port for others in the firewall as well.

## 6. Login and threat model

An action can run a command, so **a session is a shell as the daemon's user**. The daemon's
socket is `0600`; the bridge opens the same rights on a port, and the password is what stands in
front of it.

### How it works

| | |
|---|---|
| Password | Set on the host with `ogm-web set-password`, at least 12 characters. No default. Kept as an Argon2id hash (64 MiB, 3 passes) in `web-password` in the configuration folder, `0600`. The bridge does not use a file that others can read |
| None set | Nobody gets in, and the page says what to do. Setting one works while the bridge runs |
| Session | 256 random bits; the bridge keeps only their hash, in memory. Ends 12 hours after the login (`--session-minutes`), with "Log out", with a new password, and when the bridge restarts. Its WebSockets are closed within 2 s |
| Login page | An HTML form in `index.html`, before the UI is loaded, so password managers can use it. When a session ends it covers the UI, which keeps what was not saved |
| Cookies | `HttpOnly`, `SameSite=Strict`; over HTTPS also `Secure` and `__Host-`. One for the session; one that makes the browser a known device for 180 days or until the password changes, which gives it login attempts of its own and nothing else |
| Requests | Only from this machine or a `--trusted-proxy`; others are dropped when they connect. `Host` must be a `--public-url`, over HTTPS and through the proxy, or a name of this machine, from this machine |
| The proxy | Is one by its address and the secret in `web-proxy-secret` (`0600`). Without the secret, a request with `X-Forwarded-*` or `Forwarded` is refused, and so is one from the proxy that does not say who the client is |
| Other web pages | A WebSocket and every request that changes something must have this server's own `Origin`. There are no CORS headers |
| Guessing | Each client (IPv6: each /64): 5 attempts, then a wait of 1 s that doubles up to 5 minutes. The same after 10 for a /56 and 20 for a /48. All of the network together: 20 a minute; this machine and known devices do not count there. One password is checked at a time |
| Limits | 256 connections, 64 WebSockets, 100 sessions, 128 files on their way and 32 for one client, 64 MB waiting for a slow browser. 10 s to send a request's head, 20 s in which a browser takes nothing, 5 minutes for a connection that is no WebSocket |
| Headers | A Content-Security-Policy that allows only this server's scripts and wasm (so `index.html` has no script in it), no framing, no type guessing; HSTS for a public name; `no-store` for everything but the UI's files |
| Log | Logins, wrong passwords and logouts; what changes devices, settings or actions, by device and name; `extension.call` by extension and method, but for the mixer's `get`, `levels` and `status`. With the client's address and the one that really connected; the same line once in 10 s. Never passwords, tokens or parameters |

**Loopback needs the login too.** Every local user, and every program that can open a socket, can
reach a loopback port; without a login even the unprivileged part would show them the devices and
let them change settings. One rule for all is also easier to get right than two. It costs one
command, once, and a login every 12 hours.

### What it protects against

- Others on the network, and other users of the machine: they need the password, and guessing
  one is slow.
- Web pages the user opens elsewhere, also ones on another port of the same machine and ones
  that point their own name at 127.0.0.1 (DNS rebinding).
- Someone who reads the password file: Argon2id makes guessing expensive, but a weak password
  still falls.
- A browser that was forgotten, after 12 hours.

### What it does not protect against

- **No TLS here.** Without a tunnel or a proxy, the password and the session can be read on the
  way. That is why the bridge does not serve other machines directly.
- **No accounts and no levels.** One password, and who has it can do everything. There is no
  second factor. The log shows addresses, not people.
- **Other programs of the same user**, and root: they can use the daemon's socket anyway.
- **Other users of the machine you browse on**, in part. Browsers send a cookie to every port of
  a host: if you open a page that such a user serves on `localhost`, their server gets the
  session. And while the bridge (or the tunnel) is not running, they can listen on its port and
  show a false login page. Where that matters, use the reverse proxy with a name of its own.
- **Being kept out.** Another local user can keep the login on this machine waiting with wrong
  passwords, and use up the connections if they keep opening new ones. Over the network, many
  machines, or one with an IPv6 network larger than a /48, can use up the attempts for browsers
  that never logged in before, and through the proxy the connections. Open sessions go on, and
  known devices and tunnels are not affected by the network's limit.
- **Port forwarders.** What comes through `ssh -g -L`, `socat` or a container's published port
  looks like it comes from this machine, so everybody who reaches the forwarder is treated as a
  local user. They still need the password, but there is no TLS and no limit for the network.
- **The reverse proxy itself.** It sees everything, and the bridge believes what it says about
  the client. So does whoever has its secret; they still need the password.

### What the admin must do

1. Choose a long random password, used nowhere else, and set it as the user that runs `ogm-web`.
2. Use SSH or a reverse proxy with TLS. Never publish the port itself.
3. Behind a proxy: keep its secret from other users, and let the proxy overwrite
   `X-Forwarded-For` and `X-Forwarded-Proto`.
4. Log out on devices that are not yours. To end all sessions, set a new password or restart
   `ogm-web`.
5. Look at the log for refused logins.

**[tested]** the rules of the table, but not: data waiting for a slow browser, and connections
from another machine, for which only the decision is tested.
**[ran]** in Firefox: no password set, a wrong one, the right one, managing a device, logging
out, a session that expired with the UI open, a page of another port that tries to get in, and
HTTPS through a small proxy with the secret. No password manager was tried.

## 7. Parts with a story

### 7.1 Plugin settings pages

An action type can bring its settings as HTML (`settings_component`). `ogm-plugin-page` (`ui-native/plugin-page`)
shows one page in a window of its own with tao and wry. WebKitGTK is then optional, the app stays
on Wayland, and a page cannot disturb the app. `gpui-webview` could have put pages into the app, but
says it does not support Wayland windows **[read]**, covers menus and dialogs, and would make
WebKitGTK a dependency of the app.

- **Why tao and wry.** On Wayland wry works when it is put into tao's GTK window (`build_gtk`),
  and the same code is meant for Windows and macOS. WebKitGTK directly would be for Linux only.
  The user's browser with a local web server is no window of its own, and would show the page's
  secrets to other programs.
- **Why in `ui-native`.** The core's workspace takes every folder of `crates/` and must build
  without web views, also for macOS and FreeBSD. In `ui-native` only `--workspace` or
  `-p ogm-plugin-page` builds it, and then needs the development files of webkit2gtk-4.1 and
  GTK 3.
- **How it talks.** The app writes one line of JSON to its standard input: title, folder, page and
  the script that connects the page. Not as arguments, which other programs can read. `ready`
  comes back once the page is loaded. Another line brings the window to the front; the end of the
  input closes it, so pages close with the app.
- **What a page may do.** It gets the files of its plugin's folder (`ogmweb:`) and the network, no
  `file:`, no downloads, nothing kept between two windows. Links to the web open in the browser;
  windows of its own pages open beside it.
- **The way in** is an action's "Open its settings". No plugin of ours has such a page now.
- **In the browser** it says that it needs the desktop app. The page speaks with its plugin over
  a port that only the daemon's machine can reach, and the bridge would have to serve it on
  another origin than its own, where it could use the API.
- **[ran]** on Wayland (KWin) with a test plugin: messages both ways,
  settings saved, modules, a popup, `window.close()`; also opened by the app from the unpacked
  package.
- `web_component` settings of a device (docs/PLUGINS.md of ogm-sdk) do not open yet; no plugin here has one.

### 7.2 Tray

GPUI has none. On Linux `desktop/tray/linux.rs` is a StatusNotifierItem over D-Bus with the menu
"Show" and "Quit", without GTK. It is written with `zbus`, which GPUI brings, as the licence of
the crate `ksni` (Unlicense) is not on our list. **Windows and macOS: not yet**; the app works
without a tray there, and on desktops that have none.

- **Closing the window ends the app.** Started with `--hidden` the app shows only its
  icon, and closing the window goes back to that. If there is no tray after 15 s, the window opens.
- **One app per user** (`desktop/instance.rs`): `app.sock` in OGM's runtime folder (Windows: a
  named pipe). A second start shows the window of the first, on its route if it has one, and
  ends. With `OGM_SOCKET` it is an app of its own. `--mock` has neither this nor a tray.
- **Focus on Wayland** (`desktop/focus.rs`): a window comes to the front only with a token of the
  program that was clicked. Launchers and trays give one; from a terminal the window may only be
  marked in the task bar.
- The window keeps its size and place until the app ends. Nothing starts the app at login; an
  autostart entry would run it with `--hidden`.

### 7.3 Files

`prompt_for_paths` returns an error in the browser, and dropping files is not supported there
**[read]**. `platform::pick_file(filter)` returns name and bytes: natively from the file dialog
**[tested, with a made-up answer; the real dialog not tried]**, on the web from a hidden
`<input type="file">` **[ran: choosing, a wrong type and cancelling in Chromium; only opening and
cancelling in Firefox]**. Two users: images and AutoEQ.

### 7.4 What the browser version loses

The browser's own page search and text selection, as everything is one canvas, and **screen
readers: GPUI's web platform has no accessibility support [read]**. The old app's
web view had it. gpui-kit's documentation calls its browser build a showcase, so expect to find
bugs of our own there.

### 7.5 Meters of the mixer

The plugin measures at 25 Hz; the page asks about 15 times a second and only while it is visible.
A timer that waits 40 ms and then redraws got 20.5 updates a second in the browser, with gaps up to
51 ms. So the fall of a bar is computed from the time that passed, and all meters share one timer
and are views of their own: a new level does not render the page again.

### 7.6 Installing plugins

[STORE.md](STORE.md) has the whole of it; the daemon does the work. `PluginStore` asks it for its
`state` when the app opens, which also makes it look for new versions if that is due, and again after
each change. While something is installed it asks every 0.4 s for the progress, also if another
client installs. A daemon without the service is met with what the page showed before.

- **Where it shows:** the Plugins page; a banner on the page Devices when a connected device has no
  plugin, or when a plugin is gone that has settings; the number of updates in the navigation and,
  for OGM, a line below it; "Updates" on the page Status. Nothing pops up.
- **Consent** is a dialog that names the address. It cannot be skipped: the daemon refuses an
  installation from others that does not repeat the address.
- **After "Restart the service"** the connection is lost and found again as after any restart.
- **The mock** installs too: `mock.with_store(|s| …)` prepares its state.

## 8. Tests

`cargo test --workspace` in `ui-native` needs no window or display.

- **Logic** has its tests beside it (`model/`, `actions/tests.rs`). They began as the old app's 122
  tests, with the same cases and numbers where the logic is the same. What the old app had
  copied from Rust into TypeScript is the Rust code now and has its tests there.
- **Pages** (`tests/<page>.rs`, helpers in `tests/common`) are clicked, typed into and dragged on
  against the mock, with `#[gpui_kit::test]`. Every page has: renders with data, renders empty, the
  main change is sent, a refusal is shown.
- **The mock** is held to the plugin's behaviour (`tests/mock_mixer.rs`) and must answer every
  method of `Client` (`tests/mock.rs`).
- **Pictures:** `examples/screenshots.rs` renders every page in every state worth looking at to PNG,
  light and dark. `target/gui-shots/compare.html` puts them beside pictures of the old app, if
  you have them: `target/` is not in the repository.

## 9. Packaging

`packaging/README.md` says what goes where and what the programs need at run time.

- **Names.** The app's id, `APP_ID` in `desktop/mod.rs`, is `ogm-ui`: the binary, the `.desktop`
  file, its `StartupWMClass` and the icon must all have it. Windows of plugin pages use it too.
- **Arch** (`packaging/arch/PKGBUILD`) builds the app, `ogm-plugin-page`, `ogm-web` and the browser
  build. **[ran]** `makepkg` from start to end; the package was unpacked into a scratch folder and
  its programs run from there: the app natively with its plugin page, and in a browser through
  `ogm-web` with the packaged files. It was not installed.
- **`wasm-bindgen`** must match `Cargo.lock` exactly, which Arch's package does by chance only. The
  PKGBUILD builds the right version for itself when the installed one is another.
- **The browser build ignores `makepkg.conf`'s flags.** `RUSTFLAGS` would replace the stack size of
  `.cargo/config.toml`, and flags such as `-C target-cpu=native` are for another processor.
- **CI** (`.github/workflows/ci.yml`): `ui-native` builds, lints and tests all three crates on Linux,
  lints the app for the browser and makes the browser build. `ui-native-windows` does the
  same natively on Windows. **Neither has run on GitHub yet.** From Linux, `cargo clippy --target
  x86_64-pc-windows-msvc --workspace --all-targets` passes **[ran]**: all of it compiles for
  Windows, but was never linked, started or tested there.
- **Windows:** the program has no icon of its own yet, and there is no installer.

### 9.1 The old UI

The Tauri and SolidJS app (`ui/`) was removed on 2026-12-25, once the new app had been used on
the owner's desktop; it is in the git history. Its icons are in `packaging/linux/icons`.

## 10. Not verified yet

Nothing here is known to be broken. Nobody has looked.

**With real things**
- The app is in use on the owner's desktop (KDE on Wayland) since 2026-12-25, where it "seems to
  work well": no checklist was gone through there. Every run before that was in a private,
  headless compositor.
- A daemon with real devices. Runs used the mock, or a private daemon with the dummy plugin.
- The real mixer: its pages were only used with the mock's. In particular how live volume and
  equalizer edits feel, and the meters with real levels.
- GPU tuning with its "Keep these settings?" countdown on a real card.
- Settings pages of real plugins: only small test plugins were opened. Not tried: pages that log
  in with a popup, large plugins.
- Pictures: the desktop's real file dialog, and large or odd files.
- "Start the service" with the real `systemctl`: only with a stand-in.

**Systems and desktops**
- Windows: type-checked from Linux only. macOS: never compiled. Neither has a tray icon. The
  desktop agent, which acts for the Windows service, never ran.
- X11, XWayland, and desktops other than KDE's KWin. GNOME shows no tray icons without an
  extension.
- Drawing with OpenGL where there is no Vulkan; GPUs other than one NVIDIA card; machines and
  virtual machines without a usable GPU, where the app cannot open its window.
- Several screens with different scales, and moving between them.
- Touch screens, input methods (Chinese, Japanese, dead keys on real keyboards), right-to-left text.
- Screen readers: natively GPUI offers names and roles, which no reader was tried with. In the
  browser there is nothing for them (§7.4).
- The package installed with `pacman`, also over the old one, and its units started by systemd.

**In the browser**
- Chrome, Chromium and Edge as such (only Electron's engine), Safari, and phones.
- WebGPU, beyond a start with experimental flags; in Firefox not at all.
- Password managers with the login form.
- Caddy and nginx: the examples in §5 were written from their documentation; a small proxy written
  for the test was used. HTTPS with a real certificate, HSTS and `__Host-` cookies in daily use.
- The bridge reached from another machine, and through an SSH tunnel.
- Slow lines: 6.6 MB are loaded the first time.
- Days of use: memory, sessions that end while a page is in the background.

**In general**
- Long sessions natively, sleep and resume, and the daemon restarting often.
- The CI jobs for `ui-native`, on Linux and Windows.

Settings of the kind `web_component` on a device's page do not open yet; no plugin here has one.

## 11. Decisions

Of the owner, on 2026-12-25:

1. **Plugin settings pages** may open in a separate window (§7.1).
2. **Embedded core:** none. With no daemon running, the app offers to start the service.
3. **Browser rights:** a logged-in browser may do everything, including actions that run
   commands. Nothing is served without a login, also on loopback (§6).
4. **Reaching it from other devices:** a reverse proxy or SSH first, with the login in the
   bridge. No built-in TLS for now.

Assumed, and open to change:

5. **Screen readers** cannot use the browser version. *Not a blocker.*
6. **Browser version without a daemon:** it could only reach devices through WebHID, in Chromium
   browsers only. That would be another `Backend`. *Not now.*
7. **Name:** the app took over the name `ogm-ui`, so that a package update replaces the old one
   under the same command and launcher entry.

## 12. Writing pages

### Where things are

```
ui-native/src/
  main.rs  web.rs         start: native, browser
  app.rs  nav.rs  notice.rs  state.rs  store.rs  route.rs    the window, shared state
  ui.rs  theme.rs  assets.rs    frames and small parts, colors, icons and fonts
  backend/    client.rs (all calls), mixer.rs, plugins.rs, native.rs, web.rs, mock/
  platform/   what differs between native and browser: files, the address, plugin pages
  pages/      devices, device/, manage, actions/, mixer/, plugins/, status; gallery (widgets)
  widgets/    value/ (editor of every kind of setting), curve, keys (key layouts), meter
  actions/    ActionsStore: the draft of the whole document, its edits
  model/      the mixer's logic, equalizer and AutoEQ; mixer_store.rs has the MixerStore
  plugin_store.rs         PluginStore: what is installed and could be, and installing (§7.6)
  desktop/    window, tray, one app per user, service, agent, plugin pages; not in the browser
  disconnected.rs         what stands over every page while there is no daemon
ui-native/tests/<page>.rs  tests/common/  examples/screenshots.rs
ui-native/plugin-page/  (§7.1)
```

`#page=gallery` shows the widgets with made-up values; nothing links to it.

### A new page

1. Make `Page::new(&state, window, cx)` with `impl Render`, a `Route` for it in `route.rs`, and
   route it in `pages/mod.rs`; put its entry into `nav.rs`.
   `AppState` has the entities `store`, `actions`, `mixer` and `plugins`; `state.client(cx)` makes calls.
2. Render `ui::Page::new("my-page", "Title")` with `.action(button)` and `.child(…)`: it
   scrolls and limits the width.
3. Observe what you show: `cx.observe(&state.store, |_, _, cx| cx.notify()).detach()`. For
   settings, state and input events: `cx.subscribe(&state.store, |this, _, e: &DaemonEvent, cx| …)`.
4. Go elsewhere with `state.navigate(Route::device(id), cx)`. Tabs and selections are in the
   route too; changing one keeps the page and adds nothing to the history.
5. A page is made when the user goes there and dropped when they leave. It stays when the
   connection is lost, so a draft survives that. What must outlive the page goes into a store.
6. Add its states to `PAGES` in `examples/screenshots.rs`, and tests in `tests/<page>.rs`.

### Run it

| | |
|---|---|
| Native, made-up devices | `cargo run -- --mock '#page=plugins'` |
| Native, a daemon | `cargo run`; `OGM_SOCKET=…` for a daemon of your own; `-- --hidden` for the tray only |
| Plugin pages | `cargo build -p ogm-plugin-page` first; the app finds it beside itself |
| Browser | `scripts/build-web.sh`, then `ogm-web --files ui-native/dist` and `http://127.0.0.1:7890/?mock#page=plugins`, or without `?mock` |
| Pictures, light and dark | `cargo run --example screenshots -- <folder> --only plugins`; `--route '#…'`, `--scale 1.5`, `--size 1400x900` |

`ogm-web` needs a password first (`ogm-web set-password`, §5); a logged-in browser may do all.
Try things on a daemon of your own: own `OGM_SOCKET`, `OGM_CONFIG_DIR`, `OGM_DATA_DIR` and
`OGM_RUNTIME_DIR`, only the dummy or a simulated plugin, all others under `disabled` in
`[plugins]` of its `ogm.toml`. Never the mixer: it would change this machine's sound.

### Conventions

- **Platform.** No `cfg(target_family)` in `pages/`, `widgets/`, `actions/` or `model/`.
  Differences go into `platform/`. Threads, files and `std::time::Instant` do not work in the
  browser; use `cx.spawn` and `cx.background_executor().timer(…)`.
- **State.** Values from the daemon are in stores, edits in the page or in a draft store.
  Widgets get values and give events; they know no store. Text inputs are entities: keep them,
  keyed by path, and do not make them in `render`.
- **Calls.** Keep the `Task` in the view; dropping it cancels the reply. Disable what must not
  be pressed twice while it runs. Never call `Backend` yourself.
- **Errors.** One that belongs to a field is shown at the field (`errors_by_path`), others with
  `ui::notify_error`. Messages are in the header (`ui::notify`); never use gpui-kit's
  notifications, which cover what is below them. An edit that was refused stays in the form. "Not
  connected" is the shell's.
- **Names.** `FooPage`, `FooStore`; element ids in kebab case, `<what>-<id>` in lists. Put
  `.test_support()` on what a test looks for, and `role` and `aria_label` on what has no text.
- **Looks.** Colors only from `cx.theme()`, sizes from the `text_*`, `gap_*` and `p_*` steps.
  Never a color alone: `ui::dot` stands beside a text or has a label. Icons with `IconName`;
  one that is not in the list of `assets.rs` stays blank. Icon names from plugins go through
  `assets::named_icon`. Take titles, frames, the bar with
  Discard and Apply, and text that may be cut (`cut`, with a tooltip) from `ui.rs`. What throws
  work away is asked first, and its button is named "…".
- **Keyboard.** All can be reached with Tab, and done without dragging. Escape closes or cancels,
  Enter commits. Use gpui-kit's controls rather than clickable `div`s; where it must be a `div`,
  `ui::pressable` gives it the focus, its ring, and scrolls it into view. App shortcuts are bound
  in `app::bind_keys`, only natively.
- **Text** as in the rest of the project: short, plain English.

### Before it is done

For every page and widget: `cargo fmt --all --check`; clippy without warnings for native
(`--workspace --all-targets`) and wasm; `cargo test --workspace`; seen natively **and** in a
browser; in light and dark; usable with the keyboard; in `examples/screenshots.rs`; tests that
it renders with data and empty, sends the main change, and shows a refusal. Say what you did
not try.

## 13. What is better than in the old UI

Rough spots found while taking pictures of the old app, and what the new one does. Numbers are
those of the pictures in `target/gui-shots` (`compare.html` shows them side by side).

| Old | New |
|---|---|
| Unapplied device changes were lost when another device was opened | Kept, with "edited" in the sidebar (109) |
| The whole document scrolled: page header and Actions library went away | Only the content scrolls; header, tabs and library stay |
| The action editor opened below the visible page (46, 55) | A panel beside the board, with the key and its action |
| No history; changing the address did nothing | Back and forward, in the browser and natively |
| Folded sidebar: clipped letters (02) | Icons only, with tooltips |
| Stream Deck board: "Play /…", and "112x112" on empty keys (45) | Whole labels on two lines, icons and colors; empty keys show their number |
| Keyboard layout in half the page's width (30) | The whole width, with readable keys |
| Popovers, drag labels and forms at the edge were cut off (53, 82, 83, 87) | They fit; "Add" opens a dialog of its own |
| Mixer channel panel below the strips (84) | Beside them |
| Toasts hid the Apply bar (54) | Messages are in the header; the bar is at the bottom and covers nothing |
| An empty tile "Features without support" (29, 33) | Left out when there is nothing in it |
| Free text for the device and page of "Go to page" (46) | Selects (116) |
| Technical messages: `channels[2].effects[0]…` (93), "not a gesture of a `press` part" (74), "invalid format" (06) | Sentences that name the channel, key or field |
| "Mode: mock" repeated the connection (106) | One line |
| "Colour" and "Color" | "Color" |
