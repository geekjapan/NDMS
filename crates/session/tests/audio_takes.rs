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
