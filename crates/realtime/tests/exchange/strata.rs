// SPDX-License-Identifier: AGPL-3.0-only

use ndms_engine::{
    BuiltinDeviceAction, BuiltinDeviceOutcome, DeviceAction, EffectId, EffectObserver,
    HardwareMonitorRoute,
};
use ndms_realtime::{AudioEndpoint, Control, DeviceTrackMonitor};

use super::*;

const INPUT: HardwareMonitorRoute = HardwareMonitorRoute {
    track_id: 17,
    first_channel: 1,
    width: 2,
};
const LOOP: usize = 1_000;

struct Device {
    control: Control,
    audio: AudioEndpoint,
    observer: EffectObserver,
    effect: EffectId,
}

fn device(playing: bool) -> Device {
    let doc = ProjectDocument::new()
        .with_manifest(json!({
            "formatVersion":39,
            "transport":{"bpm":120},
            "tracks":[{"type":0,"devices":[{"builtinKind":15,"params":[100,0,1,0,0,0,0,0]}]}]
        }))
        .unwrap();
    let mut renderer = Renderer::prepare(&doc, RATE).unwrap();
    renderer.set_hardware_monitor_routes(vec![(INPUT, 0)]);
    let observer = renderer.observe_effects().remove(0).observer.unwrap();
    let (mut control, audio) = connect(renderer, FIRST);
    if playing {
        control.play();
    }
    Device {
        control,
        audio,
        observer,
        effect: EffectId {
            node: NodeId::Track(0),
            slot: Some(0),
        },
    }
}

fn first_take(frame: usize) -> [f32; 2] {
    let level = (1 + frame % 101) as f32 / 256.0;
    [level, -level]
}

fn second_take(frame: usize) -> [f32; 2] {
    [-0.25, (frame % 7) as f32 / 16.0]
}

impl Device {
    fn action(&mut self, id: u32) {
        self.control
            .submit_device_action(
                FIRST,
                BuiltinDeviceAction::Audio {
                    effect: self.effect,
                    kind: 15,
                    action: DeviceAction {
                        id,
                        index: 0,
                        value: 0.0,
                    },
                },
            )
            .unwrap();
    }

    fn accepted(&mut self) {
        assert!(matches!(
            self.control.poll_session_receipt().unwrap().outcome,
            SessionOutcome::DeviceAction {
                result: BuiltinDeviceOutcome::Applied,
                ..
            }
        ));
    }

    /// Drives the device callback, with an armed input only while a take is played in.
    fn run(&mut self, frames: usize, input: Option<fn(usize) -> [f32; 2]>) -> Vec<f32> {
        let mut pcm = vec![0.0; frames * 2];
        let mut played = 0;
        for block in pcm.chunks_mut(2 * 250) {
            let mut read = |frames: &mut [[f32; 2]]| {
                for frame in frames {
                    *frame = input.unwrap()(played);
                    played += 1;
                }
                true
            };
            let monitor = input.is_some().then(|| DeviceTrackMonitor {
                generation: FIRST.generation,
                route: INPUT,
                read: &mut read,
            });
            let audio = &mut self.audio;
            let run = || match monitor {
                Some(monitor) => audio.process_interleaved_with_device_monitor(
                    block,
                    2,
                    None,
                    |v| v,
                    |_, _, _, _| {},
                    Some(monitor),
                ),
                None => audio.process_interleaved(block, 2),
            };
            assert_eq!(memory_operations(run), (0, 0));
        }
        pcm
    }

    fn status(&self) -> (usize, bool) {
        let status = self.observer.strata_status().unwrap();
        (status.layers, status.recording)
    }
}

fn layer(state: &[u8], index: usize) -> Vec<[f32; 2]> {
    let word = |at: usize| i32::from_le_bytes(state[at..at + 4].try_into().unwrap()) as usize;
    let (len, count) = (word(8), word(16));
    state[20 + count * 12 + index * len * 8..][..len * 8]
        .chunks_exact(8)
        .map(|frame| [0, 4].map(|at| f32::from_le_bytes(frame[at..at + 4].try_into().unwrap())))
        .collect()
}

