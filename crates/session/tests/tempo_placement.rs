// SPDX-License-Identifier: AGPL-3.0-only

use ndms_engine::Renderer;
use ndms_media::Audio;
use ndms_project::ProjectDocument;
use ndms_session::{Command, ProjectSession};
use serde_json::{Value, json};

const RATE: u32 = 24_000;
const START: usize = RATE as usize * 4;

fn project() -> (tempfile::TempDir, ProjectSession) {
    let dir = tempfile::tempdir().unwrap();
    let bundle = dir.path().join("Placement.nota");
    std::fs::create_dir_all(bundle.join("samples")).unwrap();
    Audio {
        sample_rate: RATE,
        frames: (0..12_000)
            .map(|i| [0.25, (i % 97) as f32 / 194.0])
            .collect(),
    }
    .write_wav(&bundle.join("samples/test.wav"))
    .unwrap();
    let manifest = json!({
        "formatVersion":39, "transport":{"bpm":120},
        "tracks":[
            {"type":0,"audioClips":[
                {"sample":"samples/test.wav","startBeat":8,"lengthFrames":12000,
                 "volumeEnvelope":[{"beat":0,"value":1},{"beat":0.75,"value":0.2}],
                 "panEnvelope":[{"beat":0,"value":0},{"beat":0.5,"value":-0.75}]},
                {"sample":"samples/test.wav","startBeat":10,"lengthFrames":12000,
                 "loop":{"begin":0.125,"end":0.625,"offset":0.25,"duration":1.5},
                 "loopTiming":{"offset":0.125,"duration":2,"fades":3},
                 "adsr":{"attack":0.25,"decay":0.125,"sustain":0.5,"release":1},"unknown":42}
            ]},
            {"type":0,"audioClips":[
                {"sample":"samples/test.wav","startBeat":8,"lengthFrames":12000,
                 "warpEnabled":1,"warpMode":5,"warpBeats":1,
                 "warpMarkers":[{"src":0,"beat":0},{"src":12000,"beat":1}]}
            ]},
            {"type":1,"instrument":{"kind":0},"midiClips":[
                {"startBeat":8,"lengthBeats":1,"notes":[{"pitch":60,"start":0,"length":0.5}]}
            ]}
        ]
    });
    std::fs::write(bundle.join("project.json"), manifest.to_string()).unwrap();
    (
        dir,
        ProjectSession::new(ProjectDocument::open(&bundle).unwrap()),
    )
}

fn samples(doc: &ProjectDocument, track: usize, offline: bool) -> Vec<[f32; 2]> {
    let mut renderer = Renderer::prepare(doc, RATE).unwrap();
    let mut tap = vec![[0.; 2]; START * 2 + RATE as usize];
    let mut output = [[0.; 2]; 257];
    for chunk in tap.chunks_mut(output.len()) {
        let block = &mut output[..chunk.len()];
        if offline {
            renderer
                .process_offline_track_tap(block, track, chunk)
                .unwrap();
        } else {
            renderer.process_track_tap(block, track, chunk).unwrap();
        }
    }
    tap
}

fn onset(pcm: &[[f32; 2]]) -> usize {
    pcm.iter().position(|frame| *frame != [0.; 2]).unwrap()
}

fn clips(session: &ProjectSession) -> &Value {
    &session.document().manifest()["tracks"][0]["audioClips"]
}

#[test]
fn flat_bpm_keeps_unwarped_pcm_and_moves_warped_and_midi_by_beats() {
    let (dir, mut session) = project();
    let original = session.document().manifest().clone();
    let before = samples(session.document(), 0, false);
    assert_eq!(onset(&before), START + 1);
    assert!(
        before[START + 24000..START + 42000]
            .iter()
            .any(|frame| frame[0] > 0.1)
    );
    let midi = onset(&samples(session.document(), 2, false));
    assert!((START..START + 10).contains(&midi));
    assert_eq!(onset(&samples(session.document(), 1, false)), START);

    session
        .apply_manual(session.stamp(), &[Command::SetTempo { bpm: 60. }])
        .unwrap();
    let changed = session.document().manifest().clone();
    let after = samples(session.document(), 0, false);
    assert_eq!(onset(&after), START + 1);
    assert!(after == before);
    assert_eq!(clips(&session)[0]["startBeat"], 4.);
    assert_eq!(clips(&session)[0]["volumeEnvelope"][1]["beat"], 0.375);
    assert_eq!(clips(&session)[0]["panEnvelope"][1]["beat"], 0.25);
    assert_eq!(
        clips(&session)[1]["loopTiming"],
        json!({"offset":0.0625,"duration":1.0,"fades":3})
    );
    assert_eq!(clips(&session)[1]["unknown"], 42);
    assert_eq!(changed["tracks"][1], original["tracks"][1]);
    assert_eq!(changed["tracks"][2], original["tracks"][2]);
    assert_eq!(onset(&samples(session.document(), 1, true)), 2 * START);
    assert_eq!(onset(&samples(session.document(), 2, true)), midi + START);

    session.undo(session.stamp()).unwrap();
    assert_eq!(session.document().manifest(), &original);
    session.redo(session.stamp()).unwrap();
    assert_eq!(session.document().manifest(), &changed);
    let saved = dir.path().join("Saved.nota");
    ndms_storage::save_as(session.document(), &saved).unwrap();
    let reopened = ProjectDocument::open(&saved).unwrap();
    assert!(samples(&reopened, 0, true) == before);
}
