// SPDX-License-Identifier: AGPL-3.0-only

use std::fs;
use std::path::Path;

use eframe::egui::{
    self, Context,
    accesskit::{Action as AccessAction, ActionRequest, NodeId},
};
use ndms_media::Audio;
use ndms_project::ProjectDocument;
use ndms_session::{DeviceKind, TrackId};
use serde_json::{Value, json};

use super::appearance::http_tests::{call, result, start};
use crate::Desktop;

const RATE: u32 = 48_000;
/// The first track plays from frame 0 and the second from beat 0.125.
const FIRST: usize = 1024;
const SECOND: usize = 3000 + 1024;
const LENGTH: usize = 6000;

fn project(root: &Path, tracks: Value) -> ProjectDocument {
    let bundle = root.join("Input.nota");
    fs::create_dir_all(bundle.join("samples")).unwrap();
    Audio {
        sample_rate: RATE,
        frames: vec![[0.05; 2]; 2048],
    }
    .write_wav(&bundle.join("samples/level.wav"))
    .unwrap();
    let manifest = json!({"formatVersion":39,"transport":{"bpm":120},"tracks":tracks});
    fs::write(bundle.join("project.json"), manifest.to_string()).unwrap();
    ProjectDocument::open(&bundle).unwrap()
}

fn clip(beat: f64) -> Value {
    json!([{"sample":"samples/level.wav","startBeat":beat}])
}

fn render(app: &Desktop, block: usize) -> Vec<[f32; 2]> {
    let session = &app.workspace.as_ref().unwrap().session;
    let mut renderer = app
        .playback
        .hosted_plan(session)
        .unwrap()
        .prepare_offline(session.document(), RATE, &Default::default())
        .unwrap();
    let mut frames = vec![[f32::NAN; 2]; LENGTH];
    for block in frames.chunks_mut(block) {
        renderer.process(block).unwrap();
    }
    frames
}

/// Labels on the device cards of one track. `press` clicks a card control by label.
fn cards(app: &mut Desktop, ctx: &Context, track: TrackId, press: Option<&str>) -> Vec<String> {
    let frame = |app: &mut Desktop, click: Option<NodeId>| {
        let session = &app.workspace.as_ref().unwrap().session;
        let events = click.map(|target| {
            egui::Event::AccessKitActionRequest(ActionRequest {
                action: AccessAction::Click,
                target,
                data: None,
            })
        });
        app.device_editor
            .sync_hosted_loading(ctx, Some(session), &mut app.playback);
        app.device_editor.refresh(session, Some(track));
        ctx.run(
            egui::RawInput {
                screen_rect: Some(egui::Rect::from_min_size(
                    egui::Pos2::ZERO,
                    egui::vec2(1200., 900.),
                )),
                events: events.into_iter().collect(),
                ..Default::default()
            },
            |ctx| {
                egui::CentralPanel::default().show(ctx, |ui| {
                    app.device_editor
                        .show(ui, session, Some(track), &mut Vec::new());
                });
            },
        )
        .platform_output
        .accesskit_update
        .unwrap()
        .nodes
    };
    frame(app, None);
    let nodes = frame(app, None);
    if let Some(label) = press {
        let target = nodes
            .iter()
            .find(|(_, node)| node.label() == Some(label))
            .unwrap_or_else(|| panic!("Missing {label}"))
            .0;
        frame(app, Some(target));
        let mut actions = Vec::new();
        app.poll_plugin_editor(ctx, &mut actions);
        app.dispatch_frame_actions(ctx, actions);
    }
    nodes
        .into_iter()
        .filter_map(|(_, node)| node.label().map(str::to_owned))
        .collect()
}

fn track(app: &Desktop, index: usize) -> TrackId {
    app.workspace
        .as_ref()
        .unwrap()
        .session
        .track_id(index)
        .unwrap()
}

