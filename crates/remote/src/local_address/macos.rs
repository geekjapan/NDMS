// SPDX-License-Identifier: AGPL-3.0-only
// Copyright (c) 2026 Nota DAW Team and contributors. See AUTHORS and LICENSES/.
// Address selection adapted from Nota RemoteLinks.cs at ea4778c2.

use std::{
    collections::HashMap,
    ffi::{c_char, c_void},
};

use super::{LocalAddressKind, has_usb_name};

type CfRef = *const c_void;

#[link(name = "SystemConfiguration", kind = "framework")]
unsafe extern "C" {
    fn SCNetworkInterfaceCopyAll() -> CfRef;
    fn SCNetworkInterfaceGetBSDName(interface: CfRef) -> CfRef;
    fn SCNetworkInterfaceGetInterfaceType(interface: CfRef) -> CfRef;
    fn SCNetworkInterfaceGetLocalizedDisplayName(interface: CfRef) -> CfRef;
    static kSCNetworkInterfaceTypeIEEE80211: CfRef;
    static kSCNetworkInterfaceTypeEthernet: CfRef;
}

#[link(name = "CoreFoundation", kind = "framework")]
unsafe extern "C" {
    fn CFArrayGetCount(array: CfRef) -> isize;
    fn CFArrayGetValueAtIndex(array: CfRef, index: isize) -> CfRef;
    fn CFEqual(first: CfRef, second: CfRef) -> u8;
    fn CFStringGetCString(string: CfRef, buffer: *mut c_char, size: isize, encoding: u32) -> u8;
    fn CFRelease(value: CfRef);
}

pub(super) fn media() -> HashMap<String, LocalAddressKind> {
    let mut kinds = HashMap::new();
    // SAFETY: CopyAll returns an owned array or null. Its interfaces and their metadata
    // remain valid until the array is released, and every index is in bounds.
    unsafe {
        let all = SCNetworkInterfaceCopyAll();
        if all.is_null() {
            return kinds;
        }
        for index in 0..CFArrayGetCount(all) {
            let interface = CFArrayGetValueAtIndex(all, index);
            let Some(name) = text(SCNetworkInterfaceGetBSDName(interface)) else {
                continue;
            };
            let kind = SCNetworkInterfaceGetInterfaceType(interface);
            if kind.is_null() {
                continue;
            }
            let label = if CFEqual(kind, kSCNetworkInterfaceTypeIEEE80211) != 0 {
                LocalAddressKind::Wifi
            } else if text(SCNetworkInterfaceGetLocalizedDisplayName(interface))
                .is_some_and(|label| has_usb_name(&label))
            {
                LocalAddressKind::Usb
            } else if CFEqual(kind, kSCNetworkInterfaceTypeEthernet) != 0 {
                LocalAddressKind::Ethernet
            } else {
                continue;
            };
            kinds.insert(name, label);
        }
        CFRelease(all);
    }
    kinds
}

fn text(string: CfRef) -> Option<String> {
    const UTF8: u32 = 0x0800_0100;
    let mut buffer = [0u8; 256];
    // SAFETY: The caller passes a borrowed CFString or null, and the output buffer is writable.
    if string.is_null()
        || unsafe {
            CFStringGetCString(
                string,
                buffer.as_mut_ptr().cast(),
                buffer.len() as isize,
                UTF8,
            )
        } == 0
    {
        return None;
    }
    let end = buffer.iter().position(|&byte| byte == 0)?;
    String::from_utf8(buffer[..end].to_vec()).ok()
}
