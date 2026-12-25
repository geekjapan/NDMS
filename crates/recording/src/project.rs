// SPDX-License-Identifier: AGPL-3.0-only
// Copyright (c) 2026 Nota DAW Team and contributors. See AUTHORS and LICENSES/.
// Take and MIDI pass semantics follow Nota ea4778c2.

use std::collections::BTreeMap;
use std::path::Path;

use ndms_midi::{ExpressionDimension, MidiEventKind};
use ndms_project::ProjectDocument;
use ndms_session::{ProjectSession, Stamp};
use ndms_transport::TempoMap;
use serde_json::{Value, json};

use crate::spool::{Event, Recording, Take};
use crate::{MidiMode, RecordingError};

impl Recording {
    /// Saves a new bundle using the session revision supplied by the caller.
    /// The session and its existing bundle remain available independently.
    pub fn commit(
        &self,
        session: &ProjectSession,
        expected: Stamp,
        destination: &Path,
    ) -> Result<ProjectDocument, RecordingError> {
        let snapshot = session.preview(expected, &[])?;
        let document = snapshot.document();
        let selected = self.takes.get(self.selected).ok_or(RecordingError::Empty)?;
        let timeline = Timeline {
            map: TempoMap::from_manifest(document.manifest())?,
            rate: self.config.sample_rate,
        };
        let mut manifest = document.manifest().clone();
        let tracks = array(&mut manifest["tracks"])?;
        self.place_audio(tracks, selected, &timeline)?;
        self.place_midi(tracks, selected, &timeline)?;
        self.place_session(tracks, selected, &timeline, document)?;
        if &manifest == document.manifest() {
            return Err(RecordingError::Empty);
        }

        let roots = document
            .asset_roots()
            .map(Path::to_owned)
            .chain([self.assets.clone()])
            .collect::<Vec<_>>();
        let candidate = document.with_asset_roots(&roots)?.with_manifest(manifest)?;
        Ok(ndms_storage::save_as(&candidate, destination)?)
    }

    fn place_audio(
        &self,
        tracks: &mut [Value],
        selected: &Take,
        timeline: &Timeline,
    ) -> Result<(), RecordingError> {
        for (route_index, route) in self.config.audio.iter().enumerate() {
            let track = track_as(tracks, route.track, 0)?;
            let start = timeline.beat(selected.start_frame);
            let recorded = &selected.audio[route_index];
            let sample = sample_ref(&recorded.path)?;
            let mut clip = json!({
                "sample": sample, "startBeat": start, "active": true,
                "sourceOffsetFrames": 0, "lengthFrames": selected.frame_count, "gain": 1
            });
            if self.config.loop_frames.is_some() {
                let takes = array(&mut track["takes"])?;
                let group = next_take_number(takes, "group")?;
                let first_id = next_take_number(takes, "id")?;
                for (index, take) in self.takes.iter().enumerate() {
                    let id = first_id
                        .checked_add(index as i32)
                        .ok_or(RecordingError::TakeSize)?;
                    let audio = &take.audio[route_index];
                    takes.push(json!({
                        "id": id, "number": index + 1, "group": group, "sample": sample_ref(&audio.path)?,
                        "originBeat": start, "sourceOffsetFrames": 0, "lengthFrames": take.frame_count
                    }));
                    if index == self.selected {
                        clip["takeId"] = json!(id);
                    }
                }
            }
            array(&mut track["audioClips"])?.push(clip);
        }
        Ok(())
    }

