// SPDX-License-Identifier: AGPL-3.0-only
// MIDI automation piece playback adapted from Nota's MidiDevice.cpp.
// Copyright (c) 2026 Nota DAW Team and contributors. See AUTHORS.

use ndms_midi_effects::MidiEffectKind;
use ndms_mixer::{Automation, Point};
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
    parameter: usize,
    curve: Automation,
    driven_by_cv: bool,
}

impl MidiAutomation {
    pub(crate) fn prepare(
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
            if !lane["chain"].is_null() || !lane["slot"].is_null() || !lane["chainUid"].is_null() {
                return Err(RenderError::Unsupported {
                    location: location.into(),
                    feature: "nested MIDI effect parameter automation".into(),
                });
            }
            let suppressed = match lane.get("suppressRead") {
                None | Some(Value::Null) => false,
                Some(Value::Bool(value)) => *value,
                _ => return Err(invalid()),
            };
            let index = lane["deviceIndex"]
                .as_u64()
                .and_then(|value| usize::try_from(value).ok())
                .ok_or_else(invalid)?;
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
            let kind = device["kind"].as_i64();
            let within_device = match kind {
                Some(6) => parameter < 8,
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
                || points.windows(2).any(|pair| pair[0].beat >= pair[1].beat)
            {
                return Err(invalid());
            }
            let curve = Automation::new(points).map_err(|_| invalid())?;
            let params = &mut groups[index].0;
            if let Some(existing) = params.iter_mut().find(|lane| lane.parameter == parameter) {
                existing.curve = curve;
            } else {
                params.push(Lane {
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
        self.0.iter().any(|lane| lane.parameter == parameter)
    }

    pub(crate) fn minimum(&self, parameter: usize) -> Option<f32> {
        self.0
            .iter()
            .find(|lane| lane.parameter == parameter)?
            .curve
            .points()
            .iter()
            .map(|point| point.value)
            .reduce(f32::min)
    }

    pub(crate) fn driven_by_cv(&mut self, parameter: usize) {
        if let Some(lane) = self.0.iter_mut().find(|lane| lane.parameter == parameter) {
            lane.driven_by_cv = true;
        }
    }

    pub(crate) fn apply(
        &self,
        (clock, sampling): (AutomationClock<'_>, Sampling),
        frame: u64,
        beat: f64,
        span: &mut usize,
        mut set: impl FnMut(usize, f32),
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
            set(lane.parameter, value);
        }
    }
}
