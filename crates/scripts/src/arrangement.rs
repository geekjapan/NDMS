// SPDX-License-Identifier: AGPL-3.0-only
// Clip, note and scene tool conventions adapted from Nota DAW Team and contributors (2026).

use std::collections::BTreeMap;

use ndms_project::ProjectDocument;
use ndms_session::{SessionAudioDuration, SessionNote, TrackKind};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use crate::controller::{self, ControllerPoint};
use crate::sections::Sections;
use crate::wire::Edit;

mod launcher;

const MAX_CLIPS: usize = 2048;
const MAX_COPY_METADATA_BYTES: usize = 128 * 1024;
const MAX_NOTES: usize = 8192;
pub(crate) const MAX_NOTES_PER_CLIP: usize = 4096;
const MAX_CONTROLLER_POINTS: usize = 8192;
pub(crate) const MAX_CONTROLLER_POINTS_PER_CLIP: usize = 4096;
const MAX_CONTROLLER_CURVES_PER_CLIP: usize = 130 * 16;
const MAX_SLOTS: usize = 512;
const MAX_SCENES: usize = 65_536;
const MAX_SLOT_NOTES: usize = MAX_NOTES_PER_CLIP;
const MAX_SLOT_CONTROLLER_POINTS: usize = MAX_CONTROLLER_POINTS_PER_CLIP;
const MAX_BEAT: f64 = 100_000_000.;

type Controllers = BTreeMap<u16, Vec<ControllerPoint>>;

#[derive(Default, Deserialize, Serialize)]
pub(crate) struct Arrangement {
    tracks: BTreeMap<u32, ClipTrack>,
    scene_count: Option<usize>,
    bpm: Option<f64>,
    launcher: Option<Value>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) active_slots: Option<BTreeMap<u32, usize>>,
    pub sections: Sections,
    #[serde(skip)]
    clips_need_refresh: bool,
    #[serde(skip)]
    written_notes: usize,
    #[serde(skip)]
    converted_twin_clips: bool,
    #[serde(skip)]
    slots_need_refresh: bool,
}

#[derive(Default, Deserialize, Serialize)]
struct ClipTrack {
    order: usize,
    slots: Option<BTreeMap<usize, Clip>>,
    instrument: bool,
    launchable: bool,
    launcher: Option<Value>,
    midi_count: usize,
    clip_count: usize,
    clips: Vec<Clip>,
}

#[derive(Clone, Deserialize, Serialize)]
struct Clip {
    start_beat: f64,
    length_beats: Option<f64>,
    #[serde(skip_serializing_if = "Option::is_none", default)]
    audio_duration: Option<SessionAudioDuration>,
    #[serde(skip_serializing_if = "Option::is_none", default)]
    slot_fields: Option<Value>,
    name: String,
    is_midi: bool,
    looped: bool,
    active: bool,
    has_curves_or_events: bool,
    has_note_playback_data: bool,
    source: Option<u64>,
    notes: Option<Vec<SessionNote>>,
    controllers: Option<Controllers>,
}

#[cfg(feature = "worker")]
#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct ClipInfo<'a> {
    index: usize,
    start_beat: f64,
    length_beats: Option<f64>,
    is_midi: bool,
    name: &'a str,
}

#[cfg(feature = "worker")]
#[derive(Serialize)]
pub(crate) struct ControllerInfo<'a> {
    ctl: u16,
    name: String,
    points: &'a [ControllerPoint],
}

impl Arrangement {
    pub(crate) fn capture<'a>(
        document: &ProjectDocument,
        tracks: impl Iterator<Item = (u32, &'a Value)>,
    ) -> Self {
        let manifest = document.manifest();
        let mut clip_budget = MAX_CLIPS;
        let mut copy_budget = MAX_COPY_METADATA_BYTES;
        let mut note_budget = MAX_NOTES;
        let mut controller_budget = MAX_CONTROLLER_POINTS;
        let mut slot_budget = MAX_SLOTS;
        let mut slot_note_budget = MAX_SLOT_NOTES;
        let mut slot_controller_budget = MAX_SLOT_CONTROLLER_POINTS;
        let scene_count = &manifest["sceneCount"];
        let mut setting_budget = launcher::MAX_SETTING_ROWS;
        let launcher = launcher::capture_settings(manifest, &mut setting_budget);
        let scene_count = if scene_count.is_null() {
            Some(8)
        } else {
            scene_count
                .as_u64()
                .filter(|count| *count <= MAX_SCENES as u64)
                .map(|count| count as usize)
        };
        let tracks = tracks
            .enumerate()
            .map(|(order, (id, track))| {
                let midi = items(&track["midiClips"]);
                let audio = items(&track["audioClips"]);
                let kind = track["type"].as_u64().unwrap_or(0);
                let instrument = kind == 1;
                let launchable = matches!(kind, 0 | 1);
                let clip_count = midi.len() + audio.len();
                let clips: Vec<_> = midi
                    .iter()
                    .map(|clip| (true, clip))
                    .chain(audio.iter().map(|clip| (false, clip)))
                    .take(clip_budget)
                    .map(|(is_midi, clip)| {
                        let mut captured =
                            Clip::capture(clip, is_midi, &mut note_budget, &mut controller_budget);
                        if copy_budget > 0
                            && let Some(fields) = launcher::capture_arrangement_slot(clip, is_midi)
                        {
                            let duration = (!is_midi)
                                .then(|| SessionAudioDuration::capture(document, clip))
                                .flatten();
                            let size = serde_json::to_vec(&(&fields, duration))
                                .map_or(usize::MAX, |row| row.len());
                            if let Some(remaining) = copy_budget.checked_sub(size) {
                                copy_budget = remaining;
                                captured.slot_fields = Some(fields);
                                captured.audio_duration = duration;
                            }
                        }
                        captured
                    })
                    .collect();
                clip_budget -= clips.len();
                let slots = capture_slots(
                    &track["sessionSlots"],
                    instrument,
                    &mut slot_budget,
                    &mut slot_note_budget,
                    &mut slot_controller_budget,
                );
                (
                    id,
                    ClipTrack {
                        order,
                        slots,
                        instrument,
                        launchable,
                        launcher: launchable
                            .then(|| launcher::capture_track(track, &mut setting_budget))
                            .flatten(),
                        midi_count: midi.len(),
                        clip_count,
                        clips,
                    },
                )
            })
            .collect();
        Self {
            tracks,
            scene_count,
            bpm: if manifest["transport"]["bpm"].is_null() {
                Some(120.)
            } else {
                manifest["transport"]["bpm"].as_f64()
            },
            launcher,
            active_slots: None,
            sections: Sections::capture(&manifest["sections"]),
            clips_need_refresh: false,
            written_notes: 0,
            converted_twin_clips: false,
            slots_need_refresh: false,
        }
    }

