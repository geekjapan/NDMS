// SPDX-License-Identifier: AGPL-3.0-only

use std::time::{Duration, Instant};

use eframe::egui::Context;
use ndms_project::ProjectDocument;
use ndms_session::{Command, DeviceKind, TrackId};
use serde_json::{Value, json};

use super::appearance::http_tests::{call, result, start};
use crate::Desktop;

/// AutoShift.cpp:285-305 without a voice: DeviceInterfaceTools.cs:98-107 reads the text of the
/// insert whether the song plays or not.
const REST: &str =
    "unvoiced - ratio 1.000 - in -120.0 dB - 0 % in scale over 0.0 s - latency 768 smp";

fn read(app: &mut Desktop, ctx: &Context, track: TrackId, index: usize) -> Value {
    let args = json!({
        "device":{"track":track,"chain":"audio","index":index},
        "text":[0,1,1,2],"raw":true
    });
    let state = result(&call(app, ctx, "get_device_state", args, |_| {}));
    assert_eq!(state["reading"], state["texts"]["1"]);
    assert_eq!(state["summary"], state["texts"]["0"]);
    state
}

fn wait_for_pitch(app: &mut Desktop, ctx: &Context, track: TrackId, slot: usize, hz: f32) {
    let deadline = Instant::now() + Duration::from_secs(10);
    loop {
        let workspace = app.workspace.as_mut().unwrap();
        let end = workspace.end_beat();
        app.playback.tick(
            ctx,
            &mut workspace.session,
            &workspace.song.tempo,
            end,
            Default::default(),
            |_| {},
        );
        let mut scope = [0.; 32];
        if let Some(meters) = app.playback.device_meters(&workspace.session)
            && let Some((_, observer)) = meters.effect(&workspace.session, track, slot)
            && observer.read_scope(&mut scope) == scope.len()
            && app.playback.beat >= 0.5
            && scope[6] > 0.5
            && (scope[5] - hz).abs() < 1.
        {
            return;
        }
        assert!(
            Instant::now() < deadline,
            "expected {hz} Hz, got {scope:?}, {:?}",
            app.playback.error
        );
        std::thread::sleep(Duration::from_millis(3));
    }
}

