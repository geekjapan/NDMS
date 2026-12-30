// SPDX-License-Identifier: AGPL-3.0-only

use super::*;
use ndms_midi::{ExpressionDimension, MidiEventKind, MidiTimeline};

fn bend_events(roll: &Roll, pitch: u8) -> Vec<(u32, f32)> {
    let tempo = roll.session.playback_tempo().unwrap();
    let timeline = MidiTimeline::prepare(roll.session.document(), &tempo, 48_000).unwrap();
    let mut bends = Vec::new();
    timeline.arrangement_events(0, 48_000, |event| {
        if let MidiEventKind::Expression {
            pitch: key,
            dimension: ExpressionDimension::Pitch,
            value,
            ..
        } = event.kind
            && key == pitch
        {
            bends.push((event.frame_offset, value));
        }
    });
    bends
}

#[test]
fn note_inspector_generates_playable_vibrato_and_undoes_one_linked_selection() {
    let mut roll = Roll::with_chord(true);
    let before = roll.session.document().manifest().clone();
    let original_bend = bend_events(&roll, 60);
    assert!(bend_events(&roll, 64).is_empty());
    assert!(roll.click(roll.at(0.875, 60), Modifiers::NONE).is_empty());
    assert!(roll.click(roll.at(0.875, 64), Modifiers::SHIFT).is_empty());
    assert!(roll.control("Pitch expression").1.is_empty());
    let commands = roll.control("Generate vibrato").1;
    roll.apply(&commands);

    let generated = bend_events(&roll, 64);
    assert!(generated.iter().any(|(_, bend)| *bend > 0.20));
    assert!(generated.iter().any(|(_, bend)| *bend < -0.20));
    assert_eq!(bend_events(&roll, 60), original_bend);
    assert_eq!(
        &roll.notes(0)[..3],
        &array(&before["tracks"][0]["midiClips"][0]["notes"])[..3]
    );
    assert_eq!(roll.notes(0)[3]["mpe"], roll.notes(1)[3]["mpe"]);

    roll.undo();
    assert_eq!(roll.session.document().manifest(), &before);
    assert!(bend_events(&roll, 64).is_empty());
}

#[test]
fn replacing_bend_preserves_route_and_pressure_and_vibrato_retimes_on_resize() {
    let mut roll = Roll::new();
    let before = roll.session.document().manifest().clone();
    let source = &before["tracks"][0]["midiClips"][0]["notes"][0]["mpe"];
    assert!(roll.click(roll.at(0.875, 60), Modifiers::NONE).is_empty());
    assert!(roll.control("Pitch expression").1.is_empty());
    let commands = roll.control("Replace bend with vibrato").1;
    roll.apply(&commands);
    let original = bend_events(&roll, 60);
    assert!(original.iter().any(|(_, bend)| *bend < -0.20));

    roll.apply(&[Command::SetNoteLength {
        note: roll.ids(0)[0],
        length: 0.875,
    }]);
    let mpe = &roll.notes(0)[0]["mpe"];
    assert_eq!(mpe["pressure"], source["pressure"]);
    assert_eq!(mpe["bendRoute"], source["bendRoute"]);
    assert_eq!(mpe["extra"], source["extra"]);
    let curve = array(&mpe["bend"]);
    assert_eq!(curve[curve.len() - 2], 0.875);
    assert_eq!(curve[curve.len() - 1], 0.0);
    let resized = bend_events(&roll, 60);
    let before_fade_out = |points: &[(u32, f32)]| {
        points
            .iter()
            .copied()
            .filter(|(frame, _)| *frame < 20_000)
            .collect::<Vec<_>>()
    };
    assert_eq!(before_fade_out(&resized), before_fade_out(&original));
    roll.session.undo(roll.session.stamp()).unwrap();
    assert_eq!(bend_events(&roll, 60), original);
    roll.undo();
    assert_eq!(roll.session.document().manifest(), &before);
}

fn lilt_fixture(notes: &mut Value) {
    let mpe = &mut notes[0]["mpe"];
    mpe["bend"] = json!([0, 0.5, 0.25, 0.4375, 0.5, 0.625, 0.75, 0.4375, 1, 0.5]);
    mpe["bendRoute"] = json!([0, 1536]);
    mpe["liltVibrato"] = json!([0, 0, 0.5, 0.25, 1, 0]);
    mpe["liltExpression"] = json!([0, 0.25, 0.25, 0, 1, 0]);
    mpe["liltRelease"] = json!([0, 0, 0.75, 0, 1, 0.25]);
    mpe["liltDrift"] = json!([0, 0, 0.5, 0.125, 1, 0]);
    mpe["liltSettings"] = json!([
        0, 5, 1, 11, 2, 12, 3, 13, 4, 14, 5, 5.5, 6, 35, 7, 0.7, 8, 0.2, 9, 0.15, 10, 0.35, 11,
        0.25, 12, 0.75, 13, 1, 14, 0.15, 15, 1536, 16, 0, 17, 0
    ]);
    notes[3]["mpe"] = json!({"bend": [0, -0.5, 1, -0.25]});
}

fn lilt_control(roll: &mut Roll, label: &str) {
    assert!(roll.control("Pitch expression").1.is_empty());
    let (_, commands) = roll.control(label);
    assert_eq!(commands.len(), 1);
    roll.apply(&commands);
}

