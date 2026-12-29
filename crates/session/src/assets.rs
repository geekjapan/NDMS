// SPDX-License-Identifier: AGPL-3.0-only

use std::collections::HashMap;
use std::path::{Path, PathBuf};

use ndms_project::{ProjectDocument, ProjectError, ScriptSidecarRebase, StreamedAudio};
use serde_json::Value;

use crate::{EditPreview, ProjectSession, SessionError};

impl ProjectSession {
    /// Take an immutable edit snapshot so the WAV copy and content check can run on a worker.
    pub fn prepare_sample_relink(
        &self,
    ) -> impl FnOnce(std::fs::File) -> Result<(EditPreview, usize), SessionError> + use<> {
        let stamp = self.stamp();
        let snapshot = self.current.clone();
        move |file| {
            if !file.metadata()?.is_file() {
                return Err(SessionError::InvalidEdit("select a regular WAV file"));
            }
            let asset = StreamedAudio::stage_wav(file)?;
            let reference = asset.sample_reference()?;
            let mut count = 0;
            let preview = snapshot.build_preview(
                stamp,
                |candidate| {
                    if !matches!(
                        candidate.document.resolve_sample(&reference),
                        Err(ProjectError::MissingSample(_))
                    ) {
                        return Err(SessionError::InvalidEdit(
                            "sample is already present or its path is unsafe",
                        ));
                    }
                    let replacement = asset
                        .path()
                        .to_str()
                        .ok_or(SessionError::InvalidEdit("staged sample path is not UTF-8"))?;
                    visit_paths(&mut candidate.manifest, &mut |kind, sample| {
                        if kind == AssetKind::Sample && sample.replace('\\', "/") == reference {
                            *sample = replacement.to_owned();
                            count += 1;
                        }
                    });
                    if count == 0 {
                        return Err(SessionError::InvalidEdit(
                            "WAV content does not match a missing sample",
                        ));
                    }
                    candidate.document = std::borrow::Cow::Owned(
                        candidate.document.with_staged_streamed_audio(asset),
                    );
                    Ok(())
                },
                false,
            )?;
            Ok((preview, count))
        }
    }
}

#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
enum AssetKind {
    Sample,
    Wavetable,
    BundleFile,
}

pub(crate) struct Rebase {
    base: ProjectDocument,
    // Separate namespaces let a bundle file and a sample share the same stored string.
    paths: HashMap<(AssetKind, String), String>,
}

impl Rebase {
    pub fn new(current: &ProjectDocument, saved: ProjectDocument) -> Result<Self, SessionError> {
        let baseline = saved.manifest().clone();
        Self::from_baseline(current, saved, baseline)
    }

    pub(crate) fn from_baseline(
        current: &ProjectDocument,
        saved: ProjectDocument,
        mut after: Value,
    ) -> Result<Self, SessionError> {
        let mut before = current.manifest().clone();
        let existing_uid = before["uid"].as_str().filter(|uid| !uid.is_empty());
        if existing_uid.is_some() && before["uid"] != after["uid"] {
            return Err(SessionError::SavedDocumentMismatch);
        }
        if saved.root().as_os_str().is_empty() {
            return Err(SessionError::SavedDocumentMismatch);
        }

        before
            .as_object_mut()
            .expect("project manifest is an object")
            .remove("uid");
        after
            .as_object_mut()
            .expect("project manifest is an object")
            .remove("uid");
        let old_paths = take_paths(&mut before);
        let new_paths = take_paths(&mut after);
        if before != after
            || old_paths.len() != new_paths.len()
            || !current.same_track_sidecars(&saved)
        {
            return Err(SessionError::SavedDocumentMismatch);
        }
        let mut paths = HashMap::new();
        for ((old_kind, old), (new_kind, new)) in old_paths.into_iter().zip(new_paths) {
            if old_kind != new_kind {
                return Err(SessionError::SavedDocumentMismatch);
            }
            if paths
                .insert((old_kind, old), new.clone())
                .is_some_and(|previous| previous != new)
            {
                return Err(SessionError::SavedDocumentMismatch);
            }
        }

        let mut roots: Vec<PathBuf> = Vec::new();
        for root in saved
            .asset_roots()
            .chain(std::iter::once(current.root()))
            .chain(current.asset_roots())
        {
            if !root.as_os_str().is_empty()
                && root != saved.root()
                && !roots.iter().any(|path| path == root)
            {
                roots.push(root.to_path_buf());
            }
        }
        let base = if roots.is_empty() {
            saved
        } else {
            let reopened = ProjectDocument::open_with_roots(saved.root(), &roots)?;
            if reopened.manifest() != saved.manifest() || !reopened.same_track_sidecars(&saved) {
                return Err(SessionError::SavedDocumentMismatch);
            }
            reopened
        };
        Ok(Self { base, paths })
    }

