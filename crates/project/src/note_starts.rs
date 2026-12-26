// SPDX-License-Identifier: AGPL-3.0-only

use std::sync::{Arc, Weak};

use serde_json::{Map, Value};

use crate::midi_geometry::MAX_LINEAR_NOTE_FIELDS;
use crate::{MidiNoteGeometry, ProjectDocument, ProjectError, projection};

/// The exact previous representation, including a missing field or an explicit null.
#[derive(Clone, Debug)]
pub struct NoteStartValue(Option<Value>);

impl NoteStartValue {
    pub fn matches(&self, current: Option<&Value>) -> bool {
        self.0.as_ref() == current
    }
}

/// An inverse edit for one clip. Exchanging it also captures the inverse.
#[derive(Clone, Debug)]
pub struct NoteStarts {
    track: usize,
    clip: usize,
    values: Vec<(usize, NoteStartValue)>,
    // Numeric preimages in the same order as values, when geometry was already cached.
    cached_starts: Option<Vec<Option<f64>>>,
    warnings: Option<WarningExchange>,
    manifests: Option<ManifestExchange>,
}

#[derive(Clone, Debug)]
struct ManifestExchange {
    expected: Weak<Value>,
    saved: Weak<Value>,
}

#[derive(Clone, Debug)]
struct WarningExchange {
    expected: Arc<[String]>,
    saved: Arc<[String]>,
}

impl NoteStarts {
    pub fn from_preimages(track: usize, clip: usize, values: Vec<(usize, NoteStartValue)>) -> Self {
        Self {
            track,
            clip,
            values,
            cached_starts: None,
            warnings: None,
            manifests: None,
        }
    }

    pub fn clip_position(&self) -> (usize, usize) {
        (self.track, self.clip)
    }

    pub fn preimages(&self) -> &[(usize, NoteStartValue)] {
        &self.values
    }
}

impl ProjectDocument {
    /// Move note starts in one arrangement clip and return an inverse edit.
    /// Positions must be strictly increasing and starts finite and nonnegative.
    pub fn move_note_starts(
        &mut self,
        track: usize,
        clip: usize,
        starts: Vec<(usize, f64)>,
    ) -> Result<NoteStarts, ProjectError> {
        let notes = note_rows(&self.manifest, track, clip)?;
        let mut previous_index = None;
        for &(index, start) in &starts {
            if !start.is_finite()
                || start < 0.
                || previous_index.is_some_and(|previous| previous >= index)
                || !notes.get(index).is_some_and(Value::is_object)
            {
                return Err(invalid());
            }
            previous_index = Some(index);
        }
        let warnings = self.note_warnings(None)?;
        let previous = self.retained_manifest();
        let notes = self.note_rows_mut(track, clip);
        let values = starts
            .iter()
            .map(|&(index, start)| {
                let next = Value::from(start);
                let note = notes[index].as_object_mut().expect("patch already checked");
                let old = match start_field_mut(note) {
                    Some(start) => Some(std::mem::replace(start, next)),
                    None => note.insert("start".into(), next),
                };
                (index, NoteStartValue(old))
            })
            .collect();
        let mut patch = NoteStarts::from_preimages(track, clip, values);
        if let Some(geometry) = self.midi_geometry.cached_mut(track, clip) {
            patch.cached_starts = Some(
                starts
                    .into_iter()
                    .map(|(index, start)| geometry[index].start.replace(start))
                    .collect(),
            );
        }
        self.finish_note_exchange(&mut patch, previous, warnings);
        Ok(patch)
    }

