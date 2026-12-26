// SPDX-License-Identifier: AGPL-3.0-only

use std::sync::{Arc, OnceLock};

use serde_json::Value;

use crate::ProjectDocument;

type Grid = OnceLock<Arc<[MidiNoteGeometry]>>;

// Scan compact note rows without repeating key comparisons. Wide extension
// rows use indexed lookup so the work does not grow with every extra field.
pub(crate) const MAX_LINEAR_NOTE_FIELDS: usize = 8;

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
        let Some(note) = note.as_object() else {
            return (Some(0.), None);
        };
        let (start, length) = if note.len() <= MAX_LINEAR_NOTE_FIELDS {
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
        };
        (Self::start(start), length.and_then(read_beat))
    }
}

#[inline]
fn read_beat(value: &Value) -> Option<f64> {
    let Value::Number(number) = value else {
        return None;
    };
    short_decimal(number.as_str().as_bytes()).or_else(|| number.as_f64())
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
