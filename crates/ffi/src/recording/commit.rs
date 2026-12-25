// SPDX-License-Identifier: AGPL-3.0-only
// Take placement adapted from Nota's EngineRecordingAudio.cpp.
// Copyright (c) 2026 Nota DAW Team and contributors. See AUTHORS.

use std::path::Path;

use ndms_media::Audio;
use serde_json::{Value, json};

use super::{AudioLane, LoopWindow, Take};
use crate::{NotaResult, state::Engine};

struct FilePlacement {
    track: usize,
    audio: Audio,
    channels: u16,
    clips: Vec<ClipPlacement>,
    take: Option<TakePlacement>,
}

struct ClipPlacement {
    beat: f64,
    offset: usize,
    len: usize,
}

struct TakePlacement {
    id: i32,
    group: i32,
    number: i32,
    origin: f64,
    offset: usize,
    len: usize,
}

struct Carve {
    track: usize,
    clips: Vec<Value>,
}

pub(super) fn place(
    engine: &mut Engine,
    take: &Take,
    include_events: bool,
    only_track: Option<i32>,
) -> Result<(), NotaResult> {
    let mut files = Vec::new();
    let mut carves = Vec::new();
    let mut next_group = engine.document().manifest()["tracks"]
        .as_array()
        .ok_or(NotaResult::InvalidArg)?
        .iter()
        .flat_map(|track| track["takes"].as_array().into_iter().flatten())
        .filter_map(|row| row["group"].as_i64())
        .max()
        .unwrap_or(0);
    for lane in take
        .audio
        .iter()
        .filter(|lane| only_track.is_none_or(|track| lane.track == track))
    {
        if lane.captured.is_empty() {
            continue;
        }
        let Some(track) = engine.track_index(lane.track) else {
            continue;
        };
        if let Some(window) = take.loop_window {
            let parts = passes(lane, window);
            if parts.len() >= 2 {
                next_group = next_group.checked_add(1).ok_or(NotaResult::Unknown)?;
                let group = i32::try_from(next_group).map_err(|_| NotaResult::Unknown)?;
                let mut number = engine.document().manifest()["tracks"][track]["takes"]
                    .as_array()
                    .into_iter()
                    .flatten()
                    .filter_map(|row| row["number"].as_i64())
                    .max()
                    .unwrap_or(0);
                let mut coverage = vec![(0, window.frames)];
                let mut latest = Vec::with_capacity(parts.len());
                for &(source, offset, len) in parts.iter().rev() {
                    let mut uncovered = Vec::new();
                    let mut clips = Vec::new();
                    for (begin, end) in coverage {
                        let first = begin.max(offset);
                        let last = end.min(offset + len);
                        if first >= last {
                            uncovered.push((begin, end));
                            continue;
                        }
                        clips.push(ClipPlacement {
                            beat: take.beat_after_frames(window.beat, first),
                            offset: first,
                            len: last - first,
                        });
                        if begin < first {
                            uncovered.push((begin, first));
                        }
                        if last < end {
                            uncovered.push((last, end));
                        }
                    }
                    coverage = uncovered;
                    latest.push((source, offset, len, clips));
                }
                for (source, offset, len, clips) in latest.into_iter().rev() {
                    number = number.checked_add(1).ok_or(NotaResult::Unknown)?;
                    let id = engine.allocate_take_id()?;
                    let number = i32::try_from(number).map_err(|_| NotaResult::Unknown)?;
                    let mut pcm = vec![[0.0; 2]; window.frames];
                    pcm[offset..offset + len].copy_from_slice(&lane.captured[source..source + len]);
                    files.push(FilePlacement {
                        track,
                        audio: Audio {
                            sample_rate: take.rate,
                            frames: pcm,
                        },
                        channels: lane.width as u16,
                        clips,
                        take: Some(TakePlacement {
                            id,
                            group,
                            number,
                            origin: window.beat,
                            offset,
                            len,
                        }),
                    });
                }
                let end = take.beat_after_frames(window.beat, window.frames);
                carves.push(make_carve(engine, take, track, window.beat, end)?);
                continue;
            }
            let Some(&(_, offset, len)) = parts.first() else {
                continue;
            };
            let wrapped = offset + len == window.frames;
            let mut pcm = vec![[0.0; 2]; window.frames];
            pcm[offset..offset + len].copy_from_slice(&lane.captured[..len]);
            let start = if wrapped {
                window.beat
            } else {
                take.beat_after_frames(window.beat, offset)
            };
            let clip_offset = if wrapped { 0 } else { offset };
            let clip_len = if wrapped { window.frames } else { len };
            let end = take.beat_after_frames(window.beat, clip_offset + clip_len);
            carves.push(make_carve(engine, take, track, start, end)?);
            files.push(FilePlacement {
                track,
                audio: Audio {
                    sample_rate: take.rate,
                    frames: pcm,
                },
                channels: lane.width as u16,
                clips: vec![ClipPlacement {
                    beat: start,
                    offset: clip_offset,
                    len: clip_len,
                }],
                take: None,
            });
        } else {
            let len = lane.captured.len();
            let seconds = take.tempo.seconds_at(take.start);
            let start = engine.beat_at_seconds(seconds);
            carves.push(make_carve(
                engine,
                take,
                track,
                start,
                engine.beat_at_seconds(seconds + len as f64 / f64::from(take.rate)),
            )?);
            files.push(FilePlacement {
                track,
                audio: Audio {
                    sample_rate: take.rate,
                    frames: lane.captured.clone(),
                },
                channels: lane.width as u16,
                clips: vec![ClipPlacement {
                    beat: start,
                    offset: 0,
                    len,
                }],
                take: None,
            });
        }
    }

    let midi_targets = if include_events {
        take.midi
            .iter()
            .filter_map(|lane| Some((engine.track_index(lane.track)?, lane)))
            .filter(|(_, lane)| !lane.notes.is_empty())
            .collect::<Vec<_>>()
    } else {
        Vec::new()
    };
    let spans = if include_events {
        take.spans
            .iter()
            .filter_map(|span| Some((engine.track_index(span.track_id)?, *span)))
            .filter(|(_, span)| span.end_beat > span.start_beat)
            .collect::<Vec<_>>()
    } else {
        Vec::new()
    };
    if files.is_empty() && midi_targets.is_empty() && spans.is_empty() {
        return Ok(());
    }

    let mut audio = Vec::with_capacity(files.len());
    let mut rows = Vec::with_capacity(files.len());
    for FilePlacement {
        track,
        audio: pcm,
        channels,
        clips,
        take,
    } in files
    {
        audio.push((pcm, channels));
        rows.push((track, clips, take));
    }

    let write = |manifest: &mut Value, samples: &[std::sync::Arc<crate::state::SampleAsset>]| {
        for carve in &carves {
            manifest["tracks"][carve.track]["audioClips"] = Value::Array(carve.clips.clone());
        }
        for (index, (track, clips, record)) in rows.iter().enumerate() {
            let path = samples[index].path.to_str().ok_or(NotaResult::InvalidArg)?;
            let track = &mut manifest["tracks"][*track];
            if let Some(record) = record {
                array(&mut track["takes"])?.push(json!({
                    "sample": path, "id": record.id, "number": record.number, "group": record.group,
                    "originBeat": record.origin, "sourceOffsetFrames": record.offset, "lengthFrames": record.len,
                }));
            }
            for clip in clips {
                let mut row = json!({
                    "sample": path, "active": true, "startBeat": clip.beat,
                    "sourceOffsetFrames": clip.offset, "lengthFrames": clip.len, "gain": 1.0,
                });
                if let Some(record) = record {
                    row["takeId"] = json!(record.id);
                }
                array(&mut track["audioClips"])?.push(row);
            }
        }
        for (track, lane) in midi_targets {
            let clips = array(&mut manifest["tracks"][track]["midiClips"])?;
            let first = lane
                .notes
                .iter()
                .map(|note| note.on.start_beat)
                .fold(take.start, f64::min);
            let existing = clips.iter().position(|clip| {
                let start = clip["startBeat"].as_f64().unwrap_or(0.0);
                let end = start + clip["lengthBeats"].as_f64().unwrap_or(0.0);
                start <= first && first < end
            });
            let index = existing.unwrap_or(clips.len());
            if index == clips.len() {
                clips.push(json!({"startBeat":first,"lengthBeats":4.0,"active":true,"notes":[]}));
            }
            let clip = &mut clips[index];
            let begin = clip["startBeat"].as_f64().unwrap_or(take.start);
            let end = lane.notes.iter().map(|note| note.end).fold(begin, f64::max);
            clip["lengthBeats"] =
                json!(clip["lengthBeats"].as_f64().unwrap_or(0.0).max(end - begin));
            let notes = array(&mut clip["notes"])?;
            for note in &lane.notes {
                if note.end > note.on.start_beat {
                    notes.push(
                        json!({"pitch":note.on.pitch,"start":note.on.start_beat-begin,
                        "length":note.end-note.on.start_beat,"velocity":note.on.velocity}),
                    );
                }
            }
        }
        for (index, span) in spans {
            place_span(&mut manifest["tracks"][index], take, span)?;
        }
        Ok(())
    };

    if audio.is_empty() {
        engine.edit_manifest(|manifest| write(manifest, &[]))
    } else {
        engine.edit_with_generated_audios(&audio, write)
    }
}

