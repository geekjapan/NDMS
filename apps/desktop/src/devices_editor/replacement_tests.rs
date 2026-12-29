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

// Nota offers Replace on every instrument card (`DeviceChainView.Clipboard.cs` 586).
#[test]
fn hosted_and_custom_instruments_have_a_replacement_picker_and_frozen_ones_have_none() {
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
    for (index, replace) in [(0, true), (1, true), (2, false)] {
        let track = session.track_id(index).unwrap();
        let (shapes, commands) = frame(&ctx, &mut editor, &session, track, None);
        assert!(commands.is_empty());
        assert!(
            find_text_position(&shapes, "Choose instrument").is_none(),
            "track {index}"
        );
        assert_eq!(
            find_text_position(&shapes, "Replace instrument").is_some(),
            replace,
            "track {index}"
        );
    }
}

fn plugin(byte: u8, name: &str) -> ndms_plugins::PluginDescriptor {
    ndms_plugins::PluginDescriptor {
        id: ndms_plugins::PluginId::Vst3([byte; 16]),
        name: name.into(),
        sidechain: None,
        vendor: None,
        category: None,
        instrument: true,
        version: 1,
    }
}

/// Picks `path` from the instrument menu and returns the request the menu leaves for the app.
fn pick(
    ctx: &Context,
    editor: &mut DeviceEditor,
    session: &ProjectSession,
    path: &[&str],
) -> device_drop::Request {
    let track = session.track_id(0).unwrap();
    for label in path {
        let (shapes, _) = frame(ctx, editor, session, track, None);
        let at = text_position(&shapes, label);
        frame_with_events(ctx, editor, session, track, vec![Event::PointerMoved(at)]);
        let (_, commands) = frame(ctx, editor, session, track, Some(at));
        assert!(commands.is_empty(), "{label}: {commands:?}");
    }
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(15);
    loop {
        if let Some(request) = device_drop::Request::take(ctx) {
            return request;
        }
        assert!(
            std::time::Instant::now() < deadline,
            "{path:?} left no request"
        );
        std::thread::sleep(std::time::Duration::from_millis(4));
    }
}

#[test]
fn instrument_menu_lists_enabled_plugins_and_swaps_a_plugin_in_one_undo() {
    let shown = plugin(1, "Zither");
    let hidden = plugin(2, "Hidden");
    let effect = ndms_plugins::PluginDescriptor {
        instrument: false,
        ..plugin(3, "Echo box")
    };
    let visibility: crate::settings::plugin_visibility::Visibility =
        serde_json::from_value(json!({"disabled":[hidden.id.to_string()]})).unwrap();
    for (instrument, path, expected) in [
        (
            json!({"kind":6}),
            ["Replace instrument", "Plug-ins", "Zither (VST3)"].as_slice(),
            json!({"kind":-1,"pluginId":shown.id.to_string()}),
        ),
        (
            json!({"kind":-1,"pluginId":plugin(9, "Old").id.to_string()}),
            &["Replace instrument", "Aurora"],
            json!({"kind":5}),
        ),
        (
            json!({"kind":-1,"pluginId":plugin(9, "Old").id.to_string()}),
            &["Replace instrument", "Instrument Rack"],
            json!({"kind":3}),
        ),
    ] {
        let ctx = test_context();
        let mut editor = DeviceEditor {
            palette_catalog_fixture: vec![shown.clone(), hidden.clone(), effect.clone()],
            rack_plugin_visibility: visibility.clone(),
            ..Default::default()
        };
        let mut session = ProjectSession::new(
            ProjectDocument::new()
                .with_manifest(json!({
                    "formatVersion":39,"tracks":[{"type":1,"instrument":instrument}]
                }))
                .unwrap(),
        );
        let track = session.track_id(0).unwrap();
        let before = session.document().manifest().clone();
        let request = pick(&ctx, &mut editor, &session, path);
        for name in ["Hidden (VST3)", "Echo box (VST3)"] {
            let (shapes, _) = frame(&ctx, &mut editor, &session, track, None);
            assert!(find_text_position(&shapes, name).is_none(), "{name}");
        }
        let plan = request.plan(&session).unwrap();
        assert!(plan.confirmation.is_none(), "{path:?}");
        session.apply_manual(plan.stamp, &plan.commands).unwrap();
        let after = &session.document().manifest()["tracks"][0]["instrument"];
        for (key, value) in expected.as_object().unwrap() {
            assert_eq!(&after[key], value, "{path:?}");
        }
        session.undo(session.stamp()).unwrap();
        assert_eq!(session.document().manifest(), &before);
        assert!(!session.can_undo());
    }
}

