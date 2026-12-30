// SPDX-License-Identifier: AGPL-3.0-only

use super::blocks::BlockProducer;
use super::{InputClock, InputMonitor, InputProblem, InputRoute, InputStatus};
use crate::IoError;
use std::sync::{
    Arc,
    atomic::{
        AtomicI32, AtomicU8, AtomicU32, AtomicU64,
        Ordering::{Acquire, Relaxed, Release},
    },
};

pub(super) struct State {
    pub(super) next_frame: AtomicU64,
    callbacks: AtomicU64,
    callback_frames: AtomicU32,
    pub(super) latency_frames: AtomicU32,
    device_lost_frames: AtomicU64,
    monitor_dropped_frames: AtomicU64,
    host_time: AtomicU64,
    anchor_frame: AtomicU64,
    problem: AtomicU8,
    native_error: AtomicI32,
}

impl State {
    pub(super) fn new(start_frame: u64) -> Self {
        Self {
            next_frame: AtomicU64::new(start_frame),
            callbacks: AtomicU64::new(0),
            callback_frames: AtomicU32::new(0),
            latency_frames: AtomicU32::new(u32::MAX),
            device_lost_frames: AtomicU64::new(0),
            monitor_dropped_frames: AtomicU64::new(0),
            host_time: AtomicU64::new(0),
            anchor_frame: AtomicU64::new(0),
            problem: AtomicU8::new(0),
            native_error: AtomicI32::new(0),
        }
    }

    pub(super) fn fail(&self, problem: InputProblem) {
        let _ = self
            .problem
            .compare_exchange(0, problem as u8, Relaxed, Relaxed);
    }

    pub(super) fn failed(&self) -> bool {
        self.problem.load(Relaxed) != 0
    }

    pub(super) fn status(&self) -> InputStatus {
        let callback_frames = self.callback_frames.load(Relaxed);
        let latency_frames = self.latency_frames.load(Relaxed);
        let host_time = self.host_time.load(Acquire);
        let native_error = self.native_error.load(Relaxed);
        let next_frame = self.next_frame.load(Acquire);
        InputStatus {
            next_frame,
            callbacks: self.callbacks.load(Relaxed),
            callback_frames: (callback_frames != 0).then_some(callback_frames),
            latency_frames: (latency_frames != u32::MAX).then_some(latency_frames),
            device_lost_frames: self.device_lost_frames.load(Relaxed),
            monitor_dropped_frames: self.monitor_dropped_frames.load(Relaxed),
            clock: (host_time != 0).then(|| InputClock {
                frame: self.anchor_frame.load(Relaxed),
                host_time,
            }),
            problem: match self.problem.load(Relaxed) {
                1 => Some(InputProblem::DeviceUnavailable),
                2 => Some(InputProblem::StreamInvalidated),
                3 => Some(InputProblem::CaptureClock),
                4 => Some(InputProblem::NativeRender),
                5 => Some(InputProblem::StartupTimeout),
                6 => Some(InputProblem::PermissionDenied),
                7 => Some(InputProblem::Overrun),
                _ => None,
            },
            native_error: (native_error != 0).then_some(native_error),
        }
    }
}

pub(super) struct Capture {
    pub(super) state: Arc<State>,
    channels: usize,
    generation: u64,
    timeline_start: u64,
    device_start: Option<i64>,
    output_clock: Option<(super::RecordingClock, u32)>,
    routes: Vec<InputRoute>,
    pub(super) monitors: Vec<super::monitor::Feed>,
    blocks: Option<BlockProducer>,
    writer: Option<super::InputWriter>,
}

impl Capture {
    pub(super) fn new(
        channels: u16,
        generation: u64,
        start_frame: u64,
        routes: Vec<InputRoute>,
        monitor: Option<InputMonitor>,
    ) -> Result<Self, IoError> {
        if routes.len() > 256 || routes.is_empty() && monitor.is_none() {
            return Err(IoError::InvalidInputRoutes);
        }
        for route in &routes {
            route.channels.validate(channels)?;
        }
        if let Some(monitor) = &monitor {
            monitor.channels.validate(channels)?;
        }
        Ok(Self {
            state: Arc::new(State::new(start_frame)),
            channels: usize::from(channels),
            generation,
            timeline_start: start_frame,
            device_start: None,
            output_clock: None,
            routes,
            monitors: monitor.into_iter().map(Into::into).collect(),
            blocks: None,
            writer: None,
        })
    }

    pub(super) fn sync_to_output(&mut self, clock: super::RecordingClock, rate: u32) {
        self.output_clock = Some((clock, rate));
    }

    pub(super) fn with_blocks(channels: u16, blocks: BlockProducer) -> Self {
        Self {
            blocks: Some(blocks),
            ..Self::empty(channels)
        }
    }

    pub(super) fn with_writer(channels: u16, writer: super::InputWriter) -> Self {
        Self {
            writer: Some(writer),
            ..Self::empty(channels)
        }
    }

    pub(super) fn with_monitors(
        channels: u16,
        generation: u64,
        monitors: Vec<super::monitor::Feed>,
    ) -> Self {
        Self {
            generation,
            monitors,
            ..Self::empty(channels)
        }
    }

    pub(super) fn monitor_only(&self) -> bool {
        !self.monitors.is_empty() && self.routes.is_empty()
    }

    fn empty(channels: u16) -> Self {
        Self {
            state: Arc::new(State::new(0)),
            channels: usize::from(channels),
            generation: 0,
            timeline_start: 0,
            device_start: None,
            output_clock: None,
            routes: Vec::new(),
            monitors: Vec::new(),
            blocks: None,
            writer: None,
        }
    }

