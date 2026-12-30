// SPDX-License-Identifier: AGPL-3.0-only
//! The pitch wheel on a track's card. It writes the instrument's own `bend` control as it turns
//! and puts it back to the middle when it is let go (PerformWheel.cs:72-87).

use ndms_engine::LiveMidiEvent;
use ndms_midi::{MidiEvent, MidiEventKind};
use ndms_realtime::GraphStamp;

use super::*;
use crate::{
    devices_editor::{VoltBendPreview, consort, operator, pentad, volt},
    playback::DeviceMeters,
};

fn wheel(kind: i32) -> (Rig, Pos2) {
    let mut rig = Rig::new(kind, 900.0);
    if kind == consort::KIND {
        rig.click("Voice / Output");
    }
    let nodes = rig.frame(vec![]).0;
    let at = center(slider(&nodes));
    (rig, at)
}

/// Some cards also type the bend into a number of the same name.
fn slider(nodes: &[Node]) -> &Node {
    let mut wheels = nodes
        .iter()
        .filter(|node| node.label() == Some("Pitch bend") && node.role() == Role::Slider);
    wheels.next().unwrap()
}

#[test]
fn a_held_wheel_bends_the_instrument_of_its_track() {
    for kind in [
        AURORA,
        volt::KIND,
        BASS,
        operator::KIND,
        pentad::KIND,
        consort::KIND,
    ] {
        let (mut rig, at) = wheel(kind);
        let graph = |rig: &Rig| {
            let stamp = rig.session().stamp();
            GraphStamp {
                generation: stamp.generation,
                revision: stamp.revision,
            }
        };
        let play = |rig: &mut Rig, turn: Option<Pos2>| {
            let graph = graph(rig);
            let document = rig.session().document();
            let mut renderer = ndms_engine::Renderer::prepare(document, 48_000).unwrap();
            rig.panel.device_meters = DeviceMeters::observe(&mut renderer, graph).unwrap();
            let (mut control, mut audio) = ndms_realtime::connect(renderer, graph);
            control.play();
            let mut preview = VoltBendPreview::default();
            let mut position = 0.5;
            let mut sound = Vec::new();
            for step in 0..4 {
                let events = match (turn, step) {
                    (Some(at), 0) => button(at, true),
                    (Some(at), 2) => button(at, false),
                    _ => vec![],
                };
                let (nodes, edits) = rig.frame_then(events, |ctx, session| {
                    preview.update(ctx, Some(&mut control), Some(session), true);
                });
                assert!(edits.is_empty(), "kind {kind}: {edits:?}");
                let value = slider(&nodes).numeric_value().unwrap() / 16_384.0;
                if step == 1 {
                    position = value;
                } else if turn.is_some() && step == 3 {
                    assert_eq!(value, 0.5, "kind {kind} did not spring back");
                }
                if step < 2 {
                    let note = MidiEventKind::NoteOn {
                        note_id: step,
                        pitch: 57 + step as u8,
                        velocity: 0.8,
                    };
                    control
                        .enqueue_live_midi(
                            graph,
                            &[LiveMidiEvent::new(MidiEvent {
                                frame_offset: 0,
                                track: 0,
                                role: 0,
                                channel: 0,
                                kind: note,
                            })],
                        )
                        .unwrap();
                }
                let mut block = [[0.0; 2]; 2048];
                audio.process(&mut block);
                if step < 2 {
                    sound.extend(block);
                }
            }
            assert_eq!(control.delivered_controller(0, 128), None, "kind {kind}");
            (position, sound)
        };
        let (_, straight) = play(&mut rig, None);
        let (position, bent) = play(&mut rig, Some(at - egui::vec2(0., 14.)));
        assert!(position > 0.6, "kind {kind}: {position}");
        assert_ne!(bent, straight, "kind {kind}");
        rig.set("bend", position);
        let (_, authored) = play(&mut rig, None);
        assert_eq!(bent, authored, "kind {kind}");
    }
}

#[test]
fn a_turned_wheel_writes_its_lane_and_leaves_the_control_in_the_middle() {
    for kind in [operator::KIND, pentad::KIND, consort::KIND] {
        for stored in [0.5, 0.625] {
            let (mut rig, at) = wheel(kind);
            rig.set("bend", stored);
            let before = rig.session().document().manifest().clone();
            let up = at - egui::vec2(0., 14.);
            rig.record([
                (1.0, button(at, true)),
                (1.25, vec![Event::PointerMoved(up)]),
                (1.5, vec![Event::PointerMoved(at + egui::vec2(0., 14.))]),
                (1.75, button(up, false)),
            ]);
            let values = rig.lane("bend");
            let name = format!("kind {kind} at {stored}: {values:?}");
            assert!(values.iter().any(|value| *value > 0.6), "{name}");
            assert!(values.iter().any(|value| *value < 0.4), "{name}");
            assert_eq!(values.last(), Some(&0.5), "{name}");
            assert_eq!(rig.value("bend"), 0.5, "{name}");
            rig.undo();
            assert_eq!(rig.session().document().manifest(), &before, "{name}");
        }
    }
}
