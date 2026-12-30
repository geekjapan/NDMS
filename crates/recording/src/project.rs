// SPDX-License-Identifier: AGPL-3.0-only
// Copyright (c) 2026 Nota DAW Team and contributors. See AUTHORS and LICENSES/.
// Take and MIDI pass semantics follow Nota ea4778c2.

use std::collections::{BTreeMap, BTreeSet, VecDeque};
use std::ops::{Range, RangeInclusive};
use std::path::Path;
use std::sync::Arc;

use ndms_midi::{ExpressionDimension, MidiEventKind};
use ndms_project::ProjectDocument;
use ndms_session::{
    AutomationBreakpoint, Command, MAX_BUILTIN_AUTOMATION_POINTS, ProjectSession,
    RecordedParameters, RecordedPass, SessionTakeFollow, SessionTakeKind, SessionTakeMaterial,
    SessionTakePlan, Stamp,
};
use ndms_transport::{LoopedTempo, TempoMap};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use crate::spool::{Event, Recording, Take};
use crate::{
    InputTime, LaneLead, LoopClock, MidiMode, RecordingConfig, RecordingError, SessionSpan,
    SessionWrap, SlotTempo, TempoLane,
};

/// The length of a note that ends before the beat it started on, as Nota's foldMidiLane gives it.
pub const RETURNED_NOTE_BEATS: f64 = 0.1;

/// The editable clip under the punch cursor, shared by the live roll and final placement.
pub fn midi_recording_target(clips: &[Value], cue: f64) -> Option<usize> {
    clips.iter().position(|clip| {
        let start = clip["startBeat"].as_f64().unwrap_or(0.0);
        let end = start + clip["lengthBeats"].as_f64().unwrap_or(0.0);
        (start..end).contains(&cue)
            && clip["active"].as_bool().unwrap_or(true)
            && clip["loop"].is_null()
            && clip["clipSourceId"].is_null()
    })
}

impl Recording {
    fn take_tempo(&self, document: &ProjectDocument) -> Result<TempoMap, RecordingError> {
        Ok(match self.manual_bpm {
            Some(bpm) => TempoMap::constant(bpm)?,
            None => TempoMap::from_manifest(document.manifest())?,
        })
    }

    /// Lands a single take in its original Session slot without saving another bundle.
    pub fn commit_session_slot(
        &self,
        session: &mut ProjectSession,
        plan: &SessionTakePlan,
    ) -> Result<(Stamp, Option<SessionTakeFollow>), RecordingError> {
        self.commit_session_slot_lane(session, plan, None)
    }

    pub fn commit_session_slot_lane(
        &self,
        session: &mut ProjectSession,
        plan: &SessionTakePlan,
        previous_landing: Option<Stamp>,
    ) -> Result<(Stamp, Option<SessionTakeFollow>), RecordingError> {
        if let Some(moved) = self.on_project_tracks() {
            return moved.commit_session_slot_lane(session, plan, previous_landing);
        }
        let selected = &self.takes[self.selected_take().ok_or(RecordingError::Empty)?];
        if self.config.generation != plan.stamp.generation
            || self.config.sample_rate != plan.rate
            || selected.start_frame != plan.start_frame.saturating_add(plan.count_in_frames)
            || self.config.session_slots
        {
            return Err(RecordingError::Data("Session take timing"));
        }
        let tempo = SlotTempo::recorded(self.take_tempo(session.document())?, &self.events, plan)?;
        let stop = plan.start_frame.saturating_add(selected.frame_count);
        let length = tempo.length(plan, stop).ok_or(RecordingError::Empty)?;
        let mut pass = RecordedPass::default();
        let (material, audible) = match plan.kind {
            SessionTakeKind::Audio => {
                let [audio] = selected.audio.as_slice() else {
                    return Err(RecordingError::Data("Session audio route"));
                };
                if audio.track != plan.track_index || audio.frame_count == audio.missing_frames {
                    return Err(RecordingError::Empty);
                }
                (
                    SessionTakeMaterial::Audio {
                        root: &self.assets,
                        sample: &audio.path,
                    },
                    true,
                )
            }
            SessionTakeKind::Midi => {
                let [route] = self.config.midi.as_slice() else {
                    return Err(RecordingError::Data("Session MIDI route"));
                };
                if route.track != plan.track_index || !selected.audio.is_empty() {
                    return Err(RecordingError::Data("Session MIDI target"));
                }
                let overdub = plan.overdub_length();
                // EngineRecordingMidi.cpp:245-265 rounds the slot and keeps all that was played.
                let frame_count = selected.frame_count;
                let automation_frames = if overdub.is_some() {
                    selected.frame_count
                } else {
                    let end = tempo.played_frame(plan.start_beat + length);
                    selected
                        .frame_count
                        .min(end.saturating_sub(plan.start_frame))
                };
                // Automation follows the playhead, also through the song loop. The slot's notes
                // keep its own beats.
                let laps = (tempo.opening)
                    .laps(plan.start_frame..plan.start_frame + automation_frames)
                    .into_iter()
                    .map(|(frames, position)| Take {
                        start_frame: position,
                        frame_count: frames.end - frames.start,
                        capture_start: selected.capture_start + (frames.start - plan.start_frame),
                        audio: Vec::new(),
                    })
                    .collect::<Vec<_>>();
                let (playhead, slot) = Timeline::slot(tempo, plan.rate);
                let span = Take {
                    start_frame: plan.start_frame,
                    frame_count,
                    capture_start: selected.capture_start,
                    audio: Vec::new(),
                };
                let automation =
                    &session.document().manifest()["tracks"][plan.track_index]["automation"];
                let written = Self::place_midi_automation(
                    &self.events,
                    &mut pass,
                    plan.track_index,
                    automation,
                    &laps,
                    &playhead,
                )?;
                let first = span.capture_start;
                let events = event_range(&self.events, first, first + frame_count)
                    .iter()
                    .filter_map(|event| match *event {
                        Event::Midi {
                            frame,
                            pickup_frames: None,
                            event,
                        } if event.track == plan.track_index => {
                            Some((i128::from(frame - first), event.channel, event.kind))
                        }
                        _ => None,
                    });
                let mut placement = fold_midi(
                    &mut MidiFold::default(),
                    events,
                    &span,
                    &slot,
                    PassEnd::Stop,
                );
                placement
                    .controllers
                    .retain(|&(_, controller), _| !written.contains(&controller));
                let audible = !placement.notes.is_empty();
                let clip = match overdub {
                    Some(_) if placement.is_empty() && written.is_empty() => {
                        return Err(RecordingError::Empty);
                    }
                    Some(length) => {
                        let track = &session.document().manifest()["tracks"][plan.track_index];
                        let mut clip = (track["sessionSlots"].as_array().into_iter().flatten())
                            .find(|clip| clip["scene"].as_u64().unwrap_or(0) == plan.scene as u64)
                            .cloned()
                            .ok_or(RecordingError::Data("Session MIDI target"))?;
                        let clip_start = plan.overdub_start.unwrap_or(plan.start_frame);
                        placement.overdub_slot(&mut clip, length, &slot, clip_start)?;
                        clip
                    }
                    None => {
                        let mut clip = json!({"notes":[]});
                        placement.add_to_clip(&mut clip, 0.0, &slot, None)?;
                        clip
                    }
                };
                (SessionTakeMaterial::Midi { clip }, audible)
            }
        };
        let stamp = session.commit_session_take_lane_with_automation(
            plan,
            length,
            material,
            previous_landing,
            &pass,
        )?;
        Ok((stamp, if audible { plan.follow } else { None }))
    }

    /// Saves a new bundle using the session revision supplied by the caller.
    /// The session and its existing bundle remain available independently.
    pub fn commit(
        &self,
        session: &ProjectSession,
        expected: Stamp,
        destination: &Path,
    ) -> Result<ProjectDocument, RecordingError> {
        self.save_for_adoption(session, expected, destination)
            .map(|(document, _)| document)
    }

    /// For additive takes only. Use save_for_adoption for replacements and parameter or CC edits.
    pub fn commit_with_opening_tempo(
        &self,
        session: &ProjectSession,
        expected: Stamp,
        destination: &Path,
    ) -> Result<(ProjectDocument, Option<f64>), RecordingError> {
        let (candidate, pass) = self.prepare_for_adoption(session, expected)?;
        if pass.requires_full_adoption() {
            return Err(RecordingError::RequiresFullAdoption);
        }
        Ok((
            ndms_storage::save_as(&candidate, destination)?,
            pass.opening_bpm,
        ))
    }

    /// Retain the span edits needed to adopt a Session pass over an existing arrangement.
    pub fn save_for_adoption(
        &self,
        session: &ProjectSession,
        expected: Stamp,
        destination: &Path,
    ) -> Result<(ProjectDocument, RecordedPass), RecordingError> {
        let (candidate, pass) = self.prepare_for_adoption(session, expected)?;
        Ok((ndms_storage::save_as(&candidate, destination)?, pass))
    }

    /// Prepare the pass for a caller that publishes the bundle and its history together.
    pub fn prepare_for_adoption(
        &self,
        session: &ProjectSession,
        expected: Stamp,
    ) -> Result<(ProjectDocument, RecordedPass), RecordingError> {
        let snapshot = session.preview(expected, &[])?;
        if let Some(checkpoint) = &self.parameters
            && let Some(parameters) =
                checkpoint.prepare(session, expected, self.selected_take().unwrap_or_default())?
        {
            // A checkpoint can reach disk before any media or the stop marker.
            // Keep the validated edits without inventing a clip or a stop position.
            if self.interrupted() && self.takes.is_empty() {
                return Ok((
                    parameters.document().clone(),
                    RecordedPass::with_parameters(parameters),
                ));
            }
            return self.prepare_with_parameters(&parameters);
        }
        self.prepare_project(snapshot.document(), None)
    }

    /// Prepare media and parameter edits from the same Arrangement take.
    pub fn prepare_with_parameters(
        &self,
        parameters: &RecordedParameters,
    ) -> Result<(ProjectDocument, RecordedPass), RecordingError> {
        self.prepare_project(parameters.document(), Some(parameters))
    }

    fn prepare_project(
        &self,
        document: &ProjectDocument,
        parameters: Option<&RecordedParameters>,
    ) -> Result<(ProjectDocument, RecordedPass), RecordingError> {
        match self.on_project_tracks() {
            Some(moved) => moved.place(document, parameters, true),
            None => self.place(document, parameters, false),
        }
    }

