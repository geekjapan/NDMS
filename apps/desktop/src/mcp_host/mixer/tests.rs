// SPDX-License-Identifier: AGPL-3.0-only

use eframe::egui::Context;
use ndms_project::ProjectDocument;
use serde_json::json;

use crate::mcp_host::appearance::http_tests;

fn toggle(app: &mut crate::Desktop, ctx: &Context, label: &str) {
    use eframe::egui::{
        CentralPanel, Event, RawInput,
        accesskit::{Action, ActionRequest},
    };

    ctx.enable_accesskit();
    let mut frame = |events| {
        ctx.run(
            RawInput {
                events,
                ..Default::default()
            },
            |ctx| {
                CentralPanel::default().show(ctx, |ui| {
                    app.mcp.host.show(
                        ui,
                        app.mcp.server.as_mut().unwrap(),
                        &app.recording,
                        &app.playback,
                        &app.settings.current,
                    );
                });
            },
        )
    };
    let output = frame(vec![]);
    let target = output
        .platform_output
        .accesskit_update
        .unwrap()
        .nodes
        .into_iter()
        .find_map(|(id, node)| (node.label() == Some(label)).then_some(id))
        .expect("visible sharing checkbox");
    frame(vec![Event::AccessKitActionRequest(ActionRequest {
        action: Action::Click,
        target,
        data: None,
    })]);
}

#[cfg(any(target_os = "macos", target_os = "linux", target_os = "windows"))]
#[test]
fn script_controller_reads_require_project_permission_on_top_of_controller_sharing() {
    let fixture = tempfile::tempdir().unwrap();
    let ctx = Context::default();
    let mut app = http_tests::start(
        &ctx,
        fixture.path(),
        "scripting,controllers",
        ProjectDocument::new(),
    );
    let input = "Share this controller input, loaded profile information, and the Session and device selections";
    let scripts = "Let approved local scripts read this project's shared MIDI input, recent activity, mappings, profiles and device focus";
    let snapshot = |app: &mut crate::Desktop| {
        app.sync_mcp_grants().unwrap();
        let session = &app.workspace.as_ref().unwrap().session;
        let view =
            app.mcp
                .host
                .controllers
                .script_snapshot(&mut app.midi_monitor, session, || json!(null))?;
        app.mcp
            .server
            .as_ref()
            .unwrap()
            .script_live_with_controllers(session, Some(view))
    };

    toggle(&mut app, &ctx, input);
    assert!(snapshot(&mut app).is_none());
    toggle(&mut app, &ctx, scripts);
    let old = snapshot(&mut app).unwrap();
    let raw: serde_json::Value = serde_json::from_str(&old.snapshot().unwrap()).unwrap();
    assert_eq!(
        raw["controller"]["profiles"]["profiles"][0]["id"],
        "midi-mixer"
    );
    assert_eq!(raw["controller"]["activity"], json!([]));
    toggle(&mut app, &ctx, input);
    assert!(snapshot(&mut app).is_none());
    assert!(!old.is_current());
    toggle(&mut app, &ctx, input);
    assert!(snapshot(&mut app).is_none());
    toggle(&mut app, &ctx, scripts);
    let restored = snapshot(&mut app).unwrap();
    app.workspace = Some(crate::Workspace::new(ProjectDocument::new(), &ctx, false));
    assert!(snapshot(&mut app).is_none());
    assert!(!restored.is_current());
    app.stop_mcp();
}

