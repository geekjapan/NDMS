// SPDX-License-Identifier: AGPL-3.0-only

use super::*;
use ndms_engine::Renderer;
use ndms_media::Audio;
use ndms_recording::{AudioRoute, ProjectLoop, RecordingConfig, Source};
use ndms_session::ClipKind;
use serde_json::json;

fn render(document: &ProjectDocument) -> Vec<[f32; 2]> {
    let mut renderer = Renderer::prepare(document, 48_000).unwrap();
    let mut pcm = vec![[0.; 2]; 96_000];
    renderer.process_offline(&mut pcm).unwrap();
    pcm
}

#[test]
fn f0889_silent_punch_replaces_only_the_recorded_range_after_reopen_and_undo() {
    for (looped, frames, end, take_count) in [
        (true, 72_000, 72_000, 2),
        (true, 24_000, 48_000, 0),
        (false, 72_000, 72_000, 0),
    ] {
        let tmp = tempfile::tempdir().unwrap();
        Audio {
            sample_rate: 48_000,
            frames: (0..96_000)
                .map(|i| if i % 12_000 < 600 { [0.5; 2] } else { [0.; 2] })
                .collect(),
        }
        .write_wav(&tmp.path().join("pulses.wav"))
        .unwrap();
        let source = ProjectDocument::new()
            .with_asset_roots(&[tmp.path().to_owned()])
            .unwrap()
            .with_manifest(json!({"formatVersion":39,"transport":{"bpm":120},
                "tracks":[{"type":0,"audioClips":[{"sample":"pulses.wav","active":true,
                    "startBeat":0,"sourceOffsetFrames":0,"lengthFrames":96000,"gain":0.75}]}]}))
            .unwrap();
        let before = render(&source);
        let mut session = ProjectSession::new(source);
        let track = session.track_id(0).unwrap();
        let original = session.clip_id(track, ClipKind::Audio, 0).unwrap();
        let plan = RecordingConfig {
            generation: 7,
            sample_rate: 48_000,
            start_frame: 24_000,
            punch_in: (!looped).then_some(24_000),
            punch_out: (!looped).then_some(72_000),
            project_loop: looped.then_some(ProjectLoop {
                start_frame: 24_000,
                audio_first_frame: 24_000,
            }),
            loop_frames: looped.then_some(48_000),
            audio: vec![AudioRoute {
                track: 0,
                channels: 2,
                source: Source::Internal,
            }],
            midi: vec![],
            session_slots: false,
            audio_queue_frames: 96_000,
            event_queue_capacity: 0,
        };
        let (mut input, recorder) = ndms_recording::open(tmp.path(), plan).unwrap();
        input.audio[0].push(7, 24_000, &vec![[0.; 2]; frames]);
        let recording = recorder.finish(24_000 + frames as u64).unwrap();
        let path = tmp.path().join("comp.nota");
        let (saved, pass) = recording
            .save_for_adoption(&session, session.stamp(), &path)
            .unwrap();
        assert_eq!(render(session.document()), before);
        let reopened = ProjectDocument::open(&path).unwrap();
        let pcm = render(&reopened);
        for i in (300..96_000).step_by(12_000) {
            assert!(before[i][0] > 0.1);
            assert_eq!(
                pcm[i],
                if (24_000..end).contains(&i) {
                    [0.; 2]
                } else {
                    before[i]
                },
                "frame {i}"
            );
        }
        assert_eq!(
            reopened.manifest()["tracks"][0]["takes"]
                .as_array()
                .map_or(0, Vec::len),
            take_count
        );
        let stamp = session
            .adopt_recorded_pass(session.stamp(), saved, &pass)
            .unwrap();
        let undone = session.undo(stamp).unwrap();
        assert_eq!(session.clip_id(track, ClipKind::Audio, 0), Some(original));
        assert_eq!(render(session.document()), before);
        session.redo(undone).unwrap();
        assert_eq!(render(session.document()), pcm);
    }
}
