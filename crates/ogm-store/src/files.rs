// SPDX-License-Identifier: MIT
//! The files of installed plugins.
//!
//! ```text
//! <data>/plugins/                the user's plugin folder, which the loader searches
//! <data>/plugin-store/
//!   installed.json               what OGM put there ([`Records`])
//!   kept/<id>-<time>/            the previous version of a plugin
//!   system/<id>/                 files of a plugin that only an administrator can install
//!   staging/                     what is being downloaded
//!   journal.json                 while files change places: how to go back
//! ```
//!
//! A plugin has several files, and each moves by itself. So that a crash in between leaves the
//! old version or the new one and no mixture, the moves are written down first and undone at
//! the next start ([`Files::recover`]). Files are only ever moved, never written over: the
//! daemon still runs the old library from them (and on Windows they are locked).

use std::collections::{BTreeMap, BTreeSet};
use std::io;
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

use ogm_plugin_api::UsbId;
use serde::de::DeserializeOwned;
use serde::{Deserialize, Serialize};

use crate::release::{SystemFile, is_file_name, is_id};

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Records {
    pub plugins: BTreeMap<String, Record>,
    /// Plugins the user removed or does not want to be offered.
    pub declined: BTreeSet<String>,
}

/// An installed plugin.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Record {
    pub name: String,
    #[serde(default)]
    pub description: String,
    pub version: String,
    pub source: Source,
    /// The library is the first one.
    pub files: Vec<Installed>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub system: Vec<SystemFile>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub usb_ids: Vec<UsbId>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub previous: Option<Box<Previous>>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Installed {
    pub name: String,
    pub sha256: String,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Previous {
    /// In `kept`.
    pub folder: String,
    /// Without a previous one of its own.
    pub record: Record,
}

/// Where a plugin was installed from.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Source {
    /// Updates come from there too, whatever OpenGearManager's list says by then.
    Repository {
        repository: String,
    },
    File {
        path: String,
    },
}

impl Source {
    pub fn repository(&self) -> Option<&str> {
        match self {
            Source::Repository { repository } => Some(repository),
            Source::File { .. } => None,
        }
    }
}

impl Record {
    pub fn library(&self) -> Option<&Installed> {
        self.files.first()
    }
}

#[derive(Serialize, Deserialize)]
struct Journal {
    /// From, to.
    moves: Vec<(PathBuf, PathBuf)>,
    records: Records,
}

/// The folders. Changes must come one after the other.
#[derive(Debug, Clone)]
pub struct Files {
    plugins: PathBuf,
    store: PathBuf,
}

impl Files {
    pub fn new(data_dir: &Path) -> Files {
        Files {
            plugins: data_dir.join("plugins"),
            store: data_dir.join("plugin-store"),
        }
    }

    /// The user's plugin folder.
    pub fn plugins(&self) -> &Path {
        &self.plugins
    }

    pub fn cache(&self) -> PathBuf {
        self.store.join("cache.json")
    }

    fn installed(&self) -> PathBuf {
        self.store.join("installed.json")
    }

    fn journal(&self) -> PathBuf {
        self.store.join("journal.json")
    }

    fn kept(&self) -> PathBuf {
        self.store.join("kept")
    }

    pub fn staging(&self) -> PathBuf {
        self.store.join("staging")
    }

    /// Where the system files of a plugin wait for the administrator.
    pub fn system(&self, id: &str) -> PathBuf {
        self.store.join("system").join(id)
    }

    pub fn records(&self) -> io::Result<Records> {
        let records: Records = read_json(&self.installed())?.unwrap_or_default();
        // Only names that OGM writes: they are moved and deleted.
        let sound = |r: &Record| r.files.iter().all(|f| is_file_name(&f.name));
        let kept = |p: &Previous| is_file_name(&p.folder) && sound(&p.record);
        for (id, r) in &records.plugins {
            if !is_id(id) || !sound(r) || !r.previous.as_deref().is_none_or(kept) {
                let file = self.installed();
                let text = format!("{}: `{id}` is damaged", file.display());
                return Err(io::Error::new(io::ErrorKind::InvalidData, text));
            }
        }
        Ok(records)
    }

    pub fn save(&self, records: &Records) -> io::Result<()> {
        write_json(&self.installed(), records)
    }

