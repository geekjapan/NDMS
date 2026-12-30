// SPDX-License-Identifier: AGPL-3.0-only

mod workgroup;

use crate::audio_with_silent::client_frames;
use crate::hardware_buffer::{HardwareBuffer, Intent, rate_to_set};
use crate::workgroup::ScheduledUnit;
use workgroup::Group;

use crate::{
    AudioDeviceInfo, Counters, IoError, MonitorEndpoint, OutputConfig, OutputProblem,
    OutputSettings, backend_error, verify_setting, write_output,
};
use block2::RcBlock;
use coreaudio::audio_unit::{
    AudioUnit, Element, IOType, Scope,
    macos_helpers::{get_audio_device_ids, get_default_device_id},
};
use ndms_realtime::AudioEndpoint;
use objc2_audio_toolbox::{
    AURenderCallbackStruct, AudioUnitRenderActionFlags, kAudioOutputUnitProperty_CurrentDevice,
    kAudioOutputUnitProperty_EnableIO, kAudioUnitErr_FormatNotSupported,
    kAudioUnitProperty_SetRenderCallback, kAudioUnitProperty_StreamFormat,
};
use objc2_core_audio::{
    AudioObjectAddPropertyListenerBlock, AudioObjectGetPropertyData,
    AudioObjectGetPropertyDataSize, AudioObjectIsPropertySettable, AudioObjectPropertyAddress,
    AudioObjectRemovePropertyListenerBlock, AudioObjectSetPropertyData,
    kAudioDeviceProcessorOverload, kAudioDevicePropertyAvailableNominalSampleRates,
    kAudioDevicePropertyBufferFrameSize, kAudioDevicePropertyBufferFrameSizeRange,
    kAudioDevicePropertyDeviceIsAlive, kAudioDevicePropertyDeviceUID, kAudioDevicePropertyLatency,
    kAudioDevicePropertyNominalSampleRate, kAudioDevicePropertySafetyOffset,
    kAudioDevicePropertyStreamConfiguration, kAudioDevicePropertyTransportType,
    kAudioDeviceTransportTypeBluetooth, kAudioDeviceTransportTypeBluetoothLE,
    kAudioObjectPropertyElementMain, kAudioObjectPropertyName, kAudioObjectPropertyScopeGlobal,
    kAudioObjectPropertyScopeInput, kAudioObjectPropertyScopeOutput,
};
use objc2_core_audio_types::{
    AudioBuffer, AudioBufferList, AudioStreamBasicDescription, AudioTimeStamp, AudioTimeStampFlags,
    AudioValueRange, kAudioFormatFlagsNativeFloatPacked, kAudioFormatLinearPCM,
};
use objc2_core_foundation::{CFRetained, CFString};
use std::{
    cell::UnsafeCell,
    ffi::c_void,
    mem::{MaybeUninit, offset_of, size_of},
    ptr::{NonNull, null},
    slice,
    sync::{Arc, atomic::Ordering::Relaxed},
    thread,
    time::{Duration, Instant},
};

fn address(selector: u32, scope: u32) -> AudioObjectPropertyAddress {
    AudioObjectPropertyAddress {
        mSelector: selector,
        mScope: scope,
        mElement: kAudioObjectPropertyElementMain,
    }
}

unsafe fn property<T: Copy>(device: u32, selector: u32, scope: u32) -> Option<T> {
    unsafe { property_at(device, address(selector, scope)) }
}

unsafe fn property_at<T: Copy>(device: u32, mut address: AudioObjectPropertyAddress) -> Option<T> {
    let mut bytes = size_of::<T>() as u32;
    let mut value = MaybeUninit::<T>::uninit();
    // The caller selects the documented C type for each fixed-size property.
    let status = unsafe {
        AudioObjectGetPropertyData(
            device,
            NonNull::from(&mut address),
            0,
            null(),
            NonNull::from(&mut bytes),
            NonNull::from(&mut value).cast(),
        )
    };
    if status == 0 && bytes as usize == size_of::<T>() {
        Some(unsafe { value.assume_init() })
    } else {
        None
    }
}

