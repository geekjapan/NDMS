// SPDX-License-Identifier: AGPL-3.0-only
// Arrangement track grouping and cloning follow Nota TrackLifecycle.cpp.
// Copyright (c) 2026 Nota DAW Team and contributors. See AUTHORS.

use std::collections::{HashMap, HashSet};

use serde_json::{Value, json};

use crate::{NotaResult, state::Engine, transport::placement::place_audio_track};

use super::{RETURN_BUSES, kind, return_count, return_index, tracks, validate_routes};

#[derive(Clone)]
pub(crate) struct TrackClipboard {
    rows: Vec<Value>,
    ids: Vec<i32>,
    selected: Vec<usize>,
    flat_bpm: Option<f64>,
    mute_before_solo: Vec<bool>,
}

impl TrackClipboard {
    pub(crate) fn copy(engine: &Engine, ids: &[i32]) -> Result<Self, NotaResult> {
        let rows = tracks(engine.document().manifest());
        let selected = expand(engine, rows, ids);
        if selected.is_empty() {
            return Err(NotaResult::InvalidArg);
        }
        let mut saved = rows.to_vec();
        for (index, row) in saved.iter_mut().enumerate() {
            if !selected.contains(&index) && return_index(row).is_none() {
                *row = Value::Null;
            }
        }
        Ok(Self {
            rows: saved,
            ids: (0..rows.len())
                .filter_map(|index| engine.track_id(index))
                .collect(),
            selected,
            flat_bpm: engine.flat_layout_bpm(),
            mute_before_solo: (0..rows.len())
                .map(|index| {
                    engine
                        .track_id(index)
                        .is_some_and(|id| engine.mute_before_solo(id))
                })
                .collect(),
        })
    }
}

struct Layout {
    manifest: Value,
    ids: Vec<Option<i32>>,
    old_to_new: Vec<Option<usize>>,
}

impl Layout {
    fn new(engine: &Engine, order: &[Option<usize>]) -> Result<Self, NotaResult> {
        Self::from_manifest(engine, engine.document().manifest(), order)
    }

    fn from_manifest(
        engine: &Engine,
        old: &Value,
        order: &[Option<usize>],
    ) -> Result<Self, NotaResult> {
        let old_tracks = tracks(old);
        if engine.track_count() as usize != old_tracks.len() {
            return Err(NotaResult::InvalidArg);
        }
        let mut old_to_new = vec![None; old_tracks.len()];
        let mut rows = Vec::with_capacity(order.len());
        let mut ids = Vec::with_capacity(order.len());
        for (index, original) in order.iter().copied().enumerate() {
            if let Some(original) = original {
                let row = old_tracks.get(original).ok_or(NotaResult::InvalidArg)?;
                if old_to_new[original].replace(index).is_some() {
                    return Err(NotaResult::InvalidArg);
                }
                rows.push(row.clone());
                ids.push(Some(
                    engine.track_id(original).ok_or(NotaResult::InvalidArg)?,
                ));
            } else {
                rows.push(Value::Null);
                ids.push(None);
            }
        }
        for row in rows.iter_mut().filter(|row| !row.is_null()) {
            remap_row(row, &old_to_new)?;
        }
        let mut manifest = old.clone();
        manifest["tracks"] = Value::Array(rows);
        if let Some(master) = manifest
            .get_mut("master")
            .filter(|master| !master.is_null())
        {
            remap_bus(master, &old_to_new)?;
        }
        if return_count(&manifest) != return_count(old) {
            compact_returns(
                manifest["tracks"]
                    .as_array_mut()
                    .ok_or(NotaResult::InvalidArg)?,
            )?;
        }
        Ok(Self {
            manifest,
            ids,
            old_to_new,
        })
    }

    fn row(&mut self, index: usize) -> &mut Value {
        &mut self.manifest["tracks"][index]
    }

