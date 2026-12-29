// SPDX-License-Identifier: AGPL-3.0-only
// Copyright (c) 2026 Nota DAW Team and contributors. See AUTHORS and LICENSES/.
// Legacy transport ABI and meter layout follow Nota ea4778c2.

mod click;
pub(crate) mod clock;
pub(crate) mod mapping;
pub(crate) mod placement;
mod presentation;
mod sections;
pub(crate) mod tempo;
mod tempo_selftest;

pub(crate) use click::{
    Runtime, cancel_count_in, cancel_device_count_in, count_in_frames, publish, record_position,
    render, start_count_in, sync_device_count_in,
};
pub(crate) use clock::ClockPosition;
pub(crate) use presentation::hide_snapshot;

use std::{
    mem::{align_of, size_of},
    slice,
};

use ndms_project::ProjectDocument;
use ndms_transport::{MeterMap, MeterMarker, TempoMap};
use serde_json::{Value, json};

use crate::{NotaEngine, NotaResult, access, change, state::Engine};

#[derive(Clone, Copy)]
#[repr(C)]
pub struct NotaMeterMarker {
    bar: i32,
    numerator: i32,
    denominator: i32,
    click_count: i32,
    click_accents: u64,
    grid_count: i32,
    grid_accents: u32,
}

const _: () = {
    use std::mem::offset_of;
    assert!(size_of::<NotaMeterMarker>() == 32);
    assert!(align_of::<NotaMeterMarker>() == align_of::<u64>());
    assert!(offset_of!(NotaMeterMarker, bar) == 0);
    assert!(offset_of!(NotaMeterMarker, numerator) == 4);
    assert!(offset_of!(NotaMeterMarker, denominator) == 8);
    assert!(offset_of!(NotaMeterMarker, click_count) == 12);
    assert!(offset_of!(NotaMeterMarker, click_accents) == 16);
    assert!(offset_of!(NotaMeterMarker, grid_count) == 24);
    assert!(offset_of!(NotaMeterMarker, grid_accents) == 28);
};

impl NotaMeterMarker {
    fn from_row(row: &Value) -> Option<Self> {
        let read = |field| i32::try_from(row[field].as_i64()?).ok();
        Some(Self {
            bar: read("bar")?,
            numerator: read("numerator")?,
            denominator: read("denominator")?,
            click_count: read("clickCount").unwrap_or(0),
            click_accents: row["clickAccents"].as_u64().unwrap_or(0),
            grid_count: read("gridCount").unwrap_or(0),
            grid_accents: u32::try_from(row["gridAccents"].as_u64().unwrap_or(0)).ok()?,
        })
    }
}

impl TryFrom<NotaMeterMarker> for MeterMarker {
    type Error = NotaResult;

    fn try_from(value: NotaMeterMarker) -> Result<Self, NotaResult> {
        Ok(Self {
            bar: value.bar.try_into().map_err(|_| NotaResult::InvalidArg)?,
            numerator: value
                .numerator
                .try_into()
                .map_err(|_| NotaResult::InvalidArg)?,
            denominator: value
                .denominator
                .try_into()
                .map_err(|_| NotaResult::InvalidArg)?,
            click_count: value
                .click_count
                .try_into()
                .map_err(|_| NotaResult::InvalidArg)?,
            click_accents: value.click_accents,
            grid_count: value
                .grid_count
                .try_into()
                .map_err(|_| NotaResult::InvalidArg)?,
            grid_accents: value.grid_accents,
        })
    }
}

fn meter_row(marker: MeterMarker) -> Value {
    json!({
        "bar": marker.bar, "numerator": marker.numerator, "denominator": marker.denominator,
        "clickCount": marker.click_count, "clickAccents": marker.click_accents,
        "gridCount": marker.grid_count, "gridAccents": marker.grid_accents,
    })
}

/// The loaded markers. An unreadable list counts as none, as Nota never loads it.
fn explicit_meter(manifest: &Value) -> &[Value] {
    if MeterMap::stored(manifest).is_err() {
        return &[];
    }
    manifest["transport"]["meterMarkers"]
        .as_array()
        .map_or(&[], Vec::as_slice)
}

#[unsafe(no_mangle)]
pub extern "C" fn nota_transport_set_time_signature(
    handle: *mut NotaEngine,
    numerator: i32,
    denominator: i32,
) -> NotaResult {
    if numerator <= 0 || denominator <= 0 {
        return NotaResult::InvalidArg;
    }
    change(handle, |engine| {
        engine.edit_live_manifest(|manifest| {
            let transport = &mut manifest["transport"];
            transport["timeSigNumerator"] = json!(numerator);
            transport["timeSigDenominator"] = json!(denominator);
            Ok(())
        })
    })
}

#[unsafe(no_mangle)]
/// # Safety
/// When count is positive, markers must point to that many initialized entries readable for this call.
pub unsafe extern "C" fn nota_transport_set_meter_markers(
    handle: *mut NotaEngine,
    markers: *const NotaMeterMarker,
    count: i32,
) -> NotaResult {
    change(handle, |engine| {
        let input = unsafe { read_rows(markers, count)? };
        if input.is_empty() && explicit_meter(engine.document().manifest()).is_empty() {
            return Ok(());
        }
        let mut markers = Vec::new();
        markers
            .try_reserve_exact(input.len())
            .map_err(|_| NotaResult::Unknown)?;
        for &marker in input {
            markers.push(MeterMarker::try_from(marker)?);
        }
        if !markers.is_empty() {
            MeterMap::new(&markers).map_err(|_| NotaResult::InvalidArg)?;
        }
        engine.edit_manifest(move |manifest| {
            let transport = manifest["transport"]
                .as_object_mut()
                .ok_or(NotaResult::InvalidArg)?;
            if markers.is_empty() {
                transport.remove("meterMarkers");
            } else {
                transport.insert(
                    "meterMarkers".into(),
                    Value::Array(markers.into_iter().map(meter_row).collect()),
                );
            }
            Ok(())
        })
    })
}