pub(crate) fn string_property(device: u32, selector: u32) -> Option<String> {
    let raw =
        unsafe { property::<*mut CFString>(device, selector, kAudioObjectPropertyScopeGlobal) }?;
    // CoreAudio transfers a retained CFString for the device name and UID.
    let owned = unsafe { CFRetained::from_raw(NonNull::new(raw)?) };
    Some(owned.to_string())
}

impl AudioDeviceInfo {
    /// Read physical element names when the output picker changes, off the callback thread.
    pub fn output_channel_names(&self) -> Vec<String> {
        let Some(device) = device_ids()
            .unwrap_or_default()
            .into_iter()
            .find(|candidate| id(*candidate).as_ref() == Some(&self.id))
        else {
            return Vec::new();
        };
        (1..=self.output_channels.unwrap_or(0))
            .map(|channel| {
                let mut addr = address(
                    objc2_core_audio::kAudioObjectPropertyElementName,
                    kAudioObjectPropertyScopeOutput,
                );
                addr.mElement = u32::from(channel);
                // CoreAudio returns a retained CFString for the one-based output element.
                let name =
                    unsafe { property_at::<*mut CFString>(device, addr) }.and_then(NonNull::new);
                name.map(|ptr| unsafe { CFRetained::from_raw(ptr) }.to_string())
                    .unwrap_or_default()
            })
            .collect()
    }
}

pub(crate) fn is_alive(device: u32) -> bool {
    unsafe {
        property::<u32>(
            device,
            kAudioDevicePropertyDeviceIsAlive,
            kAudioObjectPropertyScopeGlobal,
        )
    }
    .is_some_and(|alive| alive != 0)
}

pub(crate) fn sample_rate(device: u32) -> Option<u32> {
    let rate = unsafe {
        property::<f64>(
            device,
            kAudioDevicePropertyNominalSampleRate,
            kAudioObjectPropertyScopeGlobal,
        )
    }?;
    (rate >= 1.0 && rate <= f64::from(u32::MAX) && rate.fract() == 0.0).then_some(rate as u32)
}

pub(crate) fn buffer_frames(device: u32) -> Option<u32> {
    unsafe {
        property::<u32>(
            device,
            kAudioDevicePropertyBufferFrameSize,
            kAudioObjectPropertyScopeGlobal,
        )
    }
    .filter(|frames| *frames != 0)
}

pub(crate) fn latency_frames(device: u32, scope: u32, buffer: Option<u32>) -> Option<u32> {
    let device_latency = unsafe { property::<u32>(device, kAudioDevicePropertyLatency, scope) }?;
    let safety = unsafe { property::<u32>(device, kAudioDevicePropertySafetyOffset, scope) }?;
    buffer?.checked_add(device_latency)?.checked_add(safety)
}

pub(crate) fn channels(device: u32, scope: u32) -> Option<u16> {
    let mut address = address(kAudioDevicePropertyStreamConfiguration, scope);
    let mut bytes = 0;
    let status = unsafe {
        AudioObjectGetPropertyDataSize(
            device,
            NonNull::from(&mut address),
            0,
            null(),
            NonNull::from(&mut bytes),
        )
    };
    if status != 0 {
        return None;
    }
    if bytes == 0 {
        return Some(0);
    }

    let capacity = bytes;
    let mut storage = vec![0u64; (bytes as usize).div_ceil(size_of::<u64>())];
    // CoreAudio writes a variable-length AudioBufferList with native alignment.
    let status = unsafe {
        AudioObjectGetPropertyData(
            device,
            NonNull::from(&mut address),
            0,
            null(),
            NonNull::from(&mut bytes),
            NonNull::new(storage.as_mut_ptr().cast())?,
        )
    };
    if status != 0 || bytes > capacity || (bytes as usize) < size_of::<u32>() {
        return None;
    }
    let list = storage.as_ptr().cast::<AudioBufferList>();
    let count = unsafe { (*list).mNumberBuffers as usize };
    let offset = offset_of!(AudioBufferList, mBuffers);
    let list_size = offset.checked_add(count.checked_mul(size_of::<AudioBuffer>())?)?;
    if list_size > bytes as usize {
        return None;
    }
    let data = unsafe {
        storage
            .as_ptr()
            .cast::<u8>()
            .add(offset)
            .cast::<AudioBuffer>()
    };
    unsafe { slice::from_raw_parts(data, count) }
        .iter()
        .try_fold(0u16, |sum, buffer| {
            sum.checked_add(u16::try_from(buffer.mNumberChannels).ok()?)
        })
}

