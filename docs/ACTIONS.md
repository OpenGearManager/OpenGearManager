# Actions, ports and controls

Status: **implemented** 2026-12-15 (branch `actions-ports`); hardware not verified yet.
This is the reference for PLAN §3.11. The decisions taken while building it, where this
document had left things open, are in §4; what proves it works is in §5.

Decided 2026-12-15: router in the core with a new plugin kind `actions` (§2.6); pages per
device (§2.5); old capabilities and the `pages.list` / `bindings.keys` settings are removed
without migration (ignored with a warning).

Code: in ogm-sdk `ogm-schema/src/controls.rs` (controls and parts), `ogm-capabilities`
(`ogm.controls@1` wire types), `ogm-plugin-sdk` feature `screen` (decode + player),
`ogm-protocol::actions` (types, document, auto-link, `ActionProvider`, remote and plugin
sides); here `crates/ogm-actions` (router), `ogm-core` (`actions.toml`, client API),
`ogm-cli/src/actions.rs`, `plugins/actions`, and in the app
`ui-native/src/actions` (store and edits) and `ui-native/src/pages/actions`. The app calls the
Rust code for the document rules.

## 1. Problem with the old model (until 2026-12-15)

- An action is `{type, value}` stored inside a device setting (`pages.list` on decks,
  `bindings.keys` on key devices). One action = one key press. Config lives per device.
- The engine hard-codes hardware shapes: "deck" (`ogm.key_display` + `ogm.input.keys` +
  `ogm.dials` + `ogm.touch_strip`) vs "plain keys". Drawing, dials and strip are special cases.
- An action cannot span devices, cannot own a light, cannot know screen size before it
  draws, and plugins can hardly provide new actions.

## 2. Model

Two sides, joined by links.

```
 hardware (drivers)                               logic (action providers)
 Device                                           Action type        "demo.emote"
  └─ Control      "key 3", "dial 2", "G1"          └─ Ports
      └─ Parts    press | turn | touch                 input    send   [default, press]
                  screen 72×72 | light rgb             input    next   [dial:right]
                                                       input    prev   [dial:left]
            ▲                                          screen   emote
            │            Link                          light    status [rgb, mono ok]
            └──────── part ⇄ port ────────────►   Instance = action type + settings + links
```

### 2.1 Hardware side: controls and parts

A driver lists `controls` in its descriptor. A control is one physical thing; its parts are
what it can do.

| Part | Direction | Caps given to the action | Gestures / calls |
|---|---|---|---|
| `press` | in | – | down / up; the router derives `press`, `release`, `hold`, `double` (§2.2a) |
| `turn` | in | detents? | `dial:left`, `dial:right` with `count` |
| `touch` | in | size | `touch:tap`, `touch:hold`, `touch:swipe_left/right` |
| `screen` | out | width, height (px), colour/mono, `animated`, `formats`, `max_fps` | `draw(image)`, still or animated |
| `light` | out | `rgb` \| `mono` (levels) \| `on_off` | `set(color or level)` |

Examples: Stream Deck key = `press` + `screen 120×120`. Stream Deck + dial = `turn` + `press`
+ `touch` + `screen 200×100` (its strip segment). G910 G-key = `press` + `light rgb`. Mouse
button = `press`.

