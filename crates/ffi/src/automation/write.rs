// SPDX-License-Identifier: AGPL-3.0-only
// Automation write behavior adapted from Nota's EngineAutomationWrite.cpp.
// Copyright (c) 2026 Nota DAW Team and contributors. See AUTHORS.

use std::ffi::{CStr, c_char};

use ndms_project::ProjectDocument;
use ndms_transport::TempoMap;
use serde_json::{Value, json};

use super::{Owner, Target, aligned_or_null, list, list_mut};
use crate::{
    NotaEngine, NotaResult, access,
    gestures::Key,
    state::{Engine, MASTER_TRACK_ID},
    transport::tempo,
};

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
struct Lane {
    track: i32,
    target: Target,
    plugin_id: Option<&'static str>,
}

#[derive(Clone, Copy, Debug)]
struct Write {
    lane: Lane,
    last_beat: f64,
    before: f32,
    sampled: bool,
    latch: bool,
    controller_value: Option<f32>,
}

#[derive(Clone, Debug, Eq, PartialEq)]
struct TouchTarget {
    track: i32,
    kind: i32,
    device: i32,
    parameter: i32,
    parameter_id: String,
}

impl TouchTarget {
    fn parameter_key(&self, engine: &Engine) -> Option<Key> {
        let (kind, param) = match self.kind {
            2 => (3, self.parameter),
            4 => (4, self.parameter),
            3 if self.device == -1 => (
                5,
                crate::plugin_host::device::instrument_parameter_index(
                    engine.document(),
                    engine.track_index(self.track)?,
                    &self.parameter_id,
                )?,
            ),
            _ => return None,
        };
        Key::parameter(engine, kind, self.track, self.device, param)
    }
}

#[derive(Clone, Debug, Default)]
pub(crate) struct WriteState {
    recording: bool,
    active: Vec<Write>,
    overrides: Vec<Lane>,
    held_tempo: Option<f64>,
    tempo_write: Option<TempoWrite>,
    touches: Vec<(TouchTarget, i32)>,
}

impl WriteState {
    pub(crate) fn held_tempo(&self) -> Option<f64> {
        self.held_tempo
    }

    pub(crate) fn set_held_tempo(&mut self, bpm: Option<f64>) {
        self.held_tempo = bpm;
    }

    pub(super) fn forget_tempo(&mut self) {
        self.active
            .retain(|write| write.lane.target.kind != tempo::TARGET);
        self.overrides
            .retain(|lane| lane.target.kind != tempo::TARGET);
        self.held_tempo = None;
        self.tempo_write = None;
    }

    pub(crate) fn tempo_touched(&self) -> bool {
        self.tempo_write.is_some()
    }

    pub(crate) fn tempo_written(&self) -> bool {
        self.tempo_write
            .as_ref()
            .is_some_and(|write| !write.points.is_empty())
    }

    fn has_tempo_gesture(&self) -> bool {
        self.overrides
            .iter()
            .chain(self.active.iter().map(|write| &write.lane))
            .any(|lane| lane.target.kind == tempo::TARGET)
    }

    pub(crate) fn projected(
        &self,
        document: &ProjectDocument,
        track_ids: &[i32],
    ) -> Result<Option<ProjectDocument>, NotaResult> {
        if self.active.is_empty() && self.overrides.is_empty() && !self.tempo_written() {
            return Ok(None);
        }
        let mut manifest = document.manifest().clone();
        let mut changed = false;
        for lane in self
            .overrides
            .iter()
            .copied()
            .chain(self.active.iter().map(|entry| entry.lane))
        {
            let Some((owner, index)) =
                lane.find(&manifest, track_ids.iter().position(|id| *id == lane.track))
            else {
                continue;
            };
            let row = &mut owner.edit(&mut manifest)["automation"][index];
            if lane.target.kind == 7 && row["suppressRead"] != true {
                row["suppressRead"] = json!(true);
                changed = true;
            }
            if !list(&row["points"]).is_empty() {
                row["points"] = json!([]);
                changed = true;
            }
            if lane.target.kind == tempo::TARGET
                && let Some(bpm) = self.held_tempo
                && manifest["transport"]["bpm"].as_f64() != Some(bpm)
            {
                manifest["transport"]["bpm"] = json!(bpm);
                changed = true;
            }
        }
        if let Some(write) = &self.tempo_write
            && !write.points.is_empty()
        {
            write.apply(&mut manifest, None)?;
            changed = true;
        }
        changed
            .then(|| {
                document
                    .with_manifest(manifest)
                    .map_err(|_| NotaResult::InvalidArg)
            })
            .transpose()
    }
}

