// SPDX-License-Identifier: AGPL-3.0-only
// Metadata adapted from PatternRowStore.cs, Copyright (c) 2026 Nota DAW Team and contributors.

use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::path::Path;
use std::sync::Arc;

use serde_json::{Map, Value, json};

use crate::{ProjectError, paths::SearchRoot};

pub const PATTERN_ROWS_SIDECAR: &str = "pattern-rows.json";

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PatternRow {
    pub pitch: u8,
    pub name: Option<String>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct PatternScale {
    pub root: u8,
    pub mode: u8,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct PatternTrack {
    pub rows: Option<Vec<PatternRow>>,
    pub names: BTreeMap<u8, String>,
    pub resolutions: BTreeMap<u8, String>,
    pub scale: Option<PatternScale>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum PatternRowEdit {
    SeedRows(Vec<PatternRow>),
    AddRow(PatternRow),
    RemoveRow {
        pitch: u8,
    },
    Rename {
        pitch: u8,
        name: Option<String>,
        pad_row: bool,
    },
    Repitch {
        from: u8,
        to: u8,
    },
    SetResolution {
        pitch: u8,
        resolution: String,
    },
    SetScale(Option<PatternScale>),
}

#[derive(Debug, PartialEq)]
pub enum PatternRowsWrite<'a> {
    Keep,
    Replace(&'a Value),
    Remove,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
enum PatternContent {
    #[default]
    Absent,
    Opaque(Arc<[u8]>),
    Json(Arc<Value>),
}

impl PatternContent {
    fn json(&self) -> Option<&Value> {
        match self {
            Self::Json(value) => Some(value),
            _ => None,
        }
    }
}

#[derive(Clone, Debug, Default)]
pub(crate) struct PatternRows {
    source_bytes: Option<Arc<[u8]>>,
    source: PatternContent,
    content: PatternContent,
    pub(crate) unverified_layout: bool,
}

impl PatternRows {
    pub(crate) fn open(bundle: &SearchRoot) -> Self {
        let source_bytes: Option<Arc<[u8]>> = bundle
            .resolve(Path::new(PATTERN_ROWS_SIDECAR))
            .ok()
            .and_then(|path| fs::read(path).ok())
            .map(Arc::from);
        let source = source_bytes
            .as_ref()
            .map_or(PatternContent::Absent, |bytes| {
                crate::json::parse(bytes)
                    .ok()
                    .filter(supported)
                    .map_or_else(
                        || PatternContent::Opaque(bytes.clone()),
                        |value| PatternContent::Json(Arc::new(value)),
                    )
            });
        Self {
            source_bytes,
            content: source.clone(),
            source,
            unverified_layout: false,
        }
    }

    pub(crate) fn present(&self) -> bool {
        self.content != PatternContent::Absent
    }

    pub(crate) fn same_value(&self, other: &Self) -> bool {
        self.content == other.content
    }

    pub(crate) fn same_source(&self, other: &Self) -> bool {
        self.source_bytes == other.source_bytes
    }

    pub(crate) fn write_plan(&self) -> PatternRowsWrite<'_> {
        if self.content == self.source {
            return PatternRowsWrite::Keep;
        }
        match &self.content {
            PatternContent::Json(value) => PatternRowsWrite::Replace(value),
            PatternContent::Absent => PatternRowsWrite::Remove,
            PatternContent::Opaque(_) => PatternRowsWrite::Keep,
        }
    }

    pub(crate) fn manages_layout(&self) -> bool {
        !self.unverified_layout
            && !matches!(self.content, PatternContent::Opaque(_))
            && (self.present() || self.source != PatternContent::Absent)
    }

    pub(crate) fn rebase(&mut self, historical: &Self) {
        self.content.clone_from(&historical.content);
        self.unverified_layout = historical.unverified_layout;
    }

    pub(crate) fn track(&self, index: usize) -> PatternTrack {
        let mut track = PatternTrack::default();
        for value in self
            .content
            .json()
            .and_then(|value| value.get("tracks"))
            .and_then(Value::as_array)
            .into_iter()
            .flatten()
            .filter(|entry| track_index(entry) == Some(index))
        {
            if let Some(rows) = value.get("rows").and_then(Value::as_array) {
                let mut seen = BTreeSet::new();
                track.rows = Some(
                    rows.iter()
                        .filter_map(|row| {
                            let pitch = row_pitch(row)?;
                            seen.insert(pitch).then(|| PatternRow {
                                pitch,
                                name: clean_name(row.get("name").and_then(Value::as_str)),
                            })
                        })
                        .collect(),
                );
            }
            track.names.extend(pitch_map(value, "names", clean_name));
            track
                .resolutions
                .extend(pitch_map(value, "resolutions", |id| {
                    resolution(id?).map(str::to_owned)
                }));
            if let Some(scale) = read_scale(&value["scale"]) {
                track.scale = Some(scale);
            }
        }
        track
    }

    pub(crate) fn last_picked(&self) -> Option<&str> {
        resolution(self.content.json()?.get("lastPicked")?.as_str()?)
    }

    pub(crate) fn edit(&mut self, index: usize, edit: &PatternRowEdit) -> Result<(), ProjectError> {
        self.check_layout()?;
        let mut value = self
            .content
            .json()
            .cloned()
            .unwrap_or_else(|| json!({ "version": 1, "lastPicked": null, "tracks": [] }));
        let had_tracks = value.get("tracks").is_some();
        let tracks = value
            .as_object_mut()
            .unwrap()
            .entry("tracks")
            .or_insert_with(|| json!([]))
            .as_array_mut()
            .unwrap();
        let mut matching = tracks
            .iter_mut()
            .filter(|entry| track_index(entry) == Some(index));
        let last = if let Some(track) = matching.next() {
            if matching.next().is_some() {
                return Err(invalid("multiple Pattern metadata entries for the track"));
            }
            edit_track(track.as_object_mut().unwrap(), edit)?
        } else {
            let mut track = Map::new();
            track.insert("index".to_owned(), json!(index));
            let last = edit_track(&mut track, edit)?;
            if track.len() > 1 {
                tracks.push(Value::Object(track));
            }
            last
        };
        if let Some(last) = last {
            if value.get("lastPicked").is_some_and(|entry| {
                !entry.is_null() && entry.as_str().and_then(resolution).is_none()
            }) {
                return Err(invalid("unknown Pattern last-picked resolution"));
            }
            value["lastPicked"] = json!(last);
        }
        if !value["tracks"].as_array().unwrap().is_empty() || self.present() {
            if !had_tracks && value["tracks"].as_array().unwrap().is_empty() {
                value.as_object_mut().unwrap().remove("tracks");
            }
            self.content = PatternContent::Json(Arc::new(value));
        }
        Ok(())
    }

    pub(crate) fn remap(
        &mut self,
        positions: &[Option<usize>],
        new_count: usize,
    ) -> Result<(), ProjectError> {
        self.check_layout()?;
        let PatternContent::Json(value) = &mut self.content else {
            return Ok(());
        };
        let Some(tracks) = Arc::make_mut(value)
            .get_mut("tracks")
            .and_then(Value::as_array_mut)
        else {
            return Ok(());
        };
        for entry in tracks.iter() {
            let Some(old) = track_index(entry) else {
                continue;
            };
            if old >= positions.len() && old < new_count {
                return Err(invalid(
                    "track addition would claim an invalid Pattern track index",
                ));
            }
            if positions.get(old) == Some(&None) && !known_track(entry) {
                return Err(invalid("removed track has unknown Pattern metadata"));
            }
        }
        tracks.retain_mut(|entry| {
            let Some(old) = track_index(entry) else {
                return true;
            };
            match positions.get(old) {
                Some(Some(new)) => {
                    if old != *new {
                        entry["index"] = json!(new);
                    }
                    true
                }
                Some(None) => false,
                None => true,
            }
        });
        Ok(())
    }

    pub(crate) fn copy_from(
        &mut self,
        source: &Self,
        positions: &[Option<usize>],
    ) -> Result<(), ProjectError> {
        self.check_layout()?;
        source.check_layout()?;
        let mut copies = Vec::new();
        let mut destinations = BTreeSet::new();
        let entries = source
            .content
            .json()
            .and_then(|value| value["tracks"].as_array());
        for entry in entries.into_iter().flatten() {
            let Some(new) = track_index(entry)
                .and_then(|index| positions.get(index))
                .copied()
                .flatten()
            else {
                continue;
            };
            if !known_track(entry) || !destinations.insert(new) {
                return Err(invalid("copied track has unsupported Pattern metadata"));
            }
            let mut entry = entry.clone();
            entry["index"] = json!(new);
            copies.push(entry);
        }
        if !copies.is_empty() {
            let mut value = self
                .content
                .json()
                .cloned()
                .unwrap_or_else(|| json!({"version":1, "tracks":[]}));
            let tracks = value
                .as_object_mut()
                .unwrap()
                .entry("tracks")
                .or_insert_with(|| json!([]))
                .as_array_mut()
                .unwrap();
            if tracks
                .iter()
                .filter_map(track_index)
                .any(|index| destinations.contains(&index))
            {
                return Err(invalid("copied Pattern metadata would replace a track"));
            }
            tracks.extend(copies);
            self.content = PatternContent::Json(Arc::new(value));
        }
        Ok(())
    }

    fn check_layout(&self) -> Result<(), ProjectError> {
        if self.unverified_layout || matches!(self.content, PatternContent::Opaque(_)) {
            return Err(invalid(
                "Pattern metadata has an unsupported or unverified track layout",
            ));
        }
        Ok(())
    }
}

fn supported(value: &Value) -> bool {
    value.is_object()
        && value
            .get("version")
            .is_none_or(|version| version.as_u64() == Some(1))
        && value.get("tracks").is_none_or(Value::is_array)
}

// Unspecified integer properties of the original C# DTOs default to zero.
fn integer(value: &Value, field: &str) -> Option<u64> {
    value.as_object()?.get(field).map_or(Some(0), Value::as_u64)
}

fn track_index(value: &Value) -> Option<usize> {
    usize::try_from(integer(value, "index")?).ok()
}

fn row_pitch(value: &Value) -> Option<u8> {
    let pitch = u8::try_from(integer(value, "pitch")?).ok()?;
    (pitch < 128).then_some(pitch)
}

fn pitch_key(key: &str) -> Option<u8> {
    let pitch = key.trim().parse::<u8>().ok()?;
    (pitch < 128).then_some(pitch)
}

fn pitch_map<T>(
    value: &Value,
    key: &str,
    parse: impl Fn(Option<&str>) -> Option<T>,
) -> impl Iterator<Item = (u8, T)> {
    value
        .get(key)
        .and_then(Value::as_object)
        .into_iter()
        .flatten()
        .filter_map(move |(key, value)| Some((pitch_key(key)?, parse(value.as_str())?)))
}

fn clean_name(name: Option<&str>) -> Option<String> {
    let name = name?.trim();
    if name.is_empty() {
        return None;
    }
    let mut units = 0;
    let end = name
        .char_indices()
        .find_map(|(index, character)| {
            units += character.len_utf16();
            (units > 48).then_some(index)
        })
        .unwrap_or(name.len());
    Some(name[..end].to_owned())
}

fn resolution(id: &str) -> Option<&str> {
    matches!(
        id,
        "1/4" | "1/8" | "1/16" | "1/32" | "1/4T" | "1/8T" | "1/16T" | "1/32T"
    )
    .then_some(id)
}

fn read_scale(value: &Value) -> Option<PatternScale> {
    let root = u8::try_from(integer(value, "root")?).ok()?;
    let mode = u8::try_from(integer(value, "mode")?).ok()?;
    (root < 12 && mode < 10).then_some(PatternScale { root, mode })
}

fn invalid(message: &str) -> ProjectError {
    ProjectError::InvalidPatternRows(message.to_owned())
}

fn known_track(value: &Value) -> bool {
    value.as_object().is_some_and(|track| {
        track.iter().all(|(key, value)| match key.as_str() {
            "index" => true,
            "rows" => {
                value.is_null()
                    || value.as_array().is_some_and(|rows| {
                        let mut seen = BTreeSet::new();
                        rows.iter().all(|row| {
                            row_pitch(row).is_some_and(|pitch| seen.insert(pitch)) && known_row(row)
                        })
                    })
            }
            "names" => known_pitch_map(value, |value| value.as_str().is_some()),
            "resolutions" => {
                known_pitch_map(value, |value| value.as_str().and_then(resolution).is_some())
            }
            "scale" => value.is_null() || known_scale(value),
            _ => false,
        })
    })
}

fn known_row(row: &Value) -> bool {
    row.as_object().is_some_and(|fields| {
        fields.iter().all(|(key, value)| match key.as_str() {
            "pitch" => true,
            "name" => value.is_null() || value.is_string(),
            _ => false,
        })
    })
}

fn known_scale(value: &Value) -> bool {
    read_scale(value).is_some()
        && value.as_object().is_some_and(|fields| {
            fields
                .keys()
                .all(|field| matches!(field.as_str(), "root" | "mode"))
        })
}

fn known_pitch_map(value: &Value, valid_value: impl Fn(&Value) -> bool) -> bool {
    value.is_null()
        || value.as_object().is_some_and(|entries| {
            let mut seen = BTreeSet::new();
            entries.iter().all(|(key, value)| {
                pitch_key(key).is_some_and(|pitch| seen.insert(pitch)) && valid_value(value)
            })
        })
}

fn edit_track<'a>(
    track: &mut Map<String, Value>,
    edit: &'a PatternRowEdit,
) -> Result<Option<&'a str>, ProjectError> {
    match edit {
        PatternRowEdit::SeedRows(seed) => {
            let mut seen = BTreeSet::new();
            let rows = seed
                .iter()
                .map(|row| {
                    check_pitch(row.pitch)?;
                    if !seen.insert(row.pitch) {
                        return Err(invalid("duplicate Pattern seed pitch"));
                    }
                    Ok(new_row(row))
                })
                .collect::<Result<Vec<_>, ProjectError>>()?;
            if track.get("rows").is_none_or(Value::is_null) {
                track.insert("rows".into(), Value::Array(rows));
            } else {
                rows_mut(track)?;
            }
        }
        PatternRowEdit::AddRow(row) => {
            check_pitch(row.pitch)?;
            let rows = rows_mut(track)?;
            if rows.iter().any(|value| row_pitch(value) == Some(row.pitch)) {
                return Err(invalid("Pattern row pitch is already present"));
            }
            rows.push(new_row(row));
        }
        PatternRowEdit::RemoveRow { pitch } => {
            check_pitch(*pitch)?;
            if let Some(rows) = edit_rows(track)? {
                let index = row_index(rows, *pitch)?;
                if !known_row(&rows[index]) {
                    return Err(invalid("removed row has unknown Pattern metadata"));
                }
                rows.remove(index);
                edit_pitch_map(track, "resolutions", *pitch, None, None)?;
            }
        }
        PatternRowEdit::Rename {
            pitch,
            name,
            pad_row,
        } => {
            check_pitch(*pitch)?;
            let name = clean_name(name.as_deref());
            if *pad_row {
                edit_pitch_map(track, "names", *pitch, name.as_deref(), None)?;
            } else {
                let rows = edit_rows(track)?.ok_or_else(|| invalid("no stored Pattern rows"))?;
                let index = row_index(rows, *pitch)?;
                let row = rows[index].as_object_mut().unwrap();
                let existing = row.get("name");
                if existing.is_some_and(|value| !value.is_null() && !value.is_string()) {
                    return Err(invalid("unknown Pattern row name"));
                }
                if clean_name(existing.and_then(Value::as_str)) != name {
                    set_optional(row, "name", name.map(Value::String));
                }
            }
        }
        PatternRowEdit::Repitch { from, to } => {
            check_pitch(*from)?;
            check_pitch(*to)?;
            if from != to {
                let rows = edit_rows(track)?.ok_or_else(|| invalid("no stored Pattern rows"))?;
                let index = row_index(rows, *from)?;
                if rows.iter().any(|value| row_pitch(value) == Some(*to)) {
                    return Err(invalid("Pattern row pitch is already present"));
                }
                rows[index]["pitch"] = json!(to);
                edit_pitch_map(track, "resolutions", *from, None, Some(*to))?;
            }
        }
        PatternRowEdit::SetResolution {
            pitch,
            resolution: id,
        } => {
            check_pitch(*pitch)?;
            let id = resolution(id).ok_or_else(|| invalid("unknown Pattern resolution ID"))?;
            edit_pitch_map(track, "resolutions", *pitch, Some(id), None)?;
            return Ok(Some(id));
        }
        PatternRowEdit::SetScale(scale) => {
            if scale.is_some_and(|scale| scale.root >= 12 || scale.mode >= 10) {
                return Err(invalid("Pattern scale is out of range"));
            }
            if let Some(existing) = track.get("scale").filter(|value| !value.is_null()) {
                let parsed = read_scale(existing)
                    .ok_or_else(|| invalid("unknown Pattern scale metadata"))?;
                if scale.is_none() && !known_scale(existing) {
                    return Err(invalid("unknown Pattern scale metadata"));
                }
                if Some(parsed) == *scale {
                    return Ok(None);
                }
            }
            if let Some(scale) = scale {
                let value = track.entry("scale").or_insert(Value::Null);
                value["root"] = json!(scale.root);
                value["mode"] = json!(scale.mode);
            } else if !track.get("scale").is_some_and(Value::is_null) {
                track.remove("scale");
            }
        }
    }
    Ok(None)
}

fn new_row(row: &PatternRow) -> Value {
    let mut value = json!({ "pitch": row.pitch });
    if let Some(name) = clean_name(row.name.as_deref()) {
        value["name"] = json!(name);
    }
    value
}

fn check_pitch(pitch: u8) -> Result<(), ProjectError> {
    if pitch >= 128 {
        return Err(invalid("Pattern pitch is out of range"));
    }
    Ok(())
}

fn rows_mut(track: &mut Map<String, Value>) -> Result<&mut Vec<Value>, ProjectError> {
    let value = track.entry("rows").or_insert(Value::Null);
    if value.is_null() {
        *value = json!([]);
    }
    value
        .as_array_mut()
        .ok_or_else(|| invalid("unknown Pattern row list"))
}

fn edit_rows(track: &mut Map<String, Value>) -> Result<Option<&mut Vec<Value>>, ProjectError> {
    track
        .get_mut("rows")
        .filter(|value| !value.is_null())
        .map(|value| {
            value
                .as_array_mut()
                .ok_or_else(|| invalid("unknown Pattern row list"))
        })
        .transpose()
}

fn row_index(rows: &[Value], pitch: u8) -> Result<usize, ProjectError> {
    let mut matches = rows
        .iter()
        .enumerate()
        .filter(|(_, row)| row_pitch(row) == Some(pitch));
    let index = matches
        .next()
        .ok_or_else(|| invalid("Pattern row does not exist"))?
        .0;
    if matches.next().is_some() {
        return Err(invalid("duplicate Pattern row pitch"));
    }
    Ok(index)
}

fn set_optional(obj: &mut Map<String, Value>, key: &str, value: Option<Value>) {
    if let Some(value) = value {
        obj.insert(key.to_owned(), value);
    } else {
        obj.remove(key);
    }
}

fn edit_pitch_map(
    track: &mut Map<String, Value>,
    field: &str,
    pitch: u8,
    replacement: Option<&str>,
    destination: Option<u8>,
) -> Result<(), ProjectError> {
    let value = track.get(field);
    if value.is_none_or(Value::is_null) {
        if let Some(replacement) = replacement {
            track.insert(field.to_owned(), json!({ pitch.to_string(): replacement }));
        }
        return Ok(());
    }
    let entries = track
        .get_mut(field)
        .and_then(Value::as_object_mut)
        .ok_or_else(|| invalid("unknown Pattern pitch map"))?;
    let entry = |pitch| {
        let mut matching = entries
            .iter()
            .filter(|(key, _)| pitch_key(key) == Some(pitch));
        let Some((key, value)) = matching.next() else {
            return Ok(None);
        };
        if matching.next().is_some() {
            return Err(invalid("multiple Pattern metadata keys for the pitch"));
        }
        let existing = value
            .as_str()
            .ok_or_else(|| invalid("unknown Pattern pitch value"))?;
        if field == "resolutions" && resolution(existing).is_none() {
            return Err(invalid("unknown Pattern pitch resolution"));
        }
        Ok(Some((key, existing)))
    };
    if let Some((key, existing)) = entry(pitch)? {
        if let Some(destination) = destination {
            // Nota replaces a remembered division even when it came from another clip.
            let target =
                entry(destination)?.map_or_else(|| destination.to_string(), |(key, _)| key.clone());
            let key = key.clone();
            let value = entries.remove(&key).unwrap();
            entries.insert(target, value);
        } else if (field != "names" || clean_name(Some(existing)).as_deref() != replacement)
            && Some(existing) != replacement
        {
            let key = key.clone();
            set_optional(entries, &key, replacement.map(|value| json!(value)));
        }
    } else if let Some(replacement) = replacement {
        entries.insert(pitch.to_string(), json!(replacement));
    }
    Ok(())
}
