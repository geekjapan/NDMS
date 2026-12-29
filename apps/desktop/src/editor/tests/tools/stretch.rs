// SPDX-License-Identifier: AGPL-3.0-only

use super::multi_roll::{at, grid, roll_with_clips};
use super::*;

impl Roll {
    fn held(&mut self, events: Vec<Event>, modifiers: Modifiers) -> Vec<Command> {
        self.tick += 1;
        let song = Song::read(&self.session, &self.assets);
        let input = RawInput {
            screen_rect: Some(Rect::from_min_size(Pos2::ZERO, vec2(940., 360.))),
            time: Some(f64::from(self.tick) / 60.),
            events,
            modifiers,
            ..Default::default()
        };
        let mut commands = Vec::new();
        let _ = self.ctx.run(input, |ctx| {
            egui::CentralPanel::default().show(ctx, |ui| {
                commands = self.editor.show(
                    ui,
                    &self.session,
                    &song,
                    &self.assets,
                    Some(self.selection),
                    0.,
                );
            });
        });
        commands
    }

    fn alt_press(&mut self, from: Pos2, to: Pos2, modifiers: Modifiers) {
        let press = Event::PointerButton {
            pos: from,
            button: PointerButton::Primary,
            pressed: true,
            modifiers: Modifiers::ALT,
        };
        assert!(
            self.held(vec![Event::PointerMoved(from), press], Modifiers::ALT)
                .is_empty()
        );
        let stamp = self.session.stamp();
        assert!(
            self.held(vec![Event::PointerMoved(to)], modifiers)
                .is_empty()
        );
        assert_eq!(self.session.stamp(), stamp);
    }

    fn stretch(&mut self, from: Pos2, to: Pos2, modifiers: Modifiers) -> Vec<Command> {
        self.alt_press(from, to, modifiers);
        let release = Event::PointerButton {
            pos: to,
            button: PointerButton::Primary,
            pressed: false,
            modifiers,
        };
        self.held(vec![release], modifiers)
    }

    fn select(&mut self, notes: &[(f64, u8)]) {
        for (index, &(beat, pitch)) in notes.iter().enumerate() {
            let modifiers = if index == 0 {
                Modifiers::NONE
            } else {
                Modifiers::SHIFT
            };
            assert!(self.click(self.at(beat, pitch), modifiers).is_empty());
        }
    }

    fn edge(&self, beat: f64, pitch: u8, right: bool) -> Pos2 {
        self.at(beat, pitch) + vec2(if right { -2. } else { 2. }, 4.)
    }
}

const ALL: [(f64, u8); 3] = [(1., 60), (1.75, 58), (3., 62)];

fn spans(notes: &[Value], expected: &[(f64, f64)]) {
    for (index, (note, &(start, length))) in notes.iter().zip(expected).enumerate() {
        for (field, wanted) in [("start", start), ("length", length)] {
            let value = note[field].as_f64().unwrap();
            assert!(
                (value - wanted).abs() < 1e-4,
                "note {index} {field}: {value}, not {wanted}"
            );
        }
    }
}

#[test]
fn f0495_alt_on_an_outer_edge_scales_the_selection_about_the_far_note_on_in_one_undo() {
    // The first and last note-ons are 2.25 beats apart. Moving either to 1.625 halves that span.
    for (beat, pitch, right, movement, starts) in [
        (3.25, 62, true, -1.125, [0.5, 0.625, 1.625]),
        (2.75, 62, false, -1.125, [0.5, 0.625, 1.625]),
        (0.5, 60, false, 1.125, [1.625, 1.75, 2.75]),
        (1.5, 60, true, 1.125, [1.625, 1.75, 2.75]),
        // An inner note scales from the first note-on. Its left edge moves against the pointer.
        (0.75, 58, false, 1.125, [0.5, 0.625, 1.625]),
        (2.25, 58, true, -1.125, [0.5, 0.625, 1.625]),
    ] {
        let mut roll = Roll::new();
        let before = roll.session.document().manifest().clone();
        let ids = [roll.ids(0), roll.ids(1)];
        roll.select(&ALL);
        let from = roll.edge(beat, pitch, right);
        let to = roll.edge(beat + movement, pitch, right);
        roll.alt_press(from, to, Modifiers::ALT);
        let stamp = roll.session.stamp();
        let (_, commands) = roll.editor.piano_preview(stamp).expect("stretch preview");
        let preview = roll.session.preview(stamp, commands).unwrap();
        let preview = preview.document().manifest().clone();
        assert_eq!(roll.session.document().manifest(), &before);
        roll.choose(Key::Escape);
        assert!(
            roll.button(to, PointerButton::Primary, false, Modifiers::ALT)
                .is_empty()
        );
        assert!(!roll.session.can_undo());

        let edits = roll.stretch(from, to, Modifiers::ALT);
        roll.apply(&edits);
        assert_eq!(roll.session.document().manifest(), &preview);
        assert_eq!([roll.ids(0), roll.ids(1)], ids);
        for clip in [0, 1] {
            let notes = roll.notes(clip);
            spans(
                notes,
                &[(starts[0], 0.5), (starts[1], 0.75), (starts[2], 0.25)],
            );
            let mpe = &notes[0]["mpe"];
            for (field, times) in [("bend", [0., 0.5]), ("pressure", [0.125, 0.375])] {
                for (index, time) in times.into_iter().enumerate() {
                    let value = mpe[field][index * 2].as_f64().unwrap();
                    assert!((value - time).abs() < 1e-4, "{field}: {value}");
                }
            }
            assert_eq!(mpe["extra"], "keep");
            assert_eq!(notes[0]["extension"], json!({"tag": 5 + clip}));
            assert_eq!(notes[1]["muted"], true);
        }
        roll.undo();
        assert_eq!(roll.session.document().manifest(), &before);
        roll.session.redo(roll.session.stamp()).unwrap();
        assert_eq!(roll.session.document().manifest(), &preview);
    }
}

