// SPDX-License-Identifier: AGPL-3.0-only

use super::{Block, MAX_CAPTURED_TOTAL_FRAMES, MAX_TAKE_FRAMES, Take, drain_blocks};
use crate::NotaResult;

const RING_FRAMES: usize = 32_768;
const CHUNK_FRAMES: usize = 4_096;

pub(super) trait Device {
    fn format(&self) -> (u32, usize);
    fn open(self) -> Result<Box<dyn Source>, NotaResult>;
}

impl Device for ndms_io::InputDevice {
    fn format(&self) -> (u32, usize) {
        let config = self.config();
        (config.sample_rate, usize::from(config.channels))
    }

    fn open(self) -> Result<Box<dyn Source>, NotaResult> {
        let (_, channels) = self.format();
        let (input, blocks) = self.start_blocks(RING_FRAMES).map_err(|_error| {
            #[cfg(target_os = "macos")]
            if matches!(_error, ndms_io::IoError::InputPermissionDenied) {
                static REQUEST: std::sync::Once = std::sync::Once::new();
                REQUEST.call_once(|| ndms_io::InputDevice::request_permission(|_| {}));
            }
            NotaResult::AudioDevice
        })?;
        if blocks.channels() != channels {
            return Err(NotaResult::AudioDevice);
        }
        Ok(Box::new(Native {
            input: Some(input),
            blocks,
        }))
    }
}

pub(super) trait Source: Send {
    fn stop(&mut self) -> Result<(), NotaResult>;
    fn failed(&self) -> bool;
    fn gap_events(&self) -> u64 {
        0
    }
    fn available_frames(&self) -> usize;
    fn read(&mut self, dst: &mut [f32]) -> usize;
}

struct Native {
    input: Option<ndms_io::Input>,
    blocks: ndms_io::InputBlocks,
}

fn healthy(status: ndms_io::InputStatus) -> bool {
    status.problem.is_none()
}

impl Source for Native {
    fn stop(&mut self) -> Result<(), NotaResult> {
        if let Some(input) = self.input.take()
            && !healthy(input.stop().map_err(|_| NotaResult::AudioDevice)?)
        {
            return Err(NotaResult::AudioDevice);
        }
        Ok(())
    }

    fn failed(&self) -> bool {
        self.blocks.lost_frames() != 0
            || self
                .input
                .as_ref()
                .is_some_and(|input| !healthy(input.status()))
    }

    fn gap_events(&self) -> u64 {
        self.blocks.gap_events()
    }

    fn available_frames(&self) -> usize {
        self.blocks.available_frames()
    }

    fn read(&mut self, dst: &mut [f32]) -> usize {
        self.blocks.read(dst)
    }
}

pub(super) struct Capture {
    source: Box<dyn Source>,
    channels: usize,
    count_prefix: usize,
    reported_gaps: u64,
    stopped: bool,
    fault: Option<NotaResult>,
    finished: bool,
}

impl Capture {
    pub(super) fn new(source: Box<dyn Source>, channels: usize) -> Self {
        Self {
            source,
            channels,
            count_prefix: 0,
            reported_gaps: 0,
            stopped: false,
            fault: None,
            finished: false,
        }
    }

    pub(super) fn take_gap_events(&mut self) -> u64 {
        let gaps = self.source.gap_events();
        gaps.saturating_sub(std::mem::replace(&mut self.reported_gaps, gaps))
    }

    pub(super) fn count_in(&mut self, frames: usize) {
        self.count_prefix = frames;
    }

    fn stop(&mut self) {
        if !self.stopped {
            self.stopped = true;
            if self.source.stop().is_err() || self.source.failed() {
                self.fault = Some(NotaResult::AudioDevice);
            }
        }
    }

    pub(super) fn pump(
        &mut self,
        take: &mut Take,
        counting: bool,
        stop: bool,
        rate: u32,
    ) -> Result<(), NotaResult> {
        if self.finished {
            return Ok(());
        }
        if self.source.failed() || rate != take.rate {
            self.fault = Some(NotaResult::AudioDevice);
        }
        if stop || self.fault.is_some() {
            self.stop();
        }
        if let Err(error) = self.transfer(take, counting) {
            self.stop();
            return Err(error);
        }
        if self.stopped {
            self.finished = true;
        }
        self.fault.take().map_or(Ok(()), Err)
    }

