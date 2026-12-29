// SPDX-License-Identifier: AGPL-3.0-only
// Arrangement range behavior follows Nota ClipClipboardOps.cpp and ClipRangeOps.cpp.
// Copyright (c) 2026 Nota DAW Team and contributors.

use std::collections::BTreeSet;

use ndms_transport::TempoMap;
use serde_json::{Value, json};

use super::{ClipSnapshot, paste};
use crate::edit::{Candidate, list, set_number, validate_span};
use crate::identity::{ClipIdentity, ClipPosition, TrackIdentity};
use crate::section_edit::{ArrangementClip, SessionMedia};
use crate::{
    ClipId, ClipKind, Command, DeviceId, ProjectSession, SessionError, TrackId, TrackKind,
};

const EDGE: f64 = 1e-6;

#[derive(Debug, Default, PartialEq)]
pub(super) struct AutomationSlice {
    lanes: Vec<Value>,
    bindings: Option<AutomationBindings>,
    rounding_seconds: f64,
}

impl AutomationSlice {
    fn lanes_for(&self, same_track: bool) -> impl Iterator<Item = &Value> {
        self.lanes
            .iter()
            .filter(move |lane| same_track || mixer_lane(lane))
    }

    fn validate_landing(
        &self,
        bounds: [f64; 2],
        same_track: bool,
        clock: &TempoMap,
    ) -> Result<(), SessionError> {
        let rounded_end = clock
            .beat_at_seconds(clock.seconds_at(bounds[1]) + self.rounding_seconds)
            .max(bounds[1]);
        for lane in self.lanes_for(same_track) {
            let mut previous = None;
            for point in rows(&lane["points"], "automation points")? {
                let source = point_beat(point)?;
                let beat = bounds[0] + source;
                if !in_range(beat, [bounds[0], rounded_end]) {
                    return Err(SessionError::InvalidEdit(
                        "clipboard automation extends beyond the tempo-mapped landing",
                    ));
                }
                let beat = beat.clamp(bounds[0], bounds[1]);
                // Two points on one beat are a step and stay one.
                if previous.is_some_and(|(from, landed)| landed >= beat && from != source) {
                    return Err(SessionError::InvalidEdit(
                        "clipboard automation points collide at the landing",
                    ));
                }
                previous = Some((source, beat));
            }
        }
        Ok(())
    }
}

#[derive(Debug, PartialEq)]
struct AutomationBindings {
    layout: [Value; 3],
    instrument: Option<DeviceId>,
    audio_devices: Vec<DeviceId>,
    midi_devices: Vec<DeviceId>,
    returns: Option<Vec<TrackId>>,
}

impl AutomationBindings {
    fn capture(manifest: &Value, ids: &[TrackIdentity], track: usize, sends: bool) -> Self {
        let row = &manifest["tracks"][track];
        let id = &ids[track];
        Self {
            layout: ["instrument", "devices", "midiEffects"].map(|field| row[field].clone()),
            instrument: id.instrument,
            audio_devices: id.audio_devices.clone(),
            midi_devices: id.midi_devices.clone(),
            returns: sends.then(|| {
                ids.iter()
                    .enumerate()
                    .filter(|(index, _)| {
                        manifest["tracks"][index]["type"].as_u64()
                            == Some(u64::from(TrackKind::Return.code()))
                    })
                    .map(|(_, track)| track.id)
                    .collect()
            }),
        }
    }
}

impl ProjectSession {
    /// Capture intersecting clips and their automation without editing the originals.
    pub fn copy_arrangement_range(
        &self,
        tracks: &[TrackId],
        bounds: [f64; 2],
    ) -> Result<Vec<ClipSnapshot>, SessionError> {
        self.capture_range(tracks, bounds, true)
    }

