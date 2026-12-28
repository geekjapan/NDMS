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
}
