// SPDX-License-Identifier: AGPL-3.0-only

use std::fs;

use ndms_project::ProjectDocument;
use ndms_racks::{Chain, Child, EmbeddedSample, RackKind, RackState};
use ndms_session::{Command, ProjectSession};
use serde_json::json;

use crate::devices_editor::{
    DeviceEditor,
    tests::{frame, frame_at_height, test_context, text_position},
};

fn project(root: &std::path::Path, device: serde_json::Value) -> ProjectSession {
    fs::create_dir_all(root.join("samples")).unwrap();
    fs::create_dir(root.join("plugin-states")).unwrap();
    ndms_media::Audio {
        sample_rate: 48_000,
        frames: vec![[0.05; 2]; 4096],
    }
    .write_wav(&root.join("samples/program.wav"))
    .unwrap();

    let rack_bytes = |kind, name: &str| {
        let mut rack = RackState::empty(kind);
        rack.chains.push(Chain {
            name: name.into(),
            trigger: 36,
            mute: true,
            gain: 0.0,
            instrument: Child {
                kind: 1,
                ..Child::default()
            },
            sampler: Some(EmbeddedSample {
                root: 36,
                loop_enabled: false,
                channels: 1,
                frames: 4096,
                sample_rate: 48_000.0,
                samples: vec![0.8; 4096],
            }),
            ..Chain::default()
        });
        rack.encode().unwrap()
    };
    fs::write(
        root.join("plugin-states/drum.bin"),
        rack_bytes(RackKind::Drum, "Ghost pad"),
    )
    .unwrap();
    fs::write(
        root.join("plugin-states/rack.bin"),
        rack_bytes(RackKind::Instrument, "Low layer"),
    )
    .unwrap();
    let source = |name, kind, state| {
        json!({
            "type": 1, "name": name, "mainOutput": -1,
            "instrument": {"kind": kind, "state": state},
            "midiClips": [{"startBeat": 0, "lengthBeats": 0.25,
                "notes": [{"pitch": 36, "velocity": 1.0, "start": 0.03, "length": 0.15}]}],
        })
    };
    fs::write(
        root.join("project.json"),
        json!({
            "formatVersion": 39,
            "tracks": [
                {"type": 0, "name": "Program",
                 "audioClips": [{"sample": "samples/program.wav", "startBeat": 0}],
                 "devices": [device]},
                source("Drums", 4, Some("plugin-states/drum.bin")),
                source("Layers", 3, Some("plugin-states/rack.bin")),
                source("Rhythm", 12, None),
            ],
        })
        .to_string(),
    )
    .unwrap();
    ProjectSession::new(ProjectDocument::open(root).unwrap())
}

#[test]
fn f0442_sidechain_picker_drives_the_selected_pad_or_chain_at_the_selected_tap() {
    let temp = tempfile::tempdir().unwrap();
    let mut session = project(
        &temp.path().join("routing.nota"),
        json!({"builtinKind": 1, "params": [-35, 8, 0.1, 20, 0, 0, 100, 1]}),
    );
    let track = session.track_id(0).unwrap();
    let ctx = test_context();
    let mut editor = DeviceEditor::default();
    let click = |editor: &mut DeviceEditor, session: &ProjectSession, name| {
        let (shapes, _) = frame(&ctx, editor, session, track, None);
        frame(
            &ctx,
            editor,
            session,
            track,
            Some(text_position(&shapes, name)),
        )
        .1
    };
    let render = |session: &ProjectSession| {
        ndms_engine::Renderer::prepare(session.document(), 48_000)
            .unwrap()
            .render(4096, 128)
            .unwrap()
            .frames
    };
    click(&mut editor, &session, "Compressor");
    for (index, name) in [(1, "Ghost pad"), (2, "Low layer")] {
        click(&mut editor, &session, "Internal");
        let commands = click(&mut editor, &session, name);
        assert_eq!(commands.len(), 1);
        session.apply(session.stamp(), &commands).unwrap();
        let effect = |session: &ProjectSession| {
            session.document().manifest()["tracks"][0]["devices"][0].clone()
        };
        assert_eq!(effect(&session)["sidechainSource"], index);
        assert_eq!(effect(&session)["sidechainPart"], 0);
        let post = render(&session);
        let commands = click(&mut editor, &session, "Post FX");
        assert_eq!(commands.len(), 1);
        let old = session.stamp();
        let invalid = Command::SetTrackSidechain {
            track,
            device_index: Some(0),
            source: session.track_id(index),
            part: Some(127),
            tap_pre: Some(true),
            gain_db: None,
        };
        assert!(session.apply(old, &[invalid]).is_err());
        assert_eq!(session.stamp(), old);
        session.apply(old, &commands).unwrap();
        assert!(session.apply(old, &commands).is_err());
        assert_eq!(effect(&session)["sidechainSource"], index);
        assert_eq!(effect(&session)["sidechainPart"], 0);
        assert_eq!(effect(&session)["sidechainTapPre"], true);
        let pre = render(&session);
        assert_eq!(pre[..720], post[..720]);
        assert_eq!(post[1024], [0.05 * std::f32::consts::FRAC_1_SQRT_2; 2]);
        assert!(pre[1024][0] < post[1024][0] / 2.0);
        session.undo(session.stamp()).unwrap();
        assert_eq!(render(&session), post);
        session.undo(session.stamp()).unwrap();
        assert!(!session.can_undo());
    }
}

