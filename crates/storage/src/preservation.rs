// SPDX-License-Identifier: AGPL-3.0-only

use std::collections::{HashMap, VecDeque};
use std::path::Path;

use ndms_project::ProjectDocument;
use serde_json::{Map, Value};

use crate::SaveError;

mod schema;
use schema::{Shape, field};

pub(crate) fn validate(
    before: &Value,
    source: &ProjectDocument,
    document: &ProjectDocument,
    bundle: &Path,
    managed_pattern: bool,
    managed_freeze: bool,
) -> Result<(), SaveError> {
    let after = document.manifest();
    let same_audio_order = document.has_source_audio_order(source);
    let managed_midi_map = document.midi_map_tracks_managed();
    let managed_overrides = document.controller_overrides_managed();
    if let (Some(old), Some(new)) = (meter_markers(before), meter_markers(after)) {
        preserve_meter_markers(old, new, document.removed_meter_markers())?;
    }
    preserve(
        before,
        after,
        Shape::Object("ProjectDocument"),
        "",
        same_audio_order,
    )?;
    let sidecar = [
        ndms_project::CONTROLLER_OVERRIDES_SIDECAR,
        ndms_project::FREEZE_LINKS_SIDECAR,
        "midimap.json",
        "modular-layout.json",
        ndms_project::PATTERN_ROWS_SIDECAR,
        "track-view.json",
    ]
    .into_iter()
    .find(|name| {
        (!managed_pattern || *name != ndms_project::PATTERN_ROWS_SIDECAR)
            && (!managed_midi_map || *name != ndms_project::MIDI_MAP_SIDECAR)
            && (!managed_overrides || *name != ndms_project::CONTROLLER_OVERRIDES_SIDECAR)
            && (!managed_freeze || *name != ndms_project::FREEZE_LINKS_SIDECAR)
            && bundle.join(name).exists()
    });
    if let Some(sidecar) = sidecar
        && let (Some(old), Some(new)) = (before["tracks"].as_array(), after["tracks"].as_array())
        && old != new
        && !(same_audio_order && old.len() == new.len())
    {
        let mut pairing = Pairing::new(old, new);
        for (index, exact) in pairing.exact.clone().into_iter().enumerate() {
            let matched = exact.or_else(|| pairing.match_record("TrackDto", index));
            if matched != Some(index) {
                return Err(SaveError::Metadata(sidecar.to_owned()));
            }
        }
    }
    Ok(())
}

fn preserve(
    before: &Value,
    after: &Value,
    shape: Shape,
    path: &str,
    same_audio_order: bool,
) -> Result<(), SaveError> {
    if before == after || !contains_opaque(before, shape) {
        return Ok(());
    }
    // Two slots can become identical when one capture reuses the other's JPEG.
    if let Shape::Array(record @ ("TrackDto" | "DeviceDto")) = shape
        && same_rows_after_hosted_edits(before, after, record)
    {
        return Ok(());
    }
    // `validate` pairs these rows, because only it knows which ones were deleted.
    if matches!(shape, Shape::Array("MeterMarkerDto")) && before.is_array() && after.is_array() {
        return Ok(());
    }
    match shape {
        Shape::Object(record) if before.is_object() && after.is_object() => {
            for (key, value) in before.as_object().expect("object") {
                let shape = field(record, key);
                let path = format!("{path}/{key}");
                match after.get(key) {
                    Some(updated) => preserve(value, updated, shape, &path, same_audio_order)?,
                    None if contains_opaque(value, shape) => return Err(SaveError::Metadata(path)),
                    None => {}
                }
            }
        }
        Shape::Array(record) if before.is_array() && after.is_array() => {
            let old = before.as_array().expect("array");
            let new = after.as_array().expect("array");
            // Names can repeat, and a clip can land on a peer's former beat.
            // Only these two arrays have their ordered IDs checked by the session.
            if same_audio_order
                && matches!(record, "TrackDto" | "AudioClipDto")
                && old.len() == new.len()
            {
                for (index, (original, updated)) in old.iter().zip(new).enumerate() {
                    preserve(
                        original,
                        updated,
                        Shape::Object(record),
                        &format!("{path}/{index}"),
                        record == "TrackDto",
                    )?;
                }
                return Ok(());
            }
            let mut pairing = Pairing::new(old, new);
            for (index, value) in old.iter().enumerate() {
                if pairing.exact[index].is_none() && contains_opaque(value, Shape::Object(record)) {
                    let path = format!("{path}/{index}");
                    let matched = pairing
                        .match_record(record, index)
                        .ok_or_else(|| SaveError::Metadata(path.clone()))?;
                    preserve(value, &new[matched], Shape::Object(record), &path, false)?;
                }
            }
        }
        _ => return Err(SaveError::Metadata(path.to_owned())),
    }
    Ok(())
}

