// SPDX-License-Identifier: AGPL-3.0-only

use std::sync::{Arc, OnceLock};

use serde_json::{Number, Value};

use crate::ProjectDocument;

#[derive(Clone, Debug, Default)]
struct Grid {
    geometry: OnceLock<Arc<[MidiNoteGeometry]>>,
    performance: OnceLock<Arc<[NotePerformance]>>,
}

#[derive(Clone, Copy, Debug)]
struct NotePerformance {
    pitch: Option<i64>,
    velocity: Option<f64>,
}

impl NotePerformance {
    fn new(note: &Value) -> Self {
        Self {
            pitch: note["pitch"].as_i64(),
            velocity: read_beat(&note["velocity"]),
        }
    }

    fn with_timing(self, start: Option<f64>, length: Option<f64>) -> MidiNoteValues {
        MidiNoteValues {
            pitch: self.pitch,
            start,
            length,
            velocity: self.velocity,
        }
    }
}

// Scan compact note rows without repeating key comparisons. Wide extension
// rows use indexed lookup so the work does not grow with every extra field.
pub(crate) const MAX_LINEAR_NOTE_FIELDS: usize = 8;

#[derive(Clone, Debug, Default)]
pub(crate) struct MidiGeometry(OnceLock<Vec<Vec<Grid>>>);

impl MidiGeometry {
    fn grid(&self, manifest: &Value, track: usize, clip: usize) -> Option<&Grid> {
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
                        .map(|_| Grid::default())
                        .collect()
                })
                .collect()
        });
        index.get(track)?.get(clip)
    }

    pub(crate) fn cached(&self, track: usize, clip: usize) -> Option<&[MidiNoteGeometry]> {
        Some(self.0.get()?.get(track)?.get(clip)?.geometry.get()?)
    }

    pub(crate) fn cached_mut(
        &mut self,
        track: usize,
        clip: usize,
    ) -> Option<&mut [MidiNoteGeometry]> {
        let grid = self.0.get_mut()?.get_mut(track)?.get_mut(clip)?;
        Some(Arc::make_mut(grid.geometry.get_mut()?))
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
        let (start, length) = Self::start_and_length(note);
        Self {
            start,
            length,
            pitch: read_beat(&note["pitch"]),
        }
    }

    #[inline]
    pub(crate) fn start(value: Option<&Value>) -> Option<f64> {
        value.map_or(Some(0.), read_beat)
    }

    /// Decode note coordinates with the same semantics as JSON numeric access.
    /// An absent start defaults to zero, while a malformed coordinate remains absent.
    #[inline]
    pub fn start_and_length(note: &Value) -> (Option<f64>, Option<f64>) {
        let (start, length) = timing_fields(note);
        (Self::start(start), length.and_then(read_beat))
    }
}

/// Decode a batch of raw note spans, reusing the exact length of adjacent equal notes.
#[derive(Default)]
pub struct NoteSpanReader<'a> {
    length: Option<(&'a Number, f64)>,
}

impl<'a> NoteSpanReader<'a> {
    #[inline]
    pub fn read(&mut self, note: &'a Value) -> (Option<f64>, Option<f64>) {
        let (start, length) = timing_fields(note);
        let length = length.and_then(Value::as_number).and_then(|raw| {
            if let Some((previous, decoded)) = self.length
                && previous == raw
            {
                return Some(decoded);
            }
            let decoded = read_number(raw)?;
            self.length = Some((raw, decoded));
            Some(decoded)
        });
        (MidiNoteGeometry::start(start), length)
    }
}

#[inline]
fn timing_fields(note: &Value) -> (Option<&Value>, Option<&Value>) {
    let Some(note) = note.as_object() else {
        return (None, None);
    };
    if note.len() <= MAX_LINEAR_NOTE_FIELDS {
        let mut start = None;
        let mut length = None;
        for (key, value) in note {
            match key.as_str() {
                "length" => length = Some(value),
                "start" => start = Some(value),
                _ => {}
            }
            if start.is_some() && length.is_some() {
                break;
            }
        }
        (start, length)
    } else {
        (note.get("start"), note.get("length"))
    }
}

#[inline]
fn read_number(number: &Number) -> Option<f64> {
    short_decimal(number.as_str().as_bytes()).or_else(|| number.as_f64())
}

