// SPDX-License-Identifier: AGPL-3.0-only

use std::sync::{Arc, Mutex, OnceLock, Weak};

use serde_json::{Map, Value};

use crate::midi_geometry::MAX_LINEAR_NOTE_FIELDS;
use crate::{MidiNoteGeometry, ProjectDocument, ProjectError, projection};

#[derive(Clone, Debug)]
pub(crate) struct NoteManifest {
    ready: Option<Arc<Value>>,
    pending: Option<Arc<PendingManifest>>,
}

type TypedStarts = Vec<(usize, f64)>;
type Preimages = Vec<(usize, NoteStartValue)>;

#[derive(Debug)]
struct PendingManifest {
    edit: Arc<DeferredStarts>,
    raw: OnceLock<Arc<Value>>,
}

#[derive(Debug)]
struct DeferredStarts {
    track: usize,
    clip: usize,
    input: Mutex<Option<PendingStarts>>,
    preimages: OnceLock<Preimages>,
}

#[derive(Debug)]
struct PendingStarts {
    raw: Arc<Value>,
    starts: TypedStarts,
}

impl NoteManifest {
    pub(crate) fn new(raw: Value) -> Self {
        Self {
            ready: Some(Arc::new(raw)),
            pending: None,
        }
    }

    pub(crate) fn raw(&self) -> &Arc<Value> {
        self.ready
            .as_ref()
            .unwrap_or_else(|| self.pending.as_ref().expect("pending manifest").raw())
    }

    // Note shape, lengths, pitch and velocity are independent of pending starts.
    pub(crate) fn with_structure<T>(&self, read: impl FnOnce(&Value) -> T) -> T {
        if let Some(pending) = &self.pending
            && let Some(input) = pending.edit.input.lock().unwrap().as_ref()
        {
            return read(&input.raw);
        }
        read(self.raw())
    }

    pub(crate) fn ready(&mut self) -> &mut Arc<Value> {
        if let Some(pending) = self.pending.take() {
            self.ready = Some(match Arc::try_unwrap(pending) {
                Ok(mut pending) => {
                    pending.raw();
                    pending.raw.take().expect("materialized manifest")
                }
                Err(pending) => pending.raw().clone(),
            });
        }
        self.ready.as_mut().expect("ready manifest")
    }

    fn defer(&mut self, track: usize, clip: usize, starts: TypedStarts) -> Arc<DeferredStarts> {
        let edit = Arc::new(DeferredStarts {
            track,
            clip,
            input: Mutex::new(Some(PendingStarts {
                raw: self.ready.take().expect("ready manifest"),
                starts,
            })),
            preimages: OnceLock::new(),
        });
        self.pending = Some(Arc::new(PendingManifest {
            edit: edit.clone(),
            raw: OnceLock::new(),
        }));
        edit
    }

    fn cancel(&mut self, edit: &Arc<DeferredStarts>) -> Option<TypedStarts> {
        let pending = self.pending.as_ref()?;
        if !Arc::ptr_eq(edit, &pending.edit)
            || Arc::strong_count(pending) != 1
            || Arc::strong_count(edit) != 2
            || pending.raw.get().is_some()
        {
            return None;
        }
        let input = edit.input.lock().unwrap().take()?;
        self.ready = Some(input.raw);
        self.pending = None;
        Some(input.starts)
    }
}

impl DeferredStarts {
    fn preimages(&self) -> &Preimages {
        if let Some(preimages) = self.preimages.get() {
            return preimages;
        }
        let input = self.input.lock().unwrap();
        self.preimages
            .get_or_init(|| self.capture(input.as_ref().expect("pending starts")))
    }

    fn capture(&self, input: &PendingStarts) -> Preimages {
        let notes = note_rows(&input.raw, self.track, self.clip).expect("patch already checked");
        input
            .starts
            .iter()
            .map(|(index, _)| {
                (
                    *index,
                    NoteStartValue(Start::Raw(notes[*index].get("start").cloned())),
                )
            })
            .collect()
    }
}

impl PendingManifest {
    fn raw(&self) -> &Arc<Value> {
        self.raw.get_or_init(|| {
            let edit = &self.edit;
            let mut input = edit.input.lock().unwrap();
            let PendingStarts { mut raw, starts } = input.take().expect("pending starts");
            let notes = note_rows_mut(&mut raw, edit.track, edit.clip);
            if edit.preimages.get().is_some() || Arc::strong_count(edit) == 1 {
                for (index, start) in starts {
                    replace_start(&mut notes[index], Some(Value::from(start)));
                }
            } else {
                let preimages = starts
                    .into_iter()
                    .map(|(index, start)| {
                        let value = replace_start(&mut notes[index], Some(Value::from(start)));
                        (index, NoteStartValue(Start::Raw(value)))
                    })
                    .collect();
                edit.preimages
                    .set(preimages)
                    .expect("preimages guarded by the input lock");
            }
            raw
        })
    }
}

