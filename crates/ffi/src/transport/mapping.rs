// SPDX-License-Identifier: AGPL-3.0-only
// Copyright (c) 2026 Nota DAW Team and contributors. See AUTHORS and LICENSES/.
// Boundary-mapping constraints and preview lifetime follow Nota ea4778c2.

use std::{
    mem::size_of,
    path::Path,
    sync::atomic::{AtomicU64, Ordering},
};

use ndms_transport::{
    TempoMap, TempoMapping, TempoMappingCandidate, TempoMappingPreview, TempoPoint,
};
use serde_json::{Value, json};

use super::clock;
use crate::{
    NotaEngine, NotaResult, access, automation::NotaAutomationPoint, change, state::Engine,
};

const MIN_GAP: f64 = 1e-6;
const MAX_BEAT: f64 = 1e8;
const INVALID: NotaResult = NotaResult::InvalidArg;

static NEXT_HANDLE: AtomicU64 = AtomicU64::new(1);

#[repr(C)]
#[derive(Clone, Copy)]
pub struct NotaTempoMappingPreview {
    seconds: f64,
    minimum_seconds: f64,
    maximum_seconds: f64,
    bpm_before: f64,
    bpm_after: f64,
}

impl From<TempoMappingPreview> for NotaTempoMappingPreview {
    fn from(value: TempoMappingPreview) -> Self {
        Self {
            seconds: value.seconds,
            minimum_seconds: value.minimum_seconds,
            maximum_seconds: value.maximum_seconds,
            bpm_before: value.bpm_before,
            bpm_after: value.bpm_after,
        }
    }
}

const _: () = {
    use std::mem::{align_of, offset_of, size_of};
    assert!(size_of::<NotaTempoMappingPreview>() == 40);
    assert!(align_of::<NotaTempoMappingPreview>() == align_of::<f64>());
    assert!(offset_of!(NotaTempoMappingPreview, seconds) == 0);
    assert!(offset_of!(NotaTempoMappingPreview, minimum_seconds) == 8);
    assert!(offset_of!(NotaTempoMappingPreview, maximum_seconds) == 16);
    assert!(offset_of!(NotaTempoMappingPreview, bpm_before) == 24);
    assert!(offset_of!(NotaTempoMappingPreview, bpm_after) == 32);
};

#[derive(Default)]
pub(super) struct MappingState {
    handle: u64,
    finished: bool,
    active: Option<Edit>,
}

struct Edit {
    revision: u64,
    solver: TempoMapping,
    flat_bpm: f64,
    candidate: Option<TempoMappingCandidate>,
    /// The candidate's tempo, or the unchanged one, with its table.
    tempo: TempoMap,
}

impl MappingState {
    fn active(&self, handle: u64, revision: u64) -> Option<&Edit> {
        (handle == self.handle)
            .then_some(self.active.as_ref()?)
            .filter(|edit| edit.revision == revision)
    }
}

impl Edit {
    fn new(engine: &Engine, beat: f64) -> Option<Self> {
        let manifest = engine.document().manifest();
        let transport = &manifest["transport"];
        let flat_bpm = transport["bpm"].as_f64().unwrap_or(120.0);
        let numerator = transport["timeSigNumerator"].as_f64().unwrap_or(4.0);
        let denominator = transport["timeSigDenominator"].as_f64().unwrap_or(4.0);
        let bar_beats = 4.0 * numerator / denominator;
        let next_bar = ((beat / bar_beats).floor() + 1.0) * bar_beats;
        let solver = TempoMapping::new(manifest, beat, next_bar).ok()?;
        let mut edit = Self {
            revision: engine.revision(),
            tempo: solver.original().clone(),
            solver,
            flat_bpm,
            candidate: None,
        };
        edit.tempo.prepare_playback();
        Some(edit)
    }

    fn choose(&mut self, candidate: Option<TempoMappingCandidate>) {
        self.tempo = candidate
            .as_ref()
            .map_or_else(|| self.solver.original(), |candidate| &candidate.map)
            .clone();
        self.tempo.prepare_playback();
        self.candidate = candidate;
    }

