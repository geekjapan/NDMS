// SPDX-License-Identifier: AGPL-3.0-only

pub(crate) mod performance;

use std::{path::Path, sync::Arc};

use ndms_project::ProjectDocument;
use serde_json::Value;

use crate::edit::{object, validate_span};
use crate::identity::{ClipIdentity, Identities, items};
use crate::{
    CommandSnapshot, EditPreview, History, NoteId, ProjectSession, RecordedPass, SessionError,
    Snapshot, Stamp,
};

pub(super) struct Projection {
    pub(super) before: Snapshot,
    pub(super) projection: ProjectDocument,
    pub(super) baseline: Value,
    pub(super) ids: Identities,
}

pub(super) enum Assets<'a> {
    Bundle,
    Journal {
        root: &'a Path,
        document: &'a mut ProjectDocument,
    },
}

impl Snapshot {
    pub(super) fn inspect_recording(
        &self,
        expected: Stamp,
        document: &ProjectDocument,
        pass: &RecordedPass,
        assets: Assets<'_>,
    ) -> Result<Projection, SessionError> {
        let saved = matches!(assets, Assets::Bundle);
        let mut before = self.clone();
        let mut parameter_base = pass
            .parameters
            .as_ref()
            .map(|parameters| parameters.project(expected).map(std::borrow::Cow::Borrowed))
            .transpose()?;
        if let Some(bpm) = pass.opening_bpm {
            let manifest = before.document.manifest();
            let map = ndms_transport::TempoMap::from_manifest(manifest)
                .map_err(|_| SessionError::SavedDocumentMismatch)?;
            if map.has_tempo_lane() || !(1.0..=999.0).contains(&bpm) {
                return Err(SessionError::SavedDocumentMismatch);
            }
            if map.bpm_at(0.0) != bpm {
                if !manifest["transport"].is_null() && !manifest["transport"].is_object() {
                    return Err(SessionError::SavedDocumentMismatch);
                }
                let apply_opening = |document: &ProjectDocument| {
                    let mut manifest = document.manifest().clone();
                    manifest["transport"]["bpm"] = serde_json::json!(bpm);
                    document.with_manifest(manifest)
                };
                before.document = Arc::new(apply_opening(&before.document)?);
                if let Some(document) = &mut parameter_base {
                    *document = std::borrow::Cow::Owned(apply_opening(document)?);
                }
            }
        }
        let mut ids = (*before.ids).clone();
        let parameter_base = parameter_base.as_deref().unwrap_or(&before.document);
        let projection = pass.project(parameter_base, saved.then_some(document), &mut ids)?;
        let (baseline, ids) = inspect(
            &projection,
            document,
            ids,
            projection.manifest() != before.document.manifest(),
            assets,
        )?;
        Ok(Projection {
            before,
            projection,
            baseline,
            ids,
        })
    }
}

impl CommandSnapshot {
    /// Prepare a take without rebasing the song or granting access to the journal directory.
    pub fn preview_recording(
        &self,
        document: &ProjectDocument,
        pass: &RecordedPass,
        journal: &Path,
    ) -> Result<EditPreview, SessionError> {
        let root = journal.canonicalize()?;
        let mut base = (*self.current.document).clone();
        let Projection {
            projection,
            baseline,
            ids,
            ..
        } = self.current.inspect_recording(
            self.stamp,
            document,
            pass,
            Assets::Journal {
                root: &root,
                document: &mut base,
            },
        )?;
        if &baseline != projection.manifest() {
            return Err(SessionError::SavedDocumentMismatch);
        }
        self.current.build_preview(
            self.stamp,
            |edit| {
                edit.document = std::borrow::Cow::Owned(base);
                edit.manifest = document.manifest().clone();
                *edit.ids = ids;
                if let Some(parameters) = &pass.parameters {
                    edit.automation_resumes
                        .extend(parameters.targets.iter().cloned());
                }
                Ok(())
            },
            false,
        )
    }

    /// A different selection in the same review replaces only its own last unsaved edit.
    pub fn commit_recording(
        &self,
        session: &mut ProjectSession,
        mut edit: EditPreview,
        previous: Option<Stamp>,
    ) -> Result<Stamp, SessionError> {
        self.stamp.check(edit.stamp)?;
        if let Some(stamp) = previous {
            session.check_stamp(stamp)?;
            if session.is_saved_revision()
                || !matches!(session.undo.back(),
                Some(History::Snapshot(before, ..)) if Arc::ptr_eq(&before.document, &self.current.document))
            {
                return Err(SessionError::InvalidEdit("recording history changed"));
            }
            edit.stamp = stamp;
        }
        session.commit_preview_with_history(edit, previous.is_some())
    }
}

