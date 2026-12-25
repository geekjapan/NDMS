// SPDX-License-Identifier: AGPL-3.0-only
// Warp marker authoring follows ClipWarpOps.cpp at Nota ea4778c2.
// Copyright (c) 2026 Nota DAW Team and contributors. See AUTHORS.

use std::path::Path;
pub(crate) mod build;

use serde_json::json;

use crate::{NotaEngine, access, clips::ClipAddress, import::analysis::detect_warp, state::Engine};

fn warp(engine: &mut Engine, track: i32, clip: i32, beats_mode: bool) -> Option<f64> {
    let address = ClipAddress::resolve(engine, track, clip)
        .ok()?
        .audio()
        .ok()?;
    let clip = address.get(engine);
    let asset = engine.sample_by_path(Path::new(clip["sample"].as_str()?))?;
    if asset.is_streaming() {
        return None;
    }
    let offset = clip["sourceOffsetFrames"].as_f64().unwrap_or(0.0);
    if !offset.is_finite() || offset < 0.0 || offset >= asset.frame_count() as f64 {
        return None;
    }
    let remaining = asset.frame_count() - offset as usize;
    let length = clip["lengthFrames"]
        .as_u64()
        .and_then(|frames| usize::try_from(frames).ok())
        .filter(|&frames| frames > 0)
        .unwrap_or(remaining)
        .min(remaining);
    let audio = asset.pcm(offset as usize..offset as usize + length).ok()?;
    let (bpm, onsets) = detect_warp(&audio, asset.sample_rate(), beats_mode);
    if bpm <= 0.0 {
        return None;
    }
    let beats = (length as f64 / f64::from(asset.sample_rate()) * bpm / 60.0)
        .round()
        .max(1.0);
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
    engine
        .edit_manifest(|manifest| {
            let clip = address.content_mut(manifest)?;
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
    access(engine, 0.0, 0.0, |engine| {
        warp(engine, track, clip, false).unwrap_or(0.0)
    })
}

#[unsafe(no_mangle)]
pub extern "C" fn nota_clip_beat_warp(engine: *mut NotaEngine, track: i32, clip: i32) -> f64 {
    access(engine, 0.0, 0.0, |engine| {
        warp(engine, track, clip, true).unwrap_or(0.0)
    })
}
