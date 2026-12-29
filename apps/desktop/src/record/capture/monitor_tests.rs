// SPDX-License-Identifier: AGPL-3.0-only

//! What a MIDI port sounds like while a take records it.

use super::*;
use crate::midi_inputs::Subscription;
use crate::record::stepped::{BLOCK, SteppedClock};
use crate::record::{Phase, RecordingAction};
use crate::{Action, Desktop, Workspace};
use eframe::egui::{Context, Event, RawInput};
use serde_json::json;

const RATE: f64 = 48_000.0;
/// 120 BPM.
const BEAT: usize = 24_000;
const PORT: i32 = 42;
const OTHER: i32 = 43;

struct Studio {
    ctx: Context,
    app: Desktop,
    clock: SteppedClock,
    ports: BTreeMap<i32, Subscription>,
    /// The host time of the take's first frame, and the rendered frames before it.
    origin: Option<(u64, usize)>,
    _recovery: tempfile::TempDir,
}

fn track(fields: Value) -> Value {
    let mut track = json!({"type":1, "armed":true, "instrument":{"kind":0}});
    track
        .as_object_mut()
        .unwrap()
        .extend(fields.as_object().unwrap().clone());
    track
}

impl Studio {
    fn new(tracks: Value, transport: Value) -> Self {
        let ctx = Context::default();
        crate::theme::install_offscreen(&ctx, false);
        let recovery = tempfile::tempdir().unwrap();
        let mut song = json!({"bpm":120});
        song.as_object_mut()
            .unwrap()
            .extend(transport.as_object().unwrap().clone());
        let document = ndms_project::ProjectDocument::new()
            .with_manifest(json!({"formatVersion":39, "transport":song, "tracks":tracks}))
            .unwrap();
        let mut app = Desktop::empty(None, vec![]);
        app.workspace = Some(Workspace::new(document, &ctx, false));
        app.show_welcome = false;
        app.recording.recovery_root = Some(recovery.path().to_owned());
        let ports = [PORT, OTHER].map(|id| {
            app.settings.current.set_performance_midi_input(id, true);
            (id, Subscription::port_for_test(id))
        });
        let clock = SteppedClock::connect(&mut app);
        let mut studio = Self {
            ctx,
            app,
            clock,
            ports: ports.into(),
            origin: None,
            _recovery: recovery,
        };
        studio.run(2);
        studio
    }

    /// Render one block, then let the window look at its inputs.
    fn step(&mut self) {
        let before = self.clock.heard().len();
        self.clock.step(&mut self.app);
        if self.origin.is_none()
            && let Phase::Capturing(capture) = &self.app.recording.phase
            && let Some(host) = capture.test_take_host_time()
        {
            self.origin = Some((host, before));
        }
        self.window(vec![]);
    }

    fn window(&mut self, events: Vec<Event>) {
        let app = &mut self.app;
        let input = RawInput {
            events,
            ..Default::default()
        };
        let _ = self.ctx.run(input, |ctx| {
            app.tick(ctx);
            app.typing_input(ctx);
            app.play_selected_ports(ctx);
        });
    }

    fn run(&mut self, blocks: usize) {
        for _ in 0..blocks {
            self.step();
        }
    }

    fn record(&mut self) {
        self.origin = None;
        self.app
            .dispatch(Action::Recording(RecordingAction::Start), &self.ctx);
        assert!(
            self.app.recording.capturing(),
            "{:?}",
            self.app.recording.message
        );
    }

    /// Send a message now, between two blocks.
    fn send(&mut self, port: i32, bytes: [u8; 3]) -> usize {
        let now = self.clock.heard().len();
        let host = match self.origin {
            Some((host, start)) => host_time_after(host, (now - start) as i64),
            None => ndms_io::midi_host_time(),
        };
        let word = u32::from_be_bytes([0x20, bytes[0], bytes[1], bytes[2]]);
        self.ports[&port].queue_packet_for_test(ndms_io::MidiEvent::new(host, &[word]).unwrap());
        self.window(vec![]);
        now
    }

    /// The note that a key held between two frames of `heard` lands, `lead` frames after Record.
    fn landed(&self, (from, until): (usize, usize), lead: usize) -> (u64, i64, i64) {
        let start = (self.origin.unwrap().1 + lead) as i64;
        (60, from as i64 - start, until as i64 - start)
    }

