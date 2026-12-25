// SPDX-License-Identifier: AGPL-3.0-only

use super::capture::{Capture, State};
use super::{Input, InputConfig, InputDevice, InputMonitor, InputProblem, InputRoute, InputStatus};
use crate::core_audio::{
    buffer_frames, channels, device_ids, id, is_alive, latency_frames, sample_rate, string_property,
};
use crate::{IoError, backend_error};
use coreaudio::audio_unit::{AudioUnit, Element, IOType, Scope};
use objc2_audio_toolbox::{
    AURenderCallbackStruct, AudioUnit as NativeAudioUnit, AudioUnitRender,
    AudioUnitRenderActionFlags, kAudioComponentErr_NotPermitted,
    kAudioOutputUnitProperty_CurrentDevice, kAudioOutputUnitProperty_EnableIO,
    kAudioOutputUnitProperty_SetInputCallback, kAudioUnitErr_FormatNotSupported,
    kAudioUnitErr_TooManyFramesToProcess, kAudioUnitErr_Unauthorized,
    kAudioUnitProperty_MaximumFramesPerSlice, kAudioUnitProperty_StreamFormat,
};
use objc2_core_audio::{kAudioObjectPropertyName, kAudioObjectPropertyScopeInput};
use objc2_core_audio_types::{
    AudioBuffer, AudioBufferList, AudioStreamBasicDescription, AudioTimeStamp, AudioTimeStampFlags,
    kAudioFormatFlagsNativeFloatPacked, kAudioFormatLinearPCM,
};
use std::{
    cell::UnsafeCell,
    ffi::c_void,
    ptr::NonNull,
    sync::Arc,
    time::{Duration, Instant},
};

pub(super) fn select(device_id: &str) -> Result<InputDevice, IoError> {
    if device_id
        .strip_prefix("coreaudio:")
        .is_none_or(str::is_empty)
    {
        return Err(IoError::InvalidAudioDeviceId(device_id.to_owned()));
    }
    let native_id = device_ids()?
        .into_iter()
        .find(|device| id(*device).as_deref() == Some(device_id))
        .ok_or_else(|| IoError::AudioDeviceUnavailable(device_id.to_owned()))?;
    let channels = channels(native_id, kAudioObjectPropertyScopeInput)
        .ok_or(IoError::UnknownSetting("input channel count"))?;
    if channels == 0 {
        return Err(IoError::NoInputChannels);
    }
    let buffer_frames = buffer_frames(native_id);
    Ok(InputDevice {
        config: InputConfig {
            device_id: device_id.to_owned(),
            device_name: string_property(native_id, kAudioObjectPropertyName)
                .ok_or(IoError::UnknownSetting("device name"))?,
            sample_rate: sample_rate(native_id)
                .ok_or(IoError::UnknownSetting("input sample rate"))?,
            channels,
            buffer_frames,
            latency_frames: latency_frames(
                native_id,
                kAudioObjectPropertyScopeInput,
                buffer_frames,
            ),
        },
        native_id,
    })
}

fn input_error(operation: &'static str, error: coreaudio::Error) -> IoError {
    let status = error.as_os_status();
    if status == kAudioUnitErr_Unauthorized || status == kAudioComponentErr_NotPermitted {
        IoError::InputPermissionDenied
    } else {
        backend_error(operation, error)
    }
}

