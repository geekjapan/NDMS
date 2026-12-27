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
