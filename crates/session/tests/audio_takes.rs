// SPDX-License-Identifier: AGPL-3.0-only

use std::fs;

use ndms_engine::Renderer;
use ndms_media::Audio;
use ndms_project::ProjectDocument;
use ndms_session::{ClipKind, Command, ProjectSession};
use serde_json::json;

#[test]
fn selecting_a_partial_take_uses_its_first_source_frame_at_the_changed_tempo() {
    let scratch = tempfile::tempdir().unwrap();
    let bundle = scratch.path().join("takes.nota");
    fs::create_dir_all(bundle.join("samples")).unwrap();
    let old = vec![[0.125, -0.125]; 8_000];
    let new = [[0.25, -0.25]; 4_000]
        .into_iter()
        .chain([[0.5, -0.5]; 4_000])
        .collect();
    for (name, frames) in [("old", old), ("new", new)] {
        Audio {
            sample_rate: 8_000,
            frames,
        }
        .write_wav(&bundle.join(format!("samples/{name}.wav")))
        .unwrap();
    }
    let mut manifest = ProjectDocument::new().manifest().clone();
    manifest["master"]["automation"] = json!([{"target":6,"points":[
        {"beat":0,"value":120},{"beat":1,"value":120},{"beat":1,"value":60}
    ]}]);
    manifest["tracks"] = json!([{
        "type":0, "volume":std::f32::consts::SQRT_2,
        "takes":[
            {"id":1,"group":4,"sample":"samples/old.wav","originBeat":0.5,"sourceOffsetFrames":0,"lengthFrames":4000},
            {"id":2,"group":4,"sample":"samples/new.wav","originBeat":0.5,"sourceOffsetFrames":4000,"lengthFrames":2000}
        ],
        "audioClips":[{"takeId":1,"sample":"samples/old.wav","startBeat":0.5,"sourceOffsetFrames":0,"lengthFrames":4000,"name":"keep"}]
    }]);
    fs::write(
        bundle.join("project.json"),
        serde_json::to_vec(&manifest).unwrap(),
    )
    .unwrap();
    let document = ProjectDocument::open(&bundle).unwrap();
    let original = document.manifest().clone();
    let mut session = ProjectSession::new(document);
    let track = session.track_id(0).unwrap();
    let clip_id = session.clip_id(track, ClipKind::Audio, 0).unwrap();
    let render = |session: &ProjectSession| {
        Renderer::prepare(session.document(), 16_000)
            .unwrap()
            .render(17_000, 257)
            .unwrap()
            .frames
    };
    let before = render(&session);
    session
        .apply(
            session.stamp(),
            &[Command::SelectAudioTake { track, take_id: 2 }],
        )
        .unwrap();
    let updated = session.document().manifest().clone();
    let clip = &updated["tracks"][0]["audioClips"][0];
    assert_eq!(clip["startBeat"], 1.25);
    assert_eq!(clip["sourceOffsetFrames"], 4000.);
    assert_eq!(clip["lengthFrames"], 2000);
    assert_eq!(clip["takeId"], 2);
    assert_eq!(clip["name"], "keep");
    assert_eq!(
        updated["tracks"][0]["takes"],
        original["tracks"][0]["takes"]
    );
    assert_eq!(session.clip_id(track, ClipKind::Audio, 0), Some(clip_id));
    let after = render(&session);
    assert!(after[..12_000].iter().all(|&frame| frame == [0.; 2]));
    assert!(
        after[12_100..15_900]
            .iter()
            .all(|frame| { (frame[0] - 0.5).abs() < 2e-6 && (frame[1] + 0.5).abs() < 2e-6 })
    );
    assert!(after[16_000..].iter().all(|&frame| frame == [0.; 2]));
    session.undo(session.stamp()).unwrap();
    assert_eq!(session.document().manifest(), &original);
    assert_eq!(render(&session), before);
    session.redo(session.stamp()).unwrap();
    assert_eq!(session.document().manifest(), &updated);
    assert_eq!(render(&session), after);
}

