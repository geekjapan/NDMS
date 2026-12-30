// SPDX-License-Identifier: AGPL-3.0-only

//! An input that runs at another rate than the song keeps its own samples. Its length and
//! position are converted, as in EngineRecording.cpp:206-212, 277-278 and 540-541 and
//! EngineRecordingAudio.cpp:255-263, 285-335.

#[path = "support/journal.rs"]
mod journal;

use ndms_media::Audio;
use ndms_project::ProjectDocument;
use ndms_recording::{
    AudioRoute, InputTime, LoopRegion, MidiMode, MidiRoute, ProjectLoop, ProjectTempo, Recording,
    RecordingConfig, RecordingSpan, Source, open, open_rolling, open_with_manual_tempo,
    open_with_take_preview, recover,
};
use ndms_session::{Command, ProjectSession, SessionTakePlan};
use ndms_transport::TempoMap;
use serde_json::{Value, json};

const GENERATION: u64 = 7;
const RATES: [u32; 3] = [44_100, 48_000, 96_000];
const BPM: f64 = 97.0;

fn rate_pairs() -> impl Iterator<Item = (u32, u32)> {
    RATES
        .into_iter()
        .flat_map(|clock| RATES.into_iter().map(move |input| (clock, input)))
        .filter(|(clock, input)| clock != input)
}

/// Left is a 440 Hz tone and right is the frame number, both counted from the clock's origin.
fn signal(frame: u64, rate: u32) -> [f32; 2] {
    let seconds = frame as f64 / f64::from(rate);
    [
        (0.5 * (std::f64::consts::TAU * 440.0 * seconds).sin()) as f32,
        (frame % 65_536) as f32 / 65_536.0,
    ]
}

fn signals(frames: std::ops::Range<u64>, rate: u32) -> Vec<[f32; 2]> {
    frames.map(|frame| signal(frame, rate)).collect()
}

fn device(input: u32) -> Source {
    Source::DeviceRate {
        sample_rate: input,
        input_frames: 200,
        output_frames: 56,
    }
}

/// The song position whose round trip through the devices takes 256 clock frames.
const LATENCY: u64 = 256;

fn config(clock: u32, source: Source) -> RecordingConfig {
    RecordingConfig {
        generation: GENERATION,
        sample_rate: clock,
        start_frame: 0,
        punch_in: None,
        punch_out: None,
        loop_frames: None,
        project_loop: None,
        audio: vec![AudioRoute {
            track: 0,
            channels: 2,
            source,
        }],
        midi: Vec::new(),
        session_slots: false,
        // These tests push faster than real time, so the writer may fall far behind.
        audio_queue_frames: 1 << 20,
        event_queue_capacity: 64,
    }
}

fn song() -> ProjectSession {
    ProjectSession::new(
        ProjectDocument::new()
            .with_manifest(json!({
                "formatVersion": 39, "transport": {"bpm": BPM}, "sceneCount": 1,
                "tracks": [{"type": 0, "armed": true}, {"type": 0}, {"type": 1}]
            }))
            .unwrap(),
    )
}

/// Push every input frame that a callback would see between two clock positions. What was played
/// at a song position arrives one round trip later.
fn push(
    input: &mut ndms_recording::AudioInput,
    time: InputTime,
    clock: std::ops::Range<u64>,
    rate: u32,
) {
    let delay = time.input_frame(LATENCY);
    let mut next = time.input_frame(clock.start);
    let end = time.input_frame(clock.end + LATENCY);
    for block in [441, 512, 64, 1_024].into_iter().cycle() {
        if next == end {
            break;
        }
        let count = (end - next).min(block);
        input.push_frames(GENERATION, next, count as usize, |index| {
            let frame = next + index as u64;
            frame
                .checked_sub(delay)
                .map_or([0.9; 2], |played| signal(played, rate))
        });
        next += count;
    }
}

fn file(document: &ProjectDocument, sample: &Value) -> Audio {
    Audio::read(&document.resolve_sample(sample.as_str().unwrap()).unwrap()).unwrap()
}

fn land(recording: &Recording, folder: &std::path::Path) -> ProjectDocument {
    let session = song();
    let bundle = folder.join("song.nota");
    recording
        .commit(&session, session.stamp(), &bundle)
        .unwrap();
    ProjectDocument::open(&bundle).unwrap()
}

