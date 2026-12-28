// SPDX-License-Identifier: AGPL-3.0-only
// Session range edits follow Nota EngineSessionPass.cpp at ea4778c2.
// Copyright (c) 2026 Nota DAW Team and contributors.

use std::{collections::BTreeMap, ops::Range};

use ndms_project::ProjectDocument;
use serde_json::{Value, json};

use super::{validate_midi_clip, validate_recorded_audio};
use crate::SessionMedia;
use crate::edit::validate_span;
use crate::identity::{ClipIdentity, Identities, items};
use crate::{ClipKind, SessionError};

/// Prepared on the recording worker. Only unmodified clips inherit session identities.
#[derive(Default)]
pub struct RecordedPass {
    pub opening_bpm: Option<f64>,
    pub(crate) parameters: Option<crate::RecordedParameters>,
    tracks: BTreeMap<usize, TrackPass>,
}

struct TrackPass {
    original: Value,
    kind: ClipKind,
    clips: Vec<(Value, Origin)>,
}

#[derive(Clone, Copy)]
enum Origin {
    Original(usize),
    Remainder,
    Played,
}

impl RecordedPass {
    /// Expand a recorded MIDI clip left while preserving every existing item's song position.
    pub fn extend_midi_clip_left(clip: &mut Value, start: f64) {
        let previous = clip["startBeat"].as_f64().unwrap_or(0.0);
        let delta = previous - start;
        clip["startBeat"] = json!(start);
        clip["lengthBeats"] = json!(clip["lengthBeats"].as_f64().unwrap_or(0.0) + delta);
        for (field, position) in [("notes", "start"), ("events", "beat")] {
            if let Some(items) = clip[field].as_array_mut() {
                for item in items {
                    if let Some(beat) = item[position].as_f64() {
                        item[position] = json!(beat + delta);
                    }
                }
            }
        }
        if let Some(controllers) = clip["controllers"].as_array_mut() {
            for curve in controllers {
                if let Some(beats) = curve["beats"].as_array_mut() {
                    for beat in beats {
                        if let Some(value) = beat.as_f64() {
                            *beat = json!(value + delta);
                        }
                    }
                }
            }
        }
    }

    pub fn new(opening_bpm: Option<f64>) -> Self {
        Self {
            opening_bpm,
            ..Self::default()
        }
    }

    pub fn with_parameters(parameters: crate::RecordedParameters) -> Self {
        Self {
            parameters: Some(parameters),
            ..Self::default()
        }
    }

    pub fn overwrite(
        &mut self,
        media: &mut SessionMedia<'_>,
        track: usize,
        scene: usize,
        beats: Range<f64>,
        replacements: Vec<Value>,
    ) -> Result<(), SessionError> {
        validate_span(beats.start, beats.end - beats.start)?;
        let original = &media.document.manifest()["tracks"][track];
        let slot = items(&original["sessionSlots"])
            .iter()
            .find(|slot| slot["scene"].as_u64().unwrap_or(0) == scene as u64)
            .ok_or(SessionError::InvalidEdit("missing recorded Session slot"))?;
        let kind = match (
            original["type"].as_u64().unwrap_or(0),
            slot["audio"].is_object(),
        ) {
            (0, true) => ClipKind::Audio,
            (1, false)
                if replacements.len() == 1
                    && (slot["notes"].is_array() || slot["controllers"].is_array()) =>
            {
                ClipKind::Midi
            }
            _ => return Err(SessionError::InvalidEdit("recorded Session slot type")),
        };
        for clip in &replacements {
            let start = clip["startBeat"].as_f64().unwrap_or(0.);
            if start < beats.start - 1e-6 || start >= beats.end || clip["active"] == false {
                return Err(SessionError::InvalidEdit(
                    "recorded clip outside its launch",
                ));
            }
            match kind {
                ClipKind::Midi => {
                    validate_midi_clip(clip)?;
                    if (start - beats.start).abs() > 1e-6
                        || (start + clip["lengthBeats"].as_f64().unwrap_or(0.) - beats.end).abs()
                            > 1e-6
                    {
                        return Err(SessionError::InvalidEdit("recorded MIDI span"));
                    }
                }
                ClipKind::Audio if clip["sample"] != slot["audio"]["sample"] => {
                    return Err(SessionError::InvalidEdit("recorded slot sample changed"));
                }
                ClipKind::Audio => media.validate_played_audio(clip, &beats)?,
            }
        }
        let field = kind.field();
        if !original[field].is_null() && !original[field].is_array() {
            return Err(SessionError::MalformedField(field));
        }
        let pass = self.tracks.entry(track).or_insert_with(|| TrackPass {
            original: original.clone(),
            kind,
            clips: items(&original[field])
                .iter()
                .enumerate()
                .map(|(i, clip)| (clip.clone(), Origin::Original(i)))
                .collect(),
        });
        if pass.original != *original {
            return Err(SessionError::SavedDocumentMismatch);
        }
        let mut next = Vec::new();
        for (clip, origin) in &pass.clips {
            if let Some(pieces) = media.overwrite_remainders(clip, kind, beats.start, beats.end)? {
                next.extend(pieces.into_iter().map(|clip| (clip, Origin::Remainder)));
            } else {
                next.push((clip.clone(), *origin));
            }
        }
        next.extend(replacements.into_iter().map(|clip| (clip, Origin::Played)));
        next.sort_by(|(left, _), (right, _)| {
            let start = |clip: &Value| clip["startBeat"].as_f64().unwrap_or(0.);
            start(left).total_cmp(&start(right))
        });
        pass.clips = next;
        Ok(())
    }