pub(super) fn start(
    device: InputDevice,
    generation: u64,
    start_frame: u64,
    routes: Vec<InputRoute>,
    monitor: Option<InputMonitor>,
) -> Result<Input, IoError> {
    use objc2_av_foundation::{AVAuthorizationStatus, AVCaptureDevice, AVMediaTypeAudio};
    let media = unsafe { AVMediaTypeAudio }.ok_or(IoError::InputUnsupported)?;
    if unsafe { AVCaptureDevice::authorizationStatusForMediaType(media) }
        != AVAuthorizationStatus::Authorized
    {
        return Err(IoError::InputPermissionDenied);
    }
    let config = &device.config;
    let capture = Capture::new(config.channels, generation, start_frame, routes, monitor)?;
    let native_id = device.native_id;
    if !is_alive(native_id) || id(native_id).as_deref() != Some(&config.device_id) {
        return Err(IoError::AudioDeviceUnavailable(config.device_id.clone()));
    }
    if sample_rate(native_id) != Some(config.sample_rate)
        || channels(native_id, kAudioObjectPropertyScopeInput) != Some(config.channels)
    {
        return Err(IoError::InputConfigurationChanged);
    }

    let mut unit = AudioUnit::new_uninitialized(IOType::HalOutput)
        .map_err(|error| input_error("create input unit", error))?;
    unit.set_property(
        kAudioOutputUnitProperty_EnableIO,
        Scope::Input,
        Element::Input,
        Some(&1u32),
    )
    .map_err(|error| input_error("enable audio input", error))?;
    unit.set_property(
        kAudioOutputUnitProperty_EnableIO,
        Scope::Output,
        Element::Output,
        Some(&0u32),
    )
    .map_err(|error| input_error("disable output on input unit", error))?;
    unit.set_property(
        kAudioOutputUnitProperty_CurrentDevice,
        Scope::Global,
        Element::Output,
        Some(&native_id),
    )
    .map_err(|error| input_error("select input device", error))?;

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
        Scope::Output,
        Element::Input,
        Some(&format),
    )
    .map_err(|error| input_error("configure input format", error))?;

    let max_frames = unit
        .get_property::<u32>(
            kAudioUnitProperty_MaximumFramesPerSlice,
            Scope::Global,
            Element::Output,
        )
        .map_err(|error| input_error("read input buffer capacity", error))?
        .max(buffer_frames(native_id).unwrap_or(0));
    let capacity = (max_frames as usize)
        .checked_mul(usize::from(config.channels))
        .filter(|samples| (1..=4_194_304).contains(samples))
        .ok_or(IoError::InputBufferSize)?;
    let state = Arc::clone(&capture.state);
    if let Some(latency) = config.latency_frames {
        state
            .latency_frames
            .store(latency, std::sync::atomic::Ordering::Relaxed);
    }
    let callback = Box::new(UnsafeCell::new(Callback {
        native: *unit.as_ref(),
        capture,
        data: vec![0.0; capacity].into_boxed_slice(),
        channels: config.channels,
    }));
    let mut stream = Stream {
        unit,
        callback,
        state,
        device,
        started: Instant::now(),
    };
    let callback = AURenderCallbackStruct {
        inputProc: Some(input_callback),
        inputProcRefCon: stream.callback.get().cast(),
    };
    stream
        .unit
        .set_property(
            kAudioOutputUnitProperty_SetInputCallback,
            Scope::Global,
            Element::Output,
            Some(&callback),
        )
        .map_err(|error| input_error("install input callback", error))?;
    stream
        .unit
        .initialize()
        .map_err(|error| input_error("initialize input", error))?;
    let actual = stream
        .unit
        .input_stream_format()
        .map_err(|error| input_error("read negotiated input format", error))?;
    if actual.sample_rate != format.mSampleRate
        || actual.channels != format.mChannelsPerFrame
        || actual.sample_format != coreaudio::audio_unit::SampleFormat::F32
    {
        return Err(IoError::InputConfigurationChanged);
    }
    stream
        .unit
        .start()
        .map_err(|error| input_error("start audio input", error))?;
    stream.started = Instant::now();
    Ok(Input { stream })
}

pub(super) struct Stream {
    // Dispose the HAL before freeing the callback context it references.
    unit: AudioUnit,
    callback: Box<UnsafeCell<Callback>>,
    state: Arc<State>,
    device: InputDevice,
    started: Instant,
}

impl Stream {
    pub(super) fn status(&self) -> InputStatus {
        let native_id = self.device.native_id;
        let config = &self.device.config;
        if !self.state.failed() {
            if !is_alive(native_id) {
                self.state.fail(InputProblem::DeviceUnavailable);
            } else if sample_rate(native_id) != Some(config.sample_rate)
                || channels(native_id, kAudioObjectPropertyScopeInput) != Some(config.channels)
            {
                self.state.fail(InputProblem::StreamInvalidated);
            } else if self.started.elapsed() >= Duration::from_secs(3)
                && self.state.status().callbacks == 0
            {
                self.state.fail(InputProblem::StartupTimeout);
            }
        }
        self.state.status()
    }

    pub(super) fn stop(mut self) -> Result<InputStatus, IoError> {
        let stopped = self.unit.stop();
        let state = Arc::clone(&self.state);
        let disconnected = !is_alive(self.device.native_id);
        if disconnected {
            state.fail(InputProblem::DeviceUnavailable);
        }
        drop(self);
        if !disconnected {
            stopped.map_err(|error| input_error("stop audio input", error))?;
        }
        Ok(state.status())
    }
}

struct Callback {
    native: NativeAudioUnit,
    capture: Capture,
    data: Box<[f32]>,
    channels: u16,
}

