// SPDX-License-Identifier: AGPL-3.0-only
// Take placement adapted from Nota ClipSectionOps.cpp at ea4778c2.
// Copyright (c) 2026 Nota DAW Team and contributors. See AUTHORS and LICENSES/.

use std::collections::{HashMap, HashSet};

use serde_json::{Value, json};

use super::{Media, Remap, array, number};
use crate::audio_clock::{beat_at_seconds, seconds_at};
use crate::{SessionError, edit::set_number, identity::items};

pub(super) struct Identities {
    take: i32,
    group: i32,
}

impl Identities {
    pub(super) fn new(manifest: &Value) -> Self {
        let mut ids = Self { take: 0, group: 0 };
        for track in items(&manifest["tracks"]) {
            let takes = items(&track["takes"]);
            ids.take = ids.take.max(
                takes
                    .iter()
                    .filter_map(|take| i32_field(take, "id"))
                    .max()
                    .unwrap_or(0),
            );
            ids.group = ids.group.max(
                takes
                    .iter()
                    .filter_map(|take| i32_field(take, "group"))
                    .max()
                    .unwrap_or(0),
            );
            for audio in items(&track["audioClips"]).iter().chain(
                items(&track["sessionSlots"])
                    .iter()
                    .map(|slot| &slot["audio"]),
            ) {
                ids.take = ids.take.max(i32_field(audio, "takeId").unwrap_or(0));
            }
        }
        ids
    }
}

fn i32_field(value: &Value, field: &str) -> Option<i32> {
    value[field]
        .as_i64()
        .and_then(|number| i32::try_from(number).ok())
}

fn advance(value: &mut i32) -> Result<i32, SessionError> {
    *value = value
        .checked_add(1)
        .ok_or(SessionError::InvalidEdit("take identity space exhausted"))?;
    Ok(*value)
}

pub(super) fn apply(
    track: &mut Value,
    media: &mut Media<'_>,
    remap: &Remap,
    ids: &mut Identities,
    copied_clips: &[usize],
) -> Result<(), SessionError> {
    let authored = array(&track["takes"], "takes")?;
    if authored.is_empty() {
        return Ok(());
    }
    let referenced: HashSet<i32> = items(&track["audioClips"])
        .iter()
        .chain(
            items(&track["sessionSlots"])
                .iter()
                .map(|slot| &slot["audio"]),
        )
        .filter_map(|clip| i32_field(clip, "takeId"))
        .collect();
    let mut next = Vec::with_capacity(authored.len());
    let mut copies = Vec::new();
    let mut take_copies = HashMap::new();
    let mut copied_groups = HashMap::new();
    let mut number_seed = authored
        .iter()
        .filter_map(|take| i32_field(take, "number"))
        .max()
        .unwrap_or(0);
    let mut seen = HashSet::new();
    for take in authored {
        let id = i32_field(take, "id")
            .filter(|&id| id > 0)
            .ok_or(SessionError::MalformedField("take id"))?;
        if !seen.insert(id) {
            return Err(SessionError::InvalidEdit("take identities are ambiguous"));
        }
        let origin = number(take, "originBeat", None)?;
        let offset = number(take, "sourceOffsetFrames", Some(0.))?;
        if offset < 0. {
            return Err(SessionError::MalformedField("take offset"));
        }
        let offset_seconds = if offset == 0. {
            0.
        } else {
            offset / f64::from(media.geometry(take)?.sample_rate)
        };
        let start = if offset_seconds == 0. {
            origin
        } else {
            beat_at_seconds(
                &media.tempo,
                seconds_at(&media.tempo, origin) + offset_seconds,
            )
        };
        if !start.is_finite() {
            return Err(SessionError::InvalidEdit("take start is not representable"));
        }
        let mut original = take.clone();
        let mut keep = start < remap.from - super::EPSILON || start >= remap.to - super::EPSILON;
        for region in remap.regions.iter().filter(|region| region.contains(start)) {
            let destination = start + region.shift;
            let position = if offset_seconds == 0. {
                destination
            } else {
                beat_at_seconds(
                    &media.tempo,
                    seconds_at(&media.tempo, destination) - offset_seconds,
                )
            };
            if !position.is_finite() {
                return Err(SessionError::InvalidEdit(
                    "remapped take origin is not representable",
                ));
            }
            if !region.copied {
                keep = true;
                if region.shift != 0. {
                    set_number(&mut original, "originBeat", position, 0.)?;
                }
                continue;
            }
            let group =
                i32_field(take, "group").ok_or(SessionError::MalformedField("take group"))?;
            let new_group = match copied_groups.entry(group) {
                std::collections::hash_map::Entry::Occupied(group) => *group.get(),
                std::collections::hash_map::Entry::Vacant(group) => {
                    *group.insert(advance(&mut ids.group)?)
                }
            };
            let new_id = advance(&mut ids.take)?;
            let mut copy = take.clone();
            copy["id"] = json!(new_id);
            copy["group"] = json!(new_group);
            copy["number"] = json!(advance(&mut number_seed)?);
            set_number(&mut copy, "originBeat", position, 0.)?;
            take_copies.insert(id, new_id);
            copies.push(copy);
        }
        if keep || referenced.contains(&id) {
            next.push(original);
        }
    }
    next.extend(copies);
    track["takes"] = Value::Array(next);
    for &index in copied_clips {
        let clip = &mut track["audioClips"][index];
        if let Some(id) = i32_field(clip, "takeId").and_then(|id| take_copies.get(&id)) {
            clip["takeId"] = json!(id);
        }
    }
    Ok(())
}
