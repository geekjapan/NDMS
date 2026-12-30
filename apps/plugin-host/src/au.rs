// SPDX-License-Identifier: AGPL-3.0-only

use std::{
    cell::Cell,
    ffi::c_void,
    mem::{MaybeUninit, size_of},
    path::Path,
    ptr::{self, NonNull},
    rc::Rc,
    sync::atomic::{AtomicU32, Ordering},
};

use ndms_plugins::{
    AudioBlock, BLOCK_FRAMES, MidiEvent, ParameterEvent, ParameterInfo, ParameterTiming,
    PluginDescriptor, PluginError, PluginId, PluginInfo, PluginState, PluginTransport, UnitKey,
    wire::{MAX_EVENTS, MAX_MIDI_EVENTS},
};
use objc2_audio_toolbox::*;
use objc2_core_audio_types::*;
use objc2_core_foundation::{
    CFData, CFDictionary, CFNumber, CFPropertyListCreateData, CFPropertyListCreateWithData,
    CFPropertyListFormat, CFRetained, CFRunLoop, CFString, CFType, kCFRunLoopDefaultMode,
};

mod bundle;
mod registered;
mod transport;
mod workgroup;

use crate::au_buses::{self, Feed, InputBuses};
pub(crate) use registered::list as registered_units;
use transport::TransportFrame;

const GLOBAL: u32 = kAudioUnitScope_Global;
const FRAMES: u32 = BLOCK_FRAMES as u32;
const SAMPLE_BYTES: u32 = size_of::<f32>() as u32;
const MUSIC_DEVICE_MIDI_EVENT_SELECTOR: i16 = 0x0101;

fn status(operation: &str, value: i32) -> Result<(), PluginError> {
    if value != 0 {
        return Err(PluginError::Worker(format!(
            "{operation} returned OSStatus {value}"
        )));
    }
    Ok(())
}

fn component_description(id: PluginId) -> Result<AudioComponentDescription, PluginError> {
    let [kind, subtype, manufacturer] = id
        .audio_unit_codes()
        .ok_or(PluginError::InvalidRequest("expected an Audio Unit ID"))?;
    Ok(AudioComponentDescription {
        componentType: u32::from_be_bytes(kind),
        componentSubType: u32::from_be_bytes(subtype),
        componentManufacturer: u32::from_be_bytes(manufacturer),
        componentFlags: 0,
        componentFlagsMask: 0,
    })
}

pub(crate) fn scan_bundle(
    path: &Path,
    sample_rate: f64,
) -> Result<Vec<PluginDescriptor>, PluginError> {
    bundle::scan(path, sample_rate)
}

fn find(id: PluginId) -> Result<Option<AudioComponent>, PluginError> {
    let mut wanted = component_description(id)?;
    // Only query the exact approved type, subtype and manufacturer.
    let component = unsafe { AudioComponentFindNext(ptr::null_mut(), NonNull::from(&mut wanted)) };
    if component.is_null() {
        return Ok(None);
    }
    if !unsafe { AudioComponentFindNext(component, NonNull::from(&mut wanted)) }.is_null() {
        return Err(PluginError::Worker(format!("ambiguous Audio Unit ID {id}")));
    }
    let mut actual = wanted;
    status("AudioComponentGetDescription", unsafe {
        AudioComponentGetDescription(component, NonNull::from(&mut actual))
    })?;
    let flags = AudioComponentFlags::from_bits_retain(actual.componentFlags);
    if (
        actual.componentType,
        actual.componentSubType,
        actual.componentManufacturer,
    ) != (
        wanted.componentType,
        wanted.componentSubType,
        wanted.componentManufacturer,
    ) || flags.intersects(
        AudioComponentFlags::IsV3AudioUnit | AudioComponentFlags::RequiresAsyncInstantiation,
    ) {
        return Err(PluginError::Worker(format!(
            "unexpected Audio Unit registration for {id}"
        )));
    }
    Ok(Some(component))
}

fn descriptor(id: PluginId, component: AudioComponent) -> Result<PluginDescriptor, PluginError> {
    let mut name = ptr::null();
    let mut version = 0;
    status("AudioComponentCopyName", unsafe {
        AudioComponentCopyName(component, NonNull::from(&mut name))
    })?;
    let name =
        NonNull::new(name.cast_mut()).ok_or(PluginError::Protocol("Audio Unit name missing"))?;
    let name = unsafe { CFRetained::<CFString>::from_raw(name) }.to_string();
    status("AudioComponentGetVersion", unsafe {
        AudioComponentGetVersion(component, NonNull::from(&mut version))
    })?;
    Ok(PluginDescriptor {
        sidechain: None,
        id,
        name,
        vendor: None,
        category: None,
        version,
        instrument: false,
    })
}

pub fn scan() -> Result<Vec<PluginDescriptor>, PluginError> {
    let id = PluginId::AppleLowPass;
    Ok(find(id)?
        .map(|component| descriptor(id, component))
        .transpose()?
        .into_iter()
        .collect())
}

struct Instance(AudioUnit);

const BEGIN_GESTURE: u32 = 1;

