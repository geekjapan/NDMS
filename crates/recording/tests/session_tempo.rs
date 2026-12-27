// SPDX-License-Identifier: AGPL-3.0-only

use ndms_project::ProjectDocument;
use ndms_recording::{RecordingConfig, RecordingError, open, open_with_manual_tempo, recover};
use ndms_session::ProjectSession;
use ndms_transport::TempoMap;
use serde_json::{Value, json};

const GENERATION: u64 = 7;

fn config(start_frame: u64) -> RecordingConfig {
    RecordingConfig {
        generation: GENERATION,
        sample_rate: 48_000,
        start_frame,
        punch_in: None,
        punch_out: None,
        loop_frames: None,
        project_loop: None,
        audio: Vec::new(),
        midi: Vec::new(),
        session_slots: true,
        audio_queue_frames: 0,
        event_queue_capacity: 64,
    }
}

fn project(lanes: Value) -> ProjectSession {
    let source = ProjectDocument::new()
        .with_manifest(json!({
            "formatVersion": 39,
            "transport": {"bpm": 120},
            "sceneCount": 2,
            "session": {"scenes": [{"index": 1, "tempo": 90}]},
            "master": {"automation": lanes},
            "tracks": [{"type": 1, "sessionSlots": [
                {"scene": 0, "name": "Before", "lengthBeats": 8,
                 "notes": [{"pitch": 60, "start": 0, "length": 0.5}]},
                {"scene": 1, "name": "After", "lengthBeats": 8,
                 "notes": [{"pitch": 64, "start": 0, "length": 0.5}]}
            ]}]
        }))
        .unwrap();
    ProjectSession::new(source)
}

#[test]
fn a_tempo_only_scene_pass_can_be_adopted_undone_and_redone() {
    let scratch = tempfile::tempdir().unwrap();
    let mut source = project(json!([]));
    let (mut stream, recorder) = open(scratch.path(), config(0)).unwrap();
    assert!(stream.session.tempo(GENERATION, 24_000, 1., 90., false));
    let stamp = source.stamp();
    let saved = recorder
        .finish(48_000)
        .unwrap()
        .commit(&source, stamp, &scratch.path().join("tempo.nota"))
        .unwrap();
    assert!(saved.manifest()["tracks"][0]["midiClips"].is_null());
    let committed = source.commit_recorded_bundle(stamp, saved).unwrap();
    let clock = |s: &ProjectSession| {
        TempoMap::from_manifest(s.document().manifest())
            .unwrap()
            .bpm_at(1.)
    };
    assert_eq!(clock(&source), 90.);
    let undone = source.undo(committed).unwrap();
    assert_eq!(clock(&source), 120.);
    source.redo(undone).unwrap();
    assert_eq!(clock(&source), 90.);
}

#[test]
fn recovered_scene_tempo_places_clips_at_live_beats_and_writes_an_instant_step() {
    let scratch = tempfile::tempdir().unwrap();
    let source = project(json!([]));
    let (mut stream, recorder) = open(scratch.path(), config(12_000)).unwrap();
    assert!(stream.session.change(GENERATION, 24_000, 0, Some(0)));
    assert!(stream.session.tempo(GENERATION, 48_000, 2.0, 100.0, false));
    assert!(stream.session.tempo(GENERATION, 48_000, 2.0, 90.0, false));
    assert!(stream.session.tempo(GENERATION, 64_000, 2.5, 90.0, false));
    assert!(stream.session.change(GENERATION, 64_000, 0, Some(1)));
    // The stop frame is exclusive, including a clock update acknowledged there.
    assert!(stream.session.tempo(GENERATION, 80_000, 3.0, 110.0, false));
    let finished = recorder.finish(80_000).unwrap();
    let recovered = recover(finished.directory()).unwrap();
    let path = scratch.path().join("recorded.nota");
    recovered.commit(&source, source.stamp(), &path).unwrap();
    let saved = ProjectDocument::open(&path).unwrap();
    let manifest = saved.manifest();
    let clock = TempoMap::from_manifest(manifest).unwrap();
    assert_eq!(clock.bpm_at(1.999), 120.);
    assert_eq!(clock.bpm_at(2.), 90.);
    assert_eq!(clock.bpm_at(3.), 90.);
    assert_eq!(clock.change_beats().collect::<Vec<_>>(), vec![0., 2.]);
    assert_eq!(clock.beat_to_frame(2.5, 48_000), 64_000);
    let clips = manifest["tracks"][0]["midiClips"].as_array().unwrap();
    assert_eq!(clips.len(), 2);
    assert_eq!(clips[0]["startBeat"], 1.0);
    assert_eq!(clips[0]["lengthBeats"], 1.5);
    assert_eq!(clips[1]["startBeat"], 2.5);
    assert_eq!(clips[1]["lengthBeats"], 0.5);
    assert_eq!(clips[1]["notes"][0]["pitch"], 64);
}