/// Project the recording back onto the old DTO shape so Save As can verify and rebase its assets.
fn inspect(
    current: &ProjectDocument,
    saved: &ProjectDocument,
    mut ids: Identities,
    mut changed: bool,
    mut assets: Assets<'_>,
) -> Result<(Value, Identities), SessionError> {
    if match assets {
        Assets::Bundle => saved.root().as_os_str().is_empty() || saved.root() == current.root(),
        Assets::Journal { .. } => saved.root() != current.root(),
    } {
        return Err(SessionError::SavedDocumentMismatch);
    }
    let old = items(&current.manifest()["tracks"]);
    let mut baseline = saved.manifest().clone();
    let next = baseline["tracks"]
        .as_array_mut()
        .ok_or(SessionError::SavedDocumentMismatch)?;
    if old.len() != next.len() {
        return Err(SessionError::SavedDocumentMismatch);
    }
    for ((old, next), ids) in old.iter().zip(next).zip(&mut ids.0) {
        match old["type"].as_u64().unwrap_or(0) {
            0 => {
                for key in ["audioClips", "takes"] {
                    let count = items(&old[key]).len();
                    if items(&next[key]).len() < count {
                        return Err(SessionError::SavedDocumentMismatch);
                    }
                    for clip in &items(&next[key])[count..] {
                        match &mut assets {
                            Assets::Bundle => {
                                validate_recorded_audio(saved, clip, key, saved.root())?;
                            }
                            Assets::Journal { root, document } => {
                                let path = validate_recorded_audio(saved, clip, key, root)?;
                                **document = document.with_sample_file(root, &path)?;
                            }
                        }
                        if key == "audioClips" {
                            ids.audio.push(ClipIdentity::from_clip(clip));
                        }
                        changed = true;
                    }
                    truncate(old, next, key, count)?;
                }
            }
            1 => changed |= inspect_midi(old, next, &mut ids.midi)?,
            _ => {}
        }
    }
    changed |= restore_recorded_tempo(current.manifest(), &mut baseline)?;
    if !changed {
        return Err(SessionError::InvalidEdit(
            "saved bundle contains no recorded additions",
        ));
    }
    Ok((baseline, ids))
}

fn inspect_midi(
    old: &Value,
    next: &mut Value,
    midi: &mut Vec<ClipIdentity>,
) -> Result<bool, SessionError> {
    let mut changed = false;
    let before = items(&old["midiClips"]);
    let after = items(&next["midiClips"]);
    if after.len() < before.len() {
        return Err(SessionError::SavedDocumentMismatch);
    }
    for clip in &after[before.len()..] {
        validate_midi_clip(clip)?;
        midi.push(ClipIdentity::from_clip(clip));
        changed = true;
    }
    if let Some(after) = next.get_mut("midiClips").and_then(Value::as_array_mut) {
        for ((before, after), id) in before.iter().zip(after).zip(&mut *midi) {
            if before == after {
                continue;
            }
            let new_notes = validate_extended_midi(before, after)?;
            id.notes.extend((0..new_notes).map(|_| NoteId::new()));
            changed = true;
        }
    }
    truncate(old, next, "midiClips", before.len())?;
    Ok(changed)
}

