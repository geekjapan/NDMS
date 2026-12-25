// SPDX-License-Identifier: AGPL-3.0-only
// Copyright (c) 2026 Nota DAW Team and contributors. See AUTHORS and LICENSES/.

use std::ffi::c_char;
use std::fs::File;
use std::io::Read;
use std::ptr;
use std::sync::atomic::{AtomicI32, Ordering};

use ndms_instruments::{Instrument, REGISTRATIONS, Registration};
use ndms_project::ProjectDocument;
use ndms_racks::{Child, Payload, RackKind, RackState};
use serde_json::{Value, json};

use super::{autoload_blocked, cached_string, catalog};
use crate::state::{Engine, MASTER_TRACK_ID};
use crate::{NotaEngine, NotaResult, access, change, guarded};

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

fn read_blob(
    document: &ProjectDocument,
    device: &Value,
    field: &str,
    limit: usize,
) -> Option<Vec<u8>> {
    let Some(reference) = device[field].as_str().filter(|value| !value.is_empty()) else {
        return Some(Vec::new());
    };
    let path = document.resolve_bundle_file(reference).ok()?;
    let mut bytes = Vec::new();
    File::open(path)
        .ok()?
        .take(limit as u64 + 1)
        .read_to_end(&mut bytes)
        .ok()?;
    (bytes.len() <= limit).then_some(bytes)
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
    let raw = read_blob(document, device, "state", BLOB_MAX)?;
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
    if raw.is_empty()
        && let Some(registration) = target.registration(device)
        && let Ok(params) = ndms_instruments::parameter_values(registration.kind, None)
    {
        return Some(
            params
                .iter()
                .flat_map(|value| value.to_le_bytes())
                .collect(),
        );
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
    query(engine, track, device, 0, |doc, target, device| {
        Some(unsafe { copy_state(&state_bytes(doc, target, device, true)?, out, capacity) })
    })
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
    query(engine, track, device, 0, |doc, target, device| {
        Some(unsafe { copy_state(&state_bytes(doc, target, device, false)?, out, capacity) })
    })
}

fn put_blob(
    document: &ProjectDocument,
    target: Target,
    field: &str,
    bytes: &[u8],
    serial: Option<i32>,
) -> Result<ProjectDocument, NotaResult> {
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

fn validate_state(
    document: &ProjectDocument,
    target: Target,
    device: &Value,
    bytes: &[u8],
    rate: u32,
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
        let rate = engine.sample_rate();
        engine.edit_document(true, |document| {
            let device = target
                .read(document.manifest())
                .ok_or(NotaResult::Unknown)?;
            if size == 0 {
                return Ok((document.clone(), ()));
            }
            let bytes = unsafe { std::slice::from_raw_parts(data, size) };
            validate_state(document, target, device, bytes, rate)?;
            Ok((put_blob(document, target, "state", bytes, None)?, ()))
        })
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
        let Some(effect) = frozen_device(index, false) else {
            return -1;
        };
        let track_index = engine.track_index(track);
        engine
            .edit_manifest(|manifest| {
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
            .unwrap_or(-1)
    })
}

#[unsafe(no_mangle)]
pub extern "C" fn nota_device_plugin_load_state(
    engine: *const NotaEngine,
    track: i32,
    device: i32,
) -> i32 {
    query(engine, track, device, 0, |_, _, device| {
        Some(if device["ndmsPluginLoadReason"].as_i64().is_some() {
            FAILED_STATE
        } else {
            0
        })
    })
}

#[unsafe(no_mangle)]
pub extern "C" fn nota_device_plugin_load_reason_code(
    engine: *const NotaEngine,
    track: i32,
    device: i32,
) -> i32 {
    query(engine, track, device, 0, |_, _, device| {
        i32::try_from(device["ndmsPluginLoadReason"].as_i64()?).ok()
    })
}

#[unsafe(no_mangle)]
pub extern "C" fn nota_device_plugin_load_reason_arg(
    engine: *const NotaEngine,
    track: i32,
    device: i32,
) -> *const c_char {
    query(engine, track, device, c"".as_ptr(), |_, _, device| {
        Some(cached_string(
            device["ndmsPluginLoadArgument"]
                .as_str()
                .unwrap_or_default(),
        ))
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
    query(engine, track, device, 0, |_, target, device| {
        Some(target.registration(device)?.parameters.len() as i32)
    })
}

#[unsafe(no_mangle)]
pub extern "C" fn nota_plugin_param_id(
    engine: *const NotaEngine,
    track: i32,
    device: i32,
    param: i32,
) -> *const c_char {
    query(engine, track, device, c"".as_ptr(), |_, target, device| {
        let param = target
            .registration(device)?
            .parameters
            .get(usize::try_from(param).ok()?)?;
        Some(cached_string(param.id))
    })
}

#[unsafe(no_mangle)]
pub extern "C" fn nota_plugin_param_default(
    engine: *const NotaEngine,
    track: i32,
    device: i32,
    param: i32,
) -> f32 {
    query(engine, track, device, 0.0, |_, target, device| {
        Some(
            target
                .registration(device)?
                .parameters
                .get(usize::try_from(param).ok()?)?
                .default,
        )
    })
}

#[unsafe(no_mangle)]
pub extern "C" fn nota_plugin_param_get(
    engine: *const NotaEngine,
    track: i32,
    device: i32,
    param: i32,
) -> f32 {
    query(engine, track, device, 0.0, |document, target, device| {
        let index = usize::try_from(param).ok()?;
        let kind = target.registration(device)?.kind;
        if (kind == 1 || kind == 10)
            && let Some(value) = device["sampler"]["params"][index].as_f64()
        {
            return Some(value as f32);
        }
        if let Ok(values) = ndms_instruments::read_parameter_values(document, device) {
            return values.get(index).copied();
        }
        target
            .registration(device)?
            .parameters
            .get(index)
            .map(|parameter| parameter.default)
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
        let target = Target::new(engine, track, device).ok_or(NotaResult::InvalidArg)?;
        let index = usize::try_from(param).map_err(|_| NotaResult::InvalidArg)?;
        if !value.is_finite() {
            return Err(NotaResult::InvalidArg);
        }
        let value = value.clamp(0.0, 1.0);
        engine.edit_document(true, |document| {
            let device = target
                .read(document.manifest())
                .ok_or(NotaResult::InvalidArg)?;
            let registration = target.registration(device).ok_or(NotaResult::InvalidArg)?;
            registration
                .parameters
                .get(index)
                .ok_or(NotaResult::InvalidArg)?;
            let bytes =
                read_blob(document, device, "state", BLOB_MAX).ok_or(NotaResult::Unknown)?;
            if matches!(registration.kind, 1 | 10) && bytes.is_empty() {
                let mut manifest = document.manifest().clone();
                let device = target.edit(&mut manifest).ok_or(NotaResult::InvalidArg)?;
                let mut params = device["sampler"]["params"]
                    .as_array()
                    .cloned()
                    .unwrap_or_default();
                for missing in params.len()..=index {
                    params.push(json!(registration.parameters[missing].default));
                }
                params[index] = json!(value);
                if device["sampler"].is_null() {
                    device["sampler"] = json!({});
                }
                device["sampler"]["params"] = json!(params);
                return Ok((
                    document
                        .with_manifest(manifest)
                        .map_err(|_| NotaResult::InvalidArg)?,
                    (),
                ));
            }
            let bytes = ndms_instruments::with_parameter_value(
                registration.kind,
                (!bytes.is_empty()).then_some(bytes.as_slice()),
                index,
                value,
            )
            .map_err(|_| NotaResult::InvalidArg)?;
            Ok((put_blob(document, target, "state", &bytes, None)?, ()))
        })
    })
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
        let local = (index - 21) % 472;
        let part = (index - 21) / 472;
        let offset = if local < 144 {
            local
        } else {
            144 + (local - 144) / 164 * 173 + (local - 144) % 164
        };
        Some(21 + part * 490 + offset)
    })
}

static KEY_QUEUE: std::sync::Mutex<std::collections::VecDeque<(i32, u8)>> =
    std::sync::Mutex::new(std::collections::VecDeque::new());

#[unsafe(no_mangle)]
pub extern "C" fn nota_editor_keys_push(code: i32, down: i32) {
    guarded((), || {
        if let Ok(mut queue) = KEY_QUEUE.lock()
            && queue.len() < 256
        {
            let code = if (97..=122).contains(&code) {
                code - 32
            } else {
                code
            };
            queue.push_back((code, u8::from(down != 0)));
        }
    });
}

/// # Safety
/// Both non-null outputs must be writable for max entries and must not overlap.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn nota_editor_keys_drain(codes: *mut i32, down: *mut u8, max: i32) -> i32 {
    guarded(0, || {
        if max <= 0 || codes.is_null() || down.is_null() || !codes.is_aligned() {
            return 0;
        }
        let Ok(mut queue) = KEY_QUEUE.lock() else {
            return 0;
        };
        let count = (max as usize).min(queue.len());
        for (index, (code, pressed)) in queue.drain(..count).enumerate() {
            unsafe {
                codes.add(index).write(code);
                down.add(index).write(pressed);
            }
        }
        count as i32
    })
}
