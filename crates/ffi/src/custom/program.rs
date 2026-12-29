// SPDX-License-Identifier: AGPL-3.0-only
// Adapted from Nota's nota_engine_custom.cpp.
// Copyright (c) 2026 Nota DAW Team and contributors. See AUTHORS.

use std::collections::HashMap;
use std::ffi::c_char;
use std::io::Read;
use std::ptr;
use std::slice;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, LazyLock, Mutex};

use ndms_custom::{Approval, Error, Kind, Program, ProgramDescription, SavedState};
use ndms_engine::custom::{
    CustomPrograms, CustomSample, CustomTelemetry, DIGEST_FIELD, INSTANCE_FIELD,
};
use serde_json::{Value, json};

use super::{valid_pointer, write_text};
use crate::state::{Engine, MASTER_TRACK_ID};
use crate::{NotaEngine, NotaResult, access, change, guarded};

const MAX_BYTES: usize = 2 << 20;
const MAX_HANDLES: usize = 128;
const MAX_PROGRAM_STORAGE: usize = 32 << 20;
const MAX_INSTANCES: usize = 512;
const MAX_ASSET_SAMPLES: usize = (16 << 20) / size_of::<f32>();
const DISABLED_FIELD: &str = "ndmsCustomDisabled";

#[repr(C)]
pub struct NotaCustomError {
    code: i32,
    code_offset: i32,
    message: [c_char; 256],
}

const _: () = {
    assert!(size_of::<NotaCustomError>() == 264);
    assert!(align_of::<NotaCustomError>() == 4);
    assert!(std::mem::offset_of!(NotaCustomError, code) == 0);
    assert!(std::mem::offset_of!(NotaCustomError, code_offset) == 4);
    assert!(std::mem::offset_of!(NotaCustomError, message) == 8);
};

#[repr(C)]
pub struct NotaCustomProgram {
    _opaque: [u8; 0],
}

struct Verified {
    description: ProgramDescription,
    bytes: Arc<[u8]>,
}

static NEXT: AtomicUsize = AtomicUsize::new(1);
static PROGRAMS: LazyLock<Mutex<HashMap<usize, Verified>>> = LazyLock::new(Mutex::default);

struct DeviceData {
    verified: Option<Verified>,
    samples: [Option<CustomSample>; 8],
    approval: Option<Approval>,
    telemetry: Arc<CustomTelemetry>,
}

impl Default for DeviceData {
    fn default() -> Self {
        Self {
            verified: None,
            samples: std::array::from_fn(|_| None),
            approval: None,
            telemetry: Arc::default(),
        }
    }
}

#[derive(Default)]
pub(crate) struct CustomState {
    pub(crate) programs: CustomPrograms,
    data: HashMap<u64, DeviceData>,
    next: u64,
}

impl Drop for CustomState {
    fn drop(&mut self) {
        for data in self.data.values() {
            if let Some(approval) = &data.approval {
                approval.revoke();
            }
        }
    }
}

impl CustomState {
    fn new_id(&mut self) -> Result<u64, NotaResult> {
        if self.data.len() >= MAX_INSTANCES {
            return Err(NotaResult::InvalidArg);
        }
        self.data.try_reserve(1).map_err(|_| NotaResult::Unknown)?;
        self.next = self.next.checked_add(1).ok_or(NotaResult::Unknown)?;
        Ok(self.next)
    }
}

#[derive(Clone, Copy)]
struct Address {
    track: Option<usize>,
    index: usize,
    kind: Kind,
}

impl Address {
    fn resolve(engine: &Engine, track: i32, chain: i32, index: i32) -> Option<Self> {
        let track = if track == MASTER_TRACK_ID {
            None
        } else {
            Some(engine.track_index(track)?)
        };
        let (kind, index) = match (chain, index) {
            (0, -1) if track.is_some() => (Kind::Instrument, 0),
            (0, index) => (Kind::Audio, usize::try_from(index).ok()?),
            (1, index) if track.is_some() => (Kind::Midi, usize::try_from(index).ok()?),
            _ => return None,
        };
        let address = Self { track, index, kind };
        let row = address.read(engine.document().manifest());
        let custom = match kind {
            Kind::Audio => row["builtinKind"].as_i64() == Some(28),
            Kind::Midi => row["kind"].as_i64() == Some(7),
            Kind::Instrument => row["kind"].as_i64() == Some(20),
        };
        custom.then_some(address)
    }

