// SPDX-License-Identifier: AGPL-3.0-only
// Copyright (c) 2026 Nota DAW Team and contributors. See AUTHORS and LICENSES/.

use std::borrow::Cow;
use std::ffi::c_char;
use std::fs::File;
use std::io::Read;
use std::ptr;
use std::sync::atomic::{AtomicI32, Ordering};

use ndms_instruments::{Instrument, REGISTRATIONS, Registration};
#[cfg(any(
    unix,
    all(windows, any(target_arch = "x86_64", target_arch = "aarch64"))
))]
use ndms_plugins::PluginState;
use ndms_project::ProjectDocument;
use ndms_racks::links::{CvTarget, LinkOwner};
use ndms_racks::{Child, Payload, RackKind, RackState};
use serde_json::{Value, json};

#[cfg(any(
    unix,
    all(windows, any(target_arch = "x86_64", target_arch = "aarch64"))
))]
use super::runtime;
use super::{autoload_blocked, cached_string, catalog, parameter};
use crate::state::{Engine, MASTER_TRACK_ID};
use crate::{NotaEngine, NotaResult, access, change};

const FROZEN_REASON: i32 = 5;
const FAILED_STATE: i32 = 4;
const BLOB_MAX: usize = 128 * 1024 * 1024;
const PREVIEW_MAX: usize = 4 * 1024 * 1024;

#[derive(Clone, Copy)]
enum Target {
    Instrument(usize),
    MainEffect(usize),
    TrackEffect(usize, usize),
}

impl Target {
    fn new(engine: &Engine, track: i32, device: i32) -> Option<Self> {
        if track == MASTER_TRACK_ID {
            return Some(Self::MainEffect(usize::try_from(device).ok()?));
        }
        let track = engine.track_index(track)?;
        Some(if device < 0 {
            Self::Instrument(track)
        } else {
            Self::TrackEffect(track, device as usize)
        })
    }

    fn read(self, manifest: &Value) -> Option<&Value> {
        let device = match self {
            Self::Instrument(track) => &manifest["tracks"][track]["instrument"],
            Self::MainEffect(index) => &manifest["master"]["devices"][index],
            Self::TrackEffect(track, index) => &manifest["tracks"][track]["devices"][index],
        };
        device.is_object().then_some(device)
    }

    fn edit(self, manifest: &mut Value) -> Option<&mut Value> {
        self.read(manifest)?;
        Some(match self {
            Self::Instrument(track) => &mut manifest["tracks"][track]["instrument"],
            Self::MainEffect(index) => &mut manifest["master"]["devices"][index],
            Self::TrackEffect(track, index) => &mut manifest["tracks"][track]["devices"][index],
        })
    }

    fn kind(self, device: &Value) -> Option<i32> {
        let value = match self {
            Self::Instrument(_) => &device["kind"],
            Self::TrackEffect(_, _) | Self::MainEffect(_) => &device["builtinKind"],
        };
        i32::try_from(value.as_i64()?).ok()
    }

    fn rack(self, kind: i32) -> Option<RackKind> {
        match (self, kind) {
            (Self::Instrument(_), 3) => Some(RackKind::Instrument),
            (Self::Instrument(_), 4) => Some(RackKind::Drum),
            (Self::MainEffect(_) | Self::TrackEffect(_, _), 5) => Some(RackKind::Audio),
            _ => None,
        }
    }

    fn registration(self, device: &Value) -> Option<&'static Registration> {
        let Self::Instrument(_) = self else {
            return None;
        };
        let kind = self.kind(device)?;
        REGISTRATIONS
            .iter()
            .find(|registration| registration.kind == kind)
    }
}

fn query<T: Copy>(
    engine: *const NotaEngine,
    track: i32,
    device: i32,
    fallback: T,
    read: impl FnOnce(&ProjectDocument, Target, &Value) -> Option<T>,
) -> T {
    access(engine, fallback, fallback, |engine| {
        let document = engine.document();
        (|| {
            let target = Target::new(engine, track, device)?;
            read(document, target, target.read(document.manifest())?)
        })()
        .unwrap_or(fallback)
    })
}

pub(super) fn read_blob(
    document: &ProjectDocument,
    device: &Value,
    field: &str,
    limit: usize,
) -> Option<Vec<u8>> {
    let Some(reference) = device[field].as_str().filter(|value| !value.is_empty()) else {
        return Some(Vec::new());
    };
    if let Some(bytes) = document.staged_plugin_bytes(reference) {
        return (bytes.len() <= limit).then(|| bytes.to_vec());
    }
    let path = document.resolve_bundle_file(reference).ok()?;
    let mut bytes = Vec::new();
    File::open(path)
        .ok()?
        .take(limit as u64 + 1)
        .read_to_end(&mut bytes)
        .ok()?;
    (bytes.len() <= limit).then_some(bytes)
}

fn twin_blob<'a>(document: &'a ProjectDocument, row: &Value) -> Option<Cow<'a, [u8]>> {
    if let Some(bytes) = row["state"]
        .as_str()
        .and_then(|reference| document.staged_plugin_bytes(reference))
    {
        return Some(Cow::Borrowed(bytes));
    }
    read_blob(document, row, "state", BLOB_MAX).map(Cow::Owned)
}

fn strip_previews(state: &mut RackState) {
    fn clear(child: &mut Child) {
        child.preview.clear();
        if let Payload::Rack(state) = &mut child.payload {
            strip_previews(state);
        }
    }
    for chain in &mut state.chains {
        clear(&mut chain.instrument);
        for child in chain.effects.iter_mut().chain(&mut chain.midi) {
            clear(child);
        }
    }
}