#[test]
fn script_views_expire_when_an_approved_worker_disappears_without_an_edit() {
    use ndms_mcp::ApprovedHostedAutomation;
    use ndms_session::{HostedEffect, PluginId};

    let fixture = tempfile::tempdir().unwrap();
    let ctx = Context::default();
    let doc = ProjectDocument::new();
    let mut manifest = doc.manifest().clone();
    let plugin = PluginId::Vst3([0x12; 16]);
    manifest["master"]["devices"] = json!([{"builtinKind":-1,"pluginId":plugin,"bypassed":false}]);
    let mut app = http_tests::start(
        &ctx,
        fixture.path(),
        "arrangement,scripting",
        doc.with_manifest(manifest).unwrap(),
    );
    app.sync_mcp_grants().unwrap();
    let session = &app.workspace.as_ref().unwrap().session;
    let stamp = session.stamp();
    app.mcp.host.hosted_automation = true;
    app.mcp.host.script_hosted_automation = true;
    let server = app.mcp.server.as_mut().unwrap();
    let approved = ApprovedHostedAutomation::new(
        HostedEffect::Master(0),
        plugin,
        "Fixture".into(),
        48_000,
        true,
        vec![(4, "Mix".into())],
    )
    .unwrap();
    server.set_automation_tools(stamp, false, vec![approved]);
    server.share_hosted_automation_with_scripts(Some(stamp.generation));
    let previous = server.script_live_publication(session).unwrap();
    assert!(previous.is_current());

    // The synthetic worker was present at publication, then removed before the script completed.
    app.sync_script_views();
    let session = &app.workspace.as_ref().unwrap().session;
    assert_eq!(session.stamp(), stamp);
    assert!(!previous.is_current());
    assert!(
        app.mcp
            .server
            .as_ref()
            .unwrap()
            .script_live_publication(session)
            .is_none()
    );
    app.stop_mcp();
}

#[test]
fn desktop_mixer_mcp_catalog_access_ends_with_project_even_when_server_stays_open() {
    let fixture = tempfile::tempdir().unwrap();
    let ctx = Context::default();
    let document = ProjectDocument::new();
    let mut app = http_tests::start(&ctx, fixture.path(), "scripting,settings", document);
    let grant = |app: &crate::Desktop| {
        app.mcp
            .server
            .as_ref()
            .unwrap()
            .script_live_publication(&app.workspace.as_ref().unwrap().session)
    };
    let fonts = |app: &mut crate::Desktop| {
        app.mcp
            .server
            .as_mut()
            .unwrap()
            .set_system_fonts(Some(vec!["Shared family".into()].into()))
            .unwrap();
    };
    app.sync_mcp_grants().unwrap();
    fonts(&mut app);
    assert!(grant(&app).is_none());
    toggle(
        &mut app,
        &ctx,
        "Let approved local scripts read shared catalogs for this project",
    );
    app.sync_mcp_grants().unwrap();
    fonts(&mut app);
    let old = grant(&app).unwrap();
    let previous = app.workspace.take().unwrap();
    app.sync_mcp_grants().unwrap();
    assert!(!old.is_current());
    app.workspace = Some(previous);
    app.sync_mcp_grants().unwrap();
    fonts(&mut app);
    assert!(grant(&app).is_none());
    toggle(
        &mut app,
        &ctx,
        "Let approved local scripts read shared catalogs for this project",
    );
    app.sync_mcp_grants().unwrap();
    fonts(&mut app);
    let old = grant(&app).unwrap();
    app.workspace = Some(crate::Workspace::new(ProjectDocument::new(), &ctx, false));
    app.sync_mcp_grants().unwrap();
    fonts(&mut app);
    assert!(grant(&app).is_none());
    assert!(!old.is_current());
    app.stop_mcp();
}

fn assert_tools(app: &mut crate::Desktop, meters: bool, inputs: bool) {
    let address = app.mcp.server.as_ref().unwrap().local_addr();
    let reply = http_tests::request(address, "tools/list", json!({}));
    let tools = reply["result"]["tools"].as_array().unwrap();
    for (name, offered) in [
        ("get_master_meter", meters),
        ("get_track_meter", meters),
        ("list_audio_inputs", inputs),
        ("get_track_input", inputs),
    ] {
        assert_eq!(
            tools.iter().any(|tool| tool["name"] == name),
            offered,
            "{name}"
        );
        if !offered {
            http_tests::assert_disabled(&http_tests::request(
                address,
                "tools/call",
                json!({"name":name,"arguments":{}}),
            ));
        }
    }
}

