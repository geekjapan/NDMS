// SPDX-License-Identifier: AGPL-3.0-only
// ABI names, record layouts and numeric bounds follow Nota's nota_engine.h.
// Copyright (c) 2026 Nota DAW Team and contributors. See AUTHORS.

use std::{mem, ptr};

use ndms_engine::PanLaw;
use serde_json::{Value, json};

use crate::{NotaEngine, NotaResult, access, change, state::MASTER_TRACK_ID};

mod diagnostics;
mod meters;
pub(crate) use meters::Meters;

#[repr(C)]
#[derive(Clone, Copy, Default)]
pub struct NotaMeter {
    peak_l: f32,
    peak_r: f32,
    rms_l: f32,
    rms_r: f32,
}

#[repr(C)]
pub struct NotaTrackMeterEntry {
    track_id: i32,
    meter: NotaMeter,
}

const _: () = {
    assert!(mem::size_of::<NotaMeter>() == 16 && mem::align_of::<NotaMeter>() == 4);
    assert!(mem::offset_of!(NotaMeter, peak_l) == 0);
    assert!(mem::offset_of!(NotaMeter, peak_r) == 4);
    assert!(mem::offset_of!(NotaMeter, rms_l) == 8);
    assert!(mem::offset_of!(NotaMeter, rms_r) == 12);
    assert!(
        mem::size_of::<NotaTrackMeterEntry>() == 20 && mem::align_of::<NotaTrackMeterEntry>() == 4
    );
    assert!(mem::offset_of!(NotaTrackMeterEntry, track_id) == 0);
    assert!(mem::offset_of!(NotaTrackMeterEntry, meter) == 4);
};

#[unsafe(no_mangle)]
pub extern "C" fn nota_engine_set_pan_law(
    engine: *mut NotaEngine,
    law: i32,
    checkpoint: i32,
) -> NotaResult {
    let law = match law {
        0 => PanLaw::Balance,
        1 => PanLaw::Stereo,
        _ => return NotaResult::InvalidArg,
    };
    change(engine, |engine| {
        engine.set_mixer_pan_law(law, checkpoint != 0)
    })
}

#[unsafe(no_mangle)]
pub extern "C" fn nota_engine_pan_law(engine: *const NotaEngine) -> i32 {
    access(engine, 0, 0, |engine| {
        i32::from(engine.document().manifest()["mixer"]["panLaw"].as_str() == Some("stereo"))
    })
}

#[unsafe(no_mangle)]
pub extern "C" fn nota_engine_set_cue_volume(engine: *mut NotaEngine, gain: f32) -> NotaResult {
    if !gain.is_finite() {
        return NotaResult::InvalidArg;
    }
    set_number(engine, "mixer", "cueVolume", gain.clamp(0.0, 2.0))
}

#[unsafe(no_mangle)]
pub extern "C" fn nota_engine_cue_volume(engine: *const NotaEngine) -> f32 {
    access(engine, 0.0, 0.0, |engine| {
        number(engine.document().manifest(), "mixer", "cueVolume", 1.0)
    })
}

#[unsafe(no_mangle)]
pub extern "C" fn nota_engine_set_master_volume(engine: *mut NotaEngine, gain: f32) -> NotaResult {
    if !(0.0..=4.0).contains(&gain) {
        return NotaResult::InvalidArg;
    }
    set_number(engine, "transport", "masterVolume", gain)
}

#[unsafe(no_mangle)]
pub extern "C" fn nota_engine_master_volume(engine: *const NotaEngine) -> f32 {
    access(engine, 1.0, 1.0, |engine| {
        engine.rendered_master_controls().map_or_else(
            || {
                number(
                    engine.document().manifest(),
                    "transport",
                    "masterVolume",
                    1.0,
                )
            },
            |controls| controls[1],
        )
    })
}

#[unsafe(no_mangle)]
pub extern "C" fn nota_engine_set_master_pan(engine: *mut NotaEngine, pan: f32) -> NotaResult {
    if !pan.is_finite() {
        return NotaResult::InvalidArg;
    }
    set_number(engine, "master", "pan", pan.clamp(-1.0, 1.0))
}

#[unsafe(no_mangle)]
pub extern "C" fn nota_engine_master_pan(engine: *const NotaEngine) -> f32 {
    access(engine, 0.0, 0.0, |engine| {
        engine.rendered_master_controls().map_or_else(
            || number(engine.document().manifest(), "master", "pan", 0.0),
            |controls| controls[0],
        )
    })
}

