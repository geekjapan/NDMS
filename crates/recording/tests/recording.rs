// SPDX-License-Identifier: AGPL-3.0-only

#[path = "support/journal.rs"]
mod journal;

use std::sync::mpsc;
use std::thread;
use std::time::Duration;

use ndms_media::Audio;
use ndms_midi::{MidiEvent, MidiEventKind, MidiTimeline};
use ndms_project::ProjectDocument;
use ndms_recording::{
    AudioRoute, MidiMode, MidiRoute, RecordingConfig, RecordingError, Source, monitor_pair, open,
    recover, select_saved_audio_take,
};
use ndms_session::{Command, ProjectSession, TrackKind};
use ndms_transport::TempoMap;
use serde_json::json;

#[path = "support/callback_allocator.rs"]
mod callback_allocator;

use callback_allocator::count_heap_operations;

fn config() -> RecordingConfig {
    RecordingConfig {
        generation: 7,
        sample_rate: 48_000,
        start_frame: 0,
        punch_in: None,
        punch_out: None,
        loop_frames: None,
        project_loop: None,
        audio: vec![AudioRoute {
            track: 0,
            channels: 2,
            source: Source::Internal,
        }],
        midi: vec![],
        session_slots: false,
        audio_queue_frames: 512,
        event_queue_capacity: 64,
    }
}

fn session(kinds: &[TrackKind]) -> ProjectSession {
    let mut session = ProjectSession::new(ProjectDocument::new());
    let commands = kinds
        .iter()
        .map(|kind| Command::CreateTrack {
            kind: *kind,
            name: format!("{kind:?}"),
        })
        .collect::<Vec<_>>();
    session.apply(session.stamp(), &commands).unwrap();
    session
}

fn midi(offset: u32, track: usize, kind: MidiEventKind) -> MidiEvent {
    MidiEvent {
        frame_offset: offset,
        track,
        role: 0,
        channel: 2,
        kind,
    }
}

fn on(note_id: u64, pitch: u8) -> MidiEventKind {
    MidiEventKind::NoteOn {
        note_id,
        pitch,
        velocity: ndms_midi::normalized_velocity(100),
    }
}

fn off(note_id: u64, pitch: u8) -> MidiEventKind {
    MidiEventKind::NoteOff {
        note_id,
        pitch,
        velocity: 32,
    }
}

#[test]
fn callback_operations_do_not_allocate_or_free() {
    let (probe, allocations) = count_heap_operations(|| std::hint::black_box(Box::new(0_u8)));
    let ((), frees) = count_heap_operations(|| drop(probe));
    assert_eq!((allocations, frees), (1, 1));

    let scratch = tempfile::tempdir().unwrap();
    let mut plan = config();
    plan.midi.push(MidiRoute {
        track: 1,
        mode: MidiMode::Overdub,
    });
    plan.session_slots = true;
    let (mut stream, recorder) = open(scratch.path(), plan).unwrap();
    let (mut monitor_input, mut monitor_output) = monitor_pair(2).unwrap();
    let frames = [[0.25, -0.25]; 128];
    let midi = [midi(20, 1, on(1, 48))];
    let mut monitor = [[0.0; 2]; 4];
    let (accepted, heap_operations) = count_heap_operations(|| {
        let audio = stream.audio[0].push_frames(7, 0, frames.len(), |index| frames[index]);
        let midi = stream.midi.push(7, 0, &midi);
        let slot = stream.session.change(7, 64, 1, Some(0));
        let queued = monitor_input.push(7, &frames);
        let monitored = monitor_output.mix(7, &mut monitor, 0.5);
        (audio, midi, slot, queued, monitored)
    });
    assert_eq!(accepted, (128, 1, true, 2, 2));
    assert_eq!(heap_operations, 0);
    recorder.finish(128).unwrap();
}

#[test]
fn capture_and_monitor_use_independent_lanes_and_layout_generations() {
    let scratch = tempfile::tempdir().unwrap();
    let mut plan = config();
    plan.audio[0].source = Source::Physical {
        input_frames: 2,
        output_frames: 3,
    };
    plan.audio.push(AudioRoute {
        track: 1,
        channels: 1,
        source: Source::Internal,
    });
    let (mut stream, recorder) = open(scratch.path(), plan).unwrap();
    let (mut monitor, mut output) = monitor_pair(3).unwrap();
    assert_eq!(monitor.push(6, &[[1., 1.]; 2]), 2);
    assert_eq!(monitor.push(7, &[[0.5, -0.5]; 2]), 1);
    assert_eq!(monitor.push(7, &[[1., 1.]]), 0);
    let mut heard = [[0.; 2]; 2];
    assert_eq!(output.mix(7, &mut heard, 0.5), 1);
    assert_eq!(heard, [[0.25, -0.25], [0., 0.]]);
    assert_eq!(monitor.push(7, &[[0.25, -0.25]; 2]), 2);
    assert_eq!(output.mix(7, &mut heard, 1.), 2);
    assert_eq!(heard, [[0.5, -0.5], [0.25, -0.25]]);
    assert_eq!(monitor.push(8, &[[0.75, 0.5]]), 1);
    assert_eq!(output.mix(7, &mut heard, 1.), 0);
    assert_eq!(output.mix(8, &mut heard, 1.), 1);

    assert_eq!(stream.audio[0].push(6, 0, &[[1., 1.]; 8]), 0);
    assert_eq!(stream.audio[0].push(7, 5, &[[0.5, -0.25]; 3]), 3);
    assert_eq!(stream.audio[1].push(7, 0, &[[0.25, 1.]; 3]), 3);
    let result = recorder.finish(3).unwrap();
    assert_eq!(result.stats().stale_callbacks, 1);
    assert_eq!(stream.audio[0].push(7, 8, &[[0.5, 0.5]]), 0);
    let takes = &result.takes()[0].audio;
    assert!(takes.iter().all(|audio| audio.missing_frames == 0));
    assert_eq!(
        Audio::read(&takes[0].path).unwrap().frames,
        vec![[0.5, -0.25]; 3]
    );
    let (mono, channels) = Audio::read_with_channels(&takes[1].path).unwrap();
    assert_eq!(channels, 1);
    assert_eq!(mono.frames, vec![[0.25, 0.25]; 3]);
}

#[test]
fn queue_overrun_and_callback_gap_preserve_frame_clock() {
    let scratch = tempfile::tempdir().unwrap();
    let mut plan = config();
    plan.audio_queue_frames = 2;
    let (mut stream, recorder) = open(scratch.path(), plan).unwrap();
    assert_eq!(stream.audio[0].push(7, 0, &[[0.5, -0.5]; 130]), 2);
    assert_eq!(recorder.stats().dropped_audio_frames, 128);
    // A second route is unnecessary for a known 128-frame dropout and a timestamp gap.
    let received = recorder.finish(132).unwrap();
    let take = &received.takes()[0];
    assert_eq!(take.frame_count, 132);
    assert_eq!(take.audio[0].missing_frames, 130);
    assert_eq!(take.audio[0].gaps, vec![2..132]);
    let frames = Audio::read(&take.audio[0].path).unwrap().frames;
    assert_eq!(&frames[..2], &[[0.5, -0.5]; 2]);
    assert!(frames[2..].iter().all(|frame| *frame == [0.; 2]));
}

#[test]
fn explicit_stop_trims_the_overrun_tail_on_every_reopen() {
    let scratch = tempfile::tempdir().unwrap();
    let mut plan = config();
    plan.audio_queue_frames = 2;
    let (mut stream, recorder) = open(scratch.path(), plan).unwrap();
    let (accepted, operations) =
        count_heap_operations(|| stream.audio[0].push(7, 0, &[[0.25; 2]; 8]));
    assert_eq!((accepted, operations), (2, 0));
    let finished = recorder.finish(4).unwrap();
    let recovered = recover(finished.directory()).unwrap();
    for recording in [finished, recovered] {
        assert!(!recording.interrupted());
        assert_eq!(recording.stats().dropped_audio_frames, 6);
        let take = &recording.takes()[0];
        assert_eq!((take.frame_count, take.audio[0].missing_frames), (4, 2));
        assert_eq!(
            Audio::read(&take.audio[0].path).unwrap().frames,
            [[0.25; 2], [0.25; 2], [0.; 2], [0.; 2]]
        );
    }
}

fn volume_checkpoint(
    source: &ProjectSession,
    track: usize,
    beat: f64,
    value: f64,
) -> ndms_session::ParameterCheckpoint {
    let writes = vec![(
        Command::SetVolume {
            track: source.track_id(track).unwrap(),
            value,
        },
        vec![ndms_session::AutomationBreakpoint {
            beat,
            value,
            curve: 0.,
        }],
    )];
    source
        .command_snapshot()
        .checkpoint_parameters(&[(0, writes)].into())
        .unwrap()
}

#[test]
fn interrupted_stalled_writer_keeps_the_overrun_tail_midi_and_parameters() {
    use ndms_recording::{RecordingSpan, open_rolling};

    let scratch = tempfile::tempdir().unwrap();
    let original = scratch.path().join("original.nota");
    let draft = session(&[TrackKind::Audio, TrackKind::Instrument]);
    let source = ProjectSession::new(ndms_storage::save_as(draft.document(), &original).unwrap());
    let before = source.document().manifest().clone();
    let mut plan = config();
    plan.sample_rate = 100;
    plan.audio_queue_frames = 2;
    plan.audio[0].source = Source::Physical {
        input_frames: 2,
        output_frames: 1,
    };
    plan.midi.push(MidiRoute {
        track: 1,
        mode: MidiMode::Overdub,
    });
    // Keep the writer at its placement gate until after Drop. No queue can drain yet.
    let (release, blocked) = mpsc::channel();
    let (mut stream, recorder) = open_rolling(scratch.path(), plan, None, move || {
        Some(Ok(blocked.recv_timeout(Duration::from_secs(10)).unwrap()))
    })
    .unwrap();
    let directory = recorder.directory().to_owned();
    assert_eq!(stream.audio[0].push(7, 13, &[[0.25, -0.5]; 8]), 2);
    let notes = [midi(0, 1, on(1, 51)), midi(3, 1, off(1, 51))];
    assert_eq!(stream.midi.push(7, 10, &notes), 2);
    let checkpoint = volume_checkpoint(&source, 1, 0.3, 0.25);
    recorder.checkpoint_parameters(&checkpoint).unwrap();
    drop(recorder);
    assert_eq!(stream.midi.push(7, 14, &notes), 0);
    assert_eq!(stream.audio[0].push(7, 21, &[[1.; 2]]), 0);
    assert!(matches!(
        recover(&directory),
        Err(RecordingError::Io { path, source })
            if path == directory.join("lock") && source.kind() == std::io::ErrorKind::WouldBlock
    ));
    release
        .send(RecordingSpan {
            start: 10,
            punch_in: None,
            punch_out: None,
            loop_frames: None,
            project_loop: None,
        })
        .unwrap();
    let first = journal::recover_after_drop(&directory).unwrap();
    let second = recover(&directory).unwrap();
    for recording in [&first, &second] {
        assert!(recording.interrupted());
        let take = &recording.takes()[0];
        assert_eq!((take.start_frame, take.frame_count), (10, 8));
        assert_eq!(recording.stats().dropped_audio_frames, 6);
        assert_eq!(take.audio[0].missing_frames, 6);
        let frames = Audio::read(&take.audio[0].path).unwrap().frames;
        assert_eq!(frames[..2], [[0.25, -0.5]; 2]);
        assert_eq!(frames[2..], [[0.; 2]; 6]);
    }
    let mut reopened = ProjectSession::new(source.document().clone());
    let stamp = reopened.stamp();
    let path = scratch.path().join("after-drop.nota");
    let (saved, pass) = second.save_for_adoption(&reopened, stamp, &path).unwrap();
    let document = ProjectDocument::open(&path).unwrap();
    let tracks = &document.manifest()["tracks"];
    assert_eq!(tracks[0]["audioClips"][0]["lengthFrames"], 8);
    assert_eq!(tracks[1]["midiClips"][0]["notes"][0]["pitch"], 51);
    assert_eq!(
        tracks[1]["automation"][0]["points"],
        json!([{"beat": 0.3, "value": 1.0}, {"beat": 0.3, "value": 0.25}])
    );
    let applied = reopened.adopt_recorded_pass(stamp, saved, &pass).unwrap();
    let undone = reopened.undo(applied).unwrap();
    assert_eq!(reopened.document().manifest(), &before);
    reopened.redo(undone).unwrap();
    assert_eq!(reopened.document().manifest(), document.manifest());
    assert_eq!(
        ProjectDocument::open(&original).unwrap().manifest(),
        &before
    );
}

#[test]
fn interrupted_parameter_checkpoint_survives_without_a_media_frame() {
    let scratch = tempfile::tempdir().unwrap();
    let mut source = session(&[TrackKind::Instrument]);
    let stamp = source.stamp();
    let checkpoint = volume_checkpoint(&source, 0, 1., 0.5);
    let mut plan = config();
    plan.audio.clear();
    plan.midi.push(MidiRoute {
        track: 0,
        mode: MidiMode::Overdub,
    });
    let (_, recorder) = open(scratch.path(), plan.clone()).unwrap();
    recorder.checkpoint_parameters(&checkpoint).unwrap();
    let canceled = recorder.finish(0).unwrap();
    assert!(matches!(
        canceled.prepare_for_adoption(&source, stamp),
        Err(RecordingError::Empty)
    ));

    let (_, recorder) = open(scratch.path(), plan).unwrap();
    recorder.checkpoint_parameters(&checkpoint).unwrap();
    let directory = recorder.directory().to_owned();
    drop(recorder);
    let interrupted = journal::recover_after_drop(&directory).unwrap();
    let (saved, pass) = interrupted
        .save_for_adoption(&source, stamp, &scratch.path().join("volume.nota"))
        .unwrap();
    let track = &saved.manifest()["tracks"][0];
    assert_eq!(track["midiClips"], json!([]));
    assert_eq!(
        track["automation"][0]["points"][1],
        json!({"beat":1., "value":0.5})
    );
    let applied = source
        .adopt_recorded_pass(stamp, saved.clone(), &pass)
        .unwrap();
    let undone = source.undo(applied).unwrap();
    assert_eq!(
        source.document().manifest()["tracks"][0]["automation"],
        json!([])
    );
    source.redo(undone).unwrap();
    assert_eq!(source.document().manifest(), saved.manifest());
}