#[repr(C)]
struct GestureEvent {
    kind: u32,
    parameter: AudioUnitParameter,
}

unsafe extern "C" {
    fn AUEventListenerCreate(
        callback: unsafe extern "C" fn(*mut c_void, *mut c_void, *const GestureEvent, u64, f32),
        user: *mut c_void,
        run_loop: *const c_void,
        mode: *const c_void,
        interval: f32,
        granularity: f32,
        out: *mut *mut c_void,
    ) -> i32;
    fn AUEventListenerAddEventType(
        listener: *mut c_void,
        object: *mut c_void,
        event: *const GestureEvent,
    ) -> i32;
}

unsafe extern "C-unwind" {
    fn MusicDeviceMIDIEvent(
        unit: AudioUnit,
        status: u32,
        data1: u32,
        data2: u32,
        offset: u32,
    ) -> i32;
}

struct Gestures {
    listener: *mut c_void,
    touched: Box<AtomicU32>,
}

impl Gestures {
    fn new(unit: AudioUnit, parameters: &[ParameterInfo]) -> Result<Self, PluginError> {
        let mut gestures = Self {
            listener: ptr::null_mut(),
            touched: Box::new(AtomicU32::new(u32::MAX)),
        };
        let run_loop =
            CFRunLoop::current().ok_or(PluginError::Protocol("Audio Unit run loop missing"))?;
        let mode = unsafe { kCFRunLoopDefaultMode }
            .ok_or(PluginError::Protocol("Audio Unit run loop mode missing"))?;
        // SAFETY: The callback storage remains allocated until the listener is disposed.
        status("AUEventListenerCreate", unsafe {
            AUEventListenerCreate(
                observe_gesture,
                ptr::from_ref(gestures.touched.as_ref()).cast_mut().cast(),
                ptr::from_ref(&*run_loop).cast(),
                ptr::from_ref(mode).cast(),
                0.05,
                0.05,
                &mut gestures.listener,
            )
        })?;
        if gestures.listener.is_null() {
            return Err(PluginError::Protocol("Audio Unit gesture listener missing"));
        }
        for parameter in parameters {
            let event = GestureEvent {
                kind: BEGIN_GESTURE,
                parameter: AudioUnitParameter {
                    mAudioUnit: unit,
                    mParameterID: parameter.id,
                    mScope: GLOBAL,
                    mElement: 0,
                },
            };
            // SAFETY: Core Audio copies the parameter event descriptor into the listener.
            status("AUEventListenerAddEventType", unsafe {
                AUEventListenerAddEventType(
                    gestures.listener,
                    ptr::from_ref(gestures.touched.as_ref()).cast_mut().cast(),
                    &event,
                )
            })?;
        }
        Ok(gestures)
    }
}

unsafe extern "C" fn observe_gesture(
    user: *mut c_void,
    _object: *mut c_void,
    event: *const GestureEvent,
    _time: u64,
    _value: f32,
) {
    // SAFETY: This callback belongs to Gestures and reads only the begin-gesture union member.
    if let (Some(touched), Some(event)) = (unsafe { user.cast::<AtomicU32>().as_ref() }, unsafe {
        event.as_ref()
    }) && event.kind == BEGIN_GESTURE
    {
        touched.store(event.parameter.mParameterID, Ordering::Relaxed);
    }
}

impl Drop for Gestures {
    fn drop(&mut self) {
        if !self.listener.is_null() {
            // SAFETY: The listener and callback storage are owned by this instance.
            unsafe { AUListenerDispose(self.listener.cast()) };
        }
    }
}

fn stream_format(sample_rate: f64, channels: u32) -> AudioStreamBasicDescription {
    AudioStreamBasicDescription {
        mSampleRate: sample_rate,
        mFormatID: kAudioFormatLinearPCM,
        mFormatFlags: kAudioFormatFlagsNativeFloatPacked | kAudioFormatFlagIsNonInterleaved,
        mBytesPerPacket: SAMPLE_BYTES,
        mFramesPerPacket: 1,
        mBytesPerFrame: SAMPLE_BYTES,
        mChannelsPerFrame: channels,
        mBitsPerChannel: SAMPLE_BYTES * 8,
        mReserved: 0,
    }
}

/// The extra input buses of one effect, before it is initialized.
struct Inputs<'a> {
    instance: &'a Instance,
    sample_rate: f64,
    callback: AURenderCallbackStruct,
}

impl Inputs<'_> {
    fn format(&self, bus: u32) -> Option<AudioStreamBasicDescription> {
        let (property, scope) = (kAudioUnitProperty_StreamFormat, kAudioUnitScope_Input);
        unsafe { self.instance.get(property, scope, bus) }.ok()
    }
}

