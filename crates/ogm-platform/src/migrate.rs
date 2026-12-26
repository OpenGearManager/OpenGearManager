// SPDX-License-Identifier: MIT
//! Settings and data from before the rename: until 2026-12-26 OGM was called
//! OpenPeripheralsManager (`opm`), and so were its folders. The first program that needs
//! them (the daemon, the CLI with a core of its own, `ogm-web`) moves them once.
//!
//! - The configuration and data folders are renamed, whole, so permissions stay; on another
//!   file system they are copied beside the target first and the old ones removed last.
//! - `opm.toml` becomes `ogm.toml`, and files that name the old folders get the new ones.
//! - Folders of the new name that have something in them are never touched.
//! - What cannot be moved is an error, and everything is where it was. Programs end then
//!   instead of starting without settings: that would make a new folder, and the old one
//!   would never be moved.
//!
//! Compatibility with OpenPeripheralsManager: to be removed when nobody upgrades from it.

use std::fs;
use std::io::{self, ErrorKind};
use std::path::{Path, PathBuf};

use crate::{Endpoint, Paths, Scope, env};

const FORMER_NAME: &str = "opm";
const FORMER_CONFIG: &str = "opm.toml";
/// Sound outputs the SteelSeries plugin makes, which settings can name.
const RENAMED_OUTPUTS: [(&str, &str); 2] = [
    ("\"opm_game\"", "\"ogm_game\""),
    ("\"opm_chat\"", "\"ogm_chat\""),
];

/// What was done, to be logged.
#[derive(Debug, Default, PartialEq, Eq)]
pub struct Report {
    /// One line, if something was moved.
    pub moved: Option<String>,
    pub warnings: Vec<String>,
}

/// Which folders a program uses.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Uses {
    /// The configuration only (`ogm-web`).
    Config,
    ConfigAndData,
}

/// Moves the folders of OpenPeripheralsManager to `paths`, which [`Paths::new`] gave for
/// `scope`. Does nothing if there are none. A folder that a variable chooses
/// (`OGM_CONFIG_DIR`, `OGM_DATA_DIR`) is used as it is; the main file in it gets its name.
pub fn migrate(scope: Scope, paths: &Paths, uses: Uses) -> io::Result<Report> {
    let old = Paths::standard(scope, FORMER_NAME)?;
    let mut pairs = Vec::new();
    if env::var_os("OGM_CONFIG_DIR").is_none() {
        pairs.push((old.config_dir.clone(), paths.config_dir.clone()));
    }
    if uses == Uses::ConfigAndData
        && env::var_os("OGM_DATA_DIR").is_none()
        && old.data_dir != old.config_dir
    {
        pairs.push((old.data_dir.clone(), paths.data_dir.clone()));
    }
    let endpoint = if cfg!(windows) {
        Endpoint::Pipe(match scope {
            Scope::System => FORMER_NAME.into(),
            Scope::User => {
                let user = std::env::var("USERNAME").unwrap_or_else(|_| "user".into());
                format!("{FORMER_NAME}-{user}")
            }
        })
    } else {
        Endpoint::Path(old.runtime_dir.join("opm.sock"))
    };
    migrate_from(&pairs, &endpoint, paths)
}

