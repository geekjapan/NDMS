// SPDX-License-Identifier: AGPL-3.0-only
// Copyright (c) 2026 Nota DAW Team and contributors. See AUTHORS and LICENSES/.
// Slot and note-copy semantics are based on Nota EngineSessionSlots.cpp.

use std::path::Path;

use ndms_project::{PreparedAudio, ProjectDocument};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use crate::clip_edit::{audio_geometry, played_frames};
use crate::edit::{
    Candidate, list, object, set_number, validate_note_expression_length, validate_number,
    validate_span,
};
use crate::identity::{ClipIdentity, ClipPosition, items};
use crate::section_edit::SessionMedia;
use crate::{ClipKind, ClipSnapshot, Command, SessionError, SessionNote, TrackId, TrackKind};

const DEFAULT_SCENE_COUNT: usize = 8;
pub(crate) const MAX_SCENES: usize = 65_536;
const MAX_BEAT: f64 = 100_000_000.;
const MIN_AUTHORED_LENGTH: f64 = 0.25;
const NOTES: &str = "notes";
const SLOTS: &str = "sessionSlots";

pub(crate) fn apply(edit: &mut Candidate<'_>, command: &Command) -> Result<(), SessionError> {
    use Command::*;
    match command {
        CreateSessionMidiClip {
            track,
            scene,
            length_beats,
        } => {
            validate_slot_length(*length_beats)?;
            let slot = Slot::resolve(edit, *track, *scene)?;
            slot.require_kind(ClipKind::Midi)?;
            slot.insert(edit, json!({"lengthBeats": length_beats, "notes": []}))?;
        }
        ReplaceSessionNotes {
            track,
            scene,
            notes,
        } => {
            let slot = Slot::resolve(edit, *track, *scene)?;
            slot.require_kind(ClipKind::Midi)?;
            replace_notes(edit, slot, notes)?;
        }
        ClearSessionSlot { track, scene } => Slot::resolve(edit, *track, *scene)?.remove(edit)?,
        CopySessionSlot {
            source_track,
            source_scene,
            track,
            scene,
            move_slot,
        } => {
            let source = Slot::resolve(edit, *source_track, *source_scene)?;
            let target = Slot::resolve(edit, *track, *scene)?;
            copy_slot(edit, source, target, *move_slot)?;
        }
        SetSessionSlotLength {
            track,
            scene,
            length_beats,
        } => {
            validate_slot_length(*length_beats)?;
            let slot = Slot::resolve(edit, *track, *scene)?;
            let index = slot.existing(edit)?;
            let content = &mut edit.manifest["tracks"][slot.track][SLOTS][index];
            set_number(content, "lengthBeats", *length_beats, 4.)?;
        }
        ArrangementClipToSession { clip, scene, bpm } => {
            copy_arrangement_clip(edit, edit.clip_position(*clip)?, *scene, *bpm, None)?;
        }
        ArrangementClipToSessionAt {
            track,
            index,
            scene,
            bpm,
            expected_length,
        } => {
            let track = edit.track_index(*track)?;
            let ids = &edit.ids.0[track];
            let (kind, index) = match index.checked_sub(ids.midi.len()) {
                Some(index) => (ClipKind::Audio, index),
                None => (ClipKind::Midi, *index),
            };
            if index >= ids.clips(kind).len() {
                return Err(SessionError::InvalidEdit("unknown arrangement clip index"));
            }
            let pos = ClipPosition {
                track,
                kind,
                index,
                session: false,
            };
            copy_arrangement_clip(edit, pos, *scene, *bpm, Some(*expected_length))?;
        }
        SessionSlotToArrangement {
            track,
            scene,
            start_beat,
        } => {
            let slot = Slot::resolve(edit, *track, *scene)?;
            let clip = slot_to_clip(edit, slot, slot.track)?;
            land_on_timeline(edit, slot.track, slot.kind, clip, *start_beat)?;
        }
        PasteClipsToSession { clips, scene, bpm } => paste_clips(edit, clips, *scene, *bpm)?,
        PasteClipBlock { clips } => {
            let mut landings = Vec::with_capacity(clips.len());
            for (track, start, snapshot) in clips {
                let track = edit.track_index(*track)?;
                landings.push(Landing {
                    track,
                    kind: snapshot.kind(),
                    clip: snapshot.clip_on(edit, track)?,
                    start: *start,
                });
            }
            let shift = shared_shift(edit, &landings)?;
            for (track, start, snapshot) in clips {
                crate::clipboard::paste(edit, *track, start + shift, snapshot)?;
            }
        }
        PasteSessionSlots {
            slots,
            start_beat,
            move_slots,
        } => {
            let mut landings = Vec::with_capacity(slots.len());
            for (source, scene, track) in slots {
                let slot = Slot::resolve(edit, *source, *scene)?;
                let track = edit.track_index(*track)?;
                edit.clip_track(track, slot.kind)?;
                landings.push(Landing {
                    track,
                    kind: slot.kind,
                    clip: slot_to_clip(edit, slot, track)?,
                    start: *start_beat,
                });
            }
            let shift = shared_shift(edit, &landings)?;
            for landing in landings {
                let start = landing.start + shift;
                land_on_timeline(edit, landing.track, landing.kind, landing.clip, start)?;
            }
            for (source, scene, _) in slots.iter().filter(|_| *move_slots) {
                Slot::resolve(edit, *source, *scene)?.remove(edit)?;
            }
        }
        _ => unreachable!(),
    }
    Ok(())
}