#[test]
fn moved_devices_play_on_their_new_track_after_undo_and_a_saved_reopen() {
    let fixture = tempfile::tempdir().unwrap();
    let notes = json!([{"startBeat":0.05,"lengthBeats":0.2,"notes":[
        {"pitch":60,"start":0,"length":0.1,"velocity":0.8}]}]);
    let document = project(
        fixture.path(),
        json!([
            {"audioClips":clip(0.),"devices":[{"builtinKind":4,"params":[-6,0,100,0,120,0,0]}],
             "automation":[{"target":2,"deviceIndex":0,"paramIndex":0,"points":[{"beat":0,"value":0.4}]}]},
            {"audioClips":clip(0.125),"devices":[{"builtinKind":4}],"modulators":[
                {"id":10,"kind":0,"waveform":3,"tempoSync":false,"rateHz":0.1}],
             "cvLinks":[{"source":10,"targetTrack":0,"device":0,"param":7}]},
            {"type":1,"instrument":{"kind":0},"midiClips":notes},
            {"type":1,"instrument":{"kind":-2},"midiClips":notes}
        ]),
    );
    let ctx = Context::default();
    ctx.enable_accesskit();
    let mut app = start(&ctx, fixture.path(), "core,devices,arrangement", document);
    let tool = |app: &mut Desktop, name, args| result(&call(app, &ctx, name, args, |_| {}));
    let ids: Vec<_> = (0..4).map(|index| track(&app, index)).collect();
    let before = render(&app, 128);

    // An instrument takes its sound to the other track and removes the one it left.
    let moved = tool(
        &mut app,
        "move_device_to_track",
        json!({"trackId":ids[2],"targetTrackId":ids[3],"chain":"instrument","index":0}),
    );
    assert_eq!(moved["sourceTrackRemoved"], true);
    assert_eq!(render(&app, 128), before);
    let gone = ids[3];
    tool(&mut app, "remove_track", json!({"trackId":gone}));
    let source = render(&app, 128);
    let dry = source[SECOND][0];
    let wet = source[FIRST][0];
    assert!((dry - 0.0353553).abs() < 1e-6 && wet < -0.001);
    assert!((wet + dry).abs() > 0.001);

    // The effect takes its automation along and leaves the link, which inverted it, behind.
    assert_eq!(
        tool(
            &mut app,
            "move_device_to_track",
            json!({"trackId":ids[0],"targetTrackId":ids[1],"chain":"audio","index":0,"atIndex":0}),
        ),
        json!({"index":0,"sidechainCleared":false,"linksDropped":true,"sourceTrackRemoved":false})
    );
    let moved = render(&app, 128);
    assert_eq!((moved[FIRST][0], moved[SECOND][0]), (dry, -wet));
    let count = |labels: &[String]| labels.iter().filter(|label| *label == "Utility").count();
    assert_eq!(count(&cards(&mut app, &ctx, ids[0], None)), 0);
    assert!(count(&cards(&mut app, &ctx, ids[1], None)) >= 2);
    assert_eq!(tool(&mut app, "undo", json!({})), true);
    assert_eq!(render(&app, 128), source);
    assert_eq!(tool(&mut app, "redo", json!({})), true);
    assert_eq!(render(&app, 128), moved);

    // A copy to Master keeps the saved -6 dB and has no automation.
    tool(
        &mut app,
        "move_device_to_track",
        json!({"trackId":ids[1],"targetTrackId":0,"chain":"audio","index":0,"copy":true}),
    );
    let copied = render(&app, 128);
    for frame in [FIRST, SECOND] {
        let gain = copied[frame][0] / moved[frame][0];
        assert!((gain - 0.5011872).abs() < 1e-4, "{gain}");
    }
    let path = fixture.path().join("Moved.nota");
    let session = &app.workspace.as_ref().unwrap().session;
    let manifest = session.document().manifest().clone();
    ndms_storage::save_as(session.document(), &path).unwrap();
    app.replace(ProjectDocument::open(&path).unwrap(), &ctx);
    let session = &app.workspace.as_ref().unwrap().session;
    let reopened = session.document().manifest();
    for field in ["devices", "automation", "modulators", "cvLinks"] {
        for track in 0..2 {
            assert_eq!(
                reopened["tracks"][track][field],
                manifest["tracks"][track][field]
            );
        }
    }
    assert_eq!(reopened["master"]["devices"], manifest["master"]["devices"]);
    assert_eq!(render(&app, 257), copied);
    app.stop_mcp();
}

