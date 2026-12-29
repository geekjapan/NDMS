// SPDX-License-Identifier: AGPL-3.0-only

use std::{
    borrow::Cow,
    collections::{BTreeMap, btree_map::Entry},
    io::Write,
};

use ndms_custom::{ProgramDigest, SavedState};
use ndms_project::ProjectDocument;
use ndms_racks::{Child, RackState};
use serde_json::{Value, json};

use super::{Candidate, ClipboardBudget, SessionError};
use crate::program_authoring::{read, script_rows, source_file, unique_row};

// The authoring transaction can be undone between Copy and Paste. Keep just
// the referenced inert assets, never a live program or the entire document.
#[derive(Debug, Default, PartialEq)]
pub(in crate::device) struct CustomAssets {
    pub(in crate::device) sources: BTreeMap<String, String>,
    pub(in crate::device) samples: BTreeMap<String, Vec<u8>>,
}

impl CustomAssets {
    pub(super) fn capture_rack(
        &mut self,
        document: &ProjectDocument,
        rack: &RackState,
        budget: &mut ClipboardBudget,
    ) -> Result<(), SessionError> {
        for chain in &rack.chains {
            for child in &chain.effects {
                if child.kind == 28 && child.plugin_id.is_empty() {
                    self.capture(document, child, budget)?;
                }
            }
            if let Some(nested) = chain.instrument.payload.rack() {
                self.capture_rack(document, nested, budget)?;
            }
        }
        Ok(())
    }

    pub(super) fn capture(
        &mut self,
        document: &ProjectDocument,
        child: &Child,
        budget: &mut ClipboardBudget,
    ) -> Result<(), SessionError> {
        let Ok(state) = SavedState::from_bytes(child.payload.bytes().unwrap_or_default()) else {
            // Unknown state formats remain opaque, exactly like hosted plug-ins.
            return Ok(());
        };
        let digest = ProgramDigest::from_bytes(*state.source_fingerprint()).to_string();
        if let Entry::Vacant(entry) = self.sources.entry(digest) {
            let source = source_file(document, document.manifest(), &state)?;
            budget.write_all(source.as_bytes())?;
            entry.insert(source);
        }
        for &bytes in state.sample_fingerprints().into_iter().flatten() {
            if bytes == [0; 32] {
                continue;
            }
            let fingerprint = ProgramDigest::from_bytes(bytes);
            let digest = fingerprint.to_string();
            if self.samples.contains_key(&digest) {
                continue;
            }
            let file = format!("custom/samples/{digest}.wav");
            let rows = document.manifest()["scripting"]["samples"]
                .as_array()
                .ok_or(SessionError::MalformedField("custom samples"))?;
            if !registered(rows, &digest, &file)? {
                return Err(SessionError::InvalidEdit("custom sample is missing"));
            }
            let sample = read(document, &file, budget.0 as usize)?;
            if ProgramDigest::of(&sample) != fingerprint {
                return Err(SessionError::InvalidEdit("custom sample contents changed"));
            }
            budget.write_all(&sample)?;
            self.samples.insert(digest, sample);
        }
        Ok(())
    }

    pub(in crate::device) fn stage(&self, edit: &mut Candidate<'_>) -> Result<(), SessionError> {
        for (digest, source) in &self.sources {
            let rows = script_rows(&mut edit.manifest, "devices")?;
            let file = format!("custom/{digest}.js");
            if !registered(rows, digest, &file)? {
                rows.push(json!({"fingerprint":digest,"file":file}));
            }
            edit.document = Cow::Owned(edit.document.with_custom_source(digest, source)?);
        }
        for (digest, sample) in &self.samples {
            let rows = script_rows(&mut edit.manifest, "samples")?;
            let file = format!("custom/samples/{digest}.wav");
            if !registered(rows, digest, &file)? {
                rows.push(json!({"fingerprint":digest,"file":file}));
            }
            edit.document = Cow::Owned(edit.document.with_custom_sample(digest, sample)?);
        }
        Ok(())
    }
}

fn registered(rows: &[Value], digest: &str, file: &str) -> Result<bool, SessionError> {
    let index = unique_row(rows, "fingerprint", digest)?;
    if index != unique_row(rows, "file", file)? {
        return Err(SessionError::InvalidEdit("conflicting custom asset path"));
    }
    Ok(index.is_some())
}
