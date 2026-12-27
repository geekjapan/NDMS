// SPDX-License-Identifier: AGPL-3.0-only

use ndms_effects::ProcessContext;
use ndms_racks::{
    HostedEffect, HostedEffectAddress, HostedInstrument, HostedInstrumentAddress, RackHosts,
};
use serde_json::Value;

use super::*;

#[derive(Clone, Copy)]
pub(super) enum Target {
    Effect(HostedEffectAddress),
    Instrument(HostedInstrumentAddress),
}

impl Target {
    pub(super) fn is_instrument(self) -> bool {
        matches!(self, Self::Instrument(_))
    }

    fn owns_lane(self, owner: EffectId, lane: &Value) -> bool {
        let (drum, chain, slot) = match self {
            Self::Effect(address) => (address.drum, address.chain, Some(address.slot)),
            Self::Instrument(address) => (address.drum, address.chain, None),
        };
        // Authored lanes have a single chain index.
        drum.is_none()
            && lane["target"].as_i64() == Some(3)
            && lane_index(&lane["deviceIndex"]) == Some(owner.slot.map_or(-1, |slot| slot as i64))
            && lane["chain"].as_u64() == Some(chain as u64)
            && lane_index(&lane["slot"]) == Some(slot.map_or(-1, |slot| slot as i64))
    }
}

fn lane_index(value: &Value) -> Option<i64> {
    value.as_i64().or_else(|| value.is_null().then_some(-1))
}

pub(super) fn bind_realtime(
    inserts: &mut HostedInserts,
    document: &ProjectDocument,
    rate: f64,
    clock: &Arc<HostedClock>,
    binding: Binding,
    target: Target,
    host: Host,
) -> Result<(), HostedInsertError> {
    let owner = binding.insert;
    let row = owner_row(document.manifest(), owner.node);
    if binding.rate != rate {
        return Err(HostedInsertError::SampleRate {
            insert: owner,
            actual: binding.rate,
            expected: rate,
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
    let lanes = row["automation"]
        .as_array()
        .into_iter()
        .flatten()
        .filter(|lane| {
            target.owns_lane(owner, lane) && lane["suppressRead"].as_bool() != Some(true)
        })
        .map(|lane| {
            let mut lane = lane.clone();
            for key in ["deviceIndex", "chain", "slot"] {
                lane[key] = Value::Null;
            }
            lane
        })
        .collect::<Vec<_>>();
    let automation = automation::AutomationLanes::bind(
        &serde_json::json!({"automation": lanes}),
        None,
        info,
        &clock.tempo,
    )
    .ok_or(HostedInsertError::UnsupportedRouting(owner))?;
    let identifier = binding.plugin.to_string();
    let rack = inserts.racks.entry(owner).or_default();
    let plugin = Box::new(RackPlugin {
        processor: HostedProcessor::new(host, binding.latency, clock.clone(), automation)?,
        identifier,
        error: None,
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

pub(super) fn strip_automation(
    racks: &HashMap<EffectId, RackHosts>,
    manifest: &Value,
    projection: &mut Option<Value>,
) {
    for (&owner, rack) in racks {
        let owns_lane = |lane: &Value| {
            rack.effects.iter().any(|(&address, host)| {
                host.telemetry().inserts != 0 && Target::Effect(address).owns_lane(owner, lane)
            }) || rack.instruments.iter().any(|(&address, host)| {
                host.telemetry().inserts != 0 && Target::Instrument(address).owns_lane(owner, lane)
            })
        };
        if owner_row(manifest, owner.node)["automation"]
            .as_array()
            .is_some_and(|lanes| lanes.iter().any(&owns_lane))
        {
            let projection = projection.get_or_insert_with(|| manifest.clone());
            let row = match owner.node {
                NodeId::Track(track) => &mut projection["tracks"][track],
                NodeId::Master => &mut projection["master"],
            };
            if let Some(lanes) = row["automation"].as_array_mut() {
                lanes.retain(|lane| !owns_lane(lane));
            }
        }
    }
}

fn owner_row(manifest: &Value, node: NodeId) -> &Value {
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
        let bucket = &mut inserts.racks.entry(owner).or_default().effects;
        let std::collections::btree_map::Entry::Vacant(binding) = bucket.entry(address) else {
            return Err(HostedInsertError::Duplicate(owner).into());
        };
        binding.insert(Box::new(make_processor(
            owner,
            rate,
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
        let bucket = &mut inserts.racks.entry(owner).or_default().instruments;
        let std::collections::btree_map::Entry::Vacant(binding) = bucket.entry(address) else {
            return Err(HostedInsertError::Duplicate(owner).into());
        };
        binding.insert(Box::new(make_processor(
            owner,
            rate,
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
    rate: f64,
    mut host: PluginHost,
    clock: &Arc<HostedClock>,
    error: &RackFault,
    offline_mode: bool,
) -> Result<RackPlugin, HostedInsertError> {
    let info = host.info();
    if rate != info.sample_rate {
        return Err(HostedInsertError::SampleRate {
            insert: owner,
            actual: info.sample_rate,
            expected: rate,
        });
    }
    let identifier = info.descriptor.id.to_string();
    let automation =
        automation::AutomationLanes::bind(&serde_json::Value::Null, None, info, &clock.tempo)
            .ok_or(HostedInsertError::InvalidBinding(owner))?;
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
        processor,
        identifier,
        error: Some(error.clone()),
    })
}

struct RackPlugin {
    processor: HostedProcessor,
    identifier: String,
    error: Option<RackFault>,
}

impl RackPlugin {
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
    fn identifier(&self) -> &str {
        &self.identifier
    }

    fn process(&mut self, frames: &mut [Frame], context: ProcessContext<'_>) {
        self.processor.process(frames, context.start_frame, &[]);
        self.capture_error();
    }

    fn latency_frames(&self) -> usize {
        self.processor.latency_frames()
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
    fn identifier(&self) -> &str {
        &self.identifier
    }

    fn process(&mut self, frames: &mut [Frame], events: &[MidiEvent], context: ProcessContext<'_>) {
        self.processor.process(frames, context.start_frame, events);
        self.capture_error();
    }

    fn latency_frames(&self) -> usize {
        self.processor.latency_frames()
    }

    fn reset(&mut self) {
        self.processor.reset();
        self.capture_error();
    }

    fn telemetry(&self) -> HostedTelemetry {
        self.processor.telemetry()
    }
}
