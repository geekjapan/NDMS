// SPDX-License-Identifier: AGPL-3.0-only
// Bundle sidecar names follow Nota ProjectStore.cs at ea4778c2.
// Copyright (c) 2026 Nota DAW Team and contributors. See AUTHORS and LICENSES/.

use std::collections::BTreeSet;
use std::fs::File;
use std::io::Read;
use std::path::Path;

use serde_json::Value;

use crate::{ProjectDocument, ProjectError, StagedState, is_missing};

const SCRIPT_LIMIT: usize = 256 * 1024;
const SAMPLE_LIMIT: usize = 16 * 1024 * 1024 + 44;

impl ProjectDocument {
    /// Stages inert bytes at an exact Nota sidecar name, without changing the source bundle.
    pub fn with_script_sidecar(&self, reference: &str, bytes: &[u8]) -> Result<Self, ProjectError> {
        let (limit, binary) = sidecar_limit(reference)?;
        if bytes.len() > limit
            || (!binary && (str::from_utf8(bytes).is_err() || bytes.contains(&0)))
        {
            return Err(ProjectError::InvalidManifest(format!(
                "invalid script sidecar {reference}"
            )));
        }
        let mut document = self.clone();
        if let Some(id) = script_id(reference) {
            document.removed_script_items.remove(id);
        }
        if self.read_script_sidecar(reference, limit)?.as_deref() != Some(bytes) {
            document
                .staged_scripts
                .insert(reference.to_owned(), StagedState::new(bytes)?);
        }
        Ok(document)
    }

    /// Returns the private path for an exact staged sidecar, if this revision owns it.
    pub fn staged_script_sidecar(&self, reference: &str) -> Option<&Path> {
        self.staged_scripts.get(reference).map(StagedState::path)
    }

    /// Drops pending bytes when this revision no longer references the given sidecar.
    pub fn without_staged_script_sidecar(&self, reference: &str) -> Self {
        let mut document = self.clone();
        document.staged_scripts.remove(reference);
        document
    }

    /// Records an explicit removal of a script item by its Nota UUID.
    pub fn with_script_removal(&self, id: &str) -> Result<Self, ProjectError> {
        if !is_script_uuid(id) {
            return Err(ProjectError::InvalidManifest(
                "invalid script item ID".into(),
            ));
        }
        let mut document = self.clone();
        document.removed_script_items.insert(id.into());
        document
            .staged_scripts
            .retain(|reference, _| script_id(reference) != Some(id));
        Ok(document)
    }

    /// Lists explicit script removals for the save transaction.
    pub fn removed_script_items(&self) -> impl Iterator<Item = &str> {
        self.removed_script_items.iter().map(String::as_str)
    }

    /// Compares pending sidecar edits when the two revisions share the same bundle root.
    pub fn same_script_edits(&self, other: &Self) -> bool {
        self.removed_script_items == other.removed_script_items
            && self.staged_scripts.len() == other.staged_scripts.len()
            && self.staged_scripts.iter().all(|(reference, file)| {
                other.staged_script_sidecar(reference) == Some(file.path())
            })
    }

    pub(super) fn rebase_script_sidecars(&mut self, source: &Self) -> Result<(), ProjectError> {
        self.staged_scripts.clone_from(&source.staged_scripts);
        self.removed_script_items
            .clone_from(&source.removed_script_items);
        if self.root() == source.root() || source.root().as_os_str().is_empty() {
            return Ok(());
        }
        for collection in ["items", "devices", "samples"] {
            for entry in source.manifest()["scripting"][collection]
                .as_array()
                .into_iter()
                .flatten()
            {
                let Some(reference) = entry["file"].as_str() else {
                    continue;
                };
                let Ok((limit, _)) = sidecar_limit(reference) else {
                    continue;
                };
                if self.staged_scripts.contains_key(reference) {
                    continue;
                }
                if let Some(before) = source.read_script_sidecar(reference, limit)?
                    && self.read_script_sidecar(reference, limit)?.as_deref() != Some(&before)
                {
                    self.staged_scripts
                        .insert(reference.to_owned(), StagedState::new(&before)?);
                }
            }
        }
        Ok(())
    }

    pub(super) fn reconcile_script_edits(
        &mut self,
        saved: &Self,
        snapshot: &Self,
    ) -> Result<(), ProjectError> {
        // A saved deletion has no pending removal until that item returns to disk.
        let snapshot_ids: BTreeSet<_> = script_item_ids(snapshot.manifest()).collect();
        self.removed_script_items = script_item_ids(saved.manifest())
            .filter(|id| !snapshot_ids.contains(id))
            .map(str::to_owned)
            .collect();

        let mut unchanged = Vec::new();
        for reference in self.staged_scripts.keys() {
            let (limit, _) = sidecar_limit(reference)?;
            if self.read_script_sidecar(reference, limit)?
                == saved.read_script_sidecar(reference, limit)?
            {
                unchanged.push(reference.clone());
            }
        }
        for reference in unchanged {
            self.staged_scripts.remove(&reference);
        }
        Ok(())
    }

    fn read_script_sidecar(
        &self,
        reference: &str,
        limit: usize,
    ) -> Result<Option<Vec<u8>>, ProjectError> {
        let path = match self.resolve_bundle_file(reference) {
            Ok(path) => path,
            Err(error) if is_missing(&error) || matches!(error, ProjectError::MissingSample(_)) => {
                return Ok(None);
            }
            Err(error) => return Err(error),
        };
        let file = File::open(&path).map_err(|error| ProjectError::io(&path, error))?;
        let mut bytes = Vec::new();
        file.take(limit as u64 + 1)
            .read_to_end(&mut bytes)
            .map_err(|error| ProjectError::io(&path, error))?;
        if bytes.len() > limit {
            return Err(ProjectError::InvalidManifest(format!(
                "script sidecar is too large: {reference}"
            )));
        }
        Ok(Some(bytes))
    }
}

fn script_item_ids(manifest: &Value) -> impl Iterator<Item = &str> {
    manifest["scripting"]["items"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|entry| entry["id"].as_str())
        .filter(|id| is_script_uuid(id))
}

fn sidecar_limit(reference: &str) -> Result<(usize, bool), ProjectError> {
    let js = script_id(reference).is_some();
    let custom = reference
        .strip_prefix("custom/")
        .and_then(|name| name.strip_suffix(".js"));
    let sample = reference
        .strip_prefix("custom/samples/")
        .and_then(|name| name.strip_suffix(".wav"));
    let valid_digest = |name: &str| name.len() == 64 && name.bytes().all(|c| c.is_ascii_hexdigit());
    if js || custom.is_some_and(valid_digest) {
        Ok((SCRIPT_LIMIT, false))
    } else if sample.is_some_and(valid_digest) {
        Ok((SAMPLE_LIMIT, true))
    } else {
        Err(ProjectError::UnsafeReference(reference.into()))
    }
}

fn script_id(reference: &str) -> Option<&str> {
    let name = reference.strip_prefix("scripting/")?;
    name.strip_suffix(".js")
        .or_else(|| name.strip_suffix(".patch.json"))
        .filter(|id| is_script_uuid(id))
}

pub(super) fn is_script_uuid(value: &str) -> bool {
    value.len() == 36
        && value.bytes().enumerate().all(|(index, byte)| {
            if [8, 13, 18, 23].contains(&index) {
                byte == b'-'
            } else {
                byte.is_ascii_digit() || (b'a'..=b'f').contains(&byte)
            }
        })
}
