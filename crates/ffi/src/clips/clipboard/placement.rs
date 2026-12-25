// SPDX-License-Identifier: AGPL-3.0-only
// Copyright (c) 2026 Nota DAW Team and contributors. See AUTHORS and LICENSES/.
// Explicit block edits follow Nota ClipArrangementOps.cpp.

use std::collections::{BTreeMap, BTreeSet, HashMap};

use super::super::arrangement::{device_layout_matches, overwrite};
use super::super::occurrence::{next_source_id, used_source_ids};
use super::block::input;
use super::*;

#[derive(Clone, Copy, PartialEq)]
enum Mode {
    Move,
    Copy,
    Link,
}

struct Transfer {
    source: ClipAddress,
    track: i32,
    destination: usize,
    clip: Value,
    old_start: f64,
    old_end: f64,
    start: f64,
    end: f64,
    automation: Vec<Value>,
    layout_matches: bool,
}

fn prepare(
    engine: &Engine,
    tracks: &[i32],
    indices: &[i32],
    destinations: &[i32],
    starts: &[f64],
    mode: Mode,
) -> Result<Vec<Transfer>, NotaResult> {
    let manifest = engine.document().manifest();
    let locked = manifest["transport"]["automationLock"]
        .as_bool()
        .unwrap_or(false);
    let mut source_ids = used_source_ids(manifest);
    let mut selected = BTreeSet::new();
    tracks
        .iter()
        .zip(indices)
        .zip(destinations.iter().zip(starts))
        .map(|((&track, &index), (&dest, &start))| {
            if !selected.insert((track, index)) || mode != Mode::Move && start < 0. {
                return Err(INVALID);
            }
            let start = finite(start)?.max(0.);
            let source = ClipAddress::arrangement(engine, track, index)?;
            let destination = engine.track_index(dest).ok_or(INVALID)?;
            let target = &manifest["tracks"][destination];
            if kind(target)? != source.kind {
                return Err(INVALID);
            }
            let mut clip = source.get(engine).clone();
            let old_start = field(&clip, "startBeat", 0.);
            let old_end = checked_end(engine, source.kind, &clip)?;
            place_clip(engine, &mut clip, start)?;
            let end = checked_end(engine, source.kind, &clip)?;
            match mode {
                Mode::Move => {}
                Mode::Copy => {
                    clip.as_object_mut().ok_or(INVALID)?.remove("clipSourceId");
                }
                Mode::Link => {
                    if clip["clipSourceId"].as_u64().unwrap_or(0) == 0 {
                        clip["clipSourceId"] = json!(next_source_id(&mut source_ids)?);
                    }
                }
            }
            let layout_matches =
                source.track == destination || device_layout_matches(source.row(manifest), target);
            let automation =
                if !locked && (source.track != destination || (start - old_start).abs() > 1e-9) {
                    capture_automation(source.row(manifest), old_start, old_end)?
                } else {
                    Vec::new()
                };
            Ok(Transfer {
                source,
                track: dest,
                destination,
                clip,
                old_start,
                old_end,
                start,
                end,
                automation,
                layout_matches,
            })
        })
        .collect()
}