#[test]
fn stopped_transport_records_overdubs_and_plays_the_same_loop_as_a_running_one() {
    let runs = [false, true].map(|playing| {
        let mut device = device(playing);
        let mut sound = Vec::new();
        device.action(0);
        sound.push(device.run(LOOP, Some(first_take)));
        device.accepted();
        assert_eq!(device.status(), (1, true));
        device.action(2);
        sound.push(device.run(LOOP, None));
        device.accepted();
        assert_eq!(device.status(), (1, false));
        device.action(1);
        sound.push(device.run(LOOP, Some(second_take)));
        device.accepted();
        assert_eq!(device.status(), (2, false));
        sound.push(device.run(LOOP + 17, None));
        let state = device.observer.read_strata_loop(1 << 20).unwrap();
        device.action(3);
        sound.push(device.run(LOOP, None));
        device.accepted();
        let snapshot = device.control.snapshot();
        assert_eq!(
            (snapshot.playing, snapshot.position == 0),
            (playing, !playing)
        );
        (sound, state)
    });
    let [(stopped, state), (running, running_state)] = &runs;
    assert_eq!(state, running_state);
    assert_eq!(
        layer(state, 0),
        (0..LOOP).map(first_take).collect::<Vec<_>>()
    );
    assert_eq!(
        layer(state, 1),
        (0..LOOP).map(second_take).collect::<Vec<_>>()
    );
    assert!(running[1].iter().any(|v| *v != 0.0) && running[3] != running[1]);
    assert!(running[4].iter().all(|v| *v == 0.0));
    for (step, (stopped, running)) in stopped.iter().zip(running).enumerate() {
        assert_eq!(stopped, running, "step {step}");
    }
}

#[test]
fn stopped_transport_records_silence_when_no_input_is_playing() {
    let mut device = device(false);
    device.action(0);
    assert_eq!(device.run(750, None), vec![0.0; 1500]);
    device.accepted();
    assert_eq!(device.status(), (1, true));
    device.action(2);
    device.run(250, None);
    device.accepted();
    assert_eq!(device.status(), (1, false));
    let state = device.observer.read_strata_loop(1 << 20).unwrap();
    assert_eq!(layer(&state, 0), vec![[0.0; 2]; 750]);
}

#[test]
fn transport_start_seek_and_stop_leave_a_running_loop_alone() {
    let mut device = device(false);
    let mut undisturbed = self::device(false);
    for device in [&mut device, &mut undisturbed] {
        device.action(0);
        device.run(LOOP, Some(first_take));
        device.accepted();
        device.action(2);
        device.run(250, None);
        device.accepted();
    }
    let mut check = |change: fn(&mut Control)| {
        change(&mut device.control);
        assert_eq!(device.run(730, None), undisturbed.run(730, None));
        assert!(device.control.poll_session_receipt().is_none());
    };
    check(|control| {
        control.seek(0);
        control.play();
    });
    check(|control| control.seek(48_000));
    check(Control::stop);
    check(|control| control.seek(24_000));
    assert_eq!(device.status(), (1, false));
}

#[test]
fn transport_changes_do_not_interrupt_a_take() {
    let mut device = device(false);
    device.action(0);
    device.control.stop();
    device.run(250, None);
    device.accepted();
    for change in [
        |control: &mut Control| {
            control.seek(0);
            control.play();
        },
        |control: &mut Control| control.seek(48_000),
        Control::stop,
    ] {
        change(&mut device.control);
        device.run(250, None);
        assert_eq!(device.status(), (1, true));
    }
    device.action(2);
    device.run(250, None);
    device.accepted();
    let state = device.observer.read_strata_loop(1 << 20).unwrap();
    assert_eq!(layer(&state, 0).len(), 1_000);
}
