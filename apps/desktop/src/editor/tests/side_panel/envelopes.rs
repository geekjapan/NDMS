// SPDX-License-Identifier: AGPL-3.0-only

use super::*;
use ndms_session::ClipEnvelopeLane::{self, Velocity, Volume};

/// A MIDI clip on beats 4 to 20 that repeats its first four beats, and another behind it.
fn loop_view() -> ClipView {
    let mut view = ClipView::new();
    let mut manifest = view.session.document().manifest().clone();
    let clips = &mut manifest["tracks"][0]["midiClips"];
    clips[0]["startBeat"] = json!(4);
    clips[0]["lengthBeats"] = json!(16);
    clips[0]["loop"] = json!({"begin":0,"end":4,"offset":0});
    clips.as_array_mut().unwrap().push(json!({
        "startBeat":24,"lengthBeats":4,"notes":[
            {"pitch":62,"start":0,"length":1,"velocity":0.8}
        ]
    }));
    view.session = ProjectSession::new(view.session.document().with_manifest(manifest).unwrap());
    view.selection.track = view.session.track_id(0).unwrap();
    view.idle();
    view
}

fn show(view: &mut ClipView) {
    assert!(view.click("Envelopes").is_empty());
    view.idle();
    whole_clip(view);
}

/// Brings the first 24 beats and more on screen.
fn whole_clip(view: &mut ClipView) {
    view.editor.zoom = 20.;
    view.editor.first = 0.;
    view.idle();
}

/// Picks another envelope in the list that shows `from`.
fn pick(view: &mut ClipView, from: &str, to: &str) {
    let output = view.idle();
    let nodes = &output
        .platform_output
        .accesskit_update
        .as_ref()
        .unwrap()
        .nodes;
    let list = nodes
        .iter()
        .find(|(_, node)| {
            node.role() == egui::accesskit::Role::ComboBox && node.value() == Some(from)
        })
        .unwrap_or_else(|| panic!("missing {from}"))
        .0;
    view.frame(vec![Event::AccessKitActionRequest(ActionRequest {
        target: list,
        action: Action::Click,
        data: None,
    })]);
    assert!(view.click(to).is_empty());
    view.idle();
}

/// Where the envelope draws a value, 6 points inside the grid (EnvCanvas.Frame).
fn place(view: &mut ClipView, start: f64, beat: f64, value: f32) -> Pos2 {
    let output = view.idle();
    let nodes = &output
        .platform_output
        .accesskit_update
        .as_ref()
        .unwrap()
        .nodes;
    // The page and the tools menu carry the same name. The grid is the largest of them.
    let roll = nodes
        .iter()
        .filter(|(_, node)| {
            node.label()
                .is_some_and(|label| label.starts_with("Piano roll"))
        })
        .filter_map(|(_, node)| node.bounds())
        .max_by(|a, b| a.area().total_cmp(&b.area()))
        .unwrap();
    // The strip of a track view takes the header out of the roll's own rectangle.
    let header = if view.editor.clip_panel.track_mode {
        0.
    } else {
        TIME_HEADER
    };
    let top = roll.y0 as f32 + header + 6.;
    let bottom = roll.y1 as f32 - 6.;
    pos2(
        roll.x0 as f32
            + PIANO_GUTTER
            + ((start + beat - view.editor.first) * view.editor.zoom) as f32,
        egui::lerp(bottom..=top, value),
    )
}

fn press_release(view: &mut ClipView, at: Pos2) -> Vec<Command> {
    let down = view.frame(vec![Event::PointerMoved(at), click(at, true)]).1;
    assert!(down.is_empty(), "{down:?}");
    view.frame(vec![click(at, false)]).1
}

fn written(commands: &[Command], lane: ClipEnvelopeLane) -> Vec<ndms_session::ClipEnvelopePoint> {
    let [
        Command::SetClipEnvelope {
            lane: written,
            points,
            ..
        },
    ] = commands
    else {
        panic!("{commands:?}")
    };
    assert!(*written == lane, "{commands:?}");
    points.clone()
}

fn apply(view: &mut ClipView, commands: &[Command]) {
    view.session.apply(view.session.stamp(), commands).unwrap();
    view.time += 1.;
    view.idle();
}

