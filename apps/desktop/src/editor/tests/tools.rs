// SPDX-License-Identifier: AGPL-3.0-only

use super::*;
use eframe::egui::accesskit::{Action, ActionRequest, TreeUpdate};

mod drawing;
mod generate;
mod multi_clip;
mod multi_roll;
mod pitch_expression;
mod playhead;
mod stretch;

struct Roll {
    session: ProjectSession,
    ctx: Context,
    assets: Assets,
    editor: Editor,
    selection: Selection,
    tick: u32,
    reference: Rect,
}

impl Roll {
    fn new() -> Self {
        Self::with_chord(false)
    }

    fn with_chord(chord: bool) -> Self {
        Self::with_note_fixture(chord, |_| {})
    }

    fn with_note_fixture(chord: bool, setup: impl FnOnce(&mut Value)) -> Self {
        let (source, ctx) = fixture();
        ctx.enable_accesskit();
        let mut manifest = source.document().manifest().clone();
        let mut first = json!({
            "startBeat": 0, "lengthBeats": 4, "clipSourceId": 7, "notes": [
                {"pitch": 60, "start": 0.5, "length": 1.0, "velocity": 0.8, "extension": {"tag": 5},
                 "mpe": {"bend": [0.0, 0.0, 1.0, 0.8], "pressure": [0.25, 0.4, 0.75, 0.6],
                         "bendRoute": [0.0, 65.0], "liltSettings": [0.0, 4.0], "extra": "keep"}},
                {"pitch": 58, "start": 0.75, "length": 1.5, "velocity": 0.6, "muted": true},
                {"pitch": 62, "start": 2.75, "length": 0.5, "velocity": 0.7}
            ]
        });
        if chord {
            first["notes"][1]["start"] = json!(1.26);
            first["notes"]
                .as_array_mut()
                .unwrap()
                .push(json!({"pitch": 64, "start": 0.5, "length": 1.0, "velocity": 0.8}));
        }
        setup(&mut first["notes"]);
        let mut second = first.clone();
        second["startBeat"] = json!(4);
        second["notes"][0]["extension"] = json!({"tag": 6});
        manifest["tracks"][0]["midiClips"] = json!([first, second]);
        let session = ProjectSession::new(source.document().with_manifest(manifest).unwrap());
        let track = session.track_id(0).unwrap();
        let assets = Assets::load(session.document(), &ctx);
        let mut roll = Self {
            session,
            ctx,
            assets,
            editor: Editor::default(),
            selection: Selection {
                track,
                clip: Some(0),
            },
            tick: 0,
            reference: Rect::NOTHING,
        };
        let tone = track_color(Song::read(&roll.session, &roll.assets).tracks[0].color)
            .gamma_multiply(0.8);
        roll.reference = roll
            .frame(Vec::new())
            .0
            .shapes
            .iter()
            .find_map(|clipped| match &clipped.shape {
                Shape::Rect(shape) if shape.fill == tone => Some(shape.rect),
                _ => None,
            })
            .unwrap();
        roll
    }

    fn frame(&mut self, events: Vec<Event>) -> (egui::FullOutput, Vec<Command>) {
        self.tick += 1;
        edit_frame(
            &self.ctx,
            self.tick,
            &mut self.editor,
            &self.session,
            &Song::read(&self.session, &self.assets),
            &self.assets,
            self.selection,
            events,
        )
    }

    fn at(&self, beat: f64, pitch: u8) -> Pos2 {
        pos2(
            self.reference.left() + (beat - 0.5) as f32 * self.reference.width(),
            self.reference.center().y + (60.0 - f32::from(pitch)) * PITCH_ROW,
        )
    }

    fn key(&mut self, key: Key, modifiers: Modifiers, down: bool) {
        assert!(
            self.frame(vec![Event::Key {
                key,
                physical_key: None,
                pressed: down,
                repeat: false,
                modifiers,
            }])
            .1
            .is_empty()
        );
    }

    fn choose(&mut self, key: Key) {
        self.key(key, Modifiers::NONE, true);
        self.key(key, Modifiers::NONE, false);
    }

    fn button(
        &mut self,
        pos: Pos2,
        button: PointerButton,
        down: bool,
        modifiers: Modifiers,
    ) -> Vec<Command> {
        self.frame(vec![
            Event::PointerMoved(pos),
            Event::PointerButton {
                pos,
                button,
                pressed: down,
                modifiers,
            },
        ])
        .1
    }

    fn click(&mut self, pos: Pos2, modifiers: Modifiers) -> Vec<Command> {
        assert!(
            self.button(pos, PointerButton::Primary, true, modifiers)
                .is_empty()
        );
        self.button(pos, PointerButton::Primary, false, modifiers)
    }

    fn stroke(&mut self, points: &[Pos2]) -> Vec<Command> {
        let first = points[0];
        let last = *points.last().unwrap();
        let stamp = self.session.stamp();
        assert!(
            self.button(first, PointerButton::Primary, true, Modifiers::NONE)
                .is_empty()
        );
        for &point in &points[1..] {
            assert!(self.frame(vec![Event::PointerMoved(point)]).1.is_empty());
        }
        assert_eq!(self.session.stamp(), stamp);
        self.button(last, PointerButton::Primary, false, Modifiers::NONE)
    }

    fn focus(&mut self) {
        assert!(self.click(self.at(3.5, 58), Modifiers::NONE).is_empty());
    }

    fn apply(&mut self, commands: &[Command]) {
        self.session.apply(self.session.stamp(), commands).unwrap();
        assert!(self.frame(Vec::new()).1.is_empty());
    }

    fn undo(&mut self) {
        self.session.undo(self.session.stamp()).unwrap();
        assert!(!self.session.can_undo());
        assert!(self.frame(Vec::new()).1.is_empty());
    }

    fn painted_muted(&mut self, pos: Pos2) -> bool {
        self.frame(Vec::new()).0.shapes.iter().any(|clipped| {
            matches!(&clipped.shape, Shape::Rect(shape)
                if shape.fill == themed(MUTED) && shape.rect.contains(pos))
        })
    }

    fn notes(&self, clip: usize) -> &[Value] {
        array(&self.session.document().manifest()["tracks"][0]["midiClips"][clip]["notes"])
    }