#[derive(Clone, Debug)]
struct TempoWrite {
    lane: Lane,
    latch: bool,
    before: TempoMap,
    original: Vec<Value>,
    points: Vec<Value>,
}

impl TempoWrite {
    /// The playhead's beat. A new point subdivides the table again, which can move the held
    /// sample by a fraction of a frame, so a playhead still on the last point stays on it.
    fn playhead(&self, engine: &Engine) -> f64 {
        let on = |beat: &f64| {
            let frame = engine.tempo().sample_at(*beat, engine.sample_rate());
            (frame - engine.song_sample()).abs() < 0.5
        };
        let last = self.points.last().map(beat_of).filter(on);
        last.unwrap_or_else(|| engine.position())
    }

    /// Whether the replacement leaves the played part, up to `beat`, at the same time.
    /// A cut curve gets table nodes of its own. Nota divides each interval until its halves
    /// last within 1 us of each other (TempoMap.h:233), so either table is within 0.5 us here.
    fn keeps_time(&self, engine: &Engine, map: &TempoMap, beat: f64) -> bool {
        (map.seconds_at(beat) - engine.tempo().seconds_at(beat)).abs() <= 1e-6
    }

    fn apply(&self, manifest: &mut Value, end: Option<f64>) -> Result<TempoMap, NotaResult> {
        let mut points = self.points.clone();
        if let Some(end) = end {
            let last = points.last().ok_or(NotaResult::InvalidArg)?;
            if end < beat_of(last) {
                return Err(NotaResult::InvalidArg);
            }
            if end - beat_of(last) >= 1e-6 && self.original.iter().any(|point| beat_of(point) > end)
            {
                points.push(json!({"beat":end, "value":last["value"], "curve":0.0}));
            }
            points.extend(
                self.original
                    .iter()
                    .filter(|point| beat_of(point) > end)
                    .cloned(),
            );
        }
        let lanes = list_mut(&mut manifest["master"]["automation"])?;
        if let Some(lane) = lanes.iter_mut().find(|lane| self.lane.matches(lane)) {
            lane["points"] = Value::Array(points);
        } else {
            let mut lane = self.lane.manifest_row();
            lane["points"] = Value::Array(points);
            lanes.push(lane);
        }
        let map = TempoMap::from_manifest(manifest).map_err(|_| NotaResult::InvalidArg)?;
        tempo::reproject_audio(manifest, &self.before, &map)?;
        Ok(map)
    }
}

pub(crate) fn move_tempo(engine: &mut Engine, bpm: f64) -> Option<Result<(), NotaResult>> {
    engine.automation_write.tempo_write.as_ref()?;
    Some(update_tempo(engine, bpm))
}

