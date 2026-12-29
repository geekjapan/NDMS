// SPDX-License-Identifier: AGPL-3.0-only
// Warp marker authoring follows ClipWarpOps.cpp at Nota ea4778c2.
// Copyright (c) 2026 Nota DAW Team and contributors. See AUTHORS.

use std::path::Path;
pub(crate) mod build;

use ndms_import::detect_warp;
use serde_json::json;

use crate::{NotaEngine, NotaResult, access, clips::ClipAddress, state::Engine};

enum Warp {
    Uniform(f64),
    Beats,
}

fn warp(engine: &mut Engine, track: i32, clip: i32, mode: Warp) -> Option<f64> {
    let address = ClipAddress::resolve(engine, track, clip)
        .ok()?
        .audio()
        .ok()?;
    let clip = address.get(engine);
    let asset = engine.sample_by_path(Path::new(clip["sample"].as_str()?))?;
    let (offset, length) = crate::clips::effective_region(clip, asset.frame_count())?;
    let beats_mode = matches!(mode, Warp::Beats);
    let (bpm, onsets) = match mode {
        Warp::Uniform(bpm) if !bpm.is_finite() => return None,
        Warp::Uniform(bpm) if bpm > 0.0 => (bpm, Vec::new()),
        _ => {
            let audio = asset.pcm(offset as usize..offset as usize + length).ok()?;
            detect_warp(&audio, asset.sample_rate(), beats_mode)
        }
    };
    if !bpm.is_finite() || bpm <= 0.0 {
        return None;
    }
    let beats = (length as f64 / f64::from(asset.sample_rate()) * bpm / 60.0)
        .round()
        .max(1.0);
    if !beats.is_finite() {
        return None;
    }
    let mut markers = vec![json!({"src":offset,"beat":0.0})];
    let mut previous = 0.0;
    for onset in onsets {
        let source = offset.trunc() + onset as f64;
        let beat = ((source - offset) / length as f64 * beats * 4.0).round() / 4.0;
        if beat > previous + 1e-6 && beat < beats - 1e-6 {
            markers.push(json!({"src":source,"beat":beat}));
            previous = beat;
        }
    }
    markers.push(json!({"src":offset + length as f64,"beat":beats}));
    address
        .edit_warp(engine, |clip| {
            clip.as_object_mut()
                .ok_or(NotaResult::InvalidArg)?
                .remove("warpSourceWindow");
            clip["warpEnabled"] = json!(1);
            if beats_mode {
                clip["warpMode"] = json!(0);
            }
            clip["warpBeats"] = json!(beats);
            clip["warpPlayStart"] = json!(0.0);
            clip["warpPlayEnd"] = json!(0.0);
            clip["warpMarkers"] = json!(markers);
            Ok(())
        })
        .ok()?;
    Some(bpm)
}

#[unsafe(no_mangle)]
pub extern "C" fn nota_clip_auto_warp(engine: *mut NotaEngine, track: i32, clip: i32) -> f64 {
    nota_clip_auto_warp_bpm(engine, track, clip, 0.0)
}

#[unsafe(no_mangle)]
pub extern "C" fn nota_clip_auto_warp_bpm(
    engine: *mut NotaEngine,
    track: i32,
    clip: i32,
    bpm: f64,
) -> f64 {
    access(engine, 0.0, 0.0, |engine| {
        warp(engine, track, clip, Warp::Uniform(bpm)).unwrap_or(0.0)
    })
}

#[unsafe(no_mangle)]
pub extern "C" fn nota_clip_beat_warp(engine: *mut NotaEngine, track: i32, clip: i32) -> f64 {
    access(engine, 0.0, 0.0, |engine| {
        warp(engine, track, clip, Warp::Beats).unwrap_or(0.0)
    })
}