    #[cfg(any(target_os = "macos", test))]
    pub(super) fn process(
        &mut self,
        device_frame: Option<i64>,
        host_time: Option<u64>,
        frames: usize,
        samples: Result<&[f32], i32>,
    ) {
        self.process_samples(device_frame, host_time, frames, samples, |sample| sample);
    }

    pub(super) fn process_samples<T: Copy>(
        &mut self,
        device_frame: Option<i64>,
        host_time: Option<u64>,
        frames: usize,
        samples: Result<&[T], i32>,
        convert: impl Fn(T) -> f32 + Copy,
    ) {
        if self.state.failed() || frames == 0 {
            return;
        }
        let Some(device_frame) = device_frame else {
            self.state.fail(InputProblem::CaptureClock);
            return;
        };
        // The take clock gates the journal, not the user-approved live input.
        if let Ok(data) = samples
            && data.len() == frames.saturating_mul(self.channels)
        {
            if let Some(writer) = &mut self.writer {
                writer
                    .0
                    .process(Some(device_frame), host_time, data, convert);
            }
            self.publish_monitor(data, convert);
        }
        self.process_record_samples(device_frame, host_time, frames, samples, convert);
    }

    fn process_record_samples<T: Copy>(
        &mut self,
        device_frame: i64,
        host_time: Option<u64>,
        frames: usize,
        samples: Result<&[T], i32>,
        convert: impl Fn(T) -> f32,
    ) {
        if let Some((clock, rate)) = &self.output_clock
            && self.device_start.is_none()
        {
            let time = clock.input_time(*rate);
            match samples {
                Ok(data) if data.len() == frames.saturating_mul(self.channels) => {}
                Ok(_) => {
                    self.state.fail(InputProblem::StreamInvalidated);
                    return;
                }
                Err(status) => {
                    self.state.native_error.store(status, Relaxed);
                    self.state.fail(InputProblem::NativeRender);
                    return;
                }
            }
            let Some(output_host) = clock.host_time() else {
                self.state.callback_frames.store(frames as u32, Relaxed);
                self.state.callbacks.fetch_add(1, Relaxed);
                return;
            };
            if let Some(anchor) = clock.rolling_anchor() {
                self.timeline_start = time.input_frame(anchor.frame);
                self.state.next_frame.store(self.timeline_start, Relaxed);
            }
            let offset = host_time
                .filter(|host| *host != 0)
                .and_then(|host| crate::midi_host_delta_frames(output_host, host, *rate).ok());
            let Some(offset) = offset else {
                self.state.fail(InputProblem::CaptureClock);
                return;
            };
            let frames_after_origin = clock.frames_after_origin();
            let lead_in = time.input_frame(frames_after_origin.unsigned_abs());
            let offset = offset.saturating_sub(i64::try_from(lead_in).unwrap_or(i64::MAX));
            let skip = offset.unsigned_abs().min(frames as u64) as usize;
            if offset < 0 && skip == frames {
                return;
            }
            let (device_frame, frames, samples, aligned_host) = if offset < 0 {
                (
                    device_frame.saturating_add(skip as i64),
                    frames - skip,
                    samples.map(|samples| samples.get(skip * self.channels..).unwrap_or_default()),
                    (frames_after_origin == 0).then_some(output_host),
                )
            } else {
                (device_frame, frames, samples, host_time)
            };
            let Some(origin) = device_frame.checked_sub(offset.max(0)) else {
                self.state.fail(InputProblem::CaptureClock);
                return;
            };
            self.device_start = Some(origin);
            self.process_record_samples(device_frame, aligned_host, frames, samples, convert);
            return;
        }
        let origin = *self.device_start.get_or_insert(device_frame);
        let Some(start) = device_frame
            .checked_sub(origin)
            .and_then(|offset| u64::try_from(offset).ok())
            .and_then(|offset| self.timeline_start.checked_add(offset))
        else {
            self.state.fail(InputProblem::CaptureClock);
            return;
        };
        let next = self.state.next_frame.load(Relaxed);
        let Some(end) = start.checked_add(frames as u64).filter(|_| start >= next) else {
            self.state.fail(InputProblem::CaptureClock);
            return;
        };

        let gap = start - next;
        if self
            .blocks
            .as_ref()
            .is_some_and(|blocks| gap > blocks.capacity_frames(self.channels))
        {
            self.state.fail(InputProblem::CaptureClock);
            return;
        }

        if let Some(host_time) = host_time.filter(|time| *time != 0)
            && self.state.host_time.load(Relaxed) == 0
        {
            self.state.anchor_frame.store(start, Relaxed);
            self.state.host_time.store(host_time, Release);
        }
        self.state.device_lost_frames.fetch_add(gap, Relaxed);

        match samples {
            Ok(data) if data.len() == frames.saturating_mul(self.channels) => {
                if let Some(blocks) = &mut self.blocks {
                    blocks.publish(data, self.channels, gap as usize, convert);
                } else {
                    self.publish(start, frames, data, convert);
                }
            }
            Ok(_) => {
                self.state
                    .device_lost_frames
                    .fetch_add(frames as u64, Relaxed);
                self.state.fail(InputProblem::StreamInvalidated);
            }
            Err(status) => {
                self.state
                    .device_lost_frames
                    .fetch_add(frames as u64, Relaxed);
                self.state.native_error.store(status, Relaxed);
                self.state.fail(InputProblem::NativeRender);
            }
        }
        self.state.callback_frames.store(frames as u32, Relaxed);
        self.state.callbacks.fetch_add(1, Relaxed);
        self.state.next_frame.store(end, Release);
    }

