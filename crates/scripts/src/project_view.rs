// SPDX-License-Identifier: AGPL-3.0-only
// Track and transport tool conventions adapted from Nota DAW Team and contributors (2026).

use ndms_session::{BuiltinDeviceEdit, DeviceId, DeviceKind, ProjectSession, TrackId, TrackKind};
use serde::{Deserialize, Serialize};

use crate::{ScriptError, ScriptSessionSelection, ScriptTransport};
use serde_json::Value;

use crate::effect_rack::InsertRack;
use crate::wire::DeviceAddress;
#[cfg(feature = "worker")]
use crate::wire::{Edit, loop_range};

pub(crate) const RETURN_BUSES: usize = 4;
pub(crate) const RETURN_TRACK_TYPE: u64 = 2;
pub(crate) const MAX_DEVICES: usize = 1024;
pub(crate) const MAX_DEVICE_PARAMETERS: usize = 8192;

#[derive(Clone, Default, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct ProjectView {
    pub tracks: Vec<Track>,
    pub(crate) midi_roles: crate::midi_roles::MidiRoles,
    pub(crate) sidechains: crate::sidechains::Sidechains,
    #[serde(default, skip_serializing_if = "crate::links::Links::is_empty")]
    pub(crate) links: crate::links::Links,
    pub transport: Transport,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) session_selection: Option<ScriptSessionSelection>,
    pub tempo_automated: bool,
    pub key: Option<ndms_project::ProjectKey>,
    pub master_devices: DeviceChain,
    // Master effects have positional IDs. Regrouping can move an identical effect into that slot.
    #[serde(skip)]
    pub(crate) master_layout_changed: bool,
    pub racks: std::collections::BTreeMap<u32, crate::rack::RackKind>,
    pub rack_chains: std::collections::BTreeMap<u32, crate::rack::RackChains>,
    pub rack_layouts: std::collections::BTreeMap<u32, ndms_session::rack_layout::RackLayout>,
    pub(crate) instrument_restorations:
        std::collections::BTreeMap<u32, crate::rack_grouping::Restoration>,
    pub rhythms: std::collections::BTreeMap<u32, crate::rhythm::RhythmTrack>,
    pub mosaics: std::collections::BTreeMap<u32, String>,
    #[serde(default, skip_serializing_if = "std::collections::BTreeMap::is_empty")]
    pub sample_infos: std::collections::BTreeMap<u32, crate::sample_info::SampleSnapshot>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) shared_versions: Option<String>,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub(crate) can_annotate_versions: bool,
    /// Only generated patch actions need native rejection lines mapped back to boxes.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub(crate) patch_diagnostics: bool,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub(crate) can_copy_versions: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) draft_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) history_actions: Option<Vec<crate::HistoryAction>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) playback_epoch: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) recorder_epoch: Option<u64>,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub(crate) recorder_only: bool,
    #[serde(default)]
    pub(crate) queued_launches: crate::playback::QueuedLaunches,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) midi_controller: Option<crate::controller::ControlOffer>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) theme_actions: Option<crate::theme::ActionOffer>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub(crate) host_tools: Vec<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub(crate) host_replies: Vec<crate::host_tools::Receipt>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) shared_appearance: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) shared_live: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) shared_samples: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) shared_sources: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) sample_import: Option<crate::sample_info::import::Descriptor>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) mosaic_import: Option<crate::mosaic::import::Descriptor>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) multisample: Option<String>,
    pub twins: std::collections::BTreeMap<u32, crate::twin::TwinTrack>,
    pub factory_drum_kits: Vec<ndms_session::FactoryKitRow>,
    pub(crate) automation: crate::automation::AutomationView,
    #[serde(skip)]
    pub(crate) instrument_copy_bytes: usize,
    pub(crate) tempo_override_requested: bool,
    pub(crate) initial_tempo_curve: bool,
}

#[derive(Clone, Deserialize, Serialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub(crate) struct Track {
    pub id: u32,
    pub(crate) name: String,
    color_index: i32,
    volume: f64,
    pan: f64,
    muted: bool,
    soloed: bool,
    mute_before_solo: bool,
    #[serde(rename = "type")]
    pub(crate) kind: String,
    pub group_id: i64,
    pub piano_fold: bool,
    pub edit_link: bool,
    pub inputs: crate::track_inputs::TrackInputs,
    pub(crate) external_midi: crate::midi_routes::ExternalMidi,
    pub(crate) midi_sources: Option<Vec<u32>>,
    pub(crate) instrument_kind: i32,
    pub(crate) instrument_off: bool,
    pub(crate) can_audition_rhythm: bool,
    pub(crate) editable_instrument: bool,
    pub(crate) parameter_instrument: Option<Device>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) hosted_instrument: Option<DeviceId>,
    pub(crate) groupable_instrument: bool,
    pub(crate) midi_effects: DeviceChain,
    pub(crate) audio_devices: DeviceChain,
    pub(crate) return_index: Option<usize>,
    pub sends: [f64; RETURN_BUSES],
}

