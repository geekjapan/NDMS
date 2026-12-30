// SPDX-License-Identifier: AGPL-3.0-only

use super::*;
use std::sync::atomic::AtomicBool;
use std::thread::{self, JoinHandle};
use std::time::Duration;

pub(crate) struct Clock {
    closing: Arc<AtomicBool>,
    thread: Option<JoinHandle<()>>,
}

impl Output {
    /// A paced software output clock that does not send audio to a device.
    pub fn negotiate_silent() -> OutputNegotiation {
        OutputNegotiation {
            device: audio::Device::Silent,
            config: OutputConfig {
                device_id: SILENT_OUTPUT_ID.into(),
                device_name: "Silent output".into(),
                sample_rate: 48_000,
                channels: 2,
                pair: ChannelPair::default(),
                cue_pair: None,
                buffer_frames: Some(512),
                latency_frames: None,
                sample_format: "F32".into(),
            },
        }
    }
}

/// Renders a silent output one block at a time on the caller's thread.
#[doc(hidden)]
pub struct StepClock {
    endpoint: AudioEndpoint,
    monitor: MonitorEndpoint,
    config: OutputConfig,
    counters: Arc<Counters>,
    buffer: Vec<f32>,
    host_time: u64,
    block_ticks: u64,
}

/// Host clock ticks in one block, whatever the platform's time base.
fn block_ticks(frames: u32, rate: u32) -> u64 {
    // The interval is rounded to whole frames, so measure many blocks at once.
    const BLOCKS: u32 = 1 << 20;
    let target = i64::from(frames) * i64::from(BLOCKS);
    let reaches =
        |ticks| midi_host_delta_frames(0, ticks, rate).is_ok_and(|elapsed| elapsed >= target);
    let (mut low, mut high) = (0, u64::MAX >> 16);
    while low < high {
        let middle = low + (high - low) / 2;
        if reaches(middle) {
            high = middle;
        } else {
            low = middle + 1;
        }
    }
    low / u64::from(BLOCKS)
}

impl StepClock {
    /// The host time of the next block. It moves with the transport and not with real time.
    pub fn host_time(&self) -> u64 {
        self.host_time
    }

    pub fn step(&mut self) {
        self.counters
            .callback_host_time
            .store(self.host_time, Relaxed);
        self.host_time += self.block_ticks;
        write_output(
            &mut self.endpoint,
            &mut self.buffer,
            &self.config,
            &self.counters,
            &mut self.monitor,
            std::convert::identity,
        );
    }

    /// The interleaved samples of the last block.
    pub fn samples(&self) -> &[f32] {
        &self.buffer
    }

    /// The interleaved samples that the last step sent to the device.
    pub fn block(&self) -> &[f32] {
        &self.buffer
    }
}

impl Output {
    /// A silent output whose transport moves only on [`StepClock::step`], so that a test can
    /// place an action between two blocks however slowly the machine runs. It runs at the rate
    /// that the renderer was prepared for.
    #[doc(hidden)]
    pub fn open_stepped(renderer: Renderer, stamp: GraphStamp) -> (Self, StepClock) {
        Self::open_stepped_as(Self::negotiate_silent().config, renderer, stamp)
    }

    /// The same clock as a synthetic device with its own outputs, so that a test can route
    /// Main and Cue and read what each output receives.
    #[doc(hidden)]
    pub fn open_stepped_device(
        device_id: &str,
        channels: u16,
        renderer: Renderer,
        stamp: GraphStamp,
    ) -> (Self, StepClock) {
        let config = OutputConfig {
            device_id: device_id.into(),
            device_name: "Synthetic output".into(),
            channels,
            ..Self::negotiate_silent().config
        };
        Self::open_stepped_as(config, renderer, stamp)
    }

    fn open_stepped_as(
        mut config: OutputConfig,
        renderer: Renderer,
        stamp: GraphStamp,
    ) -> (Self, StepClock) {
        config.sample_rate = renderer.whole_sample_rate().unwrap_or(config.sample_rate);
        let (control, endpoint) = ndms_realtime::connect(renderer, stamp);
        let counters = Arc::new(Counters::default());
        let (monitor, audition, monitor_endpoint) = monitor::connect();
        let frames = config.buffer_frames.expect("fixed silent clock");
        let clock = StepClock {
            endpoint,
            monitor: monitor_endpoint,
            buffer: vec![0.0; frames as usize * usize::from(config.channels)],
            config: config.clone(),
            counters: counters.clone(),
            host_time: midi_host_time(),
            block_ticks: block_ticks(frames, config.sample_rate),
        };
        let output = Self {
            #[cfg(target_os = "macos")]
            workgroup_host: Default::default(),
            stream: Some(audio::Stream::Silent(Clock {
                closing: Arc::default(),
                thread: None,
            })),
            control,
            monitor,
            audition,
            config,
            counters,
        };
        (output, clock)
    }
}