#[test]
fn loop_takes_commit_reopen_reselect_and_retry_without_touching_source() {
    let scratch = tempfile::tempdir().unwrap();
    let mut plan = config();
    plan.loop_frames = Some(3);
    let (mut stream, recorder) = open(scratch.path(), plan).unwrap();
    let input = [[0.25, -0.25]; 3]
        .into_iter()
        .chain([[0.5, -0.5]; 3])
        .chain([[0.75, -0.75]; 3])
        .collect::<Vec<_>>();
    assert_eq!(stream.audio[0].push(7, 0, &input), 9);
    let mut recording = recorder.finish(9).unwrap();
    assert_eq!(recording.takes().len(), 3);
    assert_eq!(recording.selected_take(), Some(2));
    recording.select_take(1).unwrap();

    let source = session(&[TrackKind::Audio]);
    let path = scratch.path().join("takes.nota");
    let saved = recording.commit(&source, source.stamp(), &path).unwrap();
    let track = &saved.manifest()["tracks"][0];
    assert_eq!(track["takes"].as_array().unwrap().len(), 3);
    let active = &track["audioClips"][0];
    assert_eq!(active["takeId"], track["takes"][1]["id"]);
    let asset = saved
        .resolve_sample(active["sample"].as_str().unwrap())
        .unwrap();
    assert_eq!(Audio::read(&asset).unwrap().frames, vec![[0.5, -0.5]; 3]);
    assert!(recording.commit(&source, source.stamp(), &path).is_err());
    let reopened = ProjectDocument::open(&path).unwrap();
    let mut manifest = reopened.manifest().clone();
    let take = &mut manifest["tracks"][0]["takes"][0];
    take["sourceOffsetFrames"] = json!(1);
    take["lengthFrames"] = json!(2);
    let partial = reopened.with_manifest(manifest).unwrap();
    let take_id = partial.manifest()["tracks"][0]["takes"][0]["id"]
        .as_i64()
        .unwrap() as i32;
    let selection = select_saved_audio_take(&partial, 0, take_id).unwrap();
    let revised =
        ndms_storage::save_as(&selection, &scratch.path().join("selection.nota")).unwrap();
    let clip = &revised.manifest()["tracks"][0]["audioClips"][0];
    assert!((clip["startBeat"].as_f64().unwrap() - 1.0 / 24_000.0).abs() < 1e-12);
    assert_eq!(clip["sourceOffsetFrames"], 1);
    assert_eq!(clip["lengthFrames"], 2);
    assert_eq!(
        reopened.manifest()["tracks"][0]["audioClips"][0]["startBeat"],
        0.
    );
    assert_eq!(
        reopened.manifest()["tracks"][0]["audioClips"][0]["lengthFrames"],
        3
    );
    let sample = clip["sample"].as_str().unwrap();
    assert_eq!(
        Audio::read(&revised.resolve_sample(sample).unwrap())
            .unwrap()
            .frames,
        vec![[0.25, -0.25]; 3]
    );

    assert!(recording.discard_latest_take());
    assert_eq!(recording.takes().len(), 2);
    assert_eq!(recording.selected_take(), Some(1));
    assert_eq!(
        source.document().manifest()["tracks"][0]["audioClips"],
        json!([])
    );
    assert_eq!(
        ProjectDocument::open(&path).unwrap().manifest(),
        reopened.manifest()
    );
}

#[test]
fn count_in_stop_and_exact_punch_exclude_early_and_late_input() {
    let scratch = tempfile::tempdir().unwrap();
    let mut plan = config();
    plan.punch_in = Some(4);
    plan.punch_out = Some(8);
    let (mut stream, recorder) = open(scratch.path(), plan.clone()).unwrap();
    assert_eq!(stream.audio[0].push(7, 0, &[[1., 1.]; 3]), 0);
    assert!(recorder.finish(3).unwrap().takes().is_empty());

    let (mut stream, recorder) = open(scratch.path(), plan).unwrap();
    let input = (0..10).map(|n| [n as f32 / 10.; 2]).collect::<Vec<_>>();
    assert_eq!(stream.audio[0].push(7, 0, &input), 4);
    let recording = recorder.finish(10).unwrap();
    let take = &recording.takes()[0];
    assert_eq!((take.start_frame, take.frame_count), (4, 4));
    assert_eq!(
        Audio::read(&take.audio[0].path).unwrap().frames,
        input[4..8]
    );
}

#[test]
fn finish_drains_admitted_frames_when_input_races_stop() {
    let scratch = tempfile::tempdir().unwrap();
    let count = 131_072;
    let mut plan = config();
    plan.audio_queue_frames = count;
    let (mut stream, recorder) = open(scratch.path(), plan).unwrap();
    let (admitted, ready) = mpsc::sync_channel(0);
    let producer = thread::spawn(move || {
        stream.audio[0].push_frames(7, 0, count, |index| {
            if index == 0 {
                admitted.send(()).unwrap();
            }
            [0.25; 2]
        })
    });
    ready.recv().unwrap();
    let result = recorder.finish(count as u64).unwrap();
    assert_eq!(producer.join().unwrap(), count);
    let audio = &result.takes()[0].audio[0];
    assert_eq!(audio.missing_frames, 0);
    assert_eq!(
        Audio::read(&audio.path).unwrap().frames,
        vec![[0.25; 2]; count]
    );
}

#[test]
fn interrupted_count_in_recovers_released_pickups_only_after_callback_acknowledgement() {
    use ndms_midi::{MidiEvent, MidiEventKind};
    use ndms_recording::{MidiMode, MidiRoute};
    use ndms_session::ProjectSession;

    let scratch = tempfile::tempdir().unwrap();
    let session = ProjectSession::new(
        ProjectDocument::new()
            .with_manifest(serde_json::json!({
                "formatVersion": 39, "transport": {"bpm": 120},
                "tracks": [{"type": 1}]
            }))
            .unwrap(),
    );
    let stamp = session.stamp();
    for completed in [false, true] {
        let mut plan = config();
        plan.generation = stamp.generation;
        plan.start_frame = 96_000;
        plan.audio.clear();
        plan.midi.push(MidiRoute {
            track: 0,
            mode: MidiMode::Overdub,
        });
        let (mut stream, mut recorder) = open(scratch.path(), plan).unwrap();
        for (before, kind) in [
            (
                12_000,
                MidiEventKind::NoteOn {
                    note_id: 0,
                    pitch: 60,
                    velocity: 0.8,
                },
            ),
            (
                6_000,
                MidiEventKind::NoteOff {
                    note_id: 0,
                    pitch: 60,
                    velocity: 0,
                },
            ),
        ] {
            assert_eq!(
                stream.midi.push_pickup(
                    stamp.generation,
                    before,
                    &[MidiEvent {
                        track: 0,
                        frame_offset: 0,
                        role: 0,
                        channel: 0,
                        kind,
                    }]
                ),
                1
            );
        }
        if completed {
            recorder.complete_count_in().unwrap();
        }
        let directory = recorder.directory().to_owned();
        drop(recorder);
        let recovered = journal::recover_after_drop(&directory).unwrap();
        assert!(recovered.interrupted());
        assert_eq!(recovered.takes().len(), usize::from(completed));
        if completed {
            let (project, _) = recovered.prepare_for_adoption(&session, stamp).unwrap();
            let clip = &project.manifest()["tracks"][0]["midiClips"][0];
            assert_eq!(clip["startBeat"], 3.5);
            assert_eq!(clip["notes"][0]["length"], 0.25);
        }
    }
}

#[test]
fn interrupted_take_recovers_complete_audio_without_overwriting_a_bundle() {
    let scratch = tempfile::tempdir().unwrap();
    let (mut stream, recorder) = open(scratch.path(), config()).unwrap();
    assert_eq!(stream.audio[0].push(7, 0, &[[0.75; 2]; 8]), 8);
    let directory = recorder.directory().to_owned();
    assert!(matches!(
        recover(&directory),
        Err(RecordingError::Io { path, source })
            if path == directory.join("lock") && source.kind() == std::io::ErrorKind::WouldBlock
    ));
    drop(recorder);
    let recording = journal::recover_after_drop(&directory).unwrap();
    assert!(recording.interrupted());
    assert_eq!(recording.takes()[0].frame_count, 8);
    assert_eq!(
        Audio::read(&recording.takes()[0].audio[0].path)
            .unwrap()
            .frames,
        vec![[0.75; 2]; 8]
    );
}

#[test]
fn failed_recovery_reports_the_missing_file_and_releases_its_lock() {
    let scratch = tempfile::tempdir().unwrap();
    let (mut stream, recorder) = open(scratch.path(), config()).unwrap();
    assert_eq!(stream.audio[0].push(7, 0, &[[0.5; 2]]), 1);
    let stopped = recorder.finish(1).unwrap();
    let directory = stopped.directory();
    let events = directory.join("events.jsonl");
    let temporary = scratch.path().join("held-events");
    std::fs::rename(&events, &temporary).unwrap();
    assert!(matches!(
        recover(directory),
        Err(RecordingError::Io { path, source })
            if path == events && source.kind() == std::io::ErrorKind::NotFound
    ));
    std::fs::rename(temporary, events).unwrap();
    let recovered = recover(directory).unwrap();
    let audio = &recovered.takes()[0].audio[0];
    assert_eq!(Audio::read(&audio.path).unwrap().frames, [[0.5; 2]]);
}

#[test]
fn midi_replace_keeps_base_notes_and_last_pass_overdub_keeps_both() {
    let scratch = tempfile::tempdir().unwrap();
    let base = session(&[TrackKind::Audio, TrackKind::Instrument]);
    let mut manifest = base.document().manifest().clone();
    manifest["tracks"][1]["midiClips"] = json!([{
        "startBeat": 0, "lengthBeats": 0.01, "notes": [{"pitch": 36, "start": 0, "length": 0.001}]
    }]);
    let source = ProjectSession::new(base.document().with_manifest(manifest).unwrap());

    for (mode, pitches) in [
        (MidiMode::Overdub, vec![36, 48, 51]),
        (MidiMode::Replace, vec![36, 51]),
    ] {
        let mut plan = config();
        plan.loop_frames = Some(128);
        plan.midi.push(MidiRoute { track: 1, mode });
        let (mut stream, recorder) = open(scratch.path(), plan).unwrap();
        assert_eq!(stream.audio[0].push(7, 0, &[[0.125; 2]; 256]), 256);
        let events = [
            midi(20, 1, on(1, 48)),
            midi(44, 1, off(1, 48)),
            midi(140, 1, on(2, 51)),
            midi(
                150,
                1,
                MidiEventKind::ControlChange {
                    controller: 64,
                    value: 127,
                },
            ),
            midi(154, 1, MidiEventKind::ProgramChange { program: 2 }),
        ];
        assert_eq!(stream.midi.push(7, 0, &events), 5);
        let result = recorder.finish(256).unwrap();
        let destination = scratch.path().join(format!("{mode:?}.nota"));
        result
            .commit(&source, source.stamp(), &destination)
            .unwrap();
        let saved = ProjectDocument::open(&destination).unwrap();
        let clip = &saved.manifest()["tracks"][1]["midiClips"][0];
        let actual: Vec<_> = clip["notes"]
            .as_array()
            .unwrap()
            .iter()
            .map(|note| note["pitch"].as_u64().unwrap())
            .collect();
        assert_eq!(actual, pitches);
        let note = clip["notes"].as_array().unwrap().last().unwrap();
        let tempo = TempoMap::from_manifest(saved.manifest()).unwrap();
        assert_eq!(
            tempo.beat_to_frame(
                note["start"].as_f64().unwrap() + note["length"].as_f64().unwrap(),
                48_000
            ),
            128
        );
        let timeline = MidiTimeline::prepare(&saved, &tempo, 48_000).unwrap();
        let mut events = Vec::new();
        timeline.arrangement_events(0, 256, |event| events.push(event));
        assert!(events.iter().any(|event| event.frame_offset == 12
            && matches!(event.kind, MidiEventKind::NoteOn { pitch: 51, .. })));
        assert!(events.iter().any(|event| event.frame_offset == 128
            && matches!(event.kind, MidiEventKind::NoteOff { pitch: 51, .. })));
        assert!(events.iter().any(|event| event.frame_offset == 128
            && matches!(
                event.kind.with_wire_controller(),
                MidiEventKind::ControlChange {
                    controller: 64,
                    value: 0
                }
            )));
    }
}

#[test]
fn session_launches_materialize_distinct_arrangement_intervals() {
    let scratch = tempfile::tempdir().unwrap();
    let base = session(&[TrackKind::Instrument]);
    let mut manifest = base.document().manifest().clone();
    manifest["tracks"][0]["sessionSlots"] = json!([
        {"scene": 0, "lengthBeats": 0.02, "loop": true, "notes": [{"pitch": 36, "start": 0, "length": 0.005}]},
        {"scene": 1, "lengthBeats": 0.02, "loop": false, "notes": [{"pitch": 42, "start": 0, "length": 0.005}]}
    ]);
    let source = ProjectSession::new(base.document().with_manifest(manifest).unwrap());
    let mut plan = config();
    plan.audio.clear();
    plan.session_slots = true;
    let (mut stream, recorder) = open(scratch.path(), plan).unwrap();
    assert!(stream.session.change(7, 50, 0, Some(0)));
    assert!(stream.session.change(7, 250, 0, None));
    assert!(stream.session.change(7, 400, 0, Some(1)));
    let result = recorder.finish(500).unwrap();
    let bundle = result
        .commit(
            &source,
            source.stamp(),
            &scratch.path().join("launches.nota"),
        )
        .unwrap();
    let clips = bundle.manifest()["tracks"][0]["midiClips"]
        .as_array()
        .unwrap();
    assert_eq!(clips.len(), 2);
    let tempo = TempoMap::from_manifest(bundle.manifest()).unwrap();
    for (clip, (start, end)) in clips.iter().zip([(50, 250), (400, 500)]) {
        let beat = clip["startBeat"].as_f64().unwrap();
        assert_eq!(tempo.beat_to_frame(beat, 48_000), start);
        assert_eq!(
            tempo.beat_to_frame(beat + clip["lengthBeats"].as_f64().unwrap(), 48_000),
            end
        );
    }
}

#[test]
fn audio_that_no_input_reached_leaves_its_track_alone() {
    let scratch = tempfile::tempdir().unwrap();
    let mut plan = config();
    plan.audio.push(AudioRoute {
        track: 2,
        ..plan.audio[0]
    });
    let (mut stream, recorder) = open(scratch.path(), plan.clone()).unwrap();
    assert_eq!(stream.audio[0].push(7, 0, &[[0.25; 2]; 480]), 480);
    let mut take = recorder.finish(480).unwrap();
    assert_eq!(take.leave_out_unheard_audio(), [2]);
    assert_eq!(take.takes()[0].audio.len(), 1);
    assert_eq!(take.takes()[0].audio[0].track, plan.audio[0].track);
    assert!(take.leave_out_unheard_audio().is_empty());

    // Nothing else was recorded, so the take is left as it is.
    let (_stream, recorder) = open(scratch.path(), plan).unwrap();
    let mut silent = recorder.finish(480).unwrap();
    assert!(silent.leave_out_unheard_audio().is_empty());
    assert_eq!(silent.takes()[0].audio.len(), 2);
}