fn array(value: &mut Value) -> Result<&mut Vec<Value>, NotaResult> {
    if value.is_null() {
        *value = json!([]);
    }
    value.as_array_mut().ok_or(NotaResult::InvalidArg)
}

fn passes(lane: &AudioLane, window: LoopWindow) -> Vec<(usize, usize, usize)> {
    let mut output = Vec::new();
    let mut from = 0;
    let mut offset = window.origin;
    while from < lane.captured.len() {
        let len = (window.frames - offset).min(lane.captured.len() - from);
        output.push((from, offset, len));
        from += len;
        offset = 0;
    }
    output
}

fn make_carve(
    engine: &Engine,
    take: &Take,
    track: usize,
    from: f64,
    to: f64,
) -> Result<Carve, NotaResult> {
    let mut clips = Vec::new();
    let row = &engine.document().manifest()["tracks"][track];
    for original in row["audioClips"].as_array().into_iter().flatten() {
        let begin = original["startBeat"].as_f64().unwrap_or(0.0);
        if begin >= to {
            clips.push(original.clone());
            continue;
        }

        let sample = original["sample"]
            .as_str()
            .and_then(|p| engine.sample_by_path(Path::new(p)));
        let source_rate = sample.map_or(take.rate, |asset| asset.sample_rate());
        let source_offset = original["sourceOffsetFrames"].as_f64().unwrap_or(0.0);
        let frames = original["lengthFrames"]
            .as_f64()
            .filter(|len| *len > 0.0)
            .or_else(|| sample.map(|asset| (asset.frame_count() as f64 - source_offset).max(0.0)));
        let Some(frames) = frames else {
            return Err(NotaResult::InvalidArg);
        };
        let start_seconds = engine.seconds_at_beat(begin);
        let speed = 2.0_f64.powf(original["pitchSemitones"].as_f64().unwrap_or(0.0) / 12.0);
        let frames_per_second = f64::from(source_rate) * speed;
        let warped = original["warpEnabled"].as_i64().unwrap_or(0) != 0;
        let end = if warped {
            begin
                + original["warpBeats"]
                    .as_f64()
                    .ok_or(NotaResult::InvalidArg)?
        } else {
            engine.beat_at_seconds(start_seconds + frames / frames_per_second)
        };
        if end <= from {
            clips.push(original.clone());
            continue;
        }
        if (begin < from || end > to) && (warped || original["reversed"] == true) {
            return Err(NotaResult::InvalidArg);
        }
        let source_at =
            |beat: f64| (engine.seconds_at_beat(beat) - start_seconds) * frames_per_second;
        if begin < from {
            let mut left = original.clone();
            left["lengthFrames"] = json!(source_at(from).round().max(1.0) as i64);
            clips.push(left);
        }
        if end > to {
            let mut right = original.clone();
            let offset = source_at(to);
            right["startBeat"] = json!(to);
            right["sourceOffsetFrames"] = json!(source_offset + offset);
            right["lengthFrames"] = json!((frames - offset).round().max(1.0) as i64);
            clips.push(right);
        }
    }
    Ok(Carve { track, clips })
}

