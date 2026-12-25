// SPDX-License-Identifier: AGPL-3.0-only

use std::sync::{Arc, OnceLock};

use serde_json::Value;

use crate::ProjectDocument;

type Grid = OnceLock<Arc<[MidiNoteGeometry]>>;

#[derive(Clone, Debug, Default)]
pub(crate) struct MidiGeometry(OnceLock<Vec<Vec<Grid>>>);

impl MidiGeometry {
    fn get<'a>(
        &'a self,
        manifest: &Value,
        track: usize,
        clip: usize,
    ) -> Option<&'a [MidiNoteGeometry]> {
        let index = self.0.get_or_init(|| {
            manifest["tracks"]
                .as_array()
                .into_iter()
                .flatten()
                .map(|track| {
                    track["midiClips"]
                        .as_array()
                        .into_iter()
                        .flatten()
                        .map(|_| Grid::new())
                        .collect()
                })
                .collect()
        });
        let notes = manifest["tracks"][track]["midiClips"][clip]["notes"].as_array()?;
        Some(
            index
                .get(track)?
                .get(clip)?
                .get_or_init(|| notes.iter().map(MidiNoteGeometry::new).collect()),
        )
    }

    pub(crate) fn cached(&self, track: usize, clip: usize) -> Option<&[MidiNoteGeometry]> {
        Some(self.0.get()?.get(track)?.get(clip)?.get()?)
    }

    pub(crate) fn cached_mut(
        &mut self,
        track: usize,
        clip: usize,
    ) -> Option<&mut [MidiNoteGeometry]> {
        let grid = self.0.get_mut()?.get_mut(track)?.get_mut(clip)?.get_mut()?;
        Some(Arc::make_mut(grid))
    }
}

/// Read-only geometry of an arrangement MIDI note, in the document's note order.
/// An absent start has the project default of zero; malformed coordinates are absent.
#[derive(Clone, Copy, Debug)]
pub struct MidiNoteGeometry {
    pub start: Option<f64>,
    pub length: Option<f64>,
    pub pitch: Option<f64>,
}

impl MidiNoteGeometry {
    fn new(note: &Value) -> Self {
        Self {
            start: Self::start(note.get("start")),
            length: note["length"].as_f64(),
            pitch: note["pitch"].as_f64(),
        }
    }

    pub(crate) fn start(value: Option<&Value>) -> Option<f64> {
        value.map_or(Some(0.), Value::as_f64)
    }
}

impl ProjectDocument {
    /// Get the borrowed note geometry of a stable arrangement clip.
    pub fn arrangement_midi_notes(&self, track: usize, clip: usize) -> Option<&[MidiNoteGeometry]> {
        self.midi_geometry.get(self.manifest(), track, clip)
    }

    /// Reuse geometry previously requested by a typed reader without decoding a clip.
    pub fn cached_arrangement_midi_notes(
        &self,
        track: usize,
        clip: usize,
    ) -> Option<&[MidiNoteGeometry]> {
        self.midi_geometry.cached(track, clip)
    }
}
