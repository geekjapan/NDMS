// SPDX-License-Identifier: AGPL-3.0-only

use crate::backend::PluginBackend;
use libloading::Library;
use ndms_plugins::{
    AudioBlock, BLOCK_FRAMES, EditorMoves, MidiEvent, ParameterEvent, ParameterInfo,
    ParameterTiming, PluginDescriptor, PluginError, PluginId, PluginInfo, PluginState,
    PluginTransport, SidechainInput,
    wire::{MAX_EDITOR_MOVES, MAX_MIDI_EVENTS},
};
use std::{
    cell::{Cell, UnsafeCell},
    ffi::{CStr, c_void},
    path::Path,
    ptr::{self, NonNull, addr_of},
    slice,
    sync::{Mutex, MutexGuard, PoisonError},
};
use vst::{
    api::{
        AEffect, DispatcherProc, Event, EventType, GetParameterProc, HostCallbackProc,
        MidiEvent as NativeMidiEvent, PluginFlags, ProcessLevel, ProcessProc, SetParameterProc,
        TimeInfo, TimeInfoFlags, consts::VST_MAGIC,
    },
    host::OpCode as HostOp,
    plugin::{Category, OpCode},
};

mod editor;

const MAX_INPUTS: i32 = 64;
const MAX_PARAMETERS: i32 = 1024;
const MAX_EVENTS: usize = 1024;
const MAX_SHELL_PLUGINS: usize = 512;
const SCAN_RATE: u32 = 48_000;
const MAX_CHUNK: usize = PluginState::MAX_BYTES - NOTA_STATE_HEADER;
const STATE_TAG: &[u8; 4] = b"NDP2";
const NOTA_STATE_TAG: &[u8; 4] = b"NV2S";
const NOTA_STATE_HEADER: usize = NOTA_STATE_TAG.len() + 5 * size_of::<u32>();

enum NativeChunk {
    Empty,
    Bytes(Vec<u8>),
    Oversized,
}

impl NativeChunk {
    fn matches(&self, expected: &[u8]) -> bool {
        matches!(self, Self::Bytes(bytes) if bytes == expected)
    }
}

type Entry = unsafe extern "C" fn(HostCallbackProc) -> *mut AEffect;

/// What the plug-in reported from its window, outside any host call. One worker holds one plug-in.
static SIGNALS: Mutex<EditorMoves> = Mutex::new(EditorMoves {
    values: Vec::new(),
    gestures: Vec::new(),
    state_changed: false,
});

fn signals() -> MutexGuard<'static, EditorMoves> {
    SIGNALS.lock().unwrap_or_else(PoisonError::into_inner)
}

thread_local! {
    static HOST: Cell<*const HostContext> = const { Cell::new(ptr::null()) };
}

/// The parameter each loaded effect reported last. An editor may report from its own thread,
/// where [`HOST`] is not set.
static TOUCHES: Mutex<Vec<(usize, Option<u32>)>> = Mutex::new(Vec::new());

fn touches<T>(change: impl FnOnce(&mut Vec<(usize, Option<u32>)>) -> T) -> T {
    change(&mut TOUCHES.lock().unwrap_or_else(PoisonError::into_inner))
}

struct HostContext {
    id: i32,
    sample_rate: u32,
    level: Cell<i32>,
    time: UnsafeCell<TimeInfo>,
    /// The host changes a parameter now, so a report from this thread is not a touch.
    setting: Cell<bool>,
}

impl HostContext {
    fn new(id: Option<u32>, sample_rate: u32) -> Self {
        Self {
            id: id.unwrap_or(0) as i32,
            sample_rate,
            level: Cell::new(ProcessLevel::User as i32),
            time: UnsafeCell::new(TimeInfo {
                sample_rate: f64::from(sample_rate),
                ..TimeInfo::default()
            }),
            setting: Cell::new(false),
        }
    }

    fn invoke<T>(&self, call: impl FnOnce() -> T) -> T {
        struct Restore(*const HostContext);
        impl Drop for Restore {
            fn drop(&mut self) {
                HOST.set(self.0);
            }
        }
        let _restore = Restore(HOST.replace(ptr::from_ref(self)));
        call()
    }
}