    pub fn apply_to(&self, manifest: &mut Value) -> Result<(), SessionError> {
        for (&index, pass) in &self.tracks {
            if manifest["tracks"][index] != pass.original {
                return Err(SessionError::SavedDocumentMismatch);
            }
            manifest["tracks"][index][pass.kind.field()] =
                Value::Array(pass.clips.iter().map(|(clip, _)| clip.clone()).collect());
        }
        Ok(())
    }

    pub fn played_clips(&self) -> impl Iterator<Item = (usize, ClipKind, usize)> + '_ {
        self.tracks.iter().flat_map(|(&track, pass)| {
            pass.clips
                .iter()
                .enumerate()
                .filter_map(move |(index, (_, origin))| {
                    matches!(origin, Origin::Played).then_some((track, pass.kind, index))
                })
        })
    }

    pub(crate) fn project(
        &self,
        before: &ProjectDocument,
        saved: &ProjectDocument,
        ids: &mut Identities,
    ) -> Result<ProjectDocument, SessionError> {
        if self.tracks.is_empty() {
            return Ok(before.clone());
        }
        let mut manifest = before.manifest().clone();
        for (&track, pass) in &self.tracks {
            let old = ids
                .0
                .get_mut(track)
                .ok_or(SessionError::SavedDocumentMismatch)?
                .clips_mut(pass.kind);
            let row = &mut manifest["tracks"][track];
            if pass.kind == ClipKind::Midi && *row != pass.original {
                // An armed MIDI overdub lands before its played ranges are replaced.
                let mut input = pass.original.clone();
                super::inspect_midi(row, &mut input, old)?;
                if *row != input {
                    return Err(SessionError::SavedDocumentMismatch);
                }
                *row = pass.original.clone();
            }
            if *row != pass.original {
                return Err(SessionError::SavedDocumentMismatch);
            }
            let mut next = Vec::with_capacity(pass.clips.len());
            for (index, (clip, origin)) in pass.clips.iter().enumerate() {
                if matches!(origin, Origin::Played) && pass.kind == ClipKind::Audio {
                    validate_recorded_audio(
                        saved,
                        &saved.manifest()["tracks"][track]["audioClips"][index],
                        "audioClips",
                    )?;
                }
                next.push(match origin {
                    Origin::Original(position) => old
                        .get(*position)
                        .ok_or(SessionError::SavedDocumentMismatch)?
                        .clone(),
                    _ => ClipIdentity::from_clip(clip),
                });
            }
            *old = next;
        }
        self.apply_to(&mut manifest)?;
        Ok(before.with_session_manifest(manifest)?)
    }
}
