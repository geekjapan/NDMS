// SPDX-License-Identifier: AGPL-3.0-only
// Session snapshot conventions adapted from Nota DAW Team and contributors (2026).

use ndms_session::{SessionError, session_scenes};
use serde_json::{Value, json};

use super::{Arrangement, ClipTrack, EditResult, items};
use crate::wire::{Edit, session_landing_rule, session_take_length};

const UNAVAILABLE: &str = "Session settings exceed the script snapshot limit or are malformed";
pub(super) const MAX_SETTING_ROWS: usize = 1024;
#[cfg(feature = "worker")]
const MAX_EXPORTED_SCENES: usize = 1024;

pub(super) fn capture_settings(manifest: &Value, budget: &mut usize) -> Option<Value> {
    let settings = &manifest["session"];
    let transport = &manifest["transport"];
    let mut project = json!({
        "session": fields(settings, &["launchQuant", "follow", "recordLength"])?,
        "transport": fields(transport, &["timeSigNumerator", "timeSigDenominator"])?,
    });
    project["session"]["scenes"] = capture_rows(
        settings,
        "scenes",
        &[
            "index",
            "name",
            "color",
            "tempo",
            "sigNum",
            "sigDen",
            "follow",
            "followBeats",
        ],
        budget,
    )?;
    project["transport"]["meterMarkers"] = capture_rows(
        transport,
        "meterMarkers",
        &["bar", "numerator", "denominator"],
        budget,
    )?;
    Some(project)
}

const SLOT_FIELDS: &[&str] = &[
    "loop",
    "scene",
    "lengthBeats",
    "name",
    "color",
    "launchMode",
    "quant",
    "legato",
    "velocityAmount",
    "followA",
    "followB",
    "chanceA",
    "chanceB",
    "followBeats",
    "jumpScene",
    "followBypass",
];

pub(super) fn capture_arrangement_slot(clip: &Value, is_midi: bool) -> Option<Value> {
    // Use the name already captured in Clip, never a truncated label.
    if !clip["name"].is_null() && clip["name"].as_str()?.chars().nth(256).is_some() {
        return None;
    }
    if is_midi {
        fields(clip, &SLOT_FIELDS[4..])
    } else {
        Some(json!({}))
    }
}

pub(super) fn capture_track(track: &Value, budget: &mut usize) -> Option<Value> {
    let mut result = json!({});
    for (key, keys) in [
        ("sessionSlots", SLOT_FIELDS),
        ("sessionNoStop", &[][..]),
        ("sessionTakeLengths", &["scene", "mode", "bars", "beats"]),
        (
            "sessionLandingRules",
            &["scene", "action", "targetScene", "quantBeats", "quant"],
        ),
    ] {
        result[key] = capture_rows(track, key, keys, budget)?;
    }
    Some(result)
}

fn project_setting_budget(project: &Value) -> Option<usize> {
    MAX_SETTING_ROWS.checked_sub(
        items(&project["session"]["scenes"]).len()
            + items(&project["transport"]["meterMarkers"]).len(),
    )
}

fn track_setting_rows(track: &Value) -> usize {
    track
        .as_object()
        .into_iter()
        .flat_map(|fields| fields.values())
        .map(|rows| items(rows).len())
        .sum()
}

fn capture_rows(node: &Value, key: &str, keys: &[&str], budget: &mut usize) -> Option<Value> {
    let raw = &node[key];
    if raw.is_null() {
        return Some(json!([]));
    }
    let raw = raw.as_array()?;
    *budget = budget.checked_sub(raw.len())?;
    raw.iter()
        .map(|row| {
            if keys.is_empty() {
                return row.as_u64().map(Value::from);
            }
            let source = row.as_object()?;
            let mut projected = fields(row, keys)?;
            if matches!(key, "sessionTakeLengths" | "sessionLandingRules")
                && source.keys().any(|key| !keys.contains(&key.as_str()))
            {
                // Clearing a rule keeps its row when it contains extension data.
                projected["_hasExtensions"] = json!(true);
            }
            Some(projected)
        })
        .collect::<Option<Vec<_>>>()
        .map(Value::Array)
}