fn restore_recorded_tempo(old: &Value, saved: &mut Value) -> Result<bool, SessionError> {
    use SessionError::SavedDocumentMismatch as Mismatch;
    use ndms_transport::TempoMap;

    let before = items(&old["master"]["automation"]);
    let after = items(&saved["master"]["automation"]);
    let tempo = |lane: &&Value| lane["target"].as_i64() == Some(6);
    let Some(lane) = after.iter().find(tempo) else {
        return Ok(false);
    };
    let existing = before.iter().find(tempo);
    if existing == Some(lane) {
        return Ok(false);
    }
    if existing.is_some_and(|original| {
        !original["points"].is_null()
            && original["points"]
                .as_array()
                .is_none_or(|points| !points.is_empty())
    }) {
        return Err(Mismatch);
    }
    let clock = TempoMap::from_manifest(saved).map_err(|_| Mismatch)?;
    let points = lane["points"].as_array().ok_or(Mismatch)?;
    let Some((first, steps)) = points.split_first() else {
        return Err(Mismatch);
    };
    // Only the recorder's initial value and pairs of instantaneous steps are allowed.
    let point = |p: &Value| -> Result<(f64, f64), SessionError> {
        let beat = p["beat"].as_f64().ok_or(Mismatch)?;
        let bpm = p["value"].as_f64().ok_or(Mismatch)?;
        if p.as_object().is_none_or(|o| o.len() != 3)
            || p["curve"].as_f64() != Some(0.0)
            || !(20.0..=300.0).contains(&bpm)
        {
            return Err(Mismatch);
        }
        Ok((beat, bpm))
    };
    let (mut last, mut previous) = point(first)?;
    if last != 0.0 || !steps.len().is_multiple_of(2) || !clock.has_tempo_lane() {
        return Err(Mismatch);
    }
    for pair in steps.chunks_exact(2) {
        let (beat, bpm) = point(&pair[1])?;
        if beat <= last
            || point(&pair[0])? != (beat, previous)
            || clock.bpm_at(beat) != f64::from(bpm as f32)
        {
            return Err(Mismatch);
        }
        last = beat;
        previous = bpm;
    }

    if let Some(original) = existing {
        let lanes = saved["master"]["automation"]
            .as_array_mut()
            .ok_or(Mismatch)?;
        let lane = lanes
            .iter_mut()
            .find(|row| row["target"].as_i64() == Some(6))
            .ok_or(Mismatch)?;
        restore(original, lane, "points")?;
    } else {
        if after.len() != before.len() + 1
            || after.last() != Some(lane)
            || lane.as_object().is_none_or(|o| o.len() != 2)
        {
            return Err(Mismatch);
        }
        let master = &mut saved["master"];
        truncate(&old["master"], master, "automation", before.len())?;
        if old["master"].is_null() && master.as_object().is_some_and(|o| o.is_empty()) {
            restore(old, saved, "master")?;
        }
    }
    Ok(true)
}

fn truncate(
    old: &Value,
    current: &mut Value,
    key: &'static str,
    count: usize,
) -> Result<(), SessionError> {
    match old.get(key) {
        None | Some(Value::Null) if items(&current[key]).len() > count => {
            restore(old, current, key)
        }
        Some(Value::Array(_)) if items(&current[key]).len() > count => {
            current[key]
                .as_array_mut()
                .expect("array length was checked")
                .truncate(count);
            Ok(())
        }
        _ => Ok(()),
    }
}

fn restore(old: &Value, current: &mut Value, key: &'static str) -> Result<(), SessionError> {
    let current = object(current, "recorded item")?;
    if let Some(value) = old.get(key) {
        current.insert(key.into(), value.clone());
    } else {
        current.remove(key);
    }
    Ok(())
}

fn validate_recorded_audio(
    document: &ProjectDocument,
    geometry: &Value,
    key: &str,
    root: &Path,
) -> Result<std::path::PathBuf, SessionError> {
    let sample = geometry["sample"]
        .as_str()
        .ok_or(SessionError::MalformedField("sample"))?;
    let path = document.resolve_sample(sample)?;
    if !path.starts_with(root) {
        return Err(SessionError::InvalidEdit(
            "recorded audio is outside its approved directory",
        ));
    }
    let time = if key == "takes" {
        "originBeat"
    } else {
        "startBeat"
    };
    let position = geometry[time]
        .as_f64()
        .ok_or(SessionError::MalformedField("recorded beat"))?;
    let offset = geometry["sourceOffsetFrames"].as_f64().unwrap_or(0.);
    let frames = geometry["lengthFrames"].as_u64().unwrap_or(0);
    if !position.is_finite()
        || position < 0.
        || !offset.is_finite()
        || offset < 0.
        || frames == 0
        || frames > i64::MAX as u64
    {
        return Err(SessionError::InvalidEdit("invalid recorded audio geometry"));
    }
    Ok(path)
}

fn validate_midi_clip(clip: &Value) -> Result<(), SessionError> {
    let start = clip["startBeat"]
        .as_f64()
        .ok_or(SessionError::MalformedField("startBeat"))?;
    let length = clip["lengthBeats"]
        .as_f64()
        .ok_or(SessionError::MalformedField("lengthBeats"))?;
    validate_span(start, length)?;
    for note in items(&clip["notes"]) {
        validate_note(note, start)?;
    }
    Ok(())
}