/// `pairs`: the folders to move, and where to. `endpoint`: where the former daemon listens.
fn migrate_from(
    pairs: &[(PathBuf, PathBuf)],
    endpoint: &Endpoint,
    new: &Paths,
) -> io::Result<Report> {
    let main = (new.config_dir.join(FORMER_CONFIG), new.main_config());
    let needed = || -> io::Result<bool> {
        for (from, _) in pairs {
            if has_data(from)? {
                return Ok(true);
            }
        }
        exists(&main.0)
    };
    if !needed()? {
        return Ok(Report::default());
    }
    // Two programs can start at once. The second one waits and finds the work done.
    let mut report = Report::default();
    let _lock = match lock(pairs.first().map_or(&new.config_dir, |(from, _)| from)) {
        Ok(lock) => Some(lock),
        // Some network file systems have no locks. Renaming is still safe without one.
        Err(e) => {
            report.warnings.push(format!(
                "moving the settings of OpenPeripheralsManager without a lock: {e}"
            ));
            None
        }
    };
    let mut todo = Vec::new();
    for (from, to) in pairs {
        // The data folder can be inside of the configuration folder and comes with it.
        let inside = todo.iter().any(|(outer, _)| from.starts_with(outer));
        if inside || !has_data(from)? {
            continue;
        }
        if has_data(to)? {
            report.warnings.push(format!(
                "{} is from OpenPeripheralsManager and is not used, because {} exists too. \
                 Remove the one you do not need",
                from.display(),
                to.display()
            ));
            continue;
        }
        todo.push((from.clone(), to.clone()));
    }
    if let Some((from, _)) = todo.first()
        && listens(endpoint)
    {
        return Err(io::Error::new(
            ErrorKind::ResourceBusy,
            format!(
                "the daemon of OpenPeripheralsManager (opmd) still runs and uses {}. Stop it \
                 and start this again (Linux: systemctl --user stop opm.service; Windows: \
                 sc stop opm)",
                from.display()
            ),
        ));
    }

    let mut done: Vec<Moved> = Vec::new();
    let result = todo.iter().try_for_each(|(from, to)| {
        done.push(move_folder(from, to).map_err(|e| failed(from, to, &e))?);
        Ok(())
    });
    let result = result.and_then(|()| rename_main(&main, &mut report));
    if let Err(e) = &result {
        let mut text = e.to_string();
        for moved in done.iter().rev() {
            if let Err(e) = moved.undo() {
                text += &format!(
                    ". Moving {} back failed too: {e}. Your settings are in {}",
                    moved.from.display(),
                    moved.to.display()
                );
            }
        }
        return Err(io::Error::new(e.kind(), text));
    }
    for moved in &done {
        if let Err(e) = moved.finish() {
            report.warnings.push(format!(
                "{} was copied to {}, but cannot be removed: {e}. It is not used any more",
                moved.from.display(),
                moved.to.display()
            ));
        }
    }
    // Also when an earlier start was stopped before this.
    if !done.is_empty() || result.is_ok_and(|renamed| renamed) {
        let gone = pairs.iter().filter(|(from, _)| !from.exists());
        report.warnings.extend(adapt(gone, new));
    }
    if done.is_empty() {
        return Ok(report);
    }
    let list: Vec<String> = done
        .iter()
        .map(|m| format!("{} to {}", m.from.display(), m.to.display()))
        .collect();
    report.moved = Some(format!(
        "OpenPeripheralsManager is called OpenGearManager now: moved {}",
        list.join(" and ")
    ));
    Ok(report)
}

fn failed(from: &Path, to: &Path, e: &io::Error) -> io::Error {
    io::Error::new(
        e.kind(),
        format!(
            "cannot move the settings of OpenPeripheralsManager from {} to {}: {e}. Nothing \
             was changed. Move the folder yourself, or remove what is in the way, and start \
             this again",
            from.display(),
            to.display()
        ),
    )
}

fn exists(path: &Path) -> io::Result<bool> {
    match path.symlink_metadata() {
        Ok(_) => Ok(true),
        Err(e) if e.kind() == ErrorKind::NotFound => Ok(false),
        Err(e) => Err(at(path, &e)),
    }
}

fn at(path: &Path, e: &io::Error) -> io::Error {
    io::Error::new(e.kind(), format!("{}: {e}", path.display()))
}

/// Whether there is a folder with something in it.
fn has_data(folder: &Path) -> io::Result<bool> {
    match fs::read_dir(folder) {
        Ok(mut entries) => Ok(entries.next().is_some()),
        Err(e) if matches!(e.kind(), ErrorKind::NotFound | ErrorKind::NotADirectory) => Ok(false),
        Err(e) => Err(at(folder, &e)),
    }
}

/// Whether it was renamed.
fn rename_main((from, to): &(PathBuf, PathBuf), report: &mut Report) -> io::Result<bool> {
    if !exists(from)? {
        return Ok(false);
    }
    if exists(to)? {
        report.warnings.push(format!(
            "{} is not read: {} is",
            from.display(),
            to.display()
        ));
        return Ok(false);
    }
    fs::rename(from, to).map_err(|e| failed(from, to, &e))?;
    Ok(true)
}

/// Whether the former daemon runs. Its files must not be moved away under it.
fn listens(endpoint: &Endpoint) -> bool {
    match endpoint {
        #[cfg(unix)]
        Endpoint::Path(path) => std::os::unix::net::UnixStream::connect(path).is_ok(),
        #[cfg(windows)]
        Endpoint::Pipe(name) => {
            const ERROR_PIPE_BUSY: i32 = 231;
            const ERROR_ACCESS_DENIED: i32 = 5;
            match fs::File::open(format!(r"\\.\pipe\{name}")) {
                Ok(_) => true,
                Err(e) => matches!(
                    e.raw_os_error(),
                    Some(ERROR_PIPE_BUSY | ERROR_ACCESS_DENIED)
                ),
            }
        }
        #[allow(unreachable_patterns)]
        _ => false,
    }
}