#[cfg(feature = "worker")]
#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct OverviewTrack<'a> {
    id: u32,
    name: &'a str,
    color_index: i32,
    volume: f64,
    pan: f64,
    muted: bool,
    soloed: bool,
    #[serde(rename = "type")]
    kind: &'a str,
    group_id: i64,
    instrument_kind: i32,
    instrument_off: bool,
    devices: OverviewList,
    midi_fx: OverviewList,
    clips: OverviewList,
}

#[cfg(feature = "worker")]
type OverviewList = (Option<String>, Option<&'static str>);

#[cfg(feature = "worker")]
fn overview_list(items: Result<impl Serialize, &'static str>) -> serde_json::Result<OverviewList> {
    match items {
        Ok(items) => Ok((Some(serde_json::to_string(&items)?), None)),
        Err(reason) => Ok((None, Some(reason))),
    }
}

impl Track {
    #[cfg(feature = "worker")]
    pub(crate) fn overview(
        &self,
        arrangement: &crate::arrangement::Arrangement,
    ) -> serde_json::Result<OverviewTrack<'_>> {
        Ok(OverviewTrack {
            id: self.id,
            name: &self.name,
            color_index: self.color_index,
            volume: self.volume,
            pan: self.pan,
            muted: self.muted,
            soloed: self.soloed,
            kind: &self.kind,
            group_id: self.group_id,
            instrument_kind: self.instrument_kind,
            instrument_off: self.instrument_off,
            devices: overview_list(self.audio_devices.list(false))?,
            midi_fx: overview_list(self.midi_effects.list(true))?,
            clips: overview_list(arrangement.clips(self.id))?,
        })
    }

    pub(crate) fn new(id: u32, track: &Value, track_at: impl FnOnce(usize) -> Option<u32>) -> Self {
        let instrument = (track["type"].as_u64() == Some(1)).then(|| &track["instrument"]);
        Self {
            id,
            name: track["name"]
                .as_str()
                .unwrap_or_default()
                .chars()
                .take(256)
                .collect(),
            color_index: track["colorIndex"]
                .as_i64()
                .and_then(|value| i32::try_from(value).ok())
                .unwrap_or(-1),
            volume: track["volume"].as_f64().unwrap_or(1.),
            pan: track["pan"].as_f64().unwrap_or(0.),
            muted: track["mute"].as_bool().unwrap_or(false),
            soloed: track["solo"].as_bool().unwrap_or(false),
            mute_before_solo: track["muteBeforeSolo"].as_bool().unwrap_or(false),
            kind: match track["type"].as_u64() {
                Some(0) => "audio",
                Some(1) => "instrument",
                Some(RETURN_TRACK_TYPE) => "return",
                Some(3) => "group",
                _ => "unknown",
            }
            .into(),
            group_id: -1,
            piano_fold: track["pianoFold"] == true,
            edit_link: track["type"] == 3 && track["editLink"] == true,
            inputs: crate::track_inputs::TrackInputs::capture(track, track_at),
            external_midi: crate::midi_routes::ExternalMidi::capture(
                &track["instrument"]["externalMidi"],
            ),
            midi_sources: Some(Vec::new()),
            instrument_kind: instrument
                .and_then(|instrument| instrument["kind"].as_i64())
                .and_then(|value| i32::try_from(value).ok())
                .unwrap_or(-1),
            can_audition_rhythm: ndms_session::can_audition_rhythm(track),
            instrument_off: instrument
                .and_then(|instrument| instrument["bypassed"].as_bool())
                .unwrap_or(false),
            editable_instrument: instrument.is_some_and(|node| {
                node["pluginId"].is_null()
                    && (node.is_object() || node.is_null())
                    && node["kind"]
                        .as_i64()
                        .map_or(node["kind"].is_null(), |kind| {
                            u32::try_from(kind)
                                .is_ok_and(ndms_session::DeviceKind::supports_builtin_instrument)
                        })
            }),
            parameter_instrument: None,
            hosted_instrument: None,
            groupable_instrument: instrument.is_some_and(|node| {
                node.is_object() && ndms_session::rack_layout::can_group_instrument(node)
            }),
            midi_effects: DeviceChain::default(),
            audio_devices: DeviceChain::default(),
            return_index: track["returnIndex"]
                .as_u64()
                .and_then(|value| usize::try_from(value).ok()),
            sends: std::array::from_fn(|bus| track["sends"][bus].as_f64().unwrap_or(0.)),
        }
    }

    pub(crate) fn is_builtin_twin(&self) -> bool {
        self.editable_instrument && self.instrument_kind == 18
    }

    pub(crate) fn copy_twin_part_parameters(
        &mut self,
        operation: ndms_session::twin::TwinCopy,
    ) -> bool {
        self.parameter_instrument
            .as_mut()
            .and_then(|device| device.parameters.as_deref_mut())
            .is_some_and(|values| ndms_session::twin::copy_twin_part_parameters(values, operation))
    }

    pub(crate) fn has_plugin_instrument(&self) -> bool {
        self.kind == "instrument" && self.instrument_kind == -1
    }

    pub(crate) fn capture_insert_racks(
        &mut self,
        session: &ProjectSession,
        track: TrackId,
        budget: &mut crate::rack_grouping::RackBudget,
    ) {
        let node = session
            .track_index(track)
            .map(|index| &session.document().manifest()["tracks"][index])
            .unwrap_or(&Value::Null);
        for (chain, family, rack_kind, rows) in [
            (
                &mut self.audio_devices,
                DeviceKind::Audio,
                5,
                &node["devices"],
            ),
            (
                &mut self.midi_effects,
                DeviceKind::Midi,
                6,
                &node["midiEffects"],
            ),
        ] {
            for (index, device) in chain.0.iter_mut().flatten().enumerate() {
                if budget.inserts == 0 {
                    return;
                }
                if device.hosted || device.kind != rack_kind {
                    continue;
                }
                device.rack = session.device_id(track, family, index).and_then(|id| {
                    let state = session.rack_state_with_budget(id, &mut budget.reads).ok()?;
                    let mut rack = budget.insert(&state, &rows[index], Some(id), family)?;
                    if let Some(controls) = &mut rack.controls
                        && family == DeviceKind::Audio
                    {
                        let document = session.document();
                        controls.read_custom(&state, |child| {
                            ndms_session::custom_rack_slots(document, document.manifest(), child)
                        });
                    }
                    Some(rack)
                });
            }
        }
    }

    pub(crate) fn capture_devices(
        &mut self,
        track: &Value,
        budget: &mut usize,
        session: &ProjectSession,
        track_id: TrackId,
        parameter_budget: &mut usize,
    ) {
        let mut snapshot = |node: &Value, kind: DeviceKind| {
            if *parameter_budget == 0 {
                return None;
            }
            let values = kind.builtin_parameter_values(session.document(), node)?;
            *parameter_budget = parameter_budget.checked_sub(values.len())?;
            Some(values)
        };
        self.midi_effects = DeviceChain::capture(&track["midiEffects"], "kind", budget, |node| {
            snapshot(node, DeviceKind::Midi)
        });
        self.audio_devices =
            DeviceChain::capture(&track["devices"], "builtinKind", budget, |node| {
                snapshot(node, DeviceKind::Audio)
            });
        for (family, devices) in [
            (DeviceKind::Audio, &mut self.audio_devices),
            (DeviceKind::Midi, &mut self.midi_effects),
        ] {
            for (index, device) in devices.0.iter_mut().flatten().enumerate() {
                device.id = session.device_id(track_id, family, index);
            }
        }
        if self.kind == "instrument" && !track["instrument"]["pluginId"].is_null() {
            self.hosted_instrument = session.device_id(track_id, DeviceKind::Instrument, 0);
        }
        if self.kind == "instrument" && self.editable_instrument {
            let node = &track["instrument"];
            let mut instrument = Device::capture(node, "kind");
            if node.is_null() || node["kind"].is_null() {
                instrument.kind = 0;
            }
            instrument.id = session.device_id(track_id, DeviceKind::Instrument, 0);
            instrument.parameters = snapshot(node, DeviceKind::Instrument);
            instrument.capture_preset_tag(node);
            self.parameter_instrument = Some(instrument);
        }
    }
}

