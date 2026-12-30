// SPDX-License-Identifier: AGPL-3.0-only

use std::{
    collections::{BTreeMap, HashSet},
    fs::{self, File},
    io::{self, Read, Write},
    path::{Path, PathBuf},
    sync::atomic::{AtomicBool, AtomicU64, Ordering},
};

use ndms_plugins::{BinaryFormat, PluginDescriptor};
use ndms_storage::private;
use serde::{Deserialize, Serialize};

use super::Roots;

const RECORD_LIMIT: u64 = 4 * 1024 * 1024;

// These records are display metadata. Only a live, explicitly approved snapshot can run.
#[derive(Serialize, Deserialize)]
pub(super) struct Record {
    pub source: PathBuf,
    pub format: BinaryFormat,
    digest: [u8; 32],
    from_settings: bool,
    pub failed: bool,
    pub plugins: Vec<PluginDescriptor>,
}

impl Record {
    fn file(&self, directory: &Path) -> PathBuf {
        let key = ndms_catalog::sha256(self.source.as_os_str().as_encoded_bytes());
        directory.join(format!("{key}.json"))
    }

    fn read(path: &Path) -> io::Result<Self> {
        let file = File::open(path)?;
        private::verify(&file)?;
        let mut bytes = Vec::new();
        file.take(RECORD_LIMIT + 1).read_to_end(&mut bytes)?;
        if bytes.len() as u64 > RECORD_LIMIT {
            return Err(io::ErrorKind::InvalidData.into());
        }
        let record: Self = serde_json::from_slice(&bytes)?;
        let mut ids = HashSet::new();
        if !record.source.is_absolute()
            || record.file(path.parent().unwrap()) != path
            || (!record.failed && record.plugins.is_empty())
            || record.plugins.iter().any(|plugin| {
                plugin.id.binary_format() != Some(record.format) || !ids.insert(plugin.id)
            })
        {
            return Err(io::ErrorKind::InvalidData.into());
        }
        Ok(record)
    }
}

#[derive(Default)]
pub(crate) struct Store {
    directory: Option<PathBuf>,
    pub(super) revision: AtomicU64,
    pub(super) write_failed: AtomicBool,
    pub(crate) log_failed: AtomicBool,
}

#[derive(Default)]
pub(super) struct History {
    pub records: BTreeMap<PathBuf, Record>,
    pub incomplete: bool,
}

impl Store {
    pub(crate) fn new(root: Option<&Path>) -> Self {
        Self {
            directory: root.map(|root| root.join("plugin-catalog-v1")),
            ..Self::default()
        }
    }

    pub(crate) fn log_dir(&self) -> Option<PathBuf> {
        Some(
            self.directory
                .as_ref()?
                .parent()?
                .join(crate::settings::storage::LOGS),
        )
    }

    #[cfg(any(
        unix,
        all(windows, any(target_arch = "x86_64", target_arch = "aarch64"))
    ))]
    pub(crate) fn record(
        &self,
        binary: &ndms_plugins::ApprovedBinary,
        from_settings: bool,
        plugins: Option<&[PluginDescriptor]>,
    ) {
        let Some(directory) = &self.directory else {
            return;
        };
        // macOS lists these units itself, so there is no file to check at the next start.
        if binary.unit().is_some() {
            return;
        }
        let record = Record {
            source: binary.source_path().to_owned(),
            format: binary.format(),
            digest: binary.digest(),
            from_settings,
            failed: plugins.is_none(),
            plugins: plugins.unwrap_or_default().to_vec(),
        };
        if Self::save(directory, record).is_err() {
            self.write_failed.store(true, Ordering::Release);
        }
        self.revision.fetch_add(1, Ordering::Release);
    }

    fn save(directory: &Path, mut record: Record) -> io::Result<()> {
        fs::create_dir_all(directory.parent().unwrap())?;
        match private::create_dir(directory) {
            Ok(()) => {}
            Err(e) if e.kind() == io::ErrorKind::AlreadyExists => {}
            Err(e) => return Err(e),
        }
        private::verify_directory(directory)?;
        let path = record.file(directory);
        if let Ok(previous) = Record::read(&path)
            && previous.digest == record.digest
            && previous.format == record.format
        {
            // A file picked by hand can lie outside the scan folders.
            record.from_settings &= previous.from_settings;
            if record.failed {
                record.plugins = previous.plugins;
            }
        }
        let bytes = serde_json::to_vec(&record)?;
        if bytes.len() as u64 > RECORD_LIMIT {
            return Err(io::ErrorKind::InvalidData.into());
        }
        let mut temp = tempfile::NamedTempFile::new_in(directory)?;
        private::verify(temp.as_file())?;
        temp.write_all(&bytes)?;
        temp.as_file().sync_data()?;
        temp.persist(path)?;
        Ok(())
    }

    pub(super) fn restore(&self, roots: Roots, prune: bool) -> io::Result<History> {
        let mut history = History::default();
        let Some(directory) = &self.directory else {
            return Ok(history);
        };
        if !directory.try_exists()? {
            return Ok(history);
        }
        private::verify_directory(directory)?;
        let roots = roots.resolve();
        for file in fs::read_dir(directory)? {
            let file = file?;
            let path = file.path();
            if !file.file_type()?.is_file() || path.extension().is_none_or(|ext| ext != "json") {
                continue;
            }
            let Ok(record) = Record::read(&path) else {
                history.incomplete = true;
                continue;
            };
            let in_scope = if record.from_settings {
                roots.contains(record.format, &record.source)
            } else {
                Some(true)
            };
            if in_scope.is_none() {
                history.incomplete = true;
                continue;
            }
            if in_scope == Some(false) || !record.source.try_exists().unwrap_or(true) {
                if prune && fs::remove_file(path).is_err() {
                    history.incomplete = true;
                }
                continue;
            }
            #[cfg(any(
                unix,
                all(windows, any(target_arch = "x86_64", target_arch = "aarch64"))
            ))]
            match ndms_plugins::StagedBinary::source_digest(record.format, &record.source) {
                Ok(current) if current == record.digest => {
                    history.records.insert(record.source.clone(), record);
                }
                Ok(_) => {}
                Err(_) => history.incomplete = true,
            }
        }
        Ok(history)
    }
}

