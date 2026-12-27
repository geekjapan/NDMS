// SPDX-License-Identifier: AGPL-3.0-only

use super::*;

struct PatternUi {
    session: ProjectSession,
    ctx: Context,
    assets: Assets,
    editor: Editor,
    selection: Selection,
    frame: u32,
    position: f64,
    width: f32,
}

impl PatternUi {
    fn new() -> Self {
        let (source, ctx) = fixture();
        let mut manifest = source.document().manifest().clone();
        manifest["tracks"][0]["midiClips"] = json!([{
            "startBeat": 8, "lengthBeats": 4.1,
            "notes": [
                {"pitch": 60, "start": 0, "length": 0.25, "velocity": 0.3, "mpe": {"bend": [0.0, 0.2]}},
                {"pitch": 60, "start": 0.1, "length": 0.125, "velocity": 0.4},
                {"pitch": 64, "start": 2, "length": 0.5, "velocity": 0.7}
            ]
        }]);
        let session = ProjectSession::new(source.document().with_manifest(manifest).unwrap());
        let assets = Assets::load(session.document(), &ctx);
        Self {
            ctx,
            assets,
            editor: Editor {
                page: Page::Pattern,
                ..Editor::default()
            },
            selection: Selection {
                track: session.track_id(0).unwrap(),
                clip: Some(0),
            },
            session,
            frame: 0,
            position: 0.0,
            width: 940.0,
        }
    }

    fn draw(
        &mut self,
        events: Vec<Event>,
        modifiers: Modifiers,
    ) -> (egui::FullOutput, Vec<Command>) {
        self.frame += 1;
        let song = Song::read(&self.session, &self.assets);
        let mut commands = Vec::new();
        let output = self.ctx.run(
            RawInput {
                screen_rect: Some(Rect::from_min_size(Pos2::ZERO, vec2(self.width, 420.0))),
                time: Some(f64::from(self.frame) / 60.0),
                modifiers,
                events,
                ..Default::default()
            },
            |ctx| {
                egui::CentralPanel::default().show(ctx, |ui| {
                    commands = self.editor.show(
                        ui,
                        &self.session,
                        &song,
                        &self.assets,
                        Some(self.selection),
                        self.position,
                    );
                });
            },
        );
        (output, commands)
    }

    fn notes(&self) -> &Value {
        &self.session.document().manifest()["tracks"][0]["midiClips"][0]["notes"]
    }

    fn text(&mut self, text: &str, row: Option<&str>) -> Pos2 {
        let (output, commands) = self.draw(Vec::new(), Modifiers::NONE);
        assert!(commands.is_empty());
        let points = |text: &str| {
            output
                .shapes
                .iter()
                .filter_map(move |shape| match &shape.shape {
                    Shape::Text(item) if item.galley.text() == text => {
                        Some(item.visual_bounding_rect().center())
                    }
                    _ => None,
                })
                .collect::<Vec<_>>()
        };
        let row_y = row.map(|row| points(row).first().expect("pitch label").y);
        points(text)
            .into_iter()
            .find(|p| row_y.is_none_or(|y| (p.y - y).abs() < 4.0))
            .unwrap_or_else(|| panic!("missing {text} in row {row:?}"))
    }

    fn pointer(&mut self, pos: Pos2, pressed: bool, modifiers: Modifiers) -> Vec<Command> {
        self.draw(
            vec![
                Event::PointerMoved(pos),
                Event::PointerButton {
                    pos,
                    button: PointerButton::Primary,
                    pressed,
                    modifiers,
                },
            ],
            modifiers,
        )
        .1
    }

    fn click(&mut self, point: Pos2, modifiers: Modifiers) -> Vec<Command> {
        assert!(self.pointer(point, true, modifiers).is_empty());
        self.pointer(point, false, modifiers)
    }

    fn row_menu(&mut self, pos: Pos2) {
        for pressed in [true, false] {
            let events = vec![
                Event::PointerMoved(pos),
                Event::PointerButton {
                    pos,
                    button: PointerButton::Secondary,
                    pressed,
                    modifiers: Modifiers::NONE,
                },
            ];
            assert!(self.draw(events, Modifiers::NONE).1.is_empty());
            assert_eq!(self.editor.take_pattern_audition(), None);
        }
    }

    fn apply(&mut self, commands: &[Command]) {
        assert!(!commands.is_empty());
        self.session.apply(self.session.stamp(), commands).unwrap();
    }
}