#[test]
fn initial_override_snapshot_anchors_clips_when_the_base_clock_has_drifted() {
    let scratch = tempfile::tempdir().unwrap();
    let mut source = project(json!([]));
    let (mut stream, recorder) = open(scratch.path(), config(120_000)).unwrap();
    assert!(stream.session.tempo(GENERATION, 120_000, 4.5, 90., true));
    assert!(stream.session.change(GENERATION, 120_000, 0, Some(1)));
    let finished = recorder.finish(136_000).unwrap();
    let (saved, opening) = recover(finished.directory())
        .unwrap()
        .commit_with_opening_tempo(
            &source,
            source.stamp(),
            &scratch.path().join("snapshot.nota"),
        )
        .unwrap();
    let manifest = saved.manifest();
    let clock = TempoMap::from_manifest(manifest).unwrap();
    assert_eq!(opening, Some(90.));
    assert!(!clock.has_tempo_lane());
    assert_eq!(clock.bpm_at(4.499), 90.);
    assert_eq!(clock.bpm_at(4.5), 90.);
    assert_eq!(manifest["tracks"][0]["midiClips"][0]["startBeat"], 4.5);
    assert_eq!(manifest["tracks"][0]["midiClips"][0]["lengthBeats"], 0.5);
    let stamp = source.stamp();
    assert!(source.commit_recorded_bundle(stamp, saved.clone()).is_err());
    assert!(
        source
            .commit_recorded_pass(stamp, saved.clone(), Some(80.))
            .is_err()
    );
    let committed = source.commit_recorded_pass(stamp, saved, opening).unwrap();
    let undone = source.undo(committed).unwrap();
    assert_eq!(source.document().manifest()["transport"]["bpm"], 90.);
    assert!(source.document().manifest()["tracks"][0]["midiClips"].is_null());
    source.redo(undone).unwrap();
    assert_eq!(
        source.document().manifest()["tracks"][0]["midiClips"][0]["startBeat"],
        4.5
    );
}

#[test]
fn initial_clock_precedes_new_steps_but_cannot_create_a_take_by_itself() {
    let scratch = tempfile::tempdir().unwrap();
    let mut source = project(json!([]));
    for changes in [false, true] {
        let (mut stream, recorder) = open(scratch.path(), config(120_000)).unwrap();
        assert!(stream.session.tempo(GENERATION, 120_000, 4.5, 90., true));
        if changes {
            assert!(stream.session.tempo(GENERATION, 136_000, 5., 100., false));
        }
        let recording = recorder.finish(164_800).unwrap();
        if !changes {
            assert!(recording.takes().is_empty());
            continue;
        }
        let stamp = source.stamp();
        let (saved, opening) = recording
            .commit_with_opening_tempo(&source, stamp, &scratch.path().join("steps.nota"))
            .unwrap();
        assert_eq!(saved.manifest()["transport"]["bpm"], 90.);
        let points = saved.manifest()["master"]["automation"][0]["points"]
            .as_array()
            .unwrap();
        assert_eq!(
            points
                .iter()
                .map(|p| (p["beat"].as_f64().unwrap(), p["value"].as_f64().unwrap()))
                .collect::<Vec<_>>(),
            vec![(0., 90.), (5., 90.), (5., 100.)]
        );
        let committed = source.commit_recorded_pass(stamp, saved, opening).unwrap();
        let undone = source.undo(committed).unwrap();
        assert_eq!(source.document().manifest()["transport"]["bpm"], 90.);
        source.redo(undone).unwrap();
    }
}

