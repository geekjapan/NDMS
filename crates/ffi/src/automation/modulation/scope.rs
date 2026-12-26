// SPDX-License-Identifier: AGPL-3.0-only
// C ABI mapping follows Nota's nota_engine_modulation.cpp.
// Copyright (c) 2026 Nota DAW Team and contributors. See AUTHORS.

use std::{mem::size_of, slice};

use ndms_engine::{CvModulator, CvModulatorKind, NodeId, SCOPE_CAPACITY, ScopeSample, scope_trace};

use super::{field_value, index_of, modulator_rows};
use crate::{
    NotaEngine, access,
    automation::{Owner, aligned_or_null, signed},
    state::Engine,
};

#[repr(C)]
pub struct NotaScopeTraceInfo {
    window_seconds: f64,
    count: i32,
    zoom: i32,
    triggered: i32,
}

impl Default for NotaScopeTraceInfo {
    fn default() -> Self {
        Self {
            window_seconds: 0.0,
            count: 0,
            zoom: 1,
            triggered: 0,
        }
    }
}

const _: () = {
    use std::mem::{align_of, offset_of};
    assert!(size_of::<NotaScopeTraceInfo>() == 24 && align_of::<NotaScopeTraceInfo>() == 8);
    assert!(offset_of!(NotaScopeTraceInfo, window_seconds) == 0);
    assert!(offset_of!(NotaScopeTraceInfo, count) == 8);
    assert!(offset_of!(NotaScopeTraceInfo, zoom) == 12);
    assert!(offset_of!(NotaScopeTraceInfo, triggered) == 16);
};

fn node_id(engine: &Engine, track: i32) -> Option<NodeId> {
    Some(match Owner::resolve(engine, track)? {
        Owner::Track(index) => NodeId::Track(index),
        Owner::Master => NodeId::Master,
    })
}

fn samples(engine: &Engine, track: i32, id: i32, output: &mut [ScopeSample]) -> usize {
    node_id(engine, track).map_or(0, |node| engine.read_modulator_scope(node, id, output))
}

fn valid_span<T>(ptr: *const T, count: usize) -> bool {
    count == 0
        || (!ptr.is_null() && ptr.is_aligned() && count <= isize::MAX as usize / size_of::<T>())
}

#[unsafe(no_mangle)]
pub extern "C" fn nota_track_modulator_value(
    handle: *const NotaEngine,
    track: i32,
    id: i32,
) -> f32 {
    access(handle, 0.0, 0.0, |engine| {
        let rows = modulator_rows(engine, track);
        let Some(index) = index_of(rows, id) else {
            return 0.0;
        };
        let row = &rows[index];
        let kind = match signed(&row["kind"], -1) {
            0 => Some(CvModulatorKind::Lfo),
            4 => Some(CvModulatorKind::Macro),
            _ => None,
        };
        if let Some(kind) = kind {
            let position = engine.position();
            let seconds = engine.seconds_at_beat(position);
            return CvModulator {
                kind,
                waveform: field_value(row, 0) as i32,
                tempo_sync: field_value(row, 1) > 0.5,
                rate_hz: field_value(row, 2),
                rate_beats: field_value(row, 3),
                depth: field_value(row, 4),
                phase: field_value(row, 5),
                ..CvModulator::default()
            }
            .stateless_value(seconds * engine.bpm() / 60.0, seconds)
            .unwrap_or(0.0);
        }
        if engine.runtime.running() {
            engine
                .realtime_modulator_observer(track, id)
                .map_or(0.0, |(value, _)| value.get())
        } else {
            node_id(engine, track)
                .and_then(|node| engine.cached_renderer()?.modulator_value(node, id))
                .unwrap_or(0.0)
        }
    })
}

#[unsafe(no_mangle)]
pub extern "C" fn nota_scope_history_capacity() -> i32 {
    SCOPE_CAPACITY as i32
}

/// # Safety
/// Non-null outputs must be writable for `cap` aligned floats. They must not
/// overlap one another.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn nota_track_modulator_scope_timed(
    handle: *const NotaEngine,
    track: i32,
    id: i32,
    values: *mut f32,
    deltas: *mut f32,
    cap: i32,
) -> i32 {
    if cap <= 0 {
        return 0;
    }
    let needed = (cap as usize).min(SCOPE_CAPACITY);
    if !valid_span(values, needed) || !aligned_or_null(deltas) {
        return 0;
    }
    access(handle, 0, 0, |engine| {
        let mut history = [ScopeSample::default(); SCOPE_CAPACITY];
        let count = samples(engine, track, id, &mut history[..needed]);
        for (index, sample) in history[..count].iter().enumerate() {
            unsafe { values.add(index).write(sample.value) };
            if !deltas.is_null() {
                unsafe { deltas.add(index).write(sample.delta_seconds) };
            }
        }
        count as i32
    })
}

/// # Safety
/// A non-null output must be writable for `cap` aligned floats.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn nota_track_modulator_scope(
    handle: *const NotaEngine,
    track: i32,
    id: i32,
    values: *mut f32,
    cap: i32,
) -> i32 {
    unsafe {
        nota_track_modulator_scope_timed(handle, track, id, values, std::ptr::null_mut(), cap)
    }
}

