// SPDX-License-Identifier: AGPL-3.0-only

use std::{path::Path, ptr::NonNull};

use libloading::os::unix::Library;
use ndms_plugins::{PluginDescriptor, PluginError, PluginId};
use objc2_audio_toolbox::*;
use objc2_core_foundation::{CFArray, CFDictionary, CFNumber, CFString, CFType};

use crate::mac_bundle::{self, Info};

pub(super) struct Component {
    pub descriptor: PluginDescriptor,
    factory: String,
}

pub(super) fn components(info: &Info) -> Result<Vec<Component>, PluginError> {
    let invalid = || PluginError::InvalidRequest("invalid AudioComponents metadata");
    let entries = info
        .get(&CFString::from_str("AudioComponents"))
        .and_then(|value| value.downcast::<CFArray>().ok())
        .ok_or_else(invalid)?;
    if entries.len() > 256 {
        return Err(invalid());
    }
    let entries = unsafe { entries.cast_unchecked::<CFType>() };
    let mut components = Vec::<Component>::new();
    for entry in entries.iter() {
        let entry = entry.downcast::<CFDictionary>().map_err(|_| invalid())?;
        let entry = unsafe { entry.cast_unchecked::<CFString, CFType>() };
        if mac_bundle::string(entry, "type").as_deref() != Some("aumu") {
            continue;
        }
        let subtype = mac_bundle::string(entry, "subtype").ok_or_else(invalid)?;
        let manufacturer = mac_bundle::string(entry, "manufacturer").ok_or_else(invalid)?;
        let id = format!("au:aumu:{subtype}:{manufacturer}").parse()?;
        if components
            .iter()
            .any(|component| component.descriptor.id == id)
        {
            return Err(invalid());
        }
        let name = mac_bundle::string(entry, "name")
            .filter(|name| !name.is_empty())
            .ok_or_else(invalid)?;
        let factory = mac_bundle::string(entry, "factoryFunction")
            .filter(|name| !name.is_empty() && !name.contains('\0'))
            .ok_or_else(invalid)?;
        let version = entry
            .get(&CFString::from_str("version"))
            .and_then(|value| value.downcast::<CFNumber>().ok())
            .and_then(|value| value.as_i64())
            .and_then(|value| u32::try_from(value).ok())
            .ok_or_else(invalid)?;
        let (vendor, name) = match name.split_once(':') {
            Some((vendor, product)) if !vendor.trim().is_empty() && !product.trim().is_empty() => {
                (Some(vendor.trim().to_owned()), product.trim().to_owned())
            }
            _ => (None, name),
        };
        components.push(Component {
            descriptor: PluginDescriptor {
                sidechain: None,
                instrument: true,
                id,
                name,
                vendor,
                category: Some("Synth".into()),
                version,
            },
            factory,
        });
    }
    Ok(components)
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
    let mut description = super::component_description(component.descriptor.id);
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
    let mut catalog = Vec::new();
    let mut first_error = None;
    for component in components(&info)? {
        let result = register(&executable, &component).and_then(|registration| {
            let unit =
                super::Unit::open_component(registration, component.descriptor, sample_rate)?;
            let descriptor = unit.info.descriptor.clone();
            unit.close()?;
            Ok(descriptor)
        });
        match result {
            Ok(descriptor) => catalog.push(descriptor),
            Err(error) => {
                first_error.get_or_insert(error);
            }
        }
    }
    if catalog.is_empty()
        && let Some(error) = first_error
    {
        return Err(error);
    }
    Ok(catalog)
}

pub(super) fn open(
    path: &Path,
    id: PluginId,
) -> Result<(AudioComponent, PluginDescriptor), PluginError> {
    let info = mac_bundle::info(path)?;
    let component = components(&info)?
        .into_iter()
        .find(|component| component.descriptor.id == id)
        .ok_or_else(|| {
            PluginError::Rejected("Audio Unit bundle does not contain selected ID".into())
        })?;
    // Use the returned worker-local registration for this factory.
    let executable = mac_bundle::executable(path, &info)?;
    let registered = register(&executable, &component)?;
    Ok((registered, component.descriptor))
}