    fn read(self, manifest: &Value) -> &Value {
        let owner = self
            .track
            .map_or(&manifest["master"], |i| &manifest["tracks"][i]);
        match self.kind {
            Kind::Audio => &owner["devices"][self.index],
            Kind::Midi => &owner["midiEffects"][self.index],
            Kind::Instrument => &owner["instrument"],
        }
    }

    fn write(self, manifest: &mut Value) -> &mut Value {
        let owner = if let Some(i) = self.track {
            &mut manifest["tracks"][i]
        } else {
            &mut manifest["master"]
        };
        match self.kind {
            Kind::Audio => &mut owner["devices"][self.index],
            Kind::Midi => &mut owner["midiEffects"][self.index],
            Kind::Instrument => &mut owner["instrument"],
        }
    }

    fn id(self, engine: &Engine) -> Option<u64> {
        self.read(engine.document().manifest())[INSTANCE_FIELD].as_u64()
    }

    fn data(self, engine: &Engine) -> Option<&DeviceData> {
        self.id(engine).and_then(|id| engine.custom.data.get(&id))
    }

    fn state(self, engine: &Engine) -> Result<Option<SavedState>, NotaResult> {
        let row = self.read(engine.document().manifest());
        let Some(reference) = row["state"].as_str() else {
            return Ok(None);
        };
        let path = engine
            .document()
            .resolve_bundle_file(reference)
            .map_err(|_| NotaResult::InvalidArg)?;
        let mut bytes = Vec::new();
        std::fs::File::open(path)
            .and_then(|file| file.take(1025).read_to_end(&mut bytes))
            .map_err(|_| NotaResult::InvalidArg)?;
        if bytes.len() > 1024 {
            return Err(NotaResult::InvalidArg);
        }
        SavedState::from_bytes(&bytes)
            .map(Some)
            .map_err(|_| NotaResult::InvalidArg)
    }

    fn save(
        self,
        engine: &mut Engine,
        id: u64,
        state: &SavedState,
        digest: Option<&str>,
        checkpoint: bool,
    ) -> Result<(), NotaResult> {
        let bytes = state.to_bytes();
        engine.edit_document(checkpoint, |doc| {
            let (doc, reference) = doc
                .with_plugin_state(&bytes)
                .map_err(|_| NotaResult::InvalidArg)?;
            let mut manifest = doc.manifest().clone();
            let row = self.write(&mut manifest);
            row[INSTANCE_FIELD] = json!(id);
            row["state"] = json!(reference);
            if let Some(digest) = digest {
                row[DIGEST_FIELD] = json!(digest);
                row[DISABLED_FIELD] = json!(true);
            }
            if !checkpoint && row[DIGEST_FIELD].is_null() {
                row[DISABLED_FIELD] = json!(true);
            }
            let doc = doc
                .with_manifest(manifest)
                .map_err(|_| NotaResult::InvalidArg)?;
            Ok((doc, ()))
        })
    }
}

/// A Custom address without an active, matching approval exposes no CV slots.
/// Metadata and saved values are read on the control thread only.
pub(crate) fn cv_slots(
    engine: &Engine,
    track: i32,
    chain: i32,
    index: i32,
) -> Option<Vec<Option<f32>>> {
    let address = Address::resolve(engine, track, chain, index)?;
    let row = address.read(engine.document().manifest());
    let verified = address
        .data(engine)
        .filter(|data| data.approval.is_some())
        .and_then(|data| data.verified.as_ref())
        .filter(|program| {
            row[DISABLED_FIELD].as_bool() != Some(true)
                && program.description.kind == address.kind
                && row[DIGEST_FIELD].as_str()
                    == Some(program.description.digest.to_string().as_str())
        });
    let Some(program) = verified else {
        return Some(Vec::new());
    };
    let Ok(Some(state)) = address.state(engine) else {
        return Some(Vec::new());
    };
    let mut slots = Vec::new();
    for parameter in &program.description.parameters {
        let index = usize::from(parameter.slot);
        let value = row["params"]
            .get(index)
            .and_then(Value::as_f64)
            .map(|value| value as f32)
            .or_else(|| {
                state
                    .values()
                    .iter()
                    .find_map(|&(id, value)| (id == parameter.id).then_some(value))
            })
            .unwrap_or_else(|| parameter.normalized(parameter.default) as f32);
        if slots.len() <= index {
            slots.resize(index + 1, None);
        }
        slots[index] = Some(value.clamp(0.0, 1.0));
    }
    Some(slots)
}

