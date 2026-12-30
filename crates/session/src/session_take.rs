// SPDX-License-Identifier: AGPL-3.0-only
// Copyright (c) 2026 Nota DAW Team and contributors. See AUTHORS and LICENSES/.

use std::{borrow::Cow, path::Path};

use ndms_transport::{LoopedTempo, TempoMap};
use serde_json::{Value, json};

use crate::{
    ClipId, ProjectSession, RecordedPass, SessionError, Stamp, TrackId,
    session_scenes::fixed_take_beats,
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
    /// The beats of the song loop. The plan's frames run on through it, and its beats with them.
    song_loop: Option<[f64; 2]>,
    pub follow: Option<SessionTakeFollow>,
    /// The length of the clip that the slot already holds. Audio replaces it and MIDI adds to it.
    recorded_over: Option<f64>,
    /// That clip. Another one of the same length may take its place while the take records.
    recorded_clip: Option<ClipId>,
    /// The frame on which the clip under an overdub started, when that is not `start_frame`. An
    /// unquantized launch waits for the next audio block.
    pub overdub_start: Option<u64>,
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
            .filter(|index| tracks[*index]["armed"] == true)
            .filter_map(|index| session.track_id(index))
            .find(|track| matches!(take_slot(session, *track, scene), Ok((_, _, None))))
    }

    /// What a take into this slot would change: a MIDI clip gains notes, an audio clip is replaced.
    pub fn changes_clip(
        session: &ProjectSession,
        track: TrackId,
        scene: usize,
    ) -> Option<SessionTakeKind> {
        let (_, kind, clip) = take_slot(session, track, scene).ok()?;
        clip.map(|_| kind)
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
        by_hand: bool,
    ) -> Result<Self, SessionError> {
        if rate == 0 {
            return Err(SessionError::InvalidEdit("invalid recording rate"));
        }
        let project = session.document().manifest();
        let tracks = &project["tracks"];
        let (track_index, kind, recorded_over) = take_slot(session, track, scene)?;
        let tempo = session
            .playback_tempo()
            .map_err(|_| SessionError::InvalidEdit("invalid recording tempo"))?;
        let beat = tempo.frame_to_beat(capture_frame, rate);
        let song_loop = song_loop(&project["transport"]);
        let transport = &project["session"];
        let song_quant = launch_quant(project);
        // The clip that a take adds to is launched, on its own quantum when it has one. Slots that
        // start together share the song's.
        let quant = at_scene(&tracks[track_index]["sessionSlots"], scene)["quant"]
            .as_f64()
            .filter(|quant| by_hand && kind == SessionTakeKind::Midi && *quant >= 0.0)
            .unwrap_or(song_quant);
        let start_beat = if quant > 0.0
            && count_in_frames.is_none()
            && !(by_hand && kind == SessionTakeKind::Audio)
        {
            let nearest = (beat / quant).round() * quant;
            let next = if tempo.beat_to_frame(nearest, rate) == capture_frame {
                nearest
            } else {
                (beat / quant - 1e-9).ceil() * quant
            };
            // A waiting slot starts at the loop seam when the song wraps before its quantum.
            song_loop
                .map(|[_, end]| end)
                .filter(|&end| tempo.beat_to_frame(end, rate) > capture_frame)
                .map_or(next, |end| next.min(end))
        } else {
            beat
        };
        if !start_beat.is_finite() {
            return Err(SessionError::InvalidEdit("invalid recording boundary"));
        }
        let start_frame = tempo.beat_to_frame(start_beat, rate).max(capture_frame);
        let setting = at_scene(&tracks[track_index]["sessionTakeLengths"], scene);
        // The slot's own take length and landing rule are for a clip it does not hold yet
        // (EngineSession.cpp 501-510 and 538-567).
        let mode = match recorded_over {
            Some(_) => 0,
            None => setting["mode"].as_u64().unwrap_or(0),
        };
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
        let running = LoopedTempo::new(tempo, rate, song_loop, start_frame);
        let stop_frame = fixed_length.map(|length| running.frame(start_beat + length));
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
        let follow = landing_rule(project, track_index, scene).filter(|_| recorded_over.is_none());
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
            song_loop,
            recorded_over,
            recorded_clip: session.session_clip_id(track, scene),
            overdub_start: None,
            fixed_length,
            own_length: mode == 2,
            rounding: rounding(project),
            follow,
        })
    }

    /// The length of the clip that plays while a MIDI take adds to it.
    pub fn overdub_length(&self) -> Option<f64> {
        self.recorded_over
            .filter(|_| self.kind == SessionTakeKind::Midi)
    }

    /// Keep a take that is recording on the edited project. Returns false once its track is
    /// gone. Its start and its length stay, but the launch quantum and the landing rule count
    /// when it lands (Nota EngineSessionSlots.cpp 144-148 and 640-667).
    pub fn follow_edit(&mut self, session: &ProjectSession) -> bool {
        let Some(index) = session.track_index(self.track) else {
            return false;
        };
        let project = session.document().manifest();
        self.stamp = session.stamp();
        self.track_index = index;
        self.rounding = rounding(project);
        self.follow =
            landing_rule(project, index, self.scene).filter(|_| self.recorded_over.is_none());
        true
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

    /// The song's tempo on the plan's clock, which runs on while the song loops.
    pub fn running_tempo(&self, tempo: TempoMap) -> LoopedTempo {
        LoopedTempo::new(tempo, self.rate, self.song_loop, self.start_frame)
    }

    pub fn clip_length(&self, tempo: &TempoMap, stop: u64) -> Option<f64> {
        let beats = self.recorded_beats(&self.running_tempo(tempo.clone()), stop);
        self.recorded_length(beats, stop)
    }

    /// The beats that the take has recorded at `frame`. MIDI counts those that its slot played,
    /// and audio its frames at the tempo of the moment (Nota ea4778c2 EngineRecordingAudio.cpp
    /// 263-268).
    pub fn recorded_beats(&self, tempo: &LoopedTempo, frame: u64) -> f64 {
        if self.kind == SessionTakeKind::Audio && tempo.map().has_tempo_lane() {
            let frames = frame.saturating_sub(self.start_frame);
            return frames as f64 * tempo.bpm(frame) / (60.0 * f64::from(self.rate));
        }
        (tempo.beat(frame) - self.start_beat).max(0.0)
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
    /// Lands a capture in the slot it was planned for as one undoable edit. A MIDI clip that takes
    /// over a filled slot holds the notes and controllers of both.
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
        let target = (plan.track_index, plan.kind, plan.recorded_over);
        if take_slot(self, plan.track, plan.scene)? != target
            || self.session_clip_id(plan.track, plan.scene) != plan.recorded_clip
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
                let target =
                    crate::session_slots::Slot::resolve(candidate, plan.track, plan.scene)?;
                // The clip that is recorded over keeps its name, color and launch settings
                // (EngineRecordingAudio.cpp 256-277 and RecordingMidiFold.cpp 226-254).
                let mut slot = match plan.recorded_over {
                    Some(_) => target.clip(candidate)?.clone(),
                    None => json!({"loop":true}),
                };
                slot["scene"] = json!(plan.scene);
                if plan.overdub_length().is_none() {
                    slot["lengthBeats"] = json!(length);
                }
                match (plan.kind, material) {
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
                        pass.apply_midi_automation_to_track(
                            &mut candidate.manifest,
                            plan.track_index,
                        )?;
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
                match plan.recorded_over {
                    Some(_) => target.replace(candidate, slot),
                    None => target.insert(candidate, slot),
                }
            },
            false,
        )?;
        preview.record_history = previous_landing.is_none();
        self.commit_preview(preview)
    }
}