    fn transfer(&mut self, take: &mut Take, counting: bool) -> Result<(), NotaResult> {
        drain_blocks(take)?;
        if counting && self.stopped {
            return Ok(());
        }

        let buffered = self.source.available_frames();
        let discard = if counting {
            buffered
        } else {
            buffered.min(self.count_prefix)
        };
        let mut skip = discard;
        let capture = (buffered - discard).min(remaining_capacity(take));
        let mut unread = discard + capture;
        while unread > 0 {
            let frames = unread.min(CHUNK_FRAMES);
            let mut samples = Vec::new();
            samples
                .try_reserve_exact(frames * self.channels)
                .map_err(|_| NotaResult::Unknown)?;
            samples.resize(frames * self.channels, 0.0);
            take.blocks
                .try_reserve(1)
                .map_err(|_| NotaResult::Unknown)?;

            let frames = self.source.read(&mut samples);
            if frames == 0 {
                break;
            }
            unread -= frames;
            let skipped = skip.min(frames);
            skip -= skipped;
            self.count_prefix = self.count_prefix.saturating_sub(skipped);
            if frames > skipped {
                samples.copy_within(skipped * self.channels..frames * self.channels, 0);
                samples.truncate((frames - skipped) * self.channels);
                take.blocks.push_back(Block {
                    samples,
                    channels: self.channels,
                });
                take.pending_frames += frames - skipped;
                drain_blocks(take)?;
            }
        }
        if !counting && capture < buffered - discard {
            self.stop();
            self.fault.get_or_insert(NotaResult::Unknown);
        }
        Ok(())
    }
}

fn remaining_capacity(take: &Take) -> usize {
    let mut count = 0;
    let mut remaining = MAX_TAKE_FRAMES;
    let mut total = 0;
    for lane in &take.audio {
        total += lane.captured.len();
        if lane.active && lane.bus.is_none() {
            count += 1;
            remaining = remaining.min(MAX_TAKE_FRAMES - lane.captured.len());
        }
    }
    remaining.min(MAX_CAPTURED_TOTAL_FRAMES.saturating_sub(total) / count.max(1))
}

#[cfg(test)]
mod tests {
    use std::{
        collections::VecDeque,
        path::Path,
        sync::{Arc, Mutex},
    };

    use serde_json::json;

    use super::*;
    use crate::{
        recording::{drain_input, queue_input, start_take_using, stop_take},
        state::Engine,
    };

    #[derive(Default)]
    struct Signal {
        samples: VecDeque<f32>,
        final_samples: Vec<f32>,
        failed: bool,
        stopped: bool,
    }

    struct Synthetic {
        rate: u32,
        channels: usize,
        signal: Arc<Mutex<Signal>>,
    }

    impl Device for Synthetic {
        fn format(&self) -> (u32, usize) {
            (self.rate, self.channels)
        }

        fn open(self) -> Result<Box<dyn Source>, NotaResult> {
            Ok(Box::new(self))
        }
    }

    impl Source for Synthetic {
        fn stop(&mut self) -> Result<(), NotaResult> {
            let mut signal = self.signal.lock().unwrap();
            assert!(!signal.stopped);
            signal.stopped = true;
            let samples = std::mem::take(&mut signal.final_samples);
            signal.samples.extend(samples);
            Ok(())
        }

        fn failed(&self) -> bool {
            self.signal.lock().unwrap().failed
        }

        fn available_frames(&self) -> usize {
            self.signal.lock().unwrap().samples.len() / self.channels
        }

        fn read(&mut self, dst: &mut [f32]) -> usize {
            let mut signal = self.signal.lock().unwrap();
            let count = dst.len().min(signal.samples.len());
            for (sample, value) in dst.iter_mut().zip(signal.samples.drain(..count)) {
                *sample = value;
            }
            count / self.channels
        }
    }

    fn engine() -> Engine {
        let mut engine = Engine::new();
        engine.set_mode(true, Some(8_000.0)).unwrap();
        engine.set_bpm(120.0).unwrap();
        engine
    }

    fn armed(engine: &mut Engine, first: i32, width: i32) -> i32 {
        engine.add_track_row(json!({
            "type": 0, "armed": true, "inputFirst": first, "inputWidth": width, "audioClips": [],
        })).unwrap()
    }

    fn start(engine: &mut Engine, channels: usize, signal: &Arc<Mutex<Signal>>) {
        start_take_using(engine, Some("selected-native"), 0, |id| {
            assert_eq!(id, "selected-native");
            Ok(Synthetic {
                rate: 8_000,
                channels,
                signal: Arc::clone(signal),
            })
        })
        .unwrap()
    }