#[derive(Default)]
pub(super) struct View {
    pub history: History,
    revision: Option<u64>,
    pending: Option<std::sync::mpsc::Receiver<io::Result<History>>>,
}

impl View {
    pub(super) fn poll(
        &mut self,
        ctx: &eframe::egui::Context,
        store: &std::sync::Arc<Store>,
        roots: impl FnOnce() -> Roots,
        prune: bool,
    ) {
        use std::sync::mpsc::{self, TryRecvError};
        if let Some(receiver) = &self.pending {
            match receiver.try_recv() {
                Ok(Ok(history)) => {
                    self.history = history;
                    self.pending = None;
                }
                Ok(Err(_)) | Err(TryRecvError::Disconnected) => {
                    self.history.incomplete = true;
                    self.pending = None;
                }
                Err(TryRecvError::Empty) => {}
            }
        }
        let revision = store.revision.load(Ordering::Acquire);
        if store.directory.is_some() && self.pending.is_none() && self.revision != Some(revision) {
            let prune = prune && self.revision.is_none();
            self.revision = Some(revision);
            let (sender, receiver) = mpsc::channel();
            let store = store.clone();
            let roots = roots();
            match std::thread::Builder::new()
                .name("ndms-plugin-catalog".into())
                .spawn(move || {
                    let _ = sender.send(store.restore(roots, prune));
                }) {
                Ok(_) => self.pending = Some(receiver),
                Err(_) => self.history.incomplete = true,
            }
        }
        if self.pending.is_some() {
            ctx.request_repaint_after(std::time::Duration::from_millis(50));
        }
    }

    pub(super) fn show(&self, ui: &mut eframe::egui::Ui, store: &Store, language: super::Language) {
        for (shown, line) in [
            (self.pending.is_some(), "Checking previous plug-in scans…"),
            (
                self.history.incomplete,
                "Some previous plug-in scans could not be verified.",
            ),
            (
                store.log_failed.load(Ordering::Acquire),
                "The scan log could not be saved.",
            ),
            (
                store.write_failed.load(Ordering::Acquire),
                "Some plug-in scan results could not be saved.",
            ),
        ] {
            if shown {
                ui.weak(language.text(line));
            } else {
                // The check ends on its own. The buttons below keep their ids, so a click counts.
                ui.skip_ahead_auto_ids(1);
            }
        }
    }

    pub(super) fn ready(&self) -> bool {
        self.pending.is_none()
    }
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;
    use ndms_plugins::{ApprovedBinary, PluginId, StagedBinary};

    fn fixture(root: &Path, name: &str) -> ApprovedBinary {
        let source = root.join(name);
        fs::write(&source, b"synthetic").unwrap();
        StagedBinary::stage(BinaryFormat::Vst2, &source)
            .unwrap()
            .approve()
    }

    fn descriptor() -> PluginDescriptor {
        PluginDescriptor {
            id: PluginId::Vst2(7),
            instrument: false,
            name: "Synthetic".into(),
            vendor: Some("NDMS".into()),
            version: 1,
            category: None,
            sidechain: None,
        }
    }

