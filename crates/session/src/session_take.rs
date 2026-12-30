// SPDX-License-Identifier: AGPL-3.0-only
// Copyright (c) 2026 Nota DAW Team and contributors. See AUTHORS and LICENSES/.

use std::{borrow::Cow, path::Path};

use ndms_transport::TempoMap;
use serde_json::{Value, json};

use crate::{
    ProjectSession, RecordedPass, SessionError, Stamp, TrackId, session_scenes::fixed_take_beats,
};

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum SessionTakeKind {
    Audio,
    Midi,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct SessionTakeFollow {
    pub scene: usize,
    pub quantum: Option<f64>,
}

#[derive(Clone, Copy, Debug)]
pub struct SessionTakePlan {
    pub stamp: Stamp,
    pub track: TrackId,
    pub track_index: usize,
    pub scene: usize,
    pub kind: SessionTakeKind,
    pub rate: u32,
    pub capture_frame: u64,
    pub count_in_frames: u64,
    pub start_frame: u64,
    pub stop_frame: Option<u64>,
    pub start_beat: f64,
    /// Frames that song loop wraps had already taken off the transport at `capture_frame`.
    /// Every frame of the plan runs on from there without wrapping.
    pub looped_frames: u64,
    pub follow: Option<SessionTakeFollow>,
    /// The length of the clip that the slot already holds. An audio take replaces its
    /// recording, and a MIDI take adds to it (EngineSession.cpp:492-506, 536-564).
    held_length: Option<f64>,
    fixed_length: Option<f64>,
    own_length: bool,
    rounding: f64,
}

pub enum SessionTakeMaterial<'a> {
    Audio { root: &'a Path, sample: &'a Path },
    Midi { clip: Value },
}

impl SessionTakePlan {
    pub fn first_armed_empty_track(session: &ProjectSession, scene: usize) -> Option<TrackId> {
        let tracks = session.document().manifest()["tracks"].as_array()?;
        (0..tracks.len())
            .filter_map(|index| session.track_id(index))
            .find(|track| {
                take_slot(session, *track, scene)
                    .is_ok_and(|(index, _, held)| tracks[index]["armed"] == true && held.is_none())
            })
    }

    /// A take of either kind that waits for the launch quantum, as a retake does.
    pub fn new(
        session: &ProjectSession,
        track: TrackId,
        scene: usize,
        rate: u32,
        capture_frame: u64,
    ) -> Result<Self, SessionError> {
        Self::at(session, track, scene, rate, capture_frame, None, false)
    }

    pub fn from_stop(
        session: &ProjectSession,
        track: TrackId,
        scene: usize,
        rate: u32,
        frame: u64,
        count_in_frames: u64,
    ) -> Result<Self, SessionError> {
        Self::at(
            session,
            track,
            scene,
            rate,
            frame,
            Some(count_in_frames),
            false,
        )
    }

    /// A take started by hand over running playback. Audio is captured at once. MIDI plays the
    /// slot that it records into, so it waits for the launch quantum.
    pub fn while_playing(
        session: &ProjectSession,
        track: TrackId,
        scene: usize,
        rate: u32,
        capture_frame: u64,
    ) -> Result<Self, SessionError> {
        Self::at(session, track, scene, rate, capture_frame, None, true)
    }

    /// The same take, started on the frame where playback launches its slot. The frame counts
    /// on the plan's clock, so it runs on while the song loops.
    pub fn launched_at(self, session: &ProjectSession, frame: u64) -> Result<Self, SessionError> {
        let at = |count_in_frames| {
            Self::at(
                session,
                self.track,
                self.scene,
                self.rate,
                frame,
                count_in_frames,
                false,
            )
        };
        let mut plan = at(None)?;
        if plan.start_frame != frame {
            // The launch is off the quantum grid.
            plan = at(Some(0))?;
        }
        Ok(Self {
            stamp: self.stamp,
            capture_frame: self.capture_frame,
            looped_frames: self.looped_frames,
            ..plan
        })
    }

