// SPDX-License-Identifier: AGPL-3.0-only

use std::sync::Arc;

use ndms_clip::Clip;
use ndms_media::Audio;
use ndms_project::ProjectDocument;
use ndms_session::{Command, ProjectSession};
use serde_json::{Value, json};

const RATE: u32 = 24_000;
const SAMPLE: &str = "samples/source.wav";

fn fixture() -> (tempfile::TempDir, ProjectSession, Arc<Audio>) {
    let dir = tempfile::tempdir().unwrap();
    let project = dir.path().join("Mapping.nota");
    std::fs::create_dir_all(project.join("samples")).unwrap();
    let audio = Arc::new(Audio {
        sample_rate: RATE,
        frames: (0..(RATE / 2))
            .map(|frame| {
                let signal = (frame as f32 / 11.0).sin() * 0.5;
                [signal, -signal]
            })
            .collect(),
    });
    audio.write_wav(&project.join(SAMPLE)).unwrap();
    let manifest = json!({
        "formatVersion": 39,
        "transport": {"bpm":120, "meterMarkers":[{"bar":0,"numerator":3,"denominator":4}]},
        "tracks": [
            {"type":0,"name":"Audio","audioClips":[
                {"sample":SAMPLE,"startBeat":2.0,"lengthFrames":12000},
                {"sample":SAMPLE,"startBeat":2.0,"lengthFrames":12000,"warpEnabled":1,
                 "warpMode":0,"warpBeats":1.0,
                 "warpMarkers":[{"src":0.0,"beat":0.0},{"src":12000.0,"beat":1.0}]}],
             "takes":[{"id":1,"group":1,"sample":SAMPLE,"originBeat":2.0,
                       "sourceOffsetFrames":0,"lengthFrames":12000}]},
            {"type":1,"name":"MIDI","midiClips":[{"startBeat":2.0,"lengthBeats":1.0}]}
        ]
    });
    std::fs::write(project.join("project.json"), manifest.to_string()).unwrap();
    let doc = ProjectDocument::open(&project).unwrap();
    (dir, ProjectSession::new(doc), audio)
}

fn map_to(seconds: f64) -> Command {
    Command::MapTempoBoundary {
        beat: 1.5,
        seconds,
        sample_rate: RATE,
    }
}

#[test]
fn mapping_keeps_source_pcm_and_take_seconds_while_midi_follows_the_grid() {
    let (_dir, mut session, audio) = fixture();
    let origin = session.stamp();
    let original = session.document().manifest().clone();
    let original_clock = session.playback_tempo().unwrap();
    let prepared = session.preview(origin, &[map_to(0.9)]).unwrap();
    assert_eq!(session.document().manifest(), &original);
    assert_eq!(session.stamp(), origin);
    let mapped_stamp = session.commit_preview(prepared).unwrap();
    let mapped = session.document().manifest().clone();
    let clock = session.playback_tempo().unwrap();
    assert!((clock.seconds_at(1.5) - 0.9).abs() < 1.0 / f64::from(RATE));
    assert!((clock.seconds_at(3.0) - 1.5).abs() < 1.0 / f64::from(RATE));
    assert_eq!(mapped["tracks"][1]["midiClips"][0]["startBeat"], 2.0);
    let start = mapped["tracks"][0]["takes"][0]["originBeat"]
        .as_f64()
        .unwrap();
    assert!((clock.seconds_at(start) - 1.0).abs() < 1e-9);
    assert!((start - 1.75).abs() < 1e-6);

    for index in 0..2 {
        let before = &original["tracks"][0]["audioClips"][index];
        let after = &mapped["tracks"][0]["audioClips"][index];
        let timing = &after["retainedTiming"];
        assert_eq!(timing["startSeconds"], 1.0);
        assert_eq!(timing["endSeconds"], 1.5);
        assert_eq!(timing["originalStartBeat"], 2.0);
        assert_eq!(timing["flatBpm"], 120.0);
        assert_eq!(after["startBeat"], start);
        let render = |row: &Value, tempo| {
            let clip = Clip::prepare(row, Arc::clone(&audio), RATE, tempo, true).unwrap();
            let mut samples = vec![[0.0; 2]; 12_002];
            clip.mix(&mut samples, 23_999..36_001);
            assert!(samples.iter().any(|sample| sample[0].abs() > 0.1));
            assert_eq!(clip.end_frame(), 36_000);
            samples
        };
        assert_eq!(render(before, &original_clock), render(after, &clock));
    }

    let undone = session.undo(mapped_stamp).unwrap();
    assert_eq!(session.document().manifest(), &original);
    assert!(!session.can_undo());
    session.redo(undone).unwrap();
    assert_eq!(session.document().manifest(), &mapped);
}