fn set_number(engine: *mut NotaEngine, scope: &str, key: &str, value: f32) -> NotaResult {
    change(engine, |engine| {
        engine.edit_live_manifest(|manifest| {
            if manifest[scope].is_null() {
                manifest[scope] = json!({});
            }
            let object = manifest[scope]
                .as_object_mut()
                .ok_or(NotaResult::InvalidArg)?;
            object.insert(key.into(), json!(value));
            Ok(())
        })
    })
}

fn number(manifest: &Value, scope: &str, field: &str, default: f32) -> f32 {
    manifest[scope][field]
        .as_f64()
        .map_or(default, |value| value as f32)
}

/// # Safety
/// A non-null, aligned output must be writable for one meter.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn nota_engine_track_meter(
    engine: *const NotaEngine,
    track: i32,
    out: *mut NotaMeter,
) -> i32 {
    if out.is_null() || !out.is_aligned() {
        return 0;
    }
    access(engine, 0, 0, |engine| {
        let meter = if track == MASTER_TRACK_ID {
            engine.meters.master()
        } else if let Some(index) = engine.track_index(track) {
            engine.meters.track(index)
        } else {
            unsafe { out.write(NotaMeter::default()) };
            return 0;
        };
        unsafe { out.write(meter) };
        1
    })
}

/// # Safety
/// A non-null, aligned output with a positive capacity must be writable for
/// `capacity` entries.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn nota_engine_read_track_meters(
    engine: *const NotaEngine,
    out: *mut NotaTrackMeterEntry,
    capacity: i32,
) -> i32 {
    if !out.is_null()
        && capacity > 0
        && (!out.is_aligned()
            || capacity as usize > isize::MAX as usize / mem::size_of::<NotaTrackMeterEntry>())
    {
        return 0;
    }
    access(engine, 0, 0, |engine| {
        let total = engine.track_count();
        if !out.is_null() && capacity > 0 {
            for index in 0..total.min(capacity) as usize {
                let Some(track_id) = engine.track_id(index) else {
                    return 0;
                };
                unsafe {
                    ptr::write(
                        out.add(index),
                        NotaTrackMeterEntry {
                            track_id,
                            meter: engine.meters.track(index),
                        },
                    );
                }
            }
        }
        total
    })
}

/// # Safety
/// A non-null, aligned output must be writable for one meter.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn nota_engine_master_meter(
    engine: *const NotaEngine,
    out: *mut NotaMeter,
) -> NotaResult {
    if out.is_null() || !out.is_aligned() {
        return NotaResult::InvalidArg;
    }
    access(
        engine,
        NotaResult::InvalidArg,
        NotaResult::Unknown,
        |engine| {
            unsafe { out.write(engine.meters.master()) };
            NotaResult::Ok
        },
    )
}

/// # Safety
/// A non-null, aligned output must be writable for one meter.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn nota_engine_cue_meter(
    engine: *const NotaEngine,
    out: *mut NotaMeter,
) -> NotaResult {
    if out.is_null() || !out.is_aligned() {
        return NotaResult::InvalidArg;
    }
    access(
        engine,
        NotaResult::InvalidArg,
        NotaResult::Unknown,
        |engine| {
            unsafe { out.write(engine.meters.cue()) };
            NotaResult::Ok
        },
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::state::Engine;

    #[test]
    fn return_meter_keeps_the_rendered_block_until_the_next_callback() {
        let directory = tempfile::tempdir().unwrap();
        let tone = directory.path().join("send.wav");
        ndms_media::Audio {
            sample_rate: 48_000,
            frames: vec![[0.25; 2]; 512],
        }
        .write_wav(&tone)
        .unwrap();

        let mut engine = Engine::new();
        let source = engine.add_track().unwrap();
        engine.add_audio(source, &tone, 0.0).unwrap();
        engine
            .set_track_field(source, "sends", json!([0.5]))
            .unwrap();
        engine.add_track_row(json!({
            "type": 2, "returnIndex": 0,
            "automation": [{"target": 0, "points": [{"beat": 0.0, "value": 0.5}, {"beat": 1.0, "value": 0.0}]}]
        })).unwrap();
        let mut output = [[0.0; 2]; 128];
        engine.set_playing(true);
        engine.render(&mut output, None, Some(48_000.0)).unwrap();
        let sounded = engine.meters.track(1).peak_l;
        assert!(sounded > 0.01);

        engine.stop_transport();
        assert_eq!(engine.meters.track(1).peak_l, sounded);
        engine.seek(1.0).unwrap();
        engine.render(&mut output, None, None).unwrap();
        assert_eq!(engine.meters.track(1).peak_l, 0.0);
        assert_eq!(engine.track_info(1).unwrap().volume, 0.0);
        assert_eq!(engine.position(), 1.0);
        assert_eq!(output, [[0.0; 2]; 128]);
    }
}
