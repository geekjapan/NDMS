// SPDX-License-Identifier: AGPL-3.0-only

use std::alloc::{GlobalAlloc, Layout, System};
use std::cell::Cell;
use std::sync::Barrier;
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

struct CallbackAllocator;

thread_local! {
    static ALLOCATIONS: Cell<Option<usize>> = const { Cell::new(None) };
}

#[global_allocator]
static ALLOCATOR: CallbackAllocator = CallbackAllocator;

unsafe impl GlobalAlloc for CallbackAllocator {
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        count_heap_operation();
        unsafe { System.alloc(layout) }
    }

    unsafe fn dealloc(&self, pointer: *mut u8, layout: Layout) {
        count_heap_operation();
        unsafe { System.dealloc(pointer, layout) }
    }
}

fn count_heap_operation() {
    let _ = ALLOCATIONS.try_with(|count| {
        if let Some(counted) = count.get() {
            count.set(Some(counted + 1));
        }
    });
}

fn config() -> RecordingConfig {
    RecordingConfig {
        generation: 7,
        sample_rate: 48_000,
        start_frame: 0,
        punch_in: None,
        punch_out: None,
        loop_frames: None,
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
        velocity: 100,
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
    ALLOCATIONS.with(|count| count.set(Some(0)));
    let audio = stream.audio[0].push_frames(7, 0, frames.len(), |index| frames[index]);
    let midi = stream.midi.push(7, 0, &midi);
    let slot = stream.session.change(7, 64, 1, Some(0));
    let queued = monitor_input.push(7, &frames);
    let monitored = monitor_output.mix(7, &mut monitor, 0.5);
    let heap_operations = ALLOCATIONS.with(|count| count.replace(None));
    assert_eq!((audio, midi, slot, queued, monitored), (128, 1, true, 2, 2));
    assert_eq!(heap_operations, Some(0));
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
    let frames = Audio::read(&take.audio[0].path).unwrap().frames;
    assert_eq!(&frames[..2], &[[0.5, -0.5]; 2]);
    assert!(frames[2..].iter().all(|frame| *frame == [0.; 2]));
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
    let take_id = reopened.manifest()["tracks"][0]["takes"][0]["id"]
        .as_i64()
        .unwrap() as i32;
    let selection = select_saved_audio_take(&reopened, 0, take_id).unwrap();
    let revised =
        ndms_storage::save_as(&selection, &scratch.path().join("selection.nota")).unwrap();
    let sample = revised.manifest()["tracks"][0]["audioClips"][0]["sample"]
        .as_str()
        .unwrap();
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
    let mut plan = config();
    plan.audio_queue_frames = 131_072;
    let (mut stream, recorder) = open(scratch.path(), plan).unwrap();
    let count = 131_072;
    let start = Barrier::new(2);
    thread::scope(|scope| {
        let producer = scope.spawn(|| {
            let frames = vec![[0.25, 0.25]; count];
            start.wait();
            stream.audio[0].push(7, 0, &frames)
        });
        start.wait();
        let result = recorder.finish(count as u64).unwrap();
        let accepted = producer.join().unwrap();
        let frames = Audio::read(&result.takes()[0].audio[0].path)
            .unwrap()
            .frames;
        assert_eq!(frames.len(), count);
        assert!(frames[..accepted].iter().all(|sample| *sample == [0.25; 2]));
        assert!(frames[accepted..].iter().all(|sample| *sample == [0.; 2]));
        assert_eq!(
            result.takes()[0].audio[0].missing_frames,
            (count - accepted) as u64
        );
    });
}

#[test]
fn interrupted_take_recovers_complete_audio_without_overwriting_a_bundle() {
    let scratch = tempfile::tempdir().unwrap();
    let (mut stream, recorder) = open(scratch.path(), config()).unwrap();
    assert_eq!(stream.audio[0].push(7, 0, &[[0.75; 2]; 8]), 8);
    let directory = recorder.directory().to_owned();
    assert!(recover(&directory).is_err());
    drop(recorder);
    let recording = (0..100)
        .find_map(|_| match recover(&directory) {
            Ok(recording) => Some(recording),
            Err(RecordingError::Io { .. }) => {
                thread::sleep(Duration::from_millis(5));
                None
            }
            Err(error) => panic!("{error}"),
        })
        .expect("writer releases journal");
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
                event.kind,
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
    let first = (0..100)
        .find_map(|_| match recover(&journal) {
            Ok(take) => Some(take),
            Err(RecordingError::Io { .. }) => {
                thread::sleep(Duration::from_millis(5));
                None
            }
            Err(error) => panic!("{error}"),
        })
        .unwrap();
    let second = recover(&journal).unwrap();
    for recording in [first, second] {
        let take = &recording.takes()[0];
        assert_eq!(take.frame_count, 11);
        assert_eq!(take.audio[0].missing_frames, 6);
        assert_eq!(take.audio[1].missing_frames, 6);
        let audio = Audio::read(&take.audio[0].path).unwrap();
        assert_eq!(audio.frames[2], [0.25; 2]);
        assert_eq!(&audio.frames[3..9], &[[0.; 2]; 6]);
        assert_eq!(audio.frames[9], [0.75; 2]);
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
    assert_eq!(
        Audio::read(&take.takes()[0].audio[0].path).unwrap().frames,
        vec![[0.25, -0.25], [0.; 2], [0.; 2], [0.25, -0.25]]
    );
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
    assert!(notes[1]["mpe"]["bendRoute"].is_array());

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
        let (mut stream, recorder) = open(&root, config()).unwrap();
        assert_eq!(stream.audio[0].push(7, 0, &[[0.125; 2]; 3]), 3);
        assert_eq!(stream.audio[0].push(7, 9, &[[0.75; 2]; 2]), 2);
        let wave = recorder.directory().join("audio/0-0.wav");
        for _ in 0..100 {
            if std::fs::metadata(&wave).is_ok_and(|info| info.len() == 44 + 11 * 8) {
                std::process::exit(86);
            }
            thread::sleep(Duration::from_millis(5));
        }
        panic!("capture writer never flushed synthetic PCM")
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
    assert_eq!(recovered.takes()[0].audio[0].missing_frames, 6);
    let samples = Audio::read(&recovered.takes()[0].audio[0].path)
        .unwrap()
        .frames;
    assert_eq!(&samples[..3], &[[0.125; 2]; 3]);
    assert_eq!(&samples[3..9], &[[0.; 2]; 6]);
    assert_eq!(&samples[9..], &[[0.75; 2]; 2]);
}