fn update_tempo(engine: &mut Engine, bpm: f64) -> Result<(), NotaResult> {
    if !bpm.is_finite() {
        return Err(NotaResult::InvalidArg);
    }
    // The device worker can pass the published sample while the replacement graph is prepared.
    // Arrangement takes and scenes likewise retain a separate capture clock.
    if !engine.playing()
        || engine.runtime.has_output()
        || engine.recording.active()
        || engine.freeze.has_frozen()
        || engine.freeze.capture_track().is_some()
        || engine.automation_write.held_tempo.is_some()
        || engine.document().manifest()["transport"]["loopOn"] == true
        || crate::transport::count_in_frames(engine) != 0
        || engine.cached_session_renderer().is_some_and(|renderer| {
            renderer.active_scene().is_some()
                || renderer.pending_scene().is_some()
                || (0..renderer.session_track_count()).any(|track| {
                    renderer.active_slot(track).is_some() || renderer.pending_slot(track).is_some()
                })
        })
    {
        return Err(NotaResult::AlreadyRunning);
    }
    let mut write = engine
        .automation_write
        .tempo_write
        .clone()
        .expect("tempo touch");
    let beat = write.playhead(engine);
    if !(0.0..=1e8).contains(&beat) || engine.song_sample() >= (1_u64 << 53) as f64 {
        return Err(NotaResult::InvalidArg);
    }
    let bpm = bpm.clamp(20.0, 300.0);
    if bpm == engine.tempo_at(beat) {
        return Ok(());
    }
    let last = write.points.last().map(beat_of);
    if let Some(last) = last {
        if beat < last || beat != last && beat - last < 1e-6 {
            return Err(NotaResult::InvalidArg);
        }
        if beat == last {
            write.points.pop();
        } else {
            write
                .points
                .push(json!({"beat":beat, "value":engine.tempo_at(beat), "curve":0.0}));
        }
    } else if beat > 0.0 {
        let original = &write.original;
        let next = original.partition_point(|point| beat_of(point) < beat);
        write.points.extend_from_slice(&original[..next]);
        if let Some(left) = write.points.last_mut() {
            let earlier = beat_of(left);
            if beat - earlier < 1e-6 {
                return Err(NotaResult::InvalidArg);
            }
            if let Some(right) = original.get(next) {
                let fraction = (beat - earlier) / (beat_of(right) - earlier);
                left["curve"] =
                    json!(left["curve"].as_f64().unwrap_or_default().clamp(-1.0, 1.0) * fraction);
            }
        } else {
            if beat < 1e-6 || !(20.0..=300.0).contains(&write.before.bpm_at(0.0)) {
                return Err(NotaResult::InvalidArg);
            }
            write
                .points
                .push(json!({"beat":0.0, "value":write.before.bpm_at(0.0), "curve":0.0}));
        }
        write
            .points
            .push(json!({"beat":beat, "value":write.before.bpm_before(beat), "curve":0.0}));
    }
    write
        .points
        .push(json!({"beat":beat, "value":bpm, "curve":0.0}));
    let mut trial = engine.document().manifest().clone();
    let map = write.apply(&mut trial, None)?;
    // Reject maps whose normalized endpoints cannot represent this sample without a seek.
    if map.bpm_at(beat) != bpm || !write.keeps_time(engine, &map, beat) {
        return Err(NotaResult::InvalidArg);
    }
    // Reserve room for the held endpoint as well as the untouched original suffix.
    let mut completed = engine.document().manifest().clone();
    let finished = write.apply(&mut completed, Some(beat))?;
    let raw = tempo::tempo_points(&completed)
        .and_then(Value::as_array)
        .ok_or(NotaResult::InvalidArg)?;
    if raw.len() > write.points.len()
        && (raw.len() >= 2 * TempoMap::MAX_POINTS
            || finished.change_beats().count() >= TempoMap::MAX_POINTS)
    {
        return Err(NotaResult::InvalidArg);
    }
    change_view(engine, |state| state.tempo_write = Some(write))
}

fn finish_tempo(engine: &mut Engine) -> Result<(), NotaResult> {
    let Some(write) = engine.automation_write.tempo_write.take() else {
        return Ok(());
    };
    if write.points.is_empty() {
        return Ok(());
    }
    let end = write.playhead(engine);
    // Try it on a copy, since the edit cannot read the engine's present tempo.
    let map = write.apply(&mut engine.document().manifest().clone(), Some(end));
    let kept = map.and_then(|map| {
        write
            .keeps_time(engine, &map, end)
            .then_some(())
            .ok_or(NotaResult::InvalidArg)
    });
    let committed = kept.and_then(|()| {
        engine.commit_tempo_write(|manifest| write.apply(manifest, Some(end)).map(drop))
    });
    if let Err(err) = committed {
        engine.automation_write.tempo_write = Some(write);
        return Err(err);
    }
    Ok(())
}

pub(crate) fn cancel_tempo(engine: &mut Engine) -> Result<(), NotaResult> {
    if !engine.automation_write.tempo_written() {
        engine.automation_write.tempo_write = None;
        return Ok(());
    }
    change_view(engine, |state| state.tempo_write = None)
}

pub(crate) fn tempo_timeline_changed(before: &Value, after: &Value) -> bool {
    tempo::tempo_points(before) != tempo::tempo_points(after)
        || before["sections"] != after["sections"]
        || before["scenes"] != after["scenes"]
        || [
            "bpm",
            "loopOn",
            "loopStart",
            "loopEnd",
            "meterMarkers",
            "timeSigNumerator",
            "timeSigDenominator",
        ]
        .into_iter()
        .any(|field| before["transport"][field] != after["transport"][field])
        || list(&before["tracks"]).len() != list(&after["tracks"]).len()
        || list(&before["tracks"])
            .iter()
            .zip(list(&after["tracks"]))
            .any(|(before, after)| {
                [
                    "audioClips",
                    "midiClips",
                    "takes",
                    "sessionSlots",
                    "frozenState",
                ]
                .into_iter()
                .any(|field| before[field] != after[field])
            })
}