fn error_code(error: &Error) -> (i32, i32) {
    match error {
        Error::Format(
            "expected NCDP version 1" | "unknown device kind" | "unknown program flags",
        ) => (1, -1),
        Error::Format("unknown opcode") => (3, -1),
        Error::Format(
            "entry role or register count"
            | "entry role"
            | "duplicate entry role"
            | "missing processing entry",
        ) => (8, -1),
        Error::Instruction {
            instruction,
            reason,
        } => {
            let code = match *reason {
                "register out of range" | "immediate or opcode is invalid for this entry" => 4,
                "branch enters a loop body" | "branch overflow" | "branch leaves its block" => 5,
                "loop bounds or nesting" => 6,
                "intrinsic register window" => 7,
                _ => 3,
            };
            (code, *instruction as i32)
        }
        Error::Intrinsic(_)
        | Error::Format("intrinsic state size" | "intrinsic states overlap") => (7, -1),
        Error::Limit("static instruction cost" | "aggregate processing cost per block") => (9, -1),
        Error::Limit(_) => (10, -1),
        _ => (2, -1),
    }
}

unsafe fn report(output: *mut NotaCustomError, error: Option<&Error>) {
    if !valid_pointer(output) {
        return;
    }
    let (code, code_offset) = error.map_or((0, -1), error_code);
    let mut info = NotaCustomError {
        code,
        code_offset,
        message: [0; 256],
    };
    if let Some(error) = error {
        unsafe { write_text(info.message.as_mut_ptr(), 256, &error.to_string()) };
    }
    unsafe { ptr::write(output, info) };
}

/// # Safety
/// A non-null output of positive capacity names a writable buffer of that capacity.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn nota_engine_custom_intrinsics_json(
    _engine: *mut NotaEngine,
    kind: i32,
    output: *mut c_char,
    capacity: i32,
) -> i32 {
    guarded(0, || {
        use ndms_custom::intrinsics::{Rate, all};
        let catalog: Vec<_> = all().iter().filter(|intrinsic| {
            intrinsic.is_supported() && intrinsic.kinds & (1 << (kind & 3)) != 0
        }).map(|i| {
            let args: Vec<_> = i.args.iter().map(|arg| arg.default.map_or_else(
                || json!({"name": arg.name}),
                |default| json!({"name": arg.name, "default": default}),
            )).collect();
            let rate = match i.rate { Rate::Any => "any", Rate::Sample => "sample", Rate::Event => "event", Rate::Block => "block" };
            json!({"id": i.id, "name": i.name, "family": i.family, "args": args, "outputs": i.outputs,
                "state": i.state, "cost": i.cost, "rate": rate, "description": i.description})
        }).collect();
        let text = serde_json::to_string(&catalog).unwrap_or_default();
        unsafe { write_text(output, capacity, &text) };
        text.len() as i32
    })
}