impl InputBuses for Inputs<'_> {
    fn count(&self) -> u32 {
        let (property, scope) = (kAudioUnitProperty_ElementCount, kAudioUnitScope_Input);
        // A unit without this property has only its main input.
        unsafe { self.instance.get(property, scope, 0) }.map_or(1, |count: u32| count.min(64))
    }

    fn channels(&self, bus: u32) -> Option<u32> {
        self.format(bus).map(|format| format.mChannelsPerFrame)
    }

    fn set_channels(&mut self, bus: u32, channels: u32) -> bool {
        let format = stream_format(self.sample_rate, channels);
        self.instance
            .set_element(
                kAudioUnitProperty_StreamFormat,
                kAudioUnitScope_Input,
                bus,
                &format,
            )
            .is_ok()
            && self.format(bus).is_some_and(|actual| {
                actual.mChannelsPerFrame == channels && actual.mSampleRate == self.sample_rate
            })
    }

    fn connect(&mut self, bus: u32) -> bool {
        self.instance
            .set_element(
                kAudioUnitProperty_SetRenderCallback,
                kAudioUnitScope_Input,
                bus,
                &self.callback,
            )
            .is_ok()
    }
}

impl Instance {
    fn set<T>(&self, property: u32, scope: u32, value: &T) -> Result<(), PluginError> {
        self.set_element(property, scope, 0, value)
    }

    fn set_element<T>(
        &self,
        property: u32,
        scope: u32,
        element: u32,
        value: &T,
    ) -> Result<(), PluginError> {
        status(&format!("AudioUnitSetProperty {property}"), unsafe {
            AudioUnitSetProperty(
                self.0,
                property,
                scope,
                element,
                ptr::from_ref(value).cast(),
                size_of::<T>() as u32,
            )
        })
    }

    // The caller chooses the native ABI type for the specific property.
    unsafe fn get<T>(&self, property: u32, scope: u32, element: u32) -> Result<T, PluginError> {
        let mut value = MaybeUninit::<T>::zeroed();
        let mut size = size_of::<T>() as u32;
        status(&format!("AudioUnitGetProperty {property}"), unsafe {
            AudioUnitGetProperty(
                self.0,
                property,
                scope,
                element,
                NonNull::new(value.as_mut_ptr()).unwrap().cast(),
                NonNull::from(&mut size),
            )
        })?;
        if size as usize != size_of::<T>() {
            return Err(PluginError::Protocol("unexpected Audio Unit property size"));
        }
        Ok(unsafe { value.assume_init() })
    }
}

impl Instance {
    fn parameter_ids(&self) -> Result<Vec<u32>, PluginError> {
        let mut bytes = 0;
        let property = kAudioUnitProperty_ParameterList;
        let result = unsafe {
            AudioUnitGetPropertyInfo(self.0, property, GLOBAL, 0, &mut bytes, ptr::null_mut())
        };
        if result == kAudioUnitErr_InvalidProperty {
            return Ok(Vec::new());
        }
        status("AudioUnitGetPropertyInfo ParameterList", result)?;
        if bytes == 0 {
            return Ok(Vec::new());
        }
        if !bytes.is_multiple_of(4) || bytes > 4096 {
            return Err(PluginError::Protocol(
                "invalid Audio Unit parameter list size",
            ));
        }
        let mut parameters = vec![0u32; bytes as usize / 4];
        let mut actual = bytes;
        status("AudioUnitGetProperty ParameterList", unsafe {
            AudioUnitGetProperty(
                self.0,
                property,
                GLOBAL,
                0,
                NonNull::new(parameters.as_mut_ptr()).unwrap().cast(),
                NonNull::from(&mut actual),
            )
        })?;
        if actual != bytes {
            return Err(PluginError::Protocol(
                "unexpected Audio Unit parameter list size",
            ));
        }
        parameters.sort_unstable();
        parameters.dedup();
        Ok(parameters)
    }

    fn close(&mut self) -> Result<(), PluginError> {
        let unit = std::mem::replace(&mut self.0, ptr::null_mut());
        if unit.is_null() {
            return Ok(());
        }
        // The callback context remains alive until the instance has been disposed.
        let uninitialize = unsafe { AudioUnitUninitialize(unit) };
        let dispose = unsafe { AudioComponentInstanceDispose(unit) };
        status("AudioUnitUninitialize", uninitialize)?;
        status("AudioComponentInstanceDispose", dispose)
    }
}

impl Drop for Instance {
    fn drop(&mut self) {
        let _ = self.close();
    }
}

pub struct Unit {
    workgroup: Option<workgroup::Workgroup>,
    gestures: Option<Gestures>,
    instance: Instance,
    approved_bundle: Option<std::path::PathBuf>,
    /// The code comes from the sealed system volume.
    system: bool,
    context: Rc<RenderContext>,
    transport: Option<PluginTransport>,
    last_transport: Option<PluginTransport>,
    pub info: PluginInfo,
    position: u64,
    automatic_sleep: bool,
    editor_visible: bool,
    quiet_frames: u64,
    sleep_frames: u64,
    native_blocks: u64,
    idle: bool,
}

impl Unit {
    pub fn open(id: PluginId, sample_rate: f64) -> Result<Self, PluginError> {
        if id != PluginId::AppleLowPass {
            return Err(PluginError::InvalidRequest(
                "expected the approved stock Audio Unit",
            ));
        }
        let component =
            find(id)?.ok_or_else(|| PluginError::Worker(format!("Audio Unit {id} is missing")))?;
        Self::open_component(component, descriptor(id, component)?, sample_rate)
    }