#[test]
fn lost_session_transition_keeps_the_inputs_and_excludes_unreliable_overwrites() {
    let scratch = tempfile::tempdir().unwrap();
    let source = ProjectSession::new(
        ProjectDocument::new()
            .with_manifest(json!({
                "formatVersion":39, "sceneCount":1,
                "tracks":[{"type":0},{"type":1,"sessionSlots":[
                    {"scene":0,"lengthBeats":1,"notes":[{"pitch":70,"start":0,"length":1}]}
                ]}]
            }))
            .unwrap(),
    );
    let mut plan = config();
    plan.session_slots = true;
    let (mut stream, recorder) = open(scratch.path(), plan).unwrap();
    assert!(stream.session.change(7, 0, 1, Some(0)));
    assert_eq!(stream.audio[0].push(7, 0, &[[0.25; 2]; 480]), 480);
    stream.session.invalidate();
    let result = recorder.finish(480).unwrap();
    let recovered = recover(result.directory()).unwrap();
    for take in [result, recovered] {
        assert_eq!(take.stats().dropped_session_events, 1);
        let (document, _) = take.prepare_for_adoption(&source, source.stamp()).unwrap();
        assert_eq!(
            document.manifest()["tracks"][0]["audioClips"][0]["lengthFrames"],
            480
        );
        assert!(document.manifest()["tracks"][1]["midiClips"].is_null());
    }
}

#[test]
fn mixed_session_tempo_loss_preserves_audio_and_midi_on_stop_and_recovery() {
    let scratch = tempfile::tempdir().unwrap();
    let base = session(&[
        TrackKind::Audio,
        TrackKind::Instrument,
        TrackKind::Instrument,
    ]);
    let mut manifest = base.document().manifest().clone();
    manifest["transport"]["bpm"] = json!(100);
    manifest["sceneCount"] = json!(1);
    manifest["tracks"][2]["sessionSlots"] = json!([
        {"scene":0,"lengthBeats":1,"notes":[{"pitch":70,"start":0,"length":1}]}
    ]);
    let source = ProjectSession::new(base.document().with_manifest(manifest).unwrap());
    let mut plan = config();
    plan.session_slots = true;
    plan.midi.push(MidiRoute {
        track: 1,
        mode: MidiMode::Overdub,
    });
    for lost in [false, true] {
        let (mut stream, recorder) = open(scratch.path(), plan.clone()).unwrap();
        assert!(stream.session.tempo(7, 0, 0.0, 120.0, true));
        assert!(stream.session.change(7, 0, 2, Some(0)));
        let audio = [[0.25; 2]; 128];
        assert_eq!(stream.audio[0].push(7, 0, &audio), audio.len());
        if lost {
            stream.session.invalidate();
        }
        assert!(stream.session.tempo(7, 56_000, 2.0, 110.0, false));
        assert_eq!(
            stream.midi.push(
                7,
                0,
                &[midi(57_000, 1, on(1, 60)), midi(58_000, 1, off(1, 60))]
            ),
            2
        );
        let take = recorder.finish(58_001).unwrap();
        if !lost {
            assert!(matches!(
                take.prepare_for_adoption(&source, source.stamp()),
                Err(RecordingError::Data("inconsistent Session tempo anchors"))
            ));
            continue;
        }
        let journal = take.directory().to_owned();
        let stopped = recover(&journal).unwrap();
        std::fs::remove_file(journal.join("stop.json")).unwrap();
        let interrupted = recover(&journal).unwrap();
        for (name, take, was_interrupted) in [
            ("live", take, false),
            ("stopped", stopped, false),
            ("interrupted", interrupted, true),
        ] {
            assert_eq!(take.interrupted(), was_interrupted);
            assert_eq!(take.stats().dropped_session_events, 1);
            let path = scratch.path().join(format!("tempo-loss-{name}.nota"));
            take.commit(&source, source.stamp(), &path).unwrap();
            let saved = ProjectDocument::open(&path).unwrap();
            let manifest = saved.manifest();
            let tempo = TempoMap::from_manifest(manifest).unwrap();
            assert_eq!(tempo.bpm_at(2.0), 120.0);
            let tracks = &manifest["tracks"];
            let samples = saved_audio(&saved, &tracks[0]["audioClips"][0]);
            assert_eq!(&samples[..audio.len()], &audio);
            let midi = &tracks[1]["midiClips"][0];
            let beat =
                midi["startBeat"].as_f64().unwrap() + midi["notes"][0]["start"].as_f64().unwrap();
            assert!((beat - 2.375).abs() < 1e-9);
            assert_eq!(midi["notes"][0]["pitch"], 60);
            assert!(tracks[2]["midiClips"].as_array().is_none_or(Vec::is_empty));
        }
    }
}

#[test]
fn event_loss_and_stale_session_revision_fail_before_bundle_publication() {
    let scratch = tempfile::tempdir().unwrap();
    let mut source = session(&[TrackKind::Audio, TrackKind::Instrument]);
    let mut plan = config();
    plan.midi.push(MidiRoute {
        track: 1,
        mode: MidiMode::Overdub,
    });
    plan.event_queue_capacity = 1;
    let (mut stream, recorder) = open(scratch.path(), plan).unwrap();
    // Invalid MIDI data forces an explicit loss regardless of writer scheduling.
    assert_eq!(stream.midi.push(7, 0, &[midi(4, 1, on(1, 254))]), 0);
    assert!(matches!(
        recorder.finish(6),
        Err(RecordingError::EventLoss(_))
    ));

    let (mut stream, recorder) = open(scratch.path(), config()).unwrap();
    assert_eq!(stream.audio[0].push(7, 0, &[[0.25; 2]; 4]), 4);
    let result = recorder.finish(4).unwrap();
    let stale = source.stamp();
    let track = source.track_id(0).unwrap();
    source
        .apply(stale, &[Command::SetVolume { track, value: 0.7 }])
        .unwrap();
    let destination = scratch.path().join("stale.nota");
    assert!(matches!(
        result.commit(&source, stale, &destination),
        Err(RecordingError::Session(_))
    ));
    assert!(!destination.exists());
}

#[cfg(unix)]
#[test]
fn spool_write_limit_preserves_an_already_committed_bundle() {
    const CHILD: &str = "NDMS_RECORDING_FILE_LIMIT_CHILD";
    if std::env::var_os(CHILD).is_none() {
        let executable = std::env::current_exe().unwrap();
        let child = std::process::Command::new("sh")
            .args([
                "-c",
                "trap '' XFSZ; ulimit -f 32 && exec \"$@\"",
                "ndms-test",
            ])
            .arg(executable)
            .args([
                "--exact",
                "spool_write_limit_preserves_an_already_committed_bundle",
                "--nocapture",
            ])
            .env(CHILD, "1")
            .output()
            .unwrap();
        assert!(
            child.status.success(),
            "{}\n{}",
            String::from_utf8_lossy(&child.stdout),
            String::from_utf8_lossy(&child.stderr)
        );
        return;
    }

    let scratch = tempfile::tempdir().unwrap();
    let source = session(&[TrackKind::Audio]);
    let path = scratch.path().join("prior.nota");
    let (mut stream, recorder) = open(scratch.path(), config()).unwrap();
    assert_eq!(stream.audio[0].push(7, 0, &[[0.5, -0.5]; 4]), 4);
    let first = recorder.finish(4).unwrap();
    first.commit(&source, source.stamp(), &path).unwrap();
    let before = ProjectDocument::open(&path).unwrap();

    let mut plan = config();
    plan.audio_queue_frames = 16_384;
    let (mut stream, recorder) = open(scratch.path(), plan).unwrap();
    assert_eq!(
        stream.audio[0].push_frames(7, 0, 16_384, |_| [0.25, -0.25]),
        16_384
    );
    assert!(!recorder.flush());
    assert!(matches!(
        recorder.finish(16_384),
        Err(RecordingError::Io { .. })
    ));
    assert_eq!(
        ProjectDocument::open(&path).unwrap().manifest(),
        before.manifest()
    );
    let sample = before.manifest()["tracks"][0]["audioClips"][0]["sample"]
        .as_str()
        .unwrap();
    assert_eq!(
        Audio::read(&before.resolve_sample(sample).unwrap())
            .unwrap()
            .frames,
        vec![[0.5, -0.5]; 4]
    );
}

#[test]
fn stop_frontier_waits_for_each_calibrated_route_and_exports_the_tail() {
    let scratch = tempfile::tempdir().unwrap();
    let mut plan = config();
    plan.start_frame = 100;
    plan.punch_in = Some(120);
    plan.punch_out = Some(128);
    plan.audio[0].source = Source::Physical {
        input_frames: 5,
        output_frames: 7,
    };
    plan.audio.push(AudioRoute {
        track: 1,
        channels: 2,
        source: Source::Internal,
    });
    let (mut stream, recorder) = open(scratch.path(), plan).unwrap();
    assert!(recorder.audio_frames_ready(120));
    assert_eq!(stream.audio[0].push(7, 126, &[[0.25; 2]; 12]), 6);
    assert_eq!(stream.audio[1].push(7, 120, &[[0.5; 2]; 8]), 8);
    assert!(!recorder.audio_frames_ready(128));
    assert_eq!(stream.audio[0].push(8, 138, &[[1.; 2]; 4]), 0);
    assert!(!recorder.audio_frames_ready(128));
    assert_eq!(stream.audio[0].push(7, 138, &[[0.75; 2]; 4]), 2);
    assert!(recorder.audio_frames_ready(300));
    let finished = recorder.finish(128).unwrap();
    let take = &finished.takes()[0];
    assert_eq!(take.frame_count, 8);
    assert_eq!(take.audio[0].missing_frames, 0);
    let frames = Audio::read(&take.audio[0].path).unwrap().frames;
    assert_eq!(&frames[..6], &[[0.25; 2]; 6]);
    assert_eq!(&frames[6..], &[[0.75; 2]; 2]);
    assert_eq!(
        Audio::read(&take.audio[1].path).unwrap().frames,
        vec![[0.5; 2]; 8]
    );
}

#[test]
fn recovery_retains_streamed_gaps_across_multiple_reopens() {
    let scratch = tempfile::tempdir().unwrap();
    let mut plan = config();
    plan.audio.push(AudioRoute {
        track: 1,
        channels: 1,
        source: Source::Internal,
    });
    let (mut stream, recorder) = open(scratch.path(), plan).unwrap();
    assert_eq!(stream.audio[0].push(7, 0, &[[0.25; 2]; 3]), 3);
    assert_eq!(stream.audio[0].push(7, 9, &[[0.75; 2]; 2]), 2);
    assert_eq!(stream.audio[1].push(7, 0, &[[0.5; 2]; 5]), 5);
    let journal = recorder.directory().to_owned();
    drop(recorder);
    let first = journal::recover_after_drop(&journal).unwrap();
    let second = recover(&journal).unwrap();
    for recording in [first, second] {
        let take = &recording.takes()[0];
        assert_eq!(take.frame_count, 11);
        assert_eq!(take.audio[0].missing_frames, 6);
        assert_eq!(take.audio[1].missing_frames, 6);
        let audio = Audio::read(&take.audio[0].path).unwrap();
        assert_eq!(audio.frames[..3], [[0.25; 2]; 3]);
        assert_eq!(audio.frames[3..9], [[0.; 2]; 6]);
        assert_eq!(audio.frames[9..], [[0.75; 2]; 2]);
        let mono = Audio::read(&take.audio[1].path).unwrap();
        assert_eq!(mono.frames[..5], [[0.5; 2]; 5]);
        assert_eq!(mono.frames[5..], [[0.; 2]; 6]);
    }
}

#[test]
fn interrupted_stereo_frame_does_not_leak_into_a_recovered_gap() {
    let scratch = tempfile::tempdir().unwrap();
    let mut plan = config();
    plan.audio.push(AudioRoute {
        track: 1,
        channels: 1,
        source: Source::Internal,
    });
    let (mut stream, recorder) = open(scratch.path(), plan).unwrap();
    assert_eq!(stream.audio[0].push(7, 0, &[[0.125, -0.25]; 2]), 2);
    assert_eq!(stream.audio[0].push(7, 2, &[[0.875; 2]]), 1);
    assert_eq!(stream.audio[1].push(7, 0, &[[0.5; 2]; 4]), 4);
    let directory = recorder.directory().to_owned();
    let take = recorder.finish(4).unwrap();
    let stereo = &take.takes()[0].audio[0].path;
    // Model an exit after only the left sample reached disk. The second
    // lane still establishes the full length of the interrupted take.
    std::fs::remove_file(directory.join("stop.json")).unwrap();
    std::fs::OpenOptions::new()
        .write(true)
        .open(stereo)
        .unwrap()
        .set_len(44 + 2 * 8 + 4)
        .unwrap();
    std::fs::write(stereo.with_extension("gaps"), [0_u8; 7]).unwrap();
    for _ in 0..2 {
        let restored = recover(&directory).unwrap();
        let take = &restored.takes()[0];
        assert_eq!(take.audio[0].missing_frames, 2);
        assert_eq!(take.audio[0].gaps, vec![2..4]);
        assert_eq!(take.audio[1].missing_frames, 0);
        assert!(take.audio[1].gaps.is_empty());
        let frames = Audio::read(&take.audio[0].path).unwrap().frames;
        assert_eq!(frames[..2], [[0.125, -0.25]; 2]);
        assert_eq!(frames[2..], [[0.; 2]; 2]);
    }
}

#[test]
fn legacy_raw_journal_remains_recoverable() {
    let scratch = tempfile::tempdir().unwrap();
    std::fs::write(
        scratch.path().join("config.json"),
        serde_json::to_vec(&config()).unwrap(),
    )
    .unwrap();
    std::fs::write(scratch.path().join("lock"), []).unwrap();
    std::fs::write(scratch.path().join("events.jsonl"), []).unwrap();
    let mut raw = Vec::new();
    for frame in [0u64, 3] {
        raw.extend(frame.to_le_bytes());
        raw.extend(0.25f32.to_le_bytes());
        raw.extend((-0.25f32).to_le_bytes());
    }
    std::fs::write(scratch.path().join("audio-0.raw"), raw).unwrap();
    let take = recover(scratch.path()).unwrap();
    assert_eq!(take.takes()[0].audio[0].missing_frames, 2);
    assert_eq!(take.takes()[0].audio[0].gaps, vec![1..3]);
    assert_eq!(
        Audio::read(&take.takes()[0].audio[0].path).unwrap().frames,
        vec![[0.25, -0.25], [0.; 2], [0.; 2], [0.25, -0.25]]
    );
}

