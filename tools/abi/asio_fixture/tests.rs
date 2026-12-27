// SPDX-License-Identifier: AGPL-3.0-only
// Copyright (c) 2026 Nota DAW Team and contributors. See AUTHORS and LICENSE.

use super::*;
use std::mem::{MaybeUninit, offset_of, size_of};
use std::time::Instant;

static NEXT: AtomicU32 = AtomicU32::new(0);
static BAD_CALLBACK: AtomicBool = AtomicBool::new(false);
static POINTERS: Mutex<[[usize; 2]; 3]> = Mutex::new([[0; 2]; 3]);

unsafe extern "C" fn on_switch(half: i32, direct: i32) {
    let index = NEXT.fetch_add(1, Ordering::Relaxed);
    if half as u32 != index % 2 || direct != 1 {
        BAD_CALLBACK.store(true, Ordering::Relaxed);
        return;
    }
    let pointers = POINTERS.lock().unwrap();
    let input = unsafe { &*(pointers[0][half as usize] as *const Pcm) };
    let output = unsafe { &mut *(pointers[1][half as usize] as *mut Pcm) };
    let unused = unsafe { &mut *(pointers[2][half as usize] as *mut Pcm) };
    for (i, (&actual, rendered)) in input.iter().zip(output.iter_mut()).enumerate() {
        let expected = (128 + half as usize * 128 + i) as f32 / 1024.0;
        if actual != expected || *rendered != 0.75 || unused[i] != 0.75 {
            BAD_CALLBACK.store(true, Ordering::Relaxed);
        }
        *rendered = actual;
    }
    unused.fill(0.0);
}

unsafe extern "C" fn on_time(time: *mut Time, half: i32, direct: i32) -> *mut Time {
    let position = unsafe { (*time).info.sample_position.lo };
    let flags = unsafe { (*time).info.flags };
    if flags != 0xf || position != NEXT.load(Ordering::Relaxed) * FRAMES as u32 {
        BAD_CALLBACK.store(true, Ordering::Relaxed);
    }
    unsafe { on_switch(half, direct) };
    time
}

unsafe extern "C" fn on_message(selector: i32, _: i32, _: *mut c_void, _: *mut f64) -> i32 {
    i32::from(matches!(selector, RESET_REQUEST | SUPPORTS_TIME_INFO))
}

fn snapshot() -> Stats {
    let mut stats = MaybeUninit::uninit();
    assert_eq!(unsafe { ndms_asio_fixture_snapshot(stats.as_mut_ptr()) }, 1);
    unsafe { stats.assume_init() }
}

