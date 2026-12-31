// SPDX-License-Identifier: AGPL-3.0-only

use std::{
    thread,
    time::{Duration, Instant},
};

use eframe::egui::{CentralPanel, Context, DroppedFile, Event, Pos2, RawInput, Rect, Shape};
use ndms_media::Audio;
use ndms_project::ProjectDocument;
use ndms_session::{DeviceKind, ProjectSession, TrackId};
use serde_json::json;

use super::*;
use crate::devices_editor::{DeviceEditor, tests as editor};

fn session() -> ProjectSession {
    ProjectSession::new(
        ProjectDocument::new()
            .with_manifest(json!({
                "formatVersion": 39,
                "tracks": [
                    {"type": 1, "name": "Aurora test", "instrument": {"kind": KIND},
                        "midiClips":[{"startBeat":0,"lengthBeats":1,"notes":[
                            {"pitch":60,"start":0,"length":1,"velocity":0.8}
                        ]}]},
                    {"type": 1, "name": "Second track", "instrument": {"kind": KIND}},
                ]
            }))
            .unwrap(),
    )
}

fn frame(
    ctx: &Context,
    editor: &mut DeviceEditor,
    session: &ProjectSession,
    track: TrackId,
    width: f32,
    events: Vec<Event>,
    dropped_files: Vec<DroppedFile>,
) -> (egui::FullOutput, Vec<Command>) {
    editor.refresh(session, Some(track));
    let mut commands: Vec<_> = editor
        .poll_aurora_import(ctx, session)
        .into_iter()
        .collect();
    let output = ctx.run(
        RawInput {
            screen_rect: Some(Rect::from_min_size(Pos2::ZERO, Vec2::new(width, 980.0))),
            events,
            dropped_files,
            ..Default::default()
        },
        |ctx| {
            CentralPanel::default().show(ctx, |ui| {
                editor.show(ui, session, Some(track), &mut commands)
            });
        },
    );
    (output, commands)
}

fn open(
    ctx: &Context,
    editor: &mut DeviceEditor,
    session: &ProjectSession,
    track: TrackId,
    width: f32,
) -> egui::FullOutput {
    let (closed, _) = frame(ctx, editor, session, track, width, vec![], vec![]);
    let title = editor::text_position(&closed.shapes, "Aurora");
    frame(
        ctx,
        editor,
        session,
        track,
        width,
        vec![
            Event::PointerMoved(title),
            Event::PointerButton {
                pos: title,
                button: egui::PointerButton::Primary,
                pressed: true,
                modifiers: egui::Modifiers::NONE,
            },
            Event::PointerButton {
                pos: title,
                button: egui::PointerButton::Primary,
                pressed: false,
                modifiers: egui::Modifiers::NONE,
            },
        ],
        vec![],
    );
    frame(ctx, editor, session, track, width, vec![], vec![]).0
}

fn plot_rects(output: &egui::FullOutput) -> Vec<Rect> {
    output
        .shapes
        .iter()
        .filter_map(|shape| match &shape.shape {
            Shape::Rect(rect)
                if rect.fill == theme::color(theme::WELL)
                    && (rect.rect.height() - 96.0).abs() < 0.5 =>
            {
                Some(rect.rect)
            }
            _ => None,
        })
        .collect()
}

fn preview(session: &ProjectSession) -> [WavetablePreview; 2] {
    let doc = session.document();
    read_previews(doc, &doc.manifest()["tracks"][0]["instrument"]).unwrap()
}

fn wave(path: &Path, frames: usize) {
    Audio {
        sample_rate: 48_000,
        frames: (0..frames)
            .map(|index| {
                let phase = index as f32 / 64.0 * std::f32::consts::TAU;
                [phase.sin() * 0.75; 2]
            })
            .collect(),
    }
    .write_pcm16(path)
    .unwrap();
}

fn drop_file(path: &Path) -> Vec<DroppedFile> {
    vec![DroppedFile {
        path: Some(path.to_owned()),
        ..Default::default()
    }]
}