#[test]
fn absent_or_ignored_scene_tempos_preserve_the_existing_clock() {
    let scratch = tempfile::tempdir().unwrap();
    let authored = json!([{"target": 6, "points": [
        {"beat": 0, "value": 120, "curve": 0.4},
        {"beat": 16, "value": 140, "curve": 0}
    ]}]);
    for (name, lanes, manual, emit_scene_tempo) in [
        ("cancelled", json!([]), None, false),
        ("authored", authored, None, true),
        ("manual", json!([]), Some(150.), false),
    ] {
        let source = project(lanes.clone());
        let (mut stream, recorder) =
            open_with_manual_tempo(scratch.path(), config(0), manual).unwrap();
        assert!(stream.session.change(GENERATION, 48_000, 0, Some(0)));
        if emit_scene_tempo {
            assert!(stream.session.tempo(GENERATION, 48_000, 2., 90., false));
        }
        let saved = recorder
            .finish(72_000)
            .unwrap()
            .commit(
                &source,
                source.stamp(),
                &scratch.path().join(format!("{name}.nota")),
            )
            .unwrap();
        let clock = manual.map_or_else(
            || TempoMap::from_manifest(source.document().manifest()).unwrap(),
            |bpm| TempoMap::constant(bpm).unwrap(),
        );
        assert_eq!(saved.manifest()["master"]["automation"], lanes);
        let clip = &saved.manifest()["tracks"][0]["midiClips"][0];
        assert_eq!(clip["startBeat"], clock.frame_to_beat(48_000, 48_000));
        assert_eq!(
            clip["lengthBeats"],
            clock.frame_to_beat(72_000, 48_000) - clock.frame_to_beat(48_000, 48_000)
        );
    }
}

#[test]
fn manual_tempo_follows_live_steps_for_placement_without_rewriting_the_authored_lane() {
    let scratch = tempfile::tempdir().unwrap();
    let lanes = json!([{"target":6,"points":[{"beat":0,"value":125,"curve":0}]}]);
    let mut source = project(lanes.clone());
    for with_slot in [false, true] {
        let (mut stream, recorder) =
            open_with_manual_tempo(scratch.path(), config(0), Some(150.)).unwrap();
        assert!(stream.session.tempo(GENERATION, 19_200, 1., 90., false));
        if with_slot {
            assert!(stream.session.change(GENERATION, 51_200, 0, Some(0)));
        }
        let pass = recorder.finish(67_200).unwrap();
        if !with_slot {
            assert!(pass.takes().is_empty());
            continue;
        }
        let stamp = source.stamp();
        let (saved, opening) = pass
            .commit_with_opening_tempo(&source, stamp, &scratch.path().join("held.nota"))
            .unwrap();
        assert_eq!(opening, None);
        assert_eq!(saved.manifest()["master"]["automation"], lanes);
        assert_eq!(
            saved.manifest()["transport"],
            source.document().manifest()["transport"]
        );
        let clip = &saved.manifest()["tracks"][0]["midiClips"][0];
        assert_eq!(clip["startBeat"], 2.);
        assert_eq!(clip["lengthBeats"], 0.5);
        source.commit_recorded_bundle(stamp, saved).unwrap();
    }
}

#[test]
fn delayed_initial_clock_sets_take_metadata_even_without_an_override() {
    let scratch = tempfile::tempdir().unwrap();
    let (mut stream, recorder) = open(scratch.path(), config(12_000)).unwrap();
    assert!(stream.session.tempo(GENERATION, 24_000, 1., 120., true));
    assert!(stream.session.change(GENERATION, 24_000, 0, Some(0)));
    let finished = recorder.finish(48_000).unwrap();
    for pass in [&finished, &recover(finished.directory()).unwrap()] {
        assert_eq!(
            (pass.takes()[0].start_frame, pass.takes()[0].frame_count),
            (24_000, 24_000)
        );
    }
}

#[test]
fn interrupted_writer_persists_detected_session_loss_without_a_stop_marker() {
    let scratch = tempfile::tempdir().unwrap();
    let (mut stream, recorder) = open(scratch.path(), config(0)).unwrap();
    let directory = recorder.directory().to_owned();
    assert!(stream.session.change(GENERATION, 0, 0, Some(0)));
    stream.session.invalidate();
    drop(recorder);
    let result = (0..100)
        .find_map(|_| match recover(&directory) {
            Err(RecordingError::Io { .. }) => {
                std::thread::sleep(std::time::Duration::from_millis(5));
                None
            }
            result => Some(result),
        })
        .expect("writer releases journal");
    assert!(!directory.join("stop.json").exists());
    assert!(
        matches!(result, Err(RecordingError::EventLoss(stats)) if stats.dropped_session_events == 1)
    );
}

