// SPDX-License-Identifier: AGPL-3.0-only
// Device routing and automation timing adapted from Nota ea4778c2d0b1048340542d955fdaec28642636e7.
// Copyright (c) 2026 Nota DAW Team and contributors. See AUTHORS.

use std::{fs::File, io::Read};

use ndms_effects::{Effect, EffectError, PrepareSpec, ProcessContext, Processor, Sidechain};
use ndms_midi::SessionMeter;
use ndms_mixer::{EffectId, NodeId, Parameter, ParameterBlock, Sidechain as MixerSidechain};
use ndms_project::ProjectDocument;
use ndms_racks::{AudioRack, RackKind};
use ndms_transport::{MeterMap, TempoMap};
use serde_json::Value;

use crate::{
    Frame, HostedInserts, MIX_FRAMES, RenderError,
    custom::{CustomDevice, CustomPrograms},
    prepare::custom_device,
    rack,
};
#[cfg(unix)]
use crate::{HostedTelemetry, hosted::HostedProcessor};

const AUTOMATION_GRID: u64 = 64;
const BEAT_TOLERANCE: f64 = 1e-10;
const SAMPLE_TOLERANCE: f64 = 1e-7;
const MAX_STATE_BYTES: u64 = 128 * 1024 * 1024;

enum Insert {
    Leaf(Effect),
    Rack(Box<AudioRack>),
    Custom(Box<CustomDevice>),
    #[cfg(unix)]
    Hosted(Box<HostedProcessor>),
}

impl Insert {
    fn latency_frames(&self) -> usize {
        match self {
            Self::Leaf(leaf) => leaf.latency_frames(),
            Self::Custom(custom) => custom.latency_frames(),
            Self::Rack(rack) => rack.latency_frames(),
            #[cfg(unix)]
            Self::Hosted(hosted) => hosted.latency_frames(),
        }
    }

    fn tail_frames(&self) -> u64 {
        match self {
            Self::Leaf(leaf) => leaf.tail_frames(),
            Self::Custom(custom) => custom
                .tail_frames()
                .saturating_sub(custom.latency_frames() as u64),
            #[cfg(unix)]
            Self::Hosted(_) => 0,
            Self::Rack(rack) => rack
                .tail_frames()
                .saturating_sub(rack.latency_frames() as u64),
        }
    }

    fn supports_parameter(&self, index: u32) -> bool {
        match self {
            Self::Leaf(leaf) => leaf.supports_parameter(index),
            Self::Custom(custom) => custom.supports_parameter(index),
            Self::Rack(rack) => rack.supports_parameter(index),
            #[cfg(unix)]
            Self::Hosted(_) => false,
        }
    }

    fn set_parameter(&mut self, index: u32, value: f32) {
        match self {
            Self::Leaf(leaf) => leaf.set_parameter(index, value),
            Self::Custom(custom) => custom.set_parameter(index, value),
            Self::Rack(rack) => rack.set_parameter(index, value),
            #[cfg(unix)]
            Self::Hosted(_) => unreachable!("validated hosted automation"),
        }
    }

    fn process(&mut self, frames: &mut [Frame], context: ProcessContext<'_>) {
        match self {
            Self::Leaf(leaf) => leaf.process(frames, context),
            Self::Custom(custom) => custom.process(frames, context),
            Self::Rack(rack) => rack.process(frames, context),
            #[cfg(unix)]
            Self::Hosted(hosted) => hosted.process(frames, context.start_frame, &[]),
        }
    }

    fn reset(&mut self) {
        match self {
            Self::Leaf(leaf) => leaf.reset(),
            Self::Custom(custom) => custom.reset(),
            Self::Rack(rack) => rack.reset(),
            #[cfg(unix)]
            Self::Hosted(hosted) => hosted.reset(),
        }
    }
}

pub(crate) struct Effects {
    tracks: Vec<Vec<Option<Insert>>>,
    master: Vec<Option<Insert>>,
    clock: EffectClock,
    tail: u64,
}

impl Effects {
    pub(crate) fn rack_readback(
        &self,
        node: NodeId,
        index: usize,
    ) -> Option<&ndms_racks::RackReadback> {
        let strip = match node {
            NodeId::Track(track) => self.tracks.get(track)?,
            NodeId::Master => &self.master,
        };
        let Insert::Rack(rack) = strip.get(index)?.as_ref()? else {
            return None;
        };
        rack.readback()
    }