pub(crate) fn id(device: u32) -> Option<String> {
    string_property(device, kAudioDevicePropertyDeviceUID).map(|uid| format!("coreaudio:{uid}"))
}

pub(crate) fn device_ids() -> Result<Vec<u32>, IoError> {
    get_audio_device_ids().map_err(|error| backend_error("enumeration", error))
}

pub(crate) fn enumerate() -> Result<Vec<AudioDeviceInfo>, IoError> {
    let default_output = get_default_device_id(false);
    let default_input = get_default_device_id(true);
    let mut result = Vec::new();
    for device in device_ids()? {
        let (Some(id), Some(name)) = (
            id(device),
            string_property(device, kAudioObjectPropertyName),
        ) else {
            continue;
        };
        result.push(AudioDeviceInfo {
            id,
            name,
            is_default_output: Some(device) == default_output,
            is_default_input: Some(device) == default_input,
            input_channels: channels(device, kAudioObjectPropertyScopeInput),
            output_channels: channels(device, kAudioObjectPropertyScopeOutput),
            sample_rate: sample_rate(device),
            buffer_frames: buffer_frames(device),
        });
    }
    result.sort_unstable_by(|a, b| a.id.cmp(&b.id));
    Ok(result)
}

fn is_bluetooth(device: u32) -> bool {
    let transport = unsafe {
        property::<u32>(
            device,
            kAudioDevicePropertyTransportType,
            kAudioObjectPropertyScopeGlobal,
        )
    };
    matches!(
        transport,
        Some(kAudioDeviceTransportTypeBluetooth | kAudioDeviceTransportTypeBluetoothLE)
    )
}

/// The lowest and highest rate of every range that the device offers.
fn available_rates(device: u32) -> Vec<[f64; 2]> {
    let mut address = address(
        kAudioDevicePropertyAvailableNominalSampleRates,
        kAudioObjectPropertyScopeGlobal,
    );
    let mut bytes = 0;
    let status = unsafe {
        AudioObjectGetPropertyDataSize(
            device,
            NonNull::from(&mut address),
            0,
            null(),
            NonNull::from(&mut bytes),
        )
    };
    if status != 0 {
        return Vec::new();
    }
    let empty = AudioValueRange {
        mMinimum: 0.0,
        mMaximum: 0.0,
    };
    let mut ranges = vec![empty; bytes as usize / size_of::<AudioValueRange>()];
    let Some(data) = ranges.first_mut().map(NonNull::from) else {
        return Vec::new();
    };
    let mut bytes = size_of_val(ranges.as_slice()) as u32;
    // CoreAudio fills whole ranges, at most as many as fit in `bytes`.
    let status = unsafe {
        AudioObjectGetPropertyData(
            device,
            NonNull::from(&mut address),
            0,
            null(),
            NonNull::from(&mut bytes),
            data.cast(),
        )
    };
    if status != 0 {
        return Vec::new();
    }
    ranges.truncate(bytes as usize / size_of::<AudioValueRange>());
    ranges
        .iter()
        .map(|range| [range.mMinimum, range.mMaximum])
        .collect()
}