    pub(crate) fn add_track(&mut self, id: u32, kind: TrackKind) {
        let launchable = matches!(kind, TrackKind::Audio | TrackKind::Instrument);
        self.tracks.insert(
            id,
            ClipTrack {
                order: self.tracks.len(),
                slots: Some(BTreeMap::new()),
                instrument: kind == TrackKind::Instrument,
                launchable,
                launcher: launchable.then(|| json!({"sessionSlots":[]})),
                ..ClipTrack::default()
            },
        );
    }

    pub(crate) fn update_track_order(
        &mut self,
        ids: impl Iterator<Item = u32>,
        removed: Option<u32>,
    ) {
        if let Some(id) = removed {
            self.tracks.remove(&id);
            if let Some(active) = &mut self.active_slots {
                active.remove(&id);
            }
        }
        for (order, id) in ids.enumerate() {
            if let Some(track) = self.tracks.get_mut(&id) {
                track.order = order;
            }
        }
    }

    #[cfg(feature = "worker")]
    pub(crate) fn session_notes(
        &self,
        track_id: u32,
        scene: i32,
    ) -> Result<&[SessionNote], &'static str> {
        self.require_current_slots()?;
        let Some(scene) = self.recognized_scene(scene) else {
            return Ok(&[]);
        };
        let Some(track) = self.tracks.get(&track_id).filter(|track| track.instrument) else {
            return Ok(&[]);
        };
        match track.slots()?.get(&scene) {
            Some(clip) => clip
                .notes
                .as_deref()
                .ok_or("slot notes exceed the script snapshot limit"),
            None => Ok(&[]),
        }
    }

    fn recognized_scene(&self, scene: i32) -> Option<usize> {
        usize::try_from(scene)
            .ok()
            .filter(|scene| self.scene_count.is_some_and(|count| *scene < count))
    }

    #[cfg(feature = "worker")]
    pub(crate) fn clips(&self, track_id: u32) -> Result<Vec<ClipInfo<'_>>, &'static str> {
        self.require_current_clips()?;
        let track = self.tracks.get(&track_id).ok_or("unknown trackId")?;
        if track.clips.len() != track.clip_count {
            return Err("clip overview exceeds its size limit");
        }
        Ok(track
            .clips
            .iter()
            .enumerate()
            .map(|(index, clip)| ClipInfo {
                index,
                start_beat: clip.start_beat,
                length_beats: clip.length_beats,
                is_midi: clip.is_midi,
                name: &clip.name,
            })
            .collect())
    }

    #[cfg(feature = "worker")]
    pub(crate) fn notes(
        &self,
        track_id: u32,
        clip_index: usize,
    ) -> Result<&[SessionNote], &'static str> {
        self.require_current_clips()?;
        let Some(track) = self.tracks.get(&track_id) else {
            return Ok(&[]);
        };
        if clip_index >= track.midi_count {
            return Ok(&[]);
        }
        track
            .clips
            .get(clip_index)
            .and_then(|clip| clip.notes.as_deref())
            .ok_or("clip notes are unavailable within the script snapshot limit")
    }

    #[cfg(feature = "worker")]
    pub(crate) fn controllers(
        &self,
        track_id: u32,
        clip_index: usize,
    ) -> Result<Vec<ControllerInfo<'_>>, &'static str> {
        self.require_current_clips()?;
        let Some(track) = self.tracks.get(&track_id) else {
            return Ok(Vec::new());
        };
        if clip_index >= track.midi_count {
            return Ok(Vec::new());
        }
        let curves = track
            .clips
            .get(clip_index)
            .and_then(|clip| clip.controllers.as_ref())
            .ok_or("clip controllers are unavailable within the script snapshot limit")?;
        Ok(curves
            .iter()
            .map(|(&ctl, points)| ControllerInfo {
                ctl,
                name: controller::name(ctl),
                points,
            })
            .collect())
    }

    pub(crate) fn stage_twin_clip(&mut self, track_id: u32) -> Result<usize, &'static str> {
        self.require_current_clip_indices()?;
        let track = self.tracks.get_mut(&track_id).ok_or("unknown trackId")?;
        let index = track.midi_count;
        track.midi_count += 1;
        track.clip_count += 1;
        self.converted_twin_clips = true;
        Ok(index)
    }

    fn require_current_clips(&self) -> Result<(), &'static str> {
        self.require_current_clip_indices()?;
        if self.converted_twin_clips {
            return Err("Arrangement clip readback needs a new script run after Twin conversion");
        }
        Ok(())
    }

    fn require_current_clip_indices(&self) -> Result<(), &'static str> {
        if self.clips_need_refresh {
            return Err(
                "run Arrangement clip operations before rearranging sections or in a new script run",
            );
        }
        Ok(())
    }

    fn require_current_slots(&self) -> Result<(), &'static str> {
        if self.slots_need_refresh {
            Err("run Session slot operations before changing scene layout or in a new script run")
        } else {
            Ok(())
        }
    }

    pub(crate) fn stage(&mut self, edit: &Edit) -> Result<EditResult, &'static str> {
        if let Some((reply, remaps_content)) = self.sections.stage(edit)? {
            self.clips_need_refresh |= remaps_content;
            return Ok(reply);
        }
        if matches!(
            edit,
            Edit::AddMidiClip { .. }
                | Edit::SessionSlotToArrangement { .. }
                | Edit::ArrangementClipToSession { .. }
                | Edit::ConsolidateClips { .. }
                | Edit::AddNotes { .. }
                | Edit::SetClipNotes { .. }
                | Edit::ClearNotes { .. }
                | Edit::SetClipController { .. }
                | Edit::MoveClip { .. }
                | Edit::TrimClip { .. }
        ) {
            self.require_current_clips()?;
        }
        if matches!(
            edit,
            Edit::AddSessionMidiClip { .. }
                | Edit::SetSessionSlotLength { .. }
                | Edit::SetSessionClip(_)
                | Edit::SessionSlotToArrangement { .. }
                | Edit::ArrangementClipToSession { .. }
                | Edit::SetSessionNotes { .. }
                | Edit::SetSessionSlotStopButton { .. }
                | Edit::SetSessionSlotTakeLength { .. }
                | Edit::SetSessionSlotLandingRule { .. }
        ) {
            self.require_current_slots()?;
        }
        self.stage_launcher_settings(edit)?;
        match edit {
            Edit::SetScene(_) => Ok(EditResult::Value(Value::Null)),
            Edit::SetTempo { bpm } => {
                self.bpm = Some(*bpm);
                Ok(EditResult::Void)
            }
            Edit::ArrangementClipToSession {
                track_id,
                clip_index,
                scene,
            } => self.stage_arrangement_copy(*track_id, *clip_index, *scene),
            Edit::ClearSessionSlot { track_id, scene } => self.clear_slot(*track_id, *scene),
            Edit::CopySessionSlot {
                src_track_id,
                src_scene,
                dst_track_id,
                dst_scene,
                move_slot,
            } => self.copy_slot(
                (*src_track_id, *src_scene),
                (*dst_track_id, *dst_scene),
                *move_slot,
            ),
            Edit::InsertScene { .. }
            | Edit::CaptureScene { .. }
            | Edit::DuplicateScene { .. }
            | Edit::MoveScene { .. }
            | Edit::DeleteScene { .. } => self.stage_scene_layout(edit),
            Edit::AddMidiClip {
                track_id,
                start_beat,
                length_beats,
            } => {
                let track = self.tracks.get_mut(track_id).ok_or("unknown trackId")?;
                if !track.instrument {
                    return Err("MIDI clips require an instrument track");
                }
                let clip = Clip::midi(start_beat.max(0.), length_beats.max(0.25));
                Ok(EditResult::Value(json!(track.insert_midi(clip)?)))
            }
            Edit::AddSessionMidiClip {
                track_id,
                scene,
                length_beats,
            } => {
                let length = slot_length(*length_beats)?;
                self.validate_scene(*scene)?;
                let track = self.tracks.get_mut(track_id).ok_or("unknown trackId")?;
                if !track.instrument {
                    return Err("MIDI slots require an instrument track");
                }
                let slots = track.slots_mut()?;
                if slots.contains_key(scene) {
                    return Err("session slot is occupied");
                }
                slots.insert(*scene, Clip::midi(0., length));
                track.insert_launcher_slot(*scene, json!({"lengthBeats":length}))?;
                Ok(EditResult::Value(Value::Null))
            }
            Edit::SetSessionSlotLength {
                track_id,
                scene,
                length_beats,
            } => {
                let length = slot_length(*length_beats)?;
                self.validate_scene(*scene)?;
                let track = self.tracks.get_mut(track_id).ok_or("unknown trackId")?;
                let slot = track
                    .slots_mut()?
                    .get_mut(scene)
                    .ok_or("session slot is empty")?;
                slot.length_beats = Some(length);
                if let Some(settings) = track.launcher_slot_mut(*scene) {
                    settings["lengthBeats"] = json!(length);
                }
                Ok(EditResult::Value(Value::Null))
            }
            Edit::SetSessionClip(edit) => {
                self.validate_scene(edit.scene)?;
                let count = self.scene_count.unwrap_or(0);
                let track = self
                    .tracks
                    .get_mut(&edit.track_id)
                    .ok_or("unknown trackId")?;
                let slot = track
                    .slots_mut()?
                    .get_mut(&edit.scene)
                    .ok_or("session slot is empty")?;
                if let Some(name) = &edit.name {
                    slot.name = name.chars().take(256).collect();
                }
                if let Some(settings) = track.launcher_slot_mut(edit.scene)
                    && !edit.settings().is_ok_and(|patch| {
                        ndms_session::session_scenes::set_slot(settings, count, &patch).is_ok()
                    })
                {
                    track.launcher = None;
                }
                Ok(EditResult::Value(Value::Null))
            }
            Edit::SessionSlotToArrangement {
                track_id,
                scene,
                start_beat,
            } => {
                let missing = EditResult::Unchanged(json!(-1));
                let Some(scene) = self.recognized_scene(*scene) else {
                    return Ok(missing);
                };
                let Some(track) = self.tracks.get_mut(track_id) else {
                    return Ok(missing);
                };
                let Some(slot) = track.slots()?.get(&scene) else {
                    return Ok(missing);
                };
                if !track.instrument {
                    return Err("script slot copies require a MIDI clip");
                }
                let mut clip = slot.clone();
                clip.start_beat = start_beat.max(0.);
                let length = clip
                    .length_beats
                    .filter(|length| *length != 0.)
                    .unwrap_or(4.);
                if !(0. ..=MAX_BEAT).contains(&length) || clip.start_beat + length > MAX_BEAT {
                    return Err("slot copy exceeds the arrangement beat limit");
                }
                clip.length_beats = Some(length);
                clip.slot_fields = track
                    .launcher_slot_mut(scene)
                    .and_then(|slot| launcher::capture_arrangement_slot(slot, false));
                Ok(EditResult::Value(json!(track.insert_midi(clip)?)))
            }
            Edit::ConsolidateClips {
                track_ids,
                start_beat,
                end_beat,
            } => self.consolidate(track_ids, start_beat.max(0.), *end_beat),
            Edit::AddNotes {
                track_id,
                clip_index,
                notes,
            } => {
                self.edit_arrangement_notes(*track_id, *clip_index, notes, true)?;
                Ok(EditResult::Void)
            }
            Edit::SetClipNotes {
                track_id,
                clip_index,
                notes,
            } => {
                self.edit_arrangement_notes(*track_id, *clip_index, notes, false)?;
                Ok(EditResult::Value(Value::Null))
            }
            Edit::ClearNotes {
                track_id,
                clip_index,
            } => {
                self.edit_arrangement_notes(*track_id, *clip_index, &[], false)?;
                Ok(EditResult::Value(Value::Null))
            }
            Edit::SetSessionNotes {
                track_id,
                scene,
                notes,
            } => {
                self.validate_scene(*scene)?;
                let track = self.tracks.get_mut(track_id).ok_or("unknown trackId")?;
                if !track.instrument {
                    return Err("notes require a MIDI slot");
                }
                let slot = track
                    .slots_mut()?
                    .get_mut(scene)
                    .ok_or("session slot is empty")?;
                if slot.notes.is_none() || notes.len() > MAX_NOTES_PER_CLIP {
                    return Err("slot notes exceed the script snapshot limit");
                }
                // The Session validator preserves metadata on retained rows.
                slot.notes = Some(notes.clone());
                Ok(EditResult::Value(Value::Null))
            }
            Edit::SetClipController {
                track_id,
                clip_index,
                ctl,
                points,
            } => {
                if points.len() > MAX_CONTROLLER_POINTS_PER_CLIP {
                    return Err("too many MIDI controller points");
                }
                let (ctl, points) = controller::replacement(ctl, points)?;
                let clip = self.clip_mut(*track_id, *clip_index)?;
                if !clip.is_midi {
                    return Err("controllers require a MIDI clip");
                }
                let curves = clip
                    .controllers
                    .as_mut()
                    .ok_or("clip controllers are unavailable within the script snapshot limit")?;
                let kept: usize = curves
                    .iter()
                    .filter(|&(&key, _)| key != ctl)
                    .map(|(_, points)| points.len())
                    .sum();
                if kept + points.len() > MAX_CONTROLLER_POINTS_PER_CLIP {
                    return Err("clip controllers exceed the script snapshot limit");
                }
                if points.is_empty() {
                    curves.remove(&ctl);
                } else {
                    curves.insert(ctl, points);
                }
                Ok(EditResult::Void)
            }
            Edit::MoveClip {
                track_id,
                clip_index,
                new_start_beat,
            } => {
                self.clip_mut(*track_id, *clip_index)?.start_beat = new_start_beat.max(0.);
                Ok(EditResult::Void)
            }
            Edit::TrimClip {
                track_id,
                clip_index,
                new_start_beat,
                new_length_beats,
            } => {
                let clip = self.clip_mut(*track_id, *clip_index)?;
                if !clip.is_midi {
                    return Err("trimming by beat requires a MIDI clip");
                }
                let start = new_start_beat.max(0.);
                let offset = start - clip.start_beat;
                // Session trim detaches unlooped source data; looped clips shift the loop offset.
                if offset != 0. && !clip.looped {
                    clip.source = None;
                    if let Some(notes) = &mut clip.notes {
                        for note in notes {
                            note.start -= offset;
                        }
                    }
                    if let Some(curves) = &mut clip.controllers {
                        for point in curves.values_mut().flatten() {
                            point.beat -= offset;
                            if !point.beat.is_finite() {
                                return Err("trim would overflow a controller beat");
                            }
                        }
                    }
                }
                clip.start_beat = start;
                clip.length_beats = Some(new_length_beats.max(0.25));
                Ok(EditResult::Void)
            }
            Edit::SetProjectKey { key } => Ok(EditResult::Value(json!(key))),
            Edit::SetGroupLink { .. } => Ok(EditResult::Value(json!(true))),
            Edit::SetLaunchQuant { .. }
            | Edit::SetSessionFollow { .. }
            | Edit::SetSessionRecordLength { .. }
            | Edit::SetSessionSlotStopButton { .. }
            | Edit::SetSessionSlotTakeLength { .. }
            | Edit::SetSessionSlotLandingRule { .. } => Ok(EditResult::Value(Value::Null)),
            _ => Ok(EditResult::Void),
        }
    }

    pub(crate) fn stage_sample_slot(
        &mut self,
        track_id: u32,
        scene: usize,
        length: f64,
    ) -> Result<(), &'static str> {
        self.require_current_slots()?;
        self.validate_scene(scene)?;
        if !(f64::MIN_POSITIVE..=MAX_BEAT).contains(&length) {
            return Err("invalid Session audio file length");
        }
        let track = self.tracks.get_mut(&track_id).ok_or("unknown trackId")?;
        if !track.launchable || track.instrument {
            return Err("audio slots require an audio track");
        }
        if track.slots()?.contains_key(&scene) {
            return Err("destination session slot is occupied; clear it before importing audio");
        }
        let metadata = json!({"lengthBeats": length});
        let mut clip = Clip::capture(&metadata, false, &mut 0, &mut 0);
        clip.length_beats = Some(length);
        clip.active = true;
        track.insert_launcher_slot(scene, metadata)?;
        track.slots_mut()?.insert(scene, clip);
        Ok(())
    }

    fn stage_arrangement_copy(
        &mut self,
        track_id: u32,
        clip_index: usize,
        scene: usize,
    ) -> Result<EditResult, &'static str> {
        self.validate_scene(scene)?;
        let Some(track) = self.tracks.get_mut(&track_id) else {
            return Ok(EditResult::Unchanged(json!(false)));
        };
        let mut clip = track
            .clips
            .get(clip_index)
            .ok_or("unknown or unavailable clip index")?
            .clone();
        if !track.launchable || track.instrument != clip.is_midi {
            return Err("session clip kind does not match the track");
        }
        if track.slots()?.contains_key(&scene) {
            return Err("destination session slot is occupied");
        }
        let length = if clip.is_midi {
            clip.length_beats.ok_or("missing MIDI clip length")?
        } else {
            let duration = clip
                .audio_duration
                .ok_or("arrangement audio geometry is unavailable in the script snapshot")?;
            match duration {
                SessionAudioDuration::Beats(beats) => beats,
                SessionAudioDuration::Seconds(_) => {
                    duration.beats(self.bpm.ok_or("invalid project tempo")?)
                }
            }
        };
        if !(f64::MIN_POSITIVE..=MAX_BEAT).contains(&length) {
            return Err("arrangement clip length is outside the session beat range");
        }
        let mut metadata = clip
            .slot_fields
            .take()
            .ok_or("arrangement clip settings exceed the script snapshot limit or are malformed")?;
        if !clip.name.is_empty() {
            metadata["name"] = json!(clip.name);
        }
        metadata["lengthBeats"] = json!(length);
        clip.start_beat = 0.;
        clip.length_beats = Some(length);
        clip.active = true;
        clip.looped = false;
        clip.source = None;
        track.insert_launcher_slot(scene, metadata)?;
        track.slots_mut()?.insert(scene, clip);
        Ok(EditResult::ArrangementClipCopy(length))
    }

    fn stage_scene_layout(&mut self, edit: &Edit) -> Result<EditResult, &'static str> {
        let count = self.scene_count.ok_or("invalid session scene count")?;
        let valid = |scene| usize::try_from(scene).is_ok_and(|scene| scene < count);
        let (next, reply) = match *edit {
            Edit::InsertScene { at } | Edit::CaptureScene { at }
                if count < MAX_SCENES && usize::try_from(at).is_ok_and(|scene| scene <= count) =>
            {
                (count + 1, json!(at))
            }
            Edit::DuplicateScene { scene } if count < MAX_SCENES && valid(scene) => {
                (count + 1, json!(scene + 1))
            }
            Edit::DeleteScene { scene } if count > 1 && valid(scene) => (count - 1, json!(true)),
            Edit::MoveScene { from, to } if valid(from) && valid(to) => {
                if from == to {
                    return Ok(EditResult::Unchanged(json!(true)));
                }
                (count, json!(true))
            }
            Edit::InsertScene { .. } | Edit::CaptureScene { .. } | Edit::DuplicateScene { .. } => {
                return Ok(EditResult::Unchanged(json!(-1)));
            }
            Edit::MoveScene { .. } | Edit::DeleteScene { .. } => {
                return Ok(EditResult::Unchanged(json!(false)));
            }
            _ => unreachable!(),
        };
        let layout = match *edit {
            Edit::InsertScene { at } | Edit::CaptureScene { at } => {
                ndms_session::session_scenes::SceneEdit::Insert(at as usize)
            }
            Edit::DuplicateScene { scene } => {
                ndms_session::session_scenes::SceneEdit::Duplicate(scene as usize)
            }
            Edit::DeleteScene { scene } => {
                ndms_session::session_scenes::SceneEdit::Delete(scene as usize)
            }
            Edit::MoveScene { from, to } => ndms_session::session_scenes::SceneEdit::Move {
                from: from as usize,
                to: to as usize,
            },
            _ => unreachable!(),
        };
        let capture = if let Edit::CaptureScene { at } = *edit {
            let active = self
                .active_slots
                .clone()
                .ok_or("current Session playback snapshot is unavailable")?;
            Some((at as usize, active))
        } else {
            None
        };
        self.remap_launcher(layout, count, capture.as_ref())?;
        if let Some(active) = &mut self.active_slots {
            active.retain(|_, scene| {
                let Some(mapped) = layout.remap(*scene) else {
                    return false;
                };
                *scene = mapped;
                true
            });
        }
        self.scene_count = Some(next);
        // Keep the legacy Session note and clip operations limited to the original scene layout.
        self.slots_need_refresh = true;
        Ok(match capture {
            Some((at, active)) => EditResult::CaptureScene { at, active },
            None => EditResult::Value(reply),
        })
    }

    pub(crate) fn validate_scene(&self, scene: usize) -> Result<(), &'static str> {
        if self.scene_count.is_some_and(|count| scene < count) {
            Ok(())
        } else {
            Err("session scene does not exist")
        }
    }

    fn consolidate(
        &mut self,
        track_ids: &[u32],
        start: f64,
        end: f64,
    ) -> Result<EditResult, &'static str> {
        if track_ids.len() > crate::wire::MAX_EDITS {
            return Err("too many tracks to consolidate");
        }
        if end <= start + 1e-9 || track_ids.is_empty() {
            return Ok(EditResult::Unchanged(json!([])));
        }
        if end > MAX_BEAT {
            return Err("consolidation range exceeds the beat limit");
        }
        let mut plans = Vec::new();
        let clip_count: usize = self.tracks.values().map(|track| track.clips.len()).sum();
        let mut resulting_count = clip_count;
        for track_id in track_ids
            .iter()
            .copied()
            .collect::<std::collections::BTreeSet<_>>()
        {
            let track = self.tracks.get(&track_id).ok_or("unknown trackId")?;
            if !track.instrument {
                return Err("script consolidation requires instrument tracks");
            }
            if track.clips.len() != track.clip_count {
                return Err("clip overview exceeds its size limit");
            }
            let mut covered = Vec::new();
            for (index, clip) in track.clips.iter().take(track.midi_count).enumerate() {
                let length = clip.length_beats.unwrap_or(0.);
                let clip_end = clip.start_beat + length;
                if clip.start_beat < 0. || length <= 0. || !clip_end.is_finite() {
                    return Err("MIDI consolidation requires finite positive clip spans");
                }
                if clip_end > start + 1e-6 && clip.start_beat < end - 1e-6 {
                    covered.push((index, clip, clip_end));
                }
            }
            if covered.is_empty() {
                continue;
            }
            covered.sort_by(|(_, a, _), (_, b, _)| a.start_beat.total_cmp(&b.start_beat));
            let mut merged = Clip::midi(start, end - start);
            merged.slot_fields.clone_from(&covered[0].1.slot_fields);
            let mut replacements = Vec::with_capacity(covered.len());
            resulting_count += 1;
            for (index, clip, clip_end) in covered {
                let pieces = merged.merge(clip, clip_end, end)?;
                resulting_count = resulting_count - 1 + pieces.len();
                replacements.push((index, pieces));
            }
            replacements.sort_unstable_by_key(|(index, _)| *index);
            plans.push((track_id, replacements, merged));
        }

        if resulting_count > clip_count.max(MAX_CLIPS) {
            return Err("consolidated clips exceed the script snapshot limit");
        }
        let mut placed = Vec::with_capacity(plans.len());
        for (track_id, replacements, merged) in plans {
            let track = self.tracks.get_mut(&track_id).expect("planned clip track");
            for (index, pieces) in replacements.into_iter().rev() {
                track.midi_count = track.midi_count - 1 + pieces.len();
                track.clip_count = track.clip_count - 1 + pieces.len();
                track.clips.splice(index..=index, pieces);
            }
            let clip_index = track.insert_midi(merged)?;
            placed.push((
                track.order,
                json!({"trackId": track_id, "clipIndex": clip_index}),
            ));
        }
        if placed.is_empty() {
            return Ok(EditResult::Unchanged(json!([])));
        }
        placed.sort_by_key(|(order, _)| *order);
        Ok(EditResult::Value(Value::Array(
            placed.into_iter().map(|(_, item)| item).collect(),
        )))
    }

    fn edit_arrangement_notes(
        &mut self,
        track_id: u32,
        clip_index: usize,
        notes: &[SessionNote],
        append: bool,
    ) -> Result<(), &'static str> {
        let remaining = MAX_NOTES - self.written_notes;
        let clip = self.clip_mut(track_id, clip_index)?;
        if !clip.is_midi {
            return Err("notes require a MIDI clip");
        }
        // A single edit also writes every linked clip. Count those copies
        // before cloning any rows, both here and on the owner's replay.
        let mut targets = Vec::new();
        if let Some(source) = clip.source {
            for track in self.tracks.values_mut() {
                if track.midi_count > track.clips.len() && !notes.is_empty() {
                    return Err("linked clips exceed the script snapshot limit");
                }
                targets.extend(
                    track
                        .clips
                        .iter_mut()
                        .filter(|peer| peer.is_midi && peer.source == Some(source)),
                );
            }
        } else {
            targets.push(self.clip_mut(track_id, clip_index)?);
        }
        let written = notes.len() * targets.len();
        if written > remaining {
            return Err("total linked note limit reached");
        }
        if notes.len() > MAX_NOTES_PER_CLIP
            || (append
                && targets.iter().any(|target| {
                    target
                        .notes
                        .as_ref()
                        .is_none_or(|current| current.len() + notes.len() > MAX_NOTES_PER_CLIP)
                }))
        {
            return Err("clip notes exceed the script snapshot limit");
        }
        for target in targets {
            if append {
                target
                    .notes
                    .as_mut()
                    .expect("checked above")
                    .extend_from_slice(notes);
            } else {
                target.notes = Some(notes.to_vec());
                target.has_note_playback_data = false;
            }
        }
        self.written_notes += written;
        Ok(())
    }

    fn clip_mut(&mut self, track_id: u32, clip_index: usize) -> Result<&mut Clip, &'static str> {
        self.tracks
            .get_mut(&track_id)
            .and_then(|track| track.clips.get_mut(clip_index))
            .ok_or("unknown or unavailable clip index")
    }
}

