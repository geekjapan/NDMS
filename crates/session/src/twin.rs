// SPDX-License-Identifier: AGPL-3.0-only
// Copyright (c) 2026 Nota DAW Team and contributors. See AUTHORS and LICENSES/.

use ndms_instruments::twin_authoring::{self as native, TwinProgram};
use serde::{Deserialize, Serialize};
use serde_json::json;

use crate::edit::{Candidate, object, validate_span};
use crate::{ClipKind, EditPreview, ProjectSession, SessionError, TrackId};

pub use native::{TWIN_ROUTE_DESTINATIONS, TWIN_ROUTE_SOURCES, TwinRoute};

#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum TwinPart {
    Lower,
    Upper,
}

impl TwinPart {
    fn native(self) -> native::TwinPart {
        match self {
            Self::Lower => native::TwinPart::Lower,
            Self::Upper => native::TwinPart::Upper,
        }
    }
}

#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum TwinSide {
    A,
    B,
}

impl TwinSide {
    fn native(self) -> native::TwinSide {
        match self {
            Self::A => native::TwinSide::A,
            Self::B => native::TwinSide::B,
        }
    }
}

pub fn twin_side_value_text(
    part: TwinPart,
    side: TwinSide,
    id: &str,
    value: f32,
) -> Option<String> {
    native::side_value_text(part.native(), side.native(), id, value)
}

#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum TwinCopy {
    FirstToSecond,
    SecondToFirst,
    Swap,
}

impl TwinCopy {
    fn native(self) -> native::TwinCopy {
        match self {
            Self::FirstToSecond => native::TwinCopy::FirstToSecond,
            Self::SecondToFirst => native::TwinCopy::SecondToFirst,
            Self::Swap => native::TwinCopy::Swap,
        }
    }
}

/// Mirror native Part copy on an existing detached raw parameter snapshot.
pub fn copy_twin_part_parameters(values: &mut [f64], operation: TwinCopy) -> bool {
    let lower = native::part_parameter_range(native::TwinPart::Lower);
    let upper = native::part_parameter_range(native::TwinPart::Upper);
    let Some((first, second)) = values.split_at_mut_checked(upper.start) else {
        return false;
    };
    let (Some(lower), Some(upper)) = (first.get_mut(lower), second.get_mut(..upper.len())) else {
        return false;
    };
    match operation {
        TwinCopy::FirstToSecond => upper.copy_from_slice(lower),
        TwinCopy::SecondToFirst => lower.copy_from_slice(upper),
        TwinCopy::Swap => lower.swap_with_slice(upper),
    }
    true
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct TwinStep {
    pub notes: Vec<u8>,
    pub velocity: u8,
    pub gate: u8,
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize)]
pub struct TwinMotion {
    pub target: usize,
    pub id: &'static str,
    pub occupied_steps: usize,
    pub smooth: bool,
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize)]
pub struct TwinPattern {
    pub steps: Vec<TwinStep>,
    pub motion: Vec<TwinMotion>,
    pub sequencer_on: bool,
    pub arpeggiator: bool,
}

impl From<native::TwinPattern> for TwinPattern {
    fn from(pattern: native::TwinPattern) -> Self {
        Self {
            steps: pattern
                .steps
                .into_iter()
                .map(|step| TwinStep {
                    notes: step.notes,
                    velocity: step.velocity,
                    gate: step.gate,
                })
                .collect(),
            motion: pattern
                .motion
                .into_iter()
                .map(|lane| TwinMotion {
                    target: lane.target,
                    id: lane.id,
                    occupied_steps: lane.occupied_steps,
                    smooth: lane.smooth,
                })
                .collect(),
            sequencer_on: pattern.sequencer_on,
            arpeggiator: pattern.arpeggiator,
        }
    }
}

#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
#[serde(rename_all = "snake_case", deny_unknown_fields)]
pub enum TwinSequenceEdit {
    Record(Vec<(u8, Vec<u8>, u8)>),
    MotionTarget {
        lane: u8,
        target: Option<usize>,
    },
    Smooth {
        lane: u8,
        smooth: bool,
    },
    MotionValue {
        lane: u8,
        step: u8,
        value: Option<f32>,
    },
    ClearMotion(u8),
    Length(u8),
    Rest(u8),
    AddNote {
        step: u8,
        pitch: u8,
    },
    RemoveNote {
        step: u8,
        pitch: u8,
    },
    Velocity {
        step: u8,
        velocity: u8,
    },
    Gate {
        step: u8,
        gate: u8,
    },
}