    fn capture_range(
        &self,
        tracks: &[TrackId],
        bounds: [f64; 2],
        with_automation: bool,
    ) -> Result<Vec<ClipSnapshot>, SessionError> {
        validate_bounds(bounds)?;
        let clock = self.playback_tempo()?;
        let mut media = SessionMedia::new(self.document(), clock);
        let manifest = self.document().manifest();
        let mut saved = Vec::new();
        for track in tracks.iter().copied().collect::<BTreeSet<_>>() {
            let track = self
                .track_index(track)
                .ok_or(SessionError::UnknownTrack(track))?;
            let row = &manifest["tracks"][track];
            let kind = track_kind(row)?;
            for (index, clip) in rows(&row[kind.field()], kind.field())?.iter().enumerate() {
                let Some((span, from, to)) = intersection(&mut media, clip, kind, bounds)? else {
                    continue;
                };
                ensure_unfrozen(row)?;
                let (piece, _) = media.arrangement_slice(clip, &span, from, to, false)?;
                let automation = if with_automation {
                    let rounding = media.arrangement_rounding_seconds(&piece, &span, from, to);
                    Some(capture_automation(
                        manifest,
                        &self.current.ids.0,
                        track,
                        from,
                        to,
                        rounding,
                    )?)
                } else {
                    None
                };
                let pos = ClipPosition {
                    track,
                    kind,
                    index,
                    session: false,
                };
                saved.push(self.capture_clip(pos, &piece, automation)?);
            }
        }
        Ok(saved)
    }

    /// Repeat only the clips on rows touched by the selection. Unlike a section
    /// insertion, this overwrites the next range and leaves automation in place.
    pub fn duplicate_arrangement_range(
        &self,
        tracks: &[TrackId],
        bounds: [f64; 2],
    ) -> Result<Vec<Command>, SessionError> {
        let saved = self.capture_range(tracks, bounds, false)?;
        let [start, end] = bounds;
        let length = end - start;
        validate_bounds([end, end + length])?;
        let mut media = SessionMedia::new(self.document(), self.playback_tempo()?);
        let mut commands = Vec::new();
        for group in saved.chunk_by(|a, b| a.source_track() == b.source_track()) {
            let track = group[0].source_track();
            let carve = |bounds| Command::CarveClipRange {
                tracks: vec![track],
                bounds,
                cut: false,
                manual_tempo: self.manual_tempo_bpm(),
            };
            // Natural-rate audio can cover a different beat span after a tempo change.
            let mut spans = Vec::new();
            let mut changed = false;
            if group[0].kind() == ClipKind::Audio {
                for clip in group {
                    let mut piece = clip.0.clip.clone();
                    let source = media
                        .arrangement_clip(&piece, ClipKind::Audio, f64::INFINITY)?
                        .unwrap();
                    let at = clip.start_beat() + length;
                    set_number(&mut piece, "startBeat", at, 0.)?;
                    let placed = media
                        .arrangement_clip(&piece, ClipKind::Audio, f64::INFINITY)?
                        .unwrap();
                    changed |= (placed.end - source.end - length).abs() > EDGE;
                    spans.push([at, placed.end]);
                }
            }
            if changed {
                commands.extend(spans.into_iter().map(carve));
            } else {
                commands.push(carve([end, end + length]));
            }
            commands.extend(group.iter().map(|clip| Command::PasteClip {
                track,
                start_beat: clip.start_beat() + length,
                clip: clip.clone(),
            }));
        }
        Ok(commands)
    }
}

pub(crate) fn carve_range(
    edit: &mut Candidate<'_>,
    tracks: &[TrackId],
    bounds: [f64; 2],
    cut: bool,
    manual_tempo: Option<f64>,
) -> Result<(), SessionError> {
    validate_bounds(bounds)?;
    let clock = tempo(&edit.manifest, manual_tempo)?;
    let mut media = SessionMedia::new(&edit.document, clock);
    let indices = tracks
        .iter()
        .map(|track| edit.track_index(*track))
        .collect::<Result<BTreeSet<_>, _>>()?;
    for track in indices {
        let row = &mut edit.manifest["tracks"][track];
        let kind = track_kind(row)?;
        let changed = carve_track(
            row,
            kind,
            edit.ids.0[track].clips_mut(kind),
            &mut media,
            bounds,
            cut,
            &BTreeSet::new(),
        )?;
        if changed {
            ensure_unfrozen(row)?;
        }
    }
    Ok(())
}