    fn points(&self) -> &[TempoPoint] {
        self.candidate.as_ref().map_or_else(
            || self.solver.source(),
            |candidate| candidate.points.as_slice(),
        )
    }

    fn apply(self, engine: &mut Engine) -> Result<(), NotaResult> {
        let Some(candidate) = self.candidate else {
            return Ok(());
        };
        let retained = retained_tracks(engine, &self.tempo, self.flat_bpm, self.solver.source())?;
        let frozen = if engine.freeze.has_frozen() {
            let manifest = engine.document().manifest();
            let tracks = manifest["tracks"]
                .as_array()
                .into_iter()
                .flatten()
                .enumerate()
                .filter(|(_, track)| track["type"].as_i64().unwrap_or_default() == 0)
                .filter_map(|(index, _)| engine.track_id(index))
                .collect::<Vec<_>>();
            let playback = crate::freeze::FrozenPlayback::from_manifest(
                manifest,
                engine.sample_rate(),
                self.flat_bpm,
            )?;
            Some(engine.freeze.retained_timing(&tracks, playback))
        } else {
            None
        };
        engine.update_manifest_with_timing(true, frozen, move |manifest| {
            if manifest["master"].is_null() {
                manifest["master"] = json!({});
            }
            if manifest["master"]["automation"].is_null() {
                manifest["master"]["automation"] = json!([]);
            }
            let lanes = manifest["master"]["automation"]
                .as_array_mut()
                .ok_or(INVALID)?;
            let rows: Vec<_> = candidate.points.iter().map(point_json).collect();
            if let Some(lane) = lanes
                .iter_mut()
                .find(|lane| lane["target"].as_i64() == Some(6))
            {
                lane["points"] = Value::Array(rows);
            } else {
                lanes.push(json!({"target":6,"deviceIndex":-1,"paramIndex":-1,"points":rows}));
            }
            for (index, clips, takes) in retained {
                if let Some(clips) = clips {
                    manifest["tracks"][index]["audioClips"] = Value::Array(clips);
                }
                if let Some(takes) = takes {
                    manifest["tracks"][index]["takes"] = Value::Array(takes);
                }
            }
            Ok(())
        })
    }
}

fn point_json(point: &TempoPoint) -> Value {
    json!({"beat":point.beat,"value":point.bpm as f32,"curve":point.curve as f32})
}

type RetainedTrack = (usize, Option<Vec<Value>>, Option<Vec<Value>>);

fn retained_tracks(
    engine: &Engine,
    candidate: &TempoMap,
    flat_bpm: f64,
    points: &[TempoPoint],
) -> Result<Vec<RetainedTrack>, NotaResult> {
    let manifest = engine.document().manifest();
    let points: Vec<_> = if engine.tempo_automated() {
        points.iter().map(point_json).collect()
    } else {
        Vec::new()
    };
    let mut retained = Vec::new();
    for (index, track) in manifest["tracks"]
        .as_array()
        .ok_or(INVALID)?
        .iter()
        .enumerate()
    {
        if track["frozenState"].is_object() {
            return Err(INVALID);
        }
        let mut clips = track["audioClips"].as_array().cloned();
        let mut changed = false;
        for clip in clips.iter_mut().flatten() {
            let start_seconds = if let Some(seconds) =
                clip["retainedTiming"]["startSeconds"].as_f64()
            {
                seconds
            } else {
                let start = clip["startBeat"].as_f64().ok_or(INVALID)?;
                let start_seconds = engine.seconds_at_beat(start);
                let Some(end_seconds) = clip_end_seconds(engine, clip, start, start_seconds) else {
                    continue;
                };
                if !(end_seconds.is_finite() && end_seconds > start_seconds && start_seconds >= 0.0)
                {
                    continue;
                }
                clip["retainedTiming"] = json!({
                    "originalStartBeat":start, "flatBpm":flat_bpm,
                    "startSeconds":start_seconds, "endSeconds":end_seconds, "tempoPoints":points,
                });
                start_seconds
            };
            let start = clock::beat_at_seconds(candidate, start_seconds);
            if !(0.0..=MAX_BEAT).contains(&start) {
                return Err(INVALID);
            }
            clip["startBeat"] = json!(start);
            changed = true;
        }
        if !changed {
            continue;
        }
        let mut takes = track["takes"].as_array().cloned();
        for take in takes.iter_mut().flatten() {
            let origin = take["originBeat"].as_f64().ok_or(INVALID)?;
            let origin = clock::beat_at_seconds(candidate, engine.seconds_at_beat(origin));
            if !origin.is_finite() || origin.abs() > MAX_BEAT {
                return Err(INVALID);
            }
            take["originBeat"] = json!(origin);
        }
        retained.push((index, clips, takes));
    }
    Ok(retained)
}

