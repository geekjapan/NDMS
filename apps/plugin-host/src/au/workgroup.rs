// SPDX-License-Identifier: AGPL-3.0-only

use super::{AudioUnit, CFString, Instance, NonNull, c_void};

unsafe extern "C" {
    fn ndms_au_attach(unit: AudioUnit, uid: *const CFString) -> *mut c_void;
    fn ndms_au_detach(binding: *mut c_void);
}

pub(super) struct Workgroup(NonNull<c_void>);

impl Workgroup {
    pub(super) fn attach(instance: &Instance, uid: &str) -> Option<Self> {
        if !objc2::available!(macos = 12.0) || uid.is_empty() || uid.contains('\0') {
            return None;
        }
        let uid = CFString::from_str(uid);
        NonNull::new(unsafe { ndms_au_attach(instance.0, &*uid) }).map(Self)
    }
}

impl Drop for Workgroup {
    fn drop(&mut self) {
        unsafe { ndms_au_detach(self.0.as_ptr()) };
    }
}