#[test]
fn desktop_mixer_mcp_shares_only_the_approved_input_and_revokes_it() {
    let fixture = tempfile::tempdir().unwrap();
    let ctx = Context::default();
    let document = ProjectDocument::new();
    let mut manifest = document.manifest().clone();
    manifest["tracks"] = json!([{"type":0,"name":"Audio","inputFirst":1,"inputWidth":1}]);
    let document = document.with_manifest(manifest).unwrap();
    let mut app = http_tests::start(&ctx, fixture.path(), "mixer,settings", document.clone());
    let track = app.workspace.as_ref().unwrap().session.track_id(0).unwrap();
    let load = |app: &mut crate::Desktop, name, args| {
        http_tests::result(&http_tests::call(app, &ctx, name, args, |_| {}))
    };
    let devices = [("private-native-id-A", 2), ("private-native-id-B", 4)];
    app.recording
        .set_test_audio_inputs(Some(devices[0].0), &devices);
    app.mcp.host.diagnostics = true;
    app.sync_mcp_grants().unwrap();
    assert_tools(&mut app, false, false);

    toggle(&mut app, &ctx, "Share selected audio input channels");
    app.sync_mcp_grants().unwrap();
    assert_tools(&mut app, false, true);
    assert_eq!(
        load(&mut app, "list_audio_inputs", json!({})),
        json!([{"index":1,"name":""},{"index":2,"name":""}])
    );
    assert_eq!(
        load(&mut app, "get_track_input", json!({"trackId":track})),
        json!({"first":1,"width":1,"available":true})
    );

    app.recording
        .set_test_audio_inputs(Some(devices[0].0), &[(devices[0].0, 1)]);
    assert_eq!(
        load(&mut app, "list_audio_inputs", json!({})),
        json!([{"index":1,"name":""}])
    );

    app.recording
        .set_test_audio_inputs(Some(devices[1].0), &devices);
    app.sync_mcp_grants().unwrap();
    assert_tools(&mut app, false, false);
    app.recording
        .set_test_audio_inputs(Some(devices[0].0), &devices);
    app.sync_mcp_grants().unwrap();
    assert_tools(&mut app, false, false);

    toggle(&mut app, &ctx, "Share selected audio input channels");
    app.sync_mcp_grants().unwrap();
    assert_tools(&mut app, false, true);
    app.recording.set_test_audio_inputs(Some(devices[0].0), &[]);
    app.sync_mcp_grants().unwrap();
    assert_tools(&mut app, false, false);
    app.recording
        .set_test_audio_inputs(Some(devices[0].0), &devices);
    app.sync_mcp_grants().unwrap();
    assert_tools(&mut app, false, false);

    toggle(&mut app, &ctx, "Share selected audio input channels");
    app.sync_mcp_grants().unwrap();
    assert_tools(&mut app, false, true);
    toggle(&mut app, &ctx, "Share selected audio input channels");
    app.sync_mcp_grants().unwrap();
    assert_tools(&mut app, false, false);

    toggle(&mut app, &ctx, "Share selected audio input channels");
    app.sync_mcp_grants().unwrap();
    assert_tools(&mut app, false, true);
    app.workspace = Some(crate::Workspace::new(document, &ctx, false));
    app.sync_mcp_grants().unwrap();
    assert_tools(&mut app, false, false);

    toggle(&mut app, &ctx, "Share selected audio input channels");
    app.sync_mcp_grants().unwrap();
    assert_tools(&mut app, false, true);
    app.stop_mcp();
    app.start_mcp(&ctx);
    assert_tools(&mut app, false, false);

    app.stop_mcp();
    app.mcp.toolsets = "settings".into();
    app.start_mcp(&ctx);
    app.mcp.host.mixer.input = Some(devices[0].0.into());
    app.sync_mcp_grants().unwrap();
    assert_tools(&mut app, false, false);
}