/// An approved asset and its captured launch length. The worker never receives the audio.
#[derive(Clone)]
pub struct PreparedSessionAudio {
    asset: PreparedAudio,
    length_beats: f64,
}

impl std::fmt::Debug for PreparedSessionAudio {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("PreparedSessionAudio")
            .field("length_beats", &self.length_beats)
            .finish_non_exhaustive()
    }
}

impl PartialEq for PreparedSessionAudio {
    fn eq(&self, other: &Self) -> bool {
        self.asset.path() == other.asset.path() && self.length_beats == other.length_beats
    }
}

impl PreparedSessionAudio {
    pub(crate) fn new(asset: PreparedAudio, length_beats: f64) -> Self {
        Self {
            asset,
            length_beats,
        }
    }

    pub(crate) fn install(
        &self,
        edit: &mut Candidate<'_>,
        track: TrackId,
        scene: usize,
    ) -> Result<(), SessionError> {
        let slot = Slot::resolve(edit, track, scene)?;
        slot.require_kind(ClipKind::Audio)?;
        slot.vacant(edit)?;
        write_prepared_audio(edit, slot, self.asset.clone(), self.length_beats, None)?;
        edit.prepared_samples.push(self.asset.clone());
        Ok(())
    }
}

pub(crate) fn add_prepared_audio(
    edit: &mut Candidate<'_>,
    track: TrackId,
    scene: usize,
    asset: PreparedAudio,
    beat: f64,
) -> Result<(), SessionError> {
    let slot = Slot::resolve(edit, track, scene)?;
    slot.require_kind(ClipKind::Audio)?;
    validate_number(beat, 0.0, MAX_BEAT, "invalid Session import beat")?;
    let tempo = edit
        .audio_clock()
        .map_err(|_| SessionError::InvalidEdit("invalid Session import tempo"))?;
    let info = asset.info();
    let length = info.frames as f64 / f64::from(info.sample_rate) * tempo.clock_bpm(beat) / 60.0;
    let existing = slot.index(edit)?.map(|_| slot.existing(edit)).transpose()?;
    write_prepared_audio(edit, slot, asset, length, existing)
}

fn write_prepared_audio(
    edit: &mut Candidate<'_>,
    slot: Slot,
    asset: PreparedAudio,
    length: f64,
    existing: Option<usize>,
) -> Result<(), SessionError> {
    if !(0.0 < length && length <= MAX_BEAT) {
        return Err(SessionError::InvalidEdit(
            "invalid Session audio file length",
        ));
    }
    let reference = asset.path().to_str().ok_or(SessionError::InvalidEdit(
        "prepared sample has non-UTF-8 reference",
    ))?;
    let audio = json!({
        "sample": reference, "sourceOffsetFrames": 0.0, "lengthFrames": asset.info().frames, "gain": 1.0
    });
    if edit.document.prepared_audio(asset.path()).is_none() {
        edit.sample_prune_candidates.insert(reference.into());
    }
    edit.document = std::borrow::Cow::Owned(edit.document.with_prepared_audio_asset(asset)?);
    if let Some(index) = existing {
        let row = &mut edit.manifest["tracks"][slot.track][SLOTS][index];
        row["lengthBeats"] = json!(length);
        row["audio"] = audio;
        edit.ids.0[slot.track].slots[index] = ClipIdentity::from_clip(row);
    } else {
        slot.insert(edit, json!({"lengthBeats":length,"audio":audio}))?;
    }
    Ok(())
}

