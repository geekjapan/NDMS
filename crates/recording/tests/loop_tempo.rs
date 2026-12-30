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
    AudioRoute, LaneLead, LoopClock, LoopRegion, MidiMode, MidiRoute, ProjectLoop, ProjectTempo,
    Recorder, Recording, RecordingConfig, RecordingSpan, Source, TempoLane,
    open_arrangement_with_midi_previews, open_with_manual_tempo,
};
use ndms_session::{AutomationBreakpoint, Command, ProjectSession};
use ndms_transport::{TempoMap, TempoPoint};
use serde_json::{Value, json};
use std::sync::Arc;
use std::time::{Duration, Instant};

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

fn midi(kind: MidiEventKind) -> MidiEvent {
    MidiEvent {
        frame_offset: 0,
        track: 1,
        role: 0,
        channel: 0,
        kind,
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
        count_in: None,
        lane: None,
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
            assert_eq!(stream.midi.push(GENERATION, frame, &[midi(kind)]), 1);
        }
        for change in changes {
            recorder.follow_loop(change).unwrap();
            assert!((stream.session).project_tempo(GENERATION, change.clone()));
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
                std::slice::from_ref(&change),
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
        count_in: None,
        lane: None,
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

/// A hand writes a step into the lane in one lap, and an earlier step in the next. The lane leads
/// every lap, so each plays at the opening tempo again until its first step.
#[test]
fn a_tempo_written_to_the_lane_leads_every_lap_from_its_step() {
    let mut session = project(json!([]), fixed());
    let mut write = |points: &[(f64, f64)]| {
        let lane = (points.iter())
            .map(|&(beat, value)| AutomationBreakpoint {
                beat,
                value,
                curve: 0.,
            })
            .collect();
        session.apply_recorded_tempo(session.stamp(), lane).unwrap();
        let points = (points.iter())
            .map(|&(beat, bpm)| TempoPoint {
                beat,
                bpm,
                curve: 0.,
            })
            .collect::<Vec<_>>();
        Arc::new(TempoMap::from_points(&points).unwrap())
    };
    let written = |frame, position, map: &Arc<TempoMap>, previous, before| {
        let (beat, region) = LoopRegion::keep_time(map, LOOP, RATE, position);
        ProjectTempo {
            frame,
            beat,
            bpm: map.clock_bpm(beat),
            previous,
            held: false,
            region: Some(region),
            count_in: None,
            lane: Some(TempoLane {
                map: Arc::clone(map),
                before,
            }),
        }
    };
    // Beat 6 comes a second into the lap, and the last two beats take 0.8 seconds at 150 BPM. The
    // playhead wraps on frame 182,400. The second step is on beat 5, half a second into lap 1.
    let first = write(&[(0., 120.), (6., 120.), (6., 150.)]);
    let wrap = START + 86_400;
    let at = wrap + 24_000;
    let second = write(&[(0., 120.), (5., 120.), (5., 60.), (6., 60.), (6., 150.)]);
    let changes = [
        written(EDIT, EDIT, &first, Some(120.), LaneLead::Fixed(120.)),
        written(at, START + 24_000, &second, None, LaneLead::Lane(first)),
    ];
    // Lap 1 goes on for a second at 60 BPM and 0.8 at 150, to frame 316,800. Lap 2 repeats it.
    let next = at + 48_000 + 38_400;
    assert_eq!(next, 292_800);
    let played = notes(&[
        // Beat 5 to beat 7 across the first step.
        (60, START + 24_000, EDIT + 19_200),
        // Beat 5.5 to beat 7 across the second pair of steps.
        (61, at + 24_000, at + 48_000 + 19_200),
        // Beat 4.5 to beat 5.5 in lap 2.
        (62, next + 12_000, next + 48_000),
    ]);
    let end = next + 60_000;
    for audio in [true, false] {
        for recording in take(
            config(START, audio, MidiMode::Overdub),
            &changes,
            &played,
            end,
            |_| {},
        ) {
            let document = recording
                .prepare_for_adoption(&session, session.stamp())
                .unwrap()
                .0;
            let manifest = document.manifest();
            assert_eq!(manifest["master"], session.document().manifest()["master"]);
            assert_eq!(manifest["transport"]["bpm"], 120);
            assert_notes(&document, &[(60, 5., 2.), (61, 5.5, 1.5), (62, 4.5, 1.)]);
            if !audio {
                continue;
            }
            // Every audio lap lies from the loop start on the lane that the take ended on.
            let clips = manifest["tracks"][0]["audioClips"].as_array().unwrap();
            let takes = recording.takes();
            let last = takes.last().unwrap().frame_count;
            assert_eq!(number(&clips[0]["startBeat"]), 4.);
            if clips.len() > 1 {
                let beat = second.frame_to_beat(START + last, RATE);
                assert!((number(&clips[1]["startBeat"]) - beat).abs() < 1e-9);
            }
            for (take, first) in takes.iter().zip([START, START + LAP, START + 2 * LAP]) {
                assert_eq!(take.audio[0].missing_frames, 0);
                let wav = ndms_media::Audio::read(&take.audio[0].path).unwrap();
                for (frame, pcm) in (first..).zip(&wav.frames) {
                    assert_eq!(*pcm, level(frame), "frame {frame}");
                }
            }
        }
    }
}

#[test]
fn a_faster_lane_that_passes_the_loop_end_opens_another_lap() {
    // Beat 7.9 at 120 BPM. The callback plays the 300 BPM that starts there 2,000 frames later,
    // when the loop has been over for 1,040.
    let step = 7.9;
    let map = Arc::new(
        TempoMap::from_points(
            &[(0., 120.), (step, 120.), (step, 300.)].map(|(beat, bpm)| TempoPoint {
                beat,
                bpm,
                curve: 0.,
            }),
        )
        .unwrap(),
    );
    let at = map.beat_to_frame(step, RATE) + 2_000;
    let (beat, region) = LoopRegion::keep_time(&map, LOOP, RATE, at);
    assert!(region.wrapped);
    let opening = TempoMap::constant(120.).unwrap();
    let span = RecordingSpan {
        start: START,
        punch_in: None,
        punch_out: None,
        loop_frames: Some(LAP),
        project_loop: Some(ProjectLoop {
            start_frame: START,
            audio_first_frame: START,
        }),
    };
    let mut clock = LoopClock::over_project_loop(span, RATE).unwrap();
    clock
        .edit(&ProjectTempo {
            frame: at,
            beat,
            bpm: map.clock_bpm(beat),
            previous: Some(120.),
            held: false,
            region: Some(region),
            count_in: None,
            lane: Some(TempoLane {
                map: Arc::clone(&map),
                before: LaneLead::Fixed(120.),
            }),
        })
        .unwrap();
    assert_eq!((clock.lap_at(at - 1), clock.lap_at(at)), (0, 1));
    assert!((clock.beat(&opening, at) - 4.).abs() < 1e-12);
    let left = map.frame_to_beat(at, RATE);
    assert!((clock.reached(&opening, at) - left).abs() < 1e-9);
    // The lap that opens there plays at 120 BPM until the step.
    assert!((clock.bpm(&opening, at) - 120.).abs() < 1e-12);
    let half = at + 48_000;
    assert!((clock.beat(&opening, half) - 6.).abs() < 1e-9);
    assert!((clock.bpm(&opening, at + 93_700) - 300.).abs() < 1e-12);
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
                std::slice::from_ref(&change),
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

/// Two clocks for the same laps: `LoopClock`, and a playhead that moves one frame at a time.
#[test]
fn the_laps_match_a_playhead_that_steps_every_frame() {
    // Every tempo puts whole frames in a beat.
    const TEMPOS: [f64; 6] = [60., 75., 100., 150., 240., 300.];
    let (rate, beats, begin) = (1_000, [2., 4.], 1_200);
    let opening = TempoMap::constant(120.).unwrap();
    let frame_of = |beat: f64, bpm: f64| beat * 60. * f64::from(rate) / bpm;
    let beat_of = |sample: f64, bpm: f64| sample * bpm / 60. / f64::from(rate);
    let mut seed = 0x2545_f491_4f6c_dd1d_u64;
    let mut random = |sides: u64| {
        seed ^= seed << 13;
        seed ^= seed >> 7;
        seed ^= seed << 17;
        seed % sides
    };
    let (mut on_a_wrap, mut twice, mut forced, mut back) = (0, 0, 0, 0);
    for _ in 0..40 {
        let span = RecordingSpan {
            start: begin,
            punch_in: None,
            punch_out: None,
            loop_frames: Some(1_000),
            project_loop: Some(ProjectLoop {
                start_frame: 1_000,
                audio_first_frame: begin,
            }),
        };
        let mut clock = LoopClock::over_project_loop(span, rate).unwrap();
        let (mut sample, mut bpm, mut lap) = (begin as f64, 120., 0);
        // The beat, tempo and lap of every frame, and each place where the playhead went back.
        let (mut played, mut jumps) = (Vec::new(), Vec::new());
        for frame in begin..begin + 12_000 {
            let reached = beat_of(sample, bpm);
            let mut opened = None;
            if sample > frame_of(beats[1], bpm) - 0.5 {
                (sample, lap, opened) = (frame_of(beats[0], bpm), lap + 1, Some(reached));
            }
            let wrapped = opened.is_some();
            let edits = if random(700) == 0 || (wrapped && random(3) == 0) {
                1 + random(2)
            } else {
                0
            };
            on_a_wrap += u64::from(wrapped && edits > 0);
            twice += u64::from(edits > 1);
            for _ in 0..edits {
                let next = TEMPOS[random(6) as usize];
                let map = TempoMap::constant(next).unwrap();
                let held = random(4) == 0;
                let (beat, region) = if held {
                    let beat = beat_of(sample.round(), bpm);
                    sample = frame_of(beat, next);
                    (beat, LoopRegion::at_beat(&map, beats, rate, beat, beat))
                } else {
                    sample = sample.round();
                    if !wrapped {
                        opened = opened.map(|left: f64| left * next / bpm);
                    }
                    let kept = beat_of(sample, next);
                    if sample >= frame_of(beats[1], next) {
                        sample = frame_of(beats[0], next);
                        if opened.is_none() {
                            (lap, opened, forced) = (lap + 1, Some(kept), forced + 1);
                        }
                    }
                    LoopRegion::keep_time(&map, beats, rate, clock.position(frame))
                };
                bpm = next;
                let change = ProjectTempo {
                    frame,
                    beat,
                    bpm,
                    previous: None,
                    held,
                    region: Some(region),
                    count_in: None,
                    lane: None,
                };
                clock.edit(&change).unwrap();
            }
            let landed = beat_of(sample.round(), bpm);
            if let Some(left) = opened {
                jumps.push((frame, left, landed));
            } else if edits > 0 && landed < reached - 0.0025 - 1e-9 {
                back += 1;
                jumps.push((frame, reached, landed));
            }
            played.push((frame, sample.round() as u64, landed, bpm, lap, opened));
            sample += 1.;
        }
        // A kept beat can fall between two frames, which are longest at the fastest tempo.
        let slack = 0.5 * beat_of(1., 300.) + 1e-9;
        for (frame, position, beat, bpm, lap, opened) in played {
            assert_eq!(clock.position(frame), position, "frame {frame}");
            assert_eq!(clock.lap_at(frame), lap, "frame {frame}");
            assert_eq!(clock.bpm(&opening, frame), bpm, "frame {frame}");
            assert!((clock.beat(&opening, frame) - beat).abs() < 1e-9);
            let reached = clock.reached(&opening, frame);
            assert!((reached - opened.unwrap_or(beat)).abs() <= slack, "{frame}");
            let part = clock.unrolled(frame).unwrap();
            assert_eq!((part.index as u64, part.frame), (lap, frame + lap));
            assert!((clock.unrolled_beat(&opening, part.frame) - beat).abs() < 1e-9);
        }
        for frames in [begin + 1..begin + 12_000, begin + 3_000..begin + 7_500] {
            let expected = jumps.iter().filter(|jump| frames.contains(&jump.0));
            // Rounding a kept beat to its frame is no return.
            let mut actual = clock.jumps(&opening, frames.clone());
            actual.retain(|jump| jump.1 - jump.2 > slack);
            assert_eq!(
                actual.iter().map(|jump| jump.0).collect::<Vec<_>>(),
                expected.clone().map(|jump| jump.0).collect::<Vec<_>>()
            );
            for (a, b) in actual.iter().zip(expected) {
                assert!(
                    (a.1 - b.1).abs() <= slack && (a.2 - b.2).abs() < 1e-9,
                    "{a:?} {b:?}"
                );
            }
        }
    }
    assert!(on_a_wrap > 20 && twice > 20 && forced > 20 && back > 20);
}

#[test]
fn a_lap_that_an_edit_cuts_ends_where_it_was_heard() {
    // The playhead has played up to beat 6 when 300 BPM takes it from beat 15 to beat 4.
    let change = edit(EDIT, EDIT, 300., 120.);
    for recording in take(
        config(START, false, MidiMode::Overdub),
        &[change],
        &notes(&[(60, 120_000, 130_000)]),
        EDIT + 4_800,
        |_| {},
    ) {
        let document = place(&recording, 300.);
        let clip = &document.manifest()["tracks"][1]["midiClips"][0];
        let end = number(&clip["startBeat"]) + number(&clip["lengthBeats"]);
        assert!((end - 6.).abs() < 1e-9, "{clip}");
    }
}

#[test]
fn an_earlier_take_lands_at_the_tempo_of_a_later_edit() {
    let change = edit(START + LAP + 24_000, START + 24_000, 150., 120.);
    for mut recording in take(
        config(START, true, MidiMode::Overdub),
        &[change],
        &[],
        START + 2 * LAP,
        |_| {},
    ) {
        recording.select_take(0).unwrap();
        let document = place(&recording, 150.);
        let track = &document.manifest()["tracks"][0];
        for take in track["takes"].as_array().unwrap() {
            assert_eq!(number(&take["originBeat"]), 4.);
        }
        let clips = track["audioClips"].as_array().unwrap();
        assert_eq!(clips.len(), 1);
        assert_eq!(number(&clips[0]["startBeat"]), 4.);
        assert_eq!(clips[0]["lengthFrames"], LAP);
    }
}

#[test]
fn a_controller_lane_takes_each_lap_up_to_its_moved_end() {
    let wheel = |frame, value| {
        let kind = MidiEventKind::ControlChange {
            controller: 1,
            value,
        };
        (frame, kind)
    };
    // Beats 5 and 7.75 of lap 0, then beat 6.5 of lap 1, which the take ends half a beat later.
    let events = [wheel(120_000, 32), wheel(148_800, 64), wheel(201_600, 96)];
    let change = edit(EDIT, EDIT, 150., 120.);
    let document = project(json!([]), fixed()).document().clone();
    let mut manifest = document.manifest().clone();
    manifest["transport"]["bpm"] = json!(150);
    manifest["tracks"][1]["automation"] = json!([{"target": 7, "paramIndex": 1, "points": [
        {"beat": 0, "value": 0.1}, {"beat": 9, "value": 0.1}, {"beat": 9, "value": 0.2}
    ]}]);
    let session = ProjectSession::new(document.with_manifest(manifest).unwrap());
    for recording in take(
        config(START, false, MidiMode::Overdub),
        std::slice::from_ref(&change),
        &events,
        211_200,
        |_| {},
    ) {
        let placed = recording.prepare_for_adoption(&session, session.stamp());
        let document = placed.unwrap().0;
        let lane = &document.manifest()["tracks"][1]["automation"][0];
        let points = lane["points"].as_array().unwrap();
        let value = |step: u8| f64::from(step) / 127.;
        // Lap 1 goes on from the last value of lap 0, and leaves what it did not reach.
        for (beat, expected) in [
            (3.9, 0.1),
            (4.1, value(64)),
            (6.4, value(64)),
            (6.6, value(96)),
            (6.9, value(96)),
            (7.76, value(64)),
            (7.9, value(64)),
            (9.5, 0.2),
        ] {
            let next = points.partition_point(|point| number(&point["beat"]) <= beat);
            let actual = number(&points[next - 1]["value"]);
            assert!((actual - expected).abs() < 1e-6, "beat {beat}: {lane}");
        }
    }
}

#[test]
fn a_loop_take_counted_in_at_another_tempo_opens_its_laps_there() {
    // Beat 5 at 120 BPM. The count-in's edit comes with one beat left.
    let begin = 120_000;
    let left = 24_000;
    let count_in = |bpm: f64| {
        let map = TempoMap::constant(bpm).unwrap();
        let beat = map.frame_to_beat(begin, RATE);
        ProjectTempo {
            frame: begin,
            beat,
            bpm,
            previous: Some(120.),
            held: false,
            region: Some(LoopRegion::waiting(&map, LOOP, RATE, beat)),
            count_in: Some(left),
            lane: None,
        }
    };
    // Keys before the take as (pitch, on, off) in frames of 120 BPM that were left, then keys in it.
    let before = [(60, 48_000, 36_000), (61, 12_000, 6_000)];
    for (bpm, played, expected) in [
        // The take starts on beat 6.25 at 150 BPM and wraps 33,600 frames later.
        (
            150.,
            vec![(62, 9_600, 19_200), (63, 28_800, 43_200)],
            vec![
                (60, 3., 0.5),
                (61, 5.75, 0.25),
                (62, 6.75, 0.5),
                (63, 4., 0.5),
                (63, 7.75, 0.25),
            ],
        ),
        // Beat 10 at 240 BPM is past the loop end, so the take starts from beat 4.
        (
            240.,
            vec![(62, 0, 12_000), (63, 42_000, 60_000)],
            vec![
                (60, 3., 0.5),
                (61, 9.5, 0.25),
                (62, 4., 1.),
                (63, 4., 1.),
                (63, 7.5, 0.5),
            ],
        ),
    ] {
        let change = count_in(bpm);
        assert_eq!(change.region.unwrap().wrapped, bpm == 240.);
        for finish in [true, false] {
            let root = tempfile::tempdir().unwrap();
            let plan = config(begin, true, MidiMode::Overdub);
            let (mut stream, mut recorder) =
                open_arrangement_with_midi_previews(root.path(), plan, None, None).unwrap();
            let end = begin + 120_000;
            for (pitch, on, off) in before {
                for (frames, down) in [(on, true), (off, false)] {
                    let event = [midi(key(pitch, down))];
                    assert_eq!(stream.midi.push_pickup(GENERATION, frames, &event), 1);
                }
            }
            recorder.follow_loop(&change).unwrap();
            assert!((stream.session).project_tempo(GENERATION, change.clone()));
            recorder.complete_count_in().unwrap();
            for (frame, kind) in notes(&played) {
                assert_eq!(
                    stream.midi.push(GENERATION, begin + frame, &[midi(kind)]),
                    1
                );
            }
            let pcm = (begin..end).map(level).collect::<Vec<_>>();
            assert_eq!(stream.audio[0].push(GENERATION, begin, &pcm), pcm.len());
            let directory = recorder.directory().to_owned();
            assert!(recorder.flush());
            // The loop plays the same notes back while the take goes on.
            let mut session = project(json!([]), fixed());
            session
                .apply_manual(session.stamp(), &[Command::SetTempo { bpm }])
                .unwrap();
            let opening = TempoMap::constant(120.).unwrap();
            let deadline = Instant::now() + Duration::from_secs(10);
            let heard = loop {
                // The writer shares its notes a little after it flushes them.
                let heard = recorder
                    .midi_replay(end - 1)
                    .map(|replay| (replay.prepare(session.document(), &opening, RATE)).unwrap());
                match heard {
                    Some(heard) if recorded(&heard).len() == expected.len() => break heard,
                    heard => assert!(
                        Instant::now() < deadline,
                        "{:?}",
                        heard.map(|h| recorded(&h))
                    ),
                }
                std::thread::sleep(Duration::from_millis(2));
            };
            assert_notes(&heard, &expected);
            let take = if finish {
                recorder.finish(end).unwrap()
            } else {
                drop(recorder);
                journal::recover_after_drop(&directory).unwrap()
            };
            let document = place(&take, bpm);
            assert_notes(&document, &expected);

            // The audio keeps the laps of 120 BPM: EngineRecording.cpp 201-240.
            let frames = (take.takes().iter()).map(|take| take.frame_count);
            assert_eq!(frames.collect::<Vec<_>>(), [LAP - 24_000, 48_000]);
            let track = &document.manifest()["tracks"][0];
            let beat = |frames: u64| 4. + frames as f64 * bpm / (60. * f64::from(RATE));
            assert_eq!(number(&track["takes"][0]["originBeat"]), beat(24_000));
            assert_eq!(number(&track["takes"][1]["originBeat"]), 4.);
        }
    }
}
