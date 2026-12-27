// SPDX-License-Identifier: AGPL-3.0-only

use std::fs;

use ndms_engine::Renderer;
use ndms_media::Audio;
use ndms_project::ProjectDocument;
use ndms_session::{Command, ProjectSession, TrackId};
use serde_json::json;

#[test]
fn typed_sidechain_edits_change_offline_detector_and_round_trip() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path().join("synthetic.nota");
    fs::create_dir_all(root.join("samples")).unwrap();
    for (name, amplitude) in [("program", 0.05), ("key", 0.8)] {
        let mut frames = vec![[amplitude; 2]; 4096];
        if name == "key" {
            frames[..777].fill([0.; 2]);
        }
        Audio {
            sample_rate: 48_000,
            frames,
        }
        .write_wav(&root.join(format!("samples/{name}.wav")))
        .unwrap();
    }
    fs::write(
        root.join("project.json"),
        json!({
            "formatVersion":39,
            "tracks":[
                {"audioClips":[{"sample":"samples/program.wav","startBeat":0}],
                    "devices":[{"builtinKind":1,"params":[-35,8,0.1,20,0,0,100,1]}]},
                {"mainOutput":-1,
                    "audioClips":[{"sample":"samples/key.wav","startBeat":0}],
                    "devices":[{"builtinKind":4,"params":[0,0,100,0,120,0,1]}]},
                {"type":1,"mainOutput":-1,"instrument":{"kind":12},
                    "midiClips":[{"startBeat":0,"lengthBeats":0.25,
                        "notes":[{"pitch":36,"velocity":1.0,"start":0.03,"length":0.15}]}]}
            ]
        })
        .to_string(),
    )
    .unwrap();
    let doc = ProjectDocument::open(&root).unwrap();
    let mut session = ProjectSession::new(doc);
    let track = session.track_id(0).unwrap();
    let key = session.track_id(1).unwrap();
    let command = |source: TrackId, pre, gain| Command::SetTrackSidechain {
        track,
        device_index: Some(0),
        source: Some(source),
        part: None,
        tap_pre: pre,
        gain_db: gain,
    };
    let render = |doc: &ProjectDocument| {
        Renderer::prepare(doc, 48_000)
            .unwrap()
            .render(4096, 128)
            .unwrap()
            .frames
    };
    let before = session.document().manifest().clone();
    session
        .apply(session.stamp(), &[command(key, Some(true), Some(0.))])
        .unwrap();
    let pre = render(session.document());
    session
        .apply(session.stamp(), &[command(key, None, Some(-24.))])
        .unwrap();
    let quiet = render(session.document());
    session
        .apply(session.stamp(), &[command(key, Some(false), None)])
        .unwrap();
    let post = render(session.document());
    assert_eq!(pre[..777], post[..777]);
    assert!(pre[1024][0] < quiet[1024][0] / 2.);
    assert!(quiet[1024][0] < post[1024][0] / 2.);
    assert_eq!(post[1024], [0.05 * std::f32::consts::FRAC_1_SQRT_2; 2]);

    let save = temp.path().join("saved.nota");
    ndms_storage::save_as(session.document(), &save).unwrap();
    let reopened = ProjectDocument::open(&save).unwrap();
    let effect = &reopened.manifest()["tracks"][0]["devices"][0];
    assert_eq!(effect["sidechainSource"], 1);
    assert_eq!(effect["sidechainTapPre"], false);
    assert_eq!(effect["sidechainGain"], -24.);
    assert_eq!(render(&reopened), post);
    session.undo(session.stamp()).unwrap();
    assert_eq!(render(session.document()), quiet);
    session.undo(session.stamp()).unwrap();
    session.undo(session.stamp()).unwrap();
    assert_eq!(session.document().manifest(), &before);
    assert!(!session.can_undo());

    let rhythm = session.track_id(2).unwrap();
    let select_part = |part| Command::SetTrackSidechain {
        track,
        device_index: Some(0),
        source: Some(rhythm),
        part: Some(part),
        tap_pre: Some(true),
        gain_db: Some(12.),
    };
    session.apply(session.stamp(), &[select_part(0)]).unwrap();
    let kick = render(session.document());
    session.apply(session.stamp(), &[select_part(1)]).unwrap();
    let silent_snare = render(session.document());
    assert_eq!(silent_snare, post);
    assert!(kick[1024][0] < silent_snare[1024][0] / 2.);
}