#[test]
fn pattern_rows_edit_straight_and_triplet_notes_through_undo_and_reload() {
    let mut editor = PatternUi::new();
    let before = editor.notes().clone();
    let resolution = editor.text("1/4", Some("E4"));
    assert!(editor.click(resolution, Modifiers::NONE).is_empty());
    let triplets = editor.text("1/8T", None);
    let picked = editor.click(triplets, Modifiers::NONE);
    editor.apply(&picked);
    assert_eq!(editor.notes(), &before);
    assert!(editor.session.is_dirty());
    let track = editor.selection.track;
    assert_eq!(
        editor.session.pattern_rows(track).unwrap().resolutions[&64],
        "1/8T"
    );
    editor.session.undo(editor.session.stamp()).unwrap();
    assert!(
        editor
            .session
            .pattern_rows(track)
            .unwrap()
            .resolutions
            .is_empty()
    );
    assert!(!editor.session.can_undo());
    editor.text("1/4", Some("E4"));
    editor.session.redo(editor.session.stamp()).unwrap();

    let straight = editor.text("02", Some("C4"));
    let commands = editor.click(straight, Modifiers::NONE);
    assert!(
        matches!(commands.as_slice(), [Command::CreateNote { pitch: 60, start, length, .. }] if *start == 0.25 && *length == 0.25)
    );
    editor.apply(&commands);

    let triplet = editor.text("02", Some("E4"));
    let commands = editor.click(triplet, Modifiers::NONE);
    assert!(
        matches!(commands.as_slice(), [Command::CreateNote { pitch: 64, start, length, .. }] if (*start - 1.0 / 3.0).abs() < 1e-12 && (*length - 1.0 / 3.0).abs() < 1e-12)
    );
    editor.apply(&commands);

    let hit = editor.text("01", Some("C4"));
    let commands = editor.click(hit, Modifiers::SHIFT);
    assert!(matches!(
        commands.as_slice(),
        [
            Command::SetNoteVelocity { velocity: 1.0, .. },
            Command::SetNoteVelocity { velocity: 1.0, .. }
        ]
    ));
    editor.apply(&commands);
    assert_eq!(editor.notes()[0]["velocity"], 1.0);
    assert_eq!(editor.notes()[0]["mpe"], before[0]["mpe"]);
    assert_eq!(editor.notes()[1]["velocity"], 1.0);
    assert_eq!(editor.notes()[1]["start"], before[1]["start"]);
    assert_eq!(editor.notes()[2], before[2]);
    editor.session.undo(editor.session.stamp()).unwrap();
    assert_eq!(&array(editor.notes())[..3], array(&before));

    editor.width = 910.0;
    let next = editor.text("Next", None);
    assert!(editor.click(next, Modifiers::NONE).is_empty());
    editor.text("Page 2 / 2 · Beat 5", None);
    let tail = editor.text("01", Some("E4"));
    let commands = editor.click(tail, Modifiers::NONE);
    assert!(
        matches!(commands.as_slice(), [Command::CreateNote { pitch: 64, start, length, .. }] if *start == 4.0 && (*length - 0.1).abs() < 1e-12)
    );
    editor.apply(&commands);

    let with_tail = editor.notes().clone();
    let commands = editor.draw(vec![press(Key::Enter)], Modifiers::NONE).1;
    assert!(matches!(commands.as_slice(), [Command::DeleteNote { .. }]));
    editor.apply(&commands);
    assert_eq!(array(editor.notes()).len(), array(&with_tail).len() - 1);
    editor.session.undo(editor.session.stamp()).unwrap();
    assert_eq!(editor.notes(), &with_tail);

    let directory = tempfile::tempdir().unwrap();
    let bundle = directory.path().join("pattern.nota");
    ndms_storage::save_as(editor.session.document(), &bundle).unwrap();
    let reloaded = ProjectDocument::open(&bundle).unwrap();
    assert_eq!(reloaded.pattern_rows(0).resolutions[&64], "1/8T");
    assert_eq!(reloaded.pattern_last_picked(), Some("1/8T"));
    assert_eq!(
        &reloaded.manifest()["tracks"][0]["midiClips"][0]["notes"],
        editor.notes()
    );
}

