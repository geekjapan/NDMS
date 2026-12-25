// SPDX-License-Identifier: AGPL-3.0-only
// Diagnostic scenarios adapted from Nota's EngineAutomation*.cpp.
// Copyright (c) 2026 Nota DAW Team and contributors. See AUTHORS.

use std::sync::Arc;

use ndms_engine::{NodeId, Renderer};
use ndms_media::Audio;
use ndms_project::ProjectDocument;
use serde_json::{Value, json};

use super::{NotaAutomationPoint, lane, nota_track_add_automation_lane, write};
use crate::{
    NotaEngine, NotaResult, access, devices, nota_engine_add_audio_track, nota_engine_create,
    nota_engine_destroy, nota_track_set_pan, nota_track_set_volume,
};

const RATE: u32 = 48_000;
const FRAMES_PER_BEAT: f64 = 24_000.0;
const INPUT: f32 = 0.25;

fn synthetic(tracks: Value) -> Option<Renderer> {
    let document = ProjectDocument::new()
        .with_manifest(json!({
            "formatVersion":39, "transport":{"bpm":120}, "tracks":tracks
        }))
        .ok()?;
    let source = Arc::new(Audio {
        sample_rate: RATE,
        frames: vec![[INPUT; 2]; 6 * FRAMES_PER_BEAT as usize],
    });
    Renderer::prepare_frozen(&document, RATE, 0, source).ok()
}

fn sample_at(renderer: &mut Renderer, beat: f64) -> f32 {
    renderer.seek((beat * FRAMES_PER_BEAT).round() as u64);
    let mut output = [[0.0; 2]; 1];
    renderer.process(&mut output);
    output[0][0] / (INPUT * std::f32::consts::FRAC_1_SQRT_2)
}

fn close(a: f32, b: f32) -> bool {
    (a - b).abs() <= 1e-4
}

fn curve(first: Value, last: Value) -> Option<Renderer> {
    synthetic(json!([{"type":0,"automation":[{"target":0,"points":[first,last]}]}]))
}

fn volume_check() -> Option<bool> {
    let mut render = curve(
        json!({"beat":1.0,"value":1.0}),
        json!({"beat":5.0,"value":0.0}),
    )?;
    Some(
        close(sample_at(&mut render, 0.0), 1.0)
            && close(sample_at(&mut render, 3.0), 0.5)
            && close(sample_at(&mut render, 5.5), 0.0),
    )
}

fn curvature_check() -> Option<bool> {
    let last = json!({"beat":4.0,"value":1.0});
    let mut ease_out = curve(json!({"beat":0.0,"value":0.0,"curve":1.0}), last.clone())?;
    let mut ease_in = curve(json!({"beat":0.0,"value":0.0,"curve":-1.0}), last)?;
    let middle_out = sample_at(&mut ease_out, 2.0);
    let middle_in = sample_at(&mut ease_in, 2.0);
    if middle_out < 0.6
        || middle_in > 0.4
        || !close(middle_in, 1.0 - middle_out)
        || sample_at(&mut ease_out, 0.04) > 0.1
    {
        return Some(false);
    }
    let mut cut = curve(
        json!({"beat":1.0,"value":sample_at(&mut ease_in,1.0),"curve":-0.5}),
        json!({"beat":3.0,"value":sample_at(&mut ease_in,3.0)}),
    )?;
    Some(
        (4..=12).all(|step| {
            let beat = f64::from(step) / 4.0;
            close(sample_at(&mut cut, beat), sample_at(&mut ease_in, beat))
        }) && close(sample_at(&mut ease_in, 0.0), 0.0)
            && close(sample_at(&mut ease_in, 4.0), 1.0),
    )
}

#[unsafe(no_mangle)]
pub extern "C" fn nota_engine_automation_selftest(handle: *const NotaEngine) -> i32 {
    access(handle, 0, 0, |_| i32::from(volume_check() == Some(true)))
}

#[unsafe(no_mangle)]
pub extern "C" fn nota_engine_automation_curve_selftest(handle: *const NotaEngine) -> i32 {
    access(handle, 0, 0, |_| i32::from(curvature_check() == Some(true)))
}

struct IsolatedEngine(*mut NotaEngine);

impl IsolatedEngine {
    fn new() -> Option<Self> {
        let handle = nota_engine_create();
        (!handle.is_null()).then_some(Self(handle))
    }
}

impl Drop for IsolatedEngine {
    fn drop(&mut self) {
        if !self.0.is_null() {
            nota_engine_destroy(self.0);
        }
    }
}

