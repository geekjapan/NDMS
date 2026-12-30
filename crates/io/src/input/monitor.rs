// SPDX-License-Identifier: AGPL-3.0-only

use super::{
    ChannelPair, Input, InputChannels, InputDevice, InputMonitor, IoError, capture::Capture,
};
use crate::OutputMonitor;
use ndms_engine::HardwareMonitorRoute;
use std::sync::Arc;

impl InputDevice {
    /// Listen only to the approved physical routes. Recording taps keep their native rate.
    pub fn start_monitors(
        self,
        generation: u64,
        routes: &[HardwareMonitorRoute],
        output_rate: u32,
    ) -> Result<(Input, Vec<OutputMonitor>), IoError> {
        let (inputs, outputs) = self.monitor_feeds(generation, routes, output_rate)?;
        let capture = Capture::with_monitors(self.config.channels, generation, inputs);
        self.start_capture(capture, false)
            .map(|input| (input, outputs))
    }

    /// Monitor the selected lanes of this take without opening another device stream.
    pub fn start_monitored_recording(
        self,
        generation: u64,
        start_frame: u64,
        routes: Vec<super::InputRoute>,
        output_clock: Option<super::RecordingClock>,
        monitors: (&[HardwareMonitorRoute], u32),
        session: bool,
    ) -> Result<(Input, Vec<OutputMonitor>), IoError> {
        if session && routes.len() != 1 || routes.iter().any(|route| !self.accepts(route.channels))
        {
            return Err(IoError::InvalidInputRoutes);
        }
        let (inputs, outputs) = self.monitor_feeds(generation, monitors.0, monitors.1)?;
        let mut capture =
            Capture::new(self.config.channels, generation, start_frame, routes, None)?;
        capture.monitors = inputs;
        self.start_timed_capture(capture, output_clock, session)
            .map(|input| (input, outputs))
    }

    fn monitor_feeds(
        &self,
        generation: u64,
        routes: &[HardwareMonitorRoute],
        output_rate: u32,
    ) -> Result<(Vec<Feed>, Vec<OutputMonitor>), IoError> {
        let rate = self.config.sample_rate;
        if !(1..=256).contains(&routes.len())
            || !(8_000..=384_000).contains(&rate)
            || !(8_000..=384_000).contains(&output_rate)
        {
            return Err(IoError::InvalidInputRoutes);
        }
        let kernel = (rate != output_rate).then(|| kernel(rate, output_rate));
        let mut inputs = Vec::with_capacity(routes.len());
        let mut outputs = Vec::with_capacity(routes.len());
        for &route in routes {
            let first = route.first_channel;
            let channels = match route.width {
                1 => InputChannels::Mono(first),
                2 => InputChannels::Stereo(ChannelPair {
                    left: first,
                    right: first.checked_add(1).ok_or(IoError::InvalidInputRoutes)?,
                }),
                _ => return Err(IoError::InvalidInputRoutes),
            };
            if !self.accepts(channels) {
                return Err(IoError::InvalidInputRoutes);
            }
            let (sink, output) =
                ndms_recording::monitor_pair(4096).map_err(|_| IoError::InvalidInputRoutes)?;
            inputs.push(Feed {
                input: InputMonitor { channels, sink },
                converter: kernel.as_ref().map(|table| Converter {
                    table: table.clone(),
                    rate,
                    output_rate,
                    phase: 0,
                    history: [[0.0; 2]; TAPS],
                }),
            });
            outputs.push(OutputMonitor {
                generation,
                track: Some(route),
                gain: 1.0,
                sink: output,
            });
        }
        Ok((inputs, outputs))
    }
}

pub(super) struct Feed {
    input: InputMonitor,
    converter: Option<Converter>,
}

impl From<InputMonitor> for Feed {
    fn from(input: InputMonitor) -> Self {
        Self {
            input,
            converter: None,
        }
    }
}

