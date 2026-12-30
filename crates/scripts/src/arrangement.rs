// SPDX-License-Identifier: AGPL-3.0-only
// Clip, note and scene tool conventions adapted from Nota DAW Team and contributors (2026).

use std::collections::BTreeMap;

use ndms_project::ProjectDocument;
use ndms_session::{ClipLoop, SessionAudioDuration, SessionNote, TrackKind};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use crate::controller::{self, ControllerPoint};
use crate::sections::Sections;
use crate::wire::Edit;

mod consolidation;
pub(crate) mod launcher;
mod moves;

pub(crate) use moves::ClipMove;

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

type Controllers = BTreeMap<u16, ControllerLane>;

#[derive(Clone, Deserialize, Serialize)]
struct ControllerLane {
    points: Vec<ControllerPoint>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    curves: Vec<f64>,
}

#[derive(Clone, Default, Deserialize, Serialize)]
pub(crate) struct Arrangement {
    tracks: BTreeMap<u32, ClipTrack>,
    scene_count: Option<usize>,
    /// The project tempo. Moved audio is cut on it unless `tempo_lanes` plays another one.
    project_bpm: Option<f64>,
    /// The tempo lanes that audio plays on. None when they exceed the snapshot limit.
    tempo_lanes: Option<Value>,
    launcher: Option<Value>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) active_slots: Option<BTreeMap<u32, usize>>,
    /// What the owner's playback does with each slot. It stays as it was at the start of the run.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub(crate) slot_states: Vec<launcher::SlotState>,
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