    fn recorded(engine: &Engine, track: i32) -> Vec<[f32; 2]> {
        let index = engine.track_index(track).unwrap();
        let clip = &engine.document().manifest()["tracks"][index]["audioClips"][0];
        let asset = engine
            .sample_by_path(Path::new(clip["sample"].as_str().unwrap()))
            .unwrap();
        assert_eq!(asset.sample_rate(), 8_000);
        asset.pcm(0..asset.frame_count()).unwrap().to_vec()
    }

    #[test]
    fn native_record_routes_lanes_and_drains_stop_tail() {
        let mut engine = engine();
        let stereo = armed(&mut engine, 1, 2);
        let mono = armed(&mut engine, 4, 1);
        let disabled = armed(&mut engine, 3, 1);
        let unavailable = armed(&mut engine, 7, 1);
        engine.track_io.disabled_inputs = 1 << 2;
        let signal = Arc::new(Mutex::new(Signal {
            samples: [0.25, -0.5, 0.0, 0.75].into(),
            final_samples: vec![0.125, -0.25, 0.0, 0.5],
            ..Signal::default()
        }));

        start(&mut engine, 4, &signal);
        assert_eq!(engine.recording.skipped, [(disabled, 3), (unavailable, 1)]);
        queue_input(&mut engine, &[1.0; 4], 4).unwrap();
        drain_input(&mut engine).unwrap();
        let length = engine
            .recording
            .take
            .as_ref()
            .unwrap()
            .lane(mono)
            .unwrap()
            .captured
            .len();
        assert_eq!(length, 1);
        assert!(!signal.lock().unwrap().stopped);
        stop_take(&mut engine).unwrap();

        assert!(signal.lock().unwrap().stopped);
        assert_eq!(recorded(&engine, stereo), [[0.25, -0.5], [0.125, -0.25]]);
        assert_eq!(recorded(&engine, mono), [[0.75; 2], [0.5; 2]]);
        for track in [disabled, unavailable] {
            let index = engine.track_index(track).unwrap();
            assert_eq!(
                engine.document().manifest()["tracks"][index]["audioClips"],
                json!([])
            );
        }
    }

    #[test]
    fn native_record_count_in_discards_prefix_across_polls() {
        unsafe extern "C" {
            fn nota_transport_set_count_in(handle: *mut crate::NotaEngine, bars: i32)
            -> NotaResult;
        }

        let handle = crate::nota_engine_create();
        assert_eq!(
            unsafe { nota_transport_set_count_in(handle, 1) },
            NotaResult::Ok
        );
        let result = crate::change(handle, |engine| {
            engine.set_mode(true, Some(8_000.0))?;
            engine.set_bpm(120.0)?;
            let track = armed(engine, 1, 1);
            let signal = Arc::new(Mutex::new(Signal::default()));
            start(engine, 1, &signal);
            signal.lock().unwrap().samples.extend([0.875; 128]);
            drain_input(engine)?;
            assert!(
                engine
                    .recording
                    .take
                    .as_ref()
                    .unwrap()
                    .lane(track)
                    .unwrap()
                    .captured
                    .is_empty()
            );

            let mut output = vec![[0.0; 2]; 16_000];
            assert_eq!(engine.render(&mut output, None, None)?.1, 16_000);
            signal
                .lock()
                .unwrap()
                .samples
                .extend(std::iter::repeat_n(0.875, 16_000 - 128).chain([0.25]));
            stop_take(engine)?;
            assert_eq!(recorded(engine, track), [[0.25; 2]]);
            Ok(())
        });
        crate::nota_engine_destroy(handle);
        assert_eq!(result, NotaResult::Ok);
    }