    fn ids(&self, clip: usize) -> Vec<NoteId> {
        let id = self
            .session
            .clip_id(self.selection.track, ClipKind::Midi, clip)
            .unwrap();
        self.session.note_ids(id).unwrap().to_vec()
    }

    fn options(&mut self, labels: &[&str]) {
        let tree = self
            .frame(Vec::new())
            .0
            .platform_output
            .accesskit_update
            .unwrap();
        let mut tree = self.activate(&tree, "Tool options");
        for label in labels {
            tree = self.activate(&tree, label);
        }
        self.choose(Key::Escape);
    }

    fn activate(&mut self, tree: &TreeUpdate, label: &str) -> TreeUpdate {
        let target = tree
            .nodes
            .iter()
            .find(|(_, node)| node.label() == Some(label) || node.value() == Some(label))
            .unwrap_or_else(|| {
                panic!(
                    "missing {label}: {:?}",
                    tree.nodes
                        .iter()
                        .filter_map(|(_, n)| n.label())
                        .collect::<Vec<_>>()
                )
            })
            .0;
        let (output, edits) = self.frame(vec![Event::AccessKitActionRequest(ActionRequest {
            target,
            action: Action::Click,
            data: None,
        })]);
        assert!(edits.is_empty());
        output.platform_output.accesskit_update.unwrap()
    }

    fn control(&mut self, label: &str) -> (egui::FullOutput, Vec<Command>) {
        let tree = self
            .frame(Vec::new())
            .0
            .platform_output
            .accesskit_update
            .unwrap();
        let target = tree
            .nodes
            .iter()
            .filter(|(_, node)| node.label() == Some(label) || node.value() == Some(label))
            .min_by_key(|(_, node)| {
                (
                    node.label() != Some(label),
                    !node.supports_action(Action::Click),
                )
            })
            .unwrap_or_else(|| {
                panic!(
                    "missing {label}: {:?}",
                    tree.nodes
                        .iter()
                        .filter_map(|(_, node)| node.label())
                        .collect::<Vec<_>>(),
                )
            })
            .0;
        self.frame(vec![Event::AccessKitActionRequest(ActionRequest {
            target,
            action: Action::Click,
            data: None,
        })])
    }

    fn generate(&mut self, tool: &str, transform: bool) -> egui::FullOutput {
        assert!(self.control("Generate").1.is_empty());
        if transform {
            assert!(self.control("Transforms").1.is_empty());
        }
        assert!(self.control("Choose tool").1.is_empty());
        let (output, commands) = self.control(tool);
        assert!(commands.is_empty());
        output
    }

    fn focus_grid(&mut self) {
        let tree = self
            .frame(Vec::new())
            .0
            .platform_output
            .accesskit_update
            .unwrap();
        let target = tree
            .nodes
            .iter()
            .find(|(_, node)| {
                // The clip tab has the same name. Node order follows ids, so skip it.
                node.role() != eframe::egui::accesskit::Role::Button
                    && node
                        .label()
                        .is_some_and(|label| label.starts_with("Piano roll"))
            })
            .unwrap()
            .0;
        assert!(
            self.frame(vec![Event::AccessKitActionRequest(ActionRequest {
                target,
                action: Action::Focus,
                data: None,
            })])
            .1
            .is_empty()
        );
    }
}

fn close(value: &Value, want: f64) {
    assert!(
        (value.as_f64().unwrap() - want).abs() < 1e-6,
        "{value} != {want}"
    );
}

#[test]
fn draw_chords_secondary_and_shortcut_focus_commit_on_release() {
    let mut roll = Roll::new();
    roll.choose(Key::Num2);
    let anchor = roll.at(1.75, 59);
    assert!(roll.click(anchor, Modifiers::NONE).is_empty());
    roll.choose(Key::Num2);
    roll.options(&["Major 7"]);
    roll.focus_grid();
    let end = roll.at(2.25, 59);
    let edits = roll.stroke(&[anchor, end]);
    roll.apply(&edits);
    let notes = roll.notes(0);
    assert_eq!(notes.len(), 7);
    // The drag moves the end of the first note's grid step (PianoRollView.cs:262-266, 3284-3300).
    for (note, pitch) in notes[3..].iter().zip([59, 63, 66, 70]) {
        assert_eq!(note["pitch"], pitch);
        close(&note["start"], 1.75);
        close(&note["length"], 0.625);
    }
    assert_eq!(&roll.notes(1)[3..], &notes[3..]);
    assert_eq!(roll.editor.selected_notes.len(), 4);
    roll.undo();

    roll.choose(Key::Num1);
    roll.key(Key::Num2, Modifiers::SHIFT, true);
    roll.key(Key::Num2, Modifiers::SHIFT, false);
    roll.key(Key::Tab, Modifiers::NONE, true);
    let edits = roll.click(roll.at(2.25, 55), Modifiers::NONE);
    roll.key(Key::Tab, Modifiers::NONE, false);
    roll.apply(&edits);
    assert_eq!(roll.notes(0).len(), 7);
    roll.undo();
    assert!(roll.click(roll.at(3.5, 56), Modifiers::NONE).is_empty());
}

#[test]
fn paint_patterns_and_line_fill_sparse_pointer_moves() {
    let mut roll = Roll::new();
    roll.focus();
    roll.choose(Key::Num3);
    let at = |roll: &Roll| [roll.at(1.04, 56), roll.at(2.04, 56)];
    for (pattern, expected) in [
        ("Repeat", Some([56, 56, 56, 56, 56])),
        ("Up", Some([56, 57, 58, 59, 60])),
        ("Down", Some([56, 55, 54, 53, 52])),
        ("Random", None),
    ] {
        if pattern != "Repeat" {
            roll.options(&[pattern]);
            roll.focus_grid();
        }
        let edits = roll.stroke(&at(&roll));
        roll.apply(&edits);
        let notes = &roll.notes(0)[3..];
        assert_eq!(notes.len(), 5, "{pattern}");
        for (index, note) in notes.iter().enumerate() {
            close(&note["start"], 1.0 + index as f64 * 0.25);
            close(&note["length"], 0.25);
        }
        let pitches = notes
            .iter()
            .map(|note| note["pitch"].as_u64().unwrap())
            .collect::<Vec<_>>();
        if let Some(expected) = expected {
            assert_eq!(pitches, expected, "{pattern}");
        } else {
            assert!(pitches.iter().all(|pitch| (51..=61).contains(pitch)));
            assert!(pitches.iter().any(|&pitch| pitch != 56));
        }
        roll.undo();
    }

    roll.choose(Key::Num4);
    let points = [roll.at(2.5, 60), roll.at(1.75, 54), roll.at(1.5, 56)];
    let edits = roll.stroke(&points);
    roll.apply(&edits);
    let notes = &roll.notes(0)[3..];
    assert_eq!(notes.len(), 5);
    for (index, note) in notes.iter().enumerate() {
        close(&note["start"], 1.5 + index as f64 * 0.25);
        assert_eq!(note["pitch"], 56 + index);
    }
    roll.undo();
}