#[test]
fn f0495_a_stretch_of_one_note_or_a_chord_keeps_the_shared_start() {
    let chord = || {
        Roll::with_note_fixture(true, |notes| {
            notes[3]["length"] = json!(2.);
        })
    };
    // The longest note of the chord supplies the span. The left edge moves against the pointer.
    for (right, movement) in [(false, 1.), (true, -1.)] {
        let mut roll = chord();
        roll.select(&[(1., 60), (1., 64)]);
        let beat = if right { 1.5 } else { 0.5 };
        let from = roll.edge(beat, 60, right);
        let to = roll.edge(beat + movement, 60, right);
        let edits = roll.stretch(from, to, Modifiers::ALT);
        roll.apply(&edits);
        let notes = roll.notes(0);
        spans(notes, &[(0.5, 0.5), (1.26, 1.5), (2.75, 0.5), (0.5, 1.)]);
    }
    for (right, movement) in [(false, -0.5), (true, 0.5)] {
        let mut roll = Roll::new();
        let beat = if right { 1.5 } else { 0.5 };
        let from = roll.edge(beat, 60, right);
        let to = roll.edge(beat + movement, 60, right);
        let edits = roll.stretch(from, to, Modifiers::ALT);
        roll.apply(&edits);
        spans(roll.notes(0), &[(0.5, 1.5), (0.75, 1.5), (2.75, 0.5)]);
        // A longer note takes its drawn pitch along.
        let bend = roll.notes(0)[0]["mpe"]["bend"][2].as_f64().unwrap();
        assert!((bend - 1.5).abs() < 1e-4, "{bend}");
        // The next drawn note keeps the length from before the stretch.
        assert_eq!(roll.editor.draw_defaults, Some((1., 0.8)));
    }
}

#[test]
fn f0495_a_stretch_snaps_until_shift_leaves_the_grid() {
    for (modifiers, scale) in [
        (Modifiers::ALT, 0.5),
        (Modifiers::NONE, 0.5),
        (Modifiers::SHIFT, 1.15 / 2.25),
        (Modifiers::ALT | Modifiers::SHIFT, 1.15 / 2.25),
    ] {
        let mut roll = Roll::new();
        roll.select(&ALL);
        let from = roll.edge(3.25, 62, true);
        let to = roll.edge(2.15, 62, true);
        let edits = roll.stretch(from, to, modifiers);
        roll.apply(&edits);
        spans(
            roll.notes(0),
            &[
                (0.5, scale),
                (0.5 + 0.25 * scale, 1.5 * scale),
                (0.5 + 2.25 * scale, 0.5 * scale),
            ],
        );
    }
    let mut roll = Roll::new();
    roll.select(&ALL);
    let edge = roll.edge(3.25, 62, true);
    let away = roll.edge(2.15, 62, true);
    roll.alt_press(edge, away, Modifiers::ALT);
    assert!(
        roll.held(vec![Event::PointerMoved(edge)], Modifiers::ALT)
            .is_empty()
    );
    assert!(
        roll.button(edge, PointerButton::Primary, false, Modifiers::ALT)
            .is_empty(),
        "a stretch back to the press changes nothing"
    );
    assert!(!roll.session.can_undo());
}

#[test]
fn f0495_a_stretch_stops_at_the_clip_edge_and_the_shortest_note() {
    // The clip ends at beat 4 and no note may become shorter than the 1/32 grid step.
    for (movement, modifiers, scale) in [
        (2., Modifiers::ALT, 2.75 / 2.25),
        (2., Modifiers::SHIFT, 3.5 / 2.75),
        (-3.2, Modifiers::ALT, 0.625 / 2.25),
        (-3.2, Modifiers::SHIFT, 0.25),
    ] {
        let mut roll = Roll::new();
        roll.select(&ALL);
        let from = roll.edge(3.25, 62, true);
        let to = roll.edge(3.25 + movement, 62, true);
        let edits = roll.stretch(from, to, modifiers);
        roll.apply(&edits);
        spans(
            roll.notes(0),
            &[
                (0.5, scale),
                (0.5 + 0.25 * scale, 1.5 * scale),
                (0.5 + 2.25 * scale, 0.5 * scale),
            ],
        );
    }
}