    #[test]
    fn transport_stop_during_count_in_leaves_no_committed_take() {
        unsafe extern "C" {
            fn nota_transport_set_count_in(handle: *mut crate::NotaEngine, bars: i32)
            -> NotaResult;
        }

        let handle = crate::nota_engine_create();
        assert_eq!(
            crate::nota_engine_set_offline_render(handle, 1, 8_000.0),
            NotaResult::Ok
        );
        assert_eq!(crate::nota_transport_set_bpm(handle, 120.0), NotaResult::Ok);
        assert_eq!(crate::nota_transport_seek(handle, 1.0), NotaResult::Ok);
        assert_eq!(
            unsafe { nota_transport_set_count_in(handle, 1) },
            NotaResult::Ok
        );
        let signal = Arc::new(Mutex::new(Signal {
            samples: [0.75; 128].into(),
            final_samples: vec![0.5; 64],
            ..Signal::default()
        }));
        let mut before = None;
        assert_eq!(
            crate::change(handle, |engine| {
                armed(engine, 1, 1);
                before = Some(engine.document().manifest().clone());
                start(engine, 1, &signal);
                Ok(())
            }),
            NotaResult::Ok
        );

        let mut clicks = [[0.0; 2]; 128];
        assert_eq!(
            unsafe { crate::nota_engine_render_offline(handle, clicks.as_mut_ptr().cast(), 128) },
            NotaResult::Ok
        );
        assert!(clicks.iter().any(|&sample| sample != [0.0; 2]));
        assert_eq!(crate::recording::nota_engine_is_recording(handle), 1);
        assert_eq!(crate::nota_transport_is_playing(handle), 0);
        assert_eq!(
            crate::access(handle, 0, 0, |engine| crate::transport::count_in_frames(
                engine
            )),
            16_000 - 128
        );

        assert_eq!(crate::nota_transport_stop(handle), NotaResult::Ok);
        assert!(signal.lock().unwrap().stopped);
        assert_eq!(crate::recording::nota_engine_is_recording(handle), 0);
        assert_eq!(crate::nota_transport_is_playing(handle), 0);
        assert_eq!(crate::nota_transport_position_beats(handle), 1.0);
        let mut after_count = vec![[0.0; 2]; 16_128];
        assert_eq!(
            unsafe {
                crate::nota_engine_render_offline(handle, after_count.as_mut_ptr().cast(), 16_128)
            },
            NotaResult::Ok
        );
        assert!(after_count.iter().all(|&sample| sample == [0.0; 2]));
        assert_eq!(crate::nota_transport_is_playing(handle), 0);
        assert_eq!(crate::nota_transport_position_beats(handle), 1.0);
        assert!(crate::access(handle, false, false, |engine| {
            Some(engine.document().manifest()) == before.as_ref()
        }));
        crate::nota_engine_destroy(handle);
    }

    #[test]
    fn retry_replaces_only_the_current_attempt_and_keeps_committed_loop_takes() {
        use crate::recording::{
            nota_engine_input_block_test, nota_engine_is_recording, nota_engine_retry_take,
            nota_engine_set_recording,
        };
        use ndms_media::Audio;
        use ndms_project::ProjectDocument;

        let root = tempfile::tempdir().unwrap();
        let path = root.path().join("retried.nota");
        let handle = crate::nota_engine_create();
        assert_eq!(
            crate::nota_engine_set_offline_render(handle, 1, 8_000.0),
            NotaResult::Ok
        );
        assert_eq!(crate::nota_transport_set_bpm(handle, 120.0), NotaResult::Ok);
        assert!(crate::access(handle, -1, -1, |engine| armed(engine, 1, 1)) >= 0);
        crate::track_io::nota_engine_set_test_input_device(handle, 1);
        assert_eq!(
            crate::transport::nota_transport_set_loop(handle, 1, 0.0, 1.0),
            NotaResult::Ok
        );
        let input = |samples: &[f32]| unsafe {
            nota_engine_input_block_test(handle, samples.as_ptr(), samples.len() as i32, 1);
        };

        assert_eq!(nota_engine_set_recording(handle, 1), NotaResult::Ok);
        input(&[0.125; 4_000]);
        input(&[0.25; 4_000]);
        assert_eq!(nota_engine_set_recording(handle, 0), NotaResult::Ok);
        let has_clips = |count| {
            crate::access(handle, false, false, |engine| {
                let row = &engine.document().manifest()["tracks"][0];
                row["takes"].as_array().unwrap().len() == 2
                    && row["audioClips"].as_array().unwrap().len() == count
            })
        };
        assert!(has_clips(1));

        assert_eq!(crate::nota_transport_seek(handle, 2.0), NotaResult::Ok);
        assert_eq!(nota_engine_set_recording(handle, 1), NotaResult::Ok);
        input(&[0.75; 17]);
        // Crossing into the loop materializes the outgoing audio while the attempt is active.
        assert_eq!(crate::nota_transport_seek(handle, 0.5), NotaResult::Ok);
        assert!(has_clips(2));

        assert_eq!(nota_engine_retry_take(handle), 1);
        assert_eq!(nota_engine_is_recording(handle), 1);
        assert_eq!(
            crate::access(handle, -1.0, -1.0, |engine| engine.position()),
            2.0
        );
        assert_eq!(crate::nota_transport_position_beats(handle), 0.0);
        assert!(has_clips(1));

        input(&[-0.5; 13]);
        assert_eq!(nota_engine_set_recording(handle, 0), NotaResult::Ok);
        let mut frame = [0.0; 2];
        assert_eq!(
            unsafe { crate::nota_engine_render_offline(handle, frame.as_mut_ptr(), 1) },
            NotaResult::Ok
        );
        assert_eq!(crate::nota_transport_position_beats(handle), 2.0);
        assert!(crate::access(handle, false, false, |engine| {
            ndms_storage::save_as(engine.document(), &path).is_ok()
        }));
        crate::nota_engine_destroy(handle);

        let reopened = ProjectDocument::open(&path).unwrap();
        let row = &reopened.manifest()["tracks"][0];
        let audio = |clip: &serde_json::Value| {
            let path = reopened
                .resolve_sample(clip["sample"].as_str().unwrap())
                .unwrap();
            Audio::read(&path).unwrap().frames
        };
        let [first, second] = row["takes"].as_array().unwrap().as_slice() else {
            panic!("expected the two committed loop takes");
        };
        for (take, sample) in [(first, 0.125), (second, 0.25)] {
            let frames = audio(take);
            assert_eq!(frames.len(), 4_000);
            assert!(frames.iter().all(|frame| *frame == [sample; 2]));
        }
        let [prior, replacement] = row["audioClips"].as_array().unwrap().as_slice() else {
            panic!("expected the prior loop clip and its new successor");
        };
        assert_eq!(prior["takeId"], second["id"]);
        assert_eq!(replacement["startBeat"], 2.0);
        assert_eq!(audio(replacement), [[-0.5; 2]; 13]);
    }