pub(crate) fn insert_imported_audio(
    edit: &mut Candidate<'_>,
    track: TrackId,
    scene: usize,
    beat: f64,
    mut clip: Value,
    name: Option<&str>,
    (frames, sample_rate): (u64, u32),
) -> Result<(), SessionError> {
    let slot = Slot::resolve(edit, track, scene)?;
    slot.require_kind(ClipKind::Audio)?;
    let existing = match slot.index(edit)? {
        Some(_) => Some(slot.existing(edit)?),
        None => None,
    };
    let tempo = edit
        .audio_clock()
        .map_err(|_| SessionError::InvalidEdit("invalid Session import tempo"))?;
    clip["lengthFrames"] = json!(frames);
    let length = audio_duration(&clip, frames, sample_rate)?.beats(tempo.clock_bpm(beat));
    validate_number(
        length,
        f64::MIN_POSITIVE,
        MAX_BEAT,
        "invalid Session audio file length",
    )?;
    // A slot with a clip keeps its name, colour and launch settings (EngineSession.cpp:74).
    if let Some(index) = existing {
        let row = &mut edit.manifest["tracks"][slot.track][SLOTS][index];
        row["lengthBeats"] = json!(length);
        row["audio"] = clip;
        edit.ids.0[slot.track].slots[index] = ClipIdentity::from_clip(row);
        return Ok(());
    }
    let mut row = json!({"lengthBeats": length, "audio": clip});
    if let Some(name) = name {
        row["name"] = json!(name);
    }
    slot.insert(edit, row)
}

pub(crate) fn import_midi(
    edit: &mut Candidate<'_>,
    track: TrackId,
    scene: usize,
    length: f64,
    notes: Vec<Value>,
) -> Result<(), SessionError> {
    validate_slot_length(length)?;
    let slot = Slot::resolve(edit, track, scene)?;
    slot.require_kind(ClipKind::Midi)?;
    if slot.index(edit)?.is_some() {
        let index = slot.existing(edit)?;
        let row = &mut edit.manifest["tracks"][slot.track][SLOTS][index];
        row["lengthBeats"] = json!(length);
        row["notes"] = json!(notes);
        edit.ids.0[slot.track].slots[index] = ClipIdentity::from_clip(row);
    } else {
        slot.insert(edit, json!({"lengthBeats": length, "notes": notes}))?;
    }
    Ok(())
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) struct Slot {
    pub(crate) track: usize,
    scene: usize,
    kind: ClipKind,
}

impl Slot {
    pub(crate) fn resolve(
        edit: &Candidate<'_>,
        track: TrackId,
        scene: usize,
    ) -> Result<Self, SessionError> {
        let track = edit.track_index(track)?;
        Self::at_track(edit, track, scene)
    }

    fn at_track(edit: &Candidate<'_>, track: usize, scene: usize) -> Result<Self, SessionError> {
        let count = scene_count(&edit.manifest)?;
        if scene >= count {
            return Err(SessionError::InvalidEdit("session scene does not exist"));
        }
        let kind = match edit.manifest["tracks"][track]["type"].as_u64().unwrap_or(0) {
            code if code == u64::from(TrackKind::Audio.code()) => ClipKind::Audio,
            code if code == u64::from(TrackKind::Instrument.code()) => ClipKind::Midi,
            _ => {
                return Err(SessionError::InvalidEdit(
                    "track does not support session clips",
                ));
            }
        };
        Ok(Self { track, scene, kind })
    }

    fn require_kind(self, kind: ClipKind) -> Result<(), SessionError> {
        if self.kind == kind {
            Ok(())
        } else {
            Err(SessionError::InvalidEdit(
                "session clip kind does not match the track",
            ))
        }
    }

    fn index(self, edit: &Candidate<'_>) -> Result<Option<usize>, SessionError> {
        let list = &edit.manifest["tracks"][self.track][SLOTS];
        if list.is_null() {
            return Ok(None);
        }
        let mut found = None;
        for (index, slot) in list
            .as_array()
            .ok_or(SessionError::MalformedField(SLOTS))?
            .iter()
            .enumerate()
        {
            if !slot.is_object() {
                return Err(SessionError::MalformedField(SLOTS));
            }
            let scene = slot["scene"]
                .as_u64()
                .or_else(|| slot["scene"].is_null().then_some(0))
                .ok_or(SessionError::MalformedField("sessionSlots.scene"))?;
            if scene == self.scene as u64 && found.replace(index).is_some() {
                return Err(SessionError::MalformedField("sessionSlots.scene"));
            }
        }
        Ok(found)
    }

