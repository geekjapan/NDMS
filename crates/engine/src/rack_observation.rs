// SPDX-License-Identifier: AGPL-3.0-only

use ndms_racks::RackReadback;

use crate::{NodeId, Renderer, TrackSource, rack::TrackInstrument};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RackAddress {
    Instrument,
    Drum(usize),
    Audio(usize),
    Midi(usize),
}

pub struct RackObserver {
    pub node: NodeId,
    pub address: RackAddress,
    pub readback: RackReadback,
}

impl Renderer {
    /// Enables rack telemetry before publishing a prepared graph to audio.
    pub fn observe_racks(&mut self) -> Vec<RackObserver> {
        let mut observers = Vec::new();
        self.visit_racks(|observer| observers.push(observer));
        observers
    }

    /// Enables readback for instrument racks and their nested Drum Racks.
    pub fn observe_instrument_racks(&mut self) -> Vec<RackObserver> {
        let mut observers = Vec::new();
        for (track, source) in self.tracks.iter_mut().enumerate() {
            if let TrackSource::Instrument(source) = source {
                observe_instrument_rack(track, &mut source.instrument, &mut |observer| {
                    observers.push(observer);
                });
            }
        }
        observers
    }

    /// Enables readback when the renderer stays on the control thread.
    pub fn enable_rack_observation(&mut self) {
        self.visit_racks(|_| {});
    }

    pub fn rack_readback(&self, node: NodeId, address: RackAddress) -> Option<&RackReadback> {
        if let RackAddress::Audio(index) = address {
            return self.effects.rack_readback(node, index);
        }
        let NodeId::Track(track) = node else {
            return None;
        };
        let TrackSource::Instrument(source) = self.tracks.get(track)? else {
            return None;
        };
        match address {
            RackAddress::Instrument => source.instrument.rack(None)?.readback(),
            RackAddress::Drum(index) => source.instrument.rack(Some(index))?.readback(),
            RackAddress::Midi(index) => source.chain.rack_readback(index),
            RackAddress::Audio(_) => None,
        }
    }

    /// Mark the callback under which every observed rack measures its devices.
    pub(crate) fn measure_racks(&self, block: u32) {
        self.effects.measure_racks(block);
        for source in &self.tracks {
            let TrackSource::Instrument(source) = source else {
                continue;
            };
            source.chain.measure_racks(block);
            if let TrackInstrument::Rack(rack, _) = &source.instrument {
                if let Some(readback) = rack.readback() {
                    readback.measure(block);
                }
                rack.visit_nested_drums(|_, drum| {
                    if let Some(readback) = drum.readback() {
                        readback.measure(block);
                    }
                });
            }
        }
    }

    fn visit_racks(&mut self, mut register: impl FnMut(RackObserver)) {
        self.effects.observe_audio_racks(|node, index, readback| {
            register(RackObserver {
                node,
                address: RackAddress::Audio(index),
                readback,
            });
        });
        for (track, source) in self.tracks.iter_mut().enumerate() {
            let TrackSource::Instrument(source) = source else {
                continue;
            };
            let node = NodeId::Track(track);
            observe_instrument_rack(track, &mut source.instrument, &mut register);
            source.chain.observe_racks(|index, readback| {
                register(RackObserver {
                    node,
                    address: RackAddress::Midi(index),
                    readback,
                });
            });
        }
    }
}

fn observe_instrument_rack(
    track: usize,
    instrument: &mut TrackInstrument,
    register: &mut impl FnMut(RackObserver),
) {
    let TrackInstrument::Rack(rack, _) = instrument else {
        return;
    };
    let node = NodeId::Track(track);
    register(RackObserver {
        node,
        address: RackAddress::Instrument,
        readback: rack.observe(),
    });
    rack.observe_nested_drums(|chain, readback| {
        register(RackObserver {
            node,
            address: RackAddress::Drum(chain),
            readback,
        });
    });
}

#[cfg(test)]
mod tests {
    use ndms_project::ProjectDocument;
    use ndms_racks::{Chain, Child, EmbeddedSample, RackKind, RackState};
    use serde_json::json;

    use crate::{LiveMidiEvent, LiveMidiKind, MidiWireEvent};

    use super::*;