// SidechainSourcePicker.cs:172-181 disables the parts of a frozen track only. Its whole track and
// the parts of a bypassed instrument stay on offer, and the tap switch is never blocked.
#[test]
fn f2249_the_picker_offers_bypassed_parts_and_only_the_whole_of_a_frozen_track() {
    let temp = tempfile::tempdir().unwrap();
    let mut session = project(
        &temp.path().join("silent.nota"),
        json!({"builtinKind": 1, "params": [-35, 8, 0.1, 20, 0, 0, 100, 1]}),
    );
    let track = session.track_id(0).unwrap();
    let drums = session.track_id(1).unwrap();
    let ctx = test_context();
    let mut editor = DeviceEditor::default();
    let click = |editor: &mut DeviceEditor, session: &ProjectSession, name| {
        let (shapes, _) = frame(&ctx, editor, session, track, None);
        let at = text_position(&shapes, name);
        frame(&ctx, editor, session, track, Some(at)).1
    };
    let key = |part| {
        move |command: &Command| {
            matches!(command, Command::SetTrackSidechain { source: Some(source), part: to, .. }
                if *source == drums && *to == part)
        }
    };
    click(&mut editor, &session, "Compressor");
    let instrument = session
        .device_id(drums, ndms_session::DeviceKind::Instrument, 0)
        .unwrap();
    let bypass = Command::SetDeviceBypass {
        device: instrument,
        bypassed: true,
    };
    session.apply(session.stamp(), &[bypass]).unwrap();
    click(&mut editor, &session, "Internal");
    let picked = click(&mut editor, &session, "Ghost pad");
    assert!(matches!(&picked[..], [command] if key(Some(0))(command)));
    session.apply(session.stamp(), &picked).unwrap();

    let print = ndms_media::Audio {
        sample_rate: 48_000,
        frames: vec![[0.5; 2]; 480],
    };
    let manifest = session.document().manifest();
    let state = ndms_engine::freeze_blob::FrozenState::capture(manifest, print, 0).unwrap();
    let freeze = Command::SetTrackFreeze {
        track: drums,
        state: Some(state),
    };
    session.apply(session.stamp(), &[freeze]).unwrap();
    // The key that is already there keeps its part and its tap switch.
    let tap = click(&mut editor, &session, "Post FX");
    assert!(matches!(
        &tap[..],
        [Command::SetTrackSidechain {
            tap_pre: Some(true),
            ..
        }]
    ));
    let clear = Command::SetTrackSidechain {
        track,
        device_index: Some(0),
        source: None,
        part: None,
        tap_pre: None,
        gain_db: None,
    };
    session.apply(session.stamp(), &[clear]).unwrap();
    click(&mut editor, &session, "Internal");
    assert!(click(&mut editor, &session, "Ghost pad").is_empty());
    click(&mut editor, &session, "Internal");
    let picked = click(&mut editor, &session, "Drums");
    assert!(matches!(
        &picked[..],
        [Command::SetDeviceSidechain {
            source: Some(source),
            ..
        }] if *source == drums
    ));

    // Back to the key on the pad. Once its part is gone, the key has a row of its own that
    // cannot be picked (:182-183).
    for _ in 0..2 {
        session.undo(session.stamp()).unwrap();
    }
    let removal = Command::RemoveDevice { device: instrument };
    session.apply(session.stamp(), &[removal]).unwrap();
    click(&mut editor, &session, "Drums · Missing part");
    assert!(click(&mut editor, &session, "Missing part").is_empty());
}

