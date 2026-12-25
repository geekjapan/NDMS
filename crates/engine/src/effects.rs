// SPDX-License-Identifier: AGPL-3.0-only
// Device routing and automation timing adapted from Nota ea4778c2d0b1048340542d955fdaec28642636e7.
// Copyright (c) 2026 Nota DAW Team and contributors. See AUTHORS.

use std::{fs::File, io::Read};

use ndms_effects::{Effect, EffectError, ProcessContext, Sidechain};
use ndms_mixer::{EffectId, NodeId, Parameter, ParameterBlock, Sidechain as MixerSidechain};
use ndms_project::ProjectDocument;
use ndms_transport::{MeterMap, TempoMap};
use serde_json::Value;

use crate::{Frame, RenderError};

const AUTOMATION_GRID: u64 = 64;
const BEAT_TOLERANCE: f64 = 1e-10;
const SAMPLE_TOLERANCE: f64 = 1e-7;
const MAX_STATE_BYTES: u64 = 128 * 1024 * 1024;

pub(crate) struct Effects {
    tracks: Vec<Vec<Option<Effect>>>,
    master: Vec<Option<Effect>>,
    clock: EffectClock,
    tail: u64,
}

impl Effects {
    pub(crate) fn prepare(
        doc: &ProjectDocument,
        tempo: &TempoMap,
        sample_rate: u32,
        max_block: usize,
    ) -> Result<Self, RenderError> {
        let manifest = doc.manifest();
        let tracks = array(manifest, "tracks")?
            .iter()
            .enumerate()
            .map(|(index, track)| {
                let label = track["name"].as_str().filter(|name| !name.is_empty());
                let location = label.map_or_else(
                    || format!("Track {}", index + 1),
                    |name| format!("Track {} ({name})", index + 1),
                );
                prepare_strip(doc, track, &location, sample_rate, max_block)
            })
            .collect::<Result<Vec<_>, _>>()?;
        let master = prepare_strip(doc, &manifest["master"], "Master", sample_rate, max_block)?;
        let processors = tracks.iter().flatten().chain(&master).flatten();
        let active = processors.clone().next().is_some();
        let tail = processors
            .map(Effect::tail_frames)
            .try_fold(0_u64, |total, tail| {
                total.checked_add(tail).ok_or_else(|| {
                    RenderError::InvalidSetting("effect tails exceed the timeline".into())
                })
            })?;
        let clock = EffectClock::prepare(manifest, tempo, sample_rate, active)?;
        Ok(Self {
            tracks,
            master,
            clock,
            tail,
        })
    }

    pub(crate) fn latency(&self, id: EffectId) -> usize {
        let Some(slot) = id.slot else { return 0 };
        let strip = match id.node {
            NodeId::Track(index) => &self.tracks[index],
            NodeId::Master => &self.master,
        };
        strip[slot].as_ref().map_or(0, Effect::latency_frames)
    }

    pub(crate) fn tail_frames(&self) -> u64 {
        self.tail
    }

    pub(crate) fn is_empty(&self) -> bool {
        self.tracks
            .iter()
            .flatten()
            .chain(&self.master)
            .all(Option::is_none)
    }

    pub(crate) fn reset(&mut self) {
        for effect in self
            .tracks
            .iter_mut()
            .flatten()
            .chain(&mut self.master)
            .flatten()
        {
            effect.reset();
        }
    }

    pub(crate) fn process(
        &mut self,
        id: EffectId,
        start: u64,
        frames: &mut [Frame],
        key: MixerSidechain<'_>,
        automation: ParameterBlock<'_>,
    ) {
        let Some(slot) = id.slot else { return };
        let strip = match id.node {
            NodeId::Track(index) => &mut self.tracks[index],
            NodeId::Master => &mut self.master,
        };
        let effect = strip[slot].as_mut().expect("prepared insert");
        let mut offset = 0;
        while offset < frames.len() {
            let frame = start.saturating_add(offset as u64);
            let beat = self
                .clock
                .tempo
                .frame_to_beat(frame, self.clock.sample_rate);
            let mut span = self.clock.limit_span(frame, frames.len() - offset);
            let grid = frame - frame % AUTOMATION_GRID;
            let mut grid_beat = None;
            for (parameter, lane) in automation.lanes() {
                let points = lane.points();
                let next = points.partition_point(|point| point.beat <= beat + BEAT_TOLERANCE);
                if let Some(point) = points.get(next) {
                    span = span.min(self.clock.frames_to_beat(frame, point.beat));
                }
                let lane_beat = match (next.checked_sub(1).map(|i| &points[i]), points.get(next)) {
                    (Some(previous), Some(next)) if previous.value != next.value => {
                        span = span.min((AUTOMATION_GRID - (frame - grid)) as usize);
                        let grid_beat = *grid_beat.get_or_insert_with(|| {
                            self.clock.tempo.frame_to_beat(grid, self.clock.sample_rate)
                        });
                        previous.beat.max(grid_beat)
                    }
                    _ => beat,
                };
                let Parameter::Builtin(index) = parameter else {
                    unreachable!("validated built-in automation")
                };
                effect.set_parameter(index as u32, lane.value_at(lane_beat));
            }
            let end = offset + span;
            let key = key.connected.then(|| Sidechain {
                frames: &key.frames[offset..end],
                gain_db: key.gain_db,
                mix: key.mix,
            });
            let context = self.clock.context(frame, beat, span, key);
            effect.process(&mut frames[offset..end], context);
            offset = end;
        }
    }
}