#[test]
fn f0495_a_stretch_spans_clips_and_keeps_every_note_inside_its_own() {
    // The 1/8 grid puts the last note-on at beat 9.5, or at beat 8 where its clip starts.
    for (movement, scale) in [(1.25, 7. / 5.75), (-2., 5.5 / 5.75)] {
        let mut roll = roll_with_clips(false, false, |manifest| {
            for track in [0, 1] {
                manifest["tracks"][track]["midiClips"][0]["notes"][0]["length"] = json!(1.);
            }
            [(0, 1), (1, 0)]
        });
        let before = roll.session.document().manifest().clone();
        let (canvas, _) = grid(&mut roll);
        roll.click(at(canvas, 2.75, 60), Modifiers::NONE);
        roll.click(at(canvas, 8.5, 63), Modifiers::SHIFT);
        let from = at(canvas, 9.25, 63) - vec2(2., 0.);
        let to = from + vec2(movement * canvas.width() / 11., 0.);
        let edits = roll.stretch(from, to, Modifiers::ALT);
        roll.apply(&edits);
        let after = roll.session.document().manifest().clone();
        let first = array(&after["tracks"][0]["midiClips"][0]["notes"]);
        let second = array(&after["tracks"][1]["midiClips"][0]["notes"]);
        let scale = f64::from(scale);
        spans(first, &[(0.5, scale), (3.5, 0.5)]);
        spans(second, &[(2.5 + 5.75 * scale - 8., scale), (1.25, 0.25)]);
        roll.undo();
        assert_eq!(roll.session.document().manifest(), &before);
        roll.session.redo(roll.session.stamp()).unwrap();
        assert_eq!(roll.session.document().manifest(), &after);
    }
    // A repetition of a loop scales the source note from where it is heard.
    let mut roll = roll_with_clips(true, false, |_| [(0, 1), (1, 0)]);
    let (canvas, _) = grid(&mut roll);
    let from = at(canvas, 9.75, 58) - vec2(2., 0.);
    let edits = roll.stretch(
        from,
        from + vec2(canvas.width() * 0.75 / 11., 0.),
        Modifiers::ALT,
    );
    roll.apply(&edits);
    spans(roll.notes(1), &[(1.25, 1.25)]);
}

#[test]
fn f0495_auto_expand_grows_the_clip_around_a_stretch_and_keeps_controllers_in_time() {
    let mut roll = roll_with_clips(false, false, |m| {
        m["tracks"][0]["midiClips"][0]["controllers"] =
            json!([{"ctl": 11, "beats": [0.2], "values": [0.7]}]);
        [(0, 1), (1, 0)]
    });
    let before = roll.session.document().manifest().clone();
    let (canvas, _) = grid(&mut roll);
    roll.editor.clip_panel.expand_notes = true;
    roll.click(at(canvas, 2.75, 60), Modifiers::NONE);
    roll.click(at(canvas, 5.75, 62), Modifiers::SHIFT);
    let from = at(canvas, 2.53, 60);
    let to = from - vec2(canvas.width() / 11., 0.);
    roll.alt_press(from, to, Modifiers::ALT);
    let stamp = roll.session.stamp();
    let (_, commands) = roll.editor.piano_preview(stamp).expect("stretch preview");
    let preview = roll.session.preview(stamp, commands).unwrap();
    let expected = preview.document().manifest().clone();
    let clip = &expected["tracks"][0]["midiClips"][0];
    // Beat 2.5 moves to 1.5 about the last note-on at beat 5.5.
    let near = |value: &Value, wanted: f64| {
        let value = value.as_f64().unwrap();
        assert!((value - wanted).abs() < 1e-4, "{value}, not {wanted}");
    };
    near(&clip["startBeat"], 1.5);
    near(&clip["lengthBeats"], 4. + 2. / 3.);
    near(&clip["controllers"][0]["beats"][0], 0.7);
    spans(array(&clip["notes"]), &[(0., 2. / 3.), (4., 2. / 3.)]);
    near(&clip["notes"][1]["mpe"]["pressure"][0], 1. / 3.);
    assert_eq!(roll.session.document().manifest(), &before);
    let edits = roll.held(
        vec![Event::PointerButton {
            pos: to,
            button: PointerButton::Primary,
            pressed: false,
            modifiers: Modifiers::ALT,
        }],
        Modifiers::ALT,
    );
    roll.apply(&edits);
    assert_eq!(roll.session.document().manifest(), &expected);
    roll.undo();
    assert_eq!(roll.session.document().manifest(), &before);
    roll.session.redo(roll.session.stamp()).unwrap();
    assert_eq!(roll.session.document().manifest(), &expected);
}
