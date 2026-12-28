// SPDX-License-Identifier: AGPL-3.0-only
// Copyright (c) 2026 Nota DAW Team and contributors. See AUTHORS.

use std::ffi::CString;
use std::sync::mpsc::{Receiver, RecvTimeoutError};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use block2::Block;
use objc2::rc::{Retained, autoreleasepool};
use objc2::runtime::{AnyClass, AnyObject};
use objc2::{msg_send, sel};
use objc2_foundation::{NSArray, NSString};

use super::{Input, MAX_PADS, Sample};

#[link(name = "GameController", kind = "framework")]
unsafe extern "C" {}

// shortcut: pulses between samples can be missed; use callbacks for sub-sample edges.
const SAMPLE_INTERVAL: Duration = Duration::from_millis(4);
const SCAN_INTERVAL: Duration = Duration::from_millis(50);

static DISCOVERY_USERS: Mutex<usize> = Mutex::new(0);

struct Discovery(&'static AnyClass);

impl Discovery {
    fn start(class: &'static AnyClass) -> Self {
        let mut users = DISCOVERY_USERS
            .lock()
            .unwrap_or_else(|error| error.into_inner());
        if *users == 0 {
            let _: () = unsafe {
                msg_send![class, startWirelessControllerDiscoveryWithCompletionHandler: None::<&Block<dyn Fn()>>]
            };
        }
        *users += 1;
        Self(class)
    }
}

impl Drop for Discovery {
    fn drop(&mut self) {
        let mut users = DISCOVERY_USERS
            .lock()
            .unwrap_or_else(|error| error.into_inner());
        *users -= 1;
        if *users == 0 {
            let _: () = unsafe { msg_send![self.0, stopWirelessControllerDiscovery] };
        }
    }
}

struct Pad {
    controller: Retained<AnyObject>,
    profile: Retained<AnyObject>,
    name: CString,
}

impl Pad {
    fn token(&self) -> usize {
        Retained::as_ptr(&self.controller).addr()
    }

    fn read(&self) -> Sample<'_> {
        // Each selector below belongs to GCExtendedGamepad or to its input elements.
        unsafe {
            let profile = &*self.profile;
            let buttons: [Retained<AnyObject>; 8] = [
                msg_send![profile, buttonA],
                msg_send![profile, buttonB],
                msg_send![profile, buttonX],
                msg_send![profile, buttonY],
                msg_send![profile, leftShoulder],
                msg_send![profile, rightShoulder],
                msg_send![profile, leftTrigger],
                msg_send![profile, rightTrigger],
            ];
            let dpad: Retained<AnyObject> = msg_send![profile, dpad];
            let directions: [Retained<AnyObject>; 4] = [
                msg_send![&*dpad, up],
                msg_send![&*dpad, down],
                msg_send![&*dpad, left],
                msg_send![&*dpad, right],
            ];
            let left: Retained<AnyObject> = msg_send![profile, leftThumbstick];
            let right: Retained<AnyObject> = msg_send![profile, rightThumbstick];
            let axes: [Retained<AnyObject>; 4] = [
                msg_send![&*left, xAxis],
                msg_send![&*left, yAxis],
                msg_send![&*right, xAxis],
                msg_send![&*right, yAxis],
            ];
            Sample {
                token: self.token(),
                name: &self.name,
                buttons: std::array::from_fn(|index| {
                    let input = if index < buttons.len() {
                        &buttons[index]
                    } else {
                        &directions[index - buttons.len()]
                    };
                    msg_send![&**input, isPressed]
                }),
                axes: std::array::from_fn(|index| {
                    let input = if index < axes.len() {
                        &axes[index]
                    } else {
                        &buttons[index + 2]
                    };
                    msg_send![&**input, value]
                }),
            }
        }
    }
}

fn refresh(class: &AnyClass, pads: &mut Vec<Pad>) {
    // GCController provides an NSArray and a nullable extended profile and vendor name.
    let controllers: Retained<NSArray<AnyObject>> = unsafe { msg_send![class, controllers] };
    let controllers = controllers.to_vec();
    pads.retain(|pad| {
        controllers
            .iter()
            .any(|controller| pad.token() == Retained::as_ptr(controller).addr())
    });
    for controller in controllers {
        if pads.len() == MAX_PADS {
            break;
        }
        let token = Retained::as_ptr(&controller).addr();
        if pads.iter().any(|pad| pad.token() == token) {
            continue;
        }
        let profile: Option<Retained<AnyObject>> =
            unsafe { msg_send![&*controller, extendedGamepad] };
        let Some(profile) = profile else { continue };
        let name: Option<Retained<NSString>> = unsafe { msg_send![&*controller, vendorName] };
        let name = name
            .and_then(|name| CString::new(name.to_string()).ok())
            .filter(|name| !name.is_empty())
            .unwrap_or_else(|| c"Gamepad".to_owned());
        pads.push(Pad {
            controller,
            profile,
            name,
        });
    }
}

fn controller_class() -> Option<&'static AnyClass> {
    let class = AnyClass::get(c"GCController")?;
    let metaclass = class.metaclass();
    (metaclass.responds_to(sel!(controllers))
        && metaclass.responds_to(sel!(startWirelessControllerDiscoveryWithCompletionHandler:))
        && metaclass.responds_to(sel!(stopWirelessControllerDiscovery)))
    .then_some(class)
}

pub(super) fn run(inputs: Arc<Mutex<Input>>, stop: Receiver<()>) {
    let Some(class) = controller_class() else {
        eprintln!("Apple GameController does not support controller discovery");
        return;
    };
    let discovery = autoreleasepool(|_| Discovery::start(class));
    let mut pads = Vec::with_capacity(MAX_PADS);
    let mut next_scan = Instant::now();
    loop {
        autoreleasepool(|_| {
            let now = Instant::now();
            if now >= next_scan {
                refresh(class, &mut pads);
                next_scan = now + SCAN_INTERVAL;
            }
            let readings = pads.iter().map(Pad::read).collect::<Vec<_>>();
            if let Ok(mut input) = inputs.lock() {
                input.update(&readings, crate::midi_host_time());
            }
        });
        if stop.recv_timeout(SAMPLE_INTERVAL) != Err(RecvTimeoutError::Timeout) {
            break;
        }
    }
    autoreleasepool(|_| drop(discovery));
}

#[cfg(test)]
#[test]
fn gamecontroller_framework_resolves_without_starting_discovery() {
    assert!(controller_class().is_some());
}