#[test]
fn oscillator_factory_sound_drop_uses_the_same_wavetable_import() {
    let mut session = session();
    let track = session.track_id(0).unwrap();
    let stamp = session.stamp();
    let mut devices = DeviceEditor::default();
    let ctx = editor::test_context();
    let initial = open(&ctx, &mut devices, &session, track, 940.0);
    let point = plot_rects(&initial)[1].center();
    let sound = kit_samples::Sound::find(Path::new("Nota Kits/Volta/Kick.wav")).unwrap();
    egui::DragAndDrop::set_payload(&ctx, kit_samples::Drag { sound, stamp });
    let (_, edits) = frame(
        &ctx,
        &mut devices,
        &session,
        track,
        940.0,
        vec![
            Event::PointerMoved(point),
            Event::PointerButton {
                pos: point,
                button: egui::PointerButton::Primary,
                pressed: false,
                modifiers: egui::Modifiers::NONE,
            },
        ],
        vec![],
    );
    assert!(edits.is_empty());
    assert!(egui::DragAndDrop::payload::<kit_samples::Drag>(&ctx).is_none());
    let deadline = Instant::now() + Duration::from_secs(5);
    loop {
        let (_, edits) = frame(&ctx, &mut devices, &session, track, 940.0, vec![], vec![]);
        if !edits.is_empty() {
            session.apply(stamp, &edits).unwrap();
            break;
        }
        assert!(
            Instant::now() < deadline,
            "factory wavetable did not commit"
        );
        thread::sleep(Duration::from_millis(5));
    }
    let [first, second] = preview(&session);
    assert!(!first.active);
    assert!(second.active);
    assert!(second.frames > 0);
    assert_eq!(second.name, "Kick.wav");
    assert_ne!(second.plots(0), WavetablePreview::default().plots(0));
    session.undo(session.stamp()).unwrap();
    assert!(!preview(&session)[1].active);
}

#[test]
fn oscillator_drop_targets_each_split_plot_and_survives_undo_and_project_reload() {
    let dir = tempfile::tempdir().unwrap();
    let right = dir.path().join("right.WAV");
    let left = dir.path().join("left.wav");
    wave(&right, 64);
    wave(&left, 4096);
    let mut session = session();
    let track = session.track_id(0).unwrap();
    let device = session.device_id(track, DeviceKind::Instrument, 0).unwrap();
    let mut devices = DeviceEditor::default();
    let ctx = editor::test_context();

    let factory = open(&ctx, &mut devices, &session, track, 940.0);
    let plots = plot_rects(&factory);
    assert_eq!(plots.len(), 2);
    assert!(plots[0].right() < plots[1].left());
    assert_eq!(plots[0].top(), plots[1].top());
    let original = ndms_instruments::read_parameter_values(
        session.document(),
        &session.document().manifest()["tracks"][0]["instrument"],
    )
    .unwrap();

    for (osc, file) in [(1, &right), (0, &left)] {
        let point = plots[osc].center();
        let (_, edits) = frame(
            &ctx,
            &mut devices,
            &session,
            track,
            940.0,
            vec![Event::PointerMoved(point)],
            drop_file(file),
        );
        assert!(edits.is_empty());
        let deadline = Instant::now() + Duration::from_secs(3);
        loop {
            let (_, edits) = frame(&ctx, &mut devices, &session, track, 940.0, vec![], vec![]);
            if !edits.is_empty() {
                assert!(
                    matches!(edits.as_slice(), [Command::EditAuroraWavetable { device: target, osc: target_osc, edit: TableEdit::Install(_) }] if *target == device && *target_osc == osc)
                );
                session.apply(session.stamp(), &edits).unwrap();
                break;
            }
            assert!(Instant::now() < deadline, "wavetable import did not commit");
            thread::sleep(Duration::from_millis(5));
        }
    }

    let [first, second] = preview(&session);
    assert_eq!(
        (&*first.name, first.active, first.frames),
        ("left.wav", true, 2)
    );
    assert_eq!(
        (&*second.name, second.active, second.frames),
        ("right.WAV", true, 1)
    );
    let imported = frame(&ctx, &mut devices, &session, track, 940.0, vec![], vec![]).0;
    editor::text_position(&imported.shapes, "right.WAV");
    editor::text_position(&imported.shapes, "left.wav");
    assert_ne!(first.plots(0)[0], WavetablePreview::default().plots(0)[0]);
    assert_eq!(
        original,
        ndms_instruments::read_parameter_values(
            session.document(),
            &session.document().manifest()["tracks"][0]["instrument"],
        )
        .unwrap()
    );

    std::fs::remove_file(left).unwrap();
    std::fs::remove_file(right).unwrap();
    let render = |doc: &ProjectDocument| {
        ndms_engine::Renderer::prepare(doc, 48_000)
            .unwrap()
            .render(4096, 128)
            .unwrap()
            .frames
    };
    let expected = render(session.document());
    assert!(expected.iter().flatten().any(|x| x.abs() > 0.001));
    let bundle = dir.path().join("aurora.nota");
    let saved = ndms_storage::save_as(session.document(), &bundle).unwrap();
    session.mark_saved_as(saved).unwrap();
    let reopened = ProjectSession::new(ProjectDocument::open(&bundle).unwrap());
    let entries = &reopened.document().manifest()["tracks"][0]["instrument"]["wavetables"];
    for (osc, name) in ["left.wav", "right.WAV"].into_iter().enumerate() {
        assert_eq!(entries[osc]["name"], name);
        let path = entries[osc]["sample"].as_str().unwrap();
        assert!(path.starts_with("samples/") && bundle.join(path).is_file());
    }
    assert_eq!(render(reopened.document()), expected);
    let [loaded_first, loaded_second] = preview(&reopened);
    assert_eq!(loaded_first.plots(0), first.plots(0));
    assert_eq!(loaded_second.plots(0), second.plots(0));

    session.undo(session.stamp()).unwrap();
    let [first, second] = preview(&session);
    assert_eq!(first.frames, 0);
    assert_eq!((&*second.name, second.active), ("right.WAV", true));
    session.undo(session.stamp()).unwrap();
    assert!(preview(&session).iter().all(|table| table.frames == 0));
    session.redo(session.stamp()).unwrap();
    session.redo(session.stamp()).unwrap();
    assert_eq!(render(session.document()), expected);
    #[cfg(any(target_os = "macos", target_os = "linux"))]
    {
        let working = ndms_history::WorkingCopy::from_saved(session.document()).unwrap();
        session
            .apply(
                session.stamp(),
                &[table_command(device, 0, TableEdit::UseCustom(false))],
            )
            .unwrap();
        let stock = render(session.document());
        assert_ne!(stock, expected);
        let (saved, previous) = working
            .save_with_recording(session.document(), false)
            .unwrap();
        session.mark_saved_after_exchange(saved, &previous).unwrap();
        assert_eq!(render(&ProjectDocument::open(&bundle).unwrap()), stock);
        session.undo(session.stamp()).unwrap();
        assert_eq!(render(session.document()), expected);
        session.redo(session.stamp()).unwrap();
        assert_eq!(render(session.document()), stock);
    }
}

