// SPDX-License-Identifier: AGPL-3.0-only

#![allow(non_snake_case, non_upper_case_globals)]

use std::{
    ffi::{c_char, c_void},
    ptr,
    sync::atomic::{AtomicI32, AtomicU64, Ordering},
};
use vst3::{
    Class, ComRef, ComWrapper,
    Steinberg::{Vst::*, *},
    uid,
};

#[cfg(all(feature = "editor", target_os = "macos"))]
mod editor;

#[cfg(all(feature = "editor", any(target_os = "linux", target_os = "windows")))]
mod portable_editor;

#[cfg(all(feature = "editor", any(target_os = "linux", target_os = "windows")))]
type ControllerGain = std::sync::Arc<AtomicU64>;
#[cfg(not(all(feature = "editor", any(target_os = "linux", target_os = "windows"))))]
type ControllerGain = AtomicU64;

const INSTRUMENT: bool = cfg!(feature = "instrument");
const SIDECHAIN: bool = cfg!(feature = "sidechain") && !INSTRUMENT;
const KEY_CHANNELS: i32 = if cfg!(feature = "mono") { 1 } else { 2 };
const KEY_LAYOUT: SpeakerArrangement = if KEY_CHANNELS == 1 {
    SpeakerArr::kMono
} else {
    SpeakerArr::kStereo
};
const CLASS_ID: TUID = if INSTRUMENT {
    uid(0x4e444d53, 0x54455354, 0x4e4f5445, 0x56335431)
} else {
    uid(0x4e444d53, 0x54455354, 0x4741494e, 0x56335431)
};
const NAME: &str = if INSTRUMENT {
    "NDMS VST3 Note"
} else {
    "NDMS VST3 Gain"
};
const DEFAULT_GAIN: f64 = 0.5;
const AUDIO: i32 = MediaTypes_::kAudio as i32;
const EVENT: i32 = MediaTypes_::kEvent as i32;
const INPUT: i32 = BusDirections_::kInput as i32;

unsafe fn echo_process_context(
    data: &ProcessData,
    output: &mut AudioBusBuffers,
    prepared_rate: u64,
) -> tresult {
    let Some(context) = (unsafe { data.processContext.as_ref() }) else {
        return kInvalidArgument;
    };
    let fields = [
        [data.numSamples as f32, context.sampleRate as f32],
        [
            context.projectTimeSamples as f32,
            context.continousTimeSamples as f32,
        ],
        [context.tempo as f32, context.projectTimeMusic as f32],
        [
            context.timeSigNumerator as f32,
            context.timeSigDenominator as f32,
        ],
        [context.barPositionMusic as f32, context.state as f32],
        [context.cycleStartMusic as f32, context.cycleEndMusic as f32],
        [
            (prepared_rate >> 48) as u16 as f32,
            (prepared_rate >> 32) as u16 as f32,
        ],
        [
            (prepared_rate >> 16) as u16 as f32,
            prepared_rate as u16 as f32,
        ],
    ];
    let channels = unsafe { output.__field0.channelBuffers32 };
    for frame in 0..data.numSamples as usize {
        let [left, right] = fields.get(frame).copied().unwrap_or_default();
        unsafe {
            *(*channels).add(frame) = left;
            *(*channels.add(1)).add(frame) = right;
        }
    }
    output.silenceFlags = 0;
    kResultOk
}

fn ascii(output: &mut [c_char], value: &str) {
    for (to, from) in output.iter_mut().zip(value.bytes().chain([0])) {
        *to = from as c_char;
    }
}

fn utf16(output: &mut [TChar], value: &str) {
    for (to, from) in output.iter_mut().zip(value.encode_utf16().chain([0])) {
        *to = from as TChar;
    }
}

