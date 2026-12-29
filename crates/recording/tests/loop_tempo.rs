// SPDX-License-Identifier: AGPL-3.0-only
// A project tempo edited while a take records over the song loop, after Nota ea4778c2.
// - Audio laps keep the frames of the tempo they started on (EngineRecording.cpp 201-240) and
//   land from the loop start at the new tempo (EngineRecordingAudio.cpp 344-404).
// - The playhead keeps its sample (Transport.h 47-59). It wraps at the loop end of the new tempo,
//   at once when it is already past it (RenderBlockLoop.cpp 284-325, 536-555).
// - Notes keep the beats they were played on, and a pass ends where the playhead wraps.

#[path = "support/journal.rs"]
mod journal;

use ndms_midi::{MidiEvent, MidiEventKind};
use ndms_project::ProjectDocument;
use ndms_recording::{
    AudioRoute, LoopRegion, MidiMode, MidiRoute, ProjectLoop, ProjectTempo, Recorder, Recording,
    RecordingConfig, Source, open_with_manual_tempo,
};
use ndms_session::{Command, ProjectSession};
use ndms_transport::TempoMap;
use serde_json::{Value, json};

const GENERATION: u64 = 7;
const RATE: u32 = 48_000;
const LOOP: [f64; 2] = [4., 8.];
/// Beat 4 at 120 BPM.
const START: u64 = 96_000;
const LAP: u64 = 96_000;
const EDIT: u64 = START + 48_000;

fn project(lanes: Value, transport: Value) -> ProjectSession {
    ProjectSession::new(
        ProjectDocument::new()
            .with_manifest(json!({
                "formatVersion": 39, "transport": transport, "sceneCount": 1,
                "master": {"automation": lanes},
                "tracks": [{"type": 0}, {"type": 1}, {"type": 1, "sessionSlots": [
                    {"scene": 0, "lengthBeats": 1, "notes": [{"pitch": 72, "length": 0.5}]}
                ]}]
            }))
            .unwrap(),
    )
}

fn fixed() -> Value {
    json!({"bpm": 120, "loopOn": true, "loopStart": LOOP[0], "loopEnd": LOOP[1]})
}

fn key(pitch: u8, on: bool) -> MidiEventKind {
    let note_id = u64::from(pitch);
    if on {
        MidiEventKind::NoteOn {
            note_id,
            pitch,
            velocity: 0.75,
        }
    } else {
        MidiEventKind::NoteOff {
            note_id,
            pitch,
            velocity: 0,
        }
    }
}

fn level(frame: u64) -> [f32; 2] {
    [((frame % 1_000) + 1) as f32 / 1_024.; 2]
}

fn config(begin: u64, audio: bool, mode: MidiMode) -> RecordingConfig {
    RecordingConfig {
        generation: GENERATION,
        sample_rate: RATE,
        start_frame: begin,
        punch_in: None,
        punch_out: None,
        loop_frames: Some(LAP),
        project_loop: Some(ProjectLoop {
            start_frame: START,
            audio_first_frame: begin,
        }),
        audio: (audio.then_some(AudioRoute {
            track: 0,
            channels: 2,
            source: Source::Internal,
        }))
        .into_iter()
        .collect(),
        midi: vec![MidiRoute { track: 1, mode }],
        session_slots: true,
        audio_queue_frames: 1 << 20,
        event_queue_capacity: 256,
    }
}

/// A fixed tempo set while the playhead is on `position` of the old one.
fn edit(frame: u64, position: u64, bpm: f64, previous: f64) -> ProjectTempo {
    let map = TempoMap::constant(bpm).unwrap();
    let (beat, region) = LoopRegion::keep_time(&map, LOOP, RATE, position);
    ProjectTempo {
        frame,
        beat,
        bpm,
        previous: Some(previous),
        held: false,
        region: Some(region),
    }
}

