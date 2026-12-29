// SPDX-License-Identifier: AGPL-3.0-only
// Copyright (c) 2026 Nota DAW Team and contributors. See AUTHORS and LICENSES/.

use std::collections::HashMap;
use std::ffi::{CStr, c_char};
use std::path::Path;

use serde_json::{Value, json};

use crate::state::{CLIP_SAMPLE_INSTANCE, Engine};
use crate::{NotaEngine, NotaResult, access, change};

use super::arrangement::{clip_end, overwrite};
use super::levels::PeakReader;
use super::media::source_sample;
use super::{
    AUDIO, ClipAddress, INVALID, array_mut, field, items, kind, valid_output, valid_slice,
};

#[repr(C)]
pub struct TakeInfo {
    id: i32,
    number: i32,
    group: i32,
    reserved: i32,
    origin_beat: f64,
    start_beat: f64,
    length_beats: f64,
    source_offset_frames: f64,
    length_frames: i64,
    sample_id: i64,
}

fn take_index(row: &Value, id: i32) -> Option<usize> {
    items(&row["takes"])
        .iter()
        .position(|take| take["id"].as_i64() == Some(i64::from(id)))
}

fn take_at(engine: &Engine, track: i32, index: i32) -> Option<&Value> {
    let track = engine.track_index(track)?;
    items(&engine.document().manifest()["tracks"][track]["takes"]).get(usize::try_from(index).ok()?)
}

fn take_beat(engine: &Engine, origin: f64, frame: f64, rate: f64) -> f64 {
    engine.beat_at_seconds(engine.seconds_at_beat(origin) + frame / rate)
}

/// # Safety
/// A non-null path must be a readable NUL-terminated byte string.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn nota_track_restore_take(
    engine: *mut NotaEngine,
    track: i32,
    path: *const c_char,
    number: i32,
    group: i32,
    origin: f64,
    source_offset: f64,
    length: i64,
) -> i32 {
    if path.is_null() || !origin.is_finite() || !source_offset.is_finite() {
        return -1;
    }
    access(engine, -1, -1, |e| {
        let result = (|| {
            let track = e.track_index(track).ok_or(INVALID)?;
            if kind(&e.document().manifest()["tracks"][track])? != AUDIO {
                return Err(INVALID);
            }
            let path = unsafe { CStr::from_ptr(path) }
                .to_str()
                .map_err(|_| INVALID)?;
            let id = e.allocate_take_id()?;
            e.edit_with_sample(Path::new(path), |manifest, sample| {
                let source = sample.path.to_str().ok_or(INVALID)?;
                let total = i64::try_from(sample.frame_count()).map_err(|_| INVALID)?;
                if total <= 0 {
                    return Err(INVALID);
                }
                let offset = source_offset.clamp(0.0, total as f64);
                let length = length.clamp(0, total - offset as i64);
                array_mut(&mut manifest["tracks"][track], "takes")?.push(json!({
                    "sample":source, "id":id, "number":number, "group":group,
                    "originBeat":origin, "sourceOffsetFrames":offset, "lengthFrames":length
                }));
                Ok(id)
            })
        })();
        result.unwrap_or(-1)
    })
}

#[unsafe(no_mangle)]
pub extern "C" fn nota_track_take_count(engine: *const NotaEngine, track: i32) -> i32 {
    access(engine, 0, 0, |e| {
        e.track_index(track).map_or(0, |index| {
            i32::try_from(items(&e.document().manifest()["tracks"][index]["takes"]).len())
                .unwrap_or(i32::MAX)
        })
    })
}

/// # Safety
/// A non-null output must point to one writable, correctly aligned TakeInfo.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn nota_track_take_info(
    engine: *const NotaEngine,
    track: i32,
    index: i32,
    out: *mut TakeInfo,
) -> i32 {
    if !valid_output(out) {
        return 0;
    }
    access(engine, 0, 0, |e| {
        let Some(take) = take_at(e, track, index) else {
            return 0;
        };
        let Some(sample) = source_sample(e, take) else {
            return 0;
        };
        let origin = field(take, "originBeat", 0.0);
        let offset = field(take, "sourceOffsetFrames", 0.0);
        let length = take["lengthFrames"].as_i64().unwrap_or(0);
        let rate = f64::from(sample.sample_rate());
        let start = take_beat(e, origin, offset, rate);
        unsafe {
            out.write(TakeInfo {
                id: take["id"].as_i64().unwrap_or(0) as i32,
                number: take["number"].as_i64().unwrap_or(0) as i32,
                group: take["group"].as_i64().unwrap_or(0) as i32,
                reserved: 0,
                origin_beat: origin,
                start_beat: start,
                length_beats: take_beat(e, origin, offset + length as f64, rate) - start,
                source_offset_frames: offset,
                length_frames: length,
                sample_id: sample.id,
            });
        }
        1
    })
}