struct Gain {
    processor_gain: AtomicU64,
    controller_gain: ControllerGain,
    mode: AtomicI32,
    prepared_rate: AtomicU64,
    #[cfg(feature = "mode")]
    delay: [[std::sync::atomic::AtomicU32; 2]; 16],
    #[cfg(feature = "mode")]
    cursor: std::sync::atomic::AtomicUsize,
    key: AtomicI32,
    aux_active: std::sync::atomic::AtomicBool,
    #[cfg(all(feature = "editor", target_os = "macos"))]
    editor: editor::Controller,
    #[cfg(all(feature = "editor", any(target_os = "linux", target_os = "windows")))]
    editor: portable_editor::Controller,
}

impl Gain {
    fn new() -> Self {
        Self {
            processor_gain: AtomicU64::new(DEFAULT_GAIN.to_bits()),
            controller_gain: ControllerGain::new(DEFAULT_GAIN.to_bits().into()),
            mode: AtomicI32::new(ProcessModes_::kRealtime as i32),
            prepared_rate: AtomicU64::new(0),
            #[cfg(feature = "mode")]
            delay: Default::default(),
            #[cfg(feature = "mode")]
            cursor: Default::default(),
            key: AtomicI32::new(-1),
            aux_active: Default::default(),
            #[cfg(all(feature = "editor", target_os = "macos"))]
            editor: editor::Controller::default(),
            #[cfg(all(feature = "editor", any(target_os = "linux", target_os = "windows")))]
            editor: portable_editor::Controller::default(),
        }
    }

    unsafe fn read_gain(&self, state: *mut IBStream) -> tresult {
        let Some(stream) = (unsafe { ComRef::from_raw(state) }) else {
            return kInvalidArgument;
        };
        let mut buffer = [0; 8];
        let mut count = 0;
        if unsafe { stream.read(buffer.as_mut_ptr().cast(), 8, &mut count) } != kResultOk
            || count != 8
        {
            return kResultFalse;
        }
        let gain = f64::from_le_bytes(buffer);
        if !(0.0..=1.0).contains(&gain) {
            return kInvalidArgument;
        }
        self.processor_gain.store(gain.to_bits(), Ordering::Relaxed);
        self.controller_gain
            .store(gain.to_bits(), Ordering::Relaxed);
        kResultOk
    }
}

impl Class for Gain {
    type Interfaces = (IComponent, IAudioProcessor, IEditController);
}

impl IPluginBaseTrait for Gain {
    unsafe fn initialize(&self, _: *mut FUnknown) -> tresult {
        kResultOk
    }
    unsafe fn terminate(&self) -> tresult {
        kResultOk
    }
}

impl IComponentTrait for Gain {
    unsafe fn getControllerClassId(&self, _: *mut TUID) -> tresult {
        kResultFalse
    }
    unsafe fn setIoMode(&self, _: IoMode) -> tresult {
        kResultOk
    }

    unsafe fn getBusCount(&self, kind: MediaType, direction: BusDirection) -> i32 {
        if SIDECHAIN && kind == AUDIO && direction == INPUT {
            return 2;
        }
        i32::from(if INSTRUMENT {
            (kind == AUDIO && direction != INPUT) || (kind == EVENT && direction == INPUT)
        } else {
            kind == AUDIO
        })
    }

    unsafe fn getBusInfo(
        &self,
        kind: MediaType,
        direction: BusDirection,
        index: i32,
        info: *mut BusInfo,
    ) -> tresult {
        if !(0..unsafe { self.getBusCount(kind, direction) }).contains(&index) || info.is_null() {
            return kInvalidArgument;
        }
        let info = unsafe { &mut *info };
        info.mediaType = kind;
        info.direction = direction;
        if index == 1 {
            info.channelCount = KEY_CHANNELS;
            info.busType = BusTypes_::kAux as i32;
            info.flags = 0;
            utf16(&mut info.name, "Key");
            return kResultOk;
        }
        info.channelCount = if kind == EVENT { 16 } else { 2 };
        info.busType = BusTypes_::kMain as i32;
        info.flags = BusInfo_::BusFlags_::kDefaultActive as _;
        utf16(
            &mut info.name,
            if kind == EVENT { "MIDI" } else { "Stereo" },
        );
        kResultOk
    }