#[derive(Clone, Deserialize, Serialize)]
#[serde(transparent)]
pub(crate) struct DeviceChain(pub(crate) Option<Vec<Device>>);

impl Default for DeviceChain {
    fn default() -> Self {
        Self(Some(Vec::new()))
    }
}

impl DeviceChain {
    pub(crate) fn capture(
        chain: &Value,
        kind_field: &str,
        budget: &mut usize,
        mut parameters: impl FnMut(&Value) -> Option<Vec<f64>>,
    ) -> Self {
        let devices = chain.as_array().map_or(&[][..], Vec::as_slice);
        let Some(remaining) = budget.checked_sub(devices.len()) else {
            return Self(None);
        };
        *budget = remaining;
        Self(Some(
            devices
                .iter()
                .map(|node| {
                    let mut device = Device::capture(node, kind_field);
                    device.parameters = parameters(node);
                    device.capture_preset_tag(node);
                    device
                })
                .collect(),
        ))
    }

    #[cfg(feature = "worker")]
    fn list(&self, midi: bool) -> Result<Vec<Value>, &'static str> {
        let (family, kind_field) = if midi {
            (DeviceKind::Midi, "kind")
        } else {
            (DeviceKind::Audio, "builtinKind")
        };
        let devices = self
            .0
            .as_deref()
            .ok_or("device list exceeds the script snapshot limit")?;
        Ok(devices
            .iter()
            .enumerate()
            .map(|(index, device)| {
                let name = device
                    .name
                    .as_deref()
                    .or_else(|| ndms_mcp::builtin_device_name(family, device.kind))
                    .unwrap_or_default();
                let mut item = serde_json::json!({
                    "index": index, "name": name, "bypassed": device.bypassed,
                });
                item[kind_field] = device.kind.into();
                item
            })
            .collect())
    }
}

