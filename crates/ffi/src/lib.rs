// SPDX-License-Identifier: AGPL-3.0-only
// ABI names and record layouts follow Nota's public nota_engine.h.
// Copyright (c) 2026 Nota DAW Team and contributors. See AUTHORS.

mod audio;
mod audition;
mod automation;
mod clips;
mod custom;
mod cv_identity;
mod device_links;
mod devices;
mod diagnostics;
mod encoding;
mod external_midi;
mod freeze;
mod gamepad;
mod gestures;
mod history;
mod hybrid;
mod import;
mod instruments;
mod live_midi;
mod midi_rack;
mod mixer;
#[cfg(all(
    test,
    any(
        target_os = "linux",
        target_os = "macos",
        all(windows, target_pointer_width = "64")
    )
))]
mod offline_transition_tests;
mod plugin_editor;
mod plugin_host;
mod rack;
mod rack_dev;
mod recording;
mod routing_activity;
mod runtime;
mod sample_loading;
mod sections;
mod session;
mod settings;
mod state;
mod telemetry;
mod timeline_selftests;
mod track_clip;
mod track_instrument;
mod track_io;
mod track_reads;
mod tracks;
mod transport;
mod warp_auto;

pub use custom::NotaCustomError;
pub use encoding::*;
pub use freeze::*;

use std::{
    cell::RefCell,
    collections::HashMap,
    ffi::{CStr, CString, c_char},
    panic::{AssertUnwindSafe, catch_unwind},
    path::Path,
    ptr,
    sync::{
        Arc, LazyLock, Mutex,
        atomic::{AtomicUsize, Ordering},
    },
};

pub use diagnostics::NotaStereoMeasure;
pub use sample_loading::NotaStreamingStats;
use serde_json::json;
use state::{Engine, MASTER_TRACK_ID};

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
#[repr(C)]
pub enum NotaResult {
    Ok = 0,
    Unknown = 1,
    InvalidArg = 2,
    AudioDevice = 3,
    AlreadyRunning = 4,
    NotRunning = 5,
}

#[repr(C)]
pub struct NotaEngine {
    _opaque: [u8; 0],
}

#[repr(C)]
#[derive(Clone, Copy)]
pub struct NotaTrackInfo {
    id: i32,
    r#type: i32,
    clip_count: i32,
    muted: i32,
    soloed: i32,
    armed: i32,
    volume: f32,
    pan: f32,
    group_id: i32,
}

#[repr(C)]
pub struct NotaClipInfo {
    start_beat: f64,
    length_beats: f64,
    kind: i32,
    active: i32,
}

