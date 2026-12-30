// SPDX-License-Identifier: AGPL-3.0-only

//! An input device may run at another rate than the output. The take keeps the device's samples
//! and sounds where it was played, at its pitch: EngineRecording.cpp:206-212, 540-541 and
//! EngineRecordingAudio.cpp:255-263, 285-335.

use super::stepped::{BLOCK, SteppedClock};
use super::*;
use ndms_media::Audio;
use ndms_recording::InputTime;
use serde_json::{Value, json};

const TONE: f64 = 2_000.0;
/// Output frames that a sound takes through both devices.
const LATENCY: [u32; 2] = [300, 180];
/// Output and input rates. The first pair shares one rate and sets the standard for the others.
const RATES: [(u32, u32); 7] = [
    (48_000, 48_000),
    (48_000, 44_100),
    (48_000, 96_000),
    (44_100, 48_000),
    (44_100, 96_000),
    (96_000, 44_100),
    (96_000, 48_000),
];

fn tone(seconds: f64) -> f32 {
    (0.5 * (std::f64::consts::TAU * TONE * seconds).sin()) as f32
}

/// The host clock counts nanoseconds on Linux and Windows, and Mach ticks on macOS.
fn host_ticks(nanoseconds: u64) -> u64 {
    const SAMPLE: u64 = 1_000_000_000;
    let sample = ndms_io::midi_host_delta_frames(0, SAMPLE, SAMPLE as u32).unwrap();
    (u128::from(nanoseconds) * u128::from(SAMPLE) / sample.unsigned_abs() as u128) as u64
}

struct Rig {
    app: Desktop,
    ctx: Context,
    root: tempfile::TempDir,
    clock: SteppedClock,
    writer: ndms_io::InputWriter,
    output: u32,
    input: u32,
    blocks: u64,
    /// The device's host time and the song position in seconds at its first frame of the take.
    origin: Option<(u64, f64)>,
    sent: u64,
}

impl Rig {
    fn new((output, input): (u32, u32), manifest: Value) -> Self {
        let ctx = Context::default();
        crate::theme::install_offscreen(&ctx, false);
        let root = tempfile::tempdir().unwrap();
        let rate = f64::from(output);
        Audio {
            sample_rate: output,
            frames: (0..output * 4)
                .map(|frame| [tone(f64::from(frame) / rate); 2])
                .collect(),
        }
        .write_wav(&root.path().join("tone.wav"))
        .unwrap();
        let document = ProjectDocument::new()
            .with_asset_roots(&[root.path().to_owned()])
            .unwrap()
            .with_manifest(manifest)
            .unwrap();
        let mut app = Desktop::empty(None, Vec::new());
        app.show_welcome = false;
        app.workspace = Some(Workspace::new(document, &ctx, false));
        app.recording.recovery_root = Some(root.path().join("journal"));
        app.recording
            .set_test_audio_inputs(Some("device"), &[("device", 2)]);
        let (writer, port) = ndms_io::input_port(
            ndms_io::InputConfig {
                device_id: "device".into(),
                device_name: "Fixture".into(),
                channels: 2,
                sample_rate: input,
                buffer_frames: None,
                latency_frames: None,
            },
            &[true; 2],
        )
        .unwrap();
        let settings = &mut app.recording.settings;
        settings.test_device = Some(port);
        settings.multi_audio_routes = true;
        [settings.delay_in, settings.delay_out] = LATENCY;
        let clock = SteppedClock::connect_at(&mut app, output);
        Self {
            app,
            ctx,
            root,
            clock,
            writer,
            output,
            input,
            blocks: 0,
            origin: None,
            sent: 0,
        }
    }

    fn capture(&self) -> &Capture {
        match &self.app.recording.phase {
            Phase::Capturing(capture) => capture,
            _ => panic!("no take: {:?}", self.app.recording.message),
        }
    }

    fn start(&mut self) {
        let stamp = self.app.workspace.as_ref().unwrap().session.stamp();
        let beat = self.app.playback.beat;
        self.app
            .start_recording(stamp, beat, false)
            .unwrap_or_else(|error| panic!("{} into {}: {error}", self.input, self.output));
    }