#[test]
fn a_linear_take_keeps_the_device_samples_at_the_song_position_after_reopening() {
    for (clock, rate) in rate_pairs() {
        let time = InputTime::new(clock, rate);
        let folder = tempfile::tempdir().unwrap();
        let mut plan = config(clock, device(rate));
        let begin = u64::from(clock) * 7 / 3;
        let end = begin + u64::from(clock) / 2 + 1;
        plan.punch_in = Some(begin);
        plan.punch_out = Some(end);
        let (mut stream, recorder) = open(folder.path(), plan).unwrap();
        push(&mut stream.audio[0], time, 0..end + 2_000, rate);
        assert!(recorder.audio_frames_ready(end));
        let directory = recorder.directory().to_owned();
        recorder.finish(end + 2_000).unwrap();
        let recording = recover(&directory).unwrap();
        let [take] = recording.takes() else {
            panic!("one take");
        };
        assert_eq!((take.start_frame, take.frame_count), (begin, end - begin));
        assert_eq!(take.audio[0].missing_frames, 0);
        let expected = signals(time.input_frame(begin)..time.input_frame(end), rate);
        assert_eq!(take.audio[0].frame_count, expected.len() as u64);

        let saved = land(&recording, folder.path());
        let clip = &saved.manifest()["tracks"][0]["audioClips"][0];
        let audio = file(&saved, &clip["sample"]);
        assert_eq!(audio.sample_rate, rate);
        assert_eq!(audio.frames, expected);
        assert_eq!(clip["lengthFrames"], expected.len());
        assert_eq!(
            clip["startBeat"].as_f64().unwrap(),
            TempoMap::constant(BPM).unwrap().frame_to_beat(begin, clock)
        );
    }
}

#[test]
fn loop_passes_share_every_seam_and_the_comp_plays_the_newest_pass_at_each_position() {
    for (clock, rate) in rate_pairs() {
        let time = InputTime::new(clock, rate);
        let folder = tempfile::tempdir().unwrap();
        // A loop length without a whole number of input frames, entered part way through.
        let tempo = TempoMap::constant(BPM).unwrap();
        let region = tempo.beat_to_frame(1.0, clock);
        let step = tempo.beat_to_frame(1.25, clock) - region;
        let cue = region + step / 3;
        let mut plan = config(clock, device(rate));
        plan.start_frame = cue;
        plan.loop_frames = Some(step);
        plan.project_loop = Some(ProjectLoop {
            start_frame: region,
            audio_first_frame: cue,
        });
        let stop = region + 40 * step + step / 2;
        let (mut stream, recorder) = open(folder.path(), plan).unwrap();
        push(&mut stream.audio[0], time, cue..stop, rate);
        let recording = recorder.finish(stop).unwrap();
        assert_eq!(recording.takes().len(), 41);

        // Joined together the passes are the input, without a lost or repeated frame.
        let mut joined = Vec::new();
        for (index, take) in recording.takes().iter().enumerate() {
            let audio = Audio::read(&take.audio[0].path).unwrap();
            assert_eq!(audio.sample_rate, rate);
            assert_eq!(audio.frames.len() as u64, take.audio[0].frame_count);
            assert_eq!(take.audio[0].missing_frames, 0);
            let seconds = take.frame_count as f64 / f64::from(clock);
            assert!(
                (audio.frames.len() as f64 / f64::from(rate) - seconds).abs()
                    <= 1.0 / f64::from(rate),
                "pass {index}"
            );
            joined.extend(audio.frames);
        }
        assert_eq!(
            joined,
            signals(time.input_frame(cue)..time.input_frame(stop), rate)
        );

        let saved = land(&recording, folder.path());
        let track = &saved.manifest()["tracks"][0];
        assert_eq!(track["takes"].as_array().unwrap().len(), 41);
        let mut clips = track["audioClips"].as_array().unwrap().clone();
        clips.sort_by(|a, b| {
            let beat = |clip: &Value| clip["startBeat"].as_f64().unwrap();
            beat(a).total_cmp(&beat(b))
        });
        // The stopped pass covers the first half and the pass before it the rest.
        assert_eq!(clips.len(), 2);
        let frames = |clip: &Value, key: &str| clip[key].as_u64().unwrap() as usize;
        for (clip, pass, from) in [(&clips[0], 40, 0), (&clips[1], 39, step / 2)] {
            let audio = file(&saved, &clip["sample"]);
            let offset = frames(clip, "sourceOffsetFrames");
            let begin = time.input_frame(region + pass * step);
            // The cut falls on the frame of the file nearest to where the song stopped.
            assert!((offset as i64 - time.input_frame(from) as i64).abs() <= 1);
            assert_eq!(
                audio.frames[offset..offset + frames(clip, "lengthFrames")],
                signals(
                    begin + offset as u64..begin + (offset + frames(clip, "lengthFrames")) as u64,
                    rate
                )
            );
            let start = clip["startBeat"].as_f64().unwrap();
            let song = tempo.beat_at_seconds(
                region as f64 / f64::from(clock) + offset as f64 / f64::from(rate),
            );
            assert!(
                (start - song).abs() < 1e-9,
                "{clock} {rate}: {start} {song}"
            );
        }
        // Sections that meet within a millionth of a beat play on without a fade
        // (EngineTakes.cpp:77-128).
        assert_eq!(clips[0]["joinedEdges"], 2);
        assert_eq!(clips[1]["joinedEdges"], 1);
        assert_eq!(
            frames(&clips[1], "sourceOffsetFrames"),
            frames(&clips[0], "lengthFrames")
        );
        // The first pass entered the loop part way through and keeps that place.
        let origin = track["takes"][0]["originBeat"].as_f64().unwrap();
        let cue_beat = tempo.frame_to_beat(cue, clock);
        assert!((origin - cue_beat).abs() <= BPM / 60.0 * 0.5 / f64::from(rate) + 1e-9);
    }
}

