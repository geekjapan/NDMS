// SPDX-License-Identifier: AGPL-3.0-only
// Sidecar data follows Nota MidiLearnService.cs at ea4778c2.
// Copyright (c) 2026 Nota DAW Team and contributors.

use std::fs::File;
use std::io::Read;
use std::path::Path;
use std::sync::Arc;

use serde_json::Value;

use crate::paths::{SearchRoot, is_missing};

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

fn read(bundle: &SearchRoot) -> Option<Arc<Value>> {
    let path = match bundle.resolve(Path::new(MIDI_MAP_SIDECAR)) {
        Ok(path) => path,
        Err(error) if is_missing(&error) => return None,
        Err(_) => return Some(Arc::new(Value::Null)),
    };
    let loaded = || {
        let mut bytes = Vec::new();
        File::open(path)
            .ok()?
            .take(MAX_MIDI_MAP_BYTES + 1)
            .read_to_end(&mut bytes)
            .ok()?;
        if bytes.len() as u64 > MAX_MIDI_MAP_BYTES {
            return None;
        }
        crate::json::parse(&bytes).ok().filter(Value::is_array)
    };
    Some(Arc::new(loaded().unwrap_or(Value::Null)))
}

#[derive(Clone, Debug, Default)]
pub(crate) struct MidiMap {
    source: Option<Arc<Value>>,
    current: Option<Arc<Value>>,
    pub(crate) unverified_layout: bool,
}

impl MidiMap {
    pub(crate) fn open(bundle: &SearchRoot) -> Self {
        let source = read(bundle);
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