/// Records `notes` as (pitch, on, off), then the edits. Returns the finished take and the same
/// take recovered after a crash.
fn take(
    config: RecordingConfig,
    changes: &[ProjectTempo],
    events: &[(u64, MidiEventKind)],
    end: u64,
    setup: impl Fn(&mut Recorder),
) -> [Recording; 2] {
    let root = tempfile::tempdir().unwrap().keep();
    let begin = config.start_frame;
    [true, false].map(|finish| {
        let audio = !config.audio.is_empty();
        let (mut stream, mut recorder) =
            open_with_manual_tempo(&root, config.clone(), None).unwrap();
        setup(&mut recorder);
        assert!(stream.session.change(GENERATION, begin, 2, Some(0)));
        if audio {
            let pcm = (begin..end).map(level).collect::<Vec<_>>();
            assert_eq!(stream.audio[0].push(GENERATION, begin, &pcm), pcm.len());
        }
        for &(frame, kind) in events {
            let event = MidiEvent {
                frame_offset: 0,
                track: 1,
                role: 0,
                channel: 0,
                kind,
            };
            assert_eq!(stream.midi.push(GENERATION, frame, &[event]), 1);
        }
        for &change in changes {
            recorder.follow_loop(&change).unwrap();
            assert!(stream.session.project_tempo(GENERATION, change));
        }
        let directory = recorder.directory().to_owned();
        if finish {
            recorder.finish(end).unwrap()
        } else {
            assert!(recorder.flush());
            drop(recorder);
            journal::recover_after_drop(&directory).unwrap()
        }
    })
}

fn notes(played: &[(u8, u64, u64)]) -> Vec<(u64, MidiEventKind)> {
    let mut events = (played.iter())
        .flat_map(|&(pitch, on, off)| [(on, key(pitch, true)), (off, key(pitch, false))])
        .collect::<Vec<_>>();
    events.sort_by_key(|event| event.0);
    events
}

fn place(take: &Recording, bpm: f64) -> ProjectDocument {
    let mut session = project(json!([]), fixed());
    session
        .apply_manual(session.stamp(), &[Command::SetTempo { bpm }])
        .unwrap();
    let document = take
        .prepare_for_adoption(&session, session.stamp())
        .unwrap()
        .0;
    assert_eq!(document.manifest()["transport"]["bpm"], bpm);
    assert_eq!(
        document.manifest()["master"],
        session.document().manifest()["master"]
    );
    document
}

fn number(value: &Value) -> f64 {
    value.as_f64().unwrap()
}

/// The recorded notes on the song's beats, as (pitch, start, length).
fn recorded(document: &ProjectDocument) -> Vec<(u64, f64, f64)> {
    let clips = document.manifest()["tracks"][1]["midiClips"]
        .as_array()
        .unwrap();
    let mut notes = clips
        .iter()
        .flat_map(|clip| {
            let start = number(&clip["startBeat"]);
            let end = start + number(&clip["lengthBeats"]);
            let notes = clip["notes"].as_array().unwrap().iter();
            notes.map(move |note| {
                let at = start + number(&note["start"]);
                let length = number(&note["length"]);
                assert!(at + length <= end + 1e-9, "the clip must hold its notes");
                (note["pitch"].as_u64().unwrap(), at, length)
            })
        })
        .collect::<Vec<_>>();
    notes.sort_by(|a, b| a.0.cmp(&b.0).then(a.1.total_cmp(&b.1)));
    notes
}

fn assert_notes(document: &ProjectDocument, expected: &[(u64, f64, f64)]) {
    let actual = recorded(document);
    let close = |a: &(u64, f64, f64), b: &(u64, f64, f64)| {
        a.0 == b.0 && (a.1 - b.1).abs() < 1e-9 && (a.2 - b.2).abs() < 1e-9
    };
    assert!(
        actual.len() == expected.len() && actual.iter().zip(expected).all(|(a, b)| close(a, b)),
        "{actual:?} != {expected:?}"
    );
}