    /// Exchange a previously captured inverse with the current note starts.
    pub fn exchange_note_starts(&mut self, patch: &mut NoteStarts) -> Result<(), ProjectError> {
        let (track, clip) = patch.clip_position();
        let notes = note_rows(&self.manifest, track, clip)?;
        if !patch.values.windows(2).all(|pair| pair[0].0 < pair[1].0)
            || !patch
                .values
                .iter()
                .all(|(index, _)| notes.get(*index).is_some_and(Value::is_object))
        {
            return Err(invalid());
        }
        let warnings = self.note_warnings(patch.warnings.as_ref())?;

        if let Some(geometry) = self.midi_geometry.cached_mut(track, clip) {
            if let Some(starts) = &mut patch.cached_starts {
                for ((index, _), start) in patch.values.iter().zip(starts) {
                    std::mem::swap(&mut geometry[*index].start, start);
                }
            } else {
                for (index, value) in &patch.values {
                    geometry[*index].start = MidiNoteGeometry::start(value.0.as_ref());
                }
            }
        } else {
            patch.cached_starts = None;
        }

        let retained = patch.manifests.as_ref().and_then(|exchange| {
            std::ptr::eq(exchange.expected.as_ptr(), Arc::as_ptr(&self.manifest))
                .then(|| exchange.saved.upgrade())
                .flatten()
        });
        let previous = self.retained_manifest();
        if let Some(retained) = retained {
            // The inverse already exists in another live snapshot. Keep the
            // exact current values for Redo without copying either whole tree.
            for (index, value) in &mut patch.values {
                value.0 = notes[*index].get("start").cloned();
            }
            self.manifest = retained;
        } else {
            swap(self.note_rows_mut(track, clip), &mut patch.values);
        }
        self.finish_note_exchange(patch, previous, warnings);
        Ok(())
    }

    fn note_rows_mut(&mut self, track: usize, clip: usize) -> &mut [Value] {
        Arc::make_mut(&mut self.manifest)
            .get_mut("tracks")
            .and_then(|tracks| tracks.get_mut(track))
            .and_then(|track| track.get_mut("midiClips"))
            .and_then(|clips| clips.get_mut(clip))
            .and_then(|clip| clip.get_mut("notes"))
            .and_then(Value::as_array_mut)
            .expect("the note edit preserves the clip shape")
    }

    fn note_warnings(
        &self,
        exchange: Option<&WarningExchange>,
    ) -> Result<Arc<[String]>, ProjectError> {
        if let Some(exchange) = exchange
            && Arc::ptr_eq(&self.warnings, &exchange.expected)
        {
            return Ok(exchange.saved.clone());
        }
        // Arrangement note starts are outside the diagnostic schema.
        // Check all actual referenced files before changing the raw document.
        let mut warnings = self.import_warnings.clone();
        warnings.extend(projection::inspect(self)?);
        Ok(warnings.into())
    }

    fn retained_manifest(&self) -> Option<Weak<Value>> {
        (Arc::strong_count(&self.manifest) > 1).then(|| Arc::downgrade(&self.manifest))
    }

    fn finish_note_exchange(
        &mut self,
        patch: &mut NoteStarts,
        previous: Option<Weak<Value>>,
        warnings: Arc<[String]>,
    ) {
        patch.manifests = previous.map(|saved| ManifestExchange {
            expected: Arc::downgrade(&self.manifest),
            saved,
        });
        let previous_warnings = std::mem::replace(&mut self.warnings, warnings);
        patch.warnings = Some(WarningExchange {
            expected: self.warnings.clone(),
            saved: previous_warnings,
        });
    }
}

fn note_rows(manifest: &Value, track: usize, clip: usize) -> Result<&[Value], ProjectError> {
    manifest["tracks"][track]["midiClips"][clip]["notes"]
        .as_array()
        .map(Vec::as_slice)
        .ok_or_else(invalid)
}

fn invalid() -> ProjectError {
    ProjectError::InvalidManifest("invalid note start patch".into())
}

fn swap(notes: &mut [Value], values: &mut [(usize, NoteStartValue)]) {
    for (index, NoteStartValue(value)) in values {
        let note = notes[*index]
            .as_object_mut()
            .expect("patch already checked");
        if let Some(start) = start_field_mut(note) {
            if let Some(next) = value {
                std::mem::swap(start, next);
            } else {
                *value = note.remove("start");
            }
        } else if let Some(next) = value.take() {
            note.insert("start".into(), next);
        }
    }
}

#[inline]
fn start_field_mut(note: &mut Map<String, Value>) -> Option<&mut Value> {
    if note.len() <= MAX_LINEAR_NOTE_FIELDS {
        // Core note keys such as length and pitch precede start.
        note.iter_mut()
            .rev()
            .find_map(|(key, value)| (key == "start").then_some(value))
    } else {
        note.get_mut("start")
    }
}