/// Switch the device clock, and wait as long as Nota does (CoreAudioDevice_mac.h:54-67).
fn set_sample_rate(device: u32, rate: u32) {
    let mut addr = address(
        kAudioDevicePropertyNominalSampleRate,
        kAudioObjectPropertyScopeGlobal,
    );
    let status = unsafe {
        AudioObjectSetPropertyData(
            device,
            NonNull::from(&mut addr),
            0,
            null(),
            size_of::<f64>() as u32,
            NonNull::from(&f64::from(rate)).cast(),
        )
    };
    let deadline = Instant::now() + Duration::from_secs(1);
    while status == 0 && sample_rate(device) != Some(rate) && Instant::now() < deadline {
        thread::sleep(Duration::from_millis(10));
    }
}

fn check_buffer_frames(device: u32, requested: u32) -> Result<(), IoError> {
    let range = unsafe {
        property::<AudioValueRange>(
            device,
            kAudioDevicePropertyBufferFrameSizeRange,
            kAudioObjectPropertyScopeGlobal,
        )
    }
    .ok_or(IoError::UnknownSetting("buffer frame size range"))?;
    if !(range.mMinimum..=range.mMaximum).contains(&f64::from(requested)) {
        return Err(backend_error(
            "set buffer size",
            format!(
                "{requested} frames outside the device range {}–{}",
                range.mMinimum, range.mMaximum
            ),
        ));
    }
    let mut addr = address(
        kAudioDevicePropertyBufferFrameSize,
        kAudioObjectPropertyScopeGlobal,
    );
    let mut settable = 0;
    let status = unsafe {
        AudioObjectIsPropertySettable(
            device,
            NonNull::from(&mut addr),
            NonNull::from(&mut settable),
        )
    };
    if status != 0 || settable == 0 {
        return Err(backend_error(
            "set buffer size",
            "the device buffer size is read-only",
        ));
    }
    Ok(())
}

fn set_buffer_frames(device: u32, frames: u32) -> Result<(), IoError> {
    let mut addr = address(
        kAudioDevicePropertyBufferFrameSize,
        kAudioObjectPropertyScopeGlobal,
    );
    let status = unsafe {
        AudioObjectSetPropertyData(
            device,
            NonNull::from(&mut addr),
            0,
            null(),
            size_of::<u32>() as u32,
            NonNull::from(&frames).cast(),
        )
    };
    if status != 0 {
        return Err(backend_error(
            "set buffer size",
            format!("OSStatus {status}"),
        ));
    }
    // The HAL may publish a property change asynchronously.
    let deadline = Instant::now() + Duration::from_millis(100);
    loop {
        let result = verify_setting("buffer frames", Some(frames), buffer_frames(device));
        if result.is_ok() || Instant::now() >= deadline {
            return result;
        }
        thread::sleep(Duration::from_millis(2));
    }
}

pub(crate) struct Device {
    id: u32,
    nominal_rate: u32,
    rate_to_set: Option<u32>,
    buffer: HardwareBuffer,
}