#[cfg(any(
    target_os = "macos",
    target_os = "linux",
    all(windows, target_pointer_width = "64")
))]
#[test]
fn desktop_mixer_mcp_publishes_current_engine_levels_with_the_mixer_hidden() {
    use ndms_session::{Command, TrackKind};
    use std::{
        thread,
        time::{Duration, Instant},
    };

    let fixture = tempfile::tempdir().unwrap();
    let root = fixture.path().join("meter.nota");
    std::fs::create_dir(&root).unwrap();
    ndms_media::Audio {
        sample_rate: 48_000,
        frames: vec![[0.25, -0.5]; 240_000],
    }
    .write_wav(&root.join("signal.wav"))
    .unwrap();
    let ctx = Context::default();
    let document = ProjectDocument::new();
    let mut manifest = document.manifest().clone();
    manifest["tracks"] = json!([{"type":0,"name":"Signal","volume":1.0,"audioClips":[
        {"startBeat":0,"sample":"signal.wav"}
    ]}]);
    std::fs::write(root.join("project.json"), manifest.to_string()).unwrap();
    let document = ProjectDocument::open(&root).unwrap();
    let mut app = http_tests::start(&ctx, fixture.path(), "mixer,settings", document);
    let workspace = app.workspace.as_ref().unwrap();
    let track = workspace.session.track_id(0).unwrap();
    app.playback
        .prepare_test_output(&ctx, &workspace.session, Some(0.0))
        .unwrap();
    app.playback.show_mixer_meters(true);
    let wait = |app: &mut crate::Desktop| {
        app.sync_mcp_grants().unwrap();
        let deadline = Instant::now() + Duration::from_secs(5);
        loop {
            let workspace = app.workspace.as_mut().unwrap();
            let end = workspace.end_beat();
            app.playback.tick(
                &ctx,
                &mut workspace.session,
                &workspace.song.tempo,
                end,
                Default::default(),
                |_| {},
            );
            if app
                .playback
                .mixer_meters(&workspace.session)
                .1
                .is_some_and(|level| level.peak[0] > 0.1)
            {
                break;
            }
            assert!(
                Instant::now() < deadline,
                "no levels from the synthetic engine (playing={}, preparing={}, error={:?})",
                app.playback.playing,
                app.playback.preparing,
                app.playback.error
            );
            thread::sleep(Duration::from_millis(5));
        }
        app.sync_mcp_grants().unwrap();
    };
    wait(&mut app);
    assert_tools(&mut app, false, false);

    app.playback.show_mixer_meters(false);
    toggle(&mut app, &ctx, "Share live track and master levels");
    app.sync_mcp_grants().unwrap();
    // Shared levels read as silence until the engine has some (MixerTools.cs:37-51).
    assert_tools(&mut app, true, false);
    wait(&mut app);
    assert_tools(&mut app, true, false);
    assert!(!http_tests::publishes(&mut app, "get_engine_info"));
    app.mcp.host.diagnostics = true;
    assert!(http_tests::publishes(&mut app, "get_engine_info"));
    assert_tools(&mut app, true, false);
    let read = |app: &mut crate::Desktop, tool, args| {
        http_tests::result(&http_tests::call(app, &ctx, tool, args, |_| {}))
    };
    for reading in [
        read(&mut app, "get_master_meter", json!({})),
        read(&mut app, "get_track_meter", json!({"trackId":track})),
    ] {
        for field in ["peakL", "peakR", "rmsL", "rmsR"] {
            assert!(
                reading[field].as_f64().is_some_and(|level| level > 0.0),
                "{reading}"
            );
        }
        assert!(reading["peakR"].as_f64() > reading["peakL"].as_f64());
        assert_eq!(reading.as_object().map(serde_json::Map::len), Some(4));
    }

    toggle(&mut app, &ctx, "Share live track and master levels");
    app.sync_mcp_grants().unwrap();
    assert_tools(&mut app, false, false);
    toggle(&mut app, &ctx, "Share live track and master levels");
    wait(&mut app);
    assert_tools(&mut app, true, false);
    let session = &mut app.workspace.as_mut().unwrap().session;
    session
        .apply(
            session.stamp(),
            &[Command::CreateTrack {
                kind: TrackKind::Audio,
                name: "Revised".into(),
            }],
        )
        .unwrap();
    app.sync_mcp_grants().unwrap();
    assert_tools(&mut app, true, false);

    app.playback.replace_project();
    app.sync_mcp_grants().unwrap();
    assert_tools(&mut app, true, false);
}

