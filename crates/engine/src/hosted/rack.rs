// SPDX-License-Identifier: AGPL-3.0-only

use ndms_effects::ProcessContext;
use ndms_racks::{
    HostedEffect, HostedEffectAddress, HostedInstrument, HostedInstrumentAddress, RackKind,
    RackState,
};
use serde_json::Value;

use super::*;

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum Target {
    Effect(HostedEffectAddress),
    Instrument(HostedInstrumentAddress),
}

impl Target {
    pub(super) fn is_instrument(self) -> bool {
        matches!(self, Self::Instrument(_))
    }

    fn from_lane(lane: &Value) -> Option<(Option<usize>, Self)> {
        if lane["target"].as_i64() != Some(3) {
            return None;
        }
        // Authored lanes have a single chain index.
        let chain = usize::try_from(lane["chain"].as_u64()?).ok()?;
        let target = match lane_index(&lane["slot"])? {
            Some(slot) => Self::Effect(HostedEffectAddress {
                drum: None,
                chain,
                slot,
            }),
            None => Self::Instrument(HostedInstrumentAddress { drum: None, chain }),
        };
        Some((lane_index(&lane["deviceIndex"])?, target))
    }

    fn is_hosted_leaf(self, rack: &RackState) -> bool {
        match self {
            Self::Effect(address) => rack
                .chains
                .get(address.chain)
                .and_then(|chain| chain.effects.get(address.slot))
                .is_some_and(ndms_racks::Child::is_hosted_effect),
            Self::Instrument(address) if rack.kind != RackKind::Audio => {
                rack.chains.get(address.chain).is_some_and(|chain| {
                    chain.instrument.kind == -1 && !chain.instrument.plugin_id.is_empty()
                })
            }
            Self::Instrument(_) => false,
        }
    }
}

fn lane_index(value: &Value) -> Option<Option<usize>> {
    match value.as_i64() {
        Some(-1) => Some(None),
        Some(index) => usize::try_from(index).ok().map(Some),
        None if value.is_null() => Some(None),
        None => None,
    }
}

pub(super) fn bind_realtime(
    inserts: &mut HostedInserts,
    document: &ProjectDocument,
    clock: &Arc<HostedClock>,
    binding: Binding,
    target: Target,
    host: Host,
    identity: Option<Arc<()>>,
) -> Result<(), HostedInsertError> {
    let owner = binding.insert;
    let row = owner_row(document.manifest(), owner.node);
    if binding.rate != clock.rate {
        return Err(HostedInsertError::SampleRate {
            insert: owner,
            actual: binding.rate,
            expected: clock.rate,
        });
    }
    let is_rack = match owner.slot {
        Some(slot) => {
            let device = &row["devices"][slot];
            device["builtinKind"].as_i64() == Some(5) && device["bypassed"].as_bool() != Some(true)
        }
        None => {
            matches!(owner.node, NodeId::Track(_))
                && row["type"].as_i64() == Some(1)
                && matches!(row["instrument"]["kind"].as_i64(), Some(3 | 4))
                && row["instrument"]["bypassed"].as_bool() != Some(true)
        }
    };
    if !is_rack {
        return Err(HostedInsertError::InvalidBinding(owner));
    }

    let info = host.info().ok_or(HostedInsertError::NotReady)?;
    let automation = bind_automation(row, owner, target, info, &clock.tempo)?;
    let identifier = binding.plugin.to_string();
    let rack = inserts.racks.entry(owner).or_default();
    let mut processor = HostedProcessor::new(host, binding.latency, clock.clone(), automation)?;
    processor.identity = identity;
    let plugin = Box::new(RackPlugin {
        processor: Box::new(processor),
        identifier,
        error: None,
        direct: direct_parameters(row, owner, target),
    });
    match target {
        Target::Effect(address) => {
            let std::collections::btree_map::Entry::Vacant(entry) = rack.effects.entry(address)
            else {
                return Err(HostedInsertError::Duplicate(owner));
            };
            entry.insert(plugin);
        }
        Target::Instrument(address) => {
            let std::collections::btree_map::Entry::Vacant(entry) = rack.instruments.entry(address)
            else {
                return Err(HostedInsertError::Duplicate(owner));
            };
            entry.insert(plugin);
        }
    }
    Ok(())
}