pub(crate) fn paste_range(
    edit: &mut Candidate<'_>,
    clips: &[(TrackId, f64, ClipSnapshot)],
    manual_tempo: Option<f64>,
) -> Result<(), SessionError> {
    let clock = tempo(&edit.manifest, manual_tempo)?;
    let mut landings = Vec::with_capacity(clips.len());
    for (track, start, clip) in clips {
        let automation = clip
            .0
            .range_automation
            .as_ref()
            .ok_or(SessionError::InvalidEdit(
                "range paste expects range clipboard data",
            ))?;
        let index = edit.track_index(*track)?;
        ensure_unfrozen(&edit.manifest["tracks"][index])?;
        let same_track = clip.source_track() == *track;
        if same_track
            && let Some(bindings) = &automation.bindings
            && *bindings
                != AutomationBindings::capture(
                    &edit.manifest,
                    &edit.ids.0,
                    index,
                    bindings.returns.is_some(),
                )
        {
            return Err(SessionError::InvalidEdit(
                "clipboard automation target layout changed",
            ));
        }
        let kind = clip.kind();
        paste(edit, *track, *start, clip)?;
        let id = edit.ids.0[index].clips(kind).last().unwrap().id;
        landings.push(Landing {
            track: index,
            kind,
            id,
            start: *start,
            layout_matches: same_track,
            automation,
        });
    }
    land_clips(edit, clock, landings, &[])
}

struct Landing<'a> {
    track: usize,
    kind: ClipKind,
    id: ClipId,
    start: f64,
    layout_matches: bool,
    automation: &'a AutomationSlice,
}

pub(crate) enum BlockAction {
    Move,
    Copy { linked: bool },
}

impl ProjectSession {
    pub fn automation_locked(&self) -> bool {
        self.document().manifest()["transport"]["automationLock"] == true
    }

    pub fn move_kept_device_automation(&self) -> bool {
        self.kept_device_automation_at == Some(self.stamp)
    }

    /// A lone clip with no automation or neighbours can move even when its media is offline.
    pub fn arrangement_move(&self, clips: Vec<(ClipId, TrackId, f64)>) -> Command {
        let tracks = &self.document().manifest()["tracks"];
        if let &[(clip, track, start_beat)] = clips.as_slice()
            && let Some(source) = self.current.ids.clip_position(clip)
            && !source.session
            && let Some(dest) = self.track_index(track)
            && moves_alone(tracks, &self.current.ids.0, source, dest)
            && ensure_unfrozen(&tracks[source.track]).is_ok()
            && ensure_unfrozen(&tracks[dest]).is_ok()
        {
            return Command::MoveClip {
                clip,
                track,
                start_beat,
            };
        }
        Command::MoveClipBlock {
            clips,
            manual_tempo: self.manual_tempo_bpm(),
        }
    }
}

/// The clip has the destination row to itself and no lane follows it.
fn moves_alone(
    tracks: &Value,
    ids: &[TrackIdentity],
    source: ClipPosition,
    destination: usize,
) -> bool {
    let id = ids[source.track].clips(source.kind)[source.index].id;
    ids[destination]
        .clips(source.kind)
        .iter()
        .all(|clip| clip.id == id)
        && rows(&tracks[source.track]["automation"], "automation").is_ok_and(<[_]>::is_empty)
}

/// Move one clip along its track. Unlike a drag, this also edits a track that plays a frozen
/// render, as Nota's ClipOps::moveClip does.
pub(crate) fn move_on_track(
    edit: &mut Candidate<'_>,
    clip: ClipId,
    track: TrackId,
    start: f64,
) -> Result<(), SessionError> {
    let source = edit.clip_position(clip)?;
    if moves_alone(&edit.manifest["tracks"], &edit.ids.0, source, source.track) {
        return edit.move_clip(clip, track, start);
    }
    let clock = edit.audio_clock()?;
    place_clips(edit, &[(clip, track, start)], BlockAction::Move, clock)
}

pub(crate) fn place_block(
    edit: &mut Candidate<'_>,
    clips: &[(ClipId, TrackId, f64)],
    action: BlockAction,
    manual_tempo: Option<f64>,
) -> Result<(), SessionError> {
    for &(clip, track, _) in clips {
        let source = edit.clip_position(clip)?.track;
        for index in [source, edit.track_index(track)?] {
            ensure_unfrozen(&edit.manifest["tracks"][index])?;
        }
    }
    let clock = tempo(&edit.manifest, manual_tempo)?;
    place_clips(edit, clips, action, clock)
}

