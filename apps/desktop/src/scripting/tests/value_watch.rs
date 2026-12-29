// SPDX-License-Identifier: AGPL-3.0-only

use super::*;
use ndms_session::{DeviceKind, RackEdit, TrackId};

const TRACK: usize = 1;

fn project() -> (tempfile::TempDir, PathBuf, ProjectSession) {
    let (root, source, mut session) = fixture(b"");
    let mut manifest = session.document().manifest().clone();
    let track = json!({"type":1, "instrument":{"kind":3}, "devices":[
        {"builtinKind":4}, {"builtinKind":4}
    ]});
    manifest["tracks"] = json!([track, track]);
    session.replace(session.document().clone().with_manifest(manifest).unwrap());
    (root, source, session)
}

fn macro_edit(session: &mut ProjectSession, track: TrackId, index: usize, value: f32) {
    edit(
        session,
        Command::EditTrackRack {
            track,
            edit: RackEdit::SetMacro {
                index,
                value: Some(f64::from(value)),
                name: None,
            },
        },
    );
}

fn edit(session: &mut ProjectSession, command: Command) {
    session.apply(session.stamp(), &[command]).unwrap();
}

fn tick(panel: &mut ScriptPanel, session: &mut ProjectSession, ctx: &Context) -> Vec<String> {
    poll(panel, session, ctx, false, 0.).unwrap()
}