fn bind_automation(
    row: &Value,
    owner: EffectId,
    target: Target,
    info: &PluginInfo,
    tempo: &TempoMap,
) -> Result<automation::AutomationLanes, HostedInsertError> {
    let lanes = row["automation"]
        .as_array()
        .into_iter()
        .flatten()
        .filter(|lane| {
            Target::from_lane(lane) == Some((owner.slot, target))
                && lane["suppressRead"].as_bool() != Some(true)
        })
        .map(|lane| {
            let mut lane = lane.clone();
            for key in ["deviceIndex", "chain", "slot"] {
                lane[key] = Value::Null;
            }
            lane
        })
        .collect::<Vec<_>>();
    automation::AutomationLanes::bind(
        &serde_json::json!({ "automation": lanes }),
        None,
        info,
        tempo,
    )
    .ok_or(HostedInsertError::UnsupportedRouting(owner))
}

pub(super) fn strip_automation(
    document: &ProjectDocument,
    projection: &mut Option<Value>,
) -> Result<(), RenderError> {
    let manifest = document.manifest();
    let tracks = manifest["tracks"].as_array().map_or(0, Vec::len);
    for node in (0..tracks).map(NodeId::Track).chain([NodeId::Master]) {
        let row = owner_row(projection.as_ref().unwrap_or(manifest), node);
        let Some(lanes) = row["automation"].as_array() else {
            continue;
        };
        let mut racks = HashMap::new();
        let mut owned = Vec::new();
        for (index, lane) in lanes.iter().enumerate() {
            let Some((slot, target)) = Target::from_lane(lane) else {
                continue;
            };
            let rack = match racks.entry(slot) {
                Entry::Occupied(entry) => entry.into_mut(),
                Entry::Vacant(entry) => entry.insert(rack_state(document, row, node, slot)?),
            };
            if !rack
                .as_ref()
                .is_some_and(|rack| target.is_hosted_leaf(rack))
            {
                continue;
            }
            // Keep rejecting malformed saved points when no processor is present to bind them.
            let points = if lane["points"].is_null() {
                Vec::new()
            } else {
                serde_json::from_value(lane["points"].clone())
                    .map_err(|_| HostedInsertError::UnsupportedRouting(EffectId { node, slot }))?
            };
            let curve = ndms_mixer::Automation::new(points)
                .map_err(|_| HostedInsertError::UnsupportedRouting(EffectId { node, slot }))?;
            if !curve.points().is_empty()
                && !matches!(lane["pluginParamId"].as_str(), Some(id) if !id.is_empty())
            {
                return Err(HostedInsertError::UnsupportedRouting(EffectId { node, slot }).into());
            }
            owned.push(index);
        }
        if !owned.is_empty() {
            let projection = projection.get_or_insert_with(|| manifest.clone());
            let row = match node {
                NodeId::Track(track) => &mut projection["tracks"][track],
                NodeId::Master => &mut projection["master"],
            };
            let mut owned = owned.into_iter().peekable();
            let mut index = 0;
            row["automation"].as_array_mut().unwrap().retain(|_| {
                let keep = owned.next_if_eq(&index).is_none();
                index += 1;
                keep
            });
        }
    }
    Ok(())
}

fn rack_state(
    document: &ProjectDocument,
    row: &Value,
    node: NodeId,
    slot: Option<usize>,
) -> Result<Option<RackState>, RenderError> {
    let (device, kind) = if let Some(slot) = slot {
        let device = &row["devices"][slot];
        if device["builtinKind"].as_i64() != Some(5) {
            return Ok(None);
        }
        (device, RackKind::Audio)
    } else {
        if !matches!(node, NodeId::Track(_)) || row["type"].as_i64() != Some(1) {
            return Ok(None);
        }
        let instrument = &row["instrument"];
        let kind = match instrument["kind"].as_i64() {
            Some(3) => RackKind::Instrument,
            Some(4) => RackKind::Drum,
            _ => return Ok(None),
        };
        (instrument, kind)
    };
    crate::rack::load(document, device, kind, &format!("{node:?} hosted rack")).map(Some)
}

pub(super) fn owner_row(manifest: &Value, node: NodeId) -> &Value {
    match node {
        NodeId::Track(track) => &manifest["tracks"][track],
        NodeId::Master => &manifest["master"],
    }
}

/// An already opened, independently authorized worker for one rack effect.
pub struct PreparedOfflineRackEffect {
    owner: EffectId,
    address: HostedEffectAddress,
    host: PluginHost,
}

