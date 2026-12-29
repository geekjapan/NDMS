// SPDX-License-Identifier: AGPL-3.0-only
// Session range edits follow Nota EngineSessionPass.cpp at ea4778c2.
// Copyright (c) 2026 Nota DAW Team and contributors.

use std::{collections::BTreeMap, ops::Range};

use ndms_project::ProjectDocument;
use serde_json::{Value, json};

use super::{validate_midi_clip, validate_recorded_audio};
use crate::SessionMedia;
use crate::edit::{validate_position, validate_span};
use crate::identity::{ClipIdentity, Identities, items};
use crate::{AutomationBreakpoint, ClipKind, SessionError, section_edit::overdub_automation};

/// Prepared on the recording worker. Only unmodified clips inherit session identities.
#[derive(Default)]
pub struct RecordedPass {
    pub opening_bpm: Option<f64>,
    pub(crate) parameters: Option<crate::RecordedParameters>,
    tracks: BTreeMap<usize, TrackPass>,
    midi_automation: BTreeMap<usize, MidiAutomationPass>,
}

struct MidiAutomationPass {
    original: Value,
    recorded: Value,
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

    /// The tempo-only adoption API can recover appended clips, but not replacements or lane edits.
    pub fn requires_full_adoption(&self) -> bool {
        self.parameters.is_some()
            || !self.midi_automation.is_empty()
            || self.tracks.values().any(|track| {
                let count = items(&track.original[track.kind.field()]).len();
                track.clips.len() < count
                    || track.clips.iter().take(count).enumerate().any(|(i, (_, origin))| {
                        !matches!(origin, Origin::Original(index) if *index == i)
                    })
            })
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

    /// Add a latched controller sweep to an existing track lane for this take.
    pub fn overdub_midi_controller(
        &mut self,
        track: usize,
        automation: &Value,
        lane: usize,
        samples: &[AutomationBreakpoint],
    ) -> Result<(), SessionError> {
        let original = &automation[lane];
        let controller = original["paramIndex"]
            .as_u64()
            .filter(|&number| number < 130 && !matches!(number, 6 | 38 | 96..=101 | 120..=127));
        if original["target"].as_u64() != Some(7) || controller.is_none() {
            return Err(SessionError::InvalidEdit("invalid MIDI automation lane"));
        }
        let min = if controller == Some(128) { -1.0 } else { 0.0 };
        if samples.is_empty()
            || samples.windows(2).any(|pair| pair[0].beat >= pair[1].beat)
            || samples.iter().any(|sample| {
                !(min..=1.0).contains(&sample.value) || !(-1.0..=1.0).contains(&sample.curve)
            })
        {
            return Err(SessionError::InvalidEdit("invalid MIDI automation samples"));
        }
        for sample in samples {
            validate_position(sample.beat)?;
        }
        let pass = self
            .midi_automation
            .entry(track)
            .or_insert_with(|| MidiAutomationPass {
                original: automation.clone(),
                recorded: automation.clone(),
            });
        if pass.original != *automation {
            return Err(SessionError::SavedDocumentMismatch);
        }
        overdub_automation(&mut pass.recorded[lane]["points"], samples, 0.0)?;
        if original["suppressRead"] == true {
            pass.recorded[lane]["suppressRead"] = json!(false);
        }
        Ok(())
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
        self.replace_range(media, track, kind, beats, replacements)
    }

    /// Make room for the recorder's audio, which is validated with its new samples on adoption.
    pub fn punch_audio(
        &mut self,
        media: &mut SessionMedia<'_>,
        track: usize,
        beats: Range<f64>,
    ) -> Result<(), SessionError> {
        validate_span(beats.start, beats.end - beats.start)?;
        let row = &media.document.manifest()["tracks"][track];
        if !row.is_object() || row["type"].as_u64().unwrap_or(0) != 0 {
            return Err(SessionError::InvalidEdit("invalid audio recording track"));
        }
        if row["audioClips"].is_null() {
            return Ok(());
        }
        self.replace_range(media, track, ClipKind::Audio, beats, Vec::new())
    }

    fn replace_range(
        &mut self,
        media: &mut SessionMedia<'_>,
        track: usize,
        kind: ClipKind,
        beats: Range<f64>,
        replacements: Vec<Value>,
    ) -> Result<(), SessionError> {
        let original = &media.document.manifest()["tracks"][track];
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
                let origin = match origin {
                    Origin::Played => Origin::Played,
                    _ => Origin::Remainder,
                };
                next.extend(pieces.into_iter().map(|clip| (clip, origin)));
            } else {
                next.push((clip.clone(), *origin));
            }
        }
        if !replacements.is_empty() {
            next.extend(replacements.into_iter().map(|clip| (clip, Origin::Played)));
            next.sort_by(|(left, _), (right, _)| {
                let start = |clip: &Value| clip["startBeat"].as_f64().unwrap_or(0.);
                start(left).total_cmp(&start(right))
            });
        }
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
        for &index in self.midi_automation.keys() {
            self.apply_midi_automation_to_track(manifest, index)?;
        }
        Ok(())
    }

    pub(crate) fn apply_midi_automation_to_track(
        &self,
        manifest: &mut Value,
        index: usize,
    ) -> Result<(), SessionError> {
        if let Some(pass) = self.midi_automation.get(&index) {
            if manifest["tracks"][index]["automation"] != pass.original {
                return Err(SessionError::SavedDocumentMismatch);
            }
            manifest["tracks"][index]["automation"] = pass.recorded.clone();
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
        saved: Option<&ProjectDocument>,
        ids: &mut Identities,
    ) -> Result<ProjectDocument, SessionError> {
        if self.tracks.is_empty() && self.midi_automation.is_empty() {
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
                if matches!(origin, Origin::Played)
                    && pass.kind == ClipKind::Audio
                    && let Some(saved) = saved
                {
                    validate_recorded_audio(
                        saved,
                        &saved.manifest()["tracks"][track]["audioClips"][index],
                        "audioClips",
                        saved.root(),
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