    /// Play one block and let the device deliver what it captured in the same time.
    fn step(&mut self) {
        self.clock.step();
        self.app.playback.poll_recording_test_receipts();
        if let Some((host, song)) = self.origin {
            self.blocks += 1;
            let time = InputTime::new(self.output, self.input);
            let until = time.input_frame(self.blocks * BLOCK);
            let latency = f64::from(LATENCY.iter().sum::<u32>()) / f64::from(self.output);
            let samples = (self.sent..until)
                .flat_map(|frame| {
                    let played = song + frame as f64 / f64::from(self.input) - latency;
                    [tone(played), 0.0]
                })
                .collect::<Vec<_>>();
            let elapsed = self.sent * 1_000_000_000 / u64::from(self.input);
            self.writer
                .push(self.sent as i64, host + host_ticks(elapsed), &samples);
            self.sent = until;
            // The test runs faster than a device, so let the journal keep up.
            if let Phase::Capturing(capture) = &self.app.recording.phase {
                capture.wait_for_audio();
            }
        }
        self.app.recording_tick(&self.ctx);
        self.app.recording.wait_for_writers();
    }

    fn steps_for(&mut self, seconds: f64) {
        for _ in 0..(seconds * f64::from(self.output) / BLOCK as f64).ceil() as usize {
            self.step();
        }
    }

    /// Tap another tempo and play until it sounds.
    fn tap(&mut self, bpm: f64) {
        super::live_tempo_tests::tick(&mut self.app, &self.ctx);
        let before = self.app.workspace.as_ref().unwrap().session.stamp();
        super::live_tempo_tests::tap(&mut self.app, &self.ctx, bpm);
        let current = self.app.workspace.as_ref().unwrap().session.stamp();
        assert_ne!(current, before);
        self.app.playback.wait_for_prepared_graph();
        super::live_tempo_tests::tick(&mut self.app, &self.ctx);
        for _ in 0..1_000 {
            let snap = self.app.playback.recording_test_snapshot();
            if snap.stamp.revision == current.revision && snap.session_bpm == bpm {
                return;
            }
            self.step();
            self.app.playback.wait_for_prepared_graph();
            super::live_tempo_tests::tick(&mut self.app, &self.ctx);
        }
        panic!("{bpm} BPM never sounds: {:?}", self.app.playback.error);
    }

    fn count_in_left(&mut self) -> u64 {
        let control = self.app.playback.recording_preview_control().unwrap();
        control.count_in_remaining()
    }

    fn finish(&mut self) {
        self.app
            .dispatch(Action::Recording(RecordingAction::Stop), &self.ctx);
        for _ in 0..200 {
            if !self.app.recording.capturing() {
                break;
            }
            self.step();
        }
        self.app.recording_tick(&self.ctx);
        assert!(
            !self.app.recording.capturing(),
            "{} into {} does not finish: {:?}",
            self.input,
            self.output,
            self.app.recording.message
        );
    }

    /// Save the review and open the bundle again.
    fn saved(&mut self) -> (ProjectDocument, ndms_recording::Recording) {
        let Phase::Review(review) = std::mem::take(&mut self.app.recording.phase) else {
            panic!("no review: {:?}", self.app.recording.message);
        };
        assert_eq!(review.report.problem, None);
        for take in review.recording.takes() {
            for audio in &take.audio {
                assert_eq!(
                    audio.missing_frames, 0,
                    "{} into {}: track {} of {} frames",
                    self.input, self.output, audio.track, audio.frame_count
                );
            }
        }
        let recording = ndms_recording::recover(review.recording.directory()).unwrap();
        let path = self.root.path().join("saved.nota");
        let document = review.save_to(&path, false);
        self.app
            .finish_recording_save(&self.ctx, Saved { review, document });
        (ProjectDocument::open(&path).unwrap(), recording)
    }
}

/// What a track of the saved song plays alone.
fn listen(document: &ProjectDocument, track: usize, rate: u32, seconds: f64) -> Vec<f32> {
    let mut manifest = document.manifest().clone();
    for (index, row) in manifest["tracks"]
        .as_array_mut()
        .unwrap()
        .iter_mut()
        .enumerate()
    {
        row["mute"] = json!(index != track);
    }
    manifest["transport"]["loopOn"] = json!(false);
    let document = document.with_manifest(manifest).unwrap();
    let mut renderer = ndms_engine::Renderer::prepare(&document, rate).unwrap();
    let mut heard = vec![[0.0; 2]; (seconds * f64::from(rate)) as usize];
    for block in heard.chunks_mut(512) {
        renderer.process(block);
    }
    heard.into_iter().map(|[left, _]| left).collect()
}