impl Device {
    pub(crate) fn prepare(
        settings: &OutputSettings,
        buffer: Intent,
    ) -> Result<(Self, OutputConfig), IoError> {
        let device = match &settings.device_id {
            Some(selected) => {
                if selected
                    .strip_prefix("coreaudio:")
                    .is_none_or(str::is_empty)
                {
                    return Err(IoError::InvalidAudioDeviceId(selected.clone()));
                }
                device_ids()?
                    .into_iter()
                    .find(|candidate| id(*candidate).as_ref() == Some(selected))
                    .ok_or_else(|| IoError::AudioDeviceUnavailable(selected.clone()))?
            }
            None => get_default_device_id(false).ok_or(IoError::NoDefaultOutput)?,
        };
        let device_id = id(device).ok_or(IoError::UnknownSetting("device ID"))?;
        let device_name = string_property(device, kAudioObjectPropertyName)
            .ok_or(IoError::UnknownSetting("device name"))?;
        let channels = channels(device, kAudioObjectPropertyScopeOutput)
            .ok_or(IoError::UnknownSetting("output channel count"))?;
        let (pair, cue_pair) = settings.stream_pairs(channels)?;
        // Request the client format on the output AudioUnit. Keep the device's
        // nominal clock for invalidation and scheduling.
        let nominal_rate = sample_rate(device).ok_or(IoError::UnknownSetting("sample rate"))?;
        let sample_rate = settings.sample_rate.unwrap_or(nominal_rate);
        let rate_to_set = rate_to_set(
            settings.sample_rate,
            nominal_rate,
            || is_bluetooth(device),
            || available_rates(device),
        );
        let current = buffer_frames(device);
        let buffer = HardwareBuffer::prepare(buffer, settings.buffer_frames, current, |frames| {
            check_buffer_frames(device, frames)
        })?;
        let prepared_frames = buffer.prepared_frames(current);
        // The device can keep its rate or take the new one, so prepare for the longer callback.
        let callback_frames = client_frames(prepared_frames, nominal_rate, sample_rate)
            .max(prepared_frames.filter(|_| rate_to_set.is_some()));

        Ok((
            Self {
                id: device,
                nominal_rate,
                rate_to_set,
                buffer,
            },
            OutputConfig {
                device_id,
                device_name,
                sample_rate,
                channels,
                pair,
                cue_pair,
                buffer_frames: callback_frames,
                latency_frames: client_frames(
                    latency_frames(device, kAudioObjectPropertyScopeOutput, prepared_frames),
                    nominal_rate,
                    sample_rate,
                ),
                sample_format: "f32".into(),
            },
        ))
    }

    pub(crate) fn validate_prepared(&self, config: &OutputConfig) -> Result<(), IoError> {
        if !is_alive(self.id) || id(self.id).as_ref() != Some(&config.device_id) {
            return Err(IoError::AudioDeviceUnavailable(config.device_id.clone()));
        }
        verify_setting("sample rate", Some(self.nominal_rate), sample_rate(self.id))?;
        verify_setting(
            "output channel count",
            Some(u32::from(config.channels)),
            channels(self.id, kAudioObjectPropertyScopeOutput).map(u32::from),
        )?;
        self.buffer.verify_unchanged(buffer_frames(self.id))
    }

    pub(crate) fn start(
        mut self,
        config: OutputConfig,
        endpoint: AudioEndpoint,
        counters: Arc<Counters>,
        monitor: MonitorEndpoint,
    ) -> Result<(Stream, OutputConfig), IoError> {
        let device = self.id;
        if let Some(rate) = self.rate_to_set {
            set_sample_rate(device, rate);
            self.nominal_rate =
                sample_rate(device).ok_or(IoError::UnknownSetting("sample rate"))?;
            // A new clock can come with a new buffer size.
            self.buffer.device_changed(buffer_frames(device));
        }
        self.buffer.start(
            || buffer_frames(device),
            |frames| set_buffer_frames(device, frames),
            |exact| self.start_stream(config, endpoint, counters, monitor, exact),
        )
    }

