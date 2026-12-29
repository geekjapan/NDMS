// SPDX-License-Identifier: AGPL-3.0-only

use crate::IoError;
use ndms_recording::MonitorOutput;
use rtrb::{Consumer, Producer, RingBuffer};

pub struct OutputMonitor {
    pub generation: u64,
    pub track: Option<ndms_engine::HardwareMonitorRoute>,
    pub gain: f32,
    pub sink: MonitorOutput,
}

pub(crate) struct Monitors {
    pub(crate) main: Option<OutputMonitor>,
    pub(crate) tracks: Vec<Track>,
}

pub(crate) struct Track {
    pub(crate) input: OutputMonitor,
    pub(crate) index: Option<usize>,
    pub(crate) used: bool,
}

pub(crate) struct MonitorControl {
    pub(crate) connection: u64,
    pending: Producer<Option<Monitors>>,
    retired: Consumer<Monitors>,
}

pub(crate) struct MonitorEndpoint {
    pending: Consumer<Option<Monitors>>,
    retired: Producer<Monitors>,
    pub(crate) active: Option<Monitors>,
    pub(crate) audition: crate::audition::Mix,
    pub(crate) mix: Option<crate::OutputMix>,
    pub(crate) stereo: Option<ndms_engine::StereoMaster>,
}

pub(crate) fn connect() -> (MonitorControl, crate::audition::Control, MonitorEndpoint) {
    use std::sync::atomic::{AtomicU64, Ordering};
    static CONNECTION: AtomicU64 = AtomicU64::new(1);
    const PENDING: usize = 4;
    let (audition_control, audition) = crate::audition::connect();
    let (pending_tx, pending_rx) = RingBuffer::new(PENDING);
    // Retire the whole published batch even if the control thread has not reclaimed the last one.
    let (retired_tx, retired_rx) = RingBuffer::new(2 * PENDING);
    (
        MonitorControl {
            connection: CONNECTION.fetch_add(1, Ordering::Relaxed),
            pending: pending_tx,
            retired: retired_rx,
        },
        audition_control,
        MonitorEndpoint {
            pending: pending_rx,
            retired: retired_tx,
            active: None,
            audition,
            mix: None,
            stereo: None,
        },
    )
}

impl MonitorControl {
    pub(crate) fn ready(&self) -> bool {
        !self.pending.is_full()
    }

    pub(crate) fn set(&mut self, monitor: Option<OutputMonitor>) -> Result<(), IoError> {
        self.replace(monitor.into_iter().collect())
    }

    pub(crate) fn replace(&mut self, monitors: Vec<OutputMonitor>) -> Result<(), IoError> {
        while self.retired.pop().is_ok() {}
        if monitors.iter().any(|m| !(0.0..=1.0).contains(&m.gain)) {
            return Err(IoError::InvalidMonitorGain);
        }
        let mut group = Monitors {
            main: None,
            tracks: Vec::with_capacity(monitors.len()),
        };
        for input in monitors {
            if input.track.is_none() {
                if group.main.replace(input).is_some() {
                    return Err(IoError::InvalidInputRoutes);
                }
            } else {
                group.tracks.push(Track {
                    input,
                    index: None,
                    used: false,
                });
            }
        }
        let monitor = (group.main.is_some() || !group.tracks.is_empty()).then_some(group);
        self.pending.push(monitor).map_err(|_| IoError::MonitorBusy)
    }
}

impl MonitorEndpoint {
    pub(crate) fn refresh(&mut self) {
        for _ in 0..self.pending.slots() {
            if self.active.is_none() {
                self.active = self.pending.pop().expect("published monitor command");
            } else {
                let Ok(slot) = self.retired.write_chunk_uninit(1) else {
                    break;
                };
                let monitor = self.pending.pop().expect("published monitor command");
                // The ring keeps replaced endpoints alive until the control thread reclaims them.
                slot.fill_from_iter(std::mem::replace(&mut self.active, monitor));
            }
        }
    }
}

