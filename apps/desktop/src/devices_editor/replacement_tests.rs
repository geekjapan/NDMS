// SPDX-License-Identifier: AGPL-3.0-only

use super::tests::{find_text_position, frame, frame_with_events, test_context, text_position};
use super::*;
use eframe::egui::{Context, Event, Modifiers, PointerButton, Pos2};
use ndms_project::ProjectDocument;
use serde_json::json;

fn context_menu(
    ctx: &Context,
    editor: &mut DeviceEditor,
    session: &ProjectSession,
    track: TrackId,
    title: &str,
) -> Vec<egui::epaint::ClippedShape> {
    frame(ctx, editor, session, track, Some(Pos2::new(10.0, 10.0)));
    let (shapes, _) = frame(ctx, editor, session, track, None);
    let pos = text_position(&shapes, title);
    let mut events = vec![Event::PointerMoved(pos)];
    events.extend([true, false].map(|pressed| Event::PointerButton {
        pos,
        button: PointerButton::Secondary,
        pressed,
        modifiers: Modifiers::NONE,
    }));
    frame_with_events(ctx, editor, session, track, events);
    frame(ctx, editor, session, track, None).0
}

#[test]
fn instrument_picker_replaces_in_one_undo_and_preserves_indexed_controls() {
    for (instrument, picker, old_title, new_title, kind) in [
        (json!({"kind":0}), "Choose instrument", "Synth", "Volt", 6),
        (
            json!({"kind":6,"bypassed":true}),
            "Replace instrument",
            "Volt",
            "Aurora",
            5,
        ),
        (
            json!({"kind":7,"bypassed":true}),
            "Replace instrument",
            "Bass",
            "Volt",
            6,
        ),
    ] {
        let ctx = test_context();
        let mut editor = DeviceEditor::default();
        let document = ProjectDocument::new()
            .with_manifest(json!({
                "formatVersion": 39,
                "tracks": [
                    {"type":1,"instrument":instrument,"volume":0.7,"devices":[{"builtinKind":4}],
                     "automation":[{"target":3,"deviceIndex":-1,"paramIndex":0,
                                    "points":[{"beat":1,"value":0.5}]}]},
                    {"cvLinks":[{"sourceKind":0,"targetTrack":0,"targetKind":1,"device":-1,"param":0}]}
                ]
            }))
            .unwrap();
        let mut session = ProjectSession::new(document);
        let track = session.track_id(0).unwrap();
        let original = session.device_id(track, DeviceKind::Instrument, 0).unwrap();
        let before = session.document().manifest().clone();
        let click = |editor: &mut DeviceEditor, session: &ProjectSession, label| {
            let (shapes, commands) = frame(&ctx, editor, session, track, None);
            assert!(commands.is_empty());
            frame(
                &ctx,
                editor,
                session,
                track,
                Some(text_position(&shapes, label)),
            )
            .1
        };

        assert!(click(&mut editor, &session, old_title).is_empty());
        assert_eq!(editor.selected, Some(original));
        let shapes = context_menu(&ctx, &mut editor, &session, track, old_title);
        let compare = text_position(&shapes, "Compare: A");
        frame_with_events(
            &ctx,
            &mut editor,
            &session,
            track,
            vec![Event::PointerMoved(compare)],
        );
        assert!(click(&mut editor, &session, "B").is_empty());
        let edit = editor.take_compare_edit().unwrap();
        let stamp = session.stamp();
        assert_eq!(edit.apply(&mut session).unwrap(), stamp);
        editor.finish_edit(edit);
        let shapes = context_menu(&ctx, &mut editor, &session, track, old_title);
        text_position(&shapes, "Compare: B");
        frame(
            &ctx,
            &mut editor,
            &session,
            track,
            Some(Pos2::new(10.0, 10.0)),
        );
        assert!(click(&mut editor, &session, picker).is_empty());
        if old_title == "Volt" {
            let (shapes, _) = frame(&ctx, &mut editor, &session, track, None);
            for legacy in ["Synth", "Bass"] {
                assert!(find_text_position(&shapes, legacy).is_none());
            }
        }
        let commands = click(&mut editor, &session, new_title);
        assert!(
            matches!(commands.as_slice(), [Command::ReplaceBuiltinInstrument {
            track: target, kind: destination,
        }] if *target == track && *destination == kind)
        );
        session.apply_manual(session.stamp(), &commands).unwrap();
        editor.prune_compare(&session);

        let replaced = session.device_id(track, DeviceKind::Instrument, 0).unwrap();
        assert_ne!(replaced, original);
        let after = session.document().manifest().clone();
        assert_eq!(after["tracks"][0]["instrument"], json!({"kind":kind}));
        let mut expected = before.clone();
        expected["tracks"][0]["instrument"] = json!({"kind":kind});
        assert_eq!(after, expected);
        let (shapes, _) = frame(&ctx, &mut editor, &session, track, None);
        text_position(&shapes, new_title);
        #[cfg(any(target_os = "macos", target_os = "linux", target_os = "windows"))]
        assert_eq!(
            editor.controller_focus(&session, Some(track), None)["device"],
            new_title
        );
        assert!(editor.poll_runtime_approval().is_none());
        assert!(editor.poll_custom_action().is_none());
        let shapes = context_menu(&ctx, &mut editor, &session, track, new_title);
        text_position(&shapes, "Compare: A");

        session.undo(session.stamp()).unwrap();
        editor.prune_compare(&session);
        assert_eq!(session.document().manifest(), &before);
        assert_eq!(
            session.device_id(track, DeviceKind::Instrument, 0),
            Some(original)
        );
        assert!(!session.can_undo());
        session.redo(session.stamp()).unwrap();
        assert_eq!(session.document().manifest(), &after);
        assert_eq!(
            session.device_id(track, DeviceKind::Instrument, 0),
            Some(replaced)
        );
    }
}

