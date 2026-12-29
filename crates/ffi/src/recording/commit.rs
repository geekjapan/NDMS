// SPDX-License-Identifier: AGPL-3.0-only
// Take placement adapted from Nota's EngineRecordingAudio.cpp.
// Copyright (c) 2026 Nota DAW Team and contributors. See AUTHORS.

use std::{collections::BTreeMap, path::Path};

use ndms_media::Audio;
use ndms_session::SessionMedia;
use serde_json::{Value, json};

use super::{AudioLane, LoopWindow, MidiLane, Take};
use crate::transport::clock;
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
            let rate = f64::from(take.rate);
            let latency_frames = if lane.bus.is_none() {
                take.latency_frames
            } else {
                0
            };
            // A lane places the whole take on the tempo it was captured with. Without one, the
            // project BPM in force when the take lands measures it.
            let tempo = if take.tempo.has_tempo_lane() || engine.tempo().has_tempo_lane() {
                &take.tempo
            } else {
                engine.tempo()
            };
            let seconds =
                clock::seconds_at(tempo, take.audio_start) - f64::from(latency_frames) / rate;
            let offset = (-seconds * rate).round() as usize;
            let len = lane.captured.len().saturating_sub(offset);
            if len == 0 {
                continue;
            }
            let seconds = seconds.max(0.0);
            let start = clock::beat_at_seconds(tempo, seconds);
            carves.push(make_carve(
                engine,
                take,
                track,
                start,
                clock::beat_at_seconds(tempo, seconds + len as f64 / rate),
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
                    offset,
                    len,
                }],
                take: None,
            });
        }
    }

    let midi_targets = if include_events {
        take.midi
            .iter()
            .filter(|lane| only_track.is_none_or(|track| lane.track == track))
            .filter_map(|lane| Some((engine.track_index(lane.track)?, lane)))
            .filter(|(_, lane)| !lane.notes.is_empty() || !lane.controllers.is_empty())
            .collect::<Vec<_>>()
    } else {
        Vec::new()
    };
    let spans = if include_events {
        take.spans
            .iter()
            .filter(|span| only_track.is_none_or(|track| span.wire.track_id == track))
            .filter_map(|span| Some((engine.track_index(span.wire.track_id)?, *span)))
            .filter(|(_, span)| span.wire.end_beat > span.wire.start_beat)
            .collect::<Vec<_>>()
    } else {
        Vec::new()
    };
    let tempo = include_events
        .then(|| take.session_clock.points(engine))
        .flatten();
    if files.is_empty() && midi_targets.is_empty() && spans.is_empty() && tempo.is_none() {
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

    let stop_beat = engine.position();
    let mut timeline_edits = BTreeMap::new();
    let mut expressions = Vec::new();
    for (track, lane) in midi_targets {
        let clips = track_clips(engine, &mut timeline_edits, track, "midiClips");
        place_midi_lane(clips, take, lane, stop_beat)?;
    }
    let map = match &tempo {
        Some(points) => clock::tempo_of(&json!({
            "master": {"automation": [{"target":6,"points":points}]}
        }))
        .map_err(|_| NotaResult::InvalidArg)?,
        None => take.tempo.clone(),
    };
    let mut media = SessionMedia::new(engine.document(), map);
    for (track, span) in spans {
        if rows
            .iter()
            .any(|(recorded_track, _, _)| *recorded_track == track)
        {
            continue; // The track's audio input take has priority over its slot.
        }
        place_span(
            engine,
            &mut media,
            &mut timeline_edits,
            track,
            take,
            span,
            &mut expressions,
        )?;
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
        for (&(index, key), clips) in &timeline_edits {
            manifest["tracks"][index][key] = Value::Array(clips.clone());
        }
        if let Some(points) = &tempo {
            let lanes = array(&mut manifest["master"]["automation"])?;
            if let Some(lane) = lanes.iter_mut().find(|lane| lane["target"] == 6) {
                lane["points"] = json!(points);
            } else {
                lanes.push(json!({"target":6,"deviceIndex":-1,"paramIndex":-1,"points":points}));
            }
        }
        Ok(())
    };

    engine
        .note_expressions
        .try_reserve(expressions.len())
        .map_err(|_| NotaResult::Unknown)?;
    if audio.is_empty() {
        engine.edit_manifest(|manifest| write(manifest, &[]))?;
    } else {
        engine.edit_with_generated_audios(&audio, write)?;
    }
    engine.note_expressions.extend(expressions);
    Ok(())
}