impl PreparedOfflineRackEffect {
    pub fn new(
        node: HostedNode,
        rack_slot: Option<usize>,
        address: HostedEffectAddress,
        host: PluginHost,
    ) -> Result<Self, HostedInsertError> {
        let owner = EffectId {
            node,
            slot: rack_slot,
        };
        if host.info().instrument {
            return Err(HostedInsertError::InvalidBinding(owner));
        }
        Ok(Self {
            owner,
            address,
            host,
        })
    }
}

/// An independently authorized offline instrument for one playable rack leaf.
pub struct PreparedOfflineRackInstrument {
    track: usize,
    address: HostedInstrumentAddress,
    host: PluginHost,
}

impl PreparedOfflineRackInstrument {
    pub fn new(
        track: usize,
        address: HostedInstrumentAddress,
        host: PluginHost,
    ) -> Result<Self, HostedInsertError> {
        if !host.info().instrument {
            return Err(HostedInsertError::InvalidBinding(EffectId {
                node: NodeId::Track(track),
                slot: None,
            }));
        }
        Ok(Self {
            track,
            address,
            host,
        })
    }
}

pub(super) type RackFault = Arc<Mutex<Option<PluginError>>>;

pub(super) fn bind(
    inserts: &mut HostedInserts,
    document: &ProjectDocument,
    rate: f64,
    mut effects: Vec<PreparedOfflineRackEffect>,
    mut instruments: Vec<PreparedOfflineRackInstrument>,
    offline_mode: bool,
) -> Result<Option<RackFault>, RenderError> {
    effects.retain(|effect| !is_saved_frozen(document, effect.owner.node));
    instruments.retain(|instrument| !is_saved_frozen(document, NodeId::Track(instrument.track)));
    if effects.is_empty() && instruments.is_empty() {
        return Ok(None);
    }
    let error = Arc::new(Mutex::new(None));
    let clock = inserts.clock(document, rate)?;
    for PreparedOfflineRackEffect {
        owner,
        address,
        host,
    } in effects
    {
        let rack = inserts.racks.entry(owner).or_default();
        rack.align_workers = true;
        let bucket = &mut rack.effects;
        let std::collections::btree_map::Entry::Vacant(binding) = bucket.entry(address) else {
            return Err(HostedInsertError::Duplicate(owner).into());
        };
        binding.insert(Box::new(make_processor(
            owner,
            Target::Effect(address),
            owner_row(document.manifest(), owner.node),
            host,
            &clock,
            &error,
            offline_mode,
        )?));
    }
    for PreparedOfflineRackInstrument {
        track,
        address,
        host,
    } in instruments
    {
        let owner = EffectId {
            node: NodeId::Track(track),
            slot: None,
        };
        let rack = inserts.racks.entry(owner).or_default();
        rack.align_workers = true;
        let bucket = &mut rack.instruments;
        let std::collections::btree_map::Entry::Vacant(binding) = bucket.entry(address) else {
            return Err(HostedInsertError::Duplicate(owner).into());
        };
        binding.insert(Box::new(make_processor(
            owner,
            Target::Instrument(address),
            owner_row(document.manifest(), owner.node),
            host,
            &clock,
            &error,
            offline_mode,
        )?));
    }
    Ok(Some(error))
}

fn make_processor(
    owner: EffectId,
    target: Target,
    row: &Value,
    mut host: PluginHost,
    clock: &Arc<HostedClock>,
    error: &RackFault,
    offline_mode: bool,
) -> Result<RackPlugin, HostedInsertError> {
    let info = host.info();
    if clock.rate != info.sample_rate {
        return Err(HostedInsertError::SampleRate {
            insert: owner,
            actual: info.sample_rate,
            expected: clock.rate,
        });
    }
    let identifier = info.descriptor.id.to_string();
    let automation = bind_automation(row, owner, target, info, &clock.tempo)?;
    let latency = synchronous_latency(&mut host, offline_mode)?;
    let processor = HostedProcessor::new(
        Host::Offline(Box::new(OfflineHost {
            host,
            output: None,
            error: None,
            failed: false,
        })),
        latency,
        clock.clone(),
        automation,
    )?;
    Ok(RackPlugin {
        processor: Box::new(processor),
        identifier,
        error: Some(error.clone()),
        direct: direct_parameters(row, owner, target),
    })
}

