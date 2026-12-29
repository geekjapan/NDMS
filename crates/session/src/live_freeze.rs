// SPDX-License-Identifier: AGPL-3.0-only
// Live Freeze follows Nota MainWindow.LiveFreeze.cs and MainWindow.Freeze.cs at ea4778c2.
// Copyright (c) 2026 Nota DAW Team and contributors. See AUTHORS.

use std::borrow::Cow;

use ndms_project::{LEGACY_FREEZE_REVISION, PreparedAudio};
use ndms_transport::TempoMap;
use serde_json::{Map, Value, json};

use crate::edit::{Candidate, object};
use crate::identity::items;
use crate::{
    ClipKind, CommandSnapshot, EditPreview, ProjectSession, SessionError, TrackId, TrackKind,
};

const SOURCE: &str = "liveFreezeSource";
const BOUNCE: &str = "liveFreezeBounce";
const EDITING: &str = "liveFreezeEditing";
const SUFFIX: &str = " (frozen)";
const MIX: [&str; 4] = ["mute", "solo", "muteBeforeSolo", "cue"];

#[derive(Clone, Copy, Debug)]
pub struct Link {
    pub source: TrackId,
    pub bounce: TrackId,
    pub editing: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Edit {
    Begin,
    Discard,
    Unlink,
    FlattenLink,
}

#[derive(Clone, Copy, Debug)]
pub enum Capture {
    Start,
    Done,
    Flatten,
}

impl CommandSnapshot {
    pub fn preview_bounced_audio(
        self,
        source: TrackId,
        target: TrackId,
        start: f64,
        asset: PreparedAudio,
    ) -> Result<EditPreview, SessionError> {
        self.current.build_preview(
            self.stamp,
            |edit| {
                crate::edit::validate_position(start)?;
                let source = edit.track_index(source)?;
                let index = edit.track_index(target)?;
                edit.clip_track(index, ClipKind::Audio)?;
                let row = &edit.manifest["tracks"][index];
                if !row["frozenState"].is_null() || !row[SOURCE].is_null() || !row[BOUNCE].is_null()
                {
                    return Err(SessionError::InvalidEdit(
                        "unfreeze the destination before pasting audio",
                    ));
                }
                let name = json!(
                    edit.manifest["tracks"][source]["name"]
                        .as_str()
                        .unwrap_or_default()
                );
                let manual = self
                    .manual_automation
                    .contains(&crate::ManualTarget::Tempo)
                    .then(|| edit.manifest["transport"]["bpm"].as_f64().unwrap_or(120.0));
                let clock = match manual {
                    Some(bpm) => TempoMap::constant(bpm)?,
                    None => TempoMap::from_manifest(&edit.manifest)?,
                };
                let audio = asset.audio();
                let end = clock.beat_at_seconds(
                    clock.seconds_at(start)
                        + audio.frames.len() as f64 / f64::from(audio.sample_rate),
                );
                prune_audio(edit, index);
                crate::clipboard::carve_range(edit, &[target], [start, end], false, manual)?;
                insert_audio(edit, index, &asset, start, name)
            },
            false,
        )
    }