#[test]
#[ignore = "requires sibling ndms-script-host and its native sandbox"]
fn approved_macro_watch_uses_stable_track_and_explicit_keys() {
    let (_root, source, mut session) = project();
    let track = session.track_id(TRACK).unwrap();
    let other = session.track_id(0).unwrap();
    let id = u64::from(track);
    fs::write(
        &source,
        format!(
            r#"
            on("macro", (e)=>log(["wildcard",e.value]), {{param:7}});
            on("macro", ({{track,device,param,value}})=>log([track,device,param,value]),
                {{track:{id},param:0}});
            on("macro", ({{device,value}})=>log(["device",device,value]),
                {{track:{id},device:12,param:1}});
            "#
        ),
    )
    .unwrap();
    let (mut panel, ctx) = start(&mut session);
    assert!(tick(&mut panel, &mut session, &ctx).is_empty());

    macro_edit(&mut session, other, 0, 0.875);
    macro_edit(&mut session, track, 7, 0.875);
    macro_edit(&mut session, track, 0, 0.0000005);
    assert!(tick(&mut panel, &mut session, &ctx).is_empty());

    edit(&mut session, Command::MoveTrack { track, index: 0 });
    assert_eq!(session.track_id(0), Some(track));
    assert!(tick(&mut panel, &mut session, &ctx).is_empty());
    macro_edit(&mut session, track, 0, 0.00000125);
    let output = tick(&mut panel, &mut session, &ctx);
    let payload: Value = serde_json::from_str(&output[0]).unwrap();
    assert_eq!(output.len(), 1);
    assert_eq!(
        payload.as_array().unwrap()[..3],
        [json!(id), json!(-1), json!(0)]
    );
    assert!((payload[3].as_f64().unwrap() - 0.00000125).abs() < 1e-12);

    macro_edit(&mut session, track, 1, 0.5);
    assert_eq!(
        tick(&mut panel, &mut session, &ctx),
        [r#"["device",12,0.5]"#]
    );
    assert!(tick(&mut panel, &mut session, &ctx).is_empty());
    panel.revoke_review();
    macro_edit(&mut session, track, 0, 0.25);
    assert!(tick(&mut panel, &mut session, &ctx).is_empty());
}

#[test]
#[ignore = "requires sibling ndms-script-host and its native sandbox"]
fn watch_samples_automated_values_each_frame_and_coalesces_while_busy() {
    for (event, lane) in [
        (
            "macro",
            json!({"target":3,"deviceIndex":-1,"pluginParamId":"macro1"}),
        ),
        ("param", json!({"target":2,"deviceIndex":0,"paramIndex":0})),
    ] {
        let (_root, source, mut session) = project();
        let mut manifest = session.document().manifest().clone();
        let mut lane = lane;
        lane["points"] = json!([{"beat":0,"value":0.0},{"beat":4,"value":1.0}]);
        manifest["tracks"][TRACK]["automation"] = json!([lane]);
        session.replace(session.document().clone().with_manifest(manifest).unwrap());
        let track = u64::from(session.track_id(TRACK).unwrap());
        fs::write(
            &source,
            format!(
                r#"
            on("{event}", ({{value}})=>log(value), {{track:{track},device:0,param:0}});
        "#
            ),
        )
        .unwrap();
        let (mut panel, ctx) = start(&mut session);
        let stamp = session.stamp();
        assert!(
            poll(&mut panel, &mut session, &ctx, true, 0.)
                .unwrap()
                .is_empty()
        );
        assert_eq!(
            poll(&mut panel, &mut session, &ctx, true, 1.).unwrap(),
            ["0.25"],
            "{event}"
        );
        assert!(
            poll(&mut panel, &mut session, &ctx, true, 1.)
                .unwrap()
                .is_empty()
        );
        for beat in [2., 2.5, 3.] {
            panel.poll_with_transport(
                &mut session,
                &ctx,
                ScriptTransport {
                    playing: true,
                    position_beats: beat,
                    ..Default::default()
                },
                None,
                None,
                &mut Default::default(),
            );
            assert!(panel.pending.is_some());
        }
        assert_eq!(
            poll(&mut panel, &mut session, &ctx, true, 3.).unwrap(),
            ["0.75"]
        );
        assert_eq!(
            poll(&mut panel, &mut session, &ctx, false, 3.).unwrap(),
            ["0"]
        );
        assert_eq!(session.stamp(), stamp);
        assert!(!session.can_undo());
    }
}

#[test]
#[ignore = "requires sibling ndms-script-host and its native sandbox"]
fn approved_param_watch_tracks_audio_slots_and_drops_stale_results() {
    let (_root, source, mut session) = project();
    let track = session.track_id(TRACK).unwrap();
    let id = u64::from(track);
    let device = session.device_id(track, DeviceKind::Audio, 1).unwrap();
    let sibling = session.device_id(track, DeviceKind::Audio, 0).unwrap();
    let other = session.track_id(0).unwrap();
    let unrelated = session.device_id(other, DeviceKind::Audio, 1).unwrap();
    fs::write(
        &source,
        format!(
            r#"
            on("param", ()=>log("unexpected default device"), {{track:{id},param:2}});
            on("param", ({{track,device,param,value}})=>{{
              log([track,device,param,value]);
              nota.set_tempo({{bpm:120+value}});
            }}, {{track:{id},device:1,param:0,onStop:"keep"}});
            on("param", ()=>nota.set_tempo({{bpm:243}}),
                {{track:{id},device:1,param:0,value:9,onStop:"keep"}});
            "#
        ),
    )
    .unwrap();
    let ctx = Context::default();
    let mut unapproved = ScriptPanel::default();
    unapproved.sync_project(&session);
    unapproved
        .handle(
            Intent::Review(0),
            &mut session,
            &ctx,
            ScriptTransport::default(),
        )
        .unwrap();
    assert!(unapproved.start_event_watch(&session).is_err());
    assert!(tick(&mut unapproved, &mut session, &ctx).is_empty());

    let (mut panel, ctx) = start(&mut session);
    assert!(tick(&mut panel, &mut session, &ctx).is_empty());
    let set = |session: &mut ProjectSession, device, index, value| {
        edit(
            session,
            Command::SetDeviceParameter {
                device,
                index,
                value,
            },
        );
    };
    set(&mut session, unrelated, 0, 2.0);
    set(&mut session, sibling, 0, 3.0);
    set(&mut session, device, 1, 0.5);
    set(&mut session, device, 2, 10.0);
    assert!(tick(&mut panel, &mut session, &ctx).is_empty());

    set(&mut session, device, 0, -6.5);
    assert_eq!(
        tick(&mut panel, &mut session, &ctx),
        [json!([id, 1, 0, -6.5]).to_string()]
    );
    assert_eq!(session.document().manifest()["transport"]["bpm"], 113.5);

    set(&mut session, device, 0, 9.0);
    panel.poll_with_transport(
        &mut session,
        &ctx,
        ScriptTransport::default(),
        None,
        None,
        &mut Default::default(),
    );
    assert!(panel.pending.is_some());
    edit(&mut session, Command::RemoveDevice { device });
    assert!(tick(&mut panel, &mut session, &ctx).is_empty());
    assert_eq!(session.document().manifest()["transport"]["bpm"], 113.5);

    edit(
        &mut session,
        Command::InsertDevice {
            track,
            kind: DeviceKind::Audio,
            builtin_kind: 4,
            index: 1,
        },
    );
    let replacement = session.device_id(track, DeviceKind::Audio, 1).unwrap();
    assert!(tick(&mut panel, &mut session, &ctx).is_empty());
    set(&mut session, replacement, 0, 6.0);
    assert_eq!(
        tick(&mut panel, &mut session, &ctx),
        [json!([id, 1, 0, 6]).to_string()]
    );
    assert_eq!(session.document().manifest()["transport"]["bpm"], 126.0);
}

#[test]
#[ignore = "requires sibling ndms-script-host and its native sandbox"]
fn desktop_panel_poll_dispatches_watched_edits_and_rejects_changed_source() {
    use crate::{Action, Desktop, Workspace};

    let (_root, source, session) = project();
    let ctx = Context::default();
    let mut desktop = Desktop::empty(None, Vec::new());
    desktop.scripts_visible = true;
    desktop.workspace = Some(Workspace::new(session.document().clone(), &ctx, false));
    let session = &mut desktop.workspace.as_mut().unwrap().session;
    let track = session.track_id(TRACK).unwrap();
    let device = session.device_id(track, DeviceKind::Audio, 0).unwrap();
    fs::write(
        &source,
        format!(
            r#"
            on("param", ({{value}})=>nota.set_tempo({{bpm:120+value}}),
                {{track:{},device:0,param:0,onStop:"keep"}});
            "#,
            u64::from(track)
        ),
    )
    .unwrap();

    let (panel, ctx) = start(session);
    desktop.scripts = panel;
    let poll_until_idle = |desktop: &mut Desktop| {
        let deadline = Instant::now() + Duration::from_secs(5);
        loop {
            desktop.poll_panels(&ctx);
            if desktop.scripts.pending.is_none() {
                break;
            }
            assert!(Instant::now() < deadline);
            std::thread::sleep(Duration::from_millis(1));
        }
    };
    let set = |desktop: &mut Desktop, value| {
        desktop.dispatch(
            Action::Commands(vec![Command::SetDeviceParameter {
                device,
                index: 0,
                value,
            }]),
            &ctx,
        );
    };
    let bpm = |desktop: &Desktop| {
        desktop
            .workspace
            .as_ref()
            .unwrap()
            .session
            .document()
            .manifest()["transport"]["bpm"]
            .as_f64()
            .unwrap_or(120.0)
    };

    set(&mut desktop, 3.5);
    poll_until_idle(&mut desktop);
    assert_eq!(bpm(&desktop), 123.5);

    fs::write(&source, b"// externally replaced synthetic bytes").unwrap();
    set(&mut desktop, 12.0);
    poll_until_idle(&mut desktop);
    assert_eq!(bpm(&desktop), 123.5);
    assert!(desktop.scripts.watch.is_none());
}

#[test]
#[ignore = "requires sibling ndms-script-host and its native sandbox"]
fn rendered_cv_drives_watches_and_replacing_the_graph_discards_old_events() {
    use crate::playback::cv_monitors::CvMonitors;
    use ndms_engine::Renderer;
    use ndms_realtime::{GraphStamp, Snapshot, connect};

    for (event, param, mut track) in [
        (
            "param",
            7,
            json!({"type":0,"devices":[{"builtinKind":4}],
            "cvLinks":[{"source":3,"device":0,"param":7}]}),
        ),
        (
            "macro",
            0,
            json!({"type":1,"instrument":{"kind":3},
            "cvLinks":[{"source":3,"targetKind":1,"device":-1,"param":0}]}),
        ),
    ] {
        let (_root, source, mut session) = fixture(b"");
        track["modulators"] =
            json!([{"id":3,"kind":0,"waveform":3,"tempoSync":false,"rateHz":281.25}]);
        let mut manifest = session.document().manifest().clone();
        manifest["tracks"] = json!([track]);
        session.replace(session.document().clone().with_manifest(manifest).unwrap());
        let id = u64::from(session.track_id(0).unwrap());
        fs::write(
            &source,
            format!(
                r#"
            on("{event}", ({{value}})=>{{
                log(value);
                if (value === 0) nota.set_tempo({{bpm:222}});
            }}, {{track:{id},device:0,param:{param},onStop:"keep"}});
        "#
            ),
        )
        .unwrap();
        let (mut panel, ctx) = start(&mut session);
        let original = session.stamp();
        let graph = GraphStamp {
            generation: original.generation,
            revision: original.revision,
        };
        let prepare = |session: &ProjectSession| {
            let renderer = Renderer::prepare(session.document(), 48000).unwrap();
            assert!(
                renderer
                    .cv_parameter_observers()
                    .next()
                    .unwrap()
                    .get()
                    .is_none()
            );
            let monitors = CvMonitors::observe(&renderer, session).unwrap();
            let (mut control, audio) = connect(renderer, graph);
            control.play();
            (monitors, control, audio)
        };
        let mut frame = |session: &mut ProjectSession,
                         monitors: &CvMonitors,
                         snapshot: Snapshot,
                         wait: bool| {
            let deadline = Instant::now() + Duration::from_secs(5);
            panel.feedback = None;
            loop {
                let cv = Some(monitors.active(session, snapshot, 120.).unwrap());
                let playback = ListenerPlayback { scene: None, cv };
                panel.poll_with_transport(
                    session,
                    &ctx,
                    ScriptTransport {
                        playing: true,
                        ..Default::default()
                    },
                    Some(playback),
                    None,
                    &mut Default::default(),
                );
                if panel.pending.is_none() {
                    break;
                }
                if !wait {
                    return Vec::new();
                }
                assert!(Instant::now() < deadline);
                std::thread::sleep(Duration::from_millis(1));
            }
            assert!(wait, "expected a pending invocation");
            panel
                .feedback
                .take()
                .map(|r| r.unwrap().outcome.log)
                .unwrap_or_default()
        };
        let (first, ctl, mut audio) = prepare(&session);
        audio.process(&mut [[0.; 2]; 64]);
        assert_eq!(
            frame(&mut session, &first, ctl.snapshot(), true),
            ["1"],
            "{event}"
        );
        audio.process(&mut [[0.; 2]; 64]);
        assert!(frame(&mut session, &first, ctl.snapshot(), true).is_empty());
        audio.process(&mut [[0.; 2]; 64]);
        frame(&mut session, &first, ctl.snapshot(), false);

        let (second, ctl2, mut audio2) = prepare(&session);
        audio2.process(&mut []);
        assert!(frame(&mut session, &second, ctl2.snapshot(), true).is_empty());
        assert_eq!(session.stamp(), original);
        assert!(!session.can_undo());
        audio2.process(&mut [[0.; 2]; 64]);
        assert_eq!(frame(&mut session, &second, ctl2.snapshot(), true), ["1"]);
        let mut failed = ctl2.snapshot();
        failed.render_faulted = true;
        assert!(second.active(&session, failed, 120.).is_none());
        session.replace(session.document().clone());
        assert!(second.active(&session, ctl2.snapshot(), 120.).is_none());
    }
}