pub(super) struct PublishedMidi {
    track: i32,
    clip: usize,
    before: Option<Value>,
    after: Value,
}

fn place_midi_lane(
    clips: &mut Vec<Value>,
    take: &Take,
    lane: &MidiLane,
    stop_beat: f64,
) -> Result<PublishedMidi, NotaResult> {
    let first = lane
        .notes
        .iter()
        .map(|note| note.on.start_beat)
        .chain(lane.controllers.iter().map(|control| control.beat))
        .fold(take.start, f64::min)
        .max(0.0);
    let existing = clips.iter().position(|clip| {
        let start = clip["startBeat"].as_f64().unwrap_or(0.0);
        let end = start + clip["lengthBeats"].as_f64().unwrap_or(0.0);
        start <= take.start && take.start < end
    });
    let index = existing.unwrap_or(clips.len());
    let original = clips.get(index).cloned();
    if index == clips.len() {
        clips.push(json!({"startBeat":take.start,"lengthBeats":4.0,"active":true,"notes":[]}));
    }
    let clip = &mut clips[index];
    let old_begin = clip["startBeat"].as_f64().unwrap_or(take.start);
    let begin = old_begin.min(first);
    let lead = old_begin - begin;
    if lead > 0.0 {
        crate::clips::reshape_midi_time(clip, lead, 1.0);
        clip["startBeat"] = json!(begin);
    }
    let loop_end = take
        .loop_window
        .map(|window| take.beat_after_frames(window.beat, window.frames));
    let control_end = |pass| {
        if pass < take.pass {
            loop_end.unwrap_or(stop_beat)
        } else {
            stop_beat
        }
    };
    let end = lane
        .notes
        .iter()
        .map(|note| note.end)
        .chain(
            lane.controllers
                .iter()
                .map(|control| control_end(control.pass)),
        )
        .fold(begin, f64::max);
    let authored_length = clip["lengthBeats"].as_f64().unwrap_or(0.0) + lead;
    clip["lengthBeats"] = json!(authored_length.max(end - begin));
    let notes = array(&mut clip["notes"])?;
    for note in &lane.notes {
        if note.end > note.on.start_beat {
            let mut value = json!({"pitch":note.on.pitch,"start":note.on.start_beat-begin,
                "length":note.end-note.on.start_beat,"velocity":note.on.velocity});
            note.expression.attach(&mut value);
            notes.push(value);
        }
    }
    super::controller::fold(
        clip,
        lane.controllers.iter().copied().map(|mut control| {
            control.beat -= begin;
            control
        }),
        |pass| control_end(pass) - begin,
    )?;
    Ok(PublishedMidi {
        track: lane.track,
        clip: index,
        before: original,
        after: clip.clone(),
    })
}

fn remove_preview(
    manifest: &mut Value,
    track: usize,
    published: &PublishedMidi,
) -> Result<(), NotaResult> {
    let clips = array(&mut manifest["tracks"][track]["midiClips"])?;
    let index = preview_index(clips, published).ok_or(NotaResult::InvalidArg)?;
    if let Some(before) = &published.before {
        clips[index] = before.clone();
    } else {
        clips.remove(index);
    }
    Ok(())
}

fn preview_index(clips: &[Value], published: &PublishedMidi) -> Option<usize> {
    if clips.get(published.clip) == Some(&published.after) {
        return Some(published.clip);
    }
    let mut matches = clips
        .iter()
        .enumerate()
        .filter(|(_, clip)| **clip == published.after);
    let (index, _) = matches.next()?;
    matches.next().is_none().then_some(index)
}