    /// `edited` allows for a slot that was deleted after it played.
    fn place(
        &self,
        document: &ProjectDocument,
        parameters: Option<&RecordedParameters>,
        edited: bool,
    ) -> Result<(ProjectDocument, RecordedPass), RecordingError> {
        let selected = &self.takes[self.selected_take().ok_or(RecordingError::Empty)?];
        let mut timeline = Timeline::new(self.take_tempo(document)?, self.config.sample_rate);
        let mut manifest = document.manifest().clone();
        let mut opening_bpm = None;
        let end = selected.capture_start + selected.frame_count;
        // An edit on the last boundary moves the take without playing in it. Every lap of a loop
        // take lands, whichever one plays.
        let project_loop = self.config.project_loop.is_some();
        let events = &self.events[..self.events.partition_point(|event| match event {
            Event::ProjectTempo(change) => project_loop || change.frame <= end,
            event => event.frame() < end,
        })];
        let edit = events.iter().rev().find_map(|event| match event {
            Event::ProjectTempo(change) => Some(change),
            _ => None,
        });
        let manual_bpm = match edit {
            Some(change) => change.held.then_some(change.bpm),
            None => self.manual_bpm,
        };
        if edit.is_some() && project_loop {
            timeline.follow_loop(&self.config, &self.events)?;
        } else if self.config.session_slots && (edit.is_some() || !timeline.map.has_tempo_lane()) {
            let incomplete = self.stats().dropped_session_events > 0;
            if let Some(bpm) = manual_bpm {
                // A held lane stays intact. The live clock still determines the recorded spans.
                let mut clock = json!({"transport":{"bpm": bpm}});
                timeline.capture_tempo(events, selected.capture_start, &mut clock, incomplete)?;
            } else {
                opening_bpm = timeline.capture_tempo(
                    events,
                    selected.capture_start,
                    &mut manifest,
                    incomplete,
                )?;
            }
        }
        let mut pass = match parameters {
            Some(parameters) => RecordedPass::with_parameters(parameters.clone()),
            None => RecordedPass::default(),
        };
        pass.opening_bpm = opening_bpm;
        let input = self.place_midi(
            array(&mut manifest["tracks"])?,
            selected,
            &timeline,
            &mut pass,
        )?;
        if self.config.session_slots || !self.config.audio.is_empty() {
            // Retained audio follows the final render clock. Only Undo uses the opening clock.
            let base = document.with_session_manifest(manifest.clone())?;
            let mut media =
                ndms_session::SessionMedia::new(&base, TempoMap::from_manifest(base.manifest())?);
            if manual_bpm.is_some() {
                media.set_playback_clock(timeline.session_tempo.as_ref().unwrap_or(&timeline.map));
            }
            if self.config.session_slots {
                self.place_session(
                    &mut pass, selected, &timeline, &base, &input, &mut media, edited,
                )?;
            }
            for (index, route) in self.config.audio.iter().enumerate() {
                let whole_loop = self.config.project_loop.is_some()
                    && self.takes.len() > 1
                    && self.explicit_take.is_none();
                let lane = self.audio_lane(index);
                let mut passes = (lane.iter())
                    .filter(|(pass, ..)| whole_loop || Some(*pass) == self.selected_take())
                    .map(|(_, take, frames)| take.start_frame..take.start_frame + frames);
                let Some(first) = passes.next() else {
                    continue;
                };
                let recorded = passes.fold(first, |span, pass| {
                    span.start.min(pass.start)..span.end.max(pass.end)
                });
                let start = timeline.audio_beat(recorded.start, 0);
                let end = timeline.audio_beat(recorded.start, recorded.end - recorded.start);
                pass.punch_audio(&mut media, route.track, start..end)?;
            }
        }
        pass.apply_to(&mut manifest)?;
        self.place_audio(array(&mut manifest["tracks"])?, selected, &timeline)?;
        if parameters.is_none() && &manifest == document.manifest() {
            return Err(RecordingError::Empty);
        }

        let roots = document
            .asset_roots()
            .map(Path::to_owned)
            .chain([self.assets.clone()])
            .collect::<Vec<_>>();
        // Recording places clips and takes without changing the session's track order.
        let candidate = document
            .with_asset_roots(&roots)?
            .with_session_manifest(manifest)?;
        Ok((candidate, pass))
    }

    fn place_audio(
        &self,
        tracks: &mut [Value],
        selected: &Take,
        timeline: &Timeline,
    ) -> Result<(), RecordingError> {
        for (route_index, route) in self.config.audio.iter().enumerate() {
            let track = track_as(tracks, route.track, 0)?;
            if self.config.project_loop.is_some() {
                self.place_project_loop_audio(track, route_index, timeline)?;
                continue;
            }
            let length = self.audio_frames(selected, route_index);
            if length == 0 {
                continue;
            }
            let start = timeline.audio_beat(selected.start_frame, 0);
            let recorded = &selected.audio[route_index];
            let sample = sample_ref(&recorded.path)?;
            let mut clip = json!({
                "sample": sample, "startBeat": start, "active": true,
                "sourceOffsetFrames": 0, "lengthFrames": length, "gain": 1
            });
            if self.config.loop_frames.is_some() {
                let takes = array(&mut track["takes"])?;
                let group = next_take_number(takes, "group")?;
                let first_id = next_take_number(takes, "id")?;
                for (index, take, length) in self.audio_lane(route_index) {
                    let id = first_id
                        .checked_add(index as i32)
                        .ok_or(RecordingError::TakeSize)?;
                    let audio = &take.audio[route_index];
                    takes.push(json!({
                        "id": id, "number": index + 1, "group": group, "sample": sample_ref(&audio.path)?,
                        "originBeat": start, "sourceOffsetFrames": 0, "lengthFrames": length
                    }));
                    if Some(index) == self.selected_take() {
                        clip["takeId"] = json!(id);
                    }
                }
            }
            array(&mut track["audioClips"])?.push(clip);
        }
        Ok(())
    }

    /// The length of one audio lane. It is shorter than the take once its source was deleted.
    fn audio_frames(&self, take: &Take, route: usize) -> u64 {
        let frames = take.audio[route].frame_count;
        match (self.internal_end, &self.config.audio[route].source) {
            (Some(end), crate::Source::Internal) => {
                end.saturating_sub(take.capture_start).min(frames)
            }
            _ => frames,
        }
    }

    /// The takes in which one audio lane holds anything, with their index and lane length.
    fn audio_lane(&self, route: usize) -> Vec<(usize, &Take, u64)> {
        (self.takes.iter().enumerate())
            .map(|(index, take)| (index, take, self.audio_frames(take, route)))
            .filter(|&(_, _, frames)| frames != 0)
            .collect()
    }

    fn place_project_loop_audio(
        &self,
        track: &mut Value,
        route: usize,
        timeline: &Timeline,
    ) -> Result<(), RecordingError> {
        // Every pass counts the device's frames from the loop start, so that the end of one
        // section is the start of the next: Nota EngineTakes.cpp:196-201.
        let region = self.config.project_loop.as_ref();
        let loop_start = region.map_or(0, |region| region.start_frame);
        let loop_end = (self.config.loop_frames).map(|frames| loop_start + frames);
        let first_frame = |take: &Take| take.audio[route].time.offset(loop_start, take.start_frame);
        let beat =
            |take: &Take, frame| timeline.source_beat(loop_start, frame, take.audio[route].time);
        let mut lane = (self.audio_lane(route).into_iter())
            .map(|(index, take, frames)| (index, take, frames, None))
            .collect::<Vec<_>>();
        let count = lane.len();
        if count > 1 {
            let saved = array(&mut track["takes"])?;
            let group_id = next_take_number(saved, "group")?;
            let mut id = next_take_number(saved, "id")?;
            let mut number = next_take_number(saved, "number")?;
            for (index, (_, take, frames, take_id)) in lane.iter_mut().enumerate() {
                let sample = sample_ref(&take.audio[route].path)?;
                saved.push(json!({
                    "id": id, "number": number, "group": group_id, "sample": sample,
                    "originBeat": beat(take, first_frame(take)),
                    "sourceOffsetFrames": 0, "lengthFrames": *frames
                }));
                *take_id = Some(id);
                if index + 1 < count {
                    id = id.checked_add(1).ok_or(RecordingError::TakeSize)?;
                    number = number.checked_add(1).ok_or(RecordingError::TakeSize)?;
                }
            }
        }
        if let Some(selected) = self.explicit_take {
            lane.retain(|&(index, ..)| index == selected);
        }
        let clips = array(&mut track["audioClips"])?;
        let first_clip = clips.len();
        let mut covered_until = i64::MIN;
        for (_, take, frames, take_id) in lane.into_iter().rev() {
            let audio = &take.audio[route];
            let first = first_frame(take);
            let start = first.max(covered_until);
            let mut end = first + frames as i64;
            let mut covered = end;
            let stopped = take.start_frame + take.frame_count;
            if frames == audio.frame_count && loop_end.is_some_and(|loop_end| stopped >= loop_end) {
                // Whole passes can differ by one input frame. None reaches past the loop's end
                // or leaves a last frame there for an older pass.
                covered = audio.time.offset(loop_start, stopped);
                end = end.min(covered);
            }
            if start >= end {
                continue;
            }
            let mut clip = json!({
                "sample": sample_ref(&audio.path)?,
                "startBeat": beat(take, start), "active": true,
                "sourceOffsetFrames": start - first,
                "lengthFrames": end - start, "gain": 1
            });
            if let Some(id) = take_id {
                clip["takeId"] = json!(id);
            }
            if clips.len() > first_clip && start == covered_until {
                let previous = clips.last_mut().expect("previous take section");
                let edges = previous["joinedEdges"].as_u64().unwrap_or(0);
                previous["joinedEdges"] = json!(edges | 2);
                clip["joinedEdges"] = json!(1);
            }
            covered_until = covered;
            clips.push(clip);
        }
        Ok(())
    }