    fn at(
        session: &ProjectSession,
        track: TrackId,
        scene: usize,
        rate: u32,
        capture_frame: u64,
        count_in_frames: Option<u64>,
        audio_at_once: bool,
    ) -> Result<Self, SessionError> {
        if rate == 0 {
            return Err(SessionError::InvalidEdit("invalid recording rate"));
        }
        let project = session.document().manifest();
        let tracks = &project["tracks"];
        let (track_index, kind, held) = take_slot(session, track, scene)?;
        let held_length = held.map(slot_length);
        let tempo = session
            .playback_tempo()
            .map_err(|_| SessionError::InvalidEdit("invalid recording tempo"))?;
        let beat = tempo.frame_to_beat(capture_frame, rate);
        let transport = &project["session"];
        let quant = transport["launchQuant"].as_f64().unwrap_or(4.0);
        // An overdub plays the clip, which launches on its own quantum when it has one.
        let start_quant = held
            .filter(|_| kind == SessionTakeKind::Midi)
            .and_then(|row| row["quant"].as_f64())
            .filter(|quant| *quant >= 0.0)
            .unwrap_or(quant);
        let start_beat = if start_quant > 0.0
            && count_in_frames.is_none()
            && !(audio_at_once && kind == SessionTakeKind::Audio)
        {
            let nearest = (beat / start_quant).round() * start_quant;
            let next = if tempo.beat_to_frame(nearest, rate) == capture_frame {
                nearest
            } else {
                (beat / start_quant - 1e-9).ceil() * start_quant
            };
            // A waiting slot starts at the loop seam when the song wraps before its quantum.
            song_loop_end(&project["transport"])
                .filter(|&end| tempo.beat_to_frame(end, rate) > capture_frame)
                .map_or(next, |end| next.min(end))
        } else {
            beat
        };
        if !start_beat.is_finite() {
            return Err(SessionError::InvalidEdit("invalid recording boundary"));
        }
        let start_frame = tempo.beat_to_frame(start_beat, rate).max(capture_frame);
        // The slot's own take length and landing rule belong to a take into an empty slot.
        let of_empty_slot = |rows| match held {
            Some(_) => &Value::Null,
            None => at_scene(rows, scene),
        };
        let setting = of_empty_slot(&tracks[track_index]["sessionTakeLengths"]);
        let mode = setting["mode"].as_u64().unwrap_or(0);
        let fixed_length = match mode {
            1 => None,
            2 => Some(fixed_take_beats(
                project,
                setting["bars"].as_f64().unwrap_or(0.0),
                setting["beats"].as_f64().unwrap_or(0.0),
            )),
            _ => transport["recordLength"]
                .as_f64()
                .filter(|length| *length > 0.0),
        };
        let stop_frame = fixed_length.map(|length| tempo.beat_to_frame(start_beat + length, rate));
        if stop_frame.is_some_and(|stop| stop <= start_frame) {
            return Err(SessionError::InvalidEdit(
                "recording length is below one frame",
            ));
        }
        let count_in_frames = count_in_frames.unwrap_or_default();
        if stop_frame
            .unwrap_or(start_frame)
            .checked_add(count_in_frames)
            .is_none()
        {
            return Err(SessionError::InvalidEdit("recording clock overflow"));
        }
        let rule = of_empty_slot(&tracks[track_index]["sessionLandingRules"]);
        let destination = match rule["action"].as_u64() {
            Some(1) => Some((scene + 1) % scene_count(project)),
            Some(2) => rule["targetScene"]
                .as_u64()
                .and_then(|v| usize::try_from(v).ok()),
            _ => None,
        };
        let follow = destination
            .filter(|&scene| scene < scene_count(project) && transport["follow"] != false)
            .map(|scene| SessionTakeFollow {
                scene,
                quantum: rule["quantBeats"]
                    .as_f64()
                    .filter(|value| (0.0..=32.0).contains(value)),
            });
        Ok(Self {
            stamp: session.stamp(),
            track,
            track_index,
            scene,
            kind,
            rate,
            capture_frame,
            count_in_frames,
            start_frame,
            stop_frame,
            start_beat,
            looped_frames: 0,
            held_length,
            fixed_length,
            own_length: mode == 2,
            // EngineSessionSlots.cpp roundedTakeBeats.
            rounding: if quant >= 1.0 { quant } else { 4.0 },
            follow,
        })
    }

    /// The length that ends this take by itself.
    pub fn fixed_length(&self) -> Option<f64> {
        self.fixed_length
    }

    /// Place the plan on an output clock that has already looped.
    pub fn after_loops(mut self, frames: u64) -> Self {
        self.looped_frames = frames;
        self
    }

    /// What a take into this slot would record over, for the owner to approve.
    pub fn records_over(
        session: &ProjectSession,
        track: TrackId,
        scene: usize,
    ) -> Option<SessionTakeKind> {
        let (_, kind, held) = take_slot(session, track, scene).ok()?;
        held.map(|_| kind)
    }