**Animated screens.** `draw` takes a still image or an animated one (GIF, APNG, animated
WebP) as one payload. The **driver** decodes it and plays the frames on its own timer; the
provider sends the file once and never pushes frames. A screen part states
`animated: true|false`, accepted `formats`, and `max_fps`; the provider gets these in the
attachment caps, so it can skip downloading the animated variant when nothing can play it.
A new `draw` replaces the running animation, `null` clears it, and playback stops when the
attachment goes away (page switch, device closed). Animated input on a non-animated screen
shows the first frame. Decoding, scaling and frame timing live in one shared helper
(`ogm-plugin-sdk`, feature `screen`: decode → frames at target size → player task that
calls the driver's "write frame" closure, with frame and memory limits), so every driver
gets the same behaviour without writing a decoder.

A control may point at a key of a device layout (`layout`, `key`), so the UI can draw it.

Wire (one capability `ogm.controls@1`, replaces `ogm.input.keys`, `ogm.key_display`,
`ogm.dials`, `ogm.touch_strip`):

- descriptor: `controls: [{id, label, layout?, key?, parts: [...]}]`
- event `control` `{control, part, gesture, phase?, count?, x?, y?}`
- device actions `control.draw {control, image?}`, `control.light {control, color?, level?}`
  (transient: not saved, overrides the configured lighting until released)
- optional device action `control.show {control, image?, top?, hold_ms?}`: a still image over
  what `control.draw` has drawn (or over the device's own screen), for `hold_ms` or until a
  call without an image; then what was there before is back. `control.draw` belongs to the
  router, which knows the owner of each screen; `control.show` is for whoever has no link
  (the mixer on the base-station screen, MIXER.md §10)
- clearing a screen is `control.draw` with an empty or missing `image` (the driver shows
  black); releasing a light is `control.light` with neither `color` nor `level`. JSON has
  no "null" field here: absent means "none".
- a driver's `ogm.controls` declaration is checked like every capability (`event control`,
  `control.draw` when a control has a screen, `control.light` when one has a light);
  `ogm_capabilities::parts::controls(&controls)` builds the descriptor parts.

### 2.2 Logic side: action types and ports

An action provider registers action types. A type declares:

- `id` (unique within the provider, no `/`; instances name it **`<provider>/<type>`**, e.g.
  `actions/keys`, `mixer/volume`), `name`, `icon`, `settings` (a
  schema `Kind`, so the generic UI edits it) or a `settings_component` (a web page,
  `<provider>/<method>`, reached through `extension.call`),
- **ports**: `{id, kind: input | screen | light, label, attrs: [...], optional}`; an input
  port also says which deliveries it takes, `accepts: [button, pulse]`, in order of
  preference (§2.2a),
- **slot groups** (the "infinite" case): `{id, label, min, max?, ports: [...]}`. The user
  adds slots; each slot is a copy of the group's ports (`keys[0].press`, `keys[0].screen`,
  `keys[1].press`, ...). Every slot links on its own.

Port attributes drive auto-linking and say what the port accepts:

- input: `default`, `press`, `hold`, `double`, `dial:left`, `dial:right`, `dial:press`, `touch:tap`, ...
- screen: `min_size`, `prefers` (aspect), `default`
- light: `rgb`, `mono` (accepts degraded), `default`

### 2.2a Input delivery: pulse or button

An input port can be fed in two ways:

| Delivery | Provider gets | For |
|---|---|---|
| **pulse** | "it happened", with `count` and the gesture name | simple actions: send, next, toggle |
| **button** | `down` and `up`, as they happen | actions that time things themselves: own long-press, push-to-talk, hold-to-repeat |

The port lists what it accepts in order of preference, e.g. `accepts: [button, pulse]` =
"give me down/up when the source has it, a pulse otherwise". The router picks the first one
the source can deliver; the user can override it per link. The attachment tells the provider
which one it got (`delivery`), before any input arrives.

What a source can deliver:

| Source part | button | pulse |
|---|---|---|
| `press` | yes (down/up) | yes, on a gesture chosen in the link: `press` (on down, default), `release`, `hold` (held ≥ N ms), `double` |
| `turn` | synthesized (down+up per step) | yes, `dial:left` / `dial:right` with `count` |
| `touch` | synthesized | yes, `touch:tap`, `touch:hold`, `touch:swipe_left/right` |

So long-press and double-press work for every action without the action doing anything: the
router does the timing (thresholds in `actions.toml`, overridable per link) and sends a
pulse. One key can feed two ports: `press` → `send`, `hold` → `next`. When a control has a
`hold` or `double` link, its plain `press` pulse fires on release / after the double window,
so the gestures do not also fire `press`. A port that only accepts `button` still works from
a dial or tap (synthesized down+up); a port that only accepts `pulse` never sees down/up.