fn place_clips(
    edit: &mut Candidate<'_>,
    clips: &[(ClipId, TrackId, f64)],
    action: BlockAction,
    clock: TempoMap,
) -> Result<(), SessionError> {
    let mut media = SessionMedia::new(&edit.document, clock.clone());
    let mut seen = BTreeSet::new();
    let mut sources = Vec::with_capacity(clips.len());
    let mut saved = Vec::with_capacity(clips.len());
    let locked = edit.manifest["transport"]["automationLock"] == true;
    for &(clip, track, start) in clips {
        let pos = edit.clip_position(clip)?;
        if pos.session || !seen.insert(clip) {
            return Err(SessionError::InvalidEdit(
                "expected distinct arrangement clips",
            ));
        }
        let destination = edit.track_index(track)?;
        let src = &edit.manifest["tracks"][pos.track];
        let dst = &edit.manifest["tracks"][destination];
        let span = media
            .arrangement_clip(edit.clip(pos), pos.kind, f64::INFINITY)?
            .ok_or(SessionError::InvalidEdit("missing source clip span"))?;
        let automation =
            if locked || (pos.track == destination && (start - span.start).abs() <= 1e-9) {
                AutomationSlice::default()
            } else {
                capture_automation(
                    &edit.manifest,
                    &edit.ids.0,
                    pos.track,
                    span.start,
                    span.end,
                    0.,
                )?
            };
        let layout_matches = pos.track == destination
            || src["instrument"]["kind"] == dst["instrument"]["kind"]
                && rows(&src["devices"], "devices")?
                    .iter()
                    .map(|d| &d["builtinKind"])
                    .eq(rows(&dst["devices"], "devices")?
                        .iter()
                        .map(|d| &d["builtinKind"]));
        sources.push((pos.track, span.start, span.end));
        saved.push((destination, pos.kind, layout_matches, automation));
    }
    if matches!(action, BlockAction::Move) {
        for (&(track, from, to), (_, _, layout_matches, automation)) in sources.iter().zip(&saved) {
            edit.kept_device_automation |= !*layout_matches && automation.bindings.is_some();
            land_automation(
                &mut edit.manifest["tracks"][track],
                [from, to],
                *layout_matches,
                automation,
                true,
            )?;
        }
        sources.clear();
    }
    let mut landings = Vec::with_capacity(clips.len());
    for (&(clip, track, start), (destination, kind, layout_matches, automation)) in
        clips.iter().zip(&saved)
    {
        let id = match action {
            BlockAction::Move => {
                edit.move_clip(clip, track, start)?;
                clip
            }
            BlockAction::Copy { linked } => {
                edit.duplicate_clip(clip, track, start, linked)?;
                edit.ids.0[*destination].clips(*kind).last().unwrap().id
            }
        };
        landings.push(Landing {
            track: *destination,
            kind: *kind,
            id,
            start,
            layout_matches: *layout_matches,
            automation,
        });
    }
    land_clips(edit, clock, landings, &sources)
}

fn land_clips(
    edit: &mut Candidate<'_>,
    clock: TempoMap,
    landings: Vec<Landing<'_>>,
    sources: &[(usize, f64, f64)],
) -> Result<(), SessionError> {
    let inserted = landings.iter().map(|landing| landing.id).collect();
    let mut media = SessionMedia::new(&edit.document, clock.clone());
    let mut automations = Vec::with_capacity(landings.len());
    for Landing {
        track,
        kind,
        id,
        start,
        layout_matches,
        automation,
    } in landings
    {
        let pos = edit.ids.clip_position(id).unwrap();
        let row = &mut edit.manifest["tracks"][track];
        let pasted = &row[kind.field()][pos.index];
        let span = media
            .arrangement_clip(pasted, kind, f64::INFINITY)?
            .unwrap();
        if (span.start - start).abs() > EDGE {
            return Err(SessionError::InvalidEdit(
                "pasted clip has a different timeline start",
            ));
        }
        let bounds = [start, span.end];
        if sources.iter().any(|&(source, from, to)| {
            source == track && start < to - 1e-9 && span.end > from + 1e-9
        }) {
            return Err(SessionError::InvalidEdit(
                "copy would replace a source clip",
            ));
        }
        automation.validate_landing(bounds, layout_matches, &clock)?;
        carve_track(
            row,
            kind,
            edit.ids.0[track].clips_mut(kind),
            &mut media,
            bounds,
            false,
            &inserted,
        )?;
        automations.push((track, bounds, layout_matches, automation));
    }
    for clear in [true, false] {
        for &(track, bounds, same_track, automation) in &automations {
            land_automation(
                &mut edit.manifest["tracks"][track],
                bounds,
                same_track,
                automation,
                clear,
            )?;
        }
    }
    Ok(())
}