    /// An empty folder for downloads, on the same file system as the others.
    pub fn new_staging(&self) -> io::Result<PathBuf> {
        let staging = self.staging();
        remove(&staging)?;
        std::fs::create_dir_all(&staging)?;
        Ok(staging)
    }

    /// Puts the files of `new` from `from` into the plugin folder, in place of those that `id`
    /// has now, which are kept as its previous version. Without `new` the plugin is removed.
    pub fn replace(&self, id: &str, new: Option<(&Path, Record)>) -> Result<(), String> {
        let fail = |e: io::Error| format!("the plugin folder cannot be changed: {e}");
        let before = self.records().map_err(fail)?;
        let mut after = before.clone();
        let old = after.plugins.remove(id);
        let mut moves = Vec::new();
        let time = SystemTime::now().duration_since(UNIX_EPOCH);
        let folder = format!("{id}-{}", time.map_or(0, |t| t.as_nanos()));
        for file in old.iter().flat_map(|old| &old.files) {
            let from = self.plugins.join(&file.name);
            // Gone if the user deleted it.
            if exists(&from) {
                moves.push((from, self.kept().join(&folder).join(&file.name)));
            }
        }
        let going: BTreeSet<_> = moves.iter().map(|(from, _)| from.clone()).collect();
        if let Some((from, mut record)) = new {
            for file in &record.files {
                let to = self.plugins.join(&file.name);
                if exists(&to) && !going.contains(&to) {
                    let owner = (after.plugins.iter())
                        .find(|(_, r)| r.files.iter().any(|f| f.name == file.name));
                    return Err(match owner {
                        Some((owner, _)) => format!(
                            "its file `{}` has the same name as one of the plugin `{owner}`",
                            file.name
                        ),
                        None => format!(
                            "{} is there already, and OGM did not put it there. Move it away first",
                            to.display()
                        ),
                    });
                }
                moves.push((from.join(&file.name), to));
            }
            record.previous = old.filter(|_| !going.is_empty()).map(|mut old| {
                old.previous = None;
                Box::new(Previous {
                    folder: folder.clone(),
                    record: old,
                })
            });
            after.declined.remove(id);
            after.plugins.insert(id.to_owned(), record);
        }
        std::fs::create_dir_all(&self.plugins).map_err(fail)?;
        std::fs::create_dir_all(self.kept().join(&folder)).map_err(fail)?;
        let journal = Journal {
            moves,
            records: before,
        };
        write_json(&self.journal(), &journal).map_err(fail)?;
        let done = (journal.moves.iter())
            .try_for_each(|(from, to)| std::fs::rename(from, to))
            .and_then(|()| self.save(&after));
        if let Err(e) = done {
            self.undo(&journal).map_err(fail)?;
            return Err(fail(e));
        }
        sync_folder(&self.plugins);
        std::fs::remove_file(self.journal()).map_err(fail)?;
        self.tidy(&after);
        Ok(())
    }

    /// Back to the previous version, which the one of now becomes in turn.
    pub fn rollback(&self, id: &str) -> Result<(), String> {
        let records = self.records().map_err(|e| e.to_string())?;
        let previous = (records.plugins.get(id)).and_then(|r| r.previous.as_deref());
        let previous = previous.ok_or_else(|| format!("there is no previous version of `{id}`"))?;
        let from = self.kept().join(&previous.folder);
        self.replace(id, Some((&from, previous.record.clone())))
    }

    /// Before plugins are loaded: finishes what a crash interrupted, by going back.
    pub fn recover(&self) -> io::Result<()> {
        if let Some(journal) = read_json::<Journal>(&self.journal())? {
            tracing::warn!("installing a plugin was interrupted; the files are as before again");
            self.undo(&journal)?;
        }
        remove(&self.staging())?;
        self.tidy(&self.records()?);
        Ok(())
    }

    fn undo(&self, journal: &Journal) -> io::Result<()> {
        for (from, to) in journal.moves.iter().rev() {
            if exists(to) && !exists(from) {
                std::fs::rename(to, from)?;
            }
        }
        self.save(&journal.records)?;
        sync_folder(&self.plugins);
        std::fs::remove_file(self.journal())
    }