const _: () = {
    use std::mem::{align_of, offset_of, size_of};
    assert!(size_of::<NotaResult>() == 4);
    assert!(size_of::<NotaTrackInfo>() == 36 && align_of::<NotaTrackInfo>() == 4);
    assert!(offset_of!(NotaTrackInfo, id) == 0);
    assert!(offset_of!(NotaTrackInfo, r#type) == 4);
    assert!(offset_of!(NotaTrackInfo, clip_count) == 8);
    assert!(offset_of!(NotaTrackInfo, muted) == 12);
    assert!(offset_of!(NotaTrackInfo, soloed) == 16);
    assert!(offset_of!(NotaTrackInfo, armed) == 20);
    assert!(offset_of!(NotaTrackInfo, volume) == 24);
    assert!(offset_of!(NotaTrackInfo, pan) == 28);
    assert!(offset_of!(NotaTrackInfo, group_id) == 32);
    if align_of::<f64>() == 8 {
        assert!(size_of::<NotaClipInfo>() == 24 && align_of::<NotaClipInfo>() == 8);
    }
    assert!(offset_of!(NotaClipInfo, start_beat) == 0);
    assert!(offset_of!(NotaClipInfo, length_beats) == 8);
    assert!(offset_of!(NotaClipInfo, kind) == 16);
    assert!(offset_of!(NotaClipInfo, active) == 20);
};

struct EngineSlot {
    admission: Mutex<()>,
    state: Mutex<Engine>,
}

static NEXT_HANDLE: AtomicUsize = AtomicUsize::new(1);
static ENGINES: LazyLock<Mutex<HashMap<usize, Arc<EngineSlot>>>> = LazyLock::new(Mutex::default);
static DATA_DIR: Mutex<Option<CString>> = Mutex::new(None);
static DATA_GENERATION: AtomicUsize = AtomicUsize::new(0);

pub(crate) fn data_dir_generation() -> usize {
    DATA_GENERATION.load(Ordering::Acquire)
}
thread_local! {
    static DATA_DIR_RETURN: RefCell<CString> = RefCell::new(CString::default());
}

pub(crate) fn guarded<T>(fallback: T, invoke: impl FnOnce() -> T) -> T {
    catch_unwind(AssertUnwindSafe(invoke)).unwrap_or_else(|_| {
        track_reads::invalidate();
        fallback
    })
}

fn access<T>(
    handle: *const NotaEngine,
    missing: T,
    failed: T,
    invoke: impl FnOnce(&mut Engine) -> T,
) -> T
where
    T: Copy,
{
    access_rolling(handle, missing, failed, |engine| {
        engine.recall_ahead();
        invoke(engine)
    })
}

/// Like access, while the look-ahead worker keeps the tracks it renders. A host polls
/// between device blocks, which is the only time that the worker has.
fn access_rolling<T>(
    handle: *const NotaEngine,
    missing: T,
    failed: T,
    invoke: impl FnOnce(&mut Engine) -> T,
) -> T
where
    T: Copy,
{
    guarded(failed, || {
        let Ok(registry) = ENGINES.lock() else {
            return failed;
        };
        let engine = registry.get(&handle.addr()).cloned();
        drop(registry);
        let Some(slot) = engine else { return missing };
        // A tight offline render loop must not reacquire the engine ahead of a waiting edit.
        let Ok(admission) = slot.admission.lock() else {
            return failed;
        };
        let Ok(mut engine) = slot.state.lock() else {
            return failed;
        };
        drop(admission);
        let revision = engine.revision();
        let result = invoke(&mut engine);
        if revision != engine.revision() {
            track_reads::invalidate();
        }
        result
    })
}

fn change(
    handle: *mut NotaEngine,
    invoke: impl FnOnce(&mut Engine) -> Result<(), NotaResult>,
) -> NotaResult {
    access(
        handle,
        NotaResult::InvalidArg,
        NotaResult::Unknown,
        |engine| {
            engine.keep_played_parameters();
            invoke(engine).err().unwrap_or(NotaResult::Ok)
        },
    )
}

#[unsafe(no_mangle)]
pub extern "C" fn nota_engine_version() -> *const c_char {
    concat!(env!("CARGO_PKG_VERSION"), "-ndms\0")
        .as_ptr()
        .cast()
}

#[unsafe(no_mangle)]
pub extern "C" fn nota_engine_create() -> *mut NotaEngine {
    guarded(ptr::null_mut(), || {
        let Ok(id) =
            NEXT_HANDLE.fetch_update(Ordering::Relaxed, Ordering::Relaxed, |id| id.checked_add(1))
        else {
            return ptr::null_mut();
        };
        let mut engine = Engine::new();
        let Ok(workers) = ndms_engine::RenderWorkers::new(-1) else {
            return ptr::null_mut();
        };
        engine.render_workers = workers;
        let Ok(mut registry) = ENGINES.lock() else {
            return ptr::null_mut();
        };
        if !engine.transport_runtime.bind_snapshot(id) {
            return ptr::null_mut();
        }
        registry.insert(
            id,
            Arc::new(EngineSlot {
                admission: Mutex::new(()),
                state: Mutex::new(engine),
            }),
        );
        ptr::without_provenance_mut(id)
    })
}

#[unsafe(no_mangle)]
pub extern "C" fn nota_engine_destroy(handle: *mut NotaEngine) {
    guarded((), || {
        transport::hide_snapshot(handle);
        let engine = ENGINES
            .lock()
            .ok()
            .and_then(|mut registry| registry.remove(&handle.addr()));
        if engine.is_some() {
            track_reads::invalidate();
        }
        drop(engine);
    });
}

#[unsafe(no_mangle)]
pub extern "C" fn nota_engine_reset(handle: *mut NotaEngine) {
    access(handle, (), (), Engine::reset);
}

#[unsafe(no_mangle)]
pub extern "C" fn nota_engine_poll(handle: *mut NotaEngine) -> NotaResult {
    let poll = |engine: &mut Engine| {
        recording::drain_input(engine)?;
        audio::poll_midi_input(engine)?;
        engine.runtime.external_midi.synthetic.pump();
        engine.keep_scene_clock()?;
        automation::write::sample(engine)
    };
    let (missing, failed) = (NotaResult::InvalidArg, NotaResult::Unknown);
    access_rolling(handle, missing, failed, |engine| {
        if engine.recording.active() || automation::write::is_writing(engine) {
            engine.recall_ahead();
        }
        poll(engine).err().unwrap_or(NotaResult::Ok)
    })
}

/// # Safety
/// A non-null path must point to a readable, NUL-terminated byte string.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn nota_set_data_dir(path: *const c_char) -> NotaResult {
    guarded(NotaResult::Unknown, || {
        let mut dir = match DATA_DIR.lock() {
            Ok(dir) => dir,
            Err(_) => return NotaResult::Unknown,
        };
        let next = if path.is_null() {
            None
        } else {
            let path = unsafe { CStr::from_ptr(path) };
            if path.to_str().is_err() {
                return NotaResult::InvalidArg;
            }
            (!path.is_empty()).then(|| path.to_owned())
        };
        if *dir != next {
            *dir = next;
            DATA_GENERATION.fetch_add(1, Ordering::Release);
            import::sf2::forget_imports();
        }
        NotaResult::Ok
    })
}

#[unsafe(no_mangle)]
pub extern "C" fn nota_get_data_dir() -> *const c_char {
    guarded(c"".as_ptr(), || {
        let configured = DATA_DIR.lock().ok().and_then(|dir| dir.clone());
        let path = configured
            .or_else(|| {
                std::env::var("NOTA_DATA_DIR")
                    .ok()
                    .and_then(|dir| CString::new(dir).ok())
            })
            .unwrap_or_default();
        DATA_DIR_RETURN.with(|buffer| {
            let mut buffer = buffer.borrow_mut();
            *buffer = path;
            buffer.as_ptr()
        })
    })
}

#[unsafe(no_mangle)]
pub extern "C" fn nota_engine_master_track_id(handle: *const NotaEngine) -> i32 {
    access(handle, 0, 0, |_| MASTER_TRACK_ID)
}

#[unsafe(no_mangle)]
pub extern "C" fn nota_engine_add_audio_track(handle: *mut NotaEngine) -> i32 {
    access(handle, 0, 0, |engine| engine.add_track().unwrap_or(0))
}

#[unsafe(no_mangle)]
pub extern "C" fn nota_engine_remove_track(handle: *mut NotaEngine, id: i32) -> NotaResult {
    change(handle, |engine| engine.remove_track(id))
}

#[unsafe(no_mangle)]
pub extern "C" fn nota_engine_track_count(handle: *const NotaEngine) -> i32 {
    access(handle, 0, 0, |engine| engine.track_count())
}

/// # Safety
/// If provided, `out` must point to writable memory for one `NotaTrackInfo`.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn nota_engine_get_track_info(
    handle: *const NotaEngine,
    index: i32,
    out: *mut NotaTrackInfo,
) -> i32 {
    if out.is_null() || !out.is_aligned() || index < 0 {
        return 0;
    }
    let Some(info) = track_reads::read(handle, index as usize) else {
        return 0;
    };
    unsafe { out.write(info) };
    1
}