// PianoRollView.Tools.Strokes.cs:28 and 114: Up, Down and Random walk the clip's scale. Only
// Repeat asks "Keep drawn notes in the scale".
#[test]
fn paint_patterns_walk_the_scale_without_keeping_drawn_notes_in_it() {
    let mut roll = Roll::new();
    roll.editor.scale.enabled = true;
    roll.focus();
    roll.choose(Key::Num3);
    for (pattern, expected) in [
        ("Repeat", Some([56; 5])),
        ("Up", Some([55, 57, 59, 60, 62])),
        ("Down", Some([55, 53, 52, 50, 48])),
        ("Random", None),
    ] {
        if pattern != "Repeat" {
            roll.options(&[pattern]);
            roll.focus_grid();
        }
        let edits = roll.stroke(&[roll.at(1.04, 56), roll.at(2.04, 56)]);
        roll.apply(&edits);
        let pitches: Vec<_> = roll.notes(0)[3..]
            .iter()
            .map(|note| note["pitch"].as_i64().unwrap())
            .collect();
        match expected {
            Some(expected) => assert_eq!(pitches, expected, "{pattern}"),
            None => assert!(
                pitches
                    .iter()
                    .all(|&pitch| roll.editor.scale.contains(pitch as i32))
            ),
        }
        roll.undo();
    }
}

fn scheduled_pitches(session: &ProjectSession) -> Vec<u8> {
    let tempo = session.playback_tempo().unwrap();
    let timeline = ndms_midi::MidiTimeline::prepare(session.document(), &tempo, 48_000).unwrap();
    let mut pitches = Vec::new();
    timeline.arrangement_events(0, 48_000 * 8, |event| {
        if let ndms_midi::MidiEventKind::NoteOn { pitch, .. } = event.kind {
            pitches.push(pitch);
        }
    });
    pitches
}

#[test]
fn mute_erase_and_right_click_traverse_and_preserve_linked_note_identity() {
    let mut roll = Roll::new();
    let base = roll.notes(0).to_vec();
    let ids = roll.ids(0);
    let peer = roll.ids(1);
    roll.focus();
    roll.choose(Key::Num7);
    let sweep = [roll.at(1.0, 61), roll.at(1.0, 57)];
    let edits = roll.stroke(&sweep);
    roll.apply(&edits);
    for clip in [0, 1] {
        assert_eq!(roll.notes(clip)[0]["muted"], true);
        assert_eq!(roll.notes(clip)[1]["muted"], true);
        assert_eq!(roll.notes(clip)[0]["mpe"], base[0]["mpe"]);
    }
    assert_eq!(roll.ids(0), ids);
    assert_eq!(roll.ids(1), peer);
    assert_eq!(scheduled_pitches(&roll.session), [62, 62]);
    assert!(roll.painted_muted(roll.at(1.0, 60)));
    let edits = roll.stroke(&sweep);
    roll.apply(&edits);
    assert_eq!(roll.notes(0)[0]["muted"], false);
    assert_eq!(roll.notes(0)[1]["muted"], false);
    assert_eq!(scheduled_pitches(&roll.session), [60, 58, 62, 60, 58, 62]);
    assert!(!roll.painted_muted(roll.at(1.0, 60)));
    roll.session.undo(roll.session.stamp()).unwrap();
    roll.undo();
    assert_eq!(roll.notes(0), base);

    roll.choose(Key::Num5);
    assert!(
        roll.button(sweep[0], PointerButton::Primary, true, Modifiers::NONE)
            .is_empty()
    );
    assert!(roll.frame(vec![Event::PointerMoved(sweep[1])]).1.is_empty());
    roll.choose(Key::Escape);
    assert!(
        roll.button(sweep[1], PointerButton::Primary, false, Modifiers::NONE)
            .is_empty()
    );
    assert_eq!(roll.notes(0), base);

    let edits = roll.stroke(&sweep);
    roll.apply(&edits);
    assert_eq!(roll.ids(0), ids[2..]);
    assert_eq!(roll.ids(1), peer[2..]);
    roll.undo();

    let at = roll.at(3.0, 62);
    assert!(
        roll.button(at, PointerButton::Secondary, true, Modifiers::NONE)
            .is_empty()
    );
    let edits = roll.button(at, PointerButton::Secondary, false, Modifiers::NONE);
    roll.apply(&edits);
    assert_eq!(roll.ids(0), ids[..2]);
    roll.undo();
}

#[test]
fn split_at_grid_and_shift_preserves_expression_junctions_and_undo() {
    let mut roll = Roll::new();
    let base = roll.notes(0).to_vec();
    let ids = roll.ids(0);
    roll.focus();
    roll.choose(Key::Num6);
    let edits = roll.click(roll.at(1.03, 60), Modifiers::SHIFT);
    roll.apply(&edits);
    assert_eq!(roll.ids(0)[..3], ids);
    for clip in [0, 1] {
        let notes = roll.notes(clip);
        assert_eq!(notes.len(), 5);
        close(&notes[0]["length"], 0.5);
        close(&notes[3]["length"], 0.5);
        close(&notes[3]["start"], 1.0);
        assert_eq!(notes[0]["mpe"]["bend"], json!([0.0, 0.0, 0.5, 0.4]));
        assert_eq!(notes[3]["mpe"]["bend"], json!([0.0, 0.4, 0.5, 0.8]));
        assert_eq!(notes[0]["mpe"]["pressure"], json!([0.25, 0.4, 0.5, 0.5]));
        assert_eq!(notes[3]["mpe"]["pressure"], json!([0.0, 0.5, 0.25, 0.6]));
        assert_eq!(notes[3]["mpe"]["bendRoute"], base[0]["mpe"]["bendRoute"]);
        assert_eq!(
            notes[3]["mpe"]["liltSettings"],
            base[0]["mpe"]["liltSettings"]
        );
        assert_eq!(notes[3]["mpe"]["extra"], "keep");
        assert_eq!(notes[3]["extension"]["tag"], 5 + clip);
        assert_eq!(notes[4]["muted"], true);
    }
    assert_eq!(roll.editor.selected_notes.len(), 4);
    roll.undo();
    assert_eq!(roll.notes(0), base);
    assert_eq!(roll.ids(0), ids);

    roll.options(&["Cut at pointer"]);
    roll.focus_grid();
    let edits = roll.click(roll.at(1.06, 60), Modifiers::NONE);
    roll.apply(&edits);
    assert_eq!(roll.notes(0).len(), 4);
    close(&roll.notes(0)[3]["start"], 1.06);
    roll.undo();
    assert!(roll.click(roll.at(0.5, 60), Modifiers::NONE).is_empty());
}