    fn commit(self, engine: &mut Engine) -> Result<Vec<i32>, NotaResult> {
        validate_routes(&self.manifest)?;
        engine
            .edit_tracks(true, |doc, ids| {
                *ids = self.ids;
                let document = doc
                    .with_manifest(self.manifest)
                    .map_err(|_| NotaResult::InvalidArg)?;
                Ok((document, ()))
            })
            .map(|(_, ids)| ids)
    }
}

fn unchanged(rows: &[Value]) -> Vec<Option<usize>> {
    (0..rows.len()).map(Some).collect()
}

pub(super) fn reorder(engine: &mut Engine, id: i32, destination: i32) -> Result<(), NotaResult> {
    let source = engine.track_index(id).ok_or(NotaResult::InvalidArg)?;
    let rows = tracks(engine.document().manifest());
    if kind(&rows[source]) == 2 {
        return Err(NotaResult::InvalidArg);
    }
    let mut order = rows
        .iter()
        .enumerate()
        .filter(|(_, row)| kind(row) != 2)
        .map(|(index, _)| Some(index))
        .collect::<Vec<_>>();
    let position = order
        .iter()
        .position(|original| *original == Some(source))
        .ok_or(NotaResult::InvalidArg)?;
    let destination = destination.max(0) as usize;
    let destination = destination.min(order.len() - 1);
    if position == destination {
        return Ok(());
    }
    order.remove(position);
    order.insert(destination, Some(source));
    order.extend(
        rows.iter()
            .enumerate()
            .filter(|(_, row)| kind(row) == 2)
            .map(|(index, _)| Some(index)),
    );
    Layout::new(engine, &order)?.commit(engine)?;
    Ok(())
}

pub(super) fn create_group(engine: &mut Engine, ids: &[i32]) -> Result<i32, NotaResult> {
    let rows = tracks(engine.document().manifest());
    let members: Vec<_> = ids
        .iter()
        .filter_map(|id| engine.track_index(*id))
        .filter(|&index| kind(&rows[index]) != 2)
        .collect();
    let parent = parent(&rows[*members.first().ok_or(NotaResult::InvalidArg)?]);
    let index = *members.iter().min().ok_or(NotaResult::InvalidArg)?;
    let mut order = unchanged(rows);
    order.insert(index, None);
    let mut layout = Layout::new(engine, &order)?;
    let parent = parent
        .and_then(|parent| layout.old_to_new.get(parent).copied().flatten())
        .map_or(-1, |index| index as i32);
    *layout.row(index) = json!({"type":3,"groupId":parent,"volume":1,"pan":0});
    for member in members {
        let member = layout.old_to_new[member].ok_or(NotaResult::InvalidArg)?;
        layout.row(member)["groupId"] = json!(index);
    }
    Ok(layout.commit(engine)?[index])
}

pub(super) fn ungroup(engine: &mut Engine, id: i32) -> Result<(), NotaResult> {
    let group = engine.track_index(id).ok_or(NotaResult::InvalidArg)?;
    let rows = tracks(engine.document().manifest());
    if kind(&rows[group]) != 3 {
        return Err(NotaResult::InvalidArg);
    }
    let order = (0..rows.len())
        .filter(|&index| index != group)
        .map(Some)
        .collect::<Vec<_>>();
    let mut layout = Layout::new(engine, &order)?;
    let parent = parent(&rows[group])
        .and_then(|parent| layout.old_to_new.get(parent).copied().flatten())
        .map_or(-1, |parent| parent as i32);
    for (index, row) in rows.iter().enumerate() {
        if row["groupId"].as_u64() == Some(group as u64) {
            let child = layout.old_to_new[index].ok_or(NotaResult::InvalidArg)?;
            layout.row(child)["groupId"] = json!(parent);
        }
    }
    layout.commit(engine)?;
    Ok(())
}

