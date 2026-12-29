// SPDX-License-Identifier: AGPL-3.0-only

use super::super::{
    take_effect_previews,
    tests::{button, frame, key, reopen},
};
use crate::devices_editor::tests::test_context;
use eframe::egui::{self, Event, FullOutput, Pos2};
use ndms_project::ProjectDocument;
use ndms_session::{Command, DeviceKind, ProjectSession};
use serde_json::json;

fn number(output: &FullOutput, label: &str) -> Pos2 {
    let bounds = output
        .platform_output
        .accesskit_update
        .as_ref()
        .unwrap()
        .nodes
        .iter()
        .find(|(_, node)| node.label() == Some(label) && node.numeric_value().is_some())
        .unwrap_or_else(|| panic!("missing {label}"))
        .1
        .bounds()
        .unwrap();
    egui::pos2(
        ((bounds.x0 + bounds.x1) * 0.5) as f32,
        ((bounds.y0 + bounds.y1) * 0.5) as f32,
    )
}

fn song(kind: u32, compact: bool) -> (tempfile::TempDir, ProjectSession) {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().join("drag.nota");
    std::fs::create_dir_all(root.join("samples")).unwrap();
    ndms_media::Audio {
        sample_rate: 48_000,
        frames: vec![[0.4, -0.3]; 144_000],
    }
    .write_wav(&root.join("samples/input.wav"))
    .unwrap();
    let mut params: Vec<_> = ndms_effects::builtin_parameters(kind)
        .unwrap()
        .iter()
        .map(|p| {
            if p.name == "View" {
                f32::from(compact)
            } else {
                p.default
            }
        })
        .collect();
    match kind {
        3 => params[..7].copy_from_slice(&[0., 0.01, 0.01, 0., 0., 1., 0.2]),
        11 => {
            params[4] = 0.;
            params[13] = 1.;
            params[14] = 0.5;
        }
        _ => {}
    }
    std::fs::write(root.join("project.json"),json!({
        "formatVersion":39,"tracks":[{"type":0,"audioClips":[{"sample":"samples/input.wav","startBeat":0}],
        "devices":[{"builtinKind":kind,"params":params,"future":9}]}]
    }).to_string()).unwrap();
    (
        dir,
        ProjectSession::new(ProjectDocument::open(&root).unwrap()),
    )
}