    fn place_midi_automation(
        events: &[Event],
        pass: &mut RecordedPass,
        track: usize,
        automation: &Value,
        takes: &[Take],
        timeline: &Timeline,
    ) -> Result<BTreeSet<u8>, RecordingError> {
        let mut lanes = BTreeMap::new();
        let priority = |lane: &Value| {
            (
                lane["points"]
                    .as_array()
                    .is_some_and(|points| !points.is_empty()),
                lane["suppressRead"] != true,
            )
        };
        for (index, lane) in automation.as_array().into_iter().flatten().enumerate() {
            if lane["target"].as_u64() != Some(7) {
                continue;
            }
            let Some(controller) = lane["paramIndex"]
                .as_u64()
                .and_then(|number| u8::try_from(number).ok())
                .filter(|number| !matches!(number, 6 | 38 | 96..=101 | 120..=127 | 130..))
            else {
                continue;
            };
            // Empty and suppressed duplicates can coexist with the lane that plays.
            let chosen = lanes.entry(controller).or_insert(index);
            if priority(lane) > priority(&automation[*chosen]) {
                *chosen = index;
            }
        }
        if lanes.is_empty() {
            return Ok(BTreeSet::new());
        }
        let mut sweeps = BTreeMap::<u8, ControllerSweep>::new();
        for take in takes {
            let start = take.capture_start;
            let end = start + take.frame_count;
            let mut moves: BTreeMap<u8, BTreeMap<u64, f64>> = sweeps
                .iter()
                .map(|(&controller, sweep)| {
                    (controller, BTreeMap::from([(take.start_frame, sweep.held)]))
                })
                .collect();
            for event in event_range(events, start, end) {
                if let Event::Midi {
                    frame,
                    pickup_frames: None,
                    event,
                } = *event
                    && event.track == track
                    && let Some((controller, value)) = controller_value(event.kind)
                    && lanes.contains_key(&controller)
                {
                    moves
                        .entry(controller)
                        .or_default()
                        .insert(take.start_frame + (frame - start), value);
                }
            }
            for (controller, moves) in moves {
                sweeps
                    .entry(controller)
                    .or_default()
                    .overdub(moves, take.start_frame + take.frame_count);
            }
        }

        let end = (takes.iter())
            .map(|take| take.start_frame + take.frame_count)
            .max()
            .unwrap_or(0);
        let mut returns = (timeline.returns(0..=end))
            .map(|(frame, ..)| frame)
            .collect::<Vec<_>>();
        if timeline.laps.is_some() {
            returns.extend(takes.iter().skip(1).map(|take| take.start_frame));
        }
        let turned = !returns.is_empty();
        let mut written = BTreeSet::new();
        for (controller, sweep) in sweeps {
            let mut samples: Vec<AutomationBreakpoint> = Vec::new();
            let mut previous = None;
            let push = |samples: &mut Vec<AutomationBreakpoint>, frame, value| {
                let beat = timeline.beat(frame);
                let point = AutomationBreakpoint {
                    beat,
                    value,
                    curve: 0.0,
                };
                if let Some(last) = samples.last_mut().filter(|last| last.beat == beat) {
                    *last = point;
                } else {
                    samples.push(point);
                }
                if samples.len() > MAX_BUILTIN_AUTOMATION_POINTS {
                    AutomationBreakpoint::simplify_recording(
                        samples,
                        MAX_BUILTIN_AUTOMATION_POINTS,
                    );
                }
            };
            let mut finish = |samples: &mut Vec<_>, end, value| -> Result<(), RecordingError> {
                push(samples, end, value);
                pass.overdub_midi_controller(track, automation, lanes[&controller], samples)?;
                samples.clear();
                Ok(())
            };
            // A slower tempo takes the playhead back, so the value it holds starts another range.
            let mut steps = (returns.iter().map(|&frame| (frame, None)))
                .chain((sweep.moves.into_iter()).map(|(frame, value)| (frame, Some(value))))
                .collect::<Vec<_>>();
            steps.sort_by_key(|&(frame, moved)| (frame, moved.is_some()));
            for (frame, moved) in steps {
                let Some(value) = moved else {
                    if let Some((_, value)) = previous.filter(|&(last, _)| last < frame) {
                        finish(&mut samples, frame - 1, value)?;
                        push(&mut samples, frame, value);
                        previous = Some((frame, value));
                    }
                    continue;
                };
                let Some(value) = value else {
                    if let Some((_, value)) = previous.take() {
                        finish(&mut samples, frame - 1, value)?;
                    }
                    continue;
                };
                if let Some((last_frame, last_value)) = previous {
                    if last_value == value {
                        continue;
                    }
                    if frame > last_frame + 1 {
                        // Hold the previous value until the next wire movement.
                        push(&mut samples, frame - 1, last_value);
                    }
                }
                push(&mut samples, frame, value);
                previous = Some((frame, value));
            }
            if let Some((_, value)) = previous {
                // The last value holds from here on, except over what was played before a return.
                let end = if turned { end } else { u64::MAX };
                finish(&mut samples, end, value)?;
            }
            written.insert(controller);
        }
        Ok(written)
    }

    fn place_midi(
        &self,
        tracks: &mut [Value],
        selected: &Take,
        timeline: &Timeline,
        pass: &mut RecordedPass,
    ) -> Result<BTreeMap<usize, Vec<MidiPlacement>>, RecordingError> {
        let mut input = BTreeMap::new();
        let midi_takes;
        let takes = if let Some(laps) = &timeline.laps {
            let last = self.takes.last().ok_or(RecordingError::Empty)?;
            midi_takes = (laps
                .clock
                .laps(last.capture_start + last.frame_count)?
                .into_iter())
            .zip(0..)
            .map(|(frames, lap)| Take {
                start_frame: frames.start + lap,
                frame_count: frames.end - frames.start,
                capture_start: frames.start,
                audio: Vec::new(),
            })
            .collect::<Vec<_>>();
            &midi_takes
        } else if self.config.project_loop.is_some() && !self.config.audio.is_empty() {
            let passes = self.config.midi_passes();
            let last = self.takes.last().ok_or(RecordingError::Empty)?;
            let end = last.capture_start + last.frame_count;
            midi_takes = (0..=passes.pass_at(end - 1))
                .map(|index| {
                    let capture_start = passes
                        .capture_start(index)
                        .ok_or(RecordingError::TakeSize)?;
                    Ok(Take {
                        start_frame: passes.arrangement_start(index),
                        frame_count: (end - capture_start).min(passes.capacity(index)),
                        capture_start,
                        audio: Vec::new(),
                    })
                })
                .collect::<Result<Vec<_>, RecordingError>>()?;
            &midi_takes
        } else {
            &self.takes
        };
        let mut first = 0;
        let mut mode_override = None;
        let mut replace_first_pass = false;
        for (index, take) in takes.iter().enumerate() {
            let events = event_range(
                &self.events,
                take.capture_start,
                take.capture_start + take.frame_count,
            );
            for event in events {
                if let Event::LoopMode { frame, replace } = *event
                    && frame == take.capture_start
                {
                    mode_override = Some(replace);
                }
            }
            if events.iter().any(|event| matches!(event,
                Event::Midi { event, .. }
                    if matches!(event.kind, MidiEventKind::NoteOn { velocity, .. } if velocity > 0.0)
                        && mode_override.unwrap_or_else(|| self.config.midi.iter().any(|route| {
                            route.track == event.track && matches!(route.mode, MidiMode::Replace)
                        }))
            )) {
                first = index;
                replace_first_pass = mode_override == Some(true);
            }
        }
        for route in &self.config.midi {
            let track = track_as(tracks, route.track, 1)?;
            let cue = timeline.cue(if self.config.project_loop.is_some() {
                self.config.begin()
            } else {
                selected.start_frame
            });
            let first = match route.mode {
                MidiMode::Overdub if !replace_first_pass => 0,
                _ => first,
            };
            let messages = MidiLane {
                events: &self.events,
                takes,
                timeline,
                first,
                cue,
                end: PassEnd::Stop,
            }
            .place(route.track, track, pass)?;
            if self.config.session_slots && !messages.is_empty() {
                input.insert(route.track, messages);
            }
        }
        Ok(input)
    }

