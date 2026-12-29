// SPDX-License-Identifier: AGPL-3.0-only

use super::*;

pub(super) fn main_pair(requested: ChannelPair, channels: u16) -> ChannelPair {
    let left = requested.left;
    let adjacent = ChannelPair {
        left,
        right: if requested.right == left {
            left
        } else {
            left.saturating_add(1)
        },
    };
    adjacent
        .available(channels)
        .or_else(|| ChannelPair::default().available(channels))
        .unwrap_or_default()
}

pub(super) struct Routing {
    physical: OutputConfig,
    latency_ns: u64,
}

impl Routing {
    pub(super) fn new(physical: OutputConfig) -> Self {
        let latency_ns = input::asio::latency_ns(physical.latency_frames, physical.sample_rate);
        Self {
            physical,
            latency_ns,
        }
    }

    pub(super) fn render(
        &mut self,
        endpoint: &mut AudioEndpoint,
        output: &mut [f32],
        counters: &Counters,
        monitor: &mut MonitorEndpoint,
        callback_ns: u64,
    ) {
        counters
            .callback_host_time
            .store(callback_ns.saturating_add(self.latency_ns), Relaxed);
        write_output(
            endpoint,
            output,
            &self.physical,
            counters,
            monitor,
            std::convert::identity,
        );
    }
}

#[cfg(test)]
#[test]
fn f2062_mono_asio_route_switches_to_stereo_on_the_next_block() {
    let renderer = Renderer::prepare(&ProjectDocument::new(), 48_000).unwrap();
    let (mut control, mut endpoint) = ndms_realtime::connect(
        renderer,
        GraphStamp {
            generation: 1,
            revision: 0,
        },
    );
    let (_, _, mut monitor) = monitor::connect();
    let counters = Counters::default();
    let mut routing = Routing::new(OutputConfig {
        device_id: "asio:synthetic".into(),
        device_name: "Synthetic ASIO".into(),
        sample_rate: 48_000,
        channels: 5,
        pair: ChannelPair { left: 4, right: 4 },
        cue_pair: Some(ChannelPair { left: 2, right: 3 }),
        buffer_frames: Some(1),
        latency_frames: Some(12),
        sample_format: "ASIO".into(),
    });
    control
        .play_after_count_in(
            3,
            Box::new(|main, cue| {
                main.fill([0.75, -0.25]);
                if let Some(cue) = cue {
                    cue.fill([0.125, -0.5]);
                }
            }),
        )
        .unwrap();
    let before = 1_000_000_000;
    let mut render = || {
        let mut output = [f32::NAN; 5];
        routing.render(&mut endpoint, &mut output, &counters, &mut monitor, before);
        output
    };

    assert_eq!(render(), [0.0, 0.0, 0.125, -0.5, 0.25]);
    counters.set_output_pairs(
        ChannelPair::default(),
        Some(ChannelPair { left: 2, right: 3 }),
    );
    assert_eq!(render(), [0.75, -0.25, 0.125, -0.5, 0.0]);
    counters.set_output_pairs(ChannelPair { left: 2, right: 3 }, None);
    assert_eq!(render(), [0.0, 0.0, 0.75, -0.25, 0.0]);
    assert_eq!(render(), [0.0; 5]);
    assert_eq!(control.snapshot().position, 1);
    assert_eq!(counters.callback_count.load(Relaxed), 4);
    // ASIO reports 12 frames at 48 kHz between the switch and audible output.
    assert_eq!(counters.callback_host_time.load(Relaxed), before + 250_000);
}