#[test]
fn a_tempo_edit_moves_the_wrap_of_the_notes_and_keeps_every_audio_lap() {
    let end = START + 210_000;
    // Each lap that the playhead opens after the edit starts on beat 4 of the new tempo.
    let cases = [
        // Second 3 is beat 7.5 at 150 BPM. The playhead wraps on frame 153,600, then every 76,800.
        (
            150.,
            vec![
                (60, 120_000, 148_800),
                (61, 150_000, 163_200),
                (62, 240_000, 249_600),
            ],
            vec![
                (60, 5., 2.75),
                (61, 4., 0.5),
                (61, 7.8125, 0.1875),
                (62, 4.5, 0.5),
            ],
        ),
        // At 60 BPM the playhead lands on beat 3 and plays on to the loop end at frame 384,000.
        (
            60.,
            vec![(60, 120_000, 160_000), (61, 192_000, 240_000)],
            vec![(60, 5., 0.1), (61, 4., 1.)],
        ),
        // The loop ends on second 1.6 at 300 BPM, so the playhead wraps on the edited frame.
        // The held key ends on beat 15, where it left, and goes on from beat 4.
        (
            300.,
            vec![(60, 120_000, 160_000), (61, 187_200, 192_000)],
            vec![(60, 4., 16_000. / 9_600.), (60, 5., 10.), (61, 4.5, 0.5)],
        ),
    ];
    for (bpm, played, expected) in cases {
        let change = edit(EDIT, EDIT, bpm, 120.);
        for audio in [true, false] {
            for recording in take(
                config(START, audio, MidiMode::Overdub),
                &[change],
                &notes(&played),
                end,
                |_| {},
            ) {
                let document = place(&recording, bpm);
                assert_notes(&document, &expected);
                if !audio {
                    continue;
                }
                let frames = recording
                    .takes()
                    .iter()
                    .map(|take| take.frame_count)
                    .collect::<Vec<_>>();
                assert_eq!(frames[..2], [LAP, LAP]);
                let track = &document.manifest()["tracks"][0];
                for take in track["takes"].as_array().unwrap() {
                    assert_eq!(number(&take["originBeat"]), 4.);
                }
                let beats = |frames: u64| 4. + frames as f64 * bpm / (60. * f64::from(RATE));
                let clips = track["audioClips"].as_array().unwrap();
                assert_eq!(number(&clips[0]["startBeat"]), 4.);
                assert_eq!(clips[0]["lengthFrames"], frames[2]);
                assert!((number(&clips[1]["startBeat"]) - beats(frames[2])).abs() < 1e-9);
                assert_eq!(clips[1]["lengthFrames"], LAP - frames[2]);
                for (take, first) in recording.takes().iter().zip([START, START + LAP]) {
                    assert_eq!(take.audio[0].missing_frames, 0);
                    let wav = ndms_media::Audio::read(&take.audio[0].path).unwrap();
                    assert_eq!(wav.frames.len() as u64, take.frame_count);
                    for (frame, pcm) in (first..).zip(&wav.frames) {
                        assert_eq!(*pcm, level(frame), "frame {frame}");
                    }
                }
            }
        }
    }
}

#[test]
fn a_tempo_held_over_the_lane_keeps_the_beat_and_the_laps_layout() {
    let lane = json!([{"target": 6, "points": [
        {"beat": 0, "value": 120, "curve": 0}, {"beat": 32, "value": 90, "curve": 0}
    ]}]);
    let mut session = project(lane.clone(), fixed());
    let map = session.playback_tempo().unwrap();
    let [start, stop] = LOOP.map(|beat| map.beat_to_frame(beat, RATE));
    let first = start + 48_000;
    let beat = map.frame_to_beat(first, RATE);
    let held = |frame, beat, bpm, previous| ProjectTempo {
        frame,
        beat,
        bpm,
        previous,
        held: true,
        region: Some(LoopRegion::at_beat(
            &TempoMap::constant(bpm).unwrap(),
            LOOP,
            RATE,
            beat,
            beat,
        )),
    };
    // Held at 150 BPM, the playhead wraps after the beats that are left, and every 76,800 frames
    // after that. The second edit comes one beat into the next lap.
    let wrap = first + ((LOOP[1] - beat) * 19_200.).round() as u64;
    let second = wrap + 19_200;
    let changes = [
        held(first, beat, 150., None),
        held(second, 5., 100., Some(150.)),
    ];
    let mut plan = config(start, true, MidiMode::Overdub);
    plan.loop_frames = Some(stop - start);
    plan.project_loop = Some(ProjectLoop {
        start_frame: start,
        audio_first_frame: start,
    });
    let on = first - 9_600;
    let played = notes(&[
        (60, on, first + 9_600),
        (61, wrap - 9_600, wrap + 9_600),
        (62, second + 28_800, second + 57_600),
    ]);
    let end = second + 86_400 + 40_000;
    let takes = take(plan, &changes, &played, end, |_| {});
    session
        .apply_manual(session.stamp(), &[Command::SetTempo { bpm: 100. }])
        .unwrap();
    assert_eq!(session.manual_tempo_bpm(), Some(100.));
    for recording in takes {
        let document = recording
            .prepare_for_adoption(&session, session.stamp())
            .unwrap()
            .0;
        let manifest = document.manifest();
        assert_eq!(manifest["master"]["automation"], lane);
        let on = map.frame_to_beat(on, RATE);
        let expected = [
            (60, on, beat + 0.5 - on),
            (61, 4., 0.5),
            (61, 7.5, 0.5),
            (62, 6., 1.),
        ];
        let actual = recorded(&document);
        assert_eq!(actual.len(), expected.len(), "{actual:?}");
        // A held beat can fall between two samples.
        let near = |a: f64, b: f64| (a - b).abs() < 1. / 19_200.;
        for (a, b) in actual.iter().zip(&expected) {
            assert!(
                a.0 == b.0 && near(a.1, b.1) && near(a.2, b.2),
                "{a:?} != {b:?}"
            );
        }
        // EngineRecordingAudio.cpp 350-354 keeps the lane that the take started on.
        let clips = manifest["tracks"][0]["audioClips"].as_array().unwrap();
        let tail = recording.takes().last().unwrap().frame_count;
        assert_eq!(clips.len(), 2);
        assert!(near(number(&clips[0]["startBeat"]), 4.));
        assert!(near(
            number(&clips[1]["startBeat"]),
            map.frame_to_beat(start + tail, RATE)
        ));
    }
}

