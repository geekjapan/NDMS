// SPDX-License-Identifier: AGPL-3.0-only
// Copyright (c) 2026 Nota DAW Team and contributors. See AUTHORS and LICENSES/.
// Block clipboard follows Nota ClipClipboardOps.cpp.

mod session;

use std::collections::{BTreeSet, HashSet};
use std::slice;

use serde_json::Value;

use crate::state::Engine;
use crate::{NotaEngine, NotaResult, access, change};

use super::super::arrangement::{heard_clip, overwrite, slice_clip};
use super::super::ranges::selected_tracks;
use super::super::valid_slice;
use super::*;

#[derive(Clone)]
pub(super) struct Block {
    entries: Vec<ClipEntry>,
    start: f64,
    length: f64,
    range_anchor: Option<i32>,
}

struct Landing {
    entry: ClipEntry,
    track: i32,
    destination: usize,
    offset: f64,
}

struct Placed {
    landing: Landing,
    clip: Value,
    start: f64,
    end: f64,
}

pub(super) unsafe fn input<T>(ptr: *const T, count: i32) -> Result<Vec<T>, NotaResult>
where
    T: Copy,
{
    let count = usize::try_from(count).map_err(|_| INVALID)?;
    if count == 0 {
        return Ok(Vec::new());
    }
    if !valid_slice(ptr, count) {
        return Err(INVALID);
    }
    Ok(unsafe { slice::from_raw_parts(ptr, count) }.to_vec())
}

fn capture_selection(
    engine: &Engine,
    tracks: &[i32],
    indices: &[i32],
) -> Result<(Block, Vec<ClipAddress>), NotaResult> {
    let mut entries = Vec::new();
    let mut addresses = Vec::new();
    let mut seen = HashSet::new();
    let mut start = f64::INFINITY;
    let mut end = f64::NEG_INFINITY;
    for (&track, &index) in tracks.iter().zip(indices) {
        let Ok(address) = ClipAddress::arrangement(engine, track, index) else {
            continue;
        };
        if !seen.insert((track, index)) {
            continue;
        }
        let clip = address.get(engine);
        start = start.min(field(clip, "startBeat", 0.));
        end = end.max(checked_end(engine, address.kind, clip)?);
        entries.push(ClipEntry::capture(engine, track, address, clip.clone())?);
        addresses.push(address);
    }
    if entries.is_empty() {
        return Err(INVALID);
    }
    Ok((
        Block {
            entries,
            start,
            length: end - start,
            range_anchor: None,
        },
        addresses,
    ))
}

fn capture_range(
    engine: &Engine,
    tracks: &BTreeSet<usize>,
    start: f64,
    end: f64,
) -> Result<Block, NotaResult> {
    if !start.is_finite() || !end.is_finite() || end <= start + 1e-9 {
        return Err(INVALID);
    }
    let mut entries = Vec::new();
    let mut anchor = None;
    for &track in tracks {
        let row = &engine.document().manifest()["tracks"][track];
        if row["type"].as_i64() == Some(2) {
            continue;
        }
        let id = engine.track_id(track).ok_or(INVALID)?;
        anchor.get_or_insert(id);
        let Ok(kind) = kind(row) else { continue };
        for (index, clip) in items(&row[kind]).iter().enumerate() {
            let clip = &*heard_clip(engine, kind, clip)?;
            let left = field(clip, "startBeat", 0.).max(start);
            let right = checked_end(engine, kind, clip)?.min(end);
            if right <= left + EPSILON {
                continue;
            }
            let address = ClipAddress {
                track,
                index,
                kind,
                slot: false,
            };
            let clip = slice_clip(engine, kind, clip, left, right)?;
            entries.push(ClipEntry::capture(engine, id, address, clip)?);
        }
    }
    if entries.is_empty() {
        return Err(INVALID);
    }
    Ok(Block {
        entries,
        start,
        length: end - start,
        range_anchor: anchor,
    })
}

fn cut_block(
    engine: &mut Engine,
    block: &Block,
    mut addresses: Vec<ClipAddress>,
) -> Result<(), NotaResult> {
    let mut erase = addresses
        .drain(..)
        .zip(&block.entries)
        .map(|(address, entry)| {
            let clip = &entry.clip;
            Ok((
                address,
                field(clip, "startBeat", 0.),
                checked_end(engine, address.kind, clip)?,
            ))
        })
        .collect::<Result<Vec<_>, NotaResult>>()?;
    erase.sort_unstable_by_key(|(address, ..)| (address.track, std::cmp::Reverse(address.index)));
    engine.edit_manifest(|manifest| {
        for (address, begin, end) in erase {
            let row = &mut manifest["tracks"][address.track];
            array_mut(row, address.kind)?.remove(address.index);
            erase_automation(row, begin, end)?;
        }
        Ok(())
    })
}