pub(crate) fn shared_clock_selftest() -> bool {
    const BLOCK: usize = 512;
    const FIRST: usize = 10;
    const GENERATION: u64 = 1;
    let Ok((mut source, sink)) = ndms_recording::monitor_pair(BLOCK) else {
        return false;
    };
    let (mut control, _, mut device) = connect();
    if control
        .set(Some(OutputMonitor {
            generation: GENERATION,
            track: None,
            gain: 1.0,
            sink,
        }))
        .is_err()
    {
        return false;
    }
    let input: [[f32; 2]; BLOCK] = std::array::from_fn(|index| {
        let value = index as f32;
        [value, -value]
    });
    if source.push(GENERATION, &input) != BLOCK {
        return false;
    }
    device.refresh();
    let Some(monitor) = device.active.as_mut().and_then(|group| group.main.as_mut()) else {
        return false;
    };
    let mut first = [[0.0; 2]; FIRST];
    let mut rest = [[0.0; 2]; BLOCK - FIRST];
    monitor
        .sink
        .mix(monitor.generation, &mut first, monitor.gain)
        == FIRST
        && monitor
            .sink
            .mix(monitor.generation, &mut rest, monitor.gain)
            == BLOCK - FIRST
        && first == input[..FIRST]
        && rest == input[FIRST..]
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{ChannelPair, Counters, OutputConfig, write_output};
    use ndms_engine::{GraphMap, HardwareMonitorRoute, Renderer};
    use ndms_project::ProjectDocument;
    use ndms_realtime::GraphStamp;
    use ndms_recording::monitor_pair;

    #[test]
    fn f0859_first_mixed_bus_block_waits_for_the_published_monitor() {
        use crate::render_output;
        use std::sync::Arc;
        use std::sync::atomic::{AtomicU64, Ordering::Relaxed};

        const RATE: u32 = 48_000;
        const START: u64 = 1_024;
        const FRAMES: usize = 8;
        let scratch = tempfile::tempdir().unwrap();
        ndms_media::Audio {
            sample_rate: RATE,
            frames: vec![[0.75, -0.75]; 2_048],
        }
        .write_wav(&scratch.path().join("clips.wav"))
        .unwrap();
        let document = ProjectDocument::new()
            .with_asset_roots(&[scratch.path().to_owned()])
            .unwrap()
            .with_manifest(serde_json::json!({
                "formatVersion": 39,
                "tracks": [
                    {"type": 0, "volume": 0.5, "audioClips": [{"sample": "clips.wav"}]}
                ]
            }))
            .unwrap();
        let route = HardwareMonitorRoute {
            track_id: 17,
            first_channel: 0,
            width: 2,
        };
        let stamp = GraphStamp {
            generation: 1,
            revision: 1,
        };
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
        for rolling in [false, true] {
            let mut renderer = Renderer::prepare(&document, RATE).unwrap();
            renderer.set_hardware_monitor_routes(vec![(route, 0)]);
            let (mut control, mut audio) = ndms_realtime::connect(renderer, stamp);
            let (mut monitor_control, _, mut monitor) = connect();
            let counters = Counters::default();
            let mut output = [0.0; 2 * FRAMES];
            control.seek(START);
            let mut stopped_bus = None;
            if rolling {
                control.play();
                write_output(
                    &mut audio,
                    &mut output,
                    &config,
                    &counters,
                    &mut monitor,
                    std::convert::identity,
                );
                assert!(
                    output[0] > 0.25,
                    "the underlying clip must be audible before In"
                );
            } else {
                stopped_bus = Some(
                    control
                        .start_bus_capture(stamp, ndms_engine::NodeId::Master, 64)
                        .unwrap(),
                );
            }

            let callback = audio.begin_device_callback(&mut output, 2, None);
            // Model a UI turn between the callback's control and monitor reads.
            for _ in 0..3 {
                monitor_control.set(None).unwrap();
            }
            let (mut source, sink) = monitor_pair(2 * FRAMES).unwrap();
            monitor_control
                .set(Some(OutputMonitor {
                    generation: stamp.generation,
                    track: Some(route),
                    gain: 0.25,
                    sink,
                }))
                .unwrap();
            let acknowledged = Arc::new(AtomicU64::new(0));
            let mut bus = if rolling {
                let acknowledged = acknowledged.clone();
                control
                    .arm_rolling_capture(
                        stamp,
                        Some((ndms_engine::NodeId::Master, 64)),
                        None,
                        Box::new(move |frame| {
                            acknowledged.store(frame.unwrap_or_default(), Relaxed);
                            frame.is_some()
                        }),
                    )
                    .unwrap()
                    .unwrap()
            } else {
                control.play();
                stopped_bus.unwrap()
            };
            render_output(
                callback,
                &mut monitor,
                &config,
                false,
                std::convert::identity,
            );
            assert_eq!(bus.available_frames(), 0);
            assert_eq!(acknowledged.load(Relaxed), 0);

            assert_eq!(
                source.push(stamp.generation, &[[0.5, -0.25]; FRAMES]),
                FRAMES
            );
            write_output(
                &mut audio,
                &mut output,
                &config,
                &counters,
                &mut monitor,
                std::convert::identity,
            );
            let mut captured = [[0.0; 2]; FRAMES];
            assert_eq!(bus.read(&mut captured), FRAMES);
            let center = std::f32::consts::FRAC_1_SQRT_2;
            assert_eq!(captured, [[0.0625 * center, -0.03125 * center]; FRAMES]);
            assert!(output.chunks_exact(2).eq(captured));
            if rolling {
                assert_eq!(acknowledged.load(Relaxed), START + 2 * FRAMES as u64);
            }
        }
    }

    #[test]
    fn f0859_track_monitor_replaces_clips_and_uses_track_fader() {
        let scratch = tempfile::tempdir().unwrap();
        ndms_media::Audio {
            sample_rate: 48_000,
            frames: vec![[0.25, -0.25]; 2_048],
        }
        .write_wav(&scratch.path().join("monitor.wav"))
        .unwrap();
        let document = ProjectDocument::new()
            .with_asset_roots(&[scratch.path().to_owned()])
            .unwrap()
            .with_manifest(serde_json::json!({
                "formatVersion": 39,
                "tracks": [{
                    "type": 0,
                    "volume": 0.5,
                    "audioClips": [{"sample": "monitor.wav", "startBeat": 0, "lengthFrames": 2_048}]
                }]
            }))
            .unwrap();
        let route = HardwareMonitorRoute {
            track_id: 17,
            first_channel: 1,
            width: 2,
        };
        let prepare = |route| {
            let mut renderer = Renderer::prepare(&document, 48_000).unwrap();
            renderer.set_hardware_monitor_routes(vec![(route, 0)]);
            renderer
        };
        let unmoved = || GraphMap::in_place(&document, &document);
        let renderer = prepare(route);
        let stamp = GraphStamp {
            generation: 1,
            revision: 2,
        };
        let (mut playback, mut endpoint) = ndms_realtime::connect(renderer, stamp);
        let (mut control, _, mut callback) = connect();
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
        let counters = Counters::default();
        let center = std::f32::consts::FRAC_1_SQRT_2;
        let render = |endpoint: &mut ndms_realtime::AudioEndpoint,
                      callback: &mut MonitorEndpoint| {
            let mut frames = [0.0; 2];
            write_output(
                endpoint,
                &mut frames,
                &config,
                &counters,
                callback,
                |sample| sample,
            );
            frames
        };

        playback.seek(1_024);
        playback.play();
        assert_eq!(
            render(&mut endpoint, &mut callback),
            [0.125 * center, -0.125 * center]
        );

        let (mut source, sink) = monitor_pair(8).unwrap();
        assert_eq!(source.push(1, &[[0.5, 0.25]; 6]), 6);
        control
            .set(Some(OutputMonitor {
                generation: 1,
                track: Some(route),
                gain: 0.5,
                sink,
            }))
            .unwrap();
        assert_eq!(
            render(&mut endpoint, &mut callback),
            [0.125 * center, 0.0625 * center]
        );
        let mut revised = stamp;
        revised.revision += 1;
        playback
            .publish_edit(revised, prepare(route), unmoved())
            .unwrap();
        assert_eq!(
            render(&mut endpoint, &mut callback),
            [0.125 * center, 0.0625 * center]
        );
        assert_eq!(playback.snapshot().stamp, revised);

        revised.revision += 1;
        playback
            .publish_edit(
                revised,
                prepare(HardwareMonitorRoute {
                    first_channel: 0,
                    ..route
                }),
                unmoved(),
            )
            .unwrap();
        assert_eq!(
            render(&mut endpoint, &mut callback),
            [0.125 * center, -0.125 * center]
        );

        revised.revision += 1;
        assert_eq!(source.push(1, &[[0.75, 0.25]]), 1);
        playback
            .publish_edit(
                revised,
                prepare(HardwareMonitorRoute {
                    track_id: 18,
                    ..route
                }),
                unmoved(),
            )
            .unwrap();
        assert_eq!(
            render(&mut endpoint, &mut callback),
            [0.125 * center, -0.125 * center]
        );

        revised.revision += 1;
        playback
            .publish_edit(revised, prepare(route), unmoved())
            .unwrap();
        assert_eq!(render(&mut endpoint, &mut callback), [0.0; 2]);
        assert_eq!(source.push(1, &[[0.5, 0.25]; 3]), 3);
        playback.stop();
        assert_eq!(
            render(&mut endpoint, &mut callback),
            [0.125 * center, 0.0625 * center]
        );
        assert!(!playback.snapshot().playing);

        playback.seek(1_024);
        playback.play();
        assert_eq!(
            render(&mut endpoint, &mut callback),
            [0.125 * center, 0.0625 * center]
        );
        assert!(playback.snapshot().playing);
        drop(source);
        assert_eq!(
            render(&mut endpoint, &mut callback),
            [0.125 * center, -0.125 * center]
        );

        let (mut stale, sink) = monitor_pair(1).unwrap();
        stale.push(2, &[[0.5, 0.25]]);
        control
            .set(Some(OutputMonitor {
                generation: 2,
                track: Some(route),
                gain: 1.0,
                sink,
            }))
            .unwrap();
        assert_eq!(
            render(&mut endpoint, &mut callback),
            [0.125 * center, -0.125 * center]
        );
    }

    #[test]
    fn f0859_frozen_playback_precedes_master_and_hardware_monitoring() {
        let document = ProjectDocument::new()
            .with_manifest(serde_json::json!({
                "formatVersion": 39,
                "tracks": [{"type": 0}, {"type": 0, "recordInput": -1}]
            }))
            .unwrap();
        let route = HardwareMonitorRoute {
            track_id: 1,
            first_channel: 0,
            width: 1,
        };
        let frozen = |samples| {
            std::sync::Arc::new(ndms_media::Audio {
                sample_rate: 48_000,
                frames: vec![samples; 64],
            })
        };
        let mut renderer = Renderer::prepare_frozen_tracks(
            &document,
            48_000,
            [(0, frozen([0.25, 0.125])), (1, frozen([0.0, -0.25]))],
        )
        .unwrap();
        renderer.set_hardware_monitor_routes(vec![(route, 0)]);
        renderer.silence_master_monitor_inputs(vec![1]);
        let (mut playback, mut endpoint) = ndms_realtime::connect(
            renderer,
            GraphStamp {
                generation: 1,
                revision: 0,
            },
        );
        playback.play();
        let mut frames = [0.0; 2];
        endpoint.process_interleaved_with_device_monitor(
            &mut frames,
            2,
            None,
            std::convert::identity,
            |_, _, _, _| {},
            Some(ndms_realtime::DeviceTrackMonitor {
                generation: 1,
                route,
                read: &mut |input| {
                    input.fill([0.75; 2]);
                    true
                },
            }),
        );
        let center = std::f32::consts::FRAC_1_SQRT_2;
        assert_eq!(frames, [0.25 * center, -0.125 * center]);
    }

    #[test]
    fn monitor_can_attach_and_detach_at_callback_boundaries() {
        let (mut control, _, mut callback) = connect();
        let renderer = Renderer::prepare(&ProjectDocument::new(), 48_000).unwrap();
        let stamp = GraphStamp {
            generation: 1,
            revision: 0,
        };
        let (_playback, mut endpoint) = ndms_realtime::connect(renderer, stamp);
        let config = OutputConfig {
            device_id: String::new(),
            device_name: String::new(),
            sample_rate: 48_000,
            channels: 4,
            pair: ChannelPair { left: 3, right: 1 },
            cue_pair: None,
            buffer_frames: None,
            latency_frames: None,
            sample_format: "f32".into(),
        };
        let counters = Counters::default();
        let (mut source, sink) = monitor_pair(2).unwrap();
        source.push(10, &[[0.25, -0.5]]);
        control
            .set(Some(OutputMonitor {
                generation: 10,
                track: None,
                gain: 0.5,
                sink,
            }))
            .unwrap();
        assert!(callback.active.is_none());
        let mut frames = [0.0; 4];
        write_output(
            &mut endpoint,
            &mut frames,
            &config,
            &counters,
            &mut callback,
            |sample| sample,
        );
        assert_eq!(frames, [0.0, -0.25, 0.0, 0.125]);
        control.set(None).unwrap();
        write_output(
            &mut endpoint,
            &mut frames,
            &config,
            &counters,
            &mut callback,
            |sample| sample,
        );
        assert!(callback.active.is_none());
        assert_eq!(frames, [0.0; 4]);
        assert_eq!(control.retired.slots(), 1);
        control.set(None).unwrap();
        assert_eq!(control.retired.slots(), 0);
    }
}