#[test]
fn select_lasso_uses_the_path_instead_of_its_bounding_box() {
    let mut roll = Roll::new();
    roll.focus();
    roll.options(&["Lasso"]);
    roll.focus_grid();
    let path = [
        roll.at(0.3, 61),
        roll.at(1.7, 61),
        roll.at(1.4, 59),
        roll.at(0.3, 61),
    ];
    assert!(roll.stroke(&path).is_empty());
    assert_eq!(roll.editor.selected_notes, BTreeSet::from([roll.ids(0)[0]]));
    assert!(!roll.session.can_undo());
}

#[test]
fn select_note_placement_respects_click_preference_and_keeps_selection_gestures() {
    for single in [false, true] {
        for lasso in [false, true] {
            let mut roll = Roll::new();
            if lasso {
                roll.options(&["Lasso"]);
            }
            roll.editor.single_click_adds_note = single;
            let anchor = roll.at(1.75, 59);
            let edits = roll.click(anchor, Modifiers::SHIFT);
            assert!(edits.is_empty());
            for _ in 0..32 {
                assert!(roll.frame(vec![]).1.is_empty());
            }

            let first = roll.click(anchor, Modifiers::NONE);
            if single {
                roll.apply(&first);
            } else {
                assert!(first.is_empty());
                assert_eq!(roll.notes(0).len(), 3);
            }
            let second = roll.click(anchor, Modifiers::NONE);
            if single {
                assert!(second.is_empty());
            } else {
                roll.apply(&second);
            }
            assert_eq!(roll.notes(0).len(), 4);
            let note = &roll.notes(0)[3];
            assert_eq!(note["pitch"], 59);
            close(&note["start"], 1.75);
            assert_eq!(&roll.notes(1)[3..], &roll.notes(0)[3..]);
            roll.undo();

            let edits = roll.stroke(&[roll.at(0.125, 61), roll.at(0.125, 58), roll.at(1.125, 58)]);
            assert!(edits.is_empty());
            assert_eq!(roll.notes(0).len(), 3);
        }
    }

    for single in [false, true] {
        let mut roll = Roll::new();
        roll.editor.single_click_adds_note = single;
        for point in [roll.at(1.75, 59), roll.at(2.25, 57)] {
            let edits = roll.click(point, Modifiers::NONE);
            if single {
                roll.apply(&edits);
            } else {
                assert!(edits.is_empty());
            }
        }
        assert_eq!(roll.notes(0).len(), if single { 5 } else { 3 });
    }

    let mut roll = Roll::new();
    roll.focus();
    roll.choose(Key::Num2);
    let edits = roll.click(roll.at(1.75, 59), Modifiers::NONE);
    roll.apply(&edits);
    assert_eq!(roll.notes(0).len(), 4);
}

#[test]
fn generate_preview_cancel_and_selected_span_commit_hold_linked_note_identity() {
    let mut roll = Roll::new();
    let stamp = roll.session.stamp();
    let first = roll.notes(0).to_vec();
    let second = roll.notes(1).to_vec();
    let ids = [roll.ids(0), roll.ids(1)];
    roll.focus_grid();
    assert!(roll.click(roll.at(0.75, 60), Modifiers::NONE).is_empty());
    assert_eq!(roll.editor.selected_notes, BTreeSet::from([ids[0][0]]));

    roll.generate("Span", true);
    let output = roll.frame(Vec::new()).0;
    assert!(roll.editor.tools.generate.active());
    let colored: Vec<_> = output
        .shapes
        .iter()
        .filter_map(|clipped| match &clipped.shape {
            // PianoRollView.cs:398
            Shape::Rect(shape) if shape.fill == role("AccentSubtle") => Some(shape.rect),
            _ => None,
        })
        .collect();
    assert!(
        colored.iter().any(|rect| rect.width() > 200.0),
        "{colored:?}"
    );
    assert_eq!(roll.notes(0), first);
    assert_eq!(roll.notes(1), second);
    assert_eq!(roll.session.stamp(), stamp);
    roll.choose(Key::Escape);
    let cancelled = roll.frame(Vec::new()).0;
    assert!(
        !cancelled.shapes.iter().any(|clipped| {
            matches!(&clipped.shape, Shape::Rect(shape) if shape.fill == role("AccentSubtle") && shape.rect.width() > 200.0)
        }),
        "Escape left the note preview visible"
    );
    assert!(!roll.session.can_undo());
    assert_eq!(roll.notes(0), first);

    let before = cancelled.platform_output.accesskit_update.unwrap();
    assert!(
        !before
            .nodes
            .iter()
            .any(|(_, node)| node.label() == Some("Apply"))
    );
    let (reopened, commands) = roll.control("Generate");
    assert!(commands.is_empty());
    let controls = reopened.platform_output.accesskit_update.unwrap();
    assert!(
        controls
            .nodes
            .iter()
            .any(|(_, node)| node.label() == Some("Apply")),
        "{:?}",
        controls
            .nodes
            .iter()
            .filter_map(|(_, node)| node.label())
            .collect::<Vec<_>>()
    );
    assert!(roll.control("Choose tool").1.is_empty());
    assert!(roll.control("Span").1.is_empty());
    let (_, edits) = roll.control("Apply");
    assert!(matches!(
        edits.as_slice(),
        [Command::TransformMidiNotes { .. }]
    ));
    roll.apply(&edits);

    for (index, originals) in [&first, &second].into_iter().enumerate() {
        let notes = roll.notes(index);
        close(&notes[0]["length"], 3.5);
        assert_eq!(notes[0]["extension"], originals[0]["extension"]);
        let mpe = &notes[0]["mpe"];
        assert_eq!(mpe["bend"], json!([0.0, 0.0, 3.5, 0.8]));
        assert_eq!(mpe["pressure"], json!([0.875, 0.4, 2.625, 0.6]));
        assert_eq!(mpe["bendRoute"], originals[0]["mpe"]["bendRoute"]);
        assert_eq!(mpe["liltSettings"], originals[0]["mpe"]["liltSettings"]);
        assert_eq!(mpe["extra"], originals[0]["mpe"]["extra"]);
        assert_eq!(&notes[1..], &originals[1..]);
        assert_eq!(roll.ids(index), ids[index]);
    }
    assert!(roll.control("Apply").1.is_empty());
    roll.undo();
    assert_eq!(roll.notes(0), first);
    assert_eq!(roll.notes(1), second);
    assert_eq!(roll.ids(0), ids[0]);
    assert_eq!(roll.ids(1), ids[1]);
}

