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

/// Something that can hold a key.
#[derive(Clone, Copy, Debug, PartialEq)]
enum Player {
    Port,
    Keyboard,
    Gamepad,
    Remote,
}

const PLAYERS: [Player; 4] = [
    Player::Port,
    Player::Keyboard,
    Player::Gamepad,
    Player::Remote,
];

struct Studio {
    ctx: Context,
    app: Desktop,
    clock: SteppedClock,
    ports: BTreeMap<i32, Subscription>,
    /// Whether the first gamepad button is down, once a gamepad is connected.
    pad: Option<bool>,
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
            pad: None,
            origin: None,
            _recovery: recovery,
        };
        studio.run(2);
        studio
    }

    /// Render one block, then let the window look at its inputs.
    fn step(&mut self) {
        let before = self.clock.heard().len();
        self.clock.step();
        if self.origin.is_none()
            && let Phase::Capturing(capture) = &self.app.recording.phase
            && let Some(host) = capture.test_take_host_time()
        {
            self.origin = Some((host, before));
        }
        self.window(vec![]);
    }

    fn window(&mut self, events: Vec<Event>) {
        self.sample_pad();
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

    /// Press Record with no armed track. It arms the selected one and waits for its graph.
    fn record_at_rest(&mut self) {
        self.origin = None;
        let Self {
            ctx, app, clock, ..
        } = self;
        app.dispatch(Action::Recording(RecordingAction::Start), ctx);
        clock.run_until(app, "the take on the armed track", |app| {
            let _ = ctx.run(RawInput::default(), |ctx| {
                app.tick(ctx);
                app.typing_input(ctx);
                app.play_selected_ports(ctx);
            });
            app.recording.capturing()
        });
    }

    /// The host time between the last rendered block and the next one.
    fn host_time(&self) -> u64 {
        match self.origin {
            Some((host, start)) => host_time_after(host, (self.clock.heard().len() - start) as i64),
            None => crate::record::stepped::host_time(),
        }
    }

    fn connect_pad(&mut self) {
        self.app.settings.current.synthetic_gamepads = true;
        self.app.settings.current.gamepad_enabled = true;
        self.app.recording.settings.gamepad = true;
        self.window(vec![]);
        self.pad = Some(false);
        self.window(vec![]);
    }

    fn sample_pad(&mut self) {
        let Some(down) = self.pad else { return };
        let mut buttons = [false; 12];
        buttons[0] = down;
        let sample = ndms_io::gamepad::Sample {
            token: 1,
            name: c"Synthetic controller",
            buttons,
            axes: [0.; 6],
        };
        let at = self.host_time();
        self.app.playback.sample_gamepads(&[sample], at);
    }

    /// Press or let go of middle C.
    fn key(&mut self, player: Player, down: bool) -> usize {
        let now = self.clock.heard().len();
        match player {
            Player::Port => return self.send(PORT, [if down { 0x90 } else { 0x80 }, 60, 100]),
            Player::Keyboard => self.window(vec![Event::Key {
                key: eframe::egui::Key::A,
                physical_key: None,
                pressed: down,
                repeat: false,
                modifiers: Default::default(),
            }]),
            Player::Gamepad => {
                self.pad = Some(down);
                self.window(vec![]);
            }
            Player::Remote => self.phone(7, down),
        }
        now
    }

    /// Press or let go of middle C on one of the phones.
    fn phone(&mut self, connection: u64, down: bool) {
        let host_time = Some(self.host_time());
        let app = &mut self.app;
        let session = &app.workspace.as_ref().unwrap().session;
        let track = session.track_id(0).unwrap();
        let event = ndms_remote::RemoteEvent {
            host_time,
            connection,
            generation: session.stamp().generation,
            action: if down {
                ndms_remote::HostAction::NoteOn {
                    track,
                    pitch: 60,
                    velocity: 100. / 127.,
                }
            } else {
                ndms_remote::HostAction::NoteOff { track, pitch: 60 }
            },
        };
        app.playback
            .remote_input(session, &event, &mut app.recording);
        assert_eq!(app.playback.error, None);
        self.window(vec![]);
    }

    /// Send a message now, between two blocks.
    fn send(&mut self, port: i32, bytes: [u8; 3]) -> usize {
        let now = self.clock.heard().len();
        let host = self.host_time();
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

/// Every player presses the key in turn, and `last` lets go last.
fn share_a_key(studio: &mut Studio, players: &[Player], last: Player) -> (usize, usize) {
    let from = studio.clock.heard().len();
    for &player in players {
        studio.key(player, true);
        studio.run(5);
    }
    for &player in players.iter().filter(|&&player| player != last) {
        studio.key(player, false);
        studio.run(5);
    }
    let until = studio.key(last, false);
    studio.run(20);
    (from, until)
}

#[test]
fn f0863_every_player_on_a_key_shares_one_note_at_rest() {
    let tracks = json!([track(json!({}))]);
    let blocks = 5 * (2 * PLAYERS.len() - 1);
    let expected = played_at_rest(tracks.clone(), blocks, 20);
    for last in PLAYERS {
        let mut studio = Studio::new(tracks.clone(), json!({}));
        studio.connect_pad();
        let (from, _) = share_a_key(&mut studio, &PLAYERS, last);
        let heard = &studio.clock.heard()[from..];
        assert_eq!(difference(heard, &expected), (0., 0), "{last:?}");
        assert_silent(&mut studio);
    }
}

#[test]
fn f0863_players_on_a_key_record_the_note_they_play() {
    // A computer key has the time of its frame, which a stepped clock does not follow.
    let players = [Player::Port, Player::Gamepad, Player::Remote];
    let tracks = json!([track(json!({}))]);
    let expected = played_at_rest(tracks.clone(), 5 * (2 * players.len() - 1), 20);
    for last in players {
        let mut studio = Studio::new(tracks.clone(), json!({}));
        studio.connect_pad();
        studio.record();
        studio.run(10);
        let key = share_a_key(&mut studio, &players, last);
        let heard = &studio.clock.heard()[key.0..];
        assert_eq!(difference(heard, &expected), (0., 0), "{last:?}");
        studio.stop();
        assert_eq!(studio.notes(0), [studio.landed(key, 0)], "{last:?}");
        assert_silent(&mut studio);
    }
}

/// Phones address a track, so they are one player (RenderLiveMidi.cpp:610): the second phone
/// strikes the held key again, as one phone that repeats it would.
#[test]
fn f0772_two_phones_on_one_key_sound_and_record_both_strikes() {
    let play = |phones: [u64; 2], recording: bool| {
        let mut studio = Studio::new(json!([track(json!({}))]), json!({}));
        if recording {
            studio.record();
        }
        studio.run(10);
        let at = phones.map(|phone| {
            let at = studio.clock.heard().len();
            studio.phone(phone, true);
            studio.run(8);
            at
        });
        let end = studio.clock.heard().len();
        for phone in phones {
            studio.phone(phone, false);
        }
        studio.run(20);
        (studio, at, end)
    };
    let (alone, [from, _], _) = play([1, 1], false);
    for recording in [false, true] {
        let (mut studio, [first, second], end) = play([1, 2], recording);
        let expected = &alone.clock.heard()[from..];
        let heard = &studio.clock.heard()[first..];
        assert_eq!(difference(heard, expected), (0., 0), "{recording}");
        if recording {
            studio.stop();
            let strikes = [(first, second), (second, end)].map(|key| studio.landed(key, 0));
            assert_eq!(studio.notes(0), strikes);
        }
        assert_silent(&mut studio);
    }
}

/// Two phones that hold one key are one key to a take that starts now.
#[test]
fn f0772_a_key_that_two_phones_hold_starts_the_take_once() {
    let mut studio = Studio::new(json!([track(json!({}))]), json!({}));
    studio.phone(1, true);
    studio.run(3);
    studio.phone(2, true);
    studio.run(3);
    studio.record();
    studio.run(20);
    let until = studio.clock.heard().len();
    studio.phone(1, false);
    studio.phone(2, false);
    studio.run(5);
    studio.stop();
    let from = studio.origin.unwrap().1;
    assert_eq!(studio.notes(0), [studio.landed((from, until), 0)]);
    assert_silent(&mut studio);
}

#[test]
fn f0863_a_key_held_at_record_starts_the_take() {
    for bars in [0, 1] {
        for player in PLAYERS {
            let mut studio = Studio::new(json!([track(json!({}))]), json!({}));
            studio.connect_pad();
            studio.app.recording.settings.count_in_bars = bars;
            studio.key(player, true);
            studio.run(5);
            studio.record();
            studio.run(20);
            let until = studio.key(player, false);
            studio.run(5);
            let lead = usize::from(bars) * 4 * BEAT;
            studio.run(lead / BLOCK as usize);
            studio.stop();
            let from = studio.origin.unwrap().1;
            let (pitch, start, end) = studio.landed((from, until), lead);
            let notes = studio.notes(0);
            assert_eq!(notes.len(), 1, "{player:?} {bars} {notes:?}");
            assert_eq!(
                (notes[0].0, notes[0].1),
                (pitch, start),
                "{player:?} {bars}"
            );
            if player == Player::Keyboard {
                assert!(notes[0].2 > start, "{bars} {notes:?}");
            } else {
                assert_eq!(notes[0].2, end, "{player:?} {bars}");
            }
            assert_silent(&mut studio);
        }
    }
}

/// RenderLiveMidi.cpp:584-592 remembers the keys of every input, armed or not, and :645-672 starts
/// a take with them.
#[test]
fn f0863_record_arms_a_track_and_starts_with_the_key_that_is_down() {
    for player in [Player::Port, Player::Keyboard, Player::Gamepad] {
        for held in [true, false] {
            let mut studio = Studio::new(json!([track(json!({"armed":false}))]), json!({}));
            studio.connect_pad();
            studio.key(player, true);
            if !held {
                studio.key(player, false);
            }
            studio.run(5);
            studio.record_at_rest();
            studio.run(20);
            let until = studio.key(player, false);
            studio.run(5);
            let key = play_a_key(&mut studio, OTHER);
            studio.stop();
            let mut notes = studio.notes(0);
            assert_eq!(notes.pop(), Some(studio.landed(key, 0)), "{player:?}");
            assert_eq!(notes.len(), usize::from(held), "{player:?} {notes:?}");
            let (_, from) = studio.origin.unwrap();
            for (pitch, start, end) in notes {
                assert_eq!((pitch, start), (60, 0), "{player:?}");
                if player == Player::Keyboard {
                    assert!(end > start, "{player:?}");
                } else {
                    assert_eq!(end, (until - from) as i64, "{player:?}");
                }
            }
            assert_silent(&mut studio);
        }
    }
}

#[test]
fn f0863_a_key_let_go_before_record_stays_out_of_the_take() {
    for player in PLAYERS {
        let mut studio = Studio::new(json!([track(json!({}))]), json!({}));
        studio.connect_pad();
        studio.key(player, true);
        studio.key(player, false);
        studio.record();
        studio.run(5);
        let key = play_a_key(&mut studio, OTHER);
        studio.stop();
        assert_eq!(studio.notes(0), [studio.landed(key, 0)], "{player:?}");
    }
}

#[test]
fn f0863_a_key_held_on_a_running_transport_keeps_the_time_it_went_down() {
    for player in [Player::Port, Player::Gamepad, Player::Remote] {
        let mut studio = Studio::new(json!([track(json!({}))]), json!({}));
        studio.connect_pad();
        studio.app.playback.play_recording_test_clock();
        studio.run(20);
        let before = crate::record::stepped::host_time();
        studio.key(player, true);
        let after = crate::record::stepped::host_time();
        studio.run(5);
        studio.record();
        let first = studio.app.playback.test_clock_position() as i64;
        studio.step();
        let (origin, _) = studio.origin.expect("the take joins the transport");
        studio.run(5);
        studio.key(player, false);
        studio.run(5);
        studio.stop();
        let pressed =
            |at| first - ndms_io::midi_host_delta_frames(at, origin, RATE as u32).unwrap();
        let notes = studio.notes(0);
        assert_eq!(notes.len(), 1, "{player:?} {notes:?}");
        let (pitch, start, end) = notes[0];
        assert_eq!((pitch, end), (60, first + 6 * BLOCK as i64), "{player:?}");
        assert!(
            (pressed(before)..=pressed(after)).contains(&start),
            "{player:?} {start} {}..{}",
            pressed(before),
            pressed(after)
        );
    }
}

#[test]
fn f0863_a_take_starts_with_the_controllers_that_are_away_from_rest() {
    let mut studio = Studio::new(json!([track(json!({}))]), json!({}));
    for bytes in [
        [0xb0, 64, 127],
        [0xb0, 1, 80],
        [0xe0, 0, 96],
        // These are back at rest.
        [0xb0, 11, 90],
        [0xb0, 11, 0],
        [0xd0, 60, 0],
        [0xd0, 0, 0],
    ] {
        studio.send(PORT, bytes);
    }
    studio.run(5);
    studio.record();
    studio.run(10);
    let key = play_a_key(&mut studio, PORT);
    studio.stop();
    assert_eq!(studio.notes(0), [studio.landed(key, 0)]);
    let expected = [
        (1, 0., 80. / 127.),
        (64, 0., 1.),
        (128, 0., f64::from(ndms_midi::normalized_wheel(96 << 7))),
    ];
    assert_eq!(first_moves(&studio), expected);
}

/// Each controller of the take with its first beat and value.
fn first_moves(studio: &Studio) -> Vec<(u64, f64, f64)> {
    let session = &studio.app.workspace.as_ref().unwrap().session;
    let clip = &session.document().manifest()["tracks"][0]["midiClips"][0];
    crate::song::array(&clip["controllers"])
        .iter()
        .map(|curve| {
            let first = |points: &str| curve[points][0].as_f64().unwrap();
            (
                curve["ctl"].as_u64().unwrap(),
                first("beats"),
                first("values"),
            )
        })
        .collect()
}

/// EngineRuntime::liveCtlFor (render/RenderLiveMidi.cpp:733-762).
#[test]
fn f0863_a_take_starts_with_the_input_that_moved_a_controller_last() {
    let (wheel, pedal) = (|value| [0xb0, 1, value], |value| [0xb0, 64, value]);
    let cases = [
        (vec![(OTHER, wheel(40)), (PORT, wheel(80))], Some((1, 80))),
        (vec![(PORT, wheel(80)), (OTHER, wheel(40))], Some((1, 40))),
        (
            vec![(OTHER, wheel(80)), (PORT, wheel(9)), (PORT, wheel(0))],
            None,
        ),
        (
            vec![(PORT, [0xb3, 1, 80]), (PORT, wheel(9)), (PORT, wheel(0))],
            None,
        ),
        // A pedal stays down while one input holds it.
        (
            vec![(OTHER, pedal(127)), (PORT, pedal(127)), (PORT, pedal(0))],
            Some((64, 127)),
        ),
    ];
    for (moves, expected) in cases {
        let mut studio = Studio::new(json!([track(json!({}))]), json!({}));
        for &(port, bytes) in &moves {
            studio.send(port, bytes);
            studio.step();
        }
        studio.run(5);
        studio.record();
        studio.run(10);
        play_a_key(&mut studio, PORT);
        studio.stop();
        let expected: Vec<_> = expected
            .map(|(controller, value)| (controller, 0., f64::from(value) / 127.))
            .into_iter()
            .collect();
        assert_eq!(first_moves(&studio), expected, "{moves:?}");
    }
}

/// A take writes the lane of a controller that moves (recording/RecordingMidiFold.cpp:91-133).
/// One that was only held at Record reaches neither the lane nor the clip (:157-167).
#[test]
fn f0863_a_held_controller_leaves_its_automation_lane_until_it_moves() {
    let written = json!([{"target":7, "paramIndex":1, "points":[
        {"beat":0.0, "value":0.25, "curve":0.0},
        {"beat":8.0, "value":0.25, "curve":0.0},
    ]}]);
    for moves in [false, true] {
        let tracks = json!([track(json!({"automation": written}))]);
        let mut studio = Studio::new(tracks, json!({}));
        studio.send(PORT, [0xb0, 1, 80]);
        studio.send(PORT, [0xb0, 64, 127]);
        studio.run(5);
        studio.record();
        studio.run(100);
        let moved = moves.then(|| studio.send(PORT, [0xb0, 1, 100]));
        play_a_key(&mut studio, PORT);
        studio.stop();
        let start = studio.origin.unwrap().1;
        let session = &studio.app.workspace.as_ref().unwrap().session;
        let track = &session.document().manifest()["tracks"][0];
        let curves = crate::song::array(&track["midiClips"][0]["controllers"]);
        let recorded: Vec<_> = curves.iter().map(|curve| &curve["ctl"]).collect();
        assert_eq!(recorded, [64], "{track}");
        let Some(moved) = moved else {
            assert_eq!(track["automation"], written);
            continue;
        };
        let points = crate::song::array(&track["automation"][0]["points"]);
        let moved = (moved - start) as f64 / BEAT as f64;
        for point in points {
            let beat = point["beat"].as_f64().unwrap();
            let value = point["value"].as_f64().unwrap();
            if beat < moved - 1e-3 {
                assert_eq!(value, 0.25, "{points:?}");
            }
        }
        let latched = points.iter().any(|point| {
            let away = point["value"].as_f64().unwrap() - 100. / 127.;
            away.abs() < 1e-6 && point["beat"].as_f64().unwrap() >= moved - 1e-3
        });
        assert!(latched, "{moved} {points:?}");
    }
}

#[test]
fn f0863_arming_and_a_new_input_keep_the_graph_and_every_other_note() {
    let tracks = json!([
        track(json!({})),
        track(json!({"armed":false})),
        track(json!({"midiInputUid": crate::record::midi_source_uid(OTHER)})),
    ]);
    let take = |edit: bool| {
        let mut studio = Studio::new(tracks.clone(), json!({}));
        let from = studio.key(Player::Port, true);
        studio.run(5);
        if edit {
            let session = &studio.app.workspace.as_ref().unwrap().session;
            let [_, b, c] = [0, 1, 2].map(|index| session.track_id(index).unwrap());
            let commands = vec![
                ndms_session::Command::SetArmed {
                    track: b,
                    value: true,
                },
                ndms_session::Command::SetTrackMidiInput {
                    track: c,
                    input: ndms_session::MidiInputRouting::All(!0),
                },
            ];
            let stamp = session.stamp();
            studio
                .app
                .dispatch(Action::PanelCommands(stamp, commands), &studio.ctx);
            let session = &studio.app.workspace.as_ref().unwrap().session;
            assert!(studio.app.playback.studio_ready(session));
        }
        studio.run(20);
        studio.key(Player::Port, false);
        studio.run(20);
        (studio.clock.heard()[from..].to_vec(), studio)
    };
    let (expected, _) = take(false);
    let (heard, mut studio) = take(true);
    assert_eq!(difference(&heard, &expected), (0., 0));
    // The next key plays all three tracks.
    let from = studio.key(Player::Port, true);
    studio.run(5);
    let once = loudness(&expected[..5 * BLOCK as usize]);
    let thrice = loudness(&studio.clock.heard()[from..]);
    assert!((thrice / once - 3.).abs() < 1e-3, "{once} {thrice}");
    studio.key(Player::Port, false);
    assert_silent(&mut studio);
}