#[test]
fn selecting_a_whole_take_leaves_an_existing_comp_and_its_history_intact() {
    let document = ProjectDocument::new();
    let mut manifest = document.manifest().clone();
    manifest["tracks"] = json!([{
        "type":0,
        "takes":[
            {"id":1,"group":1,"sample":"samples/a.wav","originBeat":0,"sourceOffsetFrames":0,"lengthFrames":4000},
            {"id":2,"group":1,"sample":"samples/b.wav","originBeat":0,"sourceOffsetFrames":0,"lengthFrames":4000}
        ],
        "audioClips":[
            {"takeId":1,"sample":"samples/a.wav","startBeat":0,"sourceOffsetFrames":0,"lengthFrames":2000},
            {"takeId":2,"sample":"samples/b.wav","startBeat":0.5,"sourceOffsetFrames":2000,"lengthFrames":2000,
             "name":"edited","gain":0.25}
        ]
    }]);
    let document = document.with_manifest(manifest).unwrap();
    let before = document.manifest().clone();
    let mut session = ProjectSession::new(document);
    let stamp = session.stamp();
    let track = session.track_id(0).unwrap();
    let clip_ids = [0, 1].map(|index| session.clip_id(track, ClipKind::Audio, index).unwrap());
    assert!(matches!(
        session.apply(stamp, &[Command::SelectAudioTake { track, take_id: 2 }]),
        Err(ndms_session::SessionError::InvalidEdit(
            "take has a comp already"
        ))
    ));
    assert_eq!(session.stamp(), stamp);
    assert!(!session.can_undo());
    assert_eq!(session.document().manifest(), &before);
    assert_eq!(
        [0, 1].map(|index| session.clip_id(track, ClipKind::Audio, index).unwrap()),
        clip_ids
    );
}

/// One take with the middle of another comped into it.
fn comped(tempo: &serde_json::Value) -> (tempfile::TempDir, ProjectSession) {
    let scratch = tempfile::tempdir().unwrap();
    let bundle = scratch.path().join("comp.nota");
    fs::create_dir_all(bundle.join("samples")).unwrap();
    for (name, level) in [("one", 0.25), ("two", 0.5)] {
        Audio {
            sample_rate: 48_000,
            frames: vec![[level; 2]; 96_000],
        }
        .write_wav(&bundle.join(format!("samples/{name}.wav")))
        .unwrap();
    }
    let mut manifest = ProjectDocument::new().manifest().clone();
    manifest["master"]["automation"] = json!([{"target":6,"points":tempo}]);
    manifest["tracks"] = json!([{"type":0, "takes":[
        {"id":1,"group":1,"sample":"samples/one.wav","originBeat":0.25,"sourceOffsetFrames":0,"lengthFrames":90000},
        {"id":2,"group":1,"sample":"samples/two.wav","originBeat":0.25,"sourceOffsetFrames":0,"lengthFrames":90000}
    ], "audioClips":[]}]);
    fs::write(
        bundle.join("project.json"),
        serde_json::to_vec(&manifest).unwrap(),
    )
    .unwrap();
    let mut session = ProjectSession::new(ProjectDocument::open(&bundle).unwrap());
    let track = session.track_id(0).unwrap();
    let comp = |take_id, beats| Command::CompAudioTake {
        track,
        take_id,
        beats: Some(beats),
    };
    session
        .apply(session.stamp(), &[comp(1, [0.25, 3.]), comp(2, [1.1, 1.9])])
        .unwrap();
    (scratch, session)
}

fn rising() -> serde_json::Value {
    json!([{"beat":0,"value":90}, {"beat":1,"value":90,"curve":-0.4}, {"beat":5,"value":163}])
}