/// AuroraInstrumentCard.cs:501-523 installs the table whenever the instrument is still there.
#[test]
fn an_import_outlasts_edits_and_a_visit_to_another_track_but_not_its_instrument() {
    let dir = tempfile::tempdir().unwrap();
    let file = dir.path().join("late.wav");
    wave(&file, 64);
    let mut session = session();
    let track = session.track_id(0).unwrap();
    let other = session.track_id(1).unwrap();
    let device = session.device_id(track, DeviceKind::Instrument, 0).unwrap();
    let mut devices = DeviceEditor::default();
    let ctx = editor::test_context();
    let mut card = open(&ctx, &mut devices, &session, track, 280.0);
    let parameter = |value| Command::SetDeviceParameter {
        device,
        index: 0,
        value,
    };
    for (shown, edit) in [
        (track, parameter(0.25)),
        (other, parameter(0.5)),
        (track, Command::ReplaceBuiltinInstrument { track, kind: 0 }),
    ] {
        let removed = !matches!(edit, Command::SetDeviceParameter { .. });
        let plots = plot_rects(&card);
        assert_eq!(plots.len(), 2);
        assert_eq!(plots[0].left(), plots[1].left());
        assert!(plots[0].bottom() < plots[1].top());
        let point = plots[0].center();
        let (_, commands) = frame(
            &ctx,
            &mut devices,
            &session,
            track,
            280.0,
            vec![Event::PointerMoved(point)],
            drop_file(&file),
        );
        assert!(commands.is_empty());
        assert!(
            devices.aurora.importing(device, 0),
            "drop did not start an import"
        );
        session.apply(session.stamp(), &[edit]).unwrap();
        if shown == other {
            let (sender, result) = mpsc::channel();
            devices.aurora.jobs[0].result = result;
            let (_, commands) = frame(&ctx, &mut devices, &session, shown, 280.0, vec![], vec![]);
            assert!(commands.is_empty());
            let (node, _) = super::super::device_owner(&session, other).unwrap();
            let other_device = session.device_id(other, DeviceKind::Instrument, 0).unwrap();
            let card = super::super::find_card(&session, other, node, other_device).unwrap();
            devices.show_device_window_again(
                &ctx,
                card,
                Chain {
                    session: &session,
                    track: other,
                    tracks: session.document().manifest()["tracks"].as_array().unwrap(),
                    node,
                    len: 1,
                    language: Default::default(),
                },
            );
            devices.close_windows();
            sender.send(Ok(import_table(&file).unwrap())).expect(
                "the pending import must survive switching tracks and closing another editor",
            );
        }
        let deadline = Instant::now() + Duration::from_secs(5);
        while !devices.aurora.jobs.is_empty() {
            let (_, commands) = frame(&ctx, &mut devices, &session, shown, 280.0, vec![], vec![]);
            assert!(Instant::now() < deadline, "the import never ended");
            if !commands.is_empty() {
                assert!(!removed);
                session.apply(session.stamp(), &commands).unwrap();
            }
            thread::sleep(Duration::from_millis(5));
        }
        if removed {
            continue;
        }
        let [first, second] = preview(&session);
        assert_eq!((first.name.as_str(), second.frames), ("late.wav", 0));
        // Undo takes back the table alone, and then the edit made while it was read.
        session.undo(session.stamp()).unwrap();
        assert_eq!(preview(&session)[0].frames, 0);
        session.redo(session.stamp()).unwrap();
        session.undo(session.stamp()).unwrap();
        for _ in 0..2 {
            card = frame(&ctx, &mut devices, &session, track, 280.0, vec![], vec![]).0;
        }
        if plot_rects(&card).is_empty() {
            card = open(&ctx, &mut devices, &session, track, 280.0);
        }
    }
}