### 2.3 Links

`link = (instance, port[, slot]) ⇄ (device, control, part[, gesture])`, optionally scoped to
a page of that device (§2.5).

- An input port takes any number of sources (deck key and a mouse button both fire `send`).
- A screen/light port takes any number of targets; each is a separate **attachment** with
  its own caps, so the provider draws once per size.
- A screen or light part has one owner at a time (per page). An input gesture may feed
  several ports.
- Ports may stay unlinked. Screen on a deck key, next/prev on mouse buttons, no click: fine.

**Auto-link.** Dropping an action on a control links by attributes: `default`/`press`
input ← `press`; `dial:left`/`dial:right` ← `turn`; `dial:press` ← the dial's `press`;
`touch:tap` ← `touch`; first `screen` port → `screen`; first `light` port → `light`
(rgb → mono → on/off fallback). The result is ordinary links the user can edit, remove or
re-point at any other device.

### 2.4 What the provider is told

The provider always knows what is connected, before it does any work:

```
attached(instance, settings, attachments: [
  {id, port, slot?, kind: "screen", width: 120, height: 120, color: true,
   animated: true, formats: ["png", "jpeg", "gif", "apng", "webp"], max_fps: 15},
  {id, port, kind: "light", color: "rgb"},
  {id, port, kind: "input", delivery: "button", source: "press"} ])
```

Sent as full state whenever it changes (created, link edited, page shown/hidden, device
connected/gone). No screen attachment → no reason to fetch the emote; 72 px screen → fetch
the small one.

| Direction | Call |
|---|---|
| host → provider | `actions.start`, `actions.types`, `actions.attached {instance, action, settings, slots?, attachments}`, `actions.detached {instance}`, `actions.pulse {instance, port, slot?, attachment, gesture, count}`, `actions.button {instance, port, slot?, attachment, down}`, `actions.call {method, params}`, `actions.stop` |
| provider → host | `actions.draw {instance, attachment, image?}` (none / `""` clears), `actions.light {instance, attachment, color?, level?}` (neither releases), `actions.settings {instance, settings}`, `actions.types_changed` |

`action` in `attached` is the type id without the provider prefix. `attached` is never sent
with an empty list: an instance with no active link left gets `detached` (§4.3).

