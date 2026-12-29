// SPDX-License-Identifier: AGPL-3.0-only
// Comp edits follow Nota EngineTakes.cpp at ea4778c2.
// Copyright (c) 2026 Nota DAW Team and contributors.

use std::{borrow::Cow, collections::BTreeMap, fs::File, sync::Arc};

use ndms_media::{Audio, WavReader};
use ndms_project::{PreparedAudio, ProjectDocument};
use ndms_transport::TempoMap;

use super::{Candidate, list, object, validate_position};
use crate::clip_edit::{audio_geometry, check_region};
use crate::identity::{ClipIdentity, items};
use crate::{ClipKind, SessionError, SessionMedia, TrackId};
use serde_json::{Value, json};

const AUDIO: ClipKind = ClipKind::Audio;
const EPSILON: f64 = 1e-6;

fn audio_track(edit: &Candidate<'_>, track: TrackId) -> Result<usize, SessionError> {
    let index = edit.track_index(track)?;
    edit.clip_track(index, AUDIO)?;
    if edit.manifest["tracks"][index]["frozenState"]
        .as_str()
        .is_some_and(|state| !state.is_empty())
    {
        return Err(SessionError::InvalidEdit(
            "cannot edit takes on a frozen track",
        ));
    }
    Ok(index)
}

fn take_index(row: &Value, id: i32) -> Result<usize, SessionError> {
    items(&row["takes"])
        .iter()
        .position(|take| id > 0 && take["id"].as_i64() == Some(i64::from(id)))
        .ok_or(SessionError::InvalidEdit("take is not on this track"))
}

fn take_clock(take: &Value, tempo: &TempoMap) -> Result<f64, SessionError> {
    let origin = take["originBeat"]
        .as_f64()
        .filter(|beat| beat.is_finite())
        .ok_or(SessionError::MalformedField("take.originBeat"))?;
    Ok(tempo.seconds_at(origin))
}

pub(super) fn comp(
    edit: &mut Candidate<'_>,
    track: TrackId,
    id: i32,
    beats: Option<[f64; 2]>,
) -> Result<(), SessionError> {
    let index = audio_track(edit, track)?;
    let row = &edit.manifest["tracks"][index];
    let take = &row["takes"][take_index(row, id)?];
    let tempo = TempoMap::from_manifest(&edit.manifest)?;
    let source = audio_geometry(&edit.document, take)?;
    let origin = take_clock(take, &tempo)?;
    let offset = take["sourceOffsetFrames"]
        .as_f64()
        .ok_or(SessionError::MalformedField("take.sourceOffsetFrames"))?;
    let length = take["lengthFrames"]
        .as_u64()
        .ok_or(SessionError::MalformedField("take.lengthFrames"))?;
    check_region(offset, length, source.frames)?;
    if length == 0 {
        return Ok(());
    }
    let rate = f64::from(source.sample_rate);
    let limit = offset + length as f64;
    let (from, to) = if let Some([a, b]) = beats {
        validate_position(a)?;
        validate_position(b)?;
        let frame = |beat| {
            ((tempo.seconds_at(beat) - origin) * rate)
                .round()
                .clamp(offset, limit)
        };
        (frame(a.min(b)), frame(a.max(b)))
    } else {
        (offset, limit)
    };
    if to - from < 1.0 {
        return Ok(());
    }
    let start = tempo.beat_at_seconds(origin + from / rate);
    let end = tempo.beat_at_seconds(origin + to / rate);
    let selected = json!({
        "sample": take["sample"], "takeId": id, "startBeat": start,
        "sourceOffsetFrames": from, "lengthFrames": (to - from) as u64,
        "gain": 1.0, "active": true
    });
    let mut media = SessionMedia::new(&edit.document, tempo);
    let clips = items(&row[AUDIO.field()]);
    let identities = edit.ids.0[index].clips(AUDIO);
    let mut next = Vec::with_capacity(clips.len() + 2);
    let mut next_ids = Vec::with_capacity(clips.len() + 2);
    for (clip, identity) in clips.iter().zip(identities) {
        if let Some(rest) = media.overwrite_comp_remainders(clip, start, end)? {
            for (piece_index, piece) in rest.into_iter().enumerate() {
                next_ids.push(if piece_index == 0 {
                    identity.clone()
                } else {
                    ClipIdentity::from_clip(&piece)
                });
                next.push(piece);
            }
        } else {
            next_ids.push(identity.clone());
            next.push(clip.clone());
        }
    }
    next_ids.push(ClipIdentity::from_clip(&selected));
    next.push(selected);
    edit.manifest["tracks"][index][AUDIO.field()] = Value::Array(next);
    *edit.ids.0[index].clips_mut(AUDIO) = next_ids;
    Ok(())
}

