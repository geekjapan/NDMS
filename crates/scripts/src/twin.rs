// SPDX-License-Identifier: AGPL-3.0-only
// Twin tool contracts adapted from Nota DAW Team and contributors (2026).

use ndms_session::twin::{ScriptTwinSnapshot, TwinCopy, TwinEdit, TwinPart, TwinStep};
use serde::{Deserialize, Serialize};

use crate::{arrangement::Arrangement, project_view::ProjectView, wire::DeviceAddress};

pub(crate) const MAX_TWIN_TRACKS: usize = 8;

#[derive(Clone, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct TwinTrack {
    patterns: [Pattern; 8],
    convertible_patterns: u8,
    clip_pitch_range: Option<std::ops::Range<u8>>,
    occupied_routes: [u64; 2],
    sequencer_on: bool,
    arpeggiator: bool,
    #[serde(default)]
    raw_parameters_edited: bool,
    #[serde(default)]
    twin_parameters_edited: bool,
}

#[derive(Clone, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct Pattern {
    steps: Vec<TwinStep>,
    motion: Vec<Motion>,
    #[serde(default)]
    replaced: bool,
    #[serde(default)]
    stale_motion: bool,
}

#[derive(Clone, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct Motion {
    id: String,
    steps: usize,
    smooth: bool,
}

impl From<ScriptTwinSnapshot> for TwinTrack {
    fn from(snapshot: ScriptTwinSnapshot) -> Self {
        Self {
            sequencer_on: snapshot.patterns[0].sequencer_on,
            arpeggiator: snapshot.patterns[0].arpeggiator,
            patterns: snapshot.patterns.map(|pattern| Pattern {
                steps: pattern.steps,
                motion: pattern
                    .motion
                    .into_iter()
                    .map(|lane| Motion {
                        id: lane.id.into(),
                        steps: lane.occupied_steps,
                        smooth: lane.smooth,
                    })
                    .collect(),
                replaced: false,
                stale_motion: false,
            }),
            convertible_patterns: snapshot.convertible_patterns,
            clip_pitch_range: snapshot.clip_pitch_range,
            occupied_routes: snapshot.occupied_routes,
            raw_parameters_edited: false,
            twin_parameters_edited: false,
        }
    }
}

pub(crate) enum TwinReply {
    Unchanged,
    FullMatrix,
    Changed,
    Route(u8),
    Clip(usize),
}

impl ProjectView {
    fn is_twin(&self, id: u32) -> bool {
        self.tracks
            .iter()
            .any(|track| track.id == id && track.is_builtin_twin())
    }