/// # Safety
/// A non-null byte pointer identifies the indicated initialized bytes for positive length.
/// A non-null error pointer identifies a writable, aligned record distinct from the input.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn nota_engine_custom_program_load(
    _engine: *mut NotaEngine,
    bytes: *const u8,
    length: i32,
    error: *mut NotaCustomError,
) -> *mut NotaCustomProgram {
    guarded(ptr::null_mut(), || {
        let result = (|| {
            if bytes.is_null() || length < 15 {
                return Err(Error::Format("expected NCDP version 1"));
            }
            let length = length as usize;
            if length > MAX_BYTES {
                return Err(Error::Limit("program bytes"));
            }
            let input = unsafe { slice::from_raw_parts(bytes, length) };
            let description = ndms_custom::inspect_bytes(input)?;
            let mut programs = PROGRAMS
                .lock()
                .map_err(|_| Error::Limit("program handles"))?;
            if programs.len() >= MAX_HANDLES
                || programs
                    .values()
                    .map(|program| program.bytes.len())
                    .sum::<usize>()
                    + length
                    > MAX_PROGRAM_STORAGE
            {
                return Err(Error::Limit("program handles"));
            }
            let token = NEXT
                .fetch_update(Ordering::Relaxed, Ordering::Relaxed, |id| id.checked_add(1))
                .map_err(|_| Error::Limit("program handles"))?;
            programs.insert(
                token,
                Verified {
                    description,
                    bytes: Arc::from(input),
                },
            );
            Ok(ptr::without_provenance_mut(token))
        })();
        unsafe { report(error, result.as_ref().err()) };
        result.unwrap_or(ptr::null_mut())
    })
}

fn take(program: *mut NotaCustomProgram) -> Option<Verified> {
    PROGRAMS.lock().ok()?.remove(&program.addr())
}

#[unsafe(no_mangle)]
pub extern "C" fn nota_engine_custom_program_free(program: *mut NotaCustomProgram) {
    guarded((), || drop(take(program)));
}

#[unsafe(no_mangle)]
pub extern "C" fn nota_engine_custom_set(
    handle: *mut NotaEngine,
    track: i32,
    chain: i32,
    index: i32,
    program: *mut NotaCustomProgram,
    checkpoint: i32,
) -> NotaResult {
    guarded(NotaResult::Unknown, || {
        let Some(verified) = take(program) else {
            return NotaResult::InvalidArg;
        };
        change(handle, |engine| {
            let addr =
                Address::resolve(engine, track, chain, index).ok_or(NotaResult::InvalidArg)?;
            if addr.kind != verified.description.kind {
                return Err(NotaResult::InvalidArg);
            }
            if addr
                .data(engine)
                .and_then(|data| data.verified.as_ref())
                .is_some_and(|previous| previous.description.digest == verified.description.digest)
            {
                return Ok(());
            }
            let used: usize = engine
                .custom
                .data
                .values()
                .filter_map(|data| data.verified.as_ref())
                .map(|program| program.bytes.len())
                .sum();
            if used + verified.bytes.len() > MAX_PROGRAM_STORAGE {
                return Err(NotaResult::InvalidArg);
            }
            let previous = addr.state(engine)?;
            let previous_samples = addr
                .data(engine)
                .map(|data| data.samples.clone())
                .unwrap_or_default();
            let values = verified
                .description
                .parameters
                .iter()
                .map(|parameter| {
                    let previous = previous.as_ref().and_then(|state| {
                        state
                            .values()
                            .iter()
                            .find(|(id, _)| *id == parameter.id)
                            .map(|(_, value)| *value)
                    });
                    (
                        parameter.id,
                        previous.unwrap_or_else(|| parameter.normalized(parameter.default) as f32),
                    )
                })
                .collect();
            let samples = if addr.kind == Kind::Instrument {
                Some(
                    previous
                        .as_ref()
                        .and_then(|state| state.sample_fingerprints().copied())
                        .unwrap_or_default(),
                )
            } else {
                None
            };
            let state =
                SavedState::from_parts(verified.description.source_fingerprint, values, samples)
                    .map_err(|_| NotaResult::InvalidArg)?;
            let id = engine.custom.new_id()?;
            let digest = verified.description.digest.to_string();
            addr.save(engine, id, &state, Some(&digest), checkpoint != 0)?;
            engine.custom.data.insert(
                id,
                DeviceData {
                    verified: Some(verified),
                    samples: previous_samples,
                    ..DeviceData::default()
                },
            );
            Ok(())
        })
    })
}