    #[test]
    fn observers_read_actual_audio_level_selector_and_post_effect_midi_activity() {
        let document = ProjectDocument::new();
        let mut instrument = RackState::empty(RackKind::Instrument);
        instrument.chains.push(Chain {
            instrument: Child {
                kind: 0,
                ..Child::default()
            },
            ..Chain::default()
        });
        instrument.chains.push(Chain {
            instrument: Child {
                kind: 1,
                ..Child::default()
            },
            sampler: Some(EmbeddedSample {
                root: 60,
                loop_enabled: false,
                channels: 1,
                frames: 4096,
                sample_rate: 48_000.0,
                samples: vec![0.25; 4096],
            }),
            ..Chain::default()
        });
        let (document, instrument) = document
            .with_plugin_state(&instrument.encode().unwrap())
            .unwrap();
        let mut midi = RackState::empty(RackKind::Midi);
        midi.chains.push(Chain::default());
        let (document, midi) = document.with_plugin_state(&midi.encode().unwrap()).unwrap();
        let mut audio = RackState::empty(RackKind::Audio);
        audio.mode = 2;
        audio.selector_follow = true;
        audio.chains.push(Chain::default());
        let (document, audio) = document
            .with_plugin_state(&audio.encode().unwrap())
            .unwrap();
        let document = document
            .with_manifest(json!({"formatVersion":39,"tracks":[{"type":1,
                "instrument":{"kind":3,"state":instrument},
                "midiEffects":[{"kind":6,"state":midi}],
                "devices":[{"builtinKind":5,"state":audio}]
            }]}))
            .unwrap();
        let mut renderer = Renderer::prepare(&document, 48_000).unwrap();
        let observed = renderer.observe_racks();
        assert_eq!(observed.len(), 3);
        let rack = |address| {
            &observed
                .iter()
                .find(|entry| entry.node == NodeId::Track(0) && entry.address == address)
                .unwrap()
                .readback
        };
        let instrument = rack(RackAddress::Instrument);
        let midi = rack(RackAddress::Midi(0));
        let audio = rack(RackAddress::Audio(0));
        assert_eq!(audio.selector(), 0.5);
        assert_eq!(midi.chain_level(0), Some(0.0));
        assert_eq!(instrument.chain_level(2), None);
        assert_eq!(instrument.sampler_position(1), Some(-1.0));

        renderer
            .queue_live_midi(&[LiveMidiEvent::new(MidiWireEvent {
                frame_offset: 0,
                track: 0,
                role: 0,
                channel: 0,
                kind: LiveMidiKind::NoteOn {
                    note_id: 1,
                    pitch: 60,
                    velocity: ndms_midi::normalized_velocity(103),
                },
            })])
            .unwrap();
        let mut frames = [[0.0; 2]; 64];
        renderer.process_live_preview(&mut frames, None);
        assert_eq!(midi.chain_level(0), Some(1.0));
        assert!(instrument.chain_level(0).unwrap() > 0.0);
        assert_eq!(instrument.sampler_position(0), Some(-1.0));
        assert!(instrument.sampler_position(1).unwrap() > 0.0);
        assert!(audio.chain_level(0).unwrap() > 0.0);
        assert!(audio.selector() > 0.0 && audio.selector() < 1.0);

        renderer.process_live_preview(&mut frames, None);
        assert_eq!(midi.chain_level(0), Some(0.85));
        renderer.seek(0);
        assert_eq!(midi.chain_level(0), Some(0.0));
        assert_eq!(instrument.chain_level(0), Some(0.0));
        assert_eq!(audio.chain_level(0), Some(0.0));
        assert_eq!(instrument.sampler_position(1), Some(-1.0));
    }