fn relocate(
    engine: &mut Engine,
    tracks: &[i32],
    indices: &[i32],
    destinations: &[i32],
    starts: &[f64],
    mode: Mode,
) -> Result<(), NotaResult> {
    engine.clip_clipboard.last.clear();
    engine.clip_clipboard.last_move_kept_device_automation = false;
    let transfers = prepare(engine, tracks, indices, destinations, starts, mode)?;
    if transfers.is_empty() {
        return Err(INVALID);
    }
    let mut incoming = BTreeMap::<usize, Vec<(f64, f64)>>::new();
    let mut selected = HashMap::new();
    let mut touched = BTreeSet::new();
    for (i, transfer) in transfers.iter().enumerate() {
        incoming
            .entry(transfer.destination)
            .or_default()
            .push((transfer.start, transfer.end));
        selected.insert((transfer.source.track, transfer.source.index), i);
        touched.extend([transfer.source.track, transfer.destination]);
    }
    if mode != Mode::Move
        && transfers.iter().any(|transfer| {
            incoming.get(&transfer.source.track).is_some_and(|spans| {
                spans.iter().any(|&(begin, end)| {
                    begin < transfer.old_end - 1e-9 && end > transfer.old_start + 1e-9
                })
            })
        })
    {
        return Err(INVALID);
    }

    let mut manifest = engine.document().manifest().clone();
    let mut indices = vec![-1; transfers.len()];
    for track in touched {
        let row = &mut manifest["tracks"][track];
        let kind = kind(row)?;
        let spans = incoming.get(&track).map_or(&[][..], Vec::as_slice);
        let mut output = Vec::new();
        for (index, original) in items(&row[kind]).iter().enumerate() {
            if let Some(&selection) = selected.get(&(track, index)) {
                let transfer = &transfers[selection];
                if mode == Mode::Move {
                    if transfer.destination == track {
                        indices[selection] = i32::try_from(output.len()).map_err(|_| INVALID)?;
                        output.push(transfer.clip.clone());
                    }
                } else {
                    let mut original = original.clone();
                    if mode == Mode::Link {
                        original["clipSourceId"] = transfer.clip["clipSourceId"].clone();
                    }
                    output.push(original);
                }
            } else {
                let mut pieces = vec![original.clone()];
                for &(begin, end) in spans {
                    pieces = overwrite(engine, kind, &pieces, begin, end)?;
                }
                output.extend(pieces);
            }
        }
        row[kind] = Value::Array(output);
    }
    for (i, transfer) in transfers.iter().enumerate() {
        if indices[i] >= 0 {
            continue;
        }
        let destination = &mut manifest["tracks"][transfer.destination];
        let clips = array_mut(destination, transfer.source.kind)?;
        indices[i] = i32::try_from(clips.len()).map_err(|_| INVALID)?;
        clips.push(transfer.clip.clone());
    }
    if mode == Mode::Move {
        for transfer in &transfers {
            if transfer.automation.is_empty() {
                continue;
            }
            let source = &mut manifest["tracks"][transfer.source.track];
            if transfer.layout_matches {
                erase_automation(source, transfer.old_start, transfer.old_end)?;
            } else {
                for lane in array_mut(source, "automation")? {
                    if matches!(lane["target"].as_i64().unwrap_or(0), 0 | 1) {
                        array_mut(lane, "points")?
                            .retain(|point| !in_range(point, transfer.old_start, transfer.old_end));
                    }
                }
            }
        }
    }
    for pass in [Pass::Clear, Pass::Insert] {
        for transfer in &transfers {
            apply_automation(
                &mut manifest["tracks"][transfer.destination],
                &transfer.automation,
                transfer.start,
                transfer.end,
                transfer.layout_matches,
                pass,
            )?;
        }
    }
    engine.edit_manifest(|value| {
        *value = manifest;
        Ok(())
    })?;
    engine.clip_clipboard.last_move_kept_device_automation = mode == Mode::Move
        && transfers.iter().any(|transfer| {
            !transfer.layout_matches
                && transfer
                    .automation
                    .iter()
                    .any(|lane| !matches!(lane["target"].as_i64().unwrap_or(0), 0 | 1))
        });
    engine.clip_clipboard.last = transfers
        .iter()
        .zip(indices)
        .map(|(transfer, index)| (transfer.track, index))
        .collect();
    Ok(())
}

macro_rules! placement_export {
    ($name:ident, $mode:expr) => {
        /// # Safety
        /// Every non-null argument array must contain count readable, aligned elements of its declared type.
        #[unsafe(no_mangle)]
        pub unsafe extern "C" fn $name(
            engine: *mut NotaEngine,
            tracks: *const i32,
            indices: *const i32,
            destinations: *const i32,
            starts: *const f64,
            count: i32,
        ) -> NotaResult {
            change(engine, |engine| {
                relocate(
                    engine,
                    &unsafe { input(tracks, count) }?,
                    &unsafe { input(indices, count) }?,
                    &unsafe { input(destinations, count) }?,
                    &unsafe { input(starts, count) }?,
                    $mode,
                )
            })
        }
    };
}

placement_export!(nota_clips_block_move, Mode::Move);
placement_export!(nota_clips_block_copy_at, Mode::Copy);
placement_export!(nota_clips_block_link_at, Mode::Link);