#[test]
fn nested_sidechain_picker_keeps_the_selected_voice_when_switching_tap() {
    nested_picker(
        Child {
            kind: 1,
            ..Default::default()
        },
        "Compressor",
        |_, _| {},
    );
}

fn nested_picker(
    child: Child,
    name: &str,
    setup: impl FnOnce(&mut DeviceEditor, &ProjectSession),
) -> ProjectSession {
    use crate::devices_editor::tests::{find_text_position, frame_at_height};

    let mut rack = RackState::empty(RackKind::Audio);
    rack.chains.push(Chain {
        name: "Detector branch".into(),
        effects: vec![child],
        ..Chain::default()
    });
    let (doc, state, _) = ProjectDocument::new()
        .with_retained_plugin_state(&rack.encode().unwrap())
        .unwrap();
    let mut session = ProjectSession::new(
        doc.with_manifest(json!({
            "formatVersion": 39,
            "tracks": [
                {"type": 0, "devices": [{"builtinKind": 5, "state": state}]},
                {"type": 1, "name": "Rhythm", "instrument": {"kind": 12},"mainOutput":-1,
                "midiClips":[{"startBeat":0,"lengthBeats":0.25,
                "notes":[{"pitch":36,"velocity":1.0,"start":0.03,"length":0.15}]}]},
            ],
        }))
        .unwrap(),
    );
    let owner = session.track_id(0).unwrap();
    let context = test_context();
    let mut editor = DeviceEditor::default();
    setup(&mut editor, &session);
    let click = |editor: &mut DeviceEditor, session: &ProjectSession, name| {
        for _ in 0..120 {
            let (shapes, _) = frame_at_height(&context, editor, session, owner, None, 920.0);
            if let Some(pos) = find_text_position(&shapes, name) {
                return frame_at_height(&context, editor, session, owner, Some(pos), 920.0).1;
            }
            std::thread::yield_now();
        }
        panic!("missing rack control {name:?}");
    };

    click(&mut editor, &session, "Audio Effect Rack");
    click(&mut editor, &session, "Detector branch");
    click(&mut editor, &session, name);
    click(&mut editor, &session, "Internal");
    let commands = click(&mut editor, &session, "1 Kick");
    assert_eq!(commands.len(), 1);
    session.apply(session.stamp(), &commands).unwrap();
    let before = session.document().manifest()["tracks"][0]["nestedSidechains"].clone();

    let commands = click(&mut editor, &session, "Post FX");
    assert_eq!(commands.len(), 1);
    session.apply(session.stamp(), &commands).unwrap();
    assert_eq!(
        session.document().manifest()["tracks"][0]["nestedSidechains"],
        json!([{"host": 0, "chain": 0, "slot": 0, "source": 1, "part": 0, "tapPre": true}]),
    );
    session.undo(session.stamp()).unwrap();
    assert_eq!(
        session.document().manifest()["tracks"][0]["nestedSidechains"],
        before
    );
    session.redo(session.stamp()).unwrap();
    session
}