pub(crate) struct TakeAutomation {
    lane: Lane,
    identity: Option<u64>,
    before: Option<Value>,
    empty_field: Option<Value>,
}

impl TakeAutomation {
    fn capture(engine: &Engine, lane: Lane) -> Self {
        let before = lane.resolve(engine).map(|(owner, index)| {
            owner.view(engine.document().manifest())["automation"][index].clone()
        });
        let identity = (lane.target.kind == 2 && lane.target.device >= 0)
            .then(|| {
                engine
                    .routing_identities
                    .query(lane.track, -1, -1, 1, lane.target.device)
            })
            .flatten();
        let empty_field = Owner::resolve(engine, lane.track)
            .and_then(|owner| owner.view(engine.document().manifest()).get("automation"))
            .filter(|rows| rows.is_null() || rows.as_array().is_some_and(Vec::is_empty))
            .cloned();
        Self {
            lane,
            identity,
            before,
            empty_field,
        }
    }

    pub(crate) fn same_lane(&self, other: &Self) -> bool {
        self.lane.track == other.lane.track
            && self.lane.target.kind == other.lane.target.kind
            && self.lane.target.parameter == other.lane.target.parameter
            && self.lane.plugin_id == other.lane.plugin_id
            && match self.identity {
                Some(identity) => Some(identity) == other.identity,
                None => {
                    self.lane.target.device == other.lane.target.device && other.identity.is_none()
                }
            }
    }

    pub(crate) fn restore(
        &self,
        manifest: &mut Value,
        ids: &[i32],
        routes: &crate::tracks::identity::RoutingIdentities,
    ) {
        let mut key = self.lane;
        if let Some(identity) = self.identity {
            let (capacity, _) = routes.activity_slots(self.lane.track);
            let Some(slot) = (0..capacity as i32)
                .find(|&slot| routes.query(self.lane.track, -1, -1, 1, slot) == Some(identity))
            else {
                return;
            };
            key.target.device = slot;
        }
        let owner = if self.lane.track == MASTER_TRACK_ID {
            Owner::Master
        } else if let Some(index) = ids.iter().position(|&id| id == self.lane.track) {
            Owner::Track(index)
        } else {
            return;
        };
        let row = owner.edit(manifest);
        if !row.is_object() {
            return;
        }
        if self.before.is_none()
            && !list(&row["automation"])
                .iter()
                .any(|lane| key.matches(lane))
        {
            return;
        }
        let Ok(lanes) = list_mut(&mut row["automation"]) else {
            return;
        };
        let current = lanes.iter().position(|lane| key.matches(lane));
        match (&self.before, current) {
            (Some(before), Some(index)) => {
                lanes[index] = before.clone();
                lanes[index]["deviceIndex"] = json!(key.target.device);
            }
            (Some(before), None) => {
                let mut before = before.clone();
                before["deviceIndex"] = json!(key.target.device);
                lanes.push(before);
            }
            (None, Some(index)) => {
                lanes.remove(index);
                if lanes.is_empty() && self.empty_field.as_ref().is_none_or(Value::is_null) {
                    let object = row.as_object_mut().expect("owner is an object");
                    if let Some(empty) = &self.empty_field {
                        object.insert("automation".into(), empty.clone());
                    } else {
                        object.remove("automation");
                    }
                }
            }
            (None, None) => {}
        }
    }
}

impl Lane {
    fn matches(self, row: &Value) -> bool {
        self.target.matches(row)
            && self.plugin_id.is_none_or(|id| {
                row["deviceIndex"].as_i64().unwrap_or(-1) == i64::from(self.target.device)
                    && row["pluginParamId"].as_str() == Some(id)
            })
    }

    fn manifest_row(self) -> Value {
        let mut row = self.target.manifest_row();
        if let Some(id) = self.plugin_id {
            row["pluginParamId"] = json!(id);
        }
        row
    }

    fn find(self, manifest: &Value, index: Option<usize>) -> Option<(Owner, usize)> {
        let owner = if self.track == MASTER_TRACK_ID {
            Owner::Master
        } else {
            Owner::Track(index?)
        };
        let index = list(&owner.view(manifest)["automation"])
            .iter()
            .position(|row| self.matches(row))?;
        Some((owner, index))
    }

    fn resolve(self, engine: &Engine) -> Option<(Owner, usize)> {
        self.find(engine.document().manifest(), engine.track_index(self.track))
    }