#[test]
fn f2248_monitor_control_requires_separate_local_and_mcp_grants_and_follows_undo() {
    use crate::{Action, record::RecordingAction};
    use http_tests::{assert_disabled, call, publishes, result};
    use std::time::{Duration, Instant};

    let fixture = tempfile::tempdir().unwrap();
    let ctx = Context::default();
    let document = ProjectDocument::new()
        .with_manifest(json!({
            "formatVersion":39, "tracks":[
                {"type":0, "inputFirst":1, "inputWidth":1},
                {"type":0, "inputFirst":2, "inputWidth":2},
                {"type":0, "recordInput":-1},
                {"type":0, "inputFirst":4, "inputWidth":1}
            ]
        }))
        .unwrap();
    let mut app = http_tests::start(&ctx, fixture.path(), "core,mixer", document.clone());
    let mut writer = app.recording.use_synthetic_audio("local", 3);
    app.settings
        .current
        .audio_input_setups
        .entry("local".into())
        .or_default()
        .disabled
        .insert(2);
    let session = &app.workspace.as_ref().unwrap().session;
    let ids: Vec<_> = (0..4).map(|i| session.track_id(i).unwrap()).collect();
    app.playback.connect_recording_test_clock(session);
    let inputs = "Share selected audio input channels";
    let control = "Allow MCP to switch input monitoring on shared channels";
    let set = "set_track_monitor";
    let enable = json!({"trackId":ids[0], "on":true});
    let read = |app: &mut crate::Desktop| {
        result(&call(
            app,
            &ctx,
            "get_track_monitor",
            json!({"trackId":ids[0]}),
            |_| {},
        ))
    };
    let local = |app: &mut crate::Desktop, enabled| {
        app.dispatch(
            Action::Recording(RecordingAction::SetMonitoring(enabled)),
            &ctx,
        );
        app.recording_tick(&ctx);
    };
    assert!(!publishes(&mut app, set));
    toggle(&mut app, &ctx, inputs);
    assert!(!publishes(&mut app, set));
    assert_disabled(&call(&mut app, &ctx, set, enable.clone(), |_| {}));
    local(&mut app, true);
    assert!(!publishes(&mut app, set));
    toggle(&mut app, &ctx, control);
    assert!(publishes(&mut app, set));
    assert_eq!(read(&mut app), false);
    let before = app.workspace.as_ref().unwrap().session.stamp();
    for track in &ids[1..] {
        let denied = call(
            &mut app,
            &ctx,
            set,
            json!({"trackId":track,"on":true}),
            |_| {},
        );
        assert_eq!(denied["result"]["isError"], true, "{denied}");
    }
    assert_eq!(app.workspace.as_ref().unwrap().session.stamp(), before);
    assert!(result(&call(&mut app, &ctx, set, enable.clone(), |_| {})).is_null());
    assert_eq!(read(&mut app), true);

    let deadline = Instant::now() + Duration::from_secs(3);
    let signal = [0.25, -0.5, 0.125].repeat(512);
    let mut position = 0;
    loop {
        app.recording_tick(&ctx);
        let workspace = app.workspace.as_mut().unwrap();
        let end = workspace.end_beat();
        app.playback.tick(
            &ctx,
            &mut workspace.session,
            &workspace.song.tempo,
            end,
            Default::default(),
            |_| {},
        );
        writer.push(position, ndms_io::midi_host_time(), &signal);
        position += 512;
        let peak = app
            .playback
            .recording_preview_control()
            .unwrap()
            .snapshot()
            .peak;
        if peak[0] > 0.0 && peak[0] == peak[1] {
            break;
        }
        assert!(
            Instant::now() < deadline,
            "no mono input after MCP edit, {peak:?}, {:?}",
            app.playback.error
        );
        std::thread::sleep(Duration::from_millis(6));
    }
    // Monitoring is not an undo step (EngineRecordingInputs.cpp:231).
    for name in ["undo", "redo"] {
        assert_eq!(
            result(&call(&mut app, &ctx, name, json!({}), |_| {})),
            false
        );
        app.recording_tick(&ctx);
        assert_eq!(read(&mut app), true);
    }
    assert!(
        result(&call(
            &mut app,
            &ctx,
            set,
            json!({"trackId":ids[0],"on":false}),
            |_| {}
        ))
        .is_null()
    );
    app.recording_tick(&ctx);
    assert_eq!(read(&mut app), false);

    // A new local approval must not inherit an older remote one, even between two server polls.
    local(&mut app, false);
    local(&mut app, true);
    assert!(!publishes(&mut app, set));
    toggle(&mut app, &ctx, control);
    assert!(publishes(&mut app, set));
    toggle(&mut app, &ctx, inputs);
    assert_disabled(&call(&mut app, &ctx, set, enable, |_| {}));
    toggle(&mut app, &ctx, inputs);
    assert!(!publishes(&mut app, set));
    toggle(&mut app, &ctx, control);
    assert!(publishes(&mut app, set));
    app.workspace = Some(crate::Workspace::new(document, &ctx, false));
    assert!(!publishes(&mut app, set));
    app.stop_mcp();
}
