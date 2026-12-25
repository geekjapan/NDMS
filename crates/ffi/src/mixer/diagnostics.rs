// SPDX-License-Identifier: AGPL-3.0-only
// Master automation checks adapted from Nota's EngineAutomationClipMaster.cpp.
// Copyright (c) 2026 Nota DAW Team and contributors. See AUTHORS.

use std::sync::Arc;

use ndms_engine::Renderer;
use ndms_media::Audio;

use crate::{
    NotaEngine, NotaResult, access,
    automation::{
        NotaAutomationPoint, nota_track_add_automation_lane, nota_track_automation_lane_count,
        nota_track_automation_set_points,
    },
    devices::{nota_track_add_builtin_device, nota_track_device_count, nota_track_remove_device},
    guarded, nota_engine_add_audio_track, nota_engine_create, nota_engine_destroy,
    state::MASTER_TRACK_ID,
};

use super::{nota_engine_master_pan, nota_engine_set_master_pan};

const RATE: u32 = 48_000;
const MASTER: i32 = MASTER_TRACK_ID;

struct Probe(*mut NotaEngine);

impl Drop for Probe {
    fn drop(&mut self) {
        nota_engine_destroy(self.0);
    }
}

#[unsafe(no_mangle)]
pub extern "C" fn nota_engine_master_automation_selftest(engine: *mut NotaEngine) -> i32 {
    if !access(engine, false, false, |_| true) {
        return -1;
    }
    guarded(-1, || run().err().unwrap_or_default())
}

fn run() -> Result<(), i32> {
    let probe = Probe(nota_engine_create());
    let handle = probe.0;
    if handle.is_null() {
        return Err(-1);
    }
    if nota_track_add_automation_lane(handle, MASTER, 0, -1, -1) != -1
        || nota_track_add_automation_lane(handle, MASTER, 4, 0, 0) != -1
    {
        return Err(1);
    }
    if nota_engine_set_master_pan(handle, -3.0) != NotaResult::Ok
        || nota_engine_master_pan(handle) != -1.0
        || nota_engine_set_master_pan(handle, 0.25) != NotaResult::Ok
        || nota_engine_master_pan(handle) != 0.25
    {
        return Err(2);
    }
    let pan = nota_track_add_automation_lane(handle, MASTER, 1, -1, -1);
    if pan < 0 || !points(handle, pan, -1.0, 1.0) || !check_pan_curve(handle) {
        return Err(3);
    }
    if nota_engine_add_audio_track(handle) < 0 {
        return Err(4);
    }
    let eq = nota_track_add_builtin_device(handle, MASTER, 0);
    if eq < 0 {
        return Err(4);
    }
    let lane = nota_track_add_automation_lane(handle, MASTER, 2, eq, 13);
    if lane < 0 || !points(handle, lane, -12.0, -12.0) {
        return Err(4);
    }
    let cut = eq_impulse(handle).ok_or(4)?;
    if !points(handle, lane, 12.0, 12.0) {
        return Err(4);
    }
    let boost = eq_impulse(handle).ok_or(4)?;
    let difference: f32 = cut
        .iter()
        .zip(boost)
        .map(|(a, b)| (a[0] - b[0]).abs())
        .sum();
    if difference <= 1e-4 || !difference.is_finite() {
        return Err(4);
    }
    if nota_track_automation_lane_count(handle, MASTER) != 2
        || nota_track_remove_device(handle, MASTER, eq) != NotaResult::Ok
        || nota_track_automation_lane_count(handle, MASTER) != 1
        || nota_track_device_count(handle, MASTER) != 0
    {
        return Err(5);
    }
    if !access(handle, false, false, |engine| engine.undo().is_ok())
        || nota_track_automation_lane_count(handle, MASTER) != 2
        || nota_track_device_count(handle, MASTER) != 1
        || eq_impulse(handle).as_ref() != Some(&boost)
    {
        return Err(6);
    }
    Ok(())
}

fn points(engine: *mut NotaEngine, lane: i32, start: f32, end: f32) -> bool {
    let points = [
        NotaAutomationPoint {
            beat: 0.0,
            value: start,
            curve: 0.0,
        },
        NotaAutomationPoint {
            beat: 4.0,
            value: end,
            curve: 0.0,
        },
    ];
    unsafe {
        nota_track_automation_set_points(engine, MASTER, lane, points.as_ptr(), 2) == NotaResult::Ok
    }
}

fn check_pan_curve(engine: *mut NotaEngine) -> bool {
    access(engine, false, false, |engine| {
        let Ok(mut renderer) = Renderer::prepare(engine.document(), RATE) else {
            return false;
        };
        let mut sample = [[0.0; 2]; 1];
        renderer.process(&mut sample);
        let first = renderer.master_controls()[0];
        renderer.seek(u64::from(RATE));
        renderer.process(&mut sample);
        first == -1.0 && renderer.master_controls()[0].abs() < 1e-4
    })
}

fn eq_impulse(engine: *mut NotaEngine) -> Option<[[f32; 2]; 512]> {
    access(engine, None, None, |engine| {
        let mut output = [[0.0; 2]; 512];
        let mut audio = Audio {
            sample_rate: RATE,
            frames: output.to_vec(),
        };
        audio.frames[0] = [0.25; 2];
        let mut renderer =
            Renderer::prepare_frozen(engine.document(), RATE, 0, Arc::new(audio)).ok()?;
        renderer.process(&mut output);
        (!renderer.faulted()).then_some(output)
    })
}
