// SPDX-License-Identifier: AGPL-3.0-only

use super::*;

struct Roll {
    session: ProjectSession,
    ctx: Context,
    assets: Assets,
    editor: Editor,
    selection: Selection,
    tick: u32,
}

impl Roll {
    fn new() -> Self {
        let (source, ctx) = fixture();
        let mut manifest = source.document().manifest().clone();
        let notes = json!([
            {"pitch": 60, "start": 0.5, "length": 0.5, "velocity": 0.8, "mpe": {"bend": [0.0, 0.2]}},
            {"pitch": 58, "start": 2.0, "length": 0.5, "velocity": 0.6},
            {"pitch": 61, "start": 3.25, "length": 0.5, "velocity": 0.7}
        ]);
        manifest["tracks"][0]["midiClips"] = json!([
            {"startBeat": 0, "lengthBeats": 4, "clipSourceId": 7, "notes": notes},
            {"startBeat": 4, "lengthBeats": 4, "clipSourceId": 7, "notes": notes}
        ]);
        let session = ProjectSession::new(source.document().with_manifest(manifest).unwrap());
        let assets = Assets::load(session.document(), &ctx);
        let track = session.track_id(0).unwrap();
        Self {
            session,
            ctx,
            assets,
            editor: Editor::default(),
            selection: Selection {
                track,
                clip: Some(0),
            },
            tick: 0,
        }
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

    fn button(&mut self, pos: Pos2, pressed: bool, modifiers: Modifiers) -> Vec<Command> {
        self.frame(vec![
            Event::PointerMoved(pos),
            Event::PointerButton {
                pos,
                button: PointerButton::Primary,
                pressed,
                modifiers,
            },
        ])
        .1
    }

    fn click(&mut self, pos: Pos2, modifiers: Modifiers) {
        assert!(self.button(pos, true, modifiers).is_empty());
        assert!(self.button(pos, false, modifiers).is_empty());
    }

    fn key(&mut self, key: Key, modifiers: Modifiers) -> Vec<Command> {
        self.frame(
            [true, false]
                .into_iter()
                .map(|pressed| Event::Key {
                    key,
                    physical_key: None,
                    pressed,
                    repeat: false,
                    modifiers,
                })
                .collect(),
        )
        .1
    }

    fn rects(&mut self, fill: egui::Color32) -> Vec<Rect> {
        self.frame(Vec::new())
            .0
            .shapes
            .iter()
            .filter_map(|shape| match &shape.shape {
                Shape::Rect(rect) if rect.fill == fill => Some(rect.rect),
                _ => None,
            })
            .collect()
    }

    fn notes(&mut self) -> [Rect; 3] {
        let color = Song::read(&self.session, &self.assets).tracks[0].color;
        self.rects(track_color(color).gamma_multiply(0.8))
            .try_into()
            .unwrap()
    }

    fn ids(&self) -> Vec<NoteId> {
        let clip = self
            .session
            .clip_id(
                self.selection.track,
                ClipKind::Midi,
                self.selection.clip.unwrap(),
            )
            .unwrap();
        self.session.note_ids(clip).unwrap().to_vec()
    }

    fn apply(&mut self, commands: &[Command]) {
        self.session
            .apply_manual(self.session.stamp(), commands)
            .unwrap();
    }
}

#[test]
fn shift_toggle_additive_marquee_and_primary_select_all_follow_grid_focus() {
    let mut roll = Roll::new();
    let [first, second, third] = roll.notes();
    let centers = |roll: &mut Roll| {
        roll.rects(themed(AMBER))
            .into_iter()
            .map(|rect| rect.center())
            .collect::<Vec<_>>()
    };
    assert!(roll.key(Key::A, Modifiers::COMMAND).is_empty());
    assert!(centers(&mut roll).is_empty());

    roll.click(first.center(), Modifiers::NONE);
    roll.click(second.center(), Modifiers::SHIFT);
    assert_eq!(centers(&mut roll), [first.center(), second.center()]);
    roll.click(first.center(), Modifiers::NONE);
    assert_eq!(centers(&mut roll), [first.center(), second.center()]);
    roll.click(second.center(), Modifiers::SHIFT);
    assert_eq!(centers(&mut roll), [first.center()]);

    let marquee_start = third.min - vec2(5.0, 3.0);
    let marquee_end = third.max + vec2(5.0, 2.0);
    assert!(
        roll.button(marquee_start, true, Modifiers::SHIFT)
            .is_empty()
    );
    assert!(
        roll.frame(vec![Event::PointerMoved(marquee_end)])
            .1
            .is_empty()
    );
    assert!(roll.button(marquee_end, false, Modifiers::SHIFT).is_empty());
    assert_eq!(centers(&mut roll), [first.center(), third.center()]);

    assert!(
        roll.key(Key::A, Modifiers::COMMAND | Modifiers::SHIFT)
            .is_empty()
    );
    assert_eq!(centers(&mut roll), [first.center(), third.center()]);
    assert!(
        roll.key(Key::A, Modifiers::COMMAND | Modifiers::CTRL)
            .is_empty()
    );
    assert_eq!(
        centers(&mut roll),
        [first.center(), second.center(), third.center()]
    );
    assert!(roll.key(Key::Escape, Modifiers::NONE).is_empty());
    assert!(centers(&mut roll).is_empty());
    assert!(
        roll.key(Key::A, Modifiers::COMMAND | Modifiers::MAC_CMD)
            .is_empty()
    );
    assert_eq!(centers(&mut roll).len(), 3);
    roll.selection.clip = Some(1);
    assert!(centers(&mut roll).is_empty());
    assert!(roll.key(Key::ArrowRight, Modifiers::NONE).is_empty());
}

#[test]
fn group_drag_previews_without_writing_and_commits_bounded_offsets_in_one_undo() {
    let mut roll = Roll::new();
    let [first, second, third] = roll.notes();
    roll.click(first.center(), Modifiers::NONE);
    roll.key(Key::A, Modifiers::COMMAND);
    let before = roll.session.document().manifest().clone();
    let start = first.center();
    let finish = pos2(second.center().x, first.center().y - PITCH_ROW);
    assert!(roll.button(start, true, Modifiers::NONE).is_empty());
    let (preview, edits) = roll.frame(vec![Event::PointerMoved(finish)]);
    assert!(edits.is_empty());
    assert_eq!(roll.session.document().manifest(), &before);
    let shift = vec2((second.left() - first.left()) / 6.0, -PITCH_ROW);
    for note in [first, second, third] {
        let expected = note.translate(shift);
        assert!(preview.shapes.iter().any(|shape| matches!(&shape.shape,
            // PianoRollView.cs:398
            Shape::Rect(rect) if rect.fill == role("AccentSubtle")
                && rect.rect.min.distance(expected.min) < 0.01
                && rect.rect.max.distance(expected.max) < 0.01
        )));
    }
    let edits = roll.button(finish, false, Modifiers::NONE);
    assert!(!edits.is_empty());
    roll.apply(&edits);

    let mut expected = before.clone();
    for clip in 0..2 {
        for (index, start) in [0.75, 2.25, 3.5].into_iter().enumerate() {
            let note = &mut expected["tracks"][0]["midiClips"][clip]["notes"][index];
            note["start"] = json!(start);
            note["pitch"] = json!([61, 59, 62][index]);
        }
    }
    assert_eq!(roll.session.document().manifest(), &expected);
    roll.session.undo(roll.session.stamp()).unwrap();
    assert_eq!(roll.session.document().manifest(), &before);
    assert!(!roll.session.can_undo());
}

#[test]
fn cancelled_drag_preserves_selection_and_deleted_notes_invalidate_active_gestures() {
    let mut roll = Roll::new();
    let [first, second, _] = roll.notes();
    let ids = roll.ids();
    roll.click(first.center(), Modifiers::NONE);
    roll.click(second.center(), Modifiers::SHIFT);
    let start = first.center();
    let finish = start + vec2(26.0, 0.0);
    roll.button(start, true, Modifiers::NONE);
    assert!(roll.frame(vec![Event::PointerMoved(finish)]).1.is_empty());
    assert!(roll.key(Key::Escape, Modifiers::NONE).is_empty());
    assert!(roll.button(finish, false, Modifiers::NONE).is_empty());
    assert_eq!(roll.rects(themed(AMBER)).len(), 2);
    assert!(!roll.session.can_undo());

    roll.button(start, true, Modifiers::NONE);
    roll.frame(vec![Event::PointerMoved(finish)]);
    roll.apply(&[Command::DeleteNote { note: ids[0] }]);
    assert!(roll.button(finish, false, Modifiers::NONE).is_empty());
    assert_eq!(roll.rects(themed(AMBER)).len(), 1);
    let nudged = roll.key(Key::ArrowRight, Modifiers::NONE);
    assert!(matches!(&nudged[..], [Command::MoveNote { note, .. }] if *note == ids[1]));

    let start = roll.rects(themed(AMBER))[0].center();
    roll.button(start, true, Modifiers::NONE);
    roll.frame(vec![Event::PointerMoved(finish)]);
    assert!(roll.frame(vec![Event::PointerGone]).1.is_empty());
    assert!(roll.button(finish, false, Modifiers::NONE).is_empty());
}

#[test]
fn trimmed_group_never_moves_in_the_opposite_direction_or_jumps_to_a_boundary() {
    let mut roll = Roll::new();
    let clip = roll
        .session
        .clip_id(roll.selection.track, ClipKind::Midi, 0)
        .unwrap();
    roll.apply(&[Command::TrimMidiClipStart {
        clip,
        start_beat: 0.75,
    }]);
    let [_, second, _] = roll.notes();
    roll.click(second.center(), Modifiers::NONE);
    roll.key(Key::A, Modifiers::COMMAND);
    assert_eq!(roll.rects(themed(AMBER)).len(), 3);
    assert!(roll.key(Key::ArrowLeft, Modifiers::NONE).is_empty());
    assert!(roll.key(Key::ArrowRight, Modifiers::NONE).is_empty());
    let start = second.center();
    let end = start - vec2(30.0, 0.0);
    roll.button(start, true, Modifiers::NONE);
    roll.frame(vec![Event::PointerMoved(end)]);
    assert!(roll.button(end, false, Modifiers::NONE).is_empty());
}

#[test]
fn group_arrows_move_by_visible_rows_but_octaves_keep_the_semitone_interval() {
    let mut roll = Roll::new();
    roll.apply(&[Command::SetPianoFold {
        track: roll.selection.track,
        on: true,
    }]);
    let [first, second, _] = roll.notes();
    let ids = roll.ids();
    roll.click(first.center(), Modifiers::NONE);
    roll.click(second.center(), Modifiers::SHIFT);
    assert!(roll.key(Key::ArrowDown, Modifiers::NONE).is_empty());
    assert_eq!(
        roll.key(Key::ArrowUp, Modifiers::NONE),
        [
            Command::SetNotePitch {
                note: ids[0],
                pitch: 61
            },
            Command::SetNotePitch {
                note: ids[1],
                pitch: 60
            },
        ]
    );
    assert_eq!(
        roll.key(Key::ArrowUp, Modifiers::SHIFT),
        [
            Command::SetNotePitch {
                note: ids[0],
                pitch: 72
            },
            Command::SetNotePitch {
                note: ids[1],
                pitch: 70
            },
        ]
    );
}

#[test]
fn group_length_and_velocity_shortcuts_change_only_their_own_field() {
    let mut roll = Roll::new();
    let [first, second, _] = roll.notes();
    roll.click(first.center(), Modifiers::NONE);
    roll.click(second.center(), Modifiers::SHIFT);
    let original = roll.session.document().manifest().clone();
    for (key, modifiers, field, values) in [
        (Key::ArrowRight, Modifiers::SHIFT, "length", [0.625, 0.625]),
        (Key::ArrowLeft, Modifiers::SHIFT, "length", [0.375, 0.375]),
        (
            Key::ArrowUp,
            Modifiers::ALT,
            "velocity",
            [112.0 / 127.0, 86.0 / 127.0],
        ),
        (
            Key::ArrowDown,
            Modifiers::ALT | Modifiers::SHIFT,
            "velocity",
            [101.0 / 127.0, 75.0 / 127.0],
        ),
    ] {
        let edits = roll.key(key, modifiers);
        assert_eq!(edits.len(), 2, "{key:?} {modifiers:?}");
        roll.apply(&edits);
        let mut expected = original.clone();
        for clip in 0..2 {
            for (index, value) in values.into_iter().enumerate() {
                expected["tracks"][0]["midiClips"][clip]["notes"][index][field] = json!(value);
            }
        }
        assert_eq!(roll.session.document().manifest(), &expected);
        roll.session.undo(roll.session.stamp()).unwrap();
        assert_eq!(roll.session.document().manifest(), &original);
    }
}

#[test]
fn horizontal_nudge_and_delete_edit_the_selection_in_one_undo_each() {
    let mut roll = Roll::new();
    let [first, second, _] = roll.notes();
    roll.click(first.center(), Modifiers::NONE);
    roll.click(second.center(), Modifiers::SHIFT);
    let before = roll.session.document().manifest().clone();
    let nudge = roll.key(Key::ArrowLeft, Modifiers::NONE);
    roll.apply(&nudge);
    let mut expected = before.clone();
    for clip in 0..2 {
        expected["tracks"][0]["midiClips"][clip]["notes"][0]["start"] = json!(0.375);
        expected["tracks"][0]["midiClips"][clip]["notes"][1]["start"] = json!(1.875);
    }
    assert_eq!(roll.session.document().manifest(), &expected);
    roll.session.undo(roll.session.stamp()).unwrap();
    assert_eq!(roll.session.document().manifest(), &before);
    assert!(!roll.session.can_undo());

    let delete = roll.key(Key::Delete, Modifiers::NONE);
    roll.apply(&delete);
    assert_eq!(roll.ids().len(), 1);
    assert!(roll.rects(themed(AMBER)).is_empty());
    roll.session.undo(roll.session.stamp()).unwrap();
    assert_eq!(roll.session.document().manifest(), &before);
    assert!(!roll.session.can_undo());
}

#[test]
fn single_note_drag_preserves_pitch_movement_and_right_edge_resize() {
    let mut roll = Roll::new();
    let [first, second, _] = roll.notes();
    let note = roll.ids()[0];
    let pixels_per_beat = (second.left() - first.left()) / 1.5;
    let start = first.center();
    let finish = start + vec2(pixels_per_beat * 0.5, -PITCH_ROW);
    assert!(roll.button(start, true, Modifiers::NONE).is_empty());
    assert!(roll.frame(vec![Event::PointerMoved(finish)]).1.is_empty());
    assert_eq!(
        roll.button(finish, false, Modifiers::NONE),
        [
            Command::MoveNote { note, start: 1.0 },
            Command::SetNotePitch { note, pitch: 61 },
        ]
    );

    let edge = pos2(first.right() - 2.0, first.center().y);
    let resized = edge + vec2(pixels_per_beat * 0.25, 0.0);
    assert!(roll.button(edge, true, Modifiers::NONE).is_empty());
    assert!(roll.frame(vec![Event::PointerMoved(resized)]).1.is_empty());
    assert_eq!(
        roll.button(resized, false, Modifiers::NONE),
        [Command::SetNoteLength { note, length: 0.75 },]
    );
}

fn duplicate_fixture(configure: impl FnOnce(&mut Value)) -> Roll {
    let mut roll = Roll::new();
    let mut manifest = roll.session.document().manifest().clone();
    configure(&mut manifest["tracks"][0]["midiClips"]);
    roll.session
        .replace(roll.session.document().with_manifest(manifest).unwrap());
    roll.selection.track = roll.session.track_id(0).unwrap();
    roll
}

fn select_first_two(roll: &mut Roll) {
    let [first, second, _] = roll.notes();
    roll.click(second.center(), Modifiers::NONE);
    roll.click(first.center(), Modifiers::SHIFT);
}

fn feedback(roll: &mut Roll, message: &str) {
    let (frame, commands) = roll.frame(Vec::new());
    assert!(commands.is_empty());
    assert!(
        frame.shapes.iter().any(|shape| matches!(
            &shape.shape,
            Shape::Text(text) if text.galley.text() == message
        )),
        "missing feedback: {message}"
    );
}

#[test]
fn group_duplicate_button_and_shortcuts_select_copies_and_commit_once() {
    for shortcut in [
        None,
        Some(Modifiers::COMMAND | Modifiers::CTRL),
        Some(Modifiers::COMMAND | Modifiers::MAC_CMD),
    ] {
        let mut roll = duplicate_fixture(|clips| {
            for clip in clips.as_array_mut().unwrap() {
                clip["lengthBeats"] = json!(8);
                let notes = clip["notes"].as_array_mut().unwrap();
                notes[0]["futureField"] = json!({"data": [1, 2]});
                notes.swap(0, 1);
            }
            clips[1]["notes"][0]["linkedFutureField"] = json!([false, "peer payload"]);
        });
        let before = roll.session.document().manifest().clone();
        let ids = roll.ids();
        select_first_two(&mut roll);
        let edits = if let Some(modifiers) = shortcut {
            roll.key(Key::D, modifiers)
        } else {
            let button = roll
                .frame(Vec::new())
                .0
                .shapes
                .iter()
                .find_map(|shape| match &shape.shape {
                    Shape::Text(text) if text.galley.text() == "Duplicate notes" => {
                        Some(text.visual_bounding_rect().center())
                    }
                    _ => None,
                })
                .expect("group duplicate button");
            assert!(roll.button(button, true, Modifiers::NONE).is_empty());
            roll.button(button, false, Modifiers::NONE)
        };
        assert_eq!(roll.session.document().manifest(), &before);
        roll.apply(&edits);
        let after = roll.ids();
        assert_eq!(&after[..3], &ids);
        assert_eq!(after.len(), 5);
        let mut expected = before.clone();
        for clip in expected["tracks"][0]["midiClips"].as_array_mut().unwrap() {
            let notes = clip["notes"].as_array_mut().unwrap();
            let mut late = notes[0].clone();
            let mut early = notes[1].clone();
            late["start"] = json!(4.0);
            early["start"] = json!(2.5);
            notes.extend([late, early]);
        }
        assert_eq!(roll.session.document().manifest(), &expected);
        assert_eq!(roll.rects(themed(AMBER)).len(), 2);
        assert_eq!(
            roll.key(Key::ArrowUp, Modifiers::SHIFT),
            [
                Command::SetNotePitch {
                    note: after[3],
                    pitch: 70
                },
                Command::SetNotePitch {
                    note: after[4],
                    pitch: 72
                }
            ]
        );
        assert!(roll.key(Key::PageDown, Modifiers::NONE).is_empty());
        assert_eq!(
            roll.key(Key::ArrowUp, Modifiers::SHIFT),
            [Command::SetNotePitch {
                note: after[4],
                pitch: 72
            }]
        );
        assert!(roll.key(Key::Escape, Modifiers::NONE).is_empty());
        assert!(roll.rects(themed(AMBER)).is_empty());
        roll.session.undo(roll.session.stamp()).unwrap();
        assert_eq!(roll.session.document().manifest(), &before);
        assert!(!roll.session.can_undo());
        roll.session.redo(roll.session.stamp()).unwrap();
        assert_eq!(roll.session.document().manifest(), &expected);
        assert_eq!(roll.ids(), after);
        assert!(!roll.session.can_redo());
    }
}

#[test]
fn group_duplicate_rejects_the_entire_batch_on_linked_collision() {
    let mut collision = duplicate_fixture(|clips| {
        for clip in clips.as_array_mut().unwrap() {
            clip["lengthBeats"] = json!(8);
        }
        clips[1]["notes"][2] = json!({"start": 4.25, "length": 0.5, "pitch": 58, "velocity": 0.7});
    });
    let mut overlapping_copies = duplicate_fixture(|clips| {
        for clip in clips.as_array_mut().unwrap() {
            clip["notes"][1]["start"] = json!(0.875);
            clip["notes"][1]["pitch"] = json!(60);
        }
    });
    for (roll, message) in [
        (&mut collision, DUPLICATE_OVERLAP),
        (&mut overlapping_copies, DUPLICATE_OVERLAP),
    ] {
        select_first_two(roll);
        let before = roll.session.document().manifest().clone();
        assert!(roll.key(Key::D, Modifiers::COMMAND).is_empty());
        feedback(roll, message);
        assert_eq!(roll.rects(themed(AMBER)).len(), 2);
        assert_eq!(roll.session.document().manifest(), &before);
        assert!(!roll.session.can_undo());
    }
}

// PianoRollView.cs:1140-1156: a copy that starts past the clip's end is dropped, and one that
// passes it is shortened to it. The others go in, also where a linked clip is shorter.
#[test]
fn group_duplicate_drops_and_shortens_copies_at_the_clip_end() {
    let copies = |roll: &Roll, clip: usize| {
        let notes = &roll.session.document().manifest()["tracks"][0]["midiClips"][clip]["notes"];
        array(notes)[3..]
            .iter()
            .map(|note| {
                (
                    note["pitch"].as_u64().unwrap(),
                    note["start"].as_f64().unwrap(),
                    note["length"].as_f64().unwrap(),
                )
            })
            .collect::<Vec<_>>()
    };
    let mut short_peer = duplicate_fixture(|clips| {
        clips[0]["lengthBeats"] = json!(8);
    });
    for (roll, expected) in [
        (&mut short_peer, &[(60, 2.5, 0.5), (58, 4., 0.5)][..]),
        (&mut Roll::new(), &[(60, 2.5, 0.5)]),
    ] {
        select_first_two(roll);
        let before = roll.session.document().manifest().clone();
        let edits = roll.key(Key::D, Modifiers::COMMAND);
        roll.apply(&edits);
        for clip in 0..2 {
            assert_eq!(copies(roll, clip), expected);
        }
        assert!(roll.frame(Vec::new()).1.is_empty());
        assert_eq!(roll.editor.selected_notes.len(), expected.len());
        roll.session.undo(roll.session.stamp()).unwrap();
        assert_eq!(roll.session.document().manifest(), &before);
        assert!(!roll.session.can_undo());
    }

    // The first and the last note: the copy of the first keeps a quarter of a beat, and its
    // bend fits in that. The copy of the last starts past the end.
    let mut roll = Roll::new();
    let [first, _, third] = roll.notes();
    roll.click(third.center(), Modifiers::NONE);
    roll.click(first.center(), Modifiers::SHIFT);
    let edits = roll.key(Key::D, Modifiers::COMMAND);
    roll.apply(&edits);
    for clip in 0..2 {
        assert_eq!(copies(&roll, clip), [(60, 3.75, 0.25)]);
    }
    assert!(roll.frame(Vec::new()).1.is_empty());
    assert_eq!(roll.editor.selected_notes.len(), 1);
    // Nothing fits after that copy.
    let before = roll.session.document().manifest().clone();
    assert!(roll.key(Key::D, Modifiers::COMMAND).is_empty());
    feedback(&mut roll, DUPLICATE_OUTSIDE);
    assert_eq!(roll.session.document().manifest(), &before);
}

// PianoRollView.cs:1131: DuplicateSelection settles the last placement first.
#[test]
fn a_duplicate_after_a_move_lands_the_moved_note_first() {
    let mut roll = duplicate_fixture(|clips| {
        for clip in clips.as_array_mut().unwrap() {
            clip["notes"][1] = json!({"pitch": 60, "start": 1.0, "length": 1.0, "velocity": 0.6});
        }
    });
    let [first, ..] = roll.notes();
    roll.click(first.center(), Modifiers::NONE);
    let moved = roll.key(Key::ArrowRight, Modifiers::NONE);
    roll.apply(&moved);
    let placed = roll.session.document().manifest().clone();
    // The moved note covers the start of the second one, which goes away as a step of its own.
    let landed = roll.key(Key::D, Modifiers::COMMAND);
    assert_eq!(landed.len(), 1, "{landed:?}");
    roll.apply(&landed);
    let settled = roll.session.document().manifest().clone();
    let copied = roll.frame(Vec::new()).1;
    roll.apply(&copied);
    assert!(roll.frame(Vec::new()).1.is_empty());
    let notes = &roll.session.document().manifest()["tracks"][0]["midiClips"][0]["notes"];
    let starts: Vec<_> = array(notes)
        .iter()
        .map(|note| (note["pitch"].as_u64(), note["start"].as_f64()))
        .collect();
    assert_eq!(
        starts,
        [(60, 0.625), (61, 3.25), (60, 1.125)].map(|(pitch, start)| (Some(pitch), Some(start)))
    );
    assert_eq!(
        roll.editor.selected_notes,
        BTreeSet::from([*roll.ids().last().unwrap()])
    );
    for before in [&settled, &placed] {
        roll.session.undo(roll.session.stamp()).unwrap();
        assert_eq!(roll.session.document().manifest(), before);
    }
}

#[test]
fn zero_source_ids_are_independent_when_checking_duplicate_destinations() {
    let mut roll = duplicate_fixture(|clips| {
        clips[0]["lengthBeats"] = json!(8);
        clips[0]["clipSourceId"] = json!(0);
        clips[1]["clipSourceId"] = json!(0);
    });
    select_first_two(&mut roll);
    let before = roll.session.document().manifest().clone();
    let edits = roll.key(Key::D, Modifiers::COMMAND);
    assert_eq!(edits.len(), 2);
    roll.apply(&edits);
    let clips = &roll.session.document().manifest()["tracks"][0]["midiClips"];
    assert_eq!(clips[0]["notes"].as_array().unwrap().len(), 5);
    assert_eq!(clips[1], before["tracks"][0]["midiClips"][1]);
    roll.session.undo(roll.session.stamp()).unwrap();
    assert_eq!(roll.session.document().manifest(), &before);
}

#[test]
fn group_duplicate_does_not_reselect_notes_after_a_stale_batch() {
    for competing_start in [4.0, 4.5] {
        let mut roll = duplicate_fixture(|clips| {
            for clip in clips.as_array_mut().unwrap() {
                clip["lengthBeats"] = json!(8);
            }
        });
        select_first_two(&mut roll);
        let ids = roll.ids();
        let stamp = roll.session.stamp();
        let edits = roll.key(Key::D, Modifiers::COMMAND);
        assert_eq!(edits.len(), 2);
        roll.apply(&[
            Command::DuplicateNote {
                note: ids[0],
                start: 2.5,
            },
            Command::DuplicateNote {
                note: ids[1],
                start: competing_start,
            },
        ]);
        let mut app = crate::Desktop::empty(None, vec![]);
        let mut workspace =
            crate::Workspace::new(ndms_project::ProjectDocument::new(), &roll.ctx, false);
        std::mem::swap(&mut workspace.session, &mut roll.session);
        std::mem::swap(&mut workspace.editor, &mut roll.editor);
        let changed = workspace.session.stamp();
        app.workspace = Some(workspace);
        app.dispatch(crate::Action::PanelCommands(stamp, edits), &roll.ctx);
        let mut workspace = app.workspace.unwrap();
        assert_eq!(workspace.session.stamp(), changed);
        std::mem::swap(&mut workspace.session, &mut roll.session);
        std::mem::swap(&mut workspace.editor, &mut roll.editor);
        feedback(
            &mut roll,
            "The duplicate could not be confirmed. Try again.",
        );
        assert_eq!(
            roll.key(Key::ArrowUp, Modifiers::SHIFT),
            [
                Command::SetNotePitch {
                    note: ids[0],
                    pitch: 72
                },
                Command::SetNotePitch {
                    note: ids[1],
                    pitch: 70
                }
            ]
        );

        roll.apply(&[Command::DeleteNote { note: ids[0] }]);
        assert!(roll.key(Key::D, Modifiers::COMMAND).is_empty());
        feedback(&mut roll, DUPLICATE_STALE);
    }
}

impl Roll {
    fn wheel(&mut self, pos: Pos2, delta: egui::Vec2, modifiers: Modifiers) {
        let (_, commands) = self.frame(vec![
            Event::PointerMoved(pos),
            Event::MouseWheel {
                unit: egui::MouseWheelUnit::Point,
                delta,
                modifiers,
            },
        ]);
        self.apply(&commands);
    }