fn clip_end_seconds(engine: &Engine, clip: &Value, beat: f64, seconds: f64) -> Option<f64> {
    let warped = clip["warpEnabled"]
        .as_bool()
        .unwrap_or_else(|| clip["warpEnabled"].as_i64().unwrap_or(0) != 0);
    if warped {
        let length = clip["warpMarkers"]
            .as_array()
            .filter(|points| points.len() >= 2)
            .and_then(|points| {
                points
                    .iter()
                    .filter_map(|point| Some((point["src"].as_f64()?, point["beat"].as_f64()?)))
                    .max_by(|a, b| a.0.total_cmp(&b.0))
                    .map(|(_, beats)| beats)
            })
            .or_else(|| clip["warpBeats"].as_f64())
            .filter(|&beats| beats > 0.0)?;
        let authored_end = &clip["warpPlayEnd"];
        let end = if authored_end.is_null() {
            0.0
        } else {
            authored_end.as_f64().unwrap_or(-1.0)
        };
        let window = ndms_session::warp_play_window(
            clip["warpPlayStart"].as_f64().unwrap_or(0.0),
            end,
            length,
        );
        return Some(engine.seconds_at_beat(beat + window.end - window.start));
    }
    let sample = engine.sample_by_path(Path::new(clip["sample"].as_str()?))?;
    let offset = clip["sourceOffsetFrames"].as_f64().unwrap_or(0.0).max(0.0);
    let available = (sample.frame_count() as f64 - offset).max(0.0);
    let length = clip["lengthFrames"]
        .as_f64()
        .filter(|&frames| frames > 0.0)
        .map_or(available, |frames| available.min(frames));
    let pitch = clip["pitchSemitones"].as_f64().unwrap_or(0.0);
    Some(seconds + length / (f64::from(sample.sample_rate()) * 2.0f64.powf(pitch / 12.0)))
}

#[unsafe(no_mangle)]
pub extern "C" fn nota_tempo_mapping_begin(handle: *mut NotaEngine, beat: f64) -> u64 {
    access(handle, 0, 0, |engine| {
        if !(MIN_GAP..=MAX_BEAT).contains(&beat) {
            return 0;
        }
        let revision = engine.revision();
        if engine
            .transport_runtime
            .mapping
            .active
            .as_ref()
            .is_some_and(|edit| edit.revision == revision)
        {
            return 0;
        }
        if crate::automation::write::resume_tempo_override(engine).is_err() {
            return 0;
        }
        let Some(edit) = Edit::new(engine, beat) else {
            return 0;
        };
        let Ok(handle) =
            NEXT_HANDLE.fetch_update(Ordering::Relaxed, Ordering::Relaxed, |id| id.checked_add(1))
        else {
            return 0;
        };
        engine.transport_runtime.mapping = MappingState {
            handle,
            finished: false,
            active: Some(edit),
        };
        handle
    })
}

#[unsafe(no_mangle)]
/// # Safety
/// A non-null, aligned out must point to writable storage for one preview.
pub unsafe extern "C" fn nota_tempo_mapping_preview(
    handle: *mut NotaEngine,
    mapping: u64,
    destination_seconds: f64,
    out: *mut NotaTempoMappingPreview,
) -> NotaResult {
    if out.is_null() || !out.is_aligned() {
        return INVALID;
    }
    change(handle, |engine| {
        let revision = engine.revision();
        let rate = engine.sample_rate();
        let state = &mut engine.transport_runtime.mapping;
        if state.handle != mapping {
            return Err(INVALID);
        }
        let edit = state
            .active
            .as_mut()
            .filter(|edit| edit.revision == revision)
            .ok_or(INVALID)?;
        let (preview, candidate) = edit
            .solver
            .preview(destination_seconds, rate)
            .ok_or(INVALID)?;
        edit.choose(candidate);
        unsafe { out.write(preview.into()) };
        Ok(())
    })
}

