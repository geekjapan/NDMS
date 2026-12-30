// SPDX-License-Identifier: AGPL-3.0-only

use ndms_project::ProjectDocument;
use ndms_session::{Command, ProjectSession};
use serde_json::{Value, json};

fn fixture(tracks: Value) -> ProjectSession {
    let base = ProjectDocument::new();
    let mut manifest = base.manifest().clone();
    manifest["tracks"] = tracks;
    ProjectSession::new(base.with_manifest(manifest).unwrap())
}

/// Arming and Cue write the live track, as mute and solo do
/// (TrackLifecycle.cpp:48-66, EngineRecordingInputs.cpp:36-45, EngineHistory.cpp:88-122).
#[test]
fn f0377_f0418_arming_and_cue_add_no_step_and_outlive_undo() {
    let mut session = fixture(json!([
        {"type":1,"name":"Keys","armed":true},
        {"type":0,"name":"Voice"},
        {"type":2,"name":"Room"},
    ]));
    let [keys, voice, room] = [0, 1, 2].map(|index| session.track_id(index).unwrap());
    let volume = |value| Command::SetVolume { track: keys, value };
    session
        .apply_manual(session.stamp(), &[volume(0.5)])
        .unwrap();
    session
        .apply_manual(session.stamp(), &[volume(0.25)])
        .unwrap();
    session.undo(session.stamp()).unwrap();
    assert!(session.can_redo());

    let arm = |track, value| Command::SetArmed { track, value };
    let live: [&[Command]; 3] = [
        &[arm(keys, false), arm(voice, true)],
        &[Command::SetCue {
            track: room,
            value: true,
        }],
        &[Command::SetCueVolume { value: 0.75 }],
    ];
    for commands in live {
        let stamp = session.stamp();
        assert_ne!(session.apply_manual(stamp, commands).unwrap(), stamp);
        // The fader's own steps stay on both sides.
        assert!(session.can_redo());
    }
    let shown = |session: &ProjectSession| {
        let manifest = session.document().manifest();
        let tracks = &manifest["tracks"];
        [
            tracks[0]["volume"].clone(),
            json!(tracks[0]["armed"] == true),
            json!(tracks[1]["armed"] == true),
            json!(tracks[2]["cue"] == true),
            manifest["mixer"]["cueVolume"].clone(),
        ]
    };
    let kept = |volume: f64| {
        [
            json!(volume),
            json!(false),
            json!(true),
            json!(true),
            json!(0.75),
        ]
    };
    assert_eq!(shown(&session), kept(0.5));
    session.redo(session.stamp()).unwrap();
    assert_eq!(shown(&session), kept(0.25));
    session.undo(session.stamp()).unwrap();
    session.undo(session.stamp()).unwrap();
    assert_eq!(shown(&session)[1..], kept(0.)[1..]);
    assert!(!session.can_undo());

    // Back to unity, which the file leaves out.
    session
        .apply_manual(session.stamp(), &[Command::SetCueVolume { value: 1. }])
        .unwrap();
    session.redo(session.stamp()).unwrap();
    assert!(
        session.document().manifest()["mixer"]["cueVolume"]
            .as_f64()
            .is_none_or(|v| v == 1.)
    );
}

/// A Group has the key too (MixerView.cs:1195), and keeps its state in the song
/// (ProjectService.cs:176, 1099). A Return has none.
#[test]
fn f0383_a_group_arms_and_a_return_does_not() {
    let mut session = fixture(json!([
        {"type":3,"name":"Band"},
        {"type":1,"name":"Keys","groupId":0},
        {"type":2,"name":"Room"},
    ]));
    let [band, _, room] = [0, 1, 2].map(|index| session.track_id(index).unwrap());
    let arm = |track, value| [Command::SetArmed { track, value }];
    session
        .apply_manual(session.stamp(), &arm(band, true))
        .unwrap();
    let armed = |session: &ProjectSession, index: usize| {
        session.document().manifest()["tracks"][index]["armed"] == true
    };
    assert!(armed(&session, 0) && !armed(&session, 1));
    assert!(!session.can_undo());
    let stamp = session.stamp();
    assert!(session.apply_manual(stamp, &arm(room, true)).is_err());
    assert_eq!(session.stamp(), stamp);
}