struct EffectClock {
    tempo: TempoMap,
    meter: MeterMap,
    sample_rate: u32,
    boundaries: Vec<u64>,
}

impl EffectClock {
    fn prepare(
        manifest: &Value,
        tempo: &TempoMap,
        sample_rate: u32,
        active: bool,
    ) -> Result<Self, RenderError> {
        let mut boundaries = Vec::new();
        let meter =
            if active {
                let meter = MeterMap::from_manifest(manifest)?;
                let markers = array(&manifest["transport"], "meterMarkers")?;
                let meter_beats = markers.iter().skip(1).map(|marker| {
                    let bar = marker["bar"].as_u64().expect("validated meter marker") as u32;
                    meter.beat_at_bar(bar)
                });
                boundaries.extend(tempo.change_beats().skip(1).chain(meter_beats).map(|beat| {
                    (tempo.sample_at(beat, sample_rate) - SAMPLE_TOLERANCE).ceil() as u64
                }));
                boundaries.sort_unstable();
                boundaries.dedup();
                meter
            } else {
                MeterMap::default()
            };
        Ok(Self {
            tempo: tempo.clone(),
            meter,
            sample_rate,
            boundaries,
        })
    }

    fn frames_to_beat(&self, frame: u64, beat: f64) -> usize {
        let sample = self.tempo.sample_at(beat, self.sample_rate);
        (sample - frame as f64 - SAMPLE_TOLERANCE).ceil().max(1.0) as usize
    }

    fn limit_span(&self, frame: u64, remaining: usize) -> usize {
        let next = self.boundaries.partition_point(|&next| next <= frame);
        self.boundaries.get(next).map_or(remaining, |&next| {
            remaining.min(next.saturating_sub(frame).min(usize::MAX as u64) as usize)
        })
    }

    fn context<'a>(
        &self,
        start_frame: u64,
        beat: f64,
        span: usize,
        sidechain: Option<Sidechain<'a>>,
    ) -> ProcessContext<'a> {
        let bpm = if self.tempo.has_tempo_lane() {
            let end = self
                .tempo
                .frame_to_beat(start_frame.saturating_add(span as u64), self.sample_rate);
            if end > beat {
                60.0 * f64::from(self.sample_rate) * (end - beat) / span as f64
            } else {
                self.tempo.bpm_at(beat)
            }
        } else {
            self.tempo.bpm_at(beat)
        };
        ProcessContext {
            start_frame,
            beat,
            bpm,
            beats_per_bar: self.meter.at_beat(beat).marker.beats_per_bar(),
            sidechain,
        }
    }
}

fn prepare_strip(
    doc: &ProjectDocument,
    owner: &Value,
    location: &str,
    sample_rate: u32,
    max_block: usize,
) -> Result<Vec<Option<Effect>>, RenderError> {
    let processors = array(owner, "devices")?
        .iter()
        .enumerate()
        .map(|(slot, device)| {
            let location = format!("{location}, insert {}", slot + 1);
            prepare_insert(doc, device, &location, sample_rate, max_block)
        })
        .collect::<Result<Vec<_>, _>>()?;
    validate_automation(owner, &processors, location)?;
    Ok(processors)
}