impl Drop for PendingManifest {
    fn drop(&mut self) {
        // A detached inverse can outlive its document without retaining the raw tree.
        let mut input = self.edit.input.lock().unwrap();
        if let Some(input) = input.take()
            && Arc::strong_count(&self.edit) > 1
        {
            self.edit
                .preimages
                .get_or_init(|| self.edit.capture(&input));
        }
    }
}

/// The exact previous representation, including a missing field or an explicit null.
#[derive(Clone, Debug)]
pub struct NoteStartValue(Start);

#[derive(Clone, Debug)]
enum Start {
    Raw(Option<Value>),
    Typed(f64),
}

impl NoteStartValue {
    pub fn matches(&self, current: Option<&Value>) -> bool {
        match &self.0 {
            Start::Raw(value) => value.as_ref() == current,
            Start::Typed(value) => Some(&Value::from(*value)) == current,
        }
    }

    fn start(&self) -> Option<f64> {
        match &self.0 {
            Start::Raw(value) => MidiNoteGeometry::start(value.as_ref()),
            Start::Typed(value) => Some(*value),
        }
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
    deferred: Option<Arc<DeferredStarts>>,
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
            deferred: None,
        }
    }

    pub fn clip_position(&self) -> (usize, usize) {
        (self.track, self.clip)
    }

    pub fn preimages(&self) -> &[(usize, NoteStartValue)] {
        self.deferred
            .as_ref()
            .map_or(&self.values, |edit| edit.preimages())
    }

    fn own_preimages(&mut self) {
        if let Some(edit) = self.deferred.take() {
            self.values = match Arc::try_unwrap(edit) {
                Ok(edit) => edit.preimages.into_inner().expect("validated preimages"),
                Err(edit) => edit.preimages().clone(),
            };
        }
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
        let notes = note_rows(self.manifest.raw(), track, clip)?;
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
        let mut patch = NoteStarts::from_preimages(track, clip, Vec::new());
        if let Some(geometry) = self.midi_geometry.cached_mut(track, clip) {
            patch.cached_starts = Some(
                starts
                    .iter()
                    .map(|&(index, start)| geometry[index].start.replace(start))
                    .collect(),
            );
        }
        if previous.is_none() && patch.cached_starts.is_some() && !starts.is_empty() {
            self.manifest.ready();
            patch.deferred = Some(self.manifest.defer(track, clip, starts));
        } else {
            let notes = note_rows_mut(self.manifest.ready(), track, clip);
            patch.values = starts
                .into_iter()
                .map(|(index, start)| {
                    let old = replace_start(&mut notes[index], Some(Value::from(start)));
                    (index, NoteStartValue(Start::Raw(old)))
                })
                .collect();
        }
        self.finish_note_exchange(&mut patch, previous, warnings);
        Ok(patch)
    }

    /// Exchange a previously captured inverse with the current note starts.
    pub fn exchange_note_starts(&mut self, patch: &mut NoteStarts) -> Result<(), ProjectError> {
        let (track, clip) = patch.clip_position();
        if let (Some(edit), Some(exchange)) = (&patch.deferred, &patch.warnings)
            && Arc::ptr_eq(&self.warnings, &exchange.expected)
            && let Some(starts) = self.manifest.cancel(edit)
        {
            let warnings = exchange.saved.clone();
            patch.deferred = None;
            patch.values = starts
                .into_iter()
                .map(|(index, start)| (index, NoteStartValue(Start::Typed(start))))
                .collect();
            self.exchange_cached_starts(patch);
            self.finish_note_exchange(patch, None, warnings);
            return Ok(());
        }
        let notes = note_rows(self.manifest.raw(), track, clip)?;
        let preimages = patch.preimages();
        if !preimages.windows(2).all(|pair| pair[0].0 < pair[1].0)
            || !preimages
                .iter()
                .all(|(index, _)| notes.get(*index).is_some_and(Value::is_object))
        {
            return Err(invalid());
        }
        let warnings = self.note_warnings(patch.warnings.as_ref())?;

        let retained = patch.manifests.as_ref().and_then(|exchange| {
            std::ptr::eq(exchange.expected.as_ptr(), Arc::as_ptr(self.manifest.raw()))
                .then(|| exchange.saved.upgrade())
                .flatten()
        });
        let previous = self.retained_manifest();
        self.manifest.ready();
        patch.own_preimages();
        self.exchange_cached_starts(patch);

        if let Some(retained) = retained {
            // The inverse already exists in another live snapshot. Keep the
            // exact current values for Redo without copying either whole tree.
            let notes = note_rows(self.manifest.raw(), track, clip)?;
            for (index, value) in &mut patch.values {
                value.0 = Start::Raw(notes[*index].get("start").cloned());
            }
            *self.manifest.ready() = retained;
        } else {
            let notes = note_rows_mut(self.manifest.ready(), track, clip);
            for (index, value) in &mut patch.values {
                write_start(&mut notes[*index], &mut value.0);
            }
        }
        self.finish_note_exchange(patch, previous, warnings);
        Ok(())
    }

    fn exchange_cached_starts(&mut self, patch: &mut NoteStarts) {
        let (track, clip) = patch.clip_position();
        if let Some(geometry) = self.midi_geometry.cached_mut(track, clip) {
            if let Some(starts) = &mut patch.cached_starts {
                for ((index, _), start) in patch.values.iter().zip(starts) {
                    std::mem::swap(&mut geometry[*index].start, start);
                }
            } else {
                for (index, value) in &patch.values {
                    geometry[*index].start = value.start();
                }
            }
        } else {
            patch.cached_starts = None;
        }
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
        (Arc::strong_count(self.manifest.raw()) > 1).then(|| Arc::downgrade(self.manifest.raw()))
    }

    fn finish_note_exchange(
        &mut self,
        patch: &mut NoteStarts,
        previous: Option<Weak<Value>>,
        warnings: Arc<[String]>,
    ) {
        patch.manifests = previous.map(|saved| ManifestExchange {
            expected: Arc::downgrade(self.manifest.raw()),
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

fn note_rows_mut(manifest: &mut Arc<Value>, track: usize, clip: usize) -> &mut [Value] {
    Arc::make_mut(manifest)
        .get_mut("tracks")
        .and_then(|tracks| tracks.get_mut(track))
        .and_then(|track| track.get_mut("midiClips"))
        .and_then(|clips| clips.get_mut(clip))
        .and_then(|clip| clip.get_mut("notes"))
        .and_then(Value::as_array_mut)
        .expect("the note edit preserves the clip shape")
}

fn write_start(note: &mut Value, start: &mut Start) {
    let next = match start {
        Start::Raw(value) => value.take(),
        Start::Typed(value) => Some(Value::from(*value)),
    };
    *start = Start::Raw(replace_start(note, next));
}

fn replace_start(note: &mut Value, next: Option<Value>) -> Option<Value> {
    let note = note.as_object_mut().expect("patch already checked");
    match (start_field_mut(note), next) {
        (Some(field), Some(next)) => Some(std::mem::replace(field, next)),
        (Some(_), None) => note.remove("start"),
        (None, Some(next)) => note.insert("start".into(), next),
        (None, None) => None,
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

#[test]
fn reading_after_dropping_the_inverse_does_not_retain_overwritten_values() {
    let mut manifest = NoteManifest::new(serde_json::json!({
        "tracks": [{"midiClips": [{"notes": [{"start": {"extra": true}}]}]}]
    }));
    drop(manifest.defer(0, 0, vec![(0, 1.5)]));
    assert_eq!(
        manifest.raw()["tracks"][0]["midiClips"][0]["notes"][0]["start"],
        1.5
    );
    assert!(
        manifest
            .pending
            .as_ref()
            .unwrap()
            .edit
            .preimages
            .get()
            .is_none()
    );
}

#[test]
fn opened_pattern_metadata_does_not_force_a_whole_manifest_copy_on_a_warm_move() {
    let bundle = tempfile::tempdir().unwrap();
    let path = bundle.path();
    std::fs::write(path.join("project.json"),br#"{"formatVersion":39,"tracks":[{"type":1,"midiClips":[{"lengthBeats":4,"notes":[{"start":0,"length":1,"pitch":60}]}]}]}"#).unwrap();
    for sidecar in [false, true] {
        if sidecar {
            std::fs::write(
                path.join(crate::PATTERN_ROWS_SIDECAR),
                br#"{"version":1,"tracks":[{"index":0,"rows":[{"pitch":60}]}]}"#,
            )
            .unwrap();
        }
        let mut document = crate::ProjectDocument::open(path).unwrap();
        document.arrangement_midi_notes(0, 0).unwrap();
        let mut edit = document.move_note_starts(0, 0, vec![(0, 1.5)]).unwrap();
        assert!(edit.deferred.is_some());
        document.exchange_note_starts(&mut edit).unwrap();
        assert_eq!(
            document.manifest()["tracks"][0]["midiClips"][0]["notes"][0]["start"],
            0
        );
    }
}