    #[test]
    fn immediate_save_after_transport_stop_reopens_audio_tail_and_midi_release() {
        use ndms_midi::{MidiEventKind, MidiTimeline};
        use ndms_project::ProjectDocument;
        use ndms_transport::TempoMap;

        unsafe extern "C" {
            fn nota_midi_test_port_add(
                handle: *mut crate::NotaEngine,
                name: *const std::ffi::c_char,
            ) -> i32;
            fn nota_midi_test_inject(
                handle: *mut crate::NotaEngine,
                source: i32,
                bytes: *const u8,
                len: i32,
            ) -> NotaResult;
        }

        let root = tempfile::tempdir().unwrap();
        let path = root.path().join("stop-tail.nota");
        let handle = crate::nota_engine_create();
        assert_eq!(
            crate::nota_engine_set_offline_render(handle, 1, 8_000.0),
            NotaResult::Ok
        );
        assert_eq!(crate::nota_transport_set_bpm(handle, 120.0), NotaResult::Ok);
        assert_eq!(crate::nota_transport_seek(handle, 1.0), NotaResult::Ok);
        let signal = Arc::new(Mutex::new(Signal {
            samples: [0.25; 128].into(),
            final_samples: vec![-0.5; 13],
            ..Signal::default()
        }));
        let midi_source = unsafe { nota_midi_test_port_add(handle, c"p14-synthetic".as_ptr()) };
        assert!(midi_source > 0);
        assert_eq!(
            crate::change(handle, |engine| {
                armed(engine, 1, 1);
                engine.add_track_row(json!({
                    "type":1,"armed":true,"instrument":{"kind":0},"midiClips":[]
                }))?;
                engine.add_track_row(json!({
                    "type":1,"armed":true,"instrument":{"kind":0},"midiFromTracks":[1],
                    "midiInputAllChannels":0,"midiClips":[]
                }))?;
                start(engine, 1, &signal);
                Ok(())
            }),
            NotaResult::Ok
        );

        let mut output = [[0.0; 2]; 141];
        assert_eq!(
            unsafe { crate::nota_engine_render_offline(handle, output.as_mut_ptr().cast(), 23) },
            NotaResult::Ok
        );
        let note = [0x90, 61, 96];
        assert_eq!(
            unsafe { nota_midi_test_inject(handle, midi_source, note.as_ptr(), note.len() as i32) },
            NotaResult::Ok
        );
        assert_eq!(
            unsafe { crate::nota_engine_render_offline(handle, output.as_mut_ptr().cast(), 118) },
            NotaResult::Ok
        );
        assert!(!signal.lock().unwrap().stopped);
        assert_eq!(crate::nota_transport_stop(handle), NotaResult::Ok);
        assert!(crate::access(handle, false, false, |engine| {
            ndms_storage::save_as(engine.document(), &path).is_ok()
        }));
        assert!(signal.lock().unwrap().stopped);
        assert_eq!(crate::recording::nota_engine_is_recording(handle), 0);
        crate::nota_engine_destroy(handle);

        let reopened = ProjectDocument::open(&path).unwrap();
        let tempo = TempoMap::from_manifest(reopened.manifest()).unwrap();
        let clip = &reopened.manifest()["tracks"][0]["audioClips"][0];
        assert_eq!(
            tempo.beat_to_frame(clip["startBeat"].as_f64().unwrap(), 8_000),
            4_000
        );
        // The clip is its whole file, which is read below (EngineRecordingAudio.cpp:292, 324).
        assert_eq!(clip["lengthFrames"], 0);
        let asset = reopened
            .resolve_sample(clip["sample"].as_str().unwrap())
            .unwrap();
        let audio = ndms_media::Audio::read(&asset).unwrap();
        assert_eq!(audio.sample_rate, 8_000);
        let expected: Vec<_> = [[0.25; 2]; 128]
            .into_iter()
            .chain([[-0.5; 2]; 13])
            .collect();
        assert_eq!(audio.frames, expected);

        let timeline = MidiTimeline::prepare(&reopened, &tempo, 8_000).unwrap();
        let mut notes = Vec::new();
        timeline.arrangement_events(4_000, 256, |event| match event.kind {
            MidiEventKind::NoteOn { pitch, .. } => {
                notes.push((event.track, event.frame_offset, true, pitch))
            }
            MidiEventKind::NoteOff { pitch, .. } => {
                notes.push((event.track, event.frame_offset, false, pitch))
            }
            _ => {}
        });
        // The recorded start is 0.005749999999999922 beats after the clip. Nota plays it on
        // sample 4022.9999999999995, truncated (RenderMidiAndSynth.cpp 126-153).
        assert_eq!(notes, [(2, 22, true, 61), (2, 141, false, 61)]);
    }

