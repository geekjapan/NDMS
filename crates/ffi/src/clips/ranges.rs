// SPDX-License-Identifier: AGPL-3.0-only
// Copyright (c) 2026 Nota DAW Team and contributors. See AUTHORS and LICENSES/.

use std::{collections::BTreeSet, slice};

use serde_json::{Value, json};

use crate::transport::placement::split_fade_beats;
use crate::{NotaEngine, NotaResult, access, change, state::Engine};

use super::arrangement::{clip_end, heard_clip, overwrite, place_clip, slice_clip};
use super::{AUDIO, ClipAddress, INVALID, field, items, kind, valid_slice};

const EPS: f64 = 1e-6;

pub(super) fn selected_tracks(e: &Engine, ids: &[i32]) -> BTreeSet<usize> {
    ids.iter().filter_map(|id| e.track_index(*id)).collect()
}

pub(super) fn raise_fade(clip: &mut Value, head: bool, tail: bool, fade: f64, length: f64) -> bool {
    let mut changed = false;
    for (enabled, key, curve, others) in [
        (head, "attack", "attackCurve", ["decay", "release"]),
        (tail, "release", "releaseCurve", ["attack", "decay"]),
    ] {
        let current = field(&clip["adsr"], key, 0.0);
        let room = length
            - others
                .iter()
                .map(|key| field(&clip["adsr"], key, 0.0))
                .sum::<f64>();
        let value = fade.min(length * 0.5).min(room.max(0.0));
        if enabled && current + 1e-9 < fade && value > current + 1e-12 {
            if clip["adsr"].is_null() {
                clip["adsr"] = json!({"attack":0,"decay":0,"release":0,"sustain":1});
            }
            clip["adsr"][key] = json!(value);
            clip["adsr"][curve] = json!(0.0);
            changed = true;
        }
    }
    changed
}

fn valid_range(start: f64, end: f64) -> bool {
    start.is_finite() && end.is_finite() && end > start + 1e-9
}

fn delete_range(e: &mut Engine, ids: &[i32], start: f64, end: f64) -> Result<(), NotaResult> {
    let mut updates = Vec::new();
    for track in selected_tracks(e, ids) {
        let row = &e.document().manifest()["tracks"][track];
        let Ok(kind) = kind(row) else { continue };
        let clips = items(&row[kind]);
        let next = overwrite(e, kind, clips, start, end)?;
        if next != clips {
            updates.push((track, kind, next));
        }
    }
    if updates.is_empty() {
        return Err(INVALID);
    }
    e.edit_manifest(|m| {
        for (track, kind, next) in updates {
            m["tracks"][track][kind] = Value::Array(next);
        }
        Ok(())
    })
}

/// # Safety
/// The track list must hold count readable, aligned i32 values.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn nota_clips_delete_range(
    engine: *mut NotaEngine,
    ids: *const i32,
    count: i32,
    start: f64,
    end: f64,
) -> NotaResult {
    if count <= 0 || !valid_slice(ids, count as usize) || !valid_range(start, end) {
        return INVALID;
    }
    change(engine, |e| {
        delete_range(
            e,
            unsafe { slice::from_raw_parts(ids, count as usize) },
            start,
            end,
        )
    })
}

/// # Safety
/// The track list must hold count readable, aligned i32 values.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn nota_clips_split_range(
    engine: *mut NotaEngine,
    ids: *const i32,
    count: i32,
    start: f64,
    end: f64,
) -> NotaResult {
    if count <= 0 || !valid_slice(ids, count as usize) || !valid_range(start, end) {
        return INVALID;
    }
    change(engine, |e| {
        let ids = unsafe { slice::from_raw_parts(ids, count as usize) };
        let fade_enabled = e.document().manifest()["transport"]["splitFades"]
            .as_bool()
            .unwrap_or(true);
        let fade = split_fade_beats(e.document().manifest());
        let mut updates = Vec::new();
        for track in selected_tracks(e, ids) {
            let row = &e.document().manifest()["tracks"][track];
            let Ok(kind) = kind(row) else { continue };
            let clips = items(&row[kind]);
            let mut next = Vec::new();
            for clip in clips {
                let a = field(clip, "startBeat", 0.0);
                let b = clip_end(e, kind, clip).ok_or(INVALID)?;
                let mut cuts = [start, end]
                    .into_iter()
                    .filter(|cut| *cut > a + EPS && *cut < b - EPS)
                    .peekable();
                if cuts.peek().is_none() {
                    next.push(clip.clone());
                    continue;
                }
                let mut from = a;
                for to in cuts.chain(std::iter::once(b)) {
                    let mut piece = slice_clip(e, kind, clip, from, to)?;
                    if kind == AUDIO && fade_enabled && clip["loop"].is_null() {
                        raise_fade(&mut piece, from > a + EPS, to < b - EPS, fade, to - from);
                    }
                    next.push(piece);
                    from = to;
                }
            }
            if next.len() != clips.len() {
                updates.push((track, kind, next));
            }
        }
        if updates.is_empty() {
            return Err(INVALID);
        }
        e.edit_manifest(|m| {
            for (track, kind, next) in updates {
                m["tracks"][track][kind] = Value::Array(next);
            }
            Ok(())
        })
    })
}