/// AuroraInstrumentCard.cs:499 and 541-549: each oscillator has its own import, and a drop of
/// several files reads the first that fits.
#[test]
fn both_oscillators_import_at_once_and_a_drop_of_several_files_reads_the_first() {
    let dir = tempfile::tempdir().unwrap();
    let path = |name: &str| dir.path().join(name);
    for name in ["one.wav", "two.wav", "three.wav"] {
        wave(&path(name), 64);
    }
    std::fs::write(path("notes.txt"), "not audio").unwrap();
    let mut session = session();
    let track = session.track_id(0).unwrap();
    let device = session.device_id(track, DeviceKind::Instrument, 0).unwrap();
    let mut devices = DeviceEditor::default();
    let ctx = editor::test_context();
    let card = open(&ctx, &mut devices, &session, track, 940.0);
    let plots = plot_rects(&card);
    let drops = [
        (0, &["notes.txt", "one.wav", "three.wav"][..]),
        (1, &["two.wav"]),
    ];
    let mut imports = Vec::new();
    for (osc, names) in drops {
        let files = names.iter().flat_map(|name| drop_file(&path(name)));
        let events = vec![Event::PointerMoved(plots[osc].center())];
        let files = files.collect();
        let (_, edits) = frame(&ctx, &mut devices, &session, track, 940.0, events, files);
        assert!(edits.is_empty());
        let (sender, result) = mpsc::channel();
        let job = devices.aurora.jobs.last_mut().unwrap();
        assert_eq!(job.osc, osc);
        imports.push((sender, std::mem::replace(&mut job.result, result)));
    }
    for (sender, result) in imports {
        sender
            .send(result.recv_timeout(Duration::from_secs(5)).unwrap())
            .unwrap();
    }
    let deadline = Instant::now() + Duration::from_secs(5);
    while !devices.aurora.jobs.is_empty() {
        let (_, edits) = frame(&ctx, &mut devices, &session, track, 940.0, vec![], vec![]);
        assert!(edits.len() < 2, "one undo step for each table");
        if !edits.is_empty() {
            session.apply(session.stamp(), &edits).unwrap();
        }
        assert!(Instant::now() < deadline, "the imports never ended");
        thread::sleep(Duration::from_millis(5));
    }
    assert!(devices.aurora.errors.is_empty());
    let names = |session: &ProjectSession| preview(session).map(|table| table.name);
    assert_eq!(names(&session), ["one.wav", "two.wav"]);
    session.undo(session.stamp()).unwrap();
    let left = names(&session).into_iter().filter(|name| !name.is_empty());
    assert_eq!(left.count(), 1);
    session.undo(session.stamp()).unwrap();
    assert!(preview(&session).iter().all(|table| table.frames == 0));

    // While one is being read, another file for the same oscillator is left alone.
    let (sender, result) = mpsc::channel();
    devices.aurora.jobs.push(Import {
        generation: session.stamp().generation,
        device,
        osc: 0,
        result,
    });
    for osc in [0, 1] {
        assert_eq!(devices.aurora.importing(device, osc), osc == 0);
    }
    let events = vec![Event::PointerMoved(plots[0].center())];
    let files = drop_file(&path("three.wav"));
    let (_, edits) = frame(&ctx, &mut devices, &session, track, 940.0, events, files);
    assert!(edits.is_empty());
    assert_eq!(devices.aurora.jobs.len(), 1);
    let other = session.track_id(1).unwrap();
    frame(&ctx, &mut devices, &session, other, 940.0, vec![], vec![]);
    sender.send(Err("Synthetic failure".into())).unwrap();
    let (_, edits) = frame(&ctx, &mut devices, &session, other, 940.0, vec![], vec![]);
    assert!(edits.is_empty());
    assert!(devices.aurora.jobs.is_empty());
    assert_eq!(devices.aurora.errors.len(), 1);
    assert_eq!(devices.aurora.errors[&(device, 0)], "Synthetic failure");
}