pub(super) fn delete(
    edit: &mut Candidate<'_>,
    track: TrackId,
    id: i32,
) -> Result<(), SessionError> {
    let index = audio_track(edit, track)?;
    let selected = take_index(&edit.manifest["tracks"][index], id)?;
    let tempo = TempoMap::from_manifest(&edit.manifest)?;
    let row = &mut edit.manifest["tracks"][index];
    let joins = joins(&edit.document, &tempo, row)?;
    list(row, "takes")?.remove(selected);
    for (clip, edges) in list(row, AUDIO.field())?.iter_mut().zip(joins) {
        if clip["takeId"].as_i64() == Some(i64::from(id)) {
            object(clip, "audio clip")?.remove("takeId");
        }
        set_edges(clip, edges.persistent);
    }
    Ok(())
}

#[derive(Clone, Copy, Default)]
struct Joins {
    persistent: u8,
    playing: u8,
}

fn joins(
    document: &ProjectDocument,
    tempo: &TempoMap,
    row: &Value,
) -> Result<Vec<Joins>, SessionError> {
    let groups: BTreeMap<_, _> = items(&row["takes"])
        .iter()
        .filter_map(|take| {
            Some((
                take["id"].as_i64()?,
                take["group"].as_i64().filter(|&group| group >= 0)?,
            ))
        })
        .collect();
    let clips = items(&row[AUDIO.field()]);
    let group = |clip: &Value| clip["takeId"].as_i64().and_then(|id| groups.get(&id));
    let marked = |clip: &Value| clip["joinedEdges"].as_u64().unwrap_or(0);
    let playing = |clip: &Value| clip["active"].as_bool().unwrap_or(true);
    let mut media = SessionMedia::new(document, tempo.clone());
    let mut heads = Vec::new();
    let mut tails = Vec::new();
    for (index, clip) in clips.iter().enumerate() {
        if clip["warpEnabled"].as_i64().unwrap_or(0) == 0
            && (marked(clip) != 0 || group(clip).is_some())
            && let Some(span) = media.arrangement_clip(clip, AUDIO, f64::INFINITY)?
        {
            heads.push((span.start, index));
            tails.push((span.end, index));
        }
    }
    heads.sort_unstable_by(|a, b| a.0.total_cmp(&b.0));
    let mut edges = vec![Joins::default(); clips.len()];
    for (end, left) in tails {
        let first = heads.partition_point(|&(start, _)| start < end - EPSILON);
        for &(start, right) in &heads[first..] {
            if start > end + EPSILON {
                break;
            }
            let (a, b) = (&clips[left], &clips[right]);
            if left != right
                && (group(a).is_some_and(|g| Some(g) == group(b))
                    || marked(a) & 2 != 0 && marked(b) & 1 != 0)
            {
                edges[left].persistent |= 2;
                edges[right].persistent |= 1;
                if playing(a) && playing(b) {
                    edges[left].playing |= 2;
                    edges[right].playing |= 1;
                }
            }
        }
    }
    Ok(edges)
}

/// Edges that no longer meet lose the join they were saved with (settleTakeJoins,
/// EngineTakes.cpp:137), so they fade even when a later edit brings them back together.
pub(super) fn leave_joins(edit: &mut Candidate<'_>) {
    let marked = |clip: &Value| clip["joinedEdges"].as_u64().unwrap_or(0) as u8 & 3;
    for index in 0..edit.ids.0.len() {
        let row = &edit.manifest["tracks"][index];
        if items(&row[AUDIO.field()])
            .iter()
            .all(|clip| marked(clip) == 0)
        {
            continue;
        }
        // A clip whose file cannot be read plays nothing, so its marks stay as they were saved.
        let Ok(joins) = edit
            .audio_clock()
            .and_then(|tempo| joins(&edit.document, &tempo, row))
        else {
            continue;
        };
        let clips = edit.manifest["tracks"][index][AUDIO.field()].as_array_mut();
        for (clip, edges) in clips.into_iter().flatten().zip(joins) {
            let kept = marked(clip) & edges.persistent;
            if marked(clip) != kept {
                set_edges(clip, kept);
            }
        }
    }
}