// ---- one folder

struct Moved {
    from: PathBuf,
    to: PathBuf,
    /// The old folder is still there, until [`Moved::finish`].
    copied: bool,
}

/// `to` has nothing in it. An error leaves `from` as it was.
fn move_folder(from: &Path, to: &Path) -> io::Result<Moved> {
    if let Some(parent) = to.parent() {
        fs::create_dir_all(parent)?;
    }
    // Fails if it has something in it after all.
    match fs::remove_dir(to) {
        Err(e) if e.kind() != ErrorKind::NotFound => return Err(at(to, &e)),
        _ => {}
    }
    let copied = match fs::rename(from, to) {
        Ok(()) => false,
        // Another file system, or the folder is where one is mounted.
        Err(e)
            if matches!(
                e.kind(),
                ErrorKind::CrossesDevices | ErrorKind::ResourceBusy
            ) =>
        {
            copy_folder(from, to)?;
            true
        }
        Err(e) => return Err(e),
    };
    Ok(Moved {
        from: from.into(),
        to: to.into(),
        copied,
    })
}

/// `to` is there completely or not at all.
fn copy_folder(from: &Path, to: &Path) -> io::Result<()> {
    let name = to.file_name().unwrap_or_default().to_string_lossy();
    let part = to.with_file_name(format!(".{name}.moving-{}", std::process::id()));
    let result = copy_tree(from, &part).and_then(|()| fs::rename(&part, to));
    if result.is_err() {
        let _ = fs::remove_dir_all(&part);
    }
    result
}

impl Moved {
    fn undo(&self) -> io::Result<()> {
        if self.copied {
            fs::remove_dir_all(&self.to)
        } else {
            fs::rename(&self.to, &self.from)
        }
    }

    fn finish(&self) -> io::Result<()> {
        if self.copied {
            for entry in fs::read_dir(&self.from)? {
                let entry = entry?;
                if entry.file_type()?.is_dir() {
                    fs::remove_dir_all(entry.path())?;
                } else {
                    fs::remove_file(entry.path())?;
                }
            }
            // Stays, empty, if a file system is mounted there.
            let _ = fs::remove_dir(&self.from);
        }
        // Windows: `%APPDATA%\opm`, which had both folders.
        if let Some(parent) = self.from.parent()
            && parent.file_name().is_some_and(|name| name == FORMER_NAME)
        {
            let _ = fs::remove_dir(parent);
        }
        Ok(())
    }
}

/// Copies a folder that is not there yet, with the permissions of everything in it. Nobody
/// else can look into it before it is complete. Leaves out sockets and the like.
pub fn copy_tree(from: &Path, to: &Path) -> io::Result<()> {
    #[cfg_attr(not(unix), allow(unused_mut))]
    let mut builder = fs::DirBuilder::new();
    #[cfg(unix)]
    std::os::unix::fs::DirBuilderExt::mode(&mut builder, 0o700);
    builder.create(to)?;
    for entry in fs::read_dir(from)? {
        let entry = entry?;
        let (source, target) = (entry.path(), to.join(entry.file_name()));
        let kind = entry.file_type()?;
        if kind.is_dir() {
            copy_tree(&source, &target)?;
        } else if kind.is_file() {
            fs::copy(&source, &target).map_err(|e| at(&source, &e))?;
            // The original is removed soon.
            fs::File::open(&target)?.sync_all().or_else(|e| {
                // Windows only does this for files open for writing.
                if cfg!(windows) { Ok(()) } else { Err(e) }
            })?;
        } else if kind.is_symlink() {
            copy_link(&source, &target)?;
        }
    }
    fs::set_permissions(to, fs::metadata(from)?.permissions())
}

#[cfg(unix)]
fn copy_link(from: &Path, to: &Path) -> io::Result<()> {
    std::os::unix::fs::symlink(fs::read_link(from)?, to)
}

#[cfg(windows)]
fn copy_link(from: &Path, to: &Path) -> io::Result<()> {
    use std::os::windows::fs::{symlink_dir, symlink_file};
    let target = fs::read_link(from)?;
    if from.is_dir() {
        symlink_dir(target, to)
    } else {
        symlink_file(target, to)
    }
}

#[cfg(not(any(unix, windows)))]
fn copy_link(_: &Path, _: &Path) -> io::Result<()> {
    Err(ErrorKind::Unsupported.into())
}

// ---- the lock

