// SPDX-License-Identifier: MIT
//! Files with secrets: only their owner can read them, and that is the user this runs as.

use std::fs::{self, File, OpenOptions};
use std::io::{self, Read, Write};
use std::path::{Path, PathBuf};

/// The text of such a file, without space around it. `None`: there is no file. A file that
/// others could have read or written is an error of the kind `PermissionDenied`.
pub(crate) fn read(path: &Path) -> io::Result<Option<String>> {
    let file = match File::open(path) {
        Ok(file) => file,
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(None),
        Err(e) => return Err(io::Error::new(e.kind(), format!("{}: {e}", path.display()))),
    };
    if let Some(problem) = exposed(&file)? {
        return Err(error(path, io::ErrorKind::PermissionDenied, problem));
    }
    let mut text = String::new();
    file.take(1024).read_to_string(&mut text)?;
    Ok(Some(text.trim().to_owned()))
}

pub(crate) fn error(path: &Path, kind: io::ErrorKind, problem: &str) -> io::Error {
    io::Error::new(kind, format!("{} {problem}", path.display()))
}

#[cfg(unix)]
fn exposed(file: &File) -> io::Result<Option<&'static str>> {
    use std::os::unix::fs::MetadataExt as _;
    let file = file.metadata()?;
    Ok(problem(file.uid(), file.mode()))
}

#[cfg(unix)]
fn problem(owner: u32, mode: u32) -> Option<&'static str> {
    if owner != rustix::process::geteuid().as_raw() {
        Some("belongs to another user")
    } else if mode & 0o077 != 0 {
        Some("can be read or changed by other users: chmod 600 it, or make it again")
    } else {
        None
    }
}

/// The user's profile folder is private by its access list there.
#[cfg(not(unix))]
fn exposed(_: &File) -> io::Result<Option<&'static str>> {
    Ok(None)
}

/// Never there half-written, and never with other permissions.
pub(crate) fn write(path: &Path, text: &str) -> io::Result<()> {
    if let Some(folder) = path.parent() {
        fs::create_dir_all(folder)?;
    }
    let mut name = path.to_owned().into_os_string();
    name.push(format!(".{:016x}.tmp", getrandom::u64()?));
    let new = PathBuf::from(name);
    let mut options = OpenOptions::new();
    options.write(true).create_new(true);
    #[cfg(unix)]
    std::os::unix::fs::OpenOptionsExt::mode(&mut options, 0o600);
    let written = options.open(&new).and_then(|mut file| {
        writeln!(file, "{text}")?;
        file.sync_all()
    });
    let done = written.and_then(|()| fs::rename(&new, path));
    if done.is_err() {
        let _ = fs::remove_file(&new);
    }
    done
}

/// 256 random bits in hex.
pub(crate) fn token() -> io::Result<String> {
    let mut random = [0; 32];
    getrandom::fill(&mut random)?;
    Ok(hex(&random))
}

pub(crate) fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|byte| format!("{byte:02x}")).collect()
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;

    #[test]
    fn only_files_of_this_user() {
        let me = rustix::process::geteuid().as_raw();
        assert_eq!(problem(me, 0o100600), None);
        assert_eq!(problem(me, 0o100400), None);
        assert!(problem(me + 1, 0o100600).unwrap().contains("another user"));
        for open in [0o640, 0o604, 0o620, 0o602] {
            assert!(problem(me, 0o100000 | open).is_some(), "{open:o}");
        }
        // A real one, if this is not root: everybody can read it.
        assert!(read(Path::new("/etc/passwd")).is_err());
    }
}