extern "C" fn host_callback(
    effect: *mut AEffect,
    opcode: i32,
    index: i32,
    value: isize,
    data: *mut c_void,
    _option: f32,
) -> isize {
    if opcode == HostOp::Version as i32 {
        return 2400;
    }
    let opcode = HostOp::try_from(opcode);
    if matches!(opcode, Ok(HostOp::SizeWindow)) {
        let control = HOST.with(|host| unsafe {
            host.get()
                .as_ref()
                .is_none_or(|host| host.level.get() == ProcessLevel::User as i32)
        });
        return isize::from(control && editor::resize(effect, index, value));
    }
    match opcode {
        Ok(HostOp::UpdateDisplay) => {
            signals().state_changed = true;
            return 1;
        }
        Ok(gesture @ (HostOp::BeginEdit | HostOp::EndEdit)) => {
            let gestures = &mut signals().gestures;
            if let Ok(id) = u32::try_from(index)
                && gestures.len() < MAX_EDITOR_MOVES
            {
                gestures.push((id, matches!(gesture, HostOp::BeginEdit)));
            }
            return 0;
        }
        _ => {}
    }
    if matches!(opcode, Ok(HostOp::CanDo)) && editor::can_resize(data) {
        return 1;
    }
    if matches!(opcode, Ok(HostOp::Automate)) {
        let own = HOST.with(|host| unsafe { host.get().as_ref() }.is_some_and(|h| h.setting.get()));
        if !own {
            touches(|effects| {
                if let Some((_, touched)) =
                    effects.iter_mut().find(|(at, _)| *at == effect as usize)
                {
                    *touched = u32::try_from(index).ok();
                }
            });
        }
        return 0;
    }
    HOST.with(|host| {
        // Foreign callbacks on other threads cannot use the worker's control state.
        let Some(host) = (unsafe { host.get().as_ref() }) else {
            return 0;
        };
        match opcode {
            Ok(HostOp::CurrentId) => host.id as isize,
            Ok(HostOp::GetSampleRate) => host.sample_rate as isize,
            Ok(HostOp::GetBlockSize) => BLOCK_FRAMES as isize,
            Ok(HostOp::GetCurrentProcessLevel) => host.level.get() as isize,
            Ok(HostOp::GetTime) => host.time.get() as isize,
            Ok(HostOp::CanDo) if !data.is_null() => {
                let capability = unsafe { CStr::from_ptr(data.cast()) };
                isize::from(
                    capability == c"sendVstTimeInfo"
                        || capability == c"sendVstEvents"
                        || capability == c"sendVstMidiEvent"
                        || capability == c"shellCategory",
                )
            }
            _ => 0,
        }
    })
}

struct Effect {
    effect: NonNull<AEffect>,
    dispatch_fn: DispatcherProc,
    host: Box<HostContext>,
    _library: Library,
    processing: bool,
    editor: Option<editor::Attachment>,
}

impl Effect {
    fn load(path: &Path, id: Option<u32>, sample_rate: u32) -> Result<Self, PluginError> {
        #[cfg(target_os = "macos")]
        let bundle_executable;
        #[cfg(target_os = "macos")]
        let path = if path.is_dir() {
            let info = crate::mac_bundle::info(path)?;
            bundle_executable = crate::mac_bundle::executable(path, &info)?;
            bundle_executable.as_path()
        } else {
            path
        };
        if !path.is_absolute() || !path.is_file() {
            return Err(PluginError::InvalidRequest(
                "expected an explicit absolute path to a VST2 binary",
            ));
        }
        let library = unsafe { Library::new(path) }
            .map_err(|error| PluginError::Worker(format!("VST2 load failed: {error}")))?;
        let entry = unsafe { library.get::<Entry>(b"VSTPluginMain\0") }
            .map_err(|_| PluginError::Rejected("library has no VSTPluginMain".into()))?;
        let host = Box::new(HostContext::new(id, sample_rate));
        let effect = host
            .invoke(|| NonNull::new(unsafe { entry(host_callback) }))
            .ok_or_else(|| PluginError::Rejected("VST2 entry point returned null".into()))?;
        let raw = effect.as_ptr();
        // Inspect the header without constructing a Rust reference to foreign function fields.
        let dispatch_fn = unsafe {
            if addr_of!((*raw).magic).read() != VST_MAGIC
                || addr_of!((*raw).dispatcher)
                    .cast::<*const c_void>()
                    .read()
                    .is_null()
            {
                return Err(PluginError::Rejected("invalid VST2 effect header".into()));
            }
            addr_of!((*raw).dispatcher).read()
        };
        let plugin = Self {
            effect,
            dispatch_fn,
            host,
            _library: library,
            processing: false,
            editor: None,
        };
        touches(|effects| effects.push((effect.as_ptr() as usize, None)));
        if plugin.dispatch(OpCode::GetApiVersion, 0, 0, ptr::null_mut(), 0.0) < 2400 {
            return Err(PluginError::Rejected(
                "VST2.4-compatible plugin required".into(),
            ));
        }
        plugin.dispatch(OpCode::Initialize, 0, 0, ptr::null_mut(), 0.0);
        Ok(plugin)
    }

    fn dispatch(
        &self,
        op: OpCode,
        index: i32,
        value: isize,
        data: *mut c_void,
        number: f32,
    ) -> isize {
        self.host.invoke(|| {
            (self.dispatch_fn)(self.effect.as_ptr(), op as i32, index, value, data, number)
        })
    }