struct RackPlugin {
    processor: Box<HostedProcessor>,
    identifier: String,
    error: Option<RackFault>,
    /// Mapped parameters that keep the plug-in's own value until their macro moves.
    direct: Vec<u32>,
}

/// The parameters of one plug-in that `ProjectSession::playback_document` marks in its rack.
fn direct_parameters(row: &Value, owner: EffectId, target: Target) -> Vec<u32> {
    let device = match owner.slot {
        Some(slot) => &row["devices"][slot],
        None => &row["instrument"],
    };
    let index = |value: &Value| value.as_u64().and_then(|index| usize::try_from(index).ok());
    let (drum, chain, slot) = match target {
        Target::Effect(address) => (address.drum, address.chain, Some(address.slot)),
        Target::Instrument(address) => (address.drum, address.chain, None),
    };
    device["directParameters"]
        .as_array()
        .into_iter()
        .flatten()
        .filter(|held| {
            (
                index(&held["drum"]),
                index(&held["chain"]),
                index(&held["slot"]),
            ) == (drum, Some(chain), slot)
        })
        .filter_map(|held| u32::try_from(held["parameter"].as_u64()?).ok())
        .collect()
}

impl RackPlugin {
    fn bind_macro_parameter(&mut self, index: u32) -> bool {
        // The rack saves an ordinal. The worker consumes the corresponding native ID.
        let Some((id, min, max, _)) = self.processor.ranged_parameter(index) else {
            return false;
        };
        if self.processor.automation.controls(id) {
            return true;
        }
        let mapped = &self.processor.mapped_parameters;
        if mapped.iter().all(|mapped| mapped.id != id)
            && mapped.len() >= self.processor.automation.spare_block_start_events()
        {
            return false;
        }
        self.processor.map_parameter((id, min, max));
        true
    }

    fn capture_error(&mut self) {
        if let Some(error) = &self.error
            && let Some(fault) = self.processor.take_error()
            && let Ok(mut shared) = error.lock()
            && shared.is_none()
        {
            *shared = Some(fault);
        }
    }
}

impl HostedEffect for RackPlugin {
    fn can_continue_from(&self, previous: &dyn HostedEffect) -> bool {
        (previous as &dyn std::any::Any)
            .downcast_ref::<Self>()
            .is_some_and(|old| self.processor.can_continue_live_from(&old.processor))
    }

    fn continue_from(&mut self, previous: &mut dyn HostedEffect) {
        let old = (previous as &mut dyn std::any::Any)
            .downcast_mut::<Self>()
            .expect("validated rack host continuation");
        HostedProcessor::move_live_from(&mut self.processor, &mut old.processor);
    }

    fn is_prepared_live(&self) -> bool {
        self.processor.is_prepared_live()
    }

    fn identifier(&self) -> &str {
        &self.identifier
    }

    fn bind_macro_parameter(&mut self, index: u32) -> bool {
        RackPlugin::bind_macro_parameter(self, index)
    }

    fn set_macro_parameter(&mut self, index: u32, value: f32) {
        self.processor.set_mapped_parameter(index, value);
    }

    fn cv_default(&self, index: u32) -> Option<f32> {
        self.processor.cv_default(index)
    }

    fn bind_cv(&mut self, index: u32, base: f32) {
        self.processor.bind_cv(index, base);
    }

    fn set_cv(&mut self, index: u32, value: f32) {
        self.processor.set_cv(index, value);
    }

    fn start_macro_parameter(&mut self, index: u32, value: f32) {
        if !self.direct.contains(&index) {
            self.processor.set_mapped_parameter(index, value);
        }
    }

    fn process(&mut self, frames: &mut [Frame], context: ProcessContext<'_>) {
        self.processor
            .process_with_sidechain(frames, context.start_frame, &[], context.sidechain);
        self.capture_error();
    }

    fn latency_frames(&self) -> usize {
        self.processor.latency_frames()
    }

    fn pipeline_frames(&self) -> usize {
        BLOCK_FRAMES
    }

    fn reset(&mut self) {
        self.processor.reset();
        self.capture_error();
    }

    fn telemetry(&self) -> HostedTelemetry {
        self.processor.telemetry()
    }
}

impl HostedInstrument for RackPlugin {
    fn cv_default(&self, index: u32) -> Option<f32> {
        self.processor.cv_default(index)
    }

