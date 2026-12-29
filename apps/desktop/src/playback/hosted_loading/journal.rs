// SPDX-License-Identifier: AGPL-3.0-only

use std::{
    collections::HashMap,
    fs::{self, File, OpenOptions},
    io::{self, Read, Write},
    path::{Path, PathBuf},
};

use ndms_plugins::PluginId;
use ndms_storage::private;
use serde::{Deserialize, Serialize};

const PENDING: &str = "pending-";
const HELD: &str = "held-";
const RECORD_LIMIT: u64 = 1024;

#[derive(Serialize, Deserialize)]
struct Record {
    plugin: PluginId,
    name: String,
}

#[derive(Default)]
pub(super) struct Journal {
    pub root: Option<PathBuf>,
    held: HashMap<PluginId, Vec<PathBuf>>,
}

impl Journal {
    pub(super) fn open(state_root: &Path) -> io::Result<(Self, Vec<String>)> {
        let root = state_root.join("plugin-preparation");
        fs::create_dir_all(state_root)?;
        match private::create_dir(&root) {
            Ok(()) => {}
            Err(error) if error.kind() == io::ErrorKind::AlreadyExists => {}
            Err(error) => return Err(error),
        }
        private::verify_directory(&root)?;
        let mut journal = Self::default();
        let mut interrupted = Vec::new();
        for entry in fs::read_dir(&root)? {
            let entry = entry?;
            if !entry.file_type()?.is_file() {
                continue;
            }
            let name = entry.file_name();
            let Some(name) = name.to_str() else { continue };
            if !name.starts_with(PENDING) && !name.starts_with(HELD) {
                continue;
            }
            let path = entry.path();
            let Ok(file) = OpenOptions::new().read(true).write(true).open(&path) else {
                continue;
            };
            if private::verify(&file).is_err() || file.try_lock().is_err() {
                continue;
            }
            let mut bytes = Vec::new();
            (&file).take(RECORD_LIMIT + 1).read_to_end(&mut bytes)?;
            if bytes.len() as u64 > RECORD_LIMIT {
                continue;
            }
            let Ok(record) = serde_json::from_slice::<Record>(&bytes) else {
                continue;
            };
            let path = if let Some(suffix) = name.strip_prefix(PENDING) {
                interrupted.push(record.name);
                let destination = root.join(format!("{HELD}{suffix}"));
                fs::rename(&path, &destination).map_or(path, |()| destination)
            } else {
                path
            };
            // Release the claim even if another worker forked before closing its descriptors.
            file.unlock()?;
            journal.held.entry(record.plugin).or_default().push(path);
        }
        journal.root = Some(root);
        interrupted.sort();
        interrupted.dedup();
        Ok((journal, interrupted))
    }

    pub(super) fn contains(&self, id: PluginId) -> bool {
        self.held.contains_key(&id)
    }

    pub(super) fn loaded(&mut self, id: PluginId) {
        if let Some(paths) = self.held.get_mut(&id) {
            paths.retain(|path| {
                fs::remove_file(path).is_err_and(|error| error.kind() != io::ErrorKind::NotFound)
            });
            if paths.is_empty() {
                self.held.remove(&id);
            }
        }
    }
}

/// Own the exclusive lock until initialization returns, keeping another live app's load out of recovery.
pub(super) struct Marker {
    file: Option<File>,
    path: PathBuf,
}

impl Marker {
    pub(super) fn begin(root: &Path, plugin: PluginId, name: &str) -> io::Result<Self> {
        private::verify_directory(root)?;
        let mut draft = tempfile::Builder::new()
            .prefix("draft-")
            .tempfile_in(root)?;
        private::verify(draft.as_file())?;
        draft.as_file().try_lock().map_err(io::Error::from)?;
        let record = Record {
            plugin,
            name: name.chars().take(128).collect(),
        };
        let bytes = serde_json::to_vec(&record)?;
        draft.write_all(&bytes)?;
        draft.as_file().sync_data()?;
        let suffix = draft
            .path()
            .file_name()
            .and_then(|name| name.to_str())
            .and_then(|name| name.strip_prefix("draft-"))
            .ok_or(io::ErrorKind::InvalidData)?;
        let path = root.join(format!("{PENDING}{suffix}"));
        let file = draft.persist_noclobber(&path)?;
        Ok(Self {
            file: Some(file),
            path,
        })
    }
}

impl Drop for Marker {
    fn drop(&mut self) {
        let _ = fs::remove_file(&self.path);
        drop(self.file.take());
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn interrupted_plugin_load_is_named_once_and_stays_held_until_success() {
        let profile = tempfile::tempdir().unwrap();
        let (journal, notice) = Journal::open(profile.path()).unwrap();
        assert!(notice.is_empty());
        let id = PluginId::Vst2(42);
        let mut active = Marker::begin(journal.root.as_ref().unwrap(), id, "Fixture").unwrap();
        let (other, notice) = Journal::open(profile.path()).unwrap();
        assert!(notice.is_empty());
        assert!(!other.contains(id));

        // Parallel worker launches can inherit a copy until exec. Model the point
        // where the interrupted process has lost its lock but left its marker.
        active.file.take().unwrap().unlock().unwrap();
        let (held, notice) = Journal::open(profile.path()).unwrap();
        assert_eq!(notice, ["Fixture"]);
        assert!(held.contains(id));
        drop(active);
        let (mut next, notice) = Journal::open(profile.path()).unwrap();
        assert!(notice.is_empty());
        assert!(next.contains(id));
        next.loaded(id);
        assert!(!Journal::open(profile.path()).unwrap().0.contains(id));
    }
}