    #[allow(clippy::too_many_arguments)]
    fn place_session(
        &self,
        pass: &mut RecordedPass,
        take: &Take,
        timeline: &Timeline,
        document: &ProjectDocument,
        input: &BTreeMap<usize, Vec<MidiPlacement>>,
        media: &mut ndms_session::SessionMedia<'_>,
        edited: bool,
    ) -> Result<(), RecordingError> {
        let end = take.capture_start + take.frame_count;
        let mut active = BTreeMap::new();
        let mut intervals = Vec::new();
        let mut wraps = Vec::new();
        for event in event_range(&self.events, 0, end) {
            if let Event::SessionWrap(wrap) = *event {
                wraps.push(wrap);
                continue;
            }
            let Event::Slot {
                frame,
                track,
                scene,
                capture,
            } = *event
            else {
                continue;
            };
            if let Some((start, previous_scene, previous_capture)) = active.remove(&track)
                && frame > start
            {
                intervals.push((track, previous_scene, start, frame, previous_capture));
            }
            if let Some(scene) = scene {
                active.insert(track, (frame, scene, capture));
            }
        }
        intervals.extend(
            active
                .into_iter()
                .map(|(track, (start, scene, capture))| (track, scene, start, end, capture)),
        );
        intervals.sort_by_key(|&(track, _, start, _, _)| (track, start));
        // The default comp writes wraps in capture order, so a later span replaces only what it played.
        let project_loop = self.config.project_loop.is_some();
        let capture_start = if project_loop && self.explicit_take.is_none() {
            self.config.begin()
        } else {
            take.capture_start
        };
        for (track_index, scene, launch, stop, capture) in intervals {
            let start = launch.max(capture_start);
            if start >= stop {
                continue;
            }
            if self
                .config
                .audio
                .iter()
                .any(|route| route.track == track_index)
            {
                continue;
            }
            let track = &document.manifest()["tracks"][track_index];
            let slot = track["sessionSlots"].as_array().and_then(|slots| {
                slots
                    .iter()
                    .find(|slot| slot["scene"].as_u64().unwrap_or(0) == scene as u64)
            });
            let slot = match slot {
                None if edited => continue,
                slot => slot.ok_or(RecordingError::Data("Session slot"))?,
            };
            let launched = |beat| {
                let beats_per_frame =
                    timeline.map.clock_bpm(beat) / (60.0 * f64::from(timeline.rate));
                crate::launch_beat(document.manifest(), track_index, beat, beats_per_frame)
            };
            let placed_beat = |frame| {
                launched(if !project_loop && timeline.anchors.is_empty() {
                    timeline.beat(take.start_frame + (frame - take.capture_start))
                } else {
                    timeline.beat(frame)
                })
            };
            let lap_spans = (timeline
                .played_laps(start..stop, launch, capture)?
                .into_iter())
            .map(|(mut span, frames)| {
                span.start_beat = launched(span.start_beat);
                span.end_beat = launched(span.end_beat);
                (span, frames)
            });
            let wraps = if timeline.laps.is_some() {
                &[]
            } else {
                &wraps[..]
            };
            let linear_span = (wraps.is_empty() && timeline.laps.is_none()).then(|| {
                let clock = (&timeline.anchors[..], timeline.rate, &timeline.map);
                let span = SessionSpan::played(
                    launch,
                    start..stop,
                    capture,
                    placed_beat(start),
                    placed_beat(stop),
                    clock,
                );
                (span, start..stop)
            });
            let wrap_spans =
                SessionWrap::captured_spans(wraps, launch..stop, start..stop, capture, |frame| {
                    launched(timeline.map.frame_to_beat(frame, timeline.rate))
                });
            let length = slot["lengthBeats"].as_f64().unwrap_or(4.0);
            let looping = slot["loop"].as_bool().unwrap_or(true);
            for (mut span, frames) in linear_span
                .into_iter()
                .chain(wrap_spans.filter(|_| !wraps.is_empty()))
                .chain(lap_spans)
            {
                if !looping {
                    span.end_beat = span.end_beat.min(span.start_beat + length - span.phase);
                }
                if span.end_beat <= span.start_beat {
                    continue;
                }
                let replacements = if slot["audio"].is_null() {
                    let mut clip = crate::unroll_midi(slot, span, length, looping)?;
                    if let Some(messages) = input.get(&track_index) {
                        // Arrangement beats can coincide across distinct capture laps.
                        for message in messages.iter().filter(|message| {
                            message.capture_start < frames.end
                                && frames.start < message.capture_start + message.frame_count
                        }) {
                            let offset = timeline.beat(message.start_frame) - span.start_beat;
                            message.add_to_clip(
                                &mut clip,
                                offset,
                                timeline,
                                Some(span.end_beat - span.start_beat),
                            )?;
                        }
                        array(&mut clip["notes"])?.sort_by(|a, b| {
                            let start = |note: &Value| note["start"].as_f64().unwrap_or_default();
                            start(a).total_cmp(&start(b))
                        });
                    }
                    vec![clip]
                } else {
                    let mut clip = slot["audio"].clone();
                    clip["active"] = json!(true);
                    clip["gain"] =
                        json!(clip["gain"].as_f64().unwrap_or(1.0) * f64::from(span.gain));
                    clip["name"] = slot["name"].clone();
                    let placements =
                        crate::repetitions(span, length, looping)?
                            .into_iter()
                            .map(|at| {
                                (
                                    at,
                                    at.max(span.start_beat),
                                    (at + length).min(span.end_beat),
                                )
                            });
                    media.slice_session_audio(&clip, placements)?
                };
                pass.overwrite(
                    media,
                    track_index,
                    scene,
                    span.start_beat..span.end_beat,
                    replacements,
                )?;
            }
        }
        Ok(())
    }
}

/// Changes the playable section of a saved group using its persisted take ID.
/// Save the returned document through the normal bundle save route.
pub fn select_saved_audio_take(
    document: &ProjectDocument,
    track_index: usize,
    take_id: i32,
) -> Result<ProjectDocument, RecordingError> {
    let session = ProjectSession::new(document.clone());
    let track = session
        .track_id(track_index)
        .ok_or(RecordingError::Data("recording target track"))?;
    let preview = session.preview(
        session.stamp(),
        &[Command::SelectAudioTake { track, take_id }],
    )?;
    Ok(preview.document().clone())
}

/// A recorded Session clock position and the tempo effective from that frame.
#[derive(Clone)]
pub struct SessionTempoAnchor {
    pub frame: u64,
    pub beat: f64,
    pub bpm: f64,
    /// The Tempo lane that leads from there. `bpm` is only its tempo on `beat`.
    lane: Option<Arc<TempoMap>>,
}

impl SessionTempoAnchor {
    pub fn fixed(frame: u64, beat: f64, bpm: f64) -> Self {
        Self {
            frame,
            beat,
            bpm,
            lane: None,
        }
    }

    /// Map a frame using the most recent anchor in ascending frame order.
    pub fn beat_at_frame(anchors: &[Self], frame: u64, rate: u32, fallback: &TempoMap) -> f64 {
        Self::anchored_beat(anchors, frame, rate)
            .unwrap_or_else(|| fallback.frame_to_beat(frame, rate))
    }

    /// The beat of a frame that an anchor precedes.
    pub fn anchored_beat(anchors: &[Self], frame: u64, rate: u32) -> Option<f64> {
        let index = anchors.partition_point(|anchor| anchor.frame <= frame);
        Some(anchors[..index].last()?.beat_at(frame, rate))
    }

    fn beat_at(&self, frame: u64, rate: u32) -> f64 {
        let played = frame - self.frame;
        match &self.lane {
            Some(lane) => {
                lane.beat_at_sample(lane.sample_at(self.beat, rate) + played as f64, rate)
            }
            None => self.beat + played as f64 * (self.bpm / (60.0 * f64::from(rate))),
        }
    }

    /// The tempo that plays on a frame from this anchor on.
    pub fn bpm_at(&self, frame: u64, rate: u32) -> f64 {
        let lane = self.lane.as_ref();
        lane.map_or(self.bpm, |lane| lane.clock_bpm(self.beat_at(frame, rate)))
    }

    /// The sample of the song that plays on a frame from this anchor on.
    pub fn sample_at(&self, frame: u64, rate: u32) -> f64 {
        let beat = self.beat_at(frame, rate);
        match &self.lane {
            Some(lane) => lane.sample_at(beat, rate),
            None => beat * 60.0 * f64::from(rate) / self.bpm,
        }
    }

    /// Whether `next` keeps the time that this clock has reached there.
    fn keeps_time(&self, next: &Self, rate: u32) -> bool {
        let samples = |anchor: &Self| anchor.sample_at(next.frame, rate);
        (samples(self) - samples(next)).abs() <= 1.0 + 1e-6
    }

    /// The beats that a Session slot plays in `frames`. Its own counter runs on where a tempo
    /// edit moves the playhead to another beat.
    pub fn played_beats(
        anchors: &[Self],
        frames: std::ops::Range<u64>,
        rate: u32,
        fallback: &TempoMap,
    ) -> f64 {
        let mut played = 0.0;
        let mut start = frames.start;
        let mut next = anchors.partition_point(|anchor| anchor.frame <= start);
        while start < frames.end {
            let end = (anchors.get(next)).map_or(frames.end, |anchor| anchor.frame.min(frames.end));
            let (left, right) = match next.checked_sub(1) {
                Some(index) => (
                    anchors[index].beat_at(start, rate),
                    anchors[index].beat_at(end, rate),
                ),
                None => (
                    fallback.frame_to_beat(start, rate),
                    fallback.frame_to_beat(end, rate),
                ),
            };
            played += right - left;
            start = end;
            next += 1;
        }
        played
    }

    /// The frames in `frames` where a slower tempo takes the playhead back, with the beat it
    /// leaves and the one it lands on.
    pub fn returns(
        anchors: &[Self],
        frames: std::ops::RangeInclusive<u64>,
        rate: u32,
    ) -> impl Iterator<Item = (u64, f64, f64)> + '_ {
        anchors.windows(2).filter_map(move |pair| {
            let left = pair[0].beat_at(pair[1].frame, rate);
            (frames.contains(&pair[1].frame) && pair[1].beat < left - 1e-9).then_some((
                pair[1].frame,
                left,
                pair[1].beat,
            ))
        })
    }
}

/// A project tempo edit that a take continued through.
#[derive(Clone, Debug, Deserialize, Serialize)]
pub struct ProjectTempo {
    pub frame: u64,
    pub beat: f64,
    pub bpm: f64,
    /// The fixed tempo that played up to `frame`, or None while the Tempo lane led.
    pub previous: Option<f64>,
    /// The new tempo is held over a Tempo lane, which keeps the project laid out as it was.
    pub held: bool,
    /// Where a take over the song loop goes on.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub region: Option<crate::LoopRegion>,
    /// The frames of the count-in that were left, at the tempo that it started with. An edit
    /// before the take's first sample has them, and `frame` is that sample.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub count_in: Option<u64>,
    /// The Tempo lane that a hand wrote, in place of a fixed or held tempo.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub lane: Option<TempoLane>,
}

impl ProjectTempo {
    pub fn anchor(&self) -> SessionTempoAnchor {
        SessionTempoAnchor {
            lane: self.lane.as_ref().map(|lane| Arc::clone(&lane.map)),
            ..SessionTempoAnchor::fixed(self.frame, self.beat, self.bpm)
        }
    }

    /// The clock that plays from the edit on.
    pub fn clock(&self) -> Result<Arc<TempoMap>, RecordingError> {
        Ok(match &self.lane {
            Some(lane) => Arc::clone(&lane.map),
            None => Arc::new(TempoMap::constant(self.bpm)?),
        })
    }

    /// Whether the playhead keeps its beat, as it does where a held tempo starts, changes or ends.
    /// It keeps its sample otherwise.
    pub fn keeps_beat(&self) -> bool {
        let released = |lane: &TempoLane| matches!(lane.before, LaneLead::Held(_));
        self.held || self.lane.as_ref().is_some_and(released)
    }

    pub(crate) fn valid(&self) -> bool {
        crate::spool::valid_session_tempo(self.beat, self.bpm)
            && self.previous.is_none_or(|bpm| (1.0..=999.0).contains(&bpm))
            && self.region.is_none_or(|region| region.valid())
    }
}

/// The beats before the first sample of a take whose tempo was edited during its count-in. A key
/// keeps the beat that the playhead waited on when it was played, less the beats that were left.
#[derive(Clone, Debug)]
pub struct LeadIn {
    frame: u64,
    /// The beat of `frame` when recording was requested.
    beat: f64,
    bpm: f64,
    rate: u32,
    /// Each edit's remaining frames at `bpm`, and the beat that it gave `frame`.
    edits: Vec<(u64, f64)>,
}

impl LeadIn {
    /// `opening` is the map before the first edit, and `frame` the take's first sample.
    pub fn new(opening: &TempoMap, frame: u64, rate: u32) -> Self {
        let beat = opening.frame_to_beat(frame, rate);
        Self {
            frame,
            beat,
            bpm: opening.clock_bpm(beat),
            rate,
            edits: Vec::new(),
        }
    }