    pub fn open_bundle(path: &Path, id: PluginId, sample_rate: f64) -> Result<Self, PluginError> {
        let (component, descriptor) = bundle::open(path, id)?;
        let mut unit = Self::open_component(component, descriptor, sample_rate)?;
        unit.approved_bundle = Some(path.to_owned());
        Ok(unit)
    }

    /// Opens the exact entry of the macOS list that the user approved.
    pub fn open_registered(key: UnitKey, sample_rate: f64) -> Result<Self, PluginError> {
        let (component, unit) = registered::find(key)?;
        let mut opened = Self::open_component(component, unit.descriptor, sample_rate)?;
        opened.system = !key.extension;
        Ok(opened)
    }

    fn open_component(
        component: AudioComponent,
        mut descriptor: PluginDescriptor,
        sample_rate: f64,
    ) -> Result<Self, PluginError> {
        if !(8_000.0..=192_000.0).contains(&sample_rate) {
            return Err(PluginError::InvalidRequest("sample rate outside 8–192 kHz"));
        }
        let instrument = descriptor.instrument;
        let handle = registered::instantiate(component)?;
        let context = Rc::new(RenderContext {
            call: Cell::new(None),
            sample_rate,
        });
        // On an early return, dispose the unit before releasing its callback context.
        let instance = Instance(handle);
        // Nota's AU wrapper captures the normalized parameter ranges before setting
        // the render format. The Low Pass cutoff range follows the AU's sample rate.
        let stock = descriptor.id == PluginId::AppleLowPass;
        let parameter_ids = if stock {
            vec![kLowPassParam_CutoffFrequency, kLowPassParam_Resonance]
        } else if registered::is_extension(component)? {
            // Version 3 units have no version 2 selectors to ask about.
            instance.parameter_ids()?
        } else {
            if instrument
                && !unsafe { AudioComponentInstanceCanDo(handle, MUSIC_DEVICE_MIDI_EVENT_SELECTOR) }
            {
                return Err(PluginError::Rejected(
                    "Audio Unit music device has no MIDI input".into(),
                ));
            }
            if !unsafe { AudioComponentInstanceCanDo(handle, kAudioUnitRenderSelect as i16) } {
                return Err(PluginError::Rejected(
                    "Audio Unit has no audio render method".into(),
                ));
            }
            instance.parameter_ids()?
        };
        let mut parameters = Vec::new();
        for id in parameter_ids {
            let native: AudioUnitParameterInfo =
                unsafe { instance.get(kAudioUnitProperty_ParameterInfo, GLOBAL, id)? };
            let native_name = if !stock
                && native
                    .flags
                    .contains(AudioUnitParameterOptions::Flag_HasCFNameString)
            {
                NonNull::new(native.cfNameString.cast_mut())
                    .map(|name| unsafe { name.as_ref() }.to_string())
            } else {
                None
            };
            if native
                .flags
                .contains(AudioUnitParameterOptions::Flag_CFNameRelease)
            {
                if let Some(value) = NonNull::new(native.cfNameString.cast_mut()) {
                    drop(unsafe { CFRetained::from_raw(value) });
                }
                if let Some(value) = NonNull::new(native.unitName.cast_mut()) {
                    drop(unsafe { CFRetained::from_raw(value) });
                }
            }
            let editable = native.flags.contains(
                AudioUnitParameterOptions::Flag_IsReadable
                    | AudioUnitParameterOptions::Flag_IsWritable,
            );
            if !stock && !editable {
                continue;
            }
            if !editable
                || !native.minValue.is_finite()
                || !native.maxValue.is_finite()
                || !(native.minValue..=native.maxValue).contains(&native.defaultValue)
            {
                return Err(PluginError::Protocol(
                    "invalid Audio Unit parameter metadata",
                ));
            }
            let name = if !stock {
                native_name.unwrap_or_else(|| {
                    let bytes: Vec<_> = native
                        .name
                        .iter()
                        .map(|byte| *byte as u8)
                        .take_while(|byte| *byte != 0)
                        .collect();
                    if bytes.is_empty() {
                        format!("Parameter {id}")
                    } else {
                        String::from_utf8_lossy(&bytes).into_owned()
                    }
                })
            } else if id == kLowPassParam_CutoffFrequency {
                "Cutoff Frequency".into()
            } else {
                "Resonance".into()
            };
            parameters.push(ParameterInfo {
                id,
                name,
                min: native.minValue,
                max: native.maxValue,
                default: native.defaultValue,
            });
        }
        let format = stream_format(sample_rate, 2);
        instance.set(kAudioUnitProperty_MaximumFramesPerSlice, GLOBAL, &FRAMES)?;
        if !instrument {
            instance.set(
                kAudioUnitProperty_StreamFormat,
                kAudioUnitScope_Input,
                &format,
            )?;
        }
        instance.set(
            kAudioUnitProperty_StreamFormat,
            kAudioUnitScope_Output,
            &format,
        )?;
        let user_data = Rc::as_ptr(&context).cast_mut().cast();
        let callback = AURenderCallbackStruct {
            inputProc: Some(pull_input),
            inputProcRefCon: user_data,
        };
        if !instrument {
            instance.set(
                kAudioUnitProperty_SetRenderCallback,
                kAudioUnitScope_Input,
                &callback,
            )?;
            descriptor.sidechain = au_buses::connect_inputs(&mut Inputs {
                instance: &instance,
                sample_rate,
                callback,
            });
        }
        transport::install(&instance, user_data)?;
        status("AudioUnitInitialize", unsafe {
            AudioUnitInitialize(handle)
        })?;

        if sample_rate.fract() != 0.0 {
            for scope in [kAudioUnitScope_Output, kAudioUnitScope_Input]
                .into_iter()
                .take(if instrument { 1 } else { 2 })
            {
                let actual: AudioStreamBasicDescription =
                    unsafe { instance.get(kAudioUnitProperty_StreamFormat, scope, 0)? };
                if actual.mSampleRate != sample_rate {
                    return Err(PluginError::Rejected(
                        "Audio Unit did not preserve the exact sample rate".into(),
                    ));
                }
            }
        }
        let latency: f64 = unsafe { instance.get(kAudioUnitProperty_Latency, GLOBAL, 0)? };
        let latency_frames = (latency * sample_rate).round();
        if !(0.0..=f64::from(u32::MAX)).contains(&latency_frames) {
            return Err(PluginError::Protocol("invalid Audio Unit latency"));
        }
        let gestures = Gestures::new(instance.0, &parameters).ok();
        let tail =
            unsafe { instance.get::<f64>(kAudioUnitProperty_TailTime, GLOBAL, 0) }.unwrap_or(0.0);
        let sleep_frames = if !tail.is_finite() || tail >= 1e6 {
            u64::MAX
        } else {
            (tail.clamp(0.25, 10.0) * sample_rate).round() as u64
        };
        Ok(Self {
            workgroup: None,
            gestures,
            instance,
            approved_bundle: None,
            system: stock,
            context,
            transport: None,
            last_transport: None,
            position: 0,
            automatic_sleep: true,
            editor_visible: false,
            quiet_frames: 0,
            sleep_frames,
            native_blocks: 0,
            idle: false,
            info: PluginInfo {
                instrument,
                descriptor,
                sample_rate,
                latency_frames: latency_frames as u32,
                supports_offline_info: false,
                parameter_timing: ParameterTiming::BlockStart,
                parameters,
            },
        })
    }

