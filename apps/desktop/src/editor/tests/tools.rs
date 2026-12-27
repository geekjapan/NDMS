// SPDX-License-Identifier: AGPL-3.0-only

use super::*;
use eframe::egui::accesskit::{Action, ActionRequest, TreeUpdate};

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
        let (source, ctx) = fixture();
        ctx.enable_accesskit();
        let mut manifest = source.document().manifest().clone();
        let first = json!({
            "startBeat": 0, "lengthBeats": 4, "clipSourceId": 7, "notes": [
                {"pitch": 60, "start": 0.5, "length": 1.0, "velocity": 0.8, "extension": {"tag": 5},
                 "mpe": {"bend": [0.0, 0.0, 1.0, 0.8], "pressure": [0.25, 0.4, 0.75, 0.6],
                         "bendRoute": [0.0, 65.0], "liltSettings": [0.0, 4.0], "extra": "keep"}},
                {"pitch": 58, "start": 0.75, "length": 1.5, "velocity": 0.6, "muted": true},
                {"pitch": 62, "start": 2.75, "length": 0.5, "velocity": 0.7}
            ]
        });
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
                if shape.fill == MUTED && shape.rect.contains(pos))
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
                node.label()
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
    for (note, pitch) in notes[3..].iter().zip([59, 63, 66, 70]) {
        assert_eq!(note["pitch"], pitch);
        close(&note["start"], 1.75);
        close(&note["length"], 0.5);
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