fn remap_check() -> Option<bool> {
    let fresh = IsolatedEngine::new()?;
    let handle = fresh.0;
    let track = nota_engine_add_audio_track(handle);
    for (index, (kind, parameter)) in [(3, 1), (4, 2), (2, 3)].into_iter().enumerate() {
        if devices::nota_track_add_builtin_device(handle, track, kind) != index as i32
            || nota_track_add_automation_lane(handle, track, 2, index as i32, parameter)
                != index as i32
        {
            return Some(false);
        }
    }
    if nota_track_add_automation_lane(handle, track, 0, -1, -1) != 3 {
        return Some(false);
    }
    let slot = |index| {
        access(handle, -1, -1, |engine| {
            lane(engine, track, index)
                .and_then(|row| row["deviceIndex"].as_i64())
                .unwrap_or(-1) as i32
        })
    };
    if devices::nota_track_move_device(handle, track, 0, 2) != NotaResult::Ok
        || [slot(0), slot(1), slot(2), slot(3)] != [2, 0, 1, -1]
        || devices::nota_track_move_device(handle, track, 2, 0) != NotaResult::Ok
        || [slot(0), slot(1), slot(2)] != [0, 1, 2]
        || devices::nota_track_remove_device(handle, track, 1) != NotaResult::Ok
    {
        return Some(false);
    }
    Some(
        super::nota_track_automation_lane_count(handle, track) == 3
            && [slot(0), slot(1), slot(2)] == [0, 1, -1]
            && devices::nota_track_device_builtin_kind(handle, track, 0) == 3
            && devices::nota_track_device_builtin_kind(handle, track, 1) == 2,
    )
}

#[unsafe(no_mangle)]
pub extern "C" fn nota_engine_automation_device_remap_selftest(handle: *const NotaEngine) -> i32 {
    access(handle, 0, 0, |_| i32::from(remap_check() == Some(true)))
}

fn control_write_check() -> Option<bool> {
    let fresh = IsolatedEngine::new()?;
    let handle = fresh.0;
    let track = nota_engine_add_audio_track(handle);
    if track < 0 || crate::nota_transport_play(handle) != NotaResult::Ok {
        return Some(false);
    }
    let mut rendered = [0.0; 256];
    let mut render = || unsafe {
        crate::nota_engine_render_offline_at(handle, rendered.as_mut_ptr(), 128, f64::from(RATE))
    };
    if render() != NotaResult::Ok {
        return Some(false);
    }
    write::nota_engine_set_automation_record(handle, 1);
    unsafe { write::nota_track_begin_automation_write(handle, track, 0, -1, -1, c"".as_ptr(), 0) };
    if nota_track_set_volume(handle, track, 0.625) != NotaResult::Ok {
        return Some(false);
    }
    unsafe { write::nota_track_end_automation_write(handle, track, 0, -1, -1, c"".as_ptr()) };
    let mut points = [NotaAutomationPoint {
        beat: 0.0,
        value: 0.0,
        curve: 0.0,
    }; 4];
    let points_count = |lane, points: &mut [NotaAutomationPoint; 4]| unsafe {
        super::nota_track_automation_get_points(handle, track, lane, points.as_mut_ptr(), 4)
    };
    if points_count(0, &mut points) != 2 || points[1].value != 0.625 {
        return Some(false);
    }
    unsafe { write::nota_track_begin_automation_write(handle, track, 1, -1, -1, c"".as_ptr(), 1) };
    if nota_track_set_pan(handle, track, 0.25) != NotaResult::Ok {
        return Some(false);
    }
    unsafe { write::nota_track_end_automation_write(handle, track, 1, -1, -1, c"".as_ptr()) };
    if render() != NotaResult::Ok
        || crate::nota_engine_poll(handle) != NotaResult::Ok
        || points_count(1, &mut points) != 1
        || points[0].value != 0.25
        || crate::nota_transport_stop(handle) != NotaResult::Ok
    {
        return Some(false);
    }
    write::nota_engine_set_automation_record(handle, 0);
    unsafe { write::nota_track_begin_automation_write(handle, track, 0, -1, -1, c"".as_ptr(), 0) };
    Some(
        write::nota_engine_automation_overridden(handle) == 1
            && write::nota_track_reenable_automation_lane(handle, track, 0) == 1
            && write::nota_engine_automation_overridden(handle) == 0,
    )
}

#[unsafe(no_mangle)]
pub extern "C" fn nota_engine_automation_write_selftest(handle: *const NotaEngine) -> i32 {
    access(handle, 0, 0, |_| {
        i32::from(control_write_check() == Some(true))
    })
}