pub(crate) enum EditResult {
    Void,
    Value(Value),
    Unchanged(Value),
    ArrangementClipCopy(f64),
    CaptureScene {
        at: usize,
        active: BTreeMap<u32, usize>,
    },
}

impl EditResult {
    pub(crate) fn into_reply(self) -> (bool, Option<Value>) {
        match self {
            Self::Void => (true, None),
            Self::Value(value) => (true, Some(value)),
            Self::Unchanged(value) => (false, Some(value)),
            Self::ArrangementClipCopy(_) => (true, Some(json!(true))),
            Self::CaptureScene { at, .. } => (true, Some(json!(at))),
        }
    }
}

impl ClipTrack {
    fn slots(&self) -> Result<&BTreeMap<usize, Clip>, &'static str> {
        self.slots
            .as_ref()
            .ok_or("session slots are unavailable within the script snapshot limit")
    }

    fn slots_mut(&mut self) -> Result<&mut BTreeMap<usize, Clip>, &'static str> {
        self.slots
            .as_mut()
            .ok_or("session slots are unavailable within the script snapshot limit")
    }

    fn insert_midi(&mut self, clip: Clip) -> Result<usize, &'static str> {
        if self.clips.len() != self.clip_count {
            return Err("clip overview exceeds its size limit");
        }
        let index = self.midi_count;
        self.clips.insert(index, clip);
        self.midi_count += 1;
        self.clip_count += 1;
        Ok(index)
    }
}