    pub fn apply(
        &self,
        document: &ProjectDocument,
        previous: Option<&Path>,
        sidecars: Option<&mut ScriptSidecarRebase>,
        same_audio_order: bool,
    ) -> Result<ProjectDocument, SessionError> {
        let mut manifest = document.manifest().clone();
        if let Some(uid) = self.base.manifest().get("uid") {
            manifest["uid"] = uid.clone();
        }
        visit_paths(&mut manifest, &mut |kind, path| {
            if let Some(next) = self.paths.get(&(kind, path.clone())) {
                path.clone_from(next);
            }
        });
        let previous = previous.filter(|_| document.root() == self.base.root());
        let rebased = self
            .base
            .with_ephemeral_assets_for_rebase(document, previous, sidecars)?;
        let mut rebased = if same_audio_order {
            rebased.with_same_audio_order(manifest)?
        } else {
            rebased.with_session_manifest(manifest)?
        };
        rebased.rebase_pattern_rows(document);
        rebased.rebase_midi_map(document);
        Ok(rebased)
    }

    pub fn finish(self) -> ProjectDocument {
        self.base
    }
}

fn take_paths(manifest: &mut Value) -> Vec<(AssetKind, String)> {
    let mut paths = Vec::new();
    visit_paths(manifest, &mut |kind, path| {
        paths.push((kind, std::mem::take(path)))
    });
    paths
}

fn visit_paths(manifest: &mut Value, visit: &mut impl FnMut(AssetKind, &mut String)) {
    for track in array(manifest, "tracks") {
        visit_track_paths(track, visit);
    }
    if let Some(master) = manifest.get_mut("master") {
        devices(master, visit);
    }
}

fn visit_track_paths(track: &mut Value, visit: &mut impl FnMut(AssetKind, &mut String)) {
    for clip in array(track, "audioClips") {
        field(clip, "sample", AssetKind::Sample, visit);
    }
    for take in array(track, "takes") {
        field(take, "sample", AssetKind::Sample, visit);
    }
    for slot in array(track, "sessionSlots") {
        if let Some(audio) = slot.get_mut("audio") {
            field(audio, "sample", AssetKind::Sample, visit);
        }
    }
    if let Some(instrument) = track.get_mut("instrument") {
        if let Some(sampler) = instrument.get_mut("sampler") {
            field(sampler, "sample", AssetKind::Sample, visit);
        }
        for table in ["voiceSamples", "mosaicSamples", "rackGrainSamples"] {
            for sample in array(instrument, table) {
                field(sample, "sample", AssetKind::Sample, visit);
            }
        }
        for sample in array(instrument, "wavetables") {
            field(sample, "sample", AssetKind::Wavetable, visit);
        }
        field(instrument, "state", AssetKind::BundleFile, visit);
        field(instrument, "preview", AssetKind::BundleFile, visit);
    }
    field(track, "frozenState", AssetKind::BundleFile, visit);
    devices(track, visit);
    for effect in array(track, "midiEffects") {
        field(effect, "state", AssetKind::BundleFile, visit);
    }
}

pub(crate) fn check_track_assets(
    source: &ProjectDocument,
    destination: &ProjectDocument,
    row: &mut Value,
) -> Result<(), SessionError> {
    let mut result = Ok(());
    visit_track_paths(row, &mut |kind, reference| {
        if result.is_err() || reference.is_empty() {
            return;
        }
        let resolve = |document: &ProjectDocument| match kind {
            AssetKind::Sample | AssetKind::Wavetable => document.resolve_sample(reference),
            AssetKind::BundleFile => document.resolve_bundle_file(reference),
        };
        result = (|| {
            if resolve(source)? != resolve(destination)? {
                return Err(SessionError::InvalidEdit(
                    "track clipboard asset resolves to a different file",
                ));
            }
            Ok(())
        })();
    });
    result
}

fn devices(value: &mut Value, visit: &mut impl FnMut(AssetKind, &mut String)) {
    for device in array(value, "devices") {
        field(device, "state", AssetKind::BundleFile, visit);
        field(device, "preview", AssetKind::BundleFile, visit);
    }
}

fn array<'a>(value: &'a mut Value, name: &str) -> &'a mut [Value] {
    value
        .get_mut(name)
        .and_then(Value::as_array_mut)
        .map_or(&mut [], Vec::as_mut_slice)
}

fn field(
    value: &mut Value,
    name: &str,
    kind: AssetKind,
    visit: &mut impl FnMut(AssetKind, &mut String),
) {
    if let Some(Value::String(path)) = value.get_mut(name) {
        visit(kind, path);
    }
}
