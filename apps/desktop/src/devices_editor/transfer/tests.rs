// SPDX-License-Identifier: AGPL-3.0-only

use eframe::egui::{Context, Event};
use ndms_project::ProjectDocument;
use serde_json::json;

use crate::{Action, Desktop, Workspace, settings::Language};

use super::super::tests::{
    find_text_position, frame, frame_with_events, test_context, text_position,
};
use super::*;

fn fixture(plugin_source: bool) -> ProjectDocument {
    let base = ProjectDocument::new();
    let mut manifest = base.manifest().clone();
    let sampler = if plugin_source {
        json!({"kind":-1, "pluginId":"MissingInstrument", "pluginName":"Hosted source"})
    } else {
        json!({"kind":1, "bypassed":true})
    };
    manifest["tracks"] = json!([
        {"type":1, "name":"Source", "instrument":sampler,
         "midiClips":[{"start":0,"lengthBeats":4,"notes":[]}],
         "sessionSlots":[{"scene":0,"lengthBeats":4,"notes":[]}],
         "devices":[{"builtinKind":4}],
         "automation":[{"target":3,"deviceIndex":-1,"paramIndex":1,
                        "points":[{"beat":1,"value":0.5}]}]},
        {"type":1, "name":"Target", "instrument":{"kind":0}},
        {"type":0, "name":"Audio"},
        {"type":1, "name":"Hosted", "instrument":{"kind":-1,"pluginId":"MissingPlugin"}},
        {"type":1, "name":"Empty", "instrument":{"kind":-2}},
    ]);
    base.with_manifest(manifest).unwrap()
}

fn click(
    ctx: &Context,
    editor: &mut DeviceEditor,
    session: &ProjectSession,
    track: TrackId,
    text: &str,
) -> Vec<Command> {
    let (shapes, commands) = frame(ctx, editor, session, track, None);
    assert!(commands.is_empty());
    frame(
        ctx,
        editor,
        session,
        track,
        Some(text_position(&shapes, text)),
    )
    .1
}

#[test]
fn move_and_copy_confirm_replacement_and_undo_in_one_edit() {
    for (button, confirm, copy) in [
        ("Move to track…", "Confirm move", false),
        ("Copy to track…", "Confirm copy", true),
    ] {
        let ctx = test_context();
        let mut editor = DeviceEditor::default();
        let mut app = Desktop::empty(None, vec![]);
        app.workspace = Some(Workspace::new(fixture(false), &ctx, false));
        let session = &app.workspace.as_ref().unwrap().session;
        let source = session.track_id(0).unwrap();
        let target = session.track_id(1).unwrap();
        let source_instrument = session
            .device_id(source, DeviceKind::Instrument, 0)
            .unwrap();
        let old_target = session
            .device_id(target, DeviceKind::Instrument, 0)
            .unwrap();
        let before = session.document().manifest().clone();
        let stamp = session.stamp();

        for label in ["Sampler", button, "2 · Target"] {
            assert!(click(&ctx, &mut editor, session, source, label).is_empty());
        }
        assert_eq!(session.stamp(), stamp);
        assert!(!session.can_undo());

        let (shapes, _) = frame(&ctx, &mut editor, session, source, None);
        assert!(find_text_position(&shapes, "Replaces Synth on the destination track.").is_some());
        assert_eq!(
            find_text_position(&shapes, "Deletes the source track “Source”.").is_some(),
            !copy
        );
        let commands = click(&ctx, &mut editor, session, source, confirm);
        assert_eq!(commands.len(), 1);
        app.dispatch(Action::PanelCommands(stamp, commands), &ctx);
        let workspace = app.workspace.as_ref().unwrap();
        assert_eq!(workspace.selected_track(), Some(target));
        let session = &workspace.session;
        let destination_index = session.track_index(target).unwrap();
        let destination = &session.document().manifest()["tracks"][destination_index];
        assert_eq!(destination["instrument"], before["tracks"][0]["instrument"]);
        let landed = session
            .device_id(target, DeviceKind::Instrument, 0)
            .unwrap();
        assert_ne!(landed, old_target);
        if copy {
            assert_ne!(landed, source_instrument);
            assert_eq!(
                session.document().manifest()["tracks"][0],
                before["tracks"][0]
            );
            assert_eq!(destination["automation"], before["tracks"][1]["automation"]);
        } else {
            assert_eq!(landed, source_instrument);
            assert!(session.track_index(source).is_none());
            assert_eq!(destination["automation"], before["tracks"][0]["automation"]);
            assert!(destination["midiClips"].is_null());
            assert!(destination["sessionSlots"].is_null());
            assert!(destination["devices"].is_null());
        }

        app.dispatch(Action::Undo, &ctx);
        let session = &app.workspace.as_ref().unwrap().session;
        assert_eq!(session.document().manifest(), &before);
        assert_eq!(
            session.device_id(source, DeviceKind::Instrument, 0),
            Some(source_instrument)
        );
        assert_eq!(
            session.device_id(target, DeviceKind::Instrument, 0),
            Some(old_target)
        );
        assert!(!session.can_undo());
        assert!(frame(&ctx, &mut editor, session, source, None).1.is_empty());
    }
}

