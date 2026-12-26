// SPDX-License-Identifier: AGPL-3.0-only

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
    routes: Vec<InputRoute>,
    monitor: Option<InputMonitor>,
}

impl Capture {
    pub(super) fn new(
        channels: u16,
        generation: u64,
        start_frame: u64,
        routes: Vec<InputRoute>,
        monitor: Option<InputMonitor>,
    ) -> Result<Self, IoError> {
        if !(1..=256).contains(&routes.len()) {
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
            routes,
            monitor,
        })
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
        convert: impl Fn(T) -> f32,
    ) {
        if self.state.failed() || frames == 0 {
            return;
        }
        let Some(device_frame) = device_frame else {
            self.state.fail(InputProblem::CaptureClock);
            return;
        };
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

        if let Some(host_time) = host_time.filter(|time| *time != 0)
            && self.state.host_time.load(Relaxed) == 0
        {
            self.state.anchor_frame.store(start, Relaxed);
            self.state.host_time.store(host_time, Release);
        }
        self.state
            .device_lost_frames
            .fetch_add(start - next, Relaxed);

        match samples {
            Ok(data) if data.len() == frames.saturating_mul(self.channels) => {
                self.publish(start, frames, data, convert);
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
        if let Some(monitor) = &mut self.monitor {
            let mut stereo = [[0.0; 2]; 128];
            for data in data.chunks(channels * stereo.len()) {
                let count = data.len() / channels;
                for (dst, src) in stereo.iter_mut().zip(data.chunks_exact(channels)) {
                    *dst = monitor.channels.frame(src, &convert);
                }
                let accepted = monitor.sink.push(self.generation, &stereo[..count]);
                self.state
                    .monitor_dropped_frames
                    .fetch_add((count - accepted) as u64, Relaxed);
            }
        }
    }
}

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