#[test]
fn track_imports_commit_after_drawn_edits_with_separate_undo_steps() {
    use crate::{
        Action, Desktop,
        devices_editor::{EffectRequest, EffectTarget},
    };

    let dir = tempfile::tempdir().unwrap();
    let file = dir.path().join("late.wav");
    wave(&file, 64);
    let table = import_table(&file).unwrap();
    let ctx = editor::test_context();
    let mut app = Desktop::initialize(&ctx, vec![], None, None, Default::default());
    let mut manifest = session().document().manifest().clone();
    manifest["tracks"][1]["devices"] = json!([{"builtinKind": 20}]);
    app.replace(
        ProjectDocument::new().with_manifest(manifest).unwrap(),
        &ctx,
    );
    let session = &app.workspace.as_ref().unwrap().session;
    let track = session.track_id(0).unwrap();
    let device = session.device_id(track, DeviceKind::Instrument, 0).unwrap();
    let stamp = session.stamp();
    for osc in 0..2 {
        let (sender, result) = mpsc::channel();
        sender.send(Ok(table.clone())).unwrap();
        app.device_editor.aurora.jobs.push(Import {
            generation: stamp.generation,
            device,
            osc,
            result,
        });
    }

    let names = |app: &Desktop| preview(&app.workspace.as_ref().unwrap().session).map(|t| t.name);
    let drawn_edit = Action::PanelCommands(
        stamp,
        vec![Command::RenameTrack {
            track,
            name: "Edited while importing".into(),
        }],
    );
    app.dispatch_frame_actions(&ctx, vec![drawn_edit]);
    assert_eq!(names(&app), ["", ""]);
    app.dispatch_pending_aurora_import(&ctx);
    assert_eq!(names(&app), ["late.wav", ""]);
    let revision = app.workspace.as_ref().unwrap().session.stamp().revision;
    assert_eq!(revision, stamp.revision + 2);

    app.dispatch_pending_aurora_import(&ctx);
    assert_eq!(names(&app), ["late.wav", "late.wav"]);
    app.dispatch(Action::Undo, &ctx);
    assert_eq!(names(&app), ["late.wav", ""]);
    app.dispatch(Action::Undo, &ctx);
    assert_eq!(names(&app), ["", ""]);
    let session = &app.workspace.as_ref().unwrap().session;
    assert_eq!(
        session.document().manifest()["tracks"][0]["name"],
        "Edited while importing"
    );

    let stamp = session.stamp();
    let (sender, result) = mpsc::channel();
    app.device_editor.aurora.jobs.push(Import {
        generation: stamp.generation,
        device,
        osc: 0,
        result,
    });
    app.dispatch_frame_actions(
        &ctx,
        vec![
            Action::PanelCommands(
                stamp,
                vec![Command::ReplaceBuiltinInstrument { track, kind: 0 }],
            ),
            Action::Undo,
        ],
    );
    assert!(sender.send(Ok(table.clone())).is_err());
    app.dispatch_pending_aurora_import(&ctx);
    assert_eq!(names(&app), ["", ""]);
    let session = &app.workspace.as_ref().unwrap().session;
    assert!(session.can_redo());

    let stamp = session.stamp();
    let chamber_track = session.track_id(1).unwrap();
    let chamber = session
        .device_id(chamber_track, DeviceKind::Audio, 0)
        .unwrap();
    app.card_request(
        &ctx,
        EffectTarget {
            stamp,
            track: chamber_track,
            device: chamber,
            slot: 0,
            request: EffectRequest::LoadIr(Some(file)),
        },
    )
    .unwrap();
    let (sender, result) = mpsc::channel();
    sender.send(Ok(table)).unwrap();
    app.device_editor.aurora.jobs.push(Import {
        generation: stamp.generation,
        device,
        osc: 0,
        result,
    });
    app.dispatch_pending_aurora_import(&ctx);
    assert_eq!(names(&app), ["", ""]);
    assert_eq!(app.device_editor.aurora.jobs.len(), 1);
    let deadline = Instant::now() + Duration::from_secs(5);
    while app.card_job.is_some() {
        app.tick_card_job(&ctx);
        assert!(Instant::now() < deadline);
        thread::yield_now();
    }
    let session = &app.workspace.as_ref().unwrap().session;
    assert!(session.document().manifest()["tracks"][1]["devices"][0]["state"].is_string());
    app.dispatch_pending_aurora_import(&ctx);
    assert_eq!(names(&app), ["late.wav", ""]);
}