impl Clip {
    fn midi(start: f64, length: f64) -> Self {
        Self {
            start_beat: start,
            length_beats: Some(length),
            audio_duration: None,
            slot_fields: Some(json!({})),
            name: String::new(),
            is_midi: true,
            looped: false,
            active: true,
            has_curves_or_events: false,
            has_note_playback_data: false,
            source: None,
            notes: Some(Vec::new()),
            controllers: Some(BTreeMap::new()),
        }
    }

    fn capture(
        clip: &Value,
        is_midi: bool,
        note_budget: &mut usize,
        controller_budget: &mut usize,
    ) -> Self {
        let notes = is_midi
            .then(|| capture_notes(&clip["notes"], note_budget))
            .flatten();
        let has_note_playback_data = notes.is_some()
            && items(&clip["notes"]).iter().any(|note| {
                !(note["probability"].is_null() || note["probability"].as_f64() == Some(1.))
                    || note["mpe"]
                        .as_object()
                        .is_some_and(|fields| !fields.is_empty())
            });
        Self {
            start_beat: clip["startBeat"].as_f64().unwrap_or(0.),
            audio_duration: None,
            slot_fields: None,
            length_beats: if is_midi {
                clip["lengthBeats"].as_f64()
            } else {
                clip["warpBeats"].as_f64().filter(|length| *length > 0.)
            },
            name: clip["name"]
                .as_str()
                .unwrap_or_default()
                .chars()
                .take(256)
                .collect(),
            is_midi,
            looped: !clip["loop"].is_null(),
            active: clip["active"].as_bool() == Some(true),
            has_curves_or_events: [
                "controllers",
                "velocityEnvelope",
                "volumeEnvelope",
                "events",
            ]
            .iter()
            .any(|field| {
                !clip[*field].is_null() && !clip[*field].as_array().is_some_and(Vec::is_empty)
            }),
            source: clip["clipSourceId"].as_u64().filter(|id| *id != 0),
            has_note_playback_data,
            notes,
            controllers: is_midi
                .then(|| capture_controllers(&clip["controllers"], controller_budget))
                .flatten(),
        }
    }