fn near(points: &[ndms_session::ClipEnvelopePoint], expected: &[(f64, f64)]) {
    assert_eq!(points.len(), expected.len(), "{points:?}");
    for (point, (beat, value)) in points.iter().zip(expected) {
        assert!((point.beat - beat).abs() < 1e-9, "{points:?}");
        assert!((point.value - value).abs() < 1e-3, "{points:?}");
    }
}

// ClipEditorView.cs:485-640: the envelope spans the whole clip on the roll's beats, past the end
// of its loop, and a click adds a point on the roll's grid.
#[test]
fn a_midi_clip_envelope_adds_moves_bends_and_deletes_points_over_the_notes() {
    let mut view = loop_view();
    show(&mut view);
    let output = view.idle();
    for section in ["Points", "Transform", "Shapes", "Clean up"] {
        assert_eq!(buttons(&output, section).count(), 1, "{section}");
    }
    let before = view.session.document().manifest().clone();

    let at = place(&mut view, 0., 2., 0.5);
    let edits = press_release(&mut view, at);
    near(&written(&edits, Velocity), &[(2., 0.5)]);
    apply(&mut view, &edits);
    let at = place(&mut view, 0., 10., 1.);
    let edits = press_release(&mut view, at);
    near(&written(&edits, Velocity), &[(2., 0.5), (10., 1.)]);
    apply(&mut view, &edits);

    // Dragging a point plays its place before the release writes it.
    let from = place(&mut view, 0., 10., 1.);
    let to = place(&mut view, 0., 12., 0.25);
    let stamp = view.session.stamp();
    for cancel in [true, false] {
        view.frame(vec![Event::PointerMoved(from), click(from, true)]);
        assert!(view.frame(vec![Event::PointerMoved(to)]).1.is_empty());
        let Some((_, _, command)) = view.editor.clip_envelope_preview(stamp) else {
            panic!("missing preview")
        };
        near(
            &written(std::slice::from_ref(command), Velocity),
            &[(2., 0.5), (12., 0.25)],
        );
        if cancel {
            assert!(view.frame(vec![press(Key::Escape)]).1.is_empty());
            assert!(view.editor.clip_envelope_preview(stamp).is_none());
            assert!(view.frame(vec![click(to, false)]).1.is_empty());
        } else {
            let edits = view.frame(vec![click(to, false)]).1;
            near(&written(&edits, Velocity), &[(2., 0.5), (12., 0.25)]);
            assert!(view.editor.clip_envelope_preview(stamp).is_none());
            apply(&mut view, &edits);
        }
    }

    // A drag on the line bends it.
    let from = place(&mut view, 0., 7., 0.375);
    let to = place(&mut view, 0., 7., 0.45);
    view.frame(vec![Event::PointerMoved(from), click(from, true)]);
    view.frame(vec![Event::PointerMoved(to)]);
    let edits = view.frame(vec![click(to, false)]).1;
    let points = written(&edits, Velocity);
    near(&points, &[(2., 0.5), (12., 0.25)]);
    assert!(points[0].curve != 0. && points[1].curve == 0.);
    apply(&mut view, &edits);

    // Delete takes the selected point, never the clip or a note behind it.
    let at = place(&mut view, 0., 2., 0.5);
    assert!(press_release(&mut view, at).is_empty());
    view.time += 1.;
    let edits = view.frame(vec![press(Key::Delete)]).1;
    near(&written(&edits, Velocity), &[(12., 0.25)]);
    apply(&mut view, &edits);
    assert!(view.frame(vec![press(Key::Delete)]).1.is_empty());

    let clip = view.session.document().manifest()["tracks"][0]["midiClips"][0].clone();
    assert_eq!(clip["notes"], before["tracks"][0]["midiClips"][0]["notes"]);
    while view.session.can_undo() {
        view.session.undo(view.session.stamp()).unwrap();
    }
    assert_eq!(view.session.document().manifest(), &before);
}

