// SPDX-License-Identifier: AGPL-3.0-only
// Warp marker authoring follows ClipWarpOps.cpp at Nota ea4778c2.
// Copyright (c) 2026 Nota DAW Team and contributors. See AUTHORS.

use std::path::Path;
pub(crate) mod build;

use ndms_import::{beat_markers, detect_warp};
use serde_json::{Value, json};

use crate::{
    NotaEngine, NotaResult, access,
    clips::ClipAddress,
    state::{Engine, SampleAsset},
};

pub(crate) enum Warp {
    Uniform(f64),
    Beats,
}

/// Markers that lay a source region over whole beats at `bpm`.
pub(crate) struct Fit {
    bpm: f64,
    beats: f64,
    markers: Vec<(f64, f64)>,
}

impl Fit {
    /// Fit `length` frames to the tempo that is passed or detected; `None` without a pulse.
    pub(crate) fn measure(
        asset: &SampleAsset,
        (offset, length): (f64, usize),
        mode: Warp,
    ) -> Option<Self> {
        let (bpm, onsets) = match mode {
            Warp::Uniform(bpm) if !bpm.is_finite() => return None,
            Warp::Uniform(bpm) if bpm > 0.0 => (bpm, Vec::new()),
            _ => {
                let audio = asset.pcm(offset as usize..offset as usize + length).ok()?;
                detect_warp(&audio, asset.sample_rate(), matches!(mode, Warp::Beats))
            }
        };
        let (beats, markers) =
            beat_markers(offset, length as f64, asset.sample_rate(), bpm, &onsets)?;
        Some(Self {
            bpm,
            beats,
            markers,
        })
    }

    /// Keep the clip's length at `bpm`, so that warping leaves its audio where it is.
    pub(crate) fn neutral(rate: u32, (offset, length): (f64, usize), bpm: f64) -> Self {
        let beats = length as f64 / f64::from(rate) * bpm / 60.0;
        Self {
            bpm,
            beats,
            markers: vec![(offset, 0.0), (offset + length as f64, beats)],
        }
    }

    /// Replace the clip's warp with this one over the whole material.
    pub(crate) fn install(self, clip: &mut Value) -> Result<(), NotaResult> {
        clip.as_object_mut()
            .ok_or(NotaResult::InvalidArg)?
            .remove("warpSourceWindow");
        clip["warpBeats"] = json!(self.beats);
        clip["warpPlayStart"] = json!(0.0);
        clip["warpPlayEnd"] = json!(0.0);
        clip["warpMarkers"] = self
            .markers
            .into_iter()
            .map(|(src, beat)| json!({"src":src,"beat":beat}))
            .collect();
        Ok(())
    }
}

fn warp(engine: &mut Engine, track: i32, clip: i32, mode: Warp) -> Option<f64> {
    let address = ClipAddress::resolve(engine, track, clip)
        .ok()?
        .audio()
        .ok()?;
    let clip = address.get(engine);
    let asset = engine.sample_by_path(Path::new(clip["sample"].as_str()?))?;
    let region = crate::clips::effective_region(clip, asset.frame_count())?;
    let beats_mode = matches!(mode, Warp::Beats);
    let fit = Fit::measure(asset, region, mode)?;
    let bpm = fit.bpm;
    address
        .edit_warp(engine, |clip| {
            clip["warpEnabled"] = json!(1);
            if beats_mode {
                clip["warpMode"] = json!(0);
            }
            fit.install(clip)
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