    pub fn close(mut self) -> Result<(), PluginError> {
        self.workgroup = None;
        self.gestures = None;
        self.instance.close()
    }

    fn display_parameter(&self, id: u32) -> Result<String, PluginError> {
        let value = self.parameter(id)?;
        let mut argument = AudioUnitParameterStringFromValue {
            inParamID: id,
            inValue: NonNull::from(&value),
            outString: ptr::null(),
        };
        let mut size = size_of::<AudioUnitParameterStringFromValue>() as u32;
        // SAFETY: This property receives the matching in/out struct and copies the string on success.
        let result = unsafe {
            AudioUnitGetProperty(
                self.instance.0,
                kAudioUnitProperty_ParameterStringFromValue,
                GLOBAL,
                0,
                NonNull::from(&mut argument).cast(),
                NonNull::from(&mut size),
            )
        };
        if result == 0
            && let Some(text) = NonNull::new(argument.outString.cast_mut())
        {
            return Ok(unsafe { CFRetained::<CFString>::from_raw(text) }.to_string());
        }
        let unit = if self.info.descriptor.id != PluginId::AppleLowPass {
            ""
        } else if id == kLowPassParam_CutoffFrequency {
            " Hz"
        } else if id == kLowPassParam_Resonance {
            " dB"
        } else {
            ""
        };
        Ok(format!("{value}{unit}"))
    }

    pub fn native_handle(&self) -> AudioUnit {
        self.instance.0
    }

    pub fn reset(&mut self) -> Result<(), PluginError> {
        status("AudioUnitReset", unsafe {
            AudioUnitReset(self.instance.0, GLOBAL, 0)
        })?;
        self.transport = None;
        self.last_transport = None;
        Ok(())
    }

    pub fn set_offline(&self, offline: bool) -> Result<(), PluginError> {
        // The property is a hint, so a failure must leave the unit usable (PluginHost_mac.mm:96).
        self.instance
            .set(
                kAudioUnitProperty_OfflineRender,
                GLOBAL,
                &u32::from(offline),
            )
            .map_err(|_| {
                PluginError::Rejected("Audio Unit does not expose an offline-mode switch".into())
            })
    }

    pub fn notify_editor(&self, id: Option<u32>) -> Result<(), PluginError> {
        let mut parameter = AudioUnitParameter {
            mAudioUnit: self.instance.0,
            mParameterID: id.unwrap_or(kAUParameterListener_AnyParameter),
            mScope: GLOBAL,
            mElement: 0,
        };
        status("AUParameterListenerNotify", unsafe {
            AUParameterListenerNotify(
                ptr::null_mut(),
                ptr::null_mut(),
                NonNull::from(&mut parameter),
            )
        })
    }

