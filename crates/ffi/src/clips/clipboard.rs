// SPDX-License-Identifier: AGPL-3.0-only
// Copyright (c) 2026 Nota DAW Team and contributors. See AUTHORS and LICENSES/.
// Clipboard placement and automation follow ClipClipboardOps.cpp at Nota ea4778c2.

pub(super) mod block;
mod placement;

use std::path::{Path, PathBuf};

use ndms_project::ProjectDocument;
use serde_json::{Value, json};

use crate::state::Engine;
use crate::{NotaEngine, NotaResult, access, change};

use super::arrangement::clip_end;
use super::media::source_sample;
use super::{AUDIO, ClipAddress, INVALID, MIDI, array_mut, field, finite, items, kind};

const EPSILON: f64 = 1e-6;

#[derive(Default)]
pub(crate) struct Clipboard {
    single: Option<ClipEntry>,
    block: Option<block::Block>,
    pub(super) last: Vec<(i32, i32)>,
    pub(crate) last_move_kept_device_automation: bool,
}

#[derive(Clone)]
struct ClipEntry {
    track: i32,
    kind: &'static str,
    clip: Value,
    automation: Vec<Value>,
    sample: Option<PathBuf>,
    bpm: f64,
}

impl ClipEntry {
    fn capture(
        engine: &Engine,
        track: i32,
        address: ClipAddress,
        clip: Value,
    ) -> Result<Self, NotaResult> {
        let start = field(&clip, "startBeat", 0.);
        let end = checked_end(engine, address.kind, &clip)?;
        let sample = if address.kind == AUDIO {
            Some(source_sample(engine, &clip).ok_or(INVALID)?.path.clone())
        } else {
            None
        };
        Ok(Self {
            track,
            kind: address.kind,
            clip,
            automation: capture_automation(address.row(engine.document().manifest()), start, end)?,
            sample,
            bpm: engine.bpm(),
        })
    }

    fn natural_audio(&self) -> bool {
        self.kind == AUDIO
            && self.clip["warpEnabled"].as_i64().unwrap_or(0) == 0
            && self.clip["retainedTiming"].is_null()
    }

    fn rebase_audio(&mut self, bpm: f64) {
        let ratio = bpm / self.bpm;
        self.bpm = bpm;
        if ratio == 1. || !self.natural_audio() {
            return;
        }
        scale_fields(&mut self.clip, &["startBeat"], ratio);
        for name in ["volumeEnvelope", "panEnvelope"] {
            if let Some(points) = self.clip[name].as_array_mut() {
                for point in points {
                    scale_fields(point, &["beat"], ratio);
                }
            }
        }
        for (name, fields) in [
            ("adsr", &["attack", "decay", "release"][..]),
            ("loop", &["begin", "end", "offset", "duration"][..]),
            ("loopTiming", &["offset", "duration"][..]),
        ] {
            if let Some(node) = self.clip.get_mut(name) {
                scale_fields(node, fields, ratio);
            }
        }
    }
}

fn scale_fields(node: &mut Value, fields: &[&str], ratio: f64) {
    for field in fields {
        if let Some(data) = node.get_mut(field)
            && let Some(value) = data.as_f64()
        {
            *data = json!(value * ratio);
        }
    }
}

fn checked_end(engine: &Engine, kind: &str, clip: &Value) -> Result<f64, NotaResult> {
    let start = field(clip, "startBeat", 0.);
    clip_end(engine, kind, clip)
        .filter(|end| end.is_finite() && *end > start)
        .ok_or(INVALID)
}

pub(super) fn in_range(point: &Value, start: f64, end: f64) -> bool {
    let beat = field(point, "beat", 0.);
    beat >= start - EPSILON && beat <= end + EPSILON
}