/// Held until dropped. Waits for another process that has it.
#[cfg(unix)]
#[allow(unsafe_code)] // libc call
fn lock(folder: &Path) -> io::Result<fs::File> {
    use std::os::fd::AsRawFd as _;
    // The folder above: it stays where it is, and no file is left behind.
    let above = folder.parent().unwrap_or(folder);
    let file = fs::File::open(above).map_err(|e| at(above, &e))?;
    loop {
        // SAFETY: a valid descriptor, open during the call.
        if unsafe { libc::flock(file.as_raw_fd(), libc::LOCK_EX) } == 0 {
            return Ok(file);
        }
        let e = io::Error::last_os_error();
        if e.kind() != ErrorKind::Interrupted {
            return Err(at(above, &e));
        }
    }
}

#[cfg(windows)]
fn lock(folder: &Path) -> io::Result<fs::File> {
    use std::os::windows::fs::OpenOptionsExt as _;
    const FILE_FLAG_DELETE_ON_CLOSE: u32 = 0x0400_0000;
    const ERROR_ACCESS_DENIED: i32 = 5;
    const ERROR_SHARING_VIOLATION: i32 = 32;
    // Not in `%APPDATA%\opm`, which is removed.
    let above = folder.ancestors().nth(2).unwrap_or(folder);
    let path = above.join("ogm-moving.lock");
    let mut options = fs::OpenOptions::new();
    options.write(true).create(true).truncate(false);
    options
        .share_mode(0)
        .custom_flags(FILE_FLAG_DELETE_ON_CLOSE);
    for _ in 0..600 {
        match options.open(&path) {
            Err(e)
                if matches!(
                    e.raw_os_error(),
                    Some(ERROR_SHARING_VIOLATION | ERROR_ACCESS_DENIED)
                ) => {}
            other => return other.map_err(|e| at(&path, &e)),
        }
        std::thread::sleep(std::time::Duration::from_millis(50));
    }
    Err(at(&path, &ErrorKind::TimedOut.into()))
}

#[cfg(not(any(unix, windows)))]
fn lock(_: &Path) -> io::Result<fs::File> {
    Err(ErrorKind::Unsupported.into())
}

// ---- files that name the old folders

/// Writes the new folders (`moved`: from where to where) into the settings that name the old ones: `plugins.dirs`, HRIR
/// files of the mixer, folders of linked plugins, commands of actions. Failures
/// are warnings: the settings are there, one path in them is wrong.
fn adapt<'a>(moved: impl Iterator<Item = &'a (PathBuf, PathBuf)>, new: &Paths) -> Vec<String> {
    let home = directories::BaseDirs::new().map(|dirs| dirs.home_dir().to_owned());
    let mut names = Vec::new();
    for (from, to) in moved {
        let (Some(old), Some(new)) = (from.to_str(), to.to_str()) else {
            continue;
        };
        names.push((old.to_owned(), new.to_owned()));
        // As in the strings of TOML and JSON.
        if old.contains('\\') {
            names.push((old.replace('\\', r"\\"), new.replace('\\', r"\\")));
        }
        let short = |path: &Path| {
            let path = path.strip_prefix(home.as_deref()?).ok()?;
            Some(format!("~/{}", path.to_str()?))
        };
        if let (Some(old), Some(new)) = (short(from), short(to))
            && cfg!(unix)
        {
            names.push((old, new));
        }
    }
    let mut files = Vec::new();
    find(&new.config_dir, &["toml"], &mut files);
    let of_config = files.len();
    find(
        &new.data_dir.join("plugin-data"),
        &["toml", "json"],
        &mut files,
    );
    let mut warnings = Vec::new();
    for (n, file) in files.iter().enumerate() {
        let result = fs::read_to_string(file).and_then(|text| {
            let mut changed = replace_folders(&text, &names);
            if n < of_config {
                for (old, new) in RENAMED_OUTPUTS {
                    changed = changed.replace(old, new);
                }
            }
            if changed == text {
                return Ok(());
            }
            overwrite(file, &changed)
        });
        match result {
            // Not a text, so nothing of ours.
            Err(e) if e.kind() == ErrorKind::InvalidData => {}
            Err(e) => warnings.push(format!(
                "{}: may still name a folder of OpenPeripheralsManager: {e}",
                file.display()
            )),
            Ok(()) => {}
        }
    }
    warnings
}

/// Files with one of these extensions. Not in links, nor in folders with an extension of their
/// own: such bundles in a plugin's data are programs of others.
fn find(folder: &Path, extensions: &[&str], files: &mut Vec<PathBuf>) {
    for entry in fs::read_dir(folder).into_iter().flatten().flatten() {
        let path = entry.path();
        let extension = path.extension().and_then(|e| e.to_str()).unwrap_or("");
        let Ok(kind) = entry.file_type() else {
            continue;
        };
        if kind.is_dir() && extension.is_empty() {
            find(&path, extensions, files);
        } else if kind.is_file() && extensions.contains(&extension) {
            files.push(path);
        }
    }
}