    pub fn parameter(&self, id: u32) -> Result<f32, PluginError> {
        let mut value = 0.0;
        status("AudioUnitGetParameter", unsafe {
            AudioUnitGetParameter(self.instance.0, id, GLOBAL, 0, NonNull::from(&mut value))
        })?;
        if !value.is_finite() {
            return Err(PluginError::Protocol("non-finite Audio Unit parameter"));
        }
        Ok(value)
    }

    fn validate_parameter(&self, id: u32, value: f32) -> Result<(), PluginError> {
        if !self
            .info
            .parameters
            .iter()
            .any(|param| param.id == id && (param.min..=param.max).contains(&value))
        {
            return Err(PluginError::InvalidRequest(
                "unknown parameter or value outside its range",
            ));
        }
        Ok(())
    }

    pub fn set_parameter(&self, id: u32, value: f32) -> Result<(), PluginError> {
        self.validate_parameter(id, value)?;
        status("AudioUnitSetParameter", unsafe {
            AudioUnitSetParameter(self.instance.0, id, GLOBAL, 0, value, 0)
        })
    }

    pub fn state(&self) -> Result<PluginState, PluginError> {
        let state: *mut CFDictionary =
            unsafe { self.instance.get(kAudioUnitProperty_ClassInfo, GLOBAL, 0)? };
        let state = NonNull::new(state).ok_or(PluginError::InvalidState)?;
        let state = unsafe { CFRetained::from_raw(state) };
        let data = unsafe {
            CFPropertyListCreateData(
                None,
                Some(&state),
                CFPropertyListFormat::BinaryFormat_v1_0,
                0,
                ptr::null_mut(),
            )
        }
        .ok_or(PluginError::InvalidState)?;
        PluginState::from_bytes(self.info.descriptor.id, data.to_vec())
    }

    pub fn restore(&self, state: &PluginState) -> Result<(), PluginError> {
        state.validate_for(self.info.descriptor.id)?;
        if !state.as_bytes().starts_with(b"bplist00") {
            return Err(PluginError::InvalidState);
        }
        let bytes = CFData::from_bytes(state.as_bytes());
        let state = unsafe {
            CFPropertyListCreateWithData(None, Some(&bytes), 0, ptr::null_mut(), ptr::null_mut())
        }
        .and_then(|object| object.downcast::<CFDictionary>().ok())
        .ok_or(PluginError::InvalidState)?;
        let description = component_description(self.info.descriptor.id)?;
        // A parsed property list has CF object values and CFString dictionary keys.
        let fields = unsafe { state.cast_unchecked::<CFString, CFType>() };
        for (key, expected) in [
            ("type", description.componentType),
            ("subtype", description.componentSubType),
            ("manufacturer", description.componentManufacturer),
        ] {
            let value = fields
                .get(&CFString::from_str(key))
                .and_then(|value| value.downcast::<CFNumber>().ok())
                .and_then(|value| value.as_i64());
            if value != Some(i64::from(expected)) {
                return Err(PluginError::InvalidState);
            }
        }
        self.instance.set(
            kAudioUnitProperty_ClassInfo,
            GLOBAL,
            &CFRetained::as_ptr(&state).as_ptr(),
        )
    }

    fn render(
        &mut self,
        input: &AudioBlock,
        sidechain: Option<&AudioBlock>,
        events: &[ParameterEvent],
        midi: &[MidiEvent],
    ) -> Result<AudioBlock, PluginError> {
        if events.len() > MAX_EVENTS
            || events.iter().any(|event| event.frame_offset != 0)
            || input
                .iter()
                .chain(sidechain.into_iter().flatten())
                .flatten()
                .any(|value| !value.is_finite())
        {
            return Err(PluginError::InvalidRequest(
                "Audio Unit automation is limited to block boundaries",
            ));
        }
        for event in events {
            self.validate_parameter(event.id, event.value)?;
        }
        for event in events {
            self.set_parameter(event.id, event.value)?;
        }
        let mut feed = Feed::new(input, sidechain, self.info.descriptor.sidechain);
        let mut output = Planar([[0.0; BLOCK_FRAMES]; 2]);
        let mut buffers = StereoBuffers {
            count: 2,
            buffers: output.0.each_mut().map(|samples| AudioBuffer {
                mNumberChannels: 1,
                mDataByteSize: FRAMES * SAMPLE_BYTES,
                mData: samples.as_mut_ptr().cast(),
            }),
        };
        // Sample-time precision must remain sufficient for exact block offsets.
        if self.position >= (1 << 53) - BLOCK_FRAMES as u64 {
            return Err(PluginError::InvalidRequest(
                "render exceeds Audio Unit timeline precision",
            ));
        }
        let sample_time = self.position as f64;
        let mut time: AudioTimeStamp = unsafe { std::mem::zeroed() };
        time.mSampleTime = sample_time;
        time.mFlags = AudioTimeStampFlags::SampleTimeValid;
        self.context.call.set(Some(RenderCall {
            sample_time,
            transport: TransportFrame::new(self.transport, self.last_transport),
            feed: &raw mut feed,
        }));
        let result = workgroup::render(
            self.workgroup.as_mut(),
            self.instance.0,
            &mut time,
            &mut buffers,
            midi,
        );
        self.context.call.set(None);
        result?;
        if buffers.count != 2
            || buffers
                .buffers
                .iter()
                .zip(output.0.each_mut())
                .any(|(buffer, samples)| {
                    buffer.mData != samples.as_mut_ptr().cast()
                        || buffer.mDataByteSize != FRAMES * SAMPLE_BYTES
                        || buffer.mNumberChannels != 1
                })
        {
            return Err(PluginError::Protocol(
                "unexpected Audio Unit output buffers",
            ));
        }
        if output.0.iter().flatten().any(|value| !value.is_finite()) {
            return Err(PluginError::Protocol("non-finite Audio Unit output"));
        }
        self.position += u64::from(FRAMES);
        self.last_transport = self.transport;
        Ok(std::array::from_fn(|index| {
            [output.0[0][index], output.0[1][index]]
        }))
    }
}

