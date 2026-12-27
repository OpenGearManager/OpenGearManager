# Installing plugins

OGM comes without plugins for devices; only the built-in actions are part of it. You choose the
plugins you need in the app (Plugins, "Get plugins") or with `ogm plugin`. This page says how to do
that, what trusting a plugin means, and how it works inside.

- How plugins are written: [PLUGINS.md](https://github.com/OpenGearManager/ogm-sdk/blob/main/docs/PLUGINS.md) of ogm-sdk
- How they are released, and `ogm-plugin.json`: [RELEASES.md](https://github.com/OpenGearManager/ogm-sdk/blob/main/docs/RELEASES.md) of ogm-sdk
- The list of plugins, and how to get into it: [ogm-plugin-index](https://github.com/OpenGearManager/ogm-plugin-index)

## 1. For users

| In the app | On the command line |
|---|---|
| Plugins, "Installed" | `ogm plugin list` |
| "Get plugins" | `ogm plugin available` |
| Install | `ogm plugin install logitech` |
| "Add a repository…" | `ogm plugin install https://github.com/somebody/ogm-plugin-lamp`, or `ogm plugin sources add …` to only have it in the list |
| – | `ogm plugin install --file libogm_plugin_lamp.so`: a library on the daemon's machine |
| "Install them and restart the service" | `ogm plugin install --missing --restart`: what you have settings for |
| "Look now" | `ogm plugin update` |
| "Update to …" | `ogm plugin update logitech`, or `--all` |
| "Back to …" | `ogm plugin rollback logitech` |
| Remove… | `ogm plugin remove logitech`; settings stay |
| Remove, under "Repositories you added" | `ogm plugin sources remove …`; an installed plugin stays |
| "Look for new versions once a day" | `ogm plugin checks on`, `off` |
| "Restart the service" | `ogm daemon restart` |

**Changes take effect when the service starts again.** Until then the versions run that ran before.
OGM offers the restart; it does not do it by itself, as your devices are let go for a moment.

**Updates are only shown.** OGM never installs one by itself, neither of a plugin nor its own. If
OGM came from a package, its own updates come through the package manager, and OGM does not look for
them. Plugins you installed are yours, not the package's: update them in OGM.

**Which copy counts.** Your own plugin folder (`~/.local/share/ogm/plugins`, on Windows
`%APPDATA%\ogm\data\plugins`) comes before the system's (`/usr/lib/opengearmanager/plugins`), also
if the version there is newer. OGM says so when a copy hides another. It never changes the system's
folder, nor a file that somebody copied into yours: remove that by hand before you install the same
plugin.

**Plugins that are in no list**, such as one you built yourself, cannot be offered when they are
gone. If you have settings for one, OGM says so, and you install it from its repository or file.

**Files for an administrator.** The NVIDIA plugin has a helper that runs as root, for power limit,
clock offsets and fans. OGM does not run as root and installs the plugin without it: monitoring
works, tuning does not. It downloads and checks the helper, and shows the commands that put it into
place. The same goes for access to devices (udev rules), which the Arch package brings for every
plugin in OpenGearManager's list; for others OGM shows a command.

**Where OGM runs as root or as the Windows service**, it only loads plugins from the program's own
folder, since otherwise any user could run code as administrator. Nothing can be installed from the
app there: an administrator copies the libraries (packaging/README.md).

## 2. Trust

A plugin is a program. It runs inside the service and can do everything that you can on that
computer: read and change your files, start programs, use the network. There is no sandbox.

- **Plugins of OpenGearManager** are those in repositories of our organization on GitHub. They are
  installed without a question. You trust us and GitHub as you do for OGM itself.
- **Everything else**, also if it is in our list, is installed only after you were told whose it is
  and said that you trust it. Being in the list means that somebody looked at the entry, not that
  we checked the program.
- **The checksum** in a release shows that the download is complete. Whoever can change the file in
  a release can change the checksum too. Nothing is signed.
- **Who can log in to the browser version** can install plugins, from any address. They could run
  commands before too (README): its password is worth a shell.

**What is sent.** Plain requests for files, with `User-Agent: OpenGearManager` and nothing else about
you, your devices or your version. They go to GitHub for our list, for the repositories of the
plugins you installed and for OGM's own release, and to the addresses you added. As with any
download, the servers see your IP address and which file you ask for. It happens when you open the
app and the last look is more than a day ago, or when you ask for it. The service does nothing on
its own. "Look for new versions once a day" turns the first off.

Which device needs which plugin is decided on your computer: the list has the USB ids.

## 3. Addresses

| Given | Used |
|---|---|
| `https://github.com/<owner>/<repository>`, also without `https://`, with `.git`, `www.` or a slash at the end | `…/releases/latest/download/ogm-plugin.json`, then the files of that very version, `…/releases/download/v<version>/<asset>` |
| any other `https://` address of a folder | `<address>/ogm-plugin.json` and `<address>/<asset>` |

The second form is for people who do not use GitHub: put the files of a release on a web server.
Not accepted: `http://` and other schemes, user names or passwords in the address, `?` and `#`.
GitHub's API is not used, as it allows few requests without an account.

## 4. What happens inside

The daemon does all of it (crate `ogm-store`), so the app, the browser version and the command line
are the same. `ogm --direct` can only look.

**Install.** Only one at a time.

1. Read `ogm-plugin.json` (256 KB at most). Refuse another format, plugin interface or platform; an
   id other than the list's; ids of OGM itself; names that are not plain file names; more than 16
   extra files, 256 MB in one or 512 MB together.
2. Check who it is from. Without the user's consent, which has to name the repository, only
   OpenGearManager's are installed. A plugin that is installed from another source has to be
   removed first, so that no source can take over the plugin of another.
3. Download into `plugin-store/staging`. A file must have the size and SHA-256 that the description
   gives; it is cut off when it gets longer.
4. Try the library out in a process of its own (`ogmd --describe-plugin`): it must load on this
   system and be the plugin and version that it was said to be. This runs code of the plugin,
   which is why it comes after 2. It is not a sandbox.
5. Move the files into the plugin folder, with a journal: after a crash in between, the next start
   goes back to what there was. The old version is kept, one of each plugin.

**Redirects** are followed five times at most and only to `https://`. Certificates are checked
against Mozilla's list, which is built in; the system's own certificates are not used, so a proxy
that opens TLS connections does not work.

**Restart.** Libraries are never unloaded (PLUGINS.md), so a change needs a new process. After
`restart` the daemon lets its devices go, as when it is stopped, and starts its program again: on
Linux in the same process, so systemd notices nothing. The Windows service cannot do that; nothing
can be installed there either.

**Files** in the data folder (`ogm paths`):

| | |
|---|---|
| `plugins/` | Your plugin folder |
| `plugin-store/installed.json` | What OGM installed, from where, with checksums; and what you do not want to be offered |
| `plugin-store/kept/` | The previous version of each plugin |
| `plugin-store/system/<id>/` | Files for an administrator |
| `plugin-store/cache.json` | The list and the versions as last seen |

**Settings** in `ogm.toml`:

```toml
[plugins]
sources = ["https://github.com/somebody/ogm-plugin-lamp"]   # repositories you added

[updates]
check = false      # default: true
```

OGM writes them only when you change something. An `ogmd` from before 2026-12-27 does not know them
and does not start with them: take them out before you go back to one.

**For who builds packages:** set `OGM_PACKAGE_MANAGER`, for example to `pacman`, while compiling
`ogm-daemon` and `ogm-cli`. OGM then says that updates come from there.

## 5. For clients

The service `ogm.plugins` answers `extension.call` (`{"extension": "ogm.plugins", "method": …,
"params": …}`). Its types and methods are the crate `ogm-store-api`. It is there when `state`
answers; older daemons say that they do not know the extension.

| Method | |
|---|---|
| `state` | Everything there is to show. Asks no server |
| `check` `{force}` | The same, after looking for new versions if that is due or forced |
| `inspect` `{repository}` | What an address offers |
| `install` | `{"listed": {id, trust?}}`, `{"repository": {repository, trust?}}` or `{"file": {path}}` |
| `update`, `rollback`, `remove`, `dismiss` `{id}` | `dismiss`: do not offer it again |
| `source.add`, `source.remove` `{repository}` | |
| `set_checks` `{enabled}` | |
| `restart` | |

They are privileged as every `extension.call` is: on Linux only the daemon's own user can reach the
socket, on Windows it takes an administrator or the user at the console. Plugins cannot call them.
`ogm-web` passes them on for logged-in sessions only and logs each change with what it is about.

## 6. The list

`index.json` of [ogm-plugin-index](https://github.com/OpenGearManager/ogm-plugin-index), read from
its `main` branch. `crates/ogm-store/data/index.json` is a copy that is built in for when there is
no network, and for the udev rules; copy it from there before a release of OGM.

An entry with something wrong is left out and the others stay. A list with a higher `format` is not
used: the built-in one is, or the last one that was understood.