/// Replaces whole paths and paths of what is in the folders.
fn replace_folders(text: &str, names: &[(String, String)]) -> String {
    let part_of_name = |c: char| c.is_alphanumeric() || matches!(c, '.' | '_' | '-');
    let mut text = text.to_owned();
    for (old, new) in names {
        let mut result = String::with_capacity(text.len());
        let mut rest = text.as_str();
        while let Some(at) = rest.find(old.as_str()) {
            let (before, after) = (&rest[..at], &rest[at + old.len()..]);
            result.push_str(before);
            let whole = !result.ends_with(part_of_name) && !after.starts_with(part_of_name);
            result.push_str(if whole { new } else { old });
            rest = after;
        }
        result.push_str(rest);
        text = result;
    }
    text
}

/// Never there half-written; keeps the permissions.
fn overwrite(file: &Path, text: &str) -> io::Result<()> {
    use io::Write as _;
    let mut name = file.as_os_str().to_owned();
    name.push(".moving");
    let part = PathBuf::from(name);
    let mut options = fs::OpenOptions::new();
    options.write(true).create_new(true);
    #[cfg(unix)]
    std::os::unix::fs::OpenOptionsExt::mode(&mut options, 0o600);
    let result = options.open(&part).and_then(|mut target| {
        target.write_all(text.as_bytes())?;
        target.sync_all()?;
        fs::set_permissions(&part, fs::metadata(file)?.permissions())?;
        fs::rename(&part, file)
    });
    if result.is_err() {
        let _ = fs::remove_file(&part);
    }
    result
}

#[cfg(all(test, unix))]
mod tests {
    use std::os::unix::fs::{MetadataExt as _, PermissionsExt as _};

    use super::*;

    /// A home of the test's own, removed at the end.
    struct Home(PathBuf);

    impl Home {
        fn new(name: &str) -> Self {
            Self::at(&std::env::temp_dir(), name)
        }

        fn at(folder: &Path, name: &str) -> Self {
            let dir = folder.join(format!("ogm-migrate-{name}-{}", std::process::id()));
            let _ = fs::remove_dir_all(&dir);
            fs::create_dir_all(&dir).unwrap();
            Self(dir)
        }

        fn paths(&self, name: &str) -> Paths {
            Paths {
                config_dir: self.0.join(".config").join(name),
                data_dir: self.0.join(".local/share").join(name),
                runtime_dir: self.0.join("run").join(name),
            }
        }

        fn old(&self) -> Paths {
            self.paths("opm")
        }

        fn new_paths(&self) -> Paths {
            self.paths("ogm")
        }

        /// What an installation has.
        fn fill(&self) {
            let old = self.old();
            let data = old.data_dir.display().to_string();
            for (path, mode, text) in [
                (
                    old.config_dir.join("opm.toml"),
                    0o644,
                    format!("# mine\n[plugins]\ndirs = [\"{data}/more\", \"/opt/opm\"]\n"),
                ),
                (
                    old.config_dir.join("actions.toml"),
                    0o644,
                    format!("command = \"cat {data}/x {data}-other/x\"\n"),
                ),
                (
                    old.config_dir.join("devices/a_b_1.toml"),
                    0o640,
                    "dpi = 800\n".into(),
                ),
                (
                    old.config_dir.join("plugins/mixer/mixer.toml"),
                    0o644,
                    format!(
                        "hrir = \"{data}/plugin-data/mixer/hrir/a.sofa\"\ndevice = \"opm_game\"\n"
                    ),
                ),
                (
                    old.config_dir.join("web-password"),
                    0o600,
                    "$argon2id$x\n".into(),
                ),
                (
                    old.config_dir.join("web-proxy-secret"),
                    0o600,
                    "secret\n".into(),
                ),
                (
                    old.data_dir.join("plugin-data/kit/installed/links.json"),
                    0o644,
                    format!("{{\"com.x\": \"{data}/dev/com.x.bundle\"}}"),
                ),
                (
                    old.data_dir
                        .join("plugin-data/kit/installed/state/com.x.json"),
                    0o600,
                    format!("{{\"token\": 1, \"file\": \"{data}/f\"}}"),
                ),
                (
                    old.data_dir.join("plugin-data/s/x.bundle/manifest.json"),
                    0o644,
                    format!("\"{data}/f\""),
                ),
                (
                    old.data_dir.join("plugins/libopm_plugin_theirs.so"),
                    0o755,
                    "library".into(),
                ),
            ] {
                fs::create_dir_all(path.parent().unwrap()).unwrap();
                fs::write(&path, text).unwrap();
                fs::set_permissions(&path, fs::Permissions::from_mode(mode)).unwrap();
            }
            fs::set_permissions(&old.config_dir, fs::Permissions::from_mode(0o700)).unwrap();
        }

