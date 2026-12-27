// SPDX-License-Identifier: AGPL-3.0-only

use super::Event;
use crate::{IoError, backend_error};
use std::sync::{
    Arc,
    atomic::{AtomicBool, Ordering},
};
use windows::{
    Win32::{Foundation::PROPERTYKEY, Media::Audio::*},
    core::{PCWSTR, Result as ComResult, implement},
};

pub(super) struct DefaultWatch {
    devices: IMMDeviceEnumerator,
    callback: IMMNotificationClient,
}

impl DefaultWatch {
    pub(super) fn register(
        devices: &IMMDeviceEnumerator,
        stop: Arc<Event>,
        changed: Arc<AtomicBool>,
    ) -> Result<Self, IoError> {
        let callback = Listener { stop, changed }.into();
        // SAFETY: The worker keeps both COM objects alive until deregistration.
        unsafe { devices.RegisterEndpointNotificationCallback(&callback) }
            .map_err(|e| backend_error("watch WASAPI default output", e))?;
        Ok(Self {
            devices: devices.clone(),
            callback,
        })
    }
}

impl Drop for DefaultWatch {
    fn drop(&mut self) {
        // SAFETY: Deregister on the same COM worker before releasing the callback.
        let _ = unsafe {
            self.devices
                .UnregisterEndpointNotificationCallback(&self.callback)
        };
    }
}

#[implement(IMMNotificationClient)]
struct Listener {
    stop: Arc<Event>,
    changed: Arc<AtomicBool>,
}

impl IMMNotificationClient_Impl for Listener_Impl {
    fn OnDefaultDeviceChanged(&self, flow: EDataFlow, role: ERole, _: &PCWSTR) -> ComResult<()> {
        if flow == eRender && role == eConsole {
            self.changed.store(true, Ordering::Release);
            self.stop.signal();
        }
        Ok(())
    }

    fn OnDeviceAdded(&self, _: &PCWSTR) -> ComResult<()> {
        Ok(())
    }
    fn OnDeviceRemoved(&self, _: &PCWSTR) -> ComResult<()> {
        Ok(())
    }
    fn OnDeviceStateChanged(&self, _: &PCWSTR, _: DEVICE_STATE) -> ComResult<()> {
        Ok(())
    }
    fn OnPropertyValueChanged(&self, _: &PCWSTR, _: &PROPERTYKEY) -> ComResult<()> {
        Ok(())
    }
}

#[cfg(test)]
#[test]
fn only_a_change_of_the_render_console_default_stops_the_worker() {
    let changed = Arc::new(AtomicBool::new(false));
    let stop = Arc::new(Event::new().unwrap());
    let callback: IMMNotificationClient = Listener {
        changed: changed.clone(),
        stop: stop.clone(),
    }
    .into();
    // SAFETY: A null ID denotes no default. This calls only the in-process test listener.
    unsafe {
        callback
            .OnDefaultDeviceChanged(eCapture, eConsole, PCWSTR::null())
            .unwrap();
        callback
            .OnDefaultDeviceChanged(eRender, eCommunications, PCWSTR::null())
            .unwrap();
        assert!(!changed.load(Ordering::Acquire));
        stop.check_startup().unwrap();
        callback
            .OnDefaultDeviceChanged(eRender, eConsole, PCWSTR::null())
            .unwrap();
    }
    assert!(changed.load(Ordering::Acquire));
    assert!(stop.check_startup().is_err());
}