    #[cfg(feature = "worker")]
    pub(crate) fn twin_pattern(
        &self,
        id: u32,
        pattern: Option<u8>,
    ) -> Result<serde_json::Value, &'static str> {
        let Some(number) = pattern.filter(|_| self.is_twin(id)) else {
            return Ok(serde_json::Value::Null);
        };
        let track = self
            .twins
            .get(&id)
            .ok_or("built-in Twin state is unavailable within the script snapshot limit")?;
        let pattern = &track.patterns[usize::from(number - 1)];
        if track.raw_parameters_edited || pattern.stale_motion {
            return Err("Twin pattern readback needs a new script run");
        }
        let motion = pattern
            .motion
            .iter()
            .map(|lane| {
                let suffix = if lane.smooth { ", smooth" } else { "" };
                format!("{} ({} steps{suffix})", lane.id, lane.steps)
            })
            .collect::<Vec<_>>();
        Ok(ndms_mcp::script_twin_pattern_response(
            number,
            &pattern.steps,
            &motion,
            track.sequencer_on,
            track.arpeggiator,
        ))
    }

    pub(crate) fn stage_twin(
        &mut self,
        arrangement: &mut Arrangement,
        id: u32,
        edit: &TwinEdit,
    ) -> Result<TwinReply, &'static str> {
        if !self.is_twin(id) {
            return if matches!(edit, TwinEdit::PatternToClip { .. }) {
                Ok(TwinReply::Unchanged)
            } else {
                Err("Twin changes require a top-level built-in Twin")
            };
        }
        let track = self
            .twins
            .get_mut(&id)
            .ok_or("built-in Twin state is unavailable within the script snapshot limit")?;
        if track.raw_parameters_edited {
            return Err("Twin changes need a new script run after raw parameter edits");
        }
        Ok(match edit {
            TwinEdit::Sequence { .. } => return Err("Use set_twin_pattern for script edits"),
            TwinEdit::ReplacePattern {
                pattern,
                steps,
                play,
            } => {
                let current = track
                    .patterns
                    .get_mut(usize::from(*pattern))
                    .ok_or("invalid Twin pattern")?;
                current.replaced = true;
                current.stale_motion |=
                    !current.motion.is_empty() && current.steps.len() != steps.len();
                current.steps.clone_from(steps);
                track.sequencer_on |= *play;
                track.twin_parameters_edited |= *play;
                TwinReply::Changed
            }
            TwinEdit::SetRoute { part, slot, .. } => {
                let mask = &mut track.occupied_routes[part_index(*part)];
                let slot = match slot {
                    Some(slot) if (1..=64).contains(slot) => *slot,
                    Some(_) => return Err("invalid Twin route slot"),
                    None if *mask == u64::MAX => return Ok(TwinReply::FullMatrix),
                    None => mask.trailing_ones() as u8 + 1,
                };
                *mask |= 1 << (slot - 1);
                track.twin_parameters_edited = true;
                TwinReply::Route(slot)
            }
            TwinEdit::RemoveRoute { part, slot } => {
                if !(1..=64).contains(slot) {
                    return Err("invalid Twin route slot");
                }
                track.occupied_routes[part_index(*part)] &= !(1 << (slot - 1));
                track.twin_parameters_edited = true;
                TwinReply::Changed
            }
            TwinEdit::CopySide { .. } | TwinEdit::SetMorphSide { .. } => {
                track.twin_parameters_edited = true;
                TwinReply::Changed
            }
            TwinEdit::CopyPart { operation } => {
                let [lower, upper] = track.occupied_routes;
                track.occupied_routes = match operation {
                    TwinCopy::FirstToSecond => [lower, lower],
                    TwinCopy::SecondToFirst => [upper, upper],
                    TwinCopy::Swap => [upper, lower],
                };
                track.twin_parameters_edited = track.twin_parameters_edited
                    || !self
                        .tracks
                        .iter_mut()
                        .find(|candidate| candidate.id == id)
                        .is_some_and(|candidate| candidate.copy_twin_part_parameters(*operation));
                TwinReply::Changed
            }
            TwinEdit::PatternToClip { pattern, .. } => {
                let Some(current) = track.patterns.get(usize::from(*pattern)) else {
                    return Ok(TwinReply::Unchanged);
                };
                let was_convertible = track.convertible_patterns & (1 << *pattern) != 0;
                if current.replaced {
                    let notes_fit = track.clip_pitch_range.as_ref().is_some_and(|pitches| {
                        current
                            .steps
                            .iter()
                            .flat_map(|step| &step.notes)
                            .all(|pitch| pitches.contains(pitch))
                    });
                    if !notes_fit {
                        return Ok(TwinReply::Unchanged);
                    }
                    if current.stale_motion || (!current.motion.is_empty() && !was_convertible) {
                        return Err(
                            "Twin conversion needs a new script run to resolve saved motion lanes",
                        );
                    }
                } else if !was_convertible {
                    return Ok(TwinReply::Unchanged);
                }
                let index = arrangement.stage_twin_clip(id)?;
                track.sequencer_on = false;
                track.twin_parameters_edited = true;
                self.automation.invalidate(id);
                TwinReply::Clip(index)
            }
        })
    }

    pub(crate) fn check_twin_raw_parameters(
        &self,
        device: DeviceAddress,
    ) -> Result<(), &'static str> {
        if device.chain == ndms_session::DeviceKind::Instrument
            && self
                .twins
                .get(&device.track)
                .is_some_and(|track| track.twin_parameters_edited)
        {
            return Err("Twin parameter readback needs a new script run");
        }
        Ok(())
    }

    pub(crate) fn stage_twin_raw_parameters(
        &mut self,
        device: DeviceAddress,
    ) -> Result<(), &'static str> {
        self.check_twin_raw_parameters(device)?;
        if device.chain == ndms_session::DeviceKind::Instrument
            && let Some(track) = self.twins.get_mut(&device.track)
        {
            track.raw_parameters_edited = true;
        }
        Ok(())
    }
}

fn part_index(part: TwinPart) -> usize {
    usize::from(part == TwinPart::Upper)
}