/// # Safety
/// If provided, `out` must point to writable memory for one `NotaClipInfo`.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn nota_track_get_clip_info(
    handle: *const NotaEngine,
    track: i32,
    clip: i32,
    out: *mut NotaClipInfo,
) -> i32 {
    if out.is_null() || !out.is_aligned() {
        return 0;
    }
    access(handle, 0, 0, |engine| {
        let Some(info) = engine.clip_info(track, clip) else {
            return 0;
        };
        unsafe { out.write(info) };
        1
    })
}

/// # Safety
/// A non-null path must point to a readable, NUL-terminated byte string.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn nota_track_add_audio_clip(
    handle: *mut NotaEngine,
    id: i32,
    path: *const c_char,
    beat: f64,
) -> i32 {
    if path.is_null() {
        return -1;
    }
    access(handle, -1, -1, |engine| {
        let Ok(path) = unsafe { CStr::from_ptr(path) }.to_str() else {
            return -1;
        };
        if path.is_empty() {
            return -1;
        }
        engine.add_audio(id, Path::new(path), beat).unwrap_or(-1)
    })
}

#[unsafe(no_mangle)]
pub extern "C" fn nota_track_set_volume(
    handle: *mut NotaEngine,
    id: i32,
    value: f32,
) -> NotaResult {
    if !value.is_finite() {
        return NotaResult::InvalidArg;
    }
    change(handle, |engine| {
        engine.set_track_field(id, "volume", json!(value))
    })
}