// The AudioUnit invokes this context serially and owns all calls while the stream is open.
unsafe impl Send for Callback {}

unsafe extern "C-unwind" fn input_callback(
    context: NonNull<c_void>,
    flags: NonNull<AudioUnitRenderActionFlags>,
    timestamp: NonNull<AudioTimeStamp>,
    bus: u32,
    frames: u32,
    _buffers: *mut AudioBufferList,
) -> i32 {
    let callback = unsafe { &mut *context.cast::<Callback>().as_ptr() };
    if frames == 0 || callback.capture.state.failed() {
        return 0;
    }
    let time = unsafe { timestamp.as_ref() };
    let sample_time = time.mSampleTime;
    let device_frame = (time.mFlags.contains(AudioTimeStampFlags::SampleTimeValid)
        && sample_time.abs() <= 9_007_199_254_740_992.0
        && sample_time.fract() == 0.0)
        .then_some(sample_time as i64);
    let host_time = time
        .mFlags
        .contains(AudioTimeStampFlags::HostTimeValid)
        .then_some(time.mHostTime);
    let result = render(
        callback.native,
        flags,
        timestamp,
        bus,
        frames,
        callback.channels,
        &mut callback.data,
    );
    callback
        .capture
        .process(device_frame, host_time, frames as usize, result);
    result.map_or_else(|status| status, |_| 0)
}

fn render(
    native: NativeAudioUnit,
    flags: NonNull<AudioUnitRenderActionFlags>,
    timestamp: NonNull<AudioTimeStamp>,
    bus: u32,
    frames: u32,
    channels: u16,
    data: &mut [f32],
) -> Result<&[f32], i32> {
    let count = (frames as usize)
        .checked_mul(usize::from(channels))
        .filter(|count| *count <= data.len())
        .ok_or(kAudioUnitErr_TooManyFramesToProcess)?;
    let bytes = (count * size_of::<f32>()) as u32;
    let mut buffers = AudioBufferList {
        mNumberBuffers: 1,
        mBuffers: [AudioBuffer {
            mNumberChannels: u32::from(channels),
            mDataByteSize: bytes,
            mData: data.as_mut_ptr().cast(),
        }],
    };
    let status = unsafe {
        AudioUnitRender(
            native,
            flags.as_ptr(),
            timestamp,
            bus,
            frames,
            NonNull::from(&mut buffers),
        )
    };
    if status != 0 {
        return Err(status);
    }
    let buffer = &buffers.mBuffers[0];
    if buffers.mNumberBuffers != 1
        || buffer.mDataByteSize != bytes
        || buffer.mNumberChannels != u32::from(channels)
        || buffer.mData != data.as_mut_ptr().cast()
    {
        return Err(kAudioUnitErr_FormatNotSupported);
    }
    Ok(&data[..count])
}

pub(super) fn request_permission(callback: impl FnOnce(Result<(), IoError>) + Send + 'static) {
    use block2::RcBlock;
    use objc2::runtime::Bool;
    use objc2_av_foundation::{AVAuthorizationStatus, AVCaptureDevice, AVMediaTypeAudio};
    use objc2_foundation::{NSBundle, NSString};
    use std::sync::Mutex;

    let Some(media) = (unsafe { AVMediaTypeAudio }) else {
        callback(Err(IoError::InputUnsupported));
        return;
    };
    match unsafe { AVCaptureDevice::authorizationStatusForMediaType(media) } {
        AVAuthorizationStatus::Authorized => callback(Ok(())),
        AVAuthorizationStatus::NotDetermined => {
            let key = NSString::from_str("NSMicrophoneUsageDescription");
            let description = NSBundle::mainBundle()
                .objectForInfoDictionaryKey(&key)
                .and_then(|value| value.downcast::<NSString>().ok());
            if description.is_none_or(|text| text.to_string().trim().is_empty()) {
                callback(Err(IoError::InputUsageDescriptionMissing));
                return;
            }
            let callback = Mutex::new(Some(callback));
            let completion = RcBlock::new(move |granted: Bool| {
                if let Ok(mut callback) = callback.lock()
                    && let Some(callback) = callback.take()
                {
                    callback(
                        granted
                            .as_bool()
                            .then_some(())
                            .ok_or(IoError::InputPermissionDenied),
                    );
                }
            });
            unsafe {
                AVCaptureDevice::requestAccessForMediaType_completionHandler(media, &completion)
            };
        }
        _ => callback(Err(IoError::InputPermissionDenied)),
    }
}