#[derive(Clone, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Device {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) id: Option<DeviceId>,
    pub(crate) kind: i32,
    pub(crate) hosted: bool,
    pub(crate) name: Option<String>,
    pub(crate) bypassed: bool,
    pub(crate) parameters: Option<Vec<f64>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) preset_tag: Option<ndms_session::preset::PresetTag>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) rack: Option<InsertRack>,
}

impl Device {
    pub(crate) fn capture(node: &Value, kind_field: &str) -> Self {
        Self {
            id: None,
            kind: node[kind_field]
                .as_i64()
                .and_then(|value| i32::try_from(value).ok())
                .unwrap_or(-1),
            hosted: !node["pluginId"].is_null(),
            name: node["name"]
                .as_str()
                .or_else(|| {
                    (!node["pluginId"].is_null())
                        .then(|| node["pluginName"].as_str())
                        .flatten()
                        .filter(|name| {
                            name.len() <= 128
                                && !name.contains(|ch: char| {
                                    ch.is_control() || matches!(ch, '/' | '\\' | '|' | ':')
                                })
                        })
                })
                .filter(|name| !name.is_empty())
                .map(|name| name.chars().take(256).collect()),
            bypassed: node["bypassed"].as_bool().unwrap_or(false),
            parameters: None,
            preset_tag: None,
            rack: None,
        }
    }

    pub(crate) fn capture_preset_tag(&mut self, node: &Value) {
        self.preset_tag = self.parameters.as_ref().and_then(|parameters| {
            ndms_session::preset::PresetTag::capture(node, parameters.len())
        });
    }

    #[cfg(feature = "worker")]
    fn parameter_view(
        &self,
        chain: DeviceKind,
    ) -> Result<ndms_mcp::ScriptDeviceParameters, String> {
        let values = self
            .parameters
            .as_deref()
            .ok_or("built-in parameters are unavailable")?;
        ndms_mcp::ScriptDeviceParameters::new(chain, self.kind, self.name.as_deref(), values)
    }
}

#[derive(Clone, Deserialize, Serialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub(crate) struct Transport {
    pub bpm: f64,
    pub playing: bool,
    pub position_beats: f64,
    loop_enabled: bool,
    loop_start: f64,
    loop_end: f64,
    pub loop_record_replace: bool,
}

impl Default for Transport {
    fn default() -> Self {
        Self {
            bpm: 120.,
            playing: false,
            position_beats: 0.,
            loop_enabled: false,
            loop_start: 0.,
            loop_end: 0.,
            loop_record_replace: false,
        }
    }
}

impl Transport {
    pub(crate) fn capture(
        session: &ProjectSession,
        live: ScriptTransport,
    ) -> Result<Self, ScriptError> {
        if !live.position_beats.is_finite() || live.position_beats < 0. {
            return Err(ScriptError::Input("invalid script playhead position"));
        }
        let stored = &session.document().manifest()["transport"];
        let tempo = session
            .playback_tempo()
            .map_err(|_| ScriptError::Input("project tempo map is invalid"))?;
        Ok(Self {
            bpm: tempo.clock_bpm(live.position_beats),
            playing: live.playing,
            position_beats: live.position_beats,
            loop_enabled: stored["loopOn"].as_bool().unwrap_or(false),
            loop_start: stored["loopStart"].as_f64().unwrap_or(0.),
            loop_end: stored["loopEnd"].as_f64().unwrap_or(0.),
            loop_record_replace: live.loop_record_replace,
        })
    }
}

impl ProjectView {
    pub(crate) fn hold_tempo(&mut self, bpm: f64) {
        self.transport.bpm = bpm;
        self.tempo_override_requested = true;
        self.tempo_automated = false;
    }