#[test]
fn pattern_drag_paints_crossed_steps_on_one_pitch_and_erases_in_one_undo_each() {
    let mut editor = PatternUi::new();
    let original = editor.notes().clone();
    let start = editor.text("02", Some("C4"));
    let end = editor.text("05", Some("C♯4"));
    assert!(editor.pointer(start, true, Modifiers::NONE).is_empty());
    assert!(
        editor
            .draw(vec![Event::PointerMoved(end)], Modifiers::NONE)
            .1
            .is_empty()
    );
    let commands = editor.pointer(end, false, Modifiers::NONE);
    editor.apply(&commands);
    let notes = array(editor.notes());
    assert_eq!(&notes[..3], array(&original));
    let added: Vec<_> = notes[3..]
        .iter()
        .map(|note| {
            (
                note["pitch"].as_u64().unwrap(),
                note["start"].as_f64().unwrap(),
            )
        })
        .collect();
    assert_eq!(added, [(60, 0.25), (60, 0.5), (60, 0.75), (60, 1.0)]);

    let end = editor.text("05", Some("C4"));
    let first = editor.text("01", Some("C4"));
    assert!(editor.pointer(end, true, Modifiers::NONE).is_empty());
    let commands = editor.pointer(first, false, Modifiers::NONE);
    editor.apply(&commands);
    assert_eq!(editor.notes(), &json!([original[2]]));
    editor.session.undo(editor.session.stamp()).unwrap();
    assert_eq!(array(editor.notes()).len(), 7);
    editor.session.undo(editor.session.stamp()).unwrap();
    assert_eq!(editor.notes(), &original);
}

#[test]
fn pattern_shift_drag_sets_velocity_and_brushes_only_existing_steps() {
    let mut editor = PatternUi::new();
    let before = editor.notes().clone();

    let start = editor.text("01", Some("C4"));
    let high = start - vec2(0.0, 8.0);
    assert!(editor.pointer(start, true, Modifiers::SHIFT).is_empty());
    let commands = editor.pointer(high, false, Modifiers::SHIFT);
    editor.apply(&commands);
    let notes = array(editor.notes());
    let high = notes[0]["velocity"].as_f64().unwrap();
    assert!((0.70..1.0).contains(&high));
    assert_eq!(notes[1]["velocity"], high);
    assert_eq!(notes[0]["mpe"], before[0]["mpe"]);

    let end = editor.text("03", Some("C4")) + vec2(0.0, 7.0);
    assert!(editor.pointer(start, true, Modifiers::SHIFT).is_empty());
    let commands = editor.pointer(end, false, Modifiers::SHIFT);
    editor.apply(&commands);
    let notes = array(editor.notes());
    let low = notes[0]["velocity"].as_f64().unwrap();
    assert!((0.0..0.4).contains(&low));
    assert_eq!(notes[1]["velocity"], low);
    assert_eq!(notes[2], before[2]);
    assert_eq!(notes.len(), 3);
    editor.session.undo(editor.session.stamp()).unwrap();
    assert_eq!(editor.notes()[0]["velocity"], high);
    editor.session.undo(editor.session.stamp()).unwrap();
    assert_eq!(editor.notes(), &before);
}

#[test]
fn pattern_row_mute_solo_and_clear_change_the_clip_notes() {
    let mut editor = PatternUi::new();
    let before = editor.notes().clone();
    let mute = editor.text("M", Some("C4"));
    let commands = editor.click(mute, Modifiers::NONE);
    editor.apply(&commands);
    assert_eq!(editor.notes()[0]["muted"], true);
    assert_eq!(editor.notes()[1]["muted"], true);
    assert_eq!(editor.notes()[2], before[2]);

    let solo = editor.text("S", Some("C4"));
    let commands = editor.click(solo, Modifiers::NONE);
    editor.apply(&commands);
    assert_eq!(editor.notes()[0]["muted"], false);
    assert_eq!(editor.notes()[1]["muted"], false);
    assert_eq!(editor.notes()[2]["muted"], true);
    let commands = editor.click(solo, Modifiers::NONE);
    editor.apply(&commands);
    assert_eq!(editor.notes()[0]["muted"], true);
    assert_eq!(editor.notes()[1]["muted"], true);
    assert_eq!(editor.notes()[2]["muted"], false);

    let original = editor.notes().clone();
    let clear = editor.text("×", Some("C4"));
    let commands = editor.click(clear, Modifiers::NONE);
    editor.apply(&commands);
    assert_eq!(editor.notes(), &json!([original[2]]));
    editor.session.undo(editor.session.stamp()).unwrap();
    assert_eq!(editor.notes(), &original);
}