    fn bind_cv(&mut self, index: u32, base: f32) {
        self.processor.bind_cv(index, base);
    }

    fn set_cv(&mut self, index: u32, value: f32) {
        self.processor.set_cv(index, value);
    }

    fn bind_macro_parameter(&mut self, index: u32) -> bool {
        RackPlugin::bind_macro_parameter(self, index)
    }

    fn set_macro_parameter(&mut self, index: u32, value: f32) {
        self.processor.set_mapped_parameter(index, value);
    }

    fn start_macro_parameter(&mut self, index: u32, value: f32) {
        if !self.direct.contains(&index) {
            self.processor.set_mapped_parameter(index, value);
        }
    }

    fn can_continue_from(&self, previous: &dyn HostedInstrument) -> bool {
        (previous as &dyn std::any::Any)
            .downcast_ref::<Self>()
            .is_some_and(|old| self.processor.can_continue_live_from(&old.processor))
    }

    fn continue_from(&mut self, previous: &mut dyn HostedInstrument) {
        let old = (previous as &mut dyn std::any::Any)
            .downcast_mut::<Self>()
            .expect("validated rack host continuation");
        HostedProcessor::move_live_from(&mut self.processor, &mut old.processor);
    }

    fn is_prepared_live(&self) -> bool {
        self.processor.is_prepared_live()
    }

    fn identifier(&self) -> &str {
        &self.identifier
    }

    fn process(&mut self, frames: &mut [Frame], events: &[MidiEvent], context: ProcessContext<'_>) {
        self.process_with_routes(frames, events, context, None);
    }

    fn process_with_routes(
        &mut self,
        frames: &mut [Frame],
        events: &[MidiEvent],
        context: ProcessContext<'_>,
        timeline: Option<&ndms_midi::MidiTimeline>,
    ) {
        self.processor
            .process_instrument(frames, context.start_frame, events, timeline);
        self.capture_error();
    }

    fn latency_frames(&self) -> usize {
        self.processor.latency_frames()
    }

    fn pipeline_frames(&self) -> usize {
        BLOCK_FRAMES
    }

    fn reset(&mut self) {
        self.processor.reset();
        self.capture_error();
    }

    fn telemetry(&self) -> HostedTelemetry {
        self.processor.telemetry()
    }
}

#[cfg(test)]
mod tests {
    use ndms_effects::{PrepareSpec, Processor};
    use ndms_plugins::{ParameterInfo, ParameterTiming, PluginDescriptor};
    use ndms_racks::{AudioRack, Chain, Child, MacroMapping, RackKind, RackState};
    use serde_json::json;

    use super::*;

    #[test]
    fn f2237_rack_instrument_and_effect_macros_use_the_workers_parameter_ids() {
        for (id, events) in macro_events(json!(null)) {
            assert_eq!(events, [(id, 0.25), (id, 0.5625)]);
        }
    }

    /// A value written past the macro stays until the macro moves (RackCore.cpp:333).
    #[test]
    fn f2256_a_parameter_written_past_its_macro_waits_for_the_macro() {
        let mark = |slot| json!({"drum": null, "chain": 0, "slot": slot, "parameter": 0});
        for (id, events) in macro_events(json!([mark(None), mark(Some(0))])) {
            assert_eq!(events, [(id, 0.5625)]);
        }
        // Another place and another parameter do not count.
        let other = json!({"drum": 0, "chain": 0, "slot": null, "parameter": 0});
        let beside = json!({"drum": null, "chain": 0, "slot": 0, "parameter": 1});
        for (id, events) in macro_events(json!([other, beside])) {
            assert_eq!(events, [(id, 0.25), (id, 0.5625)]);
        }
    }