fn prepare_insert(
    doc: &ProjectDocument,
    device: &Value,
    location: &str,
    sample_rate: u32,
    max_block: usize,
) -> Result<Option<Effect>, RenderError> {
    if !device.is_object() {
        return Err(invalid(location, "device must be an object"));
    }
    match device.get("bypassed") {
        Some(Value::Bool(true)) => return Ok(None),
        None | Some(Value::Bool(false)) => {}
        Some(_) => return Err(invalid(location, "bypassed must be a boolean")),
    }
    let kind = integer(device, "builtinKind", 0, location)?;
    if kind < 0 {
        let name = device["pluginId"].as_str().unwrap_or("unknown");
        return Err(unsupported(location, format!("hosted effect {name}")));
    }
    let kind =
        u32::try_from(kind).map_err(|_| unsupported(location, format!("effect kind {kind}")))?;
    let id = ndms_effects::builtin_id(kind);
    if !ndms_effects::builtin_is_supported(kind) {
        return Err(unsupported(
            location,
            id.map_or_else(
                || format!("effect kind {kind}"),
                |id| format!("effect {id}"),
            ),
        ));
    }
    if integer(device, "sidechainSource", -1, location)? >= 0
        && ndms_effects::builtin_accepts_sidechain(kind) != Some(true)
    {
        return Err(unsupported(
            location,
            format!("effect {} sidechain", id.unwrap_or("unknown")),
        ));
    }
    let bytes = match device.get("state") {
        None | Some(Value::Null) => None,
        Some(Value::String(path)) if !path.is_empty() => Some(read_state(doc, path, location)?),
        Some(_) => {
            return Err(invalid(
                location,
                "state must be a nonempty bundle reference",
            ));
        }
    };
    Effect::prepare_with_state(device, bytes.as_deref(), sample_rate, max_block)
        .map(Some)
        .map_err(|error| effect_error(location, error))
}

fn read_state(doc: &ProjectDocument, state: &str, location: &str) -> Result<Vec<u8>, RenderError> {
    if !state.replace('\\', "/").starts_with("plugin-states/") {
        return Err(invalid(location, "state must be in plugin-states/"));
    }
    let path = doc
        .resolve_bundle_file(state)
        .map_err(|error| invalid(location, format!("state {state:?}: {error}")))?;
    let mut bytes = Vec::new();
    File::open(path)
        .and_then(|file| file.take(MAX_STATE_BYTES + 1).read_to_end(&mut bytes))
        .map_err(|error| invalid(location, format!("state {state:?}: {error}")))?;
    if bytes.len() as u64 > MAX_STATE_BYTES {
        return Err(invalid(location, "effect state exceeds maximum size"));
    }
    Ok(bytes)
}

fn validate_automation(
    owner: &Value,
    processors: &[Option<Effect>],
    location: &str,
) -> Result<(), RenderError> {
    for lane in array(owner, "automation")? {
        if !matches!(lane["target"].as_i64(), Some(2 | 3))
            || lane["points"].as_array().is_none_or(Vec::is_empty)
        {
            continue;
        }
        let slot = integer(lane, "deviceIndex", -1, location)?;
        let Some(effect) = usize::try_from(slot)
            .ok()
            .and_then(|slot| processors.get(slot))
            .and_then(Option::as_ref)
        else {
            continue;
        };
        let location = format!("{location}, insert {}", slot + 1);
        if lane["target"].as_i64() == Some(3) {
            return Err(unsupported(&location, "hosted effect parameter automation"));
        }
        let parameter = integer(lane, "paramIndex", -1, &location)?;
        let Ok(index) = u32::try_from(parameter) else {
            return Err(invalid(
                &location,
                "invalid effect automation parameter index",
            ));
        };
        if !effect.supports_parameter(index) {
            return Err(unsupported(
                &location,
                format!("effect parameter {index} automation"),
            ));
        }
    }
    Ok(())
}

fn array<'a>(value: &'a Value, field: &str) -> Result<&'a [Value], RenderError> {
    match value.get(field) {
        None | Some(Value::Null) => Ok(&[]),
        Some(Value::Array(items)) => Ok(items),
        Some(_) => Err(RenderError::InvalidSetting(format!(
            "{field} must be an array"
        ))),
    }
}

fn integer(value: &Value, field: &str, default: i64, location: &str) -> Result<i64, RenderError> {
    match value.get(field) {
        None | Some(Value::Null) => Ok(default),
        Some(value) => value
            .as_i64()
            .ok_or_else(|| invalid(location, format!("{field} must be an integer"))),
    }
}

fn invalid(location: &str, reason: impl std::fmt::Display) -> RenderError {
    RenderError::InvalidSetting(format!("{location}: {reason}"))
}

fn unsupported(location: &str, feature: impl Into<String>) -> RenderError {
    RenderError::Unsupported {
        location: location.to_owned(),
        feature: feature.into(),
    }
}

fn effect_error(location: &str, error: EffectError) -> RenderError {
    let mut cause = &error;
    while let EffectError::Device { source, .. } = cause {
        cause = source;
    }
    match cause {
        EffectError::Invalid(_) => invalid(location, error),
        _ => unsupported(location, error.to_string()),
    }
}