    fn string(&self, op: OpCode, index: i32) -> String {
        self.text(op, index).1
    }

    fn text(&self, op: OpCode, index: i32) -> (isize, String) {
        let mut bytes = [0u8; 256];
        let reply = self.dispatch(op, index, 0, bytes.as_mut_ptr().cast(), 0.0);
        let end = bytes
            .iter()
            .position(|byte| *byte == 0)
            .unwrap_or(bytes.len());
        let text = String::from_utf8_lossy(&bytes[..end]).trim().to_owned();
        (reply, text)
    }

    /// The plug-ins that this shell names and its library can create.
    fn shell_plugins(&self, path: &Path) -> Vec<PluginDescriptor> {
        let mut found: Vec<PluginDescriptor> = Vec::new();
        for _ in 0..MAX_SHELL_PLUGINS {
            let (native_id, name) = self.text(OpCode::ShellGetNextPlugin, 0);
            let native_id = native_id as u32;
            if native_id == 0 && name.is_empty() {
                break;
            }
            let id = PluginId::Vst2(native_id);
            if found.iter().any(|known| known.id == id) {
                continue;
            }
            // Opening refuses a plug-in that reports another ID, so such a plug-in is not offered.
            if let Ok(mut descriptor) =
                Self::load(path, Some(native_id), SCAN_RATE).and_then(|plugin| plugin.descriptor())
                && descriptor.id == id
            {
                if !name.is_empty() {
                    descriptor.name = name;
                }
                found.push(descriptor);
            }
        }
        found
    }

    fn descriptor(&self) -> Result<PluginDescriptor, PluginError> {
        let raw = self.effect.as_ptr();
        let id = unsafe { addr_of!((*raw).uniqueId).read() } as u32;
        if id == 0 {
            return Err(PluginError::Rejected(
                "VST2 plugin supplied no native ID".into(),
            ));
        }
        let name = self.string(OpCode::GetProductName, 0);
        let mut bytes = [0u8; 256];
        let vendor = if self.dispatch(OpCode::GetVendorName, 0, 0, bytes.as_mut_ptr().cast(), 0.0)
            > 0
            && let Ok(name) = CStr::from_bytes_until_nul(&bytes)
        {
            let value = name.to_string_lossy();
            let value = value.trim();
            (!value.is_empty()).then(|| value.to_owned())
        } else {
            None
        };
        let flags = unsafe { addr_of!((*raw).flags).read() };
        let category = self.category();
        let instrument = PluginFlags::from_bits_truncate(flags).contains(PluginFlags::IS_SYNTH)
            || category == Some("Synth");
        let inputs = unsafe { addr_of!((*raw).numInputs).read() };
        let outputs = unsafe { addr_of!((*raw).numOutputs).read() };
        let sidechain = match (instrument, inputs, outputs) {
            (false, 3, 1..=2) => Some(SidechainInput::Mono),
            (false, 4..=MAX_INPUTS, 1..=2) => Some(SidechainInput::Stereo),
            _ => None,
        };
        Ok(PluginDescriptor {
            sidechain,
            instrument,
            id: PluginId::Vst2(id),
            name: if name.is_empty() {
                format!("VST2 {id:08x}")
            } else {
                name
            },
            vendor,
            category: category.map(str::to_owned),
            version: unsafe { addr_of!((*raw).version).read() } as u32,
        })
    }

    fn category(&self) -> Option<&'static str> {
        use Category::*;
        let category =
            Category::try_from(self.dispatch(OpCode::GetCategory, 0, 0, ptr::null_mut(), 0.0))
                .ok()?;
        match category {
            Unknown => None,
            Effect => Some("Effect"),
            Synth => Some("Synth"),
            Analysis => Some("Analysis"),
            Mastering => Some("Mastering"),
            Spacializer => Some("Spacializer"),
            RoomFx => Some("RoomFx"),
            SurroundFx => Some("SurroundFx"),
            Restoration => Some("Restoration"),
            OfflineProcess => Some("OfflineProcess"),
            Shell => Some("Shell"),
            Generator => Some("Generator"),
        }
    }

    fn start(&mut self) {
        self.dispatch(OpCode::StateChanged, 0, 1, ptr::null_mut(), 0.0);
        self.dispatch(OpCode::StartProcess, 0, 0, ptr::null_mut(), 0.0);
        self.processing = true;
    }

    fn stop(&mut self) {
        if self.processing {
            self.dispatch(OpCode::StopProcess, 0, 0, ptr::null_mut(), 0.0);
            self.dispatch(OpCode::StateChanged, 0, 0, ptr::null_mut(), 0.0);
            self.processing = false;
        }
    }
}

impl Drop for Effect {
    fn drop(&mut self) {
        self.close_editor();
        self.stop();
        touches(|effects| effects.retain(|(at, _)| *at != self.effect.as_ptr() as usize));
        self.dispatch(OpCode::Shutdown, 0, 0, ptr::null_mut(), 0.0);
    }
}