    #[test]
    fn tempo_record_move_cannot_change_a_calibrated_take_clock() {
        use crate::automation::write::{
            nota_engine_set_automation_record, nota_track_begin_automation_write,
            nota_track_end_automation_write,
        };

        let handle = crate::nota_engine_create();
        let signal = Arc::new(Mutex::new(Signal {
            samples: [0.25, 0.5, 0.75].into(),
            ..Signal::default()
        }));
        assert_eq!(
            crate::change(handle, |engine| {
                engine.set_mode(true, Some(8_000.0))?;
                engine.seek(1.0)?;
                armed(engine, 1, 1);
                start_take_using(engine, Some("synthetic"), 2, |_| {
                    Ok(Synthetic {
                        rate: 8_000,
                        channels: 1,
                        signal: Arc::clone(&signal),
                    })
                })?;
                engine.render(&mut [[0.0; 2]; 3], None, None)?;
                Ok(())
            }),
            NotaResult::Ok
        );
        const MASTER: i32 = crate::state::MASTER_TRACK_ID;
        const TEMPO: i32 = crate::transport::tempo::TARGET;
        nota_engine_set_automation_record(handle, 1);
        unsafe {
            nota_track_begin_automation_write(handle, MASTER, TEMPO, -1, -1, std::ptr::null(), 0);
        }
        assert_eq!(
            crate::nota_transport_set_bpm(handle, 155.0),
            NotaResult::AlreadyRunning
        );
        unsafe {
            nota_track_end_automation_write(handle, MASTER, TEMPO, -1, -1, std::ptr::null());
        }
        assert_eq!(crate::nota_transport_stop(handle), NotaResult::Ok);
        crate::access(handle, (), (), |engine| {
            let manifest = engine.document().manifest();
            assert!(crate::transport::tempo::tempo_points(manifest).is_none());
            let clip = &manifest["tracks"][0]["audioClips"][0];
            assert_eq!(clip["lengthFrames"], 3);
            let beat = clip["startBeat"].as_f64().unwrap();
            let frame = (engine.seconds_at_beat(beat) * 8_000.0).round();
            assert_eq!(frame, 3_998.0);
        });
        crate::nota_engine_destroy(handle);
    }