impl TwinSequenceEdit {
    fn apply(&self, program: &mut TwinProgram, pattern: u8) -> Result<(), SessionError> {
        if let Self::Record(rows) = self {
            if rows.is_empty()
                || rows.len() > 128
                || rows.iter().any(|(_, notes, _)| {
                    notes.is_empty()
                        || notes
                            .iter()
                            .enumerate()
                            .any(|(i, n)| notes[..i].contains(n))
                })
            {
                return Err(SessionError::InvalidEdit("invalid Twin chord"));
            }
            program.record_pattern_steps(
                usize::from(pattern),
                rows.iter()
                    .map(|(step, notes, velocity)| (usize::from(*step), notes.clone(), *velocity))
                    .collect(),
            )?;
            return Ok(());
        }
        // TwinSeq actions encode note and step in the low and high bytes.
        let note = |step: u8, pitch: u8| i32::from(step) << 8 | i32::from(pitch);
        let (action, arg, value) = match *self {
            Self::Length(n @ 1..=64) => (1, i32::from(n), 0.0),
            Self::Rest(step @ 0..64) => (2, i32::from(step), 0.0),
            Self::AddNote {
                step: step @ 0..64,
                pitch: pitch @ 0..128,
            } => (3, note(step, pitch), 0.0),
            Self::RemoveNote {
                step: step @ 0..64,
                pitch: pitch @ 0..128,
            } => (4, note(step, pitch), 0.0),
            Self::Velocity {
                step: step @ 0..64,
                velocity: velocity @ 1..=127,
            } => (5, i32::from(step), f32::from(velocity) / 127.0),
            Self::Gate {
                step: step @ 0..64,
                gate: gate @ 1..=101,
            } => (6, i32::from(step), f32::from(gate) / 100.0),
            Self::MotionTarget {
                lane: lane @ 0..4,
                target,
            } if target.is_none_or(native::motion_target) => (
                11,
                i32::from(lane) << 16 | target.map_or(0xffff, |i| i as i32),
                0.,
            ),
            Self::Smooth {
                lane: lane @ 0..4,
                smooth,
            } => (12, i32::from(lane), f32::from(smooth)),
            Self::MotionValue {
                lane: lane @ 0..4,
                step: step @ 0..64,
                value,
            } if value.is_none_or(|v| (0.0..=1.).contains(&v)) => {
                (13, note(lane, step), value.unwrap_or(-1.))
            }
            Self::ClearMotion(lane @ 0..4) => (15, i32::from(lane), 0.),
            _ => return Err(SessionError::InvalidEdit("invalid Twin sequence edit")),
        };
        program.edit_pattern_action(usize::from(pattern), action, arg, value)?;
        Ok(())
    }
}

#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
#[serde(tag = "action", rename_all = "snake_case", deny_unknown_fields)]
pub enum TwinEdit {
    Sequence {
        pattern: u8,
        change: TwinSequenceEdit,
    },
    ReplacePattern {
        pattern: u8,
        steps: Vec<TwinStep>,
        play: bool,
    },
    SetMorphSide {
        part: TwinPart,
        side: TwinSide,
        values: Vec<(String, f32)>,
    },
    CopySide {
        part: TwinPart,
        operation: TwinCopy,
    },
    CopyPart {
        operation: TwinCopy,
    },
    SetRoute {
        part: TwinPart,
        slot: Option<u8>,
        source: u8,
        destination: u8,
        depth_a: f32,
        depth_b: f32,
    },
    RemoveRoute {
        part: TwinPart,
        slot: u8,
    },
    PatternToClip {
        pattern: u8,
        start_beat: f64,
    },
}

/// What the card reads beside the parameters, for a Twin on a track or on a rack chain.
pub struct TwinView(TwinProgram);

impl TwinView {
    pub fn read(state: Option<&[u8]>) -> Result<Self, SessionError> {
        Ok(Self(TwinProgram::read(state)?))
    }

    pub fn state(&self) -> &[u8] {
        self.0.state()
    }

    pub fn pattern(&self, pattern: u8) -> Result<TwinPattern, SessionError> {
        Ok(self.0.pattern(pattern)?.into())
    }

