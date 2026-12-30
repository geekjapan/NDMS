// SPDX-License-Identifier: AGPL-3.0-only

//! The macOS list of Audio Units. Reading it loads no unit.

use std::{
    ptr::{self, NonNull},
    sync::mpsc::{self, RecvTimeoutError},
    time::Duration,
};

use block2::RcBlock;
use ndms_plugins::{PluginError, RegisteredUnit, UnitKey};
use objc2_audio_toolbox::*;
use objc2_core_foundation::{CFRetained, CFRunLoop, CFString, kCFRunLoopDefaultMode};

use super::{bundle, status};
use crate::au_registry::{self, Declared, Entry};

/// More than any real computer lists. It bounds the loop if the list never ends.
const MAX_ENTRIES: usize = 16_384;

const NO_CODES: AudioComponentDescription = AudioComponentDescription {
    componentType: 0,
    componentSubType: 0,
    componentManufacturer: 0,
    componentFlags: 0,
    componentFlagsMask: 0,
};

fn read(component: AudioComponent) -> Result<Entry, PluginError> {
    let mut description = NO_CODES;
    status("AudioComponentGetDescription", unsafe {
        AudioComponentGetDescription(component, NonNull::from(&mut description))
    })?;
    let mut name = ptr::null();
    let named = unsafe { AudioComponentCopyName(component, NonNull::from(&mut name)) };
    // The caller owns the copied name.
    let name = NonNull::new(name.cast_mut())
        .filter(|_| named == 0)
        .map(|name| unsafe { CFRetained::<CFString>::from_raw(name) }.to_string());
    let mut version = 0;
    status("AudioComponentGetVersion", unsafe {
        AudioComponentGetVersion(component, NonNull::from(&mut version))
    })?;
    Ok(Entry {
        codes: [
            description.componentType,
            description.componentSubType,
            description.componentManufacturer,
        ],
        flags: description.componentFlags,
        name,
        version,
    })
}

/// Every component that a search without codes returns.
fn entries() -> (Vec<AudioComponent>, Vec<Entry>) {
    let mut any = NO_CODES;
    let mut component = ptr::null_mut();
    let mut found = (Vec::new(), Vec::new());
    for _ in 0..MAX_ENTRIES {
        component = unsafe { AudioComponentFindNext(component, NonNull::from(&mut any)) };
        if component.is_null() {
            break;
        }
        // One damaged registration must not hide the others.
        if let Ok(entry) = read(component) {
            found.0.push(component);
            found.1.push(entry);
        }
    }
    found
}

/// What the bundles in the macOS plug-in folders declare. A bundle that cannot be read declares
/// nothing, so its units need the bundle chosen by hand.
fn declared() -> Vec<Declared> {
    // The worker starts without an environment, so this comes from the account record.
    let home = std::env::home_dir();
    au_registry::component_folders(home.as_deref())
        .iter()
        .filter_map(|folder| std::fs::read_dir(folder).ok())
        .flat_map(|entries| entries.flatten())
        .map(|entry| entry.path())
        .filter(|path| path.extension().is_some_and(|ext| ext == "component"))
        .filter_map(|bundle| {
            let ids = bundle::declared_ids(&bundle).ok()?;
            Some(Declared { bundle, ids })
        })
        .collect()
}

pub(crate) fn list() -> Vec<RegisteredUnit> {
    au_registry::listed(entries().1, &declared())
}

pub(super) fn find(key: UnitKey) -> Result<(AudioComponent, RegisteredUnit), PluginError> {
    let (components, mut entries) = entries();
    let declared = declared();
    let index = au_registry::select(&entries, &declared, key)?;
    let unit = au_registry::listed([entries.swap_remove(index)], &declared)
        .pop()
        .ok_or(PluginError::Protocol("Audio Unit registration missing"))?;
    Ok((components[index], unit))
}

fn flags(component: AudioComponent) -> Result<AudioComponentFlags, PluginError> {
    let mut description = NO_CODES;
    status("AudioComponentGetDescription", unsafe {
        AudioComponentGetDescription(component, NonNull::from(&mut description))
    })?;
    Ok(AudioComponentFlags::from_bits_retain(
        description.componentFlags,
    ))
}

pub(super) fn is_extension(component: AudioComponent) -> Result<bool, PluginError> {
    Ok(flags(component)?.contains(AudioComponentFlags::IsV3AudioUnit))
}

/// Creates an instance. App extensions only start asynchronously, and in their own process.
pub(super) fn instantiate(component: AudioComponent) -> Result<AudioUnit, PluginError> {
    let mut unit = ptr::null_mut();
    if flags(component)?.intersects(
        AudioComponentFlags::IsV3AudioUnit | AudioComponentFlags::RequiresAsyncInstantiation,
    ) {
        let (sender, receiver) = mpsc::channel();
        let done = RcBlock::new(move |unit: AudioComponentInstance, result: i32| {
            // Core Audio calls this once, on a thread of its choice.
            let _ = sender.send((unit as usize, result));
        });
        unsafe {
            AudioComponentInstantiate(
                component,
                AudioComponentInstantiationOptions::LoadOutOfProcess,
                &done,
            );
        }
        // The caller ends this process when its own time limit passes.
        let (created, result) = loop {
            match receiver.recv_timeout(Duration::from_millis(5)) {
                Ok(created) => break created,
                // Blocking the main thread here can deadlock the extension.
                Err(RecvTimeoutError::Timeout) => {
                    CFRunLoop::run_in_mode(unsafe { kCFRunLoopDefaultMode }, 0.005, true);
                }
                Err(RecvTimeoutError::Disconnected) => {
                    return Err(PluginError::Protocol("Audio Unit extension did not start"));
                }
            }
        };
        status("AudioComponentInstantiate", result)?;
        unit = created as AudioUnit;
    } else {
        status("AudioComponentInstanceNew", unsafe {
            AudioComponentInstanceNew(component, NonNull::from(&mut unit))
        })?;
    }
    if unit.is_null() {
        return Err(PluginError::Protocol("Audio Unit instance missing"));
    }
    Ok(unit)
}