/// # Safety
/// A non-null output must hold 2*cap writable, aligned floats for positive cap.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn nota_track_take_peaks(
    engine: *const NotaEngine,
    track: i32,
    index: i32,
    out: *mut f32,
    cap: i32,
) -> i32 {
    if cap <= 0 || !valid_slice(out, 2 * cap as usize) {
        return 0;
    }
    access(engine, 0, 0, |e| {
        let Some(take) = take_at(e, track, index) else {
            return 0;
        };
        let Some(sample) = source_sample(e, take) else {
            return 0;
        };
        let offset = field(take, "sourceOffsetFrames", 0.0) as usize;
        let length = take["lengthFrames"]
            .as_u64()
            .unwrap_or(0)
            .min(sample.frame_count().saturating_sub(offset) as u64) as usize;
        let bins = length.min(cap as usize);
        if bins == 0 {
            return 0;
        }
        let stride = length / bins;
        let mut peaks = PeakReader::new(sample);
        for i in 0..bins {
            let start = offset + i * stride;
            let Ok((low, high, _)) = peaks.levels(start..start + stride, 0) else {
                return 0;
            };
            unsafe {
                out.add(i * 2).write(low);
                out.add(i * 2 + 1).write(high);
            }
        }
        bins as i32
    })
}

#[unsafe(no_mangle)]
pub extern "C" fn nota_clip_take_id(engine: *const NotaEngine, track: i32, clip: i32) -> i32 {
    access(engine, 0, 0, |e| {
        let Ok(a) = ClipAddress::arrangement(e, track, clip).and_then(ClipAddress::audio) else {
            return 0;
        };
        a.get(e)["takeId"].as_i64().unwrap_or(0) as i32
    })
}

#[unsafe(no_mangle)]
pub extern "C" fn nota_clip_set_take_id(
    engine: *mut NotaEngine,
    track: i32,
    clip: i32,
    id: i32,
) -> NotaResult {
    change(engine, |e| {
        let a = ClipAddress::arrangement(e, track, clip)?.audio()?;
        let row = a.row(e.document().manifest());
        let current = source_sample(e, a.get(e));
        let take = take_index(row, id).and_then(|n| source_sample(e, &row["takes"][n]));
        let shared = current
            .zip(take)
            .filter(|(clip, take)| {
                clip.channels == take.channels
                    && clip.frame_count() == take.frame_count()
                    && clip.sample_rate() == take.sample_rate()
            })
            .and_then(|(_, take)| take.path.to_str())
            .map(str::to_owned);
        e.edit_live_manifest(|manifest| {
            let clip = a.content_mut(manifest)?;
            let object = clip.as_object_mut().ok_or(INVALID)?;
            if id == 0 {
                object.remove("takeId");
            } else {
                object.insert("takeId".into(), json!(id));
            }
            if let Some(path) = shared {
                object.remove(CLIP_SAMPLE_INSTANCE);
                object.insert("sample".into(), json!(path));
            }
            Ok(())
        })
    })
}

#[unsafe(no_mangle)]
pub extern "C" fn nota_track_take_delete(
    engine: *mut NotaEngine,
    track: i32,
    id: i32,
) -> NotaResult {
    change(engine, |e| {
        let track = e.track_index(track).ok_or(INVALID)?;
        // Sections that met keep their join without the take.
        let joins = take_joins(e, &e.document().manifest()["tracks"][track]);
        e.edit_manifest(|manifest| {
            let row = &mut manifest["tracks"][track];
            let index = take_index(row, id).ok_or(INVALID)?;
            array_mut(row, "takes")?.remove(index);
            for (clip, edges) in array_mut(row, AUDIO)?.iter_mut().zip(joins) {
                if clip["takeId"].as_i64() == Some(i64::from(id)) {
                    clip.as_object_mut().ok_or(INVALID)?.remove("takeId");
                }
                if edges.persistent != 0 || !clip["joinedEdges"].is_null() {
                    clip["joinedEdges"] = json!(edges.persistent);
                }
            }
            Ok(())
        })
    })
}