    pub(crate) fn visit_effect_readbacks(
        &mut self,
        mut register: impl FnMut(crate::EffectReadback),
    ) {
        let strips = self
            .tracks
            .iter_mut()
            .enumerate()
            .map(|(track, strip)| (NodeId::Track(track), strip));
        for (node, strip) in strips.chain([(NodeId::Master, &mut self.master)]) {
            for (slot, insert) in strip.iter_mut().enumerate() {
                let Some(Insert::Leaf(effect)) = insert else {
                    continue;
                };
                let observer = effect.enable_observation();
                let actions = effect.enable_actions();
                if observer.is_some() || actions.is_some() {
                    register(crate::EffectReadback {
                        id: EffectId {
                            node,
                            slot: Some(slot),
                        },
                        observer,
                        actions,
                    });
                }
            }
        }
    }

    fn leaf_effect(&self, id: EffectId) -> Option<&Effect> {
        let strip = match id.node {
            NodeId::Track(track) => self.tracks.get(track)?,
            NodeId::Master => &self.master,
        };
        let Insert::Leaf(effect) = strip.get(id.slot?)?.as_ref()? else {
            return None;
        };
        Some(effect)
    }

    pub(crate) fn observer(&self, id: EffectId) -> Option<&ndms_effects::EffectObserver> {
        self.leaf_effect(id)?.observer()
    }

    pub(crate) fn action_sender(&self, id: EffectId) -> Option<&ndms_effects::ActionSender> {
        self.leaf_effect(id)?.action_sender()
    }

    pub(crate) fn observe_audio_racks(
        &mut self,
        mut register: impl FnMut(NodeId, usize, ndms_racks::RackReadback),
    ) {
        let strips = self
            .tracks
            .iter_mut()
            .enumerate()
            .map(|(track, strip)| (NodeId::Track(track), strip));
        for (node, strip) in strips.chain([(NodeId::Master, &mut self.master)]) {
            for (index, insert) in strip.iter_mut().enumerate() {
                if let Some(Insert::Rack(rack)) = insert {
                    register(node, index, rack.observe());
                }
            }
        }
    }