#[test]
fn f0700_loop_preview_carries_expression_and_replaces_a_controller_only_lane_with_the_take() {
    use ndms_midi::{ExpressionDimension, MidiEventKind::*};
    let scratch = tempfile::tempdir().unwrap();
    let source = session(&[TrackKind::Instrument, TrackKind::Instrument]);
    let tempo = source.playback_tempo().unwrap();
    let mut plan = config();
    plan.audio.clear();
    plan.loop_frames = Some(24_000);
    plan.project_loop = Some(ndms_recording::ProjectLoop {
        start_frame: 0,
        audio_first_frame: 0,
    });
    plan.midi = (0..2)
        .map(|track| MidiRoute {
            track,
            mode: MidiMode::Replace,
        })
        .collect();
    let (mut stream, recorder) =
        ndms_recording::open_arrangement_with_midi_previews(scratch.path(), plan, None, None)
            .unwrap();
    let snapshot = |now, ready: fn(&serde_json::Value) -> bool| {
        let deadline = std::time::Instant::now() + Duration::from_secs(3);
        loop {
            if let Some(replay) = recorder.midi_replay(now) {
                let candidate = replay.prepare(source.document(), &tempo, 48_000).unwrap();
                if ready(&candidate.manifest()["tracks"]) {
                    return candidate;
                }
            }
            assert!(std::time::Instant::now() < deadline);
            thread::sleep(Duration::from_millis(2));
        }
    };
    let cc = midi(
        3_000,
        1,
        ControlChange {
            controller: 74,
            value: 127,
        },
    );
    assert_eq!(stream.midi.push(7, 0, &[cc]), 1);
    let controls = snapshot(12_000, |tracks| {
        tracks[1]["midiClips"][0]["controllers"][0]["ctl"] == 74
    });
    assert!(
        controls.manifest()["tracks"][1]["midiClips"][0]["notes"]
            .as_array()
            .unwrap()
            .is_empty()
    );
    let events = [
        midi(18_000, 0, on(123, 60)),
        midi(
            21_000,
            0,
            Expression {
                note_id: 123,
                pitch: 60,
                dimension: ExpressionDimension::Pressure,
                value: 0.75,
            },
        ),
        midi(30_000, 0, off(123, 60)),
    ];
    assert_eq!(stream.midi.push(7, 0, &events), 3);
    let sustained = snapshot(42_000, |tracks| {
        tracks[0]["midiClips"][0]["notes"][1]["pitch"] == 60
    });
    let notes = &sustained.manifest()["tracks"][0]["midiClips"][0]["notes"];
    assert_eq!(notes[0]["mpe"]["pressure"], json!([0.125, 0.75]));
    assert_eq!(notes[1]["mpe"]["pressure"], json!([0.0, 0.75]));
    assert_eq!(notes[1]["channel"], 3);
    assert_eq!(
        sustained.manifest()["tracks"][1]["midiClips"][0]["controllers"][0]["ctl"],
        74
    );
    assert_eq!(
        stream.midi.push(
            7,
            48_000,
            &[midi(6_000, 0, on(125, 62)), midi(12_000, 0, off(125, 62))]
        ),
        2
    );
    let replaced = snapshot(66_000, |tracks| {
        tracks[0]["midiClips"][0]["notes"][0]["pitch"] == 62
    });
    assert!(replaced.manifest()["tracks"][1]["midiClips"][0].is_null());
    let recording = recorder.finish(72_000).unwrap();
    let recovered = recover(recording.directory()).unwrap();
    let saved = recovered
        .commit(&source, source.stamp(), &scratch.path().join("loop.nota"))
        .unwrap();
    assert_eq!(
        saved.manifest()["tracks"][0]["midiClips"],
        replaced.manifest()["tracks"][0]["midiClips"]
    );
    assert!(saved.manifest()["tracks"][1]["midiClips"][0].is_null());
    assert!(source.document().manifest()["tracks"][0]["midiClips"][0].is_null());
}

#[test]
fn cc_only_loop_pass_preserves_notes_and_restores_authored_curve() {
    let scratch = tempfile::tempdir().unwrap();
    let base = session(&[TrackKind::Instrument]);
    let mut manifest = base.document().manifest().clone();
    let tempo = TempoMap::from_manifest(&manifest).unwrap();
    let beat = |frame| tempo.frame_to_beat(frame, 48_000);
    manifest["tracks"][0]["midiClips"] = json!([{
        "startBeat": 0, "lengthBeats": beat(4096),
        "notes": [{"pitch": 36, "start": 0.0, "length": beat(50)}],
        "controllers": [{"ctl": 1, "channel": 3,
            "beats": [0.0, beat(350), beat(900), beat(2500)],
            "values": [0.2, 0.6, 0.8, 0.4],
            "curves": [0.4, 0.0, 0.0, 0.0]}]
    }]);
    let mut source = ProjectSession::new(base.document().with_manifest(manifest).unwrap());
    let previous = source.document().manifest().clone();
    let stamp = source.stamp();
    let track_id = source.track_id(0).unwrap();
    let mut plan = config();
    plan.audio.clear();
    plan.loop_frames = Some(1024);
    plan.midi.push(MidiRoute {
        track: 0,
        mode: MidiMode::Replace,
    });
    let (mut stream, recorder) = open(scratch.path(), plan).unwrap();
    let events = [
        midi(50, 0, on(1, 48)),
        midi(120, 0, off(1, 48)),
        midi(
            1300,
            0,
            MidiEventKind::ControlChange {
                controller: 1,
                value: 127,
            },
        ),
    ];
    assert_eq!(stream.midi.push(7, 0, &events), 3);
    let recording = recorder.finish(1500).unwrap();
    let bundle_path = scratch.path().join("cc.nota");
    let saved = recording.commit(&source, stamp, &bundle_path).unwrap();
    let clip = &saved.manifest()["tracks"][0]["midiClips"][0];
    let notes = clip["notes"].as_array().unwrap();
    assert_eq!(
        notes
            .iter()
            .map(|note| note["pitch"].as_u64().unwrap())
            .collect::<Vec<_>>(),
        [36, 48]
    );
    let controller = &clip["controllers"][0];
    let points = controller["beats"]
        .as_array()
        .unwrap()
        .iter()
        .zip(controller["values"].as_array().unwrap())
        .map(|(b, value)| {
            (
                tempo.beat_to_frame(b.as_f64().unwrap(), 48_000),
                value.as_f64().unwrap(),
            )
        })
        .collect::<Vec<_>>();
    assert!(points.contains(&(276, 1.0)));
    assert!(!points.iter().any(|point| point.0 == 350));
    let restored = points.iter().find(|point| point.0 == 476).unwrap();
    assert!((restored.1 - (0.6 + 0.2 * 126. / 550.)).abs() < 1e-6);
    assert!(points.contains(&(900, 0.8)));
    assert!(points.contains(&(2500, 0.4)));
    // RecordingMidiFold.cpp:385: recorded notes store expression curves only, never a bendRoute.
    assert!(notes[1]["mpe"]["bendRoute"].is_null());

    let saved_stamp = source.commit_recorded_bundle(stamp, saved).unwrap();
    assert_eq!(source.track_id(0), Some(track_id));
    let undone = source.undo(saved_stamp).unwrap();
    assert_eq!(source.document().manifest()["tracks"], previous["tracks"]);
    source.redo(undone).unwrap();
    assert_eq!(
        source.document().manifest()["tracks"][0]["midiClips"][0]["notes"]
            .as_array()
            .unwrap()
            .len(),
        2
    );
}

#[test]
fn notes_held_through_a_loop_keep_the_continuation_and_expression() {
    let scratch = tempfile::tempdir().unwrap();
    let source = session(&[TrackKind::Instrument]);
    let tempo = TempoMap::from_manifest(source.document().manifest()).unwrap();
    let mut plan = config();
    plan.audio.clear();
    plan.loop_frames = Some(4096);
    plan.midi.push(MidiRoute {
        track: 0,
        mode: MidiMode::Overdub,
    });
    let (mut stream, recorder) = open(scratch.path(), plan).unwrap();
    assert_eq!(
        stream.midi.push(
            7,
            0,
            &[
                midi(3300, 0, on(1, 48)),
                midi(
                    4000,
                    0,
                    MidiEventKind::Expression {
                        note_id: 1,
                        pitch: 48,
                        dimension: ndms_midi::ExpressionDimension::Pressure,
                        value: 0.5
                    }
                ),
                midi(4050, 0, on(2, 52)),
                midi(4500, 0, off(1, 48)),
                midi(4600, 0, off(2, 52))
            ]
        ),
        5
    );
    let recording = recorder.finish(4800).unwrap();
    let saved = recording
        .commit(&source, source.stamp(), &scratch.path().join("held.nota"))
        .unwrap();
    let notes = saved.manifest()["tracks"][0]["midiClips"][0]["notes"]
        .as_array()
        .unwrap();
    assert_eq!(notes.len(), 3);
    let span = |note: &serde_json::Value| {
        let start = note["start"].as_f64().unwrap();
        (
            note["pitch"].as_u64().unwrap(),
            tempo.beat_to_frame(start, 48_000),
            tempo.beat_to_frame(start + note["length"].as_f64().unwrap(), 48_000),
        )
    };
    assert_eq!(
        notes.iter().map(span).collect::<Vec<_>>(),
        [(48, 3300, 4096), (48, 0, 404), (52, 0, 504)]
    );
    assert_eq!(notes[1]["mpe"]["pressure"], json!([0.0, 0.5]));
}

#[test]
fn a_note_that_ends_with_its_loop_pass_leaves_nothing_in_the_next() {
    let scratch = tempfile::tempdir().unwrap();
    let source = session(&[TrackKind::Instrument]);
    let tempo = TempoMap::from_manifest(source.document().manifest()).unwrap();
    let mut plan = config();
    plan.audio.clear();
    plan.loop_frames = Some(4096);
    plan.midi.push(MidiRoute {
        track: 0,
        mode: MidiMode::Overdub,
    });
    let (mut stream, recorder) = open(scratch.path(), plan).unwrap();
    // A track that plays a loop lets go of its notes on the first frame after the wrap.
    // The second key goes down so late that only the next pass can hold its note.
    let events = [
        midi(3300, 0, on(1, 48)),
        midi(4090, 0, on(2, 52)),
        midi(4096, 0, off(1, 48)),
        midi(4096, 0, off(2, 52)),
    ];
    assert_eq!(stream.midi.push(7, 0, &events), 4);
    let recording = recorder.finish(4800).unwrap();
    let saved = recording
        .commit(&source, source.stamp(), &scratch.path().join("ended.nota"))
        .unwrap();
    let notes = saved.manifest()["tracks"][0]["midiClips"][0]["notes"].clone();
    let frames = |note: &serde_json::Value| {
        let start = note["start"].as_f64().unwrap();
        let end = start + note["length"].as_f64().unwrap();
        [start, end].map(|beat| tempo.beat_to_frame(beat, 48_000))
    };
    let found: Vec<_> = (notes.as_array().unwrap().iter())
        .map(|note| (note["pitch"].as_u64().unwrap(), frames(note)))
        .collect();
    assert_eq!(found, [(48, [3300, 4096]), (52, [0, 1])]);
}

#[test]
fn process_exit_before_finish_recovers_the_flushed_pcm() {
    const CRASH_DIR: &str = "NDMS_TEST_RECORDING_PROCESS_EXIT_DIR";
    if let Some(path) = std::env::var_os(CRASH_DIR) {
        let root = std::path::PathBuf::from(path);
        assert!(root.starts_with(std::env::temp_dir()));
        assert!(
            root.file_name()
                .unwrap()
                .to_str()
                .unwrap()
                .starts_with("ndms-exit-")
        );
        let mut plan = config();
        plan.audio_queue_frames = 3;
        plan.midi.push(MidiRoute {
            track: 1,
            mode: MidiMode::Overdub,
        });
        let (mut stream, recorder) = open(&root, plan).unwrap();
        assert_eq!(stream.audio[0].push(7, 0, &[[0.125; 2]; 3]), 3);
        assert!(recorder.flush());
        assert_eq!(stream.audio[0].push(7, 9, &[[0.75; 2]; 5]), 3);
        let notes = [midi(3, 1, on(1, 50)), midi(10, 1, off(1, 50))];
        assert_eq!(stream.midi.push(7, 0, &notes), 2);
        let source = session(&[TrackKind::Audio, TrackKind::Instrument]);
        recorder
            .checkpoint_parameters(&volume_checkpoint(&source, 1, 0., 0.5))
            .unwrap();
        assert!(recorder.flush());
        std::process::exit(86);
    }
    let scratch = tempfile::Builder::new()
        .prefix("ndms-exit-")
        .tempdir()
        .unwrap();
    let child = std::process::Command::new(std::env::current_exe().unwrap())
        .args([
            "--exact",
            "process_exit_before_finish_recovers_the_flushed_pcm",
        ])
        .env(CRASH_DIR, scratch.path())
        .output()
        .unwrap();
    assert_eq!(
        child.status.code(),
        Some(86),
        "{}",
        String::from_utf8_lossy(&child.stderr)
    );
    let directory = std::fs::read_dir(scratch.path())
        .unwrap()
        .next()
        .unwrap()
        .unwrap()
        .path();
    let recovered = recover(&directory).unwrap();
    assert!(recovered.interrupted());
    assert_eq!(recovered.stats().dropped_audio_frames, 2);
    assert_eq!(recovered.takes()[0].audio[0].missing_frames, 8);
    let samples = Audio::read(&recovered.takes()[0].audio[0].path)
        .unwrap()
        .frames;
    assert_eq!(&samples[..3], &[[0.125; 2]; 3]);
    assert_eq!(&samples[3..9], &[[0.; 2]; 6]);
    assert_eq!(&samples[9..12], &[[0.75; 2]; 3]);
    assert_eq!(&samples[12..], &[[0.; 2]; 2]);
    let source = session(&[TrackKind::Audio, TrackKind::Instrument]);
    let (project, _) = recovered
        .prepare_for_adoption(&source, source.stamp())
        .unwrap();
    let track = &project.manifest()["tracks"][1];
    assert_eq!(track["midiClips"][0]["notes"][0]["pitch"], 50);
    assert_eq!(
        track["automation"][0]["points"],
        json!([{"beat": 0., "value": 0.5}])
    );
}

