// SPDX-License-Identifier: AGPL-3.0-only

use std::time::{Duration, Instant};

use crate::custom_devices::{Action as CustomAction, Device, Notice};
use crate::files::{ExportJob, ExportMode};
use crate::{Action, Desktop, Workspace};
use eframe::egui::Context;
use ndms_engine::Renderer;
use ndms_project::ProjectDocument;
use ndms_session::{Command, DeviceKind, ProjectSession};
use serde_json::json;

const RATE: u32 = 48_000;

fn project() -> ProjectDocument {
    let doc = ProjectDocument::new()
        .with_manifest(json!({
            "formatVersion":39,"transport":{"bpm":120.0},
            "tracks":[{"type":1,"volume":1.0,"pan":0.0,
                "midiClips":[{"startBeat":0,"lengthBeats":1,"notes":[
                    {"pitch":60,"start":0.0,"length":0.01,"velocity":1.0},
                    {"pitch":60,"start":0.04,"length":0.01,"velocity":1.0},
                    {"pitch":60,"start":0.08,"length":0.01,"velocity":1.0}
                ]}]
            }]
        }))
        .unwrap();
    let mut session = ProjectSession::new(doc);
    for (kind, source) in [
        (
            DeviceKind::Midi,
            "export default device({kind:'midi',params:{shift:percent(50)},onNote(n){send({...n,pitch:n.pitch+12*shift});}});",
        ),
        (
            DeviceKind::Instrument,
            "export default device({kind:'instrument',voices:2,params:{level:percent(50)},voice:{process(){return [note.gate*note.pitch/127*level,0];}}});",
        ),
        (
            DeviceKind::Audio,
            "export default device({params:{gain:percent(50)},process(l,r){return [l*gain,r*gain];}});",
        ),
    ] {
        session
            .apply(
                session.stamp(),
                &[Command::InsertCustomDevice {
                    track: session.track_id(0),
                    kind,
                    index: 0,
                    source: source.into(),
                    samples: vec![],
                }],
            )
            .unwrap();
    }
    let doc = session.document();
    let mut manifest = doc.manifest().clone();
    let points = json!([{"beat":0.0,"value":0.25},{"beat":0.02,"value":1.0}]);
    manifest["tracks"][0]["automation"] = json!([
        {"target":4,"deviceIndex":0,"paramIndex":0,"points":points},
        {"target":3,"deviceIndex":-1,"pluginParamId":"level","points":points},
        {"target":2,"deviceIndex":0,"paramIndex":0,"points":points}
    ]);
    doc.with_manifest(manifest).unwrap()
}

fn approved(app: &mut Desktop) -> Vec<Command> {
    let session = &app.workspace.as_ref().unwrap().session;
    let stamp = session.stamp();
    let track = session.track_id(0).unwrap();
    [DeviceKind::Midi, DeviceKind::Instrument, DeviceKind::Audio]
        .into_iter()
        .map(|stage| {
            let id = session.device_id(track, stage, 0).unwrap();
            let device = Device { track, id, stage };
            let Some(Notice::Inspected { review, .. }) = app
                .playback
                .apply_custom_action(
                    session,
                    CustomAction::Inspect {
                        stamp,
                        device: device.into(),
                    },
                )
                .unwrap()
            else {
                panic!("expected source review")
            };
            let parameter_id = review.validation.as_ref().unwrap().parameters[0].id;
            app.playback
                .apply_custom_action(session, CustomAction::Approve { stamp, review })
                .unwrap();
            Command::SetCustomDeviceParameter {
                device: id,
                parameter_id,
                normalized: 0.5,
            }
        })
        .collect()
}

fn expected(pitch: f32, gain: f32) -> f32 {
    pitch / 127.0 * std::f32::consts::FRAC_1_SQRT_2 * gain
}

fn check(output: f32, pitch: f32, gain: f32) {
    let value = expected(pitch, gain);
    assert!((output - value).abs() < 1e-6, "PCM {output} != {value}");
}