#[test]
fn a_moved_custom_device_needs_new_approval() {
    use crate::custom_devices::{Action, Device, Notice};

    const SOURCE: &str = "export default device({process(l, r) { return [l * 0.5, r * 0.5]; }});";
    let fixture = tempfile::tempdir().unwrap();
    let bundle = fixture.path().join("Input.nota");
    let program = ndms_custom::compiler::compile(SOURCE).unwrap();
    let digest = ndms_custom::inspect_bytes(&program)
        .unwrap()
        .source_fingerprint;
    let fingerprint = ndms_custom::ProgramDigest::from_bytes(digest).to_string();
    let file = format!("custom/{fingerprint}.js");
    let state = ndms_custom::SavedState::from_parts(digest, vec![], None).unwrap();
    for folder in ["custom", "plugin-states"] {
        fs::create_dir_all(bundle.join(folder)).unwrap();
    }
    fs::write(bundle.join(&file), SOURCE).unwrap();
    fs::write(bundle.join("plugin-states/half.bin"), state.to_bytes()).unwrap();
    let document = project(
        fixture.path(),
        json!([
            {"audioClips":clip(0.),"devices":[{"builtinKind":28,"state":"plugin-states/half.bin"}]},
            {"audioClips":clip(0.125)}
        ]),
    );
    let mut manifest = document.manifest().clone();
    manifest["scripting"] = json!({"devices":[{"fingerprint":fingerprint,"file":file}]});
    let document = document.with_manifest(manifest).unwrap();

    let ctx = Context::default();
    let mut app = start(&ctx, fixture.path(), "core,devices", document);
    let approve = |app: &mut Desktop, track| {
        let session = &app.workspace.as_ref().unwrap().session;
        let stamp = session.stamp();
        let device = Device {
            track,
            id: session.device_id(track, DeviceKind::Audio, 0).unwrap(),
            stage: DeviceKind::Audio,
        };
        let device = device.into();
        let notice = app
            .playback
            .apply_custom_action(session, Action::Inspect { stamp, device });
        let Ok(Some(Notice::Inspected { review, .. })) = notice else {
            panic!("expected a review")
        };
        app.playback
            .apply_custom_action(session, Action::Approve { stamp, review })
            .unwrap();
    };
    let levels = |app: &Desktop| {
        let frames = render(app, 128);
        (frames[FIRST][0], frames[SECOND][0])
    };
    let (first, second) = (track(&app, 0), track(&app, 1));
    let (_, dry) = levels(&app);
    assert_eq!(levels(&app), (dry, dry));
    approve(&mut app, first);
    assert_eq!(levels(&app), (dry * 0.5, dry));
    let args = json!({"trackId":first,"targetTrackId":second,"chain":"audio","index":0});
    result(&call(&mut app, &ctx, "move_device_to_track", args, |_| {}));
    assert_eq!(levels(&app), (dry, dry));
    approve(&mut app, second);
    assert_eq!(levels(&app), (dry, dry * 0.5));
    result(&call(&mut app, &ctx, "undo", json!({}), |_| {}));
    assert_eq!(levels(&app), (dry, dry));
    app.stop_mcp();
}

#[cfg(target_os = "linux")]
mod plugin {
    use std::path::PathBuf;
    use std::time::{Duration, Instant};

    use ndms_mcp::PluginPermissions;
    use ndms_plugins::{BinaryFormat, PluginHost, PluginId, StagedBinary};
    use ndms_session::{Command, RackHostedAddress, read_hosted_plugin_state};

    use super::*;
    use crate::devices_editor::RackHostedRequest;

    const GAIN: PluginId = PluginId::Vst3(*b"NDMSTESTGAINV3T1");
    const ALLOW: &str = "Allow and enable this plug-in";

