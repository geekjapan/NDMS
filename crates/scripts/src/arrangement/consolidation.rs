// SPDX-License-Identifier: AGPL-3.0-only

use ndms_project::ProjectDocument;
use ndms_session::{Command, ProjectSession, SessionError};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use super::{Clip, MAX_CONTROLLER_POINTS, MAX_NOTES, MAX_NOTES_PER_CLIP, items};

const LIMIT: &str = "MIDI consolidation exceeds the script snapshot limit";

#[derive(Clone, Default, Deserialize, Serialize)]
pub(super) struct Timing {
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    velocity: Vec<[f64; 3]>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    events: Vec<f64>,
}

impl Timing {
    pub(super) fn capture(clip: &Value, budget: &mut usize) -> Option<Self> {
        let envelope = items(&clip["velocityEnvelope"]);
        let events = items(&clip["events"]);
        let count = envelope.len() + events.len();
        if count > MAX_NOTES_PER_CLIP.min(*budget) {
            return None;
        }
        *budget -= count;
        Some(Self {
            velocity: envelope
                .iter()
                .map(|point| {
                    Some([
                        point["beat"].as_f64()?,
                        point["value"].as_f64()?,
                        point["curve"].as_f64().unwrap_or(0.),
                    ])
                })
                .collect::<Option<_>>()?,
            events: events
                .iter()
                .map(|event| event["beat"].as_f64().unwrap_or(0.))
                .collect(),
        })
    }

    pub(super) fn trim(&mut self, offset: f64) {
        for point in &mut self.velocity {
            point[0] -= offset;
        }
        for beat in &mut self.events {
            *beat -= offset;
        }
    }
}

pub(super) struct Plan {
    pub replacements: Vec<(usize, Vec<Clip>)>,
    pub merged: Clip,
}

impl Clip {
    pub(super) fn consolidation_input(
        &self,
        span: f64,
        budget: &mut usize,
    ) -> Result<Value, &'static str> {
        let notes = self.notes.as_ref().ok_or(LIMIT)?;
        let lanes = self.controllers.as_ref().ok_or(LIMIT)?;
        let timing = self.timing.as_ref().ok_or(LIMIT)?;
        let mut rows = notes.len() + timing.events.len();
        if let Some(region) = self.loop_region {
            let period = region.end - region.begin;
            if period < 1e-6 {
                return Err("invalid MIDI loop length");
            }
            let repeats = (span / period).ceil() as usize;
            rows = rows.saturating_mul(repeats.saturating_add(1));
        }
        *budget = budget.checked_sub(rows).ok_or(LIMIT)?;
        let controllers = lanes
            .iter()
            .map(|(&ctl, lane)| {
                let (beats, values): (Vec<_>, Vec<_>) =
                    lane.points.iter().map(|p| (p.beat, p.value)).unzip();
                json!({"ctl":ctl,"beats":beats,"values":values,"curves":lane.curves})
            })
            .collect::<Vec<_>>();
        let velocity = timing
            .velocity
            .iter()
            .map(|[beat, value, curve]| json!({"beat":beat,"value":value,"curve":curve}))
            .collect::<Vec<_>>();
        let events = timing
            .events
            .iter()
            .map(|beat| json!({"beat":beat}))
            .collect::<Vec<_>>();
        Ok(json!({
            "active":true,"startBeat":self.start_beat,"lengthBeats":self.length_beats,
            "loop":self.loop_region,"name":self.name,"notes":notes,
            "controllers":controllers,"velocityEnvelope":velocity,"events":events
        }))
    }
}

pub(super) fn plan(clips: &[Clip], start: f64, end: f64) -> Result<Option<Plan>, &'static str> {
    let mut sources = Vec::new();
    let mut inputs = Vec::new();
    let mut budget = MAX_NOTES;
    for (index, clip) in clips.iter().enumerate() {
        let length = clip.length_beats.unwrap_or(0.);
        let clip_end = clip.start_beat + length;
        if clip.start_beat < 0. || length <= 0. || !clip_end.is_finite() {
            return Err("MIDI consolidation requires finite positive clip spans");
        }
        if !clip.active || clip_end <= start + 1e-6 || clip.start_beat >= end - 1e-6 {
            continue;
        }
        let pieces = usize::from(clip.start_beat < start) + usize::from(clip_end > end);
        if pieces > 0 && clip.has_note_playback_data {
            return Err(
                "script partial consolidation requires notes without expression or probability",
            );
        }
        inputs.push(
            clip.consolidation_input(clip_end.min(end) - clip.start_beat.max(start), &mut budget)?,
        );
        sources.push((index, clip, pieces));
    }
    if inputs.is_empty() {
        return Ok(None);
    }

    // Only the fields needed for script readback enter this projection. The owner
    // separately validates the complete stamped project, including linked sources.
    let base = ProjectDocument::new();
    let mut manifest = base.manifest().clone();
    manifest["tracks"] = json!([{"type":1,"midiClips":inputs}]);
    let document = base
        .with_manifest(manifest)
        .map_err(|_| "invalid MIDI clip snapshot")?;
    let mut session = ProjectSession::new(document);
    let command = Command::ConsolidateMidiClips {
        tracks: vec![session.track_id(0).expect("projected instrument track")],
        start_beat: start,
        end_beat: end,
    };
    session
        .apply(session.stamp(), &[command])
        .map_err(|error| match error {
            SessionError::InvalidEdit(reason) => reason,
            _ => "MIDI consolidation failed validation",
        })?;
    let mut output = items(&session.document().manifest()["tracks"][0]["midiClips"]).iter();
    let mut notes = MAX_NOTES;
    let mut controllers = MAX_CONTROLLER_POINTS;
    let mut timing = MAX_NOTES;
    let mut next = || {
        let clip = Clip::capture(
            output.next().ok_or("missing consolidated MIDI clip")?,
            true,
            &mut notes,
            &mut controllers,
            &mut timing,
        );
        if clip.notes.is_none() || clip.controllers.is_none() || clip.timing.is_none() {
            return Err(LIMIT);
        }
        Ok(clip)
    };
    let mut replacements = Vec::with_capacity(sources.len());
    for &(index, source, count) in &sources {
        let mut pieces = Vec::with_capacity(count);
        for _ in 0..count {
            let mut piece = next()?;
            piece.slot_fields.clone_from(&source.slot_fields);
            if piece.loop_region.is_some() {
                piece.source = source.source;
            }
            pieces.push(piece);
        }
        replacements.push((index, pieces));
    }
    let mut merged = next()?;
    let first = sources
        .iter()
        .map(|(_, clip, _)| *clip)
        .min_by(|a, b| a.start_beat.total_cmp(&b.start_beat))
        .unwrap();
    merged.slot_fields.clone_from(&first.slot_fields);
    merged.has_note_playback_data = sources
        .iter()
        .any(|(_, clip, _)| clip.has_note_playback_data);
    if sources
        .iter()
        .any(|(_, c, _)| !c.name.is_empty() && c.name == merged.name && c.slot_fields.is_none())
    {
        merged.slot_fields = None;
    }
    Ok(Some(Plan {
        replacements,
        merged,
    }))
}