    /// What an instrument and an effect in a rack get when their macro starts at one value and
    /// then moves to another.
    fn macro_events(direct: Value) -> Vec<(u32, Vec<(u32, f32)>)> {
        const RATE: f64 = 48_000.0;
        let mut state = RackState::empty(RackKind::Instrument);
        state.chains.push(Chain::default());
        let doc = ProjectDocument::new()
            .with_manifest(json!({
                "formatVersion":39,
                "tracks":[{"type":1,"instrument":{"kind":3,"directParameters":direct}}]
            }))
            .unwrap();
        let owner = EffectId {
            node: NodeId::Track(0),
            slot: None,
        };
        let clock = Arc::new(HostedClock::prepare(&doc, RATE).unwrap());
        let mut inserts = HostedInserts::default();
        let mut sinks = vec![];
        for (device, id, param) in [
            (-1, PluginId::Vst3([10; 16]), 987),
            (0, PluginId::Vst3([11; 16]), 43),
        ] {
            let instrument = device == -1;
            let child = Child {
                plugin_id: id.to_string(),
                ..Default::default()
            };
            let target = if instrument {
                state.chains[0].instrument = child;
                Target::Instrument(HostedInstrumentAddress {
                    drum: None,
                    chain: 0,
                })
            } else {
                state.chains[0].effects.push(child);
                Target::Effect(HostedEffectAddress {
                    drum: None,
                    chain: 0,
                    slot: 0,
                })
            };
            state.mappings.push(MacroMapping {
                macro_index: 0,
                chain: 0,
                device,
                parameter: 0,
                min: 0.0,
                max: 1.0,
                curve: 1,
            });
            let mut sink = diagnostics::TraceSink::default();
            sink.plugin_info = Some(PluginInfo {
                descriptor: PluginDescriptor {
                    id,
                    name: "Synthetic".into(),
                    instrument,
                    vendor: None,
                    category: None,
                    version: 1,
                    sidechain: None,
                },
                instrument,
                sample_rate: RATE,
                latency_frames: 0,
                parameter_timing: ParameterTiming::BlockStart,
                supports_offline_info: false,
                parameters: vec![ParameterInfo {
                    id: param,
                    name: "Level".into(),
                    min: 0.0,
                    max: 1.0,
                    default: 1.0,
                }],
            });
            bind_realtime(
                &mut inserts,
                &doc,
                &clock,
                Binding {
                    insert: owner,
                    plugin: id,
                    rate: RATE,
                    latency: BLOCK_FRAMES,
                },
                target,
                Host::Trace(sink.clone()),
                None,
            )
            .unwrap();
            sinks.push((sink, param));
        }
        state.macro_values[0] = 0.5;
        let state = RackState::decode(RackKind::Instrument, &state.encode().unwrap()).unwrap();
        let mut rack = ndms_racks::InstrumentRack::prepare_with_hosted(
            &doc,
            &state,
            PrepareSpec {
                sample_rate: RATE,
                max_block: BLOCK_FRAMES,
            },
            &clock.tempo,
            Some(0),
            inserts.racks.remove(&owner).unwrap(),
        )
        .unwrap();
        let context = ProcessContext {
            start_frame: 0,
            beat: 0.0,
            bpm: 120.0,
            playing: true,
            beats_per_bar: 4.0,
            sidechain: None,
        };
        let mut output = [[0.0; 2]; BLOCK_FRAMES];
        rack.process(&mut output, &[], context);
        rack.set_macro(0, 0.75);
        rack.process(&mut output, &[], context);
        sinks
            .into_iter()
            .map(|(sink, id)| {
                let blocks = sink.parameters.lock().unwrap();
                let events = blocks.iter().flatten().map(|e| (e.id, e.value)).collect();
                (id, events)
            })
            .collect()
    }