fn meter_markers(manifest: &Value) -> Option<&Vec<Value>> {
    manifest["transport"]["meterMarkers"].as_array()
}

/// A marker keeps its bar through every edit but a move, and a move carries the
/// whole row. A marker found neither way was deleted. When its bar has a marker, the
/// document must have recorded that deletion.
fn preserve_meter_markers(
    old: &[Value],
    new: &[Value],
    deleted: &[Value],
) -> Result<(), SaveError> {
    const RECORD: &str = "MeterMarkerDto";
    let bar = |row: &Value| row["bar"].as_u64().unwrap_or(0);
    let keeps_unknown = |old: &Value, new: &Value| {
        old.as_object().is_some_and(|fields| {
            fields
                .iter()
                .filter(|(key, value)| contains_opaque(value, field(RECORD, key)))
                .all(|(key, value)| new.get(key) == Some(value))
        })
    };
    let Pairing {
        exact, new_matched, ..
    } = Pairing::new(old, new);
    let mut open: Vec<_> = old
        .iter()
        .enumerate()
        .filter(|&(index, row)| {
            exact[index].is_none() && contains_opaque(row, Shape::Object(RECORD))
        })
        .collect();
    for (rows, mut matched) in [(new, new_matched), (deleted, vec![false; deleted.len()])] {
        for same_bar in [true, false] {
            open.retain(|(_, row)| {
                let found = rows.iter().enumerate().position(|(index, candidate)| {
                    !matched[index]
                        && (!same_bar || bar(row) == bar(candidate))
                        && keeps_unknown(row, candidate)
                });
                if let Some(index) = found {
                    matched[index] = true;
                }
                found.is_none()
            });
        }
    }
    match open
        .into_iter()
        .find(|(_, row)| new.iter().any(|updated| bar(row) == bar(updated)))
    {
        Some((index, _)) => Err(SaveError::Metadata(format!(
            "/transport/meterMarkers/{index}"
        ))),
        None => Ok(()),
    }
}

fn contains_opaque(value: &Value, shape: Shape) -> bool {
    match (shape, value) {
        (Shape::Opaque, _) => true,
        (Shape::String, value) => !value.is_string(),
        (Shape::Object(record), Value::Object(fields)) => fields
            .iter()
            .any(|(key, value)| contains_opaque(value, field(record, key))),
        (Shape::Array(record), Value::Array(items)) => items
            .iter()
            .any(|item| contains_opaque(item, Shape::Object(record))),
        (Shape::Leaf, Value::Array(items)) => {
            items.iter().any(|item| item.is_object() || item.is_array())
        }
        (_, Value::Object(_)) | (Shape::Object(_), Value::Array(_)) => true,
        _ => false,
    }
}

struct Pairing<'a> {
    old: &'a [Value],
    new: &'a [Value],
    exact: Vec<Option<usize>>,
    new_matched: Vec<bool>,
}