#[unsafe(no_mangle)]
pub extern "C" fn nota_tempo_mapping_finish(
    handle: *mut NotaEngine,
    mapping: u64,
    commit: i32,
) -> NotaResult {
    change(handle, |engine| {
        let revision = engine.revision();
        let state = &mut engine.transport_runtime.mapping;
        if mapping == 0 || state.handle != mapping {
            return Err(INVALID);
        }
        let Some(edit) = state.active.take() else {
            return if state.finished { Ok(()) } else { Err(INVALID) };
        };
        let result = if commit == 0 {
            Ok(())
        } else if edit.revision != revision {
            Err(INVALID)
        } else {
            edit.apply(engine)
        };
        engine.transport_runtime.mapping.finished = result.is_ok();
        result
    })
}

#[unsafe(no_mangle)]
pub extern "C" fn nota_tempo_mapping_convert(
    handle: *const NotaEngine,
    mapping: u64,
    value: f64,
    to_beat: i32,
) -> f64 {
    if !value.is_finite() {
        return f64::NAN;
    }
    access(handle, f64::NAN, f64::NAN, |engine| {
        let Some(edit) = engine
            .transport_runtime
            .mapping
            .active(mapping, engine.revision())
        else {
            return f64::NAN;
        };
        if to_beat != 0 {
            clock::beat_at_seconds(&edit.tempo, value)
        } else {
            clock::seconds_at(&edit.tempo, value)
        }
    })
}

#[unsafe(no_mangle)]
/// # Safety
/// A non-null, aligned points must point to writable storage for cap points.
pub unsafe extern "C" fn nota_tempo_mapping_points(
    handle: *const NotaEngine,
    mapping: u64,
    points: *mut NotaAutomationPoint,
    cap: i32,
) -> i32 {
    let Ok(cap) = usize::try_from(cap) else {
        return 0;
    };
    if !points.is_null()
        && (!points.is_aligned() || cap > isize::MAX as usize / size_of::<NotaAutomationPoint>())
    {
        return 0;
    }
    access(handle, 0, 0, |engine| {
        let Some(edit) = engine
            .transport_runtime
            .mapping
            .active(mapping, engine.revision())
        else {
            return 0;
        };
        let source = edit.points();
        if points.is_null() {
            return source.len() as i32;
        }
        let count = cap.min(source.len());
        for (index, &point) in source.iter().take(count).enumerate() {
            unsafe {
                points.add(index).write(NotaAutomationPoint {
                    beat: point.beat,
                    value: point.bpm as f32,
                    curve: point.curve as f32,
                })
            };
        }
        count as i32
    })
}

#[test]
fn tempo_mapping_clip_end_keeps_the_implicit_warp_tail() {
    let engine = Engine::new();
    let mut clip = json!({
        "warpEnabled": 1,
        "warpBeats": 4.0,
        "warpPlayStart": 1.0,
        "warpMarkers": [{"src": 0, "beat": 0}, {"src": 500, "beat": 5}]
    });
    let clip_end = |clip: &Value| clip_end_seconds(&engine, clip, 2.0, 1.0);
    assert_eq!(clip_end(&clip), Some(engine.seconds_at_beat(6.0)));
    clip["warpPlayEnd"] = json!(0.0);
    assert_eq!(clip_end(&clip), Some(engine.seconds_at_beat(6.0)));
    clip["warpPlayEnd"] = json!(4.0);
    assert_eq!(clip_end(&clip), Some(engine.seconds_at_beat(5.0)));
    clip["warpPlayEnd"] = json!(0.0);
    clip["warpPlayStart"] = json!(5.0);
    assert_eq!(clip_end(&clip), Some(engine.seconds_at_beat(7.0)));
    clip["warpPlayStart"] = json!(1.0);
    clip["warpPlayEnd"] = json!("invalid");
    assert_eq!(clip_end(&clip), Some(engine.seconds_at_beat(7.0)));
}

