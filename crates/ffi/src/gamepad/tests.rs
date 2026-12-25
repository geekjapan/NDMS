// SPDX-License-Identifier: AGPL-3.0-only

use std::time::Duration;

use super::*;
use crate::{nota_engine_create, nota_engine_destroy};

fn reading(token: usize, button: Option<usize>, axes: [f32; AXES]) -> Reading<'static> {
    let mut buttons = [false; BUTTON_IDS.len()];
    if let Some(button) = button {
        buttons[button] = true;
    }
    Reading {
        token,
        name: c"テスト Gamepad",
        buttons,
        axes,
    }
}

#[test]
fn sampling_keeps_button_edges_and_latest_axes_after_a_slot_moves() {
    let mut input = Input::default();
    input.update(&[
        reading(10, Some(0), [0.0; AXES]),
        reading(20, Some(11), [-1.0, 0.10, 1.0, f32::NAN, 0.5, 2.0]),
    ]);
    input.update(&[reading(20, Some(11), [-1.0, 0.10, 1.0, f32::NAN, 0.5, 2.0])]);
    assert_eq!(input.devices.len(), 1);
    assert_eq!(input.devices[0].axes, [0, 64, 127, 64, 64, 127]);
    assert_eq!(
        input.next_event(),
        Some(NotaGamepadButtonEvent {
            pressed: 1,
            button_id: -1003,
            pad: 0
        })
    );
    assert_eq!(input.next_event(), None);

    input.update(&[reading(20, None, [0.0; AXES])]);
    assert_eq!(
        input.next_event(),
        Some(NotaGamepadButtonEvent {
            pressed: 0,
            button_id: -1003,
            pad: 0
        })
    );
    assert_eq!(input.next_event(), None);
}

#[test]
fn ffi_drains_synthetic_gamepad_and_stop_clears_the_engine_state() {
    let engine = nota_engine_create();
    assert!(!engine.is_null());
    let (ready, wait) = std::sync::mpsc::channel();
    assert!(access(engine, false, false, |engine| {
        engine.gamepad.start_worker(move |inputs, stop| {
            inputs
                .lock()
                .unwrap()
                .update(&[reading(9, Some(6), [0.0, -1.0, 1.0, 0.5, 1.0, 0.0])]);
            ready.send(()).unwrap();
            let _ = stop.recv();
        });
        true
    }));
    wait.recv_timeout(Duration::from_secs(5)).unwrap();

    assert_eq!(nota_gamepad_count(engine), 1);
    assert_eq!(
        unsafe { CStr::from_ptr(nota_gamepad_name(engine, 0)) },
        c"テスト Gamepad"
    );
    assert_eq!(
        unsafe { CStr::from_ptr(nota_gamepad_uid(engine, 0)) },
        c"gc-1"
    );
    assert_eq!(unsafe { CStr::from_ptr(nota_gamepad_uid(engine, 1)) }, c"");
    let mut axes = [-1; 8];
    assert_eq!(
        unsafe { nota_gamepad_axis_values(engine, 0, axes.as_mut_ptr(), 8) },
        6
    );
    assert_eq!(axes, [64, 0, 127, 92, 127, 0, -1, -1]);
    assert_eq!(
        unsafe { nota_gamepad_axis_values(engine, 0, axes.as_mut_ptr(), 2) },
        2
    );
    assert_eq!(
        unsafe { nota_gamepad_axis_values(engine, 0, axes.as_mut_ptr(), -1) },
        0
    );
    let mut edge = std::mem::MaybeUninit::uninit();
    assert_eq!(
        unsafe { nota_gamepad_poll_events(engine, edge.as_mut_ptr(), 1) },
        1
    );
    assert_eq!(
        unsafe { edge.assume_init() },
        NotaGamepadButtonEvent {
            pressed: 1,
            button_id: 7,
            pad: 0
        }
    );
    assert_eq!(
        unsafe { nota_gamepad_poll_events(engine, edge.as_mut_ptr(), 1) },
        0
    );

    nota_gamepad_stop(engine);
    nota_gamepad_stop(engine);
    assert_eq!(nota_gamepad_count(engine), 0);
    assert_eq!(
        unsafe { nota_gamepad_axis_values(engine, 0, axes.as_mut_ptr(), 6) },
        0
    );
    nota_engine_destroy(engine);
    assert_eq!(nota_gamepad_count(engine), 0);
}