/// Audio laps keep the time they were played at and are laid out from the loop start at the new
/// tempo (EngineRecordingAudio.cpp 344-404).
#[test]
fn a_tempo_edit_keeps_every_lap_of_an_input_at_another_rate() {
    const EDITED: f64 = 120.0;
    for (clock, rate) in rate_pairs() {
        let time = InputTime::new(clock, rate);
        let folder = tempfile::tempdir().unwrap();
        let tempo = TempoMap::constant(BPM).unwrap();
        let [region, end] = [1.0, 2.0].map(|beat| tempo.beat_to_frame(beat, clock));
        let step = end - region;
        let mut plan = config(clock, device(rate));
        plan.start_frame = region;
        plan.loop_frames = Some(step);
        plan.project_loop = Some(ProjectLoop {
            start_frame: region,
            audio_first_frame: region,
        });
        plan.session_slots = true;
        let edit = region + step / 2;
        let map = TempoMap::constant(EDITED).unwrap();
        let (beat, landing) = LoopRegion::keep_time(&map, [1.0, 2.0], clock, edit);
        let change = ProjectTempo {
            frame: edit,
            beat,
            bpm: EDITED,
            previous: Some(BPM),
            held: false,
            lane: None,
            region: Some(landing),
            count_in: None,
        };
        let stop = region + 2 * step + step / 3;
        let (mut stream, mut recorder) = open_with_manual_tempo(folder.path(), plan, None).unwrap();
        push(&mut stream.audio[0], time, region..stop, rate);
        recorder.follow_loop(&change).unwrap();
        assert!(stream.session.project_tempo(GENERATION, change));
        let recording = recorder.finish(stop).unwrap();
        assert_eq!(recording.takes().len(), 3);
        let joined = (recording.takes().iter())
            .flat_map(|take| Audio::read(&take.audio[0].path).unwrap().frames)
            .collect::<Vec<_>>();
        assert_eq!(
            joined,
            signals(time.input_frame(region)..time.input_frame(stop), rate)
        );

        let mut session = song();
        session
            .apply_manual(session.stamp(), &[Command::SetTempo { bpm: EDITED }])
            .unwrap();
        let landed = recording
            .prepare_for_adoption(&session, session.stamp())
            .unwrap()
            .0;
        let track = &landed.manifest()["tracks"][0];
        let number = |value: &Value| value.as_f64().unwrap();
        let first = tempo.frame_to_beat(region, clock);
        let beats = |frames: f64| first + frames / f64::from(rate) * EDITED / 60.0;
        for take in track["takes"].as_array().unwrap() {
            assert!((number(&take["originBeat"]) - first).abs() < 1e-9);
        }
        let mut clips = track["audioClips"].as_array().unwrap().clone();
        clips.sort_by(|a, b| number(&a["startBeat"]).total_cmp(&number(&b["startBeat"])));
        assert_eq!(clips.len(), 2);
        assert_eq!(clips[0]["sourceOffsetFrames"], 0);
        assert_eq!(clips[1]["sourceOffsetFrames"], clips[0]["lengthFrames"]);
        for clip in &clips {
            let expected = beats(number(&clip["sourceOffsetFrames"]));
            let start = number(&clip["startBeat"]);
            assert!(
                (start - expected).abs() < 1e-9,
                "{clock} {rate}: {start} {expected}"
            );
        }
    }
}