    fn current(self, engine: &Engine) -> Option<f32> {
        let owner = Owner::resolve(engine, self.track)?;
        let row = owner.view(engine.document().manifest());
        match self.target.kind {
            0 => Some(row["volume"].as_f64().unwrap_or(1.0) as f32),
            1 => Some(row["pan"].as_f64().unwrap_or(0.0) as f32),
            2 => crate::devices::audio_parameter(
                engine,
                self.track,
                self.target.device,
                self.target.parameter,
            ),
            3 if self.target.device == -1 => crate::plugin_host::device::instrument_parameter(
                engine.document(),
                engine.track_index(self.track)?,
                self.track,
                self.target.parameter as usize,
            ),
            tempo::TARGET => Some(engine.bpm().clamp(20.0, 300.0) as f32),
            _ => None,
        }
    }

    fn decode(
        engine: &Engine,
        track: i32,
        kind: i32,
        device: i32,
        param: i32,
        id: &str,
    ) -> Option<Self> {
        if kind == 3 && device == -1 {
            let document = engine.document();
            let track_index = engine.track_index(track)?;
            let parameter =
                crate::plugin_host::device::instrument_parameter_index(document, track_index, id)?;
            let plugin_id = crate::plugin_host::device::instrument_parameter_id(
                document,
                track_index,
                parameter as usize,
            )?;
            return Some(Self {
                track,
                target: Target {
                    kind,
                    device,
                    parameter,
                },
                plugin_id: Some(plugin_id),
            });
        }
        let owner = Owner::resolve(engine, track)?;
        let target = Target::resolve(
            owner,
            owner.view(engine.document().manifest()),
            kind,
            device,
            param,
        )?;
        let lane = Self {
            track,
            target,
            plugin_id: None,
        };
        lane.current(engine)?;
        Some(lane)
    }
}

fn change_view(engine: &mut Engine, edit: impl FnOnce(&mut WriteState)) -> Result<(), NotaResult> {
    let previous = engine.automation_write.clone();
    edit(&mut engine.automation_write);
    if !engine.automation_write.has_tempo_gesture() {
        engine.automation_write.held_tempo = None;
    }
    let keep_sample = previous.tempo_written()
        || engine.automation_write.tempo_written()
        || previous.held_tempo.is_some() && engine.automation_write.tempo_touched();
    let keep_sound = keep_sample
        || previous
            .active
            .iter()
            .chain(&engine.automation_write.active)
            .any(|write| write.controller_value.is_some());
    if let Err(err) = engine.refresh_automation_view_at_clock(keep_sound, keep_sample) {
        engine.automation_write = previous;
        return Err(err);
    }
    Ok(())
}

fn begin(
    engine: &mut Engine,
    lane: Lane,
    latch: bool,
    controller_value: Option<f32>,
) -> Result<(), NotaResult> {
    if engine
        .automation_write
        .active
        .iter()
        .any(|entry| entry.lane == lane)
    {
        return Ok(());
    }
    let tempo = lane.target.kind == tempo::TARGET;
    // The software clock accepts transport commands immediately. Its public readback
    // intentionally trails those commands until the next callback.
    let stopped_tempo = tempo
        && if engine.runtime.has_output() {
            !engine.published_playing()
        } else {
            !engine.playing()
        };
    if tempo && engine.automation_write.recording && !stopped_tempo && !engine.runtime.has_output()
    {
        if engine.automation_write.tempo_touched() {
            return Ok(());
        }
        let manifest = engine.document().manifest();
        let before = TempoMap::from_manifest(manifest).map_err(|_| NotaResult::InvalidArg)?;
        let mut original = tempo::tempo_points(manifest)
            .and_then(Value::as_array)
            .cloned()
            .unwrap_or_default();
        sort(&mut original);
        let touch = TempoWrite {
            lane,
            latch,
            before,
            original,
            points: Vec::new(),
        };
        if engine.automation_write.overrides.contains(&lane) {
            return change_view(engine, |state| {
                state.overrides.retain(|&other| other != lane);
                state.tempo_write = Some(touch);
            });
        }
        engine.automation_write.tempo_write = Some(touch);
        return Ok(());
    }
    let bpm = tempo.then(|| engine.bpm());
    if !engine.automation_write.recording || stopped_tempo {
        let Some((owner, index)) = lane.resolve(engine) else {
            return Ok(());
        };
        if list(&owner.view(engine.document().manifest())["automation"][index]["points"]).is_empty()
            || engine.automation_write.overrides.contains(&lane)
        {
            return Ok(());
        }
        return change_view(engine, |state| {
            state.overrides.push(lane);
            if tempo {
                state.held_tempo = bpm;
            }
        });
    }
    let Some(before) = controller_value.or_else(|| lane.current(engine)) else {
        return Err(NotaResult::InvalidArg);
    };
    let owner = Owner::resolve(engine, lane.track).ok_or(NotaResult::InvalidArg)?;
    let existing = lane.resolve(engine).is_some();
    let before_take = TakeAutomation::capture(engine, lane);
    let in_take = crate::recording::remember_automation(engine, before_take);
    let record = engine.automation_write.active.is_empty() && !in_take;
    if !existing {
        let edit = |manifest: &mut Value| {
            list_mut(&mut owner.edit(manifest)["automation"])?.push(lane.manifest_row());
            Ok(())
        };
        if in_take {
            engine.edit_live_manifest(edit)?;
        } else {
            engine.edit_manifest(edit)?;
        }
    }
    let last_beat = engine.published_position();
    change_view(engine, |state| {
        state.overrides.retain(|&other| other != lane);
        state.active.push(Write {
            lane,
            last_beat,
            before,
            sampled: false,
            latch,
            controller_value,
        });
        if tempo {
            state.held_tempo = bpm;
        }
    })?;
    engine.checkpoint_automation_write(lane.track, record)
}