fn capture_automation(row: &Value, start: f64, end: f64) -> Result<Vec<Value>, NotaResult> {
    let mut captured = Vec::new();
    for lane in items(&row["automation"]) {
        let points = items(&lane["points"])
            .iter()
            .filter(|point| in_range(point, start, end))
            .map(|point| {
                let mut point = point.clone();
                let beat = field(&point, "beat", 0.) - start;
                point
                    .as_object_mut()
                    .ok_or(INVALID)?
                    .insert("beat".into(), json!(beat));
                Ok(point)
            })
            .collect::<Result<Vec<_>, NotaResult>>()?;
        if !points.is_empty() {
            let mut snippet = lane.clone();
            snippet["points"] = Value::Array(points);
            captured.push(snippet);
        }
    }
    Ok(captured)
}

fn lane_match(a: &Value, b: &Value) -> bool {
    let target = a["target"].as_i64().unwrap_or(0);
    if target != b["target"].as_i64().unwrap_or(0)
        || a["chain"] != b["chain"]
        || a["slot"] != b["slot"]
    {
        return false;
    }
    let device =
        || a["deviceIndex"].as_i64().unwrap_or(-1) == b["deviceIndex"].as_i64().unwrap_or(-1);
    match target {
        2 | 4 => {
            device()
                && a["paramIndex"].as_i64().unwrap_or(-1) == b["paramIndex"].as_i64().unwrap_or(-1)
        }
        3 => device() && a["pluginParamId"] == b["pluginParamId"],
        5 => device(),
        _ => true,
    }
}

#[derive(Clone, Copy, PartialEq)]
enum Pass {
    Clear,
    Insert,
}

fn apply_automation(
    row: &mut Value,
    snippets: &[Value],
    start: f64,
    end: f64,
    same_track: bool,
    pass: Pass,
) -> Result<(), NotaResult> {
    for snippet in snippets {
        if !same_track && !matches!(snippet["target"].as_i64().unwrap_or(0), 0 | 1) {
            continue;
        }
        let lanes = array_mut(row, "automation")?;
        let lane = match lanes.iter().position(|lane| lane_match(lane, snippet)) {
            Some(index) => &mut lanes[index],
            None if pass == Pass::Clear => continue,
            None => {
                let mut new_lane = snippet.clone();
                new_lane["points"] = json!([]);
                lanes.push(new_lane);
                lanes.last_mut().ok_or(INVALID)?
            }
        };
        let points = array_mut(lane, "points")?;
        if pass == Pass::Clear {
            points.retain(|point| !in_range(point, start, end));
        } else {
            points.extend(items(&snippet["points"]).iter().cloned().map(|mut point| {
                point["beat"] = json!(start + field(&point, "beat", 0.));
                point
            }));
            points.sort_by(|a, b| field(a, "beat", 0.).total_cmp(&field(b, "beat", 0.)));
        }
    }
    Ok(())
}

fn erase_automation(row: &mut Value, start: f64, end: f64) -> Result<(), NotaResult> {
    if let Some(lanes) = row.get_mut("automation").filter(|lanes| !lanes.is_null()) {
        for lane in lanes.as_array_mut().ok_or(INVALID)? {
            array_mut(lane, "points")?.retain(|point| !in_range(point, start, end));
        }
    }
    Ok(())
}

fn grant_sample(
    document: &ProjectDocument,
    path: &Path,
) -> Result<Option<ProjectDocument>, NotaResult> {
    let reference = path.to_str().ok_or(INVALID)?;
    if document
        .resolve_sample(reference)
        .is_ok_and(|current| current == path)
    {
        return Ok(None);
    }
    let granted = document
        .with_sample_file(path.parent().ok_or(INVALID)?, path)
        .map_err(|_| INVALID)?;
    if granted.resolve_sample(reference).map_err(|_| INVALID)? != path {
        return Err(INVALID);
    }
    Ok(Some(granted))
}

fn copy_or_cut(engine: &mut Engine, track: i32, index: i32, cut: bool) -> Result<(), NotaResult> {
    let address = ClipAddress::arrangement(engine, track, index)?;
    let entry = ClipEntry::capture(engine, track, address, address.get(engine).clone())?;
    if cut {
        let start = field(&entry.clip, "startBeat", 0.);
        let end = checked_end(engine, address.kind, &entry.clip)?;
        engine.edit_manifest(|manifest| {
            let row = &mut manifest["tracks"][address.track];
            array_mut(row, address.kind)?.remove(address.index);
            erase_automation(row, start, end)
        })?;
    }
    engine.clip_clipboard.single = Some(entry);
    Ok(())
}