#[test]
fn pattern_command_wheel_nudges_a_hit_and_escape_cancels_a_stroke() {
    let mut editor = PatternUi::new();
    let point = editor.text("01", Some("C4"));
    let commands = editor
        .draw(
            vec![
                Event::PointerMoved(point),
                Event::MouseWheel {
                    unit: egui::MouseWheelUnit::Line,
                    delta: vec2(0.0, 1.0),
                    modifiers: Modifiers::COMMAND,
                },
            ],
            Modifiers::COMMAND,
        )
        .1;
    editor.apply(&commands);
    let velocity = 0.4 + 4.0 / 127.0;
    assert_eq!(editor.notes()[0]["velocity"], velocity);
    assert_eq!(editor.notes()[1]["velocity"], velocity);

    let before = editor.notes().clone();
    let start = editor.text("02", Some("C4"));
    let end = editor.text("04", Some("C4"));
    assert!(editor.pointer(start, true, Modifiers::NONE).is_empty());
    assert!(
        editor
            .draw(vec![Event::PointerMoved(end)], Modifiers::NONE)
            .1
            .is_empty()
    );
    assert!(
        editor
            .draw(vec![press(Key::Escape)], Modifiers::NONE)
            .1
            .is_empty()
    );
    assert!(editor.pointer(end, false, Modifiers::NONE).is_empty());
    assert_eq!(editor.notes(), &before);
}

#[test]
fn pattern_resizes_in_whole_meter_bars_without_retiming_a_split_step() {
    let mut editor = PatternUi::new();
    let mut manifest = editor.session.document().manifest().clone();
    manifest["transport"]["meterMarkers"] = json!([
        {"bar": 0, "numerator": 4, "denominator": 4},
        {"bar": 2, "numerator": 7, "denominator": 8}
    ]);
    manifest["tracks"][0]["midiClips"][0]["lengthBeats"] = json!(10.6);
    let document = editor.session.document().with_manifest(manifest).unwrap();
    editor.session = ProjectSession::new(document);
    editor.selection.track = editor.session.track_id(0).unwrap();
    let row_resolution = editor.text("1/4", Some("E4"));
    assert!(editor.click(row_resolution, Modifiers::NONE).is_empty());
    let triplets = editor.text("1/4T", None);
    let commands = editor.click(triplets, Modifiers::NONE);
    editor.apply(&commands);

    editor.width = 1050.0;
    editor.text("Page 1 / 2 · Beat 1", None);
    let next = editor.text("Next", None);
    assert!(editor.click(next, Modifiers::NONE).is_empty());
    editor.text("Page 2 / 2 · Beat 8", None);

    editor.width = 660.0;
    editor.text("Page 3 / 4 · Beat 8", None);
    let previous = editor.text("Previous", None);
    assert!(editor.click(previous, Modifiers::NONE).is_empty());
    editor.text("Page 2 / 4 · Beat 4.5", None);
    editor.editor.set_pattern_playing(true);
    editor.position = 11.75;
    let fragment = editor.text("01", Some("E4"));
    let output = editor.draw(Vec::new(), Modifiers::NONE).0;
    assert!(output.shapes.iter().any(|shape| {
        matches!(&shape.shape, Shape::Rect(rect) if rect.stroke.color == AMBER
            && rect.stroke.width == 1.5 && rect.rect.contains(fragment))
    }));

    let before = editor.notes().clone();
    let commands = editor.click(fragment, Modifiers::NONE);
    assert!(
        matches!(commands.as_slice(), [Command::CreateNote { pitch: 64, start, length, .. }]
            if (*start - 10.0 / 3.0).abs() < 1e-12 && (*length - 2.0 / 3.0).abs() < 1e-12)
    );
    editor.apply(&commands);
    editor.session.undo(editor.session.stamp()).unwrap();
    assert_eq!(editor.notes(), &before);

    editor.width = 415.0;
    editor.text("Page 4 / 11 · Beat 4", None);
}