    unsafe fn getRoutingInfo(&self, _: *mut RoutingInfo, _: *mut RoutingInfo) -> tresult {
        kNotImplemented
    }
    unsafe fn activateBus(
        &self,
        kind: MediaType,
        direction: BusDirection,
        index: i32,
        state: TBool,
    ) -> tresult {
        if kind == AUDIO && direction == INPUT && index == 1 {
            self.aux_active.store(state != 0, Ordering::Relaxed);
        }
        kResultOk
    }
    unsafe fn setActive(&self, _: TBool) -> tresult {
        kResultOk
    }

    unsafe fn setState(&self, state: *mut IBStream) -> tresult {
        unsafe { self.read_gain(state) }
    }

    unsafe fn getState(&self, state: *mut IBStream) -> tresult {
        let Some(stream) = (unsafe { ComRef::from_raw(state) }) else {
            return kInvalidArgument;
        };
        let mut bytes = self.processor_gain.load(Ordering::Relaxed).to_le_bytes();
        let mut written = 0;
        let result = unsafe { stream.write(bytes.as_mut_ptr().cast(), 8, &mut written) };
        if result == kResultOk && written == 8 {
            kResultOk
        } else {
            kResultFalse
        }
    }
}

impl IAudioProcessorTrait for Gain {
    unsafe fn setBusArrangements(
        &self,
        input: *mut SpeakerArrangement,
        inputs: i32,
        output: *mut SpeakerArrangement,
        outputs: i32,
    ) -> tresult {
        if inputs != unsafe { self.getBusCount(AUDIO, INPUT) } || outputs != 1 || output.is_null() {
            return kResultFalse;
        }
        if unsafe {
            *output == SpeakerArr::kStereo
                && (!SIDECHAIN || (!input.is_null() && *input.add(1) == KEY_LAYOUT))
                && (INSTRUMENT || (!input.is_null() && *input == SpeakerArr::kStereo))
        } {
            kResultOk
        } else {
            kResultFalse
        }
    }
    unsafe fn getBusArrangement(
        &self,
        direction: BusDirection,
        index: i32,
        layout: *mut SpeakerArrangement,
    ) -> tresult {
        if !(0..unsafe { self.getBusCount(AUDIO, direction) }).contains(&index) || layout.is_null()
        {
            return kInvalidArgument;
        }
        unsafe {
            *layout = if index == 1 {
                KEY_LAYOUT
            } else {
                SpeakerArr::kStereo
            }
        };
        kResultOk
    }
    unsafe fn canProcessSampleSize(&self, size: i32) -> tresult {
        if size == SymbolicSampleSizes_::kSample32 as i32 {
            kResultOk
        } else {
            kResultFalse
        }
    }
    unsafe fn getLatencySamples(&self) -> u32 {
        #[cfg(feature = "mode")]
        if self.mode.load(Ordering::Relaxed) == ProcessModes_::kOffline as i32 {
            return self.delay.len() as u32;
        }
        0
    }
    unsafe fn getTailSamples(&self) -> u32 {
        0
    }
    unsafe fn setupProcessing(&self, setup: *mut ProcessSetup) -> tresult {
        let Some(setup) = (unsafe { setup.as_ref() }) else {
            return kInvalidArgument;
        };
        self.mode.store(setup.processMode, Ordering::Relaxed);
        self.prepared_rate
            .store(setup.sampleRate.to_bits(), Ordering::Relaxed);
        kResultOk
    }
    unsafe fn setProcessing(&self, state: TBool) -> tresult {
        if state == 0 {
            self.key.store(-1, Ordering::Relaxed);
            #[cfg(feature = "mode")]
            for sample in self.delay.iter().flatten() {
                sample.store(0, Ordering::Relaxed);
            }
        }
        kResultOk
    }