    #[test]
    fn f1676_results_survive_an_interruption_and_corrupt_neighbors_but_not_a_changed_file() {
        let root = tempfile::tempdir().unwrap();
        let open = || Store::new(Some(root.path()));
        let store = open();
        let good = fixture(root.path(), "good.so");
        let bad = fixture(root.path(), "bad.so");
        store.record(&good, false, Some(&[descriptor()]));
        let snapshot = || open().restore(Roots::default(), false).unwrap();
        assert_eq!(
            snapshot().records[good.source_path()].plugins,
            [descriptor()]
        );
        store.record(&bad, false, None);
        store.record(&good, false, None);
        let directory = store.directory.as_ref().unwrap();
        fs::write(directory.join("truncated.json"), b"{").unwrap();
        let history = snapshot();
        assert!(history.incomplete);
        assert!(history.records[bad.source_path()].failed);
        assert!(history.records[good.source_path()].failed);
        assert_eq!(history.records[good.source_path()].plugins, [descriptor()]);
        fs::write(bad.source_path(), b"different").unwrap();
        assert!(!snapshot().records.contains_key(bad.source_path()));
        store.record(&good, false, Some(&[descriptor()]));
        assert!(!snapshot().records[good.source_path()].failed);
        assert_eq!(fs::read(directory.join("truncated.json")).unwrap(), b"{");
    }

    #[test]
    fn f1676_prune_uses_saved_format_roots_and_keeps_manual_records() {
        let root = tempfile::tempdir().unwrap();
        let manual = fixture(root.path(), "manual.so");
        let saved = fixture(root.path(), "saved.so");
        let store = Store::new(Some(root.path()));
        store.record(&manual, false, Some(&[descriptor()]));
        store.record(&saved, true, None);
        let mut roots = Roots::default();
        roots.0[1].push(root.path().to_owned());
        assert_eq!(
            store.restore(roots.clone(), false).unwrap().records.len(),
            2
        );
        let mut other = Roots::default();
        other.0[0].push(root.path().to_owned());
        assert_eq!(
            store.restore(other.clone(), false).unwrap().records.len(),
            1
        );
        assert_eq!(
            store.restore(roots.clone(), false).unwrap().records.len(),
            2
        );
        store.restore(other, true).unwrap();
        let history = store.restore(roots.clone(), false).unwrap();
        assert_eq!(history.records.len(), 1);
        assert!(history.records.contains_key(manual.source_path()));
        fs::remove_file(manual.source_path()).unwrap();
        assert!(store.restore(roots, true).unwrap().records.is_empty());
        assert_eq!(fs::read_dir(store.directory.unwrap()).unwrap().count(), 0);
    }

    #[test]
    fn f1748_a_hand_picked_file_keeps_its_origin_only_while_it_is_the_same_file() {
        let root = tempfile::tempdir().unwrap();
        let store = Store::new(Some(root.path()));
        let manual = fixture(root.path(), "manual.so");
        let found = fixture(root.path(), "found.so");
        let listed = |prune| {
            let history = store.restore(Roots::default(), prune).unwrap();
            history.records.into_keys().collect::<Vec<_>>()
        };
        store.record(&manual, false, Some(&[descriptor()]));
        store.record(&manual, true, Some(&[descriptor()]));
        store.record(&found, true, Some(&[descriptor()]));
        assert_eq!(listed(false), [manual.source_path()]);

        fs::write(manual.source_path(), b"another version").unwrap();
        assert!(listed(false).is_empty());
        let changed = StagedBinary::stage(BinaryFormat::Vst2, manual.source_path())
            .unwrap()
            .approve();
        store.record(&changed, true, Some(&[descriptor()]));
        assert!(listed(false).is_empty());
        store.record(&changed, false, Some(&[descriptor()]));
        store.record(&changed, true, None);
        assert_eq!(listed(true), [changed.source_path()]);

        fs::remove_file(changed.source_path()).unwrap();
        assert!(listed(true).is_empty());
        let directory = store.directory.as_ref().unwrap();
        assert_eq!(fs::read_dir(directory).unwrap().count(), 0);
    }

    #[test]
    fn f1676_unsavable_catalog_preserves_the_existing_file() {
        let root = tempfile::tempdir().unwrap();
        let store = Store::new(Some(root.path()));
        let path = store.directory.as_ref().unwrap();
        fs::write(path, b"keep").unwrap();
        store.record(&fixture(root.path(), "test.so"), false, None);
        assert!(store.write_failed.load(Ordering::Acquire));
        assert!(store.restore(Roots::default(), false).is_err());
        assert_eq!(fs::read(path).unwrap(), b"keep");
    }
}