#[test]
fn drum_rack_sidechain_detector_listens_only_to_the_selected_pad() {
    use ndms_racks::{Chain, Child, EmbeddedSample, RackKind, RackState};

    let temp = tempfile::tempdir().unwrap();
    let root = temp.path();
    let mut rack = RackState::empty(RackKind::Drum);
    rack.chains = [36, 42]
        .map(|pitch| Chain {
            trigger: pitch,
            instrument: Child {
                kind: 1,
                ..Child::default()
            },
            sampler: Some(EmbeddedSample {
                root: pitch,
                loop_enabled: false,
                channels: 1,
                frames: 4096,
                sample_rate: 48_000.0,
                samples: vec![0.8; 4096],
            }),
            ..Chain::default()
        })
        .into();
    fs::create_dir(root.join("plugin-states")).unwrap();
    fs::write(root.join("plugin-states/drum.bin"), rack.encode().unwrap()).unwrap();
    fs::create_dir(root.join("samples")).unwrap();
    Audio {
        sample_rate: 48_000,
        frames: vec![[0.05; 2]; 4096],
    }
    .write_wav(&root.join("samples/program.wav"))
    .unwrap();
    fs::write(
        root.join("project.json"),
        json!({
            "formatVersion":39,
            "tracks":[
                {"audioClips":[{"sample":"samples/program.wav","startBeat":0}],
                    "devices":[{"builtinKind":1,"params":[-35,8,0.1,20,0,0,100,1]}]},
                {"type":1,"mainOutput":-1,"instrument":{"kind":4,"state":"plugin-states/drum.bin"},
                    "midiClips":[{"startBeat":0,"lengthBeats":0.25,
                        "notes":[{"pitch":42,"velocity":1.0,"start":0.03,"length":0.15}]}]}
            ]
        })
        .to_string(),
    )
    .unwrap();
    let doc = ProjectDocument::open(root).unwrap();
    let render = |doc: &ProjectDocument| {
        Renderer::prepare(doc, 48_000)
            .unwrap()
            .render(4096, 128)
            .unwrap()
            .frames
    };
    for (part, pitch) in [(0, 36), (1, 42)] {
        let mut manifest = doc.manifest().clone();
        manifest["tracks"][1]["midiClips"][0]["notes"][0]["pitch"] = json!(pitch);
        let mut session = ProjectSession::new(doc.with_manifest(manifest).unwrap());
        let track = session.track_id(0).unwrap();
        let drums = session.track_id(1).unwrap();
        for pre in [true, false] {
            let select = |part| Command::SetTrackSidechain {
                track,
                device_index: Some(0),
                source: Some(drums),
                part: Some(part),
                tap_pre: Some(pre),
                gain_db: Some(0.0),
            };
            session.apply(session.stamp(), &[select(1 - part)]).unwrap();
            let other_pad = render(session.document());
            session.apply(session.stamp(), &[select(part)]).unwrap();
            let selected_pad = render(session.document());

            assert!(other_pad[..720] == selected_pad[..720]);
            assert_eq!(other_pad[1024], [0.05 * std::f32::consts::FRAC_1_SQRT_2; 2]);
            assert!(selected_pad[1024][0] < other_pad[1024][0] / 2.);

            session.undo(session.stamp()).unwrap();
            assert!(render(session.document()) == other_pad);
        }
    }
}