Rust: trait `ActionProvider` + handle `ActionHost` in `ogm-protocol` (module `actions`),
re-exported by the SDK; `export_actions!` / `run_actions_stdio` /
`PluginParts::with_actions`. Manifest kind `actions`. Providers also get
`host.desktop.perform`, `host.desktop.query` and `host.api.*` (the owner's rights). Per-instance calls are
notifications and run in order, one at a time per instance (`ProviderQueue`); a provider
that waits long (a desktop action) delays only that instance's later calls.

### 2.5 Pages

Pages stay a per-device idea ("this deck shows page 2"). A link may carry a page; links
without one are always active. Switching a page detaches/attaches the affected attachments
(the provider sees it). "Go to page" is a built-in
action with a device setting (default: the device that triggered it).

### 2.6 Where things live

- **Router** (new crate `ogm-actions`, owned by the core): holds types, instances, links,
  pages; turns `control` events into `actions.pulse` / `actions.button` (gesture timing lives here); routes `draw`/`light` to devices;
  renders nothing itself except a blank/label fallback for unlinked screens.
- **Config**: one file `<config>/actions.toml` (instances, links, pages per device). Not in
  device files any more, since an instance can span devices.
- **Client API**: `actions.types`, `actions.get`, `actions.set` (whole document, validated,
  privileged), `actions.autolink {action, device, control, instance?, slot?, page?}` (returns
  the proposed instance and links, and the links it would displace; changes nothing),
  `actions.page {device, page}` (show a page: its name, `next`, `previous`, or a number from
  1; saved as the device's current page; not privileged), event `ActionsChanged`. Calls to
  a provider (`extension.call {extension: <provider id>}`) are privileged like every
  `extension.call`. CLI: `ogm actions types|list|show|add|link|unlink|rm|set|slots|page`
  (`--page` on `add --on` / `link` adds a page the device does not have yet).
- **Providers** (plugins of kind `actions`):
  - `plugins/actions` → built-ins: keys, text, media, command, URL, open program (§4.12), time and
    date (§4.13), multi action, toggle, now playing, timer, counter, device value, system
    monitor, session (§4.14), page, device setting
    (cycle: `next`/`prev` inputs + screen showing the value), device action, label/image.
- **UI**: large refactor, see §2.7.

### 2.7 UI

Today the UI is purely descriptor-driven: pages and bindings are just a `layout` kind inside
a device setting, edited by `LayoutEditor` (dials bolted on as "extras"). None of that fits links that cross devices, so actions get
their own section instead of living in a device tab.

Goes away: the `pages` / `bindings` device tabs, `LayoutEditor`'s extras/dial special case
(it stays for per-key RGB only), the action struct editor.

New:

- **Data layer**: `actions.*` API in `backend.ts` / `mock.ts`, TS types for controls, parts,
  action types, ports, slots, instances, links; one draft store for the whole actions
  document with Apply/Revert (same rule as device settings: no live apply) and
  `ActionsChanged` handling; fixture with dummy + deck + G-key devices.
- **Actions section** (sidebar, top level):
  - **Board**: pick a device (and page); its controls drawn from the layout, each showing
    its parts (screen preview, light swatch, input badges) and what is linked. Controls
    without a layout fall back to a list.
  - **Library**: action types grouped by provider, searchable; drag or click onto a control
    → `actions.autolink` proposal → added to the draft.
  - **Instance panel**: settings (generic `ValueEditor` from the type's `Kind`, or
    the type's web page), ports with their links, slot groups with add/remove. Each port row has a
    target picker: any device → control → part/gesture (→ page). Unlinked ports are shown,
    not hidden.
  - **All instances** list: instances with no control on the current board (cross-device or
    fully unlinked) stay reachable. A picked library entry can also be added without
    placing it ("Add without placing": an instance with no links).
  - **Pages**: add, rename, reorder, delete per device; link page scope.
- **Device page**: a read-only "Controls" summary with a jump to the Actions section;
  live `control` events in the input log.
- **Plugins page**: providers list their action types.

## 3. Out of scope now

Any new real action; mouse button diversion (HID++ 0x1b04, so the G502 has
no controls yet); per-app pages; multi-action macros.

## 4. Decisions made while building it

Where §2 left a choice open, this is what was built.

### 4.1 Ids

- Instances name their type `<provider>/<type>` (`ogm_protocol::actions::action_id`); a
  type id has no `/`. New instance ids are the type id plus a number (`keys_1`).
- Attachment ids are `a1`, `a2`, ... per instance, one per link, kept as long as the link
  is in the document (a page switch or a device reconnecting keeps them). An instance
  removed and added again with the same id starts at `a1`.
- Instances of a provider that is not loaded, and instances whose type disappeared, stay in
  the document untouched (not attached); only new instances must name a loaded type.

### 4.2 Active links and owners

A link is active when its instance's type is loaded and has the port (and slot), the port
kind takes the part, the link has no page or its device shows that page, the device is open
and its control has the part, and the part's caps fit the port (`min_size` for screens;
light ports with `rgb` but not `mono` take only rgb lights).

A screen or light part has one owner: among its active links, one with a page (the page
shown) wins over one without; otherwise the first in the document. Others are not
attached. Validation reports two links on the same part and page; the UI and auto-link
displace the old one. When a part loses its owner it is cleared / released; when it gets
one, the router replays the last image / light value that owner's attachment set while it
was active, or clears it if there is none (a short black frame until the provider draws).
The replay cache holds one image per attachment of the document, each at most
`ogm_actions::MAX_IMAGE` (12 MiB of `data:` URI text, above any driver's 8 MiB input limit);
larger draws are dropped with a warning.

### 4.3 Attached and detached

An instance with at least one active link is attached: it gets `attached` (full state)
whenever its attachments, settings or slot counts change. When it has none left (pages
hidden, devices gone, links removed) it gets `detached`, not an empty `attached`; also when
it is removed, its type goes away, or the router stops. Settings a provider sends back
(`actions.settings`) are saved without an `attached` echo.

### 4.4 Input and gestures

- A link's gesture defaults to `press` (press parts) or `touch:tap` (touch parts); turn
  links name `dial:left` or `dial:right`. Its delivery defaults to the first the port
  accepts, except that `release`, `hold` and `double` get a pulse when the port takes
  pulses (down/up would lose them). A link may name its own delivery among the port's.
- Press parts: button links get down and up as they happen. Pulse links: `press` on down,
  `release` on up, `hold` once held for the link's hold time (fired while still down),
  `double` on a second down within the double time after the first up.
- **Deferral:** when a control has an active pulse link with `hold` or `double`, its
  `press` pulses are deferred: they fire on up if no hold fired, or, with a `double` link,
  when the double time after the up ran out without a second press (whose own press is the
  double, not a press). Button deliveries are never deferred.
- Turn parts: a pulse with `count` = steps, or with button delivery a down and an up per
  step. Touch parts: a pulse, or a down and an up.
- Timing: `[gestures] hold_ms = 500, double_ms = 300` in `actions.toml`, per link
  `hold_ms` / `double_ms`.
- **Input path.** `control` events do not go through the plugin host's broadcast (whose
  receivers lose the oldest events when they fall 256 behind). The host hands every event
  to one hook (`PluginHost::set_event_hook`) on the emitting plugin's thread; the core's
  hook puts `control` events straight into the router's input queue
  (`Router::input_sender`) and device lifecycle / device-side settings / descriptor events
  into a queue of their own, handled one by one (where opening a device is awaited). So
  input is never lost and never waits behind a device being opened; clients (`ogm watch`,
  the UI's log) keep the broadcast. Both queues are unbounded: the input queue is drained
  without waiting (a lock and a few queued notifications per event), the other carries
  only rare events. A backlog of `turn` events of one control and direction is merged
  into one (steps added); press and touch events are never merged, dropped or reordered.
- **Timestamps.** Each event is stamped (tokio's monotonic clock) when the hook receives
  it, under the queue's lock. Gesture timers do not act when they run out: they queue a
  timer message under the same lock, so it is handled after every event received before
  it. Hold and double are decided on the stamps: an up stamped before the hold time is a
  press however late it is handled; an up stamped after it fires the hold (once, before
  the release) if its timer was not handled yet; a second down within the double time of
  the first up's stamp is a double. `Router::input` (tests, direct callers) stamps "now".
- **Release.** When a control's links change (link edited, page switched, device closed,
  provider down) or the router stops, the control is released before anything else is
  sent: button links that are down get an `up`, pending holds and deferred presses are
  dropped without firing; the real up that follows is ignored. `Router::release_input`
  does the same for one device or all; the core calls it for all if it ever has to fall
  back to the broadcast and that reports `Lagged`.

### 4.5 Pages

Pages are per device (`[pages."<device>"] pages = [...], current = "..."`); a device
without a valid `current` shows its first page. `actions.page` (API, CLI `ogm actions page`,
the built-in "Go to page" action) takes a page name, `next`, `previous` (both wrap) or a
number from 1, and saves the current page. Deleting a page in the UI removes its links;
renaming moves them.

### 4.6 `actions.toml`

- Written whole (comments are not kept), atomically, with `null`s stripped (TOML has
  none). Hot-reloaded: a changed file is validated and applied; an invalid one is reported
  and the router keeps what it had.
- A file that exists but cannot be read is **never overwritten**: actions are off (with a
  warning) and every change is refused with "fix or remove it first" until it reads again.
- `pages` / `bindings` tables in device files (the old model) are ignored with one warning
  per device.

### 4.7 Privilege

`actions.set` and every `extension.call` (which reaches providers) need a privileged caller. `actions.get`,
`actions.types`, `actions.autolink` and `actions.page` do not. The dummy driver's
simulated input (`sim.press`, `sim.turn`, `sim.touch`) is `requires_privilege`, since it
runs whatever is linked (commands included). Providers get the API with the owner's rights.

### 4.8 Desktop actions and the Windows service

Providers perform desktop actions through the program's `Desktop`: in the daemon on Linux
and in `ogm --direct`, in that process; on the Windows
service, through the user's `ogm agent` or the desktop app in the console session
(`AgentDesktop`). A provider that starts processes does it the same way, so they run in the
user's session.

### 4.9 Providers that change settings

Settings a provider sends (`actions.settings`, e.g. from a web page of its own) go to the router at
once and are saved. The app follows them in its draft instead of sending an older copy back on Apply.

### 4.10 Animated screens

Drivers decode `control.draw` images with `ogm_plugin_sdk::screen` (at most 8 MiB input,
4096 px sources, 500 frames, 32 MiB of decoded frames; frames shorter than `1 / max_fps`
merged) and play them with its `Player` until the next draw, a clear, or the device closes.
The built-in "Label / image" passes an animated picture through to screens that play it
(without the label) and draws a still elsewhere.

### 4.11 Providers that stop

A provider can stop by itself: a plugin library's connection closes (a proxy library whose
process died says so with `message(ctx, NULL, 0)`, docs/PLUGINS.md of ogm-sdk, §3).
`ActionProvider::stopped` resolves then (`RemoteActionProvider`: the connection closed;
linked-in providers never stop), and the router marks the provider **down**: its queued
calls are dropped and it gets nothing more (no `detached`, no `button` up, no `stop`); its
types are listed empty, as for a provider that did not start, so its instances are not
attached (they stay in the document); the screens and lights they owned are cleared /
released and their replay images forgotten; held controls are released; clients get
`ActionsChanged`. Output still arriving from it is dropped (settings for an instance of
the document are still saved).

`Router::provider_restarted(id)` brings a provider back: marked down if it is not, a fresh
queue, then `start`, `types` (within 10 s, else it stays down) and a full `attached` for
every instance with active links of a type it now has; a type it no longer lists leaves
its instances unattached. Nothing from before is replayed (screens stay blank until the
provider draws). **Nothing calls it today**: no plugin is started again while the program
runs (a dead proxy process stays dead until the daemon restarts, docs/PLUGINS.md of ogm-sdk, §6), so a
provider that went down stays down until then.

Settings a provider sends (`actions.settings`) are
saved for any instance of the document that belongs to it, attached or not, so an instance
without links keeps them across restarts.

### 4.12 Open program

`open_app` starts a program or brings its window to the front (the next window when one is
in front already). Its ports are ordinary links: `open` (auto-linked to a press), `close`
(auto-linked to a **hold**; re-point or remove it like any link), `face` (the program's icon
and name, with a short white bar below while it runs and a blue one over the whole width while it is
in front) and
`running` (a light: bright in front, dim in the back, released when it does not run; red
flash on failure).

- The program is picked from the installed ones (offered as suggestions, read again every
  minute) or given as a command line. `DesktopAction::OpenApp` / `CloseApp` and
  `DesktopQuery` do the work in the user's session (`crates/ogm-desktop/src/apps`); the
  provider asks for the state once a second, only while a screen or light shows it.
- **Runs** means it has a window: a program that closed to the tray does not run, and
  opening it starts it again (most then show their window). Closing asks every window to
  close, as its close button does; nothing is killed.
- Windows are matched by application id, `StartupWMClass` or the executable's name. A
  program that runs others (`steam steam://...`, `flatpak run`, `python3 x.py`) is not
  matched by that name; its window class can be set by hand.
- **Linux:** KDE Plasma (Wayland and X11) through a KWin script. Elsewhere windows cannot be
  listed: a program runs when its process does, opening always starts it, and closing sends
  SIGTERM. Programs start with `systemd-run --user`, so they get the session's environment
  and outlive the daemon.
- **Windows:** Start menu shortcuts, `EnumWindows`; no icons yet. Only type-checked so far,
  not run.

### 4.13 Time and date

`clock` draws the time, the date or both, in the system's time zone or a chosen one (IANA
name), 12 or 24 hours, with or without seconds. It ticks once a second while a screen shows
it and draws only when the text changed. Month and day names are English.

### 4.14 The other built-ins with a state

- **Multi action** (`sequence`): `steps` run one after the other, each with an optional
  wait after it. A step (and a toggle's state) is `{type, ...}` with the settings of that
  action type (`types::STEPS`), so it runs the same code. It runs once at a time (presses
  meanwhile are ignored), stops at the first failing step or on `stop` (auto-linked to a
  hold), and goes on when its page is hidden: a step may change the page.
- **Toggle**: `first` and `second` have a face and an action each. A press runs the action
  of the state shown, then changes; when it fails, the state stays. `switch` (hold) only
  changes, for when it got out of step. The light is on in the second state.
- **Timer / stopwatch**: wall clock time, so it goes on while hidden and while the computer
  sleeps; lost when OGM stops. A finished timer blinks (face and light) until a press; no
  sound. `more` / `less` (a dial) change the minutes until the next reset.
- **Counter**: every step of a dial counts.
- Counts and toggles are in `<data dir>/plugin-data/actions/state.json`, written a second
  after a change and when OGM stops, and forgotten when the instance is deleted.
- **Now playing**: `DesktopQuery::NowPlaying` / `PlayerArt` and `DesktopAction::Player`
  (`crates/ogm-desktop/src/media.rs`), asked once a second while shown. Linux: MPRIS; the
  player that plays, else a paused one, or the one whose name contains `player`. Covers
  given as web addresses (Spotify) are fetched with `curl`. Windows: media keys only,
  nothing is shown.
- **Device value**: a state field of an open device, read every two seconds while shown and
  followed through `StateChanged`. The readings of the connected devices are suggestions.
- **System monitor**: processor, memory, download, upload, every two seconds while shown,
  with the last minute as a graph. Network: physical interfaces (Linux), the busiest one
  (Windows).
- **Lock, sleep, log out** (`session`, `crates/ogm-desktop/src/session.rs`): logging out
  asks first on KDE and GNOME and is not supported on other Linux desktops; a screenshot
  presses the desktop's own key (Print, Win+Shift+S).

The audio mixer is a provider too (`ogm-plugin-mixer`, Linux): channel volume, mute, output
device, "move the program in front here" and a game / chat balance
([MIXER.md](https://github.com/OpenGearManager/ogm-plugin-mixer/blob/main/docs/MIXER.md) §7.4).

## 5. Done means (verified)

- Workspace tests and clippy pass, the UI builds (`docs/PLAN.md` roadmap row).
- `crates/ogm-plugins/tests/actions_e2e.rs` runs the real dummy driver (two devices), a
  simulated Stream Deck + XL, the built-in provider, the router and the core:
  a G-key-like key with press and rgb light runs a desktop action and flashes; a label/image
  on a key screen at its size; an animated GIF drawn once is played frame by frame by the
  driver and stops on unlink and on a page switch; next/previous on one device's dial with
  the value shown on another device's key, no press link; hold and double from down/up
  timing with the press deferred; a paged link taking a screen over and giving it back; a
  key group with slots on two devices; a dial turn switching pages, and the page action on the
  dial's own screen. The same with a Stream Deck's key images and strip: `e2e/` of
  ogm-plugin-streamdeck.
- `crates/ogm-core/tests/actions.rs` (fake devices, provider over the plugin protocol;
  1000 presses and a hold while a device takes 3 s to open; a provider whose connection
  closes),
  `crates/ogm-actions/src/tests.rs` (router rules), `plugins/actions/tests`.