    fn stop(&mut self) {
        self.app
            .dispatch(Action::Recording(RecordingAction::Stop), &self.ctx);
        let Self {
            ctx, app, clock, ..
        } = self;
        clock.run_until(app, "the landed take", |app| {
            app.recording_tick(ctx);
            !app.recording.capturing() && matches!(app.recording.phase, Phase::Review(_))
        });
        let Phase::Review(review) = &self.app.recording.phase else {
            unreachable!("waited for the take")
        };
        assert!(
            review.applied.is_some(),
            "{:?} {:?}",
            review.report.problem,
            self.app.recording.message
        );
    }

    /// Each landed note as (pitch, first frame, last frame) of the song. A pickup starts before 0.
    fn notes(&self, track: usize) -> Vec<(u64, i64, i64)> {
        let session = &self.app.workspace.as_ref().unwrap().session;
        let frame = |beat: f64| (beat * BEAT as f64).round() as i64;
        crate::song::array(&session.document().manifest()["tracks"][track]["midiClips"])
            .iter()
            .flat_map(|clip| {
                let start = clip["startBeat"].as_f64().unwrap_or(0.);
                crate::song::array(&clip["notes"]).iter().map(move |note| {
                    let from = start + note["start"].as_f64().unwrap();
                    (
                        note["pitch"].as_u64().unwrap(),
                        frame(from),
                        frame(from + note["length"].as_f64().unwrap()),
                    )
                })
            })
            .collect()
    }
}

/// The host time that is `frames` of audio after `origin`.
fn host_time_after(origin: u64, frames: i64) -> u64 {
    let after = |ticks: u64| {
        ndms_io::midi_host_delta_frames(origin, origin + ticks, RATE as u32).unwrap() < frames
    };
    let mut low = 0;
    let mut high = 1;
    while after(high) {
        high *= 2;
    }
    while low < high {
        let middle = low + (high - low) / 2;
        if after(middle) {
            low = middle + 1;
        } else {
            high = middle;
        }
    }
    origin + low
}

fn loudness(samples: &[f32]) -> f32 {
    samples
        .iter()
        .fold(0., |peak, sample| peak.max(sample.abs()))
}

/// The largest difference and where it is.
fn difference(left: &[f32], right: &[f32]) -> (f32, usize) {
    assert_eq!(left.len(), right.len());
    left.iter()
        .zip(right)
        .map(|(left, right)| (left - right).abs())
        .enumerate()
        .fold(
            (0., 0),
            |worst, (at, gap)| {
                if gap > worst.0 { (gap, at) } else { worst }
            },
        )
}

/// One key held for `down` blocks and heard for `after` more, on a transport at rest.
fn played_at_rest(tracks: Value, down: usize, after: usize) -> Vec<f32> {
    let mut studio = Studio::new(tracks, json!({}));
    let from = studio.send(PORT, [0x90, 60, 100]);
    studio.run(down);
    studio.send(PORT, [0x80, 60, 0]);
    studio.run(after);
    let heard = studio.clock.heard()[from..].to_vec();
    assert!(loudness(&heard) > 1e-3);
    heard
}

/// Play one key during the take and return where it went down and came up.
fn play_a_key(studio: &mut Studio, port: i32) -> (usize, usize) {
    let from = studio.send(port, [0x90, 60, 100]);
    studio.run(20);
    let until = studio.send(port, [0x80, 60, 0]);
    studio.run(20);
    (from, until)
}

fn assert_silent(studio: &mut Studio) {
    let from = studio.clock.heard().len() + BLOCK as usize;
    studio.run(50);
    assert_eq!(loudness(&studio.clock.heard()[from..]), 0.);
}

#[test]
fn f0863_a_port_sounds_at_the_recorded_time_of_each_note() {
    let expected = played_at_rest(json!([track(json!({}))]), 20, 20);
    let audio = |monitor| json!({"type":0, "monitor":monitor});
    for others in [vec![], vec![audio(false)], vec![audio(true)]] {
        let mut tracks = vec![track(json!({}))];
        tracks.extend(others);
        let mut studio = Studio::new(Value::Array(tracks), json!({}));
        studio.record();
        studio.run(10);
        let (from, until) = play_a_key(&mut studio, PORT);
        let heard = studio.clock.heard();
        assert_eq!(loudness(&heard[..from]), 0.);
        assert_eq!(difference(&heard[from..], &expected), (0., 0));
        studio.stop();
        assert_eq!(studio.notes(0), [studio.landed((from, until), 0)]);
        assert_silent(&mut studio);
    }
}

