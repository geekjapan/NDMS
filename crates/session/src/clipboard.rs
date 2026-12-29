// SPDX-License-Identifier: AGPL-3.0-only

use std::borrow::Cow;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use ndms_project::{ProjectDocument, StagedAudioBacking};
use serde_json::{Value, json};

use crate::edit::{Candidate, list, object, set_number, validate_position, validate_span};
use crate::identity::{ClipPosition, items};
use crate::{ClipId, ClipKind, ProjectSession, SessionError, TrackId};

mod range;

pub(crate) use range::{BlockAction, carve_range, paste_range, place_block};

/// An arrangement clip captured from this project generation, independent of its source clip.
#[derive(Clone, Debug, PartialEq)]
pub struct ClipSnapshot(Arc<ClipboardData>);

#[derive(Debug, PartialEq)]
struct ClipboardData {
    generation: u64,
    track: TrackId,
    kind: ClipKind,
    clip: Value,
    articulation_map: Option<Value>,
    sample: Option<Sample>,
    take: Option<(Value, Sample)>,
    range_automation: Option<range::AutomationSlice>,
}

#[derive(Debug, PartialEq)]
struct Sample {
    root: PathBuf,
    file: PathBuf,
    import: Option<Arc<StagedAudioBacking>>,
}

impl ClipSnapshot {
    pub fn kind(&self) -> ClipKind {
        self.0.kind
    }

    pub fn name(&self) -> Option<&str> {
        self.0.clip["name"].as_str()
    }

    pub fn source_track(&self) -> TrackId {
        self.0.track
    }

    pub fn start_beat(&self) -> f64 {
        self.0.clip["startBeat"].as_f64().unwrap_or_default()
    }

    /// The copied clip for a Session slot of `track`. Its take lane stays behind when the
    /// clip leaves its track.
    pub(crate) fn slot_clip(
        &self,
        edit: &mut Candidate<'_>,
        track: usize,
    ) -> Result<Value, SessionError> {
        self.check_destination(edit, track)?;
        let mut clip = self.0.clip.clone();
        if let Some(sample) = &self.0.sample {
            sample.restore(edit, &mut clip)?;
        }
        let takes = items(&edit.manifest["tracks"][track]["takes"]);
        if edit.ids.0[track].id != self.0.track
            || !takes.iter().any(|take| take["id"] == clip["takeId"])
        {
            object(&mut clip, "clip")?.remove("takeId");
        }
        Ok(clip)
    }

    fn check_destination(&self, edit: &Candidate<'_>, track: usize) -> Result<(), SessionError> {
        if self.0.generation != edit.generation {
            return Err(SessionError::InvalidEdit(
                "clipboard clip belongs to a different project generation",
            ));
        }
        if let Some(map) = &self.0.articulation_map
            && *map != edit.manifest["tracks"][track]["articulationMap"]
        {
            return Err(SessionError::InvalidEdit(
                "destination track has a different articulation map",
            ));
        }
        Ok(())
    }
}

impl ProjectSession {
    /// Captures the authored clip data and the authority for its exact sample file.
    pub fn copy_clip(&self, clip: ClipId) -> Result<ClipSnapshot, SessionError> {
        let pos = self
            .current
            .ids
            .clip_position(clip)
            .ok_or(SessionError::UnknownClip(clip))?;
        let clip = &self.document().manifest()["tracks"][pos.track][pos.kind.field()][pos.index];
        self.capture_clip(pos, clip, None)
    }

    fn capture_clip(
        &self,
        pos: ClipPosition,
        clip: &Value,
        range_automation: Option<range::AutomationSlice>,
    ) -> Result<ClipSnapshot, SessionError> {
        let track = &self.document().manifest()["tracks"][pos.track];
        let articulation_map = (pos.kind == ClipKind::Midi
            && items(&clip["notes"])
                .iter()
                .any(|note| note["articulation"].as_u64().is_some_and(|id| id != 0)))
        .then(|| track["articulationMap"].clone());
        let (sample, take) = match pos.kind {
            ClipKind::Midi => (None, None),
            ClipKind::Audio => (
                Some(Sample::capture(self.document(), clip)?),
                capture_take(self.document(), track, clip)?,
            ),
        };
        Ok(ClipSnapshot(Arc::new(ClipboardData {
            generation: self.stamp().generation,
            track: self.current.ids.0[pos.track].id,
            kind: pos.kind,
            clip: clip.clone(),
            articulation_map,
            sample,
            take,
            range_automation,
        })))
    }
}