#[test]
fn a_replace_mode_waits_for_the_lap_that_the_new_tempo_opens() {
    let end = START + 210_000;
    // The next lap opens on frame 153,600 at 150 BPM, and on the edited frame at 300 BPM.
    for (bpm, fresh, start) in [(150., 163_200, 4.5), (300., 148_800, 4.5)] {
        let change = edit(EDIT, EDIT, bpm, 120.);
        let played = [(60, 120_000, 129_600), (61, fresh, fresh + 4_800)];
        for replace in [true, false] {
            for recording in take(
                config(START, false, MidiMode::Overdub),
                &[change],
                &notes(&played),
                end,
                |recorder| recorder.set_loop_record_mode(START + 10, replace).unwrap(),
            ) {
                let length = 4_800. * bpm / (60. * f64::from(RATE));
                let mut expected = vec![(60, 5., 0.4), (61, start, length)];
                if replace {
                    expected.remove(0);
                }
                assert_notes(&place(&recording, bpm), &expected);
            }
        }
    }
}

#[test]
fn a_playing_slot_runs_on_through_the_moved_laps() {
    // Lap 1 opens after 2.5 beats of the slot, and lap 2 after 6.5. The take ends 3.9375 beats
    // into lap 2, whose notes replace those of the laps before it.
    let change = edit(EDIT, EDIT, 150., 120.);
    let played = notes(&[(60, 120_000, 129_600)]);
    let plan = config(START, false, MidiMode::Overdub);
    let [recording, _] = take(plan, &[change], &played, START + 210_000, |_| {});
    let document = place(&recording, 150.);
    let clips = document.manifest()["tracks"][2]["midiClips"]
        .as_array()
        .unwrap();
    let mut spans = Vec::new();
    let mut starts = Vec::new();
    for clip in clips {
        let start = number(&clip["startBeat"]);
        spans.push((start, start + number(&clip["lengthBeats"])));
        for note in clip["notes"].as_array().unwrap() {
            starts.push(start + number(&note["start"]));
        }
    }
    spans.sort_by(|a, b| a.0.total_cmp(&b.0));
    starts.sort_by(f64::total_cmp);
    assert_eq!(spans, [(4., 7.9375), (7.9375, 8.)]);
    assert_eq!(starts, [4.5, 5.5, 6.5, 7.5]);
}

#[test]
fn a_controller_writes_each_lap_up_to_its_moved_end() {
    let wheel = |frame, value| {
        let kind = MidiEventKind::ControlChange {
            controller: 1,
            value,
        };
        (frame, kind)
    };
    // Beats 5 and 7.75 of lap 0, then beat 6.5 of lap 1, which the take ends half a beat later.
    let events = [wheel(120_000, 32), wheel(148_800, 64), wheel(201_600, 96)];
    let end = 211_200;
    let change = edit(EDIT, EDIT, 150., 120.);
    let value = |step: u8| f64::from(step) / 127.;
    for recording in take(
        config(START, false, MidiMode::Overdub),
        &[change],
        &events,
        end,
        |_| {},
    ) {
        let document = place(&recording, 150.);
        let clip = &document.manifest()["tracks"][1]["midiClips"][0];
        let run = &clip["controllers"][0];
        let start = number(&clip["startBeat"]);
        let at = |beat: f64| {
            let beats = run["beats"].as_array().unwrap();
            let index = beats.partition_point(|point| start + number(point) <= beat + 1e-9);
            number(&run["values"][index - 1])
        };
        assert_eq!(run["ctl"], 1);
        assert!((at(5.) - value(32)).abs() < 1e-6, "{run}");
        assert!((at(6.4) - value(32)).abs() < 1e-6, "{run}");
        assert!((at(6.5) - value(96)).abs() < 1e-6, "{run}");
        assert!((at(7.8) - value(64)).abs() < 1e-6, "{run}");
    }
}