    pub fn preview_track_bounce(
        self,
        track: TrackId,
        capture: Capture,
        asset: PreparedAudio,
    ) -> Result<EditPreview, SessionError> {
        self.current.build_preview(
            self.stamp,
            |edit| captured(edit, track, capture, &asset),
            false,
        )
    }
}

impl ProjectSession {
    pub fn live_freeze_link(&self, track: TrackId) -> Option<Link> {
        let tracks = items(&self.document().manifest()["tracks"]);
        let index = self.track_index(track)?;
        let (source, bounce, editing) = link(tracks, index)?;
        Some(Link {
            source: self.track_id(source)?,
            bounce: self.track_id(bounce)?,
            editing,
        })
    }
}

fn link(rows: &[Value], index: usize) -> Option<(usize, usize, bool)> {
    let row = rows.get(index)?;
    let token = row[SOURCE].as_u64().or_else(|| row[BOUNCE].as_u64())?;
    let unique = |field| {
        let mut matches = rows
            .iter()
            .enumerate()
            .filter(|(_, row)| row[field].as_u64() == Some(token));
        let (index, _) = matches.next()?;
        matches.next().is_none().then_some(index)
    };
    let source = unique(SOURCE)?;
    let bounce = unique(BOUNCE)?;
    (source != bounce
        && matches!(rows[source]["type"].as_u64().unwrap_or(0), 0 | 1)
        && rows[bounce]["type"].as_u64() == Some(0)
        && rows[source][BOUNCE].is_null()
        && rows[bounce][SOURCE].is_null())
    .then_some((source, bounce, rows[source][EDITING] == true))
}

const ROUTING: &str = "Live freeze and flatten require arrangement-only playback without track inputs, sidechains, or cross-track modulation.";

pub fn bounce_block(manifest: &Value, index: usize) -> Option<&'static str> {
    let rows = items(&manifest["tracks"]);
    let row = rows.get(index)?;
    let track = index as u64;
    let references = |node: &Value| {
        let device_key = |device: &Value| device["sidechainSource"].as_u64() == Some(track);
        device_key(&node["instrument"])
            || items(&node["devices"]).iter().any(device_key)
            || items(&node["nestedSidechains"])
                .iter()
                .any(|route| route["source"].as_u64() == Some(track))
            || items(&node["cvLinks"])
                .iter()
                .any(|route| route["targetTrack"].as_u64() == Some(track))
    };
    let sidechain = |device: &Value| device["sidechainSource"].as_u64().is_some();
    if row["monitor"] == true
        || row["midiFrom"].as_u64().is_some()
        || !items(&row["midiFromTracks"]).is_empty()
        || !items(&row["sessionSlots"]).is_empty()
        || sidechain(&row["instrument"])
        || items(&row["devices"]).iter().any(sidechain)
        || !items(&row["nestedSidechains"]).is_empty()
        || !items(&row["cvLinks"]).is_empty()
        || rows.iter().any(|other| {
            other["mainOutput"].as_u64() == Some(track)
                || other["recordInput"].as_u64() == Some(track + 2)
                || other["midiFrom"].as_u64() == Some(track)
                || items(&other["midiFromTracks"])
                    .iter()
                    .any(|from| from.as_u64() == Some(track))
                || references(other)
        })
        || references(&manifest["master"])
    {
        return Some(ROUTING);
    }
    if items(&row["automation"]).iter().any(|lane| {
        matches!(lane["target"].as_u64().unwrap_or(0), 0 | 1 | 5)
            && !items(&lane["points"]).is_empty()
    }) {
        return Some("Live freeze and flatten do not support automated mixer controls.");
    }
    None
}

fn captured(
    edit: &mut Candidate<'_>,
    track: TrackId,
    capture: Capture,
    asset: &PreparedAudio,
) -> Result<(), SessionError> {
    let index = edit.track_index(track)?;
    let related = link(items(&edit.manifest["tracks"]), index);
    match capture {
        Capture::Start | Capture::Flatten => {
            let live = matches!(capture, Capture::Start);
            let row = &edit.manifest["tracks"][index];
            if related.is_some()
                || !row[SOURCE].is_null()
                || !row[BOUNCE].is_null()
                || !matches!(row["type"].as_u64().unwrap_or(0), 0 | 1)
                || if live {
                    !row["frozenState"].is_null()
                        || row["instrument"]["kind"] == 19
                        || row["instrument"]["builtinKind"] == 19
                } else {
                    row["frozenState"].as_str().is_none_or(str::is_empty)
                }
            {
                return Err(SessionError::InvalidEdit(
                    "track is not eligible for this freeze edit",
                ));
            }
            check_routes(edit, index)?;
            let target = create_bounce(edit, index, asset, live)?;
            if live {
                let bounce = edit.track_index(target)?;
                let rows = items(&edit.manifest["tracks"]);
                let token = (u64::from(target)..=u64::MAX)
                    .find(|token| {
                        rows.iter().all(|row| {
                            row[SOURCE].as_u64() != Some(*token)
                                && row[BOUNCE].as_u64() != Some(*token)
                        })
                    })
                    .ok_or(SessionError::InvalidEdit(
                        "live freeze identity space exhausted",
                    ))?;
                edit.manifest["tracks"][index][SOURCE] = json!(token);
                edit.manifest["tracks"][bounce][BOUNCE] = json!(token);
                sleep(&mut edit.manifest["tracks"][index])?;
            } else {
                let reference = edit.manifest["tracks"][index]["frozenState"]
                    .as_str()
                    .expect("frozen state was validated")
                    .to_owned();
                edit.state_prune_candidates.insert(reference);
                edit.delete_track(track)?;
            }
        }
        Capture::Done => {
            let (source, bounce, _) = related
                .filter(|(_, _, editing)| *editing)
                .ok_or(SessionError::InvalidEdit("live freeze edit mode changed"))?;
            check_routes(edit, source)?;
            check_routes(edit, bounce)?;
            replace_audio(edit, bounce, asset)?;
            finish_edit(edit, source, bounce)?;
            let row = &mut edit.manifest["tracks"][source];
            if let Some(revision) = row[LEGACY_FREEZE_REVISION]
                .as_i64()
                .and_then(|revision| i32::try_from(revision).ok())
            {
                row[LEGACY_FREEZE_REVISION] = json!(revision.saturating_add(1));
            }
        }
    }
    Ok(())
}