// Nota DeviceChainView.Move.cs, ReplaceInstrumentMenu.
#[test]
fn instrument_menu_lists_instruments_by_name_then_racks_then_plugins() {
    let ctx = test_context();
    let mut editor = DeviceEditor {
        palette_catalog_fixture: vec![plugin(1, "Zither")],
        ..Default::default()
    };
    let session = ProjectSession::new(
        ProjectDocument::new()
            .with_manifest(json!({
                "formatVersion":39,"tracks":[{"type":1,"instrument":{"kind":-2}}]
            }))
            .unwrap(),
    );
    let track = session.track_id(0).unwrap();
    let (shapes, _) = frame(&ctx, &mut editor, &session, track, None);
    let picker = text_position(&shapes, "Choose instrument");
    frame(&ctx, &mut editor, &session, track, Some(picker));
    let (shapes, _) = frame(&ctx, &mut editor, &session, track, None);
    let order = [
        "Custom Instrument",
        "External MIDI",
        "Aurora",
        "Consort",
        "Mosaic",
        "Rhythm",
        "Volt",
        "Drum Rack",
        "Instrument Rack",
    ]
    .map(|name| text_position(&shapes, name).y);
    assert!(order.is_sorted(), "{order:?}");
}

#[test]
fn swapping_a_plugin_asks_before_it_clears_automation() {
    let ctx = test_context();
    let mut editor = DeviceEditor::default();
    let session = ProjectSession::new(
        ProjectDocument::new()
            .with_manifest(json!({
                "formatVersion":39,
                "tracks":[{"type":1,
                    "instrument":{"kind":-1,"pluginId":plugin(9, "Old").id.to_string()},
                    "automation":[{"target":3,"deviceIndex":-1,"paramIndex":0,
                                   "points":[{"beat":1,"value":0.5}]}]}]
            }))
            .unwrap(),
    );
    let request = pick(
        &ctx,
        &mut editor,
        &session,
        &["Replace instrument", "Aurora"],
    );
    let question = request.plan(&session).unwrap().confirmation.unwrap();
    assert!(question.contains("automation"), "{question}");
}

#[test]
fn instrument_menu_gives_rhythm_its_default_kit_in_one_undo() {
    for (instrument, picker) in [
        (json!({"kind":-2}), "Choose instrument"),
        (json!({"kind":6}), "Replace instrument"),
        (json!({"kind":3}), "Replace instrument"),
    ] {
        let ctx = test_context();
        let mut editor = DeviceEditor::default();
        let mut session = ProjectSession::new(
            ProjectDocument::new()
                .with_manifest(json!({
                    "formatVersion":39,"tracks":[{"type":1,"instrument":instrument}]
                }))
                .unwrap(),
        );
        let track = session.track_id(0).unwrap();
        let before = session.document().manifest().clone();
        let request = pick(&ctx, &mut editor, &session, &[picker, "Rhythm"]);
        let plan = request.plan(&session).unwrap();
        assert!(plan.confirmation.is_none(), "{instrument}");
        session.apply_manual(plan.stamp, &plan.commands).unwrap();
        assert_eq!(
            session
                .rhythm_state(track)
                .unwrap()
                .factory_kit_id
                .as_deref(),
            Some(crate::browser::DEFAULT_RHYTHM_KIT)
        );
        session.undo(session.stamp()).unwrap();
        assert_eq!(session.document().manifest(), &before);
        assert!(!session.can_undo());
    }
}