        fn run(&self) -> io::Result<Report> {
            let old = self.old();
            let endpoint = Endpoint::Path(old.runtime_dir.join("opm.sock"));
            let new = self.new_paths();
            let pairs = [
                (old.config_dir, new.config_dir.clone()),
                (old.data_dir, new.data_dir.clone()),
            ];
            migrate_from(&pairs, &endpoint, &new)
        }

        /// Everything is in the new folders and nothing in the old ones.
        fn check_moved(&self) {
            let (old, new) = (self.old(), self.new_paths());
            assert!(!old.config_dir.exists() && !old.data_dir.exists());
            let mode = |path: PathBuf| fs::metadata(path).unwrap().mode() & 0o777;
            let read = |path: PathBuf| fs::read_to_string(path).unwrap();
            let data = new.data_dir.display();
            let main = read(new.main_config());
            assert_eq!(
                main,
                format!("# mine\n[plugins]\ndirs = [\"{data}/more\", \"/opt/opm\"]\n")
            );
            assert!(!new.config_dir.join("opm.toml").exists());
            assert_eq!(mode(new.config_dir.clone()), 0o700);
            assert_eq!(mode(new.config_dir.join("devices/a_b_1.toml")), 0o640);
            for secret in ["web-password", "web-proxy-secret"] {
                assert_eq!(mode(new.config_dir.join(secret)), 0o600, "{secret}");
            }
            // A longer name is another folder.
            let other = self.old().data_dir;
            assert_eq!(
                read(new.config_dir.join("actions.toml")),
                format!("command = \"cat {data}/x {}-other/x\"\n", other.display())
            );
            assert_eq!(
                read(new.config_dir.join("plugins/mixer/mixer.toml")),
                format!("hrir = \"{data}/plugin-data/mixer/hrir/a.sofa\"\ndevice = \"ogm_game\"\n")
            );
            let kit = new.data_dir.join("plugin-data/kit/installed");
            assert_eq!(
                read(kit.join("links.json")),
                format!("{{\"com.x\": \"{data}/dev/com.x.bundle\"}}")
            );
            assert!(read(kit.join("state/com.x.json")).contains(&format!("{data}/f")));
            assert_eq!(mode(kit.join("state/com.x.json")), 0o600);
            // Not ours to change.
            let theirs = new.data_dir.join("plugin-data/s/x.bundle/manifest.json");
            assert!(read(theirs).contains(&other.display().to_string()));
            assert_eq!(
                mode(new.data_dir.join("plugins/libopm_plugin_theirs.so")),
                0o755
            );
            // Nothing left over beside them.
            for folder in [".config", ".local/share"] {
                assert_eq!(fs::read_dir(self.0.join(folder)).unwrap().count(), 1);
            }
        }

        /// The old folders are as [`Home::fill`] made them.
        fn check_untouched(&self) {
            let old = self.old();
            let main = fs::read_to_string(old.config_dir.join("opm.toml")).unwrap();
            assert!(main.contains(&format!("{}/more", old.data_dir.display())));
            assert!(old.config_dir.join("web-password").exists());
            assert!(
                old.data_dir
                    .join("plugins/libopm_plugin_theirs.so")
                    .exists()
            );
        }
    }