pub(super) fn remove(engine: &mut Engine, ids: &[i32]) -> Result<(), NotaResult> {
    let rows = tracks(engine.document().manifest());
    let selected = expand(engine, rows, ids);
    if selected.is_empty() {
        return Err(NotaResult::InvalidArg);
    }
    let selected = selected.into_iter().collect::<HashSet<_>>();
    let order = (0..rows.len())
        .filter(|index| !selected.contains(index))
        .map(Some)
        .collect::<Vec<_>>();
    Layout::new(engine, &order)?.commit(engine)?;
    Ok(())
}

pub(crate) fn remove_edited<T>(
    engine: &mut Engine,
    id: i32,
    edit: impl FnOnce(&ndms_project::ProjectDocument) -> Result<(Value, T), NotaResult>,
) -> Result<T, NotaResult> {
    let removed = engine.track_index(id).ok_or(NotaResult::InvalidArg)?;
    let (manifest, result) = edit(engine.document())?;
    let order = (0..engine.track_count() as usize)
        .filter(|&index| index != removed)
        .map(Some)
        .collect::<Vec<_>>();
    Layout::from_manifest(engine, &manifest, &order)?.commit(engine)?;
    Ok(result)
}

pub(super) fn duplicate_single(
    engine: &mut Engine,
    id: i32,
    blank: bool,
) -> Result<i32, NotaResult> {
    let source = engine.track_index(id).ok_or(NotaResult::InvalidArg)?;
    let rows = tracks(engine.document().manifest());
    if kind(&rows[source]) == 2 || blank && kind(&rows[source]) == 3 {
        return Err(NotaResult::InvalidArg);
    }
    let insertion = if blank {
        rows.iter()
            .rposition(|row| kind(row) != 2)
            .map_or(0, |n| n + 1)
    } else {
        source + 1
    };
    let mut order = unchanged(rows);
    order.insert(insertion, None);
    let mut layout = Layout::new(engine, &order)?;
    let mut copy = rows[source].clone();
    remap_row(&mut copy, &layout.old_to_new)?;
    independent_clips(&mut copy)?;
    if blank {
        let copy = copy.as_object_mut().ok_or(NotaResult::InvalidArg)?;
        for key in [
            "midiClips",
            "audioClips",
            "sessionSlots",
            "automation",
            "takes",
            "sessionNoStop",
            "sessionTakeLengths",
            "sessionLandingRules",
            "name",
            "frozenState",
        ] {
            copy.remove(key);
        }
        copy.insert("groupId".into(), json!(-1));
        copy.insert("colorIndex".into(), json!(-1));
        copy.insert("armed".into(), json!(false));
    }
    *layout.row(insertion) = copy;
    let mute_before_solo = engine.mute_before_solo(id);
    let new_id = layout.commit(engine)?[insertion];
    engine.set_mute_before_solo(new_id, mute_before_solo)?;
    Ok(new_id)
}

pub(super) fn duplicate_many(engine: &mut Engine, ids: &[i32]) -> Result<Vec<i32>, NotaResult> {
    let clipboard = TrackClipboard::copy(engine, ids)?;
    let anchor = clipboard
        .selected
        .iter()
        .rev()
        .find(|&&index| kind(&clipboard.rows[index]) != 2)
        .and_then(|&index| engine.track_id(index))
        .ok_or(NotaResult::InvalidArg)?;
    paste(engine, &clipboard, anchor, true)
}