fn fields(source: &Value, keys: &[&str]) -> Option<Value> {
    let mut selected = serde_json::Map::new();
    for &key in keys {
        let Some(value) = source.get(key).filter(|value| !value.is_null()) else {
            continue;
        };
        match value {
            Value::Bool(_) | Value::Number(_) => {}
            Value::String(name) if key == "name" && name.len() <= 1024 => {}
            _ => return None,
        }
        selected.insert(key.into(), value.clone());
    }
    Some(Value::Object(selected))
}

fn scene_id(raw: &Value) -> Option<usize> {
    usize::try_from(raw.as_u64()?).ok()
}

fn slot_at(track: &Value, scene: usize) -> Option<usize> {
    items(&track["sessionSlots"])
        .iter()
        .position(|slot| scene_id(&slot["scene"]).unwrap_or(0) == scene)
}

fn layout_error(error: SessionError) -> &'static str {
    if let SessionError::InvalidEdit(reason) = error {
        return reason;
    }
    UNAVAILABLE
}

impl ClipTrack {
    pub(super) fn insert_launcher_slot(
        &mut self,
        scene: usize,
        mut slot: Value,
    ) -> Result<(), &'static str> {
        if let Some(track) = self.launcher.as_mut() {
            slot["scene"] = json!(scene);
            track["sessionSlots"]
                .as_array_mut()
                .ok_or(UNAVAILABLE)?
                .push(slot);
            session_scenes::set_stop_button(track, scene, true).map_err(layout_error)?;
        }
        Ok(())
    }

    pub(super) fn launcher_slot_mut(&mut self, scene: usize) -> Option<&mut Value> {
        let track = self.launcher.as_mut()?;
        let index = slot_at(track, scene)?;
        Some(&mut track["sessionSlots"][index])
    }

    fn remove_launcher_slot(&mut self, scene: usize) -> Result<(), &'static str> {
        if let Some(track) = self.launcher.as_mut() {
            let index = slot_at(track, scene).ok_or(UNAVAILABLE)?;
            track["sessionSlots"]
                .as_array_mut()
                .ok_or(UNAVAILABLE)?
                .remove(index);
            session_scenes::set_stop_button(track, scene, true).map_err(layout_error)?;
        }
        Ok(())
    }
}