#[test]
fn replace_waits_for_a_fresh_note_and_keeps_the_held_continuation() {
    let scratch = tempfile::tempdir().unwrap();
    let base = session(&[TrackKind::Instrument]);
    let mut manifest = base.document().manifest().clone();
    manifest["tracks"][0]["midiClips"] = json!([{
        "startBeat": 0.0, "lengthBeats": 1.0,
        "notes": [{"pitch": 36, "start": 0.0, "length": 0.01, "velocity": 0.8}]
    }]);
    let source = ProjectSession::new(base.document().with_manifest(manifest).unwrap());
    let tempo = source.playback_tempo().unwrap();
    let mut plan = config();
    plan.audio.clear();
    plan.loop_frames = Some(4_096);
    plan.midi.push(MidiRoute {
        track: 0,
        mode: MidiMode::Replace,
    });

    for (name, fresh_note) in [("continuation", false), ("replaced", true)] {
        let (mut stream, recorder) = open(scratch.path(), plan.clone()).unwrap();
        let mut notes = vec![midi(3_000, 0, on(1, 48)), midi(4_500, 0, off(1, 48))];
        if fresh_note {
            notes.extend([midi(5_000, 0, on(2, 52)), midi(5_250, 0, off(2, 52))]);
        }
        assert_eq!(stream.midi.push(7, 0, &notes), notes.len());
        let take = recorder.finish(12_288).unwrap();
        let path = scratch.path().join(format!("{name}.nota"));
        take.commit(&source, source.stamp(), &path).unwrap();
        let reopened = ProjectDocument::open(&path).unwrap();
        let clip = &reopened.manifest()["tracks"][0]["midiClips"][0];
        let mut notes = clip["notes"]
            .as_array()
            .unwrap()
            .iter()
            .map(|note| {
                let start = clip["startBeat"].as_f64().unwrap() + note["start"].as_f64().unwrap();
                (
                    note["pitch"].as_u64().unwrap(),
                    tempo.beat_to_frame(start, 48_000),
                    tempo.beat_to_frame(start + note["length"].as_f64().unwrap(), 48_000),
                )
            })
            .collect::<Vec<_>>();
        notes.sort_unstable();
        let last = if fresh_note {
            (52, 904, 1_154)
        } else {
            (48, 3_000, 4_096)
        };
        assert_eq!(notes, [(36, 0, 240), (48, 0, 404), last]);
    }
}

#[test]
fn loop_record_mode_applies_on_next_pass_and_survives_recovery() {
    let scratch = tempfile::tempdir().unwrap();
    let base = session(&[TrackKind::Instrument, TrackKind::Instrument]);
    let mut manifest = base.document().manifest().clone();
    manifest["tracks"][0]["midiClips"] = json!([{
        "startBeat": 0, "lengthBeats": 1, "notes": [{"pitch": 36, "start": 0, "length": 0.01}]
    }]);
    let source = ProjectSession::new(base.document().with_manifest(manifest).unwrap());
    let mut plan = config();
    plan.audio.clear();
    plan.loop_frames = Some(1024);
    for track in 0..2 {
        plan.midi.push(MidiRoute {
            track,
            mode: MidiMode::Overdub,
        });
    }
    let (mut stream, mut recorder) = open(scratch.path(), plan).unwrap();
    recorder.set_loop_record_mode(1200, true).unwrap();
    recorder.set_loop_record_mode(3200, false).unwrap();

    let notes = [
        (0, 256, 48),
        (0, 1400, 49),
        (1, 1500, 50),
        (1, 2300, 51),
        (0, 4400, 52),
    ];
    let events = notes
        .into_iter()
        .flat_map(|(track, frame, pitch)| {
            [
                midi(frame, track, on(1, pitch)),
                midi(frame + 100, track, off(1, pitch)),
            ]
        })
        .collect::<Vec<_>>();
    assert_eq!(stream.midi.push(7, 0, &events), events.len());
    let journal = recorder.directory().to_owned();
    let assert_saved = |recording: ndms_recording::Recording, name: &str, pitches: &[&[u64]]| {
        let destination = scratch.path().join(name);
        recording
            .commit(&source, source.stamp(), &destination)
            .unwrap();
        let saved = ProjectDocument::open(&destination).unwrap();
        for (track, expected) in pitches.iter().enumerate() {
            let notes = saved.manifest()["tracks"][track]["midiClips"][0]["notes"]
                .as_array()
                .unwrap();
            let observed: Vec<_> = notes
                .iter()
                .map(|note| note["pitch"].as_u64().unwrap())
                .collect();
            assert_eq!(observed, *expected);
        }
    };

    let recording = recorder.finish(5120).unwrap();
    assert_saved(recording, "complete.nota", &[&[36, 52], &[51]]);
    let mut recording = recover(&journal).unwrap();
    assert!(recording.discard_latest_take());
    // A silent replace pass does not clear the last played pass.
    assert_saved(recording, "silent-pass.nota", &[&[36], &[51]]);
    let mut recording = recover(&journal).unwrap();
    for _ in 0..3 {
        assert!(recording.discard_latest_take());
    }
    // The pass on which Replace was requested still overdubs.
    assert_saved(recording, "before-boundary.nota", &[&[36, 48, 49], &[50]]);
}

#[test]
fn manual_tempo_places_live_and_recovered_arrangement_takes_without_rewriting_the_lane() {
    const START: u64 = 48_000;
    let scratch = tempfile::tempdir().unwrap();
    let project = ProjectDocument::new();
    let mut manifest = project.manifest().clone();
    let lane = json!({"target":6,"points":[{"beat":0.0,"value":90.0}]});
    manifest["master"]["automation"] = json!([lane]);
    manifest["tracks"] = json!([{"type":0}]);
    let mut session = ProjectSession::new(project.with_manifest(manifest).unwrap());
    session
        .apply_manual(session.stamp(), &[Command::SetTempo { bpm: 180.0 }])
        .unwrap();
    let bpm = session.manual_tempo_bpm();
    assert_eq!(bpm, Some(180.0));
    let mut plan = config();
    plan.start_frame = START;
    let (mut stream, recorder) =
        ndms_recording::open_with_manual_tempo(scratch.path(), plan.clone(), bpm).unwrap();
    assert_eq!(
        stream.audio[0].push(plan.generation, START, &[[0.25; 2]; 256]),
        256
    );
    let journal = recorder.directory().to_owned();
    let take = recorder.finish(START + 256).unwrap();

    let commit = |take: &ndms_recording::Recording, label, expected_beat| {
        // Recovery can open the authored document without the live override state.
        let reopened = ProjectSession::new(session.document().clone());
        assert_eq!(reopened.manual_tempo_bpm(), None);
        let saved = take
            .commit(&reopened, reopened.stamp(), &scratch.path().join(label))
            .unwrap();
        assert_eq!(
            saved.manifest()["tracks"][0]["audioClips"][0]["startBeat"],
            expected_beat
        );
        assert_eq!(saved.manifest()["master"]["automation"][0], lane);
        assert_eq!(
            TempoMap::from_manifest(saved.manifest())
                .unwrap()
                .bpm_at(0.0),
            90.0
        );
    };
    commit(&take, "live.nota", 3.0);
    std::fs::remove_file(journal.join("stop.json")).unwrap();
    let recovered = recover(&journal).unwrap();
    assert!(recovered.interrupted());
    commit(&recovered, "recovered.nota", 3.0);

    let (mut stream, recorder) = open(scratch.path(), plan.clone()).unwrap();
    assert_eq!(
        stream.audio[0].push(plan.generation, START, &[[0.25; 2]; 256]),
        256
    );
    let take = recorder.finish(START + 256).unwrap();
    commit(&take, "legacy-clock.nota", 1.5);
    assert!(ndms_recording::open_with_manual_tempo(scratch.path(), plan, Some(f64::NAN)).is_err());
}

fn project_loop_recording(cue: u64) -> RecordingConfig {
    let mut plan = config();
    plan.sample_rate = 100;
    plan.start_frame = cue;
    plan.loop_frames = Some(200);
    plan.project_loop = Some(ndms_recording::ProjectLoop {
        start_frame: 200,
        audio_first_frame: 300,
    });
    plan.midi.push(MidiRoute {
        track: 1,
        mode: MidiMode::Overdub,
    });
    plan
}

fn saved_audio(document: &ProjectDocument, clip: &serde_json::Value) -> Vec<[f32; 2]> {
    let sample = document
        .resolve_sample(clip["sample"].as_str().unwrap())
        .unwrap();
    let asset = Audio::read(&sample).unwrap();
    let start = clip["sourceOffsetFrames"].as_u64().unwrap() as usize;
    let end = start + clip["lengthFrames"].as_u64().unwrap() as usize;
    asset.frames[start..end].to_vec()
}

#[test]
fn rolling_loop_journal_places_audio_and_overdub_from_the_acknowledged_frame() {
    use ndms_recording::{RecordingSpan, open_rolling};
    use std::sync::Arc;
    use std::sync::atomic::{AtomicBool, Ordering};

    let scratch = tempfile::tempdir().unwrap();
    let mut plan = project_loop_recording(0);
    let project_loop = plan.project_loop.take();
    let loop_frames = plan.loop_frames.take();
    let acknowledged = Arc::new(AtomicBool::new(false));
    let callback = Arc::clone(&acknowledged);
    let (mut stream, recorder) = open_rolling(scratch.path(), plan, None, move || {
        callback
            .load(Ordering::Acquire)
            .then_some(Ok(RecordingSpan {
                start: 300,
                punch_in: None,
                punch_out: None,
                loop_frames,
                project_loop,
            }))
    })
    .unwrap();
    let samples = [[1.0; 2]; 1]
        .into_iter()
        .chain([[0.25; 2]; 100])
        .chain([[0.75; 2]; 50])
        .collect::<Vec<_>>();
    assert_eq!(stream.audio[0].push(7, 299, &samples), 151);
    let events = [
        midi(295, 1, on(1, 30)),
        midi(299, 1, off(1, 30)),
        midi(320, 1, on(1, 60)),
        midi(330, 1, off(1, 60)),
        midi(420, 1, on(1, 64)),
        midi(430, 1, off(1, 64)),
    ];
    assert_eq!(stream.midi.push(7, 0, &events), events.len());
    assert!(!recorder.flush());
    acknowledged.store(true, Ordering::Release);
    let journal = recorder.directory().to_owned();
    recorder.finish(450).unwrap();
    let recording = recover(&journal).unwrap();
    let source = session(&[TrackKind::Audio, TrackKind::Instrument]);
    let mut manifest = source.document().manifest().clone();
    manifest["tracks"][1]["midiClips"] = json!([{
        "startBeat": 4.0, "lengthBeats": 4.0,
        "notes": [{"pitch": 48, "start": 1.0, "length": 0.2, "velocity": 0.5}],
    }]);
    let source = ProjectSession::new(source.document().with_manifest(manifest).unwrap());
    let saved = recording
        .commit(
            &source,
            source.stamp(),
            &scratch.path().join("rolling.nota"),
        )
        .unwrap();
    let clips = saved.manifest()["tracks"][0]["audioClips"]
        .as_array()
        .unwrap();
    assert_eq!(clips[0]["startBeat"], 4.0);
    assert_eq!(clips[1]["startBeat"], 6.0);
    assert_eq!(saved_audio(&saved, &clips[0]), [[0.75; 2]; 50]);
    assert_eq!(saved_audio(&saved, &clips[1]), [[0.25; 2]; 100]);
    let clip = &saved.manifest()["tracks"][1]["midiClips"][0];
    let clip_beat = clip["startBeat"].as_f64().unwrap();
    let observed = clip["notes"]
        .as_array()
        .unwrap()
        .iter()
        .map(|note| {
            let beat = clip_beat + note["start"].as_f64().unwrap();
            (
                note["pitch"].as_u64().unwrap(),
                (beat * 50.0).round() as u64,
            )
        })
        .collect::<Vec<_>>();
    assert_eq!(observed, [(48, 250), (60, 320), (64, 220)]);
}

#[test]
fn project_loop_short_takes_trim_audio_to_the_mapped_window_and_midi_follows_the_playhead() {
    let scratch = tempfile::tempdir().unwrap();
    for (cue, expected_beat) in [(100, 2.0), (300, 6.0)] {
        let (mut stream, recorder) = open(scratch.path(), project_loop_recording(cue)).unwrap();
        let frames = (0..60).map(|f| [f as f32 / 100., 0.]).collect::<Vec<_>>();
        assert_eq!(stream.audio[0].push(7, cue, &frames), frames.len());
        assert_eq!(
            stream
                .midi
                .push(7, cue, &[midi(20, 1, on(1, 60)), midi(30, 1, off(1, 60))]),
            2
        );
        let journal = recorder.directory().to_owned();
        let recording = recorder.finish(cue + 60).unwrap();
        assert_eq!(recording.takes()[0].audio[0].missing_frames, 0);
        assert_eq!(
            Audio::read(&recording.takes()[0].audio[0].path)
                .unwrap()
                .frames,
            frames
        );

        let source = session(&[TrackKind::Audio, TrackKind::Instrument]);
        for (index, recording) in [recording, recover(&journal).unwrap()]
            .into_iter()
            .enumerate()
        {
            let saved = recording
                .commit(
                    &source,
                    source.stamp(),
                    &scratch.path().join(format!("cue-{cue}-{index}.nota")),
                )
                .unwrap();
            let audio = &saved.manifest()["tracks"][0]["audioClips"][0];
            assert_eq!(
                (audio["startBeat"].as_f64(), audio["lengthFrames"].as_u64()),
                (Some(6.0), Some(60))
            );
            assert_eq!(saved_audio(&saved, audio), frames);
            let midi = &saved.manifest()["tracks"][1]["midiClips"][0];
            assert_eq!(midi["startBeat"], expected_beat);
            assert!((midi["notes"][0]["start"].as_f64().unwrap() - 0.4).abs() < 1e-9);
        }
    }
}

