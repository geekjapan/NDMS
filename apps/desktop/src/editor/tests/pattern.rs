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
                screen_rect: Some(Rect::from_min_size(Pos2::ZERO, vec2(940.0, 420.0))),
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
    assert!(editor.click(triplets, Modifiers::NONE).is_empty());
    assert_eq!(editor.notes(), &before);
    assert!(!editor.session.can_undo());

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
    assert!(indicated(editor.draw(Vec::new(), Modifiers::NONE).0));
    editor.position = 11.225;
    assert!(indicated(editor.draw(Vec::new(), Modifiers::NONE).0));
    editor.position = 11.5;
    assert!(!indicated(editor.draw(Vec::new(), Modifiers::NONE).0));
}