#[test]
fn undo_and_redo_restore_the_frozen_clock_with_the_tempo_lane() {
    use crate::freeze::{nota_track_freeze_get_state, nota_track_freeze_set_state};
    use crate::history::{nota_engine_redo, nota_engine_undo};

    let handle = crate::nota_engine_create();
    let track = crate::nota_engine_add_audio_track(handle);
    assert!(track > 0);
    let mut blob = Vec::from(24_000f64.to_ne_bytes());
    blob.extend(1_i64.to_ne_bytes());
    blob.extend(0.5_f32.to_ne_bytes());
    blob.extend(0.25_f32.to_ne_bytes());
    unsafe { nota_track_freeze_set_state(handle, track, blob.as_ptr(), blob.len() as i32) };
    let state = || {
        let mut bytes = [0; 256];
        let size = unsafe {
            nota_track_freeze_get_state(handle, track, bytes.as_mut_ptr(), bytes.len() as i32)
        };
        bytes[..size as usize].to_vec()
    };
    assert_eq!(state(), blob);
    let mapping = nota_tempo_mapping_begin(handle, 1.0);
    assert_ne!(mapping, 0);
    let mut preview = std::mem::MaybeUninit::uninit();
    assert_eq!(
        unsafe { nota_tempo_mapping_preview(handle, mapping, 0.75, preview.as_mut_ptr()) },
        NotaResult::Ok
    );
    assert_eq!(
        nota_tempo_mapping_finish(handle, mapping, 1),
        NotaResult::Ok
    );
    let mapped = state();
    assert_eq!(&mapped[16..20], b"FTM3");
    assert_eq!(nota_engine_undo(handle), NotaResult::Ok);
    assert_eq!(state(), blob);
    assert_eq!(nota_engine_redo(handle), NotaResult::Ok);
    assert_eq!(state(), mapped);
    crate::nota_engine_destroy(handle);
}

#[test]
fn a_mapped_tempo_edit_converts_on_the_playback_table() {
    use crate::clips::tempo_table_tests::{CURVED, Rig, near};
    use crate::{nota_tempo_beat_to_seconds, nota_tempo_seconds_to_beat};

    // Expected seconds were printed by the engine built from Nota ea4778c2.
    let rig = Rig::with_clip(CURVED);
    let edit = nota_tempo_mapping_begin(rig.engine, 2.6);
    near(
        nota_tempo_mapping_convert(rig.engine, edit, 6.17, 0),
        nota_tempo_beat_to_seconds(rig.engine, 6.17),
        1e-12,
    );
    let mut preview = std::mem::MaybeUninit::uninit();
    let target = nota_tempo_beat_to_seconds(rig.engine, 2.6) * 0.93;
    assert_eq!(
        unsafe { nota_tempo_mapping_preview(rig.engine, edit, target, preview.as_mut_ptr()) },
        NotaResult::Ok
    );
    // Beats past the edited range read the unchanged part of the lane.
    let seconds = nota_tempo_mapping_convert(rig.engine, edit, 6.17, 0);
    near(seconds, 1.478_454_073_985_7, 1e-7);
    near(
        nota_tempo_mapping_convert(rig.engine, edit, seconds, 1),
        6.17,
        1e-10,
    );
    assert_eq!(
        nota_tempo_mapping_finish(rig.engine, edit, 1),
        NotaResult::Ok
    );
    // The clip keeps the seconds it played at, read on the old table.
    let timing = &rig.track()["audioClips"][0]["retainedTiming"];
    near(
        timing["startSeconds"].as_f64().unwrap(),
        0.167_200_968_183_3,
        1e-12,
    );
    near(
        timing["endSeconds"].as_f64().unwrap(),
        2.167_200_968_183_3,
        1e-12,
    );
    // The edited lane is read on its own table.
    let start = rig.track()["audioClips"][0]["startBeat"].as_f64().unwrap();
    let placed = nota_tempo_seconds_to_beat(rig.engine, 0.167_200_968_183_3);
    near(start, placed, 1e-10);
}
