// SPDX-License-Identifier: AGPL-3.0-only
// ABI and lane semantics adapted from Nota's EngineAutomationWrite.cpp.
// Copyright (c) 2026 Nota DAW Team and contributors. See AUTHORS.

pub(crate) mod cv;
mod diagnostics;
mod modulation;
mod nested;
pub(crate) mod write;

use std::{
    cell::RefCell,
    ffi::{CStr, CString, c_char},
    ptr, slice,
};

use ndms_effects::{ParameterInfo, builtin_parameters};
use serde_json::{Value, json};

use crate::{
    NotaEngine, NotaResult, access, change,
    state::{Engine, MASTER_TRACK_ID},
};

#[repr(C)]
#[derive(Clone, Copy, Debug)]
pub struct NotaAutomationPoint {
    pub beat: f64,
    pub value: f32,
    pub curve: f32,
}

const _: () = {
    use std::mem::{align_of, offset_of, size_of};
    assert!(size_of::<NotaAutomationPoint>() == 16);
    assert!(align_of::<NotaAutomationPoint>() == align_of::<f64>());
    assert!(offset_of!(NotaAutomationPoint, beat) == 0);
    assert!(offset_of!(NotaAutomationPoint, value) == 8);
    assert!(offset_of!(NotaAutomationPoint, curve) == 12);
};

#[derive(Clone, Copy)]
pub(super) enum Owner {
    Master,
    Track(usize),
}

impl Owner {
    pub(super) fn resolve(engine: &Engine, id: i32) -> Option<Self> {
        if id == MASTER_TRACK_ID {
            Some(Self::Master)
        } else {
            engine.track_index(id).map(Self::Track)
        }
    }

    pub(super) fn view(self, manifest: &Value) -> &Value {
        match self {
            Self::Master => &manifest["master"],
            Self::Track(track) => &manifest["tracks"][track],
        }
    }

    pub(super) fn edit(self, manifest: &mut Value) -> &mut Value {
        match self {
            Self::Master => &mut manifest["master"],
            Self::Track(track) => &mut manifest["tracks"][track],
        }
    }
}

fn list(value: &Value) -> &[Value] {
    value.as_array().map_or(&[], Vec::as_slice)
}

pub(super) fn list_mut(value: &mut Value) -> Result<&mut Vec<Value>, NotaResult> {
    if value.is_null() {
        *value = json!([]);
    }
    value.as_array_mut().ok_or(NotaResult::InvalidArg)
}

fn signed(value: &Value, default: i32) -> i32 {
    value
        .as_i64()
        .and_then(|integer| i32::try_from(integer).ok())
        .unwrap_or(default)
}

fn builtin_param_is_configuration(kind: u32, index: usize, parameter: &ParameterInfo) -> bool {
    parameter.flags & ParameterInfo::CONFIG != 0
        || (ndms_effects::builtin_id(kind) == Some("utility") && index == 15)
}

