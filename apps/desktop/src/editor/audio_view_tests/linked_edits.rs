// SPDX-License-Identifier: AGPL-3.0-only

use super::*;
use std::fs;

fn project(root: &std::path::Path, track: Value, frames: Vec<[f32; 2]>) -> ProjectSession {
    fs::create_dir(root.join("samples")).unwrap();
    ndms_media::Audio {
        sample_rate: 48_000,
        frames,
    }
    .write_wav_with_channels(&root.join(SAMPLE), 2)
    .unwrap();
    let mut manifest = ProjectDocument::new().manifest().clone();
    manifest["tracks"] = json!([track]);
    fs::write(root.join("project.json"), manifest.to_string()).unwrap();
    ProjectSession::new(ProjectDocument::open(root).unwrap())
}

fn render(document: &ProjectDocument) -> Vec<[f32; 2]> {
    ndms_engine::Renderer::prepare(document, 48_000)
        .unwrap()
        .render(60_000, 256)
        .unwrap()
        .frames
}

#[test]
fn f0909_reverse_keeps_the_take_and_retained_clock_through_history_and_reopen() {
    for warped in [false, true] {
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path().join("original.nota");
        fs::create_dir(&root).unwrap();
        let mut frames = vec![[0.0; 2]; 96_000];
        frames[12_000..36_000].fill([0.125, 0.0]);
        frames[36_000..60_000].fill([0.75, 0.0]);
        let mut clip = json!({
            "sample": SAMPLE, "takeId": 7, "startBeat": 0.5,
            "sourceOffsetFrames": 12_000, "lengthFrames": 48_000, "gain": 0.5,
            "volumeEnvelope":[{"beat":0,"value":0.5,"extra":123}],
            "retainedTiming": {"originalStartBeat": 1, "flatBpm": 240,
                               "startSeconds": 0.25, "endSeconds": 0.75}
        });
        if warped {
            clip["warpEnabled"] = json!(1);
            clip["warpMode"] = json!(5);
            clip["warpBeats"] = json!(2);
            clip["warpMarkers"] = json!([{"beat":0,"src":12000},{"beat":2,"src":60000}]);
        } else {
            clip["pitchSemitones"] = json!(12);
        }
        let track = json!({"type":0, "pan":-1, "audioClips":[clip],
            "takes":[{"id":7, "group":2, "sample":SAMPLE, "originBeat":0,
                      "sourceOffsetFrames":0, "lengthFrames":96_000}]});
        let mut view = EnvelopeView::new();
        view.editor.clip_panel.audio.pick(Section::Playback);
        view.assets = assets(frames.clone());
        let mut session = project(&root, track, frames);
        let source = fs::read(root.join(SAMPLE)).unwrap();
        let original = session.document().manifest().clone();
        let before = render(session.document());
        let (screen, _) = view.draw(&session, 0, 0., vec![]);
        let (_, edits) = view.click(&session, 0, 0., &screen, "Reverse");
        assert!(matches!(
            edits.as_slice(),
            [Command::SetClipReversed { reversed: true, .. }]
        ));
        session.apply(session.stamp(), &edits).unwrap();
        let mut expected = original.clone();
        expected["tracks"][0]["audioClips"][0]["reversed"] = json!(true);
        assert_eq!(session.document().manifest(), &expected);
        let after = render(session.document());
        assert_eq!([before[18_000][0], before[30_000][0]], [0.03125, 0.1875]);
        assert_eq!([after[18_000][0], after[30_000][0]], [0.1875, 0.03125]);
        assert!(
            after[..12_000]
                .iter()
                .chain(&after[36_000..])
                .all(|f| *f == [0.; 2])
        );
        session.undo(session.stamp()).unwrap();
        assert_eq!(session.document().manifest(), &original);
        assert!(render(session.document()) == before);
        session.redo(session.stamp()).unwrap();
        assert_eq!(session.document().manifest(), &expected);
        assert!(render(session.document()) == after);
        let saved = temp.path().join("reversed.nota");
        ndms_storage::save_as(session.document(), &saved).unwrap();
        let reopened = ProjectDocument::open(&saved).unwrap();
        let reference = &reopened.manifest()["tracks"][0]["audioClips"][0]["sample"];
        let file = reopened
            .resolve_sample(reference.as_str().unwrap())
            .unwrap();
        assert_eq!(fs::read(file).unwrap(), source);
        expected["tracks"][0]["audioClips"][0]["sample"] = reference.clone();
        expected["tracks"][0]["takes"][0]["sample"] = reference.clone();
        assert_eq!(reopened.manifest()["tracks"], expected["tracks"]);
        assert!(render(&reopened) == after);
        assert_eq!(fs::read(root.join(SAMPLE)).unwrap(), source);
    }
}