    pub(crate) fn existing(self, edit: &Candidate<'_>) -> Result<usize, SessionError> {
        let index = self
            .index(edit)?
            .ok_or(SessionError::InvalidEdit("session slot is empty"))?;
        let row = &edit.manifest["tracks"][self.track][SLOTS][index];
        let kind = match (self.kind, &row["audio"]) {
            (ClipKind::Midi, Value::Null) => ClipKind::Midi,
            (ClipKind::Audio, Value::Object(_)) => ClipKind::Audio,
            _ => return Err(SessionError::MalformedField("sessionSlots.audio")),
        };
        self.require_kind(kind)?;
        Ok(index)
    }

    pub(crate) fn vacant(self, edit: &Candidate<'_>) -> Result<(), SessionError> {
        if self.index(edit)?.is_some() {
            return Err(SessionError::InvalidEdit(
                "destination session slot is occupied",
            ));
        }
        Ok(())
    }

    pub(crate) fn insert(
        self,
        edit: &mut Candidate<'_>,
        mut clip: Value,
    ) -> Result<(), SessionError> {
        self.vacant(edit)?;
        object(&mut clip, SLOTS)?.insert("scene".into(), json!(self.scene));
        let track = &mut edit.manifest["tracks"][self.track];
        if track.get(SLOTS).is_some_and(Value::is_null) {
            track[SLOTS] = json!([]);
        }
        edit.ids.0[self.track]
            .slots
            .push(ClipIdentity::from_clip(&clip));
        list(track, SLOTS)?.push(clip);
        self.restore_stop_button(track)
    }

    /// Puts what a take recorded into the clip that the slot holds, which keeps its name,
    /// colour, launch settings and loop (EngineRecordingAudio.cpp:258-276).
    pub(crate) fn record_over(
        self,
        edit: &mut Candidate<'_>,
        mut take: Value,
    ) -> Result<(), SessionError> {
        let index = self.existing(edit)?;
        let row = &mut edit.manifest["tracks"][self.track][SLOTS][index];
        for key in ["lengthBeats", "audio", "notes", "controllers", "events"] {
            if let Some(value) = take.get_mut(key) {
                row[key] = value.take();
            }
        }
        let recorded = ClipIdentity::from_clip(row);
        let held = &mut edit.ids.0[self.track].slots[index];
        if self.kind == ClipKind::Audio {
            *held = recorded;
        } else {
            // Recorded notes follow the ones that the clip held.
            let kept = held.notes.len().min(recorded.notes.len());
            held.notes.truncate(kept);
            held.notes.extend(&recorded.notes[kept..]);
        }
        Ok(())
    }

    fn remove(self, edit: &mut Candidate<'_>) -> Result<(), SessionError> {
        let index = self.existing(edit)?;
        let track = &mut edit.manifest["tracks"][self.track];
        list(track, SLOTS)?.remove(index);
        edit.ids.0[self.track].slots.remove(index);
        self.restore_stop_button(track)
    }

    fn restore_stop_button(self, track: &mut Value) -> Result<(), SessionError> {
        if let Some(flags) = track
            .get_mut("sessionNoStop")
            .filter(|flags| !flags.is_null())
        {
            flags
                .as_array_mut()
                .ok_or(SessionError::MalformedField("sessionNoStop"))?
                .retain(|flag| flag.as_u64() != Some(self.scene as u64));
        }
        Ok(())
    }
}

fn copy_slot(
    edit: &mut Candidate<'_>,
    source: Slot,
    target: Slot,
    moving: bool,
) -> Result<(), SessionError> {
    let from = source.existing(edit)?;
    target.require_kind(source.kind)?;
    if source == target {
        return Ok(());
    }

    // EngineSessionSlots.cpp:673-691: the content replaces a filled destination
    // and keeps its articulation ids, which the destination's own map resolves.
    let mut clip = edit.manifest["tracks"][source.track][SLOTS][from].clone();
    if source.track != target.track
        && let Some(audio) = clip.get_mut("audio").and_then(Value::as_object_mut)
    {
        // A take number only names a take of its own track.
        audio.remove("takeId");
    }
    if target.index(edit)?.is_some() {
        target.remove(edit)?;
    }
    target.insert(edit, clip)?;
    if moving {
        source.remove(edit)?;
    }
    Ok(())
}

fn ensure_same_articulations(
    edit: &Candidate<'_>,
    clip: &Value,
    from: usize,
    to: usize,
) -> Result<(), SessionError> {
    let tracks = &edit.manifest["tracks"];
    if items(&clip[NOTES])
        .iter()
        .any(|note| note["articulation"].as_u64().is_some_and(|id| id != 0))
        && tracks[from]["articulationMap"] != tracks[to]["articulationMap"]
    {
        return Err(SessionError::InvalidEdit(
            "destination track has a different articulation map",
        ));
    }
    Ok(())
}

