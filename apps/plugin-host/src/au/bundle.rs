// SPDX-License-Identifier: AGPL-3.0-only

use std::{path::Path, ptr::NonNull};

use libloading::os::unix::Library;
use ndms_plugins::{PluginDescriptor, PluginError, PluginId};
use objc2_audio_toolbox::*;
use objc2_core_foundation::{CFArray, CFDictionary, CFNumber, CFString, CFType};

use crate::au_registry::{Component, Registry};
use crate::mac_bundle::{self, Info};

fn components(info: &Info) -> Result<Registry, PluginError> {
    let invalid = || PluginError::InvalidRequest("invalid AudioComponents metadata");
    let entries = info
        .get(&CFString::from_str("AudioComponents"))
        .and_then(|value| value.downcast::<CFArray>().ok())
        .ok_or_else(invalid)?;
    if entries.len() > 256 {
        return Err(invalid());
    }
    let entries = unsafe { entries.cast_unchecked::<CFType>() };
    let mut components = Registry::default();
    for entry in entries.iter() {
        let entry = entry.downcast::<CFDictionary>().map_err(|_| invalid())?;
        let entry = unsafe { entry.cast_unchecked::<CFString, CFType>() };
        let version = entry
            .get(&CFString::from_str("version"))
            .and_then(|value| value.downcast::<CFNumber>().ok())
            .and_then(|value| value.as_i64())
            .and_then(|value| u32::try_from(value).ok());
        components.add(|key| mac_bundle::string(entry, key), version)?;
    }
    Ok(components)
}

/// Reads what the bundle declares. This loads no code.
pub(super) fn declared_ids(path: &Path) -> Result<Vec<PluginId>, PluginError> {
    let path = path.canonicalize()?;
    let info = mac_bundle::info(&path)?;
    Ok(components(&info)?.ids().collect())
}

fn register(executable: &Path, component: &Component) -> Result<AudioComponent, PluginError> {
    // Core Audio retains the factory in this worker's local registry until process exit.
    let library = unsafe {
        Library::open(
            Some(executable),
            libc::RTLD_NOW | libc::RTLD_LOCAL | libc::RTLD_FIRST | libc::RTLD_NODELETE,
        )
    }
    .map_err(|error| PluginError::Worker(format!("Audio Unit load failed: {error}")))?;
    let factory =
        unsafe { library.get::<AudioComponentFactoryFunction>(component.factory.as_bytes()) }
            .map_err(|_| {
                PluginError::Rejected("Audio Unit factory missing from approved binary".into())
            })?;
    let mut description = super::component_description(component.descriptor.id)?;
    let name = CFString::from_str(&component.descriptor.name);
    let registered = unsafe {
        AudioComponentRegister(
            NonNull::from(&mut description),
            &name,
            component.descriptor.version,
            *factory,
        )
    };
    if registered.is_null() {
        return Err(PluginError::Rejected(
            "Audio Unit registration failed".into(),
        ));
    }
    Ok(registered)
}

pub(super) fn scan(path: &Path, sample_rate: f64) -> Result<Vec<PluginDescriptor>, PluginError> {
    let info = mac_bundle::info(path)?;
    let executable = mac_bundle::executable(path, &info)?;
    components(&info)?.scan(|component| {
        let registration = register(&executable, component)?;
        let unit =
            super::Unit::open_component(registration, component.descriptor.clone(), sample_rate)?;
        let sidechain = unit.info.descriptor.sidechain;
        unit.close()?;
        Ok(sidechain)
    })
}

pub(super) fn open(
    path: &Path,
    id: PluginId,
) -> Result<(AudioComponent, PluginDescriptor), PluginError> {
    let info = mac_bundle::info(path)?;
    let component = components(&info)?.select(id)?;
    // Use the returned worker-local registration for this factory.
    let executable = mac_bundle::executable(path, &info)?;
    let registered = register(&executable, &component)?;
    Ok((registered, component.descriptor))
}