    #[test]
    fn native_record_compensates_linear_latency_and_trims_at_song_start() {
        for (start, expected, offset) in [(1.0, 0.9995, 0), (0.0, 0.0, 2)] {
            let mut engine = engine();
            engine.seek(start).unwrap();
            let track = armed(&mut engine, 1, 1);
            let signal = Arc::new(Mutex::new(Signal {
                samples: [0.25, 0.5, 0.75].into(),
                ..Signal::default()
            }));
            start_take_using(&mut engine, Some("asio:test"), 2, |_| {
                Ok(Synthetic {
                    rate: 8_000,
                    channels: 1,
                    signal,
                })
            })
            .unwrap();
            stop_take(&mut engine).unwrap();
            let index = engine.track_index(track).unwrap();
            let clip = &engine.document().manifest()["tracks"][index]["audioClips"][0];
            assert!((clip["startBeat"].as_f64().unwrap() - expected).abs() < 1e-10);
            assert_eq!(clip["sourceOffsetFrames"], offset);
            // Without a trim the clip is its whole file (EngineRecordingAudio.cpp:324).
            let length = if offset == 0 { 0 } else { 3 - offset };
            assert_eq!(clip["lengthFrames"], length);
            assert_eq!(recorded(&engine, track), [[0.25; 2], [0.5; 2], [0.75; 2]]);
        }
    }

    #[test]
    fn native_record_fault_lands_buffered_audio_on_first_stop() {
        for stop in [
            |handle| crate::recording::nota_engine_set_recording(handle, 0),
            |handle| crate::nota_transport_stop(handle),
        ] {
            let handle = crate::nota_engine_create();
            let mut track = 0;
            let signal = Arc::new(Mutex::new(Signal {
                final_samples: vec![0.75],
                ..Signal::default()
            }));
            assert_eq!(
                crate::change(handle, |engine| {
                    engine.set_mode(true, Some(8_000.0))?;
                    track = armed(engine, 1, 1);
                    start(engine, 1, &signal);
                    signal.lock().unwrap().samples.push_back(0.25);
                    drain_input(engine)?;
                    let mut signal = signal.lock().unwrap();
                    signal.samples.push_back(0.5);
                    signal.failed = true;
                    Ok(())
                }),
                NotaResult::Ok
            );

            assert_eq!(stop(handle), NotaResult::AudioDevice);
            assert!(signal.lock().unwrap().stopped);
            assert_eq!(crate::recording::nota_engine_is_recording(handle), 0);
            assert_eq!(crate::nota_transport_is_playing(handle), 0);
            assert_eq!(stop(handle), NotaResult::Ok);
            crate::access(handle, (), (), |engine| {
                assert_eq!(recorded(engine, track), [[0.25; 2], [0.5; 2], [0.75; 2]]);
                let index = engine.track_index(track).unwrap();
                let clips = &engine.document().manifest()["tracks"][index]["audioClips"];
                assert_eq!(clips.as_array().unwrap().len(), 1);
            });
            crate::nota_engine_destroy(handle);
        }
    }

    #[test]
    fn native_record_mixes_one_rendered_bus_with_device_input_in_either_order() {
        for (bus_first, device_render) in
            [(false, false), (true, false), (false, true), (true, true)]
        {
            let mut engine = engine();
            let fixture = tempfile::tempdir().unwrap();
            let path = fixture.path().join("bus-source.wav");
            ndms_media::Audio {
                sample_rate: 8_000,
                frames: vec![[0.25, -0.5]; 128],
            }
            .write_wav(&path)
            .unwrap();
            engine
                .add_track_with_sample(&path, |asset| {
                    Ok(json!({"type": 0, "audioClips": [
                        {"sample": asset.path, "startBeat": 1.0, "lengthFrames": 128}
                    ]}))
                })
                .unwrap();
            let add_bus = |engine: &mut Engine, source: i32| {
                engine
                    .add_track_row(json!({
                        "type": 0, "armed": true, "recordInput": source, "audioClips": []
                    }))
                    .unwrap()
            };
            let invalid_bus = add_bus(&mut engine, 1);
            let first_bus = bus_first.then(|| add_bus(&mut engine, -1));
            let device = armed(&mut engine, 1, 1);
            let bus = first_bus.unwrap_or_else(|| add_bus(&mut engine, -1));
            let extra_bus = add_bus(&mut engine, 2);
            let unavailable = armed(&mut engine, 2, 1);
            engine.seek(1.0).unwrap();
            let signal = Arc::new(Mutex::new(Signal {
                samples: [0.75; 128].into(),
                ..Signal::default()
            }));
            start_take_using(&mut engine, Some("selected-native"), 2, |_| {
                Ok(Synthetic {
                    rate: 8_000,
                    channels: 1,
                    signal: Arc::clone(&signal),
                })
            })
            .unwrap();

            assert_eq!(
                engine.recording.skipped,
                [(invalid_bus, 4), (extra_bus, 4), (unavailable, 1)]
            );
            let mut output = [[0.0; 2]; 128];
            if device_render {
                let mut renderer =
                    ndms_engine::Renderer::prepare(engine.document(), 8_000).unwrap();
                renderer.seek(4_000);
                let stamp = ndms_realtime::GraphStamp {
                    generation: 1,
                    revision: 1,
                };
                let (mut control, mut endpoint) = ndms_realtime::connect(renderer, stamp);
                let tap = control
                    .start_bus_capture(stamp, ndms_engine::NodeId::Master, 128)
                    .unwrap();
                engine.recording.take.as_mut().unwrap().bus_capture = Some(tap);
                control.play();
                endpoint.process(&mut output[..32]);
                drain_input(&mut engine).unwrap();
                // Offline inspection must not append a second copy during device capture.
                crate::recording::append_bus(
                    &mut engine.recording,
                    ndms_engine::NodeId::Master,
                    &output,
                )
                .unwrap();
                endpoint.process(&mut output[32..]);
                stop_take(&mut engine).unwrap();
            } else {
                assert_eq!(engine.render(&mut output, None, None).unwrap().1, 0);
                stop_take(&mut engine).unwrap();
            }
            assert!(output[64][0] > 0.0 && output[64][1] < 0.0);
            assert!(signal.lock().unwrap().stopped);

            let manifest = engine.document().manifest();
            for (track, beat) in [(device, 0.9995), (bus, 1.0)] {
                let clip = &manifest["tracks"][engine.track_index(track).unwrap()]["audioClips"][0];
                assert!((clip["startBeat"].as_f64().unwrap() - beat).abs() < 1e-10);
                assert_eq!(clip["sourceOffsetFrames"], 0);
                // The clip is its whole file (EngineRecordingAudio.cpp:292).
                assert_eq!(clip["lengthFrames"], 0);
            }
            assert_eq!(recorded(&engine, device), [[0.75; 2]; 128]);
            assert_eq!(recorded(&engine, bus), output);
        }
    }

