// SPDX-License-Identifier: AGPL-3.0-only

use super::*;
use ndms_media::Audio;
use serde_json::json;
use std::time::Instant;

fn port(id: &str, active: &[bool]) -> (ndms_io::InputWriter, ndms_io::InputPort) {
    ndms_io::input_port(
        ndms_io::InputConfig {
            device_id: id.into(),
            device_name: "Fixture".into(),
            channels: active.len() as u16,
            sample_rate: 48_000,
            buffer_frames: None,
            latency_frames: None,
        },
        active,
    )
    .unwrap()
}

#[test]
fn f0872_device_changes_skip_only_missing_lanes_and_keep_one_undo() {
    for (id, active) in [
        ("two", &[true, true][..]),
        ("sparse", &[true, true, false, true][..]),
    ] {
        let ctx = Context::default();
        let root = tempfile::tempdir().unwrap();
        let mut app = Desktop::empty(None, Vec::new());
        let document = ProjectDocument::new()
            .with_manifest(json!({
                "formatVersion":39, "transport":{"bpm":120},
                "tracks":[
                    {"type":0,"armed":true,"inputFirst":3,"inputWidth":1},
                    {"type":0,"armed":true,"inputFirst":2,"inputWidth":1},
                    {"type":0,"armed":true,"inputFirst":2,"inputWidth":2},
                    {"type":0,"armed":true,"inputFirst":1,"inputWidth":2}
                ]
            }))
            .unwrap();
        app.workspace = Some(Workspace::new(document, &ctx, false));
        app.recording.recovery_root = Some(root.path().join("capture"));
        app.recording
            .set_test_audio_inputs(Some(id), &[(id, active.len() as u16)]);
        let (mut writer, source) = port(id, active);
        app.recording.settings.input_port = Some(source);
        let session = &app.workspace.as_ref().unwrap().session;
        let mut before = session.document().manifest().clone();
        app.start_recording(session.stamp(), 1.0, false).unwrap();
        let signal = [0.125, -0.25, 0.75, 0.5][..active.len()].repeat(1024);
        writer.push(42, 1_000_000, &signal);
        app.recording_tick(&ctx);
        app.dispatch(Action::Recording(RecordingAction::Stop), &ctx);
        let deadline = Instant::now() + Duration::from_secs(4);
        while app.recording.capturing() {
            app.recording_tick(&ctx);
            assert!(Instant::now() < deadline);
            std::thread::sleep(Duration::from_millis(1));
        }
        let Phase::Review(review) = &app.recording.phase else {
            panic!("{:?}", app.recording.message)
        };
        assert_eq!(review.report.unavailable_tracks, 2);
        let take = &review.recording.takes()[0];
        assert_eq!((take.start_frame, take.frame_count), (24_000, 1024));
        assert_eq!(take.audio.len(), 2);
        for (lane, track, channels, frame) in [
            (&take.audio[0], 1, 1, [-0.25; 2]),
            (&take.audio[1], 3, 2, [0.125, -0.25]),
        ] {
            assert_eq!(lane.track, track);
            let (wav, width) =
                Audio::read_wav_file(&std::fs::File::open(&lane.path).unwrap()).unwrap();
            assert_eq!(width, channels);
            assert_eq!(wav.frames, vec![frame; 1024]);
        }
        let path = root.path().join("saved.nota");
        let Phase::Review(review) = std::mem::take(&mut app.recording.phase) else {
            unreachable!()
        };
        let document = review.save_to(&path, false);
        app.finish_recording_save(&ctx, Saved { review, document });
        let session = &mut app.workspace.as_mut().unwrap().session;
        let saved = ProjectDocument::open(&path).unwrap();
        assert_eq!(session.document().manifest(), saved.manifest());
        for i in [0, 2] {
            assert_eq!(saved.manifest()["tracks"][i], before["tracks"][i]);
        }
        for i in [1, 3] {
            assert_eq!(
                saved.manifest()["tracks"][i]["audioClips"][0]["startBeat"],
                1.0
            );
        }
        before["uid"] = saved.manifest()["uid"].clone();
        let undo = session.undo(session.stamp()).unwrap();
        assert_eq!(session.document().manifest(), &before);
        assert!(!session.can_undo());
        session.redo(undo).unwrap();
        assert_eq!(session.document().manifest(), saved.manifest());
    }
}

#[test]
fn f0872_all_unavailable_pair_arms_leave_no_empty_take_or_history() {
    let ctx = Context::default();
    let root = tempfile::tempdir().unwrap();
    let mut app = Desktop::empty(None, Vec::new());
    let document = ProjectDocument::new()
        .with_manifest(json!({
            "formatVersion":39, "tracks":[{"type":0,"armed":true,"inputFirst":2,"inputWidth":2}]
        }))
        .unwrap();
    app.workspace = Some(Workspace::new(document, &ctx, false));
    app.recording.recovery_root = Some(root.path().to_owned());
    let (_writer, source) = port("two", &[true, true]);
    app.recording.settings.audio_device = Some("two".into());
    app.recording.settings.input_port = Some(source);
    let stamp = app.workspace.as_ref().unwrap().session.stamp();
    assert!(app.start_recording(stamp, 0.0, false).is_err());
    assert!(!app.recording.busy());
    assert!(root.path().read_dir().unwrap().next().is_none());
    assert_eq!(app.workspace.as_ref().unwrap().session.stamp(), stamp);
}