/// Fills each track's slots from `scene` down with its clips in time order. The slots keep
/// their take length and landing rule, and missing scenes are added.
fn paste_clips(
    edit: &mut Candidate<'_>,
    clips: &[(TrackId, ClipSnapshot)],
    scene: usize,
    bpm: f64,
) -> Result<(), SessionError> {
    if clips.is_empty() || scene >= scene_count(&edit.manifest)? {
        return Err(SessionError::InvalidEdit("session scene does not exist"));
    }
    let mut clips: Vec<_> = clips.iter().collect();
    clips.sort_by(|(_, a), (_, b)| a.start_beat().total_cmp(&b.start_beat()));
    let mut rows = std::collections::BTreeMap::new();
    for (track, snapshot) in clips {
        let track = edit.track_index(*track)?;
        let row = rows.entry(track).or_insert(scene);
        if *row == scene_count(&edit.manifest)? {
            crate::session_scenes::append_scene(edit)?;
        }
        let slot = Slot::at_track(edit, track, *row)?;
        slot.require_kind(snapshot.kind())?;
        let clip = snapshot.clip_on(edit, track)?;
        let length = clip_duration(edit, &clip, slot.kind)?.beats(bpm);
        let content = clip_to_slot(clip, slot.kind, length)?;
        if slot.index(edit)?.is_some() {
            slot.remove(edit)?;
        }
        slot.insert(edit, content)?;
        *row += 1;
    }
    Ok(())
}

fn replace_notes(
    edit: &mut Candidate<'_>,
    slot: Slot,
    proposed: &[SessionNote],
) -> Result<(), SessionError> {
    let position = slot.existing(edit)?;
    let track = &edit.manifest["tracks"][slot.track];
    let original = match &track[SLOTS][position][NOTES] {
        Value::Null => &[][..],
        Value::Array(notes) => notes,
        _ => return Err(SessionError::MalformedField(NOTES)),
    };
    let output = proposed
        .iter()
        .enumerate()
        .map(|(index, note)| {
            let previous = original.get(index);
            validate_note(track, previous, note)?;
            let mut value = previous.cloned().unwrap_or_else(|| json!({}));
            if previous.is_none() || value["pitch"].as_u64().unwrap_or(0) != u64::from(note.pitch) {
                object(&mut value, NOTES)?.insert("pitch".into(), json!(note.pitch));
            }
            set_number(&mut value, "start", note.start, 0.)?;
            set_number(&mut value, "length", note.length, 0.)?;
            set_number(&mut value, "velocity", note.velocity, 1.)?;
            if u64::from(note.articulation)
                != previous
                    .and_then(|value| value["articulation"].as_u64())
                    .unwrap_or(0)
            {
                let value = object(&mut value, NOTES)?;
                if note.articulation == 0 {
                    value.remove("articulation");
                } else {
                    value.insert("articulation".into(), json!(note.articulation));
                }
            }
            Ok(value)
        })
        .collect::<Result<Vec<_>, SessionError>>()?;
    for omitted in original.iter().skip(proposed.len()) {
        let fields = omitted
            .as_object()
            .ok_or(SessionError::MalformedField(NOTES))?;
        if fields.iter().any(|(key, value)| {
            !value.is_null()
                && !matches!(
                    key.as_str(),
                    "pitch" | "start" | "length" | "velocity" | "articulation"
                )
        }) {
            return Err(SessionError::InvalidEdit(
                "replacement would discard a note with expression or other note metadata",
            ));
        }
    }
    let current = &mut edit.manifest["tracks"][slot.track][SLOTS][position];
    if (!output.is_empty() || !current[NOTES].is_null())
        && current[NOTES].as_array() != Some(&output)
    {
        current[NOTES] = Value::Array(output);
        edit.ids.0[slot.track].slots[position] = ClipIdentity::from_clip(current);
    }
    Ok(())
}

fn validate_note(
    track: &Value,
    previous: Option<&Value>,
    note: &SessionNote,
) -> Result<(), SessionError> {
    validate_span(note.start, note.length)?;
    if note.pitch > 127 || note.start + note.length > MAX_BEAT {
        return Err(SessionError::InvalidEdit(
            "session note is outside the MIDI pitch or beat range",
        ));
    }
    validate_number(
        note.velocity,
        0.,
        1.,
        "note velocity must be between 0 and 1",
    )?;
    if note.articulation > u32::from(u16::MAX)
        || (note.articulation != 0
            && !previous.is_some_and(|old| {
                old["articulation"].as_u64() == Some(u64::from(note.articulation))
            })
            && !items(&track["articulationMap"]["articulations"])
                .iter()
                .any(|item| item["id"].as_u64() == Some(u64::from(note.articulation))))
    {
        return Err(SessionError::InvalidEdit(
            "note articulation does not exist on this track",
        ));
    }
    if let Some(previous) = previous
        && previous["length"]
            .as_f64()
            .is_some_and(|length| note.length < length)
    {
        validate_note_expression_length(previous, note.length)?;
    }
    Ok(())
}

