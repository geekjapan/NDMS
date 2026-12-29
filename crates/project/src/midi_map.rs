// SPDX-License-Identifier: AGPL-3.0-only
// Sidecar data follows Nota MidiLearnService.cs at ea4778c2.
// Copyright (c) 2026 Nota DAW Team and contributors.

use std::io::Read;
use std::path::Path;
use std::sync::Arc;

use serde_json::Value;

use crate::paths::{SearchRoot, is_missing};

pub const CONTROLLER_OVERRIDES_SIDECAR: &str = "controlleroverrides.json";
pub const MIDI_MAP_SIDECAR: &str = "midimap.json";
const MAX_MIDI_MAP_BYTES: u64 = 1024 * 1024;

/// Persisted MidiTargetKind and MidiLearnService.TrackScoped at ea4778c2.
/// A phone scope follows its track even when the target itself is global.
pub fn midi_track_fields(row: &Value) -> Option<&'static [&'static str]> {
    match row["Kind"].as_u64()? {
        0..=6 | 11..=15 | 20..=25 | 27..=29 => Some(&["TrackIndex", "ScopeTrackIndex"]),
        7..=10 | 16..=19 | 26 | 30 => Some(&["ScopeTrackIndex"]),
        _ => None,
    }
}

fn read(bundle: &SearchRoot, name: &str) -> Option<Arc<Value>> {
    let path = match bundle.resolve(Path::new(name)) {
        Ok(path) => path,
        Err(error) if is_missing(&error) => return None,
        Err(_) => return Some(Arc::new(Value::Null)),
    };
    let loaded = || {
        let mut bytes = Vec::new();
        crate::paths::open_sidecar(&path)
            .ok()?
            .take(MAX_MIDI_MAP_BYTES + 1)
            .read_to_end(&mut bytes)
            .ok()?;
        if bytes.len() as u64 > MAX_MIDI_MAP_BYTES {
            return None;
        }
        crate::json::parse(&bytes).ok()
    };
    Some(Arc::new(loaded().unwrap_or(Value::Null)))
}

#[derive(Clone, Debug, Default)]
pub(crate) struct MidiMap {
    source: Option<Arc<Value>>,
    pub(crate) current: Option<Arc<Value>>,
    pub(crate) unverified_layout: bool,
}

impl MidiMap {
    pub(crate) fn open(bundle: &SearchRoot, name: &str) -> Self {
        let source = read(bundle, name);
        Self {
            current: source.clone(),
            source,
            unverified_layout: false,
        }
    }
}

impl crate::ProjectDocument {
    /// The launch bindings belong to midimap.json, never to the project manifest.
    pub fn midi_map_rows(&self) -> &[Value] {
        self.midi_map
            .current
            .as_deref()
            .and_then(Value::as_array)
            .map_or(&[], Vec::as_slice)
    }

    pub fn edit_midi_map(&mut self) -> Option<&mut Vec<Value>> {
        if self.midi_map.unverified_layout {
            return None;
        }
        Arc::make_mut(
            self.midi_map
                .current
                .get_or_insert_with(|| Arc::new(Value::Array(Vec::new()))),
        )
        .as_array_mut()
    }

    /// History keeps the edited rows but adopts the source snapshot of the saved copy.
    pub fn rebase_midi_map(&mut self, history: &Self) {
        self.midi_map.current = history.midi_map.current.clone();
        self.midi_map.unverified_layout = history.midi_map.unverified_layout;
        self.controller_overrides.current = history.controller_overrides.current.clone();
        self.controller_overrides.unverified_layout =
            history.controller_overrides.unverified_layout;
    }

    pub fn midi_map_update(&self) -> Option<&Value> {
        // Undoing the first binding can restore an absent map over a saved, non-empty one.
        static EMPTY: Value = Value::Array(Vec::new());
        (self.midi_map.source != self.midi_map.current)
            .then(|| self.midi_map.current.as_deref().unwrap_or(&EMPTY))
    }

    pub fn midi_map_matches_source(&self, staged: &Self) -> bool {
        self.midi_map.source == staged.midi_map.source
            && (self.midi_map.source.is_none() || self.source_digest == staged.source_digest)
    }

    pub fn midi_map_tracks_managed(&self) -> bool {
        !self.midi_map.unverified_layout
            && self
                .midi_map
                .source
                .as_deref()
                .and_then(Value::as_array)
                .is_some_and(|rows| rows.iter().all(|row| midi_track_fields(row).is_some()))
    }
}

// ControllerOverrides.cs stores targets by position in a separate, versioned object.
// Keep the original JSON so a track move also preserves fields added by other editors.
fn supported(file: &Value) -> bool {
    file.is_object()
        && file.get("format").is_none_or(|v| v == 1)
        && file.get("global").is_none_or(Value::is_boolean)
        && ["pin", "unbind"].iter().all(|key| {
            file.get(key).is_none_or(|rows| {
                rows.as_array().is_some_and(|rows| {
                    rows.iter().all(|row| {
                        let target = if *key == "pin" { &row["target"] } else { row };
                        target["kind"].is_i64() && target.get("track").is_none_or(Value::is_i64)
                    })
                })
            })
        })
}

impl crate::ProjectDocument {
    pub fn controller_overrides(&self) -> Option<&Value> {
        let overrides = &self.controller_overrides;
        overrides
            .current
            .as_deref()
            .filter(|file| !overrides.unverified_layout && supported(file))
    }

    pub fn edit_controller_overrides(&mut self) -> Option<&mut Value> {
        let overrides = &mut self.controller_overrides;
        if overrides.unverified_layout
            || overrides.current.as_deref().is_some_and(|v| !supported(v))
        {
            return None;
        }
        Some(Arc::make_mut(overrides.current.get_or_insert_with(|| {
            Arc::new(serde_json::json!({
                "format":1, "global":true, "pin":[], "unbind":[]
            }))
        })))
    }

    pub fn prune_empty_controller_overrides(&mut self) {
        if let Some(fields) = self.controller_overrides().and_then(Value::as_object)
            && fields
                .keys()
                .all(|k| matches!(k.as_str(), "format" | "global" | "pin" | "unbind"))
            && ["pin", "unbind"].iter().all(|key| {
                fields
                    .get(*key)
                    .is_none_or(|v| v.as_array().is_some_and(Vec::is_empty))
            })
        {
            self.controller_overrides.current = None;
        }
    }

    pub fn controller_overrides_changed(&self) -> bool {
        self.controller_overrides.source != self.controller_overrides.current
    }

    pub fn controller_overrides_managed(&self) -> bool {
        let overrides = &self.controller_overrides;
        !overrides.unverified_layout && overrides.source.as_deref().is_some_and(supported)
    }

    pub fn controller_overrides_match_source(&self, staged: &Self) -> bool {
        self.controller_overrides.source == staged.controller_overrides.source
            && (self.controller_overrides.source.is_none()
                || self.source_digest == staged.source_digest)
    }

    pub fn same_controller_overrides(&self, other: &Self) -> bool {
        self.controller_overrides.current == other.controller_overrides.current
    }
}