#[test]
fn knobs_and_numbers_audition_without_history_then_save_one_edit() {
    for (kind, index, field, small, dy) in [
        (1, 0, "Thresh", "Thresh dB", 35.),
        (3, 6, "Feedback", "Feedback %", -42.),
        (11, 14, "Mix", "Dry/wet %", -42.),
    ] {
        for (surface, label) in [("knob", field), ("number", field), ("compact", small)] {
            let (_dir, mut song) = song(kind, surface == "compact");
            let original = song.document().manifest().clone();
            let stamp = ndms_realtime::GraphStamp {
                generation: song.stamp().generation,
                revision: song.stamp().revision,
            };
            let (mut control, mut audio) = ndms_realtime::connect(
                ndms_engine::Renderer::prepare(song.document(), 48_000).unwrap(),
                stamp,
            );
            control.play();
            let mut play = || {
                let mut block = [[0.; 2]; 128];
                for _ in 0..256 {
                    audio.process(&mut block);
                }
                block[127][0]
            };
            let ctx = test_context();
            ctx.enable_accesskit();
            let mut at = number(&frame(&ctx, &song, vec![]).0, label);
            if surface == "knob" {
                at.y -= 28.;
            }
            let to = at + egui::vec2(0., dy);
            let drag = || {
                let mut values = vec![];
                for events in [
                    vec![Event::PointerMoved(at), button(at, true)],
                    vec![Event::PointerMoved(to)],
                    vec![],
                ] {
                    assert!(frame(&ctx, &song, events).1.is_empty());
                    values = take_effect_previews(&ctx, &song);
                    assert!(!song.can_undo());
                    assert_eq!(song.document().manifest(), &original);
                }
                assert_eq!(values.len(), 1, "{kind} {surface} {label} {at:?}");
                assert_eq!(values[0].1, index as u32);
                values
            };
            let baseline = play();
            let values = drag();
            assert!(control.preview_effect_parameters(stamp, &values));
            let active = play();
            assert!(
                frame(&ctx, &song, key(egui::Key::Escape, egui::Modifiers::NONE))
                    .1
                    .is_empty()
            );
            let cancelled = take_effect_previews(&ctx, &song);
            assert!(cancelled.is_empty(), "{kind} {surface} {cancelled:?}");
            assert!(control.preview_effect_parameters(stamp, &cancelled));
            let restored = play();
            eprintln!("kind {kind} {surface} input {baseline} drag {active} escape {restored}");
            assert!(baseline > 0.05 && (active - baseline).abs() > 0.02);
            assert!((restored - baseline).abs() < 1e-4);
            assert!(
                frame(
                    &ctx,
                    &song,
                    vec![Event::PointerMoved(to + egui::vec2(0., 5.))]
                )
                .1
                .is_empty()
            );
            assert!(
                take_effect_previews(&ctx, &song).is_empty(),
                "{kind} {surface} resumed after Esc"
            );
            assert!(
                frame(&ctx, &song, vec![button(to, false)]).1.is_empty(),
                "{kind} {surface} committed after Esc"
            );
            let values = drag();
            let edits = frame(&ctx, &song, vec![button(to, false)]).1;
            assert!(take_effect_previews(&ctx, &song).is_empty());
            let value = values[0].2;
            assert!(
                matches!(&edits[..], [Command::SetDeviceParameter { index:i,value:v,.. }] if *i==index && *v as f32==value),
                "{kind} {surface} {edits:?} {values:?}"
            );
            song.apply_manual(song.stamp(), &edits).unwrap();
            let after = song.document().manifest().clone();
            let saved = reopen(&song);
            let device = &saved.document().manifest()["tracks"][0]["devices"][0];
            assert_eq!(device["future"], 9);
            assert_eq!(device["params"][index].as_f64().unwrap() as f32, value);
            song.undo(song.stamp()).unwrap();
            assert_eq!(song.document().manifest(), &original);
            assert!(!song.can_undo());
            song.redo(song.stamp()).unwrap();
            assert_eq!(song.document().manifest(), &after);
        }
    }
}

#[test]
fn a_new_revision_discards_the_held_number_and_its_release() {
    for compact in [false, true] {
        let (_dir, mut song) = song(3, compact);
        let ctx = test_context();
        ctx.enable_accesskit();
        let at = number(
            &frame(&ctx, &song, vec![]).0,
            if compact { "Feedback %" } else { "Feedback" },
        );
        let end = at - egui::vec2(0., 40.);
        let device = song
            .device_id(song.track_id(0).unwrap(), DeviceKind::Audio, 0)
            .unwrap();
        frame(&ctx, &song, vec![Event::PointerMoved(at), button(at, true)]);
        assert!(
            frame(&ctx, &song, vec![Event::PointerMoved(end)])
                .1
                .is_empty()
        );
        song.apply_manual(
            song.stamp(),
            &[Command::SetDeviceParameter {
                device,
                index: 6,
                value: 0.85,
            }],
        )
        .unwrap();
        assert!(take_effect_previews(&ctx, &song).is_empty());
        assert!(
            frame(
                &ctx,
                &song,
                vec![Event::PointerMoved(end - egui::vec2(0., 5.))]
            )
            .1
            .is_empty()
        );
        assert!(take_effect_previews(&ctx, &song).is_empty());
        assert!(frame(&ctx, &song, vec![button(end, false)]).1.is_empty());
        assert_eq!(
            song.document().manifest()["tracks"][0]["devices"][0]["params"][6],
            0.85
        );
    }
}