pub(crate) fn playback_without_linear_preview(
    recording: &super::RecordingState,
    document: &ndms_project::ProjectDocument,
    ids: &[i32],
) -> Result<Option<ndms_project::ProjectDocument>, NotaResult> {
    let Some(take) = recording
        .take
        .as_ref()
        .filter(|take| take.loop_window.is_none() && !take.published_midi.is_empty())
    else {
        return Ok(None);
    };
    let mut manifest = document.manifest().clone();
    for published in &take.published_midi {
        let Some(track) = ids.iter().position(|id| *id == published.track) else {
            continue;
        };
        if manifest["tracks"][track]["midiClips"]
            .as_array()
            .is_some_and(|clips| preview_index(clips, published).is_some())
        {
            remove_preview(&mut manifest, track, published)?;
        }
    }
    document
        .with_manifest(manifest)
        .map(Some)
        .map_err(|_| NotaResult::InvalidArg)
}

pub(super) fn unpublish_midi(engine: &mut Engine, take: &mut Take) -> Result<(), NotaResult> {
    if take.published_midi.is_empty() {
        return Ok(());
    }
    let present = take
        .published_midi
        .iter()
        .filter_map(|published| Some((engine.track_index(published.track)?, published)))
        .collect::<Vec<_>>();
    engine.edit_recording_midi_preview(take.loop_window.is_some(), |manifest| {
        for (index, published) in present {
            remove_preview(manifest, index, published)?;
        }
        Ok(())
    })?;
    take.published_midi.clear();
    Ok(())
}

pub(super) fn publish_midi(engine: &mut Engine, take: &mut Take) -> Result<(), NotaResult> {
    if !take.slots.is_empty() || !take.midi.iter().any(|lane| !lane.notes.is_empty()) {
        return unpublish_midi(engine, take);
    }
    let present = take
        .published_midi
        .iter()
        .filter_map(|published| Some((engine.track_index(published.track)?, published)))
        .collect::<Vec<_>>();
    let lanes = take
        .midi
        .iter()
        .filter(|lane| !lane.notes.is_empty())
        .filter_map(|lane| Some((engine.track_index(lane.track)?, lane)))
        .collect::<Vec<_>>();
    let stop_beat = crate::transport::record_position(engine);
    let previews = engine.edit_recording_midi_preview(take.loop_window.is_some(), |manifest| {
        for (index, published) in present {
            remove_preview(manifest, index, published)?;
        }
        lanes
            .into_iter()
            .map(|(index, lane)| {
                let clips = array(&mut manifest["tracks"][index]["midiClips"])?;
                place_midi_lane(clips, take, lane, stop_beat)
            })
            .collect()
    })?;
    take.published_midi = previews;
    Ok(())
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

type TimelineEdits = BTreeMap<(usize, &'static str), Vec<Value>>;

fn track_clips<'a>(
    engine: &Engine,
    edits: &'a mut TimelineEdits,
    track: usize,
    key: &'static str,
) -> &'a mut Vec<Value> {
    edits.entry((track, key)).or_insert_with(|| {
        engine.document().manifest()["tracks"][track][key]
            .as_array()
            .cloned()
            .unwrap_or_default()
    })
}

fn overwrite_performance(
    media: &mut SessionMedia<'_>,
    kind: ndms_session::ClipKind,
    clips: &mut Vec<Value>,
    start: f64,
    end: f64,
) -> Result<(), NotaResult> {
    let mut next = Vec::with_capacity(clips.len());
    for clip in clips.drain(..) {
        if let Some(pieces) = media
            .overwrite_remainders(&clip, kind, start, end)
            .map_err(|_| NotaResult::InvalidArg)?
        {
            next.extend(pieces);
        } else {
            next.push(clip);
        }
    }
    *clips = next;
    Ok(())
}