#[test]
fn macro_targets_and_pages_cycle_both_ways_and_only_edits_enter_history() {
    use egui::PointerButton::{Primary, Secondary};

    let mut session = session();
    let track = session.track_id(0).unwrap();
    let mut devices = DeviceEditor::default();
    let ctx = editor::test_context();
    let mut click = |session: &ProjectSession, label: &str, button| {
        let mut draw = |events| {
            editor::frame_with_events_at_height(&ctx, &mut devices, session, track, events, 1500.0)
        };
        let pos = editor::text_position(&draw(vec![]).0.shapes, label);
        let event = |pressed| Event::PointerButton {
            pos,
            button,
            pressed,
            modifiers: egui::Modifiers::NONE,
        };
        draw(vec![Event::PointerMoved(pos), event(true), event(false)]).1
    };
    let values = |session: &ProjectSession| {
        let doc = session.document();
        ndms_instruments::read_parameter_values(doc, &doc.manifest()["tracks"][0]["instrument"])
            .unwrap()
    };
    let index = ndms_instruments::REGISTRATIONS
        .iter()
        .find(|item| item.kind == KIND)
        .unwrap()
        .parameters
        .iter()
        .position(|p| p.id == "mac6dest")
        .unwrap();
    assert!(click(&session, "Aurora", Primary).is_empty());
    assert!(click(&session, "Mod", Primary).is_empty());
    assert!(click(&session, "M4–6 · free", Secondary).is_empty());
    for (label, button, expected) in [
        ("→ Pitch · off", Secondary, 1.0),
        ("→ Pan · off", Primary, 0.0),
        ("→ Pitch · off", Primary, 1.0 / 11.0),
    ] {
        let before = values(&session);
        let edits = click(&session, label, button);
        assert_eq!(edits.len(), 1);
        session.apply(session.stamp(), &edits).unwrap();
        let mut after = before.clone();
        after[index] = expected;
        assert_eq!(values(&session), after);
        session.undo(session.stamp()).unwrap();
        assert_eq!(values(&session), before);
        session.redo(session.stamp()).unwrap();
        assert_eq!(values(&session), after);
    }
    assert!(click(&session, "M1–3 · free", Primary).is_empty());
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("macro.nota");
    ndms_storage::save_as(session.document(), &path).unwrap();
    let reopened = ProjectSession::new(ProjectDocument::open(&path).unwrap());
    assert_eq!(values(&reopened), values(&session));
}
