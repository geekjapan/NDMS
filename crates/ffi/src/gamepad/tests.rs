// SPDX-License-Identifier: AGPL-3.0-only

use std::ffi::CStr;

use ndms_io::gamepad::Sample;

use super::*;
use crate::{nota_engine_create, nota_engine_destroy};

#[test]
fn ffi_drains_synthetic_gamepad_and_stop_clears_the_engine_state() {
    let engine = nota_engine_create();
    assert!(!engine.is_null());
    assert!(access(engine, false, false, |engine| {
        let mut buttons = [false; 12];
        buttons[6] = true;
        engine.gamepad.source.sample(
            &[Sample {
                token: 9,
                name: c"テスト Gamepad",
                buttons,
                axes: [0.0, -1.0, 1.0, 0.5, 1.0, 0.0],
            }],
            0,
        );
        true
    }));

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

#[test]
fn gamepad_ffi_makes_room_for_a_release_after_another_pad_unplugs() {
    fn sample(token: usize, pressed: bool) -> Sample<'static> {
        let mut buttons = [false; 12];
        buttons[0] = pressed;
        Sample {
            token,
            name: c"Synthetic controller",
            buttons,
            axes: [0.; AXES],
        }
    }

    let engine = nota_engine_create();
    let samples = |values: &[Sample<'_>], time| {
        access(engine, false, false, |engine| {
            engine.gamepad.source.sample(values, time);
            true
        })
    };
    let mut edge = std::mem::MaybeUninit::uninit();
    assert!(samples(&[sample(1, false), sample(2, true)], 0));
    assert_eq!(
        unsafe { nota_gamepad_poll_events(engine, edge.as_mut_ptr(), 1) },
        1
    );
    assert_eq!(
        unsafe { edge.assume_init_read() },
        NotaGamepadButtonEvent {
            pressed: 1,
            button_id: 1,
            pad: 1
        }
    );
    for time in 1..=255 {
        assert!(samples(&[sample(1, time % 2 == 1), sample(2, true)], time));
    }
    assert!(samples(&[sample(2, false)], 256));
    assert_eq!(nota_gamepad_count(engine), 1);
    assert_eq!(
        unsafe { nota_gamepad_poll_events(engine, edge.as_mut_ptr(), 1) },
        1
    );
    assert_eq!(
        unsafe { edge.assume_init_read() },
        NotaGamepadButtonEvent {
            pressed: 0,
            button_id: 1,
            pad: 0
        }
    );
    assert_eq!(
        unsafe { nota_gamepad_poll_events(engine, edge.as_mut_ptr(), 1) },
        0
    );
    nota_engine_destroy(engine);
}