    pub fn motion_lanes(&self, pattern: u8) -> Result<[native::MotionLane; 4], SessionError> {
        Ok(self.0.motion_lanes(pattern)?)
    }

    pub fn routes(&self, part: TwinPart) -> Result<Vec<TwinRoute>, SessionError> {
        Ok(self.0.routes(part.native())?)
    }
}

/// The bounded parts of a top-level Twin needed by the script host.
pub struct ScriptTwinSnapshot {
    pub patterns: [TwinPattern; 8],
    pub convertible_patterns: u8,
    pub clip_pitch_range: Option<std::ops::Range<u8>>,
    pub occupied_routes: [u64; 2],
}

impl ScriptTwinSnapshot {
    pub fn for_new_instrument() -> Result<Self, SessionError> {
        Self::capture(&TwinProgram::read(None)?)
    }

    fn capture(program: &TwinProgram) -> Result<Self, SessionError> {
        let mut patterns = Vec::with_capacity(8);
        let mut convertible_patterns = 0;
        for pattern in 0..8 {
            patterns.push(program.pattern(pattern)?.into());
            if program.can_convert_pattern(pattern) {
                convertible_patterns |= 1 << pattern;
            }
        }
        let mut occupied_routes = [0; 2];
        for (slots, part) in occupied_routes
            .iter_mut()
            .zip([TwinPart::Lower, TwinPart::Upper])
        {
            for route in program.routes(part.native())? {
                *slots |= 1 << (route.slot - 1);
            }
        }
        Ok(ScriptTwinSnapshot {
            patterns: patterns.try_into().expect("captured eight Twin patterns"),
            convertible_patterns,
            clip_pitch_range: program.clip_pitch_range()?,
            occupied_routes,
        })
    }
}

impl ProjectSession {
    pub fn twin_view(&self, track: TrackId) -> Result<TwinView, SessionError> {
        let index = self
            .track_index(track)
            .ok_or(SessionError::UnknownTrack(track))?;
        Ok(TwinView(program(self.document(), index)?))
    }

    pub fn script_twin_snapshot(&self, track: TrackId) -> Result<ScriptTwinSnapshot, SessionError> {
        let index = self
            .track_index(track)
            .ok_or(SessionError::UnknownTrack(track))?;
        let document = self.document();
        let node = &document.manifest()["tracks"][index];
        if !node["instrument"]["pluginId"].is_null() {
            return Err(SessionError::InvalidEdit(
                "scripting requires a built-in Twin",
            ));
        }
        let program = read_program(document, node)?;
        ScriptTwinSnapshot::capture(&program)
    }

    pub fn twin_parameters(&self, track: TrackId) -> Result<Vec<f32>, SessionError> {
        let index = self
            .track_index(track)
            .ok_or(SessionError::UnknownTrack(track))?;
        Ok(program(self.document(), index)?.parameters()?)
    }

    pub fn twin_motion_lanes(
        &self,
        track: TrackId,
        pattern: u8,
    ) -> Result<[native::MotionLane; 4], SessionError> {
        let index = self
            .track_index(track)
            .ok_or(SessionError::UnknownTrack(track))?;
        Ok(program(self.document(), index)?.motion_lanes(pattern)?)
    }

    pub fn twin_pattern(&self, track: TrackId, pattern: u8) -> Result<TwinPattern, SessionError> {
        let index = self
            .track_index(track)
            .ok_or(SessionError::UnknownTrack(track))?;
        Ok(program(self.document(), index)?.pattern(pattern)?.into())
    }

    pub fn twin_routes(
        &self,
        track: TrackId,
        part: TwinPart,
    ) -> Result<Vec<TwinRoute>, SessionError> {
        let index = self
            .track_index(track)
            .ok_or(SessionError::UnknownTrack(track))?;
        Ok(program(self.document(), index)?.routes(part.native())?)
    }
}

impl EditPreview {
    pub fn twin_pattern(&self, track: TrackId, pattern: u8) -> Result<TwinPattern, SessionError> {
        let index = self
            .snapshot
            .ids
            .track_index(track)
            .ok_or(SessionError::UnknownTrack(track))?;
        Ok(program(self.document(), index)?.pattern(pattern)?.into())
    }