#[test]
fn notes_lilt_gestures_preserve_authored_bend_and_other_notes_through_save_and_undo() {
    let mut roll = Roll::with_note_fixture(true, lilt_fixture);
    let before = roll.session.document().manifest().clone();
    let initial_bend = bend_events(&roll, 60);
    let neighboring_bend = bend_events(&roll, 64);
    let original = roll.notes(0)[0]["mpe"].clone();
    assert!(roll.click(roll.at(0.875, 60), Modifiers::NONE).is_empty());

    lilt_control(&mut roll, "Bypass LILT");
    let mpe = &roll.notes(0)[0]["mpe"];
    assert_eq!(mpe["liltSettings"][33], 1);
    for key in [
        "liltVibrato",
        "liltExpression",
        "liltRelease",
        "liltDrift",
        "pressure",
        "bendRoute",
        "extra",
    ] {
        assert_eq!(mpe[key], original[key]);
    }
    let authored_bend = bend_events(&roll, 60);
    assert!(!authored_bend.is_empty());
    assert!(authored_bend.iter().all(|(_, value)| *value == 0.25));
    assert_eq!(bend_events(&roll, 64), neighboring_bend);
    assert_eq!(roll.notes(0)[0]["mpe"], roll.notes(1)[0]["mpe"]);
    assert_eq!(
        &roll.notes(0)[1..],
        &array(&before["tracks"][0]["midiClips"][0]["notes"])[1..]
    );

    let scratch = tempfile::tempdir().unwrap();
    let saved =
        ndms_storage::save_as(roll.session.document(), &scratch.path().join("pitch.nota")).unwrap();
    assert_eq!(
        saved.manifest()["tracks"][0]["midiClips"][0]["notes"][0]["mpe"],
        *mpe
    );

    lilt_control(&mut roll, "Restore LILT");
    assert_eq!(bend_events(&roll, 60), initial_bend);
    assert_eq!(bend_events(&roll, 64), neighboring_bend);
    assert_eq!(
        roll.notes(0)[0]["mpe"]["liltSettings"],
        original["liltSettings"]
    );

    lilt_control(&mut roll, "Remove LILT");
    assert_eq!(bend_events(&roll, 60), authored_bend);
    assert_eq!(bend_events(&roll, 64), neighboring_bend);
    let mpe = &roll.notes(0)[0]["mpe"];
    assert_eq!(mpe["pressure"], original["pressure"]);
    assert_eq!(mpe["bendRoute"], original["bendRoute"]);
    assert_eq!(mpe["extra"], original["extra"]);
    for key in [
        "liltVibrato",
        "liltExpression",
        "liltRelease",
        "liltDrift",
        "liltSettings",
    ] {
        assert!(mpe.get(key).is_none());
    }

    roll.session.undo(roll.session.stamp()).unwrap();
    assert_eq!(bend_events(&roll, 60), initial_bend);
    roll.session.undo(roll.session.stamp()).unwrap();
    assert_eq!(bend_events(&roll, 60), authored_bend);
    roll.undo();
    assert_eq!(roll.session.document().manifest(), &before);
}

#[test]
fn lilt_edit_rejects_notes_from_a_different_clip_without_changing_either() {
    let mut roll = Roll::with_note_fixture(true, lilt_fixture);
    let before = roll.session.document().manifest().clone();
    let stamp = roll.session.stamp();
    let clip = roll
        .session
        .clip_id(roll.selection.track, ClipKind::Midi, 0)
        .unwrap();
    let command = Command::RemoveNoteLilt {
        clip,
        notes: vec![roll.ids(0)[0], roll.ids(1)[0]],
    };
    assert!(roll.session.apply(stamp, &[command]).is_err());
    assert_eq!(roll.session.document().manifest(), &before);
    assert_eq!(roll.session.stamp(), stamp);
    assert!(!roll.session.can_undo());
}

#[test]
fn notes_lilt_keeps_a_clipped_take_when_the_authored_bend_cannot_be_recovered() {
    let mut roll = Roll::with_note_fixture(true, |notes| {
        lilt_fixture(notes);
        notes[0]["mpe"]["bend"] = json!([0, 96, 0.5, 96, 1, 96]);
    });
    let before = roll.session.document().manifest().clone();
    let stamp = roll.session.stamp();
    assert!(roll.click(roll.at(0.875, 60), Modifiers::NONE).is_empty());
    assert!(roll.control("Pitch expression").1.is_empty());
    let (_, commands) = roll.control("Bypass LILT");
    assert_eq!(commands.len(), 1);
    assert!(roll.session.apply(stamp, &commands).is_err());
    assert_eq!(roll.session.document().manifest(), &before);
    assert_eq!(roll.session.stamp(), stamp);
    assert!(!roll.session.can_undo());
}

#[test]
fn notes_lilt_restores_a_saved_baked_only_take_and_removes_it_in_one_undo_step() {
    let mut roll = Roll::with_note_fixture(true, |notes| {
        lilt_fixture(notes);
        let mpe = notes[0]["mpe"].as_object_mut().unwrap();
        mpe.remove("bend");
        mpe.remove("bendRoute");
        mpe.get_mut("liltSettings").unwrap()[33] = json!(1);
    });
    let before = roll.session.document().manifest().clone();
    assert!(bend_events(&roll, 60).is_empty());
    assert!(roll.click(roll.at(0.875, 60), Modifiers::NONE).is_empty());

    lilt_control(&mut roll, "Restore LILT");
    assert_eq!(roll.notes(0)[0]["mpe"]["bendRoute"], json!([0, 1536]));
    assert!(
        bend_events(&roll, 60)
            .iter()
            .any(|(_, value)| *value == 0.375)
    );
    lilt_control(&mut roll, "Remove LILT");
    assert!(roll.notes(0)[0]["mpe"].get("bendRoute").is_none());
    assert!(roll.notes(0)[0]["mpe"].get("liltSettings").is_none());
    assert!(bend_events(&roll, 60).is_empty());

    roll.session.undo(roll.session.stamp()).unwrap();
    assert!(
        bend_events(&roll, 60)
            .iter()
            .any(|(_, value)| *value == 0.375)
    );
    roll.undo();
    assert_eq!(roll.session.document().manifest(), &before);
}

use crate::editor::pitch_expression::lilt::Decoders;

struct LiltDecoder {
    vibrato: bool,
}

pub(super) fn fixture_decoders() -> Decoders {
    Decoders {
        vibrato: Box::new(LiltDecoder { vibrato: true }),
        expression: Box::new(LiltDecoder { vibrato: false }),
    }
}

impl ndms_analysis::TensorRunner for LiltDecoder {
    fn first_input_name(&self) -> Option<&str> {
        Some("latent")
    }