    pub fn edit(&mut self, change: &ProjectTempo) {
        if let Some(left) = change.count_in {
            self.edits.push((left, change.beat));
        }
    }

    /// The beat of the take's first sample when recording was requested.
    pub fn cue(&self) -> f64 {
        self.beat
    }

    /// The beat of a key played `left` frames before the take, at the count-in's first tempo.
    pub fn beat_at(&self, left: f64) -> f64 {
        let passed = self
            .edits
            .iter()
            .rfind(|(edited, _)| left <= *edited as f64);
        let beat = passed.map_or(self.beat, |(_, beat)| *beat);
        beat - left * self.bpm / (60.0 * f64::from(self.rate))
    }
}

/// The clocks at the two ends of a take whose project tempo was edited.
struct Retimed {
    opening_bpm: f64,
    /// The clock that lays the audio out, or None while the opening lane still does.
    layout: Option<Arc<TempoMap>>,
    /// How far fixed tempos moved the beat that the take started on.
    moved: f64,
}

impl Retimed {
    /// `fixed` is the tempo of a lane that still leads, or the last one set without a lane.
    fn new(
        opening_bpm: f64,
        changes: &[&ProjectTempo],
        fixed: Option<f64>,
    ) -> Result<Self, RecordingError> {
        let mut retimed = Self {
            opening_bpm,
            layout: None,
            moved: 1.0,
        };
        let Some(last) = changes.last() else {
            return Ok(retimed);
        };
        if let Some(lane) = &last.lane {
            retimed.layout = Some(Arc::clone(&lane.map));
            let first = changes.iter().find_map(|change| change.lane.as_ref());
            if let Some(LaneLead::Fixed(bpm)) = first.map(|lane| &lane.before) {
                retimed.moved = bpm / opening_bpm;
            }
        } else if let Some(bpm) = fixed {
            retimed.layout = Some(Arc::new(TempoMap::constant(bpm)?));
            if !last.held {
                retimed.moved = bpm / opening_bpm;
            }
        }
        Ok(retimed)
    }
}

struct Timeline {
    map: TempoMap,
    rate: u32,
    anchors: Vec<SessionTempoAnchor>,
    session_tempo: Option<TempoMap>,
    lead_in: Option<LeadIn>,
    retimed: Option<Retimed>,
    laps: Option<Laps>,
    /// The counter of a Session slot, which runs on while the song loops.
    running: Option<LoopedTempo>,
}

/// The laps of an edited loop take. Its MIDI frames are unrolled, and `map` is the opening clock.
struct Laps {
    clock: LoopClock,
    /// The loop start on the opening clock, from which every audio lap is laid out.
    audio_start: u64,
}

impl Timeline {
    fn new(map: TempoMap, rate: u32) -> Self {
        Self {
            map,
            rate,
            anchors: Vec::new(),
            session_tempo: None,
            lead_in: None,
            retimed: None,
            laps: None,
            running: None,
        }
    }

    /// The clocks of the playhead and of the slot's own counter.
    fn slot(tempo: SlotTempo, rate: u32) -> (Self, Self) {
        let SlotTempo {
            opening,
            playhead,
            slot,
            ..
        } = tempo;
        let clock = |anchors| Self {
            anchors,
            ..Self::new(opening.map().clone(), rate)
        };
        let running = slot.is_empty().then(|| opening.clone());
        let slot = clock(slot);
        (clock(playhead), Self { running, ..slot })
    }

    fn beat(&self, frame: u64) -> f64 {
        match (&self.laps, &self.running) {
            (Some(laps), _) => laps.clock.unrolled_beat(&self.map, frame),
            (_, Some(running)) => running.beat(frame),
            _ => SessionTempoAnchor::beat_at_frame(&self.anchors, frame, self.rate, &self.map),
        }
    }

    /// The beat that lies a number of input frames after a clock frame.
    fn source_beat(&self, origin: u64, input_frames: i64, time: InputTime) -> f64 {
        let (frames, fraction) = time.clock_position(input_frames);
        let frame = origin.saturating_add_signed(frames);
        let beat = self.audio_beat(frame, 0);
        if fraction == 0.0 {
            return beat;
        }
        beat + fraction * (self.audio_beat(frame + 1, 0) - beat)
    }

    /// The beat of a take's first frame when recording was requested.
    fn cue(&self, frame: u64) -> f64 {
        let lead_in = self.lead_in.as_ref().filter(|lead| lead.frame == frame);
        lead_in.map_or_else(|| self.beat(frame), |lead| lead.beat)
    }