impl crate::ProjectSession {
    pub fn session_scene_count(&self) -> Result<usize, SessionError> {
        scene_count(self.document().manifest())
    }
}

pub(crate) fn scene_count(manifest: &Value) -> Result<usize, SessionError> {
    match manifest.get("sceneCount").filter(|count| !count.is_null()) {
        Some(count) => count
            .as_u64()
            .and_then(|count| usize::try_from(count).ok())
            .filter(|count| *count <= MAX_SCENES)
            .ok_or(SessionError::MalformedField("sceneCount")),
        None => Ok(DEFAULT_SCENE_COUNT),
    }
}

fn validate_slot_length(length: f64) -> Result<(), SessionError> {
    validate_number(
        length,
        MIN_AUTHORED_LENGTH,
        MAX_BEAT,
        "session clip length must be between 0.25 and 100000000 beats",
    )
}

fn copy_arrangement_clip(
    edit: &mut Candidate<'_>,
    pos: ClipPosition,
    scene: usize,
    bpm: f64,
    expected_length: Option<f64>,
) -> Result<(), SessionError> {
    let target = Slot::at_track(edit, pos.track, scene)?;
    target.require_kind(pos.kind)?;
    target.vacant(edit)?;
    let clip = edit.clip(pos).clone();
    let length = match pos.kind {
        ClipKind::Audio if expected_length.is_some() => {
            // Check the grant again without opening or decoding a streamed recording.
            let missing = SessionError::InvalidEdit("prepared arrangement audio is unavailable");
            let reference = clip["sample"]
                .as_str()
                .ok_or(SessionError::MalformedField("sample"))?;
            let path = Path::new(reference);
            if !edit
                .document
                .resolve_sample(reference)
                .is_ok_and(|file| file.as_os_str() == path.as_os_str())
                || edit
                    .document
                    .prepared_audio(path)
                    .is_some_and(|audio| audio.check_backing().is_err())
            {
                return Err(missing);
            }
            let duration = SessionAudioDuration::capture(&edit.document, &clip).ok_or(missing)?;
            duration.beats(bpm)
        }
        kind => clip_duration(edit, &clip, kind)?.beats(bpm),
    };
    let content = clip_to_slot(clip, pos.kind, length)?;
    if expected_length.is_some_and(|expected| expected != length) {
        return Err(SessionError::InvalidEdit("arrangement clip length changed"));
    }
    target.insert(edit, content)
}

/// What a Session slot holds for one arrangement clip `length` beats long.
fn clip_to_slot(mut clip: Value, kind: ClipKind, length: f64) -> Result<Value, SessionError> {
    validate_number(
        length,
        f64::MIN_POSITIVE,
        MAX_BEAT,
        "arrangement clip length is outside the session beat range",
    )?;
    let fields = object(&mut clip, "arrangement clip")?;
    for key in [
        "startBeat",
        "clipSourceId",
        "active",
        "loop",
        "loopTiming",
        "retainedTiming",
    ] {
        fields.remove(key);
    }
    if kind == ClipKind::Midi {
        return Ok(clip);
    }
    let name = fields.remove("name");
    let mut slot = json!({"lengthBeats": length, "audio": clip});
    if let Some(name) = name {
        slot["name"] = name;
    }
    Ok(slot)
}

/// How long a clip lasts from `start` in the arrangement.
fn timeline_length(
    edit: &Candidate<'_>,
    clip: &Value,
    kind: ClipKind,
    start: f64,
) -> Result<f64, SessionError> {
    Ok(match clip_duration(edit, clip, kind)? {
        SessionAudioDuration::Beats(beats) => beats,
        SessionAudioDuration::Seconds(seconds) => {
            let clock = edit.audio_clock()?;
            clock.beat_at_seconds(clock.seconds_at(start) + seconds) - start
        }
    })
}