    fn merge(&mut self, clip: &Self, clip_end: f64, end: f64) -> Result<Vec<Clip>, &'static str> {
        if clip.looped
            || clip.has_curves_or_events
            || clip
                .controllers
                .as_ref()
                .is_none_or(|curves| !curves.is_empty())
        {
            return Err("script consolidation requires unlooped clips without curves or events");
        }
        let added = clip
            .notes
            .as_ref()
            .ok_or("clip notes exceed the script snapshot limit")?;
        if !clip.active && !added.is_empty() {
            return Err("MIDI consolidation would lose inactive notes");
        }
        let start = self.start_beat;
        let keeps_left = clip.start_beat < start;
        let keeps_right = clip_end > end;
        if (keeps_left || keeps_right) && clip.has_note_playback_data {
            return Err(
                "script partial consolidation requires notes without expression or probability",
            );
        }
        if self.name.is_empty() && !clip.name.is_empty() {
            self.name.clone_from(&clip.name);
            if clip.slot_fields.is_none() {
                self.slot_fields = None;
            }
        }
        self.has_note_playback_data |= clip.has_note_playback_data;

        let mut left = Vec::new();
        let mut right = Vec::new();
        let notes = self
            .notes
            .as_mut()
            .expect("new merged clip has a note list");
        let range_end = end.min(clip_end) - clip.start_beat;
        for row in added {
            if !(0. ..=MAX_BEAT).contains(&row.length) {
                return Err("unsupported MIDI note timing");
            }
            let onset = clip.start_beat + row.start;
            if keeps_left && onset < start {
                left.push(*row);
            } else if keeps_right && onset >= end {
                right.push(SessionNote {
                    start: (row.start - (end - clip.start_beat)).max(0.),
                    ..*row
                });
            } else {
                let note_start = row.start.max(0.);
                let note_end = (row.start + row.length).min(range_end);
                let beat = clip.start_beat + note_start;
                if note_end <= note_start || !(start..end).contains(&beat) {
                    return Err("MIDI consolidation would lose hidden notes");
                }
                if notes.len() == MAX_NOTES_PER_CLIP {
                    return Err("consolidated notes exceed the script snapshot limit");
                }
                notes.push(SessionNote {
                    start: beat - start,
                    length: note_end - note_start,
                    ..*row
                });
            }
        }