pub(crate) fn apply(
    edit: &mut Candidate<'_>,
    track: TrackId,
    command: Edit,
) -> Result<(), SessionError> {
    let index = edit.track_index(track)?;
    let related = link(items(&edit.manifest["tracks"]), index);
    let (source, bounce, editing) =
        related.ok_or(SessionError::InvalidEdit("track has no live freeze link"))?;
    let source_id = edit.ids.0[source].id;
    let bounce_id = edit.ids.0[bounce].id;
    match command {
        Edit::Begin if !editing => {
            check_routes(edit, source)?;
            check_routes(edit, bounce)?;
            handoff(edit, bounce, source)?;
            edit.manifest["tracks"][source][EDITING] = json!(true);
        }
        Edit::Discard if editing => finish_edit(edit, source, bounce)?,
        Edit::Unlink | Edit::FlattenLink => {
            let flatten = matches!(command, Edit::FlattenLink);
            if flatten {
                check_routes(edit, source)?;
                check_routes(edit, bounce)?;
                if items(&edit.manifest["tracks"][bounce]["audioClips"]).is_empty() {
                    return Err(SessionError::InvalidEdit(
                        "there is no frozen audio to keep",
                    ));
                }
            }
            clear_link(edit.tracks_mut()?, source, bounce)?;
            match (flatten, editing) {
                (true, true) => handoff(edit, source, bounce)?,
                (false, false) => handoff(edit, bounce, source)?,
                _ => {}
            }
            if flatten {
                let row = &mut edit.manifest["tracks"][bounce];
                if let Some(name) = row["name"]
                    .as_str()
                    .and_then(|name| name.strip_suffix(SUFFIX))
                {
                    row["name"] = json!(name);
                }
                edit.delete_track(source_id)?;
            } else {
                prune_audio(edit, bounce);
                edit.delete_track(bounce_id)?;
            }
        }
        _ => return Err(SessionError::InvalidEdit("live freeze edit mode changed")),
    }
    Ok(())
}

fn check_routes(edit: &Candidate<'_>, index: usize) -> Result<(), SessionError> {
    bounce_block(&edit.manifest, index)
        .map_or(Ok(()), |reason| Err(SessionError::InvalidEdit(reason)))
}

fn create_bounce(
    edit: &mut Candidate<'_>,
    source: usize,
    asset: &PreparedAudio,
    live: bool,
) -> Result<TrackId, SessionError> {
    let row = &edit.manifest["tracks"][source];
    let name = row["name"]
        .as_str()
        .filter(|name| !name.is_empty())
        .map_or_else(|| format!("Track {}", source + 1), str::to_owned);
    let name = if live {
        format!("{name}{SUFFIX}")
    } else {
        name
    };
    let strip: Map<_, _> = [
        "volume",
        "pan",
        "sends",
        "sendPre",
        "groupId",
        "mainOutput",
        "colorIndex",
    ]
    .into_iter()
    .chain(MIX)
    .filter_map(|key| row.get(key).map(|value| (key.to_owned(), value.clone())))
    .collect();
    let bounce = edit.ids.0.len();
    edit.create_track(TrackKind::Audio, "")?;
    let id = edit.ids.0[bounce].id;
    let row = object(&mut edit.manifest["tracks"][bounce], "track")?;
    row.extend(strip);
    row.insert("name".into(), json!(name));
    replace_audio(edit, bounce, asset)?;
    edit.insert_track_at(id, source + 1)?;
    Ok(id)
}

fn replace_audio(
    edit: &mut Candidate<'_>,
    bounce: usize,
    asset: &PreparedAudio,
) -> Result<(), SessionError> {
    prune_audio(edit, bounce);
    edit.ids.0[bounce].clips_mut(ClipKind::Audio).clear();
    edit.manifest["tracks"][bounce]["audioClips"] = json!([]);
    let name = edit.manifest["tracks"][bounce]["name"].clone();
    insert_audio(edit, bounce, asset, 0., name)
}