/// # Safety
/// When requested, x and y must be writable for `cap` aligned values and not
/// overlap. Each held input must be readable for `held_count` aligned floats.
/// A non-null info pointer must be writable and aligned, and must not overlap
/// any input or output array.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn nota_track_modulator_scope_trace(
    handle: *const NotaEngine,
    track: i32,
    id: i32,
    x: *mut f64,
    y: *mut f32,
    cap: i32,
    held_values: *const f32,
    held_deltas: *const f32,
    held_count: i32,
    output: *mut NotaScopeTraceInfo,
) {
    if output.is_null() || !output.is_aligned() {
        return;
    }
    unsafe { output.write(NotaScopeTraceInfo::default()) };
    if cap < 0
        || held_count < -1
        || !valid_span(x, cap as usize)
        || !valid_span(y, cap as usize)
        || (held_count > 0
            && (!valid_span(held_values, held_count as usize)
                || !valid_span(held_deltas, held_count as usize)))
    {
        return;
    }
    access(handle, (), (), |engine| {
        let rows = modulator_rows(engine, track);
        let Some(index) = index_of(rows, id) else {
            return;
        };
        let row = &rows[index];
        if signed(&row["kind"], -1) != 6 {
            return;
        }
        let mut info = NotaScopeTraceInfo {
            window_seconds: if field_value(row, 14) > 0.5 {
                f64::from(field_value(row, 15)) * 60.0 / engine.bpm().max(1.0)
            } else {
                f64::from(field_value(row, 13)) / 1000.0
            },
            zoom: field_value(row, 16) as i32,
            ..NotaScopeTraceInfo::default()
        };
        if cap == 0 || held_count == 0 {
            unsafe { output.write(info) };
            return;
        }
        let mut live = [ScopeSample::default(); SCOPE_CAPACITY];
        let mut held = Vec::new();
        let samples =
            if held_count < 0 {
                let count = samples(engine, track, id, &mut live);
                &live[..count]
            } else {
                let count = held_count as usize;
                if held.try_reserve_exact(count).is_err() {
                    unsafe { output.write(info) };
                    return;
                }
                let values = unsafe { slice::from_raw_parts(held_values, count) };
                let deltas = unsafe { slice::from_raw_parts(held_deltas, count) };
                held.extend(values.iter().zip(deltas).map(|(&value, &delta_seconds)| {
                    ScopeSample {
                        value,
                        delta_seconds,
                    }
                }));
                &held[..]
            };
        let coordinates = unsafe { slice::from_raw_parts_mut(x, cap as usize) };
        let readings = unsafe { slice::from_raw_parts_mut(y, cap as usize) };
        let trace = scope_trace(
            samples,
            info.window_seconds,
            field_value(row, 17) > 0.5,
            coordinates,
            readings,
        );
        info.count = trace.count as i32;
        info.triggered = i32::from(trace.triggered);
        unsafe { output.write(info) };
    });
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::automation::modulation::{nota_track_add_modulator, nota_track_modulator_set};
    use crate::{
        NotaResult, nota_engine_create, nota_engine_destroy, nota_engine_render_offline_at,
        nota_engine_reset, nota_transport_play,
        track_instrument::nota_engine_add_empty_instrument_track,
    };

    #[test]
    fn adding_modulators_keeps_offline_scope_history_and_appends_to_it() {
        let engine = nota_engine_create();
        let track = nota_engine_add_empty_instrument_track(engine);
        let source = nota_track_add_modulator(engine, track, 4);
        let scope = nota_track_add_modulator(engine, track, 6);
        assert_eq!(
            nota_track_modulator_set(engine, track, scope, 10, source as f32),
            NotaResult::Ok
        );
        assert_eq!(nota_transport_play(engine), NotaResult::Ok);
        let render = || {
            let mut audio = [0.0; 256];
            assert_eq!(
                unsafe { nota_engine_render_offline_at(engine, audio.as_mut_ptr(), 128, 48_000.0) },
                NotaResult::Ok,
            );
        };
        render();
        render();

        let read = |track, scope| {
            let mut values = [0.0; 8];
            let mut deltas = [0.0; 8];
            let count = unsafe {
                nota_track_modulator_scope_timed(
                    engine,
                    track,
                    scope,
                    values.as_mut_ptr(),
                    deltas.as_mut_ptr(),
                    8,
                )
            } as usize;
            (values[..count].to_vec(), deltas[..count].to_vec())
        };
        let before = read(track, scope);
        assert_eq!(before.0, [1.0, 1.0]);
        assert!(nota_track_add_modulator(engine, track, 0) >= 0);
        let new_scope = nota_track_add_modulator(engine, track, 6);
        assert_eq!(read(track, scope), before);
        assert!(read(track, new_scope).0.is_empty());

        render();
        let after = read(track, scope);
        assert_eq!(after.0, [1.0, 1.0, 1.0]);
        assert_eq!(&after.1[..2], before.1);
        assert_eq!(read(track, new_scope).0, [0.0]);

        nota_engine_reset(engine);
        let fresh_track = nota_engine_add_empty_instrument_track(engine);
        assert_eq!(nota_track_add_modulator(engine, fresh_track, 0), source);
        assert_eq!(nota_track_add_modulator(engine, fresh_track, 6), scope);
        assert!(read(fresh_track, scope).0.is_empty());
        nota_engine_destroy(engine);
    }
}
