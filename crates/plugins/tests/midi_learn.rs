// SPDX-License-Identifier: AGPL-3.0-only

#![cfg(target_os = "linux")]

use std::{
    path::PathBuf,
    time::{Duration, Instant},
};

use ndms_plugins::{
    ApprovedBinary, AudioBlock, BLOCK_FRAMES, BinaryFormat, ParameterEvent, PlaybackConfig,
    PluginCommand, PluginControl, PluginEffect, PluginEvent, PluginId, PluginState, StagedBinary,
    scan_binary, start_binary_playback_for_callback,
};

const TIMEOUT: Duration = Duration::from_secs(5);
const SAVED: f32 = 0.5;
const AUTOMATED: f32 = 0.25;
const TOUCHED: f32 = 0.75;

fn fixture(key: &str) -> PathBuf {
    PathBuf::from(std::env::var_os(key).unwrap())
}

struct Device {
    binary: ApprovedBinary,
    id: PluginId,
}

impl Device {
    fn start(&self, state: Option<PluginState>) -> Playing {
        let config = PlaybackConfig {
            worker: fixture("NDMS_TEST_PLUGIN_HOST"),
            id: self.id,
            sample_rate: 48_000,
            initial_state: state,
            timeout: TIMEOUT,
        };
        let (control, effect) =
            start_binary_playback_for_callback(config, &self.binary, BLOCK_FRAMES).unwrap();
        let until = Instant::now() + TIMEOUT;
        while !effect.is_ready() {
            assert!(Instant::now() < until);
            std::thread::yield_now();
        }
        Playing { control, effect }
    }
}

struct Playing {
    control: PluginControl,
    effect: PluginEffect,
}

impl Playing {
    fn render(&mut self, automation: Option<f32>) -> AudioBlock {
        let events: Vec<_> = automation
            .map(|value| ParameterEvent {
                id: 0,
                frame_offset: 0,
                value,
            })
            .into_iter()
            .collect();
        assert!(
            self.effect
                .submit_block_with_events(&[[1., -1.]; BLOCK_FRAMES], &events, &[])
        );
        self.effect
            .take_previous_wet_until(Instant::now() + TIMEOUT)
            .unwrap()
    }

    /// Reading the state also proves that every earlier move reached the plug-in.
    fn state(&mut self) -> PluginState {
        self.control.try_command(PluginCommand::SaveState).unwrap();
        let until = Instant::now() + TIMEOUT;
        loop {
            match self.control.poll_event() {
                Some(PluginEvent::StateSaved(state)) => return state,
                Some(PluginEvent::Failed(error) | PluginEvent::CommandRejected(error)) => {
                    panic!("{error}")
                }
                _ => assert!(Instant::now() < until),
            }
        }
    }
}

fn gain(value: f32) -> AudioBlock {
    [[value, -value]; BLOCK_FRAMES]
}

#[test]
#[ignore = "requires the self-built VST2 and VST3 gain fixtures and sibling workers"]
fn f1728_live_moves_hold_against_automation_and_survive_a_replacement_worker() {
    for (format, variable) in [
        (BinaryFormat::Vst2, "NDMS_TEST_VST2_FIXTURE"),
        (BinaryFormat::Vst3, "NDMS_TEST_VST3_FIXTURE"),
    ] {
        let binary = StagedBinary::stage(format, &fixture(variable))
            .unwrap()
            .approve();
        let id = scan_binary(&fixture("NDMS_TEST_SCANNER"), &binary, TIMEOUT).unwrap()[0].id;
        let device = Device { binary, id };
        let mut first = device.start(None);
        let touches = first.control.touches().clone();
        touches.keep(0, SAVED);
        first.state();
        assert_eq!(first.render(None), gain(SAVED));

        for step in 0..=48 {
            touches.hold(0, step as f32 / 64.);
        }
        first.state();
        assert_eq!(touches.original(0), Some(SAVED));
        assert_eq!(first.render(Some(AUTOMATED)), gain(TOUCHED));
        assert_eq!(first.render(None), gain(TOUCHED));

        // A refused move leaves the last value playing.
        touches.hold(9, 0.3);
        first.state();
        assert_eq!(first.render(None), gain(TOUCHED));

        let mut second = device.start(Some(first.state()));
        second.control.continue_touches(&touches).unwrap();
        assert!(second.control.touches().same_device(&touches));
        second.state();
        assert_eq!(second.render(Some(AUTOMATED)), gain(TOUCHED));
        touches.restore(0);
        first.state();
        second.state();
        assert_eq!(first.render(None), gain(SAVED));
        assert_eq!(second.render(None), gain(SAVED));

        touches.hold(0, TOUCHED);
        touches.keep(0, TOUCHED);
        second.state();
        assert_eq!(second.render(None), gain(TOUCHED));
        assert_eq!(second.render(Some(AUTOMATED)), gain(AUTOMATED));
        assert_eq!(second.render(None), gain(AUTOMATED));

        // The value may match the last kept one after automation moved the parameter.
        touches.hold(0, TOUCHED);
        second.state();
        assert_eq!(second.render(None), gain(TOUCHED));
        assert_eq!(first.effect.underruns() + second.effect.underruns(), 0);
    }
}