/// The tone in this span is in phase with the song to `tolerance` seconds and nothing else sounds.
fn assert_in_song(
    heard: &[f32],
    rate: u32,
    span: std::ops::Range<f64>,
    tolerance: f64,
    what: &str,
) {
    assert_in_song_except(heard, rate, span, tolerance, 0..0, what);
}

/// The same without judging some samples for a click.
fn assert_in_song_except(
    heard: &[f32],
    rate: u32,
    span: std::ops::Range<f64>,
    tolerance: f64,
    except: std::ops::Range<usize>,
    what: &str,
) {
    let rate = f64::from(rate);
    let window = (0.02 * rate) as usize;
    let (begin, end) = ((span.start * rate) as usize, (span.end * rate) as usize);
    let mut at = begin;
    let mut level = None;
    while at + window <= end {
        let (mut sine, mut cosine) = (0.0, 0.0);
        for (index, sample) in heard[at..at + window].iter().enumerate() {
            let angle = std::f64::consts::TAU * TONE * (at + index) as f64 / rate;
            sine += f64::from(*sample) * angle.sin() * 2.0 / window as f64;
            cosine += f64::from(*sample) * angle.cos() * 2.0 / window as f64;
        }
        let amplitude = sine.hypot(cosine);
        assert!(amplitude > 0.1, "{what}: silent at {}", at as f64 / rate);
        let shift = cosine.atan2(sine) / (std::f64::consts::TAU * TONE);
        assert!(
            shift.abs() <= tolerance,
            "{what}: {} frames late at {} seconds",
            -shift * rate,
            at as f64 / rate
        );
        let expected = *level.get_or_insert(amplitude);
        // Clips start on whole frames of their file, so a seam may shift by that much.
        let step = 0.01 + expected * std::f64::consts::TAU * TONE * tolerance;
        for (index, sample) in heard[at..at + window].iter().enumerate() {
            let angle = std::f64::consts::TAU * TONE * ((at + index) as f64 / rate + shift);
            assert!(
                except.contains(&(at + index))
                    || (f64::from(*sample) - expected * angle.sin()).abs() < step,
                "{what}: a click at {} seconds, {} instead of {}",
                (at + index) as f64 / rate,
                sample,
                expected * angle.sin()
            );
        }
        at += window;
    }
}

/// A slot take captures its own length, lands at the device's rate and loops at its pitch.
#[test]
fn a_session_slot_records_from_stop_and_over_playback_at_every_rate() {
    for rates @ (output, input) in RATES {
        // Any audio track records, armed or not (EngineSession.cpp 434-483).
        for (playing, bars, armed) in [(false, 0, true), (false, 1, false), (true, 0, false)] {
            let mut manifest = song(
                json!([
                    {"type":0,"audioClips":[{"sample":"tone.wav","startBeat":0}]},
                    {"type":0,"armed":armed,"inputFirst":1,"inputWidth":1}
                ]),
                json!({"bpm":240}),
            );
            manifest["session"]["recordLength"] = json!(2);
            let mut rig = Rig::new(rates, manifest);
            rig.app.recording.settings.count_in_bars = bars;
            if playing {
                rig.app.playback.play_recording_test_clock();
                rig.steps_for(0.3);
            }
            let what = format!("{input} into {output}, playing {playing}, {bars} bars");
            let session = &rig.app.workspace.as_ref().unwrap().session;
            let (stamp, track) = (session.stamp(), session.track_id(1).unwrap());
            rig.app
                .start_slot_recording(stamp, track, 0)
                .unwrap_or_else(|error| panic!("{what}: {error}"));
            let slot = rig.app.recording.active_slot.as_ref().unwrap();
            let clock = slot.count_in_clock.clone();
            // Over playback the take begins with the first block that the device delivers.
            let host = clock.map_or(1, |clock| {
                rig.step();
                clock.host_time().unwrap()
            });
            rig.origin = Some((host, -f64::from(bars)));
            for _ in 0..1_000 {
                rig.step();
                if !rig.app.recording.capturing() {
                    break;
                }
            }
            assert_eq!(
                rig.app.recording.message.as_deref(),
                Some("Recorded Session slot. Undo removes the take."),
                "{what}"
            );
            let document = rig.app.workspace.as_ref().unwrap().session.document();
            let landed = &document.manifest()["tracks"][1]["sessionSlots"][0];
            assert_eq!(landed["lengthBeats"], 2.0, "{what}");
            let (root, path) = document
                .sample_files()
                .find(|(_, path)| landed["audio"]["sample"].as_str() == path.to_str())
                .unwrap_or_else(|| panic!("{what}: {landed}"));
            let audio = Audio::read(&root.join(path)).unwrap();
            assert_eq!(audio.sample_rate, input, "{what}");
            assert!(audio.frames.len().abs_diff(input as usize / 2) <= 1);
            for (frame, [left, _]) in audio.frames.iter().enumerate() {
                let expected = tone(frame as f64 / f64::from(input));
                assert!((left - expected).abs() < 0.1, "{what} frame {frame}");
            }

            // The slot loops through its seam without a gap, at the pitch that was played.
            let mut renderer = ndms_engine::Renderer::prepare(document, output).unwrap();
            renderer.set_session_only();
            renderer.queue_slot_immediate(1, 0).unwrap();
            let mut heard = vec![[0.0; 2]; output as usize * 6 / 5];
            for block in heard.chunks_mut(512) {
                renderer.process(block);
            }
            let heard = heard.iter().map(|[left, _]| *left).collect::<Vec<_>>();
            for lap in 0..2 {
                let start = f64::from(lap) * 0.5;
                let span = start + 0.02..start + 0.48;
                assert_in_song(&heard, output, span, tolerance(input), &what);
            }
        }
    }
}