#[test]
fn generated_preview_sounds_in_transport_and_escape_restores_linked_material() {
    use ndms_engine::{MidiPreview, Renderer};
    use ndms_realtime::{GraphStamp, connect};

    let mut roll = Roll::new();
    let original = roll.session.document().manifest().clone();
    let stamp = roll.session.stamp();
    let graph = GraphStamp {
        generation: stamp.generation,
        revision: stamp.revision,
    };
    let mut renderer = Renderer::prepare(roll.session.document(), 48_000).unwrap();
    let readback = renderer.observe_instruments().unwrap().unwrap();
    let (mut control, mut endpoint) = connect(renderer, graph);
    let mut block = [[0.0; 2]; 128];
    roll.generate("Euclidean", false);
    let (_, commands) = roll.editor.piano_preview(roll.session.stamp()).unwrap();
    let candidate = roll.session.preview(stamp, commands).unwrap();
    let preview = MidiPreview::prepare(candidate.document(), 48_000.0).unwrap();
    control.preview_midi(graph, preview).unwrap();
    endpoint.process(&mut block);
    assert!(block.iter().flatten().all(|&sample| sample == 0.0));
    control.play();
    endpoint.process(&mut block);
    assert!(block.iter().flatten().any(|sample| sample.abs() > 1e-3));
    assert_eq!(readback.sounding_notes(0), Some([1 << 36, 0]));
    control.seek(96_000);
    endpoint.process(&mut block);
    assert_eq!(readback.sounding_notes(0), Some([1 << 36, 0]));

    roll.choose(Key::Escape);
    assert!(roll.editor.piano_preview(roll.session.stamp()).is_none());
    control.cancel_midi_preview();
    endpoint.process(&mut block);
    assert_eq!(readback.sounding_notes(0), Some([0, 0]));
    assert_eq!(control.snapshot().position, 96_256);
    control.seek(108_001);
    endpoint.process(&mut block);
    assert_eq!(readback.sounding_notes(0), Some([1 << 60, 0]));
    assert!(block.iter().flatten().any(|sample| sample.abs() > 1e-3));
    assert_eq!(control.snapshot().stamp, graph);
    assert_eq!(roll.session.stamp(), stamp);
    assert_eq!(roll.session.document().manifest(), &original);
    assert!(!roll.session.can_undo());
}

#[test]
fn euclidean_add_preserves_existing_notes_and_cancel_discards_a_new_seed() {
    let mut roll = Roll::new();
    let original = roll.notes(0).to_vec();
    let ids = roll.ids(0);
    roll.generate("Euclidean", false);
    assert!(roll.control("More…").1.is_empty());
    assert!(roll.control("New seed").1.is_empty());
    assert!(roll.control("Cancel").1.is_empty());
    assert_eq!(roll.notes(0), original);
    assert!(!roll.session.can_undo());

    assert!(roll.control("Generate").1.is_empty());
    assert!(roll.control("Choose tool").1.is_empty());
    assert!(roll.control("Euclidean").1.is_empty());
    assert!(roll.control("More…").1.is_empty());
    assert!(roll.control("Add").1.is_empty());
    let (_, commands) = roll.control("Apply");
    assert!(matches!(
        commands.as_slice(),
        [Command::TransformMidiNotes { .. }]
    ));
    roll.apply(&commands);
    assert_eq!(&roll.notes(0)[..3], original);
    assert_eq!(&roll.ids(0)[..3], ids);
    let notes = &roll.notes(0)[3..];
    assert_eq!(notes.len(), 5);
    for (note, start) in notes.iter().zip([0.0, 1.0, 1.75, 2.5, 3.25]) {
        assert_eq!(note["pitch"], 36);
        close(&note["start"], start);
        close(&note["length"], 0.125);
        close(&note["velocity"], 0.85);
    }
    assert_eq!(&roll.notes(1)[3..], notes);
    assert!(scheduled_pitches(&roll.session).contains(&36));
    roll.undo();
    assert_eq!(roll.notes(0), original);
    assert!(!scheduled_pitches(&roll.session).contains(&36));
}

#[test]
fn generate_discards_stale_preview_before_applying() {
    let mut roll = Roll::new();
    roll.generate("Span", true);
    let note = roll.ids(0)[0];
    roll.session
        .apply(
            roll.session.stamp(),
            &[Command::SetNoteVelocity {
                note,
                velocity: 0.42,
            }],
        )
        .unwrap();
    assert!(roll.control("Apply").1.is_empty());
    close(&roll.notes(0)[0]["velocity"], 0.42);
    close(&roll.notes(0)[0]["length"], 1.0);
    roll.undo();
}