#[unsafe(no_mangle)]
pub extern "C" fn nota_transport_meter_marker_count(handle: *const NotaEngine) -> i32 {
    access(handle, 0, 0, |engine| {
        i32::try_from(explicit_meter(engine.document().manifest()).len()).unwrap_or(0)
    })
}

#[unsafe(no_mangle)]
/// # Safety
/// If non-null and aligned, out must point to writable storage for one marker.
pub unsafe extern "C" fn nota_transport_meter_marker(
    handle: *const NotaEngine,
    index: i32,
    out: *mut NotaMeterMarker,
) -> NotaResult {
    if index < 0 || out.is_null() || !out.is_aligned() {
        return NotaResult::InvalidArg;
    }
    access(
        handle,
        NotaResult::InvalidArg,
        NotaResult::Unknown,
        |engine| {
            let manifest = engine.document().manifest();
            let Some(entry) = explicit_meter(manifest).get(index as usize) else {
                return NotaResult::InvalidArg;
            };
            let Some(marker) = NotaMeterMarker::from_row(entry) else {
                return NotaResult::Unknown;
            };
            unsafe { out.write(marker) };
            NotaResult::Ok
        },
    )
}

// Project application resets the track graph before asking for the existing loop region
// when an older document omitted it. The transport controls survive that graph reset.
pub(crate) fn preserve_loop(fresh: ProjectDocument, previous: &ProjectDocument) -> ProjectDocument {
    let source = &previous.manifest()["transport"];
    if ["loopOn", "loopStart", "loopEnd"]
        .iter()
        .all(|key| source.get(key).is_none())
    {
        return fresh;
    }
    let mut manifest = fresh.manifest().clone();
    for key in ["loopOn", "loopStart", "loopEnd"] {
        if let Some(value) = source.get(key) {
            manifest["transport"][key] = value.clone();
        }
    }
    fresh
        .with_manifest(manifest)
        .expect("validated loop settings")
}

pub(crate) fn loop_landing(engine: &Engine, tempo: &TempoMap) -> Option<ClockPosition> {
    let settings = &engine.document().manifest()["transport"];
    if !engine.playing() || settings["loopOn"] != true {
        return None;
    }
    ClockPosition::at_beat(tempo, settings["loopStart"].as_f64()?, engine.sample_rate()).ok()
}

#[unsafe(no_mangle)]
pub extern "C" fn nota_transport_set_loop(
    handle: *mut NotaEngine,
    enabled: i32,
    start: f64,
    end: f64,
) -> NotaResult {
    if !start.is_finite() || !end.is_finite() {
        return NotaResult::InvalidArg;
    }
    let active = enabled != 0 && end > start;
    if active && start < 0.0 {
        return NotaResult::InvalidArg;
    }
    change(handle, |engine| {
        if active {
            let rate = engine.sample_rate();
            let start = (engine.seconds_at_beat(start) * rate).round();
            let end = (engine.seconds_at_beat(end) * rate).round();
            if end <= start || end >= (1_u64 << 53) as f64 {
                return Err(NotaResult::InvalidArg);
            }
        }
        engine.edit_live_manifest(|manifest| {
            let transport = &mut manifest["transport"];
            transport["loopOn"] = json!(active);
            transport["loopStart"] = json!(start);
            transport["loopEnd"] = json!(end);
            Ok(())
        })
    })
}

#[unsafe(no_mangle)]
pub extern "C" fn nota_transport_loop_enabled(handle: *const NotaEngine) -> i32 {
    access(handle, 0, 0, |engine| {
        i32::from(
            engine.document().manifest()["transport"]["loopOn"]
                .as_bool()
                .unwrap_or(false),
        )
    })
}

#[unsafe(no_mangle)]
pub extern "C" fn nota_transport_loop_start(handle: *const NotaEngine) -> f64 {
    loop_beat(handle, "loopStart")
}

#[unsafe(no_mangle)]
pub extern "C" fn nota_transport_loop_end(handle: *const NotaEngine) -> f64 {
    loop_beat(handle, "loopEnd")
}

fn loop_beat(handle: *const NotaEngine, field: &str) -> f64 {
    access(handle, 0.0, 0.0, |engine| {
        engine.document().manifest()["transport"][field]
            .as_f64()
            .unwrap_or(0.0)
    })
}

#[unsafe(no_mangle)]
pub extern "C" fn nota_transport_set_loop_record_mode(
    handle: *mut NotaEngine,
    mode: i32,
) -> NotaResult {
    if !(0..=1).contains(&mode) {
        return NotaResult::InvalidArg;
    }
    change(handle, |engine| {
        engine.transport_runtime.loop_record_replace = mode == 1;
        Ok(())
    })
}

#[unsafe(no_mangle)]
pub extern "C" fn nota_transport_loop_record_mode(handle: *const NotaEngine) -> i32 {
    access(handle, 0, 0, |engine| {
        i32::from(engine.transport_runtime.loop_record_replace())
    })
}

/// The caller guarantees that a nonempty input is readable over its declared length.
unsafe fn read_rows<'a, T>(rows: *const T, count: i32) -> Result<&'a [T], NotaResult> {
    let count = usize::try_from(count).map_err(|_| NotaResult::InvalidArg)?;
    if count == 0 {
        return Ok(&[]);
    }
    if rows.is_null() || !rows.is_aligned() || count > isize::MAX as usize / size_of::<T>() {
        return Err(NotaResult::InvalidArg);
    }
    Ok(unsafe { slice::from_raw_parts(rows, count) })
}