    fn start_stream(
        self,
        mut config: OutputConfig,
        endpoint: AudioEndpoint,
        counters: Arc<Counters>,
        monitor: MonitorEndpoint,
        exact_buffer: Option<u32>,
    ) -> Result<(Stream, OutputConfig), IoError> {
        let overload = XrunListener::new(self.id, counters.clone());
        let workgroup = endpoint.device_workgroup();
        let mut stream = Stream {
            output: ScheduledUnit::new(
                AudioUnit::new_uninitialized(IOType::HalOutput)
                    .map_err(|error| backend_error("HAL output unit creation", error))?,
            ),
            _overload: overload,
            callback: Box::new(UnsafeCell::new(Callback {
                endpoint,
                config: config.clone(),
                counters,
                monitor,
            })),
            device: self.id,
            expected_rate: self.nominal_rate,
            expected_channels: config.channels,
            expected_frames: None,
        };
        let unit = &mut stream.output.unit;
        unit.set_property(
            kAudioOutputUnitProperty_EnableIO,
            Scope::Input,
            Element::Input,
            Some(&0u32),
        )
        .map_err(|error| backend_error("disable input", error))?;
        unit.set_property(
            kAudioOutputUnitProperty_CurrentDevice,
            Scope::Global,
            Element::Output,
            Some(&self.id),
        )
        .map_err(|error| backend_error("select output", error))?;

        let frame_bytes = u32::from(config.channels) * size_of::<f32>() as u32;
        let format = AudioStreamBasicDescription {
            mSampleRate: f64::from(config.sample_rate),
            mFormatID: kAudioFormatLinearPCM,
            mFormatFlags: kAudioFormatFlagsNativeFloatPacked,
            mBytesPerPacket: frame_bytes,
            mFramesPerPacket: 1,
            mBytesPerFrame: frame_bytes,
            mChannelsPerFrame: u32::from(config.channels),
            mBitsPerChannel: 32,
            mReserved: 0,
        };
        unit.set_property(
            kAudioUnitProperty_StreamFormat,
            Scope::Input,
            Element::Output,
            Some(&format),
        )
        .map_err(|error| backend_error("configure output", error))?;
        let render = AURenderCallbackStruct {
            inputProc: Some(render_callback),
            inputProcRefCon: stream.callback.get().cast(),
        };
        unit.set_property(
            kAudioUnitProperty_SetRenderCallback,
            Scope::Input,
            Element::Output,
            Some(&render),
        )
        .map_err(|error| backend_error("install output callback", error))?;
        unit.initialize()
            .map_err(|error| backend_error("initialize output", error))?;
        let actual = unit
            .output_stream_format()
            .map_err(|error| backend_error("read output format", error))?;
        if actual.sample_rate != format.mSampleRate || actual.channels != format.mChannelsPerFrame {
            return Err(IoError::UnsupportedOutputConfig);
        }
        let hardware_frames = buffer_frames(self.id);
        verify_setting("buffer frames", exact_buffer, hardware_frames)?;
        config.buffer_frames =
            client_frames(hardware_frames, self.nominal_rate, config.sample_rate);
        config.latency_frames = client_frames(
            latency_frames(self.id, kAudioObjectPropertyScopeOutput, hardware_frames),
            self.nominal_rate,
            config.sample_rate,
        );
        if stream.problem().is_some() {
            return Err(IoError::AudioDeviceUnavailable(config.device_id));
        }
        stream.output.start(
            workgroup,
            |unit| {
                unit.start()
                    .map_err(|error| backend_error("start output", error))
            },
            || Group::acquire(self.id, hardware_frames, self.nominal_rate),
        )?;
        stream.expected_frames = hardware_frames;
        Ok((stream, config))
    }
}

pub(crate) struct Stream {
    // Dropping the unit stops and disposes CoreAudio before the callback storage is freed.
    output: ScheduledUnit<AudioUnit, Group>,
    _overload: Option<XrunListener>,
    callback: Box<UnsafeCell<Callback>>,
    device: u32,
    expected_rate: u32,
    expected_channels: u16,
    expected_frames: Option<u32>,
}

impl Stream {
    pub(crate) fn supports_au_workgroup(&self) -> bool {
        self.output.has_workgroup()
    }

    pub(crate) fn problem(&self) -> Option<OutputProblem> {
        if !is_alive(self.device) {
            return Some(OutputProblem::DeviceUnavailable);
        }
        if sample_rate(self.device) != Some(self.expected_rate)
            || channels(self.device, kAudioObjectPropertyScopeOutput)
                != Some(self.expected_channels)
            || (self.output.has_workgroup() && buffer_frames(self.device) != self.expected_frames)
        {
            return Some(OutputProblem::StreamInvalidated);
        }
        None
    }
}