        let mut pieces = Vec::new();
        if keeps_left {
            pieces.push(clip.remainder(clip.start_beat, start, left));
        }
        if keeps_right {
            pieces.push(clip.remainder(end, clip_end, right));
        }
        Ok(pieces)
    }

    fn remainder(&self, start: f64, end: f64, notes: Vec<SessionNote>) -> Self {
        Self {
            name: self.name.clone(),
            slot_fields: self.slot_fields.clone(),
            active: self.active,
            notes: Some(notes),
            ..Self::midi(start, end - start)
        }
    }
}

fn slot_length(length: f64) -> Result<f64, &'static str> {
    if length > MAX_BEAT {
        return Err("session clip length exceeds the beat limit");
    }
    Ok(length.max(0.25))
}

fn capture_slots(
    value: &Value,
    instrument: bool,
    slot_budget: &mut usize,
    note_budget: &mut usize,
    controller_budget: &mut usize,
) -> Option<BTreeMap<usize, Clip>> {
    if value.is_null() {
        return Some(BTreeMap::new());
    }
    let slots = value.as_array()?;
    if slots.len() > *slot_budget {
        return None;
    }
    *slot_budget -= slots.len();
    let mut captured = BTreeMap::new();
    for slot in slots {
        slot.as_object()?;
        let scene = match &slot["scene"] {
            Value::Null => 0,
            value => usize::try_from(value.as_u64()?).ok()?,
        };
        let mut clip = Clip::capture(slot, instrument, note_budget, controller_budget);
        if (instrument && !slot["audio"].is_null()) || (!instrument && !slot["audio"].is_object()) {
            return None;
        }
        clip.length_beats = slot["lengthBeats"].as_f64();
        clip.looped = false;
        clip.source = None;
        clip.active = true;
        if captured.insert(scene, clip).is_some() {
            return None;
        }
    }
    Some(captured)
}