    fn fixture_path() -> PathBuf {
        PathBuf::from(std::env::var_os("NDMS_TEST_VST3_FIXTURE").expect("self-built gain fixture"))
    }

    fn quarter_gain() -> Vec<u8> {
        let binary = StagedBinary::stage(BinaryFormat::Vst3, &fixture_path())
            .unwrap()
            .approve();
        let worker = crate::playback::installed_worker("ndms-plugin-host").unwrap();
        let wait = Duration::from_secs(5);
        let mut host = PluginHost::open_binary(&worker, GAIN, &binary, RATE, wait).unwrap();
        host.set_parameter(0, 0.25).unwrap();
        let state = host.save_state().unwrap().as_bytes().to_vec();
        host.close().unwrap();
        state
    }

    fn approve_binary(app: &mut Desktop, ctx: &Context) {
        let path = fixture_path();
        app.poll_plugin_editor(ctx, &mut vec![]);
        let session = &app.workspace.as_ref().unwrap().session;
        let generation = session.stamp().generation;
        let editor = &mut app.device_editor;
        editor.select_discovered_plugin(session, BinaryFormat::Vst3, path.clone());
        let (request, _) = editor.take_binary_selection_request().unwrap();
        let candidate = StagedBinary::stage(BinaryFormat::Vst3, &path).unwrap();
        editor.set_binary_candidate(request, Ok(candidate), Some(session));
        let mut frame = |click: Option<NodeId>| {
            let events = click.map(|target| {
                egui::Event::AccessKitActionRequest(ActionRequest {
                    action: AccessAction::Click,
                    target,
                    data: None,
                })
            });
            let input = egui::RawInput {
                events: events.into_iter().collect(),
                ..Default::default()
            };
            ctx.run(input, |ctx| {
                egui::CentralPanel::default().show(ctx, |ui| {
                    editor.review_discovered_plugins(
                        ui,
                        session,
                        Default::default(),
                        Default::default,
                        None,
                    );
                });
            })
        };
        frame(None);
        let nodes = frame(None).platform_output.accesskit_update.unwrap().nodes;
        let target = nodes
            .iter()
            .find(|(_, node)| node.label() == Some("Approve and scan"))
            .expect("binary review")
            .0;
        frame(Some(target));
        let deadline = Instant::now() + Duration::from_secs(10);
        while app.device_editor.mcp_plugin_catalog(generation).is_empty() {
            assert!(Instant::now() < deadline, "fixture scanner did not finish");
            app.poll_plugin_editor(ctx, &mut vec![]);
            std::thread::sleep(Duration::from_millis(5));
        }
    }

    fn active(app: &Desktop) -> bool {
        let session = &app.workspace.as_ref().unwrap().session;
        app.playback.hosted_plan(session).unwrap().is_active()
    }

    fn levels(app: &Desktop) -> (f32, f32) {
        let frames = render(app, 128);
        let dry = 0.05 * std::f32::consts::FRAC_1_SQRT_2;
        let gain = |frame: usize| (frames[frame][0] / dry * 1000.).round() / 1000.;
        (gain(FIRST), gain(SECOND))
    }

    fn setup(ctx: &Context, root: &Path, device: Value, state: &[u8]) -> Desktop {
        let document = project(
            root,
            json!([{"audioClips":clip(0.)},{"audioClips":clip(0.125)}]),
        );
        let (document, reference) = document.with_plugin_state(state).unwrap();
        let mut manifest = document.manifest().clone();
        let mut row = device;
        row["state"] = json!(reference);
        manifest["tracks"][0]["devices"] = json!([row]);
        let mut app = start(
            ctx,
            root,
            "core,devices,plugins",
            document.with_manifest(manifest).unwrap(),
        );
        app.share_script_plugin_fixture(PluginPermissions {
            edit_project: true,
            ..Default::default()
        });
        app
    }