#[test]
fn project_loop_comps_partial_passes_and_defers_midi_replace_until_transport_wrap() {
    let scratch = tempfile::tempdir().unwrap();
    let base = session(&[TrackKind::Audio, TrackKind::Instrument]);
    let mut original = base.document().manifest().clone();
    original["uid"] = json!("65f2f8fe-b114-4069-a834-6cf700a5a143");
    let mut source = ProjectSession::new(base.document().with_manifest(original.clone()).unwrap());
    let (mut stream, mut recorder) = open(scratch.path(), project_loop_recording(100)).unwrap();
    recorder.set_loop_record_mode(150, true).unwrap();
    let frames = [[0.25; 2]; 100]
        .into_iter()
        .chain([[0.5; 2]; 200])
        .chain([[0.75; 2]; 50])
        .collect::<Vec<_>>();
    assert_eq!(stream.audio[0].push(7, 100, &frames), 350);
    let events = [
        midi(25, 1, on(1, 60)),
        midi(35, 1, off(1, 60)),
        midi(150, 1, on(2, 61)),
        midi(160, 1, off(2, 61)),
        midi(325, 1, on(3, 62)),
        midi(335, 1, off(3, 62)),
    ];
    assert_eq!(stream.midi.push(7, 100, &events), 6);
    let journal = recorder.directory().to_owned();
    let recording = recorder.finish(450).unwrap();
    let windows = recording
        .takes()
        .iter()
        .map(|take| {
            (
                take.start_frame,
                take.frame_count,
                take.audio[0].missing_frames,
            )
        })
        .collect::<Vec<_>>();
    assert_eq!(windows, [(300, 100, 0), (200, 200, 0), (200, 50, 0)]);

    let stamp = source.stamp();
    let saved = recording
        .commit(&source, stamp, &scratch.path().join("comp.nota"))
        .unwrap();
    let track = &saved.manifest()["tracks"][0];
    let takes = track["takes"].as_array().unwrap();
    assert_eq!(takes.len(), 3);
    assert_eq!(takes[0]["originBeat"], 6.0);
    assert_eq!(takes[0]["lengthFrames"], 100);
    let clips = track["audioClips"].as_array().unwrap();
    assert_eq!(clips.len(), 2);
    assert_eq!(clips[0]["startBeat"], 4.0);
    assert_eq!(clips[0]["takeId"], takes[2]["id"]);
    assert_eq!(saved_audio(&saved, &clips[0]), [[0.75; 2]; 50]);
    assert_eq!(clips[1]["startBeat"], 5.0);
    assert_eq!(clips[1]["takeId"], takes[1]["id"]);
    assert_eq!(saved_audio(&saved, &clips[1]), [[0.5; 2]; 150]);
    assert_eq!(
        (&clips[0]["joinedEdges"], &clips[1]["joinedEdges"]),
        (&json!(2), &json!(1))
    );
    let midi = &saved.manifest()["tracks"][1]["midiClips"][0];
    assert_eq!(midi["notes"].as_array().unwrap().len(), 1);
    assert_eq!(midi["notes"][0]["pitch"], 62);
    assert_eq!(
        midi["startBeat"].as_f64().unwrap() + midi["notes"][0]["start"].as_f64().unwrap(),
        4.5
    );
    let mut stopped_on_seam = recover(&journal).unwrap();
    assert!(stopped_on_seam.discard_latest_take());
    let recovered = stopped_on_seam
        .commit(
            &source,
            source.stamp(),
            &scratch.path().join("before-wrap.nota"),
        )
        .unwrap();
    let notes = recovered.manifest()["tracks"][1]["midiClips"][0]["notes"]
        .as_array()
        .unwrap();
    assert_eq!(
        notes
            .iter()
            .map(|note| note["pitch"].as_u64().unwrap())
            .collect::<Vec<_>>(),
        [60, 61]
    );
    let committed = source.commit_recorded_bundle(stamp, saved).unwrap();
    source.undo(committed).unwrap();
    assert_eq!(source.document().manifest(), &original);
}

#[test]
fn project_loop_passes_end_where_the_internal_source_was_deleted() {
    let scratch = tempfile::tempdir().unwrap();
    let source = session(&[TrackKind::Audio, TrackKind::Instrument]);
    let mut config = project_loop_recording(100);
    config.audio[0].source = Source::Internal;
    let (mut stream, recorder) = open(scratch.path(), config).unwrap();
    // The source goes away 120 frames into the second pass. A third pass is silent.
    let frames = [[0.25; 2]; 100]
        .into_iter()
        .chain([[0.5; 2]; 120])
        .chain([[0.0; 2]; 130])
        .collect::<Vec<_>>();
    assert_eq!(stream.audio[0].push(7, 100, &frames), 350);
    let mut recording = recorder.finish(450).unwrap();
    recording.end_internal_audio(320);
    let place = |recording: &ndms_recording::Recording| {
        let (saved, _) = recording
            .prepare_for_adoption(&source, source.stamp())
            .unwrap();
        let track = saved.manifest()["tracks"][0].clone();
        let takes = track["takes"].as_array().cloned().unwrap_or_default();
        let clips = track["audioClips"].as_array().unwrap();
        let clips = clips
            .iter()
            .map(|clip| {
                (
                    clip["startBeat"].clone(),
                    clip["takeId"].clone(),
                    saved_audio(&saved, clip),
                )
            })
            .collect::<Vec<_>>();
        (takes, clips)
    };
    let (takes, clips) = place(&recording);
    assert_eq!(
        takes
            .iter()
            .map(|take| &take["lengthFrames"])
            .collect::<Vec<_>>(),
        [&json!(100), &json!(120)]
    );
    assert_eq!(
        clips,
        [
            (json!(4.0), takes[1]["id"].clone(), vec![[0.5; 2]; 120]),
            (json!(6.4), takes[0]["id"].clone(), vec![[0.25; 2]; 80]),
        ]
    );

    // It was already gone when the second pass began.
    recording.end_internal_audio(200);
    let (takes, clips) = place(&recording);
    assert!(takes.is_empty());
    assert_eq!(clips, [(json!(6.0), json!(null), vec![[0.25; 2]; 100])]);
}

#[test]
fn interrupted_project_loop_recovery_leaves_unrecorded_space_between_partial_passes() {
    let scratch = tempfile::tempdir().unwrap();
    let (mut stream, recorder) = open(scratch.path(), project_loop_recording(300)).unwrap();
    let journal = recorder.directory().to_owned();
    let samples = [[0.25; 2]; 100]
        .into_iter()
        .chain([[0.75; 2]; 50])
        .collect::<Vec<_>>();
    assert_eq!(stream.audio[0].push(7, 300, &samples), 150);
    drop(recorder);
    let recovered = journal::recover_after_drop(&journal).unwrap();
    assert!(recovered.interrupted());
    assert!(!journal.join("stop.json").exists());
    let spans = recovered
        .takes()
        .iter()
        .map(|take| {
            (
                take.start_frame,
                take.frame_count,
                take.audio[0].missing_frames,
            )
        })
        .collect::<Vec<_>>();
    assert_eq!(spans, [(300, 100, 0), (200, 50, 0)]);
    let source = session(&[TrackKind::Audio, TrackKind::Instrument]);
    let document = recovered
        .commit(
            &source,
            source.stamp(),
            &scratch.path().join("interrupted.nota"),
        )
        .unwrap();
    let clips = document.manifest()["tracks"][0]["audioClips"]
        .as_array()
        .unwrap();
    assert_eq!(clips.len(), 2);
    assert_eq!(clips[0]["startBeat"], 4.0);
    assert_eq!(clips[1]["startBeat"], 6.0);
    assert!(clips.iter().all(|clip| clip["joinedEdges"].is_null()));
    assert_eq!(saved_audio(&document, &clips[0]), [[0.75; 2]; 50]);
    assert_eq!(saved_audio(&document, &clips[1]), [[0.25; 2]; 100]);
}

#[test]
fn project_loop_rebases_wrapped_midi_without_moving_authored_notes() {
    let scratch = tempfile::tempdir().unwrap();
    let base = session(&[TrackKind::Audio, TrackKind::Instrument]);
    let mut manifest = base.document().manifest().clone();
    manifest["tracks"][1]["midiClips"] = json!([{
        "startBeat": 5.5, "lengthBeats": 2.5, "notes": [
            {"pitch": 36, "start": 0.25, "length": 0.25, "velocity": 0.75}
        ]
    }]);
    let source = ProjectSession::new(base.document().with_manifest(manifest).unwrap());
    let mut plan = project_loop_recording(300);
    plan.audio.clear();
    let (mut input, recorder) = open(scratch.path(), plan).unwrap();
    let events = [midi(25, 1, on(1, 60)), midi(125, 1, off(1, 60))];
    assert_eq!(input.midi.push(7, 300, &events), 2);
    let recording = recorder.finish(450).unwrap();
    let saved = recording
        .commit(&source, source.stamp(), &scratch.path().join("seam.nota"))
        .unwrap();
    let clips = saved.manifest()["tracks"][1]["midiClips"]
        .as_array()
        .unwrap();
    assert_eq!(clips.len(), 1);
    let start = clips[0]["startBeat"].as_f64().unwrap();
    let notes = clips[0]["notes"].as_array().unwrap();
    let positions = notes
        .iter()
        .map(|note| {
            (
                note["pitch"].as_u64().unwrap(),
                start + note["start"].as_f64().unwrap(),
                note["length"].as_f64().unwrap(),
            )
        })
        .collect::<Vec<_>>();
    assert_eq!(
        positions,
        [(36, 5.75, 0.25), (60, 6.5, 1.5), (60, 4.0, 0.5)]
    );
}

#[test]
fn project_loop_session_comp_uses_transport_origin_before_the_first_wrap() {
    let scratch = tempfile::tempdir().unwrap();
    let base = session(&[TrackKind::Audio, TrackKind::Instrument]);
    let mut manifest = base.document().manifest().clone();
    manifest["sceneCount"] = json!(1);
    manifest["tracks"][1]["sessionSlots"] = json!([{
        "scene": 0, "lengthBeats": 2, "name": "performed",
        "notes": [{"pitch": 70, "start": 0.25, "length": 0.125}]
    }]);
    let source = ProjectSession::new(base.document().with_manifest(manifest).unwrap());
    for end in [350, 400, 401] {
        let mut plan = project_loop_recording(100);
        plan.session_slots = true;
        let (mut streams, recorder) = open(scratch.path(), plan).unwrap();
        assert!(streams.session.change(7, 100, 1, Some(0)));
        if end >= 400 {
            assert!(streams.session.wrapped(
                7,
                ndms_recording::SessionWrap {
                    frame: 400,
                    landing: 200,
                }
            ));
        }
        let audio = vec![[0.25; 2]; (end - 100) as usize];
        assert_eq!(streams.audio[0].push(7, 100, &audio), audio.len());
        let recording = recorder.finish(end).unwrap();
        assert_eq!(recording.takes()[1].start_frame, 200);
        for take in [&recording, &recover(recording.directory()).unwrap()] {
            let (candidate, _) = take.prepare_for_adoption(&source, source.stamp()).unwrap();
            let clips = candidate.manifest()["tracks"][1]["midiClips"]
                .as_array()
                .unwrap();
            assert_eq!(clips[0]["startBeat"], 2.0, "stopped at {end}");
            assert_eq!(clips[0]["notes"][0]["start"], 0.25);
            if end <= 400 {
                assert_eq!(clips.len(), 1);
                let length = clips[0]["lengthBeats"].as_f64().unwrap();
                assert!((length - (end - 100) as f64 / 50.0).abs() < 1e-9);
            }
        }
    }
}

#[test]
fn project_loop_session_take_keeps_only_its_live_midi_and_controllers() {
    let scratch = tempfile::tempdir().unwrap();
    let base = session(&[TrackKind::Audio, TrackKind::Instrument]);
    let mut manifest = base.document().manifest().clone();
    manifest["sceneCount"] = json!(1);
    manifest["tracks"][1]["midiClips"] = json!([
        {"startBeat": 3.0, "lengthBeats": 1.0, "notes": []},
        {"startBeat": 7.5, "lengthBeats": 0.25, "notes": []}
    ]);
    manifest["tracks"][1]["sessionSlots"] = json!([{
        "scene": 0, "lengthBeats": 2, "name": "performed",
        "notes": [
            {"pitch": 70, "start": 0.25, "length": 0.125},
            {"pitch": 71, "start": 1.5, "length": 0.125}
        ]
    }]);
    let mut source = ProjectSession::new(base.document().with_manifest(manifest).unwrap());
    let before = source.document().manifest().clone();
    let track = source.track_id(1).unwrap();
    let kind = ndms_session::ClipKind::Midi;
    let preserved = source.clip_id(track, kind, 0).unwrap();
    let replaced = source.clip_id(track, kind, 1).unwrap();
    let mut plan = project_loop_recording(300);
    plan.session_slots = true;
    let (mut streams, recorder) = open(scratch.path(), plan).unwrap();
    let journal = recorder.directory().to_owned();
    assert!(streams.session.change(7, 300, 1, Some(0)));
    assert!(streams.session.wrapped(
        7,
        ndms_recording::SessionWrap {
            frame: 400,
            landing: 200,
        },
    ));
    assert_eq!(streams.audio[0].push(7, 300, &[[0.25; 2]; 250]), 250);
    let cc = |value| MidiEventKind::ControlChange {
        controller: 1,
        value,
    };
    let events = [
        midi(25, 1, on(1, 60)),
        midi(30, 1, off(1, 60)),
        midi(35, 1, cc(32)),
        midi(225, 1, on(2, 62)),
        midi(230, 1, off(2, 62)),
        midi(235, 1, cc(96)),
    ];
    assert_eq!(streams.midi.push(7, 300, &events), events.len());
    let mut live = recorder.finish(550).unwrap();
    let mut recovered = recover(&journal).unwrap();
    for take in [&mut live, &mut recovered] {
        for (index, (pitch, cc_value)) in [(60, 32), (62, 96)].into_iter().enumerate() {
            take.select_take(index).unwrap();
            let (candidate, _) = take.prepare_for_adoption(&source, source.stamp()).unwrap();
            let clips = candidate.manifest()["tracks"][1]["midiClips"]
                .as_array()
                .unwrap();
            if index == 1 {
                assert!(clips.contains(&before["tracks"][1]["midiClips"][1]));
                let audio = candidate.manifest()["tracks"][0]["audioClips"]
                    .as_array()
                    .unwrap();
                assert_eq!(audio.len(), 1);
                assert_eq!(audio[0]["lengthFrames"], 150);
            }
            let clip = clips
                .iter()
                .find(|clip| clip["name"] == "performed")
                .unwrap();
            let notes = clip["notes"].as_array().unwrap();
            let pitches = notes
                .iter()
                .filter_map(|note| {
                    note["pitch"]
                        .as_u64()
                        .filter(|pitch| !matches!(pitch, 70 | 71))
                })
                .collect::<Vec<_>>();
            assert_eq!(pitches, [pitch], "selected take {index}");
            let start = clip["startBeat"].as_f64().unwrap();
            let note = notes.iter().find(|note| note["pitch"] == pitch).unwrap();
            assert_eq!(start + note["start"].as_f64().unwrap(), 6.5);
            let value =
                ndms_recording::controller_value_at(&clip["controllers"][0], 6.75 - start).unwrap();
            assert!((value - f64::from(cc_value) / 127.0).abs() < 1e-9);
        }
    }

    let (saved, pass) = recover(&journal)
        .unwrap()
        .save_for_adoption(&source, source.stamp(), &scratch.path().join("comp.nota"))
        .unwrap();
    let clips = saved.manifest()["tracks"][1]["midiClips"]
        .as_array()
        .unwrap();
    assert_eq!(clips.len(), 3);
    assert_eq!(clips[0], before["tracks"][1]["midiClips"][0]);
    assert_eq!(
        (
            clips[1]["startBeat"].as_f64(),
            clips[1]["lengthBeats"].as_f64()
        ),
        (Some(4.0), Some(3.0))
    );
    let tail = &clips[2];
    assert_eq!(tail["name"], "performed");
    assert_eq!(
        (tail["startBeat"].as_f64(), tail["lengthBeats"].as_f64()),
        (Some(7.0), Some(1.0))
    );
    let notes = tail["notes"].as_array().unwrap();
    assert_eq!(notes.len(), 1);
    assert_eq!(notes[0]["pitch"], 71);
    assert_eq!(notes[0]["start"], 0.5);
    assert_eq!(
        pass.played_clips().collect::<Vec<_>>(),
        [(1, kind, 1), (1, kind, 2)]
    );

    let stamp = source
        .adopt_recorded_pass(source.stamp(), saved, &pass)
        .unwrap();
    assert_eq!(source.clip_id(track, kind, 0), Some(preserved));
    let head_id = source.clip_id(track, kind, 1).unwrap();
    let tail_id = source.clip_id(track, kind, 2).unwrap();
    assert_ne!(head_id, tail_id);
    assert_ne!(head_id, replaced);
    assert_ne!(tail_id, replaced);
    source.undo(stamp).unwrap();
    assert_eq!(
        source.document().manifest()["tracks"][1],
        before["tracks"][1]
    );
    assert_eq!(source.clip_id(track, kind, 1), Some(replaced));
}