    #[test]
    fn hosted_rack_macro_submits_saved_and_live_values_at_tile_boundaries() {
        const RATE: f64 = 48_000.0;
        let id = PluginId::Vst2(42);
        let mut state = RackState::empty(RackKind::Audio);
        state.chains.push(Chain {
            effects: vec![Child {
                plugin_id: id.to_string(),
                ..Child::default()
            }],
            ..Chain::default()
        });
        state.mappings.push(MacroMapping {
            macro_index: 0,
            chain: 0,
            device: 0,
            parameter: 0,
            min: 1.0,
            max: -0.5,
            curve: 1,
        });
        state.macro_values[0] = 0.5;
        let encoded = state.encode().unwrap();
        let state = RackState::decode(RackKind::Audio, &encoded).unwrap();
        let (doc, reference) = ProjectDocument::new().with_plugin_state(&encoded).unwrap();
        let doc = doc
            .with_manifest(json!({
                "formatVersion":39,
                "master":{
                    "devices":[{"builtinKind":5,"state":reference}],
                    "automation":[{"target":3,"deviceIndex":0,"chain":0,"slot":0,
                        "pluginParamId":"vst2-p123","points":[{"beat":0,"value":0.0}]}]
                }
            }))
            .unwrap();
        let owner = EffectId {
            node: NodeId::Master,
            slot: Some(0),
        };
        let address = HostedEffectAddress {
            drum: None,
            chain: 0,
            slot: 0,
        };
        let spec = PrepareSpec {
            sample_rate: RATE,
            max_block: BLOCK_FRAMES,
        };
        let clock = Arc::new(HostedClock::prepare(&doc, RATE).unwrap());
        let mut sink = diagnostics::TraceSink::default();
        sink.plugin_info = Some(PluginInfo {
            descriptor: PluginDescriptor {
                sidechain: None,
                id,
                name: "Synthetic effect".into(),
                vendor: None,
                category: None,
                instrument: false,
                version: 1,
            },
            sample_rate: RATE,
            latency_frames: 0,
            parameter_timing: ParameterTiming::BlockStart,
            supports_offline_info: false,
            instrument: false,
            parameters: vec![ParameterInfo {
                id: 0,
                name: "Synthetic gain".into(),
                min: 0.0,
                max: 1.0,
                default: 0.0,
            }],
        });
        let identity = Arc::new(());
        let bind = |host| {
            let mut inserts = HostedInserts::default();
            bind_realtime(
                &mut inserts,
                &doc,
                &clock,
                Binding {
                    insert: owner,
                    plugin: id,
                    rate: RATE,
                    latency: BLOCK_FRAMES,
                },
                Target::Effect(address),
                host,
                Some(identity.clone()),
            )
            .unwrap();
            inserts.racks.remove(&owner).unwrap().effects
        };
        let context = ProcessContext {
            start_frame: 0,
            beat: 0.0,
            bpm: 120.0,
            playing: true,
            beats_per_bar: 4.0,
            sidechain: None,
        };
        let mut rack =
            AudioRack::prepare_with_hosted(&state, spec, bind(Host::Trace(sink.clone()))).unwrap();
        rack.process(&mut [[1.0; 2]; BLOCK_FRAMES / 2], context);
        rack.set_parameter(0, 0.75);
        rack.set_parameter(0, 1.0);
        rack.set_parameter(0, f32::NAN);
        rack.process(&mut [[1.0; 2]; BLOCK_FRAMES / 2], context);
        rack.process(&mut [[1.0; 2]; BLOCK_FRAMES], context);
        rack.process(&mut [[1.0; 2]; BLOCK_FRAMES], context);
        rack.reset();
        rack.process(&mut [[1.0; 2]; BLOCK_FRAMES], context);
        rack.process(&mut [[1.0; 2]; BLOCK_FRAMES / 2], context);
        let mut edited = state.clone();
        edited.macro_values[0] = 0.25;
        let mut next = AudioRack::prepare_with_hosted(
            &edited,
            spec,
            bind(Host::Pending(Arc::new(sink.plugin_info.clone().unwrap()))),
        )
        .unwrap();
        assert!(next.can_attach_hosted_from(&rack));
        next.continue_hosted_from(&mut rack);
        next.process(&mut [[1.0; 2]; BLOCK_FRAMES / 2], context);
        next.process(&mut [[1.0; 2]; BLOCK_FRAMES], context);
        let blocks = sink.parameters.lock().unwrap();
        assert_eq!(blocks.len(), 6);
        let events = |block: usize| {
            blocks[block]
                .iter()
                .map(|event| (event.id, event.frame_offset, event.value))
                .collect::<Vec<_>>()
        };
        assert_eq!(events(0), [(0, 0, 0.625)]);
        assert_eq!(events(1), [(0, 0, 0.0)]);
        assert!(events(2).is_empty());
        assert_eq!(events(3), [(0, 0, 0.0)]);
        assert!(events(4).is_empty());
        assert_eq!(events(5), [(0, 0, 0.90625)]);
        drop(blocks);

        let mut invalid = state;
        invalid.mappings[0].parameter = 1;
        // A plug-in without that control plays, and its macro moves nothing (RackState.cpp:432).
        let rack = AudioRack::prepare_with_hosted(&invalid, spec, bind(Host::Trace(sink.clone())))
            .unwrap();
        assert_eq!(rack.skipped_macros().len(), 1);
        assert_eq!(rack.skipped_macros()[0].control, "Parameter 2");
        assert!(AudioRack::prepare(&invalid, spec).is_ok());
    }