#[test]
fn invalid_or_unretainable_mapping_rolls_back_the_entire_command_batch() {
    let (_dir, mut session, _) = fixture();
    let stamp = session.stamp();
    let baseline = session.document().manifest().clone();
    let invalid = [
        Command::MapTempoBoundary {
            beat: 0.0,
            seconds: 0.0,
            sample_rate: RATE,
        },
        map_to(f64::NAN),
        Command::MapTempoBoundary {
            beat: 1.5,
            seconds: 0.9,
            sample_rate: 0,
        },
    ];
    for command in invalid {
        assert!(
            session
                .apply(stamp, &[Command::SetMasterVolume { volume: 0.6 }, command,])
                .is_err()
        );
        assert_eq!(session.stamp(), stamp);
        assert_eq!(session.document().manifest(), &baseline);
        assert!(!session.can_undo());
    }
    assert_eq!(session.apply(stamp, &[map_to(0.75)]).unwrap(), stamp);
    assert!(!session.can_undo());

    let mut missing = baseline;
    missing["tracks"][0]["audioClips"][1]["sample"] = json!("samples/missing.wav");
    let mut session = ProjectSession::new(session.document().with_manifest(missing).unwrap());
    let before = session.document().manifest().clone();
    let stamp = session.stamp();
    assert!(session.apply(stamp, &[map_to(0.9)]).is_err());
    assert_eq!(session.stamp(), stamp);
    assert_eq!(session.document().manifest(), &before);
    assert!(!session.can_undo());
}

#[test]
fn mapping_again_keeps_the_original_curved_audio_clock() {
    let (_dir, session, _) = fixture();
    let mut manifest = session.document().manifest().clone();
    manifest["master"] = json!({"automation":[{"target":6,"points":[
        {"beat":0.0,"value":120.0,"curve":0.5}, {"beat":3.0,"value":160.0,"curve":0.0}
    ]}]});
    let mut session = ProjectSession::new(session.document().with_manifest(manifest).unwrap());
    let mut original = session.playback_tempo().unwrap();
    original.prepare_playback();
    let stamp = session.apply(session.stamp(), &[map_to(0.8)]).unwrap();
    let first = &session.document().manifest()["tracks"][0]["audioClips"][1]["retainedTiming"];
    assert_eq!(first["tempoPoints"][0]["curve"], 0.5);
    // Nota reads the interpolated table its clips play on, not the exact curve.
    assert_eq!(first["startSeconds"], original.playback_sample_at(2.0, 1.0));
    assert_eq!(first["endSeconds"], original.playback_sample_at(3.0, 1.0));
    let first = first.clone();
    session.apply(stamp, &[map_to(0.7)]).unwrap();
    assert_eq!(
        session.document().manifest()["tracks"][0]["audioClips"][1]["retainedTiming"],
        first
    );
}

#[test]
fn looped_audio_which_the_mapping_cannot_preserve_leaves_the_project_unchanged() {
    let (_dir, session, _) = fixture();
    let mut manifest = session.document().manifest().clone();
    manifest["tracks"][0]["audioClips"][1]["loop"] = json!({"start":0.0,"end":1.0,"duration":2.0});
    let mut session = ProjectSession::new(session.document().with_manifest(manifest).unwrap());
    let before = session.document().manifest().clone();
    let stamp = session.stamp();
    assert!(session.apply(stamp, &[map_to(0.9)]).is_err());
    assert_eq!(session.document().manifest(), &before);
    assert_eq!(session.stamp(), stamp);
    assert!(!session.can_undo());
}
