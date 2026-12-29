// SPDX-License-Identifier: AGPL-3.0-only
// MIDI automation piece playback adapted from Nota's MidiDevice.cpp.
// Copyright (c) 2026 Nota DAW Team and contributors. See AUTHORS.

use ndms_midi_effects::MidiEffectKind;
use ndms_mixer::{Automation, Point};
use ndms_project::ProjectDocument;
use ndms_racks::RackKind;
use serde_json::Value;

use crate::{RenderError, instrument_automation::AutomationClock};

#[derive(Clone, Copy)]
pub(crate) enum Sampling {
    Stopped,
    BlockStart,
    SongGrid,
}

#[derive(Default)]
pub(crate) struct MidiAutomation(Vec<Lane>);

struct Lane {
    child: Option<(usize, usize)>,
    parameter: usize,
    curve: Automation,
    driven_by_cv: bool,
}

impl MidiAutomation {
    pub(crate) fn swap_curve(&mut self, parameter: usize, curve: &mut Automation) -> bool {
        let Some(lane) = self
            .0
            .iter_mut()
            .find(|lane| !lane.driven_by_cv && lane.child.is_none() && lane.parameter == parameter)
        else {
            return false;
        };
        std::mem::swap(&mut lane.curve, curve);
        true
    }

    pub(crate) fn prepare(
        document: &ProjectDocument,
        track: &Value,
        devices: &[Value],
        location: &str,
    ) -> Result<Vec<Self>, RenderError> {
        let invalid =
            || RenderError::InvalidSetting(format!("{location}: invalid MIDI effect automation"));
        let mut groups = Vec::new();
        groups.resize_with(devices.len(), Self::default);
        let lanes = match track.get("automation") {
            None | Some(Value::Null) => return Ok(groups),
            Some(lanes) => lanes.as_array().ok_or_else(invalid)?,
        };
        let mut racks = std::collections::BTreeMap::new();
        for lane in lanes
            .iter()
            .filter(|lane| lane["target"].as_i64() == Some(4))
        {
            let points: Vec<Point> = match &lane["points"] {
                Value::Null => continue,
                rows => serde_json::from_value(rows.clone()).map_err(|_| invalid())?,
            };
            if points.is_empty() {
                continue;
            }
            let host = lane["deviceIndex"].as_i64().ok_or_else(invalid)?;
            let (index, child) = match lane["chain"].as_u64() {
                Some(chain) if host <= -1000 => {
                    let slot = lane["slot"]
                        .as_i64()
                        .and_then(|slot| (-1000_i64).checked_sub(slot))
                        .and_then(|slot| usize::try_from(slot).ok())
                        .ok_or_else(invalid)?;
                    (
                        usize::try_from(-1000 - host).map_err(|_| invalid())?,
                        Some((chain as usize, slot)),
                    )
                }
                Some(_) if host == -1 => continue,
                None if lane["chain"].is_null()
                    && lane["slot"].is_null()
                    && lane["chainUid"].is_null() =>
                {
                    (usize::try_from(host).map_err(|_| invalid())?, None)
                }
                _ => return Err(invalid()),
            };
            let suppressed = match lane.get("suppressRead") {
                None | Some(Value::Null) => false,
                Some(Value::Bool(value)) => *value,
                _ => return Err(invalid()),
            };
            // Saved lanes can outlive a removed device or parameter.
            let Some(device) = devices.get(index) else {
                continue;
            };
            let parameter = lane["paramIndex"]
                .as_u64()
                .and_then(|value| usize::try_from(value).ok())
                .ok_or_else(invalid)?;
            if suppressed || device["bypassed"].as_bool() == Some(true) {
                continue;
            }
            let mut kind = device["kind"].as_i64();
            if let Some((chain, slot)) = child {
                if kind != Some(6) {
                    return Err(invalid());
                }
                if let std::collections::btree_map::Entry::Vacant(entry) = racks.entry(index) {
                    entry.insert(crate::rack::load(
                        document,
                        device,
                        RackKind::Midi,
                        location,
                    )?);
                }
                let Some(device) = racks[&index]
                    .chains
                    .get(chain)
                    .and_then(|chain| chain.midi.get(slot))
                else {
                    continue;
                };
                kind = Some(i64::from(device.kind));
                if kind == Some(0) && matches!(parameter, 0 | 3) {
                    return Err(RenderError::Unsupported {
                        location: location.into(),
                        feature: "nested arpeggiator automation changes the event tail".into(),
                    });
                }
            }
            let within_device = match kind {
                Some(7) if child.is_none() => {
                    if device["ndmsCustomDisabled"] == true
                        || parameter >= ndms_custom::MAX_PARAMETERS
                    {
                        continue;
                    }
                    true
                }
                Some(6) if child.is_none() => parameter < 8,
                Some(kind) => MidiEffectKind::ALL
                    .get(kind as usize)
                    .is_some_and(|kind| kind.automation_parameter_supported(parameter)),
                None => false,
            };
            if !within_device {
                return Err(RenderError::Unsupported {
                    location: location.into(),
                    feature: "MIDI effect automation parameter".into(),
                });
            }
            if points
                .iter()
                .any(|point| point.beat < 0.0 || point.value.abs() > 1_000_000.0)
                || points.windows(2).any(|pair| pair[0].beat > pair[1].beat)
            {
                return Err(invalid());
            }
            let curve = Automation::new(points).map_err(|_| invalid())?;
            let params = &mut groups[index].0;
            if let Some(existing) = params
                .iter_mut()
                .find(|lane| lane.child == child && lane.parameter == parameter)
            {
                existing.curve = curve;
            } else {
                params.push(Lane {
                    child,
                    parameter,
                    curve,
                    driven_by_cv: false,
                });
            }
        }
        Ok(groups)
    }

    pub(crate) fn active(&self) -> bool {
        self.0.iter().any(|lane| !lane.driven_by_cv)
    }

    pub(crate) fn controls(&self, parameter: usize) -> bool {
        self.0
            .iter()
            .any(|lane| lane.child.is_none() && lane.parameter == parameter)
    }

    pub(crate) fn bound(
        &self,
        parameter: usize,
        select: impl FnMut(f32, f32) -> f32,
    ) -> Option<f32> {
        self.0
            .iter()
            .find(|lane| lane.child.is_none() && lane.parameter == parameter)?
            .curve
            .points()
            .iter()
            .map(|point| point.value)
            .reduce(select)
    }

    pub(crate) fn driven_by_cv(&mut self, child: Option<(usize, usize)>, parameter: usize) {
        if let Some(lane) = self
            .0
            .iter_mut()
            .find(|lane| lane.child == child && lane.parameter == parameter)
        {
            lane.driven_by_cv = true;
        }
    }

    pub(crate) fn apply(
        &self,
        (clock, sampling): (AutomationClock<'_>, Sampling),
        frame: u64,
        beat: f64,
        span: &mut usize,
        mut set: impl FnMut(Option<(usize, usize)>, usize, f32),
    ) {
        for lane in self.0.iter().filter(|lane| !lane.driven_by_cv) {
            let value = match sampling {
                Sampling::Stopped => continue,
                Sampling::BlockStart => lane.curve.value_at(beat),
                Sampling::SongGrid => lane.curve.sample_piece(
                    frame,
                    beat,
                    |frame| clock.beat(frame),
                    |beat| clock.sample(beat),
                    span,
                ),
            };
            set(lane.child, lane.parameter, value);
        }
    }
}