fn song_loop(transport: &Value) -> Option<[f64; 2]> {
    let end = transport["loopEnd"].as_f64()?;
    let start = transport["loopStart"].as_f64()?;
    (transport["loopOn"] == true && end > start).then_some([start, end])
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

fn launch_quant(project: &Value) -> f64 {
    project["session"]["launchQuant"].as_f64().unwrap_or(4.0)
}

/// EngineSessionSlots.cpp roundedTakeBeats.
fn rounding(project: &Value) -> f64 {
    Some(launch_quant(project))
        .filter(|quant| *quant >= 1.0)
        .unwrap_or(4.0)
}

/// The scene that starts when a take lands in this slot.
fn landing_rule(project: &Value, track: usize, scene: usize) -> Option<SessionTakeFollow> {
    let rule = at_scene(&project["tracks"][track]["sessionLandingRules"], scene);
    let destination = match rule["action"].as_u64() {
        Some(1) => Some((scene + 1) % scene_count(project)),
        Some(2) => rule["targetScene"]
            .as_u64()
            .and_then(|v| usize::try_from(v).ok()),
        _ => None,
    };
    destination
        .filter(|&scene| scene < scene_count(project) && project["session"]["follow"] != false)
        .map(|scene| SessionTakeFollow {
            scene,
            quantum: rule["quantBeats"]
                .as_f64()
                .filter(|value| (0.0..=32.0).contains(value)),
        })
}

/// Any audio or MIDI track records into its slots, armed or not (Nota's EngineSession.cpp:434-600).
/// A filled slot gives the length of its clip.
fn take_slot(
    session: &ProjectSession,
    track: TrackId,
    scene: usize,
) -> Result<(usize, SessionTakeKind, Option<f64>), SessionError> {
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
    let clip = at_scene(&row["sessionSlots"], scene);
    if clip.is_null() {
        return Ok((index, kind, None));
    }
    if clip["audio"].is_null() == (kind == SessionTakeKind::Audio) {
        return Err(SessionError::MalformedField("sessionSlots.audio"));
    }
    Ok((index, kind, Some(clip_beats(clip))))
}

/// The length of a Session clip. One without a usable length is four beats long.
pub(crate) fn clip_beats(clip: &Value) -> f64 {
    clip["lengthBeats"]
        .as_f64()
        .filter(|beats| *beats > 0.0)
        .unwrap_or(4.0)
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