    #[test]
    fn native_record_commit_failure_retains_take_for_retry() {
        let mut engine = engine();
        let track = armed(&mut engine, 1, 1);
        let signal = Arc::new(Mutex::new(Signal {
            samples: [0.25, 0.5].into(),
            ..Signal::default()
        }));
        start(&mut engine, 1, &signal);
        drain_input(&mut engine).unwrap();
        signal.lock().unwrap().failed = true;
        engine.recording.take.as_mut().unwrap().audio[0].width = 0;
        assert_eq!(stop_take(&mut engine), Err(NotaResult::Unknown));
        assert!(signal.lock().unwrap().stopped);
        assert!(engine.recording.active());
        let index = engine.track_index(track).unwrap();
        assert_eq!(
            engine.document().manifest()["tracks"][index]["audioClips"],
            json!([])
        );

        engine.recording.take.as_mut().unwrap().audio[0].width = 1;
        stop_take(&mut engine).unwrap();
        assert!(!engine.recording.active());
        assert_eq!(recorded(&engine, track), [[0.25; 2], [0.5; 2]]);
    }

    #[test]
    fn native_record_rejects_rate_mismatch_before_open() {
        let mut engine = engine();
        armed(&mut engine, 1, 1);

        struct Mismatched;
        impl Device for Mismatched {
            fn format(&self) -> (u32, usize) {
                (48_000, 4)
            }
            fn open(self) -> Result<Box<dyn Source>, NotaResult> {
                panic!("mismatched input must remain closed")
            }
        }

        assert_eq!(
            start_take_using(&mut engine, Some("input"), 0, |_| Ok(Mismatched)),
            Err(NotaResult::AudioDevice)
        );
        assert!(!engine.recording.active());
        assert!(!engine.playing());
    }

    #[test]
    fn native_record_leaves_device_closed_for_other_sources() {
        for (source, kind, disabled, test_channels, selected) in [
            (-1, 0, 0, 0, Some("input")),
            (0, 1, 0, 0, Some("input")),
            (0, 0, 1, 0, Some("input")),
            (0, 0, 0, 2, Some("input")),
            (0, 0, 0, 0, None),
        ] {
            let mut engine = engine();
            engine.track_io.disabled_inputs = disabled;
            engine.track_io.test_input_channels = test_channels;
            engine
                .add_track_row(json!({"type": kind, "armed": true, "recordInput": source}))
                .unwrap();
            start_take_using::<Synthetic>(&mut engine, selected, 0, |_| {
                panic!("native input must remain unselected")
            })
            .unwrap();
            if source != 0 || kind != 0 || test_channels > 0 {
                assert!(engine.recording.active());
            }
        }
    }
}