#[test]
fn cancel_and_stale_confirmation_leave_both_tracks_intact() {
    let ctx = test_context();
    let mut editor = DeviceEditor::default();
    let mut session = ProjectSession::new(fixture(false));
    let source = session.track_id(0).unwrap();
    let target = session.track_id(1).unwrap();
    let before = session.document().manifest().clone();
    let stamp = session.stamp();
    for label in ["Sampler", "Move to track…", "2 · Target", "Cancel"] {
        assert!(click(&ctx, &mut editor, &session, source, label).is_empty());
    }
    assert_eq!(session.document().manifest(), &before);
    assert_eq!(session.stamp(), stamp);
    assert!(!session.can_undo());

    for label in ["Move to track…", "2 · Target"] {
        assert!(click(&ctx, &mut editor, &session, source, label).is_empty());
    }
    let mut blocked = Vec::new();
    editor.show_window(
        &ctx,
        &session,
        Language::English,
        true,
        &mut blocked,
        |_, _| {
            panic!("blocked editor must not handle shortcuts");
        },
    );
    assert!(blocked.is_empty());
    let (shapes, commands) = frame(&ctx, &mut editor, &session, source, None);
    assert!(commands.is_empty());
    assert!(find_text_position(&shapes, "Confirm move").is_none());

    for label in ["Move to track…", "2 · Target"] {
        assert!(click(&ctx, &mut editor, &session, source, label).is_empty());
    }
    let (shapes, _) = frame(&ctx, &mut editor, &session, source, None);
    let confirm = text_position(&shapes, "Confirm move");
    session
        .apply(
            stamp,
            &[Command::RenameTrack {
                track: target,
                name: "Changed".into(),
            }],
        )
        .unwrap();
    let updated = session.document().manifest().clone();
    let (shapes, commands) = frame(&ctx, &mut editor, &session, source, Some(confirm));
    assert!(commands.is_empty());
    assert!(find_text_position(&shapes, "Confirm move").is_none());
    assert_eq!(session.document().manifest(), &updated);
}

#[test]
fn protects_hosted_destinations_and_allows_pending_instruments_in_empty_slots() {
    for (plugin_source, card) in [(false, "Sampler"), (true, "Hosted source")] {
        let ctx = test_context();
        let mut editor = DeviceEditor::default();
        let mut session = ProjectSession::new(fixture(plugin_source));
        let source = session.track_id(0).unwrap();

        for label in [
            card,
            "Copy to track…",
            "4 · Hosted",
            "Confirm copy",
            "5 · Empty",
        ] {
            assert!(click(&ctx, &mut editor, &session, source, label).is_empty());
        }
        let (shapes, _) = frame(&ctx, &mut editor, &session, source, None);
        for not_a_destination in ["1 · Source", "3 · Audio"] {
            assert!(find_text_position(&shapes, not_a_destination).is_none());
        }
        assert!(find_text_position(&shapes, "No compatible destination tracks.").is_none());
        text_position(
            &shapes,
            "Installs the instrument in the empty destination slot.",
        );
        if plugin_source {
            let before = session.document().manifest().clone();
            let commands = click(&ctx, &mut editor, &session, source, "Confirm copy");
            assert_eq!(commands.len(), 1);
            session.apply_manual(session.stamp(), &commands).unwrap();
            let tracks = &session.document().manifest()["tracks"];
            assert_eq!(tracks[4]["instrument"], before["tracks"][0]["instrument"]);
            assert_eq!(tracks[3], before["tracks"][3]);
            assert_eq!(tracks[0], before["tracks"][0]);
            session.undo(session.stamp()).unwrap();
            assert_eq!(session.document().manifest(), &before);
            continue;
        }
        let (_, commands) = frame_with_events(
            &ctx,
            &mut editor,
            &session,
            source,
            vec![Event::Key {
                key: egui::Key::Escape,
                physical_key: None,
                pressed: true,
                repeat: false,
                modifiers: egui::Modifiers::NONE,
            }],
        );
        assert!(commands.is_empty());
        let (shapes, _) = frame(&ctx, &mut editor, &session, source, None);
        assert!(find_text_position(&shapes, "Confirm copy").is_none());
        assert!(!session.can_undo());
    }
}