#[repr(align(16))]
struct Planar([[f32; BLOCK_FRAMES]; 2]);

#[repr(C)]
struct StereoBuffers {
    count: u32,
    buffers: [AudioBuffer; 2],
}

#[derive(Clone, Copy)]
struct RenderCall {
    sample_time: f64,
    transport: TransportFrame,
    feed: *mut Feed,
}

struct RenderContext {
    call: Cell<Option<RenderCall>>,
    sample_rate: f64,
}

unsafe extern "C-unwind" fn pull_input(
    context: NonNull<c_void>,
    _flags: NonNull<AudioUnitRenderActionFlags>,
    time: NonNull<AudioTimeStamp>,
    bus: u32,
    frames: u32,
    buffers: *mut AudioBufferList,
) -> i32 {
    let context = unsafe { context.cast::<RenderContext>().as_ref() };
    let Some(call) = context.call.get() else {
        return kAudioUnitErr_NoConnection;
    };
    if buffers.is_null() || frames > FRAMES {
        return kAudioUnitErr_InvalidPropertyValue;
    }
    let offset = unsafe { time.as_ref().mSampleTime } - call.sample_time;
    if !(0.0..=f64::from(FRAMES - frames)).contains(&offset) || offset.fract() != 0.0 {
        return kAudioUnitErr_InvalidPropertyValue;
    }
    // The list holds one buffer for each channel of the bus, after its declared first one.
    let buffers = unsafe {
        std::slice::from_raw_parts_mut(
            (&raw mut (*buffers).mBuffers).cast::<AudioBuffer>(),
            (*buffers).mNumberBuffers as usize,
        )
    };
    // SAFETY: `render` keeps the feed alive for this call, and the unit pulls on one thread.
    let feed = unsafe { &mut *call.feed };
    let channels = buffers.len();
    for (channel, buffer) in buffers.iter_mut().enumerate() {
        let Some(samples) = feed.channel(bus, channels, channel) else {
            return kAudioUnitErr_InvalidPropertyValue;
        };
        let source = samples[offset as usize..].as_mut_ptr();
        if buffer.mData.is_null() {
            buffer.mData = source.cast();
        } else if buffer.mDataByteSize >= frames * SAMPLE_BYTES {
            unsafe { ptr::copy(source, buffer.mData.cast::<f32>(), frames as usize) };
        } else {
            return kAudioUnitErr_InvalidPropertyValue;
        }
        buffer.mNumberChannels = 1;
        buffer.mDataByteSize = frames * SAMPLE_BYTES;
    }
    0
}