    #[test]
    fn nested_effect_attach_keeps_existing_worker_and_rejects_foreign_continuation() {
        const RATE: u32 = 48_000;
        let id = PluginId::Vst2(42);
        let mut rack = RackState::empty(RackKind::Audio);
        rack.chains.push(Chain {
            effects: (0..2)
                .map(|_| Child {
                    plugin_id: id.to_string(),
                    ..Child::default()
                })
                .collect(),
            ..Chain::default()
        });
        let (doc, reference) = ProjectDocument::new()
            .with_plugin_state(&rack.encode().unwrap())
            .unwrap();
        let doc = doc
            .with_manifest(json!({
                "formatVersion":39,
                "tracks":[{
                    "type":1,"instrument":{"kind":18},
                    "midiClips":[{"startBeat":0,"lengthBeats":2,"active":true,
                        "notes":[{"pitch":60,"start":0,"length":1,"velocity":1.0}]}],
                    "devices":[{"builtinKind":5,"state":reference}]
                }]
            }))
            .unwrap();
        let owner = EffectId {
            node: NodeId::Track(0),
            slot: Some(0),
        };
        let first = HostedEffectAddress {
            drum: None,
            chain: 0,
            slot: 0,
        };
        let second = HostedEffectAddress { slot: 1, ..first };
        let identity = Arc::new(());
        let clock = Arc::new(HostedClock::prepare(&doc, f64::from(RATE)).unwrap());
        let old_worker = diagnostics::TraceSink::default();
        let new_worker = diagnostics::TraceSink::default();
        let trace = |worker, identity| {
            let mut processor = HostedProcessor::new(
                Host::Trace(worker),
                BLOCK_FRAMES,
                clock.clone(),
                automation::AutomationLanes::empty(f64::from(RATE)),
            )
            .unwrap();
            processor.identity = Some(identity);
            processor.midi = None;
            Box::new(RackPlugin {
                processor: Box::new(processor),
                identifier: id.to_string(),
                error: None,
                direct: Vec::new(),
            })
        };
        let prepare = |hosted| {
            Renderer::prepare_hosted(
                &doc,
                RATE,
                hosted,
                &Default::default(),
                StreamingPolicy::Memory,
                [],
            )
            .unwrap()
        };
        let mut previous_hosts = HostedInserts::default();
        previous_hosts
            .racks
            .entry(owner)
            .or_default()
            .effects
            .insert(first, trace(old_worker.clone(), identity.clone()));
        let mut previous = prepare(previous_hosts);
        let mut frames = [[0.0; 2]; BLOCK_FRAMES];
        previous.process(&mut frames);
        assert_eq!(old_worker.blocks().unwrap().len(), 1);

        let continuation = HostedContinuation {
            binding: Binding {
                insert: owner,
                plugin: id,
                rate: f64::from(RATE),
                latency: BLOCK_FRAMES,
            },
            rack: Some(Target::Effect(first)),
            info: Arc::new(PluginInfo {
                descriptor: PluginDescriptor {
                    sidechain: None,
                    id,
                    name: "Synthetic effect".into(),
                    vendor: None,
                    category: None,
                    instrument: false,
                    version: 1,
                },
                sample_rate: f64::from(RATE),
                latency_frames: 0,
                parameter_timing: ParameterTiming::SampleOffset,
                supports_offline_info: false,
                instrument: false,
                parameters: vec![],
            }),
            identity,
        };
        let attached = |continuation: HostedContinuation| {
            let mut hosts =
                HostedInserts::bind(&doc, f64::from(RATE), vec![continuation.prepare()]).unwrap();
            hosts
                .racks
                .entry(owner)
                .or_default()
                .effects
                .insert(second, trace(new_worker.clone(), Arc::new(())));
            prepare(hosts)
        };
        let mut foreign = attached(HostedContinuation {
            identity: Arc::new(()),
            ..continuation.clone()
        });
        assert!(!foreign.continue_hosted_attach_from(&mut previous, true));
        assert!(new_worker.blocks().unwrap().is_empty());

        let mut next = attached(continuation);
        assert!(next.continue_hosted_attach_from(&mut previous, true));
        assert_eq!(next.position(), BLOCK_FRAMES as u64);
        next.process(&mut frames);
        assert_eq!(old_worker.blocks().unwrap().len(), 2);
        assert_eq!(new_worker.blocks().unwrap().len(), 1);
    }
}