impl<'a> Pairing<'a> {
    fn new(old: &'a [Value], new: &'a [Value]) -> Self {
        let mut positions: HashMap<String, VecDeque<usize>> = HashMap::new();
        for (index, item) in new.iter().enumerate() {
            positions
                .entry(item.to_string())
                .or_default()
                .push_back(index);
        }
        let mut new_matched = vec![false; new.len()];
        let exact: Vec<_> = old
            .iter()
            .map(|item| {
                let index = positions
                    .get_mut(&item.to_string())
                    .and_then(VecDeque::pop_front)?;
                new_matched[index] = true;
                Some(index)
            })
            .collect();
        Self {
            old,
            new,
            exact,
            new_matched,
        }
    }

    fn match_record(&mut self, record: &str, old_index: usize) -> Option<usize> {
        match record {
            "SceneDto" => return self.match_scene(old_index, "index"),
            "SessionSlotDto" | "SlotTakeLengthDto" | "SlotLandingRuleDto" => {
                return self.match_scene(old_index, "scene");
            }
            _ => {}
        }
        let original = &self.old[old_index];
        if record == "DeviceDto"
            && let Some(updated) = self.new.get(old_index)
            && !self.new_matched[old_index]
            && same_hosted_device_after_edit(original, updated, "builtinKind")
        {
            self.new_matched[old_index] = true;
            return Some(old_index);
        }
        let (strong, weak): (&[&str], &[&str]) = match record {
            "TrackDto" => (&["type", "name", "returnIndex"], &["type", "returnIndex"]),
            "AudioClipDto" => (&["sample", "startBeat"], &["sample"]),
            "MidiClipDto" => (
                &["startBeat", "lengthBeats", "clipSourceId"],
                &["lengthBeats", "clipSourceId"],
            ),
            "NoteDto" => (
                &["pitch", "start", "length", "velocity"],
                &["pitch", "length", "velocity"],
            ),
            "AutomationLaneDto" => (
                &["target", "deviceIndex", "paramIndex", "pluginParamId"],
                &[],
            ),
            "DeviceDto" => (&["builtinKind", "pluginId"], &[]),
            "SectionDto" => (&["start", "name"], &[]),
            "ScriptItemDto" | "AudioTakeDto" | "MidiOutputRoleDto" => (&["id"], &[]),
            "MidiInputRouteDto" => (&["uid"], &[]),
            "CustomDeviceSourceDto" => (&["fingerprint"], &[]),
            "VoiceSampleDto" => (&["voice"], &[]),
            "WavetableDto" => (&["osc"], &[]),
            _ => return None,
        };
        // Piano-roll auto expansion changes length while the clip stays on its beat.
        let resize: &[&str] = if record == "MidiClipDto" && original["startBeat"].is_number() {
            &["startBeat", "clipSourceId"]
        } else {
            &[]
        };
        for keys in [strong, weak, resize] {
            if !keys
                .iter()
                .any(|key| original.get(key).is_some_and(|value| !value.is_null()))
            {
                continue;
            }
            let agrees = |candidate: &Value| {
                keys.iter()
                    .all(|key| original.get(key) == candidate.get(key))
            };
            if self
                .old
                .iter()
                .filter(|value| agrees(value))
                .nth(1)
                .is_some()
            {
                continue;
            }
            let mut candidates = self
                .new
                .iter()
                .enumerate()
                .filter(|(_, value)| agrees(value));
            if let Some((index, _)) = candidates.next()
                && candidates.next().is_none()
                && !self.new_matched[index]
            {
                self.new_matched[index] = true;
                return Some(index);
            }
        }
        None
    }