fn set_edges(clip: &mut Value, mask: u8) {
    if mask != 0 || !clip["joinedEdges"].is_null() {
        clip["joinedEdges"] = json!(mask);
    }
}

fn open(document: &ProjectDocument, clip: &Value) -> Result<WavReader, SessionError> {
    let sample = clip["sample"]
        .as_str()
        .ok_or(SessionError::MalformedField("sample"))?;
    Ok(WavReader::open(File::open(
        document.resolve_sample(sample)?,
    )?)?)
}

struct Section {
    index: usize,
    offset: i64,
    end: i64,
    source_offset: usize,
    channels: u16,
}

fn plain(clip: &Value) -> bool {
    clip["active"].as_bool().unwrap_or(true)
        && !clip["reversed"].as_bool().unwrap_or(false)
        && clip["warpEnabled"].as_i64().unwrap_or(0) == 0
        && clip["pitchSemitones"].as_f64().unwrap_or(0.) == 0.
        && ["volumeEnvelope", "panEnvelope"]
            .iter()
            .all(|&key| items(&clip[key]).is_empty())
        && ["loop", "retainedTiming"]
            .iter()
            .all(|&key| clip[key].is_null())
        && ["attack", "decay", "release"]
            .iter()
            .all(|&key| clip["adsr"][key].as_f64().unwrap_or(0.) == 0.)
        && clip["adsr"]["sustain"].as_f64().unwrap_or(1.) == 1.
}