#[inline]
fn read_beat(value: &Value) -> Option<f64> {
    let Value::Number(number) = value else {
        return None;
    };
    read_number(number)
}

#[inline]
fn short_decimal(bytes: &[u8]) -> Option<f64> {
    // At most 15 digits means both the significand and the power of ten below
    // are exactly representable; IEEE division gives the correctly rounded f64.
    if bytes.len() > 15 {
        return None;
    }
    let (digits, negative) = bytes
        .strip_prefix(b"-")
        .map_or((bytes, false), |n| (n, true));
    if digits.is_empty() {
        return None;
    }
    let (mut magnitude, mut divisor) = (0_u64, 1_u64);
    let mut fractional = false;
    for (index, &byte) in digits.iter().enumerate() {
        let digit = byte.wrapping_sub(b'0');
        if digit < 10 {
            magnitude = magnitude * 10 + u64::from(digit);
            if fractional {
                divisor *= 10;
            }
        } else if byte == b'.' && !fractional && index > 0 && index + 1 < digits.len() {
            fractional = true;
        } else {
            return None;
        }
    }
    let value = magnitude as f64 / divisor as f64;
    Some(if negative { -value } else { value })
}

/// Read-only numeric fields used by arrangement note editors and exports.
#[derive(Clone, Copy, Debug)]
pub struct MidiNoteValues {
    pub pitch: Option<i64>,
    pub start: Option<f64>,
    pub length: Option<f64>,
    pub velocity: Option<f64>,
}

impl MidiNoteValues {
    /// Decode a raw row. Missing starts default to zero; malformed fields remain absent.
    pub fn from_manifest_note(note: &Value) -> Self {
        let (start, length) = MidiNoteGeometry::start_and_length(note);
        NotePerformance::new(note).with_timing(start, length)
    }
}

impl ProjectDocument {
    /// Get the borrowed note geometry of a stable arrangement clip.
    pub fn arrangement_midi_notes(&self, track: usize, clip: usize) -> Option<&[MidiNoteGeometry]> {
        let notes = self.manifest["tracks"][track]["midiClips"][clip]["notes"].as_array()?;
        let grid = self.midi_geometry.grid(self.manifest(), track, clip)?;
        Some(
            grid.geometry
                .get_or_init(|| notes.iter().map(MidiNoteGeometry::new).collect()),
        )
    }

    /// Read the cached numeric fields in the same order as the raw arrangement clip.
    pub fn arrangement_midi_note_values(
        &self,
        track: usize,
        clip: usize,
    ) -> Option<impl ExactSizeIterator<Item = MidiNoteValues> + '_> {
        let notes = self.manifest["tracks"][track]["midiClips"][clip]["notes"].as_array()?;
        let geometry = self.arrangement_midi_notes(track, clip)?;
        let grid = self.midi_geometry.grid(self.manifest(), track, clip)?;
        let performance = grid
            .performance
            .get_or_init(|| notes.iter().map(NotePerformance::new).collect());
        Some(
            geometry
                .iter()
                .zip(performance.iter())
                .map(|(row, performance)| performance.with_timing(row.start, row.length)),
        )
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn exact_decimal_geometry_matches_raw_json() {
        let check = |token: &str| {
            let raw: Value = serde_json::from_str(token).unwrap();
            assert_eq!(
                read_beat(&raw).map(f64::to_bits),
                raw.as_f64().map(f64::to_bits),
                "{token}"
            );
        };
        for token in [
            "0",
            "-0.0",
            "-0.0000001",
            "0.1",
            "-0.1",
            "456789000.12345",
            "123456789012345",
            "9007199254740993",
            "1.000000000000000000000001",
            "9.99999999999e28",
            "1e-500",
            "1e309",
            "2.2250738585072014e-308",
        ] {
            check(token);
        }
        let mut seed = 1_u64;
        for digits in 1..=13 {
            let scale = 10_u64.pow(digits);
            for _ in 0..64 {
                seed = seed.wrapping_mul(6364136223846793005).wrapping_add(1);
                check(&format!(
                    "{}.{:0width$}",
                    seed % 10,
                    (seed >> 16) % scale,
                    width = digits as usize
                ));
            }
        }
    }
}