#[unsafe(no_mangle)]
pub extern "C" fn nota_engine_custom_set_trusted(
    handle: *mut NotaEngine,
    track: i32,
    chain: i32,
    index: i32,
    trusted: i32,
) {
    access(handle, (), (), |engine| {
        let Some(addr) = Address::resolve(engine, track, chain, index) else {
            return;
        };
        let Some(id) = addr.id(engine) else {
            return;
        };
        let Some(data) = engine.custom.data.get_mut(&id) else {
            return;
        };
        let Some(verified) = &data.verified else {
            return;
        };
        if trusted != 0 && data.approval.is_some() {
            return;
        }
        if trusted == 0 {
            if let Some(approval) = data.approval.take() {
                approval.revoke();
            }
            engine.custom.programs.remove(id);
        } else {
            let approval = Approval::for_reviewed_digest(verified.description.digest);
            let Ok(program) = Program::load(&verified.bytes, Some(approval.clone())) else {
                return;
            };
            if engine
                .custom
                .programs
                .register(
                    id,
                    program,
                    data.samples.clone(),
                    Arc::clone(&data.telemetry),
                )
                .is_err()
            {
                return;
            }
            data.approval = Some(approval);
        }
        let _ = engine.edit_live_manifest(|manifest| {
            addr.write(manifest)[DISABLED_FIELD] = json!(trusted == 0);
            Ok(())
        });
        engine.replace_renderer(false);
    });
}

fn digest_at(addr: Address, engine: &Engine, running: bool) -> Result<[u8; 32], NotaResult> {
    if running
        && addr
            .data(engine)
            .is_none_or(|data| data.telemetry.fault().0 == 4)
    {
        return Ok([0; 32]);
    }
    let fingerprint = addr
        .data(engine)
        .and_then(|data| data.verified.as_ref())
        .map(|verified| verified.description.source_fingerprint);
    if let Some(digest) = fingerprint {
        return Ok(digest);
    }
    Ok(addr
        .state(engine)?
        .map_or([0; 32], |state| *state.source_fingerprint()))
}

/// # Safety
/// The output pointer identifies 32 writable bytes.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn nota_engine_custom_fingerprint(
    handle: *const NotaEngine,
    track: i32,
    chain: i32,
    index: i32,
    which: i32,
    output: *mut u8,
) -> i32 {
    if output.is_null() {
        return 0;
    }
    access(handle, 0, 0, |engine| {
        let Some(addr) = Address::resolve(engine, track, chain, index) else {
            return 0;
        };
        let Ok(digest) = digest_at(addr, engine, which == 1) else {
            return 0;
        };
        unsafe { ptr::copy_nonoverlapping(digest.as_ptr(), output, 32) };
        1
    })
}

/// # Safety
/// A non-null output is aligned and writable as one double.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn nota_engine_custom_param_display(
    handle: *const NotaEngine,
    track: i32,
    chain: i32,
    index: i32,
    slot: i32,
    output: *mut f64,
) -> i32 {
    if !valid_pointer(output) {
        return 0;
    }
    access(handle, 0, 0, |engine| {
        let Some(addr) = Address::resolve(engine, track, chain, index) else {
            return 0;
        };
        let param = addr
            .data(engine)
            .and_then(|data| data.verified.as_ref())
            .and_then(|verified| {
                verified
                    .description
                    .parameters
                    .iter()
                    .find(|p| i32::from(p.slot) == slot)
            });
        let value = param.map_or(0.0, |parameter| {
            let normalized = addr.read(engine.document().manifest())["params"]
                .get(usize::from(parameter.slot))
                .and_then(Value::as_f64)
                .or_else(|| {
                    addr.state(engine).ok().flatten().and_then(|state| {
                        state
                            .values()
                            .iter()
                            .find(|(id, _)| *id == parameter.id)
                            .map(|(_, value)| f64::from(*value))
                    })
                })
                .unwrap_or_else(|| parameter.normalized(parameter.default));
            parameter.display(normalized)
        });
        unsafe { ptr::write(output, value) };
        1
    })
}

