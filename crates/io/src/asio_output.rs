// SPDX-License-Identifier: AGPL-3.0-only

use super::*;

pub(super) struct Routing {
    physical: OutputConfig,
    latency_ns: u64,
    mono_mix: Option<(OutputConfig, Vec<f32>)>,
}

impl Routing {
    pub(super) fn new(physical: OutputConfig, frames: u32) -> Self {
        let mono_mix = (physical.pair.left == physical.pair.right).then(|| {
            let mut mix = physical.clone();
            mix.channels = if mix.cue_pair.is_some() { 4 } else { 2 };
            mix.pair = ChannelPair::default();
            mix.cue_pair = mix.cue_pair.map(|_| ChannelPair { left: 2, right: 3 });
            let scratch = vec![0.0; frames as usize * usize::from(mix.channels)];
            (mix, scratch)
        });
        let latency_ns = input::asio::latency_ns(physical.latency_frames, physical.sample_rate);
        Self {
            physical,
            mono_mix,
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
        let (main, cue) = counters.output_pairs(&self.physical);
        if main.left != main.right {
            write_routed_output(
                endpoint,
                output,
                &self.physical,
                counters,
                monitor,
                (main, cue),
                std::convert::identity,
            );
            return;
        }

        // Only the initial route can be mono. Live edits require a supported stereo pair.
        let (mix, scratch) = self.mono_mix.as_mut().expect("initial mono output mix");
        write_routed_output(
            endpoint,
            scratch,
            mix,
            counters,
            monitor,
            (mix.pair, mix.cue_pair),
            std::convert::identity,
        );
        output.fill(0.0);
        for (dst, src) in output
            .chunks_exact_mut(usize::from(self.physical.channels))
            .zip(scratch.chunks_exact(usize::from(mix.channels)))
        {
            dst[usize::from(main.left)] = 0.5 * (src[0] + src[1]);
            if let Some(cue) = cue {
                dst[usize::from(cue.left)] = src[2];
                dst[usize::from(cue.right)] = src[3];
            }
        }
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
    let mut routing = Routing::new(
        OutputConfig {
            device_id: "asio:synthetic".into(),
            device_name: "Synthetic ASIO".into(),
            sample_rate: 48_000,
            channels: 5,
            pair: ChannelPair { left: 4, right: 4 },
            cue_pair: Some(ChannelPair { left: 2, right: 3 }),
            buffer_frames: Some(1),
            latency_frames: Some(12),
            sample_format: "ASIO".into(),
        },
        1,
    );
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
