// SPDX-License-Identifier: AGPL-3.0-only
// Copyright (c) 2026 Nota DAW Team and contributors. See AUTHORS and LICENSES/.
// Loop occurrence boundaries follow ClipLoopRegion.h and ClipPersistenceOps.cpp.

use std::collections::HashSet;

use serde_json::{Value, json};

use crate::state::Engine;
use crate::{NotaEngine, NotaResult, access};

use super::arrangement::slice_clip;
use super::{AUDIO, ClipAddress, INVALID, MIDI, array_mut, field, items};

pub(super) fn occurrence(
    beat: f64,
    duration: f64,
    period: f64,
    offset: f64,
) -> Option<(f64, f64, f64)> {
    if !period.is_finite()
        || period <= 0.
        || !offset.is_finite()
        || !(0.0..duration).contains(&beat)
    {
        return None;
    }
    let mut phase = offset % period;
    if phase < 0. {
        phase += period;
    }
    let first_end = period - phase;
    if beat < first_end {
        return Some((0., first_end.min(duration), phase));
    }
    let index = ((beat - first_end) / period).floor();
    let mut begin = index.mul_add(period, first_end);
    let mut end = (index + 1.).mul_add(period, first_end);
    if begin > beat {
        end = begin;
        begin = (index - 1.).mul_add(period, first_end);
    } else if end <= beat {
        begin = end;
        end = (index + 2.).mul_add(period, first_end);
    }
    (begin..end)
        .contains(&beat)
        .then(|| (begin, end.min(duration), 0.))
}

pub(super) fn used_source_ids(manifest: &Value) -> HashSet<u64> {
    items(&manifest["tracks"])
        .iter()
        .flat_map(|track| {
            [AUDIO, MIDI]
                .into_iter()
                .flat_map(move |kind| items(&track[kind]))
        })
        .filter_map(|clip| clip["clipSourceId"].as_u64())
        .collect()
}

pub(super) fn next_source_id(used: &mut HashSet<u64>) -> Result<u64, NotaResult> {
    (1..=u64::MAX)
        .find(|source| used.insert(*source))
        .ok_or(INVALID)
}

fn make_unique(engine: &mut Engine, track: i32, index: i32, beat: f64) -> Result<i32, NotaResult> {
    let address = ClipAddress::arrangement(engine, track, index)?;
    let clip = address.get(engine);
    let region = clip["loop"].as_object().ok_or(INVALID)?;
    let start = field(clip, "startBeat", 0.);
    let duration = if address.kind == MIDI {
        clip["lengthBeats"].as_f64()
    } else {
        region.get("duration").and_then(Value::as_f64)
    }
    .filter(|d| d.is_finite())
    .ok_or(INVALID)?;
    let period = field(&clip["loop"], "end", 0.) - field(&clip["loop"], "begin", 0.);
    let offset = field(&clip["loop"], "offset", 0.);
    let (begin, end, phase) = occurrence(beat - start, duration, period, offset).ok_or(INVALID)?;
    let before = begin > 0.;
    let after = end < duration;
    let mut source = clip["clipSourceId"].as_u64().unwrap_or(0);
    if !before && !after && source == 0 {
        return Err(INVALID);
    }
    if before && after && source == 0 {
        source = next_source_id(&mut used_source_ids(engine.document().manifest()))?;
    }
    let piece = |begin: f64, end: f64, offset: f64, source: u64| -> Result<Value, NotaResult> {
        let mut piece = slice_clip(engine, address.kind, clip, start + begin, start + end)?;
        piece["loop"]["offset"] = json!(offset);
        if source == 0 {
            piece.as_object_mut().ok_or(INVALID)?.remove("clipSourceId");
        } else {
            piece["clipSourceId"] = json!(source);
        }
        Ok(piece)
    };
    let mut pieces = Vec::with_capacity(3);
    if before {
        pieces.push(piece(0., begin, offset, source)?);
    }
    pieces.push(piece(begin, end, phase, 0)?);
    if after {
        pieces.push(piece(end, duration, 0., source)?);
    }
    let result = index.checked_add(i32::from(before)).ok_or(INVALID)?;
    engine.edit_manifest(|manifest| {
        array_mut(&mut manifest["tracks"][address.track], address.kind)?
            .splice(address.index..=address.index, pieces);
        Ok(result)
    })
}

#[unsafe(no_mangle)]
pub extern "C" fn nota_clip_make_loop_occurrence_unique(
    engine: *mut NotaEngine,
    track: i32,
    clip: i32,
    beat: f64,
) -> i32 {
    access(engine, -1, -1, |engine| {
        make_unique(engine, track, clip, beat).unwrap_or(-1)
    })
}