pub(super) fn flatten(edit: &mut Candidate<'_>, track: TrackId) -> Result<(), SessionError> {
    let index = audio_track(edit, track)?;
    let row = &edit.manifest["tracks"][index];
    let takes = items(&row["takes"]);
    if takes.is_empty() {
        return Ok(());
    }
    let mut origins = BTreeMap::new();
    let mut take_groups = BTreeMap::new();
    for take in takes {
        let id = take["id"]
            .as_i64()
            .ok_or(SessionError::MalformedField("take.id"))?;
        let group = take["group"]
            .as_i64()
            .ok_or(SessionError::MalformedField("take.group"))?;
        take_groups.insert(id, (group, take));
        origins.entry(group).or_insert(take);
    }
    let tempo = TempoMap::from_manifest(&edit.manifest)?;
    let clips = items(&row[AUDIO.field()]);
    let joins = joins(&edit.document, &tempo, row)?;
    let mut groups = BTreeMap::<_, Vec<_>>::new();
    let mut references = BTreeMap::new();
    for (i, clip) in clips.iter().enumerate().filter(|(_, clip)| plain(clip)) {
        let Some(&(group, take)) = clip["takeId"].as_i64().and_then(|id| take_groups.get(&id))
        else {
            continue;
        };
        let (origin, rate) = *match references.entry(group) {
            std::collections::btree_map::Entry::Vacant(entry) => {
                let first = origins[&group];
                let source = open(&edit.document, first)?;
                entry.insert((take_clock(first, &tempo)?, source.sample_rate()))
            }
            std::collections::btree_map::Entry::Occupied(entry) => entry.into_mut(),
        };
        let source = open(&edit.document, clip)?;
        let raw_offset = clip["sourceOffsetFrames"].as_f64().unwrap_or(0.);
        let source_offset = raw_offset.round() as usize;
        let length = clip["lengthFrames"].as_u64().unwrap_or(0);
        let Ok(length) = usize::try_from(length) else {
            continue;
        };
        let start = tempo.beat_at_seconds(take_clock(take, &tempo)? + raw_offset / f64::from(rate));
        let frame = (tempo.seconds_at(start) - origin) * f64::from(rate);
        let channels = source.channels();
        if raw_offset != source_offset as f64
            || length == 0
            || source_offset
                .checked_add(length)
                .is_none_or(|end| end > source.len())
            || source.sample_rate() != rate
            || !(1..=2).contains(&channels)
            || (clip["startBeat"].as_f64().unwrap_or(0.) - start).abs() >= EPSILON
            || (frame - frame.round()).abs() >= 1e-4
            || frame.round() < i64::MIN as f64
            || frame.round() >= i64::MAX as f64
        {
            continue;
        }
        let offset = frame.round() as i64;
        let Some(end) = i64::try_from(length)
            .ok()
            .and_then(|len| offset.checked_add(len))
        else {
            continue;
        };
        groups.entry(group).or_default().push(Section {
            index: i,
            offset,
            end,
            source_offset,
            channels,
        });
    }
    let mut remaining = vec![true; clips.len()];
    let mut generated = Vec::new();
    let mut output_budget = PreparedAudio::MAX_VERIFIED_FRAMES;
    let mut mix_budget = output_budget * 4;
    for (group, sections) in groups.iter_mut().filter(|(_, sections)| sections.len() > 1) {
        let (origin, rate) = references[group];
        let channels = sections
            .iter()
            .map(|section| section.channels)
            .max()
            .unwrap();
        let start = sections.iter().map(|s| s.offset).min().unwrap();
        let end = sections.iter().map(|s| s.end).max().unwrap();
        let count =
            usize::try_from(end.abs_diff(start)).map_err(|_| ndms_media::MediaError::TooLarge)?;
        output_budget = spend(output_budget, count)?;
        let mut frames = Vec::new();
        frames
            .try_reserve_exact(count)
            .map_err(|_| ndms_media::MediaError::TooLarge)?;
        frames.resize(count, [0.; 2]);
        let mut outer = 0;
        for section in sections {
            let (lo, hi) = (
                section.offset.abs_diff(start) as usize,
                section.end.abs_diff(start) as usize,
            );
            let length = hi - lo;
            mix_budget = spend(mix_budget, length)?;
            remaining[section.index] = false;
            let joins = joins[section.index];
            let mut joined = joins.playing;
            if lo == 0 {
                outer |= joins.persistent & 1;
                joined |= 1;
            }
            if hi == count {
                outer |= joins.persistent & 2;
                joined |= 2;
            }
            let gain = clips[section.index]["gain"].as_f64().unwrap_or(1.) as f32;
            let fade = (f64::from(rate) * 0.003).min(length as f64 * 0.5);
            let mut source = open(&edit.document, &clips[section.index])?;
            let mut buffer = [[0.; 2]; 8192];
            for (block, dest) in frames[lo..hi].chunks_mut(buffer.len()).enumerate() {
                let first = block * buffer.len();
                if source.read_frames(section.source_offset + first, &mut buffer[..dest.len()])?
                    != dest.len()
                {
                    return Err(SessionError::InvalidEdit(
                        "flatten source ended unexpectedly",
                    ));
                }
                for (i, (dest, source)) in dest.iter_mut().zip(&buffer).enumerate() {
                    let elapsed = (first + i) as f64;
                    let head = if joined & 1 == 0 { elapsed } else { fade };
                    let tail = if joined & 2 == 0 {
                        length as f64 - elapsed
                    } else {
                        fade
                    };
                    let edge = if fade > 1. {
                        (head.min(tail) / fade).clamp(0., 1.) as f32
                    } else {
                        1.
                    };
                    for channel in 0..2 {
                        dest[channel] += source[channel] * gain * edge;
                    }
                }
            }
        }
        let asset = PreparedAudio::stage(
            Arc::new(Audio {
                sample_rate: rate,
                frames,
            }),
            channels,
        )?;
        let merged = json!({
            "sample": asset.path(), "startBeat": tempo.beat_at_seconds(origin + start as f64 / f64::from(rate)),
            "lengthFrames": count, "joinedEdges": outer, "active": true
        });
        generated.push((asset, merged));
    }
    let (mut kept, mut ids) = (Vec::new(), Vec::new());
    for (i, clip) in clips.iter().enumerate().filter(|(i, _)| remaining[*i]) {
        let mut clip = clip.clone();
        if clip["takeId"]
            .as_i64()
            .is_some_and(|id| take_groups.contains_key(&id))
        {
            object(&mut clip, "audio clip")?.remove("takeId");
        }
        set_edges(&mut clip, joins[i].persistent);
        kept.push(clip);
        ids.push(edit.ids.0[index].clips(AUDIO)[i].clone());
    }
    for (asset, clip) in generated {
        edit.document = Cow::Owned(edit.document.with_prepared_audio_asset(asset.clone())?);
        edit.prepared_samples.push(asset);
        ids.push(ClipIdentity::from_clip(&clip));
        kept.push(clip);
    }
    edit.manifest["tracks"][index][AUDIO.field()] = Value::Array(kept);
    edit.manifest["tracks"][index]["takes"] = json!([]);
    *edit.ids.0[index].clips_mut(AUDIO) = ids;
    Ok(())
}

fn spend(left: usize, amount: usize) -> Result<usize, SessionError> {
    left.checked_sub(amount).ok_or(SessionError::InvalidEdit(
        "flatten takes exceeds its render budget",
    ))
}