fn song(tracks: Value, transport: Value) -> Value {
    json!({
        "formatVersion": 39, "uid": "0a8c2b0e-6d5e-4c3b-9a3e-3f4bb7c0a101",
        "transport": transport, "sceneCount": 1, "session": {"launchQuant": 1},
        "tracks": tracks
    })
}

/// A note later than half an input frame would come from the wrong rate or clock.
fn tolerance(input: u32) -> f64 {
    0.6 / f64::from(input)
}

#[test]
fn a_take_that_joins_playback_keeps_its_place_beside_the_bus_at_every_rate() {
    for rates @ (output, input) in RATES {
        let mut rig = Rig::new(
            rates,
            song(
                json!([
                    {"type":0,"audioClips":[{"sample":"tone.wav","startBeat":0}]},
                    {"type":0,"armed":true,"inputFirst":1,"inputWidth":1},
                    {"type":0,"armed":true,"recordInput":-1}
                ]),
                json!({"bpm":120}),
            ),
        );
        rig.app.playback.play_recording_test_clock();
        rig.steps_for(0.3);
        rig.start();
        while rig.capture().test_take_host_time().is_none() {
            rig.step();
        }
        let host = rig.capture().test_take_host_time().unwrap();
        while rig.capture().arrangement_beat().is_none() {
            rig.app.recording_tick(&rig.ctx);
            rig.app.recording.wait_for_writers();
        }
        let start = rig.capture().arrangement_beat().unwrap() / 2.0;
        assert!(start > 0.29);
        rig.origin = Some((host, start));
        rig.steps_for(0.7);
        rig.finish();
        let (saved, recording) = rig.saved();
        let what = format!("{input} into {output}");
        let [take] = recording.takes() else {
            panic!("{what}: one take");
        };
        let seconds = take.frame_count as f64 / f64::from(output);
        for (lane, rate) in [(0, input), (1, output)] {
            let audio = Audio::read(&take.audio[lane].path).unwrap();
            assert_eq!(audio.sample_rate, rate, "{what}");
            assert!(
                (audio.frames.len() as f64 / f64::from(rate) - seconds).abs()
                    <= 1.0 / f64::from(rate),
                "{what}"
            );
        }
        let end = start + seconds;
        for track in [1, 2] {
            let heard = listen(&saved, track, output, end + 0.1);
            let before = (start * f64::from(output)) as usize - 1;
            assert!(heard[..before].iter().all(|sample| *sample == 0.0));
            assert_in_song(
                &heard,
                output,
                start + 0.01..end - 0.01,
                tolerance(input),
                &format!("{what} track {track}"),
            );
            let after = (end * f64::from(output)) as usize + 2;
            assert!(heard[after + 256..].iter().all(|s| s.abs() < 1e-3));
        }
    }
}