    fn match_scene(&self, old_index: usize, key: &str) -> Option<usize> {
        let scene_key = |row: &Value| match row.as_object()?.get(key) {
            None | Some(Value::Null) => Some(0),
            Some(scene) => scene.as_u64(),
        };
        let scene = scene_key(&self.old[old_index])?;
        let matches = |row: &&Value| scene_key(row) == Some(scene);
        // Exact matches must count toward ambiguity too.
        if self.old.iter().filter(matches).nth(1).is_some() {
            return None;
        }
        let mut candidates = self.new.iter().enumerate().filter(|(_, row)| matches(row));
        let (index, _) = candidates.next()?;
        (candidates.next().is_none() && !self.new_matched[index]).then_some(index)
    }
}

fn same_rows_after_hosted_edits(before: &Value, after: &Value, record: &str) -> bool {
    let (Some(before), Some(after)) = (before.as_array(), after.as_array()) else {
        return false;
    };
    before.len() == after.len()
        && before.iter().zip(after).all(|(old, new)| {
            old == new
                || match record {
                    "TrackDto" => same_track_after_hosted_edits(old, new),
                    "DeviceDto" => same_hosted_device_after_edit(old, new, "builtinKind"),
                    _ => false,
                }
        })
}

fn same_track_after_hosted_edits(before: &Value, after: &Value) -> bool {
    let (Some(before), Some(after)) = (before.as_object(), after.as_object()) else {
        return false;
    };
    let instrument = (before.get("instrument"), after.get("instrument"));
    let devices = (before.get("devices"), after.get("devices"));
    same_fields_except(before, after, &["instrument", "devices"])
        && (instrument.0 == instrument.1
            || instrument
                .0
                .zip(instrument.1)
                .is_some_and(|(old, new)| same_hosted_device_after_edit(old, new, "kind")))
        && (devices.0 == devices.1
            || devices
                .0
                .zip(devices.1)
                .is_some_and(|(old, new)| same_rows_after_hosted_edits(old, new, "DeviceDto")))
}

fn same_hosted_device_after_edit(before: &Value, after: &Value, kind: &str) -> bool {
    let (Some(before), Some(after)) = (before.as_object(), after.as_object()) else {
        return false;
    };
    if before.get(kind).and_then(Value::as_i64) != Some(-1) {
        return false;
    }
    if same_vst3_after_relink(before, after) || same_vst3_after_relink(after, before) {
        return true;
    }
    let old_preview = before.get("preview");
    let new_preview = after.get("preview");
    let references = [
        old_preview,
        new_preview,
        before.get("state"),
        after.get("state"),
    ];
    before
        .get("pluginId")
        .and_then(Value::as_str)
        .is_some_and(|id| !id.is_empty())
        && old_preview != new_preview
        && [old_preview, new_preview]
            .into_iter()
            .flatten()
            .any(|value| {
                value
                    .as_str()
                    .is_some_and(|reference| !reference.is_empty())
            })
        && references
            .iter()
            .all(|value| matches!(value, None | Some(Value::Null | Value::String(_))))
        && same_fields_except(before, after, &["preview", "state"])
}

fn same_vst3_after_relink(legacy: &Map<String, Value>, linked: &Map<String, Value>) -> bool {
    let Some(saved) = legacy
        .get("pluginId")
        .and_then(Value::as_str)
        .and_then(ndms_project::vst3_identity::LegacyVst3::parse)
    else {
        return false;
    };
    let Some(current) = linked.get("pluginId").and_then(Value::as_str) else {
        return false;
    };
    saved.matches_id(current)
        && (legacy.get("pluginName") == linked.get("pluginName")
            || (legacy.get("pluginName").is_none_or(Value::is_null)
                && linked.get("pluginName").and_then(Value::as_str) == Some(saved.name)))
        && same_fields_except(legacy, linked, &["pluginId", "pluginName"])
}

fn same_fields_except(
    before: &Map<String, Value>,
    after: &Map<String, Value>,
    ignored: &[&str],
) -> bool {
    before
        .iter()
        .all(|(key, value)| ignored.contains(&key.as_str()) || after.get(key) == Some(value))
        && after
            .keys()
            .all(|key| ignored.contains(&key.as_str()) || before.contains_key(key))
}