    pub(crate) fn reenable_automation(
        &mut self,
        track_id: u32,
        lane_index: Option<i32>,
    ) -> Result<usize, &'static str> {
        let index = lane_index.and_then(|index| usize::try_from(index).ok());
        let mut automation = std::mem::take(&mut self.automation);
        let resumed = automation.reenable(self, track_id, index);
        self.automation = automation;
        resumed
    }
}

impl ProjectView {
    pub(crate) fn native_instrument_kind(&self, id: u32) -> Option<i32> {
        let track = self.tracks.iter().find(|track| track.id == id)?;
        (track.editable_instrument && track.instrument_kind >= 0).then_some(track.instrument_kind)
    }

    pub(crate) fn invalidate_lane_indices(&mut self) {
        self.automation.invalidate_tracks();
    }

    pub(crate) fn automation_track(&self, id: u32) -> Result<bool, &'static str> {
        if id == 0 {
            return Ok(false);
        }
        self.tracks
            .iter()
            .find(|track| track.id == id)
            .map(|track| track.kind == "instrument")
            .ok_or("unknown trackId")
    }

    pub(crate) fn automation_device(&self, id: u32, kind: DeviceKind, index: usize) -> Option<i32> {
        let chain = if id == 0 {
            (kind == DeviceKind::Audio).then_some(&self.master_devices)?
        } else {
            let track = self.tracks.iter().find(|track| track.id == id)?;
            match kind {
                DeviceKind::Audio => &track.audio_devices,
                DeviceKind::Midi => &track.midi_effects,
                DeviceKind::Instrument => {
                    return track
                        .editable_instrument
                        .then_some(track.instrument_kind.max(0));
                }
            }
        };
        let device = chain.0.as_ref()?.get(index)?;
        (!device.hosted).then_some(device.kind)
    }
}

#[cfg(feature = "worker")]
impl ProjectView {
    pub(crate) fn list_devices(
        &self,
        track_id: u32,
        midi: bool,
    ) -> Result<Vec<Value>, &'static str> {
        if track_id == 0 {
            return if midi {
                Ok(Vec::new())
            } else {
                self.master_devices.list(false)
            };
        }
        let track = self
            .tracks
            .iter()
            .find(|track| track.id == track_id)
            .ok_or("unknown trackId")?;
        if midi {
            track.midi_effects.list(true)
        } else {
            track.audio_devices.list(false)
        }
    }
}

impl ProjectView {
    pub(crate) fn parameter_device_mut(
        &mut self,
        device: DeviceAddress,
    ) -> Result<&mut Device, String> {
        let track = self
            .tracks
            .iter_mut()
            .find(|track| track.id == device.track)
            .ok_or("unknown device.track")?;
        if device.chain != DeviceKind::Audio && track.kind != "instrument" {
            return Err("MIDI effects and instruments require an instrument track".into());
        }
        let found = match device.chain {
            DeviceKind::Audio => track
                .audio_devices
                .0
                .as_mut()
                .and_then(|chain| chain.get_mut(device.index)),
            DeviceKind::Midi => track
                .midi_effects
                .0
                .as_mut()
                .and_then(|chain| chain.get_mut(device.index)),
            DeviceKind::Instrument if device.index == 0 => track.parameter_instrument.as_mut(),
            DeviceKind::Instrument => None,
        };
        found.ok_or_else(|| "unknown or inaccessible built-in device address".into())
    }
}

#[cfg(feature = "worker")]
impl ProjectView {
    pub(crate) fn device_parameters(
        &mut self,
        device: DeviceAddress,
    ) -> Result<ndms_mcp::ScriptDeviceParameters, String> {
        self.check_rhythm_raw_parameters(device)?;
        self.check_twin_raw_parameters(device)?;
        self.parameter_device_mut(device)?
            .parameter_view(device.chain)
    }

    pub(crate) fn stage_device_parameters(
        &mut self,
        address: DeviceAddress,
        named: &Value,
        raw: &mut Value,
    ) -> Result<Value, String> {
        self.stage_twin_raw_parameters(address)?;
        let live = self.transport.playing;
        let device = self.parameter_device_mut(address)?;
        let changes = device.parameter_view(address.chain)?.parse(named, raw)?;
        let values = device
            .parameters
            .as_mut()
            .expect("parameter view requires values");
        for &(index, value) in &changes {
            values[index] = match address.chain {
                DeviceKind::Audio => value,
                _ => f64::from(value as f32),
            };
        }
        let update_loop = address.chain == DeviceKind::Instrument && device.kind == 1;
        let result = device.parameter_view(address.chain)?.edit_result(live);
        if update_loop
            && let Some((_, value)) = changes.iter().rfind(|(index, _)| *index == 7)
            && let Some(sample) = self.sample_infos.get_mut(&address.track)
        {
            sample.stage_loop(*value);
        }
        *raw = serde_json::json!(changes);
        self.stage_rhythm_raw_parameters(address, raw)?;
        Ok(result)
    }
}

