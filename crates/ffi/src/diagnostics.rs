// SPDX-License-Identifier: AGPL-3.0-only
// ABI signatures follow Nota's public nota_engine.h.
// Copyright (c) 2026 Nota DAW Team and contributors. See AUTHORS.

use ndms_engine::{NodeId, StereoMeasure};

mod fx;

use crate::{NotaEngine, NotaResult, access, access_rolling, change, state::MASTER_TRACK_ID};

#[repr(C)]
pub struct NotaStereoMeasure {
    track_id: i32,
    level_db: f32,
    balance: f32,
    width: f32,
    correlation: f32,
}

const _: () = {
    use std::mem::{align_of, offset_of, size_of};
    assert!(size_of::<NotaStereoMeasure>() == 20 && align_of::<NotaStereoMeasure>() == 4);
    assert!(offset_of!(NotaStereoMeasure, balance) == 8);
    assert!(offset_of!(NotaStereoMeasure, correlation) == 16);
    assert!(offset_of!(NotaStereoMeasure, level_db) == 4);
    assert!(offset_of!(NotaStereoMeasure, track_id) == 0);
    assert!(offset_of!(NotaStereoMeasure, width) == 12);
};

impl NotaStereoMeasure {
    fn new(track_id: i32, sample: StereoMeasure) -> Self {
        Self {
            track_id,
            level_db: sample.level_db,
            balance: sample.balance,
            width: sample.width,
            correlation: sample.correlation,
        }
    }
}

/// # Safety
/// A non-null output with positive capacity must be writable for `cap` aligned rows.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn nota_engine_stereo_measures(
    handle: *const NotaEngine,
    out: *mut NotaStereoMeasure,
    cap: i32,
) -> i32 {
    if !out.is_null() && cap > 0 && !out.is_aligned() {
        return 0;
    }
    let cap = if out.is_null() {
        0
    } else {
        cap.max(0) as usize
    };
    access(handle, 0, 0, |engine| {
        let readback = engine.stereo_readback();
        let tracks = engine.document().manifest()["tracks"]
            .as_array()
            .into_iter()
            .flatten();
        let rows = tracks
            .enumerate()
            .filter_map(|(index, track)| {
                if track["type"].as_i64() == Some(3) {
                    return None;
                }
                Some((engine.track_id(index)?, NodeId::Track(index)))
            })
            .chain(std::iter::once((MASTER_TRACK_ID, NodeId::Master)));
        let mut count = 0;
        for (id, node) in rows {
            if count < cap {
                let data = readback
                    .and_then(|readback| readback.measure(node))
                    .unwrap_or_default();
                unsafe { out.add(count).write(NotaStereoMeasure::new(id, data)) };
            }
            count += 1;
        }
        i32::try_from(count).unwrap_or(i32::MAX)
    })
}

#[unsafe(no_mangle)]
pub extern "C" fn nota_engine_set_render_threads(
    handle: *mut NotaEngine,
    count: i32,
) -> NotaResult {
    change(handle, |engine| {
        if engine.runtime.running() {
            return Err(NotaResult::AlreadyRunning);
        }
        let workers = ndms_engine::RenderWorkers::new(count).map_err(|_| NotaResult::Unknown)?;
        let threads = ndms_engine::RenderThreads::new(Some(workers.thread_count()));
        engine.detach_simulated_hybrid();
        engine.render_workers = workers;
        engine.runtime.set_render_threads(threads);
        Ok(())
    })
}

/// Render thread n is one thread of the offline pool and one of the device pool.
/// They never work at the same time.
fn thread_seconds(engine: &crate::state::Engine) -> impl ExactSizeIterator<Item = f64> {
    let device = engine.runtime.render_threads().cpu_seconds();
    let offline = engine.render_workers.cpu_seconds();
    offline
        .enumerate()
        .map(move |(index, used)| used + device.get(index).unwrap_or(&0.0))
}

#[unsafe(no_mangle)]
pub extern "C" fn nota_engine_render_threads(handle: *const NotaEngine) -> i32 {
    access(handle, 0, 0, |engine| {
        engine.render_workers.thread_count() as i32
    })
}

#[unsafe(no_mangle)]
pub extern "C" fn nota_engine_render_threads_cpu_seconds(handle: *const NotaEngine) -> f64 {
    access_rolling(handle, 0.0, 0.0, |engine| thread_seconds(engine).sum())
}

/// # Safety
/// A non-null output must permit writes of up to capacity aligned doubles.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn nota_engine_audio_thread_cpu_seconds(
    handle: *const NotaEngine,
    seconds: *mut f64,
    capacity: i32,
) -> i32 {
    if capacity < 1 || seconds.is_null() || !seconds.is_aligned() {
        return 0;
    }
    access_rolling(handle, 0, 0, |engine| {
        let workers = thread_seconds(engine);
        let written = 1 + workers.len() as i32;
        if capacity < written {
            return 0;
        }
        let observed = engine
            .runtime
            .audio_thread_cpu_seconds()
            .unwrap_or(f64::NAN);
        unsafe { seconds.write(observed) };
        for (index, value) in workers.enumerate() {
            unsafe { seconds.add(index + 1).write(value) };
        }
        written
    })
}

#[unsafe(no_mangle)]
pub extern "C" fn nota_engine_mix_undo_selftest(handle: *mut NotaEngine) -> i32 {
    access(handle, 0, 0, |engine| i32::from(engine.mix_undo_selftest()))
}

#[unsafe(no_mangle)]
pub extern "C" fn nota_pdc_selftest() -> i32 {
    i32::from(ndms_engine::compensation_delay_selftest())
}

#[unsafe(no_mangle)]
pub extern "C" fn nota_engine_reverb_wrap_selftest(handle: *mut NotaEngine) -> i32 {
    access(handle, 0, 0, |_| {
        i32::from(ndms_effects::reverb_comb_wrap_selftest())
    })
}

#[unsafe(no_mangle)]
pub extern "C" fn nota_asio_selftest() -> i32 {
    crate::guarded(0, || i32::from(ndms_io::asio_format::selftest()))
}