fn capture_notes(value: &Value, budget: &mut usize) -> Option<Vec<SessionNote>> {
    let rows = if value.is_null() {
        &[][..]
    } else {
        value.as_array()?.as_slice()
    };
    if rows.len() > (*budget).min(MAX_NOTES_PER_CLIP) {
        return None;
    }
    *budget -= rows.len();
    rows.iter()
        .map(|row| {
            Some(SessionNote {
                pitch: u8::try_from(row["pitch"].as_u64()?).ok()?,
                // Session note writers omit the default start and velocity.
                start: row.get("start").map_or(Some(0.), Value::as_f64)?,
                length: row["length"].as_f64()?,
                velocity: row.get("velocity").map_or(Some(1.), Value::as_f64)?,
                articulation: row["articulation"]
                    .as_u64()
                    .and_then(|id| u32::try_from(id).ok())
                    .unwrap_or(0),
            })
        })
        .collect()
}

fn capture_controllers(value: &Value, budget: &mut usize) -> Option<Controllers> {
    let mut result = BTreeMap::new();
    if value.is_null() {
        return Some(result);
    }
    let curves = value.as_array()?;
    if curves.len() > MAX_CONTROLLER_CURVES_PER_CLIP {
        return None;
    }
    let mut points_left = (*budget).min(MAX_CONTROLLER_POINTS_PER_CLIP);
    for curve in curves {
        if !curve["channel"].is_null() && !matches!(curve["channel"].as_u64(), Some(0 | 1)) {
            continue;
        }
        let id = u16::try_from(curve["ctl"].as_u64()?)
            .ok()
            .filter(|id| *id <= 129)?;
        let beats = curve["beats"].as_array()?;
        let values = curve["values"].as_array()?;
        if beats.len() != values.len() || beats.len() > points_left {
            return None;
        }
        points_left -= beats.len();
        if beats.is_empty() {
            continue;
        }
        let points: Vec<_> = beats
            .iter()
            .zip(values)
            .map(|(beat, value)| {
                let value = value.as_f64()? as f32;
                value.is_finite().then_some(ControllerPoint {
                    beat: beat.as_f64()?,
                    value,
                })
            })
            .collect::<Option<_>>()?;
        if result.insert(id, points).is_some() {
            return None;
        }
    }
    *budget -= result.values().map(Vec::len).sum::<usize>();
    Some(result)
}

fn items(value: &Value) -> &[Value] {
    value.as_array().map_or(&[], Vec::as_slice)
}