fn lane(engine: &Engine, id: i32, lane: i32) -> Option<&Value> {
    let index = usize::try_from(lane).ok()?;
    list(&Owner::resolve(engine, id)?.view(engine.document().manifest())["automation"]).get(index)
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
struct Target {
    kind: i32,
    device: i32,
    parameter: i32,
}

impl Target {
    fn resolve(owner: Owner, row: &Value, kind: i32, device: i32, parameter: i32) -> Option<Self> {
        let master = matches!(owner, Owner::Master);
        let result = match kind {
            0 if !master => Self {
                kind,
                device: -1,
                parameter: -1,
            },
            1 => Self {
                kind,
                device: -1,
                parameter: -1,
            },
            2 => {
                let device_index = usize::try_from(device).ok()?;
                let parameter_index = usize::try_from(parameter).ok()?;
                let insert = list(&row["devices"]).get(device_index)?;
                let device_kind = u32::try_from(signed(&insert["builtinKind"], 0)).ok()?;
                let info = builtin_parameters(device_kind)?.get(parameter_index)?;
                if !ndms_effects::builtin_is_supported(device_kind)
                    || builtin_param_is_configuration(device_kind, parameter_index, info)
                {
                    return None;
                }
                Self {
                    kind,
                    device,
                    parameter,
                }
            }
            4 if !master && row["type"].as_i64() == Some(1) => {
                let effect = list(&row["midiEffects"]).get(usize::try_from(device).ok()?)?;
                let parameter_index = usize::try_from(parameter).ok()?;
                let effect_kind = usize::try_from(effect["kind"].as_u64()?).ok()?;
                if effect_kind == 6 {
                    if parameter_index >= 8 {
                        return None;
                    }
                } else {
                    let kind = ndms_midi_effects::MidiEffectKind::ALL.get(effect_kind)?;
                    if !kind.automation_parameter_supported(parameter_index) {
                        return None;
                    }
                }
                Self {
                    kind,
                    device,
                    parameter,
                }
            }
            // The indexed legacy entrypoint creates an unbound direct plugin lane.
            // The string-ID entrypoint binds a particular instrument or insert parameter.
            3 => Self {
                kind,
                device: -1,
                parameter: -1,
            },
            6 if master => Self {
                kind,
                device: -1,
                parameter: -1,
            },
            7 if !master
                && row["type"].as_i64() == Some(1)
                && (0..=129).contains(&parameter)
                && !matches!(parameter, 6 | 38 | 96..=101 | 120..=127) =>
            {
                Self {
                    kind,
                    device: -1,
                    parameter,
                }
            }
            _ => return None,
        };
        Some(result)
    }

    fn matches(self, row: &Value) -> bool {
        row["chain"].is_null()
            && row["slot"].is_null()
            && signed(&row["target"], 0) == self.kind
            && (self.kind == 3
                || (signed(&row["deviceIndex"], -1) == self.device
                    && signed(&row["paramIndex"], -1) == self.parameter))
    }

    fn manifest_row(self) -> Value {
        json!({
            "target": self.kind, "deviceIndex": self.device, "paramIndex": self.parameter, "points": []
        })
    }
}

#[unsafe(no_mangle)]
pub extern "C" fn nota_track_add_automation_lane(
    handle: *mut NotaEngine,
    track: i32,
    target: i32,
    device_index: i32,
    param_index: i32,
) -> i32 {
    access(handle, -1, -1, |engine| {
        let Some(owner) = Owner::resolve(engine, track) else {
            return -1;
        };
        let Some(target) = Target::resolve(
            owner,
            owner.view(engine.document().manifest()),
            target,
            device_index,
            param_index,
        ) else {
            return -1;
        };
        engine
            .edit_manifest(|manifest| {
                let lanes = list_mut(&mut owner.edit(manifest)["automation"])?;
                if let Some(index) = lanes.iter().position(|lane| target.matches(lane)) {
                    return i32::try_from(index).map_err(|_| NotaResult::Unknown);
                }
                let index = i32::try_from(lanes.len()).map_err(|_| NotaResult::Unknown)?;
                lanes.push(target.manifest_row());
                Ok(index)
            })
            .unwrap_or(-1)
    })
}

#[unsafe(no_mangle)]
pub extern "C" fn nota_track_automation_lane_count(handle: *const NotaEngine, track: i32) -> i32 {
    access(handle, 0, 0, |engine| {
        let Some(owner) = Owner::resolve(engine, track) else {
            return 0;
        };
        list(&owner.view(engine.document().manifest())["automation"]).len() as i32
    })
}

fn aligned_or_null<T>(pointer: *const T) -> bool {
    pointer.is_null() || pointer.is_aligned()
}

/// # Safety
/// Each non-null output must be writable for one aligned integer.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn nota_track_automation_lane_info(
    handle: *const NotaEngine,
    track: i32,
    lane_index: i32,
    out_target: *mut i32,
    out_device: *mut i32,
    out_param: *mut i32,
    out_count: *mut i32,
) -> NotaResult {
    if [out_target, out_device, out_param, out_count]
        .into_iter()
        .any(|p| !aligned_or_null(p))
    {
        return NotaResult::InvalidArg;
    }
    access(
        handle,
        NotaResult::InvalidArg,
        NotaResult::Unknown,
        |engine| {
            let Some(lane) = lane(engine, track, lane_index) else {
                return NotaResult::InvalidArg;
            };
            for (output, value) in [
                (out_target, signed(&lane["target"], 0)),
                (out_device, signed(&lane["deviceIndex"], -1)),
                (out_param, signed(&lane["paramIndex"], -1)),
                (out_count, list(&lane["points"]).len() as i32),
            ] {
                if !output.is_null() {
                    unsafe { output.write(value) };
                }
            }
            NotaResult::Ok
        },
    )
}