    fn returns(&self, frames: RangeInclusive<u64>) -> impl Iterator<Item = (u64, f64, f64)> + '_ {
        let anchored = SessionTempoAnchor::returns(&self.anchors, frames.clone(), self.rate);
        let laps = self.laps.iter();
        anchored.chain(
            laps.flat_map(|laps| laps.clock.unrolled_returns(&self.map))
                .filter(move |(frame, ..)| frames.contains(frame)),
        )
    }

    /// The last beat that `frames` reach, before or after a slower tempo.
    fn last_beat(&self, frames: Range<u64>) -> f64 {
        let end = match &self.laps {
            Some(laps) => laps.clock.unrolled_end(&self.map, frames.end),
            None => self.beat(frames.end),
        };
        self.returns(frames.start..=frames.end)
            .map(|(_, left, _)| left)
            .fold(end, f64::max)
    }

    /// What a Session slot launched on frame `launch` played in each lap of an edited loop take.
    fn played_laps(
        &self,
        frames: Range<u64>,
        launch: u64,
        capture: Option<ndms_midi::SlotCapture>,
    ) -> Result<Vec<(SessionSpan, Range<u64>)>, RecordingError> {
        match &self.laps {
            Some(laps) => laps.clock.slot_spans(&self.map, launch, frames, capture),
            None => Ok(Vec::new()),
        }
    }

    /// A note's length. The playhead can land before the note's start while it is held.
    fn note_length(start: f64, end: f64) -> f64 {
        let length = end - start;
        if length > 0.0 {
            length
        } else {
            RETURNED_NOTE_BEATS
        }
    }

    /// Audio keeps the time it was played at, so its start moves with an edited project tempo.
    /// A tempo held over the lane moves nothing.
    fn audio_beat(&self, start: u64, frames: u64) -> f64 {
        if let Some(laps) = &self.laps {
            // EngineRecordingAudio.cpp 344-404 lays every lap out from the loop start.
            return match self.layout() {
                None => self.map.frame_to_beat(start + frames, self.rate),
                Some(layout) => {
                    let first = self.map.frame_to_beat(laps.audio_start, self.rate);
                    // A take that starts before the loop has its first lap there.
                    let played = (start + frames) as f64 - laps.audio_start as f64;
                    layout.beat_at_sample(layout.sample_at(first, self.rate) + played, self.rate)
                }
            };
        }
        match &self.retimed {
            None => self.beat(start + frames),
            Some(take) => match &take.layout {
                None => self.map.frame_to_beat(start + frames, self.rate),
                Some(layout) => {
                    let first = layout.sample_at(self.cue(start) * take.moved, self.rate);
                    layout.beat_at_sample(first + frames as f64, self.rate)
                }
            },
        }
    }

    fn layout(&self) -> Option<&TempoMap> {
        self.retimed.as_ref()?.layout.as_deref()
    }

    fn midi_beat(&self, start: u64, offset: i128) -> f64 {
        if offset >= 0 {
            self.beat(start + offset as u64)
        } else if let Some(lead) = self.lead_in.as_ref().filter(|lead| lead.frame == start) {
            lead.beat_at(-offset as f64)
        } else {
            let beat = self.beat(start);
            let bpm = match &self.retimed {
                Some(take) => take.opening_bpm,
                None => self.map.clock_bpm(beat),
            };
            beat + offset as f64 * bpm / (60.0 * f64::from(self.rate))
        }
    }

    /// Follow the tempo edits of a take over the song loop.
    fn follow_loop(
        &mut self,
        config: &RecordingConfig,
        events: &[Event],
    ) -> Result<(), RecordingError> {
        let changes = || {
            events.iter().filter_map(|event| match event {
                Event::ProjectTempo(change) => Some(change),
                _ => None,
            })
        };
        let edits = changes().collect::<Vec<_>>();
        let (Some(first), Some(last), Some(region)) =
            (edits.first(), edits.last(), config.project_loop)
        else {
            return Ok(());
        };
        let bpm = if last.held {
            last.bpm
        } else {
            self.map.bpm_at(0.0)
        };
        let fixed = first.previous.map(|_| bpm);
        let written = edits.iter().find_map(|edit| edit.lane.as_ref());
        if let Some(previous) = first.previous {
            self.map = TempoMap::constant(previous)?;
        } else if let Some(lane) = written.and_then(|lane| lane.before.lane()) {
            // A later lap can have written the lane ahead of the beats that an earlier one played.
            self.map = TempoMap::clone(lane);
        }
        let begin = self.map.frame_to_beat(config.begin(), self.rate);
        self.retimed = Some(Retimed::new(self.map.clock_bpm(begin), &edits, fixed)?);
        if last.held {
            self.session_tempo = Some(TempoMap::constant(bpm)?);
        }
        self.laps = Some(Laps {
            clock: LoopClock::from_journal(config, changes())?,
            audio_start: region.start_frame,
        });
        self.lead_in = self
            .laps
            .as_ref()
            .and_then(|laps| laps.clock.lead_in(&self.map));
        Ok(())
    }

    /// The beats of an edited count-in, and the last edit in it.
    fn edited_count_in<'a>(
        &self,
        events: &'a [Event],
    ) -> Result<Option<(LeadIn, &'a ProjectTempo)>, RecordingError> {
        let mut edits = events.iter().filter_map(|event| match event {
            Event::ProjectTempo(change) if change.count_in.is_some() => Some(change),
            _ => None,
        });
        let Some(first) = edits.next() else {
            return Ok(None);
        };
        let fixed = first.previous.map(TempoMap::constant).transpose()?;
        let opening = fixed.as_ref().unwrap_or(&self.map);
        let mut lead_in = LeadIn::new(opening, first.frame, self.rate);
        lead_in.edit(first);
        let mut last = first;
        for change in edits {
            lead_in.edit(change);
            last = change;
        }
        Ok(Some((lead_in, last)))
    }

    fn capture_tempo(
        &mut self,
        events: &[Event],
        start: u64,
        manifest: &mut Value,
        incomplete: bool,
    ) -> Result<Option<f64>, RecordingError> {
        let mut opening = None;
        let first = events.iter().find_map(|event| match event {
            Event::ProjectTempo(change) => Some(change),
            _ => None,
        });
        // The fixed project tempo that played until the first edit.
        let before = first.and_then(|change| change.previous);
        let lane = match first {
            Some(_) => before.is_none(),
            None => self.map.has_tempo_lane(),
        };
        let mut edits: Vec<&ProjectTempo> = Vec::new();
        // The latest clock that a project tempo set. Scene steps after it continue its beats.
        let mut project = None;
        if let Some((lead_in, change)) = self.edited_count_in(events)? {
            // The take plays from its first sample at the last tempo of the count-in.
            self.anchors.push(change.anchor());
            project = self.anchors.last().cloned();
            edits.push(change);
            self.lead_in = Some(lead_in);
        }
        for event in events {
            let (anchor, initial, edit) = match event {
                Event::ProjectTempo(change) if change.count_in.is_some() => continue,
                Event::Tempo { .. } if lane && edits.is_empty() => continue,
                &Event::Tempo {
                    frame,
                    beat,
                    bpm,
                    initial,
                } => (SessionTempoAnchor::fixed(frame, beat, bpm), initial, None),
                Event::ProjectTempo(change) => (change.anchor(), false, Some(change)),
                _ => continue,
            };
            let SessionTempoAnchor {
                frame, beat, bpm, ..
            } = anchor;
            edits.extend(edit);
            if let Some(bpm) = before.filter(|_| self.anchors.is_empty() && !initial) {
                // No callback reported the clock of the opening frame.
                let frame = start.min(frame);
                let beat = frame as f64 * bpm / (60.0 * f64::from(self.rate));
                (self.anchors).push(SessionTempoAnchor::fixed(frame, beat, bpm));
                project = self.anchors.last().cloned();
            }
            let moved = edit.is_some_and(|edit| !edit.keeps_beat())
                && (self.anchors.last()).is_some_and(|last| frame > last.frame)
                && (project.as_ref()).is_some_and(|clock| clock.keeps_time(&anchor, self.rate));
            let inconsistency = match self.anchors.last() {
                Some(_) if moved => None,
                Some(_) if initial && (self.lead_in.is_none() || self.anchors.len() > 1) => {
                    Some("unexpected Session clock snapshot")
                }
                Some(previous)
                    if (frame, beat) != (previous.frame, previous.beat)
                        && (frame <= previous.frame
                            || beat <= previous.beat
                            || (previous.beat_at(frame, self.rate) - beat).abs()
                                > previous.bpm_at(frame, self.rate)
                                    / (60.0 * f64::from(self.rate))
                                    + 1e-9) =>
                {
                    Some("inconsistent Session tempo anchors")
                }
                None if !initial
                    && edit.is_none()
                    && self.map.beat_to_frame(beat, self.rate).abs_diff(frame) > 1 =>
                {
                    Some("inconsistent first Session tempo anchor")
                }
                _ => None,
            };
            if let Some(reason) = inconsistency {
                if incomplete {
                    break;
                }
                return Err(RecordingError::Data(reason));
            }
            if initial || frame < start {
                opening = Some(bpm);
            }
            if initial || edit.is_some() {
                project = Some(anchor.clone());
            }
            if let Some(previous) = self.anchors.last_mut() {
                if frame == previous.frame && beat == previous.beat {
                    *previous = anchor;
                    continue;
                }
                if bpm == previous.bpm && anchor.lane.is_none() {
                    continue;
                }
            }
            if self.anchors.len() == TempoMap::MAX_POINTS {
                return Err(RecordingError::TakeSize);
            }
            self.anchors.push(anchor);
        }

        let last_edit = edits.last().copied();
        if let Some(change) = last_edit {
            // The project already carries the edited tempo. Only later scenes add steps.
            opening = None;
            let bpm = if change.held {
                change.bpm
            } else {
                self.map.bpm_at(0.0)
            };
            let first = self.anchors.first().expect("anchored project tempo edit");
            let opening_bpm = if let Some(lead) = &self.lead_in {
                lead.bpm
            } else if lane {
                self.map.clock_bpm(self.map.frame_to_beat(start, self.rate))
            } else {
                first.bpm
            };
            self.retimed = Some(Retimed::new(opening_bpm, &edits, (!lane).then_some(bpm))?);
            if let Some(lane) = &change.lane {
                // A take that began under a held tempo ends on the lane.
                self.map = TempoMap::clone(&lane.map);
            }
            if change.held {
                self.session_tempo = Some(TempoMap::constant(bpm)?);
            }
        }
        let base_bpm = match last_edit {
            Some(change) if change.held => change.bpm,
            _ => opening.unwrap_or_else(|| self.map.bpm_at(0.0)),
        };
        if let Some(bpm) = opening
            && self.map.bpm_at(0.0) != bpm
        {
            self.map = TempoMap::constant(bpm)?;
            if !manifest["transport"].is_null() && !manifest["transport"].is_object() {
                return Err(RecordingError::Data("invalid transport"));
            }
            manifest["transport"]["bpm"] = json!(bpm);
        }
        // The live clock has the transport range. Nota clamps only written automation.
        let value = |bpm: f64| f64::from(bpm.clamp(20.0, 300.0) as f32);
        let point = |beat: f64, bpm: f64| json!({"beat": beat, "value": value(bpm), "curve": 0.0});
        let mut bpm = base_bpm;
        let mut points = vec![point(0.0, bpm)];
        let mut steps = Vec::new();
        let edited = |a: &SessionTempoAnchor| last_edit.is_some_and(|edit| a.frame <= edit.frame);
        for anchor in (self.anchors.iter()).filter(|a| a.frame >= start && !edited(a)) {
            if anchor.bpm == bpm {
                continue;
            }
            if anchor.beat <= 1e-9 {
                points.clear();
            } else {
                points.push(point(anchor.beat, bpm));
            }
            points.push(point(anchor.beat, anchor.bpm));
            steps.push(anchor);
            bpm = anchor.bpm;
        }
        if steps.is_empty() {
            return Ok(opening);
        }

        let lanes = array(&mut manifest["master"]["automation"])?;
        if let Some(lane) = lanes
            .iter_mut()
            .find(|lane| lane["target"].as_i64() == Some(6))
        {
            lane["points"] = json!(points);
        } else {
            lanes.push(json!({"target": 6, "points": points}));
        }
        let map = TempoMap::from_manifest(manifest)?;
        let base_bpm = if steps[0].beat <= 1e-9 {
            steps[0].bpm
        } else {
            base_bpm
        };
        if map.bpm_at(0.0) != value(base_bpm)
            || steps
                .iter()
                .any(|anchor| map.bpm_at(anchor.beat) != value(anchor.bpm))
        {
            return Err(RecordingError::Data(
                "Session tempo cannot be represented in the Tempo lane",
            ));
        }
        self.session_tempo = Some(map);
        Ok(opening)
    }
}

type NoteKey = (u8, u8, u64);

/// Accepted loop events through a capture clock snapshot, shared with the preview worker.
#[derive(Clone)]
pub struct MidiReplay {
    pub(crate) lanes: Vec<Arc<VecDeque<Event>>>,
    pub(crate) laps: LoopClock,
    pub(crate) last: u64,
    pub(crate) latest: u64,
    pub(crate) replace: Option<u64>,
    // Where the take's tracks are now, once the project was edited during the take.
    pub(crate) tracks: Option<Vec<Option<usize>>>,
}

impl MidiReplay {
    pub fn replace_start(&self) -> Option<u64> {
        self.replace
    }

    /// Preview on a project whose tracks changed during the take, as `Recording::follow_tracks`.
    pub fn follow_tracks(&mut self, tracks: Vec<Option<usize>>) {
        self.tracks = Some(tracks);
    }

    pub fn unchanged_since(&self, previous: &Self) -> bool {
        self.last == previous.last
            && self.tracks == previous.tracks
            && self.latest == previous.latest
            && self.replace == previous.replace
            && self.lanes.len() == previous.lanes.len()
            && self
                .lanes
                .iter()
                .zip(&previous.lanes)
                .all(|(a, b)| Arc::ptr_eq(a, b))
    }

    /// Build a temporary playback document. `tempo` played before the first edit of the take. The session and recovery files are untouched.
    pub fn prepare(
        &self,
        document: &ProjectDocument,
        tempo: &TempoMap,
        rate: u32,
    ) -> Result<ProjectDocument, RecordingError> {
        if self.last >= crate::spool::MAX_TAKES as u64 {
            return Err(RecordingError::TakeSize);
        }
        let mut timeline = Timeline::new(tempo.clone(), rate);
        let edited = self.laps.edited();
        if edited {
            timeline.laps = Some(Laps {
                clock: self.laps.clone(),
                audio_start: 0,
            });
            timeline.lead_in = self.laps.lead_in(tempo);
        }
        let mut manifest = document.manifest().clone();
        let tracks = array(&mut manifest["tracks"])?;
        let mut pass = RecordedPass::default();
        let mut takes = Vec::new();
        for index in 0..=self.last {
            let lap = |index| self.laps.lap_start(index).ok_or(RecordingError::TakeSize);
            let capture_start = lap(index)?;
            takes.push(Take {
                start_frame: if edited {
                    capture_start + index
                } else {
                    (self.laps.lap_position(index)).ok_or(RecordingError::TakeSize)?
                },
                capture_start,
                frame_count: lap(index + 1)? - capture_start,
                audio: Vec::new(),
            });
        }
        let cue = timeline.cue(takes[0].start_frame);
        let first = self
            .replace
            .map_or(0, |frame| self.laps.lap_at(frame) as usize);
        for lane in &self.lanes {
            let mut events: Vec<_> = lane
                .iter()
                .filter(|event| event.frame() <= self.latest)
                .cloned()
                .collect();
            events.sort_by_key(|e| e.frame());
            let Some(Event::Midi { event, .. }) = events.first() else {
                continue;
            };
            let index = match &self.tracks {
                Some(tracks) => match tracks.get(event.track).copied().flatten() {
                    Some(index) => index,
                    None => continue,
                },
                None => event.track,
            };
            let track = track_as(tracks, index, 1)?;
            MidiLane {
                events: &events,
                takes: &takes,
                timeline: &timeline,
                first,
                cue,
                end: PassEnd::Open,
            }
            .place(index, track, &mut pass)?;
        }
        pass.apply_to(&mut manifest)?;
        Ok(document.with_session_manifest(manifest)?)
    }
}