    #[test]
    fn strata_tempo_keeps_rack_voices_and_updates_replacement_readbacks() {
        use ndms_racks::Payload;

        let mut drum = RackState::empty(RackKind::Drum);
        drum.chains.push(Chain {
            trigger: 60,
            instrument: Child {
                kind: 1,
                ..Child::default()
            },
            sampler: Some(EmbeddedSample {
                root: 60,
                loop_enabled: false,
                channels: 1,
                frames: 4096,
                sample_rate: 48_000.0,
                samples: vec![0.25; 4096],
            }),
            ..Chain::default()
        });
        let mut instrument = RackState::empty(RackKind::Instrument);
        instrument.chains.push(drum.chains[0].clone());
        instrument.chains.push(Chain {
            instrument: Child {
                kind: 4,
                payload: Payload::Rack(Box::new(drum)),
                ..Child::default()
            },
            ..Chain::default()
        });
        let (document, state) = ProjectDocument::new()
            .with_plugin_state(&instrument.encode().unwrap())
            .unwrap();
        let prepare = |bpm| {
            let document = document
                .with_manifest(json!({
                    "formatVersion":39,"transport":{"bpm":bpm},"sceneCount":1,
                    "tracks":[{"type":1,
                        "instrument":{"kind":3,"state":state},
                        "devices":[{"builtinKind":15}],
                        "sessionSlots":[{"scene":0,"lengthBeats":2,"loop":true,
                            "notes":[{"pitch":60,"start":0,"length":1,"velocity":1}]}]
                    }]
                }))
                .unwrap();
            Renderer::prepare(&document, 48_000).unwrap()
        };
        let mut previous = prepare(120);
        let retired = previous.observe_instrument_racks();
        previous.queue_slot_immediate(0, 0).unwrap();
        let mut block = [[0.0; 2]; 128];
        previous.process(&mut block);
        let positions = [0, 1].map(|index| {
            let readback = &retired[index].readback;
            assert!(readback.chain_level(0).unwrap() > 0.0);
            let position = readback.sampler_position(0).unwrap();
            assert!(position > 0.0);
            position
        });

        let mut replacement = prepare(60);
        let active = replacement.observe_instrument_racks();
        assert_eq!(active[0].address, RackAddress::Instrument);
        assert_eq!(active[1].address, RackAddress::Drum(1));
        assert!(replacement.continue_strata_tempo_from(
            &mut previous,
            crate::EffectId {
                node: NodeId::Track(0),
                slot: Some(0)
            },
        ));
        replacement.process(&mut block);
        for ((active, retired), position) in active.iter().zip(&retired).zip(positions) {
            assert!(active.readback.chain_level(0).unwrap() > 0.0);
            assert!(active.readback.sampler_position(0).unwrap() > position);
            assert_eq!(retired.readback.sampler_position(0), Some(position));
        }
        assert!(active[0].readback.chain_level(1).unwrap() > 0.0);
    }

    #[test]
    fn strata_tempo_retimes_held_arpeggios_in_instrument_and_midi_racks() {
        let arp = Child {
            kind: 0,
            params: vec![5.0, 1.0],
            ..Child::default()
        };
        let mut instrument = RackState::empty(RackKind::Instrument);
        instrument.chains.push(Chain {
            instrument: Child {
                kind: 0,
                ..Child::default()
            },
            midi: vec![arp.clone()],
            ..Chain::default()
        });
        let mut midi = RackState::empty(RackKind::Midi);
        midi.chains.push(Chain {
            midi: vec![arp],
            ..Chain::default()
        });
        let (document, instrument) = ProjectDocument::new()
            .with_plugin_state(&instrument.encode().unwrap())
            .unwrap();
        let (document, midi) = document.with_plugin_state(&midi.encode().unwrap()).unwrap();
        let prepare = |bpm| {
            let slot = json!({"scene":0,"lengthBeats":2,"loop":true,
                "notes":[{"pitch":60,"start":0,"length":1,"velocity":1}]});
            let document = document
                .with_manifest(json!({
                    "formatVersion":39,"transport":{"bpm":bpm},"sceneCount":1,
                    "tracks":[
                        {"type":1,"instrument":{"kind":3,"state":instrument},
                            "devices":[{"builtinKind":15}],"sessionSlots":[slot]},
                        {"type":1,"instrument":{"kind":0},
                            "midiEffects":[{"kind":6,"state":midi}],"sessionSlots":[slot]}
                    ]
                }))
                .unwrap();
            Renderer::prepare(&document, 48_000).unwrap()
        };
        let step = |rack: &RackObserver| {
            let mut scope = [0.0; 5];
            assert_eq!(rack.readback.midi(0, 0).unwrap().scope(&mut scope), 5);
            assert_eq!(scope[2], 1.0, "the held note survived the handoff");
            scope[0]
        };

        let mut previous = prepare(120);
        let retired = previous.observe_racks();
        previous.queue_slot_immediate(0, 0).unwrap();
        previous.queue_slot_immediate(1, 0).unwrap();
        previous.process(&mut [[0.0; 2]; 1500]);
        assert_eq!(retired.iter().map(step).collect::<Vec<_>>(), [0.0; 2]);

        let mut replacement = prepare(60);
        let active = replacement.observe_racks();
        assert!(replacement.continue_strata_tempo_from(
            &mut previous,
            crate::EffectId {
                node: NodeId::Track(0),
                slot: Some(0)
            },
        ));
        // The playhead keeps its sample while the slot keeps its beat 0.0625: reference
        // Transport.h 47-59 and RenderSessionAndMonitor.cpp 222-247.
        assert_eq!(replacement.position(), 1500);
        replacement.process(&mut [[0.0; 2]; 4000]);
        assert_eq!(active.iter().map(step).collect::<Vec<_>>(), [0.0; 2]);
        replacement.process(&mut [[0.0; 2]; 5100]);
        assert_eq!(active.iter().map(step).collect::<Vec<_>>(), [1.0; 2]);
        assert_eq!(retired.iter().map(step).collect::<Vec<_>>(), [0.0; 2]);
    }
}