#[test]
fn invalid_clock_input_and_inconsistent_anchors_fail_explicitly() {
    let scratch = tempfile::tempdir().unwrap();
    let (mut stream, recorder) = open(scratch.path(), config(0)).unwrap();
    assert!(!stream.session.tempo(GENERATION, 0, f64::NAN, 90., false));
    assert!(
        !stream
            .session
            .tempo(GENERATION, 0, 0., f64::INFINITY, false)
    );
    assert!(
        matches!(recorder.finish(48_000), Err(RecordingError::EventLoss(loss))
        if loss.dropped_session_events == 2)
    );

    let source = project(json!([]));
    let (mut stream, recorder) = open(scratch.path(), config(0)).unwrap();
    assert!(stream.session.tempo(GENERATION, 24_000, 2., 90., false));
    let path = scratch.path().join("shifted.nota");
    let result = recorder
        .finish(48_000)
        .unwrap()
        .commit(&source, source.stamp(), &path);
    assert!(matches!(result, Err(RecordingError::Data(_))));
    assert!(!path.exists());
    for (beat, initial) in [(1., false), (2.75, false), (1.5, true)] {
        let (mut stream, recorder) = open(scratch.path(), config(0)).unwrap();
        assert!(stream.session.tempo(GENERATION, 24_000, 1., 90., false));
        assert!(
            stream
                .session
                .tempo(GENERATION, 40_000, beat, 100., initial)
        );
        let path = scratch.path().join("inconsistent.nota");
        let result = recorder
            .finish(48_000)
            .unwrap()
            .commit(&source, source.stamp(), &path);
        assert!(matches!(result, Err(RecordingError::Data(_))));
        assert!(!path.exists());
    }
}

#[test]
fn only_written_automation_clamps_the_live_clock_range() {
    for (live, written) in [(350., 300.), (15., 20.)] {
        let scratch = tempfile::tempdir().unwrap();
        let mut source = project(json!([]));
        let (mut stream, recorder) = open(scratch.path(), config(0)).unwrap();
        assert!(stream.session.tempo(GENERATION, 0, 0., live, false));
        assert!(stream.session.change(GENERATION, 0, 0, Some(0)));
        let stamp = source.stamp();
        let saved = recorder
            .finish(48_000)
            .unwrap()
            .commit(&source, stamp, &scratch.path().join("clamped.nota"))
            .unwrap();
        let clock = TempoMap::from_manifest(saved.manifest()).unwrap();
        assert_eq!(clock.bpm_at(0.), written);
        let length = saved.manifest()["tracks"][0]["midiClips"][0]["lengthBeats"]
            .as_f64()
            .unwrap();
        assert!((length - live / 60.).abs() < 1e-10);
        source.commit_recorded_bundle(stamp, saved).unwrap();
    }
}

#[test]
fn adopting_a_scene_tempo_pass_preserves_existing_metadata_and_rejects_other_edits() {
    for original in [
        json!([]),
        json!([{"target": 1, "points":[]}, {"target":6,"points":[],"unknown": "kept"}]),
    ] {
        let mut source = project(original.clone());
        let scratch = tempfile::tempdir().unwrap();
        let (mut stream, recorder) = open(scratch.path(), config(0)).unwrap();
        assert!(stream.session.change(GENERATION, 0, 0, Some(0)));
        assert!(stream.session.tempo(GENERATION, 24_000, 1.0, 90.0, false));
        let stamp = source.stamp();
        let saved = recorder
            .finish(48_000)
            .unwrap()
            .commit(&source, stamp, &scratch.path().join("recorded.nota"))
            .unwrap();
        let key = saved.manifest()["master"]["automation"]
            .as_array()
            .unwrap()
            .len()
            - 1;
        for (path, value) in [
            ("/points/1/beat", json!(0.8)),
            ("/points/2/value", json!(350)),
            ("/points/0/curve", json!(-0.5)),
            ("/points/1/value", json!(90)),
        ] {
            let mut changed = saved.manifest().clone();
            *changed["master"]["automation"][key]
                .pointer_mut(path)
                .unwrap() = value;
            let changed = saved.with_manifest(changed).unwrap();
            assert!(
                source.commit_recorded_bundle(stamp, changed).is_err(),
                "{path}"
            );
        }
        for level in [0, 1] {
            let mut changed = saved.manifest().clone();
            if level == 0 {
                changed["master"]["gain"] = json!(0.4);
            } else {
                changed["master"]["automation"][key]["unknown"] = json!("changed");
            }
            let changed = saved.with_manifest(changed).unwrap();
            assert!(source.commit_recorded_bundle(stamp, changed).is_err());
        }
        assert_eq!(source.stamp(), stamp);
        assert!(!source.can_undo());
        let committed = source.commit_recorded_bundle(stamp, saved).unwrap();
        assert_eq!(
            TempoMap::from_manifest(source.document().manifest())
                .unwrap()
                .bpm_at(1.),
            90.
        );
        let undone = source.undo(committed).unwrap();
        assert_eq!(
            source.document().manifest()["master"]["automation"],
            original
        );
        source.redo(undone).unwrap();
        assert_eq!(
            TempoMap::from_manifest(source.document().manifest())
                .unwrap()
                .bpm_at(1.),
            90.
        );
    }
}