fn paste(engine: &mut Engine, track: i32, at: f64) -> Result<i32, NotaResult> {
    let mut entry = engine.clip_clipboard.single.clone().ok_or(INVALID)?;
    let destination = engine.track_index(track).ok_or(INVALID)?;
    let row = &engine.document().manifest()["tracks"][destination];
    if kind(row)? != entry.kind {
        return Err(INVALID);
    }
    entry.rebase_audio(engine.bpm());
    let mut start = finite(at)?.max(0.);
    let mut clip = entry.clip;
    clip.as_object_mut().ok_or(INVALID)?.remove("clipSourceId");
    let mut obstacles = items(&row[entry.kind])
        .iter()
        .map(|obstacle| {
            Ok((
                field(obstacle, "startBeat", 0.),
                checked_end(engine, entry.kind, obstacle)?,
            ))
        })
        .collect::<Result<Vec<_>, NotaResult>>()?;
    obstacles.sort_unstable_by(|a, b| a.0.total_cmp(&b.0));
    for (old_start, old_end) in obstacles {
        if start >= old_end {
            continue;
        }
        place_clip(engine, &mut clip, start)?;
        if checked_end(engine, entry.kind, &clip)? <= old_start {
            break;
        }
        start = old_end;
    }
    place_clip(engine, &mut clip, start)?;
    let end = checked_end(engine, entry.kind, &clip)?;
    engine.edit_document(true, |document| {
        let approved = entry
            .sample
            .as_deref()
            .map(|path| grant_sample(document, path))
            .transpose()?
            .flatten();
        let document = approved.as_ref().unwrap_or(document);
        let mut manifest = document.manifest().clone();
        let row = &mut manifest["tracks"][destination];
        let clips = array_mut(row, entry.kind)?;
        let result = i32::try_from(clips.len()).map_err(|_| INVALID)?;
        clips.push(clip);
        for pass in [Pass::Clear, Pass::Insert] {
            apply_automation(
                row,
                &entry.automation,
                start,
                end,
                track == entry.track,
                pass,
            )?;
        }
        Ok((
            document.with_manifest(manifest).map_err(|_| INVALID)?,
            result,
        ))
    })
}

fn place_clip(_engine: &Engine, clip: &mut Value, start: f64) -> Result<(), NotaResult> {
    finite(start)?;
    let previous = field(clip, "startBeat", 0.);
    let clip = clip.as_object_mut().ok_or(INVALID)?;
    if start != previous {
        clip.remove("retainedTiming");
    }
    clip.insert("startBeat".into(), json!(start));
    Ok(())
}

#[unsafe(no_mangle)]
pub extern "C" fn nota_clip_copy(engine: *mut NotaEngine, track: i32, clip: i32) -> NotaResult {
    change(engine, |engine| copy_or_cut(engine, track, clip, false))
}

#[unsafe(no_mangle)]
pub extern "C" fn nota_clip_cut(engine: *mut NotaEngine, track: i32, clip: i32) -> NotaResult {
    change(engine, |engine| copy_or_cut(engine, track, clip, true))
}

#[unsafe(no_mangle)]
pub extern "C" fn nota_clip_paste(engine: *mut NotaEngine, track: i32, at: f64) -> i32 {
    access(engine, -1, -1, |engine| {
        paste(engine, track, at).unwrap_or(-1)
    })
}

#[unsafe(no_mangle)]
pub extern "C" fn nota_clip_clipboard_kind(engine: *mut NotaEngine) -> i32 {
    access(engine, -1, -1, |engine| {
        match engine
            .clip_clipboard
            .single
            .as_ref()
            .map(|entry| entry.kind)
        {
            Some(AUDIO) => 0,
            Some(MIDI) => 1,
            _ => -1,
        }
    })
}
