// SPDX-License-Identifier: AGPL-3.0-only

use std::sync::Arc;

use serde_json::Value;

use crate::{ProjectDocument, ProjectError, projection};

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
        let notes = self
            .manifest
            .get_mut("tracks")
            .and_then(Value::as_array_mut)
            .and_then(|tracks| tracks.get_mut(patch.track))
            .and_then(|track| track.get_mut("midiClips"))
            .and_then(Value::as_array_mut)
            .and_then(|clips| clips.get_mut(patch.clip))
            .and_then(|clip| clip.get_mut("notes"))
            .and_then(Value::as_array_mut)
            .ok_or_else(invalid)?;
        if !patch.values.windows(2).all(|pair| pair[0].0 < pair[1].0)
            || !patch
                .values
                .iter()
                .all(|(index, _)| notes.get(*index).is_some_and(Value::is_object))
        {
            return Err(invalid());
        }

        swap(notes, &mut patch.values);
        let previous_warnings = if let Some(warnings) = &patch.warnings
            && Arc::ptr_eq(&self.warnings, &warnings.expected)
        {
            std::mem::replace(&mut self.warnings, warnings.saved.clone())
        } else {
            match projection::inspect(self) {
                Ok(warnings) => {
                    let mut next = self.import_warnings.clone();
                    next.extend(warnings);
                    std::mem::replace(&mut self.warnings, next.into())
                }
                Err(error) => {
                    let notes =
                        self.manifest["tracks"][patch.track]["midiClips"][patch.clip]["notes"]
                            .as_array_mut()
                            .expect("the note edit cannot change the clip shape");
                    swap(notes, &mut patch.values);
                    return Err(error);
                }
            }
        };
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