fn place_span(
    engine: &Engine,
    media: &mut SessionMedia<'_>,
    edits: &mut TimelineEdits,
    track: usize,
    take: &Take,
    span: super::performance::Span,
    expressions: &mut Vec<Vec<crate::track_clip::NotaExprPoint>>,
) -> Result<(), NotaResult> {
    let Some(slot) = engine.document().manifest()["tracks"][track]["sessionSlots"]
        .as_array()
        .into_iter()
        .flatten()
        .find(|slot| slot["scene"].as_i64() == Some(i64::from(span.wire.slot)))
    else {
        return Ok(());
    };
    let length = slot["lengthBeats"]
        .as_f64()
        .filter(|len| *len > 0.0)
        .ok_or(NotaResult::InvalidArg)?;
    let loops = slot["loop"].as_bool().unwrap_or(true);
    let start = span.wire.start_beat;
    let end = span.wire.end_beat;
    if slot["audio"].is_object() {
        let mut clip = slot["audio"].clone();
        clip["active"] = json!(true);
        clip["gain"] = json!(number(&clip, "gain", 1.0) * f64::from(span.gain));
        clip["name"] = slot["name"].clone();
        let placements = super::performance::repetitions(span.wire, length, loops)?
            .into_iter()
            .map(|at| (at, at.max(start), (at + length).min(end)));
        let replacements = media
            .slice_session_audio(&clip, placements)
            .map_err(|_| NotaResult::InvalidArg)?;
        let clips = track_clips(engine, edits, track, "audioClips");
        overwrite_performance(media, ndms_session::ClipKind::Audio, clips, start, end)?;
        clips.extend(replacements);
        sort_clips(clips);
    } else if slot["notes"].is_array() || slot["controllers"].is_array() {
        let mut clip = super::performance::unroll_midi(slot, span, length, loops)?;
        if let Some(lane) = take
            .midi
            .iter()
            .find(|lane| lane.track == span.wire.track_id)
        {
            let notes = array(&mut clip["notes"])?;
            notes.extend(lane.notes.iter().filter_map(|note| {
                let on = note.on.start_beat;
                ((start..end).contains(&on) && note.end > on).then(|| {
                    let mut value = json!({
                        "pitch":note.on.pitch,"start":on-start,
                        "length":note.end.min(end)-on,"velocity":note.on.velocity
                    });
                    note.expression.attach(&mut value);
                    value
                })
            }));
            notes.sort_by(|a, b| number(a, "start", 0.0).total_cmp(&number(b, "start", 0.0)));
            super::controller::fold(
                &mut clip,
                lane.controllers
                    .iter()
                    .copied()
                    .filter(|point| (start..end).contains(&point.beat))
                    .map(|mut point| {
                        point.beat -= start;
                        point
                    }),
                |_| end - start,
            )?;
        }
        for note in array(&mut clip["notes"])? {
            if note["ndmsAbiExprId"].as_i64().is_some_and(|id| id > 0) {
                continue;
            }
            let points = crate::track_clip::expression_points(note);
            if points.is_empty() {
                continue;
            }
            let id = engine
                .note_expressions
                .len()
                .checked_add(expressions.len())
                .and_then(|len| len.checked_add(1))
                .and_then(|len| i32::try_from(len).ok())
                .ok_or(NotaResult::Unknown)?;
            note["ndmsAbiExprId"] = json!(id);
            expressions.push(points);
        }
        let clips = track_clips(engine, edits, track, "midiClips");
        overwrite_performance(media, ndms_session::ClipKind::Midi, clips, start, end)?;
        clips.push(clip);
        sort_clips(clips);
    }
    Ok(())
}

fn number(value: &Value, key: &str, fallback: f64) -> f64 {
    value[key].as_f64().unwrap_or(fallback)
}

fn sort_clips(clips: &mut [Value]) {
    clips.sort_by(|a, b| number(a, "startBeat", 0.0).total_cmp(&number(b, "startBeat", 0.0)));
}