#[test]
fn pattern_highlights_the_source_step_at_the_repeated_clip_cursor() {
    let mut editor = PatternUi::new();
    let mut manifest = editor.session.document().manifest().clone();
    manifest["tracks"][0]["midiClips"][0]["loop"] = json!({
        "begin": 1.0, "end": 4.1, "offset": 0.5, "duration": 8.0
    });
    let document = editor.session.document().with_manifest(manifest).unwrap();
    editor.session = ProjectSession::new(document);
    editor.selection.track = editor.session.track_id(0).unwrap();

    let cell = editor.text("07", Some("C4"));
    let indicated = |output: egui::FullOutput| {
        output.shapes.into_iter().any(|shape| {
            matches!(shape.shape, Shape::Rect(rect) if rect.stroke.color == AMBER
                && rect.stroke.width == 1.5 && rect.rect.contains(cell))
        })
    };
    assert!(!indicated(editor.draw(Vec::new(), Modifiers::NONE).0));
    editor.position = 8.125;
    assert!(!indicated(editor.draw(Vec::new(), Modifiers::NONE).0));
    editor.editor.set_pattern_playing(true);
    assert!(indicated(editor.draw(Vec::new(), Modifiers::NONE).0));
    editor.position = 11.225;
    assert!(indicated(editor.draw(Vec::new(), Modifiers::NONE).0));
    editor.position = 11.5;
    assert!(!indicated(editor.draw(Vec::new(), Modifiers::NONE).0));
}

#[test]
fn pattern_row_octave_and_remove_follow_the_notes_in_one_undo_each() {
    let mut editor = PatternUi::new();
    let track = editor.selection.track;
    let before = editor.notes().clone();
    let row = editor.text("C4", None);
    editor.row_menu(row);
    let up = editor.text("Octave up", None);
    let commands = editor.click(up, Modifiers::NONE);
    editor.apply(&commands);
    assert_eq!(editor.notes()[0]["pitch"], 72);
    assert_eq!(editor.notes()[1]["pitch"], 72);
    assert_eq!(editor.notes()[2], before[2]);
    assert_eq!(editor.notes()[0]["mpe"], before[0]["mpe"]);
    let saved = editor.session.pattern_rows(track).unwrap();
    assert_eq!(saved.rows.as_ref().unwrap()[0].pitch, 72);
    let row = editor.text("C5", None);
    editor.row_menu(row);
    let remove = editor.text("Remove row (2 notes)", None);
    let commands = editor.click(remove, Modifiers::NONE);
    editor.apply(&commands);
    assert_eq!(editor.notes(), &json!([before[2]]));
    editor.session.undo(editor.session.stamp()).unwrap();
    assert_eq!(editor.session.pattern_rows(track).unwrap(), saved);
    assert_eq!(editor.notes()[0]["pitch"], 72);
    editor.session.undo(editor.session.stamp()).unwrap();
    assert_eq!(editor.notes(), &before);
    assert!(editor.session.pattern_rows(track).unwrap().rows.is_none());
}

#[test]
fn pattern_scale_folds_without_removing_notes_and_new_rows_follow_the_key() {
    let mut editor = PatternUi::new();
    let original = editor.notes().clone();
    let scale = editor.text("Scale", None);
    let commands = editor.click(scale, Modifiers::NONE);
    editor.apply(&commands);
    let track = editor.selection.track;
    let data = editor.session.pattern_rows(track).unwrap();
    assert_eq!(
        data.scale,
        Some(ndms_session::PatternScale { root: 0, mode: 0 })
    );
    let output = editor.draw(vec![], Modifiers::NONE).0;
    assert!(
        !output
            .shapes
            .iter()
            .any(|shape| matches!(&shape.shape,Shape::Text(t) if t.galley.text()=="C♯4"))
    );
    editor.text("D4", None);
    for pitch in [72, 74] {
        let add = editor.text("+ Row", None);
        let commands = editor.click(add, Modifiers::NONE);
        editor.apply(&commands);
        let data = editor.session.pattern_rows(track).unwrap();
        let rows = data.rows.as_ref().unwrap();
        assert_eq!(rows.last().unwrap().pitch, pitch);
        assert!(rows.iter().any(|r| r.pitch == 61));
    }
    let root = tempfile::tempdir().unwrap();
    let saved =
        ndms_storage::save_as(editor.session.document(), &root.path().join("scale.nota")).unwrap();
    let loaded = ProjectDocument::open(saved.root()).unwrap();
    assert_eq!(
        loaded.pattern_rows(0),
        editor.session.pattern_rows(track).unwrap()
    );
    assert_eq!(editor.notes(), &original);
    let scale = editor.text("Scale", None);
    let commands = editor.click(scale, Modifiers::NONE);
    editor.apply(&commands);
    editor.text("C♯4", None);
    assert_eq!(editor.notes(), &original);
}