    /// The loop that a MIDI take records over, when its slot already holds a clip.
    pub fn overdub_length(&self) -> Option<f64> {
        self.held_length
            .filter(|_| self.kind == SessionTakeKind::Midi)
    }

    /// The clip that the take records over.
    pub fn held_clip<'a>(&self, session: &'a ProjectSession) -> Option<&'a Value> {
        take_slot(session, self.track, self.scene).ok()?.2
    }

    pub fn clip_length(&self, tempo: &TempoMap, stop: u64) -> Option<f64> {
        let beats = tempo.frame_to_beat(stop, self.rate) - self.start_beat;
        self.recorded_length(beats, stop)
    }

    /// The slot length of a take that had recorded `beats` when it stopped at frame `stop`.
    pub fn recorded_length(&self, beats: f64, stop: u64) -> Option<f64> {
        if stop <= self.start_frame {
            return None;
        }
        if let Some(length) = self.overdub_length() {
            return Some(length);
        }
        if let Some(length) = self.fixed_length
            && (!self.own_length || self.stop_frame.is_some_and(|end| stop >= end))
        {
            return Some(length);
        }
        let bars = (beats.max(0.0) / self.rounding).round().max(1.0) * self.rounding;
        Some(self.fixed_length.map_or(bars, |limit| limit.min(bars)))
    }
}

impl ProjectSession {
    /// Lands a capture in its slot as one undoable edit. Over a clip, the row keeps every
    /// setting that the take does not record.
    pub fn commit_session_take(
        &mut self,
        plan: &SessionTakePlan,
        length: f64,
        material: SessionTakeMaterial<'_>,
    ) -> Result<Stamp, SessionError> {
        self.commit_session_take_lane(plan, length, material, None)
    }

    /// Land another slot in the same undo step when its previous landing is still current.
    pub fn commit_session_take_lane(
        &mut self,
        plan: &SessionTakePlan,
        length: f64,
        material: SessionTakeMaterial<'_>,
        previous_landing: Option<Stamp>,
    ) -> Result<Stamp, SessionError> {
        self.commit_session_take_lane_with_automation(
            plan,
            length,
            material,
            previous_landing,
            &RecordedPass::default(),
        )
    }

    /// Land the slot and any MIDI controller automation from its capture together.
    pub fn commit_session_take_lane_with_automation(
        &mut self,
        plan: &SessionTakePlan,
        length: f64,
        material: SessionTakeMaterial<'_>,
        previous_landing: Option<Stamp>,
        pass: &RecordedPass,
    ) -> Result<Stamp, SessionError> {
        self.check_stamp(plan.stamp)?;
        if previous_landing.is_some_and(|stamp| stamp != self.stamp() || !self.can_undo()) {
            return Err(SessionError::InvalidEdit("Session take history changed"));
        }
        let (track, kind, held) = take_slot(self, plan.track, plan.scene)?;
        let over_clip = held.is_some();
        if track != plan.track_index
            || kind != plan.kind
            || held.map(slot_length) != plan.held_length
            || !length.is_finite()
            || length <= 0.0
        {
            return Err(SessionError::InvalidEdit(
                "recording target or length changed",
            ));
        }
        let mut preview = self.build_preview(
            plan.stamp,
            |candidate| {
                let mut slot = json!({"scene":plan.scene,"lengthBeats":length,"loop":true});
                match (kind, material) {
                    (SessionTakeKind::Audio, SessionTakeMaterial::Audio { root, sample }) => {
                        let approved = candidate.document.with_sample_file(root, sample)?;
                        let file = sample.canonicalize()?;
                        let (_, file) = approved
                            .sample_files()
                            .find(|(_, path)| *path == file)
                            .ok_or(SessionError::InvalidEdit(
                                "staged recording asset not found",
                            ))?;
                        let reference = file
                            .to_str()
                            .ok_or(SessionError::InvalidEdit("invalid recording path"))?;
                        slot["audio"] = json!({
                            "sample":reference,"startBeat":0.0,"active":true,
                            "sourceOffsetFrames":0,"gain":1.0,
                        });
                        candidate.document = Cow::Owned(approved);
                    }
                    (SessionTakeKind::Midi, SessionTakeMaterial::Midi { clip }) => {
                        pass.apply_midi_automation_to_track(&mut candidate.manifest, track)?;
                        for key in ["notes", "controllers", "events"] {
                            if let Some(rows) = clip.get(key) {
                                slot[key] = rows.clone();
                            }
                        }
                        if slot["notes"].is_null() {
                            slot["notes"] = json!([]);
                        }
                    }
                    _ => {
                        return Err(SessionError::InvalidEdit(
                            "recording type does not match the slot",
                        ));
                    }
                }
                let place = crate::session_slots::Slot::resolve(candidate, plan.track, plan.scene)?;
                if over_clip {
                    place.record_over(candidate, slot)
                } else {
                    place.insert(candidate, slot)
                }
            },
            false,
        )?;
        preview.record_history = previous_landing.is_none();
        self.commit_preview(preview)
    }
}

