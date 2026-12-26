// SPDX-License-Identifier: MIT
//! Starting the daemon's service when no daemon answers. The app has no core of its own
//! (docs/GUI.md §11.2). Only for systemd so far.

use std::io;
use std::path::Path;
use std::process::{Command, Output, Stdio};
use std::time::Duration;

pub const UNIT: &str = "ogm.service";

/// How long a daemon that cannot run may take to end.
const SETTLE: Duration = Duration::from_millis(1500);

/// Whether the app can start the daemon here. Not one of the user's own (`OGM_SOCKET`): the
/// service is another one.
pub fn can_start() -> bool {
    cfg!(target_os = "linux") && ogm_platform::env::var_os("OGM_SOCKET").is_none()
}

/// What to do by hand, where [`can_start`] is `false`.
pub fn hint() -> &'static str {
    if ogm_platform::env::var_os("OGM_SOCKET").is_some() {
        "OGM_SOCKET is set: start the daemon that listens there."
    } else if cfg!(windows) {
        "Start the service “OpenGearManager” in the list of services (services.msc). If it is not \
         there, run `ogm service install` as administrator."
    } else {
        "Start `ogmd`, the daemon, in a terminal."
    }
}

/// Starts the service and waits until it is known whether it stays. Blocks. The error is for
/// the user.
pub fn start() -> Result<(), String> {
    start_with(Path::new("systemctl"), SETTLE)
}

fn start_with(systemctl: &Path, settle: Duration) -> Result<(), String> {
    let run = |verb: &str| {
        Command::new(systemctl)
            .args(["--user", verb, UNIT])
            // The texts are read below.
            .env("LC_ALL", "C")
            .stdin(Stdio::null())
            .output()
    };
    explain(run("start"))?;
    // "Started" only means that the program was there.
    std::thread::sleep(settle);
    match run("is-active") {
        Ok(output) if !output.status.success() => Err(format!(
            "The service was started but ended again. `journalctl --user -u {UNIT}` says why."
        )),
        _ => Ok(()),
    }
}

fn explain(started: io::Result<Output>) -> Result<(), String> {
    const BY_HAND: &str = "Or run `ogmd` in a terminal.";
    let output = match started {
        Ok(output) if output.status.success() => return Ok(()),
        Ok(output) => output,
        Err(e) if e.kind() == io::ErrorKind::NotFound => {
            return Err(format!(
                "This system has no systemd to start the service with. {BY_HAND}"
            ));
        }
        Err(e) => return Err(format!("Cannot run systemctl: {e}. {BY_HAND}")),
    };
    let text = String::from_utf8_lossy(&output.stderr);
    let text = text.trim();
    Err(
        if text.contains("not found") || text.contains("not loaded") {
            format!(
                "The service {UNIT} is not installed for this user. Install the package, or copy \
             packaging/linux/ogm.service to ~/.config/systemd/user/. {BY_HAND}"
            )
        } else if text.contains("is masked") {
            format!("The service is blocked. `systemctl --user unmask {UNIT}` allows it again.")
        } else if text.contains("Failed to connect to") {
            format!("The services of your session cannot be reached. {BY_HAND}")
        } else if text.contains("control process exited") || text.contains("failed because") {
            format!("The service did not start. `journalctl --user -u {UNIT}` says why.")
        } else {
            let first = text.lines().next().unwrap_or("no reason given");
            format!("The service did not start: {first}")
        },
    )
}

#[cfg(all(test, unix))]
mod tests {
    use std::os::unix::fs::PermissionsExt as _;
    use std::path::PathBuf;

    use super::*;

    /// A `systemctl` that notes its arguments and does `script`. Never the real one: that would
    /// start the service of whoever runs the tests.
    struct Fake(PathBuf);

    impl Fake {
        fn new(name: &str, script: &str) -> Self {
            let dir =
                std::env::temp_dir().join(format!("ogm-service-{name}-{}", std::process::id()));
            std::fs::create_dir_all(&dir).unwrap();
            let program = dir.join("systemctl");
            let log = dir.join("log");
            let text = format!("#!/bin/sh\necho \"$*\" >> '{}'\n{script}\n", log.display());
            // Written beside it and moved: a program that is open for writing cannot run.
            let new = dir.join("new");
            std::fs::write(&new, text).unwrap();
            std::fs::set_permissions(&new, std::fs::Permissions::from_mode(0o755)).unwrap();
            std::fs::rename(&new, &program).unwrap();
            Self(dir)
        }

        fn start(&self) -> Result<(), String> {
            // Another test's fork may still hold the file open for a moment.
            for _ in 0..50 {
                match start_with(&self.0.join("systemctl"), Duration::ZERO) {
                    Err(e) if e.contains("Text file busy") => {
                        std::thread::sleep(Duration::from_millis(20));
                    }
                    result => return result,
                }
            }
            panic!("still busy");
        }

        fn log(&self) -> String {
            std::fs::read_to_string(self.0.join("log")).unwrap()
        }
    }

    impl Drop for Fake {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    #[test]
    fn starts_the_users_service() {
        let fake = Fake::new("good", "exit 0");
        assert_eq!(fake.start(), Ok(()));
        assert_eq!(
            fake.log(),
            "--user start ogm.service\n--user is-active ogm.service\n"
        );
    }

    #[test]
    fn says_what_went_wrong() {
        for (name, script, part) in [
            (
                "missing",
                "echo 'Failed to start ogm.service: Unit ogm.service not found.' >&2; exit 5",
                "is not installed",
            ),
            (
                "masked",
                "echo 'Failed to start ogm.service: Unit ogm.service is masked.' >&2; exit 1",
                "unmask",
            ),
            (
                "bus",
                "echo 'Failed to connect to user scope bus via local transport: No medium found' >&2; exit 1",
                "cannot be reached",
            ),
            (
                "job",
                "echo 'Job for ogm.service failed because the control process exited with error code.' >&2; exit 1",
                "journalctl",
            ),
            ("other", "echo 'Something new' >&2; exit 1", "Something new"),
            ("silent", "exit 1", "no reason given"),
            (
                "crash",
                "test \"$2\" = start || { echo activating; exit 3; }",
                "ended again",
            ),
        ] {
            let error = Fake::new(name, script).start().unwrap_err();
            assert!(error.contains(part), "{name}: {error}");
        }
        let error = start_with(Path::new("/no/such/systemctl"), Duration::ZERO).unwrap_err();
        assert!(error.contains("no systemd"), "{error}");
    }
}