type XrunBlock = RcBlock<dyn Fn(u32, NonNull<AudioObjectPropertyAddress>)>;

struct XrunListener {
    device: u32,
    block: XrunBlock,
}

// This specific block captures only Arc<Counters>, whose state is atomic. CoreAudio retains
// its own block reference and can deliver an in-flight notification during stream teardown.
unsafe impl Send for XrunListener {}

impl XrunListener {
    fn new(device: u32, counters: Arc<Counters>) -> Option<Self> {
        let mut property = address(
            kAudioDeviceProcessorOverload,
            kAudioObjectPropertyScopeGlobal,
        );
        let block: XrunBlock = RcBlock::new(
            move |count, properties: NonNull<AudioObjectPropertyAddress>| {
                // CoreAudio provides this array for the duration of the notification.
                let properties =
                    unsafe { slice::from_raw_parts(properties.as_ptr(), count as usize) };
                if properties
                    .iter()
                    .any(|property| property.mSelector == kAudioDeviceProcessorOverload)
                {
                    counters.notify_xrun();
                }
            },
        );
        let result = unsafe {
            AudioObjectAddPropertyListenerBlock(
                device,
                NonNull::from(&mut property),
                None,
                RcBlock::as_ptr(&block),
            )
        };
        (result == 0).then(|| Self { device, block })
    }
}

impl Drop for XrunListener {
    fn drop(&mut self) {
        let mut property = address(
            kAudioDeviceProcessorOverload,
            kAudioObjectPropertyScopeGlobal,
        );
        unsafe {
            AudioObjectRemovePropertyListenerBlock(
                self.device,
                NonNull::from(&mut property),
                None,
                RcBlock::as_ptr(&self.block),
            );
        }
    }
}

struct Callback {
    endpoint: AudioEndpoint,
    config: OutputConfig,
    counters: Arc<Counters>,
    monitor: MonitorEndpoint,
}

unsafe extern "C-unwind" fn render_callback(
    context: NonNull<c_void>,
    _flags: NonNull<AudioUnitRenderActionFlags>,
    time: NonNull<AudioTimeStamp>,
    _bus: u32,
    frames: u32,
    buffers: *mut AudioBufferList,
) -> i32 {
    // This output-only AudioUnit serializes calls to its interleaved render callback.
    let context = unsafe { &mut *context.cast::<Callback>().as_ptr() };
    if frames == 0 {
        return 0;
    }
    let channels = usize::from(context.config.channels);
    let Some(samples) = (frames as usize).checked_mul(channels) else {
        return kAudioUnitErr_FormatNotSupported;
    };
    if buffers.is_null() || unsafe { (*buffers).mNumberBuffers } != 1 {
        context
            .counters
            .invalidate(OutputProblem::StreamInvalidated);
        return kAudioUnitErr_FormatNotSupported;
    }
    let buffer = unsafe { &(*buffers).mBuffers[0] };
    if buffer.mNumberChannels as usize != channels
        || buffer.mDataByteSize as usize != samples.saturating_mul(size_of::<f32>())
        || buffer.mData.is_null()
        || !buffer.mData.cast::<f32>().is_aligned()
    {
        context
            .counters
            .invalidate(OutputProblem::StreamInvalidated);
        return kAudioUnitErr_FormatNotSupported;
    }
    let output = unsafe { slice::from_raw_parts_mut(buffer.mData.cast::<f32>(), samples) };
    let timestamp = unsafe { time.as_ref() };
    let host = if timestamp
        .mFlags
        .contains(AudioTimeStampFlags::HostTimeValid)
    {
        timestamp.mHostTime
    } else {
        0
    };
    context.counters.callback_host_time.store(host, Relaxed);
    write_output(
        &mut context.endpoint,
        output,
        &context.config,
        &context.counters,
        &mut context.monitor,
        |sample| sample,
    );
    0
}