/// A tempo edited in the count-in moves the beat of the take's first sample, not its time
/// (Transport.h 47-59, EngineRecordingAudio.cpp 285-335).
#[test]
fn a_tempo_edit_in_the_count_in_keeps_the_time_of_an_input_at_another_rate() {
    for (clock, rate) in rate_pairs() {
        let time = InputTime::new(clock, rate);
        let folder = tempfile::tempdir().unwrap();
        let begin = 2 * u64::from(clock);
        let end = begin + u64::from(clock) / 2 + 1;
        let plan = RecordingConfig {
            start_frame: begin,
            session_slots: true,
            ..config(clock, device(rate))
        };
        let (mut stream, mut recorder) = open_with_manual_tempo(folder.path(), plan, None).unwrap();
        let bpm = 130.0;
        let beat = 2.0 * bpm / 60.0;
        assert!(stream.session.project_tempo(
            GENERATION,
            ProjectTempo {
                frame: begin,
                beat,
                bpm,
                previous: Some(BPM),
                held: false,
                lane: None,
                region: None,
                count_in: Some(u64::from(clock) / 4),
            }
        ));
        recorder.complete_count_in().unwrap();
        push(&mut stream.audio[0], time, begin..end + 2_000, rate);
        assert!(recorder.audio_frames_ready(end));
        let recording = recorder.finish(end).unwrap();

        let mut session = song();
        session
            .apply_manual(session.stamp(), &[Command::SetTempo { bpm }])
            .unwrap();
        let (saved, _) = recording
            .prepare_for_adoption(&session, session.stamp())
            .unwrap();
        let clip = &saved.manifest()["tracks"][0]["audioClips"][0];
        let start = clip["startBeat"].as_f64().unwrap();
        assert!((start - beat).abs() < 1e-9, "{clock} {rate}: {start}");
        let expected = signals(time.input_frame(begin)..time.input_frame(end), rate);
        assert_eq!(clip["lengthFrames"], expected.len());
        let audio = file(&saved, &clip["sample"]);
        assert_eq!((audio.sample_rate, audio.frames), (rate, expected));
    }
}

#[test]
fn an_interrupted_take_recovers_every_written_frame_without_reporting_a_loss() {
    for (clock, rate) in rate_pairs() {
        let time = InputTime::new(clock, rate);
        for looped in [false, true] {
            for tail in 0..4 {
                let folder = tempfile::tempdir().unwrap();
                let mut plan = config(clock, device(rate));
                plan.loop_frames = looped.then_some(1_001);
                let (mut stream, recorder) = open(folder.path(), plan).unwrap();
                let delay = time.input_frame(LATENCY);
                let count = 2_500 + tail;
                assert_eq!(
                    stream.audio[0].push(GENERATION, delay, &signals(0..count, rate)),
                    count as usize
                );
                let directory = recorder.directory().to_owned();
                drop((stream, recorder));
                let recording = journal::recover_after_drop(&directory).unwrap();
                assert!(recording.interrupted());
                let mut joined = Vec::new();
                for take in recording.takes() {
                    assert_eq!(take.audio[0].missing_frames, 0);
                    let audio = Audio::read(&take.audio[0].path).unwrap();
                    assert_eq!(audio.sample_rate, rate);
                    joined.extend(audio.frames);
                }
                assert_eq!(joined, signals(0..count, rate));
                assert_eq!(joined.len() as u64, count);
                // Opening the recovered folder again changes nothing.
                let again = recover(&directory).unwrap();
                assert_eq!(again.takes().len(), recording.takes().len());
                assert!(again.takes().iter().zip(recording.takes()).all(|(a, b)| {
                    a.audio[0].frame_count == b.audio[0].frame_count
                        && a.audio[0].missing_frames == 0
                }));
            }
        }
    }
}