    unsafe fn process(&self, data: *mut ProcessData) -> tresult {
        let Some(data) = (unsafe { data.as_mut() }) else {
            return kInvalidArgument;
        };
        if data.processMode != self.mode.load(Ordering::Relaxed)
            || !(0..=64).contains(&data.numSamples)
        {
            return kInvalidArgument;
        }
        let mut edits = [None; 64];
        if let Some(changes) = unsafe { ComRef::from_raw(data.inputParameterChanges) } {
            for index in 0..unsafe { changes.getParameterCount() } {
                let Some(queue) = (unsafe { ComRef::from_raw(changes.getParameterData(index)) })
                else {
                    continue;
                };
                if unsafe { queue.getParameterId() } != 0 {
                    continue;
                }
                for point in 0..unsafe { queue.getPointCount() } {
                    let (mut offset, mut value) = (0, 0.0);
                    if unsafe { queue.getPoint(point, &mut offset, &mut value) } == kResultOk
                        && (0..64).contains(&offset)
                        && (0.0..=1.0).contains(&value)
                    {
                        edits[offset as usize] = Some(value);
                    }
                }
            }
        }
        let mut gain = f64::from_bits(self.processor_gain.load(Ordering::Relaxed));
        if data.numSamples == 0 {
            if let Some(gain) = edits[0] {
                self.processor_gain.store(gain.to_bits(), Ordering::Relaxed);
            }
            return kResultOk;
        }
        if data.numInputs != unsafe { self.getBusCount(AUDIO, INPUT) }
            || data.numOutputs != 1
            || (!INSTRUMENT && data.inputs.is_null())
            || data.outputs.is_null()
        {
            return kInvalidArgument;
        }
        let output = unsafe { &mut *data.outputs };
        if output.numChannels != 2 {
            return kInvalidArgument;
        }
        if cfg!(feature = "transport") {
            return unsafe {
                echo_process_context(data, output, self.prepared_rate.load(Ordering::Relaxed))
            };
        }
        let input = if INSTRUMENT {
            None
        } else {
            let input = unsafe { &*data.inputs };
            if input.numChannels != 2 {
                return kInvalidArgument;
            }
            Some(unsafe { input.__field0.channelBuffers32 })
        };
        let aux = if SIDECHAIN && self.aux_active.load(Ordering::Relaxed) {
            let bus = unsafe { &*data.inputs.add(1) };
            if bus.numChannels != KEY_CHANNELS {
                return kInvalidArgument;
            }
            Some(unsafe { bus.__field0.channelBuffers32 })
        } else {
            None
        };
        let output_channels = unsafe { output.__field0.channelBuffers32 };
        let events = unsafe { ComRef::from_raw(data.inputEvents) };
        let mut next = 0;
        let mut key = self.key.load(Ordering::Relaxed);
        #[cfg(feature = "mode")]
        let delay = (data.processMode == ProcessModes_::kOffline as i32).then(|| {
            self.cursor
                .fetch_add(data.numSamples as usize, Ordering::Relaxed)
        });
        for (frame, edit) in edits.iter().enumerate().take(data.numSamples as usize) {
            if let Some(value) = edit {
                gain = *value;
            }
            if INSTRUMENT && let Some(events) = &events {
                while next < unsafe { events.getEventCount() } {
                    let mut event: Event = unsafe { std::mem::zeroed() };
                    if unsafe { events.getEvent(next, &mut event) } != kResultOk {
                        return kInvalidArgument;
                    }
                    if event.sampleOffset as usize > frame {
                        break;
                    }
                    next += 1;
                    const NOTE_ON: u16 = Event_::EventTypes_::kNoteOnEvent as u16;
                    const NOTE_OFF: u16 = Event_::EventTypes_::kNoteOffEvent as u16;
                    match event.r#type {
                        NOTE_ON => {
                            key = unsafe { event.__field0.noteOn.noteId };
                        }
                        NOTE_OFF if key == unsafe { event.__field0.noteOff.noteId } => {
                            key = -1;
                        }
                        _ => {}
                    }
                }
            }
            for channel in 0..2 {
                let sample = input.map_or_else(
                    || if key == -1 { 0.0 } else { 1.0 },
                    |input| unsafe { *(*input.add(channel)).add(frame) },
                );
                let sidechain = aux.map_or(0.0, |channels| unsafe {
                    *(*channels.add(channel.min(KEY_CHANNELS as usize - 1))).add(frame)
                });
                let value = sample * gain as f32 + sidechain;
                // Sign distinguishes the requested process mode even when PDC aligns the output.
                #[cfg(feature = "mode")]
                let value = delay.map_or(value, |start| {
                    let slot = start.wrapping_add(frame) % self.delay.len();
                    f32::from_bits(
                        self.delay[slot][channel].swap((-value).to_bits(), Ordering::Relaxed),
                    )
                });
                unsafe { *(*output_channels.add(channel)).add(frame) = value };
            }
        }
        self.key.store(key, Ordering::Relaxed);
        output.silenceFlags = 0;
        self.processor_gain.store(gain.to_bits(), Ordering::Relaxed);
        kResultOk
    }
}

