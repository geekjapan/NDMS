// SPDX-License-Identifier: AGPL-3.0-only

use std::sync::{Arc, Weak};

use serde_json::Value;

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
        let values = starts
            .into_iter()
            .map(|(index, start)| {
                if !start.is_finite() || start < 0. {
                    return Err(invalid());
                }
                Ok((index, NoteStartValue(Some(Value::from(start)))))
            })
            .collect::<Result<_, _>>()?;
        let mut patch = NoteStarts::from_preimages(track, clip, values);
        self.exchange_note_starts(&mut patch)?;
        Ok(patch)
    }

    /// Exchange a previously captured inverse with the current note starts.
    pub fn exchange_note_starts(&mut self, patch: &mut NoteStarts) -> Result<(), ProjectError> {
        let (track, clip) = patch.clip_position();
        let notes = self.manifest["tracks"][track]["midiClips"][clip]["notes"]
            .as_array()
            .ok_or_else(invalid)?;
        if !patch.values.windows(2).all(|pair| pair[0].0 < pair[1].0)
            || !patch
                .values
                .iter()
                .all(|(index, _)| notes.get(*index).is_some_and(Value::is_object))
        {
            return Err(invalid());
        }
        let warnings = if let Some(exchange) = &patch.warnings
            && Arc::ptr_eq(&self.warnings, &exchange.expected)
        {
            exchange.saved.clone()
        } else {
            // Arrangement note starts are outside the diagnostic schema.
            // Check all actual referenced files before changing the raw document.
            let mut warnings = self.import_warnings.clone();
            warnings.extend(projection::inspect(self)?);
            warnings.into()
        };

        if let Some(geometry) = self.midi_geometry.cached_mut(track, clip) {
            for (index, value) in &patch.values {
                geometry[*index].start = MidiNoteGeometry::start(value.0.as_ref());
            }
        }

        let retained = patch.manifests.as_ref().and_then(|exchange| {
            std::ptr::eq(exchange.expected.as_ptr(), Arc::as_ptr(&self.manifest))
                .then(|| exchange.saved.upgrade())
                .flatten()
        });
        let previous =
            (Arc::strong_count(&self.manifest) > 1).then(|| Arc::downgrade(&self.manifest));
        if let Some(retained) = retained {
            // The inverse already exists in another live snapshot. Keep the
            // exact current values for Redo without copying either whole tree.
            for (index, value) in &mut patch.values {
                value.0 = notes[*index].get("start").cloned();
            }
            self.manifest = retained;
        } else {
            let manifest = Arc::make_mut(&mut self.manifest);
            let notes = manifest["tracks"][track]["midiClips"][clip]["notes"]
                .as_array_mut()
                .expect("the note edit preserves the clip shape");
            swap(notes, &mut patch.values);
        }
        patch.manifests = previous.map(|saved| ManifestExchange {
            expected: Arc::downgrade(&self.manifest),
            saved,
        });
        let previous_warnings = std::mem::replace(&mut self.warnings, warnings);
        patch.warnings = Some(WarningExchange {
            expected: self.warnings.clone(),
            saved: previous_warnings,
        });
        Ok(())
    }
}

fn invalid() -> ProjectError {
    ProjectError::InvalidManifest("invalid note start patch".into())
}

fn swap(notes: &mut [Value], values: &mut [(usize, NoteStartValue)]) {
    for (index, NoteStartValue(value)) in values {
        let note = notes[*index]
            .as_object_mut()
            .expect("patch already checked");
        if let Some(start) = note.get_mut("start") {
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