fn state_bytes(
    document: &ProjectDocument,
    target: Target,
    device: &Value,
    previews: bool,
) -> Option<Vec<u8>> {
    if matches!(target, Target::Instrument(_)) && target.kind(device) == Some(18) {
        let raw = twin_blob(document, device)?;
        return ndms_instruments::twin_authoring::TwinProgram::read(
            (!raw.is_empty()).then_some(raw.as_ref()),
        )
        .and_then(|program| program.capture_state())
        .ok();
    }
    let raw = read_blob(document, device, "state", BLOB_MAX)?;
    if matches!(target, Target::Instrument(_))
        && target.kind(device) == Some(ndms_instruments::aurora_authoring::KIND)
        && !device["wavetables"].is_null()
    {
        return ndms_instruments::aurora_authoring::portable_state(document, device, &raw).ok();
    }
    if let Some(kind) = target.kind(device).and_then(|kind| target.rack(kind)) {
        if raw.is_empty() {
            return RackState::empty(kind).encode().ok();
        }
        if !previews {
            let mut parsed = RackState::decode(kind, &raw).ok()?;
            strip_previews(&mut parsed);
            return parsed.encode().ok();
        }
    }
    if matches!(target, Target::Instrument(_)) && target.kind(device) == Some(1) {
        return ndms_instruments::capture_sampler_state(document, device).ok();
    }
    if raw.is_empty()
        && let Some(registration) = target.registration(device)
        && let Ok(params) = ndms_instruments::parameter_values(registration.kind, None)
        && let Some(index) = params.len().checked_sub(1)
    {
        if registration.kind == 10 && device["sampler"]["params"].is_array() {
            return Some(
                params
                    .iter()
                    .enumerate()
                    .flat_map(|(index, default)| {
                        let value = device["sampler"]["params"][index]
                            .as_f64()
                            .map_or(*default, |value| value as f32);
                        value.to_le_bytes()
                    })
                    .collect(),
            );
        }
        return ndms_instruments::with_parameter_value(
            registration.kind,
            None,
            index,
            params[index],
        )
        .ok();
    }
    Some(raw)
}

unsafe fn copy_bytes(bytes: &[u8], out: *mut u8, capacity: i32) -> i32 {
    if !out.is_null() && capacity > 0 {
        unsafe {
            ptr::copy_nonoverlapping(bytes.as_ptr(), out, bytes.len().min(capacity as usize));
        }
    }
    bytes.len() as i32
}

unsafe fn copy_state(bytes: &[u8], out: *mut u8, capacity: i32) -> i32 {
    // The native state getter returns the required capacity without a partial copy.
    let capacity = if capacity >= bytes.len() as i32 {
        capacity
    } else {
        0
    };
    unsafe { copy_bytes(bytes, out, capacity) }
}

/// # Safety
/// A non-null output must be writable for the declared capacity.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn nota_plugin_get_state(
    engine: *const NotaEngine,
    track: i32,
    device: i32,
    out: *mut u8,
    capacity: i32,
) -> i32 {
    unsafe { get_state(engine, track, device, out, capacity, true) }
}

/// # Safety
/// A non-null output must be writable for the declared capacity.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn nota_plugin_get_state_without_previews(
    engine: *const NotaEngine,
    track: i32,
    device: i32,
    out: *mut u8,
    capacity: i32,
) -> i32 {
    unsafe { get_state(engine, track, device, out, capacity, false) }
}

unsafe fn get_state(
    engine: *const NotaEngine,
    track: i32,
    device: i32,
    out: *mut u8,
    capacity: i32,
    previews: bool,
) -> i32 {
    access(engine, 0, 0, |engine| {
        #[cfg(any(
            unix,
            all(windows, any(target_arch = "x86_64", target_arch = "aarch64"))
        ))]
        if let Some(state) = runtime::save_state(engine, track, device) {
            return state.map_or(0, |state| unsafe {
                copy_state(state.as_bytes(), out, capacity)
            });
        }
        #[cfg(any(
            unix,
            all(windows, any(target_arch = "x86_64", target_arch = "aarch64"))
        ))]
        super::rack_editor::capture_rack(engine, track, device.max(-1));
        let read = || {
            let document = engine.document();
            let target = Target::new(engine, track, device)?;
            let bytes = state_bytes(
                document,
                target,
                target.read(document.manifest())?,
                previews,
            )?;
            Some(unsafe { copy_state(&bytes, out, capacity) })
        };
        read().unwrap_or(0)
    })
}

fn put_blob(
    document: &ProjectDocument,
    target: Target,
    field: &str,
    bytes: &[u8],
    serial: Option<i32>,
) -> Result<ProjectDocument, NotaResult> {
    if field == "state"
        && !bytes.is_empty()
        && let Target::Instrument(index) = target
        && let Some(row) = target.read(document.manifest())
        && target.kind(row) == Some(18)
    {
        return crate::track_instrument::twin::replace_state(document, index, bytes);
    }
    let (document, reference) = if bytes.is_empty() {
        (document.clone(), None)
    } else {
        let (document, reference) = document
            .with_plugin_state(bytes)
            .map_err(|_| NotaResult::Unknown)?;
        (document, Some(reference))
    };
    let mut manifest = document.manifest().clone();
    let device = target
        .edit(&mut manifest)
        .and_then(Value::as_object_mut)
        .ok_or(NotaResult::InvalidArg)?;
    if let Some(reference) = reference {
        device.insert(field.to_owned(), json!(reference));
    } else {
        device.remove(field);
    }
    if let Some(serial) = serial {
        if serial == 0 {
            device.remove("ndmsPreviewSerial");
        } else {
            device.insert("ndmsPreviewSerial".into(), json!(serial));
        }
    }
    document
        .with_manifest(manifest)
        .map_err(|_| NotaResult::InvalidArg)
}

#[cfg(any(
    unix,
    all(windows, any(target_arch = "x86_64", target_arch = "aarch64"))
))]
pub(super) fn persist_effect_state(
    engine: &mut Engine,
    track: i32,
    slot: i32,
    bytes: &[u8],
) -> Result<(), NotaResult> {
    let target = Target::new(engine, track, slot).ok_or(NotaResult::InvalidArg)?;
    let document = engine.document();
    let row = target
        .read(document.manifest())
        .ok_or(NotaResult::InvalidArg)?;
    if read_blob(document, row, "state", PluginState::MAX_BYTES).as_deref() == Some(bytes) {
        return Ok(());
    }
    let edited = put_blob(document, target, "state", bytes, None)?;
    engine.edit_document(false, |_| Ok((edited, ())))
}