    pub(crate) fn prepare(
        doc: &ProjectDocument,
        tempo: &TempoMap,
        sample_rate: u32,
        mut hosted: HostedInserts,
        custom: &CustomPrograms,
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
                prepare_strip(
                    doc,
                    track,
                    NodeId::Track(index),
                    &location,
                    sample_rate,
                    (&mut hosted, custom),
                )
            })
            .collect::<Result<Vec<_>, _>>()?;
        let master = prepare_strip(
            doc,
            &manifest["master"],
            NodeId::Master,
            "Master",
            sample_rate,
            (&mut hosted, custom),
        )?;
        #[cfg(unix)]
        hosted.reject_unused_racks()?;
        #[cfg(unix)]
        if !hosted.is_empty() {
            return Err(RenderError::InvalidSetting(
                "unused hosted insert endpoints".into(),
            ));
        }
        let processors = tracks.iter().flatten().chain(&master).flatten();
        let active = processors.clone().next().is_some();
        let tail = processors
            .map(Insert::tail_frames)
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

    pub(crate) fn supports_cv(
        &self,
        id: EffectId,
        child: Option<(usize, usize)>,
        parameter: u32,
    ) -> bool {
        let strip = match id.node {
            NodeId::Track(index) => &self.tracks[index],
            NodeId::Master => &self.master,
        };
        match (
            id.slot
                .and_then(|slot| strip.get(slot))
                .and_then(Option::as_ref),
            child,
        ) {
            (Some(Insert::Rack(rack)), Some((chain, slot))) => {
                rack.supports_chain_parameter(chain, slot, parameter)
            }
            (Some(insert), None) => insert.supports_parameter(parameter),
            _ => false,
        }
    }

    pub(crate) fn set_cv(
        &mut self,
        id: EffectId,
        child: Option<(usize, usize)>,
        parameter: u32,
        value: f32,
    ) {
        let strip = match id.node {
            NodeId::Track(index) => &mut self.tracks[index],
            NodeId::Master => &mut self.master,
        };
        match (
            id.slot
                .and_then(|slot| strip.get_mut(slot))
                .and_then(Option::as_mut),
            child,
        ) {
            (Some(Insert::Rack(rack)), Some((chain, slot))) => {
                rack.set_chain_parameter(chain, slot, parameter, value);
            }
            (Some(insert), None) => insert.set_parameter(parameter, value),
            _ => {}
        }
    }

    pub(crate) fn latency(&self, id: EffectId) -> usize {
        let Some(slot) = id.slot else { return 0 };
        let strip = match id.node {
            NodeId::Track(index) => &self.tracks[index],
            NodeId::Master => &self.master,
        };
        strip[slot].as_ref().map_or(0, Insert::latency_frames)
    }

    pub(crate) fn strip_latency(&self, node: NodeId) -> usize {
        let strip = match node {
            NodeId::Track(index) => &self.tracks[index],
            NodeId::Master => &self.master,
        };
        strip
            .iter()
            .flatten()
            .map(Insert::latency_frames)
            .fold(0, usize::saturating_add)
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

    #[cfg(unix)]
    fn hosted_inserts(&self) -> impl Iterator<Item = &HostedProcessor> {
        self.tracks
            .iter()
            .flatten()
            .chain(&self.master)
            .flatten()
            .filter_map(|insert| {
                if let Insert::Hosted(hosted) = insert {
                    Some(hosted.as_ref())
                } else {
                    None
                }
            })
    }

    #[cfg(unix)]
    pub(crate) fn hosted_telemetry(&self) -> HostedTelemetry {
        let mut total = HostedTelemetry::default();
        for insert in self.hosted_inserts() {
            total.merge(insert.telemetry());
        }
        total
    }

    #[cfg(unix)]
    pub(crate) fn has_realtime_hosted(&self) -> bool {
        self.hosted_inserts().any(HostedProcessor::is_realtime)
    }

    #[cfg(unix)]
    pub(crate) fn take_hosted_error(&mut self) -> Option<ndms_plugins::PluginError> {
        self.tracks
            .iter_mut()
            .flatten()
            .chain(&mut self.master)
            .flatten()
            .find_map(|insert| {
                if let Insert::Hosted(hosted) = insert {
                    hosted.take_error()
                } else {
                    None
                }
            })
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

    pub(crate) fn set_session_meter(
        &mut self,
        start: u64,
        fallback: Option<SessionMeter>,
        points: &[crate::instrument::ClockPoint],
    ) {
        if self.clock.meter_lane {
            return;
        }
        self.clock.session_meters.clear();
        let mut previous = None;
        for point in points {
            if point.meter != previous {
                previous = point.meter;
                self.clock
                    .session_meters
                    .push((start.saturating_add(point.offset as u64), previous));
            }
        }
        if points.is_empty() && fallback.is_some() {
            self.clock.session_meters.push((start, fallback));
        }
    }

    pub(crate) fn process(
        &mut self,
        id: EffectId,
        start: u64,
        frames: &mut [Frame],
        key: MixerSidechain<'_>,
        automation: ParameterBlock<'_>,
        midi_cc: &[crate::midi_effects::CcRoute],
    ) -> bool {
        let Some(slot) = id.slot else { return false };
        let strip = match id.node {
            NodeId::Track(index) => &mut self.tracks[index],
            NodeId::Master => &mut self.master,
        };
        let Some(effect) = strip[slot].as_mut() else {
            return false;
        };
        #[cfg(unix)]
        if let Insert::Hosted(hosted) = effect {
            hosted.process(frames, start, &[]);
            return false;
        }
        let mut offset = 0;
        while offset < frames.len() {
            let frame = start.saturating_add(offset as u64);
            let beat = self
                .clock
                .tempo
                .frame_to_beat(frame, self.clock.sample_rate);
            let mut span = self.clock.limit_span(frame, frames.len() - offset);
            let next_meter = self
                .clock
                .session_meters
                .partition_point(|&(at, _)| at <= frame);
            if let Some(&(next, _)) = self.clock.session_meters.get(next_meter) {
                span = span.min((next - frame) as usize);
            }
            let meter = next_meter
                .checked_sub(1)
                .and_then(|index| self.clock.session_meters[index].1);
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
            for route in midi_cc.iter().filter(|route| route.slot == slot) {
                match (route.value.get(), route.child, &mut *effect) {
                    (Some(value), None, effect) => effect.set_parameter(route.parameter, value),
                    (Some(value), Some((chain, slot)), Insert::Rack(rack)) => {
                        rack.set_chain_parameter(chain, slot, route.parameter, value);
                    }
                    _ => {}
                }
            }
            let end = offset + span;
            let key = key.connected.then(|| Sidechain {
                frames: &key.frames[offset..end],
                gain_db: key.gain_db,
                mix: key.mix,
            });
            let context = self.clock.context(frame, beat, span, meter, key);
            effect.process(&mut frames[offset..end], context);
            offset = end;
        }
        matches!(effect, Insert::Custom(custom) if custom.faulted())
    }
}

struct EffectClock {
    tempo: TempoMap,
    meter: MeterMap,
    sample_rate: u32,
    boundaries: Vec<u64>,
    meter_lane: bool,
    session_meters: Vec<(u64, Option<SessionMeter>)>,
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
            meter_lane: manifest["transport"]["meterMarkers"]
                .as_array()
                .is_some_and(|markers| !markers.is_empty()),
            session_meters: Vec::with_capacity(MIX_FRAMES),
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
        session_meter: Option<SessionMeter>,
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
            beats_per_bar: session_meter.map_or_else(
                || self.meter.at_beat(beat).marker.beats_per_bar(),
                |meter| 4.0 * f64::from(meter.numerator) / f64::from(meter.denominator),
            ),
            sidechain,
        }
    }
}