fn validate_note(note: &Value, clip_start: f64) -> Result<(), SessionError> {
    let start = if note["start"].is_null() {
        0.
    } else {
        note["start"]
            .as_f64()
            .ok_or(SessionError::MalformedField("note.start"))?
    };
    let length = note["length"]
        .as_f64()
        .ok_or(SessionError::MalformedField("note.length"))?;
    if clip_start == 0.0 && start < 0.0 {
        validate_span(0.0, length)?;
        if !start.is_finite() || !(start + length).is_finite() {
            return Err(SessionError::InvalidEdit("invalid recorded MIDI pickup"));
        }
    } else {
        validate_span(start, length)?;
    }
    if !note["pitch"].is_null() && note["pitch"].as_u64().is_none_or(|pitch| pitch > 127)
        || !note["velocity"].is_null()
            && !note["velocity"]
                .as_f64()
                .is_some_and(|velocity| (0. ..=1.).contains(&velocity))
    {
        return Err(SessionError::InvalidEdit("invalid recorded MIDI note"));
    }
    Ok(())
}

fn validate_extended_midi(old: &Value, next: &mut Value) -> Result<usize, SessionError> {
    if !old["loop"].is_null() || old["clipSourceId"].as_u64().unwrap_or(0) != 0 {
        return Err(SessionError::InvalidEdit(
            "recording edits a looped or linked MIDI clip",
        ));
    }
    let start = next["startBeat"].as_f64().unwrap_or(0.);
    let length = next["lengthBeats"]
        .as_f64()
        .ok_or(SessionError::MalformedField("lengthBeats"))?;
    validate_span(start, length)?;
    let old_start = old["startBeat"].as_f64().unwrap_or(0.0);
    if start > old_start {
        return Err(SessionError::InvalidEdit(
            "recording moves a MIDI clip later",
        ));
    }
    let mut shifted;
    let before = if start < old_start {
        shifted = old.clone();
        RecordedPass::extend_midi_clip_left(&mut shifted, start);
        &shifted
    } else {
        old
    };
    if length < before["lengthBeats"].as_f64().unwrap_or(0.) {
        return Err(SessionError::InvalidEdit("recording shrinks a MIDI clip"));
    }
    let new_notes = appended(before, next, "notes")?;
    for note in new_notes {
        validate_note(note, start)?;
    }
    let new_notes = new_notes.len();
    appended(before, next, "events")?;
    validate_controllers(before, next)?;
    for key in ["startBeat", "lengthBeats", "notes", "events", "controllers"] {
        restore(old, next, key)?;
    }
    Ok(new_notes)
}

fn appended<'a>(
    old: &Value,
    next: &'a Value,
    key: &'static str,
) -> Result<&'a [Value], SessionError> {
    if !next[key].is_null() && !next[key].is_array() || !old[key].is_null() && !old[key].is_array()
    {
        return Err(SessionError::MalformedField(key));
    }
    items(&next[key])
        .strip_prefix(items(&old[key]))
        .ok_or(SessionError::SavedDocumentMismatch)
}

fn validate_controllers(old: &Value, new: &Value) -> Result<(), SessionError> {
    let before = items(&old["controllers"]);
    let after = items(&new["controllers"]);
    if after.len() < before.len() || !new["controllers"].is_array() && !new["controllers"].is_null()
    {
        return Err(SessionError::MalformedField("controllers"));
    }
    for (index, curve) in after.iter().enumerate() {
        let fields = curve
            .as_object()
            .ok_or(SessionError::MalformedField("controller curve"))?;
        if let Some(old_curve) = before.get(index) {
            let old_fields = old_curve
                .as_object()
                .ok_or(SessionError::MalformedField("controller curve"))?;
            let stable = |key: &str| !matches!(key, "beats" | "values" | "curves");
            if old_fields
                .iter()
                .filter(|(key, _)| stable(key))
                .ne(fields.iter().filter(|(key, _)| stable(key)))
            {
                return Err(SessionError::SavedDocumentMismatch);
            }
        }
        if before.get(index) == Some(curve) {
            continue;
        }
        if curve["ctl"].as_u64().is_none_or(|ctl| ctl > 129) {
            return Err(SessionError::MalformedField("controller number"));
        }
        let beats = curve["beats"]
            .as_array()
            .ok_or(SessionError::MalformedField("controller beats"))?;
        let values = curve["values"]
            .as_array()
            .ok_or(SessionError::MalformedField("controller values"))?;
        if values.len() != beats.len()
            || beats.iter().any(|beat| {
                beat.as_f64()
                    .is_none_or(|beat| !beat.is_finite() || beat < 0.)
            })
            || values
                .iter()
                .any(|value| value.as_f64().is_none_or(|value| !value.is_finite()))
        {
            return Err(SessionError::InvalidEdit(
                "invalid recorded controller points",
            ));
        }
    }
    Ok(())
}
