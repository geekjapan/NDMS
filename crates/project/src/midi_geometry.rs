// SPDX-License-Identifier: AGPL-3.0-only

use std::sync::{Arc, OnceLock};

use serde_json::{Map, Number, Value};

use crate::ProjectDocument;

#[derive(Clone, Debug, Default)]
struct Grid {
    // Sharing the filled vectors keeps the first read from copying both note arrays.
    geometry: OnceLock<Arc<Vec<MidiNoteGeometry>>>,
    performance: OnceLock<Arc<Vec<NotePerformance>>>,
}

#[derive(Clone, Copy, Debug)]
struct NotePerformance {
    pitch: Option<i64>,
    velocity: Option<f64>,
}

impl NotePerformance {
    fn new(note: &Value) -> Self {
        Self {
            pitch: note["pitch"].as_number().and_then(read_integer_pitch),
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

    fn cached_grid(&self, track: usize, clip: usize) -> Option<&Grid> {
        self.0.get()?.get(track)?.get(clip)
    }

    pub(crate) fn cached(&self, track: usize, clip: usize) -> Option<&[MidiNoteGeometry]> {
        Some(self.cached_grid(track, clip)?.geometry.get()?)
    }

    pub(crate) fn cached_mut(
        &mut self,
        track: usize,
        clip: usize,
    ) -> Option<&mut [MidiNoteGeometry]> {
        let grid = self.0.get_mut()?.get_mut(track)?.get_mut(clip)?;
        Some(Arc::make_mut(grid.geometry.get_mut()?).as_mut_slice())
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
fn compact_note_fields(note: &Map<String, Value>) -> Option<[&Value; 4]> {
    if note.len() != 4 {
        return None;
    }
    let mut fields = note.iter();
    let (length_key, length) = fields.next()?;
    let (pitch_key, pitch) = fields.next()?;
    let (start_key, start) = fields.next()?;
    let (velocity_key, velocity) = fields.next()?;
    (length_key == "length"
        && pitch_key == "pitch"
        && start_key == "start"
        && velocity_key == "velocity")
        .then_some([start, length, pitch, velocity])
}

#[inline]
fn decode_note(note: &Value) -> (MidiNoteGeometry, NotePerformance) {
    let (mut start, mut length, mut pitch, mut velocity) = (None, None, None, None);
    if let Some(note) = note.as_object() {
        if let Some([start_field, length_field, pitch_field, velocity_field]) =
            compact_note_fields(note)
        {
            (start, length, pitch, velocity) = (
                Some(start_field),
                Some(length_field),
                Some(pitch_field),
                Some(velocity_field),
            );
        } else if note.len() <= MAX_LINEAR_NOTE_FIELDS {
            for (key, value) in note {
                match key.as_str() {
                    "start" => start = Some(value),
                    "length" => length = Some(value),
                    "pitch" => pitch = Some(value),
                    "velocity" => velocity = Some(value),
                    _ => {}
                }
            }
        } else {
            start = note.get("start");
            length = note.get("length");
            pitch = note.get("pitch");
            velocity = note.get("velocity");
        }
    }
    let pitch = pitch.and_then(Value::as_number);
    let integer_pitch = pitch.and_then(read_integer_pitch);
    let geometry = MidiNoteGeometry {
        start: MidiNoteGeometry::start(start),
        length: length.and_then(read_beat),
        // A JSON -0 needs the raw spelling to retain its sign in the geometry.
        pitch: match integer_pitch {
            Some(value) if value != 0 => Some(value as f64),
            _ => pitch.and_then(read_number),
        },
    };
    let performance = NotePerformance {
        pitch: integer_pitch,
        velocity: velocity.and_then(read_beat),
    };
    (geometry, performance)
}

#[inline]
fn read_integer_pitch(number: &Number) -> Option<i64> {
    if let [tens, units] = number.as_str().as_bytes() {
        let tens = tens.wrapping_sub(b'0');
        let units = units.wrapping_sub(b'0');
        if tens < 10 && units < 10 {
            return Some(i64::from(tens * 10 + units));
        }
    }
    number.as_i64()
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
    let (mut magnitude, mut divisor) = (0_i64, 1_i64);
    let mut fractional = false;
    for (index, &byte) in digits.iter().enumerate() {
        let digit = byte.wrapping_sub(b'0');
        if digit < 10 {
            magnitude = magnitude * 10 + i64::from(digit);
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
        if let Some(geometry) = self.midi_geometry.cached(track, clip) {
            return Some(geometry);
        }
        let notes = self.manifest()["tracks"][track]["midiClips"][clip]["notes"].as_array()?;
        let grid = self.midi_geometry.grid(self.manifest(), track, clip)?;
        Some(
            grid.geometry
                .get_or_init(|| Arc::new(notes.iter().map(MidiNoteGeometry::new).collect())),
        )
    }

    /// Read the cached numeric fields in the same order as the raw arrangement clip.
    pub fn arrangement_midi_note_values(
        &self,
        track: usize,
        clip: usize,
    ) -> Option<impl ExactSizeIterator<Item = MidiNoteValues> + '_> {
        let grid = match self.midi_geometry.cached_grid(track, clip) {
            Some(grid) if grid.geometry.get().is_some() => grid,
            _ => {
                let notes =
                    self.manifest()["tracks"][track]["midiClips"][clip]["notes"].as_array()?;
                let grid = self.midi_geometry.grid(self.manifest(), track, clip)?;
                grid.geometry.get_or_init(|| {
                    let mut performance = Vec::with_capacity(notes.len());
                    let geometry = notes
                        .iter()
                        .map(|note| {
                            let (row, values) = decode_note(note);
                            performance.push(values);
                            row
                        })
                        .collect();
                    grid.performance.get_or_init(|| Arc::new(performance));
                    Arc::new(geometry)
                });
                grid
            }
        };
        let geometry = grid.geometry.get()?;
        let performance = grid.performance.get_or_init(|| {
            self.manifest.with_structure(|raw| {
                Arc::new(
                    raw["tracks"][track]["midiClips"][clip]["notes"]
                        .as_array()
                        .expect("the geometry cache has the same clip shape as the manifest")
                        .iter()
                        .map(NotePerformance::new)
                        .collect(),
                )
            })
        });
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
    fn numeric_view_matches_raw_fields_across_cache_orders() {
        let notes: Value = serde_json::from_str(
            r#"[{"pitch":9007199254740993,"start":-0.000,"length":1e-500,"velocity":1e309},
                {"pitch":-0,"start":0.0,"length":0.5,"velocity":1},
                {"pitch":-0.0,"start":null,"length":"bad","velocity":-0.0},
                {"pitch":-1,"velocity":0.50000},
                {"pitch":9223372036854775808,"start":1e309,"length":1.234567890123456789,
                 "velocity":1e-500,"a":1,"b":2,"c":3,"d":4,"e":5},
                {"pitch":-9223372036854775808,"start":-0,"length":1e2,"velocity":-1e-500},
                {"pitch":12,"start":0.125,"lengtx":10,"velocity":0.99},
                {"pitcH":13,"start":0.25,"length":0.3,"velocity":0.98},
                {"pitch":14,"starT":1.2,"length":0.6,"velocity":0.97},
                {"pitch":15,"start":0.5,"length":0.9,"velocitY":0.96},
                {"pitch":99,"start":0.5,"length":0.9,"velocity":0.96},
                {"pitch":100,"start":0.5,"length":0.9,"velocity":0.96},
                {"pitch":9,"start":0.5,"length":0.9,"velocity":0.96},
                {"pitch":9e0,"start":0.5,"length":0.9,"velocity":0.96},
                {}, ["opaque"], null, 2026]"#,
        )
        .unwrap();
        let document = ProjectDocument::new();
        let mut manifest = document.manifest().clone();
        manifest["tracks"] =
            serde_json::json!([{"type":1,"midiClips":[{"lengthBeats":4,"notes":notes}]}]);
        let document = document.with_manifest(manifest).unwrap();

        for geometry_first in [false, true] {
            let mut document = document.clone();
            let moved = geometry_first.then(|| {
                document.arrangement_midi_notes(0, 0).unwrap();
                document.move_note_starts(0, 0, vec![(0, 2.0)]).unwrap()
            });
            let values = document.arrangement_midi_note_values(0, 0).unwrap();
            assert_eq!(values.len(), notes.as_array().unwrap().len());
            let geometry = document.arrangement_midi_notes(0, 0).unwrap();
            for (index, (row, values)) in notes.as_array().unwrap().iter().zip(values).enumerate() {
                let start = if index == 0 && geometry_first {
                    Some(2.0)
                } else {
                    row.get("start").map_or(Some(0.0), Value::as_f64)
                };
                assert_eq!(values.start.map(f64::to_bits), start.map(f64::to_bits));
                assert_eq!(
                    values.length.map(f64::to_bits),
                    row["length"].as_f64().map(f64::to_bits)
                );
                assert_eq!(values.pitch, row["pitch"].as_i64());
                assert_eq!(
                    values.velocity.map(f64::to_bits),
                    row["velocity"].as_f64().map(f64::to_bits)
                );
                assert_eq!(
                    geometry[index].pitch.map(f64::to_bits),
                    row["pitch"].as_f64().map(f64::to_bits)
                );
            }
            if let Some(mut inverse) = moved {
                document.exchange_note_starts(&mut inverse).unwrap();
            }
            assert_eq!(
                document.manifest()["tracks"][0]["midiClips"][0]["notes"],
                notes
            );
        }
    }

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