pub(super) fn raise_touching(
    e: &mut Engine,
    ids: &[i32],
    indexes: &[i32],
) -> Result<(), NotaResult> {
    let picked: BTreeSet<_> = ids
        .iter()
        .zip(indexes)
        .filter_map(|(&track, &index)| {
            ClipAddress::arrangement(e, track, index)
                .ok()
                .filter(|a| a.kind == AUDIO)
                .map(|a| (a.track, a.index))
        })
        .collect();
    let mut updates = Vec::new();
    let fade = split_fade_beats(e.document().manifest());
    for track in selected_tracks(e, ids) {
        let row = &e.document().manifest()["tracks"][track];
        if kind(row) != Ok(AUDIO) {
            continue;
        }
        let mut clips = items(&row[AUDIO]).to_vec();
        let mut order: Vec<_> = (0..clips.len()).collect();
        order.sort_by(|&a, &b| {
            field(&clips[a], "startBeat", 0.0).total_cmp(&field(&clips[b], "startBeat", 0.0))
        });
        let mut changed = false;
        for pair in order.windows(2) {
            let (left, right) = (pair[0], pair[1]);
            if !picked.contains(&(track, left)) && !picked.contains(&(track, right)) {
                continue;
            }
            let left_end = clip_end(e, AUDIO, &clips[left]).ok_or(INVALID)?;
            let right_start = field(&clips[right], "startBeat", 0.0);
            if (left_end - right_start).abs() >= 1e-4 {
                continue;
            }
            let left_len = left_end - field(&clips[left], "startBeat", 0.0);
            let right_len = clip_end(e, AUDIO, &clips[right]).ok_or(INVALID)? - right_start;
            changed |= raise_fade(&mut clips[left], false, true, fade, left_len);
            changed |= raise_fade(&mut clips[right], true, false, fade, right_len);
        }
        if changed {
            updates.push((track, clips));
        }
    }
    if updates.is_empty() {
        return Err(INVALID);
    }
    e.edit_manifest(|m| {
        for (track, clips) in updates {
            m["tracks"][track][AUDIO] = Value::Array(clips);
        }
        Ok(())
    })
}

/// # Safety
/// Both lists must hold count readable, aligned i32 values.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn nota_clips_fade_splits(
    engine: *mut NotaEngine,
    ids: *const i32,
    indexes: *const i32,
    count: i32,
) -> NotaResult {
    if count <= 0 || !valid_slice(ids, count as usize) || !valid_slice(indexes, count as usize) {
        return INVALID;
    }
    change(engine, |e| {
        raise_touching(
            e,
            unsafe { slice::from_raw_parts(ids, count as usize) },
            unsafe { slice::from_raw_parts(indexes, count as usize) },
        )
    })
}

/// # Safety
/// The track list must hold count readable, aligned i32 values.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn nota_clips_duplicate_range(
    engine: *mut NotaEngine,
    ids: *const i32,
    count: i32,
    start: f64,
    end: f64,
) -> f64 {
    if count <= 0 || !valid_slice(ids, count as usize) || !valid_range(start, end) {
        return -1.0;
    }
    access(engine, -1.0, -1.0, |e| {
        let duration = end - start;
        let Ok(next_end) = super::finite(end + duration) else {
            return -1.0;
        };
        let result = (|| {
            let ids = unsafe { slice::from_raw_parts(ids, count as usize) };
            let mut updates = Vec::new();
            for track in selected_tracks(e, ids) {
                let row = &e.document().manifest()["tracks"][track];
                let Ok(kind) = kind(row) else { continue };
                let clips = items(&row[kind]);
                let mut slices = Vec::new();
                let mut span_changed = false;
                for clip in clips {
                    let clip = &*heard_clip(e, kind, clip)?;
                    let from = field(clip, "startBeat", 0.0).max(start);
                    let to = clip_end(e, kind, clip).ok_or(INVALID)?.min(end);
                    if to <= from + EPS {
                        continue;
                    }
                    let mut piece = slice_clip(e, kind, clip, from, to)?;
                    let destination = from + duration;
                    let source_end = clip_end(e, kind, &piece).ok_or(INVALID)?;
                    let source_span = source_end - field(&piece, "startBeat", 0.0);
                    place_clip(&mut piece, destination);
                    piece.as_object_mut().ok_or(INVALID)?.remove("clipSourceId");
                    let destination_end = clip_end(e, kind, &piece).ok_or(INVALID)?;
                    span_changed |= (destination_end - destination - source_span).abs() > EPS;
                    slices.push((piece, destination, destination_end));
                }
                if !slices.is_empty() {
                    let mut next = if span_changed {
                        let mut landing = clips.to_vec();
                        for &(_, start, end) in &slices {
                            landing = overwrite(e, kind, &landing, start, end)?;
                        }
                        landing
                    } else {
                        overwrite(e, kind, clips, end, next_end)?
                    };
                    next.extend(slices.into_iter().map(|(clip, _, _)| clip));
                    updates.push((track, kind, next));
                }
            }
            if updates.is_empty() {
                return Err(INVALID);
            }
            e.edit_manifest(|m| {
                for (track, kind, next) in updates {
                    m["tracks"][track][kind] = Value::Array(next);
                }
                Ok(duration)
            })
        })();
        result.unwrap_or(-1.0)
    })
}