impl Feed {
    pub(super) fn publish<T: Copy>(
        &mut self,
        generation: u64,
        channels: usize,
        data: &[T],
        convert: impl Fn(T) -> f32,
    ) -> u64 {
        let mut output = [[0.0; 2]; 128];
        let mut count = 0;
        let mut lost = 0;
        let sink = &mut self.input.sink;
        let mut emit = |frame| {
            output[count] = frame;
            count += 1;
            if count == output.len() {
                lost += count - sink.push(generation, &output);
                count = 0;
            }
        };
        for frame in data.chunks_exact(channels) {
            let frame = self.input.channels.frame(frame, &convert);
            if let Some(converter) = &mut self.converter {
                converter.push(frame, &mut emit);
            } else {
                emit(frame);
            }
        }
        (lost + count - sink.push(generation, &output[..count])) as u64
    }
}

// A causal, windowed sinc filter. Build the phase table once outside the callback.
const TAPS: usize = 32;
const PHASES: usize = 256;
type Table = Arc<[[f32; TAPS]]>;

fn kernel(rate: u32, output_rate: u32) -> Table {
    let cutoff = (output_rate as f64 / rate as f64).min(1.0) * 0.95;
    (0..PHASES)
        .map(|phase| {
            let mut weights = std::array::from_fn(|i| {
                let x = i as f64 + phase as f64 / PHASES as f64 - (TAPS / 2) as f64;
                let angle = x * std::f64::consts::PI;
                let sinc = if x == 0.0 {
                    cutoff
                } else {
                    (cutoff * angle).sin() / angle
                };
                (sinc * (0.5 + 0.5 * (angle / (TAPS / 2) as f64).cos())) as f32
            });
            let total = weights.iter().sum::<f32>();
            for w in &mut weights {
                *w /= total;
            }
            weights
        })
        .collect()
}

struct Converter {
    table: Table,
    rate: u32,
    output_rate: u32,
    phase: u32,
    history: [[f32; 2]; TAPS],
}

impl Converter {
    fn push(&mut self, frame: [f32; 2], emit: &mut impl FnMut([f32; 2])) {
        self.history.copy_within(..TAPS - 1, 1);
        self.history[0] = frame;
        while self.phase < self.output_rate {
            let weights = &self.table[self.phase as usize * PHASES / self.output_rate as usize];
            let mut filtered = [0.0; 2];
            for (weight, sample) in weights.iter().zip(&self.history) {
                filtered[0] += weight * sample[0];
                filtered[1] += weight * sample[1];
            }
            emit(filtered);
            self.phase += self.rate;
        }
        self.phase -= self.output_rate;
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        Counters, InputConfig, OutputConfig, input::capture::heap_ops_during, input_port, monitor,
        write_output,
    };
    use ndms_engine::Renderer;
    use ndms_project::ProjectDocument;
    use ndms_realtime::GraphStamp;

    #[test]
    fn f0859_cross_rate_monitor_preserves_phase_and_filters_above_output_nyquist() {
        use std::f64::consts::TAU;
        for rate in [44_100, 96_000] {
            let (mut writer, port) = input_port(
                InputConfig {
                    device_id: "test".into(),
                    device_name: "fixture".into(),
                    sample_rate: rate,
                    channels: 2,
                    buffer_frames: None,
                    latency_frames: None,
                },
                &[true; 2],
            )
            .unwrap();
            let route = HardwareMonitorRoute {
                track_id: 1,
                first_channel: 0,
                width: 2,
            };
            let (_input, mut outputs) = port.device().start_monitors(1, &[route], 48_000).unwrap();
            let signal: Vec<_> = (0..rate / 10)
                .map(|frame| {
                    let t = TAU * f64::from(frame) / f64::from(rate);
                    [
                        (1500.0 * t).sin() as f32,
                        if rate > 48_000 {
                            (36_000.0 * t).cos() as f32
                        } else {
                            0.0
                        },
                    ]
                })
                .collect();
            let mut output = vec![[0.0; 2]; 4801];
            let mut n = 0;
            // The FIR must retain history and sub-sample phase across non-integral block ratios.
            for (i, block) in signal.chunks(257).enumerate() {
                writer.push((i * 257) as i64, 1, block.as_flattened());
                n += outputs[0].sink.mix(1, &mut output[n..], 1.0);
            }
            assert_eq!(n, 4800);
            for (i, &[pass, stop]) in output[..n].iter().enumerate().skip(48) {
                let t = i as f64 / 48_000.0 - (TAPS / 2) as f64 / f64::from(rate);
                assert!(
                    (f64::from(pass) - (TAU * 1500.0 * t).sin()).abs() < 0.002,
                    "{rate} Hz, frame {i}: {pass}"
                );
                assert!(stop.abs() < 0.002, "{rate} Hz, frame {i}: {stop}");
            }
        }
    }