/// # Safety
/// Each non-null output must be writable for one aligned integer.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn nota_track_automation_lane_path(
    handle: *const NotaEngine,
    track: i32,
    lane_index: i32,
    out_chain: *mut i32,
    out_slot: *mut i32,
) -> NotaResult {
    if !aligned_or_null(out_chain) || !aligned_or_null(out_slot) {
        return NotaResult::InvalidArg;
    }
    access(
        handle,
        NotaResult::InvalidArg,
        NotaResult::Unknown,
        |engine| {
            let Some(lane) = lane(engine, track, lane_index) else {
                return NotaResult::InvalidArg;
            };
            if !out_chain.is_null() {
                unsafe { out_chain.write(signed(&lane["chain"], -1)) };
            }
            if !out_slot.is_null() {
                unsafe { out_slot.write(signed(&lane["slot"], -1)) };
            }
            NotaResult::Ok
        },
    )
}

thread_local! {
    static PARAM_RETURN: RefCell<CString> = RefCell::new(CString::default());
}

#[unsafe(no_mangle)]
pub extern "C" fn nota_track_automation_lane_param_id(
    handle: *const NotaEngine,
    track: i32,
    lane_index: i32,
) -> *const c_char {
    access(handle, c"".as_ptr(), c"".as_ptr(), |engine| {
        let id = lane(engine, track, lane_index)
            .and_then(|row| row["pluginParamId"].as_str())
            .unwrap_or_default();
        PARAM_RETURN.with(|entry| {
            let mut entry = entry.borrow_mut();
            *entry = CString::new(id).unwrap_or_default();
            entry.as_ptr()
        })
    })
}

/// # Safety
/// A non-null parameter id points to a readable NUL-terminated UTF-8 string.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn nota_track_add_plugin_automation_lane(
    handle: *mut NotaEngine,
    track: i32,
    device_index: i32,
    parameter_id: *const c_char,
) -> i32 {
    access(handle, -1, -1, |engine| {
        let Some(owner) = Owner::resolve(engine, track) else {
            return -1;
        };
        if parameter_id.is_null() {
            return -1;
        }
        let Ok(id) = unsafe { CStr::from_ptr(parameter_id) }.to_str() else {
            return -1;
        };
        let Some(parameter) =
            crate::plugin_host::device::automation_parameter_index(engine, track, device_index, id)
        else {
            return -1;
        };
        let row = owner.view(engine.document().manifest());
        if let Some(index) = list(&row["automation"]).iter().position(|lane| {
            signed(&lane["target"], -1) == 3
                && signed(&lane["deviceIndex"], -1) == device_index
                && lane["pluginParamId"].as_str() == Some(id)
                && lane["chain"].is_null()
                && lane["slot"].is_null()
        }) {
            return i32::try_from(index).unwrap_or(-1);
        }
        engine
            .edit_manifest(|manifest| {
                let lanes = list_mut(&mut owner.edit(manifest)["automation"])?;
                let index = i32::try_from(lanes.len()).map_err(|_| NotaResult::Unknown)?;
                lanes.push(json!({
                    "target":3, "deviceIndex":device_index, "paramIndex":parameter,
                    "pluginParamId":id, "points":[]
                }));
                Ok(index)
            })
            .unwrap_or(-1)
    })
}