#[unsafe(no_mangle)]
pub extern "C" fn nota_track_set_pan(handle: *mut NotaEngine, id: i32, value: f32) -> NotaResult {
    if !value.is_finite() {
        return NotaResult::InvalidArg;
    }
    change(handle, |engine| {
        engine.set_track_field(id, "pan", json!(value.clamp(-1.0, 1.0)))
    })
}

#[unsafe(no_mangle)]
pub extern "C" fn nota_track_set_mute(handle: *mut NotaEngine, id: i32, mute: i32) -> NotaResult {
    change(handle, |engine| {
        engine.set_track_field(id, "mute", json!(mute != 0))
    })
}

#[unsafe(no_mangle)]
pub extern "C" fn nota_track_set_solo(handle: *mut NotaEngine, id: i32, solo: i32) -> NotaResult {
    change(handle, |engine| {
        engine.set_track_field(id, "solo", json!(solo != 0))
    })
}

#[unsafe(no_mangle)]
pub extern "C" fn nota_track_set_mute_before_solo(
    handle: *mut NotaEngine,
    id: i32,
    mute: i32,
) -> NotaResult {
    change(handle, |engine| engine.set_mute_before_solo(id, mute != 0))
}

#[unsafe(no_mangle)]
pub extern "C" fn nota_track_get_mute_before_solo(handle: *const NotaEngine, id: i32) -> i32 {
    access(handle, 0, 0, |engine| {
        i32::from(engine.mute_before_solo(id))
    })
}

/// # Safety
/// A non-null name must point to a readable, NUL-terminated byte string.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn nota_track_set_name(
    handle: *mut NotaEngine,
    id: i32,
    name: *const c_char,
) -> NotaResult {
    change(handle, |engine| {
        let value = if name.is_null() {
            ""
        } else {
            unsafe { CStr::from_ptr(name) }
                .to_str()
                .map_err(|_| NotaResult::InvalidArg)?
        };
        engine.set_track_field(id, "name", json!(value))
    })
}

/// # Safety
/// For a positive capacity, a non-null output must be writable for `capacity` bytes.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn nota_track_get_name(
    handle: *mut NotaEngine,
    id: i32,
    out: *mut c_char,
    capacity: i32,
) -> i32 {
    access(handle, 0, 0, |engine| {
        let name = engine.track_name(id).as_bytes();
        let Ok(length) = i32::try_from(name.len()) else {
            return 0;
        };
        if !out.is_null() && capacity > 0 {
            let written = name.len().min(capacity as usize - 1);
            unsafe {
                ptr::copy_nonoverlapping(name.as_ptr(), out.cast(), written);
                out.add(written).write(0);
            }
        }
        length
    })
}

#[unsafe(no_mangle)]
pub extern "C" fn nota_transport_set_bpm(handle: *mut NotaEngine, bpm: f64) -> NotaResult {
    change(handle, |engine| engine.set_bpm(bpm))
}

#[unsafe(no_mangle)]
pub extern "C" fn nota_transport_bpm(handle: *const NotaEngine) -> f64 {
    access(handle, 120.0, 120.0, |engine| engine.bpm())
}

#[unsafe(no_mangle)]
pub extern "C" fn nota_engine_tempo_automated(handle: *const NotaEngine) -> i32 {
    access(handle, 0, 0, |engine| i32::from(engine.tempo_automated()))
}

#[unsafe(no_mangle)]
pub extern "C" fn nota_transport_seek(handle: *mut NotaEngine, beat: f64) -> NotaResult {
    change(handle, |engine| engine.seek(beat))
}