fn point(beat: f64, value: f32, curve: f64) -> Value {
    json!({"beat":beat, "value":value, "curve":curve})
}

fn beat_of(point: &Value) -> f64 {
    point["beat"].as_f64().unwrap_or_default()
}

fn value_of(point: &Value) -> f32 {
    point["value"].as_f64().unwrap_or_default() as f32
}

fn sort(points: &mut [Value]) {
    points.sort_by(|a, b| beat_of(a).total_cmp(&beat_of(b)));
}

fn render_value(points: &mut [Value], beat: f64, before: f32) -> (f32, f64) {
    let next = points.partition_point(|point| beat_of(point) <= beat);
    if next == 0 {
        return (points.first().map_or(before, value_of), 0.0);
    }
    if next == points.len() {
        return (value_of(&points[next - 1]), 0.0);
    }
    let left = &points[next - 1];
    let right = &points[next];
    let fraction = (beat - beat_of(left)) / (beat_of(right) - beat_of(left));
    let curve = left["curve"].as_f64().unwrap_or(0.0);
    let rate = -8.0 * curve;
    let shaped = if rate.abs() < 1e-6 {
        fraction
    } else {
        (rate * fraction).exp_m1() / rate.exp_m1()
    };
    let value = f64::from(value_of(left))
        + (f64::from(value_of(right)) - f64::from(value_of(left))) * shaped;
    points[next - 1]["curve"] = json!(curve * fraction);
    (value as f32, curve * (1.0 - fraction))
}

fn end(engine: &mut Engine, lane: Lane) -> Result<(), NotaResult> {
    if lane.target.kind == tempo::TARGET && engine.automation_write.tempo_touched() {
        return if engine
            .automation_write
            .tempo_write
            .as_ref()
            .is_some_and(|write| !write.latch)
        {
            finish_tempo(engine)
        } else {
            Ok(())
        };
    }
    let Some(index) = engine
        .automation_write
        .active
        .iter()
        .position(|entry| entry.lane == lane)
    else {
        return Ok(());
    };
    let write = engine.automation_write.active[index];
    if write.latch {
        return Ok(());
    }
    if !write.sampled
        && engine.automation_write.recording
        && engine.published_playing()
        && let Some((owner, index)) = lane.resolve(engine)
        && let Some(value) = lane.current(engine)
    {
        let beat = engine.published_position();
        engine.edit_automation_samples(|manifest| {
            let pts = list_mut(&mut owner.edit(manifest)["automation"][index]["points"])?;
            let (previous, after) = render_value(pts, beat, write.before);
            pts.push(point(beat, previous, 0.0));
            pts.push(point(beat, value, after));
            sort(pts);
            Ok(())
        })?;
    }
    change_view(engine, |state| {
        state.active.remove(index);
    })
}

pub(crate) fn finish(engine: &mut Engine) -> Result<(), NotaResult> {
    finish_tempo(engine)?;
    if engine.automation_write.active.is_empty() {
        return Ok(());
    }
    change_view(engine, |state| state.active.clear())
}