    #[test]
    fn f0859_two_monitors_run_when_stopped_and_playing_and_resume_clips_on_revoke() {
        let root = tempfile::tempdir().unwrap();
        ndms_media::Audio {
            sample_rate: 48_000,
            frames: vec![[0.25, -0.125]; 4096],
        }
        .write_wav(&root.path().join("clip.wav"))
        .unwrap();
        let project = ProjectDocument::new()
            .with_asset_roots(&[root.path().to_owned()])
            .unwrap()
            .with_manifest(serde_json::json!({"formatVersion":39,"tracks":[
                {"type":0,"volume":0.5,"audioClips":[{"sample":"clip.wav"}]},
                {"type":0,"volume":1.0},
                {"type":0,"recordInput":-1,"audioClips":[{"sample":"clip.wav"}]}
            ]}))
            .unwrap();
        let mono = HardwareMonitorRoute {
            track_id: 10,
            first_channel: 0,
            width: 1,
        };
        let stereo = HardwareMonitorRoute {
            track_id: 11,
            first_channel: 1,
            width: 2,
        };
        let config = OutputConfig {
            device_id: String::new(),
            device_name: String::new(),
            sample_rate: 48_000,
            channels: 2,
            pair: ChannelPair::default(),
            cue_pair: None,
            buffer_frames: None,
            latency_frames: None,
            sample_format: "f32".into(),
        };
        let center = std::f32::consts::FRAC_1_SQRT_2;
        for (rate, count) in [(48_000, 480), (44_100, 441), (96_000, 960)] {
            let (mut writer, port) = input_port(
                InputConfig {
                    device_id: "test".into(),
                    device_name: "fixture".into(),
                    sample_rate: rate,
                    channels: 3,
                    buffer_frames: None,
                    latency_frames: None,
                },
                &[true; 3],
            )
            .unwrap();
            let mut renderer = Renderer::prepare(&project, 48_000).unwrap();
            renderer.set_hardware_monitor_routes(vec![(mono, 0), (stereo, 1)]);
            renderer.silence_master_monitor_inputs(vec![2]);
            let (mut transport, mut endpoint) = ndms_realtime::connect(
                renderer,
                GraphStamp {
                    generation: 7,
                    revision: 1,
                },
            );
            let (mut control, _, mut mix) = monitor::connect();
            let (listen, outputs) = port
                .device()
                .start_monitors(7, &[stereo, mono], 48_000)
                .unwrap();
            control.replace(outputs).unwrap();
            let mut render = || {
                let mut output = [[0.0; 2]; 480];
                let counters = Counters::default();
                let ops = heap_ops_during(|| {
                    write_output(
                        &mut endpoint,
                        output.as_flattened_mut(),
                        &config,
                        &counters,
                        &mut mix,
                        std::convert::identity,
                    )
                });
                assert_eq!(ops, 0);
                output
            };
            let samples = [0.5, 0.75, -0.25].repeat(count);
            for block in 0..3 {
                if block == 1 {
                    transport.play();
                }
                if block == 2 {
                    transport.stop();
                }
                let offset = block * count;
                assert_eq!(
                    heap_ops_during(|| {
                        writer.push(offset as i64, 1, &samples[..111]);
                        writer.push(offset as i64 + 37, 2, &samples[111..]);
                    }),
                    0
                );
                let output = render();
                assert_eq!(transport.snapshot().playing, block == 1);
                let start = if rate != 48_000 && block == 0 { 48 } else { 0 };
                for [left, right] in &output[start..] {
                    // RenderSessionAndMonitor.cpp:277-289 copies the input unscaled:
                    // 0.5 * 0.5 + 0.75 on the left, 0.5 * 0.5 - 0.25 on the right.
                    assert!(
                        (left - center).abs() < 1e-6 && right.abs() < 1e-6,
                        "{rate} Hz, {block}: {left} {right}"
                    );
                }
            }
            assert_eq!(listen.stop().unwrap().monitor_dropped_frames, 0);
            transport.seek(1024);
            transport.play();
            assert_eq!(render()[0], [0.125 * center, -0.0625 * center]);
        }
    }
}