#[unsafe(no_mangle)]
pub extern "C" fn nota_transport_play(handle: *mut NotaEngine) -> NotaResult {
    change(handle, |engine| {
        engine.set_playing(true);
        Ok(())
    })
}

#[unsafe(no_mangle)]
pub extern "C" fn nota_transport_stop(handle: *mut NotaEngine) -> NotaResult {
    change(handle, |engine| {
        let result = recording::finish_transport(engine);
        recording::session::clear_landing(engine);
        recording::session::cancel_count_in(engine);
        engine.stop_transport();
        result
    })
}

#[unsafe(no_mangle)]
pub extern "C" fn nota_transport_is_playing(handle: *const NotaEngine) -> i32 {
    access(handle, 0, 0, |engine| i32::from(engine.published_playing()))
}

#[unsafe(no_mangle)]
pub extern "C" fn nota_transport_position_beats(handle: *const NotaEngine) -> f64 {
    access(handle, 0.0, 0.0, |engine| engine.published_position())
}

#[unsafe(no_mangle)]
pub extern "C" fn nota_tempo_beat_to_seconds(handle: *const NotaEngine, beat: f64) -> f64 {
    access(handle, 0.0, 0.0, |engine| {
        if beat.is_finite() {
            engine.seconds_at_beat(beat)
        } else {
            0.0
        }
    })
}

#[unsafe(no_mangle)]
pub extern "C" fn nota_tempo_seconds_to_beat(handle: *const NotaEngine, seconds: f64) -> f64 {
    access(handle, 0.0, 0.0, |engine| {
        if seconds.is_finite() {
            engine.beat_at_seconds(seconds)
        } else {
            0.0
        }
    })
}

#[unsafe(no_mangle)]
pub extern "C" fn nota_tempo_bpm_at(handle: *const NotaEngine, beat: f64) -> f64 {
    access(handle, 120.0, 120.0, |engine| {
        if beat.is_finite() {
            engine.tempo_at(beat)
        } else {
            120.0
        }
    })
}

fn processing_rate(rate: f64) -> Result<f64, NotaResult> {
    (0.5..=f64::from(u32::MAX))
        .contains(&rate)
        .then_some(rate)
        .ok_or(NotaResult::InvalidArg)
}

fn sample_rate(rate: f64) -> Result<u32, NotaResult> {
    if !(1.0..=f64::from(u32::MAX)).contains(&rate) || rate.fract() != 0.0 {
        return Err(NotaResult::InvalidArg);
    }
    Ok(rate as u32)
}

#[unsafe(no_mangle)]
pub extern "C" fn nota_engine_set_offline_render(
    handle: *mut NotaEngine,
    offline: i32,
    rate: f64,
) -> NotaResult {
    if !rate.is_finite() || rate < 0.0 {
        return NotaResult::InvalidArg;
    }
    change(handle, |engine| {
        engine.set_offline_render(offline != 0, rate)
    })
}