    fn place_midi(
        &self,
        tracks: &mut [Value],
        selected: &Take,
        timeline: &Timeline,
    ) -> Result<(), RecordingError> {
        let replace_at = self
            .takes
            .iter()
            .rposition(|take| {
                self.event_range(take.capture_start, take.capture_start + take.frame_count)
                    .iter()
                    .any(|event| matches!(event,
                        Event::Midi { event, .. }
                            if matches!(event.kind, MidiEventKind::NoteOn { velocity: 1.., .. })
                                && self.config.midi.iter().any(|route| {
                                    route.track == event.track && matches!(route.mode, MidiMode::Replace)
                                })
                    ))
            })
            .unwrap_or(0);
        for route in &self.config.midi {
            let track = track_as(tracks, route.track, 1)?;
            let song_start = timeline.beat(selected.start_frame);
            let first = match route.mode {
                MidiMode::Overdub => 0,
                MidiMode::Replace => replace_at,
            };
            let mut messages = Vec::new();
            let mut fold = MidiFold::default();
            for (index, take) in self.takes.iter().enumerate() {
                let start = take.capture_start;
                let end = start + take.frame_count;
                let range = self.event_range(start, end);
                let midi = range.iter().filter_map(|event| match *event {
                    Event::Midi { frame, event } if event.track == route.track => {
                        Some((frame - start, event.channel, event.kind))
                    }
                    _ => None,
                });
                let mut placement = fold_midi(
                    &mut fold,
                    midi,
                    take,
                    timeline,
                    index + 1 < self.takes.len(),
                );
                if index >= first {
                    // A track-level automation lane has priority over the matching clip controller.
                    if let Some(lanes) = track["automation"].as_array() {
                        placement.controllers.retain(|&(_, control), _| {
                            !lanes.iter().any(|lane| {
                                lane["target"].as_u64() == Some(7)
                                    && lane["paramIndex"].as_u64() == Some(u64::from(control))
                                    && lane["points"]
                                        .as_array()
                                        .is_some_and(|points| !points.is_empty())
                            })
                        });
                    }
                    messages.push(placement);
                }
            }
            if messages.iter().all(MidiPlacement::is_empty) {
                continue;
            }
            let span = self.takes[first..]
                .iter()
                .map(|take| take.frame_count)
                .max()
                .unwrap_or(0);
            let song_end = timeline.beat(selected.start_frame + span);
            let clips = array(&mut track["midiClips"])?;
            let existing = clips.iter().position(|clip| {
                let start = clip["startBeat"].as_f64().unwrap_or(0.0);
                let end = start + clip["lengthBeats"].as_f64().unwrap_or(0.0);
                (start..end).contains(&song_start)
                    && clip["active"].as_bool().unwrap_or(true)
                    && clip["loop"].is_null()
                    && clip["clipSourceId"].is_null()
            });
            let clip = if let Some(index) = existing {
                &mut clips[index]
            } else {
                clips.push(json!({"startBeat": song_start, "active": true, "notes": []}));
                clips.last_mut().expect("clip just inserted")
            };
            let clip_start = clip["startBeat"].as_f64().unwrap_or(0.0);
            let length = clip["lengthBeats"]
                .as_f64()
                .unwrap_or(0.0)
                .max(song_end - clip_start);
            clip["lengthBeats"] = json!(length);
            for message in messages {
                message.add_to_clip(clip, song_start - clip_start, timeline)?;
            }
        }
        Ok(())
    }

    fn event_range(&self, start: u64, end: u64) -> &[Event] {
        let first = self.events.partition_point(|event| event.frame() < start);
        let last = self.events.partition_point(|event| event.frame() < end);
        &self.events[first..last]
    }