fn carve_track(
    track: &mut Value,
    kind: ClipKind,
    ids: &mut Vec<ClipIdentity>,
    media: &mut SessionMedia<'_>,
    bounds: [f64; 2],
    cut: bool,
    ignored: &BTreeSet<ClipId>,
) -> Result<bool, SessionError> {
    let mut replacements = Vec::new();
    for (index, clip) in rows(&track[kind.field()], kind.field())?.iter().enumerate() {
        let id = &ids[index];
        if ignored.contains(&id.id) {
            continue;
        }
        let Some((span, from, to)) = intersection(media, clip, kind, bounds)? else {
            continue;
        };
        if cut {
            span.validate_clipboard(clip, from, to)?;
        }
        let mut pieces = Vec::new();
        for (a, b) in [(span.start, from), (to, span.end)] {
            if b <= a {
                continue;
            }
            let (piece, indices) = media.arrangement_slice(clip, &span, a, b, true)?;
            let identity = ClipIdentity {
                id: if pieces.is_empty() {
                    id.id
                } else {
                    ClipId::new()
                },
                notes: match indices {
                    Some(indices) => indices.into_iter().map(|i| id.notes[i]).collect(),
                    None if pieces.is_empty() => id.notes.clone(),
                    None => (0..id.notes.len()).map(|_| crate::NoteId::new()).collect(),
                },
            };
            pieces.push((piece, identity));
        }
        replacements.push((index, [from, to], pieces));
    }
    let changed = !replacements.is_empty();
    for (index, bounds, pieces) in replacements.into_iter().rev() {
        let (pieces, identities): (Vec<_>, Vec<_>) = pieces.into_iter().unzip();
        list(track, kind.field())?.splice(index..=index, pieces);
        ids.splice(index..=index, identities);
        if cut && !track["automation"].is_null() {
            for lane in list(track, "automation")? {
                if !lane["points"].is_null() {
                    clear_points(list(lane, "points")?, bounds)?;
                }
            }
        }
    }
    Ok(changed)
}

fn validate_bounds([start, end]: [f64; 2]) -> Result<(), SessionError> {
    validate_span(start, end - start)?;
    if end <= start + 1e-9 {
        return Err(SessionError::InvalidEdit("invalid arrangement range"));
    }
    Ok(())
}

fn tempo(manifest: &Value, manual: Option<f64>) -> Result<TempoMap, SessionError> {
    Ok(match manual {
        Some(bpm) => TempoMap::constant(bpm)?,
        None => TempoMap::from_manifest(manifest)?,
    })
}

fn track_kind(track: &Value) -> Result<ClipKind, SessionError> {
    match track["type"].as_u64().unwrap_or(0) {
        0 => Ok(ClipKind::Audio),
        1 => Ok(ClipKind::Midi),
        _ => Err(SessionError::InvalidEdit(
            "range edit requires an arrangement clip track",
        )),
    }
}

fn ensure_unfrozen(track: &Value) -> Result<(), SessionError> {
    if track["frozenState"]
        .as_str()
        .is_some_and(|state| !state.is_empty())
    {
        return Err(SessionError::InvalidEdit(
            "range edit cannot change frozen track audio",
        ));
    }
    Ok(())
}

fn rows<'a>(node: &'a Value, field: &'static str) -> Result<&'a [Value], SessionError> {
    if node.is_null() {
        return Ok(&[]);
    }
    node.as_array()
        .map(Vec::as_slice)
        .ok_or(SessionError::MalformedField(field))
}

fn intersection(
    media: &mut SessionMedia<'_>,
    clip: &Value,
    kind: ClipKind,
    [start, end]: [f64; 2],
) -> Result<Option<(ArrangementClip, f64, f64)>, SessionError> {
    let Some(span) = media.arrangement_clip(clip, kind, end)? else {
        return Ok(None);
    };
    if span.end <= start + EDGE || span.start >= end - EDGE {
        return Ok(None);
    }
    let from = if start > span.start + EDGE {
        start
    } else {
        span.start
    };
    let to = if end < span.end - EDGE { end } else { span.end };
    Ok(Some((span, from, to)))
}

fn point_beat(point: &Value) -> Result<f64, SessionError> {
    point["beat"]
        .as_f64()
        .filter(|beat| beat.is_finite())
        .ok_or(SessionError::MalformedField("automation beat"))
}

fn in_range(beat: f64, [from, to]: [f64; 2]) -> bool {
    beat >= from - EDGE && beat <= to + EDGE
}

fn clear_points(points: &mut Vec<Value>, bounds: [f64; 2]) -> Result<(), SessionError> {
    for point in points.iter() {
        point_beat(point)?;
    }
    points.retain(|point| !in_range(point["beat"].as_f64().unwrap(), bounds));
    Ok(())
}