#[test]
fn f0863_each_track_of_a_take_sounds_from_its_own_ports() {
    let listens = |port| json!({"midiInputUid": crate::record::midi_source_uid(port)});
    let tracks = json!([
        track(json!({})),
        track(listens(PORT)),
        track(listens(OTHER)),
        track(json!({"armed":false})),
    ]);
    let one = played_at_rest(json!([track(json!({}))]), 20, 20);
    let two: Vec<_> = one.iter().map(|sample| sample * 2.).collect();
    for (port, sounding) in [(PORT, [0, 1]), (OTHER, [0, 2])] {
        let mut studio = Studio::new(tracks.clone(), json!({}));
        studio.record();
        studio.run(10);
        let (from, until) = play_a_key(&mut studio, port);
        let (gap, at) = difference(&studio.clock.heard()[from..], &two);
        assert!(gap < 1e-6, "{gap} at {at}");
        studio.stop();
        for index in 0..4 {
            let landed = if sounding.contains(&index) {
                vec![studio.landed((from, until), 0)]
            } else {
                vec![]
            };
            assert_eq!(studio.notes(index), landed, "track {index}");
        }
        assert_silent(&mut studio);
    }
}

#[test]
fn f0863_a_port_sounds_over_a_count_in() {
    let take = |play: bool| {
        let mut studio = Studio::new(json!([track(json!({}))]), json!({}));
        studio.app.recording.settings.count_in_bars = 1;
        studio.record();
        studio.run(10);
        let from = studio.clock.heard().len();
        let mut key = (from, from);
        if play {
            key = play_a_key(&mut studio, PORT);
        } else {
            studio.run(40);
        }
        assert!(studio.app.playback.slot_count_pending());
        (studio.clock.heard()[from..].to_vec(), key, studio)
    };
    let expected = played_at_rest(json!([track(json!({}))]), 20, 20);
    let (click, ..) = take(false);
    let (both, key, mut studio) = take(true);
    let heard: Vec<_> = both.iter().zip(&click).map(|(a, b)| a - b).collect();
    let (gap, at) = difference(&heard, &expected);
    assert!(gap < 1e-6, "{gap} at {at}");
    // The pickup lands before the downbeat, one bar after Record.
    let bar = 4 * BEAT;
    studio.run(bar / BLOCK as usize);
    assert!(!studio.app.playback.slot_count_pending());
    studio.stop();
    assert_eq!(studio.notes(0), [studio.landed(key, bar)]);
    assert_silent(&mut studio);
}

#[test]
fn f0863_a_loop_take_sounds_each_pass_once() {
    let blocks = |beats: f64| (beats * BEAT as f64 / BLOCK as f64).round() as usize;
    let expected = played_at_rest(json!([track(json!({}))]), 20, 20);
    let mut studio = Studio::new(
        json!([track(json!({}))]),
        json!({"loopOn":true, "loopStart":0.0, "loopEnd":4.0}),
    );
    studio.record();
    studio.run(blocks(1.));
    let (from, until) = play_a_key(&mut studio, PORT);
    assert_eq!(
        difference(&studio.clock.heard()[from..], &expected),
        (0., 0)
    );
    // The next pass plays the note that the first one recorded, and nothing else.
    studio.run(blocks(4.));
    let heard = studio.clock.heard();
    let again = from + 4 * BEAT;
    assert_eq!(loudness(&heard[from + expected.len()..again]), 0.);
    let (gap, at) = difference(&heard[again..again + expected.len()], &expected);
    assert!(gap < 1e-3, "{gap} at {at}");
    studio.stop();
    assert_eq!(studio.notes(0), [studio.landed((from, until), 0)]);
    assert_silent(&mut studio);
}

#[test]
fn f0863_a_key_held_through_record_and_stop_ends_when_it_is_let_go() {
    let mut studio = Studio::new(json!([track(json!({}))]), json!({}));
    studio.send(PORT, [0x90, 60, 100]);
    studio.run(10);
    let before = studio.clock.heard().len();
    studio.record();
    studio.run(20);
    let heard = &studio.clock.heard()[before..];
    for (block, samples) in heard.chunks(BLOCK as usize).enumerate() {
        assert!(
            loudness(samples) > 1e-3,
            "silent {block} blocks after Record"
        );
    }
    studio
        .app
        .dispatch(Action::Recording(RecordingAction::Stop), &studio.ctx);
    studio.run(5);
    studio.send(PORT, [0x80, 60, 0]);
    studio.run(50);
    assert_silent(&mut studio);
}