pub(super) fn paste(
    engine: &mut Engine,
    clipboard: &TrackClipboard,
    anchor: i32,
    keep_parent: bool,
) -> Result<Vec<i32>, NotaResult> {
    let rows = tracks(engine.document().manifest());
    let selected = clipboard
        .selected
        .iter()
        .copied()
        .filter(|&index| kind(&clipboard.rows[index]) != 2)
        .collect::<Vec<_>>();
    if selected.is_empty() {
        return Err(NotaResult::InvalidArg);
    }
    let placement = clipboard
        .flat_bpm
        .zip(engine.flat_layout_bpm())
        .filter(|(from, to)| from != to);

    let anchor = engine
        .track_index(anchor)
        .filter(|&index| kind(&rows[index]) != 2);
    let insertion = anchor.map_or_else(
        || {
            rows.iter()
                .position(|row| kind(row) == 2)
                .unwrap_or(rows.len())
        },
        |index| index + 1,
    );
    let mut order = unchanged(rows);
    order.splice(
        insertion..insertion,
        std::iter::repeat_n(None, selected.len()),
    );
    let mut layout = Layout::new(engine, &order)?;
    let previous: Vec<_> = clipboard
        .ids
        .iter()
        .map(|&id| {
            engine
                .track_index(id)
                .and_then(|index| layout.old_to_new.get(index).copied().flatten())
        })
        .collect();
    let group = anchor
        .and_then(|index| parent(&rows[index]))
        .and_then(|index| layout.old_to_new.get(index).copied().flatten());
    let targets = selected
        .iter()
        .enumerate()
        .map(|(index, &source)| (source, insertion + index))
        .collect::<HashMap<_, _>>();
    let copied: Vec<_> = previous
        .iter()
        .enumerate()
        .map(|(index, old)| targets.get(&index).copied().or(*old))
        .collect();
    let returned = clipboard
        .rows
        .iter()
        .enumerate()
        .filter_map(|(index, row)| {
            let source = return_index(row)?;
            let live = engine.track_index(clipboard.ids[index])?;
            Some((source, return_index(&rows[live])?))
        })
        .collect::<Vec<_>>();
    for (index, source) in selected.iter().enumerate() {
        let mut row = clipboard.rows[*source].clone();
        let old_parent = parent(&row);
        let main = row["mainOutput"].clone();
        let midi_from = row["midiFrom"].clone();
        let midi_sources = row["midiFromTracks"].clone();
        remap_row(&mut row, &previous)?;
        if !main.is_null() {
            row["mainOutput"] = main;
            remap_key(&mut row, "mainOutput", 0, -1, &copied)?;
        }
        if !midi_sources.is_null() {
            row["midiFromTracks"] = midi_sources;
        }
        if !midi_from.is_null() {
            row["midiFrom"] = midi_from;
        }
        remap_midi(&mut row, &copied)?;
        let parent = old_parent
            .and_then(|parent| targets.get(&parent).copied())
            .or_else(|| {
                if keep_parent {
                    old_parent.and_then(|parent| previous.get(parent).copied().flatten())
                } else {
                    group
                }
            });
        row["groupId"] = json!(parent.map_or(-1, |parent| parent as i32));
        if !keep_parent {
            remap_sends(&mut row, &returned)?;
        }
        independent_clips(&mut row)?;
        if let Some((from, to)) = placement {
            place_audio_track(&mut row, from, to, false);
        }
        *layout.row(insertion + index) = row;
    }
    let ids = layout.commit(engine)?;
    let pasted = &ids[insertion..insertion + selected.len()];
    for (&id, &source) in pasted.iter().zip(&selected) {
        engine.set_mute_before_solo(id, clipboard.mute_before_solo[source])?;
    }
    Ok(pasted.to_vec())
}

fn independent_clips(row: &mut Value) -> Result<(), NotaResult> {
    for key in ["midiClips", "audioClips"] {
        for clip in array(row, key)? {
            if clip["clipSourceId"].as_u64().unwrap_or(0) != 0 {
                clip.as_object_mut()
                    .ok_or(NotaResult::InvalidArg)?
                    .remove("clipSourceId");
            }
        }
    }
    Ok(())
}

fn parent(row: &Value) -> Option<usize> {
    row["groupId"]
        .as_u64()
        .and_then(|id| usize::try_from(id).ok())
}

fn expand(engine: &Engine, rows: &[Value], ids: &[i32]) -> Vec<usize> {
    let requested = ids
        .iter()
        .filter_map(|id| engine.track_index(*id))
        .collect::<HashSet<_>>();
    (0..rows.len())
        .filter(|&index| {
            let mut candidate = Some(index);
            for _ in 0..rows.len() {
                let Some(index) = candidate else { return false };
                if requested.contains(&index) {
                    return true;
                }
                candidate = rows.get(index).and_then(parent);
            }
            false
        })
        .collect()
}