fn place_span(track: &mut Value, take: &Take, span: super::NotaPassSpan) -> Result<(), NotaResult> {
    let slot = track["sessionSlots"]
        .as_array()
        .and_then(|slots| {
            slots
                .iter()
                .find(|slot| slot["scene"].as_i64() == Some(i64::from(span.slot)))
        })
        .cloned();
    let Some(slot) = slot else { return Ok(()) };
    let span_length = span.end_beat - span.start_beat;
    let loop_length = slot["lengthBeats"]
        .as_f64()
        .filter(|len| *len > 0.0)
        .ok_or(NotaResult::InvalidArg)?;
    if span_length / loop_length > 65_536.0 {
        return Err(NotaResult::InvalidArg);
    }
    let repeats = slot["loop"].as_bool().unwrap_or(false);
    if let Some(audio) = slot["audio"].as_object() {
        if span.warped != 0 {
            return Err(NotaResult::InvalidArg);
        }
        let clips = array(&mut track["audioClips"])?;
        let mut left = span_length;
        let mut beat = span.start_beat;
        let mut source = span.slot_pos.rem_euclid(loop_length);
        while left > 0.0 {
            let len = left.min(loop_length - source);
            let seconds = take.tempo.seconds_at(span.start_beat + source)
                - take.tempo.seconds_at(span.start_beat);
            let frames = (take.tempo.seconds_at(beat + len) - take.tempo.seconds_at(beat))
                * f64::from(take.rate);
            if frames < 1.0 {
                break;
            }
            let mut clip = Value::Object(audio.clone());
            let offset =
                clip["sourceOffsetFrames"].as_f64().unwrap_or(0.0) + seconds * f64::from(take.rate);
            clip["startBeat"] = json!(beat);
            clip["sourceOffsetFrames"] = json!(offset);
            clip["lengthFrames"] = json!(frames.round() as i64);
            clips.push(clip);
            if !repeats {
                break;
            }
            beat += len;
            left -= len;
            source = 0.0;
        }
    } else {
        let Some(notes) = slot["notes"].as_array() else {
            return Ok(());
        };
        let mut left = span_length;
        let mut offset = 0.0;
        let mut source = span.slot_pos.rem_euclid(loop_length);
        let mut recorded = Vec::new();
        while left > 0.0 {
            let len = left.min(loop_length - source);
            for note in notes {
                let start = note["start"].as_f64().unwrap_or(0.0);
                let end = start + note["length"].as_f64().unwrap_or(0.0);
                let begin = start.max(source);
                let end = end.min(source + len);
                if end > begin {
                    let mut note = note.clone();
                    note["start"] = json!(offset + begin - source);
                    note["length"] = json!(end - begin);
                    recorded.push(note);
                }
            }
            offset += len;
            left -= len;
            source = 0.0;
            if !repeats {
                break;
            }
        }
        array(&mut track["midiClips"])?.push(json!({
            "startBeat":span.start_beat,"lengthBeats":offset,"notes":recorded,"active":true,
        }));
    }
    Ok(())
}
