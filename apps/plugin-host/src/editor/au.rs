// SPDX-License-Identifier: AGPL-3.0-only

use std::{
    path::Path,
    ptr::{self, NonNull},
};

use objc2::{
    MainThreadMarker, class, msg_send,
    rc::Retained,
    runtime::{AnyClass, AnyObject, AnyProtocol},
    sel,
};
use objc2_app_kit::NSView;
use objc2_audio_toolbox::{
    AudioUnit, AudioUnitGetProperty, AudioUnitGetPropertyInfo, kAudioUnitProperty_CocoaUI,
    kAudioUnitScope_Global,
};
use objc2_core_foundation::{CFRetained, CFString, CFType, CFURL};
use objc2_foundation::{NSSize, NSString};

pub(super) fn native_view(
    unit: AudioUnit,
    root: &Path,
    _mtm: MainThreadMarker,
) -> Option<(Retained<NSView>, Retained<AnyObject>)> {
    let mut size = 0;
    let property = kAudioUnitProperty_CocoaUI;
    let scope = kAudioUnitScope_Global;
    if unsafe { AudioUnitGetPropertyInfo(unit, property, scope, 0, &mut size, ptr::null_mut()) }
        != 0
    {
        return None;
    }
    // AudioUnitCocoaViewInfo contains a retained CFURL followed by retained class names.
    // Nullable slots also release partially filled or malformed replies on every return.
    let stride = size_of::<Option<CFRetained<CFType>>>();
    let slots = size as usize / stride;
    if !(2..=65).contains(&slots) || slots * stride != size as usize {
        return None;
    }
    let mut values = vec![None::<CFRetained<CFType>>; slots];
    let data = NonNull::new(values.as_mut_ptr())?.cast();
    if unsafe { AudioUnitGetProperty(unit, property, scope, 0, data, NonNull::from(&mut size)) }
        != 0
        || size as usize != slots * stride
    {
        return None;
    }
    let url = values[0].as_ref()?.downcast_ref::<CFURL>()?;
    if url.scheme()?.to_string() != "file"
        || url
            .host_name()
            .is_some_and(|host| !matches!(host.to_string().as_str(), "" | "localhost"))
    {
        return None;
    }
    let path = url.to_file_path()?.canonicalize().ok()?;
    if !path.starts_with(root) || !path.is_dir() {
        return None;
    }

    // Resolve factories in this bundle only. Never search the global class registry by name.
    let path = NSString::from_str(path.to_str()?);
    let bundle: Option<Retained<AnyObject>> =
        unsafe { msg_send![class!(NSBundle), bundleWithPath: &*path] };
    let bundle = bundle?;
    let executable: Option<Retained<NSString>> = unsafe { msg_send![&*bundle, executablePath] };
    let executable = Path::new(&executable?.to_string()).canonicalize().ok()?;
    if !executable.starts_with(root) || !executable.is_file() {
        return None;
    }
    let loaded: bool = unsafe { msg_send![&*bundle, load] };
    if !loaded {
        return None;
    }
    let protocol = AnyProtocol::get(c"AUCocoaUIBase")?;
    values[1..].iter().flatten().find_map(|value| {
        let name = NSString::from_str(&value.downcast_ref::<CFString>()?.to_string());
        let class: Option<&AnyClass> = unsafe { msg_send![&*bundle, classNamed: &*name] };
        let class = class?;
        if !class.conforms_to(protocol)
            || class.verify_sel::<(), u32>(sel!(interfaceVersion)).is_err()
            || class
                .verify_sel::<(AudioUnit, NSSize), *mut AnyObject>(
                    sel!(uiViewForAudioUnit:withSize:),
                )
                .is_err()
        {
            return None;
        }
        let factory: Option<Retained<AnyObject>> = unsafe { msg_send![class, new] };
        let factory = factory?;
        let version: u32 = unsafe { msg_send![&*factory, interfaceVersion] };
        if version != 0 {
            return None;
        }
        let view: Option<Retained<AnyObject>> = unsafe {
            msg_send![&*factory, uiViewForAudioUnit: unit, withSize: NSSize::new(420.0, 300.0)]
        };
        let view = view?.downcast::<NSView>().ok()?;
        super::valid_size(view.frame().size).then_some((view, factory))
    })
}