impl Arrangement {
    pub(super) fn stage_launcher_settings(&mut self, edit: &Edit) -> Result<(), &'static str> {
        match edit {
            Edit::SetScene(edit) => {
                self.validate_scene(edit.scene)?;
                if let Some(project) = self.launcher.as_mut() {
                    session_scenes::set_scene(
                        &mut project["session"],
                        edit.scene,
                        &edit.settings().map_err(|_| "invalid scene settings")?,
                    )
                    .map_err(layout_error)?;
                }
            }
            Edit::SetLaunchQuant { beats } | Edit::SetSessionRecordLength { beats } => {
                if *beats > super::MAX_BEAT {
                    return Err("session beat value is outside the supported range");
                }
                if let Some(project) = self.launcher.as_mut() {
                    let key = if matches!(edit, Edit::SetLaunchQuant { .. }) {
                        "launchQuant"
                    } else {
                        "recordLength"
                    };
                    project["session"][key] = json!(beats.max(0.));
                }
            }
            Edit::SetSessionFollow { on } => {
                if let Some(project) = self.launcher.as_mut() {
                    project["session"]["follow"] = json!(on);
                }
            }
            Edit::SetTimeSignature {
                numerator,
                denominator,
            } => {
                if let Some(project) = self.launcher.as_mut() {
                    let meter = &mut project["transport"];
                    meter["timeSigNumerator"] = json!(numerator);
                    meter["timeSigDenominator"] = json!(denominator);
                }
            }
            Edit::SetSessionSlotStopButton {
                track_id,
                scene,
                on,
            } => {
                let track = self.launcher_track_settings(*track_id, *scene, true)?;
                if let Some(track) = track {
                    session_scenes::set_stop_button(track, *scene, *on).map_err(layout_error)?;
                }
            }
            Edit::SetSessionSlotTakeLength {
                track_id,
                scene,
                mode,
                bars,
                beats,
            } => {
                let length =
                    session_take_length(mode, *bars, *beats).map_err(|_| "invalid take length")?;
                let track = self.launcher_track_settings(*track_id, *scene, true)?;
                if let Some(track) = track {
                    session_scenes::set_take_length(track, *scene, length).map_err(layout_error)?;
                }
            }
            Edit::SetSessionSlotLandingRule {
                track_id,
                scene,
                action,
                target_scene,
                quant_beats,
            } => {
                let rule = session_landing_rule(action, *target_scene, *quant_beats)
                    .map_err(|_| "invalid landing rule")?;
                let count = self.scene_count.unwrap_or(0);
                let track = self.launcher_track_settings(*track_id, *scene, false)?;
                if let Some(track) = track {
                    session_scenes::set_landing_rule(track, count, *scene, rule)
                        .map_err(layout_error)?;
                }
            }
            _ => {}
        }
        Ok(())
    }

    fn launcher_track_settings(
        &mut self,
        track_id: u32,
        scene: usize,
        vacant: bool,
    ) -> Result<Option<&mut Value>, &'static str> {
        self.validate_scene(scene)?;
        let track = self
            .tracks
            .get_mut(&track_id)
            .filter(|track| track.launchable)
            .ok_or("Session slots require an audio or instrument track")?;
        if vacant {
            let occupied = match &track.launcher {
                Some(settings) => slot_at(settings, scene).is_some(),
                None => track
                    .slots
                    .as_ref()
                    .is_some_and(|slots| slots.contains_key(&scene)),
            };
            if occupied {
                return Err("destination session slot is occupied");
            }
        }
        Ok(track.launcher.as_mut())
    }

    pub(super) fn clear_slot(
        &mut self,
        track_id: u32,
        scene: usize,
    ) -> Result<EditResult, &'static str> {
        self.validate_scene(scene)?;
        let track = self
            .tracks
            .get_mut(&track_id)
            .filter(|track| track.launchable)
            .ok_or("Session slots require an audio or instrument track")?;
        let metadata = track.launcher.as_ref().ok_or(UNAVAILABLE)?;
        if slot_at(metadata, scene).is_none() {
            return Ok(EditResult::Unchanged(json!(false)));
        }
        if !self.slots_need_refresh
            && let Some(slots) = track.slots.as_mut()
        {
            slots.remove(&scene);
        }
        track.remove_launcher_slot(scene)?;
        self.forget_active_slot(track_id, scene);
        Ok(EditResult::Value(json!(true)))
    }

    pub(super) fn copy_slot(
        &mut self,
        source: (u32, usize),
        destination: (u32, usize),
        move_slot: bool,
    ) -> Result<EditResult, &'static str> {
        let (src_track, src_scene) = source;
        let (dst_track, dst_scene) = destination;
        self.validate_scene(src_scene)?;
        self.validate_scene(dst_scene)?;
        let src = self
            .tracks
            .get(&src_track)
            .filter(|track| track.launchable)
            .ok_or("Session slots require an audio or instrument track")?;
        let src_row = src.launcher.as_ref().ok_or(UNAVAILABLE)?;
        let src_index = slot_at(src_row, src_scene).ok_or("session slot is empty")?;
        if source == destination {
            return Ok(EditResult::Unchanged(json!(true)));
        }
        let dst = self
            .tracks
            .get(&dst_track)
            .filter(|track| track.launchable)
            .ok_or("Session slots require an audio or instrument track")?;
        if src.instrument != dst.instrument {
            return Err("session clip kind does not match the track");
        }
        let replaces = slot_at(dst.launcher.as_ref().ok_or(UNAVAILABLE)?, dst_scene).is_some();
        let metadata = src_row["sessionSlots"][src_index].clone();
        let clip = src.slots.as_ref().and_then(|slots| slots.get(&src_scene));
        let clip = if self.slots_need_refresh {
            None
        } else {
            clip.cloned()
        };
        let dst = self.tracks.get_mut(&dst_track).unwrap();
        if !self.slots_need_refresh
            && let Some(slots) = dst.slots.as_mut()
        {
            if let Some(clip) = clip {
                slots.insert(dst_scene, clip);
            } else {
                // The copied row is present, but its content could not be captured.
                dst.slots = None;
            }
        }
        if replaces {
            dst.remove_launcher_slot(dst_scene)?;
        }
        dst.insert_launcher_slot(dst_scene, metadata)?;
        if move_slot {
            let src = self.tracks.get_mut(&src_track).unwrap();
            if !self.slots_need_refresh
                && let Some(slots) = src.slots.as_mut()
            {
                slots.remove(&src_scene);
            }
            src.remove_launcher_slot(src_scene)?;
            self.forget_active_slot(src_track, src_scene);
        }
        Ok(EditResult::Value(json!(true)))
    }

    fn forget_active_slot(&mut self, track: u32, scene: usize) {
        if let Some(active) = &mut self.active_slots
            && active.get(&track) == Some(&scene)
        {
            active.remove(&track);
        }
    }

    pub(super) fn remap_launcher(
        &mut self,
        edit: session_scenes::SceneEdit,
        count: usize,
        capture: Option<&(usize, std::collections::BTreeMap<u32, usize>)>,
    ) -> Result<(), &'static str> {
        let mut setting_budget = MAX_SETTING_ROWS;
        if let Some(project) = self.launcher.as_mut() {
            session_scenes::remap_scene_settings(&mut project["session"], edit, count)
                .map_err(layout_error)?;
            if let Some(remaining) = project_setting_budget(project) {
                setting_budget = remaining;
            } else {
                self.launcher = None;
                setting_budget = 0;
            }
        }
        let mut tracks = self
            .tracks
            .iter_mut()
            .filter(|(_, track)| track.launchable)
            .collect::<Vec<_>>();
        tracks.sort_unstable_by_key(|(_, track)| track.order);
        for (id, track) in tracks {
            let captured =
                capture.and_then(|(at, active)| active.get(id).map(|scene| (*scene, *at)));
            if let Some((scene, _)) = captured
                && track
                    .launcher
                    .as_ref()
                    .and_then(|row| slot_at(row, scene))
                    .is_none()
            {
                return Err("the active Session slot is unavailable");
            }
            if let Some(settings) = track.launcher.as_mut() {
                let duplicate = captured.or_else(|| edit.duplicate());
                session_scenes::remap_track_scenes(settings, edit, count, duplicate)
                    .map_err(layout_error)?;
                let rows = track_setting_rows(settings);
                if let Some(remaining) = setting_budget.checked_sub(rows) {
                    setting_budget = remaining;
                } else {
                    track.launcher = None;
                }
            }
        }
        Ok(())
    }
}