fn validate_state(
    document: &ProjectDocument,
    target: Target,
    device: &Value,
    bytes: &[u8],
    rate: f64,
) -> Result<(), NotaResult> {
    let kind = target.kind(device).ok_or(NotaResult::InvalidArg)?;
    if kind == -1 && device["pluginId"].as_str().is_some_and(|id| !id.is_empty()) {
        return Ok(());
    }
    if let Some(rack) = target.rack(kind) {
        return RackState::decode(rack, bytes)
            .map(drop)
            .map_err(|_| NotaResult::Unknown);
    }
    let mut candidate = device.clone();
    candidate["bypassed"] = json!(false);
    match target {
        Target::Instrument(_) => {
            Instrument::prepare_with_state(document, &candidate, Some(bytes), rate)
                .map(drop)
                .map_err(|_| NotaResult::Unknown)
        }
        Target::MainEffect(_) | Target::TrackEffect(_, _) => {
            ndms_effects::Effect::prepare_with_state(&candidate, Some(bytes), rate, 256)
                .map(drop)
                .map_err(|_| NotaResult::Unknown)
        }
    }
}

/// # Safety
/// A non-null data pointer must be readable for `size` bytes when size is positive.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn nota_plugin_set_state(
    engine: *mut NotaEngine,
    track: i32,
    device: i32,
    data: *const u8,
    size: i32,
) -> NotaResult {
    change(engine, |engine| {
        let target = Target::new(engine, track, device).ok_or(NotaResult::Unknown)?;
        let size = usize::try_from(size).map_err(|_| NotaResult::Unknown)?;
        if size > BLOB_MAX || (size != 0 && data.is_null()) {
            return Err(NotaResult::Unknown);
        }
        #[cfg(any(
            unix,
            all(windows, any(target_arch = "x86_64", target_arch = "aarch64"))
        ))]
        if size != 0 {
            let bytes = unsafe { std::slice::from_raw_parts(data, size) };
            if let Some(result) = runtime::restore_state(engine, track, device, bytes) {
                return result;
            }
        }
        if let Target::Instrument(index) = target
            && size > 0
            && target
                .read(engine.document().manifest())
                .and_then(|device| target.kind(device))
                == Some(17)
        {
            let bytes = unsafe { std::slice::from_raw_parts(data, size) };
            return crate::instruments::mosaic::restore_state(engine, track, index, bytes)
                .map_err(|_| NotaResult::Unknown);
        }
        let rate = engine.sample_rate();
        engine.edit_document(true, |document| {
            let device = target
                .read(document.manifest())
                .ok_or(NotaResult::Unknown)?;
            if size == 0 {
                return Ok((document.clone(), ()));
            }
            let bytes = unsafe { std::slice::from_raw_parts(data, size) };
            if let Target::Instrument(track) = target
                && target.kind(device) == Some(5)
            {
                let edited = crate::instruments::aurora::apply_state(document, track, bytes)
                    .map_err(|_| NotaResult::Unknown)?;
                return Ok((edited, ()));
            }
            if matches!(target, Target::Instrument(_)) && target.kind(device) == Some(18) {
                let Some(bytes) = ndms_instruments::twin_authoring::TwinProgram::from_instrument(
                    document, device,
                )
                .and_then(|program| program.restored_state(bytes))
                .map_err(|_| NotaResult::Unknown)?
                else {
                    return Ok((document.clone(), ()));
                };
                return Ok((put_blob(document, target, "state", &bytes, None)?, ()));
            }
            let restored;
            let bytes = if matches!(target, Target::Instrument(_)) && target.kind(device) == Some(1)
            {
                restored = ndms_instruments::restored_sampler_state(document, device, bytes)
                    .map_err(|_| NotaResult::Unknown)?;
                restored.as_slice()
            } else {
                bytes
            };
            validate_state(document, target, device, bytes, rate)?;
            Ok((put_blob(document, target, "state", bytes, None)?, ()))
        })?;
        if size > 0
            && let Target::Instrument(index) = target
            && target
                .read(engine.document().manifest())
                .and_then(|device| target.kind(device))
                == Some(12)
        {
            engine.mark_rhythm_edit(index);
        }
        Ok(())
    })
}

/// # Safety
/// A non-null output must be writable for the declared capacity.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn nota_plugin_preview_get(
    engine: *const NotaEngine,
    track: i32,
    device: i32,
    out: *mut u8,
    capacity: i32,
) -> i32 {
    query(engine, track, device, 0, |document, _, device| {
        Some(unsafe {
            copy_bytes(
                &read_blob(document, device, "preview", PREVIEW_MAX)?,
                out,
                capacity,
            )
        })
    })
}

static PREVIEW_SERIAL: AtomicI32 = AtomicI32::new(1);

/// # Safety
/// A non-null data pointer must be readable for `size` bytes when size is positive.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn nota_plugin_preview_set(
    engine: *mut NotaEngine,
    track: i32,
    device: i32,
    data: *const u8,
    size: i32,
) -> NotaResult {
    change(engine, |engine| {
        let target = Target::new(engine, track, device).ok_or(NotaResult::InvalidArg)?;
        let size = usize::try_from(size).map_err(|_| NotaResult::InvalidArg)?;
        if size > PREVIEW_MAX || (size != 0 && data.is_null()) {
            return Err(NotaResult::InvalidArg);
        }
        let (bytes, serial) = if size == 0 {
            (&[][..], 0)
        } else {
            let serial = PREVIEW_SERIAL
                .fetch_update(Ordering::Relaxed, Ordering::Relaxed, |next| {
                    next.checked_add(1)
                })
                .map_err(|_| NotaResult::Unknown)?;
            (unsafe { std::slice::from_raw_parts(data, size) }, serial)
        };
        engine.edit_document(false, |document| {
            Ok((
                put_blob(document, target, "preview", bytes, Some(serial))?,
                (),
            ))
        })
    })
}

#[unsafe(no_mangle)]
pub extern "C" fn nota_plugin_preview_serial(
    engine: *const NotaEngine,
    track: i32,
    device: i32,
) -> i32 {
    query(engine, track, device, 0, |_, _, device| {
        i32::try_from(device["ndmsPreviewSerial"].as_i64()?).ok()
    })
}

fn frozen_device(index: i32, instrument: bool) -> Option<Value> {
    let entry = catalog::entry(index)?;
    if entry.instrument != instrument || !autoload_blocked(&entry.identifier) {
        return None;
    }
    let mut row =
        json!({"pluginId":entry.identifier,"bypassed":true,"ndmsPluginLoadReason":FROZEN_REASON});
    row[if instrument { "kind" } else { "builtinKind" }] = json!(-1);
    Some(row)
}