#[test]
fn auto_shift_mcp_reads_the_current_insert_through_replacement_undo_and_stop() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().join("meters.nota");
    std::fs::create_dir(&root).unwrap();
    for (sample, hz) in [("a.wav", 440.), ("e.wav", 329.63)] {
        ndms_media::Audio {
            sample_rate: 48_000,
            frames: (0..480_000)
                .map(|i| {
                    [(0.25 * (std::f64::consts::TAU * hz * i as f64 / 48_000.).sin()) as f32; 2]
                })
                .collect(),
        }
        .write_wav(&root.join(sample))
        .unwrap();
    }
    let manifest = json!({"formatVersion":39,"tracks":[
        {"type":0,"audioClips":[{"sample":"a.wav"}],"devices":[
            {"builtinKind":10,"params":[0,0.25,1,0.15,0.5,0,0.36,0,0.5,1]},
            {"builtinKind":10,"sidechainSource":2,"params":[0,0.25,1,0.15,0.5,0,0.36,0,1]},
            {"builtinKind":4,"params":[-6]},
            {"builtinKind":16},
            {"builtinKind":10,"bypassed":true}
        ]},
        {"type":0,"audioClips":[{"sample":"e.wav"}],"devices":[{"builtinKind":10}]},
        {"type":1,"instrument":{"kind":0},"midiEffects":[{"kind":2,"params":[5,1]}],
         "midiClips":[{"startBeat":0,"lengthBeats":20,"notes":[
             {"pitch":65,"start":0,"length":20,"velocity":1}
         ]}]}
    ]});
    std::fs::write(root.join("project.json"), manifest.to_string()).unwrap();
    let ctx = Context::default();
    let doc = ProjectDocument::open(&root).unwrap();
    let mut app = start(&ctx, dir.path(), "devices", doc);
    let session = &app.workspace.as_ref().unwrap().session;
    let a = session.track_id(0).unwrap();
    let e = session.track_id(1).unwrap();
    let original = session.device_id(a, DeviceKind::Audio, 0).unwrap();
    let before = read(&mut app, &ctx, a, 0);
    assert_eq!(before["live"], false);
    assert_eq!(before["reading"], REST);
    assert!(before["summary"].as_str().unwrap().starts_with("F Minor"));
    assert_eq!(before["parameters"][0]["value"], 0.);
    let session = &app.workspace.as_ref().unwrap().session;
    app.playback
        .prepare_test_output(&ctx, session, Some(0.))
        .unwrap();
    wait_for_pitch(&mut app, &ctx, a, 1, 440.);
    wait_for_pitch(&mut app, &ctx, e, 0, 329.63);
    let voiced = read(&mut app, &ctx, a, 0);
    assert_eq!(voiced["live"], true);
    let pitch = voiced["reading"].as_str().unwrap();
    assert!(
        pitch.starts_with("voiced - A4") && pitch.contains("target"),
        "got {pitch:?}"
    );
    assert!(!pitch.contains("MIDI"));
    assert_eq!(voiced["parameters"], before["parameters"]);
    let midi = read(&mut app, &ctx, a, 1);
    assert!(
        midi["reading"]
            .as_str()
            .unwrap()
            .contains("MIDI F4 vel 127 (1 held)"),
        "{}",
        midi["reading"]
    );
    assert!(
        read(&mut app, &ctx, e, 0)["reading"]
            .as_str()
            .unwrap()
            .starts_with("voiced - E4")
    );
    assert_eq!(read(&mut app, &ctx, a, 4)["reading"], REST);
    let utility = read(&mut app, &ctx, a, 2);
    assert!(
        utility["reading"]
            .as_str()
            .unwrap()
            .contains("-12.0 dBFS peak"),
        "{}",
        utility["reading"]
    );
    let eq = read(&mut app, &ctx, a, 3);
    assert!(eq["reading"].as_str().unwrap().contains("crossovers"));
    assert_eq!(eq["readouts"]["live"], eq["reading"]);

    let session = &mut app.workspace.as_mut().unwrap().session;
    session
        .apply(
            session.stamp(),
            &[Command::RemoveDevice { device: original }],
        )
        .unwrap();
    let pending = read(&mut app, &ctx, a, 0);
    assert_eq!(
        pending["reading"],
        REST.replace("0 % in", "MIDI none held - 0 % in")
    );
    assert!(
        pending["summary"]
            .as_str()
            .unwrap()
            .starts_with("MIDI target")
    );
    app.revision_changed(&ctx);
    wait_for_pitch(&mut app, &ctx, a, 0, 440.);
    let moved = read(&mut app, &ctx, a, 0);
    assert!(
        moved["reading"]
            .as_str()
            .unwrap()
            .contains("MIDI F4 vel 127 (1 held)"),
        "{}",
        moved["reading"]
    );
    let session = &mut app.workspace.as_mut().unwrap().session;
    session.undo(session.stamp()).unwrap();
    assert_eq!(read(&mut app, &ctx, a, 0)["reading"], REST);
    app.revision_changed(&ctx);
    wait_for_pitch(&mut app, &ctx, a, 0, 440.);
    let restored = read(&mut app, &ctx, a, 0);
    assert!(
        restored["reading"]
            .as_str()
            .unwrap()
            .starts_with("voiced - A4")
    );
    assert!(!restored["reading"].as_str().unwrap().contains("MIDI"));
    app.playback.stop();
    // The meters keep the last block, and only `live` tells that the song stopped.
    let stopped = read(&mut app, &ctx, a, 0);
    assert_eq!(stopped["live"], false);
    assert!(!stopped["reading"].as_str().unwrap().contains("MIDI"));
    for field in ["summary", "parameters", "name"] {
        assert_eq!(stopped[field], before[field], "{field}");
    }
    let doc = app.workspace.as_ref().unwrap().session.document();
    let path = dir.path().join("saved.nota");
    ndms_storage::save_as(doc, &path).unwrap();
    assert_eq!(
        ProjectDocument::open(&path).unwrap().manifest()["tracks"][0]["devices"],
        manifest["tracks"][0]["devices"]
    );
    app.stop_mcp();
}