#[cfg(target_os = "linux")]
#[test]
#[ignore = "requires the sibling scanner and host and self-built VST2 key fixture"]
fn f0442_plugin_in_rack_receives_the_selected_voice_only_when_available() {
    use ndms_engine::{
        HostedEffectAddress, HostedNode, HostedOfflineRenderer, PreparedOfflineRackEffect,
        StreamingPolicy,
    };
    use ndms_plugins::{BinaryFormat, PluginHost, PluginId};
    let id = PluginId::Vst2(u32::from_be_bytes(*b"NDG2"));
    let mut binary = None;
    let session = nested_picker(
        Child {
            plugin_id: id.to_string(),
            ..Default::default()
        },
        &id.to_string(),
        |editor, session| {
            binary =
                Some(editor.scan_test_effect(session, BinaryFormat::Vst2, "NDMS_TEST_VST2_KEY"));
        },
    );
    let binary = binary.unwrap();
    let render = |doc: &ProjectDocument, approved| {
        let mut inserts = vec![];
        if approved {
            let worker = crate::playback::installed_worker("ndms-plugin-host").unwrap();
            let host = PluginHost::open_binary(
                &worker,
                id,
                &binary,
                48_000,
                std::time::Duration::from_secs(5),
            )
            .unwrap();
            let address = HostedEffectAddress {
                drum: None,
                chain: 0,
                slot: 0,
            };
            inserts.push(
                PreparedOfflineRackEffect::new(HostedNode::Track(0), Some(0), address, host)
                    .unwrap(),
            );
        }
        HostedOfflineRenderer::prepare_with_rack_effects(
            doc,
            48_000,
            vec![],
            inserts,
            &Default::default(),
            StreamingPolicy::Memory,
        )
        .unwrap()
        .render(4096, 128)
        .unwrap()
        .frames
    };
    let doc = session.document();
    assert!(render(doc, true).iter().flatten().any(|x| x.abs() > 0.01));
    assert_eq!(render(doc, false), vec![[0.; 2]; 4096]);
    let mut manifest = doc.manifest().clone();
    manifest["tracks"][0]["nestedSidechains"][0]["part"] = json!(1);
    assert_eq!(
        render(&doc.with_manifest(manifest).unwrap(), true),
        vec![[0.; 2]; 4096]
    );
}

#[cfg(target_os = "linux")]
#[test]
#[ignore = "requires sibling scanner and host and self-built VST fixtures"]
fn f0442_plugin_card_selects_muted_pad_and_preserves_saved_route_after_rescan() {
    use crate::devices_editor::tests::find_text_position;
    use ndms_engine::{HostedNode, HostedOfflineRenderer, PreparedOfflineHostedInsert};
    use ndms_plugins::{BinaryFormat, PluginHost, PluginId};
    let temp = tempfile::tempdir().unwrap();
    use crate::devices_editor::tests::frame_with_events_at_height;
    use eframe::egui::{
        Event,
        accesskit::{Action, ActionData, ActionRequest},
    };
    let plugin = PluginId::Vst2(u32::from_be_bytes(*b"NDG2"));
    let mut session = project(
        &temp.path().join("key.nota"),
        json!({"builtinKind":-1,"pluginName":"Test Key","pluginId":plugin}),
    );
    let track = session.track_id(0).unwrap();
    let ctx = test_context();
    let mut editor = DeviceEditor::default();
    ctx.enable_accesskit();
    let binary = editor.scan_test_effect(&session, BinaryFormat::Vst2, "NDMS_TEST_VST2_KEY");
    let click = |editor: &mut DeviceEditor, session: &ProjectSession, name| {
        let (shapes, _) = frame(&ctx, editor, session, track, None);
        frame(
            &ctx,
            editor,
            session,
            track,
            Some(text_position(&shapes, name)),
        )
        .1
    };
    let render = |session: &ProjectSession| {
        let host = PluginHost::open_binary(
            &crate::playback::installed_worker("ndms-plugin-host").unwrap(),
            plugin,
            &binary,
            48_000,
            std::time::Duration::from_secs(5),
        )
        .unwrap();
        let insert = PreparedOfflineHostedInsert::new(HostedNode::Track(0), 0, host).unwrap();
        HostedOfflineRenderer::prepare(session.document(), 48_000, vec![insert])
            .unwrap()
            .render(4096, 128)
            .unwrap()
            .frames
    };
    click(&mut editor, &session, "Test Key");
    click(&mut editor, &session, "Full card");
    let (shapes, _) = frame(&ctx, &mut editor, &session, track, None);
    text_position(&shapes, "Key dB");
    text_position(&shapes, "Mix %");
    click(&mut editor, &session, "Off");
    let select = click(&mut editor, &session, "Ghost pad");
    assert_eq!(select.len(), 1);
    session.apply(session.stamp(), &select).unwrap();
    let post = render(&session);
    let toggle = click(&mut editor, &session, "Post FX");
    session.apply(session.stamp(), &toggle).unwrap();
    let pre = render(&session);
    assert!(pre[1024][0] > post[1024][0] + 0.1);
    session.undo(session.stamp()).unwrap();
    assert_eq!(render(&session), post);
    session.redo(session.stamp()).unwrap();
    assert_eq!(render(&session), pre);
    for (name, value) in [("Sidechain gain", -6.), ("Sidechain mix", 25.)] {
        let (output, _) =
            frame_with_events_at_height(&ctx, &mut editor, &session, track, vec![], 620.);
        let controls = output.platform_output.accesskit_update.unwrap();
        let target = controls
            .nodes
            .iter()
            .find(|(_, node)| node.label() == Some(name) && node.supports_action(Action::SetValue))
            .unwrap()
            .0;
        let event = Event::AccessKitActionRequest(ActionRequest {
            target,
            action: Action::SetValue,
            data: Some(ActionData::NumericValue(value)),
        });
        let (_, commands) =
            frame_with_events_at_height(&ctx, &mut editor, &session, track, vec![event], 620.);
        assert_eq!(commands.len(), 1);
        session.apply(session.stamp(), &commands).unwrap();
    }
    let effect = &session.document().manifest()["tracks"][0]["devices"][0];
    assert_eq!(effect["sidechainGain"], -6.);
    assert_eq!(effect["sidechainMix"], 0.25);
    let dry = 0.05 * std::f32::consts::FRAC_1_SQRT_2;
    let keyed = post[1024][0] + (pre[1024][0] - post[1024][0]) * 10_f32.powf(-6. / 20.);
    assert!((render(&session)[1024][0] - (dry * 0.75 + keyed * 0.25)).abs() < 1e-6);
    click(&mut editor, &session, "Compact card");
    let (shapes, _) = frame(&ctx, &mut editor, &session, track, None);
    text_position(&shapes, "Sidechain · Drums · Ghost pad");
    let saved = session.document().manifest().clone();
    editor.scan_test_effect(&session, BinaryFormat::Vst2, "NDMS_TEST_VST2_FIXTURE");
    let (shapes, _) = frame(&ctx, &mut editor, &session, track, None);
    assert!(find_text_position(&shapes, "Key dB").is_none());
    assert_eq!(session.document().manifest(), &saved);
    let clear = click(&mut editor, &session, "Disconnect sidechain");
    session.apply(session.stamp(), &clear).unwrap();
    assert_eq!(
        session.document().manifest()["tracks"][0]["devices"][0]["sidechainSource"],
        -1
    );
    session.undo(session.stamp()).unwrap();
    assert_eq!(session.document().manifest(), &saved);
}