#[unsafe(no_mangle)]
pub extern "C" fn nota_engine_add_plugin_instrument_track(
    engine: *mut NotaEngine,
    index: i32,
) -> i32 {
    access(engine, 0, 0, |engine| {
        let Some(instrument) = frozen_device(index, true) else {
            return 0;
        };
        engine
            .add_track_row(json!({"type":1,"instrument":instrument}))
            .unwrap_or(0)
    })
}

#[unsafe(no_mangle)]
pub extern "C" fn nota_track_set_instrument_plugin(
    engine: *mut NotaEngine,
    track: i32,
    index: i32,
) -> NotaResult {
    change(engine, |engine| {
        let track = engine.track_index(track).ok_or(NotaResult::Unknown)?;
        let instrument = frozen_device(index, true).ok_or(NotaResult::Unknown)?;
        engine.edit_manifest(|manifest| {
            if manifest["tracks"][track]["type"].as_i64() != Some(1) {
                return Err(NotaResult::Unknown);
            }
            manifest["tracks"][track]["instrument"] = instrument;
            Ok(())
        })
    })
}

#[unsafe(no_mangle)]
pub extern "C" fn nota_track_add_effect_plugin(
    engine: *mut NotaEngine,
    track: i32,
    index: i32,
) -> i32 {
    access(engine, -1, -1, |engine| {
        if let Some(effect) = frozen_device(index, false) {
            return append_effect(engine, track, effect).unwrap_or(-1);
        }
        #[cfg(any(
            unix,
            all(windows, any(target_arch = "x86_64", target_arch = "aarch64"))
        ))]
        if let Some(entry) = catalog::entry(index) {
            return runtime::approved_binary_insert(engine, track, &entry)
                .or_else(|| runtime::approved_stock_insert(engine, track, &entry))
                .unwrap_or(-1);
        }
        -1
    })
}

pub(super) fn append_effect(
    engine: &mut Engine,
    track: i32,
    effect: Value,
) -> Result<i32, NotaResult> {
    let track_index = engine.track_index(track);
    engine.edit_manifest(|manifest| {
        let bus = if track == MASTER_TRACK_ID {
            &mut manifest["master"]
        } else {
            &mut manifest["tracks"][track_index.ok_or(NotaResult::InvalidArg)?]
        };
        if bus["devices"].is_null() {
            bus["devices"] = json!([]);
        }
        let effects = bus["devices"]
            .as_array_mut()
            .ok_or(NotaResult::InvalidArg)?;
        let index = i32::try_from(effects.len()).map_err(|_| NotaResult::InvalidArg)?;
        effects.push(effect);
        Ok(index)
    })
}

#[unsafe(no_mangle)]
pub extern "C" fn nota_device_plugin_load_state(
    engine: *const NotaEngine,
    track: i32,
    device: i32,
) -> i32 {
    access(engine, 0, 0, |engine| {
        #[cfg(any(
            unix,
            all(windows, any(target_arch = "x86_64", target_arch = "aarch64"))
        ))]
        if let Some((state, _, _)) = runtime::status_runtime(engine, track, device) {
            return state;
        }
        Target::new(engine, track, device)
            .and_then(|target| target.read(engine.document().manifest()))
            .map_or(0, |row| {
                if row["ndmsPluginLoadReason"].as_i64().is_some() {
                    FAILED_STATE
                } else {
                    0
                }
            })
    })
}

#[unsafe(no_mangle)]
pub extern "C" fn nota_device_plugin_load_reason_code(
    engine: *const NotaEngine,
    track: i32,
    device: i32,
) -> i32 {
    access(engine, 0, 0, |engine| {
        #[cfg(any(
            unix,
            all(windows, any(target_arch = "x86_64", target_arch = "aarch64"))
        ))]
        if let Some((_, reason, _)) = runtime::status_runtime(engine, track, device) {
            return reason;
        }
        Target::new(engine, track, device)
            .and_then(|target| target.read(engine.document().manifest()))
            .and_then(|row| row["ndmsPluginLoadReason"].as_i64())
            .and_then(|reason| i32::try_from(reason).ok())
            .unwrap_or(0)
    })
}

#[unsafe(no_mangle)]
pub extern "C" fn nota_device_plugin_load_reason_arg(
    engine: *const NotaEngine,
    track: i32,
    device: i32,
) -> *const c_char {
    access(engine, c"".as_ptr(), c"".as_ptr(), |engine| {
        #[cfg(any(
            unix,
            all(windows, any(target_arch = "x86_64", target_arch = "aarch64"))
        ))]
        if let Some((_, _, detail)) = runtime::status_runtime(engine, track, device) {
            return cached_string(detail);
        }
        let detail = Target::new(engine, track, device)
            .and_then(|target| target.read(engine.document().manifest()))
            .and_then(|row| row["ndmsPluginLoadArgument"].as_str())
            .unwrap_or_default();
        cached_string(detail)
    })
}

#[unsafe(no_mangle)]
pub extern "C" fn nota_track_instrument_plugin_id(
    engine: *const NotaEngine,
    track: i32,
) -> *const c_char {
    plugin_id(engine, track, -1)
}

#[unsafe(no_mangle)]
pub extern "C" fn nota_track_device_plugin_id(
    engine: *const NotaEngine,
    track: i32,
    device: i32,
) -> *const c_char {
    if device < 0 {
        return c"".as_ptr();
    }
    plugin_id(engine, track, device)
}

fn plugin_id(engine: *const NotaEngine, track: i32, device: i32) -> *const c_char {
    query(engine, track, device, c"".as_ptr(), |_, _, device| {
        Some(cached_string(
            device["pluginId"].as_str().unwrap_or_default(),
        ))
    })
}

#[unsafe(no_mangle)]
pub extern "C" fn nota_plugin_param_count(
    engine: *const NotaEngine,
    track: i32,
    device: i32,
) -> i32 {
    access(engine, 0, 0, |engine| {
        #[cfg(any(
            unix,
            all(windows, any(target_arch = "x86_64", target_arch = "aarch64"))
        ))]
        if let Some(host) = runtime::attached(engine, track, device) {
            return host.info().parameters.len() as i32;
        }
        let result = || {
            let target = Target::new(engine, track, device)?;
            let row = target.read(engine.document().manifest())?;
            Some(
                if target
                    .kind(row)
                    .and_then(|kind| target.rack(kind))
                    .is_some()
                {
                    8
                } else {
                    target.registration(row)?.parameters.len() as i32
                },
            )
        };
        result().unwrap_or(0)
    })
}