fn mixer_lane(lane: &Value) -> bool {
    matches!(lane["target"].as_i64().unwrap_or(0), 0 | 1)
        && lane["chain"].is_null()
        && lane["slot"].is_null()
}

fn capture_automation(
    manifest: &Value,
    ids: &[TrackIdentity],
    track: usize,
    from: f64,
    to: f64,
    rounding_seconds: f64,
) -> Result<AutomationSlice, SessionError> {
    let track_row = &manifest["tracks"][track];
    let mut lanes = Vec::new();
    for lane in rows(&track_row["automation"], "automation")? {
        let mut points = Vec::new();
        for point in rows(&lane["points"], "automation points")? {
            let beat = point_beat(point)?;
            if in_range(beat, [from, to]) {
                let mut point = point.clone();
                set_number(&mut point, "beat", beat - from, 0.)?;
                points.push(point);
            }
        }
        if !points.is_empty() {
            let mut lane = lane.clone();
            lane["points"] = json!(points);
            lanes.push(lane);
        }
    }
    let bindings = lanes.iter().any(|lane| !mixer_lane(lane)).then(|| {
        let sends = lanes.iter().any(|lane| lane["target"].as_i64() == Some(5));
        AutomationBindings::capture(manifest, ids, track, sends)
    });
    Ok(AutomationSlice {
        lanes,
        bindings,
        rounding_seconds,
    })
}

fn lane_matches(left: &Value, right: &Value) -> bool {
    let number = |lane: &Value, key: &str, fallback: i64| lane[key].as_i64().unwrap_or(fallback);
    let target = number(left, "target", 0);
    if target != number(right, "target", 0)
        || left["chain"] != right["chain"]
        || left["slot"] != right["slot"]
    {
        return false;
    }
    match target {
        0 | 1 => true,
        3 if !left["pluginParamId"].is_null() => {
            left["pluginParamId"] == right["pluginParamId"]
                && number(left, "deviceIndex", -1) == number(right, "deviceIndex", -1)
        }
        _ => {
            number(left, "deviceIndex", -1) == number(right, "deviceIndex", -1)
                && number(left, "paramIndex", -1) == number(right, "paramIndex", -1)
        }
    }
}

fn land_automation(
    track: &mut Value,
    bounds: [f64; 2],
    same_track: bool,
    automation: &AutomationSlice,
    clear: bool,
) -> Result<(), SessionError> {
    for source in automation.lanes_for(same_track) {
        let mut matching = rows(&track["automation"], "automation")?
            .iter()
            .enumerate()
            .filter(|(_, lane)| lane_matches(source, lane));
        let index = matching.next().map(|(index, _)| index);
        if matching.next().is_some() {
            return Err(SessionError::InvalidEdit(
                "clipboard automation has ambiguous lanes",
            ));
        }
        if clear {
            if let Some(index) = index {
                let lane = &mut list(track, "automation")?[index];
                if !lane["points"].is_null() {
                    clear_points(list(lane, "points")?, bounds)?;
                }
            }
            continue;
        }
        if track["automation"].is_null() {
            track["automation"] = json!([]);
        }
        let lanes = list(track, "automation")?;
        let index = index.unwrap_or_else(|| {
            let mut lane = source.clone();
            lane["points"] = json!([]);
            lanes.push(lane);
            lanes.len() - 1
        });
        let lane = &mut lanes[index];
        if lane["points"].is_null() {
            lane["points"] = json!([]);
        }
        let points = list(lane, "points")?;
        let landed = points.len();
        for point in rows(&source["points"], "automation points")? {
            let beat = bounds[0] + point_beat(point)?;
            let beat = beat.clamp(bounds[0], bounds[1]);
            let mut point = point.clone();
            set_number(&mut point, "beat", beat, 0.)?;
            // Abutting clips both bring the points between them.
            if points[..landed].contains(&point) {
                continue;
            }
            if points[..landed]
                .iter()
                .any(|point| point["beat"].as_f64() == Some(beat))
            {
                return Err(SessionError::InvalidEdit(
                    "clipboard automation points collide at the landing",
                ));
            }
            points.push(point);
        }
        points.sort_by(|a, b| {
            a["beat"]
                .as_f64()
                .unwrap()
                .total_cmp(&b["beat"].as_f64().unwrap())
        });
    }
    Ok(())
}