#[unsafe(no_mangle)]
pub extern "C" fn nota_engine_custom_load(
    handle: *const NotaEngine,
    track: i32,
    chain: i32,
    index: i32,
) -> f32 {
    access(handle, -1.0, -1.0, |engine| {
        Address::resolve(engine, track, chain, index).map_or(-1.0, |addr| {
            addr.data(engine)
                .filter(|data| data.approval.is_some())
                .map_or(0.0, |data| data.telemetry.load())
        })
    })
}

/// # Safety
/// Each non-null output pointer identifies an aligned writable scalar; outputs do not overlap.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn nota_engine_custom_fault(
    handle: *const NotaEngine,
    track: i32,
    chain: i32,
    index: i32,
    beat: *mut f64,
    overrun_ms: *mut f32,
    instruction: *mut i32,
) -> i32 {
    access(handle, -1, -1, |engine| {
        let Some(addr) = Address::resolve(engine, track, chain, index) else {
            return -1;
        };
        if (!beat.is_null() && !valid_pointer(beat))
            || (!overrun_ms.is_null() && !valid_pointer(overrun_ms))
            || (!instruction.is_null() && !valid_pointer(instruction))
        {
            return -1;
        }
        let (code, at_beat, at_index) = addr.data(engine).map_or((3, 0.0, -1), |data| {
            if data.approval.is_none() {
                (3, 0.0, -1)
            } else {
                data.telemetry.fault()
            }
        });
        unsafe {
            if !beat.is_null() {
                ptr::write(beat, at_beat);
            }
            if !overrun_ms.is_null() {
                ptr::write(overrun_ms, 0.0);
            }
            if !instruction.is_null() {
                ptr::write(instruction, at_index);
            }
        }
        code
    })
}

#[unsafe(no_mangle)]
pub extern "C" fn nota_engine_custom_clear_fault(
    handle: *mut NotaEngine,
    track: i32,
    chain: i32,
    index: i32,
) {
    access(handle, (), (), |engine| {
        if let Some(data) =
            Address::resolve(engine, track, chain, index).and_then(|addr| addr.data(engine))
        {
            data.telemetry.request_clear();
        }
    });
}

/// # Safety
/// For a valid positive capacity the output names that many writable floats.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn nota_engine_custom_tap_read(
    handle: *const NotaEngine,
    track: i32,
    chain: i32,
    index: i32,
    tap: i32,
    output: *mut f32,
    capacity: i32,
) -> i32 {
    if capacity <= 0 || !valid_pointer(output) || !(0..4).contains(&tap) {
        return 0;
    }
    access(handle, 0, 0, |engine| {
        let Some(data) =
            Address::resolve(engine, track, chain, index).and_then(|addr| addr.data(engine))
        else {
            return 0;
        };
        let mut values = [0.0; 512];
        let count = data
            .telemetry
            .read_tap(tap as usize, &mut values[..(capacity as usize).min(512)]);
        unsafe { ptr::copy_nonoverlapping(values.as_ptr(), output, count) };
        count as i32
    })
}

