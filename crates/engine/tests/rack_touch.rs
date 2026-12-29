// SPDX-License-Identifier: AGPL-3.0-only
//! A value held in the editor must play like a project saved with that value,
//! wherever the device, the rack or the Rhythm voice sits in the graph.

use ndms_engine::{EffectTarget, NodeId, RackAddress, RackControl, Renderer};
use ndms_instruments::with_parameter_value;
use ndms_project::ProjectDocument;
use ndms_racks::{Chain, Child, MacroMapping, Payload, RackKind, RackState};
use serde_json::{Value, json};

#[path = "../../instruments/tests/rhythm/allocator.rs"]
mod allocator;

const BLOCK: usize = 128;

fn child(kind: i32) -> Child {
    Child {
        kind,
        ..Child::default()
    }
}

/// Hold the first rack macro over chain gain, except in MIDI racks, where it drives a device.
fn mapped(kind: RackKind, chain: Chain) -> RackState {
    let midi = kind == RackKind::Midi;
    let mut rack = RackState::empty(kind);
    rack.chains = vec![chain];
    rack.mappings = vec![MacroMapping {
        macro_index: 0,
        chain: 0,
        device: if midi { -1000 } else { -2 },
        parameter: 0,
        min: 0.5,
        max: 2.,
        curve: 0,
    }];
    rack
}

fn keys() -> RackState {
    mapped(
        RackKind::Instrument,
        Chain {
            instrument: child(0),
            midi: vec![child(4)],
            ..Chain::default()
        },
    )
}

fn nested() -> RackState {
    let drum = mapped(
        RackKind::Drum,
        Chain {
            trigger: 60,
            instrument: child(0),
            ..Chain::default()
        },
    );
    let mut outer = RackState::empty(RackKind::Instrument);
    outer.chains = vec![Chain {
        instrument: Child {
            kind: 4,
            payload: Payload::Rack(Box::new(drum)),
            ..Child::default()
        },
        ..Chain::default()
    }];
    outer
}

fn audio() -> RackState {
    mapped(
        RackKind::Audio,
        Chain {
            effects: vec![child(4)],
            ..Chain::default()
        },
    )
}

fn midi() -> RackState {
    mapped(
        RackKind::Midi,
        Chain {
            midi: vec![child(4)],
            ..Chain::default()
        },
    )
}

fn synth(parameter: usize, value: f32) -> Payload {
    Payload::Bytes(with_parameter_value(0, None, parameter, value).unwrap())
}

/// One synth or Rhythm track, with the racks under test placed around it.
#[derive(Clone)]
struct Song {
    instrument: (i32, Vec<u8>),
    midi: Option<RackState>,
    /// Parameters of one MIDI Velocity device in front of the instrument.
    velocity: Option<Value>,
    insert: Option<RackState>,
    master: Option<RackState>,
    lanes: Value,
}

impl Song {
    fn rack(state: &RackState) -> Self {
        Self::plain(3, state.encode().unwrap())
    }

    fn plain(kind: i32, state: Vec<u8>) -> Self {
        Self {
            instrument: (kind, state),
            midi: None,
            velocity: None,
            insert: None,
            master: None,
            lanes: json!([]),
        }
    }

    fn prepare(&self) -> Renderer {
        let mut doc = ProjectDocument::new();
        let mut store = |bytes: &[u8]| {
            let (next, path) = doc.with_plugin_state(bytes).unwrap();
            doc = next;
            path
        };
        let mut instrument = json!({"kind": self.instrument.0});
        if !self.instrument.1.is_empty() {
            instrument["state"] = json!(store(&self.instrument.1));
        }
        let mut racks = |rack: &Option<RackState>, key: &str, kind: i32| -> Value {
            rack.iter()
                .map(|rack| json!({key: kind, "state": store(&rack.encode().unwrap())}))
                .collect()
        };
        let mut midi = racks(&self.midi, "kind", 6);
        if let Some(params) = &self.velocity {
            // A bypassed device in front keeps its place in the chain.
            midi = json!([{"kind":2,"bypassed":true},{"kind":4,"params":params}]);
        }
        let insert = racks(&self.insert, "builtinKind", 5);
        let master = racks(&self.master, "builtinKind", 5);
        let notes: Vec<_> = [60, 36]
            .map(|pitch| json!({"pitch":pitch,"velocity":0.7,"start":0,"length":4}))
            .into();
        let doc = doc
            .with_manifest(
                json!({"formatVersion":39,"master":{"devices":master},"tracks":[{
                "type":1,"instrument":instrument,"midiEffects":midi,"devices":insert,
                "automation":self.lanes,
                "midiClips":[{"startBeat":0,"lengthBeats":8,"notes":notes}]}]}),
            )
            .unwrap();
        Renderer::prepare(&doc, 48_000).unwrap()
    }
}