    pub fn twin_routes(
        &self,
        track: TrackId,
        part: TwinPart,
    ) -> Result<Vec<TwinRoute>, SessionError> {
        let index = self
            .snapshot
            .ids
            .track_index(track)
            .ok_or(SessionError::UnknownTrack(track))?;
        Ok(program(self.document(), index)?.routes(part.native())?)
    }
}

fn program(
    document: &ndms_project::ProjectDocument,
    index: usize,
) -> Result<TwinProgram, SessionError> {
    read_program(document, &document.manifest()["tracks"][index])
}

fn read_program(
    document: &ndms_project::ProjectDocument,
    track: &serde_json::Value,
) -> Result<TwinProgram, SessionError> {
    if track["type"].as_i64() != Some(1) {
        return Err(SessionError::InvalidEdit(
            "Twin requires an instrument track",
        ));
    }
    Ok(TwinProgram::from_instrument(
        document,
        &track["instrument"],
    )?)
}

/// The state of a Twin on a rack chain after an edit, or `None` where nothing changed.
pub(crate) fn edit_chain(
    state: Option<&[u8]>,
    edit: &TwinEdit,
) -> Result<Option<Vec<u8>>, SessionError> {
    let mut program = TwinProgram::read(state)?;
    change(&mut program, edit)?;
    Ok(program.edited_state().map(<[u8]>::to_vec))
}

fn change(program: &mut TwinProgram, edit: &TwinEdit) -> Result<(), SessionError> {
    match edit {
        TwinEdit::Sequence { pattern, change } => change.apply(program, *pattern)?,
        TwinEdit::ReplacePattern {
            pattern,
            steps,
            play,
        } => {
            let steps = steps
                .iter()
                .map(|step| native::TwinStep {
                    notes: step.notes.clone(),
                    velocity: step.velocity,
                    gate: step.gate,
                })
                .collect::<Vec<_>>();
            program.replace_pattern(*pattern, &steps, *play)?;
        }
        TwinEdit::SetMorphSide { part, side, values } => {
            program.set_morph_side(part.native(), side.native(), values)?
        }
        TwinEdit::CopySide { part, operation } => {
            program.copy_side(part.native(), operation.native())?
        }
        TwinEdit::CopyPart { operation } => program.copy_part(operation.native())?,
        TwinEdit::SetRoute {
            part,
            slot,
            source,
            destination,
            depth_a,
            depth_b,
        } => {
            program.set_route(
                part.native(),
                *slot,
                *source,
                *destination,
                *depth_a,
                *depth_b,
            )?;
        }
        TwinEdit::RemoveRoute { part, slot } => program.remove_route(part.native(), *slot)?,
        // TwinPatterns.cs:241,248 at ea4778c2.
        TwinEdit::PatternToClip { .. } => {
            return Err(SessionError::InvalidEdit(
                "a clip would land on the rack's track and play every chain",
            ));
        }
    }
    Ok(())
}

pub(crate) fn apply(
    candidate: &mut Candidate<'_>,
    track: TrackId,
    edit: &TwinEdit,
) -> Result<(), SessionError> {
    let index = candidate.track_index(track)?;
    let mut program = read_program(&candidate.document, &candidate.manifest["tracks"][index])?;
    if let TwinEdit::PatternToClip {
        pattern,
        start_beat,
    } = edit
    {
        let clip = program.pattern_to_clip(*pattern)?;
        validate_span(*start_beat, clip.length)?;
        for lane in &clip.motion {
            crate::curves::replace_instrument_automation_span(
                candidate,
                index,
                lane.id,
                *start_beat,
                clip.length,
                &lane.points,
            )?;
        }
        let notes = clip.notes.iter().map(|note| json!({
            "pitch": note.pitch, "start": note.start, "length": note.length, "velocity": note.velocity,
        })).collect::<Vec<_>>();
        candidate.insert_clip(
            index,
            ClipKind::Midi,
            json!({
                "startBeat": start_beat, "lengthBeats": clip.length, "active": true, "notes": notes,
            }),
        )?;
    } else {
        change(&mut program, edit)?;
    }
    if let Some(bytes) = program.edited_state() {
        let (document, reference) = candidate.document.with_plugin_state(bytes)?;
        candidate.document = std::borrow::Cow::Owned(document);
        object(
            &mut candidate.manifest["tracks"][index]["instrument"],
            "instrument",
        )?
        .insert("state".into(), json!(reference));
    }
    Ok(())
}