fn with_parameter<T: Copy>(
    engine: *const NotaEngine,
    track: i32,
    slot: i32,
    param: i32,
    fallback: T,
    builtin: impl FnOnce(&ProjectDocument, Target, &Value, usize) -> Option<T>,
    #[cfg(any(
        unix,
        all(windows, any(target_arch = "x86_64", target_arch = "aarch64"))
    ))]
    hosted: impl FnOnce(&mut ndms_plugins::PluginHost, ndms_plugins::ParameterInfo) -> Option<T>,
) -> T {
    access(engine, fallback, fallback, |engine| {
        read_parameter(
            engine,
            track,
            slot,
            param,
            builtin,
            #[cfg(any(
                unix,
                all(windows, any(target_arch = "x86_64", target_arch = "aarch64"))
            ))]
            hosted,
        )
        .unwrap_or(fallback)
    })
}

fn read_parameter<T>(
    engine: &mut Engine,
    track: i32,
    slot: i32,
    param: i32,
    builtin: impl FnOnce(&ProjectDocument, Target, &Value, usize) -> Option<T>,
    #[cfg(any(
        unix,
        all(windows, any(target_arch = "x86_64", target_arch = "aarch64"))
    ))]
    hosted: impl FnOnce(&mut ndms_plugins::PluginHost, ndms_plugins::ParameterInfo) -> Option<T>,
) -> Option<T> {
    let index = usize::try_from(param).ok()?;
    #[cfg(any(
        unix,
        all(windows, any(target_arch = "x86_64", target_arch = "aarch64"))
    ))]
    if let Some(host) = runtime::attached(engine, track, slot) {
        let info = host.info().parameters.get(index)?.clone();
        return hosted(host, info);
    }
    let target = Target::new(engine, track, slot)?;
    builtin(
        engine.document(),
        target,
        target.read(engine.document().manifest())?,
        index,
    )
}

/// A control's own value, without the lane or cable that moves it.
pub(crate) fn authored_value(
    engine: &mut Engine,
    track: i32,
    device: i32,
    param: i32,
) -> Option<f32> {
    read_parameter(
        engine,
        track,
        device,
        param,
        |doc, target, row, index| parameter_value(doc, target, row, track, index),
        #[cfg(any(
            unix,
            all(windows, any(target_arch = "x86_64", target_arch = "aarch64"))
        ))]
        |host, info| Some(normalized(host.parameter(info.id).ok()?, &info)),
    )
}

/// The song with a built-in instrument's control set to `value`. Hosted controls are not in it.
pub(crate) fn with_instrument_value(
    engine: &Engine,
    track: i32,
    param: i32,
    value: f32,
) -> Result<ProjectDocument, NotaResult> {
    let document = engine.document();
    let target = Target::new(engine, track, -1).ok_or(NotaResult::InvalidArg)?;
    let index = usize::try_from(param).map_err(|_| NotaResult::InvalidArg)?;
    let builtin = target
        .read(document.manifest())
        .and_then(|device| target.registration(device))
        .is_some_and(|registration| index < registration.parameters.len());
    if !builtin {
        return Ok(document.clone());
    }
    put_parameter(document, target, track, index, value.clamp(0.0, 1.0))
}

#[unsafe(no_mangle)]
pub extern "C" fn nota_plugin_param_name(
    engine: *const NotaEngine,
    track: i32,
    device: i32,
    param: i32,
) -> *const c_char {
    with_parameter(
        engine,
        track,
        device,
        param,
        c"".as_ptr(),
        |doc, target, row, index| {
            let kind = target.kind(row)?;
            if let Some(rack) = target.rack(kind) {
                let state = RackState::decode(rack, &state_bytes(doc, target, row, true)?).ok()?;
                let label = state.macro_names.get(index)?;
                return Some(if label.is_empty() {
                    cached_string(&format!("Macro {}", index + 1))
                } else {
                    cached_string(label)
                });
            }
            let id = target.registration(row)?.parameters.get(index)?.id;
            Some(cached_string(&parameter::name(kind, id)?))
        },
        #[cfg(any(
            unix,
            all(windows, any(target_arch = "x86_64", target_arch = "aarch64"))
        ))]
        |_, info| Some(cached_string(&info.name)),
    )
}

#[unsafe(no_mangle)]
pub extern "C" fn nota_plugin_param_text(
    engine: *const NotaEngine,
    track: i32,
    device: i32,
    param: i32,
) -> *const c_char {
    with_parameter(
        engine,
        track,
        device,
        param,
        c"".as_ptr(),
        |doc, target, row, index| {
            let registration = target.registration(row)?;
            let id = registration.parameters.get(index)?.id;
            let value = parameter_value(doc, target, row, track, index)?;
            Some(cached_string(&parameter::text(
                registration.kind,
                id,
                value,
            )?))
        },
        #[cfg(any(
            unix,
            all(windows, any(target_arch = "x86_64", target_arch = "aarch64"))
        ))]
        |host, info| Some(cached_string(&host.parameter_text(info.id).ok()?)),
    )
}

#[unsafe(no_mangle)]
pub extern "C" fn nota_plugin_param_steps(
    engine: *const NotaEngine,
    track: i32,
    device: i32,
    param: i32,
) -> i32 {
    with_parameter(
        engine,
        track,
        device,
        param,
        0,
        |_, target, row, index| {
            let registration = target.registration(row)?;
            Some(parameter::steps(
                registration.kind,
                registration.parameters.get(index)?.id,
            ))
        },
        #[cfg(any(
            unix,
            all(windows, any(target_arch = "x86_64", target_arch = "aarch64"))
        ))]
        |_, _| Some(0),
    )
}

#[unsafe(no_mangle)]
pub extern "C" fn nota_plugin_param_step_text(
    engine: *const NotaEngine,
    track: i32,
    device: i32,
    param: i32,
    step: i32,
) -> *const c_char {
    with_parameter(
        engine,
        track,
        device,
        param,
        c"".as_ptr(),
        |_, target, row, index| {
            let registration = target.registration(row)?;
            let id = registration.parameters.get(index)?.id;
            Some(cached_string(&parameter::step_text(
                registration.kind,
                id,
                step,
            )?))
        },
        #[cfg(any(
            unix,
            all(windows, any(target_arch = "x86_64", target_arch = "aarch64"))
        ))]
        |_, _| None,
    )
}