#[derive(Clone, Default, Deserialize, Serialize)]
struct ClipTrack {
    order: usize,
    slots: Option<BTreeMap<usize, Clip>>,
    instrument: bool,
    launchable: bool,
    launcher: Option<Value>,
    midi_count: usize,
    clip_count: usize,
    clips: Vec<Clip>,
    #[serde(skip)]
    clips_unknown: bool,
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
    #[serde(default, skip_serializing_if = "Option::is_none")]
    loop_region: Option<ClipLoop>,
    active: bool,
    timing: Option<consolidation::Timing>,
    has_note_playback_data: bool,
    /// Imported audio that plays at its own seconds after a tempo change.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    keeps_timing: bool,
    source: Option<u64>,
    notes: Option<Vec<SessionNote>>,
    controllers: Option<Controllers>,
    /// The audio of a Session slot, as it reads once it is on the timeline.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    slot_audio: Option<Box<Clip>>,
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
        tempo_overridden: bool,
        tracks: impl Iterator<Item = (u32, &'a Value)>,
    ) -> Self {
        let manifest = document.manifest();
        let mut clip_budget = MAX_CLIPS;
        let mut copy_budget = MAX_COPY_METADATA_BYTES;
        let mut note_budget = MAX_NOTES;
        let mut controller_budget = MAX_CONTROLLER_POINTS;
        let mut timing_budget = MAX_NOTES;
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
                        let mut captured = Clip::capture(
                            clip,
                            is_midi,
                            &mut note_budget,
                            &mut controller_budget,
                            &mut timing_budget,
                        );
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
                    document,
                    &track["sessionSlots"],
                    instrument,
                    &mut slot_budget,
                    &mut slot_note_budget,
                    &mut slot_controller_budget,
                    &mut timing_budget,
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
                        clips_unknown: false,
                    },
                )
            })
            .collect();
        Self {
            tracks,
            scene_count,
            project_bpm: if manifest["transport"]["bpm"].is_null() {
                Some(120.)
            } else {
                manifest["transport"]["bpm"].as_f64()
            },
            tempo_lanes: moves::capture_clock(manifest, tempo_overridden),
            launcher,
            active_slots: None,
            slot_states: Vec::new(),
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
            self.slot_states.retain(|slot| slot.track != id);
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
        track.require_all_clips()?;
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
        track.require_known_clips()?;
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
        track.require_known_clips()?;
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
            .map(|(&ctl, lane)| ControllerInfo {
                ctl,
                name: controller::name(ctl),
                points: &lane.points,
            })
            .collect())
    }

    pub(crate) fn stage_twin_clip(&mut self, track_id: u32) -> Result<usize, &'static str> {
        self.require_current_clip_indices()?;
        let track = self.tracks.get_mut(&track_id).ok_or("unknown trackId")?;
        track.require_known_clips()?;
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

    pub(crate) fn stage(&mut self, edit: &Edit, bpm: f64) -> Result<EditResult, &'static str> {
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
                self.project_bpm = Some(*bpm);
                Ok(EditResult::Void)
            }
            Edit::ArrangementClipToSession {
                track_id,
                clip_index,
                scene,
            } => self.stage_arrangement_copy(*track_id, *clip_index, *scene, bpm),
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
                    let mut clip = slot.slot_audio.as_deref().cloned().ok_or(
                        "the Session audio needs a new script run before it can be copied",
                    )?;
                    if !slot.name.is_empty() {
                        clip.name.clone_from(&slot.name);
                    }
                    clip.start_beat = start_beat.max(0.);
                    track.require_all_clips()?;
                    track.clips.push(clip);
                    track.clip_count += 1;
                    return Ok(EditResult::Value(json!(track.clip_count - 1)));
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
                    .map(|(_, lane)| lane.points.len())
                    .sum();
                if kept + points.len() > MAX_CONTROLLER_POINTS_PER_CLIP {
                    return Err("clip controllers exceed the script snapshot limit");
                }
                if points.is_empty() {
                    curves.remove(&ctl);
                } else {
                    curves.insert(
                        ctl,
                        ControllerLane {
                            points,
                            curves: Vec::new(),
                        },
                    );
                }
                Ok(EditResult::Void)
            }
            Edit::MoveClip {
                track_id,
                clip_index,
                new_start_beat,
            } => self
                .move_clip(*track_id, *clip_index, new_start_beat.max(0.))
                .map(EditResult::ClipMoved),
            Edit::TrimClip {
                track_id,
                clip_index,
                new_start_beat,
                new_length_beats,
            } => {
                let clip = self.clip_mut(*track_id, *clip_index)?;
                let start = new_start_beat.max(0.);
                if !clip.is_midi {
                    let length = new_length_beats.max(0.25);
                    self.trim_audio(*track_id, *clip_index, start, length)?;
                    return Ok(EditResult::Void);
                }
                let offset = start - clip.start_beat;
                // Session trim detaches unlooped source data; looped clips shift the loop offset.
                if let Some(region) = &mut clip.loop_region {
                    region.offset += offset;
                    if region.duration.is_some() {
                        region.duration = Some(new_length_beats.max(0.25));
                    }
                } else if offset != 0. {
                    clip.source = None;
                    if let Some(timing) = &mut clip.timing {
                        timing.trim(offset);
                    }
                    if let Some(notes) = &mut clip.notes {
                        for note in notes {
                            note.start -= offset;
                        }
                    }
                    if let Some(curves) = &mut clip.controllers {
                        for point in curves.values_mut().flat_map(|lane| &mut lane.points) {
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
        let mut clip = Clip::capture(&metadata, false, &mut 0, &mut 0, &mut 0);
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
        bpm: f64,
    ) -> Result<EditResult, &'static str> {
        self.validate_scene(scene)?;
        let Some(track) = self.tracks.get_mut(&track_id) else {
            return Ok(EditResult::Unchanged(json!(false)));
        };
        track.require_known_clips()?;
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
        let slot_audio = (!clip.is_midi).then(|| {
            Box::new(Clip {
                loop_region: None,
                source: None,
                keeps_timing: false,
                active: true,
                ..clip.clone()
            })
        });
        let length = if clip.is_midi {
            clip.length_beats.ok_or("missing MIDI clip length")?
        } else {
            clip.audio_duration
                .ok_or("arrangement audio geometry is unavailable in the script snapshot")?
                .beats(bpm)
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
        clip.loop_region = None;
        clip.source = None;
        clip.slot_audio = slot_audio;
        track.insert_launcher_slot(scene, metadata)?;
        track.slots_mut()?.insert(scene, clip);
        Ok(EditResult::ArrangementClipCopy { length, bpm })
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
        self.slot_states.retain_mut(|slot| {
            layout
                .remap(slot.scene)
                .map(|scene| slot.scene = scene)
                .is_some()
        });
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
        if track_ids.len() > crate::wire::MAX_BATCH_ITEMS {
            return Err("too many tracks to consolidate");
        }
        if end <= start + 1e-9 || track_ids.is_empty() {
            return Ok(EditResult::Unchanged(json!([])));
        }
        if end > MAX_BEAT {
            return Err("consolidation range exceeds the beat limit");
        }
        enum Planned {
            Midi(Box<consolidation::Plan>),
            Audio(Vec<Clip>),
        }
        let mut plans = Vec::new();
        let mut renders_audio = false;
        let clip_count: usize = self.tracks.values().map(|track| track.clips.len()).sum();
        let mut resulting_count = clip_count;
        for track_id in track_ids
            .iter()
            .copied()
            .collect::<std::collections::BTreeSet<_>>()
        {
            // Nota skips ids of anything but instrument and audio tracks (ClipRangeOps.cpp:679-685).
            let Some(track) = self.tracks.get(&track_id).filter(|track| track.launchable) else {
                continue;
            };
            track.require_all_clips()?;
            if !track.instrument {
                if let Some(clips) = self.consolidated_audio(track, [start, end])? {
                    resulting_count =
                        resulting_count - (track.clip_count - track.midi_count) + clips.len();
                    renders_audio = true;
                    plans.push((track_id, Planned::Audio(clips)));
                }
                continue;
            }
            let Some(plan) = consolidation::plan(&track.clips[..track.midi_count], start, end)?
            else {
                continue;
            };
            resulting_count = resulting_count - plan.replacements.len()
                + 1
                + plan
                    .replacements
                    .iter()
                    .map(|(_, pieces)| pieces.len())
                    .sum::<usize>();
            plans.push((track_id, Planned::Midi(Box::new(plan))));
        }

        if resulting_count > clip_count.max(MAX_CLIPS) {
            return Err("consolidated clips exceed the script snapshot limit");
        }
        let mut placed = Vec::with_capacity(plans.len());
        for (track_id, plan) in plans {
            let track = self.tracks.get_mut(&track_id).expect("planned clip track");
            let clip_index = match plan {
                Planned::Midi(plan) => {
                    for (index, pieces) in plan.replacements.into_iter().rev() {
                        track.midi_count = track.midi_count - 1 + pieces.len();
                        track.clip_count = track.clip_count - 1 + pieces.len();
                        track.clips.splice(index..=index, pieces);
                    }
                    track.insert_midi(plan.merged)?
                }
                Planned::Audio(clips) => {
                    track.clips.splice(track.midi_count.., clips);
                    track.clip_count = track.clips.len();
                    track.clip_count - 1
                }
            };
            placed.push((
                track.order,
                json!({"trackId": track_id, "clipIndex": clip_index}),
            ));
        }
        if placed.is_empty() {
            return Ok(EditResult::Unchanged(json!([])));
        }
        placed.sort_by_key(|(order, _)| *order);
        Ok(EditResult::Consolidated {
            placed: placed.into_iter().map(|(_, item)| item).collect(),
            renders_audio,
        })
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
                track.require_known_clips()?;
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
        let missing = "unknown or unavailable clip index";
        let track = self.tracks.get_mut(&track_id).ok_or(missing)?;
        track.require_known_clips()?;
        track.clips.get_mut(clip_index).ok_or(missing)
    }
}

pub(crate) enum EditResult {
    Void,
    Value(Value),
    Unchanged(Value),
    #[cfg_attr(
        not(feature = "worker"),
        expect(
            dead_code,
            reason = "only the worker stages the automation that follows"
        )
    )]
    ClipMoved(ClipMove),
    ArrangementClipCopy {
        length: f64,
        bpm: f64,
    },
    Consolidated {
        placed: Value,
        renders_audio: bool,
    },
    CaptureScene {
        at: usize,
        active: BTreeMap<u32, usize>,
    },
}