pub fn scan(path: &Path) -> Result<Vec<PluginDescriptor>, PluginError> {
    let plugin = Effect::load(path, None, SCAN_RATE)?;
    if plugin.category() == Some("Shell") {
        let found = plugin.shell_plugins(path);
        if !found.is_empty() {
            return Ok(found);
        }
    }
    Ok(vec![plugin.descriptor()?])
}

pub struct Vst2Unit {
    plugin: Effect,
    process_fn: ProcessProc,
    set_parameter_fn: Option<SetParameterProc>,
    parameter_fn: Option<GetParameterProc>,
    inputs: usize,
    planar: Vec<[f32; BLOCK_FRAMES]>,
    outputs: usize,
    chunks: bool,
    offline: bool,
    position: u64,
    transport: Option<PluginTransport>,
    previous_transport: Option<PluginTransport>,
    info: PluginInfo,
}

impl Vst2Unit {
    pub fn open(path: &Path, id: PluginId, sample_rate: f64) -> Result<Self, PluginError> {
        let PluginId::Vst2(expected) = id else {
            return Err(PluginError::UnsupportedId(id.to_string()));
        };
        if !(8_000.0..=192_000.0).contains(&sample_rate) {
            return Err(PluginError::InvalidRequest("sample rate outside 8–192 kHz"));
        }
        if sample_rate.fract() != 0.0 {
            // audioMasterGetSampleRate returns an integer, even for offline processing.
            return Err(PluginError::Rejected(
                "VST2 requires an integer sample rate".into(),
            ));
        }
        let mut plugin = Effect::load(path, Some(expected), sample_rate as u32)?;
        let descriptor = plugin.descriptor()?;
        if descriptor.id != id {
            return Err(PluginError::Rejected(
                "VST2 path does not match selected native ID".into(),
            ));
        }
        let raw = plugin.effect.as_ptr();
        let (inputs, outputs, count, flags, latency) = unsafe {
            (
                addr_of!((*raw).numInputs).read(),
                addr_of!((*raw).numOutputs).read(),
                addr_of!((*raw).numParams).read(),
                PluginFlags::from_bits_truncate(addr_of!((*raw).flags).read()),
                addr_of!((*raw).initialDelay).read(),
            )
        };
        if !(0..=MAX_INPUTS).contains(&inputs)
            || !(1..=2).contains(&outputs)
            || !(0..=MAX_PARAMETERS).contains(&count)
            || latency < 0
            || !flags.contains(PluginFlags::CAN_REPLACING)
        {
            return Err(PluginError::Rejected(
                "unsupported VST2 audio or parameter layout".into(),
            ));
        }
        let (process_fn, set_parameter_fn, parameter_fn) = unsafe {
            let process = addr_of!((*raw).processReplacing);
            let set = addr_of!((*raw).setParameter);
            let get = addr_of!((*raw).getParameter);
            if process.cast::<*const c_void>().read().is_null()
                || (count != 0
                    && (set.cast::<*const c_void>().read().is_null()
                        || get.cast::<*const c_void>().read().is_null()))
            {
                return Err(PluginError::Rejected(
                    "required VST2 entry point missing".into(),
                ));
            }
            (
                process.read(),
                (count != 0).then(|| set.read()),
                (count != 0).then(|| get.read()),
            )
        };

        plugin.dispatch(
            OpCode::SetSampleRate,
            0,
            0,
            ptr::null_mut(),
            sample_rate as f32,
        );
        plugin.dispatch(
            OpCode::SetBlockSize,
            0,
            BLOCK_FRAMES as isize,
            ptr::null_mut(),
            0.0,
        );
        plugin.start();
        let mut parameters = Vec::with_capacity(count as usize);
        if let Some(get) = parameter_fn {
            for index in 0..count {
                let default = plugin.host.invoke(|| get(raw, index));
                if !(0.0..=1.0).contains(&default) {
                    return Err(PluginError::Protocol("invalid VST2 parameter value"));
                }
                let name = plugin.string(OpCode::GetParameterName, index);
                parameters.push(ParameterInfo {
                    id: index as u32,
                    name: if name.is_empty() {
                        format!("Parameter {}", index + 1)
                    } else {
                        name
                    },
                    min: 0.0,
                    max: 1.0,
                    default,
                });
            }
        }
        let latency = unsafe { addr_of!((*raw).initialDelay).read() };
        let latency_frames =
            u32::try_from(latency).map_err(|_| PluginError::Protocol("invalid VST2 latency"))?;

        Ok(Self {
            plugin,
            process_fn,
            set_parameter_fn,
            parameter_fn,
            inputs: inputs as usize,
            planar: vec![[0.0; BLOCK_FRAMES]; inputs.max(2) as usize],
            outputs: outputs as usize,
            chunks: flags.contains(PluginFlags::PROGRAM_CHUNKS),
            offline: false,
            position: 0,
            transport: None,
            previous_transport: None,
            info: PluginInfo {
                instrument: descriptor.instrument,
                descriptor,
                sample_rate,
                latency_frames,
                supports_offline_info: false,
                parameter_timing: ParameterTiming::BlockStart,
                parameters,
            },
        })
    }