fn event_range(events: &[Event], start: u64, end: u64) -> &[Event] {
    let first = events.partition_point(|event| event.frame() < start);
    let last = events.partition_point(|event| event.frame() < end);
    &events[first..last]
}

#[derive(Clone, Copy, PartialEq)]
enum PassEnd {
    Wrap,
    Stop,
    Open,
}

struct MidiLane<'a> {
    events: &'a [Event],
    takes: &'a [Take],
    timeline: &'a Timeline,
    first: usize,
    cue: f64,
    end: PassEnd,
}

impl MidiLane<'_> {
    fn place(
        &self,
        track_index: usize,
        track: &mut Value,
        pass: &mut RecordedPass,
    ) -> Result<Vec<MidiPlacement>, RecordingError> {
        let Self {
            takes,
            timeline,
            first,
            cue,
            ..
        } = *self;
        let written = Recording::place_midi_automation(
            self.events,
            pass,
            track_index,
            &track["automation"],
            takes,
            timeline,
        )?;
        let mut messages = Vec::new();
        let mut fold = MidiFold::default();
        for (index, take) in takes.iter().enumerate() {
            let start = take.capture_start;
            let end = start + take.frame_count;
            let range = event_range(self.events, start, end);
            let midi = range.iter().filter_map(|event| match *event {
                Event::Midi {
                    frame,
                    pickup_frames,
                    event,
                } if event.track == track_index => {
                    let offset = pickup_frames
                        .map_or(i128::from(frame - start), |frames| -i128::from(frames));
                    Some((offset, event.channel, event.kind))
                }
                _ => None,
            });
            let mut placement = fold_midi(
                &mut fold,
                midi,
                take,
                timeline,
                if index + 1 < takes.len() {
                    PassEnd::Wrap
                } else {
                    self.end
                },
            );
            if index >= first {
                placement
                    .controllers
                    .retain(|&(_, controller), _| !written.contains(&controller));
                messages.push(placement);
            }
        }
        if messages.iter().all(MidiPlacement::is_empty) {
            return Ok(Vec::new());
        }
        let song_start = messages
            .iter()
            .filter(|message| !message.is_empty())
            .map(|message| timeline.beat(message.start_frame) + message.first_offset(timeline))
            .fold(cue, f64::min)
            .max(0.0);
        let song_end = takes[first..]
            .iter()
            .map(|take| timeline.last_beat(take.start_frame..take.start_frame + take.frame_count))
            .chain(
                messages
                    .iter()
                    .map(|message| message.last_note_end(timeline)),
            )
            .fold(song_start, f64::max);
        let clips = array(&mut track["midiClips"])?;
        let existing = midi_recording_target(clips, cue);
        let clip = if let Some(index) = existing {
            &mut clips[index]
        } else {
            clips.push(json!({"startBeat": song_start, "active": true, "notes": []}));
            clips.last_mut().expect("clip just inserted")
        };
        let start = clip["startBeat"].as_f64().unwrap_or(0.0);
        let clip_start = start.min(song_start);
        if clip_start < start {
            RecordedPass::extend_midi_clip_left(clip, clip_start);
        }
        let length = clip["lengthBeats"].as_f64().unwrap_or(0.0);
        clip["lengthBeats"] = json!(length.max(song_end - clip_start));
        for message in &messages {
            let offset = timeline.beat(message.start_frame) - clip_start;
            message.add_to_clip(clip, offset, timeline, None)?;
        }

        Ok(messages)
    }
}

#[derive(Default)]
struct MidiPlacement {
    notes: Vec<Value>,
    controllers: BTreeMap<(u8, u8), BTreeMap<i128, f64>>,
    events: Vec<Value>,
    start_frame: u64,
    capture_start: u64,
    frame_count: u64,
}

impl MidiPlacement {
    fn is_empty(&self) -> bool {
        self.notes.is_empty() && self.controllers.is_empty() && self.events.is_empty()
    }

    /// A note can end past the last beat of its take where a tempo edit moved the playhead.
    fn last_note_end(&self, timeline: &Timeline) -> f64 {
        let start = timeline.beat(self.start_frame);
        let end = |note: &Value| Some(note["start"].as_f64()? + note["length"].as_f64()?);
        (self.notes.iter().filter_map(end)).fold(start, |last, end| last.max(start + end))
    }

    /// Where a slower tempo takes the playhead back during this take, from the take's start.
    fn returns(&self, timeline: &Timeline) -> impl Iterator<Item = (i128, f64, f64)> + '_ {
        let start = self.start_frame;
        let returns = timeline
            .returns(start..=start + self.frame_count)
            .collect::<Vec<_>>();
        (returns.into_iter())
            .map(move |(frame, left, landed)| (i128::from(frame - start), left, landed))
    }

    fn first_offset(&self, timeline: &Timeline) -> f64 {
        let first_note = self.notes.first().and_then(|note| note["start"].as_f64());
        let events = self
            .events
            .iter()
            .filter_map(|event| event["beat"].as_f64());
        let controllers = self.controllers.values().flat_map(|points| {
            let returns = self.returns(timeline).map(|(frame, ..)| frame);
            // A slower tempo can take later moves back before the first one.
            points.keys().next().copied().into_iter().chain(
                returns.filter(|frame| points.keys().next_back().is_some_and(|last| last >= frame)),
            )
        });
        let controllers = controllers.map(|frame| {
            timeline.midi_beat(self.start_frame, frame) - timeline.beat(self.start_frame)
        });
        // A tempo edited in the count-in moved the take's start from where the clip opens.
        let opened = timeline.cue(self.start_frame) - timeline.beat(self.start_frame);
        (first_note.into_iter())
            .chain(events)
            .chain(controllers)
            .fold(opened, f64::min)
    }

    /// Add the take to the clip of `length` beats that played while it was recorded. Every beat
    /// falls where the clip's own loop was (Nota ea4778c2 RecordingMidiFold.cpp 226-254, 428-482).
    fn overdub_slot(
        &self,
        clip: &mut Value,
        length: f64,
        timeline: &Timeline,
        clip_start: u64,
    ) -> Result<(), RecordingError> {
        let start = timeline.beat(self.start_frame);
        let lead = timeline.beat(clip_start) - start;
        let (pass, local) = (
            |beat: f64| ((beat - lead).max(0.0) / length + 1e-9).floor(),
            |beat: f64| {
                let beat = (beat - lead).max(0.0) % length;
                if length - beat < 1e-9 { 0.0 } else { beat }
            },
        );
        for note in &self.notes {
            let mut note = note.clone();
            note["start"] = json!(local(note["start"].as_f64().expect("recorded note start")));
            // Nota keeps only what is left of a note that is held for longer than the clip. Here
            // it fills the clip.
            if note["length"].as_f64().expect("recorded note duration") > length {
                note["length"] = json!(length);
                for key in ["bend", "pressure", "slide"] {
                    if let Some(points) = note["mpe"][key].as_array_mut() {
                        let kept = (points.iter().step_by(2))
                            .take_while(|beat| beat.as_f64().is_some_and(|beat| beat <= length))
                            .count();
                        points.truncate(2 * kept);
                    }
                }
            }
            array(&mut clip["notes"])?.push(note);
        }
        for (&(channel, ctl), points) in &self.controllers {
            let moves = points
                .iter()
                .map(|(&frame, &value)| {
                    (timeline.midi_beat(self.start_frame, frame) - start, value)
                })
                .collect::<Vec<_>>();
            let mut passes = moves
                .chunk_by(|left, right| pass(left.0) == pass(right.0))
                .peekable();
            while let Some(moves) = passes.next() {
                // The last value of a pass holds to the loop's end, and the take's last move ends
                // its range.
                let stop = match passes.peek() {
                    Some(_) => length,
                    None => local(moves[moves.len() - 1].0),
                };
                let moves = moves.iter().map(|&(beat, value)| (local(beat), value));
                let run = controller_run(clip, channel, ctl)?;
                crate::controllers::replace_controller(run, ctl, moves, stop)?;
            }
        }
        for event in &self.events {
            let mut event = event.clone();
            event["beat"] = json!(local(event["beat"].as_f64().expect("recorded event beat")));
            array(&mut clip["events"])?.push(event);
        }
        Ok(())
    }

    fn add_to_clip(
        &self,
        clip: &mut Value,
        offset: f64,
        timeline: &Timeline,
        played_length: Option<f64>,
    ) -> Result<(), RecordingError> {
        let inside = |beat: f64| played_length.is_none_or(|end| beat >= -1e-9 && beat < end - 1e-9);
        for note in &self.notes {
            let local = offset + note["start"].as_f64().expect("recorded note start");
            if !inside(local) {
                continue;
            }
            let mut note = note.clone();
            note["start"] = json!(if played_length.is_some() {
                local.max(0.)
            } else {
                local
            });
            if let Some(end) = played_length {
                let length = note["length"].as_f64().expect("recorded note duration");
                note["length"] = json!(length.min(end - local.max(0.)));
            }
            array(&mut clip["notes"])?.push(note);
        }
        for (&(channel, ctl), points) in &self.controllers {
            let start = timeline.beat(self.start_frame);
            let to_beat = |frame| offset + (timeline.midi_beat(self.start_frame, frame) - start);
            let end = i128::from(self.frame_count) + 1;
            let mut from = i128::MIN;
            let mut held = None;
            // A slower tempo takes the playhead back, so the moves after it start another range.
            for (until, stop) in (self.returns(timeline))
                .map(|(frame, left, _)| {
                    let stop = offset + left - start;
                    (frame, played_length.map_or(stop, |length| length.min(stop)))
                })
                .chain([(end, played_length.unwrap_or_else(|| to_beat(end - 1)))])
            {
                let mut moved = (held.map(|value| (from, value)).into_iter())
                    .chain(
                        points
                            .range(from..until)
                            .map(|(&frame, &value)| (frame, value)),
                    )
                    .inspect(|&(_, value)| held = Some(value))
                    .filter_map(|(frame, value)| {
                        let local = to_beat(frame);
                        inside(local).then_some((local.max(0.), value))
                    })
                    .peekable();
                from = until;
                if moved.peek().is_none() {
                    continue;
                }
                let run = controller_run(clip, channel, ctl)?;
                crate::controllers::replace_controller(run, ctl, moved, stop)?;
            }
        }
        for event in &self.events {
            let local = offset + event["beat"].as_f64().expect("recorded event beat");
            if !inside(local) {
                continue;
            }
            let mut event = event.clone();
            event["beat"] = json!(local.max(0.));
            array(&mut clip["events"])?.push(event);
        }
        Ok(())
    }
}