/// # Safety
/// For nonzero frames, input points to `frames * channels` initialized interleaved floats.
/// A non-null fingerprint points to 32 initialized bytes.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn nota_engine_custom_buffer_set(
    handle: *mut NotaEngine,
    track: i32,
    chain: i32,
    index: i32,
    buffer: i32,
    input: *const f32,
    frames: i32,
    channels: i32,
    rate: f64,
    fingerprint: *const u8,
) -> NotaResult {
    guarded(NotaResult::Unknown, || {
        let (Ok(slot), Ok(frames)) = (usize::try_from(buffer), usize::try_from(frames)) else {
            return NotaResult::InvalidArg;
        };
        if slot >= 8 {
            return NotaResult::InvalidArg;
        }
        let fingerprint = if fingerprint.is_null() {
            [0; 32]
        } else {
            unsafe { ptr::read(fingerprint.cast()) }
        };
        let sample = if frames == 0 {
            None
        } else {
            if !(1..=2).contains(&channels)
                || !rate.is_finite()
                || !(8000.0..=384_000.0).contains(&rate)
                || frames as f64 > 30.0 * rate
                || !valid_pointer(input)
            {
                return NotaResult::InvalidArg;
            }
            let channels = channels as usize;
            let Some(count) = frames.checked_mul(channels) else {
                return NotaResult::InvalidArg;
            };
            if count > MAX_ASSET_SAMPLES {
                return NotaResult::InvalidArg;
            }
            let input = unsafe { slice::from_raw_parts(input, count) };
            if input.iter().any(|value| !value.is_finite()) {
                return NotaResult::InvalidArg;
            }
            Some(CustomSample {
                rate: rate.round() as u32,
                channels,
                data: Arc::from(input),
                fingerprint,
            })
        };
        change(handle, |engine| {
            let addr = Address::resolve(engine, track, chain, index)
                .filter(|addr| addr.kind == Kind::Instrument)
                .ok_or(NotaResult::InvalidArg)?;
            let state = addr.state(engine)?;
            let mut wanted = state
                .as_ref()
                .and_then(|state| state.sample_fingerprints().copied())
                .unwrap_or_default();
            wanted[slot] = fingerprint;
            let fingerprint = state
                .as_ref()
                .map_or([0; 32], |state| *state.source_fingerprint());
            let current_params = state.map_or_else(Vec::new, |state| state.values().to_vec());
            let saved = SavedState::from_parts(fingerprint, current_params, Some(wanted))
                .map_err(|_| NotaResult::InvalidArg)?;
            let id = match addr.id(engine) {
                Some(id) if engine.custom.data.contains_key(&id) => id,
                _ => engine.custom.new_id()?,
            };
            let current = engine.custom.data.get(&id);
            let mut samples = current.map(|data| data.samples.clone()).unwrap_or_default();
            samples[slot] = sample;
            let count: usize = samples
                .iter()
                .flatten()
                .map(|sample| sample.data.len())
                .sum();
            if count > MAX_ASSET_SAMPLES {
                return Err(NotaResult::InvalidArg);
            }
            let used: usize = engine
                .custom
                .data
                .iter()
                .filter(|entry| *entry.0 != id)
                .flat_map(|entry| entry.1.samples.iter().flatten())
                .map(|sample| sample.data.len())
                .sum();
            if used + count > 8 * MAX_ASSET_SAMPLES {
                return Err(NotaResult::InvalidArg);
            }
            let running = current.and_then(|data| {
                let verified = data.verified.as_ref()?;
                let approval = data.approval.clone()?;
                Some((
                    Program::load(&verified.bytes, Some(approval)),
                    data.telemetry.clone(),
                ))
            });
            let running = running
                .map(|(program, telemetry)| {
                    program
                        .map(|program| (program, telemetry))
                        .map_err(|_| NotaResult::InvalidArg)
                })
                .transpose()?;
            addr.save(engine, id, &saved, None, false)?;
            if let Some((program, telemetry)) = running {
                engine
                    .custom
                    .programs
                    .register(id, program, samples.clone(), telemetry)
                    .map_err(|_| NotaResult::Unknown)?;
            }
            engine.custom.data.entry(id).or_default().samples = samples;
            Ok(())
        })
    })
}

/// # Safety
/// The output pointer identifies 32 writable bytes.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn nota_engine_custom_buffer_fingerprint(
    handle: *const NotaEngine,
    track: i32,
    chain: i32,
    index: i32,
    buffer: i32,
    which: i32,
    output: *mut u8,
) -> i32 {
    if output.is_null() || !(0..8).contains(&buffer) {
        return 0;
    }
    access(handle, 0, 0, |engine| {
        let Some(addr) = Address::resolve(engine, track, chain, index)
            .filter(|addr| addr.kind == Kind::Instrument)
        else {
            return 0;
        };
        let slot = buffer as usize;
        let fingerprint = if which == 0 {
            let Ok(state) = addr.state(engine) else {
                return 0;
            };
            state
                .and_then(|state| state.sample_fingerprints().map(|slots| slots[slot]))
                .unwrap_or_default()
        } else {
            addr.data(engine)
                .and_then(|data| data.samples[slot].as_ref())
                .map_or([0; 32], |sample| sample.fingerprint)
        };
        unsafe { ptr::copy_nonoverlapping(fingerprint.as_ptr(), output, 32) };
        1
    })
}

