// SPDX-License-Identifier: AGPL-3.0-only

use super::*;

fn sample(token: usize, button: Option<usize>, axes: [f32; AXES]) -> Sample<'static> {
    let mut buttons = [false; BUTTON_IDS.len()];
    if let Some(button) = button {
        buttons[button] = true;
    }
    Sample {
        token,
        name: c"テスト Gamepad",
        buttons,
        axes,
    }
}

#[test]
fn sampling_keeps_button_edges_and_latest_axes_after_a_slot_moves() {
    let mut source = Gamepad::default();
    let second_axes = [-1.0, 0.10, 1.0, f32::NAN, 0.5, 2.0];
    source.sample(
        &[
            sample(10, Some(0), [0.0; AXES]),
            sample(20, Some(11), second_axes),
        ],
        11,
    );
    let second = source.device(1).unwrap().id;
    source.sample(&[sample(20, Some(11), second_axes)], 24);
    assert_eq!(source.count(), 1);
    let remaining = source.device(0).unwrap();
    assert_eq!(remaining.id, second);
    assert_eq!(remaining.axes, [0, 64, 127, 64, 64, 127]);
    let mut received = Vec::new();
    source.drain_slots(8, |slot, event| received.push((slot, event)));
    assert_eq!(
        received,
        [(
            0,
            ButtonEdge {
                pad: second,
                button: DPAD_RIGHT,
                pressed: true,
                host_time: 11
            }
        )],
    );

    source.sample(&[sample(20, None, [0.0; AXES])], 42);
    received.clear();
    source.drain_slots(8, |slot, event| received.push((slot, event)));
    assert_eq!(
        received,
        [(
            0,
            ButtonEdge {
                pad: second,
                button: DPAD_RIGHT,
                pressed: false,
                host_time: 42
            }
        )],
    );
    assert!(source.poll().events.is_empty());
}

#[test]
fn replacing_a_device_at_the_same_count_reports_its_identity_and_disconnect_time() {
    let mut source = Gamepad::default();
    source.sample(&[sample(1, Some(1), [0.; AXES])], 11);
    let before = source.poll();
    let prior = before.devices[0].id;
    assert_eq!(
        before.events,
        [Event::Button(ButtonEdge {
            pad: prior,
            button: 2,
            pressed: true,
            host_time: 11
        })],
    );

    source.sample(&[sample(2, Some(0), [0.; AXES])], 24);
    let after = source.poll();
    let replacement = after.devices[0].id;
    assert_ne!(prior, replacement);
    assert_eq!(
        after.events,
        [
            Event::Disconnected {
                pad: prior,
                host_time: 24
            },
            Event::Button(ButtonEdge {
                pad: replacement,
                button: 1,
                pressed: true,
                host_time: 24
            }),
        ],
    );
}

#[test]
fn overflowing_edges_is_bounded_and_a_fresh_batch_still_delivers_release() {
    let mut source = Gamepad::default();
    for step in 0..=EDGE_CAPACITY as u64 {
        source.sample(&[sample(1, (step % 2 == 0).then_some(0), [0.; AXES])], step);
    }
    let first = source.poll();
    assert!(first.overrun);
    assert_eq!(first.events.len(), EDGE_CAPACITY);
    source.sample(&[sample(1, None, [0.; AXES])], 400);
    let next = source.poll();
    assert!(!next.overrun);
    assert_eq!(
        next.events,
        [Event::Button(ButtonEdge {
            pad: first.devices[0].id,
            button: 1,
            pressed: false,
            host_time: 400,
        })],
    );
}

#[cfg(target_os = "macos")]
#[test]
fn stopping_a_synthetic_worker_joins_it_and_discards_its_inventory() {
    let mut source = Gamepad::default();
    let (ready, wait) = std::sync::mpsc::channel();
    let (done, complete) = std::sync::mpsc::channel();
    source.start_worker(move |inputs, stop| {
        inputs
            .lock()
            .unwrap()
            .update(&[sample(2, Some(0), [0.; AXES])], 17);
        ready.send(()).unwrap();
        stop.recv().unwrap();
        done.send(()).unwrap();
    });
    wait.recv_timeout(std::time::Duration::from_secs(5))
        .unwrap();
    assert_eq!(source.count(), 1);
    source.stop();
    assert_eq!(complete.try_recv(), Ok(()));
    assert!(source.poll().devices.is_empty());
    assert!(source.poll().events.is_empty());
}