#[unsafe(no_mangle)]
pub extern "C" fn nota_track_remove_automation_lane(
    handle: *mut NotaEngine,
    track: i32,
    lane_index: i32,
) -> NotaResult {
    change(handle, |engine| {
        let owner = Owner::resolve(engine, track).ok_or(NotaResult::InvalidArg)?;
        let index = usize::try_from(lane_index).map_err(|_| NotaResult::InvalidArg)?;
        let removing_tempo = lane(engine, track, lane_index).is_some_and(|row| {
            row["target"].as_i64() == Some(i64::from(crate::transport::tempo::TARGET))
        });
        let follow_audio = removing_tempo && engine.tempo_automated();
        let from = follow_audio
            .then(|| ndms_transport::TempoMap::from_manifest(engine.document().manifest()))
            .transpose()
            .map_err(|_| NotaResult::InvalidArg)?;
        engine.edit_manifest(|manifest| {
            let lanes = list_mut(&mut owner.edit(manifest)["automation"])?;
            if index >= lanes.len() {
                return Err(NotaResult::InvalidArg);
            }
            lanes.remove(index);
            if let Some(from) = &from {
                let to = ndms_transport::TempoMap::from_manifest(manifest)
                    .map_err(|_| NotaResult::InvalidArg)?;
                crate::transport::tempo::reproject_clip_starts(manifest, from, &to)?;
            }
            Ok(())
        })?;
        if removing_tempo {
            engine.automation_write.forget_tempo();
        }
        Ok(())
    })
}

unsafe fn read_points<'a>(
    points: *const NotaAutomationPoint,
    count: i32,
) -> Result<&'a [NotaAutomationPoint], NotaResult> {
    let length = usize::try_from(count).map_err(|_| NotaResult::InvalidArg)?;
    if length == 0 {
        return Ok(&[]);
    }
    if points.is_null()
        || !points.is_aligned()
        || length > isize::MAX as usize / std::mem::size_of::<NotaAutomationPoint>()
    {
        return Err(NotaResult::InvalidArg);
    }
    Ok(unsafe { slice::from_raw_parts(points, length) })
}

fn encoded_points(points: &[NotaAutomationPoint], tempo: bool) -> Result<Value, NotaResult> {
    if tempo && points.len() > 2 * ndms_transport::TempoMap::MAX_POINTS {
        return Err(NotaResult::InvalidArg);
    }
    let mut sorted = Vec::new();
    sorted
        .try_reserve_exact(points.len())
        .map_err(|_| NotaResult::Unknown)?;
    for &point in points {
        if !point.beat.is_finite() || !point.value.is_finite() || !point.curve.is_finite() {
            return Err(NotaResult::InvalidArg);
        }
        let point = if tempo {
            NotaAutomationPoint {
                beat: point.beat.max(0.0),
                value: point.value.clamp(20.0, 300.0),
                ..point
            }
        } else {
            point
        };
        sorted.push(point);
    }
    sorted.sort_by(|a, b| a.beat.partial_cmp(&b.beat).expect("finite beat"));
    Ok(Value::Array(
        sorted
            .into_iter()
            .map(|p| {
                json!({
                    "beat":p.beat, "value":p.value, "curve":p.curve.clamp(-1.0, 1.0)
                })
            })
            .collect(),
    ))
}

unsafe fn copy_points(points: &[Value], output: *mut NotaAutomationPoint, capacity: i32) -> i32 {
    if output.is_null() || capacity <= 0 {
        return points.len() as i32;
    }
    if !output.is_aligned() {
        return 0;
    }
    let count = points.len().min(capacity as usize);
    for (index, point) in points[..count].iter().enumerate() {
        let Some(beat) = point["beat"].as_f64() else {
            return index as i32;
        };
        let Some(value) = point["value"].as_f64() else {
            return index as i32;
        };
        let curve = point["curve"].as_f64().unwrap_or(0.0);
        unsafe {
            ptr::write(
                output.add(index),
                NotaAutomationPoint {
                    beat,
                    value: value as f32,
                    curve: curve as f32,
                },
            );
        }
    }
    count as i32
}

