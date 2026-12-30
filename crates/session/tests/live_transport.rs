// SPDX-License-Identifier: AGPL-3.0-only

use ndms_project::ProjectDocument;
use ndms_session::{Command, ProjectSession};
use serde_json::{Value, json};

/// Nota writes these to the engine and not to the edited graph, so Undo never touches them
/// (EngineTransport.cpp:191-208, EngineSession.cpp:183-184, EngineRecordingInputs.cpp:231).
#[test]
fn f2418_transport_switches_add_no_step_and_outlive_undo() {
    let base = ProjectDocument::new();
    let mut manifest = base.manifest().clone();
    manifest["tracks"] = json!([{"type":1,"name":"Keys"}, {"type":0,"name":"Voice"}]);
    manifest.as_object_mut().unwrap().remove("session");
    let mut session = ProjectSession::new(base.with_manifest(manifest).unwrap());
    let [keys, voice] = [0, 1].map(|index| session.track_id(index).unwrap());
    for value in [0.5, 0.25] {
        session
            .apply_manual(
                session.stamp(),
                &[Command::SetVolume { track: keys, value }],
            )
            .unwrap();
    }
    session.undo(session.stamp()).unwrap();

    for command in [
        Command::SetMetronome { enabled: true },
        Command::SetLoop {
            enabled: true,
            start_beat: 4.,
            end_beat: 12.,
        },
        Command::SetInputMonitor {
            track: voice,
            value: true,
        },
        Command::SetSessionLaunchQuant { beats: 0.25 },
    ] {
        let stamp = session.stamp();
        let next = session.apply_manual(stamp, std::slice::from_ref(&command));
        assert_ne!(next.unwrap(), stamp, "{command:?}");
        assert!(session.can_redo(), "{command:?}");
    }
    let kept = |session: &ProjectSession| {
        let manifest = session.document().manifest();
        let transport = &manifest["transport"];
        [
            transport["metronomeOn"].clone(),
            transport["loopOn"].clone(),
            transport["loopStart"].clone(),
            transport["loopEnd"].clone(),
            manifest["tracks"][1]["monitor"].clone(),
            manifest["session"]["launchQuant"].clone(),
        ]
    };
    let volume =
        |session: &ProjectSession| session.document().manifest()["tracks"][0]["volume"].clone();
    let expected: [Value; 6] = [
        json!(true),
        json!(true),
        json!(4.),
        json!(12.),
        json!(true),
        json!(0.25),
    ];
    assert_eq!(
        (kept(&session), volume(&session)),
        (expected.clone(), json!(0.5))
    );
    session.redo(session.stamp()).unwrap();
    assert_eq!(
        (kept(&session), volume(&session)),
        (expected.clone(), json!(0.25))
    );
    session.undo(session.stamp()).unwrap();
    session.undo(session.stamp()).unwrap();
    assert_eq!(kept(&session), expected);
    assert!(!session.can_undo());
}