fn controller_lane(track: i32, controller: u8) -> Lane {
    Lane {
        track,
        target: Target {
            kind: 7,
            device: -1,
            parameter: i32::from(controller),
        },
        plugin_id: None,
    }
}

pub(crate) fn has_controller_lane(engine: &Engine, track: i32, controller: u8) -> bool {
    controller_lane(track, controller).resolve(engine).is_some()
}

pub(crate) fn move_controller(
    engine: &mut Engine,
    track: i32,
    controller: u8,
    value: f32,
) -> Result<(), NotaResult> {
    if !engine.automation_write.recording
        || !engine.published_playing()
        || engine
            .track_index(track)
            .and_then(|index| engine.track_info(index))
            .is_none_or(|info| info.armed == 0)
    {
        return Ok(());
    }
    let lane = controller_lane(track, controller);
    begin(engine, lane, true, Some(value))?;
    if let Some(write) = engine
        .automation_write
        .active
        .iter_mut()
        .find(|write| write.lane == lane)
    {
        write.controller_value = Some(value);
    }
    sample_matching(engine, Some(lane))
}

pub(crate) fn is_writing(engine: &Engine) -> bool {
    !engine.automation_write.active.is_empty()
}

pub(crate) fn sample(engine: &mut Engine) -> Result<(), NotaResult> {
    sample_matching(engine, None)
}

fn sample_matching(engine: &mut Engine, lane: Option<Lane>) -> Result<(), NotaResult> {
    if !engine.published_playing() || engine.automation_write.active.is_empty() {
        return Ok(());
    }
    let beat = engine.published_position();
    let updates = engine
        .automation_write
        .active
        .iter()
        .filter(|write| lane.is_none_or(|lane| write.lane == lane))
        .filter_map(|write| {
            let (owner, index) = write.lane.resolve(engine)?;
            let value = write
                .controller_value
                .or_else(|| write.lane.current(engine))?;
            Some((owner, index, value, write.last_beat, *write))
        })
        .collect::<Vec<_>>();
    engine.edit_automation_samples(|manifest| {
        for (owner, index, value, last, write) in updates {
            let pts = list_mut(&mut owner.edit(manifest)["automation"][index]["points"])?;
            if write.lane.target.kind == tempo::TARGET {
                tempo::write_sample(pts, beat, last, value, write.sampled);
                continue;
            }
            let (min, max) = (beat.min(last), beat.max(last));
            pts.retain(|point| {
                let at = beat_of(point);
                !(at > min && at <= max || write.controller_value.is_some() && at == beat)
            });
            pts.push(point(beat, value, 0.0));
            sort(pts);
        }
        Ok(())
    })?;
    for write in &mut engine.automation_write.active {
        if lane.is_none_or(|lane| write.lane == lane) {
            write.last_beat = beat;
            write.sampled = true;
        }
    }
    Ok(())
}

pub(crate) fn resume_tempo_override(engine: &mut Engine) -> Result<(), NotaResult> {
    if engine
        .automation_write
        .overrides
        .iter()
        .any(|lane| lane.target.kind == tempo::TARGET)
    {
        change_view(engine, |state| {
            state
                .overrides
                .retain(|lane| lane.target.kind != tempo::TARGET)
        })?;
    }
    Ok(())
}

pub(crate) fn set_recording(engine: &mut Engine, enabled: bool) -> Result<(), NotaResult> {
    if !enabled {
        finish(engine)?;
    }
    engine.automation_write.recording = enabled;
    Ok(())
}

#[unsafe(no_mangle)]
pub extern "C" fn nota_engine_set_automation_record(handle: *mut NotaEngine, record: i32) {
    access(handle, (), (), |engine| {
        let _ = set_recording(engine, record != 0);
    });
}

#[unsafe(no_mangle)]
pub extern "C" fn nota_engine_automation_record(handle: *const NotaEngine) -> i32 {
    access(handle, 0, 0, |engine| {
        i32::from(engine.automation_write.recording)
    })
}

unsafe fn touch_target(
    track: i32,
    kind: i32,
    device: i32,
    param: i32,
    id: *const c_char,
) -> Option<TouchTarget> {
    let id = if id.is_null() {
        ""
    } else {
        unsafe { CStr::from_ptr(id) }.to_str().ok()?
    };
    Some(TouchTarget {
        track,
        kind,
        device,
        parameter: if kind == 3 { -1 } else { param },
        parameter_id: if kind == 3 {
            id.to_owned()
        } else {
            String::new()
        },
    })
}