fn joins(session: &ProjectSession) -> [u64; 3] {
    [0, 1, 2].map(|clip| {
        session.document().manifest()["tracks"][0]["audioClips"][clip]["joinedEdges"]
            .as_u64()
            .unwrap_or(0)
    })
}

fn delete_takes(session: &mut ProjectSession) {
    let track = session.track_id(0).unwrap();
    let delete = |take_id| Command::DeleteAudioTake { track, take_id };
    session
        .apply(session.stamp(), &[delete(1), delete(2)])
        .unwrap();
}

fn trim(session: &mut ProjectSession, index: usize, start_beat: f64, length: f64) {
    let command = Command::SetArrangementClipPlacement {
        track: session.track_id(0).unwrap(),
        index,
        start_beat,
        length_beats: Some(length),
    };
    session.apply(session.stamp(), &[command]).unwrap();
}

#[test]
fn an_edge_of_a_take_section_moves_like_any_other_edge() {
    // The engine built from Nota ea4778c2 printed the offset, the length and the edges that fade.
    let (_scratch, mut session) = comped(&rising());
    let before = session.document().manifest().clone();
    trim(&mut session, 1, 1.3, 0.6);
    let clip = &session.document().manifest()["tracks"][0]["audioClips"][1];
    assert_eq!(clip["startBeat"], 1.3);
    let offset = clip["sourceOffsetFrames"].as_f64().unwrap();
    assert!((offset - 33_557.169_940_248).abs() < 1e-6, "{offset}");
    assert_eq!(clip["lengthFrames"], 18_792);
    assert_eq!(clip["takeId"], 1);
    session.undo(session.stamp()).unwrap();
    assert_eq!(session.document().manifest(), &before);
}

#[test]
fn a_join_that_outlived_its_takes_ends_when_an_edge_moves_away() {
    let (_scratch, mut session) = comped(&rising());
    delete_takes(&mut session);
    let render = |session: &ProjectSession| {
        Renderer::prepare(session.document(), 48_000)
            .unwrap()
            .render(90_000, 512)
            .unwrap()
            .frames
    };
    assert_eq!(joins(&session), [2, 1, 3]);
    let joined = render(&session);
    let clips = &session.document().manifest()["tracks"][0]["audioClips"];
    let start = clips[1]["startBeat"].as_f64().unwrap();

    trim(&mut session, 1, start + 0.1, 1.);
    assert_eq!(joins(&session), [2, 0, 1]);
    // Nota settles the joins after every edit, so the edges stay faded when they meet again.
    trim(&mut session, 1, start, 1.1);
    assert_eq!(joins(&session), [2, 0, 1]);
    assert_ne!(render(&session), joined);
    for _ in 0..2 {
        session.undo(session.stamp()).unwrap();
    }
    assert_eq!(joins(&session), [2, 1, 3]);
    assert_eq!(render(&session), joined);
}

#[test]
fn joined_clips_that_move_together_stay_joined() {
    let (_scratch, mut session) = comped(&json!([{"beat":0,"value":120}]));
    delete_takes(&mut session);
    assert_eq!(joins(&session), [2, 1, 3]);
    let track = session.track_id(0).unwrap();
    let place = |session: &ProjectSession, index: usize| {
        let clip = &session.document().manifest()["tracks"][0]["audioClips"][index];
        let id = session.clip_id(track, ClipKind::Audio, index).unwrap();
        (id, track, clip["startBeat"].as_f64().unwrap() + 4.)
    };
    let all = Command::MoveClipBlock {
        clips: [0, 1, 2].map(|index| place(&session, index)).to_vec(),
        manual_tempo: None,
    };
    session.apply(session.stamp(), &[all]).unwrap();
    assert_eq!(joins(&session), [2, 1, 3]);
    let (clip, track, start_beat) = place(&session, 1);
    let one = Command::MoveClip {
        clip,
        track,
        start_beat,
    };
    session.apply(session.stamp(), &[one]).unwrap();
    assert_eq!(joins(&session), [2, 0, 1]);
}
