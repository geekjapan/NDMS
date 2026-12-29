// SPDX-License-Identifier: AGPL-3.0-only

#[path = "support/journal.rs"]
mod journal;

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

/// EngineSessionPass.cpp:61. A launch frame is only the nearest one to its grid beat.
#[test]
fn quantized_launches_land_on_their_grid_beats_under_a_tempo_lane() {
    let scratch = tempfile::tempdir().unwrap();
    let mut manifest = project(json!([{"target": 6, "points": [
        {"beat": 0, "value": 90, "curve": 0.0}, {"beat": 5, "value": 163, "curve": 0.0}
    ]}]))
    .document()
    .manifest()
    .clone();
    manifest["session"] = json!({"launchQuant": 1});
    manifest["tracks"][0]["sessionSlots"][1]["quant"] = json!(0.25);
    let document = ProjectDocument::new().with_manifest(manifest).unwrap();
    let source = ProjectSession::new(document);
    let clock = TempoMap::from_manifest(source.document().manifest()).unwrap();
    let [first, second, end] = [2.0, 3.25, 5.0].map(|beat| clock.beat_to_frame(beat, 48_000));
    for (frame, beat) in [(first, 2.0), (second, 3.25)] {
        assert_ne!(clock.frame_to_beat(frame, 48_000), beat);
    }
    let (mut stream, recorder) = open(scratch.path(), config(0)).unwrap();
    assert!(stream.session.change(GENERATION, first, 0, Some(0)));
    assert!(stream.session.change(GENERATION, second, 0, Some(1)));
    let path = scratch.path().join("recorded.nota");
    recorder
        .finish(end)
        .unwrap()
        .commit(&source, source.stamp(), &path)
        .unwrap();
    let saved = ProjectDocument::open(&path).unwrap();
    let clips = &saved.manifest()["tracks"][0]["midiClips"];
    assert_eq!(clips[0]["startBeat"], 2.0);
    assert_eq!(clips[0]["lengthBeats"], 1.25);
    assert_eq!(clips[1]["startBeat"], 3.25);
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
fn parameters_adopt_with_the_opening_clock_and_undo_in_one_step() {
    use ndms_session::{AutomationBreakpoint, Command, SessionError};

    let scratch = tempfile::tempdir().unwrap();
    for changed in [false, true] {
        let mut source = project(json!([]));
        let stamp = source.stamp();
        let track = source.track_id(0).unwrap();
        let (mut stream, recorder) = open(scratch.path(), config(16_000)).unwrap();
        assert!(stream.session.tempo(GENERATION, 16_000, 0.5, 90., true));
        if changed {
            assert!(stream.session.change(GENERATION, 16_000, 0, Some(1)));
            assert!(stream.session.tempo(GENERATION, 64_000, 2., 60., false));
        }
        let writes = vec![(
            Command::SetVolume { track, value: 0.25 },
            vec![AutomationBreakpoint {
                beat: 3.,
                value: 0.25,
                curve: 0.,
            }],
        )];
        let snapshot = source.command_snapshot();
        let checkpoint = snapshot
            .checkpoint_parameters(&[(0, writes)].into())
            .unwrap();
        recorder.checkpoint_parameters(&checkpoint).unwrap();
        let recording = recorder.finish(128_000).unwrap();
        let recording = recover(recording.directory()).unwrap();
        let path = scratch.path().join(format!("automation-{changed}.nota"));
        let (saved, pass) = recording.save_for_adoption(&source, stamp, &path).unwrap();
        let manifest = saved.manifest();
        assert_eq!(manifest["transport"]["bpm"], 90.);
        let tempo = TempoMap::from_manifest(manifest).unwrap();
        assert_eq!(tempo.bpm_at(3.), if changed { 60. } else { 90. });
        let points = manifest["tracks"][0]["automation"][0]["points"]
            .as_array()
            .unwrap();
        assert!(
            points
                .iter()
                .any(|point| point["beat"] == 3. && point["value"] == 0.25)
        );

        let mut altered = manifest.clone();
        altered["tracks"][0]["pan"] = json!(0.25);
        assert!(matches!(
            source.adopt_recorded_pass(stamp, saved.with_manifest(altered).unwrap(), &pass),
            Err(SessionError::SavedDocumentMismatch)
        ));
        assert_eq!(source.stamp(), stamp);
        assert!(!source.can_undo());

        let adopted = source
            .adopt_recorded_pass(stamp, saved.clone(), &pass)
            .unwrap();
        assert_eq!(source.document().manifest(), manifest);
        let undone = source.undo(adopted).unwrap();
        let restored = source.document().manifest();
        assert_eq!(restored["transport"]["bpm"], 90.);
        assert_eq!(restored["master"]["automation"], json!([]));
        assert!(restored["tracks"][0]["automation"].is_null());
        assert!(restored["tracks"][0]["midiClips"].is_null());
        assert!(!source.can_undo());
        source.redo(undone).unwrap();
        assert_eq!(source.document().manifest(), manifest);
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
    let result = journal::recover_after_drop(&directory);
    assert!(!directory.join("stop.json").exists());
    assert!(
        matches!(result, Err(RecordingError::EventLoss(stats)) if stats.dropped_session_events == 1)
    );
}

#[test]
fn mixed_session_loss_does_not_create_a_take_from_tempo_alone() {
    use ndms_recording::{MidiMode, MidiRoute};

    let scratch = tempfile::tempdir().unwrap();
    let mut plan = config(0);
    plan.midi.push(MidiRoute {
        track: 0,
        mode: MidiMode::Overdub,
    });
    let (mut stream, recorder) = open(scratch.path(), plan).unwrap();
    assert!(stream.session.tempo(GENERATION, 24_000, 1., 90., false));
    stream.session.invalidate();
    let recording = recorder.finish(48_000).unwrap();
    assert!(recording.takes().is_empty());
    assert!(recover(recording.directory()).unwrap().takes().is_empty());
}

#[test]
fn interrupted_mixed_recording_journals_midi_overflow_after_session_loss() {
    use ndms_midi::{MidiEvent, MidiEventKind};
    use ndms_recording::{MidiMode, MidiRoute};

    let scratch = tempfile::tempdir().unwrap();
    let mut plan = config(0);
    plan.midi.push(MidiRoute {
        track: 0,
        mode: MidiMode::Overdub,
    });
    plan.event_queue_capacity = 1;
    let (mut stream, recorder) = open(scratch.path(), plan).unwrap();
    let directory = recorder.directory().to_owned();
    let journal = directory.join("events.jsonl");
    let loss_written = |category: &str| {
        let contents = std::fs::read_to_string(&journal).unwrap();
        contents.lines().any(|line| {
            let event = serde_json::from_str::<Value>(line).unwrap();
            event["EventLoss"][category]
                .as_u64()
                .is_some_and(|loss| loss > 0)
        })
    };

    stream.session.invalidate();
    assert!(recorder.flush());
    assert!(loss_written("dropped_session_events"));
    let note = MidiEvent {
        frame_offset: 0,
        role: 0,
        channel: 0,
        track: 0,
        kind: MidiEventKind::NoteOn {
            note_id: 1,
            pitch: 60,
            velocity: 0.75,
        },
    };
    stream.midi.push(GENERATION, 24_000, &[note; 1024]);
    assert!(recorder.stats().dropped_midi_events > 0);
    assert!(recorder.flush());
    assert!(loss_written("dropped_midi_events"));
    drop(recorder);
    let result = journal::recover_after_drop(&directory);
    assert!(!directory.join("stop.json").exists());
    assert!(matches!(result, Err(RecordingError::EventLoss(stats))
            if stats.dropped_session_events == 1 && stats.dropped_midi_events > 0));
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

#[test]
fn played_ranges_replace_old_material_but_stops_and_neighboring_ids_survive() {
    let scratch = tempfile::tempdir().unwrap();
    let base = project(json!([]));
    let mut manifest = base.document().manifest().clone();
    let track = &mut manifest["tracks"][0];
    track["mute"] = json!(true);
    track["sessionSlots"][1]["notes"] = json!([]);
    track["midiClips"] = json!([
        {"startBeat":0,"lengthBeats":10,"clipSourceId":12,"active":false,"name":"original",
         "notes":[{"start":1,"length":3,"pitch":61},{"start":2,"length":0.5,"pitch":62},
                  {"start":4,"length":0.5,"pitch":63},{"start":6,"length":0.5,"pitch":64},
                  {"start":7,"length":0.5,"pitch":65}]},
        {"startBeat":10,"lengthBeats":2,"name":"untouched","notes":[{"start":0,"pitch":70,"length":1}]}
    ]);
    let mut session = ProjectSession::new(base.document().with_manifest(manifest).unwrap());
    let (mut stream, recorder) = open(scratch.path(), config(0)).unwrap();
    for (beat, scene) in [(2, Some(0)), (4, None), (6, Some(1)), (7, None)] {
        assert!(stream.session.change(GENERATION, beat * 24_000, 0, scene));
    }
    let take = recorder.finish(10 * 24_000).unwrap();
    let path = scratch.path().join("punch.nota");
    let stamp = session.stamp();
    use ndms_session::{ClipKind::Midi, Command};
    let track = session.track_id(0).unwrap();
    let original = session.clip_id(track, Midi, 0).unwrap();
    let old_note = session.note_id(original, 1).unwrap();
    let neighbor = session.clip_id(track, Midi, 1).unwrap();
    let neighbor_note = session.note_id(neighbor, 0).unwrap();
    let stamp = session
        .apply(
            stamp,
            &[Command::RenameTrack {
                track,
                name: "keep this edit".into(),
            }],
        )
        .unwrap();
    let before = session.document().manifest().clone();
    // Desktop saves on a worker with a separate set of in-memory IDs.
    let worker = ProjectSession::new(session.document().clone());
    assert!(matches!(
        take.commit_with_opening_tempo(&worker, worker.stamp(), &path),
        Err(RecordingError::RequiresFullAdoption)
    ));
    assert!(!path.exists());
    let (saved, pass) = take
        .save_for_adoption(&worker, worker.stamp(), &path)
        .unwrap();
    assert_eq!(
        pass.played_clips().collect::<Vec<_>>(),
        [(0, Midi, 1), (0, Midi, 3)]
    );
    let clips = saved.manifest()["tracks"][0]["midiClips"]
        .as_array()
        .unwrap();
    let geometry: Vec<_> = clips
        .iter()
        .map(|clip| {
            (
                clip["startBeat"].as_f64().unwrap_or(0.),
                clip["lengthBeats"].as_f64().unwrap(),
            )
        })
        .collect();
    assert_eq!(
        geometry,
        [(0., 2.), (2., 2.), (4., 2.), (6., 1.), (7., 3.), (10., 2.)]
    );
    assert_eq!(clips[0]["notes"][0]["length"], 3);
    for (index, pitch) in [(0, 61), (1, 60), (2, 63), (4, 65), (5, 70)] {
        assert_eq!(clips[index]["notes"].as_array().unwrap().len(), 1);
        assert_eq!(clips[index]["notes"][0]["pitch"], pitch);
    }
    for index in [0, 2, 4] {
        assert_eq!(clips[index]["active"], false);
        assert!(clips[index]["clipSourceId"].is_null());
    }
    assert_eq!(clips[3]["notes"], json!([]));
    assert_eq!(clips[1]["active"], true);
    assert_eq!(clips[3]["active"], true);
    assert_eq!(
        ProjectDocument::open(&path).unwrap().manifest(),
        saved.manifest()
    );
    assert!(
        session
            .commit_recorded_bundle(stamp, saved.clone())
            .is_err()
    );
    let mut tampered = saved.manifest().clone();
    tampered["tracks"][0]["volume"] = json!(0.2);
    let unrelated = saved.with_manifest(tampered).unwrap();
    assert!(
        session
            .adopt_recorded_pass(stamp, unrelated, &pass)
            .is_err()
    );
    assert_eq!(session.stamp(), stamp);
    assert_eq!(session.document().manifest(), &before);
    let committed = session
        .adopt_recorded_pass(stamp, saved.clone(), &pass)
        .unwrap();
    let after_ids = (0..6)
        .map(|i| session.clip_id(track, Midi, i).unwrap())
        .collect::<Vec<_>>();
    assert_eq!(
        after_ids
            .iter()
            .collect::<std::collections::BTreeSet<_>>()
            .len(),
        6
    );
    assert!(!after_ids.contains(&original));
    assert_eq!(after_ids[5], neighbor);
    assert_eq!(session.note_id(neighbor, 0), Some(neighbor_note));
    let undone = session.undo(committed).unwrap();
    assert_eq!(session.clip_id(track, Midi, 0), Some(original));
    assert_eq!(session.note_id(original, 1), Some(old_note));
    assert_eq!(session.document().manifest()["tracks"], before["tracks"]);
    let original_stamp = session.undo(undone).unwrap();
    assert_ne!(
        session.document().manifest()["tracks"][0]["name"],
        "keep this edit"
    );
    let renamed = session.redo(original_stamp).unwrap();
    session.redo(renamed).unwrap();
    assert_eq!(session.document().manifest(), saved.manifest());
    for (index, id) in after_ids.into_iter().enumerate() {
        assert_eq!(session.clip_id(track, Midi, index), Some(id));
    }
}

#[test]
fn retained_audio_is_carved_at_the_projects_saved_scene_tempo() {
    use ndms_media::Audio;
    use ndms_session::ClipKind;
    let temp = tempfile::tempdir().unwrap();
    for (name, frames) in [
        ("old.wav", vec![[0.25; 2]; 48_000]),
        ("slot.wav", vec![[0.5; 2]; 6_000]),
    ] {
        Audio {
            sample_rate: 48_000,
            frames,
        }
        .write_wav(&temp.path().join(name))
        .unwrap();
    }
    let doc = ProjectDocument::new().with_asset_roots(&[temp.path().to_owned()]).unwrap()
        .with_manifest(json!({
           "formatVersion":39,"transport":{"bpm":120},"sceneCount":1,
           "tracks":[{"type":0,"audioClips":[{"name":"old","sample":"old.wav",
              "startBeat":4,"sourceOffsetFrames":0,"lengthFrames":48000,
              "retainedTiming":{"originalStartBeat":4,"flatBpm":120,"startSeconds":2,"endSeconds":3}}],
              "sessionSlots":[{"name":"short","scene":0,"lengthBeats":2,
                  "audio":{"sample":"slot.wav","sourceOffsetFrames":0,"lengthFrames":6000}}]}]
        })).unwrap();
    let mut session = ProjectSession::new(doc);
    let (mut inputs, recorder) = open(temp.path(), config(0)).unwrap();
    assert!(inputs.session.tempo(GENERATION, 48000, 2., 60., false));
    assert!(inputs.session.change(GENERATION, 48000, 0, Some(0)));
    assert!(inputs.session.change(GENERATION, 144000, 0, None));
    let pass = recorder.finish(150000).unwrap();
    let track = session.track_id(0).unwrap();
    let old = session.clip_id(track, ClipKind::Audio, 0).unwrap();
    let path = temp.path().join("slower.nota");
    let (saved, edits) = pass
        .save_for_adoption(&session, session.stamp(), &path)
        .unwrap();
    let reopened = ProjectDocument::open(&path).unwrap();
    let new_map = TempoMap::from_manifest(reopened.manifest()).unwrap();
    assert!((new_map.beat_at_seconds(2.) - 3.).abs() < 1e-6);
    let clips = reopened.manifest()["tracks"][0]["audioClips"]
        .as_array()
        .unwrap();
    assert_eq!(clips.len(), 1);
    assert_eq!(clips[0]["name"], "short");
    let applied = session
        .adopt_recorded_pass(session.stamp(), saved, &edits)
        .unwrap();
    session.undo(applied).unwrap();
    assert_eq!(session.clip_id(track, ClipKind::Audio, 0), Some(old));
    assert_eq!(
        session.document().manifest()["tracks"][0]["audioClips"][0]["name"],
        "old"
    );
    assert!(
        !TempoMap::from_manifest(session.document().manifest())
            .unwrap()
            .has_tempo_lane()
    );
}