#[test]
fn every_generate_tool_edits_the_roll_through_apply_and_undo() {
    let catalog = [
        ("Rhythm", false),
        ("Seed", false),
        ("Stacks", false),
        ("Euclidean", false),
        ("Melodic Steps", false),
        ("Shape", false),
        ("Arpeggiate", true),
        ("Connect", true),
        ("Ornament", true),
        ("Quantize", true),
        ("Randomize", true),
        ("Recombine", true),
        ("Span", true),
        ("Strum", true),
        ("Time Warp", true),
        ("Velocity Shaper", true),
    ];
    for (tool, transform) in catalog {
        let mut roll = Roll::with_chord(true);
        let original = roll.notes(0).to_vec();
        roll.generate(tool, transform);
        let (_, commands) = roll.control("Apply");
        assert!(
            matches!(commands.as_slice(), [Command::TransformMidiNotes { .. }]),
            "{tool}"
        );
        assert_eq!(
            roll.notes(0),
            original,
            "{tool} preview changed the project"
        );
        roll.apply(&commands);

        let notes = roll.notes(0);
        assert_ne!(notes, original, "{tool}");
        for note in notes {
            let start = note["start"].as_f64().unwrap();
            let length = note["length"].as_f64().unwrap();
            assert!(
                start >= 0.0 && length > 0.0 && start + length <= 4.0 + 1e-9,
                "{tool}: {note}"
            );
            assert!(
                (0..=127).contains(&note["pitch"].as_u64().unwrap()),
                "{tool}: {note}"
            );
        }
        let at = |pitch: u8, start: f64| {
            notes
                .iter()
                .find(|note| {
                    note["pitch"] == pitch && (note["start"].as_f64().unwrap() - start).abs() < 1e-6
                })
                .unwrap_or_else(|| panic!("{tool} did not produce pitch {pitch} at {start}"))
        };
        match tool {
            "Rhythm" => close(&at(36, 0.0)["velocity"], 0.85),
            "Seed" => {
                at(60, 0.5);
            }
            "Stacks" => {
                at(67, 0.5);
            }
            "Euclidean" => assert_eq!(notes.len(), 5),
            "Melodic Steps" => assert!(
                notes
                    .iter()
                    .all(|note| note["pitch"].as_u64().unwrap() >= 60)
            ),
            "Shape" => {
                at(66, 0.0);
            }
            "Arpeggiate" => {
                at(60, 0.5);
                at(64, 0.75);
            }
            "Connect" => {
                at(62, 1.01);
                at(60, 1.135);
            }
            "Ornament" => {
                at(61, 0.5);
                at(60, 0.625);
            }
            "Quantize" => {
                at(58, 1.25);
            }
            "Randomize" => assert_eq!(notes.len(), 4),
            "Recombine" => assert_eq!(notes.len(), 4),
            "Span" => close(&at(60, 0.5)["length"], 0.76),
            "Strum" => close(&at(64, 0.625)["length"], 0.875),
            "Time Warp" => {
                at(58, 0.5 + (0.76_f64 / 2.75).powf(2.2) * 2.75);
            }
            "Velocity Shaper" => close(
                &at(60, 0.5)["velocity"],
                0.7 + 0.35 * std::f64::consts::FRAC_1_SQRT_2,
            ),
            _ => unreachable!(),
        }
        let applied = roll.session.document().manifest().clone();
        roll.undo();
        assert_eq!(roll.notes(0), original, "{tool}");
        roll.session.redo(roll.session.stamp()).unwrap();
        assert_eq!(roll.session.document().manifest(), &applied, "{tool}");
        let dir = tempfile::tempdir().unwrap();
        let saved =
            ndms_storage::save_as(roll.session.document(), &dir.path().join("tool.nota")).unwrap();
        let reopened = ProjectDocument::open(saved.root()).unwrap();
        assert_eq!(reopened.manifest()["tracks"], applied["tracks"], "{tool}");
    }
}

#[test]
fn transform_batch_rejects_invalid_note_with_no_partial_delete_or_history() {
    let mut roll = Roll::new();
    let snapshot = roll.session.document().manifest().clone();
    let ids = roll.ids(0);
    let peer_ids = roll.ids(1);
    let stamp = roll.session.stamp();
    let clip = roll
        .session
        .clip_id(roll.selection.track, ClipKind::Midi, 0)
        .unwrap();
    let invalid = ndms_session::SessionNote {
        pitch: 128,
        start: 1.0,
        length: 0.5,
        velocity: 0.8,
        articulation: 0,
    };
    let edit = Command::TransformMidiNotes {
        clip,
        changes: vec![(ids[0], None), (ids[1], Some(invalid))],
        additions: Vec::new(),
    };
    assert!(roll.session.apply(stamp, &[edit]).is_err());
    assert_eq!(roll.session.stamp(), stamp);
    assert!(!roll.session.can_undo());
    assert_eq!(roll.session.document().manifest(), &snapshot);
    assert_eq!(roll.ids(0), ids);
    assert_eq!(roll.ids(1), peer_ids);
}

#[test]
fn f0495_hear_glides_releases_and_selects_all_notes_at_one_pitch() {
    let mut roll = Roll::with_note_fixture(false, |notes| notes[2]["pitch"] = json!(60));
    let key = roll.at(-0.08, 60);
    roll.button(key, PointerButton::Primary, true, Modifiers::SHIFT);
    assert_eq!(roll.editor.take_roll_audition(), Some((0, 60, 0.8)));
    let higher = key - vec2(0., PITCH_ROW);
    roll.frame(vec![Event::PointerMoved(higher)]);
    assert_eq!(roll.editor.take_roll_audition(), Some((0, 61, 0.8)));
    roll.button(higher, PointerButton::Primary, false, Modifiers::SHIFT);
    assert!(roll.editor.take_roll_audition().is_none());
    roll.click(key, Modifiers::COMMAND);
    assert_eq!(
        roll.editor.selected_notes,
        BTreeSet::from([roll.ids(0)[0], roll.ids(0)[2]])
    );
    assert!(roll.editor.take_roll_audition().is_none());
    let point = roll.at(1., 58);
    roll.button(point, PointerButton::Primary, true, Modifiers::NONE);
    assert_eq!(roll.editor.take_roll_audition(), Some((0, 58, 0.6)));
    roll.frame(vec![Event::PointerMoved(point - vec2(0., PITCH_ROW))]);
    assert_eq!(roll.editor.take_roll_audition(), Some((0, 59, 0.6)));
    roll.choose(Key::Escape);
    assert!(roll.editor.take_roll_audition().is_none());
    roll.button(point, PointerButton::Primary, false, Modifiers::NONE);
    roll.control("Hear");
    roll.button(point, PointerButton::Primary, true, Modifiers::NONE);
    assert!(roll.editor.take_roll_audition().is_none());
    roll.button(point, PointerButton::Primary, false, Modifiers::NONE);
    roll.button(key, PointerButton::Primary, true, Modifiers::NONE);
    assert_eq!(roll.editor.take_roll_audition(), Some((0, 60, 0.8)));
    roll.button(key, PointerButton::Primary, false, Modifiers::NONE);
    assert!(!roll.session.can_undo());
}

