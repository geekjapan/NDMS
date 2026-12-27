// SPDX-License-Identifier: AGPL-3.0-only

#![cfg(target_os = "macos")]

use std::{
    path::PathBuf,
    thread,
    time::{Duration, Instant},
};

use ndms_plugins::{
    BLOCK_FRAMES, PlaybackConfig, PluginCommand, PluginControl, PluginEvent, PluginHost, PluginId,
    start_playback,
};

fn config() -> PlaybackConfig {
    PlaybackConfig {
        worker: PathBuf::from(env!("CARGO_BIN_EXE_ndms-plugin-host")),
        id: PluginId::AppleLowPass,
        sample_rate: 48_000,
        initial_state: None,
        timeout: Duration::from_secs(5),
    }
}

fn wait_for_event(control: &mut PluginControl) -> PluginEvent {
    let deadline = Instant::now() + Duration::from_secs(5);
    loop {
        if let Some(event) = control.poll_event() {
            return event;
        }
        assert!(Instant::now() < deadline, "missing plugin worker event");
        thread::sleep(Duration::from_millis(1));
    }
}

#[test]
fn asynchronous_playback_restores_native_state_before_ready() {
    let mut config = config();
    let mut synchronous = PluginHost::open(
        &config.worker,
        config.id,
        config.sample_rate,
        config.timeout,
    )
    .unwrap();
    synchronous.set_parameter(0, 350.0).unwrap();
    config.initial_state = Some(synchronous.save_state().unwrap());
    let mut impulse = [[0.0; 2]; BLOCK_FRAMES];
    impulse[0][0] = 1.0;
    let expected = synchronous.process(&impulse, &[]).unwrap();
    synchronous.close().unwrap();

    let (mut control, mut audio) = start_playback(config).unwrap();
    assert!(matches!(
        wait_for_event(&mut control),
        PluginEvent::Ready(_)
    ));
    assert_eq!(audio.latency_frames(), BLOCK_FRAMES as u32);
    let silence = [[0.0; 2]; BLOCK_FRAMES];
    assert_eq!(audio.process(&impulse), silence);
    thread::sleep(Duration::from_millis(20));
    assert_eq!(audio.process(&silence), expected);
    control.try_command(PluginCommand::SaveState).unwrap();
    let PluginEvent::StateSaved(state) = wait_for_event(&mut control) else {
        panic!("worker did not save state");
    };
    control
        .try_command(PluginCommand::SetParameter {
            id: 0,
            value: 8_000.0,
        })
        .unwrap();
    assert!(matches!(
        wait_for_event(&mut control),
        PluginEvent::ParameterSet
    ));
    control
        .try_command(PluginCommand::RestoreState(state))
        .unwrap();
    assert!(matches!(
        wait_for_event(&mut control),
        PluginEvent::StateRestored
    ));
    assert!(audio.is_ready());
    drop(control);
    assert!(!audio.is_ready());
}

#[test]
fn failed_worker_keeps_returning_delayed_dry() {
    let mut config = config();
    config.worker.push("not-a-worker");
    let (mut control, mut audio) = start_playback(config).unwrap();
    assert!(matches!(
        wait_for_event(&mut control),
        PluginEvent::Failed(_)
    ));
    let input = [[0.25, 0.125]; BLOCK_FRAMES];
    let silence = [[0.0; 2]; BLOCK_FRAMES];
    assert_eq!(audio.process(&input), silence);
    assert_eq!(audio.process(&silence), input);
}