#[test]
fn lost_input_stays_silent_for_its_length_and_the_rest_keeps_its_position() {
    let folder = tempfile::tempdir().unwrap();
    let time = InputTime::new(48_000, 44_100);
    let mut plan = config(48_000, device(44_100));
    plan.audio_queue_frames = 512;
    let (mut stream, recorder) = open(folder.path(), plan).unwrap();
    let delay = time.input_frame(LATENCY);
    assert_eq!(
        stream.audio[0].push(GENERATION, delay, &signals(0..700, 44_100)),
        512
    );
    assert!(recorder.flush());
    assert_eq!(
        stream.audio[0].push(GENERATION, delay + 800, &signals(800..900, 44_100)),
        100
    );
    let stop = time.clock_frame(900);
    let recording = recorder.finish(stop).unwrap();
    assert_eq!(recording.stats().dropped_audio_frames, 188);
    let take = &recording.takes()[0];
    assert_eq!(take.audio[0].missing_frames, 288);
    let mut expected = signals(0..900, 44_100);
    expected[512..800].fill([0.0; 2]);
    assert_eq!(Audio::read(&take.audio[0].path).unwrap().frames, expected);

    // A recovery without a stop keeps the dropped tail as silence too.
    let folder = tempfile::tempdir().unwrap();
    let mut plan = config(48_000, device(44_100));
    plan.audio_queue_frames = 512;
    let (mut stream, recorder) = open(folder.path(), plan).unwrap();
    stream.audio[0].push(GENERATION, delay, &signals(0..1_000, 44_100));
    assert!(recorder.flush());
    let directory = recorder.directory().to_owned();
    drop((stream, recorder));
    let recording = journal::recover_after_drop(&directory).unwrap();
    let audio = &recording.takes()[0].audio[0];
    assert_eq!((audio.frame_count, audio.missing_frames), (1_000, 488));
}

#[test]
fn a_rolling_take_records_the_bus_midi_and_a_device_at_its_own_rate_from_one_position() {
    for (clock, rate) in [(48_000, 44_100), (44_100, 96_000), (96_000, 48_000)] {
        let time = InputTime::new(clock, rate);
        let folder = tempfile::tempdir().unwrap();
        let mut plan = config(clock, device(rate));
        plan.audio.push(AudioRoute {
            track: 1,
            channels: 2,
            source: Source::Internal,
        });
        plan.midi.push(MidiRoute {
            track: 2,
            mode: MidiMode::Overdub,
        });
        let begin = u64::from(clock) * 11 / 7;
        let end = begin + 20_000;
        let placed = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
        let ready = placed.clone();
        let (mut stream, recorder) = open_rolling(folder.path(), plan, None, move || {
            ready
                .load(std::sync::atomic::Ordering::Acquire)
                .then_some(Ok(RecordingSpan {
                    start: begin,
                    punch_in: None,
                    punch_out: None,
                    loop_frames: None,
                    project_loop: None,
                }))
        })
        .unwrap();
        // The device delivers input before the writer knows where the take starts.
        push(&mut stream.audio[0], time, begin - 900..begin + 5_000, rate);
        placed.store(true, std::sync::atomic::Ordering::Release);
        while !recorder.rolling_ready() {
            let _ = recorder.flush();
        }
        let delay = time.input_frame(LATENCY);
        let from = time.input_frame(begin + 5_000 + LATENCY);
        let until = time.input_frame(end + LATENCY);
        stream.audio[0].push_frames(GENERATION, from, (until - from) as usize, |index| {
            signal(from + index as u64 - delay, rate)
        });
        stream.audio[1].push(GENERATION, begin, &signals(begin..end, clock));
        let note = |frame_offset, kind| ndms_midi::MidiEvent {
            track: 2,
            role: 0,
            channel: 0,
            frame_offset,
            kind,
        };
        let events = [
            note(
                4_000,
                ndms_midi::MidiEventKind::NoteOn {
                    note_id: 1,
                    pitch: 60,
                    velocity: 0.5,
                },
            ),
            note(
                9_000,
                ndms_midi::MidiEventKind::NoteOff {
                    note_id: 1,
                    pitch: 60,
                    velocity: 0,
                },
            ),
        ];
        assert_eq!(stream.midi.push(GENERATION, begin, &events), 2);
        assert!(recorder.audio_frames_ready(end));
        let recording = recorder.finish(end).unwrap();
        let [take] = recording.takes() else {
            panic!("one take");
        };
        assert_eq!(
            Audio::read(&take.audio[0].path).unwrap().frames,
            signals(time.input_frame(begin)..time.input_frame(end), rate)
        );
        assert_eq!(
            Audio::read(&take.audio[1].path).unwrap().frames,
            signals(begin..end, clock)
        );
        let saved = land(&recording, folder.path());
        let tracks = &saved.manifest()["tracks"];
        let tempo = TempoMap::constant(BPM).unwrap();
        let start = json!(tempo.frame_to_beat(begin, clock));
        assert_eq!(tracks[0]["audioClips"][0]["startBeat"], start);
        assert_eq!(tracks[1]["audioClips"][0]["startBeat"], start);
        assert_eq!(tracks[1]["audioClips"][0]["lengthFrames"], 20_000);
        let clip = &tracks[2]["midiClips"][0];
        let beat =
            clip["startBeat"].as_f64().unwrap() + clip["notes"][0]["start"].as_f64().unwrap();
        assert_eq!(tempo.beat_to_frame(beat, clock), begin + 4_000);
    }
}