fn modulation_check() -> Option<bool> {
    let mut renderer = synthetic(json!([
        {"type":0,"groupId":1,"modulators":[
            {"id":1,"kind":0,"waveform":3,"rateSyncBeats":1.0},
            {"id":2,"kind":4,"depth":0.3},
            {"id":3,"kind":4,"depth":0.4},
            {"id":4,"kind":5,"inputA":2,"inputB":3},
            {"id":5,"kind":6,"inputA":4}
        ],"cvLinks":[{"source":1,"targetTrack":1,"device":0,"param":0,"depth":0.125,"base":0.0}]},
        {"type":3,"devices":[{"builtinKind":4}]}
    ]))?;
    let first = sample_at(&mut renderer, 0.1);
    let second = sample_at(&mut renderer, 0.8);
    let mut scope = [ndms_engine::ScopeSample::default(); 2];
    let count = renderer.read_modulator_scope(NodeId::Track(0), 5, &mut scope);
    Some(
        close(first, 10.0_f32.powf(6.0 / 20.0))
            && close(second, 10.0_f32.powf(-6.0 / 20.0))
            && count > 0
            && close(scope[count - 1].value, 0.7),
    )
}

#[unsafe(no_mangle)]
pub extern "C" fn nota_engine_modulation_selftest(handle: *const NotaEngine) -> i32 {
    access(handle, 0, 0, |_| {
        i32::from(modulation_check() == Some(true))
    })
}

fn rack_check() -> Option<bool> {
    use crate::rack;

    let isolated = IsolatedEngine::new()?;
    let handle = isolated.0;
    let track = rack::nota_engine_add_instrument_rack_track(handle);
    if track <= 0
        || rack::nota_rack_add_chain(handle, track, 0) != 0
        || rack::nota_rack_add_chain(handle, track, 0) != 1
        || rack::nota_rack_chain_count(handle, track) != 2
    {
        return Some(false);
    }
    access(handle, None, None, |engine| {
        let index = engine.track_index(track)?;
        engine
            .edit_manifest(|manifest| {
                manifest["tracks"][index]["midiClips"] = json!([{
                    "startBeat":0, "lengthBeats":1.0,
                    "notes":[{"pitch":69,"start":0,"length":0.75,"velocity":1.0}]
                }]);
                Ok(())
            })
            .ok()
    })?;
    if crate::nota_transport_play(handle) != NotaResult::Ok {
        return Some(false);
    }
    let mut stereo = [0.0; 8192];
    let render =
        |output| unsafe { crate::nota_engine_render_offline_at(handle, output, 4096, 44_100.0) };
    if render(stereo.as_mut_ptr()) != NotaResult::Ok
        || stereo.iter().map(|v| v.abs()).fold(0.0, f32::max) <= 0.001
    {
        return Some(false);
    }
    rack::nota_rack_set_chain_mute(handle, track, 0, 1);
    rack::nota_rack_set_chain_mute(handle, track, 1, 1);
    if crate::nota_transport_seek(handle, 0.0) != NotaResult::Ok
        || render(stereo.as_mut_ptr()) != NotaResult::Ok
        || stereo.iter().any(|v| v.abs() > 1e-6)
    {
        return Some(false);
    }
    rack::nota_rack_set_chain_mute(handle, track, 0, 0);
    rack::nota_rack_set_chain_mute(handle, track, 1, 0);
    if rack::nota_rack_add_macro_mapping(handle, track, 0, 0, -1, 5, 0.0, 1.0) < 0 {
        return Some(false);
    }
    for value in [0.25, 0.9] {
        rack::nota_rack_macro_set(handle, track, 0, value);
        let actual = access(handle, None, None, |engine| {
            let state = rack::read_rack(engine, track, -1).ok()?;
            rack::instrument_param_value(&state.chains.first()?.instrument, 5)
        })?;
        if !close(actual, value) {
            return Some(false);
        }
    }
    rack::nota_rack_set_chain_gain(handle, track, 1, 0.3);
    access(handle, None, None, |engine| {
        let bytes = rack::read_rack(engine, track, -1).ok()?.encode().ok()?;
        let mut restored =
            ndms_racks::RackState::decode(ndms_racks::RackKind::Instrument, &bytes).ok()?;
        if restored.chains.len() != 2
            || !close(restored.chains[1].gain, 0.3)
            || !close(restored.macro_values[0], 0.9)
        {
            return Some(false);
        }
        restored.macro_values[0] = 0.5;
        restored.apply_initial_macros().ok()?;
        Some(close(
            rack::instrument_param_value(&restored.chains[0].instrument, 5)?,
            0.5,
        ))
    })
}

#[unsafe(no_mangle)]
pub extern "C" fn nota_engine_rack_selftest(handle: *const NotaEngine) -> i32 {
    access(handle, 0, 0, |_| i32::from(rack_check() == Some(true)))
}
