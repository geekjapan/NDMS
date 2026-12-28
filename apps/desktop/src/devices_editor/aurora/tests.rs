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
                    {"type": 1, "name": "Aurora test", "instrument": {"kind": KIND}},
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
    let mut commands = Vec::new();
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

    let bundle = dir.path().join("aurora.nota");
    ndms_storage::save_as(session.document(), &bundle).unwrap();
    std::fs::remove_file(left).unwrap();
    std::fs::remove_file(right).unwrap();
    let reopened = ProjectSession::new(ProjectDocument::open(&bundle).unwrap());
    let [loaded_first, loaded_second] = preview(&reopened);
    assert_eq!(loaded_first.plots(0), first.plots(0));
    assert_eq!(loaded_second.plots(0), second.plots(0));

    session.undo(session.stamp()).unwrap();
    let [first, second] = preview(&session);
    assert_eq!(first.frames, 0);
    assert_eq!((&*second.name, second.active), ("right.WAV", true));
    session.undo(session.stamp()).unwrap();
    assert!(preview(&session).iter().all(|table| table.frames == 0));
}

#[test]
fn stale_revision_and_selected_track_cannot_receive_import_results() {
    let dir = tempfile::tempdir().unwrap();
    let file = dir.path().join("stale.wav");
    wave(&file, 64);
    let mut session = session();
    let track = session.track_id(0).unwrap();
    let other = session.track_id(1).unwrap();
    let mut devices = DeviceEditor::default();
    let ctx = editor::test_context();
    let open = open(&ctx, &mut devices, &session, track, 360.0);
    let plots = plot_rects(&open);
    assert_eq!(plots.len(), 2);
    assert_eq!(plots[0].left(), plots[1].left());
    assert!(plots[0].bottom() < plots[1].top());
    let point = plots[0].center();
    for switch_track in [false, true] {
        let (_, commands) = frame(
            &ctx,
            &mut devices,
            &session,
            track,
            360.0,
            vec![Event::PointerMoved(point)],
            drop_file(&file),
        );
        assert!(commands.is_empty());
        assert!(
            devices.aurora.jobs[0].is_some(),
            "drop did not start an import"
        );
        if switch_track {
            assert!(
                frame(&ctx, &mut devices, &session, other, 360.0, vec![], vec![])
                    .1
                    .is_empty()
            );
        } else {
            session
                .apply(
                    session.stamp(),
                    &[Command::RenameTrack {
                        track,
                        name: "Revised".into(),
                    }],
                )
                .unwrap();
        }
        assert!(
            frame(&ctx, &mut devices, &session, track, 360.0, vec![], vec![])
                .1
                .is_empty()
        );
        assert!(devices.aurora.jobs.iter().all(Option::is_none));
        assert!(preview(&session).iter().all(|table| table.frames == 0));
    }
}