#[test]
fn pattern_compact_rows_and_rename_are_independent_of_clip_notes() {
    let mut editor = PatternUi::new();
    let notes = editor.notes().clone();
    let gap = |e: &mut PatternUi| e.text("D4", None).y - e.text("C4", None).y;
    let tall = gap(&mut editor);
    let compact = editor.text("Compact", None);
    assert!(editor.click(compact, Modifiers::NONE).is_empty());
    let small = gap(&mut editor);
    assert!(
        (tall - small - 32.0).abs() < 1.0,
        "tall {tall} compact {small}"
    );
    assert!(!editor.session.can_undo());

    for (name, apply) in [("Cancel", false), ("キック", true)] {
        let label = editor.text("C4", None);
        editor.row_menu(label);
        let field = editor.text("New name", None);
        assert!(editor.click(field, Modifiers::NONE).is_empty());
        let (_, edits) = editor.draw(vec![Event::Text(name.to_owned())], Modifiers::NONE);
        assert!(edits.is_empty());
        editor.text(name, None);
        if apply {
            let rename = editor.text("Rename", None);
            let commands = editor.click(rename, Modifiers::NONE);
            editor.apply(&commands);
        } else {
            assert!(editor.click(pos2(910.0, 410.0), Modifiers::NONE).is_empty());
        }
    }
    editor.text("キック", None);
    assert_eq!(editor.notes(), &notes);
    editor.session.undo(editor.session.stamp()).unwrap();
    editor.text("C4", None);
    assert!(!editor.session.can_undo());
}

#[test]
fn pattern_press_previews_until_release_without_opening_the_row_menu() {
    let mut editor = PatternUi::new();
    let point = editor.text("C4", None);
    assert!(editor.pointer(point, true, Modifiers::NONE).is_empty());
    assert_eq!(editor.editor.take_pattern_audition(), Some((0, 60)));
    editor.draw(Vec::new(), Modifiers::NONE);
    assert_eq!(editor.editor.take_pattern_audition(), Some((0, 60)));
    assert!(editor.pointer(point, false, Modifiers::NONE).is_empty());
    assert_eq!(editor.editor.take_pattern_audition(), None);
    let (output, commands) = editor.draw(Vec::new(), Modifiers::NONE);
    assert!(
        !output
            .shapes
            .iter()
            .any(|s| matches!(&s.shape,Shape::Text(t) if t.galley.text()=="Rename"))
    );
    assert!(commands.is_empty());
    assert!(!editor.session.can_undo());
}

#[test]
fn pattern_can_jump_to_a_bar_and_edit_it_while_playback_moves_elsewhere() {
    let mut editor = PatternUi::new();
    let mut manifest = editor.session.document().manifest().clone();
    manifest["tracks"][0]["midiClips"][0]["lengthBeats"] = json!(20.1);
    let document = editor.session.document().with_manifest(manifest).unwrap();
    editor.session = ProjectSession::new(document);
    editor.selection.track = editor.session.track_id(0).unwrap();
    let before = editor.notes().clone();
    editor.width = 700.0;

    let chooser = editor.text("Bar 1", None);
    assert!(editor.click(chooser, Modifiers::NONE).is_empty());
    let fifth = editor.text("Bar 5", None);
    assert!(editor.click(fifth, Modifiers::NONE).is_empty());
    editor.text("Page 5 / 6 · Beat 17", None);
    assert_eq!(editor.notes(), &before);

    editor.editor.set_pattern_playing(true);
    editor.position = 24.3;
    let step = editor.text("02", Some("C4"));
    let indicated = |output: egui::FullOutput| {
        output.shapes.into_iter().any(|shape| {
            matches!(shape.shape, Shape::Rect(rect) if rect.stroke.color == AMBER
                && rect.stroke.width == 1.5 && rect.rect.contains(step))
        })
    };
    assert!(indicated(editor.draw(Vec::new(), Modifiers::NONE).0));

    assert!(editor.pointer(step, true, Modifiers::NONE).is_empty());
    editor.position = 8.25;
    let (output, commands) = editor.draw(Vec::new(), Modifiers::NONE);
    assert!(commands.is_empty());
    assert!(!indicated(output));
    editor.text("Page 5 / 6 · Beat 17", None);

    let commands = editor.pointer(step, false, Modifiers::NONE);
    assert!(matches!(
        commands.as_slice(),
        [Command::CreateNote {
            pitch: 60,
            start: 16.25,
            length: 0.25,
            ..
        }]
    ));
    editor.apply(&commands);
    assert_eq!(
        &array(editor.notes())[..array(&before).len()],
        array(&before)
    );
    editor.session.undo(editor.session.stamp()).unwrap();
    assert_eq!(editor.notes(), &before);
}