#[unsafe(no_mangle)]
pub extern "C" fn nota_track_take_comp(
    engine: *mut NotaEngine,
    track: i32,
    id: i32,
    a: f64,
    b: f64,
) -> NotaResult {
    change(engine, |e| comp_take(e, track, id, a, b))
}

pub(crate) fn comp_take(
    e: &mut Engine,
    track: i32,
    id: i32,
    a: f64,
    b: f64,
) -> Result<(), NotaResult> {
    if !a.is_finite() || !b.is_finite() {
        return Err(INVALID);
    }
    let index = e.track_index(track).ok_or(INVALID)?;
    let row = &e.document().manifest()["tracks"][index];
    let take = &row["takes"][take_index(row, id).ok_or(INVALID)?];
    let sample = source_sample(e, take).ok_or(INVALID)?;
    let origin = field(take, "originBeat", 0.0);
    let offset = field(take, "sourceOffsetFrames", 0.0);
    let length = take["lengthFrames"].as_i64().unwrap_or(0) as f64;
    let rate = f64::from(sample.sample_rate());
    let frame = |beat| {
        (((e.seconds_at_beat(beat) - e.seconds_at_beat(origin)) * rate).round())
            .clamp(offset, offset + length)
    };
    let from = frame(a.min(b));
    let to = frame(a.max(b));
    if to - from < 1.0 {
        return Err(INVALID);
    }
    let start = take_beat(e, origin, from, rate);
    let end = take_beat(e, origin, to, rate);
    let mut next = overwrite(e, AUDIO, items(&row[AUDIO]), start, end)?;
    next.push(
        json!({"sample": take["sample"], "startBeat":start, "sourceOffsetFrames":from,
        "lengthFrames":(to-from) as i64, "takeId":id, "gain":1, "active":true}),
    );
    e.edit_manifest(|manifest| {
        manifest["tracks"][index][AUDIO] = Value::Array(next);
        Ok(())
    })
}

#[unsafe(no_mangle)]
pub extern "C" fn nota_clip_joined_edges(engine: *const NotaEngine, track: i32, clip: i32) -> i32 {
    access(engine, 0, 0, |e| {
        let Ok(a) = ClipAddress::arrangement(e, track, clip).and_then(ClipAddress::audio) else {
            return 0;
        };
        // Derived from where the clips are now, as the original settles them after every edit
        // (settleTakeJoins, EngineTakes.cpp:137).
        let clip = a.get(e);
        if clip["takeId"].is_null() && clip["joinedEdges"].as_u64().unwrap_or(0) == 0 {
            return 0;
        }
        let joins = take_joins(e, &e.document().manifest()["tracks"][a.track]);
        joins
            .get(a.index)
            .map_or(0, |edges| i32::from(edges.persistent))
    })
}

/// # Safety
/// A positive count requires that edges point to count readable, aligned i32 values.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn nota_track_restore_joined_edges(
    engine: *mut NotaEngine,
    track: i32,
    edges: *const i32,
    count: i32,
) -> NotaResult {
    if count < 0 || count > 0 && !valid_slice(edges, count as usize) {
        return INVALID;
    }
    change(engine, |e| {
        let track = e.track_index(track).ok_or(INVALID)?;
        let clips = items(&e.document().manifest()["tracks"][track][AUDIO]);
        let n = clips.len().min(count as usize);
        let explicit = if n == 0 {
            &[]
        } else {
            unsafe { std::slice::from_raw_parts(edges, n) }
        };
        let bits: Vec<_> = clips
            .iter()
            .enumerate()
            .map(|(i, c)| {
                explicit
                    .get(i)
                    .copied()
                    .unwrap_or_else(|| c["joinedEdges"].as_i64().unwrap_or(0) as i32)
                    & 3
            })
            .collect();
        let mut joined = vec![0; clips.len()];
        for (i, clip) in clips.iter().enumerate().filter(|(i, _)| bits[*i] & 2 != 0) {
            let Some(end) = clip_end(e, AUDIO, clip) else {
                continue;
            };
            for (j, other) in clips
                .iter()
                .enumerate()
                .filter(|(j, _)| *j != i && bits[*j] & 1 != 0)
            {
                if (end - field(other, "startBeat", 0.0)).abs() < 1e-6 {
                    joined[i] |= 2;
                    joined[j] |= 1;
                }
            }
        }
        e.edit_live_manifest(|manifest| {
            for (clip, mask) in array_mut(&mut manifest["tracks"][track], AUDIO)?
                .iter_mut()
                .zip(joined)
            {
                clip["joinedEdges"] = json!(mask);
            }
            Ok(())
        })
    })
}

