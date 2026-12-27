// SPDX-License-Identifier: AGPL-3.0-only

use super::*;

struct PatternUi {
    session: ProjectSession,
    ctx: Context,
    assets: Assets,
    editor: Editor,
    selection: Selection,
    frame: u32,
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
                        0.0,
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