fn compact_returns(rows: &mut [Value]) -> Result<(), NotaResult> {
    let mut pairs = Vec::new();
    for row in rows.iter_mut() {
        if let Some(old) = return_index(row) {
            row["returnIndex"] = json!(pairs.len());
            pairs.push((old, pairs.len()));
        }
    }
    for row in rows {
        remap_sends(row, &pairs)?;
    }
    Ok(())
}

fn remap_sends(row: &mut Value, pairs: &[(usize, usize)]) -> Result<(), NotaResult> {
    for (field, default) in [("sends", json!(0)), ("sendPre", json!(false))] {
        if let Some(slots) = row.get_mut(field).filter(|slots| !slots.is_null()) {
            let slots = slots.as_array_mut().ok_or(NotaResult::InvalidArg)?;
            let mut new = vec![default.clone(); RETURN_BUSES];
            for &(old, new_index) in pairs {
                new[new_index] = slots.get(old).cloned().unwrap_or_else(|| default.clone());
            }
            slots.splice(..slots.len().min(RETURN_BUSES), new);
        }
    }
    if let Some(lanes) = row.get_mut("automation").filter(|value| !value.is_null()) {
        let lanes = lanes.as_array_mut().ok_or(NotaResult::InvalidArg)?;
        lanes.retain_mut(|lane| {
            if lane["target"].as_u64() != Some(5) || !lane["chain"].is_null() {
                return true;
            }
            let prior = lane["deviceIndex"].as_u64();
            let Some((_, new)) = pairs.iter().find(|(old, _)| prior == Some(*old as u64)) else {
                return false;
            };
            lane["deviceIndex"] = json!(new);
            true
        });
    }
    Ok(())
}

fn remap_row(row: &mut Value, map: &[Option<usize>]) -> Result<(), NotaResult> {
    for key in ["groupId", "mainOutput"] {
        remap_key(row, key, 0, -1, map)?;
    }
    remap_midi(row, map)?;
    if remap_key(row, "recordInput", 2, 0, map)? && row["monitor"].as_bool() == Some(true) {
        row["monitor"] = json!(false);
    }
    if let Some(instrument) = row.get_mut("instrument").filter(|node| !node.is_null()) {
        remap_sidechain(instrument, "sidechainSource", "sidechainPart", map)?;
    }
    remap_bus(row, map)
}

fn remap_midi(row: &mut Value, map: &[Option<usize>]) -> Result<(), NotaResult> {
    remap_key(row, "midiFrom", 0, -1, map)?;
    if let Some(sources) = row
        .get_mut("midiFromTracks")
        .filter(|value| !value.is_null())
    {
        let sources = sources.as_array_mut().ok_or(NotaResult::InvalidArg)?;
        let before = sources.len();
        let mut output = Vec::with_capacity(before);
        for source in sources.iter() {
            let index = source
                .as_u64()
                .and_then(|index| usize::try_from(index).ok())
                .ok_or(NotaResult::InvalidArg)?;
            if let Some(Some(new)) = map.get(index) {
                output.push(json!(new));
            }
        }
        let after = output.len();
        let fallback = output.first().cloned().unwrap_or(json!(-1));
        *sources = output;
        if before != after && row.get("midiFrom").is_some() {
            row["midiFrom"] = fallback;
        }
    }
    Ok(())
}

fn remap_bus(row: &mut Value, map: &[Option<usize>]) -> Result<(), NotaResult> {
    for device in array(row, "devices")? {
        remap_sidechain(device, "sidechainSource", "sidechainPart", map)?;
    }
    for route in array(row, "nestedSidechains")? {
        remap_sidechain(route, "source", "part", map)?;
    }
    if let Some(links) = row.get_mut("cvLinks").filter(|value| !value.is_null()) {
        let links = links.as_array_mut().ok_or(NotaResult::InvalidArg)?;
        let mut kept = Vec::with_capacity(links.len());
        for mut link in std::mem::take(links) {
            if !remap_key(&mut link, "targetTrack", 0, -1, map)? {
                kept.push(link);
            }
        }
        *links = kept;
    }
    Ok(())
}

