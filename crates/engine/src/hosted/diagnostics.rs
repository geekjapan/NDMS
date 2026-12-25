// SPDX-License-Identifier: AGPL-3.0-only

use std::sync::{Arc, Mutex};

use ndms_plugins::{BLOCK_FRAMES, MidiEvent, PluginError};
use ndms_transport::TempoMap;

use super::{
    EffectId, Host, HostedInsertError, HostedInserts, HostedProcessor, NodeId, automation,
};

#[derive(Clone, Default)]
pub(crate) struct TraceSink(Arc<Mutex<Vec<Vec<MidiEvent>>>>);

impl TraceSink {
    pub(super) fn submit(&self, messages: &[MidiEvent]) {
        if let Ok(mut blocks) = self.0.lock() {
            blocks.push(messages.to_vec());
        }
    }

    pub(crate) fn blocks(&self) -> Option<Vec<Vec<MidiEvent>>> {
        Some(self.0.lock().ok()?.clone())
    }
}

fn processor(rate: u32) -> Result<(HostedProcessor, TraceSink), HostedInsertError> {
    let sink = TraceSink::default();
    let tempo =
        TempoMap::constant(120.0).map_err(|_| PluginError::InvalidRequest("diagnostic BPM"))?;
    let processor = HostedProcessor::new(
        Host::Trace(sink.clone()),
        BLOCK_FRAMES,
        Arc::new(tempo),
        automation::AutomationLanes::empty(rate),
    )?;
    Ok((processor, sink))
}

pub(crate) fn instrument(rate: u32) -> Result<(HostedInserts, TraceSink), HostedInsertError> {
    let (processor, sink) = processor(rate)?;
    let mut inserts = HostedInserts::default();
    inserts.0.insert(
        EffectId {
            node: NodeId::Track(0),
            slot: None,
        },
        processor,
    );
    Ok((inserts, sink))
}

pub(crate) fn trailing_release(events: &[ndms_midi::MidiEvent]) -> bool {
    let Ok((mut processor, sink)) = processor(48_000) else {
        return false;
    };
    processor.process(&mut [[0.0; 2]; BLOCK_FRAMES], 0, events);
    sink.blocks().is_some_and(|blocks| {
        blocks.len() == 1 && blocks[0].len() == 1 && blocks[0][0].data == [0x90, 60, 127]
    }) && processor.midi.as_deref().is_some_and(|midi| {
        let pending = midi.messages();
        pending.len() == 1 && pending[0].frame_offset == 0 && pending[0].data == [0x80, 60, 0]
    })
}