const _: () = {
    use std::mem::{align_of, offset_of, size_of};
    if align_of::<i64>() == 8 {
        assert!(size_of::<TakeInfo>() == 64 && align_of::<TakeInfo>() == 8);
        assert!(offset_of!(TakeInfo, id) == 0);
        assert!(offset_of!(TakeInfo, number) == 4);
        assert!(offset_of!(TakeInfo, group) == 8);
        assert!(offset_of!(TakeInfo, reserved) == 12);
        assert!(offset_of!(TakeInfo, origin_beat) == 16);
        assert!(offset_of!(TakeInfo, start_beat) == 24);
        assert!(offset_of!(TakeInfo, length_beats) == 32);
        assert!(offset_of!(TakeInfo, source_offset_frames) == 40);
        assert!(offset_of!(TakeInfo, length_frames) == 48);
        assert!(offset_of!(TakeInfo, sample_id) == 56);
    }
};

/// # Safety
/// A positive frame count requires a readable, aligned buffer of frames*2 floats.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn nota_take_record_test(
    engine: *mut NotaEngine,
    track: i32,
    input: *const f32,
    frames: i32,
    start: f64,
) -> i32 {
    if frames <= 0 || !valid_slice(input, frames as usize * 2) {
        return 0;
    }
    access(engine, 0, 0, |e| {
        let input = unsafe { std::slice::from_raw_parts(input, frames as usize * 2) };
        crate::recording::record_test_stereo(e, track, input, start).unwrap_or(false) as i32
    })
}

#[derive(Clone, Copy)]
struct CompSection<'a> {
    index: usize,
    clip: &'a Value,
    asset: &'a crate::state::SampleAsset,
    offset: usize,
    length: usize,
}

fn plain_section<'a>(
    e: &'a Engine,
    clip: &'a Value,
    index: usize,
    origin: f64,
    reference: &crate::state::SampleAsset,
) -> Option<CompSection<'a>> {
    let asset = source_sample(e, clip)?;
    let (offset, length) = super::media::region(clip, asset)?;
    if !clip["active"].as_bool().unwrap_or(true)
        || clip["warpEnabled"].as_i64().unwrap_or(0) != 0
        || clip["reversed"].as_bool().unwrap_or(false)
        || field(clip, "pitchSemitones", 0.0) != 0.0
        || asset.sample_rate() != reference.sample_rate()
        || asset.frame_count() != reference.frame_count()
        || asset.channels != reference.channels
        || ["volumeEnvelope", "panEnvelope"]
            .iter()
            .any(|key| !items(&clip[*key]).is_empty())
        || ["loop", "retainedTiming"]
            .iter()
            .any(|key| !clip[*key].is_null())
        || ["attack", "decay", "release"]
            .iter()
            .any(|key| field(&clip["adsr"], key, 0.0) != 0.0)
        || field(&clip["adsr"], "sustain", 1.0) != 1.0
    {
        return None;
    }
    let offset = offset.round() as usize;
    let length = (length as usize).min(asset.frame_count().saturating_sub(offset));
    let start = take_beat(e, origin, offset as f64, f64::from(asset.sample_rate()));
    if length == 0
        || offset.checked_add(length)? > asset.frame_count()
        || (field(clip, "startBeat", 0.0) - start).abs() >= 1e-6
    {
        return None;
    }
    Some(CompSection {
        index,
        clip,
        asset,
        offset,
        length,
    })
}