impl IEditControllerTrait for Gain {
    unsafe fn setComponentState(&self, state: *mut IBStream) -> tresult {
        unsafe { self.read_gain(state) }
    }
    unsafe fn setState(&self, _: *mut IBStream) -> tresult {
        kNotImplemented
    }
    unsafe fn getState(&self, _: *mut IBStream) -> tresult {
        kNotImplemented
    }
    unsafe fn getParameterCount(&self) -> i32 {
        if cfg!(all(feature = "editor", target_os = "macos")) {
            2
        } else {
            1
        }
    }
    unsafe fn getParameterInfo(&self, index: i32, info: *mut ParameterInfo) -> tresult {
        #[cfg(all(feature = "editor", target_os = "macos"))]
        if index == 1
            && let Some(info) = unsafe { info.as_mut() }
        {
            info.id = 1;
            utf16(&mut info.title, "Owned window key probe");
            utf16(&mut info.shortTitle, "Key probe");
            info.stepCount = 0;
            info.defaultNormalizedValue = 0.0;
            info.flags = ParameterInfo_::ParameterFlags_::kCanAutomate;
            return kResultOk;
        }
        if index != 0 || info.is_null() {
            return kInvalidArgument;
        }
        let info = unsafe { &mut *info };
        info.id = 0;
        utf16(&mut info.title, "Linear gain");
        utf16(&mut info.shortTitle, "Gain");
        info.stepCount = 0;
        info.defaultNormalizedValue = DEFAULT_GAIN;
        info.flags = ParameterInfo_::ParameterFlags_::kCanAutomate;
        kResultOk
    }
    unsafe fn getParamStringByValue(
        &self,
        id: ParamID,
        value: f64,
        text: *mut String128,
    ) -> tresult {
        if id != 0 {
            return kNotImplemented;
        }
        let Some(text) = (unsafe { text.as_mut() }) else {
            return kInvalidArgument;
        };
        utf16(text, &format!("{:.0} %", 100.0 * value));
        kResultOk
    }
    unsafe fn getParamValueByString(&self, _: ParamID, _: *mut TChar, _: *mut f64) -> tresult {
        kNotImplemented
    }
    unsafe fn normalizedParamToPlain(&self, _: ParamID, value: f64) -> f64 {
        value
    }
    unsafe fn plainParamToNormalized(&self, _: ParamID, value: f64) -> f64 {
        value
    }
    unsafe fn getParamNormalized(&self, id: ParamID) -> f64 {
        if id == 0 {
            f64::from_bits(self.controller_gain.load(Ordering::Relaxed))
        } else {
            0.0
        }
    }
    unsafe fn setParamNormalized(&self, id: ParamID, value: f64) -> tresult {
        #[cfg(all(feature = "editor", target_os = "macos"))]
        if id == 1 {
            return self.editor.post_probe_key(value < 0.5);
        }
        if id != 0 || !(0.0..=1.0).contains(&value) {
            return kInvalidArgument;
        }
        self.controller_gain
            .store(value.to_bits(), Ordering::Relaxed);
        kResultOk
    }
    unsafe fn setComponentHandler(&self, handler: *mut IComponentHandler) -> tresult {
        #[cfg(all(feature = "editor", any(target_os = "linux", target_os = "windows")))]
        unsafe {
            self.editor.set_handler(handler)
        };
        let _ = handler;
        kResultOk
    }
    unsafe fn createView(&self, name: FIDString) -> *mut IPlugView {
        #[cfg(all(feature = "editor", target_os = "macos"))]
        if !name.is_null() && unsafe { std::ffi::CStr::from_ptr(name) } == c"editor" {
            return self.editor.create();
        }
        #[cfg(all(feature = "editor", any(target_os = "linux", target_os = "windows")))]
        if !name.is_null() && unsafe { std::ffi::CStr::from_ptr(name) } == c"editor" {
            return self.editor.create(self.controller_gain.clone());
        }
        let _ = name;
        ptr::null_mut()
    }
}