#[unsafe(no_mangle)]
pub extern "C" fn nota_plugin_param_id(
    engine: *const NotaEngine,
    track: i32,
    device: i32,
    param: i32,
) -> *const c_char {
    with_parameter(
        engine,
        track,
        device,
        param,
        c"".as_ptr(),
        |_, target, row, index| {
            if target
                .kind(row)
                .and_then(|kind| target.rack(kind))
                .is_some()
                && index < 8
            {
                return Some(cached_string(&format!("macro{}", index + 1)));
            }
            let param = target.registration(row)?.parameters.get(index)?;
            Some(cached_string(param.id))
        },
        #[cfg(any(
            unix,
            all(windows, any(target_arch = "x86_64", target_arch = "aarch64"))
        ))]
        |_, info| Some(cached_string(&info.id.to_string())),
    )
}

#[cfg(any(
    unix,
    all(windows, any(target_arch = "x86_64", target_arch = "aarch64"))
))]
pub(crate) fn normalized(native: f32, info: &ndms_plugins::ParameterInfo) -> f32 {
    if info.max > info.min {
        ((native - info.min) / (info.max - info.min)).clamp(0.0, 1.0)
    } else {
        0.0
    }
}

#[unsafe(no_mangle)]
pub extern "C" fn nota_plugin_param_default(
    engine: *const NotaEngine,
    track: i32,
    device: i32,
    param: i32,
) -> f32 {
    with_parameter(
        engine,
        track,
        device,
        param,
        0.0,
        |_, target, row, index| Some(target.registration(row)?.parameters.get(index)?.default),
        #[cfg(any(
            unix,
            all(windows, any(target_arch = "x86_64", target_arch = "aarch64"))
        ))]
        |_, info| Some(normalized(info.default, &info)),
    )
}

fn parameter_value(
    document: &ProjectDocument,
    target: Target,
    device: &Value,
    track: i32,
    index: usize,
) -> Option<f32> {
    if let Some(kind) = target.kind(device).and_then(|kind| target.rack(kind)) {
        let rack = RackState::decode(kind, &state_bytes(document, target, device, true)?).ok()?;
        return rack.macro_values.get(index).copied();
    }
    let registration = target.registration(device)?;
    let parameter = registration.parameters.get(index)?;
    if registration.kind == 12
        && let Target::Instrument(index_track) = target
    {
        return crate::instruments::rhythm::read_param(document, index_track, track, index);
    }
    if registration.kind == 18 {
        let bytes = twin_blob(document, device)?;
        return Some(parameter::twin_value(&bytes, index).unwrap_or(parameter.default));
    }
    if registration.kind == 10
        && let Some(value) = device["sampler"]["params"][index].as_f64()
    {
        return Some(value as f32);
    }
    if let Ok(values) = ndms_instruments::read_parameter_values(document, device) {
        return values.get(index).copied();
    }
    Some(parameter.default)
}

#[unsafe(no_mangle)]
pub extern "C" fn nota_plugin_param_get(
    engine: *const NotaEngine,
    track: i32,
    device: i32,
    param: i32,
) -> f32 {
    if device < 0
        && let Some(value) = access(engine, None, None, |engine| {
            engine.cached_renderer()?.instrument_automation_value(
                engine.track_index(track)?,
                usize::try_from(param).ok()?,
            )
        })
    {
        return value;
    }
    access(engine, 0.0, 0.0, |engine| {
        authored_value(engine, track, device, param).unwrap_or(0.0)
    })
}

#[unsafe(no_mangle)]
pub extern "C" fn nota_plugin_param_set(
    engine: *mut NotaEngine,
    track: i32,
    device: i32,
    param: i32,
    value: f32,
) -> NotaResult {
    change(engine, |engine| {
        set_parameter(engine, track, device, param, value)
    })
}

pub(crate) fn set_parameter(
    engine: &mut Engine,
    track: i32,
    device: i32,
    param: i32,
    value: f32,
) -> Result<(), NotaResult> {
    let target = Target::new(engine, track, device).ok_or(NotaResult::InvalidArg)?;
    let index = usize::try_from(param).map_err(|_| NotaResult::InvalidArg)?;
    if !value.is_finite() {
        return Err(NotaResult::InvalidArg);
    }
    let value = value.clamp(0.0, 1.0);
    #[cfg(any(
        unix,
        all(windows, any(target_arch = "x86_64", target_arch = "aarch64"))
    ))]
    if runtime::direct_is_live(engine, track, device) {
        return Err(NotaResult::AudioDevice);
    }
    #[cfg(any(
        unix,
        all(windows, any(target_arch = "x86_64", target_arch = "aarch64"))
    ))]
    if let Some(result) = runtime::set_parameter(engine, track, device, index, value) {
        result?;
        if with_cv_base(engine.document(), target, index, value)?.is_some() {
            engine.edit_live_manifest(|manifest| {
                set_cv_base(manifest, target, index, value);
                Ok(())
            })?;
        }
        return Ok(());
    }
    let mut document = put_parameter(engine.document(), target, track, index, value)?;
    if let Some(based) = with_cv_base(&document, target, index, value)? {
        document = based;
    }
    if std::ptr::eq(document.manifest(), engine.document().manifest()) {
        return Ok(());
    }
    if let Target::Instrument(track) = target
        && let Some(device) = target.read(engine.document().manifest())
        && device["bypassed"].as_bool() != Some(true)
        && let Some(registration) = target.registration(device)
        // The card size is stored with the controls, and must not restart the sound.
        && (ndms_instruments::supports_live_parameter(registration.kind, index)
            || registration.parameters.get(index).is_some_and(|parameter| parameter.id == "view"))
    {
        return engine.edit_instrument_parameter(
            document,
            ndms_engine::InstrumentParameterEdit {
                track,
                index,
                value,
            },
        );
    }
    engine.edit_document(false, |_| Ok((document, ())))
}

/// The knob of a modulated instrument control sets the base of its cables
/// (AutomationOps::pluginParamSet). Audio effects have their own setter for this.
fn set_cv_base(manifest: &mut Value, target: Target, index: usize, value: f32) {
    if let Target::Instrument(track) = target {
        CvTarget::Instrument.set_base(manifest, LinkOwner::Track(track), index, value);
    }
}