    fn validate_parameter(&self, id: u32, value: f32) -> Result<(), PluginError> {
        if (id as usize) >= self.info.parameters.len() || !(0.0..=1.0).contains(&value) {
            return Err(PluginError::InvalidRequest(
                "invalid VST2 parameter or value",
            ));
        }
        Ok(())
    }

    fn block_time(&self) -> TimeInfo {
        let sample_rate = f64::from(self.plugin.host.sample_rate);
        let Some(transport) = self.transport else {
            return TimeInfo {
                sample_pos: self.position as f64,
                sample_rate,
                flags: TimeInfoFlags::TRANSPORT_PLAYING.bits(),
                ..TimeInfo::default()
            };
        };
        let mut flags = TimeInfoFlags::PPQ_POS_VALID
            | TimeInfoFlags::TEMPO_VALID
            | TimeInfoFlags::BARS_VALID
            | TimeInfoFlags::TIME_SIG_VALID;
        flags.set(TimeInfoFlags::TRANSPORT_PLAYING, transport.playing);
        let [cycle_start_pos, cycle_end_pos] = match transport.loop_region {
            Some(region) => {
                flags |= TimeInfoFlags::TRANSPORT_CYCLE_ACTIVE | TimeInfoFlags::CYCLE_POS_VALID;
                region.beats
            }
            None => [0.0; 2],
        };
        if transport.changed_since(self.previous_transport) {
            flags |= TimeInfoFlags::TRANSPORT_CHANGED;
        }
        TimeInfo {
            sample_pos: transport.sample_position as f64,
            sample_rate,
            ppq_pos: transport.beat_position,
            tempo: transport.tempo,
            bar_start_pos: transport.bar_start(),
            cycle_start_pos,
            cycle_end_pos,
            time_sig_numerator: transport.numerator as i32,
            time_sig_denominator: transport.denominator as i32,
            flags: flags.bits(),
            ..TimeInfo::default()
        }
    }

    fn send_midi(&self, midi: &[MidiEvent]) {
        #[repr(C)]
        struct EventBatch {
            count: i32,
            reserved: isize,
            events: [*mut Event; MAX_MIDI_EVENTS],
        }
        let mut batch = EventBatch {
            count: midi.len() as i32,
            reserved: 0,
            events: [ptr::null_mut(); MAX_MIDI_EVENTS],
        };
        let mut native: [NativeMidiEvent; MAX_MIDI_EVENTS] = std::array::from_fn(|index| {
            let message = midi.get(index).copied().unwrap_or_default();
            NativeMidiEvent {
                event_type: EventType::Midi,
                byte_size: std::mem::size_of::<NativeMidiEvent>() as i32,
                delta_frames: message.frame_offset as i32,
                flags: 0,
                note_length: 0,
                note_offset: 0,
                midi_data: message.data,
                _midi_reserved: 0,
                detune: 0,
                note_off_velocity: if message.data[0] & 0xf0 == 0x80 {
                    message.data[2]
                } else {
                    0
                },
                _reserved1: 0,
                _reserved2: 0,
            }
        });
        for (pointer, message) in batch.events.iter_mut().zip(&mut native[..midi.len()]) {
            *pointer = ptr::from_mut(message).cast();
        }
        self.plugin.dispatch(
            OpCode::ProcessEvents,
            0,
            0,
            ptr::from_mut(&mut batch).cast(),
            0.0,
        );
    }

    fn native_chunk(&self, index: i32) -> Result<NativeChunk, PluginError> {
        let mut data = ptr::null::<u8>();
        let length = self.plugin.dispatch(
            OpCode::GetData,
            index,
            0,
            ptr::addr_of_mut!(data).cast(),
            0.0,
        );
        if length == 0 {
            return Ok(NativeChunk::Empty);
        }
        if length < 0 || data.is_null() {
            return Err(PluginError::InvalidState);
        }
        if length as usize > MAX_CHUNK {
            return Ok(NativeChunk::Oversized);
        }
        Ok(NativeChunk::Bytes(
            unsafe { slice::from_raw_parts(data, length as usize) }.to_vec(),
        ))
    }

    fn set_native_chunk(&self, index: i32, bytes: &[u8]) -> isize {
        let mut chunk = bytes.to_vec();
        self.plugin.dispatch(
            OpCode::SetData,
            index,
            chunk.len() as isize,
            chunk.as_mut_ptr().cast(),
            0.0,
        )
    }