#[derive(Clone, Copy, Default)]
struct TakeJoins {
    persistent: u8,
    playing: u8,
}

fn take_joins(engine: &Engine, row: &Value) -> Vec<TakeJoins> {
    let clips = items(&row[AUDIO]);
    let takes: HashMap<_, _> = items(&row["takes"])
        .iter()
        .filter_map(|take| {
            let group = take["group"].as_i64()?;
            (group >= 0).then_some((take["id"].as_i64()?, group))
        })
        .collect();
    let group = |clip: &Value| clip["takeId"].as_i64().and_then(|id| takes.get(&id));
    let marked = |clip: &Value| clip["joinedEdges"].as_u64().unwrap_or_default();
    let active = |clip: &Value| clip["active"].as_bool().unwrap_or(true);
    let mut heads = Vec::new();
    let mut tails = Vec::new();
    for (index, clip) in clips.iter().enumerate() {
        if clip["warpEnabled"].as_i64().unwrap_or_default() != 0
            || marked(clip) == 0 && group(clip).is_none()
            || source_sample(engine, clip).is_none()
        {
            continue;
        }
        if let Some(end) = clip_end(engine, AUDIO, clip) {
            heads.push((field(clip, "startBeat", 0.), index));
            tails.push((end, index));
        }
    }
    heads.sort_unstable_by(|a, b| a.0.total_cmp(&b.0));
    let mut masks = vec![TakeJoins::default(); clips.len()];
    for (end, left) in tails {
        let first = heads.partition_point(|&(start, _)| start < end - 1e-6);
        for &(start, right) in &heads[first..] {
            if start > end + 1e-6 {
                break;
            }
            if left == right {
                continue;
            }
            let (a, b) = (&clips[left], &clips[right]);
            let same_take = group(a).is_some_and(|group_a| Some(group_a) == group(b));
            let retained = marked(a) & 2 != 0 && marked(b) & 1 != 0;
            if same_take || retained {
                masks[left].persistent |= 2;
                masks[right].persistent |= 1;
                if active(a) && active(b) {
                    masks[left].playing |= 2;
                    masks[right].playing |= 1;
                }
            }
        }
    }
    masks
}

/// Edges that no longer meet lose the join they were saved with (settleTakeJoins,
/// EngineTakes.cpp:137), so they fade even when a later edit brings them back together.
pub(super) fn leave_joins(e: &mut Engine, track: usize) -> Result<(), NotaResult> {
    let marked = |clip: &Value| clip["joinedEdges"].as_u64().unwrap_or(0) as u8 & 3;
    let row = &e.document().manifest()["tracks"][track];
    let clips = items(&row[AUDIO]);
    if clips.iter().all(|clip| marked(clip) == 0) {
        return Ok(());
    }
    let kept: Vec<_> = clips
        .iter()
        .zip(take_joins(e, row))
        .map(|(clip, edges)| marked(clip) & edges.persistent)
        .collect();
    if clips.iter().map(marked).eq(kept.iter().copied()) {
        return Ok(());
    }
    e.edit_live_manifest(|manifest| {
        for (clip, mask) in array_mut(&mut manifest["tracks"][track], AUDIO)?
            .iter_mut()
            .zip(kept)
        {
            if marked(clip) != mask {
                clip["joinedEdges"] = json!(mask);
            }
        }
        Ok(())
    })
}