fn render(renderer: &mut Renderer, blocks: usize) -> Vec<[f32; 2]> {
    let mut output = vec![[0.; 2]; blocks * BLOCK];
    allocator::assert_no_heap(|| {
        for block in output.chunks_mut(BLOCK) {
            renderer.process(block);
        }
    });
    output
}

fn check(name: &str, song: &Song, saved: &Song, target: EffectTarget, parameter: u32, value: f32) {
    let mut live = song.prepare();
    let index = live
        .effect_parameter_previews()
        .position(|(id, index, range)| id == target && index == parameter && range.contains(&value))
        .unwrap_or_else(|| panic!("{name}: {target:?} {parameter} is not offered"));
    let mut original = song.prepare();
    allocator::assert_no_heap(|| live.set_effect_parameter_preview(index, Some(value)));
    let held = render(&mut live, 40);
    assert_eq!(held, render(&mut saved.prepare(), 40), "{name}");
    let untouched = render(&mut original, 40);
    assert_ne!(held, untouched, "{name}: the held value made no difference");

    // Outgoing graphs are cleared before their voices move to the next one.
    let mut cleared = song.prepare();
    cleared.set_effect_parameter_preview(index, Some(value));
    allocator::assert_no_heap(|| cleared.clear_effect_parameter_previews());
    assert_eq!(render(&mut cleared, 40), untouched, "{name}");
}

fn control(node: NodeId, rack: RackAddress, control: RackControl) -> EffectTarget {
    EffectTarget::RackControl {
        node,
        rack,
        control,
    }
}

#[test]
fn held_controls_reach_racks_at_every_place_in_the_graph() {
    let track = NodeId::Track(0);
    for (name, state, address) in [
        ("instrument", keys(), RackAddress::Instrument),
        ("nested drum", nested(), RackAddress::Drum(0)),
    ] {
        let edited = |edit: &dyn Fn(&mut RackState)| {
            let mut state = state.clone();
            match address {
                RackAddress::Drum(chain) => {
                    let Payload::Rack(drum) = &mut state.chains[chain].instrument.payload else {
                        unreachable!()
                    };
                    edit(drum);
                }
                _ => edit(&mut state),
            }
            Song::rack(&state)
        };
        let song = Song::rack(&state);
        let check = |id, parameter, value, saved: Song| {
            let target = control(track, address, id);
            check(name, &song, &saved, target, parameter, value);
        };
        check(
            RackControl::Macro,
            0,
            0.8,
            edited(&|rack| rack.macro_values[0] = 0.8),
        );
        check(
            RackControl::Pan(0),
            0,
            -0.6,
            edited(&|rack| rack.chains[0].pan = -0.6),
        );
        check(
            RackControl::Instrument(0),
            1,
            0.9,
            edited(&|rack| rack.chains[0].instrument.payload = synth(1, 0.9)),
        );
        if address == RackAddress::Instrument {
            check(
                RackControl::Midi { chain: 0, slot: 0 },
                0,
                0.4,
                edited(&|rack| rack.chains[0].midi[0].params = vec![0.4]),
            );
        }
    }

    let leaf = Song::plain(0, Vec::new());
    for (name, node, address, state) in [
        ("track insert", track, RackAddress::Audio(0), audio()),
        (
            "Master insert",
            NodeId::Master,
            RackAddress::Audio(0),
            audio(),
        ),
        ("MIDI rack", track, RackAddress::Midi(0), midi()),
    ] {
        let place = |state: RackState| {
            let mut song = leaf.clone();
            match (address, node) {
                (RackAddress::Midi(_), _) => song.midi = Some(state),
                (_, NodeId::Master) => song.master = Some(state),
                _ => song.insert = Some(state),
            }
            song
        };
        let mut saved = state.clone();
        saved.macro_values[0] = 0.9;
        check(
            name,
            &place(state),
            &place(saved),
            control(node, address, RackControl::Macro),
            0,
            0.9,
        );
    }
}