/// What playback does with a Session slot (Nota.Mcp/Tools/SessionTools.cs 79-99).
#[derive(Clone, Copy, Debug, Eq, PartialEq, serde::Deserialize, serde::Serialize)]
pub enum SessionSlotState {
    Queued,
    Playing,
    Recording,
    RecordPending,
}

impl SessionSlotState {
    /// The words of Nota.Mcp/Tools/SessionTools.cs.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Queued => "queued",
            Self::Playing => "playing",
            Self::Recording => "recording",
            Self::RecordPending => "record pending",
        }
    }
}

/// One active Session slot at the start of a script run.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct SessionSlotView {
    pub track: ndms_session::TrackId,
    pub scene: usize,
    pub state: SessionSlotState,
    pub position_beats: f64,
}

/// Playback state of Session slots at one project revision.
#[derive(Clone, Debug, PartialEq)]
pub struct SessionRuntimeView {
    pub stamp: ndms_session::Stamp,
    pub position_beats: f64,
    pub active_slots: Vec<SessionSlotView>,
}

impl SessionRuntimeView {
    pub fn validate(&self) -> bool {
        let mut slots = std::collections::HashSet::new();
        self.position_beats.is_finite()
            && self.position_beats >= 0.0
            && self.active_slots.iter().all(|slot| {
                slot.position_beats.is_finite()
                    && slot.position_beats >= 0.0
                    && slots.insert((slot.track, slot.scene))
            })
    }
}

/// A slot that plays, waits or records (Nota.Mcp/Tools/SessionTools.cs 79-99).
#[derive(Clone, Copy, serde::Deserialize, serde::Serialize)]
pub(crate) struct SlotState {
    pub(crate) track: u32,
    pub(crate) scene: usize,
    pub(crate) state: SessionSlotState,
    pub(crate) beats: f64,
}