fn song_loop_end(transport: &Value) -> Option<f64> {
    let end = transport["loopEnd"].as_f64()?;
    (transport["loopOn"] == true && end > transport["loopStart"].as_f64()?).then_some(end)
}

fn scene_count(project: &Value) -> usize {
    project["sceneCount"]
        .as_u64()
        .and_then(|n| usize::try_from(n).ok())
        .unwrap_or(8)
}

fn at_scene(rows: &Value, scene: usize) -> &Value {
    rows.as_array()
        .and_then(|rows| {
            rows.iter()
                .find(|row| row["scene"].as_u64() == Some(scene as u64))
        })
        .unwrap_or(&Value::Null)
}

/// EngineSession.cpp and RecordingMidiFold.cpp:221 read a missing length as one bar of 4.
fn slot_length(row: &Value) -> f64 {
    row["lengthBeats"]
        .as_f64()
        .filter(|length| *length > 0.0)
        .unwrap_or(4.0)
}

/// The slot that a take records into and the clip that it holds. As in
/// EngineSession.cpp:442-590, the track does not have to be armed.
fn take_slot(
    session: &ProjectSession,
    track: TrackId,
    scene: usize,
) -> Result<(usize, SessionTakeKind, Option<&Value>), SessionError> {
    let project = session.document().manifest();
    let index = session
        .track_index(track)
        .ok_or(SessionError::InvalidEdit("track unavailable"))?;
    let row = &project["tracks"][index];
    let kind = match row["type"].as_u64().unwrap_or(0) {
        0 => SessionTakeKind::Audio,
        1 => SessionTakeKind::Midi,
        _ => {
            return Err(SessionError::InvalidEdit(
                "track cannot record Session takes",
            ));
        }
    };
    if scene >= scene_count(project) {
        return Err(SessionError::InvalidEdit("session scene does not exist"));
    }
    let held = at_scene(&row["sessionSlots"], scene);
    Ok((index, kind, (!held.is_null()).then_some(held)))
}

#[cfg(test)]
mod tests {
    use super::*;
    use ndms_project::ProjectDocument;
    use serde_json::json;

    #[test]
    fn a_waiting_take_starts_at_the_loop_seam_when_the_song_wraps_first() {
        // SessionPlayer.cpp:47 starts every waiting slot at the seam.
        let start = |quant: f64, from: f64, song_loop: Option<(f64, f64)>| {
            let (first, last) = song_loop.unwrap_or_default();
            let document = ProjectDocument::new()
                .with_manifest(json!({
                    "formatVersion":39,"sceneCount":1,"session":{"launchQuant":quant},
                    "transport":{"bpm":120,"loopOn":song_loop.is_some(),"loopStart":first,"loopEnd":last},
                    "tracks":[{"type":0,"armed":true,"inputFirst":1,"inputWidth":1}]
                }))
                .unwrap();
            let session = ProjectSession::new(document);
            let track = session.track_id(0).unwrap();
            let plan =
                SessionTakePlan::new(&session, track, 0, 48_000, (from * 24_000.0) as u64).unwrap();
            assert_eq!(plan.looped_frames, 0);
            assert_eq!(plan.after_loops(72_000).looped_frames, 72_000);
            assert_eq!(plan.after_loops(72_000).start_frame, plan.start_frame);
            plan.start_frame as f64 / 24_000.0
        };
        for (quant, from, song_loop, expected) in [
            (4.0, 1.0, None, 4.0),
            (4.0, 1.0, Some((0.0, 3.0)), 3.0),
            (4.0, 1.0, Some((0.0, 4.0)), 4.0),
            (4.0, 1.0, Some((0.0, 8.0)), 4.0),
            // The playhead is past the loop, so the song does not wrap.
            (4.0, 5.0, Some((0.0, 3.0)), 8.0),
            (4.0, 1.0, Some((3.0, 3.0)), 4.0),
            (0.0, 1.0, Some((0.0, 3.0)), 1.0),
        ] {
            assert_eq!(start(quant, from, song_loop), expected, "{quant} {from}");
        }
    }
}
