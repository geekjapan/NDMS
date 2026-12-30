// SPDX-License-Identifier: AGPL-3.0-only

use ndms_session::PatternRowEdit;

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
    bundle: Option<tempfile::TempDir>,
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
            bundle: None,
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

    fn reopen(&mut self) {
        let root = tempfile::tempdir().unwrap();
        let saved =
            ndms_storage::save_as(self.session.document(), &root.path().join("pattern.nota"))
                .unwrap();
        let document = ProjectDocument::open(saved.root()).unwrap();
        self.editor = Editor {
            page: Page::Pattern,
            ..Editor::default()
        };
        self.session = ProjectSession::new(document);
        self.selection.track = self.session.track_id(0).unwrap();
        self.assets = Assets::load(self.session.document(), &self.ctx);
        self.bundle = Some(root);
    }

    fn wait_for_text(&mut self, text: &str) {
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(2);
        loop {
            let (output, commands) = self.draw(Vec::new(), Modifiers::NONE);
            assert!(commands.is_empty());
            if labels(&output, text).next().is_some() {
                break;
            }
            assert!(std::time::Instant::now() < deadline, "missing {text}");
            std::thread::sleep(std::time::Duration::from_millis(1));
        }
    }

    fn notes(&self) -> &Value {
        &self.session.document().manifest()["tracks"][0]["midiClips"][0]["notes"]
    }

    fn text(&mut self, text: &str, row: Option<&str>) -> Pos2 {
        let (output, commands) = self.draw(Vec::new(), Modifiers::NONE);
        assert!(commands.is_empty());
        let row_y = row.map(|row| labels(&output, row).next().expect("pitch label").y);
        labels(&output, text)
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

fn labels<'a>(output: &'a egui::FullOutput, text: &'a str) -> impl Iterator<Item = Pos2> + 'a {
    output
        .shapes
        .iter()
        .filter_map(move |shape| match &shape.shape {
            Shape::Text(item) if item.galley.text() == text && !item.galley.elided => {
                Some(item.visual_bounding_rect().center())
            }
            _ => None,
        })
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
fn pattern_paint_and_velocity_reach_playback_before_release_or_cancel() {
    let mut editor = PatternUi::new();
    let before = editor.notes().clone();
    let stamp = editor.session.stamp();
    let start = editor.text("02", Some("C4"));
    let end = editor.text("04", Some("C4"));
    let preview = |editor: &PatternUi| {
        let (_, commands) = editor
            .editor
            .piano_preview(stamp)
            .expect("live Pattern stroke");
        let candidate = editor.session.preview(stamp, commands).unwrap();
        candidate.document().manifest()["tracks"][0]["midiClips"][0]["notes"].clone()
    };
    assert!(editor.pointer(start, true, Modifiers::NONE).is_empty());
    assert_eq!(array(&preview(&editor)).len(), 4);
    editor.draw(vec![Event::PointerMoved(end)], Modifiers::NONE);
    let painted = preview(&editor);
    assert_eq!(array(&painted).len(), 6);
    assert!(!editor.session.can_undo());
    editor.draw(vec![press(Key::Escape)], Modifiers::NONE);
    assert!(editor.editor.piano_preview(stamp).is_none());
    assert!(editor.pointer(end, false, Modifiers::NONE).is_empty());
    assert_eq!(editor.notes(), &before);
    let note = editor.text("01", Some("C4"));
    let high = note - vec2(0., 10.);
    assert!(editor.pointer(note, true, Modifiers::SHIFT).is_empty());
    assert!(editor.editor.piano_preview(stamp).is_none());
    let frame = editor
        .draw(vec![Event::PointerMoved(high)], Modifiers::SHIFT)
        .0;
    let changed = preview(&editor);
    let velocity = changed[0]["velocity"].as_f64().unwrap();
    assert!((0.72..0.85).contains(&velocity));
    assert_eq!(changed[0]["mpe"], before[0]["mpe"]);
    let value = format!("Velocity {:.0}", (velocity * 127.).round_ties_even());
    assert!(labels(&frame, &value).next().is_some());
    let commands = editor.pointer(high, false, Modifiers::SHIFT);
    assert!(editor.editor.piano_preview(stamp).is_none());
    editor.apply(&commands);
    assert_eq!(editor.notes(), &changed);
    editor.session.undo(editor.session.stamp()).unwrap();
    assert_eq!(editor.notes(), &before);
    assert!(!editor.session.can_undo());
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
fn pattern_paint_inherits_mute_and_solo_without_copying_expression() {
    let mut editor = PatternUi::new();
    let mute = editor.text("M", Some("C4"));
    let commands = editor.click(mute, Modifiers::NONE);
    editor.apply(&commands);
    let before = editor.notes().clone();
    let first = editor.text("02", Some("C4"));
    let last = editor.text("04", Some("C4"));
    assert!(editor.pointer(first, true, Modifiers::NONE).is_empty());
    let commands = editor.pointer(last, false, Modifiers::NONE);
    editor.apply(&commands);
    let painted = editor.notes().clone();
    assert_eq!(array(&painted).len(), 6);
    for note in &array(&painted)[3..] {
        assert_eq!(note["muted"], true);
        assert!(note.get("mpe").is_none());
    }
    editor.session.undo(editor.session.stamp()).unwrap();
    assert_eq!(editor.notes(), &before);
    editor.session.redo(editor.session.stamp()).unwrap();
    assert_eq!(editor.notes(), &painted);

    // Only E4 plays. A Shift-click in an empty row must respect that solo.
    let empty = editor.text("01", Some("D4"));
    let commands = editor.click(empty, Modifiers::SHIFT);
    editor.apply(&commands);
    assert_eq!(editor.notes()[6]["muted"], true);
    let audible = editor.text("02", Some("E4"));
    let commands = editor.click(audible, Modifiers::NONE);
    editor.apply(&commands);
    assert_ne!(editor.notes()[7]["muted"], true);
    let after = editor.notes().clone();
    editor.reopen();
    assert_eq!(editor.notes(), &after);
}

#[test]
fn pattern_muted_input_is_silent_in_the_reopened_arrangement_export() {
    use ndms_export::{ExportFormat, ExportOptions, export_mix};
    use std::sync::atomic::AtomicBool;

    let mut editor = PatternUi::new();
    let mut manifest = editor.session.document().manifest().clone();
    manifest["tracks"][0]["instrument"] = json!({"kind":0});
    manifest["tracks"][0]["midiClips"][0]["startBeat"] = json!(0.);
    editor.session =
        ProjectSession::new(editor.session.document().with_manifest(manifest).unwrap());
    editor.selection.track = editor.session.track_id(0).unwrap();
    // E4, the sole audible row, begins after the exported first beat.
    for (label, row) in [("M", "C4"), ("02", "C4"), ("01", "D4")] {
        let point = editor.text(label, Some(row));
        let edits = editor.click(point, Modifiers::NONE);
        editor.apply(&edits);
    }
    editor.reopen();
    let root = tempfile::tempdir().unwrap();
    let audible = |editor: &PatternUi, name: &str| {
        let path = root.path().join(name);
        let options = ExportOptions {
            format: ExportFormat::F32le,
            range: Some(0..24_000),
            ..ExportOptions::default()
        };
        let report = export_mix(
            editor.session.document(),
            &path,
            &options,
            &AtomicBool::new(false),
        )
        .unwrap();
        assert_eq!(report.frames, 24_000);
        let bytes = std::fs::read(path).unwrap();
        assert_eq!(bytes.len(), 24_000 * 2 * 4);
        bytes
            .chunks_exact(4)
            .any(|sample| f32::from_le_bytes(sample.try_into().unwrap()).abs() > 1e-5)
    };
    assert!(!audible(&editor, "solo.f32le"));
    let unmute = editor.text("M", Some("D4"));
    let edits = editor.click(unmute, Modifiers::NONE);
    editor.apply(&edits);
    assert!(audible(&editor, "unmuted.f32le"));
    editor.session.undo(editor.session.stamp()).unwrap();
    assert!(!audible(&editor, "undo.f32le"));
}

#[test]
fn pattern_switching_solo_restores_even_an_empty_set_of_previous_mutes() {
    let mut editor = PatternUi::new();
    for name in ["E4", "C4", "C4"] {
        let solo = editor.text("S", Some(name));
        let commands = editor.click(solo, Modifiers::NONE);
        editor.apply(&commands);
    }
    assert!(array(editor.notes()).iter().all(|n| n["muted"] != true));
    editor.session.undo(editor.session.stamp()).unwrap();
    assert_eq!(editor.notes()[2]["muted"], true);
    editor.session.redo(editor.session.stamp()).unwrap();
    assert!(array(editor.notes()).iter().all(|n| n["muted"] != true));
}

#[test]
fn pattern_unsolo_recognizes_a_repainted_muted_hit_at_the_same_pitch_and_beat() {
    let mut editor = PatternUi::new();
    for (text, row) in [
        ("01", "D4"),
        ("M", "D4"),
        ("S", "E4"),
        ("01", "D4"),
        ("01", "D4"),
        ("S", "E4"),
    ] {
        let position = editor.text(text, Some(row));
        let edits = editor.click(position, Modifiers::NONE);
        editor.apply(&edits);
    }
    assert_eq!(editor.notes()[3]["pitch"], 62);
    assert_eq!(editor.notes()[3]["muted"], true);
    assert!(
        array(editor.notes())[..3]
            .iter()
            .all(|n| n["muted"] != true)
    );
}

/// Pinned Nota moves a solo's remembered mutes with the row (PatternView.cs:320-322).
#[test]
fn pattern_repitching_a_row_during_a_solo_keeps_its_earlier_mute() {
    let mut editor = PatternUi::new();
    for (text, row) in [("01", "D4"), ("M", "C4"), ("S", "E4")] {
        let position = editor.text(text, Some(row));
        let edits = editor.click(position, Modifiers::NONE);
        editor.apply(&edits);
    }
    let row = editor.text("C4", None);
    editor.row_menu(row);
    let up = editor.text("Octave up", None);
    let edits = editor.click(up, Modifiers::NONE);
    editor.apply(&edits);
    assert_eq!(editor.notes()[0]["pitch"], 72);
    let solo = editor.text("S", Some("E4"));
    let edits = editor.click(solo, Modifiers::NONE);
    editor.apply(&edits);
    let muted: Vec<_> = array(editor.notes())
        .iter()
        .map(|note| note["muted"] == true)
        .collect();
    assert_eq!(muted, [true, true, false, false]);
}

#[test]
fn pattern_solo_can_unmute_the_only_row_with_notes() {
    let mut editor = PatternUi::new();
    for (text, row) in [("×", "C4"), ("M", "E4"), ("S", "E4")] {
        let position = editor.text(text, Some(row));
        let edits = editor.click(position, Modifiers::NONE);
        editor.apply(&edits);
    }
    assert_eq!(array(editor.notes()).len(), 1);
    assert_ne!(editor.notes()[0]["muted"], true);
    editor.session.undo(editor.session.stamp()).unwrap();
    assert_eq!(editor.notes()[0]["muted"], true);
}

#[test]
fn pattern_partly_muted_pitch_is_not_a_solo() {
    let mut editor = PatternUi::new();
    let clip = editor
        .session
        .clip_id(editor.selection.track, ndms_session::ClipKind::Midi, 0)
        .unwrap();
    let ids = editor.session.note_ids(clip).unwrap();
    let mute = [ids[0], ids[2]].map(|note| Command::SetNoteMute { note, muted: true });
    editor.apply(&mute);
    for row in ["C4", "D4"] {
        let cell = editor.text("02", Some(row));
        let commands = editor.click(cell, Modifiers::NONE);
        editor.apply(&commands);
        assert_ne!(array(editor.notes()).last().unwrap()["muted"], true);
    }
}

#[test]
fn pattern_detects_steps_again_from_current_notes_and_saves_the_pick() {
    let mut editor = PatternUi::new();
    let row = editor.text("E4", None);
    editor.text("1/4", Some("E4"));
    let track = editor.selection.track;
    let clip = editor
        .session
        .clip_id(track, ndms_session::ClipKind::Midi, 0)
        .unwrap();
    editor.apply(&[Command::CreateNote {
        clip,
        pitch: 64,
        start: 1.0 / 3.0,
        length: 0.125,
        velocity: 0.9,
    }]);
    let notes = editor.notes().clone();
    editor.text("1/4", Some("E4"));
    editor.row_menu(row);
    let detect = editor.text("Detect from notes", None);
    let commands = editor.click(detect, Modifiers::NONE);
    editor.apply(&commands);
    editor.text("1/8T", Some("E4"));
    assert_eq!(editor.notes(), &notes);
    editor.session.undo(editor.session.stamp()).unwrap();
    assert!(
        editor
            .session
            .pattern_rows(track)
            .unwrap()
            .resolutions
            .is_empty()
    );
    editor.session.redo(editor.session.stamp()).unwrap();
    editor.reopen();
    editor.text("1/8T", Some("E4"));
    assert_eq!(editor.session.pattern_last_picked(), Some("1/8T"));
    assert_eq!(editor.notes(), &notes);
}

#[test]
fn pattern_clear_preserves_automatic_rows_until_the_project_reopens() {
    let mut editor = PatternUi::new();
    editor.text("C4", None);
    let clear = editor.text("Clear pattern", None);
    let commands = editor.click(clear, Modifiers::NONE);
    editor.apply(&commands);
    assert_eq!(editor.notes(), &json!([]));
    editor.text("C4", None);
    assert!(!editor.session.document().has_pattern_rows_sidecar());
    editor.session.undo(editor.session.stamp()).unwrap();
    editor.text("C4", None);
    editor.session.redo(editor.session.stamp()).unwrap();
    editor.text("C4", None);
    editor.reopen();
    editor.text("C2", None);
}

#[test]
fn pattern_row_menu_applies_a_coarser_step_even_when_notes_are_off_grid() {
    let mut editor = PatternUi::new();
    let row = editor.text("E4", None);
    editor.text("1/4", Some("E4"));
    editor.text("1/16", Some("C4"));
    let notes = editor.notes().clone();
    editor.row_menu(row);
    let apply = editor.text("Apply step size to all rows", None);
    let commands = editor.click(apply, Modifiers::NONE);
    editor.apply(&commands);
    editor.text("1/4", Some("C4"));
    let track = editor.selection.track;
    let rows = editor.session.pattern_rows(track).unwrap();
    assert_eq!(rows.resolutions.len(), 12);
    assert!(rows.resolutions.values().all(|r| r == "1/4"));
    assert_eq!(editor.notes(), &notes);
    editor.reopen();
    editor.text("1/16", Some("C4"));
    assert_eq!(editor.notes(), &notes);
}

#[test]
fn pattern_clear_keeps_folded_and_unmapped_notes_and_undo_restores_expression() {
    let mut editor = PatternUi::new();
    let track = editor.selection.track;
    let edit = |edit| Command::EditPatternRows { track, edit };
    let clip = editor
        .session
        .clip_id(track, ndms_session::ClipKind::Midi, 0)
        .unwrap();
    editor.apply(&[
        Command::CreateNote {
            clip,
            pitch: 61,
            start: 0.2,
            length: 0.1,
            velocity: 0.9,
        },
        edit(PatternRowEdit::SeedRows(vec![
            ndms_session::PatternRow {
                pitch: 60,
                name: None,
            },
            ndms_session::PatternRow {
                pitch: 61,
                name: None,
            },
        ])),
        edit(PatternRowEdit::SetScale(Some(ndms_session::PatternScale {
            root: 0,
            mode: 0,
        }))),
    ]);
    let before = editor.notes().clone();
    let clear = editor.text("Clear pattern", None);
    let commands = editor.click(clear, Modifiers::NONE);
    editor.apply(&commands);
    assert_eq!(array(editor.notes()), &array(&before)[2..]);
    editor.session.undo(editor.session.stamp()).unwrap();
    assert_eq!(editor.notes(), &before);
    editor.session.redo(editor.session.stamp()).unwrap();
    editor.reopen();
    assert_eq!(array(editor.notes()), &array(&before)[2..]);
}

#[test]
fn pattern_off_grid_only_shows_a_mark_until_a_hit_is_painted() {
    let mut editor = PatternUi::new();
    let mut manifest = editor.session.document().manifest().clone();
    manifest["tracks"][0]["midiClips"][0]["notes"] = json!([
        {"pitch":60, "start":0.1, "length":0.125, "velocity":0.88, "mpe":{"pressure":[0.0,0.5]}}
    ]);
    editor.session =
        ProjectSession::new(editor.session.document().with_manifest(manifest).unwrap());
    editor.selection.track = editor.session.track_id(0).unwrap();
    let original = editor.notes()[0].clone();
    let cell = editor.text("01", Some("C4"));
    let output = editor.draw(Vec::new(), Modifiers::NONE).0;
    // PatternView.cs:178, PatternLane.cs:173,178
    let solid = track_color(Song::read(&editor.session, &editor.assets).tracks[0].color);
    assert!(output.shapes.iter().any(|s| matches!(&s.shape, Shape::Circle(c)
        if c.fill == solid && (c.center.x - cell.x).abs() < 10. && c.center.y > cell.y && c.center.y < cell.y + 18.)));
    let filled = |output: &egui::FullOutput| {
        output.shapes.iter().any(|s| {
            matches!(&s.shape,
        Shape::Rect(r) if r.fill == solid.gamma_multiply(0.28) && r.rect.contains(cell))
        })
    };
    assert!(!filled(&output));
    let commands = editor.click(cell, Modifiers::NONE);
    editor.apply(&commands);
    assert!(filled(&editor.draw(Vec::new(), Modifiers::NONE).0));
    assert_eq!(editor.notes()[0], original);
    assert_eq!(editor.notes()[1]["start"], 0.0);
}

#[test]
fn pattern_wheel_groups_notches_for_400_ms_and_preserves_pressure() {
    let mut editor = PatternUi::new();
    let mut manifest = editor.session.document().manifest().clone();
    let note = &mut manifest["tracks"][0]["midiClips"][0]["notes"][0];
    note["mpe"]["pressure"] = json!([0.0, 0.2, 0.125, 0.8]);
    note["releaseVelocity"] = json!(0.7);
    editor.session =
        ProjectSession::new(editor.session.document().with_manifest(manifest).unwrap());
    editor.selection.track = editor.session.track_id(0).unwrap();
    let before = editor.notes().clone();
    let point = editor.text("01", Some("C4"));
    let nudge = |editor: &mut PatternUi| {
        let commands = editor
            .draw(
                vec![
                    Event::PointerMoved(point),
                    Event::MouseWheel {
                        unit: egui::MouseWheelUnit::Line,
                        delta: vec2(0., 1.),
                        modifiers: Modifiers::CTRL,
                    },
                ],
                Modifiers::CTRL,
            )
            .1;
        editor.apply(&commands);
    };
    nudge(&mut editor);
    editor.frame += 20;
    nudge(&mut editor);
    let pair = editor.notes().clone();
    assert!((pair[0]["velocity"].as_f64().unwrap() - (0.4 + 8.0 / 127.0)).abs() < 1e-9);
    assert_eq!(pair[0]["mpe"], before[0]["mpe"]);
    assert_eq!(pair[0]["releaseVelocity"], before[0]["releaseVelocity"]);
    editor.frame += 25;
    nudge(&mut editor);
    editor.session.undo(editor.session.stamp()).unwrap();
    assert_eq!(editor.notes(), &pair);
    editor.session.undo(editor.session.stamp()).unwrap();
    assert_eq!(editor.notes(), &before);
    editor.session.redo(editor.session.stamp()).unwrap();
    editor.reopen();
    assert_eq!(editor.notes(), &pair);
}

#[test]
fn pattern_drag_keeps_turns_between_frames() {
    let mut editor = PatternUi::new();
    let start = editor.text("02", Some("C4"));
    let mut turn = editor.text("06", Some("C4"));
    turn.y -= 12.;
    assert!(editor.pointer(start, true, Modifiers::NONE).is_empty());
    let (_, commands) = editor.draw(
        vec![Event::PointerMoved(turn), Event::PointerMoved(start)],
        Modifiers::NONE,
    );
    assert!(commands.is_empty());
    let commands = editor.pointer(start, false, Modifiers::NONE);
    editor.apply(&commands);
    let added = &array(editor.notes())[3..];
    assert_eq!(added.len(), 5);
    assert!(added[4]["velocity"].as_f64().unwrap() > 0.75);
    editor.session.undo(editor.session.stamp()).unwrap();
    assert_eq!(array(editor.notes()).len(), 3);
}

#[test]
fn pattern_diagonal_paint_samples_the_first_position_inside_each_crossed_step() {
    for reverse in [false, true] {
        let mut editor = PatternUi::new();
        let mut start = editor.text("02", Some("C4"));
        let mut end = editor.text("05", Some("C4"));
        if reverse {
            std::mem::swap(&mut start, &mut end);
        }
        start.y += 12.;
        end.y -= 12.;
        assert!(editor.pointer(start, true, Modifiers::NONE).is_empty());
        let commands = editor.pointer(end, false, Modifiers::NONE);
        editor.apply(&commands);
        let mut velocities: Vec<_> = array(editor.notes())[3..]
            .iter()
            .map(|n| n["velocity"].as_f64().unwrap())
            .collect();
        if reverse {
            velocities.reverse();
        }
        assert_eq!(velocities.len(), 4);
        let initial = velocities[0];
        // The pointer enters steps two, three and four at 1/6, 1/2 and 5/6 of the line.
        for (velocity, rise) in velocities[1..].iter().zip([4., 12., 20.]) {
            assert!(
                (velocity - initial - rise / 34.).abs() < 0.025,
                "{velocities:?}"
            );
        }
    }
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
    // Bars are the project's three beats, not the markers' (Meter.cs 18-19 at ea4778c2).
    manifest["transport"]["timeSigNumerator"] = json!(3);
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
    editor.text("Page 2 / 2 · Beat 10", None);

    editor.width = 660.0;
    editor.text("Page 4 / 4 · Beat 10", None);
    for page in ["Page 3 / 4 · Beat 7", "Page 2 / 4 · Beat 4"] {
        let previous = editor.text("Previous", None);
        assert!(editor.click(previous, Modifiers::NONE).is_empty());
        editor.text(page, None);
    }
    editor.editor.set_pattern_playing(true);
    editor.position = 11.125;
    let fragment = editor.text("01", Some("E4"));
    let output = editor.draw(Vec::new(), Modifiers::NONE).0;
    assert!(output.shapes.iter().any(|shape| {
        matches!(&shape.shape, Shape::Rect(rect) if rect.stroke.color == role("Accent")
            && rect.stroke.width == 1.5 && rect.rect.contains(fragment))
    }));

    let before = editor.notes().clone();
    let commands = editor.click(fragment, Modifiers::NONE);
    assert!(
        matches!(commands.as_slice(), [Command::CreateNote { pitch: 64, start, length, .. }]
            if (*start - 8.0 / 3.0).abs() < 1e-12 && (*length - 2.0 / 3.0).abs() < 1e-12)
    );
    editor.apply(&commands);
    editor.session.undo(editor.session.stamp()).unwrap();
    assert_eq!(editor.notes(), &before);

    editor.width = 415.0;
    editor.text("Page 4 / 11 · Beat 4", None);
}

/// The project's numerator counts Pattern bars, whatever the meter track says at the clip
/// (`Meter.cs` 18-19, `PatternView.Header.cs` 113-122 and 277-296 at ea4778c2).
#[test]
fn pattern_counts_bars_by_the_project_numerator() {
    let mut editor = PatternUi::new();
    let mut manifest = editor.session.document().manifest().clone();
    manifest["transport"]["timeSigNumerator"] = json!(3);
    manifest["transport"]["timeSigDenominator"] = json!(8);
    manifest["transport"]["meterMarkers"] = json!([
        {"bar": 0, "numerator": 4, "denominator": 4},
        {"bar": 2, "numerator": 7, "denominator": 8}
    ]);
    manifest["tracks"][0]["midiClips"][0]["lengthBeats"] = json!(9);
    let document = editor.session.document().with_manifest(manifest).unwrap();
    editor.session = ProjectSession::new(document);
    editor.selection.track = editor.session.track_id(0).unwrap();
    editor.width = 900.;
    let first = editor.text("1.2", None);
    let next = editor.text("2.2", None);
    let step = editor.text("05", Some("C4")).x - editor.text("01", Some("C4")).x;
    assert!((next.x - first.x - 3. * step).abs() < 2.);
    editor.text("Bars 1–2", None);
    let next = editor.text("Next", None);
    assert!(editor.click(next, Modifiers::NONE).is_empty());
    editor.text("Bar 3", None);
    editor.text("3.2", None);
}

#[test]
fn pattern_ruler_follows_the_visible_page_and_source_playhead_without_editing_notes() {
    let mut editor = PatternUi::new();
    editor.width = 700.;
    let first = editor.text("05", Some("C4"));
    let second = editor.text("06", Some("C4"));
    let label = editor.text("1.2", None);
    assert!(label.y < first.y && label.x < second.x);
    assert!(editor.click(label, Modifiers::NONE).is_empty());
    editor.editor.set_pattern_playing(true);
    editor.position = 9.375;
    let (output, edits) = editor.draw(Vec::new(), Modifiers::NONE);
    assert!(edits.is_empty());
    let head = |output: &egui::FullOutput| {
        output.shapes.iter().find_map(|shape| match &shape.shape {
            // PatternView.Header.cs:311
            Shape::Path(path) if path.fill == role("Accent") && path.points.len() == 3 => {
                Some(path.points[2])
            }
            _ => None,
        })
    };
    let position = head(&output).expect("the beat ruler points at the sounding step");
    assert!((position.x - second.x).abs() < 2.);
    assert!(position.y < second.y && position.y > label.y);
    // PatternLane.cs:187
    let line = |output: &egui::FullOutput| {
        output.shapes.iter().any(|s| matches!(&s.shape,
        Shape::LineSegment {points: [a,b], stroke} if stroke.color == role("Accent")
            && (a.x - position.x).abs() < 1. && a.x == b.x && a.y < second.y && b.y > second.y
    ))
    };
    assert!(line(&output));
    let next = editor.text("Next", None);
    assert!(editor.click(next, Modifiers::NONE).is_empty());
    let (output, edits) = editor.draw(Vec::new(), Modifiers::NONE);
    assert!(edits.is_empty());
    assert!(head(&output).is_none());
    assert!(!line(&output));
    assert!(labels(&output, "1.2").next().is_none());
    assert!(labels(&output, "2").next().is_some());
    assert!(labels(&output, "2.2").next().is_none());
    assert!(!editor.session.can_undo());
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
            matches!(shape.shape, Shape::Rect(rect) if rect.stroke.color == role("Accent")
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
    let root = editor.text("C", None);
    assert!(editor.click(root, Modifiers::NONE).is_empty());
    let d = editor.text("D", None);
    let commands = editor.click(d, Modifiers::NONE);
    editor.apply(&commands);
    let mode = editor.text("Major", None);
    assert!(editor.click(mode, Modifiers::NONE).is_empty());
    let mode = editor.text("Natural Minor", None);
    let commands = editor.click(mode, Modifiers::NONE);
    editor.apply(&commands);
    let expected = editor.session.pattern_rows(track).unwrap();
    assert_eq!(
        expected.scale,
        Some(ndms_session::PatternScale { root: 2, mode: 1 })
    );
    for _ in 0..2 {
        let toggle = editor.text("Scale", None);
        let commands = editor.click(toggle, Modifiers::NONE);
        editor.apply(&commands);
    }
    assert_eq!(
        editor.session.pattern_rows(track).unwrap().scale,
        expected.scale
    );
    editor.reopen();
    assert_eq!(
        editor.session.pattern_rows(editor.selection.track).unwrap(),
        expected
    );
    editor.text("D", None);
    editor.text("Natural Minor", None);
    editor.text("F4", None);
    let output = editor.draw(vec![], Modifiers::NONE).0;
    assert_eq!(labels(&output, "C♯4").count(), 0);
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
        editor.text("Row name · C4", None);
        let (_, edits) = editor.draw(vec![Event::Text(name.to_owned())], Modifiers::NONE);
        assert!(edits.is_empty());
        editor.text(name, None);
        if apply {
            let rename = editor.text("Rename", None);
            let commands = editor.click(rename, Modifiers::NONE);
            editor.apply(&commands);
        } else {
            assert!(
                editor
                    .draw(vec![press(Key::Escape)], Modifiers::NONE)
                    .1
                    .is_empty()
            );
        }
    }
    editor.text("キック", None);
    assert_eq!(editor.notes(), &notes);
    editor.session.undo(editor.session.stamp()).unwrap();
    editor.text("C4", None);
    assert!(!editor.session.can_undo());
}

#[test]
fn pattern_drum_pads_follow_rack_state_and_restore_names_steps_and_notes_on_open() {
    use ndms_racks::{Chain, Child, RackKind, RackState};

    let mut editor = PatternUi::new();
    let mut rack = RackState::empty(RackKind::Drum);
    let pad = |trigger, name: &str| Chain {
        trigger,
        name: name.into(),
        instrument: Child {
            kind: 6,
            ..Default::default()
        },
        ..Default::default()
    };
    rack.chains = vec![
        pad(46, "Hat"),
        pad(36, "Kick"),
        pad(-1, "Invalid"),
        pad(36, "Low"),
        pad(50, ""),
    ];
    let (document, state) = editor
        .session
        .document()
        .with_plugin_state(&rack.encode().unwrap())
        .unwrap();
    let mut manifest = document.manifest().clone();
    manifest["tracks"][0]["instrument"] = json!({ "kind": 4, "state": state });
    editor.session = ProjectSession::new(document.with_manifest(manifest).unwrap());
    editor.selection.track = editor.session.track_id(0).unwrap();
    let track = editor.selection.track;
    editor.apply(&[Command::EditPatternRows {
        track,
        edit: PatternRowEdit::SetScale(Some(ndms_session::PatternScale { root: 1, mode: 0 })),
    }]);
    editor.width = 530.0;
    editor.wait_for_text("Kick / Low");

    let kick = editor.text("Kick / Low", None);
    assert!(kick.y < editor.text("Hat", None).y);
    assert!(editor.text("Hat", None).y < editor.text("Volt", None).y);
    let output = editor.draw(vec![], Modifiers::NONE).0;
    for absent in ["Scale", "+ Row", "C4", "Invalid"] {
        assert_eq!(labels(&output, absent).count(), 0, "{absent}");
    }
    assert_eq!(labels(&output, "Kick / Low").count(), 1);

    assert!(editor.pointer(kick, true, Modifiers::NONE).is_empty());
    assert_eq!(editor.editor.take_pattern_audition(), Some((0, 36)));
    assert!(editor.pointer(kick, false, Modifiers::NONE).is_empty());
    assert_eq!(editor.editor.take_pattern_audition(), None);
    editor.row_menu(kick);
    editor.text("Row name · C2", None);
    editor.draw(vec![Event::Text("Bass drum".into())], Modifiers::NONE);
    let commands = editor.draw(vec![press(Key::Enter)], Modifiers::NONE).1;
    editor.apply(&commands);
    let name = editor.text("Bass drum", None);
    let step_size = editor.text("1/16", Some("Bass drum"));
    assert!(editor.click(step_size, Modifiers::NONE).is_empty());
    let triplet = editor.text("1/8T", None);
    let commands = editor.click(triplet, Modifiers::NONE);
    editor.apply(&commands);
    let step = editor.text("02", Some("Bass drum"));
    assert!((step.y - name.y).abs() < 4.0);
    let commands = editor.click(step, Modifiers::NONE);
    editor.apply(&commands);
    assert_eq!(editor.notes().as_array().unwrap().len(), 4);
    assert_eq!(editor.notes()[3]["pitch"], 36);
    assert!((editor.notes()[3]["start"].as_f64().unwrap() - 1.0 / 3.0).abs() < 1e-12);

    let notes = editor.notes().clone();
    editor.reopen();
    editor.wait_for_text("Bass drum");
    editor.text("1/8T", Some("Bass drum"));
    assert_eq!(editor.notes(), &notes);
    let row = editor.text("Bass drum", None);
    editor.row_menu(row);
    let commands = editor
        .draw(
            vec![Event::Text(" ".into()), press(Key::Enter)],
            Modifiers::NONE,
        )
        .1;
    editor.apply(&commands);
    editor.text("Kick / Low", None);
    assert_eq!(editor.notes(), &notes);
    editor.session.undo(editor.session.stamp()).unwrap();
    editor.text("Bass drum", None);
}

#[test]
fn pattern_row_rename_cancels_on_escape_focus_loss_and_stale_revision() {
    let mut editor = PatternUi::new();
    let notes = editor.notes().clone();
    let key = editor.text("C4", None);
    assert!(editor.click(key, Modifiers::NONE).is_empty());

    assert!(
        editor
            .draw(vec![press(Key::F2)], Modifiers::NONE)
            .1
            .is_empty()
    );
    for cancel in [press(Key::Escape), Event::WindowFocused(false)] {
        editor.text("Row name · C4", None);
        editor.draw(vec![Event::Text("Discard".into())], Modifiers::NONE);
        assert!(editor.draw(vec![cancel], Modifiers::NONE).1.is_empty());
        let output = editor.draw(vec![], Modifiers::NONE);
        assert!(output.1.is_empty());
        assert_eq!(labels(&output.0, "Discard").count(), 0);
        assert_eq!(labels(&output.0, "C4").count(), 1);
        editor.row_menu(key);
    }

    editor.text("Row name · C4", None);
    editor.draw(vec![Event::Text("Obsolete".into())], Modifiers::NONE);
    let track = editor.selection.track;
    editor.apply(&[Command::EditPatternRows {
        track,
        edit: PatternRowEdit::SetScale(Some(ndms_session::PatternScale { root: 0, mode: 0 })),
    }]);
    let (output, commands) = editor.draw(vec![press(Key::Enter)], Modifiers::NONE);
    assert!(commands.is_empty());
    assert_eq!(labels(&output, "Row name · C4").count(), 0);
    assert_eq!(labels(&output, "C4").count(), 1);
    assert_eq!(editor.notes(), &notes);
}

#[test]
fn pattern_press_previews_until_release_without_opening_the_row_menu() {
    let mut editor = PatternUi::new();
    let point = editor.text("C4", None);
    assert!(editor.pointer(point, true, Modifiers::NONE).is_empty());
    assert_eq!(editor.editor.take_pattern_audition(), Some((0, 60)));
    editor.draw(Vec::new(), Modifiers::NONE);
    assert_eq!(editor.editor.take_pattern_audition(), Some((0, 60)));
    editor.draw(vec![Event::WindowFocused(false)], Modifiers::NONE);
    assert_eq!(editor.editor.take_pattern_audition(), None);
    editor.draw(vec![Event::WindowFocused(true)], Modifiers::NONE);
    assert_eq!(editor.editor.take_pattern_audition(), None);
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
            matches!(shape.shape, Shape::Rect(rect) if rect.stroke.color == role("Accent")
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

#[test]
fn pattern_rename_commits_once_when_tab_or_a_click_moves_focus() {
    for tab in [false, true] {
        let mut editor = PatternUi::new();
        let before = editor.session.document().manifest().clone();
        let row = editor.text("C4", None);
        editor.row_menu(row);
        editor.text("Row name · C4", None);
        assert!(
            editor
                .draw(vec![Event::Text("Pulse".into())], Modifiers::NONE)
                .1
                .is_empty()
        );
        let commands = if tab {
            editor.draw(vec![press(Key::Tab)], Modifiers::NONE).1
        } else {
            let outside = pos2(910., 410.);
            let mut edits = editor.pointer(outside, true, Modifiers::NONE);
            edits.extend(editor.pointer(outside, false, Modifiers::NONE));
            edits
        };
        editor.apply(&commands);
        editor.text("Pulse", None);
        assert_eq!(
            editor.notes(),
            &before["tracks"][0]["midiClips"][0]["notes"]
        );
        editor.session.undo(editor.session.stamp()).unwrap();
        assert_eq!(editor.session.document().manifest(), &before);
        editor.session.redo(editor.session.stamp()).unwrap();
        editor.reopen();
        editor.text("Pulse", None);
    }
}