#[test]
fn f0495_double_click_uses_last_note_and_removes_an_existing_note() {
    let mut roll = Roll::new();
    roll.click(roll.at(1., 58), Modifiers::NONE);
    let place = roll.at(1.75, 61);
    roll.click(place, Modifiers::NONE);
    let edits = roll.click(place, Modifiers::NONE);
    roll.apply(&edits);
    assert_eq!(roll.notes(0)[3]["velocity"], 0.6);
    assert_eq!(roll.notes(0)[3]["length"], 1.5);
    roll.undo();
    let hit = roll.at(1., 60);
    roll.click(hit, Modifiers::NONE);
    let edits = roll.click(hit, Modifiers::NONE);
    roll.apply(&edits);
    assert_eq!(roll.notes(0).len(), 2);
    assert_eq!(roll.notes(1).len(), 2);
    roll.undo();
}

#[test]
fn f0495_fit_centres_the_note_range_and_switching_clips_restores_scroll_and_zoom() {
    let mut roll = Roll::new();
    roll.click(roll.at(1., 60), Modifiers::NONE);
    let zoom = roll.editor.zoom;
    roll.choose(Key::Escape);
    roll.key(Key::F, Modifiers::SHIFT, true);
    roll.key(Key::F, Modifiers::SHIFT, false);
    let height = roll.editor.pitch_row.unwrap();
    assert!(height > PITCH_ROW);
    assert_eq!(roll.editor.zoom, zoom);
    roll.control("+");
    let zoom = roll.editor.zoom;
    let high = roll.editor.high;
    roll.selection.clip = Some(1);
    roll.frame(vec![]);
    assert_ne!(roll.editor.pitch_row, Some(height));
    roll.selection.clip = Some(0);
    roll.frame(vec![]);
    assert_eq!(roll.editor.zoom, zoom);
    assert_eq!(roll.editor.high, high);
    assert_eq!(roll.editor.pitch_row, Some(height));
    assert!(!roll.session.can_undo());
}

#[test]
fn f0495_paint_and_draw_use_the_chosen_root_and_ignore_a_disabled_scale() {
    for enabled in [true, false] {
        let mut roll = Roll::new();
        roll.editor.scale.root = 2;
        roll.editor.scale.enabled = enabled;
        roll.focus();
        roll.choose(Key::Num2);
        roll.options(&["Keep drawn notes in the scale"]);
        roll.focus_grid();
        let edits = roll.click(roll.at(2.5, 60), Modifiers::NONE);
        roll.apply(&edits);
        assert_eq!(roll.notes(0)[3]["pitch"], if enabled { 59 } else { 60 });
        roll.undo();
        roll.choose(Key::Num3);
        let edits = roll.stroke(&[roll.at(1.75, 60), roll.at(2.25, 60)]);
        roll.apply(&edits);
        assert!(!roll.notes(0)[3..].is_empty());
        assert!(
            roll.notes(0)[3..]
                .iter()
                .all(|n| n["pitch"] == if enabled { 59 } else { 60 })
        );
        roll.undo();
    }
}

#[test]
fn f0495_velocity_stems_adjust_a_chord_reset_and_cancel() {
    let mut roll = Roll::with_chord(true);
    roll.control("Lanes");
    let caps = |roll: &mut Roll| {
        let mut caps = roll
            .frame(vec![])
            .0
            .shapes
            .iter()
            .filter_map(|s| match &s.shape {
                Shape::Circle(c) if (c.radius - 2.5).abs() < 0.01 => Some(c.center),
                _ => None,
            })
            .collect::<Vec<_>>();
        caps.sort_by(|a, b| a.x.total_cmp(&b.x));
        caps
    };
    let stems = caps(&mut roll);
    assert_eq!(stems.len(), 4);
    assert_eq!(stems[1].x - stems[0].x, 6.);
    roll.click(stems[0], Modifiers::NONE);
    roll.click(stems[1], Modifiers::SHIFT);
    assert_eq!(roll.editor.selected_notes.len(), 2);
    let start = stems[0];
    let end = start + vec2(0., 10.);
    roll.button(start, PointerButton::Primary, true, Modifiers::NONE);
    roll.frame(vec![Event::PointerMoved(end)]);
    assert!(roll.editor.piano_preview(roll.session.stamp()).is_some());
    roll.choose(Key::Escape);
    assert!(
        roll.button(end, PointerButton::Primary, false, Modifiers::NONE)
            .is_empty()
    );
    assert!(!roll.session.can_undo());
    let edits = roll.stroke(&[start, end]);
    assert_eq!(edits.len(), 2);
    roll.apply(&edits);
    assert!(roll.notes(0)[0]["velocity"].as_f64().unwrap() < 0.6);
    let point = caps(&mut roll)[0];
    roll.click(point, Modifiers::NONE);
    let edits = roll.click(point, Modifiers::NONE);
    assert_eq!(edits.len(), 2);
    roll.apply(&edits);
    assert_eq!(roll.notes(0)[0]["velocity"], 0.8);
    assert_eq!(roll.notes(0)[3]["velocity"], 0.8);
    roll.session.undo(roll.session.stamp()).unwrap();
    roll.undo();
}