pub(crate) fn paste(
    edit: &mut Candidate<'_>,
    track: TrackId,
    start: f64,
    snapshot: &ClipSnapshot,
) -> Result<(), SessionError> {
    let source = &snapshot.0;
    let destination = edit.track_index(track)?;
    snapshot.check_destination(edit, destination)?;
    edit.clip_track(destination, source.kind)?;
    let mut clip = source.clip.clone();
    let previous_start = snapshot.start_beat();
    match source.kind {
        ClipKind::Midi => {
            let length = clip["lengthBeats"]
                .as_f64()
                .ok_or(SessionError::MalformedField("lengthBeats"))?;
            validate_span(start, length)?;
        }
        ClipKind::Audio => {
            validate_position(start)?;
            if !clip["retainedTiming"].is_null() && start != previous_start {
                return Err(SessionError::InvalidEdit(
                    "audio clips with retained timing cannot change beat",
                ));
            }
            if let Some(sample) = &source.sample {
                sample.restore(edit, &mut clip)?;
            }
            if let Some((take, sample)) = &source.take {
                let mut take = take.clone();
                sample.restore(edit, &mut take)?;
                let (id, group) = fresh_take_ids(&edit.manifest)?;
                let origin = take["originBeat"].as_f64().unwrap_or_default();
                let next_origin = origin + (start - previous_start);
                if !next_origin.is_finite() {
                    return Err(SessionError::InvalidEdit("pasted take has invalid timing"));
                }
                set_number(&mut take, "originBeat", next_origin, 0.)?;
                take["id"] = json!(id);
                take["group"] = json!(group);
                clip["takeId"] = json!(id);
                list(&mut edit.manifest["tracks"][destination], "takes")?.push(take);
            }
        }
    }
    object(&mut clip, "clip")?.remove("clipSourceId");
    set_number(&mut clip, "startBeat", start, 0.)?;
    edit.insert_clip(destination, source.kind, clip)
}

fn capture_take(
    document: &ProjectDocument,
    track: &Value,
    clip: &Value,
) -> Result<Option<(Value, Sample)>, SessionError> {
    if clip["takeId"].is_null() || clip["takeId"].as_u64() == Some(0) {
        return Ok(None);
    }
    let id = clip["takeId"]
        .as_i64()
        .filter(|id| i32::try_from(*id).is_ok() && *id > 0)
        .ok_or(SessionError::MalformedField("takeId"))?;
    let mut matching = items(&track["takes"])
        .iter()
        .filter(|take| take["id"].as_i64() == Some(id));
    let take = matching.next().ok_or(SessionError::InvalidEdit(
        "clipboard clip has no matching take",
    ))?;
    if matching.next().is_some() {
        return Err(SessionError::InvalidEdit(
            "clipboard clip has ambiguous takes",
        ));
    }
    Ok(Some((take.clone(), Sample::capture(document, take)?)))
}

fn fresh_take_ids(manifest: &Value) -> Result<(i32, i32), SessionError> {
    let mut ids = std::collections::HashSet::new();
    let mut groups = std::collections::HashSet::new();
    for track in items(&manifest["tracks"]) {
        for take in items(&track["takes"]) {
            ids.extend(take["id"].as_i64());
            groups.extend(take["group"].as_i64());
        }
        for clip in items(&track["audioClips"]) {
            ids.extend(clip["takeId"].as_i64());
        }
        for slot in items(&track["sessionSlots"]) {
            ids.extend(slot["audio"]["takeId"].as_i64());
        }
    }
    let next = |used: &std::collections::HashSet<i64>| {
        (1..=i32::MAX)
            .find(|id| !used.contains(&i64::from(*id)))
            .ok_or(SessionError::InvalidEdit("take identity space exhausted"))
    };
    Ok((next(&ids)?, next(&groups)?))
}

impl Sample {
    fn capture(document: &ProjectDocument, node: &Value) -> Result<Self, SessionError> {
        let reference = sample_reference(node)?;
        let file = document.resolve_sample(reference)?;
        let root = document
            .sample_files()
            .find_map(|(root, granted)| (granted == file).then_some(root))
            .or_else(|| {
                let bundle = (!Path::new(reference).is_absolute()).then_some(document.root());
                bundle
                    .into_iter()
                    .chain(document.asset_roots())
                    .find(|root| !root.as_os_str().is_empty() && file.starts_with(root))
            })
            .ok_or(SessionError::InvalidEdit(
                "clipboard sample has no approved source",
            ))?
            .to_path_buf();
        let import = document.staged_wav(&file).cloned();
        Ok(Self { root, file, import })
    }

    fn restore(&self, edit: &mut Candidate<'_>, node: &mut Value) -> Result<(), SessionError> {
        let reference = sample_reference(node)?;
        if self
            .import
            .as_ref()
            .is_none_or(|identity| edit.document.staged_wav(&self.file) == Some(identity))
            && edit
                .document
                .resolve_sample(reference)
                .is_ok_and(|file| file == self.file)
        {
            return Ok(());
        }
        let reference = self.file.to_str().ok_or(SessionError::InvalidEdit(
            "clipboard sample path cannot be stored in the project",
        ))?;
        let document = if let Some(identity) = &self.import {
            let (document, current, _) = edit.document.with_staged_wav(&self.root, &self.file)?;
            if *identity != current {
                return Err(SessionError::InvalidEdit(
                    "clipboard audio changed since import",
                ));
            }
            document
        } else {
            edit.document.with_sample_file(&self.root, &self.file)?
        };
        if document.resolve_sample(reference)? != self.file {
            return Err(SessionError::InvalidEdit(
                "clipboard sample resolved to a different file",
            ));
        }
        edit.document = Cow::Owned(document);
        node["sample"] = json!(reference);
        Ok(())
    }
}

fn sample_reference(node: &Value) -> Result<&str, SessionError> {
    node["sample"]
        .as_str()
        .ok_or(SessionError::MalformedField("sample"))
}