fn prepare_strip(
    doc: &ProjectDocument,
    owner: &Value,
    node: NodeId,
    location: &str,
    sample_rate: u32,
    (hosted, custom): (&mut HostedInserts, &CustomPrograms),
) -> Result<Vec<Option<Insert>>, RenderError> {
    let processors = array(owner, "devices")?
        .iter()
        .enumerate()
        .map(|(slot, device)| {
            let location = format!("{location}, insert {}", slot + 1);
            prepare_insert(
                doc,
                device,
                EffectId {
                    node,
                    slot: Some(slot),
                },
                &location,
                sample_rate,
                (hosted, custom),
            )
        })
        .collect::<Result<Vec<_>, _>>()?;
    validate_automation(owner, &processors, location)?;
    Ok(processors)
}

fn prepare_insert(
    doc: &ProjectDocument,
    device: &Value,
    _id: EffectId,
    location: &str,
    sample_rate: u32,
    (_hosted, custom): (&mut HostedInserts, &CustomPrograms),
) -> Result<Option<Insert>, RenderError> {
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
        #[cfg(unix)]
        if let Some(hosted) = _hosted.take(_id) {
            return Ok(Some(Insert::Hosted(Box::new(hosted))));
        }
        let name = device["pluginId"].as_str().unwrap_or("unknown");
        return Err(unsupported(location, format!("hosted effect {name}")));
    }
    let kind =
        u32::try_from(kind).map_err(|_| unsupported(location, format!("effect kind {kind}")))?;
    if kind == 28 {
        if device["ndmsCustomDisabled"].as_bool() == Some(true) {
            return Ok(None);
        }
        if integer(device, "sidechainSource", -1, location)? >= 0 {
            return Err(unsupported(location, "custom device sidechain"));
        }
        return custom_device(
            custom,
            doc,
            device,
            ndms_custom::Kind::Audio,
            sample_rate,
            location,
        )
        .map(|custom| Some(Insert::Custom(custom)));
    }
    if kind == 5 {
        if integer(device, "sidechainSource", -1, location)? >= 0 {
            return Err(unsupported(location, "effect rack host sidechain"));
        }
        let state = rack::load(doc, device, RackKind::Audio, location)?;
        let spec = PrepareSpec {
            sample_rate,
            max_block: MIX_FRAMES,
        };
        #[cfg(unix)]
        let hosts = {
            let rack = _hosted.take_rack(_id);
            if !rack.instruments.is_empty() {
                return Err(invalid(
                    location,
                    "hosted instrument in an audio effect rack",
                ));
            }
            rack.effects
        };
        #[cfg(not(unix))]
        let hosts = ndms_racks::HostedEffects::new();
        let rack = AudioRack::prepare_with_hosted(&state, spec, hosts)
            .map_err(|source| rack::error(location, source))?;
        return Ok(Some(Insert::Rack(Box::new(rack))));
    }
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
    Effect::prepare_with_state(device, bytes.as_deref(), sample_rate, MIX_FRAMES)
        .map(|effect| Some(Insert::Leaf(effect)))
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
    processors: &[Option<Insert>],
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
            #[cfg(unix)]
            if matches!(effect, Insert::Hosted(_)) {
                continue;
            }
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
