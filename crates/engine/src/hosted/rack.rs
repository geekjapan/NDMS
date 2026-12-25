// SPDX-License-Identifier: AGPL-3.0-only

use ndms_effects::ProcessContext;
use ndms_racks::{HostedEffect, HostedEffectAddress, HostedInstrument, HostedInstrumentAddress};

use super::*;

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
    rate: u32,
    effects: Vec<PreparedOfflineRackEffect>,
    instruments: Vec<PreparedOfflineRackInstrument>,
) -> Result<Option<RackFault>, RenderError> {
    if effects.is_empty() && instruments.is_empty() {
        return Ok(None);
    }
    let error = Arc::new(Mutex::new(None));
    let tempo = Arc::new(TempoMap::from_manifest(document.manifest())?);
    for PreparedOfflineRackEffect {
        owner,
        address,
        host,
    } in effects
    {
        let bucket = &mut inserts.1.entry(owner).or_default().effects;
        let std::collections::btree_map::Entry::Vacant(binding) = bucket.entry(address) else {
            return Err(HostedInsertError::Duplicate(owner).into());
        };
        binding.insert(Box::new(make_processor(owner, rate, host, &tempo, &error)?));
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
        let bucket = &mut inserts.1.entry(owner).or_default().instruments;
        let std::collections::btree_map::Entry::Vacant(binding) = bucket.entry(address) else {
            return Err(HostedInsertError::Duplicate(owner).into());
        };
        binding.insert(Box::new(make_processor(owner, rate, host, &tempo, &error)?));
    }
    Ok(Some(error))
}

fn make_processor(
    owner: EffectId,
    rate: u32,
    mut host: PluginHost,
    tempo: &Arc<TempoMap>,
    error: &RackFault,
) -> Result<OfflineRackPlugin, HostedInsertError> {
    let info = host.info();
    if rate != info.sample_rate {
        return Err(HostedInsertError::SampleRate {
            insert: owner,
            actual: info.sample_rate,
            expected: rate,
        });
    }
    let identifier = info.descriptor.id.to_string();
    let automation = automation::AutomationLanes::bind(&serde_json::Value::Null, None, info, tempo)
        .ok_or(HostedInsertError::InvalidBinding(owner))?;
    let latency = (info.latency_frames as usize)
        .checked_add(BLOCK_FRAMES)
        .ok_or(HostedInsertError::Latency)?;
    match host.set_offline(true) {
        Ok(()) => {}
        Err(PluginError::Rejected(message))
            if message == "Audio Unit does not expose an offline-mode switch" => {}
        Err(error) => return Err(HostedInsertError::Plugin(error)),
    }
    let processor = HostedProcessor::new(
        Host::Offline(Box::new(OfflineHost {
            host,
            output: None,
            error: None,
            failed: false,
        })),
        latency,
        tempo.clone(),
        automation,
    )?;
    Ok(OfflineRackPlugin {
        processor,
        identifier,
        error: error.clone(),
    })
}

struct OfflineRackPlugin {
    processor: HostedProcessor,
    identifier: String,
    error: RackFault,
}

impl OfflineRackPlugin {
    fn capture_error(&mut self) {
        if let Some(error) = self.processor.take_error()
            && let Ok(mut shared) = self.error.lock()
            && shared.is_none()
        {
            *shared = Some(error);
        }
    }
}

impl HostedEffect for OfflineRackPlugin {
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
}

impl HostedInstrument for OfflineRackPlugin {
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
}