#[cfg(feature = "worker")]
impl Arrangement {
    pub(crate) fn session_snapshot(&self) -> Result<Value, &'static str> {
        let project = self.launcher.as_ref().ok_or(UNAVAILABLE)?;
        let mut setting_budget = project_setting_budget(project).ok_or(UNAVAILABLE)?;
        let settings = &project["session"];
        let count = self
            .scene_count
            .filter(|count| *count <= MAX_EXPORTED_SCENES)
            .ok_or(UNAVAILABLE)?;
        let mut scenes = (0..count)
            .map(|index| snapshot::scene(index, &Value::Null))
            .collect::<Vec<_>>();
        for row in items(&settings["scenes"]) {
            let index = scene_id(&row["index"]).unwrap_or(0);
            if let Some(scene) = scenes.get_mut(index) {
                *scene = snapshot::scene(index, row);
            }
        }
        let mut tracks = self
            .tracks
            .iter()
            .filter(|(_, track)| track.launchable)
            .collect::<Vec<_>>();
        tracks.sort_unstable_by_key(|(_, track)| track.order);
        let mut filled = Vec::new();
        let mut no_stop = Vec::new();
        let mut prepared = Vec::new();
        let mut landings = Vec::new();
        let states = self
            .slot_states
            .iter()
            .filter(|slot| slot.scene < count)
            .map(|slot| ((slot.track, slot.scene), slot.state))
            .collect::<std::collections::BTreeMap<_, _>>();
        let playing = tracks
            .iter()
            .filter_map(|(id, _)| {
                self.slot_states.iter().find(|slot| {
                    slot.track == **id
                        && slot.scene < count
                        && slot.state == SessionSlotState::Playing
                })
            })
            .map(|slot| {
                json!({"trackId":slot.track,"playingScene":slot.scene,
                    "positionBeats":(slot.beats*1000.0).round_ties_even()/1000.0})
            })
            .collect::<Vec<_>>();
        for (&id, track) in tracks {
            let track = track.launcher.as_ref().ok_or(UNAVAILABLE)?;
            setting_budget = setting_budget
                .checked_sub(track_setting_rows(track))
                .ok_or(UNAVAILABLE)?;
            let mut rows = items(&track["sessionSlots"])
                .iter()
                .map(|slot| (scene_id(&slot["scene"]).unwrap_or(0), slot))
                .filter(|(scene, _)| *scene < count)
                .collect::<std::collections::BTreeMap<_, _>>();
            for (&(_, scene), state) in states.range((id, 0)..(id, count)) {
                // A take has no clip until it ends.
                if matches!(
                    state,
                    SessionSlotState::Recording | SessionSlotState::RecordPending
                ) {
                    rows.entry(scene).or_insert(&Value::Null);
                }
            }
            for (&scene, slot) in &rows {
                let state = states.get(&(id, scene)).copied();
                filled.push(snapshot::slot(id, scene, slot, state));
            }
            for scene in items(&track["sessionNoStop"]).iter().filter_map(scene_id) {
                if scene < count && !rows.contains_key(&scene) {
                    no_stop.push(json!({"trackId":id,"scene":scene}));
                }
            }
            for take in items(&track["sessionTakeLengths"]) {
                let scene = scene_id(&take["scene"]).unwrap_or(0);
                if scene >= count || rows.contains_key(&scene) {
                    continue;
                }
                let bars = take["bars"].as_u64().unwrap_or(0);
                let beats = take["beats"].as_u64().unwrap_or(0);
                let (mode, resolved) = match take["mode"].as_u64() {
                    Some(1) => ("open", 0.0),
                    Some(2) => (
                        "fixed",
                        session_scenes::fixed_take_beats(project, bars as f64, beats as f64),
                    ),
                    _ => continue,
                };
                prepared.push(json!({"trackId":id,"scene":scene,"mode":mode,"bars":bars,
                    "beats":beats,"resolvedBeats":resolved}));
            }
            for landing in items(&track["sessionLandingRules"]) {
                let scene = scene_id(&landing["scene"]).unwrap_or(0);
                if scene >= count {
                    continue;
                }
                let action = match landing["action"].as_u64() {
                    Some(1) => "next_scene",
                    Some(2) => "scene",
                    _ => continue,
                };
                landings.push(json!({"trackId":id,"scene":scene,"action":action,
                    "targetScene":landing["targetScene"].as_u64().unwrap_or(0),
                    "quantBeats":snapshot::number(&landing["quantBeats"],-1.)}));
            }
        }
        Ok(
            json!({"sceneCount":count,"launchQuantBeats":snapshot::number(&settings["launchQuant"],4.),
            "followActions":settings["follow"].as_bool().unwrap_or(true),
            "recordLengthBeats":snapshot::number(&settings["recordLength"],0.),
            "scenes":scenes,"filledSlots":filled,"playing":playing,"noStopButton":no_stop,
            "preparedSlots":prepared,"landingRules":landings}),
        )
    }
}