#[test]
fn factory_pcm_reset_and_quiescence() {
    assert_eq!(size_of::<Stats>(), 60);
    assert_eq!(offset_of!(Stats, running), 56);
    assert_eq!(ndms_asio_fixture_reset(), 1);
    let mut object = null_mut();

    unsafe {
        assert_eq!(
            DllGetClassObject(&IUNKNOWN, &ICLASS_FACTORY, &mut object),
            CLASS_E_CLASSNOTAVAILABLE
        );
        assert!(object.is_null());
        assert_eq!(
            DllGetClassObject(&CLSID, &ICLASS_FACTORY, &mut object),
            COM_OK
        );
        let factory = object.cast::<Factory>();
        let factory_vt = (*factory).vtable;
        assert_eq!(
            (factory_vt.create_instance)(factory, null_mut(), &ICLASS_FACTORY, &mut object),
            E_NOINTERFACE
        );
        assert!(object.is_null());

        assert_eq!(
            (factory_vt.create_instance)(factory, null_mut(), &CLSID, &mut object),
            COM_OK
        );
        assert_eq!((factory_vt.unknown.release)(factory), 0);
        let driver = object.cast::<Driver>();
        let vt = (*driver).vtable;
        assert_eq!(
            (vt.unknown.query_interface)(driver, &IUNKNOWN, &mut object),
            COM_OK
        );
        assert_eq!(object, driver.cast());
        assert_eq!((vt.unknown.release)(driver), 1);
        assert_eq!(ndms_asio_fixture_reset(), 0);

        ndms_asio_fixture_fail_init(1);
        assert_eq!((vt.init)(driver, null_mut()), 0);
        let mut error = [0; 124];
        (vt.get_error_message)(driver, error.as_mut_ptr());
        assert!(error.starts_with(b"synthetic init failure\0"));
        ndms_asio_fixture_fail_init(0);
        assert_eq!((vt.init)(driver, null_mut()), 1);

        let mut buffers = [(1, 1), (0, 2), (0, 3)].map(|(input, channel)| BufferInfo {
            input,
            channel,
            buffers: [null_mut(); 2],
        });
        let callbacks = Callbacks {
            buffer_switch: Some(on_switch),
            rate_change: None,
            message: Some(on_message),
            time_info: Some(on_time),
        };
        assert_eq!((vt.start)(driver), INVALID_MODE);
        assert_eq!(
            (vt.create_buffers)(driver, buffers.as_mut_ptr(), 3, 127, &callbacks),
            INVALID_PARAMETER
        );
        assert_eq!(
            (vt.create_buffers)(driver, buffers.as_mut_ptr(), 3, 128, &callbacks),
            OK
        );
        for (pointers, buffer) in POINTERS.lock().unwrap().iter_mut().zip(buffers) {
            pointers[0] = buffer.buffers[0] as usize;
            pointers[1] = buffer.buffers[1] as usize;
        }

        assert_eq!((vt.start)(driver), OK);
        assert_eq!(ndms_asio_fixture_request_reset(), 1);
        let deadline = Instant::now() + Duration::from_secs(2);
        while Instant::now() < deadline {
            let stats = snapshot();
            if stats.reset_acks == 1 && stats.switches[1] >= 2 {
                break;
            }
            thread::sleep(Duration::from_millis(1));
        }
        assert_eq!((vt.stop)(driver), OK);
        let stopped = snapshot();
        assert_eq!(stopped.reset_requests, 1);
        assert_eq!(stopped.reset_acks, 1);
        assert!(stopped.switches[1] >= 2);
        assert!((stopped.switches[1]..=stopped.switches[1] + 1).contains(&stopped.switches[0]));
        assert!(!BAD_CALLBACK.load(Ordering::Relaxed));
        assert_eq!(ndms_asio_fixture_request_reset(), 0);
        let mut output = [0.0; FRAMES];
        for half in 0..2 {
            assert_eq!(
                ndms_asio_fixture_read_output(2, half, output.as_mut_ptr(), 128),
                128
            );
            assert_eq!(output[17], (145 + half * 128) as f32 / 1024.0);
            assert_eq!(
                ndms_asio_fixture_read_output(3, half, output.as_mut_ptr(), 128),
                128
            );
            assert_eq!(output, [0.0; FRAMES]);
            assert_eq!(
                ndms_asio_fixture_read_output(0, half, output.as_mut_ptr(), 128),
                0
            );
        }
        thread::sleep(Duration::from_secs_f64(2.0 * FRAMES as f64 / RATE));
        assert_eq!(snapshot().switches, stopped.switches);
        assert_eq!((vt.dispose_buffers)(driver), OK);
        assert_eq!((vt.unknown.release)(driver), 0);
    }
    let released = snapshot();
    assert_eq!(released.live_drivers, 0);
    assert_eq!(released.init_calls, 2);
    assert_eq!(released.successful_inits, 1);
    assert_eq!(released.input_mask, 0b0010);
    assert_eq!(released.output_mask, 0b1100);
    assert_eq!(released.starts, 1);
    assert_eq!(released.stops, 1);
    assert_eq!(released.disposals, 1);
    assert_eq!(released.running, 0);
}