    fn velocities(&self) -> [f64; 3] {
        let clips = &self.session.document().manifest()["tracks"][0]["midiClips"];
        assert_eq!(clips[0]["notes"], clips[1]["notes"]);
        std::array::from_fn(|i| clips[0]["notes"][i]["velocity"].as_f64().unwrap())
    }
}

#[test]
fn wheel_preserves_the_selection_and_undo_groups_live_changes_until_idle() {
    let mut roll = Roll::new();
    let [first, second, third] = roll.notes().map(|r| r.center());
    roll.click(first, Modifiers::NONE);
    roll.click(second, Modifiers::SHIFT);
    let original = roll.velocities();
    roll.wheel(first, vec2(0., 25.), Modifiers::SHIFT);
    assert!(!roll.session.can_undo());
    roll.wheel(second, vec2(25., 0.), Modifiers::SHIFT);
    assert_eq!(roll.velocities(), [103. / 127., 77. / 127., 0.7]);
    roll.wheel(first, vec2(0., 50.), Modifiers::SHIFT);
    let adjusted = [104. / 127., 78. / 127., 0.7];
    assert_eq!(roll.velocities(), adjusted);
    assert_eq!(roll.rects(themed(AMBER)).len(), 2);
    roll.tick += 37;
    roll.wheel(third, vec2(0., -50.), Modifiers::SHIFT);
    assert_eq!(roll.velocities(), [104. / 127., 78. / 127., 88. / 127.]);
    assert_eq!(roll.rects(themed(AMBER)).len(), 2);
    roll.session.undo(roll.session.stamp()).unwrap();
    assert_eq!(roll.velocities(), adjusted);
    roll.session.undo(roll.session.stamp()).unwrap();
    assert_eq!(roll.velocities(), original);
    assert!(!roll.session.can_undo());
    roll.session.redo(roll.session.stamp()).unwrap();
    assert_eq!(roll.velocities(), adjusted);
    roll.wheel(first, vec2(0., 50.), Modifiers::SHIFT);
    roll.session.undo(roll.session.stamp()).unwrap();
    assert_eq!(roll.velocities(), adjusted);
}

#[test]
fn wheel_ignores_empty_space_and_zoom_chords_and_resets_fraction_on_press() {
    let mut roll = Roll::new();
    let first = roll.notes()[0].center();
    let original = roll.velocities();
    roll.wheel(first + vec2(0., 24.), vec2(0., 50.), Modifiers::SHIFT);
    roll.wheel(first, vec2(0., 25.), Modifiers::SHIFT);
    roll.click(first, Modifiers::NONE);
    roll.wheel(first, vec2(0., 25.), Modifiers::SHIFT);
    let zoom = roll.editor.zoom;
    roll.wheel(first, vec2(0., 50.), Modifiers::CTRL | Modifiers::SHIFT);
    assert!(roll.editor.zoom > zoom);
    roll.wheel(
        first,
        vec2(0., 50.),
        Modifiers::CTRL | Modifiers::ALT | Modifiers::SHIFT,
    );
    assert!(roll.editor.pitch_row.unwrap() > PITCH_ROW);
    assert_eq!(roll.velocities(), original);
    assert!(!roll.session.can_undo());
}

#[test]
fn f1984_velocity_wheel_direction_reverses_grid_ticks_and_resets_the_fraction() {
    let mut roll = Roll::new();
    roll.editor.clip_panel.midi.shown = false;
    let [first, second, _] = roll.notes().map(|r| r.center());
    roll.click(first, Modifiers::NONE);
    roll.click(second, Modifiers::SHIFT);
    let original = roll.velocities();
    roll.wheel(first, vec2(0., 25.), Modifiers::SHIFT);
    roll.editor.set_velocity_wheel_reversed(true);
    roll.wheel(first, vec2(0., 25.), Modifiers::SHIFT);
    assert_eq!(roll.velocities(), original);
    roll.wheel(second, vec2(25., 0.), Modifiers::SHIFT);
    assert_eq!(roll.velocities(), [101. / 127., 75. / 127., 0.7]);
    roll.wheel(second, vec2(0., -50.), Modifiers::SHIFT);
    assert_eq!(roll.velocities(), [102. / 127., 76. / 127., 0.7]);
    roll.session.undo(roll.session.stamp()).unwrap();
    assert_eq!(roll.velocities(), original);
    assert!(!roll.session.can_undo());
    roll.editor.set_velocity_wheel_reversed(false);
    roll.wheel(first, vec2(0., 50.), Modifiers::SHIFT);
    assert_eq!(roll.velocities(), [103. / 127., 77. / 127., 0.7]);
}

#[test]
fn velocity_readout_moves_the_group_by_ten_and_stops_at_the_first_limit() {
    let mut roll = Roll::new();
    roll.editor.clip_panel.midi.shown = false;
    let [first, second, _] = roll.notes().map(|r| r.center());
    roll.click(first, Modifiers::NONE);
    roll.click(second, Modifiers::SHIFT);
    let original = roll.velocities();
    let readout = roll
        .frame(vec![])
        .0
        .shapes
        .iter()
        .find_map(|shape| match &shape.shape {
            Shape::Text(t) if t.galley.text().parse::<f64>() == Ok(0.6) => {
                Some(t.visual_bounding_rect().center())
            }
            _ => None,
        })
        .expect("focused note's velocity");
    roll.editor.set_velocity_wheel_reversed(true);
    roll.wheel(readout, vec2(0., 50.), Modifiers::SHIFT);
    assert_eq!(roll.velocities(), [112. / 127., 86. / 127., 0.7]);
    for _ in 0..2 {
        roll.wheel(readout, vec2(0., 50.), Modifiers::SHIFT);
    }
    assert_eq!(roll.velocities(), [1., 101. / 127., 0.7]);
    let at_limit = roll.session.stamp();
    roll.wheel(readout, vec2(0., 50.), Modifiers::NONE);
    assert_eq!(roll.session.stamp(), at_limit);
    roll.wheel(second, vec2(0., -50.), Modifiers::SHIFT);
    assert_eq!(roll.velocities(), [1., 102. / 127., 0.7]);
    roll.session.undo(roll.session.stamp()).unwrap();
    assert_eq!(roll.velocities(), original);
}

#[test]
fn f0495_typed_pitch_and_velocity_apply_to_the_group_but_leave_unselected_notes_unchanged() {
    for (label, input) in [("0.6", "0.45"), ("58", "63")] {
        let mut roll = Roll::new();
        roll.editor.clip_panel.midi.shown = false;
        let before = roll.session.document().manifest().clone();
        let [first, second, _] = roll.notes().map(|r| r.center());
        roll.click(first, Modifiers::NONE);
        roll.click(second, Modifiers::SHIFT);
        let output = roll.frame(vec![]).0;
        let field = output
            .shapes
            .iter()
            .find_map(|s| match &s.shape {
                Shape::Text(t) if t.galley.text().parse::<f64>() == label.parse::<f64>() => {
                    Some(t.visual_bounding_rect().center())
                }
                _ => None,
            })
            .unwrap_or_else(|| panic!("missing {label}"));
        roll.click(field, Modifiers::NONE);
        roll.frame(vec![]);
        assert!(roll.frame(vec![Event::Text(input.into())]).1.is_empty());
        let edits = roll.key(Key::Enter, Modifiers::NONE);
        assert_eq!(edits.len(), 2);
        roll.apply(&edits);
        let mut expected = before.clone();
        for clip in expected["tracks"][0]["midiClips"].as_array_mut().unwrap() {
            for n in clip["notes"].as_array_mut().unwrap().iter_mut().take(2) {
                if label == "58" {
                    n["pitch"] = json!(63);
                } else {
                    n["velocity"] = json!(0.45);
                }
            }
        }
        assert_eq!(
            roll.session.document().manifest()["tracks"],
            expected["tracks"]
        );
        roll.session.undo(roll.session.stamp()).unwrap();
        assert_eq!(roll.session.document().manifest(), &before);
        roll.session.redo(roll.session.stamp()).unwrap();
        assert_eq!(
            roll.session.document().manifest()["tracks"],
            expected["tracks"]
        );
    }
}

#[test]
fn f0495_wheel_speed_persists_off_fractional_and_double_steps() {
    for (speed, notches, expected) in [
        (0, 4, 0.8),
        (1, 3, 0.8),
        (1, 4, 103. / 127.),
        (8, 1, 104. / 127.),
    ] {
        let mut roll = Roll::new();
        roll.editor.clip_panel.wheel_quarters = speed;
        let saved = serde_json::to_string(&roll.editor.clip_panel).unwrap();
        roll.editor.clip_panel = serde_json::from_str(&saved).unwrap();
        let pos = roll.notes()[0].center();
        for _ in 0..notches {
            roll.wheel(pos, vec2(0., 50.), Modifiers::SHIFT);
        }
        assert_eq!(roll.velocities(), [expected, 0.6, 0.7]);
        assert_eq!(roll.session.can_undo(), expected != 0.8);
        if expected != 0.8 {
            roll.session.undo(roll.session.stamp()).unwrap();
            assert_eq!(roll.velocities(), [0.8, 0.6, 0.7]);
        }
    }
}

#[test]
fn f2043_roll_remap_moves_only_selected_notes_and_reloads_both_bindings() {
    let mut roll = Roll::new();
    let chord = |key| egui::KeyboardShortcut::new(Modifiers::COMMAND | Modifiers::ALT, key);
    let prefs: crate::settings::Preferences = serde_json::from_value(json!({
        "shortcuts": {"roll.transposeUp": chord(Key::K)},
        "alternate_shortcuts": {"roll.transposeUp": chord(Key::J)}
    }))
    .unwrap();
    let reloaded = serde_json::from_str(&serde_json::to_string(&prefs).unwrap()).unwrap();
    editor_keys::install(&roll.ctx, &reloaded);
    let [first, second, _] = roll.notes();
    let initial = roll.session.document().manifest().clone();
    let mods = Modifiers::COMMAND | Modifiers::ALT;
    assert!(roll.key(Key::K, mods).is_empty());
    roll.click(first.center(), Modifiers::NONE);
    roll.click(second.center(), Modifiers::SHIFT);
    assert!(roll.key(Key::ArrowUp, Modifiers::NONE).is_empty());
    let edits = roll.key(Key::K, mods);
    assert_eq!(edits.len(), 2);
    assert_eq!(roll.key(Key::J, mods), edits);
    roll.apply(&edits);
    let after = roll.session.document().manifest().clone();
    for clip in 0..2 {
        let notes = &after["tracks"][0]["midiClips"][clip]["notes"];
        assert_eq!(notes[0]["pitch"], 61);
        assert_eq!(notes[1]["pitch"], 59);
        assert_eq!(notes[2]["pitch"], 61);
        assert_eq!(
            notes[0]["mpe"],
            initial["tracks"][0]["midiClips"][clip]["notes"][0]["mpe"]
        );
    }
    roll.session.undo(roll.session.stamp()).unwrap();
    assert_eq!(roll.session.document().manifest(), &initial);
    roll.session.redo(roll.session.stamp()).unwrap();
    assert_eq!(roll.session.document().manifest(), &after);
}