/// # Safety
/// A non-null output of positive capacity names a writable buffer of that capacity.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn nota_engine_custom_self_test(output: *mut c_char, capacity: i32) -> i32 {
    guarded(1, || {
        let gain = include_bytes!("../../../custom/tests/fixtures/gain.ncdp");
        let mut failures = 0;
        let mut results = String::new();
        let mut check = |pass: bool, label: &str| {
            if pass {
                results.push_str("PASS ");
            } else {
                failures += 1;
                results.push_str("FAIL ");
            }
            results.push_str(label);
            results.push('\n');
        };
        check(
            ndms_custom::validate_bytes(&gain[..10]).is_err(),
            "malformed bytecode rejected",
        );
        check(
            Program::load(gain, None).is_err(),
            "default execution denied",
        );
        let active = (|| {
            let approval = Approval::for_reviewed_digest(ndms_custom::ProgramDigest::of(gain));
            let program = Program::load(gain, Some(approval.clone())).ok()?;
            let mut runtime = program.prepare(48_000, 128).ok()?;
            let mut frame = [[0.25, -0.125]];
            let live = runtime
                .process_audio(&mut frame, None, ndms_custom::ProcessContext::default())
                .is_ok();
            let unity = frame == [[0.25, -0.125]];
            approval.revoke();
            let revoked =
                runtime.process_audio(&mut frame, None, ndms_custom::ProcessContext::default())
                    == Err(Error::Unapproved);
            Some((live && unity, revoked))
        })()
        .unwrap_or_default();
        check(active.0, "trusted gain renders the verified fixture");
        check(active.1, "revoked fixture stops processing");
        unsafe { write_text(output, capacity, &results) };
        failures
    })
}

/// Fresh native custom slots have no program and cannot run until authorized out of band.
pub(crate) fn empty_row(kind: Kind) -> Value {
    match kind {
        Kind::Audio => {
            json!({"builtinKind": 28, "params": [], "bypassed": false, DISABLED_FIELD: true})
        }
        Kind::Midi => json!({"kind": 7, "params": [], "bypassed": false, DISABLED_FIELD: true}),
        Kind::Instrument => json!({"kind": 20, DISABLED_FIELD: true}),
    }
}

pub(crate) fn empty_state(kind: Kind) -> Vec<u8> {
    SavedState::from_parts(
        [0; 32],
        Vec::new(),
        (kind == Kind::Instrument).then_some([[0; 32]; 8]),
    )
    .expect("valid empty native state")
    .to_bytes()
}

pub(crate) fn restore_legacy(
    engine: &mut Engine,
    track: i32,
    chain: i32,
    index: i32,
    bytes: &[u8],
    checkpoint: bool,
) -> Result<(), NotaResult> {
    let addr = Address::resolve(engine, track, chain, index).ok_or(NotaResult::InvalidArg)?;
    let empty;
    let bytes = if bytes.is_empty() {
        empty = empty_state(addr.kind);
        &empty
    } else {
        bytes
    };
    let state = SavedState::from_bytes(bytes).map_err(|_| NotaResult::InvalidArg)?;
    if addr.kind != Kind::Instrument && state.sample_fingerprints().is_some() {
        return Err(NotaResult::InvalidArg);
    }
    engine.edit_document(checkpoint, |doc| {
        let (doc, reference) = doc
            .with_plugin_state(bytes)
            .map_err(|_| NotaResult::InvalidArg)?;
        let mut manifest = doc.manifest().clone();
        let row = addr
            .write(&mut manifest)
            .as_object_mut()
            .ok_or(NotaResult::InvalidArg)?;
        row.remove(INSTANCE_FIELD);
        row.remove(DIGEST_FIELD);
        row.insert("state".into(), json!(reference));
        row.insert(DISABLED_FIELD.into(), json!(true));
        Ok((
            doc.with_manifest(manifest)
                .map_err(|_| NotaResult::InvalidArg)?,
            (),
        ))
    })
}