/// The clip's curve of one controller, empty when it has none yet.
fn controller_run(clip: &mut Value, channel: u8, ctl: u8) -> Result<&mut Value, RecordingError> {
    let runs = array(&mut clip["controllers"])?;
    let index = runs.iter().position(|entry| {
        entry["ctl"].as_u64() == Some(u64::from(ctl))
            && entry["channel"].as_u64().unwrap_or(1).max(1) == u64::from(channel) + 1
    });
    let index = index.unwrap_or_else(|| {
        runs.push(json!({"channel": channel + 1, "ctl": ctl, "beats": [], "values": []}));
        runs.len() - 1
    });
    Ok(&mut runs[index])
}

struct Held {
    start: i128,
    velocity: f32,
    articulation: Option<u16>,
    expression: [Vec<f64>; 3],
    /// The part before the wrap is a note of the last pass.
    continued: bool,
}

#[derive(Default)]
struct MidiFold {
    held: BTreeMap<NoteKey, Held>,
    articulation: [Option<u16>; 16],
}

#[derive(Default)]
struct ControllerSweep {
    // None marks the first unvisited frame after a written span.
    moves: BTreeMap<u64, Option<f64>>,
    held: f64,
}

impl ControllerSweep {
    fn overdub(&mut self, moves: BTreeMap<u64, f64>, end: u64) {
        let (&start, _) = moves.first_key_value().expect("controller movement");
        self.held = *moves.last_key_value().expect("controller movement").1;
        // A partial lap replaces only the frames it visited; resume the older sweep after it.
        let mut replaced = self.moves.split_off(&start);
        if let Some(after) = end.checked_add(1) {
            let mut tail = replaced.split_off(&after);
            let resume = replaced
                .last_key_value()
                .or_else(|| self.moves.last_key_value())
                .and_then(|(_, value)| *value);
            tail.entry(after).or_insert(resume);
            self.moves.extend(tail);
        }
        self.moves
            .extend(moves.into_iter().map(|(frame, value)| (frame, Some(value))));
    }
}

/// Saves the exact float. A 7-bit key keeps the `n / 127` number that earlier takes contain.
fn saved_velocity(velocity: f32) -> f64 {
    let step = f64::from(ndms_midi::velocity_byte(velocity)) / 127.0;
    if step as f32 == velocity {
        step
    } else {
        f64::from(velocity)
    }
}

fn controller_value(event: MidiEventKind) -> Option<(u8, f64)> {
    match event {
        MidiEventKind::Controller {
            controller: 6 | 38 | 96..=101 | 120..=127,
            ..
        }
        | MidiEventKind::ControlChange {
            controller: 6 | 38 | 96..=101 | 120..=127,
            ..
        } => None,
        MidiEventKind::ControlChange { controller, value } => {
            Some((controller, f64::from(value) / 127.0))
        }
        MidiEventKind::Controller {
            controller, value, ..
        } => Some((controller, f64::from(value))),
        MidiEventKind::ChannelPressure { value } => Some((129, f64::from(value) / 127.0)),
        MidiEventKind::PitchBend { value } => {
            Some((128, f64::from(ndms_midi::normalized_wheel(value))))
        }
        _ => None,
    }
}

fn fold_midi(
    state: &mut MidiFold,
    events: impl Iterator<Item = (i128, u8, MidiEventKind)>,
    take: &Take,
    timeline: &Timeline,
    end: PassEnd,
) -> MidiPlacement {
    let MidiFold { held, articulation } = state;
    let beat = |offset| timeline.midi_beat(take.start_frame, offset);
    let start_beat = beat(0);
    let mut placement = MidiPlacement {
        start_frame: take.start_frame,
        capture_start: take.capture_start,
        frame_count: take.frame_count,
        ..MidiPlacement::default()
    };
    let finish =
        |notes: &mut Vec<_>, (channel, pitch, _): NoteKey, note: Held, end, release: u8| {
            if end <= note.start {
                return;
            }
            let note_start = beat(note.start);
            let mut value = json!({
                "start": note_start - start_beat, "pitch": pitch,
                "length": Timeline::note_length(note_start, beat(end)),
                "channel": channel + 1, "velocity": saved_velocity(note.velocity),
                "releaseVelocity": f64::from(release) / 127.0
            });
            if let Some(index) = note.articulation {
                value["articulation"] = json!(index);
            }
            for (key, points) in ["bend", "pressure", "slide"]
                .into_iter()
                .zip(note.expression)
            {
                if !points.is_empty() {
                    value["mpe"][key] = json!(points);
                }
            }
            notes.push(value);
        };

    for (frame, channel, event) in events {
        let event = match event {
            MidiEventKind::NoteOn {
                note_id,
                pitch,
                velocity: 0.0,
            } => MidiEventKind::NoteOff {
                note_id,
                pitch,
                velocity: 0,
            },
            event => event,
        };
        match event {
            MidiEventKind::NoteOn { note_id, pitch, velocity } => {
                let key = (channel, pitch, note_id);
                let note = Held { start: frame, velocity, articulation: articulation[usize::from(channel)], expression: Default::default(), continued: false };
                if let Some(previous) = held.insert(key, note) {
                    finish(&mut placement.notes, key, previous, frame, 0);
                }
            }
            MidiEventKind::NoteOff { note_id, pitch, velocity } => {
                let key = (channel, pitch, note_id);
                // A continuation that ends where it starts ended with the last pass.
                if let Some(note) = held.remove(&key)
                    && !(note.continued && frame == note.start)
                {
                    // Two edges can share the capture clock's last sample.
                    let end = if frame == note.start {
                        (frame + 1).min(i128::from(take.frame_count))
                    } else {
                        frame
                    };
                    finish(&mut placement.notes, key, note, end, velocity);
                }
            }
            MidiEventKind::AllNotesOff | MidiEventKind::ControlChange { controller: 120 | 123, .. } | MidiEventKind::Controller { controller: 120 | 123, .. } => {
                held.retain(|&key, note| {
                    if key.0 != channel {
                        return true;
                    }
                    if !(note.continued && frame == note.start) {
                        let owned = Held { start: note.start, velocity: note.velocity, articulation: note.articulation, expression: std::mem::take(&mut note.expression), continued: note.continued };
                        finish(&mut placement.notes, key, owned, frame, 0);
                    }
                    false
                });
            }
            MidiEventKind::Expression { note_id, pitch, dimension, value } => {
                let key = (channel, pitch, note_id);
                if let Some(note) = held.get_mut(&key) {
                    let index = match dimension {
                        ExpressionDimension::Pitch => 0,
                        ExpressionDimension::Pressure => 1,
                        ExpressionDimension::Timbre => 2,
                    };
                    let points = &mut note.expression[index];
                    let last = points.iter().rev().nth(1).copied().unwrap_or(0.0);
                    let local = (beat(frame) - beat(note.start)).max(last);
                    if points.len() >= 2 && points[points.len() - 2] == local {
                        *points.last_mut().expect("existing point") = f64::from(value);
                    } else {
                        points.extend([local, f64::from(value)]);
                    }
                }
            }
            MidiEventKind::Controller { .. } | MidiEventKind::ControlChange { .. } | MidiEventKind::ChannelPressure { .. } | MidiEventKind::PitchBend { .. } => {
                if let Some((number, value)) = controller_value(event) {
                    placement.controllers.entry((channel, number)).or_default().insert(frame, value);
                }
            }
            MidiEventKind::ProgramChange { program } => placement.events.push(json!({
                "beat": beat(frame) - start_beat, "channel": channel + 1, "program": program
            })),
            MidiEventKind::PolyPressure { pitch, value } => placement.events.push(json!({
                "beat": beat(frame) - start_beat, "channel": channel + 1, "pitch": pitch, "pressure": value
            })),
            MidiEventKind::ArticulationAction { .. } | MidiEventKind::AddressedPedal { .. } => {}
            MidiEventKind::Articulation { index } => articulation[usize::from(channel)] = Some(index),
        }
    }
    // While recording, a key still down belongs to live input until release or wrap.
    if end == PassEnd::Open {
        held.clear();
    }
    let next_pass = end == PassEnd::Wrap;
    for (key, note) in std::mem::take(held) {
        let end = i128::from(take.frame_count);
        let head = !next_pass || beat(end) - beat(note.start) >= crate::MIN_LOOP_HEAD_BEATS;
        if next_pass {
            let carry = Held {
                start: 0,
                velocity: note.velocity,
                articulation: note.articulation,
                expression: std::array::from_fn(|i| {
                    note.expression[i]
                        .last()
                        .map_or_else(Vec::new, |&value| vec![0.0, value])
                }),
                continued: head,
            };
            held.insert(key, carry);
        }
        if head {
            finish(&mut placement.notes, key, note, end, 0);
        }
    }
    placement.notes.sort_by(|left, right| {
        left["start"]
            .as_f64()
            .unwrap()
            .total_cmp(&right["start"].as_f64().unwrap())
    });
    placement
}

fn track_as(
    tracks: &mut [Value],
    index: usize,
    expected: u64,
) -> Result<&mut Value, RecordingError> {
    tracks
        .get_mut(index)
        .filter(|track| {
            track.is_object()
                && (track["type"].as_u64() == Some(expected)
                    || expected == 0 && track["type"].is_null())
        })
        .ok_or(RecordingError::Data("recording target track"))
}

fn array(value: &mut Value) -> Result<&mut Vec<Value>, RecordingError> {
    if value.is_null() {
        *value = Value::Array(Vec::new());
    }
    value
        .as_array_mut()
        .ok_or(RecordingError::Data("project array"))
}

fn sample_ref(path: &Path) -> Result<&str, RecordingError> {
    path.to_str()
        .ok_or(RecordingError::Data("sample path is not UTF-8"))
}

fn next_take_number(takes: &[Value], key: &str) -> Result<i32, RecordingError> {
    let high = takes
        .iter()
        .filter_map(|take| take[key].as_i64())
        .max()
        .unwrap_or(0)
        .max(0);
    i32::try_from(high.saturating_add(1)).map_err(|_| RecordingError::TakeSize)
}