#[cfg(feature = "worker")]
impl ProjectView {
    pub(crate) fn track_rack_layout(
        &self,
        id: u32,
    ) -> Result<Option<&ndms_session::rack_layout::RackLayout>, &'static str> {
        if !self.racks.contains_key(&id) {
            return Ok(None);
        }
        self.rack_layouts
            .get(&id)
            .map(Some)
            .ok_or("rack layout is unavailable")
    }

    pub(crate) fn insert_rack_layout(
        &self,
        id: u32,
        family: DeviceKind,
        index: usize,
    ) -> Result<Option<&ndms_session::rack_layout::RackLayout>, &'static str> {
        let (chain, rack_kind) = if id == 0 {
            if family != DeviceKind::Audio {
                return Ok(None);
            }
            (&self.master_devices, 5)
        } else {
            let Some(track) = self.tracks.iter().find(|track| track.id == id) else {
                return Ok(None);
            };
            match family {
                DeviceKind::Audio => (&track.audio_devices, 5),
                DeviceKind::Midi => (&track.midi_effects, 6),
                DeviceKind::Instrument => return Ok(None),
            }
        };
        let device = chain
            .0
            .as_ref()
            .ok_or("device list exceeds the script snapshot limit")?
            .get(index)
            .filter(|device| !device.hosted && device.kind == rack_kind);
        let Some(device) = device else {
            return Ok(None);
        };
        device
            .rack
            .as_ref()
            .and_then(|rack| rack.layout.as_ref())
            .map(Some)
            .ok_or("rack layout is unavailable")
    }
}

impl ProjectView {
    pub(crate) fn insert_rack_mut(
        &mut self,
        track_id: u32,
        family: DeviceKind,
        index: usize,
    ) -> Result<&mut InsertRack, &'static str> {
        let track = self
            .tracks
            .iter_mut()
            .find(|track| track.id == track_id)
            .ok_or("unknown trackId")?;
        let devices = match family {
            DeviceKind::Audio => &mut track.audio_devices,
            DeviceKind::Midi if track.kind == "instrument" => &mut track.midi_effects,
            _ => return Err("expected an insert rack"),
        };
        devices
            .0
            .as_mut()
            .and_then(|devices| devices.get_mut(index))
            .and_then(|device| device.rack.as_mut())
            .ok_or("expected a supported built-in insert rack at this device index")
    }

    pub(crate) fn check_extra_device(&self) -> Result<(), &'static str> {
        let count = self
            .tracks
            .iter()
            .flat_map(|track| [&track.audio_devices, &track.midi_effects])
            .chain([&self.master_devices])
            .filter_map(|chain| chain.0.as_ref())
            .map(Vec::len)
            .sum::<usize>();
        if count >= MAX_DEVICES {
            return Err("device list exceeds the script snapshot limit");
        }
        Ok(())
    }

    pub(crate) fn stage_device_edit(
        &mut self,
        track_id: u32,
        action: BuiltinDeviceEdit,
    ) -> Result<Value, &'static str> {
        if track_id == 0 {
            return Err("master device edits are unavailable");
        }
        if matches!(action, BuiltinDeviceEdit::Append { .. }) {
            self.check_extra_device()?;
        }
        let track = self
            .tracks
            .iter_mut()
            .find(|track| track.id == track_id)
            .ok_or("unknown trackId")?;
        let chain = action.chain();
        if chain != DeviceKind::Audio && track.kind != "instrument" {
            return Err("MIDI effects and instruments require an instrument track");
        }
        let devices = match chain {
            DeviceKind::Audio => &mut track.audio_devices,
            DeviceKind::Midi => &mut track.midi_effects,
            DeviceKind::Instrument => {
                if let BuiltinDeviceEdit::SetBypass { bypassed, .. } = action
                    && track.editable_instrument
                {
                    track.instrument_off = bypassed;
                    if let Some(device) = &mut track.parameter_instrument {
                        device.bypassed = bypassed;
                    }
                    return Ok(Value::Null);
                }
                return Err("device is not a supported built-in");
            }
        };
        let devices = devices
            .0
            .as_mut()
            .ok_or("device list exceeds the script snapshot limit")?;
        if let BuiltinDeviceEdit::Append { kind, .. } = action {
            if !chain.supports_builtin_effect(kind) {
                return Err("effect kind is unavailable");
            }
            let index = devices.len();
            devices.push(Device {
                id: None,
                kind,
                hosted: false,
                name: None,
                bypassed: false,
                parameters: chain.builtin_parameter_defaults(kind),
                preset_tag: None,
                rack: InsertRack::appended(chain, kind),
            });
            return Ok(index.into());
        }
        let index = action.index().expect("non-append edit has a target");
        let device = devices.get_mut(index).ok_or("unknown device index")?;
        if device.hosted || !chain.supports_builtin_effect(device.kind) {
            return Err("device is not a supported built-in");
        }
        match action {
            BuiltinDeviceEdit::Append { .. } => unreachable!(),
            BuiltinDeviceEdit::Remove { .. } => {
                if let Some(id) = devices.remove(index).id {
                    self.links.remove_device(id);
                }
            }
            BuiltinDeviceEdit::MoveAudio { to, .. } => {
                if to >= devices.len() {
                    return Err("device destination is out of bounds");
                }
                let device = devices.remove(index);
                devices.insert(to, device);
            }
            BuiltinDeviceEdit::SetBypass { bypassed, .. } => device.bypassed = bypassed,
        }
        if matches!(
            action,
            BuiltinDeviceEdit::Remove { .. } | BuiltinDeviceEdit::MoveAudio { .. }
        ) {
            self.automation.invalidate(track_id);
        }
        Ok(Value::Null)
    }

    pub(crate) fn return_count(&self) -> usize {
        self.tracks
            .iter()
            .filter(|track| track.kind == "return")
            .count()
    }

    #[cfg(feature = "worker")]
    pub(crate) fn has_return_slot(&self) -> bool {
        self.return_count() < RETURN_BUSES
    }

    pub(crate) fn add_track(
        &mut self,
        id: u32,
        kind: TrackKind,
        name: &str,
        instrument: Option<u32>,
    ) {
        let (kind, return_index) = match kind {
            TrackKind::Audio => (0, None),
            TrackKind::Instrument => (1, None),
            TrackKind::Return => (RETURN_TRACK_TYPE, Some(self.return_count())),
            TrackKind::Group => (3, None),
        };
        self.automation.add_track(id);
        let row = serde_json::json!({
            "name": name,
            "type": kind,
            "returnIndex": return_index,
            "instrument": instrument.map(|kind| serde_json::json!({"kind":kind})),
            "inputChannels": (kind == 0).then_some(1),
        });
        self.sidechains.add_track(id, &row);
        let index = self.tracks.len();
        self.tracks.push(Track::new(id, &row, |_| None));
        if let Some(kind) = instrument {
            self.install_instrument_view(index, kind);
        }
    }

    pub(crate) fn set_sidechain_send(&mut self, track_id: u32, bus: u8, level: f64) {
        if let Some(send) = self
            .tracks
            .iter_mut()
            .find(|track| track.id == track_id)
            .and_then(|track| track.sends.get_mut(usize::from(bus)))
        {
            *send = level.clamp(0., 1.);
        }
    }

    pub(crate) fn set_track_group(&mut self, track_id: u32, group_id: i64) {
        if let Some(track) = self.tracks.iter_mut().find(|track| track.id == track_id) {
            track.group_id = group_id;
        }
    }
}