fn cut_range(
    engine: &mut Engine,
    tracks: &BTreeSet<usize>,
    start: f64,
    end: f64,
) -> Result<(), NotaResult> {
    let mut updates = Vec::new();
    for &track in tracks {
        let row = &engine.document().manifest()["tracks"][track];
        let Ok(kind) = kind(row) else { continue };
        updates.push((
            track,
            kind,
            overwrite(engine, kind, items(&row[kind]), start, end)?,
        ));
    }
    engine.edit_manifest(|manifest| {
        for (track, kind, clips) in updates {
            let row = &mut manifest["tracks"][track];
            row[kind] = Value::Array(clips);
            erase_automation(row, start, end)?;
        }
        Ok(())
    })
}

fn destinations(engine: &Engine, block: Block, target: i32) -> Vec<Landing> {
    let shift = if target >= 0 {
        let Some(dest) = engine.track_index(target) else {
            return Vec::new();
        };
        let anchor = block
            .range_anchor
            .and_then(|id| engine.track_index(id))
            .or_else(|| {
                block
                    .entries
                    .iter()
                    .filter_map(|entry| engine.track_index(entry.track))
                    .min()
            });
        let Some(anchor) = anchor else {
            return Vec::new();
        };
        dest as isize - anchor as isize
    } else {
        0
    };
    block
        .entries
        .into_iter()
        .filter_map(|mut entry| {
            let source = engine.track_index(entry.track)?;
            let destination = source.checked_add_signed(shift)?;
            let track = engine.track_id(destination)?;
            if kind(&engine.document().manifest()["tracks"][destination]).ok()? != entry.kind {
                return None;
            }
            let mut offset = field(&entry.clip, "startBeat", 0.) - block.start;
            if entry.natural_audio() {
                offset *= engine.bpm() / entry.bpm;
            }
            entry.rebase_audio(engine.bpm());
            Some(Landing {
                entry,
                track,
                destination,
                offset,
            })
        })
        .collect()
}

fn place_block(
    engine: &mut Engine,
    landings: Vec<Landing>,
    at: f64,
    replace: bool,
) -> Result<Vec<(i32, i32)>, NotaResult> {
    let start = finite(at)?.max(0.);
    if landings.is_empty() {
        return Ok(Vec::new());
    }
    let manifest = engine.document().manifest();
    let mut placed = Vec::with_capacity(landings.len());
    let mut offset = 0.;
    loop {
        let mut next_offset = offset;
        for landing in &landings {
            if replace {
                continue;
            }
            let at = start + landing.offset + offset;
            let mut clip = landing.entry.clip.clone();
            place_clip(engine, &mut clip, at)?;
            let end = checked_end(engine, landing.entry.kind, &clip)?;
            let row = &manifest["tracks"][landing.destination];
            for obstacle in items(&row[landing.entry.kind]) {
                let obstacle_end = checked_end(engine, landing.entry.kind, obstacle)?;
                if at < obstacle_end && end > field(obstacle, "startBeat", 0.) {
                    next_offset = next_offset.max(obstacle_end - (start + landing.offset));
                }
            }
        }
        if next_offset <= offset + 1e-9 {
            break;
        }
        offset = next_offset;
    }
    for landing in landings {
        let mut clip = landing.entry.clip.clone();
        let at = start + landing.offset + offset;
        place_clip(engine, &mut clip, at)?;
        clip.as_object_mut().ok_or(INVALID)?.remove("clipSourceId");
        let end = checked_end(engine, landing.entry.kind, &clip)?;
        placed.push(Placed {
            landing,
            clip,
            start: at,
            end,
        });
    }
    let mut manifest = manifest.clone();
    if replace {
        for entry in &placed {
            let row = &mut manifest["tracks"][entry.landing.destination];
            let kind = entry.landing.entry.kind;
            row[kind] = Value::Array(overwrite(
                engine,
                kind,
                items(&row[kind]),
                entry.start,
                entry.end,
            )?);
        }
    }
    let mut result = Vec::with_capacity(placed.len());
    for pass in [Pass::Clear, Pass::Insert] {
        for entry in &placed {
            let row = &mut manifest["tracks"][entry.landing.destination];
            apply_automation(
                row,
                &entry.landing.entry.automation,
                entry.start,
                entry.end,
                entry.landing.track == entry.landing.entry.track,
                pass,
            )?;
        }
    }
    let samples = placed
        .iter()
        .filter_map(|placed| placed.landing.entry.sample.as_deref())
        .collect::<BTreeSet<_>>();
    for entry in &placed {
        let row = &mut manifest["tracks"][entry.landing.destination];
        let clips = array_mut(row, entry.landing.entry.kind)?;
        let index = i32::try_from(clips.len()).map_err(|_| INVALID)?;
        clips.push(entry.clip.clone());
        result.push((entry.landing.track, index));
    }
    engine.edit_document(true, |document| {
        let mut document = std::borrow::Cow::Borrowed(document);
        for path in samples {
            if let Some(granted) = grant_sample(&document, path)? {
                document = std::borrow::Cow::Owned(granted);
            }
        }
        Ok((
            document.with_manifest(manifest).map_err(|_| INVALID)?,
            result,
        ))
    })
}