#[test]
fn a_session_slot_keeps_the_device_samples_and_its_length_in_beats() {
    for (clock, rate) in rate_pairs() {
        let time = InputTime::new(clock, rate);
        let folder = tempfile::tempdir().unwrap();
        let mut session = song();
        let position = u64::from(clock) * 5 / 3;
        let track = session.track_id(0).unwrap();
        let plan = SessionTakePlan::while_playing(&session, track, 0, clock, position).unwrap();
        let mut config = config(clock, device(rate));
        config.generation = plan.stamp.generation;
        config.start_frame = plan.capture_frame;
        config.punch_in = Some(plan.start_frame);
        config.punch_out = plan.stop_frame;
        let (mut stream, recorder) = open_with_take_preview(folder.path(), config, None).unwrap();
        let begin = time.input_frame(plan.start_frame);
        let tempo = TempoMap::constant(BPM).unwrap();
        // Two bars and a little: an open take is cut to whole launch quanta.
        let beat = tempo.frame_to_beat(plan.start_frame, clock);
        let stop = tempo.beat_to_frame(beat + 8.01, clock);
        let end = time.input_frame(stop);
        let delay = time.input_frame(LATENCY);
        let mut next = begin;
        while next < end {
            let count = (end - next).min(65_536);
            assert_eq!(
                stream.audio[0].push_frames(
                    plan.stamp.generation,
                    next + delay,
                    count as usize,
                    |index| signal(next + index as u64, rate)
                ),
                count as usize
            );
            assert!(recorder.flush());
            next += count;
        }
        assert!(recorder.audio_frames_ready(stop));
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
        loop {
            if let Some(preview) = recorder.take_preview()
                && !preview.peaks().is_empty()
            {
                assert!(preview.peaks()[0] > 0.0);
                break;
            }
            assert!(std::time::Instant::now() < deadline, "no live waveform");
            stream.audio[0].push(plan.stamp.generation, next + delay, &[[0.0; 2]]);
            next += 1;
            std::thread::sleep(std::time::Duration::from_millis(5));
        }
        let recording = recorder.finish(stop).unwrap();
        recording.commit_session_slot(&mut session, &plan).unwrap();
        let bundle = folder.path().join("slot.nota");
        ndms_storage::save_as(session.document(), &bundle).unwrap();
        let saved = ProjectDocument::open(&bundle).unwrap();
        let slot = &saved.manifest()["tracks"][0]["sessionSlots"][0];
        assert_eq!(slot["lengthBeats"], 8.0);
        let audio = file(&saved, &slot["audio"]["sample"]);
        assert_eq!(audio.sample_rate, rate);
        assert_eq!(audio.frames, signals(begin..end, rate));
    }
}