#[test]
fn a_take_from_a_stopped_song_starts_with_the_downbeat_with_or_without_a_count_in() {
    for rates @ (output, input) in RATES {
        for bars in [0, 1] {
            let mut rig = Rig::new(
                rates,
                song(
                    json!([
                        {"type":0,"audioClips":[{"sample":"tone.wav","startBeat":0}]},
                        {"type":0,"armed":true,"inputFirst":1,"inputWidth":1},
                        {"type":0,"armed":true,"recordInput":-1}
                    ]),
                    json!({"bpm":240}),
                ),
            );
            rig.app.recording.settings.count_in_bars = bars;
            rig.app.playback.beat = 1.0;
            rig.start();
            rig.step();
            // The song plays with the take: transportPlay in EngineRecording.cpp:556.
            assert!(rig.app.playback.playing);
            let host = rig.capture().test_take_host_time().unwrap();
            let start = 0.25;
            rig.origin = Some((host, start - f64::from(bars)));
            rig.steps_for(f64::from(bars) + 0.5);
            assert!(!rig.capture().count_in_waiting());
            rig.finish();
            let (saved, recording) = rig.saved();
            let what = format!("{input} into {output} after {bars} bars");
            let take = &recording.takes()[0];
            assert_eq!(take.start_frame, u64::from(output) / 4, "{what}");
            let end = start + take.frame_count as f64 / f64::from(output);
            for track in [1, 2] {
                let heard = listen(&saved, track, output, end);
                let before = (start * f64::from(output)) as usize - 1;
                assert!(heard[..before].iter().all(|sample| *sample == 0.0));
                assert_in_song(
                    &heard,
                    output,
                    start + 0.01..end - 0.01,
                    tolerance(input),
                    &format!("{what} track {track}"),
                );
            }
        }
    }
}

/// A tempo changed in a count-in moves the end of the count-in, and one changed in a punched take
/// moves its end. The device's frames keep their place in the song: Transport.h 47-59.
#[test]
fn a_tempo_change_keeps_an_input_at_another_rate_in_its_place() {
    for rates @ (output, input) in RATES {
        for counted in [true, false] {
            let what = format!("{input} into {output}, counted in: {counted}");
            let mut rig = Rig::new(
                rates,
                song(
                    json!([
                        {"type":0,"audioClips":[{"sample":"tone.wav","startBeat":0}]},
                        {"type":0,"armed":true,"inputFirst":1,"inputWidth":1},
                        {"type":0,"armed":true,"recordInput":-1}
                    ]),
                    json!({"bpm":240}),
                ),
            );
            let settings = &mut rig.app.recording.settings;
            if counted {
                settings.count_in_bars = 1;
                rig.app.playback.beat = 1.0;
                rig.start();
                rig.step();
                let host = rig.capture().test_take_host_time().unwrap();
                rig.origin = Some((host, 0.25 - 1.0));
                rig.steps_for(0.4);
                // The beats that are left take 240 / 150 of their time.
                rig.tap(150.0);
                let length = (rig.blocks + 1) * BLOCK + rig.count_in_left();
                let seconds = length as f64 / f64::from(output);
                assert!((1.3..1.4).contains(&seconds), "{what}: {seconds}");
                rig.origin = Some((host, 0.25 - seconds));
                while rig.capture().count_in_waiting() {
                    rig.step();
                }
                rig.steps_for(0.5);
                rig.finish();
            } else {
                settings.punch_enabled = true;
                // Beats from Record.
                [settings.punch_in, settings.punch_out] = [0.5, 2.5];
                rig.app.playback.play_recording_test_clock();
                rig.steps_for(0.3);
                rig.start();
                while rig.capture().test_take_host_time().is_none() {
                    rig.step();
                }
                let host = rig.capture().test_take_host_time().unwrap();
                while rig.capture().arrangement_beat().is_none() {
                    rig.app.recording_tick(&rig.ctx);
                    rig.app.recording.wait_for_writers();
                }
                let start = rig.capture().arrangement_beat().unwrap() / 4.0;
                rig.origin = Some((host, start));
                rig.steps_for(0.3);
                rig.tap(150.0);
                // The take ends by itself.
                for _ in 0..1_000 {
                    if !rig.app.recording.capturing() {
                        break;
                    }
                    rig.step();
                }
                assert!(!rig.app.recording.capturing(), "{what}: no punch-out");
            }
            let (saved, recording) = rig.saved();
            let [take] = recording.takes() else {
                panic!("{what}: one take");
            };
            let start = take.start_frame as f64 / f64::from(output);
            let seconds = take.frame_count as f64 / f64::from(output);
            if counted {
                assert_eq!(saved.manifest()["transport"]["bpm"], 150.0, "{what}");
                assert_eq!(take.start_frame, u64::from(output) / 4, "{what}");
            } else {
                // In a running Arrangement take, tapping writes a step into the master Tempo lane
                // (EngineAutomationWrite.cpp 174-240). The beats left after the tap take 1.6x as long.
                let map = ndms_transport::TempoMap::from_manifest(saved.manifest()).unwrap();
                assert!(map.has_tempo_lane(), "{what}");
                let end_frame = take.start_frame + take.frame_count;
                assert_eq!(
                    map.clock_bpm(map.frame_to_beat(end_frame, output)),
                    150.0,
                    "{what}"
                );
                let punch_out = map.beat_to_frame(start * 4.0 + 2.0, output);
                assert!(
                    end_frame.abs_diff(punch_out) <= 2,
                    "{what}: end {end_frame} != punch_out {punch_out}"
                );
                assert!((0.55..0.75).contains(&seconds), "{what}: {seconds}");
            }
            for (lane, rate) in [(0, input), (1, output)] {
                let audio = Audio::read(&take.audio[lane].path).unwrap();
                assert_eq!(audio.sample_rate, rate, "{what}");
                let length = audio.frames.len() as f64 / f64::from(rate);
                assert!((length - seconds).abs() <= 1.0 / f64::from(rate), "{what}");
            }
            let end = start + seconds;
            for track in [1, 2] {
                let heard = listen(&saved, track, output, end + 0.1);
                let before = (start * f64::from(output)) as usize - 1;
                assert!(heard[..before].iter().all(|sample| *sample == 0.0));
                // A punched rolling take rounds three clock positions independently to input
                // frames: the rolling anchor, the punch-in frame, and the latency delay.
                let limit = if !counted && track == 1 {
                    1.6 / f64::from(input)
                } else {
                    tolerance(input)
                };
                assert_in_song(
                    &heard,
                    output,
                    start + 0.01..end - 0.01,
                    limit,
                    &format!("{what} track {track}"),
                );
                let after = (end * f64::from(output)) as usize + 2;
                assert!(heard[after + 256..].iter().all(|s| s.abs() < 1e-3));
            }
        }
    }
}