#[test]
fn the_volume_of_a_midi_clip_reads_in_decibels_and_each_envelope_resets_alone() {
    let mut view = loop_view();
    show(&mut view);
    let at = place(&mut view, 0., 1., 0.5);
    let edits = press_release(&mut view, at);
    apply(&mut view, &edits);
    select_all_points(&mut view);
    assert!(painted(&view.idle(), "Value (%)") && painted(&view.idle(), "50%"));

    pick(&mut view, "Velocity", "Volume");
    let at = place(&mut view, 0., 3., 0.5);
    let edits = press_release(&mut view, at);
    near(&written(&edits, Volume), &[(3., 0.5)]);
    apply(&mut view, &edits);
    select_all_points(&mut view);
    // NotaNum.cs:49-56 writes a true minus.
    assert!(painted(&view.idle(), "Value (dB)") && painted(&view.idle(), "−6.0 dB"));

    view.click("Reset");
    let edits = view.click("Reset Velocity");
    assert!(written(&edits, Velocity).is_empty());
    apply(&mut view, &edits);
    let clip = &view.session.document().manifest()["tracks"][0]["midiClips"][0];
    assert_eq!(clip["volumeEnvelope"].as_array().unwrap().len(), 1);
}

#[test]
fn the_notes_keep_their_selection_and_take_no_input_under_an_envelope() {
    let mut view = loop_view();
    let track = view.session.track_id(0).unwrap();
    let clip = view.session.clip_id(track, ClipKind::Midi, 0).unwrap();
    let note = view.session.note_id(clip, 0).unwrap();
    view.editor.selected_notes.insert(note);
    view.editor.note = Some(note);
    view.idle();
    show(&mut view);
    assert_eq!(view.editor.selected_notes, BTreeSet::from([note]));
    let output = view.idle();
    for name in ["Add note", "Duplicate notes"] {
        let nodes = &output
            .platform_output
            .accesskit_update
            .as_ref()
            .unwrap()
            .nodes;
        let (_, node) = nodes
            .iter()
            .find(|(_, node)| node.label() == Some(name))
            .unwrap();
        assert!(node.is_disabled(), "{name}");
    }
    // The pointer meets the envelope across the whole grid, over the note as well.
    let at = place(&mut view, 0., 0.75, 0.75);
    let edits = press_release(&mut view, at);
    assert_eq!(written(&edits, Velocity).len(), 1);
    apply(&mut view, &edits);
    assert!(
        view.frame(vec![press(Key::ArrowUp)])
            .1
            .iter()
            .all(|edit| { matches!(edit, Command::SetClipEnvelope { .. }) })
    );
    view.frame(vec![press(Key::Escape)]);
    assert_eq!(view.editor.selected_notes, BTreeSet::from([note]));
    assert!(view.click("Edit notes").is_empty());
    assert_eq!(view.editor.selected_notes, BTreeSet::from([note]));
}

// ClipEditorView.cs:180, SyncGenerate, and :333, ShowTab.
#[test]
fn generate_and_the_envelopes_take_turns_and_another_clip_opens_on_its_notes() {
    let mut view = loop_view();
    show(&mut view);
    view.click("Generate");
    view.idle();
    assert!(view.editor.tools.generate.is_open() && !view.editor.roll_envelopes.envelope());
    show(&mut view);
    assert!(!view.editor.tools.generate.is_open() && view.editor.roll_envelopes.envelope());

    view.selection.clip = Some(1);
    view.idle();
    view.idle();
    assert!(!view.editor.roll_envelopes.envelope());
    assert!(buttons(&view.idle(), "Points").next().is_none());
}

#[test]
fn an_envelope_follows_the_active_clip_of_several() {
    let mut view = loop_view();
    view.editor.clip_panel.track_mode = true;
    view.idle();
    show(&mut view);
    let at = place(&mut view, 4., 6., 0.5);
    let edits = press_release(&mut view, at);
    near(&written(&edits, Velocity), &[(6., 0.5)]);
    view.time += 1.;

    view.selection.clip = Some(1);
    view.idle();
    whole_clip(&mut view);
    assert!(view.editor.roll_envelopes.envelope());
    let at = place(&mut view, 24., 2., 0.5);
    let edits = press_release(&mut view, at);
    near(&written(&edits, Velocity), &[(2., 0.5)]);
    let track = view.session.track_id(0).unwrap();
    let second = view.session.clip_id(track, ClipKind::Midi, 1).unwrap();
    assert!(matches!(edits[0], Command::SetClipEnvelope { clip, .. } if clip == second));
}
