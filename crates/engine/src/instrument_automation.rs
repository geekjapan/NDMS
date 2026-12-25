// SPDX-License-Identifier: AGPL-3.0-only

use ndms_instruments::twin_authoring::{twin_automation_parameter_supported, twin_parameter_index};
use ndms_mixer::{Automation, Point};
use ndms_project::ProjectDocument;
use ndms_transport::TempoMap;
use serde_json::Value;

use crate::{RenderError, TrackSource, rack::TrackInstrument};

pub(crate) struct InstrumentAutomation {
    owns_lanes: bool,
    lanes: Vec<(usize, Automation)>,
}

impl InstrumentAutomation {
    pub(crate) fn prepare(
        track: &Value,
        instrument: &TrackInstrument,
        location: &str,
    ) -> Result<Self, RenderError> {
        let mut prepared = Self {
            owns_lanes: false,
            lanes: Vec::new(),
        };
        if !matches!(instrument, TrackInstrument::Leaf(_))
            || track["instrument"]["kind"].as_i64() != Some(18)
        {
            return Ok(prepared);
        }
        let error = |reason| RenderError::InvalidSetting(format!("{location}: {reason}"));
        for lane in track["automation"]
            .as_array()
            .into_iter()
            .flatten()
            .filter(|lane| instrument_lane(lane))
        {
            prepared.owns_lanes = true;
            let suppress = match &lane["suppressRead"] {
                Value::Null => false,
                Value::Bool(value) => *value,
                _ => return Err(error("invalid instrument automation suppression flag")),
            };
            let points: Vec<Point> = match &lane["points"] {
                Value::Null => continue,
                rows => serde_json::from_value(rows.clone())
                    .map_err(|_| error("invalid instrument automation points"))?,
            };
            if suppress || points.is_empty() {
                continue;
            }
            let id = match &lane["pluginParamId"] {
                Value::String(id) if !id.is_empty() => id,
                Value::Null if lane["paramIndex"].as_i64() == Some(-1) => continue,
                Value::String(id) if id.is_empty() && lane["paramIndex"].as_i64() == Some(-1) => {
                    continue;
                }
                _ => return Err(error("invalid instrument automation parameter ID")),
            };
            let Some(index) = twin_parameter_index(id) else {
                // A lane for a replaced instrument or unavailable firmware remains authored.
                continue;
            };
            if !twin_automation_parameter_supported(index) {
                return Err(error(
                    "unsupported built-in instrument automation parameter",
                ));
            }
            if points
                .iter()
                .any(|point| point.beat < 0.0 || !(0.0..=1.0).contains(&point.value))
                || points.windows(2).any(|pair| pair[0].beat >= pair[1].beat)
            {
                return Err(error("invalid normalized instrument automation points"));
            }
            let curve = Automation::new(points)
                .map_err(|_| error("invalid instrument automation curve"))?;
            if prepared
                .lanes
                .iter()
                .any(|(existing, _)| *existing == index)
            {
                return Err(error("duplicate built-in instrument automation parameter"));
            }
            prepared.lanes.push((index, curve));
        }
        Ok(prepared)
    }

    pub(crate) fn active(&self) -> bool {
        !self.lanes.is_empty()
    }

    pub(crate) fn apply(
        &self,
        instrument: &mut TrackInstrument,
        clock: AutomationClock<'_>,
        frame: u64,
        beat: f64,
        span: &mut usize,
    ) {
        let TrackInstrument::Leaf(leaf) = instrument else {
            unreachable!("instrument automation validated during preparation");
        };
        for (index, curve) in &self.lanes {
            let value = curve.sample_piece(
                frame,
                beat,
                |grid| clock.beat(grid),
                |beat| clock.sample(beat),
                span,
            );
            leaf.set_automated_parameter(*index, value);
        }
    }
}

fn instrument_lane(lane: &Value) -> bool {
    lane["target"].as_i64() == Some(3)
        && lane["deviceIndex"].as_i64().unwrap_or(-1) == -1
        && lane["chain"].is_null()
        && lane["slot"].is_null()
}

pub(crate) fn mixer_document(
    document: &ProjectDocument,
    tracks: &[TrackSource],
) -> Result<Option<ProjectDocument>, RenderError> {
    let mut projection = None;
    for (index, track) in tracks.iter().enumerate() {
        if matches!(track, TrackSource::Instrument(source) if source.automation.owns_lanes) {
            let manifest = projection.get_or_insert_with(|| document.manifest().clone());
            if let Some(lanes) = manifest["tracks"][index]["automation"].as_array_mut() {
                lanes.retain(|lane| !instrument_lane(lane));
            }
        }
    }
    projection
        .map(|manifest| document.with_manifest(manifest))
        .transpose()
        .map_err(|error| RenderError::InvalidSetting(error.to_string()))
}

#[derive(Clone, Copy)]
pub(crate) enum AutomationClock<'a> {
    Song {
        tempo: &'a TempoMap,
        rate: u32,
    },
    Session {
        start: u64,
        beat: f64,
        bpm: f64,
        rate: u32,
    },
}

impl AutomationClock<'_> {
    pub(crate) fn beat(self, frame: u64) -> f64 {
        match self {
            Self::Song { tempo, rate } => tempo.frame_to_beat(frame, rate),
            Self::Session {
                start,
                beat,
                bpm,
                rate,
            } => beat + (frame as f64 - start as f64) * (bpm / (60.0 * f64::from(rate))),
        }
    }

    pub(crate) fn bpm(self, beat: f64) -> f64 {
        match self {
            Self::Song { tempo, .. } => tempo.bpm_at(beat),
            Self::Session { bpm, .. } => bpm,
        }
    }

    pub(crate) fn sample(self, point: f64) -> f64 {
        match self {
            Self::Song { tempo, rate } => tempo.sample_at(point, rate),
            Self::Session {
                start,
                beat,
                bpm,
                rate,
            } => start as f64 + (point - beat) * (60.0 * f64::from(rate) / bpm),
        }
    }
}