/// One pass of the slot as an arrangement clip for `destination`, not placed yet.
fn slot_to_clip(
    edit: &Candidate<'_>,
    slot: Slot,
    destination: usize,
) -> Result<Value, SessionError> {
    let position = slot.existing(edit)?;
    let track = &edit.manifest["tracks"][slot.track];
    let source = &track[SLOTS][position];
    let mut clip;
    match slot.kind {
        ClipKind::Midi => {
            let length = number(source, "lengthBeats", 4.)?;
            let length = if length == 0. { 4. } else { length };
            clip = source.clone();
            let fields = object(&mut clip, SLOTS)?;
            for key in [
                "scene",
                "audio",
                "color",
                "launchMode",
                "quant",
                "legato",
                "loop",
                "velocityAmount",
                "followA",
                "followB",
                "chanceA",
                "chanceB",
                "followBeats",
                "jumpScene",
                "followBypass",
            ] {
                fields.remove(key);
            }
            set_number(&mut clip, "lengthBeats", length, 0.)?;
            ensure_same_articulations(edit, source, slot.track, destination)?;
        }
        ClipKind::Audio => {
            clip = source["audio"].clone();
            if destination != slot.track {
                object(&mut clip, "sessionSlots.audio")?.remove("takeId");
            }
            if let Some(take) = clip.get("takeId").filter(|take| !take.is_null()) {
                let id = take
                    .as_u64()
                    .ok_or(SessionError::MalformedField("takeId"))?;
                if id != 0
                    && !items(&track["takes"])
                        .iter()
                        .any(|take| take["id"].as_u64() == Some(id))
                {
                    return Err(SessionError::InvalidEdit(
                        "session audio clip has no matching take",
                    ));
                }
            }
            let fields = object(&mut clip, "sessionSlots.audio")?;
            for key in ["loop", "loopTiming", "retainedTiming"] {
                fields.remove(key);
            }
            if let Some(name) = source.get("name").filter(|name| !name.is_null()) {
                fields.insert("name".into(), name.clone());
            }
        }
    }
    Ok(clip)
}

/// A clip about to be put on a track.
struct Landing {
    track: usize,
    kind: ClipKind,
    clip: Value,
    start: f64,
}

/// How much later the block has to land, as one, so that no clip of it covers another.
fn shared_shift(edit: &Candidate<'_>, block: &[Landing]) -> Result<f64, SessionError> {
    let mut media = SessionMedia::new(&edit.document, edit.audio_clock()?);
    let mut taken = Vec::with_capacity(block.len());
    for landing in block {
        let clips = &edit.manifest["tracks"][landing.track][landing.kind.field()];
        let mut spans = Vec::new();
        for clip in items(clips) {
            let span = media.arrangement_clip(clip, landing.kind, f64::INFINITY)?;
            spans.extend(span.map(|span| (span.start, span.end)));
        }
        taken.push(spans);
    }
    let mut shift = 0.;
    loop {
        let mut next = shift;
        for (landing, taken) in block.iter().zip(&taken) {
            let start = landing.start + shift;
            let end = start + timeline_length(edit, &landing.clip, landing.kind, start)?;
            for (_, to) in taken.iter().filter(|(from, to)| start < *to && end > *from) {
                next = f64::max(next, to - landing.start);
            }
        }
        if next <= shift + 1e-9 {
            return Ok(shift);
        }
        shift = next;
    }
}

fn land_on_timeline(
    edit: &mut Candidate<'_>,
    track: usize,
    kind: ClipKind,
    mut clip: Value,
    start: f64,
) -> Result<(), SessionError> {
    validate_number(
        start,
        0.,
        MAX_BEAT,
        "arrangement start beat is outside the supported range",
    )?;
    let length = timeline_length(edit, &clip, kind, start)?;
    validate_span(start, length)?;
    if start + length > MAX_BEAT {
        return Err(SessionError::InvalidEdit(
            "arrangement clip exceeds the supported beat range",
        ));
    }
    let fields = object(&mut clip, "arrangement clip")?;
    fields.remove("clipSourceId");
    fields.insert("startBeat".into(), json!(start));
    fields.insert("active".into(), json!(true));
    edit.insert_clip(track, kind, clip)
}

fn clip_duration(
    edit: &Candidate<'_>,
    clip: &Value,
    kind: ClipKind,
) -> Result<SessionAudioDuration, SessionError> {
    if kind == ClipKind::Midi {
        let beats = clip["lengthBeats"].as_f64();
        return beats
            .map(SessionAudioDuration::Beats)
            .ok_or(SessionError::MalformedField("lengthBeats"));
    }
    let geometry = audio_geometry(&edit.document, clip)?;
    audio_duration(clip, geometry.frames, geometry.sample_rate)
}

