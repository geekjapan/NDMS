// SPDX-License-Identifier: AGPL-3.0-only

use super::*;
use ndms_engine::{LiveMidiEvent, LiveMidiKind, MidiWireEvent, Renderer};
use ndms_realtime::{GraphStamp, connect};

#[test]
fn only_the_open_tracks_live_key_and_matching_row_are_highlighted() {
    let (source, ctx) = fixture();
    let mut manifest = source.document().manifest().clone();
    manifest["tracks"][0]["instrument"] = json!({"kind":0});
    manifest["tracks"][1]["instrument"] = json!({"kind":0});
    manifest["tracks"][1]["midiClips"] = manifest["tracks"][0]["midiClips"].clone();
    let session = ProjectSession::new(source.document().with_manifest(manifest).unwrap());
    let assets = Assets::load(session.document(), &ctx);
    let song = Song::read(&session, &assets);
    let session_stamp = session.stamp();
    let graph = GraphStamp {
        generation: session_stamp.generation,
        revision: session_stamp.revision,
    };
    let (mut control, mut audio) = connect(
        Renderer::prepare(session.document(), 48_000).unwrap(),
        graph,
    );

    let mut editor = Editor::default();
    let mut tick = 0;
    let mut frame = |index: usize, pitches| {
        tick += 1;
        editor.pressed_pitches = pitches;
        let (output, commands) = edit_frame(
            &ctx,
            tick,
            &mut editor,
            &session,
            &song,
            &assets,
            Selection {
                track: session.track_id(index).unwrap(),
                clip: Some(0),
            },
            Vec::new(),
        );
        assert!(commands.is_empty());
        output
    };
    let highlights = |output: &egui::FullOutput| {
        let mut keys = Vec::new();
        let mut rows = Vec::new();
        for shape in &output.shapes {
            let Shape::Rect(rect) = &shape.shape else {
                continue;
            };
            if rect.rect.size() == vec2(PIANO_GUTTER - 1.0, PITCH_ROW - 1.0)
                && rect.fill == themed(AMBER)
            {
                keys.push(rect.rect);
            } else if rect.rect.height() == PITCH_ROW - 1.0
                && rect.rect.width() > PIANO_GUTTER
                && rect.fill == mix(role_color("KeyBlack", themed(WELL)), themed(AMBER), 0.19)
            {
                rows.push(rect.rect);
            }
        }
        (keys, rows)
    };
    let assert_rest = |output: &egui::FullOutput| {
        assert_eq!(highlights(output), (Vec::new(), Vec::new()));
        assert!(!output.shapes.iter().any(|shape| {
            matches!(&shape.shape, Shape::Text(text) if text.galley.text() == "C♯4")
        }));
    };
    assert_rest(&frame(0, control.pressed_pitches(graph, 0)));

    let wire = |kind| {
        LiveMidiEvent::new(MidiWireEvent {
            frame_offset: 0,
            track: 0,
            role: 0,
            channel: 0,
            kind,
        })
    };
    let press = wire(LiveMidiKind::NoteOn {
        note_id: 1,
        pitch: 61,
        velocity: 92.0 / 127.0,
    });
    control.enqueue_live_midi(graph, &[press]).unwrap();
    audio.process(&mut [[0.0; 2]; 128]);

    let assert_pressed = |output: &egui::FullOutput| {
        let (keys, rows) = highlights(output);
        let [key] = keys.as_slice() else {
            panic!("expected one highlighted key")
        };
        let [row] = rows.as_slice() else {
            panic!("expected one highlighted row")
        };
        assert_eq!(key.y_range(), row.y_range());
        assert_eq!(key.right() + 1.0, row.left());
        let label = output
            .shapes
            .iter()
            .find_map(|shape| match &shape.shape {
                Shape::Text(text) if text.galley.text() == "C♯4" => Some(text),
                _ => None,
            })
            .expect("pressed black key has a pitch label");
        assert!(key.contains(label.visual_bounding_rect().center()));
    };
    assert_pressed(&frame(0, control.pressed_pitches(graph, 0)));
    assert_rest(&frame(1, control.pressed_pitches(graph, 1)));
    assert_pressed(&frame(0, control.pressed_pitches(graph, 0)));

    let release = wire(LiveMidiKind::NoteOff {
        note_id: 1,
        pitch: 61,
        velocity: 0,
    });
    control.enqueue_live_midi(graph, &[release]).unwrap();
    audio.process(&mut [[0.0; 2]; 128]);
    assert_rest(&frame(0, control.pressed_pitches(graph, 0)));
    assert_eq!(session.stamp(), session_stamp);
    assert!(!session.can_undo());
}