fn insert_audio(
    edit: &mut Candidate<'_>,
    bounce: usize,
    asset: &PreparedAudio,
    start: f64,
    name: Value,
) -> Result<(), SessionError> {
    let path = asset
        .path()
        .to_str()
        .ok_or(SessionError::InvalidEdit("invalid bounce path"))?;
    edit.document = Cow::Owned(edit.document.with_prepared_audio_asset(asset.clone())?);
    edit.prepared_samples.push(asset.clone());
    edit.insert_clip(
        bounce,
        ClipKind::Audio,
        json!({
            "sample": path,
            "name": name,
            "startBeat": start,
            "active": true,
            "lengthFrames": asset.audio().frames.len()
        }),
    )
}

fn prune_audio(edit: &mut Candidate<'_>, track: usize) {
    edit.sample_prune_candidates.extend(
        items(&edit.manifest["tracks"][track]["audioClips"])
            .iter()
            .filter_map(|clip| clip["sample"].as_str().map(str::to_owned)),
    );
}

fn mix(row: &Value) -> [Option<Value>; 4] {
    MIX.map(|field| row.get(field).cloned())
}

fn set_mix(row: &mut Value, values: [Option<Value>; 4]) -> Result<(), SessionError> {
    let row = object(row, "track")?;
    for (field, value) in MIX.into_iter().zip(values) {
        if let Some(value) = value {
            row.insert(field.into(), value);
        } else {
            row.remove(field);
        }
    }
    Ok(())
}

fn sleep(row: &mut Value) -> Result<(), SessionError> {
    set_mix(
        row,
        [
            Some(json!(true)),
            Some(json!(false)),
            None,
            Some(json!(false)),
        ],
    )?;
    row["armed"] = json!(false);
    Ok(())
}

fn handoff(edit: &mut Candidate<'_>, from: usize, to: usize) -> Result<(), SessionError> {
    let values = mix(&edit.manifest["tracks"][from]);
    sleep(&mut edit.manifest["tracks"][from])?;
    set_mix(&mut edit.manifest["tracks"][to], values)
}

fn finish_edit(edit: &mut Candidate<'_>, source: usize, bounce: usize) -> Result<(), SessionError> {
    handoff(edit, source, bounce)?;
    object(&mut edit.manifest["tracks"][source], "track")?.remove(EDITING);
    Ok(())
}

fn clear_link(rows: &mut [Value], source: usize, bounce: usize) -> Result<(), SessionError> {
    let row = object(&mut rows[source], "track")?;
    row.remove(SOURCE);
    row.remove(EDITING);
    row.remove(LEGACY_FREEZE_REVISION);
    object(&mut rows[bounce], "track")?.remove(BOUNCE);
    Ok(())
}

pub(crate) fn before_remove(
    edit: &mut Candidate<'_>,
    positions: &[Option<usize>],
) -> Result<(), SessionError> {
    let rows = edit.tracks_mut()?;
    let mut removed_bounces = Vec::new();
    for source in 0..positions.len() {
        let Some((_, bounce, editing)) = rows[source][SOURCE]
            .as_u64()
            .and_then(|_| link(rows, source))
        else {
            continue;
        };
        if positions[source].is_some() && positions[bounce].is_some() {
            continue;
        }
        clear_link(rows, source, bounce)?;
        if positions[bounce].is_none() {
            removed_bounces.push(bounce);
        }
        let (active, asleep) = if editing {
            (source, bounce)
        } else {
            (bounce, source)
        };
        if positions[active].is_none() && positions[asleep].is_some() {
            let values = mix(&rows[active]);
            set_mix(&mut rows[asleep], values)?;
        }
    }
    for bounce in removed_bounces {
        prune_audio(edit, bounce);
    }
    Ok(())
}

pub(crate) fn is_member(rows: &[Value], index: usize) -> bool {
    link(rows, index).is_some()
}

pub(crate) fn validate(manifest: &Value) -> Result<(), SessionError> {
    let rows = items(&manifest["tracks"]);
    for (source, row) in rows.iter().enumerate() {
        if let Some((_, bounce, editing)) = row[SOURCE].as_u64().and_then(|_| link(rows, source)) {
            let asleep = if editing { bounce } else { source };
            let row = &rows[asleep];
            if row["mute"] != true
                || row["solo"] == true
                || row["cue"] == true
                || row["monitor"] == true
                || row["armed"] == true
                || !rows[source]["frozenState"].is_null()
                || !rows[bounce]["frozenState"].is_null()
            {
                return Err(SessionError::InvalidEdit(
                    "Use the live freeze controls to wake a linked track.",
                ));
            }
        }
    }
    Ok(())
}