#[unsafe(no_mangle)]
pub extern "C" fn nota_track_takes_flatten(engine: *mut NotaEngine, track: i32) -> NotaResult {
    change(engine, |e| {
        let track = e.track_index(track).ok_or(INVALID)?;
        let row = &e.document().manifest()["tracks"][track];
        let takes = items(&row["takes"]);
        if takes.is_empty() {
            return Err(INVALID);
        }
        let original = items(&row[AUDIO]);
        let joins = take_joins(e, row);
        let mut groups = Vec::new();
        let mut packed = Vec::new();
        let mut merged = Vec::new();
        let mut remove = std::collections::HashSet::new();
        for take in takes {
            let group = take["group"].as_i64().unwrap_or(0);
            if groups.contains(&group) {
                continue;
            }
            groups.push(group);
            let Some(reference) = source_sample(e, take) else {
                continue;
            };
            let origin = field(take, "originBeat", 0.0);
            let ids: std::collections::HashSet<_> = takes
                .iter()
                .filter(|t| t["group"].as_i64().unwrap_or(0) == group)
                .filter_map(|t| t["id"].as_i64())
                .collect();
            let sections: Vec<_> = original
                .iter()
                .enumerate()
                .filter(|(_, clip)| clip["takeId"].as_i64().is_some_and(|id| ids.contains(&id)))
                .filter_map(|(i, clip)| plain_section(e, clip, i, origin, reference))
                .collect();
            let Some(lo) = sections.iter().map(|s| s.offset).min() else {
                continue;
            };
            let hi = sections
                .iter()
                .map(|s| s.offset + s.length)
                .max()
                .ok_or(INVALID)?;
            let mut frames = vec![[0.0_f32; 2]; reference.frame_count()];
            let rate = f64::from(reference.sample_rate());
            let device_factor = e.sample_rate() / rate;
            let mut outer_joins = 0;
            for section in &sections {
                remove.insert(section.index);
                let offset = section.offset;
                let end = offset + section.length;
                let joined = joins[section.index];
                if offset == lo {
                    outer_joins |= joined.persistent & 1;
                }
                if end == hi {
                    outer_joins |= joined.persistent & 2;
                }
                let fade_head = offset != lo && joined.playing & 1 == 0;
                let fade_tail = end != hi && joined.playing & 2 == 0;
                let fade = (0.003 * rate).min(section.length as f64 / 2.0);
                let gain = field(section.clip, "gain", 1.0) as f32;
                const BLOCK: usize = 8192;
                for (block, destination) in frames[offset..end].chunks_mut(BLOCK).enumerate() {
                    let elapsed = block * BLOCK;
                    let start = offset + elapsed;
                    let source = section.asset.pcm(start..start + destination.len())?;
                    for (i, (destination, source)) in
                        destination.iter_mut().zip(source.iter()).enumerate()
                    {
                        let local = (elapsed + i) as f64;
                        let edge = if fade * device_factor <= 1.0 {
                            1.0
                        } else {
                            let head = if fade_head { local / fade } else { 1.0 };
                            let tail = if fade_tail {
                                (section.length as f64 - local) / fade
                            } else {
                                1.0
                            };
                            head.min(tail).clamp(0.0, 1.0)
                        };
                        for channel in 0..2 {
                            destination[channel] += source[channel] * gain * edge as f32;
                        }
                    }
                }
            }
            packed.push((
                ndms_media::Audio {
                    sample_rate: reference.sample_rate(),
                    frames,
                },
                reference.channels,
            ));
            merged.push(
                json!({"startBeat":take_beat(e,origin,lo as f64,rate),"sourceOffsetFrames":lo,
                "lengthFrames":hi-lo,"gain":1,"active":true,"joinedEdges":outer_joins}),
            );
        }
        let mut kept = Vec::new();
        for (index, clip) in original
            .iter()
            .enumerate()
            .filter(|(i, _)| !remove.contains(i))
        {
            let mut clip = clip.clone();
            if takes.iter().any(|take| take["id"] == clip["takeId"]) {
                clip.as_object_mut().ok_or(INVALID)?.remove("takeId");
            }
            if joins[index].persistent != 0 || !clip["joinedEdges"].is_null() {
                clip["joinedEdges"] = json!(joins[index].persistent);
            }
            kept.push(clip);
        }
        if packed.is_empty() {
            e.edit_manifest(|m| {
                m["tracks"][track][AUDIO] = Value::Array(kept);
                m["tracks"][track]["takes"] = json!([]);
                Ok(())
            })
        } else {
            e.edit_with_generated_audios(&packed, |m, assets| {
                for (mut clip, asset) in merged.into_iter().zip(assets) {
                    clip["sample"] = json!(asset.path.to_str().ok_or(INVALID)?);
                    kept.push(clip);
                }
                m["tracks"][track][AUDIO] = Value::Array(kept);
                m["tracks"][track]["takes"] = json!([]);
                Ok(())
            })
        }
    })
}