impl EditResult {
    pub(crate) fn into_reply(self) -> (bool, Option<Value>) {
        match self {
            Self::Void | Self::ClipMoved(_) => (true, None),
            Self::Value(value) => (true, Some(value)),
            Self::Unchanged(value) => (false, Some(value)),
            Self::ArrangementClipCopy { .. } => (true, Some(json!(true))),
            Self::Consolidated { placed, .. } => (true, Some(placed)),
            Self::CaptureScene { at, .. } => (true, Some(json!(at))),
        }
    }
}

impl ClipTrack {
    fn require_known_clips(&self) -> Result<(), &'static str> {
        if self.clips_unknown {
            return Err(
                "the clips of this track need a new script run after a move the snapshot cannot follow",
            );
        }
        Ok(())
    }

    fn require_all_clips(&self) -> Result<(), &'static str> {
        self.require_known_clips()?;
        if self.clips.len() != self.clip_count {
            return Err("clip overview exceeds its size limit");
        }
        Ok(())
    }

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
        self.require_all_clips()?;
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
            loop_region: None,
            active: true,
            timing: Some(consolidation::Timing::default()),
            has_note_playback_data: false,
            keeps_timing: false,
            source: None,
            notes: Some(Vec::new()),
            controllers: Some(BTreeMap::new()),
            slot_audio: None,
        }
    }

    fn capture(
        clip: &Value,
        is_midi: bool,
        note_budget: &mut usize,
        controller_budget: &mut usize,
        timing_budget: &mut usize,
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
            loop_region: clip["loop"].as_object().map(|_| ClipLoop {
                begin: clip["loop"]["begin"].as_f64().unwrap_or(0.),
                end: clip["loop"]["end"].as_f64().unwrap_or(0.),
                offset: clip["loop"]["offset"].as_f64().unwrap_or(0.),
                duration: clip["loop"]["duration"].as_f64(),
            }),
            active: clip["active"].as_bool() == Some(true),
            timing: consolidation::Timing::capture(clip, timing_budget),
            source: clip["clipSourceId"].as_u64().filter(|id| *id != 0),
            has_note_playback_data,
            keeps_timing: !clip["retainedTiming"].is_null(),
            notes,
            controllers: is_midi
                .then(|| capture_controllers(&clip["controllers"], controller_budget))
                .flatten(),
            slot_audio: None,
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
    document: &ProjectDocument,
    value: &Value,
    instrument: bool,
    slot_budget: &mut usize,
    note_budget: &mut usize,
    controller_budget: &mut usize,
    timing_budget: &mut usize,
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
        let mut clip = Clip::capture(
            slot,
            instrument,
            note_budget,
            controller_budget,
            timing_budget,
        );
        if (instrument && !slot["audio"].is_null()) || (!instrument && !slot["audio"].is_object()) {
            return None;
        }
        if !instrument {
            let mut audio = Clip::capture(&slot["audio"], false, &mut 0, &mut 0, &mut 0);
            // The copy drops these, and the slot's own name wins.
            audio.loop_region = None;
            audio.keeps_timing = false;
            audio.source = None;
            audio.active = true;
            audio.audio_duration = SessionAudioDuration::capture(document, &slot["audio"]);
            audio.slot_fields = launcher::capture_arrangement_slot(slot, false);
            if !slot["name"].is_null() {
                audio.name.clone_from(&clip.name);
            }
            clip.slot_audio = Some(Box::new(audio));
        }
        clip.length_beats = slot["lengthBeats"].as_f64();
        clip.loop_region = None;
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
        let id = u16::try_from(curve.get("ctl").map_or(Some(64), Value::as_u64)?)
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
        let shapes = items(&curve["curves"]);
        if shapes.len() > points.len() {
            return None;
        }
        let curves = shapes
            .iter()
            .map(Value::as_f64)
            .collect::<Option<Vec<_>>>()?;
        if result
            .insert(id, ControllerLane { points, curves })
            .is_some()
        {
            return None;
        }
    }
    *budget -= result.values().map(|lane| lane.points.len()).sum::<usize>();
    Some(result)
}

fn items(value: &Value) -> &[Value] {
    value.as_array().map_or(&[], Vec::as_slice)
}
