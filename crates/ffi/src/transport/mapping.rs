// SPDX-License-Identifier: AGPL-3.0-only
// Copyright (c) 2026 Nota DAW Team and contributors. See AUTHORS and LICENSES/.
// Boundary-mapping constraints and preview lifetime follow Nota ea4778c2.

use std::{
    mem::size_of,
    path::Path,
    sync::atomic::{AtomicU64, Ordering},
};

use ndms_transport::{TempoMap, TempoPoint};
use serde_json::{Value, json};

use crate::{
    NotaEngine, NotaResult, access, automation::NotaAutomationPoint, change, state::Engine,
};

const MIN_GAP: f64 = 1e-6;
const MIN_BPM: f64 = 20.0;
const MAX_BPM: f64 = 300.0;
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
    original: TempoMap,
    source: Vec<NotaAutomationPoint>,
    flat_bpm: f64,
    beat: f64,
    left: f64,
    right: f64,
    right_curve: f32,
    candidate: Option<Candidate>,
}

struct Candidate {
    map: TempoMap,
    points: Vec<NotaAutomationPoint>,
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
        if !(MIN_GAP..=MAX_BEAT).contains(&beat) {
            return None;
        }
        let manifest = engine.document().manifest();
        let transport = &manifest["transport"];
        let flat_bpm = transport["bpm"].as_f64().unwrap_or(120.0);
        let mut source = tempo_lane(manifest)
            .and_then(|lane| lane["points"].as_array())
            .map(|rows| rows.iter().map(read_point).collect::<Option<Vec<_>>>())
            .unwrap_or_else(|| Some(Vec::new()))?;
        if source.is_empty() {
            if !(MIN_BPM..=MAX_BPM).contains(&flat_bpm) {
                return None;
            }
            source.push(point(0.0, flat_bpm as f32, 0.0));
        }
        for point in &mut source {
            if !point.beat.is_finite() {
                return None;
            }
            point.beat = point.beat.max(0.0);
            point.value = point.value.clamp(MIN_BPM as f32, MAX_BPM as f32);
            point.curve = point.curve.clamp(-1.0, 1.0);
        }
        source.sort_by(|a, b| a.beat.total_cmp(&b.beat));
        let original = compile(&source)?;
        let left = original
            .change_beats()
            .take_while(|&anchor| anchor < beat)
            .last()?;
        let (right, right_curve) =
            if let Some(right) = original.change_beats().find(|&anchor| anchor > beat) {
                let curve = source
                    .iter()
                    .rev()
                    .find(|p| p.beat >= right && p.beat - right < MIN_GAP)?
                    .curve;
                (right, curve)
            } else {
                let numerator = transport["timeSigNumerator"].as_f64().unwrap_or(4.0);
                let denominator = transport["timeSigDenominator"].as_f64().unwrap_or(4.0);
                let bar_beats = 4.0 * numerator / denominator;
                (((beat / bar_beats).floor() + 1.0) * bar_beats, 0.0)
            };
        if !right.is_finite() || right > MAX_BEAT || beat - left < MIN_GAP || right - beat < MIN_GAP
        {
            return None;
        }
        let edit = Self {
            revision: engine.revision(),
            original,
            source,
            flat_bpm,
            beat,
            left,
            right,
            right_curve,
            candidate: None,
        };
        edit.preview(edit.original.seconds_at(beat), engine.sample_rate())?;
        Some(edit)
    }

    fn preview(
        &self,
        seconds: f64,
        rate: u32,
    ) -> Option<(NotaTempoMappingPreview, Option<Candidate>)> {
        if !seconds.is_finite() {
            return None;
        }
        let left_seconds = self.original.seconds_at(self.left);
        let right_seconds = self.original.seconds_at(self.right);
        let before = 60.0 * (self.beat - self.left);
        let after = 60.0 * (self.right - self.beat);
        let minimum_seconds =
            (left_seconds + before / MAX_BPM).max(right_seconds - after / MIN_BPM);
        let maximum_seconds =
            (left_seconds + before / MIN_BPM).min(right_seconds - after / MAX_BPM);
        if minimum_seconds > maximum_seconds {
            return None;
        }
        let target = seconds.clamp(minimum_seconds, maximum_seconds);
        let current = self.original.seconds_at(self.beat);
        if (target - current).abs() <= 1e-12 {
            return Some((
                NotaTempoMappingPreview {
                    seconds: current,
                    minimum_seconds,
                    maximum_seconds,
                    bpm_before: self.original.bpm_before(self.beat),
                    bpm_after: self.original.bpm_at(self.beat),
                },
                None,
            ));
        }

        let bpm_before = (before / (target - left_seconds)).clamp(MIN_BPM, MAX_BPM) as f32;
        let bpm_after = (after / (right_seconds - target)).clamp(MIN_BPM, MAX_BPM) as f32;
        let mut points: Vec<_> = self
            .source
            .iter()
            .copied()
            .take_while(|p| p.beat < self.left)
            .collect();
        let left_in = if self.left == 0.0 {
            bpm_before
        } else {
            self.original.bpm_before(self.left) as f32
        };
        append_anchor(&mut points, self.left, left_in, bpm_before, 0.0);
        append_anchor(&mut points, self.beat, bpm_before, bpm_after, 0.0);
        append_anchor(
            &mut points,
            self.right,
            bpm_after,
            self.original.bpm_at(self.right) as f32,
            self.right_curve,
        );
        points.extend(
            self.source
                .iter()
                .copied()
                .filter(|p| p.beat - self.right >= MIN_GAP),
        );
        let map = compile(&points)?;
        if (map.seconds_at(self.right) - right_seconds).abs() > 1.0 / f64::from(rate.max(1)) {
            return None;
        }
        Some((
            NotaTempoMappingPreview {
                seconds: left_seconds + before / f64::from(bpm_before),
                minimum_seconds,
                maximum_seconds,
                bpm_before: f64::from(bpm_before),
                bpm_after: f64::from(bpm_after),
            },
            Some(Candidate { map, points }),
        ))
    }

    fn map(&self) -> &TempoMap {
        self.candidate
            .as_ref()
            .map_or(&self.original, |candidate| &candidate.map)
    }

    fn points(&self) -> &[NotaAutomationPoint] {
        self.candidate
            .as_ref()
            .map_or(&self.source, |candidate| &candidate.points)
    }

    fn apply(self, engine: &mut Engine) -> Result<(), NotaResult> {
        let Some(candidate) = self.candidate else {
            return Ok(());
        };
        let retained = retained_tracks(engine, &candidate.map, self.flat_bpm, &self.source)?;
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

fn tempo_lane(manifest: &Value) -> Option<&Value> {
    manifest["master"]["automation"]
        .as_array()?
        .iter()
        .find(|lane| lane["target"].as_i64() == Some(6))
}

fn point(beat: f64, value: f32, curve: f32) -> NotaAutomationPoint {
    NotaAutomationPoint { beat, value, curve }
}

fn point_json(point: &NotaAutomationPoint) -> Value {
    json!({"beat":point.beat,"value":point.value,"curve":point.curve})
}

fn read_point(row: &Value) -> Option<NotaAutomationPoint> {
    let value = row["value"].as_f64()? as f32;
    let curve = row["curve"].as_f64().unwrap_or(0.0) as f32;
    (value.is_finite() && curve.is_finite()).then_some(point(row["beat"].as_f64()?, value, curve))
}

fn append_anchor(
    points: &mut Vec<NotaAutomationPoint>,
    beat: f64,
    arriving: f32,
    departing: f32,
    curve: f32,
) {
    if arriving != departing {
        points.push(point(beat, arriving, 0.0));
    }
    points.push(point(beat, departing, curve));
}

fn compile(points: &[NotaAutomationPoint]) -> Option<TempoMap> {
    let lane: Vec<_> = points
        .iter()
        .map(|point| TempoPoint {
            beat: point.beat,
            bpm: f64::from(point.value),
            curve: f64::from(point.curve),
        })
        .collect();
    TempoMap::from_points(&lane).ok()
}

type RetainedTrack = (usize, Option<Vec<Value>>, Option<Vec<Value>>);

fn retained_tracks(
    engine: &Engine,
    candidate: &TempoMap,
    flat_bpm: f64,
    points: &[NotaAutomationPoint],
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
            let start = candidate.beat_at_seconds(start_seconds);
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
            let origin = candidate.beat_at_seconds(engine.seconds_at_beat(origin));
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
        let (first, last) = if let Some(end) = clip["warpPlayEnd"].as_f64().filter(|&end| end > 0.0)
        {
            let minimum = length.min(1e-4);
            let first = clip["warpPlayStart"]
                .as_f64()
                .unwrap_or(0.0)
                .clamp(0.0, length - minimum);
            (first, end.clamp((first + minimum).min(length), length))
        } else {
            (0.0, length)
        };
        return Some(engine.seconds_at_beat(beat + last - first));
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
        let (preview, candidate) = edit.preview(destination_seconds, rate).ok_or(INVALID)?;
        edit.candidate = candidate;
        unsafe { out.write(preview) };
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
            edit.map().beat_at_seconds(value)
        } else {
            edit.map().seconds_at(value)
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
            unsafe { points.add(index).write(point) };
        }
        count as i32
    })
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