    fn place_session(
        &self,
        tracks: &mut [Value],
        take: &Take,
        timeline: &Timeline,
        document: &ProjectDocument,
    ) -> Result<(), RecordingError> {
        let end = take.capture_start + take.frame_count;
        let mut active = BTreeMap::new();
        let mut intervals = Vec::new();
        for event in self.event_range(0, end) {
            let Event::Slot {
                frame,
                track,
                scene,
            } = *event
            else {
                continue;
            };
            if let Some((start, previous_scene)) = active.remove(&track)
                && frame > take.capture_start.max(start)
            {
                intervals.push((track, previous_scene, start, frame));
            }
            if let Some(scene) = scene {
                active.insert(track, (frame, scene));
            }
        }
        intervals.extend(
            active
                .into_iter()
                .map(|(track, (start, scene))| (track, scene, start, end)),
        );
        intervals.sort_by_key(|&(track, _, start, _)| (track, start));
        for (track_index, scene, launch, stop) in intervals {
            let start = launch.max(take.capture_start);
            if start >= stop {
                continue;
            }
            let track = tracks
                .get_mut(track_index)
                .ok_or(RecordingError::Data("Session track"))?;
            let slot = track["sessionSlots"]
                .as_array()
                .and_then(|slots| {
                    slots
                        .iter()
                        .find(|slot| slot["scene"].as_u64().unwrap_or(0) == scene as u64)
                })
                .cloned()
                .ok_or(RecordingError::Data("Session slot"))?;
            let target_start = timeline.beat(take.start_frame + (start - take.capture_start));
            let target_end = timeline.beat(take.start_frame + (stop - take.capture_start));
            let phase = timeline.beat(start) - timeline.beat(launch);
            if slot["audio"].is_null() {
                place_midi_slot(track, &slot, target_start, target_end - target_start, phase)?;
            } else {
                place_audio_slot(
                    track,
                    &slot,
                    target_start,
                    target_end,
                    phase,
                    timeline,
                    document,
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
    let mut manifest = document.manifest().clone();
    let track = track_as(array(&mut manifest["tracks"])?, track_index, 0)?;
    let takes = array(&mut track["takes"])?;
    let take = takes
        .iter()
        .find(|take| take["id"].as_i64() == Some(i64::from(take_id)))
        .ok_or(RecordingError::Data("saved take ID"))?
        .clone();
    let group = take["group"]
        .as_i64()
        .ok_or(RecordingError::Data("saved take group"))?;
    let same_group: Vec<_> = takes
        .iter()
        .filter(|take| take["group"].as_i64() == Some(group))
        .filter_map(|take| take["id"].as_i64())
        .collect();
    let clips = array(&mut track["audioClips"])?;
    let mut matching = clips.iter_mut().filter(|clip| {
        clip["takeId"]
            .as_i64()
            .is_some_and(|id| same_group.contains(&id))
    });
    let clip = matching
        .next()
        .ok_or(RecordingError::Data("saved take has no active section"))?;
    if matching.next().is_some()
        || !clip["joinedEdges"].is_null() && clip["joinedEdges"].as_i64() != Some(0)
    {
        return Err(RecordingError::Data("saved take already has a comp"));
    }
    for (clip_key, take_key) in [
        ("takeId", "id"),
        ("sample", "sample"),
        ("startBeat", "originBeat"),
        ("sourceOffsetFrames", "sourceOffsetFrames"),
        ("lengthFrames", "lengthFrames"),
    ] {
        clip[clip_key] = take[take_key].clone();
    }
    Ok(document.with_manifest(manifest)?)
}

fn place_midi_slot(
    track: &mut Value,
    slot: &Value,
    start: f64,
    span: f64,
    phase: f64,
) -> Result<(), RecordingError> {
    let period = slot["lengthBeats"].as_f64().unwrap_or(4.0);
    let looping = slot["loop"].as_bool().unwrap_or(true);
    let length = if looping {
        span
    } else {
        span.min(period - phase)
    };
    if length <= 0.0 || period <= 0.0 {
        return Ok(());
    }
    let mut clip = json!({"startBeat": start, "lengthBeats": length, "active": true, "notes": []});
    for key in ["notes", "controllers", "events", "name"] {
        if let Some(value) = slot.get(key) {
            clip[key] = value.clone();
        }
    }
    if looping || phase > 0.0 {
        clip["loop"] = json!({"begin": 0, "end": period, "offset": phase});
    }
    array(&mut track["midiClips"])?.push(clip);
    Ok(())
}

fn place_audio_slot(
    track: &mut Value,
    slot: &Value,
    start: f64,
    end: f64,
    phase: f64,
    timeline: &Timeline,
    document: &ProjectDocument,
) -> Result<(), RecordingError> {
    let clip = &slot["audio"];
    if clip["warpEnabled"].as_i64().unwrap_or(0) != 0
        || clip["pitchSemitones"].as_f64().unwrap_or(0.0) != 0.0
        || clip["reversed"].as_bool().unwrap_or(false)
        || [
            "clipSourceId",
            "loop",
            "loopTiming",
            "retainedTiming",
            "adsr",
            "panEnvelope",
            "volumeEnvelope",
        ]
        .iter()
        .any(|&key| !clip[key].is_null())
    {
        return Err(RecordingError::Data(
            "Session audio timing or processing is unsupported",
        ));
    }
    let period = slot["lengthBeats"].as_f64().unwrap_or(4.0);
    if !period.is_finite() || period <= 0.0 {
        return Err(RecordingError::Data("Session audio slot length"));
    }
    let looping = slot["loop"].as_bool().unwrap_or(true);
    if !looping && phase >= period {
        return Ok(());
    }
    let sample = clip["sample"]
        .as_str()
        .ok_or(RecordingError::Data("Session audio sample"))?;
    let path = document.resolve_sample(sample)?;
    let info =
        ndms_media::Audio::read(&path).map_err(|source| RecordingError::Media { path, source })?;
    let base = clip["sourceOffsetFrames"].as_f64().unwrap_or(0.0);
    let source_length = clip["lengthFrames"]
        .as_u64()
        .filter(|&n| n > 0)
        .unwrap_or_else(|| (info.frames.len() as u64).saturating_sub(base as u64));
    let clip_rate = f64::from(info.sample_rate);
    let mut beat = start;
    let mut offset = phase.rem_euclid(period);
    let clips = array(&mut track["audioClips"])?;
    for _ in 0..4096 {
        if beat >= end {
            return Ok(());
        }
        let until = (beat + period - offset).min(end);
        if until <= beat {
            return Err(RecordingError::Data("Session audio period is too short"));
        }
        let skip = ((timeline.map.seconds_at(beat) - timeline.map.seconds_at(beat - offset))
            * clip_rate)
            .round() as u64;
        let length =
            (((timeline.map.seconds_at(until) - timeline.map.seconds_at(beat)) * clip_rate).round()
                as u64)
                .min(source_length.saturating_sub(skip));
        if length > 0 {
            let mut piece = clip.clone();
            piece["startBeat"] = json!(beat);
            piece["sourceOffsetFrames"] = json!(base + skip as f64);
            piece["lengthFrames"] = json!(length);
            clips.push(piece);
        }
        if !looping {
            return Ok(());
        }
        offset = 0.0;
        beat = until;
    }
    Err(RecordingError::TakeSize)
}

struct Timeline {
    map: TempoMap,
    rate: u32,
}

impl Timeline {
    fn beat(&self, frame: u64) -> f64 {
        self.map.frame_to_beat(frame, self.rate)
    }
}

type NoteKey = (u8, u8, u64);

#[derive(Default)]
struct MidiPlacement {
    notes: Vec<Value>,
    controllers: BTreeMap<(u8, u8), BTreeMap<u64, f64>>,
    events: Vec<Value>,
    start_frame: u64,
    frame_count: u64,
}

impl MidiPlacement {
    fn is_empty(&self) -> bool {
        self.notes.is_empty() && self.controllers.is_empty() && self.events.is_empty()
    }

    fn add_to_clip(
        self,
        clip: &mut Value,
        offset: f64,
        timeline: &Timeline,
    ) -> Result<(), RecordingError> {
        for mut note in self.notes {
            note["start"] = json!(offset + note["start"].as_f64().expect("recorded note start"));
            array(&mut clip["notes"])?.push(note);
        }
        for ((channel, ctl), points) in self.controllers {
            let runs = array(&mut clip["controllers"])?;
            let index = runs.iter().position(|entry| {
                entry["ctl"].as_u64() == Some(u64::from(ctl))
                    && entry["channel"].as_u64().unwrap_or(1).max(1) == u64::from(channel) + 1
            });
            let run = if let Some(index) = index {
                &mut runs[index]
            } else {
                runs.push(json!({"channel": channel + 1, "ctl": ctl, "beats": [], "values": []}));
                runs.last_mut().expect("controller just inserted")
            };
            let start = timeline.beat(self.start_frame);
            let to_beat = |frame| offset + (timeline.beat(self.start_frame + frame) - start);
            crate::controllers::replace_controller(
                run,
                ctl,
                points
                    .into_iter()
                    .map(|(frame, value)| (to_beat(frame), value)),
                to_beat(self.frame_count),
            )?;
        }
        for mut event in self.events {
            event["beat"] = json!(offset + event["beat"].as_f64().expect("recorded event beat"));
            array(&mut clip["events"])?.push(event);
        }
        Ok(())
    }
}

struct Held {
    start: u64,
    velocity: u8,
    articulation: Option<u16>,
    expression: [Vec<f64>; 3],
}

#[derive(Default)]
struct MidiFold {
    held: BTreeMap<NoteKey, Held>,
    articulation: [Option<u16>; 16],
}

fn fold_midi(
    state: &mut MidiFold,
    events: impl Iterator<Item = (u64, u8, MidiEventKind)>,
    take: &Take,
    timeline: &Timeline,
    next_pass: bool,
) -> MidiPlacement {
    let MidiFold { held, articulation } = state;
    let beat = |offset| timeline.beat(take.start_frame + offset);
    let start_beat = beat(0);
    let mut placement = MidiPlacement {
        start_frame: take.start_frame,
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
                "start": note_start - start_beat, "length": beat(end) - note_start, "pitch": pitch,
                "channel": channel + 1, "velocity": f64::from(note.velocity) / 127.0,
                "releaseVelocity": f64::from(release) / 127.0
            });
            if let Some(index) = note.articulation {
                value["articulation"] = json!(index);
            }
            if channel != 0 {
                // Nota stores the routed channel in the low five bits of a v39 bend route.
                value["mpe"]["bendRoute"] = json!([0, (48 << 5) | u16::from(channel + 1)]);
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
        let mut controller = |number, value| {
            placement
                .controllers
                .entry((channel, number))
                .or_default()
                .insert(frame, value);
        };
        match event {
            MidiEventKind::NoteOn { note_id, pitch, velocity } if velocity != 0 => {
                let key = (channel, pitch, note_id);
                let note = Held { start: frame, velocity, articulation: articulation[usize::from(channel)], expression: Default::default() };
                if let Some(previous) = held.insert(key, note) {
                    finish(&mut placement.notes, key, previous, frame, 0);
                }
            }
            MidiEventKind::NoteOn { note_id, pitch, velocity } | MidiEventKind::NoteOff { note_id, pitch, velocity } => {
                let key = (channel, pitch, note_id);
                if let Some(note) = held.remove(&key) {
                    finish(&mut placement.notes, key, note, frame, velocity);
                }
            }
            MidiEventKind::AllNotesOff | MidiEventKind::ControlChange { controller: 120 | 123, .. } => {
                held.retain(|&key, note| {
                    if key.0 != channel {
                        return true;
                    }
                    let owned = Held { start: note.start, velocity: note.velocity, articulation: note.articulation, expression: std::mem::take(&mut note.expression) };
                    finish(&mut placement.notes, key, owned, frame, 0);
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
                    let local = beat(frame) - beat(note.start);
                    let points = &mut note.expression[index];
                    if points.len() >= 2 && points[points.len() - 2] == local {
                        *points.last_mut().expect("existing point") = f64::from(value);
                    } else {
                        points.extend([local, f64::from(value)]);
                    }
                }
            }
            MidiEventKind::ControlChange { controller: 6 | 38 | 96..=101 | 120..=127, .. } => {}
            MidiEventKind::ControlChange { controller: ctl, value } => controller(ctl, f64::from(value) / 127.0),
            MidiEventKind::ChannelPressure { value } => controller(129, f64::from(value) / 127.0),
            MidiEventKind::PitchBend { value } => controller(128, (f64::from(value) - 8192.0) / 8192.0),
            MidiEventKind::ProgramChange { program } => placement.events.push(json!({
                "beat": beat(frame) - start_beat, "channel": channel + 1, "program": program
            })),
            MidiEventKind::PolyPressure { pitch, value } => placement.events.push(json!({
                "beat": beat(frame) - start_beat, "channel": channel + 1, "pitch": pitch, "pressure": value
            })),
            MidiEventKind::Articulation { index } => articulation[usize::from(channel)] = Some(index),
        }
    }
    for (key, note) in std::mem::take(held) {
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
            };
            held.insert(key, carry);
        }
        if !next_pass || beat(take.frame_count) - beat(note.start) >= 1.0 / 64.0 {
            finish(&mut placement.notes, key, note, take.frame_count, 0);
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