    fn transfer(app: &mut Desktop, ctx: &Context, from: TrackId, to: TrackId, copy: bool) -> Value {
        let args = json!({"trackId":from,"targetTrackId":to,"chain":"audio","index":0,"copy":copy});
        call(app, ctx, "move_device_to_track", args, |_| {})
    }

    #[test]
    #[ignore = "requires NDMS_TEST_VST3_FIXTURE, the self-built gain, and sibling plug-in workers"]
    fn a_moved_plugin_stays_dry_until_it_is_approved_on_the_new_track() {
        let fixture = tempfile::tempdir().unwrap();
        let ctx = Context::default();
        ctx.enable_accesskit();
        let row = json!({"builtinKind":-1,"pluginId":GAIN,"bypassed":true});
        let saved = quarter_gain();
        let mut app = setup(&ctx, fixture.path(), row, &saved);
        let (first, second) = (track(&app, 0), track(&app, 1));
        let device = |app: &Desktop, track| {
            let session = &app.workspace.as_ref().unwrap().session;
            session.device_id(track, DeviceKind::Audio, 0)
        };
        let select = |app: &mut Desktop, track| {
            let stamp = app.workspace.as_ref().unwrap().session.stamp();
            let device = device(app, track).unwrap();
            app.device_editor
                .select_palette_device(stamp, track, device);
        };
        let stamp = |app: &Desktop| app.workspace.as_ref().unwrap().session.stamp();

        // Without a reviewed binary the client cannot place it.
        let unchanged = stamp(&app);
        let reply = transfer(&mut app, &ctx, first, second, false);
        assert_eq!(reply["result"]["isError"], true, "{reply}");
        assert_eq!(stamp(&app), unchanged);

        approve_binary(&mut app, &ctx);
        select(&mut app, first);
        cards(&mut app, &ctx, first, Some(ALLOW));
        assert_eq!((active(&app), levels(&app)), (true, (0.25, 1.)));
        let approved = device(&app, first);

        result(&transfer(&mut app, &ctx, first, second, false));
        assert_eq!((active(&app), levels(&app)), (false, (1., 1.)));
        assert_ne!(device(&app, second), approved);
        select(&mut app, second);
        cards(&mut app, &ctx, second, Some(ALLOW));
        assert_eq!((active(&app), levels(&app)), (true, (1., 0.25)));

        // Neither earlier approval applies when the same plug-in returns.
        result(&transfer(&mut app, &ctx, second, first, false));
        assert_eq!((active(&app), levels(&app)), (false, (1., 1.)));
        select(&mut app, first);
        assert!(cards(&mut app, &ctx, first, None).contains(&ALLOW.to_owned()));
        // Undo returns the enabled device without its approval, so it cannot render.
        result(&call(&mut app, &ctx, "undo", json!({}), |_| {}));
        assert!(!active(&app));
        let session = &app.workspace.as_ref().unwrap().session;
        assert!(
            app.playback
                .hosted_plan(session)
                .unwrap()
                .prepare_offline(session.document(), RATE, &Default::default())
                .is_err()
        );
        select(&mut app, second);
        cards(
            &mut app,
            &ctx,
            second,
            Some("Allow this plug-in to process audio"),
        );
        assert_eq!((active(&app), levels(&app)), (true, (1., 0.25)));

        // The copy waits for approval while the original keeps playing.
        result(&transfer(&mut app, &ctx, second, first, true));
        assert_eq!((active(&app), levels(&app)), (true, (1., 0.25)));

        // Master keeps its own approval, separate from the track it was copied from.
        result(&transfer(&mut app, &ctx, second, TrackId::MASTER, true));
        assert_eq!(levels(&app), (1., 0.25));
        let approval = crate::Action::MasterHostedApproval {
            stamp: stamp(&app),
            slot: 0,
            plugin: GAIN,
            enabled: true,
        };
        app.dispatch(approval, &ctx);
        assert_eq!(levels(&app), (1., 0.25));
        let session = &mut app.workspace.as_mut().unwrap().session;
        let enable = Command::SetDeviceBypass {
            device: session.master_audio_device_id(0).unwrap(),
            bypassed: false,
        };
        session.apply(session.stamp(), &[enable]).unwrap();
        app.revision_changed(&ctx);
        assert_eq!(levels(&app), (0.25, 0.063));

        let path = fixture.path().join("Moved.nota");
        let session = &app.workspace.as_ref().unwrap().session;
        ndms_storage::save_as(session.document(), &path).unwrap();
        app.replace(ProjectDocument::open(&path).unwrap(), &ctx);
        assert!(!active(&app));
        let session = &app.workspace.as_ref().unwrap().session;
        let manifest = session.document().manifest();
        let tracks = manifest["tracks"].as_array().unwrap();
        for bus in tracks.iter().chain([&manifest["master"]]) {
            let reference = bus["devices"][0]["state"].as_str().unwrap();
            let state = read_hosted_plugin_state(session.document(), GAIN, reference).unwrap();
            assert_eq!(state.as_bytes(), saved);
        }
        // Reopening stops the server and forgets the reviewed binary.
        assert!(app.mcp.server.is_none());
        app.start_mcp(&ctx);
        let unchanged = stamp(&app);
        let (first, second) = (track(&app, 0), track(&app, 1));
        let reply = transfer(&mut app, &ctx, first, second, false);
        assert_eq!(reply["result"]["isError"], true, "{reply}");
        assert_eq!(stamp(&app), unchanged);
        app.stop_mcp();
    }

