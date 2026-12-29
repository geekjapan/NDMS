// SPDX-License-Identifier: AGPL-3.0-only

use ndms_engine::{
    EffectId, LiveMidiEvent, LiveMidiKind, MidiWireEvent, NodeId, RackAddress, Renderer,
};
use ndms_project::ProjectDocument;
use ndms_racks::{Chain, Child, Payload, RackKind, RackReadback, RackState};
use serde_json::{Value, json};

const RATE: u32 = 48_000;
const LOOP: usize = 1_000;

#[derive(Clone, Copy, Debug, PartialEq)]
enum Place {
    AudioRack,
    InstrumentRack,
    DrumRack,
    NestedDrumRack,
}

const PLACES: [Place; 4] = [
    Place::AudioRack,
    Place::InstrumentRack,
    Place::DrumRack,
    Place::NestedDrumRack,
];

impl Place {
    fn address(self) -> RackAddress {
        match self {
            Self::AudioRack => RackAddress::Audio(0),
            Self::InstrumentRack | Self::DrumRack => RackAddress::Instrument,
            Self::NestedDrumRack => RackAddress::Drum(0),
        }
    }

    fn effect(self) -> EffectId {
        EffectId {
            node: NodeId::Track(0),
            slot: (self == Self::AudioRack).then_some(0),
        }
    }

    /// A synth track with Strata in the rack chain, holding `state` when a loop was saved.
    fn project(
        self,
        bpm: u32,
        feedback: f32,
        state: &[u8],
        extra: Option<Value>,
    ) -> ProjectDocument {
        let synth = Child {
            kind: 0,
            ..Child::default()
        };
        let mut chain = Chain {
            trigger: 60,
            instrument: synth,
            effects: vec![Child {
                kind: 15,
                params: vec![feedback, 0.0, 1.0, 0.0],
                payload: Payload::Bytes(state.to_vec()),
                ..Child::default()
            }],
            ..Chain::default()
        };
        let kind = match self {
            Self::AudioRack => {
                chain.instrument = Child::default();
                RackKind::Audio
            }
            Self::InstrumentRack => RackKind::Instrument,
            Self::DrumRack | Self::NestedDrumRack => RackKind::Drum,
        };
        let mut rack = RackState::empty(kind);
        rack.chains.push(chain);
        if self == Self::NestedDrumRack {
            let mut outer = RackState::empty(RackKind::Instrument);
            outer.chains.push(Chain {
                instrument: Child {
                    kind: 4,
                    payload: Payload::Rack(Box::new(rack)),
                    ..Child::default()
                },
                ..Chain::default()
            });
            rack = outer;
        }
        let (doc, state) = ProjectDocument::new()
            .with_plugin_state(&rack.encode().unwrap())
            .unwrap();
        let mut track = json!({"type":1,"instrument":{"kind":0}});
        match self {
            Self::AudioRack => track["devices"] = json!([{"builtinKind":5,"state":state}]),
            Self::DrumRack => track["instrument"] = json!({"kind":4,"state":state}),
            _ => track["instrument"] = json!({"kind":3,"state":state}),
        }
        let tracks: Vec<_> = [track].into_iter().chain(extra).collect();
        doc.with_manifest(json!({
            "formatVersion":39, "transport":{"bpm":bpm}, "tracks":tracks
        }))
        .unwrap()
    }
}

struct Player {
    renderer: Renderer,
    rack: RackReadback,
}

impl Player {
    fn new(place: Place, doc: &ProjectDocument) -> Self {
        let mut renderer = Renderer::prepare(doc, RATE).unwrap();
        let rack = renderer
            .observe_racks()
            .into_iter()
            .find(|rack| rack.address == place.address())
            .unwrap()
            .readback;
        Self { renderer, rack }
    }

    fn note(&mut self, on: bool) {
        let kind = if on {
            LiveMidiKind::NoteOn {
                note_id: 1,
                pitch: 60,
                velocity: 1.0,
            }
        } else {
            LiveMidiKind::NoteOff {
                note_id: 1,
                pitch: 60,
                velocity: 0,
            }
        };
        self.renderer
            .queue_live_midi(&[LiveMidiEvent::new(MidiWireEvent {
                frame_offset: 0,
                track: 0,
                role: 0,
                channel: 0,
                kind,
            })])
            .unwrap();
    }

    fn action(&self, id: i32) {
        assert!(self.rack.effect_actions(0, 0).unwrap().enqueue(id, 0, 0.0));
    }

    /// Renders with the transport stopped.
    fn run(&mut self, frames: usize) -> Vec<[f32; 2]> {
        let mut pcm = vec![[0.0; 2]; frames];
        for block in pcm.chunks_mut(250) {
            self.renderer.process_live_preview(block, None);
        }
        pcm
    }

    fn saved(&self) -> Vec<u8> {
        self.rack
            .effect(0, 0)
            .unwrap()
            .read_strata_loop(1 << 20)
            .unwrap()
    }

    /// Records one played note while the transport is stopped, then lets the voice end.
    fn record(&mut self) -> Vec<u8> {
        self.note(true);
        self.run(500);
        self.action(0);
        self.run(LOOP);
        self.action(3);
        self.run(250);
        self.note(false);
        self.run(RATE as usize * 4);
        assert_eq!(self.run(250), vec![[0.0; 2]; 250]);
        self.saved()
    }
}

#[test]
fn a_rack_chain_loop_records_while_stopped_and_plays_through_edits() {
    for place in PLACES {
        let mut player = Player::new(place, &place.project(120, 100.0, &[], None));
        let state = player.record();
        assert_eq!(state.len(), 32 + LOOP * 8, "{place:?}");

        player.action(2);
        let first = player.run(LOOP);
        assert!(first.iter().any(|frame| *frame != [0.0; 2]), "{place:?}");
        assert_eq!(player.run(LOOP), first, "{place:?}");
        player.run(250);

        let edited = place.project(120, 50.0, &state, Some(json!({"type":0})));
        let mut next = Player::new(place, &edited);
        next.renderer.continue_loops_from(&mut player.renderer);
        assert_eq!(next.run(LOOP - 250), first[250..], "{place:?}");
        assert_eq!(next.saved(), state, "{place:?}");
        next.action(3);
        assert_eq!(next.run(250), vec![[0.0; 2]; 250], "{place:?}");

        // Another saved loop opens stopped, like a loaded project.
        next.action(2);
        next.run(250);
        let mut other = state.clone();
        other[20..24].copy_from_slice(&(-6.0_f32).to_le_bytes());
        let mut undone = Player::new(place, &place.project(120, 100.0, &other, None));
        undone.renderer.continue_loops_from(&mut next.renderer);
        assert_eq!(undone.run(250), vec![[0.0; 2]; 250], "{place:?}");
        assert_eq!(undone.saved(), other, "{place:?}");
    }
}

#[test]
fn the_tempo_of_a_rack_chains_first_loop_keeps_that_loop_playing() {
    for place in PLACES {
        let mut player = Player::new(place, &place.project(120, 100.0, &[], None));
        let state = player.record();
        player.action(2);
        let first = player.run(LOOP);
        let mut next = Player::new(place, &place.project(150, 100.0, &state, None));
        assert!(
            next.renderer
                .continue_strata_tempo_from(&mut player.renderer, place.effect()),
            "{place:?}"
        );
        next.renderer.continue_loops_from(&mut player.renderer);
        assert_eq!(next.run(LOOP), first, "{place:?}");
        assert_eq!(
            next.rack
                .effect(0, 0)
                .unwrap()
                .strata_status()
                .unwrap()
                .layers,
            1
        );
    }
}
