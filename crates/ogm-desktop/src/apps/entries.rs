// SPDX-License-Identifier: MIT
//! Installed programs on Linux: desktop entries and their icons (freedesktop.org Desktop
//! Entry and Icon Theme specifications, as far as needed here).

use std::collections::HashSet;
use std::path::{Path, PathBuf};

use base64::Engine;

/// Largest icon file sent.
const MAX_ICON: u64 = 2 * 1024 * 1024;

/// Programs that run others: windows and processes with their names say nothing.
const LAUNCHERS: [&str; 14] = [
    "flatpak",
    "snap",
    "env",
    "sh",
    "bash",
    "python",
    "python3",
    "java",
    "electron",
    "wine",
    "gtk-launch",
    "gio",
    "perl",
    "node",
];

/// Whether `program` (a file name) only runs other programs.
pub fn is_launcher(program: &str) -> bool {
    program.is_empty() || LAUNCHERS.contains(&program)
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Entry {
    pub id: String,
    pub name: String,
    /// The command, split, without field codes.
    pub argv: Vec<String>,
    pub icon: String,
    /// `StartupWMClass`.
    pub class: String,
    /// `Path`: the working directory.
    pub dir: String,
    /// Offered to the user.
    pub listed: bool,
}

impl Entry {
    /// The program's file name if it identifies the entry: `steam steam://rungameid/1` is a
    /// game, not Steam, and `flatpak run ...` is not flatpak.
    pub fn program(&self) -> Option<String> {
        let [program] = self.argv.as_slice() else {
            return None;
        };
        let name = program.rsplit('/').next().unwrap_or_default();
        (!is_launcher(name)).then(|| name.to_owned())
    }

    /// Whether a window with these names (application id, class, instance) is this
    /// program's.
    pub fn owns(&self, names: &[&str]) -> bool {
        let program = self.program();
        let mine = [
            Some(self.id.as_str()),
            Some(self.class.as_str()),
            // The class, when the entry names one, tells more than the program: installed
            // web pages run the browser.
            program.as_deref().filter(|_| self.class.is_empty()),
        ];
        mine.into_iter()
            .flatten()
            .filter(|m| !m.is_empty())
            .any(|m| names.iter().any(|n| n.eq_ignore_ascii_case(m)))
    }
}

/// Parse the `[Desktop Entry]` group of a file. `None`: no program, or a deleted one.
pub fn parse(id: &str, text: &str) -> Option<Entry> {
    let mut e = Entry {
        id: id.to_owned(),
        listed: true,
        ..Entry::default()
    };
    let mut program = true;
    let group = text
        .lines()
        .map(str::trim)
        .skip_while(|l| *l != "[Desktop Entry]")
        .skip(1)
        .take_while(|l| !l.starts_with('['));
    for (key, value) in group.filter_map(|l| l.split_once('=')) {
        let (key, value) = (key.trim_end(), value.trim_start());
        match key {
            "Type" => program = value == "Application",
            "Name" => e.name = unescape(value),
            "Exec" => e.argv = split_exec(&unescape(value)),
            "Icon" => e.icon = unescape(value),
            "StartupWMClass" => e.class = unescape(value),
            "Path" => e.dir = unescape(value),
            // Terminal programs have the terminal's window.
            "NoDisplay" | "Terminal" if value == "true" => e.listed = false,
            "Hidden" if value == "true" => return None,
            _ => {}
        }
    }
    (program && !e.name.is_empty() && !e.argv.is_empty()).then_some(e)
}

/// The escapes of string values.
fn unescape(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    let mut chars = s.chars();
    while let Some(c) = chars.next() {
        if c != '\\' {
            out.push(c);
            continue;
        }
        match chars.next() {
            Some('s') => out.push(' '),
            Some('n') => out.push('\n'),
            Some('t') => out.push('\t'),
            Some('r') => out.push('\r'),
            Some('\\') => out.push('\\'),
            Some(c) => out.extend(['\\', c]),
            None => out.push('\\'),
        }
    }
    out
}

/// Split an `Exec` value into arguments, dropping field codes (`%u`) and flatpak's file
/// forwarding marks (`@@`).
fn split_exec(exec: &str) -> Vec<String> {
    let mut args = Vec::new();
    let mut chars = exec.chars().peekable();
    loop {
        while chars.next_if(|c| c.is_whitespace()).is_some() {}
        if chars.peek().is_none() {
            return args;
        }
        let (mut arg, mut quoted, mut in_quotes) = (String::new(), false, false);
        while let Some(c) = chars.next_if(|c| in_quotes || !c.is_whitespace()) {
            match c {
                '"' => {
                    in_quotes = !in_quotes;
                    quoted = true;
                }
                '\\' if in_quotes => arg.extend(chars.next()),
                '%' => {
                    if chars.next() == Some('%') {
                        arg.push('%');
                    }
                }
                c => arg.push(c),
            }
        }
        if quoted || !(arg.is_empty() || arg.starts_with("@@")) {
            args.push(arg);
        }
    }
}

/// Data folders, the user's first. A daemon started before the desktop may lack
/// `XDG_DATA_DIRS`, so flatpak's folders are always searched.
fn data_dirs() -> Vec<PathBuf> {
    let mut dirs = Vec::new();
    let home = std::env::var_os("HOME").map(PathBuf::from);
    match std::env::var_os("XDG_DATA_HOME").filter(|d| !d.is_empty()) {
        Some(d) => dirs.push(d.into()),
        None => dirs.extend(home.iter().map(|h| h.join(".local/share"))),
    }
    dirs.extend(
        home.iter()
            .map(|h| h.join(".local/share/flatpak/exports/share")),
    );
    match std::env::var_os("XDG_DATA_DIRS").filter(|d| !d.is_empty()) {
        Some(d) => dirs.extend(std::env::split_paths(&d)),
        None => dirs.extend(["/usr/local/share", "/usr/share"].map(PathBuf::from)),
    }
    dirs.push("/var/lib/flatpak/exports/share".into());
    dirs
}

/// Every installed program, sorted by name. Blocking.
pub fn scan() -> Vec<Entry> {
    scan_in(&data_dirs())
}

fn scan_in(data_dirs: &[PathBuf]) -> Vec<Entry> {
    let mut seen = HashSet::new();
    let mut out = Vec::new();
    for dir in data_dirs {
        collect(&dir.join("applications"), "", 0, &mut |id, path| {
            // The first file with an id counts, also when it hides the program.
            if seen.insert(id.clone())
                && let Ok(bytes) = std::fs::read(path)
            {
                out.extend(parse(&id, &String::from_utf8_lossy(&bytes)));
            }
        });
    }
    out.sort_by_cached_key(|e| (e.name.to_lowercase(), e.id.clone()));
    out
}

/// Call `found` with the id and path of every entry below `dir` (`kde/foo.desktop` has the
/// id `kde-foo`).
fn collect(dir: &Path, prefix: &str, depth: u32, found: &mut dyn FnMut(String, &Path)) {
    for f in std::fs::read_dir(dir).into_iter().flatten().flatten() {
        let (path, name) = (f.path(), f.file_name());
        let Some(name) = name.to_str() else { continue };
        if let Some(id) = name.strip_suffix(".desktop") {
            found(format!("{prefix}{id}"), &path);
        } else if depth < 3 && path.is_dir() {
            collect(&path, &format!("{prefix}{name}-"), depth + 1, found);
        }
    }
}

/// The largest icon named `icon` (a name or a path) as a `data:` URI. Blocking.
pub fn icon(icon: &str) -> Option<String> {
    if icon.is_empty() {
        return None;
    }
    let path = if icon.starts_with('/') {
        PathBuf::from(icon)
    } else {
        find_icon(icon, &data_dirs(), &themes())?
    };
    let mime = match path.extension()?.to_str()? {
        "svg" => "image/svg+xml",
        "png" => "image/png",
        _ => return None,
    };
    if std::fs::metadata(&path).ok()?.len() > MAX_ICON {
        return None;
    }
    let data = base64::engine::general_purpose::STANDARD.encode(std::fs::read(&path).ok()?);
    Some(format!("data:{mime};base64,{data}"))
}

/// Icon themes to search: Plasma's, then the ones most programs are in.
fn themes() -> Vec<String> {
    let config = std::env::var_os("XDG_CONFIG_HOME")
        .map(PathBuf::from)
        .or_else(|| Some(PathBuf::from(std::env::var_os("HOME")?).join(".config")));
    let kde = config
        .and_then(|c| std::fs::read_to_string(c.join("kdeglobals")).ok())
        .and_then(|t| {
            t.lines()
                .skip_while(|l| l.trim() != "[Icons]")
                .skip(1)
                .take_while(|l| !l.starts_with('['))
                .find_map(|l| l.strip_prefix("Theme=").map(|v| v.trim().to_owned()))
        });
    kde.into_iter()
        .chain(["hicolor", "breeze", "Adwaita"].map(str::to_owned))
        .collect()
}

fn find_icon(name: &str, data_dirs: &[PathBuf], themes: &[String]) -> Option<PathBuf> {
    let files = [format!("{name}.svg"), format!("{name}.png")];
    let in_dir = |dir: &Path| files.iter().map(|f| dir.join(f)).find(|p| p.is_file());
    for theme in themes {
        let mut best: Option<(u32, PathBuf)> = None;
        for root in data_dirs.iter().map(|d| d.join("icons").join(theme)) {
            // `<size>/apps` (hicolor) or `apps/<size>` (breeze).
            let by_size = subdirs(&root).map(|(n, p)| (n, p.join("apps")));
            for (size, dir) in by_size.chain(subdirs(&root.join("apps"))) {
                let size = icon_size(&size);
                if best.as_ref().is_none_or(|(s, _)| size > *s)
                    && let Some(p) = in_dir(&dir)
                {
                    best = Some((size, p));
                }
            }
        }
        if let Some((_, p)) = best {
            return Some(p);
        }
    }
    data_dirs.iter().find_map(|d| in_dir(&d.join("pixmaps")))
}

fn subdirs(dir: &Path) -> impl Iterator<Item = (String, PathBuf)> {
    std::fs::read_dir(dir)
        .into_iter()
        .flatten()
        .flatten()
        .filter_map(|f| Some((f.file_name().into_string().ok()?, f.path())))
}

/// The pixels of an icon folder: `48x48`, `48`, `48x48@2`, `scalable`. 0: another folder.
fn icon_size(folder: &str) -> u32 {
    if folder == "scalable" {
        return u32::MAX;
    }
    let digits = folder.split(|c: char| !c.is_ascii_digit()).next();
    digits.and_then(|d| d.parse().ok()).unwrap_or(0)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_entries() {
        let e = parse(
            "org.example.Edit",
            "# c\n[Desktop Entry]\nType=Application\nName=Edit\nName[fi]=Muokkaa\n\
             Exec=/usr/bin/edit --new \"a b\\\\\"c\" %U\nIcon=edit\n\
             [Desktop Action x]\nName=Other\nExec=other\n",
        )
        .unwrap();
        assert_eq!(e.name, "Edit");
        assert_eq!(e.argv, ["/usr/bin/edit", "--new", "a b\"c"]);
        assert!(e.listed);
        let app = |rest: &str| parse("x", &format!("[Desktop Entry]\nName=X\n{rest}"));
        assert!(app("Exec=x\nHidden=true").is_none());
        assert!(app("Type=Link\nExec=x").is_none());
        assert!(!app("Exec=x\nNoDisplay=true").unwrap().listed);
        assert!(!app("Exec=x\nTerminal=true").unwrap().listed);
        assert_eq!(
            split_exec("flatpak run --file-forwarding org.x @@u %u @@ 100%%"),
            ["flatpak", "run", "--file-forwarding", "org.x", "100%"]
        );
    }

    #[test]
    fn recognises_windows() {
        let e = |id: &str, class: &str, argv: &[&str]| Entry {
            id: id.into(),
            class: class.into(),
            argv: argv.iter().map(|s| (*s).to_owned()).collect(),
            ..Entry::default()
        };
        assert!(e("org.kde.dolphin", "", &["dolphin"]).owns(&["org.kde.dolphin"]));
        assert!(e("vim-gui", "", &["/usr/bin/gvim"]).owns(&["", "Gvim"]));
        assert!(e("discord", "Discord", &["discord"]).owns(&["discord"]));
        // A game started by Steam, a web page in a browser, a wrapped program.
        assert!(!e("Game", "", &["steam", "steam://rungameid/1"]).owns(&["steam"]));
        assert!(!e("page", "crx_1", &["chromium"]).owns(&["chromium"]));
        assert!(!e("app", "", &["python3"]).owns(&["python3"]));
        assert!(!e("app", "", &["app"]).owns(&["", ""]));
    }

    #[test]
    fn finds_programs_and_icons() {
        let base = std::env::temp_dir().join(format!("ogm-entries-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&base);
        let (user, system) = (base.join("user"), base.join("system"));
        let write = |p: PathBuf, s: &str| {
            std::fs::create_dir_all(p.parent().unwrap()).unwrap();
            std::fs::write(p, s).unwrap();
        };
        let entry = |n: &str| format!("[Desktop Entry]\nType=Application\nName={n}\nExec=x\n");
        write(system.join("applications/a.desktop"), &entry("Zed"));
        write(system.join("applications/kde/b.desktop"), &entry("alpha"));
        write(system.join("applications/c.desktop"), &entry("Gone"));
        write(
            user.join("applications/c.desktop"),
            "[Desktop Entry]\nHidden=true\n",
        );
        let dirs = [user, system.clone()];
        let ids: Vec<String> = scan_in(&dirs).into_iter().map(|e| e.id).collect();
        assert_eq!(ids, ["kde-b", "a"]);

        for size in ["16x16", "128x128", "48x48"] {
            write(system.join(format!("icons/hicolor/{size}/apps/a.png")), "");
        }
        let themes = ["missing".to_owned(), "hicolor".to_owned()];
        let found = find_icon("a", &dirs, &themes).unwrap();
        assert!(found.ends_with("128x128/apps/a.png"), "{found:?}");
        assert_eq!(find_icon("b", &dirs, &themes), None);
        let _ = std::fs::remove_dir_all(&base);
    }
}