impl Clock {
    pub(super) fn start(
        config: OutputConfig,
        mut endpoint: AudioEndpoint,
        counters: Arc<Counters>,
        mut monitor: MonitorEndpoint,
    ) -> Result<Self, IoError> {
        let closing = Arc::new(AtomicBool::new(false));
        let stop = closing.clone();
        let frames = config.buffer_frames.expect("fixed silent clock");
        let period = Duration::from_secs_f64(f64::from(frames) / f64::from(config.sample_rate));
        let mut buffer = vec![0.0; frames as usize * 2];
        let thread = thread::Builder::new()
            .name("ndms-silent".into())
            .spawn(move || {
                let mut next = Instant::now();
                while !stop.load(Relaxed) {
                    let remaining = next.saturating_duration_since(Instant::now());
                    if !remaining.is_zero() {
                        thread::park_timeout(remaining);
                        continue;
                    }
                    write_output(
                        &mut endpoint,
                        &mut buffer,
                        &config,
                        &counters,
                        &mut monitor,
                        std::convert::identity,
                    );
                    next = (next + period).max(Instant::now());
                }
            })
            .map_err(|error| backend_error("start silent output", error))?;
        Ok(Self {
            closing,
            thread: Some(thread),
        })
    }

    pub(super) fn problem(&self) -> Option<OutputProblem> {
        self.thread
            .as_ref()
            .is_some_and(JoinHandle::is_finished)
            .then_some(OutputProblem::Backend)
    }
}

impl Drop for Clock {
    fn drop(&mut self) {
        self.closing.store(true, Relaxed);
        if let Some(thread) = self.thread.take() {
            thread.thread().unpark();
            let _ = thread.join();
        }
    }
}

#[cfg(test)]
#[test]
fn stepped_output_moves_only_when_stepped() {
    let stamp = GraphStamp {
        generation: 1,
        revision: 1,
    };
    let renderer = Renderer::prepare(&ProjectDocument::new(), 48_000).unwrap();
    let (mut output, mut clock) = Output::open_stepped(renderer, stamp);
    assert!(output.config().is_silent() && output.is_available());
    output.control().play();
    assert_eq!(output.status().callback_count, 0);
    for block in 1..=3 {
        clock.step();
        assert_eq!(output.snapshot().position, block * 512);
        assert_eq!(output.status().callback_count, block);
    }
    assert!(output.status().problem.is_none());
}

#[cfg(test)]
#[test]
fn silent_fallback_advances_transport_and_stops() {
    let negotiation = Output::negotiate_silent();
    let renderer =
        Renderer::prepare(&ProjectDocument::new(), negotiation.config().sample_rate).unwrap();
    let mut output = negotiation
        .open_prepared(
            renderer,
            GraphStamp {
                generation: 1,
                revision: 1,
            },
        )
        .unwrap();
    assert!(output.config().is_silent());
    assert!(output.config().latency_frames.is_none());
    #[cfg(all(windows, target_pointer_width = "64"))]
    assert!(output.asio().is_none());
    let advance = |output: &Output| {
        let target = output.status().callback_count + 3;
        let until = Instant::now() + Duration::from_secs(3);
        while output.status().callback_count < target && Instant::now() < until {
            thread::sleep(Duration::from_millis(5));
        }
        assert!(output.status().callback_count >= target);
        assert!(output.status().problem.is_none());
    };
    advance(&output);
    assert_eq!(output.snapshot().position, 0);
    output.control().play();
    let started = Instant::now();
    advance(&output);
    let config = output.config();
    let period = Duration::from_secs_f64(
        f64::from(config.buffer_frames.unwrap()) / f64::from(config.sample_rate),
    );
    assert!(started.elapsed() >= period);
    assert!(output.snapshot().playing && output.snapshot().position > 0);
    output.control().stop();
    advance(&output);
    assert!(!output.snapshot().playing);
    assert_eq!(output.snapshot().position, 0);
}
