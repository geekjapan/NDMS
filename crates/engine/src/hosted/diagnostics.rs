// SPDX-License-Identifier: AGPL-3.0-only

use std::sync::{Arc, Mutex};

use ndms_plugins::{BLOCK_FRAMES, MidiEvent, PluginError};
use ndms_racks::{HostedInstrument, HostedInstrumentAddress};
use ndms_transport::TempoMap;

use super::{
    EffectId, Host, HostedClock, HostedInsertError, HostedInserts, HostedProcessor, NodeId,
    automation,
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
    let rate = f64::from(rate);
    let sink = TraceSink::default();
    let tempo =
        TempoMap::constant(120.0).map_err(|_| PluginError::InvalidRequest("diagnostic BPM"))?;
    let processor = HostedProcessor::new(
        Host::Trace(sink.clone()),
        BLOCK_FRAMES,
        Arc::new(HostedClock {
            tempo,
            meter: ndms_transport::MeterMap::default(),
            rate,
            loop_region: None,
            stopped_at: u64::MAX.into(),
            sample_phase: 0.into(),
        }),
        automation::AutomationLanes::empty(rate),
    )?;
    Ok((processor, sink))
}

pub(crate) fn instrument(rate: u32) -> Result<(HostedInserts, TraceSink), HostedInsertError> {
    let (processor, sink) = processor(rate)?;
    let mut inserts = HostedInserts::default();
    inserts.processors.insert(
        EffectId {
            node: NodeId::Track(0),
            slot: None,
        },
        processor,
    );
    Ok((inserts, sink))
}

struct TraceRackInstrument {
    identifier: &'static str,
    processor: HostedProcessor,
}

impl HostedInstrument for TraceRackInstrument {
    fn identifier(&self) -> &str {
        self.identifier
    }

    fn process(
        &mut self,
        output: &mut [[f32; 2]],
        events: &[ndms_midi::MidiEvent],
        context: ndms_effects::ProcessContext<'_>,
    ) {
        self.processor.process(output, context.start_frame, events);
    }

    fn latency_frames(&self) -> usize {
        self.processor.latency_frames()
    }

    fn reset(&mut self) {
        self.processor.reset();
    }
}

pub(crate) fn rack_instrument(
    rate: u32,
    identifier: &'static str,
    drum: Option<usize>,
) -> Result<(HostedInserts, TraceSink), HostedInsertError> {
    let (processor, sink) = processor(rate)?;
    let mut inserts = HostedInserts::default();
    let owner = EffectId {
        node: NodeId::Track(0),
        slot: None,
    };
    inserts.racks.entry(owner).or_default().instruments.insert(
        HostedInstrumentAddress { drum, chain: 0 },
        Box::new(TraceRackInstrument {
            identifier,
            processor,
        }),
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

#[cfg(test)]
mod tests {
    use super::*;
    use ndms_midi::{ArticulationAction, MidiEvent as Event, MidiEventKind};
    use ndms_plugins::wire::MAX_MIDI_EVENTS;

    fn event(frame_offset: u32, kind: MidiEventKind) -> Event {
        Event {
            frame_offset,
            track: 0,
            role: 0,
            channel: 0,
            kind,
        }
    }

    #[test]
    fn saturated_host_packet_defers_accepted_releases_and_drops_new_switches() {
        let (mut processor, sink) = processor(48_000).unwrap();
        let mut output = [[0.0; 2]; BLOCK_FRAMES];
        processor.process(
            &mut output,
            0,
            &[event(
                0,
                MidiEventKind::NoteOn {
                    note_id: 9,
                    pitch: 60,
                    velocity: ndms_midi::normalized_velocity(100),
                },
            )],
        );
        let mut saturated = vec![
            event(
                0,
                MidiEventKind::ControlChange {
                    controller: 74,
                    value: 10
                }
            );
            MAX_MIDI_EVENTS
        ];
        saturated.push(event(
            10,
            MidiEventKind::ArticulationAction(ArticulationAction::KeyOn {
                note_id: 6,
                pitch: 24,
                velocity: 100,
            }),
        ));
        saturated.push(event(
            12,
            MidiEventKind::NoteOff {
                note_id: 9,
                pitch: 60,
                velocity: 0,
            },
        ));
        processor.process(&mut output, 64, &saturated);
        assert!(processor.dropped_events);
        processor.process(
            &mut output,
            128,
            &[
                event(
                    0,
                    MidiEventKind::ArticulationAction(ArticulationAction::KeyOff {
                        note_id: 6,
                        pitch: 24,
                    }),
                ),
                event(
                    0,
                    MidiEventKind::NoteOn {
                        note_id: 10,
                        pitch: 62,
                        velocity: ndms_midi::normalized_velocity(100),
                    },
                ),
            ],
        );
        let packets = sink.blocks().unwrap();
        assert_eq!(packets[1].len(), MAX_MIDI_EVENTS);
        assert!(
            packets[2]
                .iter()
                .map(|event| (event.frame_offset, event.data))
                .eq([(0, [0x80, 60, 0]), (0, [0x90, 62, 100])])
        );
    }
}