#[cfg(feature = "worker")]
mod snapshot {
    use serde_json::{Value, json};

    const MODES: [&str; 4] = ["trigger", "gate", "toggle", "repeat"];
    const FOLLOW: [&str; 10] = [
        "none", "stop", "again", "previous", "next", "first", "last", "any", "other", "jump",
    ];

    pub(super) fn number(value: &Value, default: f64) -> f64 {
        value.as_f64().unwrap_or(default)
    }

    fn mode<const N: usize>(value: &Value, names: [&'static str; N]) -> &'static str {
        names[super::scene_id(value).unwrap_or(0).min(N - 1)]
    }

    pub(super) fn scene(index: usize, row: &Value) -> Value {
        let signature = row["sigNum"]
            .as_u64()
            .filter(|number| *number > 0)
            .zip(row["sigDen"].as_u64().filter(|number| *number > 0))
            .map(|(num, den)| format!("{num}/{den}"));
        json!({"index":index,"name":row["name"].as_str().unwrap_or_default(),
            "color":row["color"].as_i64().unwrap_or(-1),
            "tempo":row["tempo"].as_f64().filter(|tempo| *tempo>0.0),"signature":signature,
            "followNextAfterBeats":(row["follow"]==true).then(|| number(&row["followBeats"],32.))})
    }

    pub(super) fn slot(
        track_id: u32,
        scene: usize,
        row: &Value,
        state: Option<super::SessionSlotState>,
    ) -> Value {
        let state = state.map_or("filled", super::SessionSlotState::as_str);
        json!({"trackId":track_id,"scene":scene,"state":state,"lengthBeats":number(&row["lengthBeats"],4.),
            "name":row["name"].as_str().unwrap_or_default(),"color":row["color"].as_i64().unwrap_or(-1),
            "launchMode":mode(&row["launchMode"],MODES),"quantBeats":row["quant"].as_f64().filter(|q| *q>=0.),
            "legato":row["legato"]==true,"loop":row["loop"].as_bool().unwrap_or(true),
            "velocityAmount":number(&row["velocityAmount"],0.),"followBeats":number(&row["followBeats"],0.),
            "jumpScene":row["jumpScene"].as_u64().unwrap_or(0),"followBypass":row["followBypass"]==true,
            "a":{"action":mode(&row["followA"],FOLLOW),"chance":row["chanceA"].as_u64().unwrap_or(100)},
            "b":{"action":mode(&row["followB"],FOLLOW),"chance":row["chanceB"].as_u64().unwrap_or(0)}})
    }
}

#[test]
fn capture_launcher_metadata_excludes_audio_references_and_notes() {
    let track = json!({"sessionSlots":[{"scene":0,"name":"Synthetic","lengthBeats":4,
        "audio":{"sample":"fixtures/private-reference.wav"},
        "notes":[{"pitch":60}],"unrecognized":{"future":true}}]});
    let mut budget = MAX_SETTING_ROWS;
    assert_eq!(
        capture_track(&track, &mut budget),
        Some(
            json!({"sessionSlots":[{"scene":0,"name":"Synthetic","lengthBeats":4}],
            "sessionNoStop":[],"sessionTakeLengths":[],"sessionLandingRules":[]})
        )
    );
}