fn copy_or_cut_block(
    engine: &mut Engine,
    tracks: &[i32],
    indices: &[i32],
    cut: bool,
) -> Result<(), NotaResult> {
    let (block, addresses) = capture_selection(engine, tracks, indices)?;
    if cut {
        cut_block(engine, &block, addresses)?;
    }
    engine.clip_clipboard.block = Some(block);
    Ok(())
}

fn copy_or_cut_range(
    engine: &mut Engine,
    ids: &[i32],
    start: f64,
    end: f64,
    cut: bool,
) -> Result<(), NotaResult> {
    let tracks = selected_tracks(engine, ids);
    let block = capture_range(engine, &tracks, start, end)?;
    if cut {
        cut_range(engine, &tracks, start, end)?;
    }
    engine.clip_clipboard.block = Some(block);
    Ok(())
}

/// # Safety
/// Both non-null lists must hold count readable, aligned i32 values.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn nota_clips_block_copy(
    engine: *mut NotaEngine,
    tracks: *const i32,
    indices: *const i32,
    count: i32,
) -> NotaResult {
    change(engine, |engine| {
        copy_or_cut_block(
            engine,
            &unsafe { input(tracks, count) }?,
            &unsafe { input(indices, count) }?,
            false,
        )
    })
}

/// # Safety
/// Both non-null lists must hold count readable, aligned i32 values.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn nota_clips_block_cut(
    engine: *mut NotaEngine,
    tracks: *const i32,
    indices: *const i32,
    count: i32,
) -> NotaResult {
    change(engine, |engine| {
        copy_or_cut_block(
            engine,
            &unsafe { input(tracks, count) }?,
            &unsafe { input(indices, count) }?,
            true,
        )
    })
}

/// # Safety
/// A non-null track list must hold count readable, aligned i32 values.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn nota_clips_copy_range(
    engine: *mut NotaEngine,
    ids: *const i32,
    count: i32,
    start: f64,
    end: f64,
) -> NotaResult {
    change(engine, |engine| {
        copy_or_cut_range(engine, &unsafe { input(ids, count) }?, start, end, false)
    })
}

/// # Safety
/// A non-null track list must hold count readable, aligned i32 values.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn nota_clips_cut_range(
    engine: *mut NotaEngine,
    ids: *const i32,
    count: i32,
    start: f64,
    end: f64,
) -> NotaResult {
    change(engine, |engine| {
        copy_or_cut_range(engine, &unsafe { input(ids, count) }?, start, end, true)
    })
}

#[unsafe(no_mangle)]
pub extern "C" fn nota_clips_block_count(engine: *mut NotaEngine) -> i32 {
    access(engine, 0, 0, |engine| {
        engine
            .clip_clipboard
            .block
            .as_ref()
            .and_then(|block| i32::try_from(block.entries.len()).ok())
            .unwrap_or(0)
    })
}

#[unsafe(no_mangle)]
pub extern "C" fn nota_clips_block_paste(
    engine: *mut NotaEngine,
    beat: f64,
    destination: i32,
) -> i32 {
    access(engine, 0, 0, |engine| {
        let Some(block) = engine.clip_clipboard.block.clone() else {
            return 0;
        };
        let replace = block.range_anchor.is_some();
        let targets = destinations(engine, block, destination);
        if targets.is_empty() {
            return 0;
        }
        let Ok(placed) = place_block(engine, targets, beat, replace) else {
            return 0;
        };
        let count = i32::try_from(placed.len()).unwrap_or(0);
        engine.clip_clipboard.last = placed;
        count
    })
}

/// # Safety
/// Both non-null lists must hold count readable, aligned i32 values.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn nota_clips_block_duplicate(
    engine: *mut NotaEngine,
    tracks: *const i32,
    indices: *const i32,
    count: i32,
) -> f64 {
    access(engine, -1., -1., |engine| {
        (|| {
            let (block, _) =
                capture_selection(engine, &unsafe { input(tracks, count) }?, &unsafe {
                    input(indices, count)
                }?)?;
            let start = block.start + block.length;
            let length = block.length;
            let targets = destinations(engine, block, -1);
            engine.clip_clipboard.last = place_block(engine, targets, start, true)?;
            Ok::<_, NotaResult>(length)
        })()
        .unwrap_or(-1.)
    })
}

/// # Safety
/// If both pointers are supplied, each must allow writing up to capacity i32 values.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn nota_clips_last_placed(
    engine: *mut NotaEngine,
    tracks: *mut i32,
    indices: *mut i32,
    capacity: i32,
) -> i32 {
    access(engine, 0, 0, |engine| {
        let placed = &engine.clip_clipboard.last;
        let count = i32::try_from(placed.len()).unwrap_or(0);
        let n = capacity.min(count).max(0) as usize;
        if valid_slice(tracks, n) && valid_slice(indices, n) {
            for (i, &(track, index)) in placed[..n].iter().enumerate() {
                unsafe {
                    tracks.add(i).write(track);
                    indices.add(i).write(index);
                }
            }
        }
        count
    })
}