    #[test]
    #[ignore = "requires NDMS_TEST_VST3_FIXTURE, the self-built gain, and sibling plug-in workers"]
    fn a_moved_rack_needs_new_approval_for_its_plugin() {
        use ndms_racks::{Chain, Child, Payload, RackKind, RackState};
        let mut rack = RackState::empty(RackKind::Audio);
        rack.chains.push(Chain {
            effects: vec![Child {
                plugin_id: GAIN.to_string(),
                payload: Payload::Bytes(quarter_gain()),
                ..Default::default()
            }],
            ..Default::default()
        });
        let fixture = tempfile::tempdir().unwrap();
        let ctx = Context::default();
        ctx.enable_accesskit();
        let mut app = setup(
            &ctx,
            fixture.path(),
            json!({"builtinKind":5}),
            &rack.encode().unwrap(),
        );
        approve_binary(&mut app, &ctx);
        let (first, second) = (track(&app, 0), track(&app, 1));
        let approve = |app: &mut Desktop, track| {
            let session = &app.workspace.as_ref().unwrap().session;
            let request = RackHostedRequest {
                stamp: session.stamp(),
                track,
                rack: session.device_id(track, DeviceKind::Audio, 0).unwrap(),
                rack_slot: Some(0),
                address: RackHostedAddress {
                    drum: None,
                    chain: 0,
                    slot: Some(0),
                },
                plugin: GAIN,
                enabled: true,
            };
            let binary = app.device_editor.rack_plugin_approval(GAIN, false).unwrap();
            app.set_rack_hosted(&ctx, request, binary);
        };
        approve(&mut app, first);
        assert_eq!((active(&app), levels(&app)), (true, (0.25, 1.)));
        result(&transfer(&mut app, &ctx, first, second, false));
        assert_eq!((active(&app), levels(&app)), (false, (1., 1.)));
        approve(&mut app, second);
        assert_eq!((active(&app), levels(&app)), (true, (1., 0.25)));
        result(&transfer(&mut app, &ctx, second, first, false));
        assert_eq!((active(&app), levels(&app)), (false, (1., 1.)));
        result(&call(&mut app, &ctx, "undo", json!({}), |_| {}));
        assert_eq!((active(&app), levels(&app)), (false, (1., 1.)));
        approve(&mut app, second);
        assert_eq!((active(&app), levels(&app)), (true, (1., 0.25)));
        // Master accepts the rack, but its plug-in has no approval there.
        result(&transfer(&mut app, &ctx, second, TrackId::MASTER, true));
        assert_eq!((active(&app), levels(&app)), (true, (1., 0.25)));
        app.stop_mcp();
    }
}
