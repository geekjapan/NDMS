// SPDX-License-Identifier: AGPL-3.0-only
// Tool names and wire shapes adapted from Nota DAW, Copyright (c) 2026 Nota DAW Team and contributors.

use std::{
    collections::{BTreeMap, BTreeSet, VecDeque},
    sync::Mutex,
};

use base64::{Engine as _, engine::general_purpose::STANDARD};
use ndms_session::{
    Command, DeviceId, DeviceKind, PluginId, ProjectSession, Stamp, TrackId,
    read_hosted_plugin_state,
};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};

use crate::tools::{index, track_id};

/// The largest saved state that a local script can read and restore.
pub(crate) const MAX_SCRIPT_STATE: usize = 32 * 1024;
/// The longest Base64 text that one request can bring back.
pub(crate) const MAX_STATE_TEXT: usize = 30_000_000 - 4096;
const STATE_RECEIPTS: usize = 1024;

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct ApprovedPlugin {
    id: PluginId,
    name: String,
    instrument: bool,
    vendor: Option<String>,
    category: Option<String>,
    parameter_devices: BTreeSet<DeviceId>,
    parameter_counts: BTreeMap<DeviceId, usize>,
    approval_revision: u64,
    sidechain: bool,
}

impl ApprovedPlugin {
    /// Accept only catalog entries supported by the current project editor.
    pub fn new(
        id: PluginId,
        name: String,
        instrument: bool,
        approval_revision: u64,
    ) -> Option<Self> {
        (!name.trim().is_empty()
            && name.len() <= 128
            && !name.contains(|ch: char| ch.is_control() || matches!(ch, '/' | '\\' | '|' | ':'))
            && id.supports_role(instrument))
        .then_some(Self {
            id,
            name,
            instrument,
            vendor: None,
            category: None,
            parameter_devices: BTreeSet::new(),
            parameter_counts: BTreeMap::new(),
            approval_revision,
            sidechain: false,
        })
    }

    /// The scanner confirmed an auxiliary input on this approved effect.
    pub fn with_sidechain(mut self, present: bool) -> Self {
        self.sidechain =
            present && !self.instrument && matches!(self.id, PluginId::Vst2(_) | PluginId::Vst3(_));
        self
    }

    pub fn with_metadata(mut self, vendor: Option<&str>, category: Option<&str>) -> Self {
        let field = |label: &str| {
            let label = label.trim();
            (!label.is_empty() && label.len() <= 256 && !label.contains(char::is_control))
                .then(|| label.replace('|', "/"))
        };
        self.vendor = vendor.and_then(field);
        self.category = category.and_then(field);
        self
    }

    /// Publish only instances whose exact processing approval the owner verified.
    pub fn share_parameters(&mut self, device: DeviceId) {
        self.parameter_devices.insert(device);
    }

    /// Say how many parameters the running worker of a shared instance has. Scripts need it to
    /// give a rack macro to one of them.
    pub fn share_parameter_count(&mut self, device: DeviceId, count: usize) {
        if self.shares_parameters(device) {
            self.parameter_counts.insert(device, count);
        }
    }

    pub(crate) fn shares_parameters(&self, device: DeviceId) -> bool {
        self.parameter_devices.contains(&device)
    }

    pub(crate) fn name(&self) -> &str {
        &self.name
    }

    pub fn id(&self) -> PluginId {
        self.id
    }

    fn row(&self, index: i32) -> Value {
        let format = match self.id {
            PluginId::AppleLowPass | PluginId::AuEffect(_) | PluginId::AuInstrument { .. } => "AU",
            PluginId::Vst2(_) => "VST2",
            PluginId::Vst3(_) => "VST3",
        };
        let kind = if self.instrument { "inst" } else { "fx" };
        let vendor = self
            .vendor
            .as_deref()
            .unwrap_or(if self.id == PluginId::AppleLowPass {
                "Apple"
            } else {
                "?"
            });
        let category = self.category.as_deref().unwrap_or_default();
        json!({"index":index,"id":self.id,"description":format!("{} | {format} | {kind} | {vendor} | {category}", self.name)})
    }
}

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct PluginPermissions {
    pub edit_project: bool,
    pub saved_state: bool,
    pub editors: bool,
}

pub(crate) struct PluginPublication {
    pub generation: u64,
    pub plugins: Vec<ApprovedPlugin>,
    pub permissions: PluginPermissions,
    pub first_index: i32,
    receipts: Mutex<VecDeque<StateReceipt>>,
}

/// One owner-selected snapshot. Local scripts cannot use MCP clients' restore receipts.
pub struct ScriptPluginState {
    pub(crate) lease: std::sync::Weak<()>,
    pub(crate) device: DeviceId,
    pub(crate) plugin: PluginId,
    pub(crate) bytes: Vec<u8>,
}