// Nota lists Custom for every instrument (`DeviceChainView.Move.cs` 23-34). It cannot keep the
// indexed controls, so the app asks first when there are any.
#[test]
fn custom_insertion_asks_before_it_replaces_indexed_controls() {
    let lane =
        json!([{"target":3,"deviceIndex":-1,"paramIndex":0,"points":[{"beat":1,"value":0.5}]}]);
    let plugin = json!({"kind":-1,"pluginId":plugin(9, "Old").id.to_string()});
    for (instrument, automation, picker, asks) in [
        (json!({"kind":-2}), json!([]), "Choose instrument", None),
        (json!({"kind":0}), json!([]), "Choose instrument", None),
        (
            json!({"kind":0}),
            lane.clone(),
            "Choose instrument",
            Some(true),
        ),
        (
            json!({"kind":6}),
            json!([]),
            "Replace instrument",
            Some(false),
        ),
        (
            json!({"kind":6}),
            lane.clone(),
            "Replace instrument",
            Some(true),
        ),
        (
            json!({"kind":3}),
            json!([]),
            "Replace instrument",
            Some(false),
        ),
        (plugin.clone(), json!([]), "Replace instrument", Some(false)),
        (plugin, lane, "Replace instrument", Some(true)),
    ] {
        let label = format!("{instrument} {automation}");
        let mut session = ProjectSession::new(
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
        let item = text_position(&shapes, "Custom Instrument");
        let (_, commands) = frame(&ctx, &mut editor, &session, track, Some(item));
        assert!(editor.poll_custom_action().is_none());
        let request = device_drop::Request::take(&ctx);
        let Some(asks) = asks else {
            assert!(request.is_none(), "{label}");
            assert!(matches!(commands.as_slice(), [Command::InsertDevice {
                track: target, kind: DeviceKind::Instrument, builtin_kind: 20, index: 0,
            }] if *target == track));
            continue;
        };
        assert!(commands.is_empty(), "{label}");
        let before = session.document().manifest().clone();
        let plan = request
            .expect("a request for the app")
            .plan(&session)
            .unwrap();
        assert_eq!(plan.confirmation.is_some(), asks, "{label}");
        session.apply_manual(plan.stamp, &plan.commands).unwrap();
        let after = &session.document().manifest()["tracks"][0];
        assert_eq!(after["instrument"]["kind"], 20, "{label}");
        assert_eq!(after["automation"], json!([]), "{label}");
        session.undo(session.stamp()).unwrap();
        assert_eq!(session.document().manifest(), &before, "{label}");
        assert!(!session.can_undo(), "{label}");
    }

    // A Custom instrument does not offer itself again, as the other instruments.
    let session = ProjectSession::new(
        ProjectDocument::new()
            .with_manifest(json!({
                "formatVersion":39,"tracks":[{"type":1,"instrument":{"kind":20}}]
            }))
            .unwrap(),
    );
    let track = session.track_id(0).unwrap();
    let ctx = test_context();
    let mut editor = DeviceEditor::default();
    let (shapes, _) = frame(&ctx, &mut editor, &session, track, None);
    let picker = text_position(&shapes, "Replace instrument");
    frame(&ctx, &mut editor, &session, track, Some(picker));
    let (shapes, _) = frame(&ctx, &mut editor, &session, track, None);
    text_position(&shapes, "External MIDI");
    let named = |shape: &&_| {
        find_text_position(std::slice::from_ref(*shape), "Custom Instrument").is_some()
    };
    assert_eq!(
        shapes.iter().filter(named).count(),
        1,
        "the name of the card"
    );
}