    impl Drop for Home {
        fn drop(&mut self) {
            for folder in [".config", ".config/opm", ".local/share"] {
                let folder = self.0.join(folder);
                let _ = fs::set_permissions(folder, fs::Permissions::from_mode(0o700));
            }
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    fn is_root() -> bool {
        crate::privilege::is_root()
    }

    #[test]
    fn a_fresh_installation() {
        let home = Home::new("fresh");
        assert_eq!(home.run().unwrap(), Report::default());
        assert_eq!(fs::read_dir(&home.0).unwrap().count(), 0, "made nothing");
        // Empty folders are nothing either.
        fs::create_dir_all(home.old().config_dir).unwrap();
        assert_eq!(home.run().unwrap(), Report::default());
        assert!(!home.new_paths().config_dir.exists());
    }

    #[test]
    fn only_the_old_folders() {
        let home = Home::new("old");
        home.fill();
        // An empty new folder is not in the way.
        fs::create_dir_all(home.new_paths().config_dir).unwrap();
        let report = home.run().unwrap();
        assert!(report.warnings.is_empty(), "{report:?}");
        let line = report.moved.unwrap();
        assert!(line.contains(".config/opm") && line.contains(".local/share/ogm"));
        assert!(!line.contains('\n'));
        home.check_moved();
        assert_eq!(home.run().unwrap(), Report::default(), "only once");
    }

    #[test]
    fn both_are_there() {
        let home = Home::new("both");
        home.fill();
        let new = home.new_paths();
        fs::create_dir_all(&new.config_dir).unwrap();
        fs::write(new.main_config(), "new").unwrap();
        fs::create_dir_all(&new.data_dir).unwrap();
        fs::write(new.data_dir.join("x"), "new").unwrap();
        let report = home.run().unwrap();
        assert_eq!((report.moved, report.warnings.len()), (None, 2));
        home.check_untouched();
        assert_eq!(fs::read_to_string(new.main_config()).unwrap(), "new");
        assert_eq!(fs::read_dir(&new.config_dir).unwrap().count(), 1);
        assert_eq!(fs::read_dir(&new.data_dir).unwrap().count(), 1);
    }

    #[test]
    fn stopped_halfway() {
        // After the first folder, and before the main file got its name.
        let home = Home::new("halfway");
        home.fill();
        fs::rename(home.old().config_dir, home.new_paths().config_dir).unwrap();
        let report = home.run().unwrap();
        assert!(report.warnings.is_empty(), "{report:?}");
        home.check_moved();
        // After both of them.
        let home = Home::new("later");
        home.fill();
        let (old, new) = (home.old(), home.new_paths());
        fs::rename(old.config_dir, new.config_dir).unwrap();
        fs::rename(old.data_dir, new.data_dir).unwrap();
        home.run().unwrap();
        home.check_moved();
    }

    #[test]
    fn a_folder_that_cannot_be_moved() {
        if is_root() {
            return;
        }
        let home = Home::new("fails");
        home.fill();
        // The second one fails: the first goes back.
        let share = home.0.join(".local/share");
        fs::set_permissions(&share, fs::Permissions::from_mode(0o500)).unwrap();
        let e = home.run().unwrap_err();
        assert_eq!(e.kind(), ErrorKind::PermissionDenied);
        assert!(e.to_string().contains("Nothing was changed"), "{e}");
        home.check_untouched();
        assert!(!home.new_paths().config_dir.exists());
        // Works once the reason is gone.
        fs::set_permissions(&share, fs::Permissions::from_mode(0o700)).unwrap();
        home.run().unwrap();
        home.check_moved();
    }

    #[test]
    fn a_main_file_that_cannot_be_renamed() {
        if is_root() {
            return;
        }
        let home = Home::new("read-only");
        home.fill();
        let old = home.old().config_dir;
        fs::set_permissions(&old, fs::Permissions::from_mode(0o500)).unwrap();
        assert!(home.run().is_err());
        home.check_untouched();
        assert!(!home.new_paths().config_dir.exists());
        assert!(!home.new_paths().data_dir.exists());
    }

    #[test]
    fn copies_to_another_file_system() {
        let home = Home::new("copy");
        home.fill();
        let (old, new) = (home.old(), home.new_paths());
        std::os::unix::fs::symlink("actions.toml", old.config_dir.join("link")).unwrap();
        copy_folder(&old.config_dir, &new.config_dir).unwrap();
        home.check_untouched();
        let mode = |path: &Path| fs::symlink_metadata(path).unwrap().mode() & 0o777;
        assert_eq!(mode(&new.config_dir), 0o700);
        assert_eq!(mode(&new.config_dir.join("web-password")), 0o600);
        let link = fs::read_link(new.config_dir.join("link")).unwrap();
        assert_eq!(link, Path::new("actions.toml"));
        // Undone, the old folder is all there is; finished, the new one.
        let moved = |copied| Moved {
            from: old.config_dir.clone(),
            to: new.config_dir.clone(),
            copied,
        };
        moved(true).undo().unwrap();
        home.check_untouched();
        assert!(!new.config_dir.exists());
        copy_folder(&old.config_dir, &new.config_dir).unwrap();
        moved(true).finish().unwrap();
        assert!(!old.config_dir.exists() && new.config_dir.join("web-password").exists());
    }

    #[test]
    fn a_copy_that_fails() {
        if is_root() {
            return;
        }
        let home = Home::new("copy-fails");
        home.fill();
        let (old, new) = (home.old(), home.new_paths());
        let file = old.config_dir.join("web-password");
        fs::set_permissions(&file, fs::Permissions::from_mode(0o000)).unwrap();
        assert!(copy_folder(&old.config_dir, &new.config_dir).is_err());
        home.check_untouched();
        assert_eq!(fs::read_dir(home.0.join(".config")).unwrap().count(), 1);
    }

    /// With a real second file system, where the machine has one.
    #[test]
    fn across_file_systems() {
        let (here, there) = (std::env::temp_dir(), Path::new("/dev/shm"));
        let device = |path: &Path| fs::metadata(path).map(|m| m.dev()).ok();
        if device(there).is_none() || device(&here) == device(there) {
            return;
        }
        let home = Home::new("across");
        home.fill();
        let other = Home::at(there, "across");
        let new = other.new_paths();
        let old = home.old();
        let moved = move_folder(&old.config_dir, &new.config_dir).unwrap();
        assert!(moved.copied);
        home.check_untouched();
        moved.finish().unwrap();
        assert!(!old.config_dir.exists() && new.config_dir.join("web-password").exists());
    }

    #[test]
    fn many_start_at_once() {
        for round in 0..20 {
            let home = Home::new(&format!("race{round}"));
            home.fill();
            let start = std::sync::Barrier::new(8);
            let reports: Vec<Report> = std::thread::scope(|scope| {
                let threads: Vec<_> = (0..8)
                    .map(|_| {
                        scope.spawn(|| {
                            start.wait();
                            let report = home.run().unwrap();
                            // Whoever goes on finds the settings.
                            let main = fs::read_to_string(home.new_paths().main_config());
                            assert!(main.unwrap().starts_with("# mine"));
                            report
                        })
                    })
                    .collect();
                threads.into_iter().map(|t| t.join().unwrap()).collect()
            });
            assert_eq!(reports.iter().filter(|r| r.moved.is_some()).count(), 1);
            assert!(reports.iter().all(|r| r.warnings.is_empty()));
            home.check_moved();
        }
    }

    #[test]
    fn not_under_a_running_daemon() {
        let home = Home::new("runs");
        home.fill();
        let run = home.old().runtime_dir;
        fs::create_dir_all(&run).unwrap();
        let socket = run.join("opm.sock");
        let daemon = std::os::unix::net::UnixListener::bind(&socket).unwrap();
        let e = home.run().unwrap_err();
        assert!(e.to_string().contains("still runs"), "{e}");
        home.check_untouched();
        // A socket that a crash left behind is nobody.
        drop(daemon);
        assert!(socket.exists());
        home.run().unwrap();
        home.check_moved();
    }

    #[test]
    fn a_folder_of_ones_own_only_gets_the_new_file_name() {
        let home = Home::new("chosen");
        home.fill();
        let old = home.old();
        let nobody = Endpoint::Path(old.runtime_dir.join("opm.sock"));
        let report = migrate_from(&[], &nobody, &old).unwrap();
        assert_eq!(report, Report::default());
        assert!(old.main_config().exists() && old.config_dir.join("web-password").exists());
        assert!(!home.new_paths().config_dir.exists());
    }

    #[test]
    fn a_linked_folder() {
        // As people do who keep their settings in a repository.
        let home = Home::new("linked");
        home.fill();
        let old = home.old().config_dir;
        let real = home.0.join("dotfiles");
        fs::rename(&old, &real).unwrap();
        std::os::unix::fs::symlink(&real, &old).unwrap();
        home.run().unwrap();
        let new = home.new_paths();
        assert!(new.config_dir.is_symlink() && !old.is_symlink());
        assert!(new.main_config().exists() && real.join("ogm.toml").exists());
    }

    #[test]
    fn replaces_whole_paths_only() {
        let names = [
            ("/h/opm".to_owned(), "/h/ogm".to_owned()),
            (r"C:\\opm".to_owned(), r"C:\\ogm".to_owned()),
        ];
        for (text, want) in [
            (
                "'/h/opm' \"/h/opm/x\" /h/opm",
                "'/h/ogm' \"/h/ogm/x\" /h/ogm",
            ),
            ("file:///h/opm/x", "file:///h/ogm/x"),
            (
                "/h/opmd /h/opm-x /h/opm.d /mnt/h/opm/x",
                "/h/opmd /h/opm-x /h/opm.d /mnt/h/opm/x",
            ),
            (r#""C:\\opm\\data""#, r#""C:\\ogm\\data""#),
        ] {
            assert_eq!(replace_folders(text, &names), want);
        }
    }
}