/// The source duration of an arrangement audio clip before placing it in a Session slot.
#[derive(Clone, Copy, Deserialize, Serialize)]
pub enum SessionAudioDuration {
    Beats(f64),
    Seconds(f64),
}

impl SessionAudioDuration {
    /// Read geometry already retained for this document's exact sample grant.
    pub fn capture(document: &ProjectDocument, clip: &Value) -> Option<Self> {
        let path = Path::new(clip["sample"].as_str()?);
        let (frames, sample_rate) = crate::clip_edit::retained_extent(document, path)?;
        audio_duration(clip, frames, sample_rate)
            .ok()
            .filter(|duration| duration.beats(60.).is_finite())
    }

    pub fn beats(self, bpm: f64) -> f64 {
        match self {
            Self::Beats(beats) => beats,
            Self::Seconds(seconds) => seconds * bpm / 60.,
        }
    }
}

fn audio_duration(
    clip: &Value,
    available: u64,
    sample_rate: u32,
) -> Result<SessionAudioDuration, SessionError> {
    let offset = number(clip, "sourceOffsetFrames", 0.)?;
    let frames = match clip.get("lengthFrames").filter(|frames| !frames.is_null()) {
        Some(frames) => frames
            .as_u64()
            .ok_or(SessionError::MalformedField("lengthFrames"))?,
        None => 0,
    };
    let frames = played_frames(offset, frames, available)?;
    if integer(clip, "warpEnabled", 0)? != 0 {
        return Ok(SessionAudioDuration::Beats(warped_audio_length(
            clip,
            Some(available),
        )?));
    }
    let pitch = (number(clip, "pitchSemitones", 0.)? / 12.).exp2();
    Ok(SessionAudioDuration::Seconds(
        frames as f64 / (f64::from(sample_rate) * pitch),
    ))
}

/// Resolve the saved warp marker span and trim window in beats.
pub fn warped_audio_length(clip: &Value, source_frames: Option<u64>) -> Result<f64, SessionError> {
    let (begin, end, _) = warped_audio_window(clip, source_frames)?;
    Ok(end - begin)
}

pub(crate) fn warped_audio_window(
    clip: &Value,
    source_frames: Option<u64>,
) -> Result<(f64, f64, f64), SessionError> {
    if !(0..=5).contains(&integer(clip, "warpMode", 0)?) {
        return Err(SessionError::MalformedField("warpMode"));
    }
    let anchors = match &clip["warpMarkers"] {
        Value::Null => &[][..],
        Value::Array(anchors) => anchors,
        _ => return Err(SessionError::MalformedField("warpMarkers")),
    };
    let total = if anchors.len() < 2 {
        number(clip, "warpBeats", 0.)?
    } else {
        let mut anchors = anchors
            .iter()
            .map(|marker| Ok((number(marker, "src", 0.)?, number(marker, "beat", 0.)?)))
            .collect::<Result<Vec<_>, SessionError>>()?;
        anchors.sort_by(|a, b| a.0.total_cmp(&b.0));
        let (first_frame, first_beat) = anchors[0];
        let (last_frame, last_beat) = anchors[anchors.len() - 1];
        if first_frame < 0.
            || first_beat < 0.
            // A region that starts inside a frame ends less than one past the file.
            || source_frames.is_some_and(|frames| last_frame >= frames as f64 + 1.0)
            || !anchors
                .windows(2)
                .all(|pair| pair[0].0 < pair[1].0 && pair[0].1 < pair[1].1)
        {
            return Err(SessionError::MalformedField("warpMarkers"));
        }
        last_beat
    };
    validate_number(
        total,
        f64::MIN_POSITIVE,
        MAX_BEAT,
        "invalid warped clip length",
    )?;
    let end = number(clip, "warpPlayEnd", 0.)?;
    let start = number(clip, "warpPlayStart", 0.);
    let start = if end <= 0.0 {
        start.unwrap_or(0.0)
    } else {
        start?
    };
    let window = ndms_clip::warp_play_window(start, end, total);
    Ok((window.start, window.end, total))
}

fn integer(node: &Value, key: &'static str, default: i32) -> Result<i32, SessionError> {
    match node.get(key).filter(|value| !value.is_null()) {
        Some(value) => value
            .as_i64()
            .and_then(|value| i32::try_from(value).ok())
            .ok_or(SessionError::MalformedField(key)),
        None => Ok(default),
    }
}

fn number(node: &Value, key: &'static str, default: f64) -> Result<f64, SessionError> {
    match node.get(key).filter(|value| !value.is_null()) {
        Some(value) => value.as_f64().ok_or(SessionError::MalformedField(key)),
        None => Ok(default),
    }
}
