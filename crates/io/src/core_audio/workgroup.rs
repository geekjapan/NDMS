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