/// # Safety
/// A non-null parameter ID must point to a readable NUL-terminated UTF-8 string.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn nota_track_begin_automation_write(
    handle: *mut NotaEngine,
    track: i32,
    kind: i32,
    device: i32,
    param: i32,
    parameter_id: *const c_char,
    latch: i32,
) {
    let Some(touch) = (unsafe { touch_target(track, kind, device, param, parameter_id) }) else {
        return;
    };
    access(handle, (), (), |engine| {
        let lane = Lane::decode(engine, track, kind, device, param, &touch.parameter_id);
        if latch == 0
            && !engine
                .automation_write
                .touches
                .iter()
                .any(|(target, _)| *target == touch)
            && let Some(key) = touch.parameter_key(engine)
            && !engine.has_mix_target(key)
            && let Some(gesture) = engine.begin_mix(std::iter::once(key))
        {
            engine.automation_write.touches.push((touch, gesture));
        }
        if let Some(lane) = lane {
            let _ = begin(engine, lane, latch != 0, None);
        }
    });
}

/// # Safety
/// A non-null parameter ID must point to a readable NUL-terminated UTF-8 string.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn nota_track_end_automation_write(
    handle: *mut NotaEngine,
    track: i32,
    kind: i32,
    device: i32,
    param: i32,
    parameter_id: *const c_char,
) {
    let Some(touch) = (unsafe { touch_target(track, kind, device, param, parameter_id) }) else {
        return;
    };
    access(handle, (), (), |engine| {
        if let Some(lane) = Lane::decode(engine, track, kind, device, param, &touch.parameter_id) {
            let _ = end(engine, lane);
        }
        if let Some(index) = engine
            .automation_write
            .touches
            .iter()
            .position(|(target, _)| *target == touch)
        {
            let (_, gesture) = engine.automation_write.touches.remove(index);
            engine.end_mix(gesture);
        }
    });
}

fn overrides(engine: &Engine) -> impl Iterator<Item = (i32, usize)> + '_ {
    engine
        .automation_write
        .overrides
        .iter()
        .filter_map(|lane| lane.resolve(engine).map(|(_, index)| (lane.track, index)))
}

#[unsafe(no_mangle)]
pub extern "C" fn nota_engine_reenable_automation(handle: *mut NotaEngine) {
    access(handle, (), (), |engine| {
        if !engine.automation_write.overrides.is_empty() {
            let _ = change_view(engine, |state| state.overrides.clear());
        }
    });
}

#[unsafe(no_mangle)]
pub extern "C" fn nota_engine_automation_overridden(handle: *const NotaEngine) -> i32 {
    access(handle, 0, 0, |engine| {
        i32::from(overrides(engine).next().is_some())
    })
}

#[unsafe(no_mangle)]
pub extern "C" fn nota_engine_automation_override_count(handle: *const NotaEngine) -> i32 {
    access(handle, 0, 0, |engine| overrides(engine).count() as i32)
}

/// # Safety
/// Each non-null output must point to one writable, aligned C integer.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn nota_engine_automation_override_at(
    handle: *const NotaEngine,
    index: i32,
    track: *mut i32,
    lane: *mut i32,
) -> i32 {
    if !aligned_or_null(track) || !aligned_or_null(lane) || index < 0 {
        return 0;
    }
    access(handle, 0, 0, |engine| {
        let Some((track_id, lane_index)) = overrides(engine).nth(index as usize) else {
            return 0;
        };
        if !track.is_null() {
            unsafe { track.write(track_id) };
        }
        if !lane.is_null() {
            unsafe { lane.write(lane_index as i32) };
        }
        1
    })
}

#[unsafe(no_mangle)]
pub extern "C" fn nota_track_reenable_automation_lane(
    handle: *mut NotaEngine,
    track: i32,
    lane: i32,
) -> i32 {
    access(handle, 0, 0, |engine| {
        let wanted = engine.automation_write.overrides.iter().position(|entry| {
            entry.track == track
                && entry
                    .resolve(engine)
                    .is_some_and(|(_, index)| index == lane as usize)
        });
        let Some(index) = wanted else {
            return 0;
        };
        i32::from(
            change_view(engine, |state| {
                state.overrides.remove(index);
            })
            .is_ok(),
        )
    })
}