impl ScriptPluginState {
    pub fn base64(&self) -> String {
        crate::protocol::encode_base64(&self.bytes)
    }
}

#[derive(PartialEq)]
struct StateReceipt {
    device: DeviceId,
    plugin: PluginId,
    base64: [u8; 32],
}

impl StateReceipt {
    fn new(device: DeviceId, plugin: PluginId, base64: &str) -> Self {
        Self {
            device,
            plugin,
            base64: Sha256::digest(base64).into(),
        }
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct PluginAddress {
    pub track: TrackId,
    /// None identifies the root instrument, as deviceIndex -1 does on the wire.
    pub audio_index: Option<usize>,
}

impl PluginAddress {
    pub(crate) fn parse(args: &Value) -> Result<Self, String> {
        let audio_index = if args["deviceIndex"].as_i64() == Some(-1) {
            None
        } else {
            Some(index(args, "deviceIndex")?)
        };
        Ok(Self {
            track: track_id(args)?,
            audio_index,
        })
    }

    pub fn resolve(self, session: &ProjectSession) -> Option<(DeviceId, PluginId, &Value)> {
        let (kind, index) = self
            .audio_index
            .map_or((DeviceKind::Instrument, 0), |index| {
                (DeviceKind::Audio, index)
            });
        let device = session.device_id(self.track, kind, index)?;
        let plugin = session.plugin_id(device).ok()??;
        let (_, node) = session.hosted_device(self.track, device, plugin)?;
        Some((device, plugin, node))
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct PluginEditorAction {
    pub address: PluginAddress,
    pub open: bool,
}

impl PluginEditorAction {
    pub(crate) fn parse(name: &str, args: &Value) -> Result<Self, String> {
        Ok(Self {
            address: PluginAddress::parse(args)?,
            open: name == "open_plugin_editor",
        })
    }
}

impl crate::HostRequest {
    /// Local and remote editor requests both require the exact published device.
    pub fn approved_editor_target(&self, session: &ProjectSession) -> Option<PluginId> {
        let crate::HostAction::PluginEditor(action) = self.action() else {
            return None;
        };
        let state = self.publications.lock().expect("MCP catalog lock");
        let plugins = state.host.plugins.as_ref()?;
        if self.stamp != session.stamp()
            || self.version != state.host.version
            || plugins.generation != self.stamp.generation
            || !plugins.permissions.editors
        {
            return None;
        }
        plugins
            .target(action.address, session)
            .ok()
            .map(|(_, plugin, _)| plugin)
    }
}

impl crate::host_request::HostPublications {
    pub(crate) fn plugin_catalog(&self, session: &ProjectSession) -> Option<&PluginPublication> {
        self.plugins
            .as_deref()
            .filter(|catalog| catalog.generation == session.stamp().generation)
    }
}

/// Shared plug-ins in rack chains, at their places in one revision.
#[derive(Clone, serde::Serialize, serde::Deserialize)]
pub(crate) struct ScriptRackPlugins {
    stamp: Stamp,
    children: Vec<ScriptRackPlugin>,
}

#[derive(Clone, serde::Serialize, serde::Deserialize)]
struct ScriptRackPlugin {
    track: u32,
    rack: Option<usize>,
    chain: usize,
    slot: Option<usize>,
    plugin: PluginId,
    parameters: usize,
}

impl PluginPublication {
    /// The places that a script may map a rack macro to, under its own edit grant. Nested Drum
    /// Racks have no script address.
    pub(crate) fn script_rack_plugins(
        &self,
        session: &ProjectSession,
    ) -> Option<ScriptRackPlugins> {
        const MAX_CHILDREN: usize = 1024;
        if self.generation != session.stamp().generation {
            return None;
        }
        let children: Vec<_> = session
            .activated_rack_places()
            .filter(|place| place.address.drum.is_none())
            .filter_map(|place| {
                let entry = self.entry_for(place.plugin, place.address.slot.is_none())?;
                Some(ScriptRackPlugin {
                    track: u32::try_from(u64::from(place.track)).ok()?,
                    rack: place.rack_slot,
                    chain: place.address.chain,
                    slot: place.address.slot,
                    plugin: place.plugin,
                    parameters: *entry.parameter_counts.get(&place.device)?,
                })
            })
            .take(MAX_CHILDREN)
            .collect();
        (!children.is_empty()).then(|| ScriptRackPlugins {
            stamp: session.stamp(),
            children,
        })
    }

    pub(crate) fn new(
        generation: u64,
        plugins: Vec<ApprovedPlugin>,
        permissions: PluginPermissions,
        first_index: i32,
    ) -> Self {
        Self {
            generation,
            plugins,
            permissions,
            first_index,
            receipts: Mutex::default(),
        }
    }

    pub(crate) fn enabled(&self, name: &str) -> bool {
        match name {
            "list_plugins" | "find_plugin" => true,
            "describe_device"
            | "get_device_state"
            | "set_device_params"
            | "add_macro_mapping"
            | "add_effect_rack_mapping" => {
                (matches!(name, "describe_device" | "get_device_state")
                    || self.permissions.edit_project)
                    && self
                        .plugins
                        .iter()
                        .any(|entry| !entry.parameter_devices.is_empty())
            }
            "add_plugin_instrument" | "set_track_instrument_plugin" => {
                self.permissions.edit_project && self.plugins.iter().any(|entry| entry.instrument)
            }
            "add_plugin_effect" => {
                self.permissions.edit_project && self.plugins.iter().any(|entry| !entry.instrument)
            }
            "get_plugin_state" | "set_plugin_state" => {
                self.permissions.saved_state && !self.plugins.is_empty()
            }
            "open_plugin_editor" | "close_plugin_editor" => {
                self.permissions.editors && !self.plugins.is_empty()
            }
            _ => false,
        }
    }

    /// Applying a preset inserts a plug-in and restores its state. The owner shares each separately.
    pub(crate) fn preset_plugin(
        &self,
        id: PluginId,
        instrument: bool,
        generation: u64,
    ) -> Option<&str> {
        (self.generation == generation
            && self.permissions.edit_project
            && self.permissions.saved_state)
            .then_some(())?;
        let plugin = self
            .plugins
            .iter()
            .find(|entry| entry.id == id && entry.instrument == instrument)?;
        Some(&plugin.name)
    }

    pub(crate) fn permits_transfer(&self, plugin: PluginId, kind: DeviceKind) -> bool {
        self.permissions.edit_project
            && self.plugins.iter().any(|entry| {
                entry.id == plugin && entry.instrument == (kind == DeviceKind::Instrument)
            })
    }

    fn entry(&self, args: &Value, instrument: bool) -> Option<&ApprovedPlugin> {
        let index = index(args, "catalogIndex").ok()?;
        self.plugins
            .get(index.checked_sub(self.first_index as usize)?)
            .filter(|entry| entry.instrument == instrument)
    }

    pub(crate) fn target<'a>(
        &self,
        address: PluginAddress,
        session: &'a ProjectSession,
    ) -> Result<(DeviceId, PluginId, &'a Value), String> {
        let (device, plugin, node) = address.resolve(session).ok_or("Unknown hosted device")?;
        self.entry_for(plugin, address.audio_index.is_none())
            .map(|_| (device, plugin, node))
            .ok_or_else(|| "The hosted device has no published approval".into())
    }

    pub(crate) fn entry_for(&self, plugin: PluginId, instrument: bool) -> Option<&ApprovedPlugin> {
        self.plugins
            .iter()
            .find(|item| item.id == plugin && item.instrument == instrument)
    }

    pub(crate) fn sidechain(
        &self,
        generation: u64,
        node: &Value,
        write: bool,
    ) -> Result<bool, String> {
        let id = node["pluginId"].as_str().and_then(|id| id.parse().ok());
        let entry = self
            .plugins
            .iter()
            .find(|entry| !entry.instrument && Some(entry.id) == id)
            .filter(|_| self.generation == generation && node["builtinKind"] == -1)
            .ok_or("No current approval for this plug-in effect")?;
        if write && !(self.permissions.edit_project && entry.sidechain) {
            return Err(
                "A shared plug-in sidechain input and project edit permission are required".into(),
            );
        }
        Ok(entry.sidechain)
    }

    pub(crate) fn listing(&self) -> Value {
        Value::Array(
            self.plugins
                .iter()
                .enumerate()
                .map(|(index, entry)| entry.row(self.first_index + index as i32))
                .collect(),
        )
    }

    pub(crate) fn run(
        &self,
        name: &str,
        args: &Value,
        session: &mut ProjectSession,
    ) -> Result<Value, String> {
        if self.generation != session.stamp().generation || !self.enabled(name) {
            return Err("The owner has not shared this plug-in operation".into());
        }
        match name {
            "list_plugins" => Ok(self.listing()),
            "find_plugin" => {
                let id = args["identifier"]
                    .as_str()
                    .and_then(|id| id.parse::<PluginId>().ok());
                let index = self.plugins.iter().position(|entry| Some(entry.id) == id);
                Ok(json!(
                    index.map_or(-1, |index| self.first_index + index as i32)
                ))
            }
            "add_plugin_instrument" => {
                let Some(plugin) = self.entry(args, true) else {
                    return Ok(json!(0));
                };
                let index = session.document().manifest()["tracks"]
                    .as_array()
                    .map_or(0, Vec::len);
                session
                    .apply(
                        session.stamp(),
                        &[Command::CreateHostedInstrumentTrack {
                            name: plugin.name.clone(),
                            plugin_id: plugin.id,
                        }],
                    )
                    .map_err(crate::tools::session_error)?;
                Ok(json!(
                    session
                        .track_id(index)
                        .ok_or("Instrument track was not created")?
                ))
            }
            "set_track_instrument_plugin" => {
                let plugin = self
                    .entry(args, true)
                    .ok_or("Unknown published instrument plug-in index")?;
                session
                    .apply(
                        session.stamp(),
                        &[Command::ReplaceNamedHostedInstrument {
                            track: track_id(args)?,
                            plugin_id: plugin.id,
                            name: plugin.name.clone(),
                        }],
                    )
                    .map_err(crate::tools::session_error)?;
                Ok(Value::Null)
            }
            "add_plugin_effect" => {
                let Some(plugin) = self.entry(args, false) else {
                    return Ok(json!(-1));
                };
                let track = track_id(args)?;
                let manifest = session.document().manifest();
                let owner = if track == TrackId::MASTER {
                    &manifest["master"]
                } else {
                    let Some(index) = session.track_index(track) else {
                        return Ok(json!(-1));
                    };
                    &manifest["tracks"][index]
                };
                let index = owner["devices"].as_array().map_or(0, Vec::len);
                let command = if track == TrackId::MASTER {
                    Command::AppendMasterHostedEffect {
                        plugin_id: plugin.id,
                        name: plugin.name.clone(),
                    }
                } else {
                    Command::InsertNamedHostedPlugin {
                        track,
                        index: Some(index),
                        plugin_id: plugin.id,
                        name: plugin.name.clone(),
                    }
                };
                session
                    .apply(session.stamp(), &[command])
                    .map_err(crate::tools::session_error)?;
                Ok(json!(index))
            }
            "get_plugin_state" => {
                let address = PluginAddress::parse(args)?;
                let (device, plugin, node) = self.target(address, session)?;
                let bytes = saved_bytes(session, plugin, node)?;
                if bytes.is_empty() {
                    return Ok(json!(""));
                }
                if bytes.len().div_ceil(3) * 4 > MAX_STATE_TEXT {
                    return Err("The saved plug-in state is too large to share".into());
                }
                let base64 = crate::protocol::encode_base64(&bytes);
                let receipt = StateReceipt::new(device, plugin, &base64);
                let mut receipts = self.receipts.lock().expect("plug-in state receipts");
                receipts.retain(|old| *old != receipt);
                if receipts.len() == STATE_RECEIPTS {
                    receipts.pop_front();
                }
                receipts.push_back(receipt);
                Ok(json!(base64))
            }
            "set_plugin_state" => {
                let address = PluginAddress::parse(args)?;
                let (device, plugin, _) = self.target(address, session)?;
                let base64 = args["base64State"]
                    .as_str()
                    .ok_or("Invalid saved plug-in state")?;
                let shared = self
                    .receipts
                    .lock()
                    .expect("plug-in state receipts")
                    .contains(&StateReceipt::new(device, plugin, base64));
                if !shared {
                    return Err("Use a recently shared state from the same device".into());
                }
                let bytes = STANDARD
                    .decode(base64)
                    .map_err(|_| "Invalid saved plug-in state")?;
                session
                    .set_plugin_state(session.stamp(), device, &bytes)
                    .map_err(|_| "The saved plug-in state could not be restored")?;
                Ok(Value::Null)
            }
            _ => Err("Unknown plug-in operation".into()),
        }
    }
}

/// Reading an owner-selected state for JavaScript must not issue an MCP restore receipt.
pub(crate) fn saved_bytes(
    session: &ProjectSession,
    plugin: PluginId,
    node: &Value,
) -> Result<Vec<u8>, String> {
    if node["state"].is_null() || node["state"] == "" {
        return Ok(Vec::new());
    }
    let reference = node["state"]
        .as_str()
        .filter(|reference| {
            reference
                .strip_prefix("plugin-states/")
                .and_then(|name| name.strip_suffix(".bin"))
                .is_some_and(|hash| {
                    hash.len() == 32 && hash.bytes().all(|byte| byte.is_ascii_hexdigit())
                })
        })
        .ok_or("Invalid saved plug-in state")?;
    let state = read_hosted_plugin_state(session.document(), plugin, reference)
        .map_err(|_| "The saved plug-in state could not be read")?;
    Ok(state.as_bytes().to_vec())
}
