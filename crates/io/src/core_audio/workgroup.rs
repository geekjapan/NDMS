// SPDX-License-Identifier: AGPL-3.0-only

use super::{kAudioObjectPropertyScopeGlobal, property};
use crate::workgroup::{Workgroup, period_ticks};
use mach2::mach_time::{mach_timebase_info, mach_timebase_info_data_t};
use ndms_engine::workgroup::Leave;
use objc2_core_audio::kAudioDevicePropertyIOThreadOSWorkgroup;
use std::{ffi::c_void, ptr::NonNull, sync::Arc};

unsafe extern "C" {
    fn ndms_workgroup_join(group: *mut c_void, period: u32) -> *mut c_void;
    fn ndms_workgroup_leave(group: *mut c_void, token: *mut c_void);
    fn ndms_workgroup_release(group: *mut c_void);
}

pub(super) struct Group {
    raw: NonNull<c_void>,
    period: u32,
}

// Core Audio hands the caller a retained workgroup shared across its workers.
// Each OS join token stays on the thread that acquired it.
unsafe impl Send for Group {}
unsafe impl Sync for Group {}

impl Group {
    pub(super) fn acquire(device: u32, frames: Option<u32>, rate: u32) -> Option<Self> {
        if !objc2::available!(macos = 11.0) || device == 0 {
            return None;
        }
        let mut timebase = mach_timebase_info_data_t::default();
        if unsafe { mach_timebase_info(&mut timebase) } != 0 {
            return None;
        }
        let period = period_ticks(frames?, rate, timebase.numer, timebase.denom)?;
        // The global device property returns an owned os_workgroup_t.
        let raw = unsafe {
            property::<*mut c_void>(
                device,
                kAudioDevicePropertyIOThreadOSWorkgroup,
                kAudioObjectPropertyScopeGlobal,
            )
        }?;
        Some(Self {
            raw: NonNull::new(raw)?,
            period,
        })
    }
}

impl Workgroup for Group {
    fn join(self: Arc<Self>) -> Option<Leave> {
        let token = NonNull::new(unsafe { ndms_workgroup_join(self.raw.as_ptr(), self.period) })?;
        // WorkgroupSession keeps the group alive until the same worker calls leave.
        Some(Box::new(move || unsafe {
            ndms_workgroup_leave(self.raw.as_ptr(), token.as_ptr());
        }))
    }
}

impl Drop for Group {
    fn drop(&mut self) {
        unsafe { ndms_workgroup_release(self.raw.as_ptr()) };
    }
}

#[cfg(test)]
#[test]
#[ignore = "requires macOS 11+ and a stereo default output supporting audio workgroups"]
fn native_worker_joins_the_silent_output_and_host_detaches_on_close() {
    use crate::{Output, audio};
    use ndms_project::ProjectDocument;
    use ndms_realtime::GraphStamp;

    let mut output = Output::open_default(
        &ProjectDocument::new(),
        GraphStamp {
            generation: 1,
            revision: 0,
        },
    )
    .unwrap();
    let Some(audio::Stream::Native(stream)) = output.stream.as_ref() else {
        panic!("expected a HAL output");
    };
    let config = output.config();
    let uid = config
        .device_id
        .strip_prefix("coreaudio:")
        .unwrap()
        .to_owned();
    let group =
        Arc::new(Group::acquire(stream.device, config.buffer_frames, config.sample_rate).unwrap());
    let (notify, events) = std::sync::mpsc::channel();
    output.set_audio_workgroup_observer(Some(Box::new(move |uid| {
        let _ = notify.send(uid.map(str::to_owned));
    })));
    assert_eq!(events.try_recv(), Ok(Some(uid)));
    std::thread::spawn(move || {
        let leave = group.join().expect("Core Audio rejected the worker");
        leave();
    })
    .join()
    .unwrap();
    drop(output);
    assert_eq!(events.try_recv(), Ok(None));
}
