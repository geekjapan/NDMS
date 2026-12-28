// SPDX-License-Identifier: AGPL-3.0-only

use std::{
    fs::File,
    io::Read,
    path::{Component, Path, PathBuf},
    ptr,
};

use ndms_plugins::PluginError;
use objc2_core_foundation::{
    CFData, CFDictionary, CFPropertyListCreateWithData, CFRetained, CFString, CFType,
};

const MAX_INFO_BYTES: u64 = 1024 * 1024;

pub(crate) type Info = CFDictionary<CFString, CFType>;

pub(crate) fn info(bundle: &Path) -> Result<CFRetained<Info>, PluginError> {
    let path = bundle.join("Contents/Info.plist").canonicalize()?;
    if !path.starts_with(bundle) || !path.is_file() {
        return Err(PluginError::InvalidRequest(
            "invalid plugin bundle Info.plist",
        ));
    }
    let mut bytes = Vec::new();
    File::open(path)?
        .take(MAX_INFO_BYTES + 1)
        .read_to_end(&mut bytes)?;
    if bytes.len() as u64 > MAX_INFO_BYTES {
        return Err(PluginError::InvalidRequest(
            "plugin Info.plist is too large",
        ));
    }
    let data = CFData::from_bytes(&bytes);
    let info = unsafe {
        CFPropertyListCreateWithData(None, Some(&data), 0, ptr::null_mut(), ptr::null_mut())
    }
    .and_then(|value| value.downcast::<CFDictionary>().ok())
    .ok_or(PluginError::InvalidRequest(
        "invalid plugin bundle Info.plist",
    ))?;
    // Property list dictionaries have CFString keys and CF objects as values.
    Ok(unsafe { info.cast_unchecked::<CFString, CFType>() }.into())
}

pub(crate) fn string(info: &Info, key: &str) -> Option<String> {
    info.get(&CFString::from_str(key))?
        .downcast::<CFString>()
        .ok()
        .map(|string| string.to_string())
}

pub(crate) fn executable(bundle: &Path, info: &Info) -> Result<PathBuf, PluginError> {
    let name = string(info, "CFBundleExecutable").ok_or(PluginError::InvalidRequest(
        "plugin bundle executable is missing",
    ))?;
    let mut components = Path::new(&name).components();
    if !matches!(components.next(), Some(Component::Normal(part)) if part == name.as_str())
        || components.next().is_some()
    {
        return Err(PluginError::InvalidRequest(
            "invalid plugin executable name",
        ));
    }
    let executable = bundle.join("Contents/MacOS").join(name).canonicalize()?;
    if !executable.starts_with(bundle) || !executable.is_file() {
        return Err(PluginError::InvalidRequest(
            "invalid plugin bundle executable",
        ));
    }
    Ok(executable)
}