    fn program_count(&self) -> isize {
        let raw = self.plugin.effect.as_ptr();
        (unsafe { addr_of!((*raw).numPrograms).read() }) as isize
    }

    fn active_program(&self, program_count: isize) -> Result<Option<isize>, PluginError> {
        if program_count <= 0 {
            return Ok(None);
        }
        let program = self.current_program();
        if !(0..program_count).contains(&program) {
            return Err(PluginError::InvalidState);
        }
        Ok(Some(program))
    }

    fn current_program(&self) -> isize {
        self.plugin
            .dispatch(OpCode::GetCurrentPresetNum, 0, 0, ptr::null_mut(), 0.0)
    }

    fn select_program(&self, program: Option<isize>) -> bool {
        let Some(program) = program else { return true };
        if self.current_program() != program {
            self.plugin
                .dispatch(OpCode::BeginSetPreset, 0, 0, ptr::null_mut(), 0.0);
            self.plugin
                .dispatch(OpCode::ChangePreset, 0, program, ptr::null_mut(), 0.0);
            self.plugin
                .dispatch(OpCode::EndSetPreset, 0, 0, ptr::null_mut(), 0.0);
        }
        self.current_program() == program
    }

    fn reject_nota_restore(
        &self,
        previous_program: Option<isize>,
        chunk_restored: bool,
    ) -> PluginError {
        if self.select_program(previous_program) && chunk_restored {
            nota_state_rejected()
        } else {
            PluginError::Worker("VST2 plug-in could not recover its previous state".into())
        }
    }

    fn restore_nota_state(&mut self, bytes: &[u8]) -> Result<(), PluginError> {
        let (header, payload) = bytes
            .split_at_checked(NOTA_STATE_HEADER - NOTA_STATE_TAG.len())
            .ok_or_else(nota_state_rejected)?;
        let [version, flags, uid, program, length] = header.as_chunks::<4>().0 else {
            return Err(nota_state_rejected());
        };
        let [version, flags, uid, length] =
            [version, flags, uid, length].map(|field| u32::from_le_bytes(*field));
        let PluginId::Vst2(native_id) = self.info.descriptor.id else {
            return Err(nota_state_rejected());
        };
        if version != 1 || !matches!(flags, 0 | 1 | 3) || (uid != 0 && uid != native_id) {
            return Err(nota_state_rejected());
        }

        let (params, remainder) = payload.as_chunks::<4>();
        let values = params.iter().copied().map(f32::from_le_bytes);
        if flags == 0 {
            if !remainder.is_empty()
                || params.len() != length as usize
                || values.clone().any(|value| !(0.0..=1.0).contains(&value))
            {
                return Err(nota_state_rejected());
            }
        } else if !self.chunks || payload.is_empty() || payload.len() != length as usize {
            return Err(nota_state_rejected());
        }

        let program_count = self.program_count();
        let saved_program = i32::from_le_bytes(*program) as isize;
        let program = if saved_program < 0 || (program_count == 0 && saved_program == 0) {
            None
        } else if saved_program < program_count {
            Some(saved_program)
        } else {
            return Err(nota_state_rejected());
        };
        let previous_program = self
            .active_program(program_count)
            .map_err(|_| nota_state_rejected())?;

        if flags == 0 {
            if !self.select_program(program) {
                return Err(self.reject_nota_restore(previous_program, true));
            }
            for (id, value) in values.take(self.info.parameters.len()).enumerate() {
                self.set_parameter(id as u32, value)?;
            }
            return Ok(());
        }

        // Program chunks affect the selected slot. Bank chunks may change the selection.
        let index = i32::from(flags == 1);
        let target = if index == 1 {
            program.or(previous_program)
        } else {
            None
        };
        if !self.select_program(target) {
            return Err(self.reject_nota_restore(previous_program, true));
        }
        let previous = match self.native_chunk(index) {
            Ok(NativeChunk::Bytes(previous)) => Some(previous),
            Ok(NativeChunk::Empty) => None,
            Ok(NativeChunk::Oversized) | Err(_) => {
                return Err(self.reject_nota_restore(previous_program, true));
            }
        };
        let status = self.set_native_chunk(index, payload);
        let target_unchanged = target.is_none_or(|slot| self.current_program() == slot);
        // A changed readback alone cannot distinguish canonicalization from a failed write.
        let adopted = status > 0
            || status == 0
                && target_unchanged
                && self
                    .native_chunk(index)
                    .is_ok_and(|current| current.matches(payload));
        if adopted && target_unchanged && (index == 1 || self.select_program(program)) {
            return Ok(());
        }
        let chunk_restored = target_unchanged
            && previous.is_some_and(|previous| {
                if !self.select_program(target) {
                    return false;
                }
                self.set_native_chunk(index, &previous);
                let restored_program = if index == 1 {
                    target.is_none_or(|slot| self.current_program() == slot)
                } else {
                    self.select_program(previous_program)
                };
                restored_program
                    && self
                        .native_chunk(index)
                        .is_ok_and(|current| current.matches(&previous))
            });
        Err(self.reject_nota_restore(previous_program, chunk_restored))
    }
}

