// SPDX-License-Identifier: AGPL-3.0-only

use super::{
    super::{BrowserState, folders, supported},
    *,
};
use crate::settings::loc;
use ndms_import::SampleFactSource;
use ndms_mcp::{ApprovedSample, McpServer, SampleFolderIndex, TempoSource};
use ndms_scripts::LibraryDirectory;
use std::{io, time::Instant};

#[derive(Default)]
pub(super) struct Sharing {
    roots: BTreeMap<PathBuf, Arc<LibraryDirectory>>,
    published: Option<SampleFolderIndex>,
    dirty: bool,
    checked: Option<Instant>,
    error: Option<&'static str>,
}

impl Sharing {
    pub(super) fn index_started(&mut self) {
        self.dirty |= !self.roots.is_empty();
    }

    pub(super) fn invalidate(&mut self) {
        if self.published.take().is_some() {
            self.dirty = true;
        }
    }

    fn check_roots(&mut self) {
        if self.roots.is_empty()
            || (!self.dirty
                && self
                    .checked
                    .is_some_and(|t| t.elapsed() < Duration::from_secs(1)))
        {
            return;
        }
        self.checked = Some(Instant::now());
        let before = self.roots.len();
        self.roots.retain(|_, dir| dir.check_current().is_ok());
        if self.roots.len() != before {
            self.invalidate();
            self.error =
                Some("A shared folder changed or went offline. Refresh Files and share it again.");
        }
    }

    fn add(&mut self, path: &Path, item: Indexed) {
        let Some(index) = &mut self.published else {
            return;
        };
        let Some((root, directory)) = self.roots.iter().find(|(root, _)| path.starts_with(root))
        else {
            return;
        };
        let (Some(absolute), Some(relative), Some(name)) = (
            path.to_str(),
            path.strip_prefix(root).ok().and_then(Path::to_str),
            path.file_name().and_then(|s| s.to_str()),
        ) else {
            return;
        };
        let facts = item.facts;
        let sample = ApprovedSample {
            id: index.id_for(absolute),
            name: name.to_owned(),
            kind: match facts.kind {
                SampleKind::Unknown => ndms_mcp::SampleKind::Unknown,
                SampleKind::Loop => ndms_mcp::SampleKind::Loop,
                SampleKind::OneShot => ndms_mcp::SampleKind::OneShot,
            },
            bpm: facts.bpm,
            key: facts.key.map(|key| key.to_string()),
            duration_sec: item.duration,
            bpm_source: match facts.bpm_source {
                SampleFactSource::Name => TempoSource::Name,
                SampleFactSource::Duration => TempoSource::Duration,
                SampleFactSource::Audio => TempoSource::Audio,
                SampleFactSource::None => TempoSource::None,
                SampleFactSource::Folder => TempoSource::Folder,
            },
            timbre: Some(item.timbre),
        };
        let pitch_only = facts.key.is_some_and(|key| key.mode == SampleKeyMode::Note);
        let directory = Arc::clone(directory);
        let file = path.to_owned();
        if index
            .insert(sample, relative, pitch_only, move || {
                directory.check_current().is_ok() && signature(&file) == Some(item.signature)
            })
            .is_err()
        {
            index.skip(absolute);
            self.error = Some("Some sample names or metadata could not be shared.");
        }
    }

    pub(super) fn completed(&mut self, path: &Path, item: Option<Indexed>) {
        if let Some(item) = item {
            self.add(path, item);
        } else if let Some(index) = &mut self.published
            && let Some(path) = path.to_str()
        {
            index.skip(path);
        }
    }

    pub(super) fn finish(&mut self) {
        if let Some(index) = &mut self.published {
            index.finish();
        }
    }
}

impl Index {
    pub(in crate::browser) fn retain_shared_roots(&mut self, roots: &[PathBuf]) {
        self.sharing.roots.retain(|root, _| roots.contains(root));
        self.sharing.invalidate();
    }
}

impl BrowserState {
    pub(crate) fn show_mcp_sample_folders(&mut self, ui: &mut Ui, server: &mut McpServer) -> bool {
        let share = &mut self.index.sharing;
        ui.strong(loc("Sample folders"));
        if self.preferences.roots.is_empty() && self.pack_roots.is_empty() {
            ui.label(loc("Add a sample folder in Files to share its index."));
            return false;
        }
        ui.label(loc("Share file names, tempo, key, type, duration and similar sounds for this connection. Search includes subfolder names. Audio and full paths stay private."));
        // A pack shared before registering its parent must still be revocable.
        let mut seen = BTreeSet::new();
        for root in self.preferences.roots.iter().chain(&self.pack_roots) {
            if !seen.insert(root) {
                continue;
            }
            let mut selected = share.roots.contains_key(root);
            let label = folders::label(&self.preferences, root);
            if ui
                .push_id(root, |ui| {
                    ui.checkbox(&mut selected, format!("Share folder · {label}"))
                        .on_hover_text(root.display().to_string())
                })
                .inner
                .changed()
            {
                share.error = None;
                if selected {
                    match LibraryDirectory::open(root, false) {
                        Ok(directory) => {
                            share.roots.insert(root.clone(), Arc::new(directory));
                        }
                        Err(_) => {
                            share.error =
                                Some("This folder is unavailable. Refresh Files and try again.");
                            continue;
                        }
                    }
                } else {
                    share.roots.remove(root);
                }
                share.invalidate();
                share.dirty = true;
            }
        }
        if !share.roots.is_empty() {
            ui.small(loc(
                "Clear all folder checkboxes to share comparison candidates instead.",
            ));
        }
        if let Some(error) = share.error {
            ui.colored_label(theme::role("Danger"), error);
        }
        if let Err(err) = self.sync_mcp_sample_folders(server) {
            ui.colored_label(theme::role("Danger"), err.to_string());
        }
        !self.index.sharing.roots.is_empty()
    }

    pub(crate) fn clear_mcp_sample_folders(&mut self) {
        self.index.sharing = Sharing::default();
    }

    pub(crate) fn sync_mcp_sample_folders(&mut self, server: &mut McpServer) -> io::Result<()> {
        let share = &mut self.index.sharing;
        share.check_roots();
        if !share.dirty {
            return Ok(());
        }
        if share.roots.is_empty() || self.index.refresh.is_some() {
            server.set_sample_catalog(None)?;
        } else {
            share.published = Some(SampleFolderIndex::default());
            for entry in &self.library {
                if let Some(&item) = self.index.entries.get(&entry.path) {
                    share.add(&entry.path, item);
                } else if let Some(worker) = &self.index.worker
                    && supported(&entry.path)
                    && !self.index.skipped.contains(&entry.path)
                    && share.roots.keys().any(|r| entry.path.starts_with(r))
                    && let Some(path) = entry.path.to_str()
                    && let Some(index) = &mut share.published
                {
                    let priority = worker.prioritize.clone();
                    let file = entry.path.clone();
                    index.queue(path, move || {
                        let _ = priority.try_send(file.clone());
                    });
                }
            }
            server.set_sample_catalog(share.published.as_ref().map(SampleFolderIndex::catalog))?;
        }
        share.dirty = false;
        Ok(())
    }
}