impl crate::backend::PluginBackend for Unit {
    fn info(&self) -> &PluginInfo {
        &self.info
    }
    fn set_audio_workgroup(&mut self, device_uid: Option<String>) {
        workgroup::Workgroup::update(&mut self.workgroup, device_uid);
    }
    fn set_transport(&mut self, transport: Option<PluginTransport>) {
        self.transport = transport;
    }
    fn process(
        &mut self,
        input: &AudioBlock,
        sidechain: Option<&AudioBlock>,
        events: &[ParameterEvent],
        midi: &[MidiEvent],
    ) -> Result<AudioBlock, PluginError> {
        if (!self.info.instrument && !midi.is_empty())
            || midi.len() > MAX_MIDI_EVENTS
            || midi.iter().any(|event| !event.is_valid())
            || midi
                .windows(2)
                .any(|pair| pair[0].frame_offset > pair[1].frame_offset)
        {
            return Err(PluginError::InvalidRequest("invalid Audio Unit MIDI block"));
        }
        let quiet = !self.info.instrument
            && !self.editor_visible
            && events.is_empty()
            && input
                .iter()
                .chain(sidechain.into_iter().flatten())
                .flatten()
                .all(|sample| *sample == 0.0);
        if self.automatic_sleep && quiet && self.quiet_frames >= self.sleep_frames {
            self.position = self.position.saturating_add(BLOCK_FRAMES as u64);
            self.idle = true;
            return Ok([[0.; 2]; BLOCK_FRAMES]);
        }
        let output = self.render(input, sidechain, events, midi)?;
        self.native_blocks = self.native_blocks.saturating_add(1);
        self.idle = false;
        self.quiet_frames = if quiet && output.iter().flatten().all(|sample| sample.abs() < 1e-8) {
            self.quiet_frames.saturating_add(BLOCK_FRAMES as u64)
        } else {
            0
        };
        Ok(output)
    }
    fn parameter(&mut self, id: u32) -> Result<f32, PluginError> {
        Unit::parameter(self, id)
    }
    fn set_parameter(&mut self, id: u32, value: f32) -> Result<(), PluginError> {
        Unit::set_parameter(self, id, value)?;
        self.quiet_frames = 0;
        Ok(())
    }
    fn parameter_text(&mut self, id: u32) -> Result<String, PluginError> {
        self.display_parameter(id)
    }
    fn take_last_touched(&mut self) -> Option<u32> {
        let id = self
            .gestures
            .as_ref()?
            .touched
            .swap(u32::MAX, Ordering::Relaxed);
        (id != u32::MAX).then_some(id)
    }
    fn set_automatic_sleep(&mut self, automatic: bool) -> Result<(), PluginError> {
        self.automatic_sleep = automatic;
        self.quiet_frames = 0;
        self.idle = false;
        Ok(())
    }
    fn processing_status(&self) -> Option<ndms_plugins::ProcessingStatus> {
        Some(ndms_plugins::ProcessingStatus {
            automatic: self.automatic_sleep,
            held_by_editor: self.editor_visible,
            idle: self.idle,
            native_blocks: self.native_blocks,
        })
    }
    fn set_editor_visible(&mut self, visible: bool) {
        self.editor_visible = visible;
        if visible {
            self.quiet_frames = 0;
            self.idle = false;
        }
    }
    fn state(&mut self) -> Result<PluginState, PluginError> {
        Unit::state(self)
    }
    fn restore(&mut self, state: &PluginState) -> Result<(), PluginError> {
        self.quiet_frames = 0;
        Unit::restore(self, state)
    }
    fn reset(&mut self) -> Result<(), PluginError> {
        self.quiet_frames = 0;
        self.idle = false;
        Unit::reset(self)
    }
    fn set_offline(&mut self, offline: bool) -> Result<(), PluginError> {
        if offline {
            self.workgroup = None;
        }
        Unit::set_offline(self, offline)
    }
    fn close(self: Box<Self>) -> Result<(), PluginError> {
        Unit::close(*self)
    }
    fn editor_target(&self) -> Option<(AudioUnit, &Path)> {
        let root = if self.system {
            Path::new("/System/Library")
        } else {
            self.approved_bundle.as_deref()?
        };
        Some((self.native_handle(), root))
    }
    fn notify_editor(&self, id: Option<u32>) -> Result<(), PluginError> {
        Unit::notify_editor(self, id)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::backend::PluginBackend;

    #[test]
    fn editor_gesture_is_consumed_once() {
        let mut unit = Unit::open(PluginId::AppleLowPass, 48_000.0).unwrap();
        assert_eq!(unit.take_last_touched(), None);
        PluginBackend::set_parameter(&mut unit, kLowPassParam_CutoffFrequency, 800.).unwrap();
        assert_eq!(unit.take_last_touched(), None);
        let event = GestureEvent {
            kind: BEGIN_GESTURE,
            parameter: AudioUnitParameter {
                mAudioUnit: unit.native_handle(),
                mParameterID: kLowPassParam_Resonance,
                mScope: GLOBAL,
                mElement: 0,
            },
        };
        let listener = unit
            .gestures
            .as_ref()
            .expect("registered Core Audio listener");
        // SAFETY: The parameter and listener callback data are live for this synthetic gesture.
        unsafe {
            observe_gesture(
                ptr::from_ref(listener.touched.as_ref()).cast_mut().cast(),
                ptr::null_mut(),
                &event,
                0,
                0.,
            )
        };
        assert_eq!(unit.take_last_touched(), Some(kLowPassParam_Resonance));
        assert_eq!(unit.take_last_touched(), None);
    }

    #[test]
    fn sleep_policy_skips_only_after_silence_and_wakes_on_input() {
        let mut unit = Unit::open(PluginId::AppleLowPass, 48_000.0).unwrap();
        assert!(unit.sleep_frames <= 480_000);
        let silent = [[0.; 2]; BLOCK_FRAMES];
        for _ in 0..=unit.sleep_frames.div_ceil(BLOCK_FRAMES as u64) {
            PluginBackend::process(&mut unit, &silent, None, &[], &[]).unwrap();
        }
        let asleep = unit.quiet_frames;
        PluginBackend::process(&mut unit, &silent, None, &[], &[]).unwrap();
        assert_eq!(unit.quiet_frames, asleep);
        let mut input = silent;
        input[0] = [0.5, 0.5];
        let output = PluginBackend::process(&mut unit, &input, None, &[], &[]).unwrap();
        assert!(output.iter().flatten().any(|&sample| sample != 0.0));
        assert_eq!(unit.quiet_frames, 0);
        unit.set_automatic_sleep(false).unwrap();
        unit.quiet_frames = unit.sleep_frames;
        PluginBackend::process(&mut unit, &silent, None, &[], &[]).unwrap();
        assert_ne!(unit.quiet_frames, unit.sleep_frames);
    }
}