#[test]
fn armed_notes_and_controller_moves_join_the_slot_only_during_its_played_span() {
    let scratch = tempfile::tempdir().unwrap();
    let mut session = ProjectSession::new(ProjectDocument::new().with_manifest(json!({
        "formatVersion":39,"transport":{"bpm":120},"sceneCount":1,
        "tracks":[{"type":1,"midiClips":[{"startBeat":0,"lengthBeats":4,
            "notes":[{"start":1.5,"pitch":53,"length":0.5},{"start":3.75,"pitch":54,"length":0.25}]}],
            "sessionSlots":[{"scene":0,"lengthBeats":2,"name":"performed",
                "notes":[{"start":0.75,"pitch":70,"length":0.25}],
                "controllers":[{"ctl":1,"channel":3,"beats":[0.0,1.5],"values":[0.25,0.25],"curves":[0,0]}]}]}]
    })).unwrap());
    let before = session.document().manifest().clone();
    let mut plan = config();
    plan.audio.clear();
    plan.session_slots = true;
    plan.midi.push(MidiRoute {
        track: 0,
        mode: MidiMode::Overdub,
    });
    let (mut streams, recorder) = open(scratch.path(), plan).unwrap();
    assert!(streams.session.change(7, 24000, 0, Some(0)));
    assert!(streams.session.change(7, 72000, 0, None));
    let events = [
        midi(6_000, 0, on(1, 60)),
        midi(9_000, 0, off(1, 60)),
        midi(30_000, 0, on(2, 61)),
        midi(
            42_000,
            0,
            MidiEventKind::ControlChange {
                controller: 1,
                value: 127,
            },
        ),
        midi(72_000, 0, on(3, 62)),
        midi(78_000, 0, off(2, 61)),
        midi(81_000, 0, off(3, 62)),
    ];
    assert_eq!(streams.midi.push(7, 0, &events), events.len());
    let take = recorder.finish(96_000).unwrap();
    let path = scratch.path().join("input.nota");
    let (saved, pass) = take
        .save_for_adoption(&session, session.stamp(), &path)
        .unwrap();
    let clips = saved.manifest()["tracks"][0]["midiClips"]
        .as_array()
        .unwrap();
    assert_eq!(clips.len(), 3);
    let pitches = |i: usize| {
        clips[i]["notes"]
            .as_array()
            .unwrap()
            .iter()
            .map(|note| note["pitch"].as_u64().unwrap())
            .collect::<Vec<_>>()
    };
    assert_eq!(pitches(0), [60]);
    assert_eq!(pitches(1), [61, 70]);
    assert_eq!(pitches(2), [54, 62]);
    assert_eq!(clips[0]["lengthBeats"].as_f64(), Some(1.));
    assert_eq!(clips[1]["notes"][0]["start"], 0.25);
    assert_eq!(clips[1]["notes"][0]["length"], 1.75);
    let curve = &clips[1]["controllers"][0];
    assert_eq!(
        ndms_recording::controller_value_at(curve, 0.25).unwrap(),
        0.25
    );
    assert_eq!(ndms_recording::controller_value_at(curve, 1.).unwrap(), 1.);
    let stamp = session
        .adopt_recorded_pass(session.stamp(), saved, &pass)
        .unwrap();
    session.undo(stamp).unwrap();
    assert_eq!(session.document().manifest()["tracks"], before["tracks"]);
}

#[test]
fn recording_adopts_edited_pattern_rows_and_undo_keeps_the_original_layout() {
    use ndms_session::{PatternRow, PatternRowEdit};

    let scratch = tempfile::tempdir().unwrap();
    let mut source = session(&[TrackKind::Audio, TrackKind::Instrument]);
    let track = source.track_id(1).unwrap();
    let row = PatternRow {
        pitch: 60,
        name: Some("Lead".into()),
    };
    source
        .apply(
            source.stamp(),
            &[Command::EditPatternRows {
                track,
                edit: PatternRowEdit::AddRow(row.clone()),
            }],
        )
        .unwrap();
    let (mut stream, recorder) = open(scratch.path(), config()).unwrap();
    assert_eq!(stream.audio[0].push(7, 0, &[[0.25, -0.25]; 3]), 3);
    let recording = recorder.finish(3).unwrap();
    let path = scratch.path().join("pattern-take.nota");
    let saved = recording.commit(&source, source.stamp(), &path).unwrap();
    assert_eq!(
        ProjectDocument::open(&path).unwrap().pattern_rows(1).rows,
        Some(vec![row.clone()])
    );
    source
        .commit_recorded_bundle(source.stamp(), saved)
        .unwrap();
    source.undo(source.stamp()).unwrap();
    assert_eq!(source.pattern_rows(track).unwrap().rows, Some(vec![row]));
    assert!(
        source.document().manifest()["tracks"][0]["audioClips"]
            .as_array()
            .is_none_or(Vec::is_empty)
    );
    source.undo(source.stamp()).unwrap();
    assert!(source.pattern_rows(track).unwrap().rows.is_none());
}

#[test]
fn f0996_controller_lane_latches_to_stop_and_undoes_with_the_take() {
    let scratch = tempfile::tempdir().unwrap();
    let mut session = ProjectSession::new(
        ProjectDocument::new()
            .with_manifest(json!({
                "formatVersion": 39, "transport": {"bpm": 120},
                "tracks": [
                    {"type": 1, "automation": [
                        {"target": 7, "paramIndex": 1, "points": [
                            {"beat": 0.0, "value": 0.1}, {"beat": 1.0, "value": 0.2},
                            {"beat": 2.0, "value": 0.3}, {"beat": 4.0, "value": 0.4}
                        ]},
                        {"target": 7, "paramIndex": 128, "suppressRead": true, "points": []},
                        {"target": 7, "paramIndex": 1, "points": []}
                    ]},
                    {"type": 1, "automation": [{"target": 7, "paramIndex": 1, "points": [
                        {"beat": 0.0, "value": 0.5}
                    ]}]}
                ]
            }))
            .unwrap(),
    );
    let original = session.document().manifest().clone();
    let mut plan = config();
    plan.audio.clear();
    plan.midi.push(MidiRoute {
        track: 0,
        mode: MidiMode::Overdub,
    });
    let (mut input, recorder) = open(scratch.path(), plan).unwrap();
    let control = |frame, controller, value| {
        midi(frame, 0, MidiEventKind::ControlChange { controller, value })
    };
    let events = [
        midi(6_000, 0, on(1, 54)),
        control(12_000, 1, 127),
        control(18_000, 11, 64),
        midi(24_000, 0, MidiEventKind::PitchBend { value: 0 }),
        control(36_000, 1, 64),
        midi(42_000, 0, off(1, 54)),
    ];
    assert_eq!(input.midi.push(7, 0, &events), events.len());
    let take = recorder.finish(72_000).unwrap();
    let stamp = session.stamp();
    let path = scratch.path().join("controller-lane.nota");
    assert!(matches!(
        take.commit_with_opening_tempo(&session, stamp, &path),
        Err(RecordingError::RequiresFullAdoption)
    ));
    assert!(!path.exists());
    let copy = take
        .commit(&session, stamp, &scratch.path().join("separate.nota"))
        .unwrap();
    let (saved, pass) = take.save_for_adoption(&session, stamp, &path).unwrap();
    assert_eq!(copy.manifest()["tracks"], saved.manifest()["tracks"]);
    let reopened = ProjectDocument::open(&path).unwrap();
    let tempo = TempoMap::from_manifest(reopened.manifest()).unwrap();
    MidiTimeline::prepare(&reopened, &tempo, 48_000).unwrap();
    let tracks = &reopened.manifest()["tracks"];
    let lane = tracks[0]["automation"][0]["points"].as_array().unwrap();
    let has = |beat: f64, value: f64| {
        lane.iter().any(|point| {
            point["beat"].as_f64() == Some(beat) && point["value"].as_f64() == Some(value)
        })
    };
    assert!(has(0.0, 0.1) && has(0.5, 1.0) && has(1.5, 64.0 / 127.0));
    assert!(
        !lane
            .iter()
            .any(|point| point["beat"] == 1.0 || point["beat"] == 2.0)
    );
    assert!(has(3.0, 64.0 / 127.0) && has(4.0, 0.4));
    assert_ne!(tracks[0]["automation"][1]["suppressRead"], true);
    assert_eq!(tracks[0]["automation"][2]["points"], json!([]));
    let bend = tracks[0]["automation"][1]["points"].as_array().unwrap();
    assert_eq!(bend.last().unwrap()["beat"], 3.0);
    assert_eq!(bend.last().unwrap()["value"], -1.0);
    assert_eq!(tracks[1]["automation"], original["tracks"][1]["automation"]);
    let clip = &tracks[0]["midiClips"][0];
    assert_eq!(clip["notes"][0]["pitch"], 54);
    let controllers = clip["controllers"].as_array().unwrap();
    assert_eq!(controllers.len(), 1);
    assert_eq!(controllers[0]["ctl"], 11);
    assert_eq!(controllers[0]["channel"], 3);
    assert_eq!(session.document().manifest(), &original);
    let adopted = session.adopt_recorded_pass(stamp, saved, &pass).unwrap();
    assert_eq!(&session.document().manifest()["tracks"], tracks);
    session.undo(adopted).unwrap();
    assert_eq!(session.document().manifest()["tracks"], original["tracks"]);
    assert!(!session.can_undo());
}

#[test]
fn f0996_mixed_loop_controller_follows_midi_transport_and_survives_adoption() {
    let scratch = tempfile::tempdir().unwrap();
    let mut source = ProjectSession::new(
        ProjectDocument::new()
            .with_manifest(json!({
                "formatVersion": 39, "transport": {"bpm": 120},
                "tracks": [
                    {"type": 0},
                    {"type": 1, "automation": [
                        {"target": 7, "paramIndex": 1, "points": [
                            {"beat": 1.0, "value": 0.25}, {"beat": 9.0, "value": 0.75}
                        ]},
                        {"target": 7, "paramIndex": 11, "points": [
                            {"beat": 6.0, "value": 0.5}
                        ]}
                    ]}
                ]
            }))
            .unwrap(),
    );
    let original = source.document().manifest().clone();
    let stamp = source.stamp();
    let mut plan = project_loop_recording(100);
    plan.generation = stamp.generation;
    let (mut input, recorder) = open(scratch.path(), plan).unwrap();
    assert_eq!(
        input.audio[0].push(stamp.generation, 100, &[[0.2; 2]; 325]),
        325
    );
    let control = |offset, value| {
        midi(
            offset,
            1,
            MidiEventKind::ControlChange {
                controller: 1,
                value,
            },
        )
    };
    let events = [
        control(20, 32),
        midi(20, 1, on(1, 60)),
        midi(30, 1, off(1, 60)),
        control(299, 64),
        midi(
            299,
            1,
            MidiEventKind::ControlChange {
                controller: 11,
                value: 127,
            },
        ),
        control(300, 127),
        control(325, 0),
    ];
    assert_eq!(
        input.midi.push(stamp.generation, 100, &events),
        events.len()
    );
    let mut recording = recorder.finish(425).unwrap();
    let (candidate, _) = recording.prepare_for_adoption(&source, stamp).unwrap();
    recording.select_take(0).unwrap();
    let path = scratch.path().join("mixed-controller.nota");
    let (saved, pass) = recording.save_for_adoption(&source, stamp, &path).unwrap();
    let reopened = ProjectDocument::open(&path).unwrap();
    let track = &reopened.manifest()["tracks"][1];
    let points = track["automation"][0]["points"].as_array().unwrap();
    let has = |beat, value| {
        points.iter().any(|point| {
            point["beat"].as_f64() == Some(beat) && point["value"].as_f64() == Some(value)
        })
    };
    assert!(
        has(2.4, 32.0 / 127.0),
        "opening MIDI movement missing: {points:?}"
    );
    assert!(
        has(7.98, 64.0 / 127.0),
        "last frame before wrap missing: {points:?}"
    );
    assert!(
        has(4.0, 1.0) && has(4.5, 1.0),
        "wrapped latch geometry: {points:?}"
    );
    assert!(
        has(4.52, 32.0 / 127.0),
        "wrapped lap replaced the unplayed tail: {points:?}"
    );
    assert!(has(1.0, 0.25) && has(9.0, 0.75));
    assert_eq!(
        track["automation"],
        candidate.manifest()["tracks"][1]["automation"]
    );
    let sparse = track["automation"][1]["points"].as_array().unwrap();
    assert!(
        sparse
            .iter()
            .any(|point| point["beat"] == 6.0 && point["value"] == 0.5),
        "automation in the unvisited gap changed: {sparse:?}"
    );
    let clip = &track["midiClips"][0];
    assert_eq!(clip["notes"][0]["pitch"], 60);
    let note_beat =
        clip["startBeat"].as_f64().unwrap() + clip["notes"][0]["start"].as_f64().unwrap();
    assert_eq!(note_beat, 2.4);
    assert_eq!(
        reopened.manifest()["tracks"][0]["audioClips"][0]["startBeat"],
        6.0
    );
    assert!(clip["controllers"].is_null());

    let altered = source
        .document()
        .with_manifest({
            let mut manifest = original.clone();
            manifest["tracks"][1]["automation"][0]["points"][0]["value"] = json!(0.5);
            manifest
        })
        .unwrap();
    let mut stale = ProjectSession::new(altered);
    let stale_manifest = stale.document().manifest().clone();
    assert!(matches!(
        stale.adopt_recorded_pass(stale.stamp(), saved.clone(), &pass),
        Err(ndms_session::SessionError::SavedDocumentMismatch)
    ));
    assert_eq!(stale.document().manifest(), &stale_manifest);
    assert!(!stale.can_undo());

    let adopted = source.adopt_recorded_pass(stamp, saved, &pass).unwrap();
    source.undo(adopted).unwrap();
    assert_eq!(source.document().manifest()["tracks"], original["tracks"]);
    assert!(!source.can_undo());
}