#[test]
fn hosted_custom_and_frozen_instruments_have_no_replacement_picker() {
    let session = ProjectSession::new(
        ProjectDocument::new()
            .with_manifest(json!({
                "formatVersion": 39,
                "tracks": [
                    {"type":1,"instrument":{"kind":-1,"pluginId":"fixture.hosted"}},
                    {"type":1,"instrument":{"kind":20}},
                    {"type":1,"instrument":{"kind":0},"frozenState":"plugin-states/frozen.bin"}
                ]
            }))
            .unwrap(),
    );
    let ctx = test_context();
    let mut editor = DeviceEditor::default();
    for index in 0..3 {
        let track = session.track_id(index).unwrap();
        let (shapes, commands) = frame(&ctx, &mut editor, &session, track, None);
        assert!(commands.is_empty());
        for label in ["Choose instrument", "Replace instrument"] {
            assert!(
                find_text_position(&shapes, label).is_none(),
                "track {index}"
            );
        }
    }
}

#[test]
fn custom_insertion_is_available_only_without_replacing_indexed_controls() {
    for (instrument, automation, picker, custom) in [
        (json!({"kind":-2}), json!([]), "Choose instrument", true),
        (json!({"kind":0}), json!([]), "Choose instrument", true),
        (
            json!({"kind":0}),
            json!([{"target":3,"deviceIndex":-1,"paramIndex":0,"points":[{"beat":1,"value":0.5}]}]),
            "Choose instrument",
            false,
        ),
        (json!({"kind":6}), json!([]), "Replace instrument", false),
    ] {
        let session = ProjectSession::new(
            ProjectDocument::new()
                .with_manifest(json!({
                    "formatVersion":39,
                    "tracks":[{"type":1,"instrument":instrument,"automation":automation}]
                }))
                .unwrap(),
        );
        let track = session.track_id(0).unwrap();
        let ctx = test_context();
        let mut editor = DeviceEditor::default();
        let (shapes, _) = frame(&ctx, &mut editor, &session, track, None);
        frame(
            &ctx,
            &mut editor,
            &session,
            track,
            Some(text_position(&shapes, picker)),
        );
        let (shapes, _) = frame(&ctx, &mut editor, &session, track, None);
        if instrument["kind"] == -2 {
            text_position(&shapes, "Volt");
            for legacy in ["Synth", "Bass"] {
                assert!(
                    find_text_position(&shapes, legacy).is_none(),
                    "{legacy} in empty-slot picker"
                );
            }
        }
        frame_with_events(
            &ctx,
            &mut editor,
            &session,
            track,
            vec![
                Event::PointerMoved(text_position(&shapes, "Instrument Rack")),
                Event::MouseWheel {
                    unit: egui::MouseWheelUnit::Point,
                    delta: egui::vec2(0.0, -1000.0),
                    modifiers: Modifiers::NONE,
                },
            ],
        );
        let (shapes, _) = frame(&ctx, &mut editor, &session, track, None);
        text_position(&shapes, "Twin");
        let item = find_text_position(&shapes, "Custom Instrument");
        assert_eq!(item.is_some(), custom);
        if let Some(item) = item {
            let (_, commands) = frame(&ctx, &mut editor, &session, track, Some(item));
            assert!(matches!(commands.as_slice(), [Command::InsertDevice {
                track: target, kind: DeviceKind::Instrument, builtin_kind: 20, index: 0,
            }] if *target == track));
            assert!(editor.poll_custom_action().is_none());
        }
    }
}