fn with_cv_base(
    document: &ProjectDocument,
    target: Target,
    index: usize,
    value: f32,
) -> Result<Option<ProjectDocument>, NotaResult> {
    let mut manifest = document.manifest().clone();
    set_cv_base(&mut manifest, target, index, value);
    if manifest == *document.manifest() {
        return Ok(None);
    }
    document
        .with_manifest(manifest)
        .map(Some)
        .map_err(|_| NotaResult::InvalidArg)
}

pub(crate) fn instrument_parameter(
    document: &ProjectDocument,
    track_index: usize,
    track: i32,
    index: usize,
) -> Option<f32> {
    let target = Target::Instrument(track_index);
    parameter_value(
        document,
        target,
        target.read(document.manifest())?,
        track,
        index,
    )
}

pub(crate) fn instrument_parameter_index(
    document: &ProjectDocument,
    track_index: usize,
    id: &str,
) -> Option<i32> {
    let target = Target::Instrument(track_index);
    let row = target.read(document.manifest())?;
    builtin_parameter_index(target, row, id)
}

pub(crate) fn instrument_parameter_id(
    document: &ProjectDocument,
    track_index: usize,
    parameter: usize,
) -> Option<&'static str> {
    let target = Target::Instrument(track_index);
    let row = target.read(document.manifest())?;
    if target
        .kind(row)
        .and_then(|kind| target.rack(kind))
        .is_some()
    {
        return [
            "macro1", "macro2", "macro3", "macro4", "macro5", "macro6", "macro7", "macro8",
        ]
        .get(parameter)
        .copied();
    }
    Some(target.registration(row)?.parameters.get(parameter)?.id)
}

pub(crate) fn automation_parameter_index(
    engine: &mut Engine,
    track: i32,
    slot: i32,
    id: &str,
) -> Option<i32> {
    if id.is_empty() {
        return None;
    }
    let target = Target::new(engine, track, slot)?;
    let row = target.read(engine.document().manifest())?;
    let kind = target.kind(row)?;
    if kind < 0 {
        #[cfg(any(
            unix,
            all(windows, any(target_arch = "x86_64", target_arch = "aarch64"))
        ))]
        if let Some(host) = runtime::attached(engine, track, slot) {
            let parameter = id.parse::<u32>().ok().and_then(|id| {
                host.info()
                    .parameters
                    .iter()
                    .position(|param| param.id == id)
            });
            return Some(parameter.map_or(-1, |index| index as i32));
        }
        return Some(-1);
    }
    if target.rack(kind).is_some() || target.registration(row).is_some() {
        // The stable ID is retained even when the current device cannot resolve it.
        return Some(builtin_parameter_index(target, row, id).unwrap_or(-1));
    }
    None
}

fn builtin_parameter_index(target: Target, row: &Value, id: &str) -> Option<i32> {
    if target
        .kind(row)
        .and_then(|kind| target.rack(kind))
        .is_some()
    {
        let macro_index = id.strip_prefix("macro")?.parse::<i32>().ok()?;
        return (1..=8).contains(&macro_index).then(|| macro_index - 1);
    }
    let index = target
        .registration(row)?
        .parameters
        .iter()
        .position(|param| param.id == id)?;
    i32::try_from(index).ok()
}

pub(crate) fn put_instrument_parameter(
    document: &ProjectDocument,
    track_index: usize,
    track: i32,
    index: usize,
    value: f32,
) -> Result<ProjectDocument, NotaResult> {
    put_parameter(
        document,
        Target::Instrument(track_index),
        track,
        index,
        value,
    )
}

fn put_parameter(
    document: &ProjectDocument,
    target: Target,
    track: i32,
    index: usize,
    value: f32,
) -> Result<ProjectDocument, NotaResult> {
    let device = target
        .read(document.manifest())
        .ok_or(NotaResult::InvalidArg)?;
    if let Target::Instrument(index_track) = target
        && target.kind(device) == Some(12)
    {
        return crate::instruments::rhythm::write_param(document, index_track, track, index, value);
    }
    if matches!(target, Target::Instrument(_))
        && let Some(registration) = target.registration(device)
        && registration.kind == 18
    {
        let parameter = registration
            .parameters
            .get(index)
            .ok_or(NotaResult::InvalidArg)?;
        let before = twin_blob(document, device).ok_or(NotaResult::Unknown)?;
        if parameter::twin_value(&before, index).unwrap_or(parameter.default) == value {
            return Ok(document.clone());
        }
        let readable = ndms_instruments::recover_state(registration.kind, &before);
        let bytes = ndms_instruments::with_parameter_value(
            registration.kind,
            Some(readable.as_deref().unwrap_or(before.as_ref())).filter(|state| !state.is_empty()),
            index,
            value,
        )
        .map_err(|_| NotaResult::InvalidArg)?;
        return put_blob(document, target, "state", &bytes, None);
    }
    if parameter_value(document, target, device, track, index) == Some(value) {
        return Ok(document.clone());
    }
    if let Some(kind) = target.kind(device).and_then(|kind| target.rack(kind)) {
        let state = state_bytes(document, target, device, true).ok_or(NotaResult::InvalidArg)?;
        let mut rack = RackState::decode(kind, &state).map_err(|_| NotaResult::InvalidArg)?;
        *rack
            .macro_values
            .get_mut(index)
            .ok_or(NotaResult::InvalidArg)? = value;
        let bytes = rack.encode().map_err(|_| NotaResult::InvalidArg)?;
        return put_blob(document, target, "state", &bytes, None);
    }
    let registration = target.registration(device).ok_or(NotaResult::InvalidArg)?;
    registration
        .parameters
        .get(index)
        .ok_or(NotaResult::InvalidArg)?;
    let bytes = read_blob(document, device, "state", BLOB_MAX).ok_or(NotaResult::Unknown)?;
    if (registration.kind == 1 && bytes.is_empty())
        || (registration.kind == 10 && (bytes.is_empty() || device["sampler"]["params"].is_array()))
    {
        let mut manifest = document.manifest().clone();
        let device = target.edit(&mut manifest).ok_or(NotaResult::InvalidArg)?;
        let mut params = if registration.kind == 1 {
            ndms_instruments::sampler_parameter_values(&device["sampler"])
                .map_err(|_| NotaResult::InvalidArg)?
                .into_iter()
                .map(|parameter| json!(parameter))
                .collect()
        } else {
            device["sampler"]["params"]
                .as_array()
                .cloned()
                .unwrap_or_default()
        };
        for missing in params.len()..=index {
            params.push(json!(registration.parameters[missing].default));
        }
        params[index] = json!(value);
        if device["sampler"].is_null() {
            device["sampler"] = json!({});
        }
        device["sampler"]["params"] = json!(params);
        return document
            .with_manifest(manifest)
            .map_err(|_| NotaResult::InvalidArg);
    }
    let bytes = ndms_instruments::with_parameter_value(
        registration.kind,
        (!bytes.is_empty()).then_some(bytes.as_slice()),
        index,
        value,
    )
    .map_err(|_| NotaResult::InvalidArg)?;
    put_blob(document, target, "state", &bytes, None)
}