fn replace_points(
    engine: &mut Engine,
    track: Option<(i32, i32)>,
    points: &[NotaAutomationPoint],
    live: bool,
) -> Result<(), NotaResult> {
    let addressed = track
        .map(|(track, lane_index)| {
            let owner = Owner::resolve(engine, track).ok_or(NotaResult::InvalidArg)?;
            let old = lane(engine, track, lane_index).ok_or(NotaResult::InvalidArg)?;
            Ok::<_, NotaResult>((
                owner,
                lane_index as usize,
                old["target"].as_i64() == Some(6),
            ))
        })
        .transpose()?;
    let replacement = encoded_points(points, addressed.is_some_and(|(_, _, tempo)| tempo))?;
    let retime = addressed.is_some_and(|(_, _, tempo)| tempo)
        && engine.automation_write.held_tempo().is_none();
    let from = retime
        .then(|| ndms_transport::TempoMap::from_manifest(engine.document().manifest()))
        .transpose()
        .map_err(|_| NotaResult::InvalidArg)?;
    let edit = |manifest: &mut Value| {
        let destination = if let Some((owner, lane_index, _)) = addressed {
            &mut owner.edit(manifest)["automation"][lane_index]["points"]
        } else {
            &mut manifest["masterVolumeAutomation"]
        };
        *destination = replacement;
        if let Some(from) = &from {
            let to = ndms_transport::TempoMap::from_manifest(manifest)
                .map_err(|_| NotaResult::InvalidArg)?;
            crate::transport::tempo::reproject_clip_starts(manifest, from, &to)?;
        }
        Ok(())
    };
    if live {
        engine.edit_live_manifest(edit)
    } else {
        engine.edit_manifest(edit)
    }
}

/// # Safety
/// A non-null output with positive capacity must be writable for that many aligned points.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn nota_track_automation_get_points(
    handle: *const NotaEngine,
    track: i32,
    lane_index: i32,
    output: *mut NotaAutomationPoint,
    capacity: i32,
) -> i32 {
    access(handle, 0, 0, |engine| {
        let Some(lane) = lane(engine, track, lane_index) else {
            return 0;
        };
        unsafe { copy_points(list(&lane["points"]), output, capacity) }
    })
}

#[unsafe(no_mangle)]
pub extern "C" fn nota_engine_master_volume_automation_count(handle: *const NotaEngine) -> i32 {
    access(handle, 0, 0, |engine| {
        list(&engine.document().manifest()["masterVolumeAutomation"]).len() as i32
    })
}

/// # Safety
/// A non-null output with positive capacity must be writable for that many aligned points.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn nota_engine_master_volume_automation_get(
    handle: *const NotaEngine,
    output: *mut NotaAutomationPoint,
    capacity: i32,
) -> i32 {
    access(handle, 0, 0, |engine| unsafe {
        copy_points(
            list(&engine.document().manifest()["masterVolumeAutomation"]),
            output,
            capacity,
        )
    })
}

macro_rules! point_setter {
    ($name:ident, $live:expr, $track:expr $(, $axis:ident)*) => {
        /// # Safety
        /// For positive count, points must contain that many readable aligned records.
        #[unsafe(no_mangle)]
        pub unsafe extern "C" fn $name(
            handle: *mut NotaEngine, $($axis: i32,)* points: *const NotaAutomationPoint, count: i32,
        ) -> NotaResult {
            change(handle, |engine| {
                let points = unsafe { read_points(points, count)? };
                replace_points(engine, $track, points, $live)
            })
        }
    }
}