#[test]
fn f2372_live_controller_pass_reaches_all_three_before_commit() {
    let ctx = Context::default();
    let mut app = Desktop::empty(None, vec![]);
    app.workspace = Some(Workspace::new(project(), &ctx, false));
    let commands = approved(&mut app);
    let session = &app.workspace.as_ref().unwrap().session;
    let original = session.document().manifest().clone();
    let plan = app.playback.custom_permissions.live_plan(session).unwrap();
    let doc = plan.prepare_document(session.document()).unwrap();
    let mut live = Renderer::prepare_with_custom(&doc, RATE, plan.programs()).unwrap();
    let mut pcm = [[0.0; 2]; 960];
    app.playback.playing = true;
    live.process(&mut pcm[..64]);
    check(pcm[32][0], 63., 0.25 * 0.25);
    let _ = ctx.run(Default::default(), |ctx| {
        app.publish_graph_recording(ctx);
        let track = session.track_id(0).unwrap();
        for stage in [DeviceKind::Midi, DeviceKind::Instrument, DeviceKind::Audio] {
            let id = session.device_id(track, stage, 0).unwrap();
            let device = Device { track, stage, id };
            assert_eq!(
                device.live_parameter(ctx, session, 0),
                Some(0.25),
                "{stage:?}"
            );
        }
    });
    live.process(&mut pcm[64..]);

    app.dispatch(Action::ToggleTempoRecording, &ctx);
    app.playback.playing = true;
    app.playback.beat = 0.04;
    app.dispatch(Action::ControllerCommands(commands), &ctx);
    app.hold_parameter_latches();
    assert!(app.parameter_recording_pending());
    let session = &app.workspace.as_ref().unwrap().session;
    assert_eq!(session.document().manifest(), &original);
    assert!(!session.can_undo());
    live.process(&mut pcm);
    check(pcm[32][0], 66., 0.5 * 0.5);

    // Export must never capture a transient touch.
    let mut offline = app
        .playback
        .hosted_plan(session)
        .unwrap()
        .prepare_custom_offline(session.document(), RATE)
        .unwrap();
    let mut export = [[0.; 2]; 1920];
    offline.process_offline(&mut export).unwrap();
    check(export[992][0], 72., 1.);
    app.playback.beat = 0.06;
    app.dispatch(Action::Stop, &ctx);
    app.hold_parameter_latches();
    live.process(&mut pcm);
    check(pcm[32][0], 72., 1.);
    let recorded = app
        .workspace
        .as_ref()
        .unwrap()
        .session
        .document()
        .manifest()
        .clone();
    for lane in recorded["tracks"][0]["automation"].as_array().unwrap() {
        assert!(
            lane["points"]
                .as_array()
                .unwrap()
                .iter()
                .any(|p| p["beat"] == 0.04 && p["value"] == 0.5)
        );
    }
    app.dispatch(Action::Undo, &ctx);
    assert_eq!(
        app.workspace
            .as_ref()
            .unwrap()
            .session
            .document()
            .manifest(),
        &original
    );
    app.dispatch(Action::Redo, &ctx);
    assert_eq!(
        app.workspace
            .as_ref()
            .unwrap()
            .session
            .document()
            .manifest(),
        &recorded
    );
}

#[test]
fn f2372_reopened_curves_need_grants_and_reach_desktop_wav_export() {
    let folder = tempfile::tempdir().unwrap();
    let root = folder.path().join("saved.nota");
    ndms_storage::save_as(&project(), &root).unwrap();
    let ctx = Context::default();
    let mut app = Desktop::empty(None, vec![]);
    app.workspace = Some(Workspace::new(
        ProjectDocument::open(&root).unwrap(),
        &ctx,
        false,
    ));
    let session = &app.workspace.as_ref().unwrap().session;
    let mut inactive = app
        .playback
        .hosted_plan(session)
        .unwrap()
        .prepare_custom_offline(session.document(), RATE)
        .unwrap();
    let mut pcm = [[0.; 2]; 1152];
    inactive.process_offline(&mut pcm).unwrap();
    assert_eq!(pcm, [[0.; 2]; 1152]);

    approved(&mut app);
    let session = &app.workspace.as_ref().unwrap().session;
    let plan = app.playback.hosted_plan(session).unwrap();
    let destination = folder.path().join("automation.wav");
    let options = ndms_export::ExportOptions {
        range: Some(0..1152),
        ..Default::default()
    };
    let job = ExportJob::start(
        &ctx,
        session.document(),
        destination.clone(),
        ExportMode::Mix,
        options,
        Some(plan),
    )
    .unwrap();
    let deadline = Instant::now() + Duration::from_secs(5);
    loop {
        if let Some(result) = job.poll() {
            assert_eq!(result.unwrap().frames, 1152);
            break;
        }
        assert!(Instant::now() < deadline, "export timed out");
        std::thread::sleep(Duration::from_millis(2));
    }
    let wav = ndms_media::Audio::read(&destination).unwrap();
    check(wav.frames[32][0], 63., 0.25 * 0.25);
    check(wav.frames[992][0], 72., 1.);
}

#[test]
fn f2372_unarmed_pointer_drag_auditions_only_its_approved_slot() {
    let ctx = Context::default();
    let mut app = Desktop::empty(None, vec![]);
    app.workspace = Some(Workspace::new(project(), &ctx, false));
    let commands = approved(&mut app);
    let session = &app.workspace.as_ref().unwrap().session;
    let stamp = session.stamp();
    let plan = app.playback.custom_permissions.live_plan(session).unwrap();
    let doc = plan.prepare_document(session.document()).unwrap();
    let mut live = Renderer::prepare_with_custom(&doc, RATE, plan.programs()).unwrap();
    app.playback.playing = true;
    let mut pcm = [[0.0; 2]; 960];
    for (i, (pitch, gain)) in [(63., 0.25 * 0.25), (66., 1.), (72., 1.)]
        .into_iter()
        .enumerate()
    {
        let _ = ctx.run(Default::default(), |ctx| {
            if i > 0 {
                crate::record::parameters::touch(ctx, stamp, commands[0].clone(), i == 2);
            }
            app.record_parameter_drags(ctx);
            app.hold_parameter_latches();
        });
        live.process(&mut pcm);
        check(pcm[32][0], pitch, gain);
        assert!(!app.parameter_recording_pending());
        assert_eq!(stamp, app.workspace.as_ref().unwrap().session.stamp());
    }
}