    fn run(
        &mut self,
        inputs: &[ndms_analysis::Input<'_>],
        _: &[&str],
        cancellation: &ndms_analysis::Cancellation,
    ) -> Result<Vec<ndms_analysis::Tensor>, ndms_analysis::AnalysisError> {
        cancellation.check()?;
        let latent = inputs[0].data[0];
        let condition = inputs[1].data;
        assert_eq!(condition.len(), if self.vibrato { 4 } else { 3 });
        let data: Vec<_> = if self.vibrato {
            (0..400).map(|i| (i as f32 * 0.17 + latent).sin()).collect()
        } else {
            vec![condition[2] * 0.5 + 0.5 + latent * 0.05; 100]
        };
        Ok(vec![ndms_analysis::Tensor {
            shape: vec![1, data.len()],
            data,
        }])
    }
}

fn open_lilt(roll: &mut Roll) {
    assert!(roll.control("Pitch expression").1.is_empty());
    assert!(roll.control("LILT ⏵").1.is_empty());
}

fn await_lilt(roll: &mut Roll, mut commands: Vec<Command>) -> Vec<Command> {
    let timeout = std::time::Instant::now() + std::time::Duration::from_secs(3);
    while commands.is_empty() && std::time::Instant::now() < timeout {
        std::thread::yield_now();
        commands = roll.frame(Vec::new()).1;
    }
    assert!(matches!(
        commands.as_slice(),
        [Command::StoreNoteLilt { .. }]
    ));
    commands
}

#[test]
fn notes_lilt_generates_all_layers_and_retakes_one_through_the_notes_workflow() {
    let mut roll = Roll::with_note_fixture(true, |notes| {
        notes[0]["mpe"]
            .as_object_mut()
            .unwrap()
            .remove("liltSettings");
    });
    roll.editor.pitch_expression.lilt.decoder = Some(fixture_decoders);
    let before = roll.session.document().manifest().clone();
    let notes_before = roll.notes(0).to_vec();
    let original = &notes_before[0]["mpe"];
    let initial_bend = bend_events(&roll, 60);
    assert!(roll.click(roll.at(0.875, 60), Modifiers::NONE).is_empty());

    open_lilt(&mut roll);
    let commands = roll.control("Generate LILT").1;
    let commands = await_lilt(&mut roll, commands);
    roll.apply(&commands);
    let baked = roll.notes(0)[0]["mpe"].clone();
    assert_ne!(bend_events(&roll, 60), initial_bend);
    let beat = baked["bend"][80].as_f64().unwrap();
    let generated: f64 = ["liltVibrato", "liltExpression", "liltRelease", "liltDrift"]
        .iter()
        .map(|&field| {
            assert_eq!(baked[field][80].as_f64().unwrap(), beat);
            baked[field][81].as_f64().unwrap()
        })
        .sum();
    let authored = baked["bend"][81].as_f64().unwrap() - generated;
    assert!((authored - 0.8 * beat).abs() < 1e-10);
    for field in ["liltVibrato", "liltExpression", "liltRelease", "liltDrift"] {
        let curve = array(&baked[field]);
        assert!(
            curve
                .chunks_exact(2)
                .any(|pair| pair[1].as_f64().unwrap() != 0.0)
        );
    }
    for field in ["bendRoute", "pressure", "extra"] {
        assert_eq!(baked[field], original[field]);
    }
    assert_eq!(roll.notes(1)[0]["mpe"], baked);
    assert_eq!(&roll.notes(0)[1..], &notes_before[1..]);

    open_lilt(&mut roll);
    let commands = roll.control("Retake attack").1;
    let commands = await_lilt(&mut roll, commands);
    roll.apply(&commands);
    let retake = &roll.notes(0)[0]["mpe"];
    assert_ne!(retake["liltExpression"], baked["liltExpression"]);
    assert_ne!(retake["liltSettings"][5], baked["liltSettings"][5]);
    for field in [
        "liltVibrato",
        "liltRelease",
        "liltDrift",
        "bendRoute",
        "pressure",
        "extra",
    ] {
        assert_eq!(retake[field], baked[field]);
    }

    let scratch = tempfile::tempdir().unwrap();
    let saved = ndms_storage::save_as(roll.session.document(), &scratch.path().join("retake.nota"))
        .unwrap();
    assert_eq!(
        saved.manifest()["tracks"][0]["midiClips"][0]["notes"][0]["mpe"],
        *retake
    );
    roll.session.undo(roll.session.stamp()).unwrap();
    assert_eq!(roll.notes(0)[0]["mpe"], baked);
    roll.undo();
    assert_eq!(roll.session.document().manifest(), &before);
    assert_eq!(bend_events(&roll, 60), initial_bend);
    roll.session.redo(roll.session.stamp()).unwrap();
    assert_eq!(roll.notes(0)[0]["mpe"], baked);
    roll.session.redo(roll.session.stamp()).unwrap();
    assert_eq!(
        roll.notes(0)[0]["mpe"],
        saved.manifest()["tracks"][0]["midiClips"][0]["notes"][0]["mpe"]
    );
}

#[test]
fn notes_lilt_without_models_reports_gate_and_can_retake_bypassed_drift() {
    let mut roll = Roll::with_note_fixture(true, lilt_fixture);
    assert!(roll.click(roll.at(0.875, 60), Modifiers::NONE).is_empty());
    lilt_control(&mut roll, "Bypass LILT");
    let before = roll.notes(0)[0]["mpe"].clone();

    open_lilt(&mut roll);
    let output = roll
        .frame(Vec::new())
        .0
        .platform_output
        .accesskit_update
        .unwrap();
    let reason = if ndms_analysis::lilt::decoder_pins().is_none() {
        ndms_analysis::lilt::MISSING_MODEL_IDENTITY
    } else {
        "Choose a folder with the verified LILT models and ONNX Runtime in Audio analysis."
    };
    assert!(
        output
            .nodes
            .iter()
            .any(|(_, node)| { [node.label(), node.value()].contains(&Some(reason)) })
    );
    assert!(roll.control("Generate LILT").1.is_empty());
    let commands = roll.control("Retake drift").1;
    let commands = await_lilt(&mut roll, commands);
    roll.apply(&commands);
    let retake = &roll.notes(0)[0]["mpe"];
    assert_ne!(retake["liltDrift"], before["liltDrift"]);
    assert_eq!(retake["liltSettings"][33], 1);
    for field in [
        "bend",
        "liltVibrato",
        "liltExpression",
        "liltRelease",
        "bendRoute",
        "pressure",
        "extra",
    ] {
        assert_eq!(retake[field], before[field]);
    }
    roll.session.undo(roll.session.stamp()).unwrap();
    assert_eq!(roll.notes(0)[0]["mpe"], before);
}

#[test]
fn notes_lilt_discards_a_pending_result_after_a_note_edit() {
    use std::{
        sync::{Mutex, mpsc},
        time::Duration,
    };
    static GATE: Mutex<Option<mpsc::Receiver<()>>> = Mutex::new(None);
    let (release, wait) = mpsc::channel();
    *GATE.lock().unwrap() = Some(wait);
    let mut roll = Roll::with_note_fixture(true, lilt_fixture);
    roll.editor.pitch_expression.lilt.decoder = Some(|| {
        let wait = GATE.lock().unwrap().take().unwrap();
        wait.recv_timeout(Duration::from_secs(3)).unwrap();
        fixture_decoders()
    });
    assert!(roll.click(roll.at(0.875, 60), Modifiers::NONE).is_empty());
    open_lilt(&mut roll);
    assert!(roll.control("Generate LILT").1.is_empty());
    let before = roll.notes(0)[0].clone();
    roll.apply(&[Command::SetNoteVelocity {
        note: roll.ids(0)[0],
        velocity: 0.2,
    }]);
    assert!(roll.frame(Vec::new()).1.is_empty());
    release.send(()).unwrap();
    open_lilt(&mut roll);
    let output = roll
        .frame(Vec::new())
        .0
        .platform_output
        .accesskit_update
        .unwrap();
    assert!(output.nodes.iter().any(|(_, node)| {
        [node.label(), node.value()].contains(&Some(
            "The project or selected notes changed during LILT generation.",
        ))
    }));
    assert_eq!(roll.notes(0)[0]["mpe"], before["mpe"]);
    roll.undo();
    assert_eq!(roll.notes(0)[0], before);
}

#[test]
fn mpe_bend_and_pressure_are_drawn_in_note_time_and_semitones() {
    let mut roll = Roll::with_note_fixture(false, |notes| {
        notes[0]["mpe"]["bend"] = json!([0.25, -1., 0.75, 2.]);
    });
    let note = roll.reference;
    let expected = [
        roll.at(0.5, 59),
        roll.at(0.75, 59),
        roll.at(1.25, 62),
        roll.at(1.5, 62),
    ];
    for selected in [false, true] {
        if selected {
            roll.click(note.center(), Modifiers::NONE);
            roll.click(roll.at(3., 62), Modifiers::SHIFT);
        }
        let frame = roll.frame(Vec::new()).0;
        for color in if selected {
            vec![themed(AMBER), themed(BASE)]
        } else {
            vec![themed(INK)]
        } {
            assert!(frame.shapes.iter().any(|shape| matches!(&shape.shape,
                Shape::Path(path) if path.stroke.color == egui::epaint::ColorMode::Solid(color)
                    && path.points.len() == expected.len()
                    && path.points.iter().zip(expected).all(|(actual, point)| actual.distance(point) < 0.1)
                    && (color != themed(BASE) || shape.clip_rect == note)
            )), "missing bend over note, selected = {selected}");
        }
        let shade = frame
            .shapes
            .iter()
            .find_map(|shape| match &shape.shape {
                Shape::Mesh(mesh) if mesh.calc_bounds().intersects(note) => Some(mesh),
                _ => None,
            })
            .expect("pressure shade");
        for (beat, value) in [(0.5, 0.4), (0.75, 0.4), (1.25, 0.6), (1.5, 0.6)] {
            let top = pos2(
                roll.at(beat, 60).x,
                note.bottom() - value * (note.height() - 1.),
            );
            assert!(shade.vertices.iter().any(|v| v.pos.distance(top) < 0.1));
        }
    }
}

#[test]
fn mpe_short_notes_hold_a_single_value_across_the_visible_note_width_under_load() {
    let mut roll = Roll::with_note_fixture(false, |notes| {
        *notes = Value::Array(
            (0..10_000)
                .map(|i| {
                    json!({
                        "pitch": 60 - i % 6, "start": (i / 6) as f64 * 0.002, "length": 0.001,
                        "velocity": 0.7, "mpe": {"bend": [0.0005, 0.25], "pressure": [0., 0.6]}
                    })
                })
                .collect(),
        );
    });
    let (frame, edits) = roll.frame(vec![]);
    assert!(edits.is_empty());
    let bends = frame
        .shapes
        .iter()
        .filter(|shape| {
            matches!(&shape.shape,
                Shape::Path(line) if line.stroke.color == egui::epaint::ColorMode::Solid(themed(INK))
                    && (line.points.last().unwrap().x - line.points[0].x - 3.).abs() < 0.01
                    && line.points.iter().all(|point| point.y == line.points[0].y)
            )
        })
        .count();
    assert_eq!(bends, 10_000);
    let primitives = roll.ctx.tessellate(frame.shapes, frame.pixels_per_point);
    assert!(primitives.iter().all(|p| match &p.primitive {
        egui::epaint::Primitive::Mesh(mesh) =>
            mesh.is_valid() && mesh.vertices.iter().all(|v| v.pos.is_finite()),
        _ => true,
    }));
}

fn selected_expression_note(frame: &egui::FullOutput) -> Rect {
    frame
        .shapes
        .iter()
        .find_map(|s| match &s.shape {
            Shape::Rect(r) if r.fill == themed(AMBER) && r.rect.width() > 100. => Some(r.rect),
            _ => None,
        })
        .expect("selected note")
}

#[test]
fn mpe_lane_drag_previews_in_roll_time_and_commits_once_on_release() {
    let mut roll = Roll::new();
    let before = roll.session.document().manifest().clone();
    roll.click(roll.at(3., 62), Modifiers::NONE);
    roll.click(roll.at(1., 60), Modifiers::SHIFT);
    let selection = roll.editor.selected_notes.clone();
    assert_eq!(selection.len(), 2);
    for label in ["Lanes", "MPE", "Pressure"] {
        assert!(roll.control(label).1.is_empty());
    }
    let frame = roll.frame(vec![]).0;
    let note = selected_expression_note(&frame);
    let graph = frame
        .shapes
        .iter()
        .find_map(|s| match &s.shape {
            Shape::Rect(r)
                if r.fill == themed(WELL)
                    && r.rect.height() > 20.
                    && r.rect.top() > note.bottom() =>
            {
                Some(r.rect)
            }
            _ => None,
        })
        .expect("expression lane")
        .shrink2(vec2(0., 6.));
    let at = |time: f32, value: f32| {
        pos2(
            note.left() + time * note.width(),
            graph.bottom() - value * graph.height(),
        )
    };
    let start = at(0.25, 0.4);
    let point = at(0.5, 0.9);
    let pressure = |frame: &egui::FullOutput| {
        frame
            .shapes
            .iter()
            .find_map(|s| match &s.shape {
                Shape::Mesh(mesh) if mesh.calc_bounds().intersects(note) => {
                    Some(mesh.calc_bounds().top())
                }
                _ => None,
            })
            .expect("pressure on note")
    };
    let expected = note.bottom() - 0.9 * (note.height() - 1.);
    for cancel in [true, false] {
        assert!(
            roll.button(start, PointerButton::Primary, true, Modifiers::NONE)
                .is_empty()
        );
        let (draft, commands) = roll.frame(vec![Event::PointerMoved(point)]);
        assert!(commands.is_empty());
        assert!((pressure(&draft) - expected).abs() < 0.01);
        assert_eq!(roll.session.document().manifest(), &before);
        if cancel {
            let (cancelled, edits) = roll.frame(vec![press(Key::Escape)]);
            assert!(edits.is_empty());
            assert_eq!(pressure(&cancelled), pressure(&frame));
        }
        let commands = roll.button(point, PointerButton::Primary, false, Modifiers::NONE);
        if cancel {
            assert!(commands.is_empty());
            continue;
        }
        assert_eq!(commands.len(), 1);
        roll.apply(&commands);
    }
    assert_eq!(roll.editor.selected_notes, selection);
    assert_eq!(roll.notes(0)[0]["mpe"]["pressure"][0], 0.5);
    assert_eq!(roll.notes(0)[0]["mpe"], roll.notes(1)[0]["mpe"]);
    assert_eq!(
        roll.notes(0)[2],
        before["tracks"][0]["midiClips"][0]["notes"][2]
    );
    let after = roll.session.document().manifest().clone();
    roll.undo();
    assert_eq!(roll.session.document().manifest(), &before);
    roll.session.redo(roll.session.stamp()).unwrap();
    assert_eq!(roll.session.document().manifest(), &after);
    let dir = tempfile::tempdir().unwrap();
    let saved =
        ndms_storage::save_as(roll.session.document(), &dir.path().join("curve.nota")).unwrap();
    roll.session = ProjectSession::new(ProjectDocument::open(saved.root()).unwrap());
    roll.selection.track = roll.session.track_id(0).unwrap();
    let reopened = roll.frame(vec![]).0;
    let restored = reopened
        .shapes
        .iter()
        .find_map(|s| match &s.shape {
            Shape::Mesh(mesh) if mesh.calc_bounds().width() > 100. => Some(mesh.calc_bounds()),
            _ => None,
        })
        .expect("saved pressure after reopening without a selection");
    assert!((restored.height() - 0.9 * (note.height() - 1.)).abs() < 0.01);
}

#[test]
fn bend_lane_fits_unselected_notes_and_remembers_the_pick_for_each_clip() {
    let mut roll =
        Roll::with_note_fixture(false, |notes| notes[2]["mpe"] = json!({"bend":[0.,-15.]}));
    roll.click(roll.at(1., 60), Modifiers::NONE);
    for label in ["Lanes", "MPE"] {
        assert!(roll.control(label).1.is_empty());
    }
    let text = |frame: &egui::FullOutput, label: &str| {
        frame
            .shapes
            .iter()
            .any(|s| matches!(&s.shape, Shape::Text(t) if t.galley.text() == label))
    };
    assert!(text(&roll.frame(vec![]).0, "±24 st"));
    for label in ["±24 st", "±48 st"] {
        assert!(roll.control(label).1.is_empty());
    }
    assert!(text(&roll.frame(vec![]).0, "±48 st"));
    roll.selection.clip = Some(1);
    assert!(text(&roll.frame(vec![]).0, "±24 st"));
    roll.selection.clip = Some(0);
    assert!(text(&roll.frame(vec![]).0, "±48 st"));
    assert!(!roll.session.can_undo());
}

#[test]
fn draw_bends_on_the_pressed_note_of_a_selection_without_moving_the_chord() {
    let mut roll = Roll::new();
    let before = roll.session.document().manifest().clone();
    roll.click(roll.at(1., 60), Modifiers::NONE);
    roll.click(roll.at(3., 62), Modifiers::SHIFT);
    let selection = roll.editor.selected_notes.clone();
    roll.choose(Key::Num2);
    for label in ["Lanes", "MPE"] {
        assert!(roll.control(label).1.is_empty());
    }
    let note = selected_expression_note(&roll.frame(vec![]).0);
    let at = |t: f32, pitch: f32| {
        pos2(
            note.left() + note.width() * t,
            note.center().y - pitch * PITCH_ROW,
        )
    };
    let a = at(0.25, 0.);
    let b = at(0.5, 2.);
    let c = at(0.75, -1.);
    for cancel in [true, false] {
        assert!(
            roll.button(a, PointerButton::Primary, true, Modifiers::NONE)
                .is_empty()
        );
        let (preview, edits) = roll.frame(vec![Event::PointerMoved(b), Event::PointerMoved(c)]);
        assert!(edits.is_empty());
        let follows_stroke = |points: &[Pos2]| {
            points
                .iter()
                .zip([a, b, c])
                .all(|(p, q)| p.distance(q) < 0.1)
        };
        assert!(
            preview.shapes.iter().any(|s| {
                matches!(&s.shape, Shape::Path(path) if path.points.windows(3).any(follows_stroke))
            }),
            "missing live bend"
        );
        assert_eq!(roll.session.document().manifest(), &before);
        if cancel {
            roll.choose(Key::Escape);
        }
        let commands = roll.button(c, PointerButton::Primary, false, Modifiers::NONE);
        assert_eq!(roll.editor.selected_notes, selection);
        if cancel {
            assert!(commands.is_empty());
            continue;
        }
        assert!(
            matches!(commands.as_slice(), [Command::SetNoteExpression {note, ..}] if *note == roll.ids(0)[0])
        );
        roll.apply(&commands);
    }
    let mpe = &roll.notes(0)[0]["mpe"];
    let bend = array(&mpe["bend"]);
    assert_eq!(bend[0], 0.);
    assert_eq!(bend[bend.len() - 1], 0.8);
    assert!(
        bend.windows(6)
            .any(|p| p == array(&json!([0.25, 0., 0.5, 2., 0.75, -1.])))
    );
    assert_eq!(mpe, &roll.notes(1)[0]["mpe"]);
    assert_eq!(
        mpe["pressure"],
        before["tracks"][0]["midiClips"][0]["notes"][0]["mpe"]["pressure"]
    );
    assert_eq!(
        roll.notes(0)[2],
        before["tracks"][0]["midiClips"][0]["notes"][2]
    );
    roll.undo();
    assert_eq!(roll.session.document().manifest(), &before);
}

#[test]
fn inline_bend_replaces_swept_samples_or_draws_a_straight_line_with_alt() {
    for straight in [false, true] {
        let mut roll = Roll::with_note_fixture(false, |notes| {
            notes[0].as_object_mut().unwrap().remove("mpe");
        });
        roll.click(roll.at(1., 60), Modifiers::NONE);
        roll.choose(Key::Num2);
        for label in ["Lanes", "MPE"] {
            roll.control(label);
        }
        let note = selected_expression_note(&roll.frame(vec![]).0);
        let a = note.center() - vec2(note.width() / 4., 0.);
        let b = note.center() + vec2(note.width() / 4., PITCH_ROW);
        let c = note.center() - vec2(note.width() / 8., 2. * PITCH_ROW);
        let modifiers = if straight {
            Modifiers::ALT
        } else {
            Modifiers::NONE
        };
        assert!(
            roll.button(a, PointerButton::Primary, true, modifiers)
                .is_empty()
        );
        let (_, edits) = roll.frame(vec![
            Event::PointerMoved(note.center()),
            Event::PointerMoved(b),
            Event::PointerMoved(c),
        ]);
        assert!(edits.is_empty());
        let (_, edits) = roll.frame(vec![
            click(c, false),
            Event::PointerMoved(note.right_center()),
        ]);
        let [Command::SetNoteExpression { points, .. }] = edits.as_slice() else {
            panic!("one bend edit")
        };
        let mut expected = vec![[0.249, 0.], [0.25, 0.], [0.375, 2.]];
        if !straight {
            expected.push([0.75, -1.]);
        }
        assert_eq!(*points, expected);
    }
}

#[test]
fn bend_output_edits_the_linked_routes_without_rebaking_the_take() {
    let mut roll = Roll::with_note_fixture(true, lilt_fixture);
    let before = roll.session.document().manifest().clone();
    let bends = bend_events(&roll, 60);
    assert!(roll.click(roll.at(0.875, 60), Modifiers::NONE).is_empty());
    for label in [
        "Pitch expression",
        "Bend output ⏵",
        "MPE members",
        "Map bend to CC",
    ] {
        assert!(roll.control(label).1.is_empty());
    }
    for (label, value) in [
        ("Channel", 3.0),
        ("Bend range (±st)", 12.0),
        ("Controller", 2.0),
    ] {
        use eframe::egui::accesskit::ActionData;
        let tree = roll
            .frame(vec![])
            .0
            .platform_output
            .accesskit_update
            .unwrap();
        let target = tree
            .nodes
            .iter()
            .find(|(_, node)| node.label() == Some(label) && node.numeric_value().is_some())
            .unwrap_or_else(|| {
                panic!(
                    "missing {label} {:?}",
                    tree.nodes
                        .iter()
                        .filter(|(_, n)| n.numeric_value().is_some())
                        .map(|(_, n)| (n.label(), n.value(), n.numeric_value()))
                        .collect::<Vec<_>>()
                )
            })
            .0;
        let (_, changes) = roll.frame(vec![Event::AccessKitActionRequest(ActionRequest {
            target,
            action: Action::SetValue,
            data: Some(ActionData::NumericValue(value)),
        })]);
        assert!(changes.is_empty());
    }
    let commands = roll.control("Apply bend output").1;
    assert_eq!(commands.len(), 1);
    roll.apply(&commands);
    let changed = roll.session.document().manifest().clone();
    let route = 3 | (12 << 5) | (3 << 12);
    for index in [0, 1] {
        let old = &before["tracks"][0]["midiClips"][index]["notes"][0];
        let mut expected = old.clone();
        expected["mpe"]["bendRoute"] = json!([0, route]);
        expected["mpe"]["liltSettings"][31] = json!(route);
        assert_eq!(roll.notes(index)[0], expected);
    }
    assert_eq!(bend_events(&roll, 60), bends);
    let scratch = tempfile::tempdir().unwrap();
    let path = scratch.path().join("route.nota");
    ndms_storage::save_as(roll.session.document(), &path).unwrap();
    let saved = ndms_project::ProjectDocument::open(&path).unwrap();
    let timeline =
        MidiTimeline::prepare(&saved, &roll.session.playback_tempo().unwrap(), 48_000).unwrap();
    let mut received = Vec::new();
    timeline.arrangement_events(0, 192_000, |event| {
        if let MidiEventKind::NoteOn {
            note_id, pitch: 60, ..
        } = event.kind
        {
            received.push(timeline.bend_route(note_id).unwrap().packed());
        }
    });
    assert_eq!(received, [route, route]);
    roll.undo();
    assert_eq!(roll.session.document().manifest(), &before);
    roll.session.redo(roll.session.stamp()).unwrap();
    assert_eq!(roll.session.document().manifest(), &changed);
}

#[test]
fn mpe_output_can_be_chosen_before_drawing_a_bend() {
    let mut roll = Roll::new();
    let before = roll.session.document().manifest().clone();
    assert!(roll.click(roll.at(3.0, 62), Modifiers::NONE).is_empty());
    for label in ["Pitch expression", "Bend output ⏵", "MPE members"] {
        assert!(roll.control(label).1.is_empty());
    }
    let commands = roll.control("Apply bend output").1;
    assert_eq!(commands.len(), 1);
    roll.apply(&commands);
    let note = roll.ids(0)[2];
    assert_eq!(roll.notes(0)[2]["mpe"], json!({"bendRoute":[0,1536]}));
    roll.apply(&[Command::SetNoteExpression {
        note,
        dimension: ndms_session::ExpressionDimension::Bend,
        points: vec![[0.0, 0.0], [0.5, 12.0]],
    }]);
    assert_eq!(roll.notes(0)[2]["mpe"]["bendRoute"], json!([0, 1536]));
    roll.session.undo(roll.session.stamp()).unwrap();
    roll.undo();
    assert_eq!(roll.session.document().manifest(), &before);
}

#[test]
fn output_changed_while_lilt_is_bypassed_follows_the_remaining_manual_bend() {
    let mut roll = Roll::with_note_fixture(true, lilt_fixture);
    assert!(roll.click(roll.at(0.875, 60), Modifiers::NONE).is_empty());
    let original = bend_events(&roll, 60);
    lilt_control(&mut roll, "Bypass LILT");
    let manual = bend_events(&roll, 60);
    for label in ["Pitch expression", "Bend output ⏵", "Map bend to CC"] {
        assert!(roll.control(label).1.is_empty());
    }
    let commands = roll.control("Apply bend output").1;
    roll.apply(&commands);
    let route = json!([0, 1536 | (12 << 12)]);
    assert_eq!(roll.notes(0)[0]["mpe"]["bendRoute"], route);
    assert_eq!(bend_events(&roll, 60), manual);
    lilt_control(&mut roll, "Restore LILT");
    assert_eq!(roll.notes(0)[0]["mpe"]["bendRoute"], route);
    assert_eq!(bend_events(&roll, 60), original);
}

/// Nota PianoRollView.Expression.cs:158 offers Vel/Bend/Pres/Slide/CC tabs for any clip,
/// including Session slots.
#[test]
fn f0739_session_slot_shows_mpe_lane_toggle_and_edits_below_the_roll() {
    let mut roll = Roll::new();
    let mut manifest = roll.session.document().manifest().clone();
    let notes = manifest["tracks"][0]["midiClips"][0]["notes"].clone();
    manifest["sceneCount"] = json!(1);
    manifest["tracks"][0]["sessionSlots"] = json!([{
        "scene": 0,
        "name": "Loop",
        "lengthBeats": 4,
        "loop": true,
        "notes": notes,
    }]);
    roll.session = ProjectSession::new(roll.session.document().with_manifest(manifest).unwrap());
    roll.editor = Editor::default();
    roll.editor.controller_lanes.collapsed = true;
    let track = roll.session.track_id(0).unwrap();

    let frame = |roll: &mut Roll, events: Vec<Event>| {
        roll.tick += 1;
        let row = &roll.session.document().manifest()["tracks"][0]["sessionSlots"][0];
        let clip = Clip::session_slot(row);
        let song = Song::read(&roll.session, &roll.assets);
        let mut edits = Vec::new();
        let output = roll.ctx.run(
            RawInput {
                screen_rect: Some(Rect::from_min_size(Pos2::ZERO, vec2(940., 460.))),
                time: Some(f64::from(roll.tick) / 60.),
                events,
                ..Default::default()
            },
            |ctx| {
                egui::CentralPanel::default().show(ctx, |ui| {
                    edits = roll.editor.show_session_slot(
                        ui,
                        &roll.session,
                        &song,
                        &roll.assets,
                        (track, 0, &clip, row),
                        None,
                    );
                });
            },
        );
        (output, edits)
    };

    let click_button = |roll: &mut Roll, label: &str| {
        let output = frame(roll, vec![]).0;
        let target = output
            .platform_output
            .accesskit_update
            .as_ref()
            .unwrap()
            .nodes
            .iter()
            .find_map(|(id, node)| {
                (node.label() == Some(label)
                    && node.supports_action(egui::accesskit::Action::Click))
                .then_some(*id)
            })
            .unwrap_or_else(|| panic!("missing {label}"));
        frame(
            roll,
            vec![Event::AccessKitActionRequest(
                egui::accesskit::ActionRequest {
                    target,
                    action: egui::accesskit::Action::Click,
                    data: None,
                },
            )],
        )
    };

    click_button(&mut roll, "Lanes");
    click_button(&mut roll, "MPE");
    assert!(roll.editor.lanes.roll_expression);
    // Switching to Pressure inside the inline MPE lane works for Session slots too.
    click_button(&mut roll, "Pressure");
    let output = frame(&mut roll, vec![]).0;
    let labels: Vec<_> = output
        .platform_output
        .accesskit_update
        .as_ref()
        .unwrap()
        .nodes
        .iter()
        .filter_map(|(_, node)| node.label())
        .collect();
    assert!(labels.contains(&"Bend"));
    assert!(labels.contains(&"Pressure"));
    assert!(labels.contains(&"Slide"));
}

/// Nota ClipPropsView.cs:159-192 & PianoRollView.Vibrato.cs:63-99: selecting a CC writes
/// a manual vibrato envelope to that CC lane and selects it below the piano roll.
#[test]
fn f0739_manual_vibrato_to_cc_writes_lane_opens_controller_view_and_rejects_conflicts() {
    let mut roll = Roll::new();
    // Lengthen note 2 (pitch 62 at beat 2.0, currently length 0.5) to 1.0 beat so it is
    // isolated and long enough (0.5s > 0.05 + 2*0.05 = 0.15s at 120 BPM).
    let note2 = roll.ids(0)[2];
    roll.apply(&[Command::SetNoteLength {
        note: note2,
        length: 1.0,
    }]);
    let before = roll.session.document().manifest().clone();
    assert!(roll.click(roll.at(3.0, 62), Modifiers::NONE).is_empty());

    // Set MIDI CC to 1 (Mod wheel) directly on the editor controls, open Pitch expression,
    // verify "Replace bend with vibrato" is hidden, and click "Generate vibrato".
    roll.editor.pitch_expression.set_controller_for_test(1);
    let (menu_out, _) = roll.control("Pitch expression");
    let menu_labels: Vec<_> = menu_out
        .platform_output
        .accesskit_update
        .as_ref()
        .unwrap()
        .nodes
        .iter()
        .filter_map(|(_, node)| node.label())
        .collect();
    assert!(!menu_labels.contains(&"Replace bend with vibrato"));

    let commands = roll.control("Generate vibrato").1;
    assert_eq!(commands.len(), 1);
    assert!(!roll.editor.controller_lanes.collapsed);
    assert!(!roll.editor.lanes.roll_expression);
    roll.apply(&commands);

    let lane = &roll.session.document().manifest()["tracks"][0]["midiClips"][0]["controllers"][0];
    assert_eq!(lane["ctl"], 1);
    let beats: Vec<f64> = lane["beats"]
        .as_array()
        .unwrap()
        .iter()
        .map(|v| v.as_f64().unwrap())
        .collect();
    let values: Vec<f64> = lane["values"]
        .as_array()
        .unwrap()
        .iter()
        .map(|v| v.as_f64().unwrap())
        .collect();
    // Default depth 25%, delay 50ms (0.1 beat), fade 50ms (0.1 beat) on note [2.75, 3.75] at 120 BPM.
    let expected_beats = [2.85, 2.95, 3.65, 3.75];
    let expected_values = [0.0, 0.25, 0.25, 0.0];
    assert_eq!(beats.len(), 4);
    for (g, e) in beats.iter().zip(expected_beats) {
        assert!((g - e).abs() < 1e-9, "{beats:?} vs {expected_beats:?}");
    }
    for (g, e) in values.iter().zip(expected_values) {
        assert!((g - e).abs() < 1e-9, "{values:?} vs {expected_values:?}");
    }

    // Re-running on the same now-occupied CC lane emits no command and shows the error message.
    assert!(roll.control("Pitch expression").1.is_empty());
    let (err_out, err_cmds) = roll.control("Generate vibrato");
    assert!(err_cmds.is_empty());
    let err_texts: Vec<_> = err_out
        .platform_output
        .accesskit_update
        .as_ref()
        .unwrap()
        .nodes
        .iter()
        .flat_map(|(_, n)| [n.label(), n.value()])
        .flatten()
        .collect();
    assert!(
        err_texts.contains(
            &"Choose an unused continuous CC and non-overlapping notes in the active clip."
        )
    );

    roll.session.undo(roll.session.stamp()).unwrap();
    assert_eq!(roll.session.document().manifest(), &before);
}

/// Nota ClipPropsView.Lilt.cs:72-125 & PianoRollView.Lilt.cs:105-185: dragging a LILT knob
/// previews the updated take live without touching undo history, keeps the note's seeds,
/// commits once on release, and cancels cleanly on Escape.
#[test]
fn f0739_lilt_knob_drag_previews_live_keeps_seeds_and_commits_once_on_release() {
    let mut roll = Roll::with_note_fixture(true, lilt_fixture);
    roll.editor.pitch_expression.lilt.decoder = Some(fixture_decoders);
    let before = roll.session.document().manifest().clone();
    let original_bend = bend_events(&roll, 60);
    assert!(roll.click(roll.at(0.875, 60), Modifiers::NONE).is_empty());

    open_lilt(&mut roll);
    assert!(roll.control("LILT controls ⏵").1.is_empty());
    let _ = roll.frame(Vec::new());
    let depth_rect = roll.editor.pitch_expression.lilt.slider_rects[1]
        .expect("missing Depth (cents) slider rect");

    let stamp = roll.session.stamp();
    let press_pos = pos2(depth_rect.left() + 50.0, depth_rect.center().y);
    let drag_mid = pos2(depth_rect.left() + 75.0, depth_rect.center().y);
    let drag_end = pos2(depth_rect.left() + 90.0, depth_rect.center().y);

    // Move over the slider first, then press and drag while holding the button down.
    assert!(
        roll.frame(vec![Event::PointerMoved(press_pos)])
            .1
            .is_empty()
    );
    assert!(
        roll.frame(vec![Event::PointerButton {
            pos: press_pos,
            button: PointerButton::Primary,
            pressed: true,
            modifiers: Modifiers::NONE,
        }])
        .1
        .is_empty()
    );
    assert!(roll.frame(vec![Event::PointerMoved(drag_mid)]).1.is_empty());

    let await_preview = |roll: &mut Roll, after_edit: u64| -> (u64, Vec<Command>) {
        let timeout = std::time::Instant::now() + std::time::Duration::from_secs(3);
        loop {
            let cmds = roll.frame(Vec::new()).1;
            assert!(cmds.is_empty(), "must not commit while dragging: {cmds:?}");
            if let Some((edit, live)) = roll.editor.piano_preview(stamp)
                && edit > after_edit
            {
                return (edit, live.to_vec());
            }
            assert!(
                std::time::Instant::now() < timeout,
                "timed out waiting for LILT live preview (rect={depth_rect:?})"
            );
            std::thread::yield_now();
        }
    };

    let (edit1, live1) = await_preview(&mut roll, 0);
    assert!(!roll.session.can_undo());
    assert_eq!(roll.session.document().manifest(), &before);
    let candidate = roll.session.preview(stamp, &live1).unwrap();
    let preview_note = &candidate.document().manifest()["tracks"][0]["midiClips"][0]["notes"][0];
    let preview_settings = preview_note["mpe"]["liltSettings"].as_array().unwrap();
    // Seeds [11, 12, 13, 14] and speed 5.5 stay intact; depth moved above 35.
    assert_eq!(preview_settings[3].as_f64(), Some(11.0));
    assert_eq!(preview_settings[5].as_f64(), Some(12.0));
    assert_eq!(preview_settings[7].as_f64(), Some(13.0));
    assert_eq!(preview_settings[9].as_f64(), Some(14.0));
    assert_eq!(preview_settings[11].as_f64(), Some(5.5));
    let depth1 = preview_settings[13].as_f64().unwrap();
    assert!(depth1 > 35.0, "expected dragged depth > 35, got {depth1}");
    // Verify the live MIDI timeline built from the preview differs from the committed song.
    let preview_tempo = roll.session.playback_tempo().unwrap();
    let preview_timeline =
        MidiTimeline::prepare(candidate.document(), &preview_tempo, 48_000).unwrap();
    let mut preview_bends = Vec::new();
    preview_timeline.arrangement_events(0, 48_000, |event| {
        if let MidiEventKind::Expression {
            pitch: 60,
            dimension: ExpressionDimension::Pitch,
            value,
            ..
        } = event.kind
        {
            preview_bends.push((event.frame_offset, value));
        }
    });
    assert_ne!(preview_bends, original_bend);

    // Drag further while still holding; preview advances without committing.
    assert!(roll.frame(vec![Event::PointerMoved(drag_end)]).1.is_empty());
    let (edit2, _) = await_preview(&mut roll, edit1);
    assert!(edit2 > edit1);
    assert!(!roll.session.can_undo());

    // Releasing commits once as a single undo step and clears the live preview.
    let release_cmds = roll
        .frame(vec![Event::PointerButton {
            pos: drag_end,
            button: PointerButton::Primary,
            pressed: false,
            modifiers: Modifiers::NONE,
        }])
        .1;
    let committed = await_lilt(&mut roll, release_cmds);
    assert_eq!(committed.len(), 1);
    roll.apply(&committed);
    assert!(roll.editor.piano_preview(roll.session.stamp()).is_none());
    let committed_settings = roll.notes(0)[0]["mpe"]["liltSettings"].as_array().unwrap();
    assert_eq!(committed_settings[3].as_f64(), Some(11.0));
    assert_eq!(committed_settings[5].as_f64(), Some(12.0));
    assert_eq!(committed_settings[7].as_f64(), Some(13.0));
    assert_eq!(committed_settings[9].as_f64(), Some(14.0));
    assert!(committed_settings[13].as_f64().unwrap() >= depth1);
    assert_ne!(bend_events(&roll, 60), original_bend);

    // One undo restores the original take completely.
    roll.undo();
    assert_eq!(roll.session.document().manifest(), &before);
    assert_eq!(bend_events(&roll, 60), original_bend);

    // Pressing Escape during a drag cancels the preview without committing.
    roll.choose(Key::Escape);
    assert!(roll.click(roll.at(0.875, 60), Modifiers::NONE).is_empty());
    let stamp2 = roll.session.stamp();
    open_lilt(&mut roll);
    assert!(roll.control("LILT controls ⏵").1.is_empty());
    let _ = roll.frame(Vec::new());
    let rect2 = roll.editor.pitch_expression.lilt.slider_rects[1].unwrap();
    let p2 = pos2(rect2.left() + 35.0, rect2.center().y);
    let d2 = pos2(rect2.left() + 70.0, rect2.center().y);
    assert!(roll.frame(vec![Event::PointerMoved(p2)]).1.is_empty());
    assert!(
        roll.frame(vec![Event::PointerButton {
            pos: p2,
            button: PointerButton::Primary,
            pressed: true,
            modifiers: Modifiers::NONE,
        }])
        .1
        .is_empty()
    );
    assert!(roll.frame(vec![Event::PointerMoved(d2)]).1.is_empty());
    let timeout = std::time::Instant::now() + std::time::Duration::from_secs(3);
    while roll.editor.piano_preview(stamp2).is_none() {
        assert!(roll.frame(Vec::new()).1.is_empty());
        assert!(std::time::Instant::now() < timeout);
        std::thread::yield_now();
    }
    assert!(
        roll.frame(vec![Event::Key {
            key: Key::Escape,
            physical_key: None,
            pressed: true,
            repeat: false,
            modifiers: Modifiers::NONE,
        }])
        .1
        .is_empty()
    );
    assert!(roll.editor.piano_preview(stamp2).is_none());
    assert!(!roll.session.can_undo());
    assert_eq!(roll.session.document().manifest(), &before);
}