/// Synth's cutoff, both axes of the Flux vector pad and the Keys hardness.
#[test]
fn a_held_instrument_control_plays_like_the_saved_instrument() {
    let target = EffectTarget::Instrument { track: 0 };
    let index = |kind, id| {
        let known = ndms_instruments::REGISTRATIONS
            .iter()
            .find(|entry| entry.kind == kind)
            .unwrap();
        known.parameters.iter().position(|p| p.id == id).unwrap()
    };
    for (kind, id, value) in [
        (0, "cutoff", 0.2),
        (11, "vecx", 0.9),
        (11, "vecy", 0.9),
        (16, "hard", 0.95),
    ] {
        let parameter = index(kind, id);
        let state = |value| with_parameter_value(kind, None, parameter, value).unwrap();
        check(
            id,
            &Song::plain(kind, state(0.6)),
            &Song::plain(kind, state(value)),
            target,
            parameter as u32,
            value,
        );
    }
}

#[test]
fn a_held_midi_effect_control_plays_like_the_saved_device() {
    let song = |drive: f32| Song {
        velocity: Some(json!([drive])),
        ..Song::plain(0, Vec::new())
    };
    let target = EffectTarget::Midi { track: 0, slot: 1 };
    check("velocity", &song(1.), &song(4.), target, 0, 4.);
}

/// A lane goes on under the hold and is heard again after release.
#[test]
fn a_released_instrument_control_returns_to_its_lane() {
    let mut song = Song::plain(0, Vec::new());
    song.lanes = json!([{"target":3,"pluginParamId":"cutoff",
        "points":[{"beat":0.,"value":0.1},{"beat":1.,"value":1.}]}]);
    let mut live = song.prepare();
    let mut lane = song.prepare();
    let target = EffectTarget::Instrument { track: 0 };
    let index = live
        .effect_parameter_previews()
        .position(|(id, parameter, _)| id == target && parameter == 5)
        .unwrap();
    assert_eq!(render(&mut live, 20), render(&mut lane, 20));
    live.set_effect_parameter_preview(index, Some(0.));
    assert_ne!(render(&mut live, 30), render(&mut lane, 30));
    live.set_effect_parameter_preview(index, None);
    // The filter needs a moment to forget the held value.
    render(&mut live, 200);
    render(&mut lane, 200);
    let (live, lane) = (render(&mut live, 20), render(&mut lane, 20));
    for (live, lane) in live.iter().flatten().zip(lane.iter().flatten()) {
        assert!((live - lane).abs() < 1e-4, "{live} {lane}");
    }
}

/// Kick with one Utility insert, whose first parameter is its gain.
fn kick(gain: f32) -> Vec<u8> {
    let mut kit = with_parameter_value(12, None, 1, 0.6).unwrap();
    // Clear the steps, so only the clip's note sounds.
    kit[4 + 95 * 4 + 4..].fill(0);
    kit.extend(b"RFX1");
    kit.push(1);
    kit.extend(4_u32.to_le_bytes());
    kit.extend([0, 1, 0, 0, 0]);
    kit.extend(gain.to_le_bytes());
    kit.extend([0; 7 + 4]);
    kit
}

#[test]
fn a_held_rhythm_voice_insert_plays_like_the_saved_kit() {
    check(
        "kick insert",
        &Song::plain(12, kick(1.)),
        &Song::plain(12, kick(0.3)),
        EffectTarget::RhythmVoice {
            track: 0,
            voice: 0,
            slot: 0,
        },
        0,
        0.3,
    );
}

/// The lane goes on moving under the hold and is heard again after release.
#[test]
fn a_released_macro_returns_to_its_lane() {
    let mut song = Song::rack(&keys());
    song.lanes = json!([{"target":3,"pluginParamId":"macro1",
        "points":[{"beat":0.,"value":0.1},{"beat":1.,"value":1.}]}]);
    let mut live = song.prepare();
    let mut lane = song.prepare();
    let mut saved = keys();
    saved.macro_values[0] = 0.8;
    let mut held = Song::rack(&saved).prepare();
    let target = control(
        NodeId::Track(0),
        RackAddress::Instrument,
        RackControl::Macro,
    );
    let index = live
        .effect_parameter_previews()
        .position(|(id, parameter, _)| id == target && parameter == 0)
        .unwrap();
    for (hold, blocks) in [(None, 20), (Some(0.8), 30), (None, 60)] {
        live.set_effect_parameter_preview(index, hold);
        let actual = render(&mut live, blocks);
        let lane = render(&mut lane, blocks);
        let held = render(&mut held, blocks);
        assert_eq!(actual, if hold.is_some() { held } else { lane }, "{hold:?}");
    }
}