fn nota_state_rejected() -> PluginError {
    PluginError::Rejected("invalid or incompatible Nota VST2 state".into())
}

impl PluginBackend for Vst2Unit {
    fn info(&self) -> &PluginInfo {
        &self.info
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
            return Err(PluginError::InvalidRequest("invalid VST2 MIDI block"));
        }
        if events.len() > MAX_EVENTS
            || events.iter().any(|event| event.frame_offset != 0)
            || input.iter().flatten().any(|value| !value.is_finite())
        {
            return Err(PluginError::InvalidRequest(
                "VST2 automation is limited to block boundaries",
            ));
        }
        if self.position >= (1 << 53) - BLOCK_FRAMES as u64 {
            return Err(PluginError::InvalidRequest(
                "render exceeds VST2 timeline precision",
            ));
        }
        for event in events {
            self.validate_parameter(event.id, event.value)?;
        }
        for event in events {
            self.set_parameter(event.id, event.value)?;
        }
        let raw = self.plugin.effect.as_ptr();
        if unsafe {
            addr_of!((*raw).numInputs).read() != self.inputs as i32
                || addr_of!((*raw).numOutputs).read() != self.outputs as i32
        } {
            return Err(PluginError::Rejected(
                "VST2 changed its channel layout".into(),
            ));
        }
        let planar = &mut self.planar;
        planar[2..].fill([0.0; BLOCK_FRAMES]);
        crate::backend::write_sidechain(&mut planar[2..], sidechain);
        for (index, &[left, right]) in input.iter().enumerate() {
            planar[0][index] = if self.inputs == 1 {
                0.5 * left + 0.5 * right
            } else {
                left
            };
            planar[1][index] = right;
        }
        let mut output = [[0.0; BLOCK_FRAMES]; 2];
        let mut inputs = [ptr::null(); MAX_INPUTS as usize];
        for (pointer, channel) in inputs.iter_mut().zip(planar) {
            *pointer = channel.as_ptr();
        }
        let mut outputs = output.each_mut().map(|channel| channel.as_mut_ptr());
        let host = &self.plugin.host;
        unsafe { host.time.get().write(self.block_time()) };
        host.level.set(if self.offline {
            ProcessLevel::Offline as i32
        } else {
            ProcessLevel::Realtime as i32
        });
        if !midi.is_empty() {
            self.send_midi(midi);
        }
        host.invoke(|| {
            (self.process_fn)(
                raw,
                inputs.as_ptr(),
                outputs.as_mut_ptr(),
                BLOCK_FRAMES as i32,
            )
        });
        host.level.set(ProcessLevel::User as i32);
        if output.iter().flatten().any(|value| !value.is_finite()) {
            return Err(PluginError::Protocol("non-finite VST2 output"));
        }
        self.position += BLOCK_FRAMES as u64;
        self.previous_transport = self.transport;
        Ok(std::array::from_fn(|index| {
            [
                output[0][index],
                output[usize::from(self.outputs == 2)][index],
            ]
        }))
    }

    fn parameter(&mut self, id: u32) -> Result<f32, PluginError> {
        self.validate_parameter(id, 0.0)?;
        let get = self
            .parameter_fn
            .ok_or(PluginError::Protocol("VST2 parameter getter missing"))?;
        let value = self
            .plugin
            .host
            .invoke(|| get(self.plugin.effect.as_ptr(), id as i32));
        if !(0.0..=1.0).contains(&value) {
            return Err(PluginError::Protocol("invalid VST2 parameter value"));
        }
        Ok(value)
    }

    fn take_editor_signals(&mut self) -> EditorMoves {
        let mut taken = std::mem::take(&mut *signals());
        (taken.gestures).retain(|(id, _)| self.info.parameters.iter().any(|info| info.id == *id));
        taken
    }

    fn set_parameter(&mut self, id: u32, value: f32) -> Result<(), PluginError> {
        self.validate_parameter(id, value)?;
        let set = self
            .set_parameter_fn
            .ok_or(PluginError::Protocol("VST2 parameter setter missing"))?;
        let host = &self.plugin.host;
        host.setting.set(true);
        host.invoke(|| set(self.plugin.effect.as_ptr(), id as i32, value));
        host.setting.set(false);
        Ok(())
    }

    fn take_last_touched(&mut self) -> Option<u32> {
        let effect = self.plugin.effect.as_ptr() as usize;
        touches(|effects| {
            let (_, touched) = effects.iter_mut().find(|(at, _)| *at == effect)?;
            touched.take()
        })
    }

    fn parameter_text(&mut self, id: u32) -> Result<String, PluginError> {
        self.validate_parameter(id, 0.0)?;
        let display = self.plugin.string(OpCode::GetParameterDisplay, id as i32);
        let unit = self.plugin.string(OpCode::GetParameterLabel, id as i32);
        if display.is_empty() || unit.is_empty() {
            Ok(display)
        } else {
            Ok(format!("{display} {unit}"))
        }
    }

    fn state(&mut self) -> Result<PluginState, PluginError> {
        let PluginId::Vst2(uid) = self.info.descriptor.id else {
            return Err(PluginError::InvalidState);
        };
        let program_count = self.program_count();
        let program = self.active_program(program_count)?.unwrap_or(-1) as i32;
        let chunk = if self.chunks {
            match self.native_chunk(0)? {
                NativeChunk::Bytes(bank) => Some((3, bank)),
                bank => match (bank, self.native_chunk(1)?) {
                    (_, NativeChunk::Bytes(preset)) => Some((1, preset)),
                    (NativeChunk::Empty, NativeChunk::Empty) => None,
                    _ => {
                        return Err(PluginError::Rejected(
                            "VST2 state exceeds the 128 MiB limit".into(),
                        ));
                    }
                },
            }
        } else {
            None
        };
        let (flags, length, payload) = match chunk {
            Some((flags, chunk)) => (flags, chunk.len(), chunk),
            None => {
                let count = self.info.parameters.len();
                let mut params = Vec::with_capacity(count * size_of::<f32>());
                for id in 0..count as u32 {
                    params.extend(self.parameter(id)?.to_le_bytes());
                }
                (0, count, params)
            }
        };
        let mut bytes = NOTA_STATE_TAG.to_vec();
        for field in [1, flags, uid, program as u32, length as u32] {
            bytes.extend(field.to_le_bytes());
        }
        bytes.extend(payload);
        PluginState::from_bytes(self.info.descriptor.id, bytes)
    }

    fn restore(&mut self, state: &PluginState) -> Result<(), PluginError> {
        state.validate_for(self.info.descriptor.id)?;
        if let Some(bytes) = state.as_bytes().strip_prefix(NOTA_STATE_TAG) {
            return self.restore_nota_state(bytes);
        }
        let bytes = state
            .as_bytes()
            .strip_prefix(STATE_TAG)
            .and_then(|bytes| bytes.strip_prefix(&[u8::from(self.chunks)]))
            .ok_or(PluginError::InvalidState)?;
        if self.chunks {
            if bytes.is_empty() {
                return Err(PluginError::InvalidState);
            }
            let status = self.set_native_chunk(0, bytes);
            if status < 0 || status == 0 && !self.native_chunk(0)?.matches(bytes) {
                return Err(PluginError::InvalidState);
            }
        } else {
            if bytes.len() != self.info.parameters.len() * size_of::<f32>() {
                return Err(PluginError::InvalidState);
            }
            let values = bytes
                .as_chunks::<4>()
                .0
                .iter()
                .copied()
                .map(f32::from_le_bytes);
            if values.clone().any(|value| !(0.0..=1.0).contains(&value)) {
                return Err(PluginError::InvalidState);
            }
            for (id, value) in values.enumerate() {
                self.set_parameter(id as u32, value)?;
            }
        }
        Ok(())
    }

    fn reset(&mut self) -> Result<(), PluginError> {
        self.plugin.stop();
        self.position = 0;
        self.transport = None;
        self.previous_transport = None;
        self.plugin.start();
        Ok(())
    }

    fn set_offline(&mut self, offline: bool) -> Result<(), PluginError> {
        self.offline = offline;
        Ok(())
    }

    #[cfg(target_os = "macos")]
    fn attach_editor(
        &mut self,
        view: &objc2::rc::Retained<objc2_app_kit::NSView>,
    ) -> Result<(u32, u32), PluginError> {
        self.plugin.open_cocoa_editor(view)
    }

    #[cfg(not(target_os = "macos"))]
    fn attach_editor(&mut self, parent: &crate::editor::Parent) -> Result<(), PluginError> {
        self.plugin.open_portable_editor(parent)
    }

    fn idle_editor(&mut self) {
        self.plugin.idle_editor();
    }

    fn detach_editor(&mut self) {
        self.plugin.close_editor();
    }

    fn close(self: Box<Self>) -> Result<(), PluginError> {
        drop(self);
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fractional_rate_is_rejected_before_loading_a_vst2_binary() {
        assert!(matches!(
            Vst2Unit::open(Path::new("missing-vst2-fixture"), PluginId::Vst2(1), 48_000.5),
            Err(PluginError::Rejected(message)) if message == "VST2 requires an integer sample rate"
        ));
    }
}