#[test]
fn f0495_double_click_hold_shapes_one_note_with_live_modifier_changes_and_escape() {
    let mut roll = Roll::new();
    let start = roll.at(1.5, 61);
    let to = roll.at(2., 62);
    let length = roll.at(2.5, 62);
    let louder = length - vec2(0., 20.);
    let down = |roll: &mut Roll| {
        assert!(roll.click(start, Modifiers::NONE).is_empty());
        assert!(
            roll.button(start, PointerButton::Primary, true, Modifiers::NONE)
                .is_empty()
        );
        assert!(roll.frame(vec![Event::PointerMoved(to)]).1.is_empty());
        assert_eq!(roll.editor.take_roll_audition().unwrap().1, 62);
        let (_, preview) = roll.editor.piano_preview(roll.session.stamp()).unwrap();
        assert!(matches!(
            preview,
            [Command::CreateNote {
                pitch: 62,
                start: 2.,
                ..
            }]
        ));
    };
    down(&mut roll);
    roll.choose(Key::Escape);
    assert!(
        roll.button(to, PointerButton::Primary, false, Modifiers::NONE)
            .is_empty()
    );
    assert!(roll.editor.piano_preview(roll.session.stamp()).is_none());
    assert!(!roll.session.can_undo());
    roll.tick += 30;
    down(&mut roll);
    for (pos, modifiers) in [
        (to, Modifiers::SHIFT),
        (length, Modifiers::SHIFT),
        (length, Modifiers::COMMAND),
        (louder, Modifiers::COMMAND),
    ] {
        roll.tick += 1;
        let _ = roll.ctx.run(
            RawInput {
                screen_rect: Some(Rect::from_min_size(Pos2::ZERO, vec2(940., 360.))),
                time: Some(f64::from(roll.tick) / 60.),
                modifiers,
                events: vec![Event::PointerMoved(pos)],
                ..Default::default()
            },
            |ctx| {
                egui::CentralPanel::default().show(ctx, |ui| {
                    assert!(
                        roll.editor
                            .show(
                                ui,
                                &roll.session,
                                &Song::read(&roll.session, &roll.assets),
                                &roll.assets,
                                Some(roll.selection),
                                0.
                            )
                            .is_empty()
                    );
                });
            },
        );
    }
    let edits = roll.button(louder, PointerButton::Primary, false, Modifiers::COMMAND);
    assert_eq!(edits.len(), 1);
    roll.apply(&edits);
    assert_eq!(roll.notes(0)[3]["pitch"], 62);
    close(&roll.notes(0)[3]["start"], 2.);
    close(&roll.notes(0)[3]["length"], 0.125 + 0.5);
    close(&roll.notes(0)[3]["velocity"], 112. / 127.);
    roll.undo();
    assert_eq!(roll.notes(0).len(), 3);
}

#[test]
fn f2043_primary_secondary_and_hold_follow_rebindings_then_reset() {
    let mut roll = Roll::new();
    let chord = |key| egui::KeyboardShortcut::new(Modifiers::NONE, key);
    let prefs = serde_json::from_value(json!({
        "shortcuts": {
            "clip.tool.draw": chord(Key::F6),
            "clip.tool.secondary.draw": chord(Key::F7),
            "clip.tool.holdSecondary": chord(Key::F8)
        }
    }))
    .unwrap();
    editor_keys::install(&roll.ctx, &prefs);
    roll.focus();
    let anchor = roll.at(2.25, 55);
    roll.choose(Key::Num2);
    assert!(roll.click(anchor, Modifiers::NONE).is_empty());
    roll.choose(Key::F6);
    let edits = roll.click(anchor, Modifiers::NONE);
    assert!(!edits.is_empty());
    roll.apply(&edits);
    assert_eq!(roll.notes(0).len(), 4);
    roll.undo();
    let mut roll = Roll::new();
    editor_keys::install(&roll.ctx, &prefs);
    roll.focus();
    roll.key(Key::Num5, Modifiers::SHIFT, true);
    roll.key(Key::Num5, Modifiers::SHIFT, false);
    assert!(roll.editor.tools.current(true) == crate::editor::tools::Tool::Erase);
    roll.choose(Key::F7);
    assert!(roll.editor.tools.current(false) == crate::editor::tools::Tool::Select);
    assert!(roll.editor.tools.current(true) == crate::editor::tools::Tool::Draw);
    let anchor = roll.at(3.5, 54);
    roll.key(Key::Tab, Modifiers::NONE, true);
    assert!(roll.click(anchor, Modifiers::NONE).is_empty());
    roll.key(Key::Tab, Modifiers::NONE, false);
    let anchor = roll.at(1.75, 56);
    roll.key(Key::F8, Modifiers::NONE, true);
    let edits = roll.click(anchor, Modifiers::NONE);
    roll.key(Key::F8, Modifiers::NONE, false);
    assert!(!edits.is_empty());
    roll.apply(&edits);
    assert_eq!(roll.notes(0).len(), 4);
    roll.undo();
    let anchor = roll.at(2.75, 58);
    assert!(roll.click(anchor, Modifiers::NONE).is_empty());
    editor_keys::install(&roll.ctx, &Default::default());
    roll.choose(Key::Num2);
    assert!(!roll.click(anchor, Modifiers::NONE).is_empty());
}

#[test]
fn f2043_fit_and_quantize_follow_the_grid_keys_and_preserve_note_expression() {
    let mut roll = Roll::with_note_fixture(false, |notes| notes[0]["start"] = json!(0.53));
    let initial = roll.session.document().manifest().clone();
    let prefs = serde_json::from_value(json!({"shortcuts":{
        "roll.quantize":egui::KeyboardShortcut::new(Modifiers::NONE,Key::F6),
        "roll.fitNotes":egui::KeyboardShortcut::new(Modifiers::NONE,Key::F7)
    }}))
    .unwrap();
    editor_keys::install(&roll.ctx, &prefs);
    let note = roll.reference.center();
    assert!(roll.click(note, Modifiers::NONE).is_empty());
    roll.choose(Key::Q);
    let before = roll.editor.pitch_row;
    roll.choose(Key::F7);
    assert_ne!(roll.editor.pitch_row, before);
    let actual = roll.frame(vec![press(Key::F6)]).1;
    assert_eq!(actual.len(), 1);
    let expected = roll
        .editor
        .roll_command(
            &roll.session,
            &Song::read(&roll.session, &roll.assets),
            roll.selection,
            crate::settings::Shortcut::RollQuantize,
        )
        .unwrap();
    assert_eq!(actual, expected);
    roll.apply(&actual);
    close(&roll.notes(0)[0]["start"], 0.5);
    assert_eq!(
        roll.notes(0)[0]["mpe"],
        initial["tracks"][0]["midiClips"][0]["notes"][0]["mpe"]
    );
    roll.undo();
    assert_eq!(roll.session.document().manifest(), &initial);
}