unsafe fn render(
    handle: *mut NotaEngine,
    out: *mut f32,
    cue: *mut f32,
    frames: i32,
    rate: Option<f64>,
    device_block: bool,
) -> NotaResult {
    if out.is_null()
        || !out.is_aligned()
        || !cue.is_aligned()
        || frames <= 0
        || (frames as usize) > isize::MAX as usize / 8
    {
        return NotaResult::InvalidArg;
    }
    let invoke = |engine: &mut Engine| {
        if engine.runtime.running() {
            if device_block {
                return Err(NotaResult::AlreadyRunning);
            }
            // A live device owns the graph and clock, so a bounce can only return silence.
            unsafe { out.write_bytes(0, 2 * frames as usize) };
            return Ok(());
        }
        let hybrid_began = if device_block {
            engine.prepare_simulated_hybrid()?;
            engine.cached_renderer_mut().and_then(|renderer| {
                let began = renderer.begin_device_hybrid_callback();
                renderer.begin_device_output_callback(frames as usize);
                began
            })
        } else {
            engine.detach_simulated_hybrid();
            engine.runtime.stop_audition_preview();
            None
        };
        const BLOCK: usize = 512;
        // The most frames that a device of Nota sees at once (RenderTypes.h 42).
        const CALL: usize = 16_384;
        let frames = frames as usize;
        // The monitor delay follows the host period, not the offline scratch size.
        let large_monitor = frames > BLOCK
            && engine.document().manifest()["tracks"]
                .as_array()
                .is_some_and(|tracks| {
                    tracks.iter().any(|track| {
                        track["monitor"] == true
                            && track["recordInput"].as_u64().is_some_and(|id| id >= 2)
                    })
                });
        // Initialize only the requested frames and skip the Cue scratch when absent.
        const SILENCE: [[f32; 2]; BLOCK * 2] = [[0.0; 2]; BLOCK * 2];
        let mut local = [std::mem::MaybeUninit::uninit(); BLOCK * 2];
        let mut extended;
        let size = frames.min(if large_monitor { 16_384 } else { BLOCK });
        let len = if cue.is_null() { size } else { 2 * size };
        let scratch = if large_monitor {
            extended = vec![[0.0; 2]; len];
            extended.as_mut_slice()
        } else {
            local[..len].write_copy_of_slice(&SILENCE[..len])
        };
        let (block, cue_block) = scratch.split_at_mut(size);
        let mut start_beat = 0.0;
        let mut leading = 0;
        for start in (0..frames).step_by(size) {
            let chunk = &mut block[..(frames - start).min(size)];
            let cue_chunk = (!cue.is_null()).then(|| &mut cue_block[..chunk.len()]);
            if start % CALL == 0 {
                engine.call = Some((frames - start).min(CALL));
            }
            let (beat, count_in) = if device_block {
                engine.render_device(chunk, cue_chunk)?
            } else {
                engine.render(chunk, cue_chunk, rate)?
            };
            if leading == start {
                start_beat = beat;
            }
            leading += count_in;
            if device_block {
                let rate = engine.sample_rate();
                engine.runtime.render_preview_block(chunk, rate);
            }
            unsafe {
                ptr::copy_nonoverlapping(
                    chunk.as_ptr(),
                    out.cast::<[f32; 2]>().add(start),
                    chunk.len(),
                )
            };
            if !cue.is_null() {
                unsafe {
                    ptr::copy_nonoverlapping(
                        cue_block.as_ptr(),
                        cue.cast::<[f32; 2]>().add(start),
                        chunk.len(),
                    )
                };
            }
        }
        // The host sees one callback even when its output needs several scratch buffers.
        transport::publish(engine, start_beat, leading, frames);
        if engine.playing()
            && let Some(began) = hybrid_began
            && let Some(renderer) = engine.cached_renderer_mut()
        {
            renderer.finish_device_hybrid_callback(frames, began);
        }
        Ok(())
    };
    let (missing, failed) = (NotaResult::InvalidArg, NotaResult::Unknown);
    access_rolling(handle, missing, failed, |engine| {
        invoke(engine).err().unwrap_or(NotaResult::Ok)
    })
}

/// # Safety
/// A non-null output must be writable for `2 * frames` floats.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn nota_engine_render_offline(
    handle: *mut NotaEngine,
    out: *mut f32,
    frames: i32,
) -> NotaResult {
    unsafe { render(handle, out, ptr::null_mut(), frames, None, false) }
}

/// # Safety
/// A non-null output must be writable for `2 * frames` floats.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn nota_engine_render_offline_at(
    handle: *mut NotaEngine,
    out: *mut f32,
    frames: i32,
    rate: f64,
) -> NotaResult {
    // The pinned explicit renderer treats NaN as an omitted rate. The mode setter rejects it.
    if rate.is_nan() {
        return unsafe { nota_engine_render_offline(handle, out, frames) };
    }
    match processing_rate(rate) {
        Ok(rate) => unsafe { render(handle, out, ptr::null_mut(), frames, Some(rate), false) },
        Err(error) => error,
    }
}

/// # Safety
/// A non-null output must be writable for `2 * frames` floats.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn nota_engine_render_device_block(
    handle: *mut NotaEngine,
    out: *mut f32,
    frames: i32,
) -> NotaResult {
    unsafe { render(handle, out, ptr::null_mut(), frames, None, true) }
}

/// # Safety
/// Each non-null output must be writable for `2 * frames` floats.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn nota_engine_render_device_block_cue(
    handle: *mut NotaEngine,
    main: *mut f32,
    cue: *mut f32,
    frames: i32,
) -> NotaResult {
    unsafe { render(handle, main, cue, frames, None, true) }
}