#[test]
fn a_looped_take_plays_on_through_every_seam() {
    for rates @ (output, input) in RATES {
        let mut rig = Rig::new(
            rates,
            song(
                json!([{"type":0}, {"type":0,"armed":true,"inputFirst":1,"inputWidth":1}]),
                // The tone has a whole number of periods in a beat of 0.25 seconds.
                json!({"bpm":240,"loopOn":true,"loopStart":1,"loopEnd":2}),
            ),
        );
        rig.app.playback.beat = 1.0;
        rig.start();
        rig.step();
        let host = rig.capture().test_take_host_time().unwrap();
        rig.origin = Some((host, 0.25));
        rig.steps_for(0.9);
        rig.finish();
        let (saved, recording) = rig.saved();
        let what = format!("{input} into {output}");
        let passes = recording.takes().len();
        assert!(passes >= 4, "{what}: {passes}");
        let mut joined = Vec::new();
        for take in recording.takes() {
            let audio = Audio::read(&take.audio[0].path).unwrap();
            assert_eq!(audio.sample_rate, input);
            joined.extend(audio.frames.into_iter().map(|[left, _]| left));
        }
        for (frame, sample) in joined.iter().enumerate() {
            let expected = tone(0.25 + frame as f64 / f64::from(input));
            // The first input frame falls within half a frame of the song position.
            let half_frame = 0.5 * std::f64::consts::TAU * TONE * 0.5 / f64::from(input);
            assert!(
                f64::from((sample - expected).abs()) < half_frame + 1e-3,
                "{what} frame {frame}"
            );
        }
        let heard = listen(&saved, 1, output, 0.6);
        let track = &saved.manifest()["tracks"][1];
        // The last input frame of the pass that Stop cut short interpolates toward the end of its
        // file. Nota's RenderAudioClips.cpp:553-570 does the same.
        let cut = &track["audioClips"][0];
        assert_eq!(cut["joinedEdges"], 2, "{what}");
        let seconds = cut["startBeat"].as_f64().unwrap() * 0.25
            + cut["lengthFrames"].as_f64().unwrap() / f64::from(input);
        let sample = |seconds: f64| (seconds * f64::from(output)).ceil() as usize;
        let last = sample(seconds - 1.0 / f64::from(input))..sample(seconds);
        assert_in_song_except(&heard, output, 0.26..0.49, tolerance(input), last, &what);
        assert_eq!(track["takes"].as_array().unwrap().len(), passes);
    }
}
