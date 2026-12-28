// SPDX-License-Identifier: AGPL-3.0-only

use std::collections::{HashMap, VecDeque};
use std::path::Path;

use serde_json::Value;

use crate::SaveError;

mod schema;
use schema::{Shape, field};

pub(crate) fn validate(
    before: &Value,
    after: &Value,
    bundle: &Path,
    managed_pattern: bool,
    managed_midi_map: bool,
    managed_freeze: bool,
) -> Result<(), SaveError> {
    preserve(before, after, Shape::Object("ProjectDocument"), "")?;
    let sidecar = [
        "controlleroverrides.json",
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
            && (!managed_freeze || *name != ndms_project::FREEZE_LINKS_SIDECAR)
            && bundle.join(name).exists()
    });
    if let Some(sidecar) = sidecar
        && let (Some(old), Some(new)) = (before["tracks"].as_array(), after["tracks"].as_array())
        && old != new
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

fn preserve(before: &Value, after: &Value, shape: Shape, path: &str) -> Result<(), SaveError> {
    if before == after || !contains_opaque(before, shape) {
        return Ok(());
    }
    match shape {
        Shape::Object(record) if before.is_object() && after.is_object() => {
            for (key, value) in before.as_object().expect("object") {
                let shape = field(record, key);
                let path = format!("{path}/{key}");
                match after.get(key) {
                    Some(updated) => preserve(value, updated, shape, &path)?,
                    None if contains_opaque(value, shape) => return Err(SaveError::Metadata(path)),
                    None => {}
                }
            }
        }
        Shape::Array(record) if before.is_array() && after.is_array() => {
            let old = before.as_array().expect("array");
            let new = after.as_array().expect("array");
            let mut pairing = Pairing::new(old, new);
            for (index, value) in old.iter().enumerate() {
                if pairing.exact[index].is_none() && contains_opaque(value, Shape::Object(record)) {
                    let path = format!("{path}/{index}");
                    let matched = pairing
                        .match_record(record, index)
                        .ok_or_else(|| SaveError::Metadata(path.clone()))?;
                    preserve(value, &new[matched], Shape::Object(record), &path)?;
                }
            }
        }
        _ => return Err(SaveError::Metadata(path.to_owned())),
    }
    Ok(())
}

fn contains_opaque(value: &Value, shape: Shape) -> bool {
    match (shape, value) {
        (Shape::Opaque, _) => true,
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
        for keys in [strong, weak] {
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