#[cfg(feature = "worker")]
impl ProjectView {
    pub(crate) fn send(&self, track_id: u32, bus: i32) -> f64 {
        let Some(track) = self.tracks.iter().find(|track| track.id == track_id) else {
            return 0.;
        };
        usize::try_from(bus)
            .ok()
            .and_then(|bus| track.sends.get(bus))
            .copied()
            .unwrap_or(0.)
    }

    /// Refuse a mixer or transport edit that the project would refuse, so that the script can
    /// handle the error (Nota.Scripting/Bridge/CatalogBridge.cs 176-186).
    pub(crate) fn check(&self, edit: &Edit) -> Result<(), &'static str> {
        let within = |value: f64, low: f64, high: f64, reason| {
            (low..=high).contains(&value).then_some(()).ok_or(reason)
        };
        let find = |id: u32| {
            self.tracks
                .iter()
                .find(|track| track.id == id)
                .ok_or("unknown trackId")
        };
        match *edit {
            Edit::RenameTrack { track_id, .. }
            | Edit::SetPianoFold { track_id, .. }
            | Edit::SetTrackMute { track_id, .. }
            | Edit::SetTrackSolo { track_id, .. } => find(track_id).map(drop),
            Edit::SetTrackColor {
                track_id,
                color_index,
            } => {
                find(track_id)?;
                if color_index < -1 {
                    return Err("track color must be -1 or a palette index");
                }
                Ok(())
            }
            Edit::SetTrackVolume { track_id, volume } => {
                find(track_id)?;
                within(volume, 0., 1., "volume must be between 0 and 1")
            }
            Edit::SetTrackPan { track_id, pan } => {
                find(track_id)?;
                within(pan, -1., 1., "pan must be between -1 and 1")
            }
            Edit::SetSend {
                track_id,
                return_bus,
                ..
            } => {
                find(track_id)?;
                let returns = self.tracks.iter().filter(|track| track.kind == "return");
                if usize::from(return_bus) >= returns.count().min(RETURN_BUSES) {
                    return Err("unknown return bus");
                }
                Ok(())
            }
            Edit::SetGroupLink { track_id, .. } if find(track_id)?.kind != "group" => {
                Err("only group tracks have an edit link")
            }
            Edit::SetTrackGroup { track_id, group_id } => {
                let track = find(track_id)?;
                if group_id == -1 {
                    return Ok(());
                }
                let parent = u32::try_from(group_id).map_err(|_| "invalid groupId")?;
                if find(parent)?.kind != "group" {
                    return Err("parent must be a group");
                }
                if track.kind == "return" {
                    return Err("return track cannot belong to a group");
                }
                let mut above = Some(parent);
                for _ in 0..=self.tracks.len() {
                    let Some(id) = above else { return Ok(()) };
                    if id == track_id {
                        break;
                    }
                    above = u32::try_from(find(id)?.group_id).ok();
                }
                Err("a group cannot contain itself")
            }
            Edit::SetTempo { bpm } => {
                within(bpm, 20., 300., "tempo must be between 20 and 300 BPM")
            }
            Edit::SetTimeSignature {
                numerator,
                denominator,
            } if !(1..=32).contains(&numerator) || !(1..=32).contains(&denominator) => {
                Err("meter numerator and denominator must be between 1 and 32")
            }
            Edit::SetMasterVolume { volume } => {
                within(volume, 0., 1., "volume must be between 0 and 1")
            }
            Edit::SetMasterPan { pan } => {
                within(pan, -1., 1., "master pan must be between -1 and 1")
            }
            Edit::SetLoop {
                enabled,
                start_beat,
                end_beat,
            } => {
                let (start, end) = loop_range(start_beat, end_beat);
                if enabled && start == end {
                    return Err("loop end must follow its start when enabled");
                }
                Ok(())
            }
            _ => Ok(()),
        }
    }

    pub(crate) fn stage(&mut self, edit: &Edit) {
        let track_id = match *edit {
            Edit::SetProjectKey { key } => {
                self.key = key;
                return;
            }
            Edit::SetTempo { bpm } => return self.hold_tempo(bpm),
            Edit::MoveSection { .. }
            | Edit::DuplicateSectionWithContent { .. }
            | Edit::DeleteSectionWithContent { .. } => {
                self.invalidate_lane_indices();
                self.automation.invalidate(0);
                return;
            }
            Edit::SetLoop {
                enabled,
                start_beat,
                end_beat,
            } => {
                let (start, end) = loop_range(start_beat, end_beat);
                self.transport.loop_enabled = enabled;
                self.transport.loop_start = start;
                self.transport.loop_end = end;
                return;
            }
            Edit::SetTrackGroup { track_id, group_id } => {
                self.set_track_group(track_id, group_id);
                return;
            }
            Edit::SetSend {
                track_id,
                return_bus,
                level,
            } => {
                self.set_sidechain_send(track_id, return_bus, level);
                return;
            }
            Edit::RenameTrack { track_id, .. }
            | Edit::SetPianoFold { track_id, .. }
            | Edit::SetGroupLink { track_id, .. }
            | Edit::SetTrackColor { track_id, .. }
            | Edit::SetTrackVolume { track_id, .. }
            | Edit::SetTrackPan { track_id, .. }
            | Edit::SetTrackMute { track_id, .. }
            | Edit::SetTrackSolo { track_id, .. } => track_id,
            _ => return,
        };
        let Some(track) = self.tracks.iter_mut().find(|track| track.id == track_id) else {
            return;
        };
        match *edit {
            Edit::RenameTrack { ref name, .. } => track.name.clone_from(name),
            Edit::SetPianoFold { on, .. } => track.piano_fold = on,
            Edit::SetGroupLink { on, .. } => track.edit_link = on,
            Edit::SetTrackColor { color_index, .. } => track.color_index = color_index,
            Edit::SetTrackVolume { volume, .. } => track.volume = volume,
            Edit::SetTrackPan { pan, .. } => track.pan = pan,
            Edit::SetTrackMute { mute, .. } if mute || !track.soloed => {
                track.muted = mute;
                track.soloed = false;
                track.mute_before_solo = false;
            }
            Edit::SetTrackSolo { solo, .. } if track.soloed != solo => {
                if solo {
                    track.mute_before_solo = track.muted;
                    track.muted = false;
                } else {
                    track.muted |= track.mute_before_solo;
                    track.mute_before_solo = false;
                }
                track.soloed = solo;
            }
            _ => {}
        }
    }
}
