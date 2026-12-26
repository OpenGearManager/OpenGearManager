// SPDX-License-Identifier: MIT
//! The password of the bridge: set on the host, kept as an Argon2id hash in a file only the
//! user can read.

use std::io;
use std::path::{Path, PathBuf};

use argon2::password_hash::phc::PasswordHash;
use argon2::password_hash::{PasswordHasher, PasswordVerifier};
use argon2::{Algorithm, Argon2, Params, Version};

use crate::private;

/// It is the only thing between a network and a shell, so not a short one.
pub const MIN_CHARS: usize = 12;
/// No reason for more, and a caller without a session decides the length.
pub const MAX_BYTES: usize = 1024;

/// 64 MiB, 3 passes: the second recommendation of RFC 9106 (with one lane).
const COST: (u32, u32, u32) = (64 * 1024, 3, 1);

#[derive(Debug, Clone)]
pub struct PasswordFile(PathBuf);

impl PasswordFile {
    pub fn new(path: impl Into<PathBuf>) -> Self {
        Self(path.into())
    }

    pub fn path(&self) -> &Path {
        &self.0
    }

    /// Replaces the password. A running bridge notices and ends all sessions.
    pub fn set(&self, password: &str) -> io::Result<()> {
        check(password)?;
        let (m, t, p) = COST;
        let params = Params::new(m, t, p, None).map_err(io::Error::other)?;
        self.store(&hash(password, params)?)
    }

    /// The hash, or `None` if no password was set. A file that says something else, or that
    /// others can read, is an error of the kind `InvalidData` or `PermissionDenied`; other
    /// errors say nothing about the password.
    pub fn read(&self) -> io::Result<Option<String>> {
        let Some(text) = private::read(&self.0)? else {
            return Ok(None);
        };
        let ok = PasswordHash::new(&text)
            .is_ok_and(|h| h.algorithm.as_str() == "argon2id" && h.hash.is_some());
        if ok {
            return Ok(Some(text));
        }
        let problem = "is not an Argon2id hash";
        Err(private::error(&self.0, io::ErrorKind::InvalidData, problem))
    }

    fn store(&self, hash: &str) -> io::Result<()> {
        private::write(&self.0, hash)
    }
}

/// Whether this can be the password.
fn check(password: &str) -> io::Result<()> {
    let problem = if password.chars().count() < MIN_CHARS {
        format!("the password needs at least {MIN_CHARS} characters")
    } else if password.len() > MAX_BYTES {
        format!("the password is longer than {MAX_BYTES} bytes")
    } else {
        return Ok(());
    };
    Err(io::Error::new(io::ErrorKind::InvalidInput, problem))
}

/// With a random salt from the system.
fn hash(password: &str, params: Params) -> io::Result<String> {
    let argon2 = Argon2::new(Algorithm::Argon2id, Version::V0x13, params);
    let hash: PasswordHash = argon2
        .hash_password(password.as_bytes())
        .map_err(io::Error::other)?;
    Ok(hash.to_string())
}

/// Takes a while, on purpose. Compares in constant time.
pub(crate) fn verify(hash: &str, password: &str) -> bool {
    // The costs are the ones in the hash.
    PasswordHash::new(hash).is_ok_and(|hash| {
        Argon2::default()
            .verify_password(password.as_bytes(), &hash)
            .is_ok()
    })
}

#[cfg(test)]
pub(crate) mod tests {
    use std::fs;

    use super::*;

    /// A folder of the test's own.
    pub(crate) struct Folder(pub PathBuf);

    impl Folder {
        pub(crate) fn new() -> Self {
            let name = format!("ogm-web-unit-{:016x}", getrandom::u64().unwrap());
            let path = std::env::temp_dir().join(name);
            fs::create_dir_all(&path).unwrap();
            Self(path)
        }

        /// A password file with a hash that is quick to check.
        pub(crate) fn password(&self, password: &str) -> PasswordFile {
            let file = PasswordFile::new(self.0.join("web-password"));
            file.store(&hash(password, Params::new(8, 1, 1, None).unwrap()).unwrap())
                .unwrap();
            file
        }
    }

    impl Drop for Folder {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    #[test]
    fn sets_and_verifies() {
        let folder = Folder::new();
        let file = PasswordFile::new(folder.0.join("new/web-password"));
        assert_eq!(file.read().unwrap(), None);
        file.set("correct horse battery").unwrap();
        let hash = file.read().unwrap().unwrap();
        assert!(
            hash.starts_with("$argon2id$v=19$m=65536,t=3,p=1$"),
            "{hash}"
        );
        assert!(!hash.contains("correct"));
        assert!(verify(&hash, "correct horse battery"));
        assert!(!verify(&hash, "correct horse batterY"));
        // Another salt each time, and nothing left over beside the file.
        file.set("correct horse battery").unwrap();
        assert_ne!(file.read().unwrap().unwrap(), hash);
        assert_eq!(fs::read_dir(folder.0.join("new")).unwrap().count(), 1);
    }

    #[test]
    fn refuses_bad_passwords() {
        let folder = Folder::new();
        let file = PasswordFile::new(folder.0.join("web-password"));
        for bad in ["", "short", "elevenchars", &"x".repeat(MAX_BYTES + 1)] {
            let e = file.set(bad).unwrap_err();
            assert_eq!(e.kind(), io::ErrorKind::InvalidInput);
        }
        assert_eq!(file.read().unwrap(), None);
    }

    #[test]
    fn refuses_other_contents() {
        let folder = Folder::new();
        let file = folder.password("correct horse battery");
        let good = file.read().unwrap().unwrap();
        let weaker = good.replace("argon2id", "argon2i");
        let no_hash = good.rsplit_once('$').unwrap().0;
        for bad in ["", "correct horse battery", &weaker, no_hash] {
            file.store(bad).unwrap();
            let e = file.read().unwrap_err();
            assert_eq!(e.kind(), io::ErrorKind::InvalidData, "{bad}");
        }
    }

    #[cfg(unix)]
    #[test]
    fn only_the_user_can_read_it() {
        use std::os::unix::fs::PermissionsExt as _;
        let folder = Folder::new();
        let file = folder.password("correct horse battery");
        let mode = |mode| fs::set_permissions(file.path(), fs::Permissions::from_mode(mode));
        let now = fs::metadata(file.path()).unwrap().permissions().mode();
        assert_eq!(now & 0o777, 0o600);
        for open in [0o640, 0o604, 0o620] {
            mode(open).unwrap();
            let e = file.read().unwrap_err();
            assert_eq!(e.kind(), io::ErrorKind::PermissionDenied, "{open:o}");
        }
        // Setting it again repairs that.
        file.store(&hash("another password", Params::new(8, 1, 1, None).unwrap()).unwrap())
            .unwrap();
        assert!(file.read().is_ok());
    }
}