#[test]
fn generic_gain_drag_reaches_audio_and_rejects_cancel_and_stale_release() {
    use crate::devices_editor::{DeviceEditor, tests::frame_with_events_at_height};
    let (_dir, mut song) = song(4, false);
    let ctx = test_context();
    ctx.enable_accesskit();
    let mut editor = DeviceEditor::default();
    let track = song.track_id(0).unwrap();
    let device = song.device_id(track, DeviceKind::Audio, 0).unwrap();
    editor.select_one(Some(device));
    let mut draw = |song: &ProjectSession, events| {
        frame_with_events_at_height(&ctx, &mut editor, song, track, events, 1500.)
    };
    let at = number(&draw(&song, vec![]).0, "Gain");
    let end = at + egui::vec2(0., 60.);
    let stamp = ndms_realtime::GraphStamp {
        generation: song.stamp().generation,
        revision: song.stamp().revision,
    };
    let (mut control, mut audio) = ndms_realtime::connect(
        ndms_engine::Renderer::prepare(song.document(), 48_000).unwrap(),
        stamp,
    );
    control.play();
    let mut play = |song: &ProjectSession| {
        assert!(control.preview_effect_parameters(stamp, &take_effect_previews(&ctx, song)));
        let mut block = [[0.; 2]; 128];
        for _ in 0..32 {
            audio.process(&mut block);
        }
        block[127][0]
    };
    let baseline = play(&song);
    for stale in [false, true] {
        for events in [
            vec![Event::PointerMoved(at), button(at, true)],
            vec![Event::PointerMoved(end)],
        ] {
            assert!(draw(&song, events).1.is_empty());
        }
        let active = play(&song);
        eprintln!("generic Utility gain input {baseline} drag {active}");
        assert!(active > 0. && active < baseline * 0.5);
        assert!(!song.can_undo());
        if stale {
            song.apply_manual(
                song.stamp(),
                &[Command::SetDeviceParameter {
                    device,
                    index: 0,
                    value: 4.,
                }],
            )
            .unwrap();
            assert!(
                draw(&song, vec![Event::PointerMoved(end + egui::vec2(0., 10.))])
                    .1
                    .is_empty()
            );
        } else {
            assert!(
                draw(&song, key(egui::Key::Escape, egui::Modifiers::NONE))
                    .1
                    .is_empty()
            );
            assert!((play(&song) - baseline).abs() < 1e-5);
        }
        assert!(take_effect_previews(&ctx, &song).is_empty());
        assert!(draw(&song, vec![button(end, false)]).1.is_empty());
    }
}

#[test]
fn utility_graph_and_crush_knob_audition_the_release_values() {
    use super::super::tests::{plot, session};
    for (kind, indices) in [(4, &[2, 1][..]), (12, &[9][..])] {
        let song = session(kind);
        let ctx = test_context();
        ctx.enable_accesskit();
        let first = frame(&ctx, &song, vec![]).0;
        let at = if kind == 4 {
            plot(&first).center()
        } else {
            number(&first, "Output") - egui::vec2(0., 28.)
        };
        let end = at + egui::vec2(20., -20.);
        assert!(
            frame(&ctx, &song, vec![Event::PointerMoved(at), button(at, true)])
                .1
                .is_empty()
        );
        assert!(
            frame(&ctx, &song, vec![Event::PointerMoved(end)])
                .1
                .is_empty()
        );
        let values = take_effect_previews(&ctx, &song);
        assert_eq!(values.len(), indices.len(), "{kind}");
        let edits = frame(&ctx, &song, vec![button(end, false)]).1;
        assert_eq!(edits.len(), indices.len());
        for (((_, parameter, preview), edit), index) in values.iter().zip(&edits).zip(indices) {
            assert_eq!(*parameter as usize, *index);
            assert!(
                matches!(edit,Command::SetDeviceParameter{index:i,value,..} if i==index && *value as f32==*preview)
            );
        }
    }
}