point_setter!(
    nota_track_automation_set_points,
    false,
    Some((track, lane_index)),
    track,
    lane_index
);
point_setter!(
    nota_track_automation_set_points_live,
    true,
    Some((track, lane_index)),
    track,
    lane_index
);
point_setter!(nota_engine_master_volume_automation_set, false, None);
point_setter!(nota_engine_master_volume_automation_set_live, true, None);

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        devices::{
            nota_track_add_builtin_device, nota_track_clear_instrument,
            nota_track_set_builtin_instrument,
        },
        history::{
            nota_engine_can_undo, nota_engine_clear_undo_history, nota_engine_redo,
            nota_engine_undo,
        },
        nota_engine_create, nota_engine_destroy,
        track_instrument::nota_engine_add_empty_instrument_track,
    };

    #[test]
    fn legacy_color_mode_keeps_an_inert_lane_while_fft_is_quantized() {
        use crate::devices::{nota_device_get_param, nota_device_set_param};
        let engine = nota_engine_create();
        let track = crate::nota_engine_add_audio_track(engine);
        let insert = nota_track_add_builtin_device(engine, track, 27);
        assert_eq!(insert, 0);
        let lane = nota_track_add_automation_lane(engine, track, 2, insert, 24);
        assert_eq!(lane, 0);
        let point = NotaAutomationPoint {
            beat: 0.0,
            value: 1.0,
            curve: 0.0,
        };
        assert_eq!(
            unsafe { nota_track_automation_set_points(engine, track, lane, &point, 1) },
            NotaResult::Ok
        );
        assert_eq!(
            nota_device_set_param(engine, track, insert, 24, 1.0),
            NotaResult::Ok
        );
        assert_eq!(nota_device_get_param(engine, track, insert, 24), 0.0);
        for (value, expected) in [(0.24, 0.0), (0.25, 0.5), (0.75, 1.0)] {
            assert_eq!(
                nota_device_set_param(engine, track, insert, 28, value),
                NotaResult::Ok
            );
            assert_eq!(nota_device_get_param(engine, track, insert, 28), expected);
        }
        assert_eq!(crate::nota_transport_play(engine), NotaResult::Ok);
        let mut frames = [0.0; 512];
        assert_eq!(
            unsafe {
                crate::nota_engine_render_offline_at(engine, frames.as_mut_ptr(), 256, 48_000.0)
            },
            NotaResult::Ok
        );
        assert_eq!(nota_track_automation_lane_count(engine, track), 1);
        assert_eq!(nota_device_get_param(engine, track, insert, 24), 0.0);
        nota_engine_destroy(engine);
    }

    #[test]
    fn unbound_plugin_points_do_not_drive_an_instrument_parameter() {
        let engine = nota_engine_create();
        let track = nota_engine_add_empty_instrument_track(engine);
        let point = NotaAutomationPoint {
            beat: 0.0,
            value: 0.4,
            curve: 0.0,
        };
        for kind in [-2, 18] {
            if kind == 18 {
                assert_eq!(
                    nota_track_set_builtin_instrument(engine, track, kind),
                    NotaResult::Ok
                );
            }
            let lane = nota_track_add_automation_lane(engine, track, 3, -1, 0);
            assert_eq!(lane, 0);
            assert_eq!(
                unsafe { nota_track_automation_set_points(engine, track, lane, &point, 1) },
                NotaResult::Ok
            );
            assert_eq!(crate::nota_transport_play(engine), NotaResult::Ok);
            let mut output = [1.0; 256];
            assert_eq!(
                unsafe {
                    crate::nota_engine_render_offline_at(engine, output.as_mut_ptr(), 128, 48_000.0)
                },
                NotaResult::Ok
            );
            assert_eq!(output, [0.0; 256]);
            assert_eq!(crate::nota_transport_stop(engine), NotaResult::Ok);
        }
        nota_engine_destroy(engine);
    }

    #[test]
    fn clearing_instrument_roundtrips_the_unbound_plugin_lane() {
        let engine = nota_engine_create();
        let track = nota_engine_add_empty_instrument_track(engine);
        assert_eq!(
            nota_track_set_builtin_instrument(engine, track, 0),
            NotaResult::Ok
        );
        assert_eq!(nota_track_add_builtin_device(engine, track, 0), 0);
        assert_eq!(nota_track_add_automation_lane(engine, track, 0, -1, -1), 0);
        assert_eq!(nota_track_add_automation_lane(engine, track, 2, 0, 0), 1);
        assert_eq!(nota_track_add_automation_lane(engine, track, 3, -1, 0), 2);
        nota_engine_clear_undo_history(engine);

        assert_eq!(nota_track_add_automation_lane(engine, track, 3, 1, 2), 2);
        assert_eq!(nota_engine_can_undo(engine), 0);
        assert_eq!(nota_track_clear_instrument(engine, track), NotaResult::Ok);
        assert_eq!(nota_track_automation_lane_count(engine, track), 2);
        assert_eq!(nota_engine_undo(engine), NotaResult::Ok);
        assert_eq!(nota_track_automation_lane_count(engine, track), 3);
        assert_eq!(nota_engine_redo(engine), NotaResult::Ok);
        assert_eq!(nota_track_automation_lane_count(engine, track), 2);
        nota_engine_destroy(engine);
    }
}