/// AutoGainDeviceBody.cs:186 lists the pads, chains and voices below their track.
#[test]
fn f1452_level_matches_a_pad_or_a_voice_of_another_track() {
    let dir = tempfile::tempdir().unwrap();
    let mut session = project(dir.path(), json!({"builtinKind": 18}));
    let ctx = test_context();
    let mut editor = DeviceEditor::default();
    let track = session.track_id(0).unwrap();
    let mut press = |session: &ProjectSession, label: &str| {
        let (shapes, edits) = frame_at_height(&ctx, &mut editor, session, track, None, 1000.0);
        assert!(edits.is_empty());
        let at = text_position(&shapes, label);
        frame_at_height(&ctx, &mut editor, session, track, Some(at), 1000.0).1
    };
    assert!(press(&session, &crate::devices_editor::device_name("auto-gain")).is_empty());
    let before = session.document().manifest().clone();
    let mut caption = "Target -14.0 LUFS";
    for (label, source, part) in [
        ("Match track · Drums · Ghost pad", 1, 0),
        ("Match track · Layers · Low layer", 2, 0),
        ("Match track · Drums", 1, -1),
    ] {
        assert!(press(&session, caption).is_empty());
        caption = "Ref -14.0 LUFS";
        let edits = press(&session, label);
        assert_eq!(edits.len(), 1, "{label}: {edits:?}");
        session.apply(session.stamp(), &edits).unwrap();
        let row = &session.document().manifest()["tracks"][0]["devices"][0];
        assert_eq!(row["sidechainSource"], source, "{label}");
        assert_eq!(row["sidechainPart"].as_i64().unwrap_or(-1), part, "{label}");
        ndms_engine::Renderer::prepare(session.document(), 48_000).unwrap();
    }
    for _ in 0..3 {
        session.undo(session.stamp()).unwrap();
    }
    assert_eq!(*session.document().manifest(), before);
}