#[unsafe(no_mangle)]
pub extern "C" fn nota_plugin_param_index_from_v1(
    engine: *const NotaEngine,
    track: i32,
    device: i32,
    index: i32,
) -> i32 {
    query(engine, track, device, index, |_, target, device| {
        if target.kind(device)? != 18 || !(21..965).contains(&index) {
            return Some(index);
        }
        Some(parameter::twin_index(index as usize) as i32)
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::history::{nota_engine_redo, nota_engine_undo};
    use crate::track_instrument::{
        nota_engine_add_twin_track, nota_track_instrument_set_state_undoable,
    };
    use ndms_instruments::twin_authoring::{TwinProgram, TwinStep};

    fn twin_state(engine: *mut NotaEngine, track: i32) -> Vec<u8> {
        let size = unsafe { nota_plugin_get_state(engine, track, -1, ptr::null_mut(), 0) };
        assert!(size > 0);
        let mut bytes = vec![0; size as usize];
        assert_eq!(
            unsafe { nota_plugin_get_state(engine, track, -1, bytes.as_mut_ptr(), size) },
            size
        );
        bytes
    }

    #[test]
    fn twin_presets_apply_in_place_and_preserve_patterns_across_save_and_undo() {
        let temp = tempfile::tempdir().unwrap();
        let engine = crate::nota_engine_create();
        assert!(!engine.is_null());
        let track = nota_engine_add_twin_track(engine);
        assert!(track > 0);
        let count = nota_plugin_param_count(engine, track, -1);
        assert!(count >= 965);
        let defaults = TwinProgram::read(Some(&twin_state(engine, track)))
            .unwrap()
            .parameters()
            .unwrap();
        let mut pattern = TwinProgram::read(None).unwrap();
        let steps = [TwinStep {
            notes: vec![60, 64, 67],
            velocity: 100,
            gate: 80,
        }];
        pattern.replace_pattern(0, &steps, false).unwrap();
        let capture = pattern.capture_state().unwrap();
        let parameter_end = 8 + 4 * count as usize;
        let mut pattern_only = b"TWN1\0\0\0\0".to_vec();
        pattern_only.extend_from_slice(&capture[parameter_end..]);

        let mut audio = [0.0; 512];
        for value in [0.25, 0.75] {
            assert_eq!(
                crate::live_midi::nota_track_note_on(engine, track, 57, 0.8),
                NotaResult::Ok
            );
            assert_eq!(
                unsafe { crate::nota_engine_render_offline(engine, audio.as_mut_ptr(), 256) },
                NotaResult::Ok
            );
            let mut expected = defaults.clone();
            for index in 0..count {
                let id = nota_plugin_param_id(engine, track, -1, index);
                assert!(
                    !unsafe { std::ffi::CStr::from_ptr(id) }
                        .to_bytes()
                        .is_empty()
                );
                let param = if index >= 21 && index % 11 == 1 {
                    value
                } else {
                    nota_plugin_param_default(engine, track, -1, index)
                };
                expected[index as usize] = param;
                assert_eq!(
                    nota_plugin_param_set(engine, track, -1, index, param),
                    NotaResult::Ok
                );
            }
            let raw = twin_state(engine, track);
            let parameters = TwinProgram::read(Some(&raw)).unwrap().parameters().unwrap();
            assert_eq!(parameters, expected);
            if value == 0.25 {
                assert_eq!(
                    unsafe {
                        nota_track_instrument_set_state_undoable(
                            engine,
                            track,
                            pattern_only.as_ptr(),
                            pattern_only.len() as i32,
                        )
                    },
                    1
                );
                let changed = twin_state(engine, track);
                assert_eq!(&changed[..parameter_end], &raw[..parameter_end]);
                assert_ne!(&changed[parameter_end..], &raw[parameter_end..]);
                assert_eq!(nota_engine_undo(engine), NotaResult::Ok);
                assert_eq!(twin_state(engine, track), raw);
                assert_eq!(nota_engine_redo(engine), NotaResult::Ok);
                assert_eq!(twin_state(engine, track), changed);
            } else {
                assert_eq!(&raw[parameter_end..], &pattern_only[8..]);
                assert_eq!(
                    nota_plugin_param_set(engine, track, -1, count, 0.5),
                    NotaResult::InvalidArg
                );
                assert_eq!(
                    nota_plugin_param_set(engine, track, -1, 21, f32::NAN),
                    NotaResult::InvalidArg
                );
                assert_eq!(twin_state(engine, track), raw);
                let destination = temp.path().join("preset.nota");
                assert!(access(engine, false, false, |engine| {
                    ndms_storage::save_as(engine.document(), &destination).is_ok()
                }));
                let reopened = ProjectDocument::open(&destination).unwrap();
                let reference = reopened.manifest()["tracks"][0]["instrument"]["state"]
                    .as_str()
                    .unwrap();
                assert_eq!(
                    std::fs::read(reopened.resolve_bundle_file(reference).unwrap()).unwrap(),
                    raw
                );
            }
            assert_eq!(
                unsafe { crate::nota_engine_render_offline(engine, audio.as_mut_ptr(), 256) },
                NotaResult::Ok
            );
            assert!(audio.iter().all(|sample| sample.is_finite()));
            assert_eq!(
                crate::live_midi::nota_track_note_off(engine, track, 57),
                NotaResult::Ok
            );
        }
        crate::nota_engine_destroy(engine);
    }
}