    /// Deletes what no plugin refers to any more. What is in use (Windows) stays until the
    /// next start.
    fn tidy(&self, records: &Records) {
        let kept: BTreeSet<_> = (records.plugins.values())
            .filter_map(|r| Some(r.previous.as_ref()?.folder.as_str()))
            .collect();
        let with_system: BTreeSet<_> = (records.plugins.iter())
            .filter(|(_, r)| !r.system.is_empty())
            .map(|(id, _)| id.as_str())
            .collect();
        for (folder, keep) in [
            (self.kept(), kept),
            (self.store.join("system"), with_system),
        ] {
            for entry in std::fs::read_dir(folder).into_iter().flatten().flatten() {
                let name = entry.file_name();
                if !name.to_str().is_some_and(|name| keep.contains(name))
                    && let Err(e) = remove(&entry.path())
                {
                    tracing::debug!("{}: {e}", entry.path().display());
                }
            }
        }
    }
}

/// Also a link that leads nowhere.
fn exists(path: &Path) -> bool {
    path.symlink_metadata().is_ok()
}

/// A folder with all in it, if it is there.
pub fn remove(folder: &Path) -> io::Result<()> {
    match std::fs::remove_dir_all(folder) {
        Err(e) if e.kind() != io::ErrorKind::NotFound => Err(e),
        _ => Ok(()),
    }
}

pub fn read_json<T: DeserializeOwned>(path: &Path) -> io::Result<Option<T>> {
    let text = match std::fs::read(path) {
        Ok(text) => text,
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(None),
        Err(e) => return Err(e),
    };
    serde_json::from_slice(&text).map(Some).map_err(|e| {
        let text = format!("{}: {e}", path.display());
        io::Error::new(io::ErrorKind::InvalidData, text)
    })
}

/// All of it or nothing, also if the power goes out.
pub fn write_json(path: &Path, value: &impl Serialize) -> io::Result<()> {
    if let Some(folder) = path.parent() {
        std::fs::create_dir_all(folder)?;
    }
    let new = path.with_extension("new");
    let mut file = std::fs::File::create(&new)?;
    serde_json::to_writer_pretty(&mut file, value)?;
    file.sync_all()?;
    std::fs::rename(&new, path)?;
    path.parent().into_iter().for_each(sync_folder);
    Ok(())
}