fn remap_sidechain(
    row: &mut Value,
    source: &str,
    part: &str,
    map: &[Option<usize>],
) -> Result<(), NotaResult> {
    if remap_key(row, source, 0, -1, map)? && row.get(part).is_some() {
        row[part] = json!(-1);
    }
    Ok(())
}

fn remap_key(
    row: &mut Value,
    key: &str,
    offset: i64,
    removed: i64,
    map: &[Option<usize>],
) -> Result<bool, NotaResult> {
    let Some(field) = row.get_mut(key).filter(|value| !value.is_null()) else {
        return Ok(false);
    };
    let position = field.as_i64().ok_or(NotaResult::InvalidArg)?;
    if position < offset {
        return Ok(false);
    }
    let next = usize::try_from(position - offset)
        .ok()
        .and_then(|index| map.get(index).copied().flatten());
    let value = next.map_or(removed, |index| index as i64 + offset);
    if position != value {
        *field = json!(value);
    }
    Ok(next.is_none())
}

fn array<'a>(row: &'a mut Value, key: &str) -> Result<&'a mut [Value], NotaResult> {
    match row.get_mut(key) {
        None | Some(Value::Null) => Ok(&mut []),
        Some(Value::Array(array)) => Ok(array.as_mut_slice()),
        _ => Err(NotaResult::InvalidArg),
    }
}

#[cfg(test)]
#[test]
fn track_paste_uses_destination_flat_tempo_in_one_history_step() {
    let directory = tempfile::tempdir().unwrap();
    let path = directory.path().join("source.wav");
    ndms_media::Audio {
        sample_rate: 48_000,
        frames: vec![[0.3, -0.15]; 2_400],
    }
    .write_wav(&path)
    .unwrap();
    let mut engine = Engine::new();
    let source_track = engine.add_track().unwrap();
    assert_eq!(engine.add_audio(source_track, &path, 8.0), Some(0));
    assert_eq!(engine.add_audio(source_track, &path, 12.0), Some(1));
    engine
        .edit_manifest(|manifest| {
            let clips = &mut manifest["tracks"][0]["audioClips"];
            clips[0]["lengthFrames"] = json!(2_000);
            clips[0]["volumeEnvelope"] =
                json!([{"beat": 0.02, "value": 0.3}, {"beat": 0.06, "value": 0.75}]);
            clips[1]["retainedTiming"] = json!({
                "originalStartBeat": 12, "flatBpm": 120,
                "startSeconds": 6, "endSeconds": 6.05
            });
            Ok(())
        })
        .unwrap();
    let copy = TrackClipboard::copy(&engine, &[source_track]).unwrap();

    engine.set_bpm(150.0).unwrap();
    let [new_track] = paste(&mut engine, &copy, source_track, false).unwrap()[..] else {
        panic!("expected one pasted track");
    };
    let pasted = engine.document().manifest()["tracks"][1]["audioClips"].clone();
    assert_eq!(
        pasted,
        engine.document().manifest()["tracks"][0]["audioClips"]
    );
    assert_eq!(pasted[0]["startBeat"], 10.0);
    assert_eq!(pasted[0]["lengthFrames"], 2_000);
    assert_eq!(pasted[0]["volumeEnvelope"][1]["beat"], 0.075);
    assert_eq!(pasted[1]["startBeat"], 15.0);
    assert_eq!(
        (engine.seconds_at_beat(pasted[1]["startBeat"].as_f64().unwrap()) * 48_000.0).round(),
        288_000.0
    );

    engine.undo().unwrap();
    assert!(engine.track_index(new_track).is_none());
    engine.redo().unwrap();
    assert_eq!(engine.track_index(new_track), Some(1));
    assert_eq!(
        engine.document().manifest()["tracks"][1]["audioClips"],
        pasted
    );
}