struct Factory;
impl Class for Factory {
    type Interfaces = (IPluginFactory2,);
}
impl IPluginFactoryTrait for Factory {
    unsafe fn getFactoryInfo(&self, info: *mut PFactoryInfo) -> tresult {
        let Some(info) = (unsafe { info.as_mut() }) else {
            return kInvalidArgument;
        };
        ascii(&mut info.vendor, "NDMS");
        kResultOk
    }
    unsafe fn countClasses(&self) -> i32 {
        1
    }

    unsafe fn getClassInfo(&self, index: i32, info: *mut PClassInfo) -> tresult {
        let Some(info) = (unsafe { info.as_mut() }) else {
            return kInvalidArgument;
        };
        if index != 0 {
            return kInvalidArgument;
        }
        info.cid = CLASS_ID;
        info.cardinality = PClassInfo_::ClassCardinality_::kManyInstances as i32;
        ascii(&mut info.category, "Audio Module Class");
        ascii(&mut info.name, NAME);
        kResultOk
    }

    unsafe fn createInstance(
        &self,
        class: FIDString,
        interface: FIDString,
        output: *mut *mut c_void,
    ) -> tresult {
        if class.is_null()
            || interface.is_null()
            || output.is_null()
            || unsafe { *class.cast::<TUID>() } != CLASS_ID
        {
            return kInvalidArgument;
        }
        let component = ComWrapper::new(Gain::new())
            .to_com_ptr::<FUnknown>()
            .unwrap();
        let raw = component.as_ptr();
        unsafe { ((*(*raw).vtbl).queryInterface)(raw, interface.cast::<TUID>().cast_mut(), output) }
    }
}

impl IPluginFactory2Trait for Factory {
    unsafe fn getClassInfo2(&self, index: i32, info: *mut PClassInfo2) -> tresult {
        let Some(info) = (unsafe { info.as_mut() }) else {
            return kInvalidArgument;
        };
        if index != 0 {
            return kInvalidArgument;
        }
        info.cid = CLASS_ID;
        info.cardinality = PClassInfo_::ClassCardinality_::kManyInstances as i32;
        ascii(&mut info.category, "Audio Module Class");
        ascii(&mut info.name, NAME);
        ascii(
            &mut info.subCategories,
            if INSTRUMENT {
                "Instrument|Synth"
            } else {
                "Fx|Dynamics|EQ"
            },
        );
        kResultOk
    }
}

#[cfg(target_os = "macos")]
#[unsafe(no_mangle)]
pub extern "C" fn bundleEntry(_: *mut c_void) -> bool {
    true
}

#[cfg(target_os = "macos")]
#[unsafe(no_mangle)]
pub extern "C" fn bundleExit() -> bool {
    true
}

#[cfg(target_os = "linux")]
#[unsafe(no_mangle)]
pub extern "C" fn ModuleEntry(handle: *mut c_void) -> bool {
    !handle.is_null()
}

#[cfg(target_os = "linux")]
#[unsafe(no_mangle)]
pub extern "C" fn ModuleExit() -> bool {
    true
}

#[unsafe(no_mangle)]
pub extern "system" fn GetPluginFactory() -> *mut IPluginFactory {
    ComWrapper::new(Factory)
        .to_com_ptr::<IPluginFactory2>()
        .unwrap()
        .cast::<IPluginFactory>()
        .unwrap()
        .into_raw()
}