/// Makes renames in it last. Only some systems need or allow it.
fn sync_folder(folder: &Path) {
    if cfg!(unix) {
        let _ = std::fs::File::open(folder).and_then(|f| f.sync_all());
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    struct Folder(PathBuf);

    impl Folder {
        fn new(name: &str) -> (Folder, Files) {
            let dir = std::env::temp_dir().join(format!("ogm-files-{name}-{}", std::process::id()));
            let _ = std::fs::remove_dir_all(&dir);
            (Folder(dir.clone()), Files::new(&dir))
        }
    }

    impl Drop for Folder {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    fn record(version: &str, files: &[&str]) -> Record {
        Record {
            name: "Lamp".into(),
            description: String::new(),
            version: version.into(),
            source: Source::File { path: "x".into() },
            files: (files.iter())
                .map(|name| Installed {
                    name: (*name).into(),
                    sha256: version.into(),
                })
                .collect(),
            system: vec![],
            usb_ids: vec![],
            previous: None,
        }
    }

    /// Installs files that contain their version.
    fn install(files: &Files, id: &str, version: &str, names: &[&str]) -> Result<(), String> {
        let staging = files.new_staging().unwrap();
        for name in names {
            std::fs::write(staging.join(name), version).unwrap();
        }
        files.replace(id, Some((&staging, record(version, names))))
    }

    /// Name and content of what is in the plugin folder.
    fn there(files: &Files) -> Vec<String> {
        let entries = std::fs::read_dir(files.plugins()).unwrap().flatten();
        let mut list: Vec<_> = entries
            .map(|e| {
                let text = std::fs::read_to_string(e.path()).unwrap();
                format!("{}={text}", e.file_name().to_str().unwrap())
            })
            .collect();
        list.sort();
        list
    }

    fn kept(files: &Files) -> usize {
        std::fs::read_dir(files.kept()).map_or(0, |d| d.count())
    }

    #[test]
    fn versions_come_and_go() {
        let (_folder, files) = Folder::new("versions");
        install(&files, "lamp", "1", &["lib", "helper"]).unwrap();
        install(&files, "lamp", "2", &["lib"]).unwrap();
        assert_eq!(there(&files), ["lib=2"]);
        files.rollback("lamp").unwrap();
        assert_eq!(there(&files), ["helper=1", "lib=1"]);
        files.rollback("lamp").unwrap();
        assert_eq!(there(&files), ["lib=2"]);
        install(&files, "lamp", "3", &["lib"]).unwrap();
        let records = files.records().unwrap();
        let previous = records.plugins["lamp"].previous.as_ref().unwrap();
        assert_eq!(previous.record.version, "2");
        assert_eq!(previous.record.previous, None);
        assert_eq!(kept(&files), 1, "only one previous version");
        files.replace("lamp", None).unwrap();
        assert!(there(&files).is_empty());
        assert_eq!(files.records().unwrap(), Records::default());
        assert_eq!(kept(&files), 0);
        assert!(files.rollback("lamp").is_err());
    }

    #[test]
    fn files_of_others_stay() {
        let (_folder, files) = Folder::new("others");
        install(&files, "lamp", "1", &["lib", "helper"]).unwrap();
        std::fs::write(files.plugins().join("mine"), "mine").unwrap();
        let e = install(&files, "other", "9", &["other", "helper"]).unwrap_err();
        assert!(e.contains("`lamp`"), "{e}");
        let e = install(&files, "lamp", "9", &["lib", "mine"]).unwrap_err();
        assert!(e.contains("did not put it there"), "{e}");
        assert_eq!(there(&files), ["helper=1", "lib=1", "mine=mine"]);
    }

    #[test]
    fn a_failed_move_changes_nothing() {
        let (_folder, files) = Folder::new("failed");
        install(&files, "lamp", "1", &["lib"]).unwrap();
        let before = files.records().unwrap();
        let staging = files.new_staging().unwrap();
        std::fs::write(staging.join("lib"), "2").unwrap();
        // The second file is not there.
        let new = record("2", &["lib", "missing"]);
        files.replace("lamp", Some((&staging, new))).unwrap_err();
        assert_eq!(there(&files), ["lib=1"]);
        assert_eq!(files.records().unwrap(), before);
        assert!(!files.journal().exists());
    }

    /// A crash after each step of an update.
    #[test]
    fn a_crash_is_undone() {
        for steps in 0..=5 {
            let (_folder, files) = Folder::new(&format!("crash{steps}"));
            install(&files, "lamp", "1", &["helper", "lib"]).unwrap();
            let before = files.records().unwrap();
            let staging = files.new_staging().unwrap();
            let kept = files.kept().join("lamp-0");
            std::fs::create_dir_all(&kept).unwrap();
            let mut moves = Vec::new();
            for name in ["helper", "lib"] {
                std::fs::write(staging.join(name), "2").unwrap();
                moves.push((files.plugins().join(name), kept.join(name)));
            }
            for name in ["helper", "lib"] {
                moves.push((staging.join(name), files.plugins().join(name)));
            }
            let journal = Journal {
                moves,
                records: before.clone(),
            };
            write_json(&files.journal(), &journal).unwrap();
            for (from, to) in journal.moves.iter().take(steps) {
                std::fs::rename(from, to).unwrap();
            }
            if steps == 5 {
                files.save(&Records::default()).unwrap();
            }
            files.recover().unwrap();
            assert_eq!(there(&files), ["helper=1", "lib=1"], "after {steps}");
            assert_eq!(files.records().unwrap(), before);
            assert!(!files.journal().exists() && !files.staging().exists());
            files.recover().unwrap();
        }
    }

    #[test]
    fn a_damaged_list_is_not_used() {
        let (_folder, files) = Folder::new("damaged");
        install(&files, "lamp", "1", &["lib"]).unwrap();
        let mut records = files.records().unwrap();
        let lamp = records.plugins.get_mut("lamp").unwrap();
        lamp.files[0].name = "../../secret".into();
        files.save(&records).unwrap();
        assert!(files.records().is_err());
        assert!(files.replace("lamp", None).is_err());
    }
}