#[test]
fn f0996_count_in_controller_without_a_lane_write_stays_in_the_clip() {
    let scratch = tempfile::tempdir().unwrap();
    let source = ProjectSession::new(
        ProjectDocument::new()
            .with_manifest(json!({
                "formatVersion": 39, "transport": {"bpm": 120},
                "tracks": [{"type": 1, "automation": [
                    {"target": 7, "paramIndex": 1, "points": []}
                ]}]
            }))
            .unwrap(),
    );
    let stamp = source.stamp();
    let mut plan = config();
    plan.generation = stamp.generation;
    plan.start_frame = 96_000;
    plan.audio.clear();
    plan.midi.push(MidiRoute {
        track: 0,
        mode: MidiMode::Overdub,
    });
    let (mut input, mut recorder) = open(scratch.path(), plan).unwrap();
    let pickup = midi(
        0,
        0,
        MidiEventKind::ControlChange {
            controller: 1,
            value: 64,
        },
    );
    assert_eq!(
        input.midi.push_pickup(stamp.generation, 12_000, &[pickup]),
        1
    );
    recorder.complete_count_in().unwrap();
    let notes = [midi(1_000, 0, on(1, 60)), midi(2_000, 0, off(1, 60))];
    assert_eq!(
        input.midi.push(stamp.generation, 96_000, &notes),
        notes.len()
    );
    let recording = recorder.finish(100_000).unwrap();
    let (saved, _) = recording.prepare_for_adoption(&source, stamp).unwrap();
    let track = &saved.manifest()["tracks"][0];
    assert_eq!(track["automation"][0]["points"], json!([]));
    let clip = &track["midiClips"][0];
    assert_eq!(clip["startBeat"], 3.5);
    let run = &clip["controllers"][0];
    assert_eq!(run["ctl"], 1);
    assert_eq!(
        ndms_recording::controller_value_at(run, 0.25).unwrap(),
        64.0 / 127.0
    );
}

#[test]
fn same_sample_tap_at_the_take_boundary_survives_save() {
    let scratch = tempfile::tempdir().unwrap();
    let mut plan = config();
    plan.audio.clear();
    plan.midi.push(MidiRoute {
        track: 0,
        mode: MidiMode::Overdub,
    });
    let source = session(&[TrackKind::Instrument]);
    let (mut stream, recorder) = open(scratch.path(), plan).unwrap();
    let events = [midi(127, 0, on(1, 60)), midi(127, 0, off(1, 60))];
    assert_eq!(stream.midi.push(7, 0, &events), 2);
    let result = recorder.finish(128).unwrap();
    let destination = scratch.path().join("last-frame.nota");
    result
        .commit(&source, source.stamp(), &destination)
        .unwrap();
    let saved = ProjectDocument::open(&destination).unwrap();
    let tempo = TempoMap::from_manifest(saved.manifest()).unwrap();
    let timeline = MidiTimeline::prepare(&saved, &tempo, 48_000).unwrap();
    let mut edges = Vec::new();
    timeline.arrangement_events(0, 256, |event| match event.kind {
        MidiEventKind::NoteOn { pitch, .. } => edges.push((event.frame_offset, pitch, true)),
        MidiEventKind::NoteOff { pitch, .. } => edges.push((event.frame_offset, pitch, false)),
        _ => {}
    });
    assert_eq!(edges, [(127, 60, true), (128, 60, false)]);
}

#[test]
fn recorded_velocity_keeps_its_real_value_through_loops_save_and_recovery() {
    let scratch = tempfile::tempdir().unwrap();
    let source = session(&[TrackKind::Instrument]);
    let mut plan = config();
    plan.audio.clear();
    plan.loop_frames = Some(4096);
    plan.midi.push(MidiRoute {
        track: 0,
        mode: MidiMode::Overdub,
    });
    let struck = |note_id, pitch, velocity| MidiEventKind::NoteOn {
        note_id,
        pitch,
        velocity,
    };
    let (mut stream, recorder) = open(scratch.path(), plan).unwrap();
    let events = [
        midi(100, 0, struck(1, 48, 0.3333)),
        midi(200, 0, struck(2, 50, 0.001)),
        midi(300, 0, off(2, 50)),
        // The loop splits this note, and the channel reset releases its continuation.
        midi(4500, 0, MidiEventKind::AllNotesOff),
        midi(4600, 0, struck(3, 52, 0.70001)),
    ];
    assert_eq!(stream.midi.push(7, 0, &events), events.len());
    let finished = recorder.finish(4800).unwrap();
    let recovered = recover(finished.directory()).unwrap();
    for (name, take) in [("finished", finished), ("recovered", recovered)] {
        let path = scratch.path().join(format!("{name}.nota"));
        take.commit(&source, source.stamp(), &path).unwrap();
        let saved = ProjectDocument::open(&path).unwrap();
        let notes = saved.manifest()["tracks"][0]["midiClips"][0]["notes"]
            .as_array()
            .unwrap();
        let mut velocities: Vec<_> = notes
            .iter()
            .map(|note| {
                (
                    note["pitch"].as_u64().unwrap(),
                    note["velocity"].as_f64().unwrap() as f32,
                )
            })
            .collect();
        velocities.sort_by_key(|note| note.0);
        assert_eq!(
            velocities,
            [(48, 0.3333), (48, 0.3333), (50, 0.001), (52, 0.70001)],
            "{name}"
        );
    }
}

#[test]
fn a_journal_with_seven_bit_velocities_remains_recoverable() {
    let scratch = tempfile::tempdir().unwrap();
    let source = session(&[TrackKind::Instrument]);
    let mut plan = config();
    plan.audio.clear();
    plan.midi.push(MidiRoute {
        track: 0,
        mode: MidiMode::Overdub,
    });
    let directory = scratch.path().join("journal");
    std::fs::create_dir(&directory).unwrap();
    std::fs::write(
        directory.join("config.json"),
        serde_json::to_vec(&plan).unwrap(),
    )
    .unwrap();
    std::fs::write(directory.join("lock"), []).unwrap();
    let edge = |frame: u64, kind| json!({"Midi": {"frame": frame, "track": 0, "role": 0, "channel": 2, "kind": kind}});
    std::fs::write(
        directory.join("events.jsonl"),
        format!(
            "{}\n{}\n",
            edge(0, json!({"On": [1, 60, 100]})),
            edge(400, json!({"Off": [1, 60, 32]}))
        ),
    )
    .unwrap();
    let saved = recover(&directory)
        .unwrap()
        .commit(&source, source.stamp(), &scratch.path().join("old.nota"))
        .unwrap();
    let note = &saved.manifest()["tracks"][0]["midiClips"][0]["notes"][0];
    assert_eq!(note["pitch"], 60);
    assert_eq!(
        note["velocity"].as_f64().unwrap() as f32,
        ndms_midi::normalized_velocity(100)
    );
}

#[test]
fn a_physical_wheel_reaches_both_ends_of_its_recorded_range() {
    let scratch = tempfile::tempdir().unwrap();
    let source = session(&[TrackKind::Instrument]);
    let mut plan = config();
    plan.audio.clear();
    plan.midi.push(MidiRoute {
        track: 0,
        mode: MidiMode::Overdub,
    });
    let (mut stream, recorder) = open(scratch.path(), plan).unwrap();
    let bend = |frame, value| midi(frame, 0, MidiEventKind::PitchBend { value });
    let events = [
        midi(0, 0, on(1, 60)),
        bend(6_000, 16_383),
        bend(12_000, 4096),
        bend(18_000, 8192),
        bend(24_000, 0),
        midi(30_000, 0, off(1, 60)),
    ];
    assert_eq!(stream.midi.push(7, 0, &events), events.len());
    let saved = recorder
        .finish(30_000)
        .unwrap()
        .commit(&source, source.stamp(), &scratch.path().join("bend.nota"))
        .unwrap();
    let lane = &saved.manifest()["tracks"][0]["midiClips"][0]["controllers"][0];
    assert_eq!(lane["ctl"], 128);
    for (beat, value) in [
        (0.25, 1.0),
        (0.5, -4096.0 / 8191.0),
        (0.75, 0.0),
        (1.0, -1.0),
    ] {
        let recorded = ndms_recording::controller_value_at(lane, beat).unwrap();
        assert_eq!(recorded as f32, value as f32, "beat {beat}");
    }
}

#[test]
fn continuous_and_wire_controllers_survive_recording_save_and_history() {
    let scratch = tempfile::tempdir().unwrap();
    let mut source = session(&[TrackKind::Instrument]);
    let original = source.document().manifest()["tracks"].clone();
    let mut plan = config();
    plan.audio.clear();
    plan.midi.push(MidiRoute {
        track: 0,
        mode: MidiMode::Overdub,
    });
    let (mut stream, recorder) = open(scratch.path(), plan).unwrap();
    let events = [
        midi(0, 0, on(1, 60)),
        midi(5, 0, MidiEventKind::controller(128, -0.50002)),
        midi(6, 0, MidiEventKind::controller(129, 0.751)),
        midi(7, 0, MidiEventKind::controller(74, 0.333)),
        midi(
            8,
            0,
            MidiEventKind::ControlChange {
                controller: 1,
                value: 89,
            },
        ),
        midi(100, 0, off(1, 60)),
    ];
    assert_eq!(
        count_heap_operations(|| stream.midi.push(7, 0, &events)),
        (events.len(), 0)
    );
    let path = scratch.path().join("controllers.nota");
    recorder
        .finish(128)
        .unwrap()
        .commit(&source, source.stamp(), &path)
        .unwrap();
    let saved = ProjectDocument::open(&path).unwrap();
    let tracks = saved.manifest()["tracks"].clone();
    let lanes = tracks[0]["midiClips"][0]["controllers"].as_array().unwrap();
    for (ctl, expected) in [
        (128, -0.50002_f32),
        (129, 0.751),
        (74, 0.333),
        (1, 89.0 / 127.0),
    ] {
        let lane = lanes.iter().find(|lane| lane["ctl"] == ctl).unwrap();
        assert_eq!(lane["channel"], 3);
        assert_eq!(lane["values"][0].as_f64().unwrap() as f32, expected);
    }
    let applied = source
        .commit_recorded_bundle(source.stamp(), saved)
        .unwrap();
    let undone = source.undo(applied).unwrap();
    assert_eq!(source.document().manifest()["tracks"], original);
    source.redo(undone).unwrap();
    assert_eq!(source.document().manifest()["tracks"], tracks);
}

#[test]
fn recorded_note_velocity_stays_unrounded_through_recovery_save_reload_and_playback() {
    // Nota keeps RecordedNote::velocity as a float from the key to the saved note.
    let struck = [
        0.503_f32,
        0.001,
        ndms_midi::normalized_velocity(100),
        0.999_999_94,
    ];
    let scratch = tempfile::tempdir().unwrap();
    let mut source = session(&[TrackKind::Instrument]);
    let original = source.document().manifest()["tracks"].clone();
    let mut plan = config();
    plan.audio.clear();
    plan.midi.push(MidiRoute {
        track: 0,
        mode: MidiMode::Overdub,
    });
    let (mut stream, recorder) = open(scratch.path(), plan).unwrap();
    let events: Vec<_> = struck
        .iter()
        .enumerate()
        .flat_map(|(index, &velocity)| {
            let (at, id, pitch) = (index as u32 * 100, index as u64 + 1, 60 + index as u8);
            let on = MidiEventKind::NoteOn {
                note_id: id,
                pitch,
                velocity,
            };
            [midi(at, 0, on), midi(at + 50, 0, off(id, pitch))]
        })
        .collect();
    assert_eq!(
        count_heap_operations(|| stream.midi.push(7, 0, &events)),
        (events.len(), 0)
    );
    let finished = recorder.finish(512).unwrap();
    let recovered = recover(finished.directory()).unwrap();
    let mut saves = [(finished, "take.nota"), (recovered, "recovered.nota")]
        .map(|(take, name)| {
            let path = scratch.path().join(name);
            take.commit(&source, source.stamp(), &path).unwrap();
            ProjectDocument::open(&path).unwrap()
        })
        .into_iter();
    let saved = saves.next().unwrap();
    let tracks = saved.manifest()["tracks"].clone();
    assert_eq!(saves.next().unwrap().manifest()["tracks"], tracks);
    let notes = tracks[0]["midiClips"][0]["notes"].as_array().unwrap();
    let written: Vec<_> = notes
        .iter()
        .map(|note| note["velocity"].as_f64().unwrap())
        .collect();
    assert_eq!(
        written.iter().map(|&v| v as f32).collect::<Vec<_>>(),
        struck
    );
    // Takes from 7-bit keyboards are saved with the same number as before.
    assert_eq!(written[2], 100.0 / 127.0);

    let tempo = TempoMap::from_manifest(saved.manifest()).unwrap();
    let mut played = Vec::new();
    MidiTimeline::prepare(&saved, &tempo, 48_000)
        .unwrap()
        .arrangement_events(0, 512, |event| {
            if let MidiEventKind::NoteOn { velocity, .. } = event.kind {
                played.push(velocity);
            }
        });
    assert_eq!(played, struck);

    let applied = source
        .commit_recorded_bundle(source.stamp(), saved)
        .unwrap();
    let undone = source.undo(applied).unwrap();
    assert_eq!(source.document().manifest()["tracks"], original);
    source.redo(undone).unwrap();
    assert_eq!(source.document().manifest()["tracks"], tracks);
}