    fn publish<T: Copy>(
        &mut self,
        start: u64,
        frames: usize,
        data: &[T],
        convert: impl Fn(T) -> f32,
    ) {
        let channels = self.channels;
        for route in &mut self.routes {
            route
                .sink
                .push_frames(self.generation, start, frames, |index| {
                    let offset = index * channels;
                    route
                        .channels
                        .frame(&data[offset..offset + channels], &convert)
                });
        }
    }

    fn publish_monitor<T: Copy>(&mut self, data: &[T], convert: impl Fn(T) -> f32) {
        for monitor in &mut self.monitors {
            let dropped = monitor.publish(self.generation, self.channels, data, &convert);
            if dropped != 0 {
                self.state
                    .monitor_dropped_frames
                    .fetch_add(dropped, Relaxed);
            }
        }
    }
}

#[cfg(test)]
pub(super) use tests::heap_ops_during;

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{ChannelPair, InputChannels};
    use ndms_media::Audio;
    use ndms_recording::{AudioRoute, RecordingConfig, Source, monitor_pair, open};
    use std::{
        alloc::{GlobalAlloc, Layout, System},
        cell::Cell,
    };

    struct CaptureAllocator;

    thread_local! {
        static CAPTURE_HEAP_OPS: Cell<Option<usize>> = const { Cell::new(None) };
    }

    #[global_allocator]
    static ALLOCATOR: CaptureAllocator = CaptureAllocator;

    unsafe impl GlobalAlloc for CaptureAllocator {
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
        let _ = CAPTURE_HEAP_OPS.try_with(|count| count.set(count.get().map(|count| count + 1)));
    }

    pub(in crate::input) fn heap_ops_during(run: impl FnOnce()) -> usize {
        CAPTURE_HEAP_OPS.set(Some(0));
        run();
        CAPTURE_HEAP_OPS.replace(None).unwrap()
    }

    #[test]
    fn f0859_mixed_take_keeps_raw_physical_and_records_post_fader_monitor_on_master() {
        use crate::{Counters, OutputConfig, OutputMonitor, monitor, write_output};
        use ndms_engine::{HardwareMonitorRoute, NodeId, Renderer};
        use ndms_project::ProjectDocument;
        use ndms_realtime::GraphStamp;

        const RATE: u32 = 48_000;
        const START: u64 = 1_024;
        const FRAMES: usize = 32;
        let scratch = tempfile::tempdir().unwrap();
        Audio {
            sample_rate: RATE,
            frames: vec![[0.25, -0.125]; 2_048],
        }
        .write_wav(&scratch.path().join("clips.wav"))
        .unwrap();
        let document = ProjectDocument::new()
            .with_asset_roots(&[scratch.path().to_owned()])
            .unwrap()
            .with_manifest(serde_json::json!({
                "formatVersion": 39,
                "tracks": [
                    {"type": 0, "volume": 0.5, "audioClips": [{"sample": "clips.wav"}]},
                    {"type": 0, "recordInput": -1, "audioClips": [{"sample": "clips.wav"}]}
                ]
            }))
            .unwrap();
        let route = HardwareMonitorRoute {
            track_id: 1,
            first_channel: 1,
            width: 2,
        };
        let mut renderer = Renderer::prepare(&document, RATE).unwrap();
        renderer.set_hardware_monitor_routes(vec![(route, 0)]);
        renderer.silence_master_monitor_inputs(vec![1]);
        let stamp = GraphStamp {
            generation: 1,
            revision: 1,
        };
        let (mut control, mut output) = ndms_realtime::connect(renderer, stamp);
        let mut bus = control
            .start_bus_capture(stamp, NodeId::Master, FRAMES)
            .unwrap();
        let (mut stream, recorder) = open(
            scratch.path(),
            RecordingConfig {
                generation: stamp.generation,
                sample_rate: RATE,
                start_frame: START,
                punch_in: None,
                punch_out: None,
                loop_frames: None,
                project_loop: None,
                audio: vec![
                    AudioRoute {
                        track: 0,
                        channels: 2,
                        source: Source::Physical {
                            input_frames: 0,
                            output_frames: 0,
                        },
                    },
                    AudioRoute {
                        track: 1,
                        channels: 2,
                        source: Source::Internal,
                    },
                ],
                midi: vec![],
                session_slots: false,
                audio_queue_frames: FRAMES,
                event_queue_capacity: FRAMES,
            },
        )
        .unwrap();
        let (monitor_in, monitor_out) = monitor_pair(FRAMES).unwrap();
        let channels = InputChannels::Stereo(ChannelPair { left: 1, right: 2 });
        let mut capture = Capture::new(
            3,
            stamp.generation,
            START,
            vec![InputRoute {
                channels,
                sink: stream.audio.remove(0),
            }],
            Some(InputMonitor {
                channels,
                sink: monitor_in,
            }),
        )
        .unwrap();
        let (mut monitor_control, _, mut monitor_output) = monitor::connect();
        monitor_control
            .set(Some(OutputMonitor {
                generation: stamp.generation,
                track: Some(route),
                gain: 0.25,
                sink: monitor_out,
            }))
            .unwrap();
        let config = OutputConfig {
            device_id: String::new(),
            device_name: String::new(),
            sample_rate: RATE,
            channels: 2,
            pair: ChannelPair::default(),
            cue_pair: None,
            buffer_frames: None,
            latency_frames: None,
            sample_format: "f32".into(),
        };
        let counters = Counters::default();
        control.seek(START);
        control.play();
        let mut samples = [0.0; 3 * FRAMES];
        samples[3 * 11..3 * 12].copy_from_slice(&[0.875, 0.5, -0.25]);
        let mut rendered = [0.0; 2 * FRAMES];
        assert_eq!(
            heap_ops_during(|| {
                capture.process(Some(0), Some(1), FRAMES, Ok(&samples));
                write_output(
                    &mut output,
                    &mut rendered,
                    &config,
                    &counters,
                    &mut monitor_output,
                    std::convert::identity,
                );
            }),
            0
        );

        bus.seal();
        let mut bus_pcm = [[0.0; 2]; FRAMES];
        assert_eq!(bus.read(&mut bus_pcm), FRAMES);
        assert_eq!(bus.dropped_frames(), 0);
        assert_eq!(
            stream.audio[0].push(stamp.generation, START, &bus_pcm),
            FRAMES
        );
        let recording = recorder.finish(START + FRAMES as u64).unwrap();
        let [take] = recording.takes() else {
            panic!("expected one mixed take")
        };
        let [physical, master] = take.audio.as_slice() else {
            panic!("expected two take destinations")
        };
        assert_eq!((take.start_frame, take.frame_count), (START, FRAMES as u64));
        let mut expected_physical = [[0.0; 2]; FRAMES];
        expected_physical[11] = [0.5, -0.25];
        let mut expected_master = [[0.0; 2]; FRAMES];
        let center = std::f32::consts::FRAC_1_SQRT_2;
        expected_master[11] = [0.0625 * center, -0.03125 * center];
        assert_eq!(bus_pcm, expected_master);
        assert!(rendered.chunks_exact(2).eq(expected_master));
        for (route, track, expected) in [
            (physical, 0, expected_physical),
            (master, 1, expected_master),
        ] {
            assert_eq!((route.track, route.missing_frames), (track, 0));
            let audio = Audio::read(&route.path).unwrap();
            assert_eq!(audio.sample_rate, RATE);
            assert_eq!(audio.frames, expected);
        }
    }

    #[test]
    fn session_count_in_audio_keeps_only_samples_after_the_output_boundary() {
        let scratch = tempfile::tempdir().unwrap();
        let config = RecordingConfig {
            generation: 1,
            sample_rate: 48_000,
            start_frame: 0,
            punch_in: Some(3),
            punch_out: Some(5),
            loop_frames: None,
            project_loop: None,
            audio: vec![AudioRoute {
                track: 0,
                channels: 1,
                source: Source::Physical {
                    input_frames: 1,
                    output_frames: 1,
                },
            }],
            midi: Vec::new(),
            session_slots: false,
            audio_queue_frames: 16,
            event_queue_capacity: 16,
        };
        let (stream, recorder) = open(scratch.path(), config).unwrap();
        let routes = stream
            .audio
            .into_iter()
            .map(|sink| InputRoute {
                channels: InputChannels::Mono(0),
                sink,
            })
            .collect();
        let clock = crate::RecordingClock::default();
        let mut capture = Capture::new(1, 1, 0, routes, None).unwrap();
        capture.sync_to_output(clock.clone(), 48_000);
        capture.process(Some(100), Some(10_000), 4, Ok(&[1.; 4]));
        assert_eq!(capture.state.status().next_frame, 0);

        clock.start(20_000);
        CAPTURE_HEAP_OPS.set(Some(0));
        capture.process(Some(104), Some(20_000), 4, Ok(&[0.75; 4]));
        capture.process(Some(108), None, 4, Ok(&[0.5, -0.25, 0.125, 0.75]));
        assert_eq!(CAPTURE_HEAP_OPS.replace(None), Some(0));
        let status = capture.state.status();
        assert_eq!(status.clock.unwrap().host_time, 20_000);
        assert_eq!(status.next_frame, 8);
        assert_eq!(status.device_lost_frames, 0);
        let recording = recorder.finish(5).unwrap();
        let take = &recording.takes()[recording.selected_take().unwrap()];
        assert_eq!(take.frame_count, 2);
        assert_eq!(take.audio[0].missing_frames, 0);
        let audio = Audio::read(&take.audio[0].path).unwrap();
        assert_eq!(audio.frames, [[-0.25; 2], [0.125; 2]]);
    }

    #[test]
    fn arrangement_count_in_discards_input_prefix_without_shifting_calibrated_audio() {
        let tmp = tempfile::tempdir().unwrap();
        let (stream, recorder) = open(
            tmp.path(),
            RecordingConfig {
                generation: 1,
                sample_rate: 48_000,
                start_frame: 100,
                punch_in: None,
                punch_out: None,
                loop_frames: None,
                project_loop: None,
                audio: vec![AudioRoute {
                    track: 0,
                    channels: 1,
                    source: Source::Physical {
                        input_frames: 1,
                        output_frames: 1,
                    },
                }],
                midi: vec![],
                session_slots: false,
                audio_queue_frames: 16,
                event_queue_capacity: 16,
            },
        )
        .unwrap();
        let routes = stream
            .audio
            .into_iter()
            .map(|sink| InputRoute {
                channels: InputChannels::Mono(0),
                sink,
            })
            .collect();
        let clock = crate::RecordingClock::default();
        let (sink, mut monitor) = monitor_pair(16).unwrap();
        let mut capture = Capture::new(
            1,
            1,
            100,
            routes,
            Some(InputMonitor {
                channels: InputChannels::Mono(0),
                sink,
            }),
        )
        .unwrap();
        capture.sync_to_output(clock.clone().after_count_in(3), 48_000);
        capture.process(Some(30), Some(10_000), 2, Ok(&[1.0; 2]));
        assert_eq!(capture.state.status().next_frame, 100);
        let mut before = [[0.0; 2]; 2];
        assert_eq!(monitor.mix(1, &mut before, 1.0), 2);
        assert_eq!(before, [[1.0; 2]; 2]);
        clock.start(20_000);
        let crossing = [0.875, 0.875, 0.875, 0.75, 0.75, -0.25, 0.125];
        CAPTURE_HEAP_OPS.set(Some(0));
        capture.process(Some(32), Some(20_000), crossing.len(), Ok(&crossing));
        assert_eq!(CAPTURE_HEAP_OPS.replace(None), Some(0));
        assert_eq!(capture.state.status().next_frame, 104);
        let mut monitored = [[0.0; 2]; 7];
        assert_eq!(monitor.mix(1, &mut monitored, 1.0), crossing.len());
        assert_eq!(monitored, crossing.map(|sample| [sample; 2]));
        let recording = recorder.finish(102).unwrap();
        let take = &recording.takes()[0];
        assert_eq!(take.start_frame, 100);
        assert_eq!(take.audio[0].missing_frames, 0);
        assert_eq!(
            Audio::read(&take.audio[0].path).unwrap().frames,
            [[-0.25; 2], [0.125; 2]]
        );
    }

    #[test]
    fn audio_starts_where_a_count_in_ends_after_its_tempo_changed() {
        use ndms_project::ProjectDocument;
        use ndms_realtime::{CountInClock, GraphStamp};

        /// The last host time that is `frames` after time 0.
        fn host(frames: i64) -> u64 {
            (0..48).rev().fold(0, |host, bit| {
                let later = host | 1 << bit;
                let delta = crate::midi_host_delta_frames(0, later, 48_000).unwrap();
                if delta <= frames { later } else { host }
            })
        }

        let renderer = |bpm: u32| {
            let document = ProjectDocument::new()
                .with_manifest(serde_json::json!({"formatVersion": 39, "transport": {"bpm": bpm}}))
                .unwrap();
            ndms_engine::Renderer::prepare(&document, 48_000).unwrap()
        };
        let stamp = |revision| GraphStamp {
            generation: 1,
            revision,
        };
        // The callback plays 16 of 48 count-in frames before the new tempo arrives.
        for (bpm, start) in [(240, 16 + 16), (60, 16 + 64), (120, 48)] {
            let tmp = tempfile::tempdir().unwrap();
            let (stream, recorder) = open(
                tmp.path(),
                RecordingConfig {
                    generation: 1,
                    sample_rate: 48_000,
                    start_frame: 100,
                    punch_in: None,
                    punch_out: None,
                    loop_frames: None,
                    project_loop: None,
                    audio: vec![AudioRoute {
                        track: 0,
                        channels: 1,
                        source: Source::Internal,
                    }],
                    midi: vec![],
                    session_slots: false,
                    audio_queue_frames: 256,
                    event_queue_capacity: 16,
                },
            )
            .unwrap();
            let routes = (stream.audio.into_iter())
                .map(|sink| InputRoute {
                    channels: InputChannels::Mono(0),
                    sink,
                })
                .collect();
            let count_in = CountInClock::new(48);
            let clock = crate::RecordingClock::default();
            let mut capture = Capture::new(1, 1, 100, routes, None).unwrap();
            capture.sync_to_output(clock.clone().after_count_in(count_in.clone()), 48_000);

            let (mut control, mut output) = ndms_realtime::connect(renderer(120), stamp(0));
            control
                .play_after_arrangement_count_in(
                    stamp(0),
                    100,
                    count_in.clone(),
                    Box::new(|_, _| {}),
                )
                .unwrap();
            // The input follows one block behind the output. Its level counts its frames.
            clock.start(host(1_000));
            let read = |capture: &mut Capture, from: i64| {
                let block = std::array::from_fn::<_, 16, _>(|frame| {
                    (from + frame as i64 + 1) as f32 / 256.0
                });
                CAPTURE_HEAP_OPS.set(Some(0));
                capture.process(Some(30 + from), Some(host(1_000 + from)), 16, Ok(&block));
                assert_eq!(CAPTURE_HEAP_OPS.replace(None), Some(0));
            };
            for block in 0..8 {
                if block == 1 && bpm != 120 {
                    control
                        .publish_take_tempo(stamp(1), renderer(bpm), None)
                        .unwrap();
                }
                output.process(&mut [[0.0; 2]; 16]);
                if block > 0 {
                    read(&mut capture, 16 * (block - 1));
                }
            }
            assert_eq!(control.snapshot().position, 100 + 128 - start as u64);
            let end = 100 + 112 - start as u64;
            assert_eq!(capture.state.status().next_frame, end);
            let recording = recorder.finish(end).unwrap();
            let take = &recording.takes()[0];
            assert_eq!(take.audio[0].missing_frames, 0);
            let frames = Audio::read(&take.audio[0].path).unwrap().frames;
            let expected = (start..112)
                .map(|frame| [(frame + 1) as f32 / 256.0; 2])
                .collect::<Vec<_>>();
            assert_eq!(frames, expected, "{bpm} BPM");
        }
    }

    #[test]
    fn rolling_audio_uses_the_callback_anchor_for_punch_latency_and_recovery() {
        use ndms_recording::{RecordingSpan, open_rolling, recover};

        let tmp = tempfile::tempdir().unwrap();
        let clock = crate::RecordingClock::default();
        let resolver = clock.clone();
        let (stream, recorder) = open_rolling(
            tmp.path(),
            RecordingConfig {
                generation: 1,
                sample_rate: 48_000,
                start_frame: 0,
                punch_in: None,
                punch_out: None,
                loop_frames: None,
                project_loop: None,
                audio: vec![AudioRoute {
                    track: 0,
                    channels: 1,
                    source: Source::Physical {
                        input_frames: 1,
                        output_frames: 1,
                    },
                }],
                midi: vec![],
                session_slots: false,
                audio_queue_frames: 16,
                event_queue_capacity: 16,
            },
            None,
            move || {
                resolver.rolling_anchor().map(|anchor| {
                    Ok(RecordingSpan {
                        start: anchor.frame,
                        punch_in: Some(anchor.frame + 1),
                        punch_out: Some(anchor.frame + 3),
                        loop_frames: None,
                        project_loop: None,
                    })
                })
            },
        )
        .unwrap();
        let routes = stream
            .audio
            .into_iter()
            .map(|sink| InputRoute {
                channels: InputChannels::Mono(0),
                sink,
            })
            .collect();
        let mut capture = Capture::new(1, 1, 0, routes, None).unwrap();
        capture.sync_to_output(clock.clone(), 48_000);
        capture.process(Some(40), Some(10_000), 4, Ok(&[1.0; 4]));
        assert_eq!(capture.state.status().next_frame, 0);
        assert!(clock.start_rolling(20_000, 10_000));
        let pcm = [0.75, 0.75, 0.5, -0.25, 0.125, 0.75];
        CAPTURE_HEAP_OPS.set(Some(0));
        capture.process(Some(44), Some(20_000), pcm.len(), Ok(&pcm));
        assert_eq!(CAPTURE_HEAP_OPS.replace(None), Some(0));
        let status = capture.state.status();
        assert_eq!(status.next_frame, 10_006);
        assert_eq!(status.clock.unwrap().frame, 10_000);
        assert_eq!(status.device_lost_frames, 0);
        let path = recorder.directory().to_owned();
        drop(capture);
        drop(recorder);

        // The detached writer keeps the journal locked until its last sync.
        let journal = std::fs::OpenOptions::new()
            .read(true)
            .write(true)
            .open(path.join("lock"))
            .unwrap();
        journal.lock().unwrap();
        journal.unlock().unwrap();
        let recording = recover(&path).unwrap();
        let take = &recording.takes()[0];
        assert!(recording.interrupted());
        assert_eq!(take.start_frame, 10_001);
        assert_eq!(take.frame_count, 2);
        assert_eq!(take.audio[0].missing_frames, 0);
        assert_eq!(
            Audio::read(&take.audio[0].path).unwrap().frames,
            [[-0.25; 2], [0.125; 2]]
        );
    }

    #[test]
    fn native_blocks_preserve_interleaving_and_retain_only_the_contiguous_prefix() {
        use crate::input::blocks;

        assert!(matches!(
            blocks::channel(3, 0),
            Err(IoError::InputBufferSize)
        ));
        assert!(matches!(
            blocks::channel(3, usize::MAX),
            Err(IoError::InputBufferSize)
        ));
        let (producer, mut blocks) = blocks::channel(3, 3).unwrap();
        let mut capture = Capture::with_blocks(3, producer);
        assert_eq!(blocks.channels(), 3);
        let mut dst = [-1.0; 7];
        assert_eq!(blocks.read(&mut dst), 0);

        CAPTURE_HEAP_OPS.set(Some(0));
        capture.process_samples(Some(20), None, 2, Ok(&[1i16, 2, 3, 4, 5, 6]), f32::from);
        assert_eq!(CAPTURE_HEAP_OPS.replace(None), Some(0));
        assert_eq!(blocks.available_frames(), 2);
        assert_eq!(blocks.read(&mut dst[..2]), 0);
        assert_eq!(blocks.read(&mut dst[..4]), 1);
        assert_eq!(dst, [1.0, 2.0, 3.0, -1.0, -1.0, -1.0, -1.0]);

        CAPTURE_HEAP_OPS.set(Some(0));
        capture.process(
            Some(22),
            None,
            3,
            Ok(&[7.0, 8.0, 9.0, 10.0, 11.0, 12.0, 13.0, 14.0, 15.0]),
        );
        assert_eq!(CAPTURE_HEAP_OPS.replace(None), Some(0));
        assert_eq!(blocks.lost_frames(), 1);
        assert_eq!(blocks.read(&mut dst), 2);
        assert_eq!(dst, [4.0, 5.0, 6.0, 7.0, 8.0, 9.0, -1.0]);
        capture.process(Some(25), None, 1, Ok(&[16.0, 17.0, 18.0]));
        assert_eq!(blocks.lost_frames(), 2);

        drop(capture);
        assert_eq!(blocks.read(&mut dst), 1);
        assert_eq!(dst[..3], [10.0, 11.0, 12.0]);
        assert_eq!(blocks.read(&mut dst), 0);
    }

    #[test]
    fn native_blocks_keep_device_gap_separate_from_queue_overflow() {
        use crate::input::blocks;

        let (producer, mut blocks) = blocks::channel(2, 130).unwrap();
        let mut capture = Capture::with_blocks(2, producer);
        capture.process(Some(100), None, 1, Ok(&[1.0, -1.0]));
        let mut dst = [f32::NAN; 260];
        assert_eq!(blocks.read(&mut dst[..2]), 1);
        assert_eq!(dst[..2], [1.0, -1.0]);

        CAPTURE_HEAP_OPS.set(Some(0));
        capture.process(Some(229), None, 1, Ok(&[2.0, -2.0]));
        capture.process(Some(230), None, 1, Ok(&[3.0, -3.0]));
        assert_eq!(CAPTURE_HEAP_OPS.replace(None), Some(0));

        assert_eq!(blocks.available_frames(), 130);
        assert_eq!(blocks.read(&mut dst), 130);
        assert_eq!(dst[..256], [0.0; 256]);
        assert_eq!(dst[256..], [2.0, -2.0, 3.0, -3.0]);
        assert_eq!(blocks.lost_frames(), 0);
        let status = capture.state.status();
        assert_eq!(status.device_lost_frames, 128);
        assert_eq!(blocks.gap_events(), 1);
        assert_eq!(status.next_frame, 131);
        assert_eq!(status.problem, None);
    }

    #[test]
    fn native_blocks_reject_unbounded_clock_gap_and_retain_buffered_audio() {
        use crate::input::blocks;

        let (producer, mut blocks) = blocks::channel(1, 4).unwrap();
        let mut capture = Capture::with_blocks(1, producer);
        capture.process(Some(0), None, 1, Ok(&[1.0]));
        capture.process(Some(i64::MAX), None, 1, Ok(&[2.0]));
        capture.process(Some(1), None, 1, Ok(&[3.0]));

        let mut dst = [f32::NAN; 4];
        assert_eq!(blocks.read(&mut dst), 1);
        assert_eq!(dst[0], 1.0);
        assert_eq!(blocks.lost_frames(), 0);
        let status = capture.state.status();
        assert_eq!(status.device_lost_frames, 0);
        assert_eq!(status.next_frame, 1);
        assert_eq!(status.problem, Some(InputProblem::CaptureClock));
    }

    #[test]
    fn native_blocks_keep_the_aligned_prefix_when_a_gap_contributes_to_overflow() {
        use crate::input::blocks;

        let (producer, mut blocks) = blocks::channel(2, 4).unwrap();
        let mut capture = Capture::with_blocks(2, producer);
        capture.process(Some(20), None, 1, Ok(&[1.0, -1.0]));
        capture.process(Some(23), None, 2, Ok(&[2.0, -2.0, 3.0, -3.0]));

        let mut dst = [f32::NAN; 8];
        assert_eq!(blocks.read(&mut dst), 4);
        assert_eq!(dst, [1.0, -1.0, 0.0, 0.0, 0.0, 0.0, 2.0, -2.0]);
        assert_eq!(blocks.lost_frames(), 1);
        assert_eq!(capture.state.status().device_lost_frames, 2);

        capture.process(Some(25), None, 1, Ok(&[4.0, -4.0]));
        assert_eq!(blocks.available_frames(), 0);
        assert_eq!(blocks.lost_frames(), 2);
        assert_eq!(capture.state.status().next_frame, 6);
    }

    #[test]
    fn captured_routes_share_clock_and_monitor_capacity_cannot_drop_disk_frames() {
        let scratch = tempfile::tempdir().unwrap();
        let config = RecordingConfig {
            generation: 21,
            sample_rate: 48_000,
            start_frame: 100,
            punch_in: None,
            punch_out: None,
            loop_frames: None,
            project_loop: None,
            audio: vec![
                AudioRoute {
                    track: 0,
                    channels: 2,
                    source: Source::Physical {
                        input_frames: 1,
                        output_frames: 1,
                    },
                },
                AudioRoute {
                    track: 1,
                    channels: 1,
                    source: Source::Physical {
                        input_frames: 1,
                        output_frames: 1,
                    },
                },
            ],
            midi: Vec::new(),
            session_slots: false,
            audio_queue_frames: 16,
            event_queue_capacity: 16,
        };
        let (stream, recorder) = open(scratch.path(), config).unwrap();
        let mut audio = stream.audio.into_iter();
        let stereo = InputChannels::Stereo(ChannelPair { left: 3, right: 1 });
        let routes = vec![
            InputRoute {
                channels: stereo,
                sink: audio.next().unwrap(),
            },
            InputRoute {
                channels: InputChannels::Mono(2),
                sink: audio.next().unwrap(),
            },
        ];
        let (monitor, mut monitor_out) = monitor_pair(1).unwrap();
        let monitor = InputMonitor {
            channels: stereo,
            sink: monitor,
        };
        let mut capture = Capture::new(4, 21, 100, routes, Some(monitor)).unwrap();
        let first = [
            0.0, 0.125, 0.25, 0.375, 0.0, 0.25, 0.375, 0.5, 0.0, -0.25, -0.5, 0.75,
        ];
        let second = [0.0, 0.5, 0.625, -0.25, 0.0, -0.5, -0.625, 0.25];
        CAPTURE_HEAP_OPS.set(Some(0));
        capture.process(Some(-20), Some(1200), 3, Ok(&first));
        capture.process(Some(-16), Some(1300), 2, Ok(&second));
        assert_eq!(CAPTURE_HEAP_OPS.replace(None), Some(0));

        let mut monitored = [[0.0; 2]; 2];
        assert_eq!(monitor_out.mix(21, &mut monitored, 1.0), 1);
        assert_eq!(monitored[0], [0.375, 0.125]);
        let status = capture.state.status();
        assert_eq!(status.next_frame, 106);
        assert_eq!(
            status.clock,
            Some(InputClock {
                frame: 100,
                host_time: 1200
            })
        );
        assert_eq!(status.device_lost_frames, 1);
        assert_eq!(status.monitor_dropped_frames, 4);
        assert_eq!(status.callbacks, 2);
        assert_eq!(status.problem, None);

        capture.process(Some(-15), Some(1350), 1, Ok(&[0.0; 4]));
        assert_eq!(
            capture.state.status().problem,
            Some(InputProblem::CaptureClock)
        );
        assert_eq!(capture.state.status().next_frame, 106);

        drop(capture);
        let recording = recorder.finish(status.next_frame).unwrap();
        assert_eq!(recording.stats().dropped_audio_frames, 0);
        let takes = &recording.takes()[0].audio;
        assert_eq!(takes[0].missing_frames, 3);
        assert_eq!(takes[1].missing_frames, 3);
        let stereo = Audio::read(&takes[0].path).unwrap();
        let mono = Audio::read(&takes[1].path).unwrap();
        assert_eq!(stereo.sample_rate, 48_000);
        assert_eq!(
            stereo.frames,
            [
                [0.75, -0.25],
                [0.0; 2],
                [-0.25, 0.5],
                [0.25, -0.5],
                [0.0; 2],
                [0.0; 2],
            ]
        );
        assert_eq!(
            mono.frames,
            [
                [-0.5; 2],
                [0.0; 2],
                [0.625; 2],
                [-0.625; 2],
                [0.0; 2],
                [0.0; 2]
            ]
        );
    }

    /// The take counts at the output's rate and the device at its own. Both start at the same
    /// moment, whichever callback carries it: Nota EngineRecordingAudio.cpp:285-335.
    #[test]
    fn a_device_at_another_rate_starts_beside_the_output_clock() {
        for (output, input) in [(48_000, 44_100), (44_100, 96_000), (96_000, 48_000)] {
            let time = ndms_recording::InputTime::new(output, input);
            let host =
                |frame: i64| (2_000_000_000 + frame * 1_000_000_000 / i64::from(input)) as u64;
            // Joining playback at frame 7_000, or after a count-in of 7_000 frames.
            for rolling in [true, false] {
                let clock = crate::RecordingClock::default().at_rate(output);
                let (start, first) = if rolling {
                    assert!(clock.start_rolling(2_000_000_000, 7_000));
                    (time.input_frame(7_000), 0)
                } else {
                    clock.start(2_000_000_000);
                    (900, time.input_frame(7_000) as i64)
                };
                let clock = if rolling {
                    clock
                } else {
                    clock.after_count_in(7_000)
                };
                let scratch = tempfile::tempdir().unwrap();
                let config = RecordingConfig {
                    generation: 5,
                    sample_rate: input,
                    start_frame: start,
                    punch_in: None,
                    punch_out: None,
                    loop_frames: None,
                    project_loop: None,
                    audio: vec![AudioRoute {
                        track: 0,
                        channels: 1,
                        source: Source::Physical {
                            input_frames: 0,
                            output_frames: 0,
                        },
                    }],
                    midi: Vec::new(),
                    session_slots: false,
                    audio_queue_frames: 32_768,
                    event_queue_capacity: 16,
                };
                let (mut stream, recorder) = open(scratch.path(), config).unwrap();
                let route = InputRoute {
                    channels: InputChannels::Mono(0),
                    sink: stream.audio.remove(0),
                };
                let opened = if rolling { 0 } else { start };
                let mut capture = Capture::new(1, 5, opened, vec![route], None).unwrap();
                capture.sync_to_output(clock, input);
                // Each sample holds its distance from the take's start in device frames.
                let mut frame = first - 300;
                for _ in 0..4 {
                    let samples = (frame..frame + 256)
                        .map(|frame| (frame - first) as f32 / 1_024.0)
                        .collect::<Vec<_>>();
                    capture.process(Some(frame), Some(host(frame)), 256, Ok(&samples));
                    frame += 256;
                }
                let status = capture.state.status();
                assert_eq!(status.problem, None);
                assert_eq!(status.device_lost_frames, 0);
                assert_eq!(status.next_frame, start + (frame - first) as u64);
                let anchor = status.clock.unwrap();
                assert_eq!(
                    anchor.host_time,
                    host(first + (anchor.frame - start) as i64)
                );
                drop(capture);
                let recording = recorder.finish(status.next_frame).unwrap();
                let take = &recording.takes()[0].audio[0];
                assert_eq!(take.missing_frames, 0);
                let audio = Audio::read(&take.path).unwrap();
                assert_eq!(audio.frames.len(), (frame - first) as usize);
                for (index, [left, _]) in audio.frames.iter().enumerate() {
                    assert_eq!(*left, index as f32 / 1_024.0, "{input} into {output}");
                }
            }
        }
    }

    #[test]
    fn queue_overrun_and_device_failure_preserve_the_capture_timeline() {
        let scratch = tempfile::tempdir().unwrap();
        let config = RecordingConfig {
            generation: 3,
            sample_rate: 48_000,
            start_frame: 10,
            punch_in: None,
            punch_out: None,
            loop_frames: None,
            project_loop: None,
            audio: vec![AudioRoute {
                track: 0,
                channels: 1,
                source: Source::Physical {
                    input_frames: 0,
                    output_frames: 0,
                },
            }],
            midi: Vec::new(),
            session_slots: false,
            audio_queue_frames: 2,
            event_queue_capacity: 16,
        };
        let (mut stream, recorder) = open(scratch.path(), config).unwrap();
        let route = InputRoute {
            channels: InputChannels::Mono(0),
            sink: stream.audio.remove(0),
        };
        let mut capture = Capture::new(1, 3, 10, vec![route], None).unwrap();
        capture.process(Some(41), None, 4, Ok(&[0.25, 0.5, 0.75, 1.0]));
        capture.process(Some(45), Some(900), 2, Err(-10874));
        capture.process(Some(47), Some(901), 1, Ok(&[0.75]));
        let status = capture.state.status();
        assert_eq!(status.next_frame, 16);
        assert_eq!(status.device_lost_frames, 2);
        assert_eq!(status.native_error, Some(-10874));
        assert_eq!(status.problem, Some(InputProblem::NativeRender));
        drop(capture);
        let recording = recorder.finish(status.next_frame).unwrap();
        let take = &recording.takes()[0].audio[0];
        assert_eq!(recording.stats().dropped_audio_frames, 2);
        assert_eq!(take.missing_frames, 4);
        assert_eq!(
            Audio::read(&take.path).unwrap().frames,
            [[0.25; 2], [0.5; 2], [0.0; 2], [0.0; 2], [0.0; 2], [0.0; 2]]
        );
    }
}
