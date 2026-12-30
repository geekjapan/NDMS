// SPDX-License-Identifier: AGPL-3.0-only

use std::{borrow::Cow, io::Read, str::FromStr};

use ndms_plugins::{PluginError, PluginId, PluginState};
use ndms_project::ProjectDocument;
use serde_json::{Value, json};

use crate::device::{self, Location};
use crate::edit::{Candidate, list, object};
use crate::{DeviceId, DeviceKind, HostedEffect, SessionError, TrackId, identity::Identities};

mod nota_plugin;
mod vst3_recovery;
pub use nota_plugin::NotaPlugin;

/// The largest plug-in state that NDMS sends to a plug-in.
pub(crate) const STATE_LIMIT: usize = PluginState::MAX_BYTES;

pub(crate) fn id(node: &Value) -> Result<Option<PluginId>, SessionError> {
    match node.get("pluginId").filter(|value| !value.is_null()) {
        None => Ok(None),
        Some(value) => {
            let value = value
                .as_str()
                .ok_or(SessionError::MalformedField("pluginId"))?;
            Ok(Some(PluginId::from_str(value)?))
        }
    }
}

pub(crate) fn insert_instrument(
    edit: &mut Candidate<'_>,
    track: TrackId,
    plugin: PluginId,
    name: Option<&str>,
) -> Result<(), SessionError> {
    if !plugin.supports_role(true) {
        return Err(SessionError::InvalidEdit(
            "hosted instruments require a binary plugin",
        ));
    }
    let index = edit.track_index(track)?;
    let mut instrument = json!({"kind":-1,"pluginId":plugin,"bypassed":true});
    if let Some(name) = name.filter(|name| !name.trim().is_empty()) {
        instrument["pluginName"] = json!(name);
    }
    device::insert_instrument(edit, index, instrument)
}

pub(crate) fn supports(node: &Value, kind: DeviceKind, plugin: PluginId) -> bool {
    match kind {
        DeviceKind::Audio => {
            node["builtinKind"].as_i64() == Some(-1) && plugin.supports_role(false)
        }
        DeviceKind::Instrument => node["kind"].as_i64() == Some(-1) && plugin.supports_role(true),
        DeviceKind::Midi => false,
    }
}

/// Resolve a root hosted effect and require the plug-in identity expected by its owner.
pub(crate) fn effect_at<'a>(
    manifest: &'a Value,
    ids: &Identities,
    effect: HostedEffect,
    plugin: PluginId,
) -> Option<(Option<usize>, usize, &'a Value)> {
    let (track, index, node) = match effect {
        HostedEffect::Track(device) => {
            let pos = ids.device_position(device)?;
            if pos.kind != DeviceKind::Audio {
                return None;
            }
            (Some(pos.track), pos.index, device::node(manifest, pos))
        }
        HostedEffect::Master(index) => (None, index, manifest["master"]["devices"].get(index)?),
    };
    (supports(node, DeviceKind::Audio, plugin) && id(node).ok()?? == plugin)
        .then_some((track, index, node))
}

pub(crate) fn automation_at<'a>(
    manifest: &'a Value,
    ids: &Identities,
    device: DeviceId,
    plugin: PluginId,
) -> Option<(Option<usize>, Option<usize>, &'a Value)> {
    if let Some(index) = ids.master_audio_device_index(device) {
        let (_, _, node) = effect_at(manifest, ids, HostedEffect::Master(index), plugin)?;
        return Some((None, Some(index), node));
    }
    let pos = ids.device_position(device)?;
    let node = device::node(manifest, pos);
    if !supports(node, pos.kind, plugin) || id(node).ok()?? != plugin {
        return None;
    }
    let slot = (pos.kind == DeviceKind::Audio).then_some(pos.index);
    Some((Some(pos.track), slot, node))
}

impl crate::ProjectSession {
    /// Master has no track ID. A track instrument has no insert slot.
    pub fn hosted_automation_device(
        &self,
        device: DeviceId,
        plugin: PluginId,
    ) -> Option<(Option<TrackId>, Option<usize>, &Value)> {
        let (track, slot, node) = automation_at(
            self.document().manifest(),
            &self.current.ids,
            device,
            plugin,
        )?;
        Some((track.and_then(|index| self.track_id(index)), slot, node))
    }

    pub fn hosted_effect(
        &self,
        effect: HostedEffect,
        plugin: PluginId,
    ) -> Option<(Option<TrackId>, usize, &Value)> {
        let (track, index, node) = effect_at(
            self.document().manifest(),
            &self.current.ids,
            effect,
            plugin,
        )?;
        Some((track.and_then(|track| self.track_id(track)), index, node))
    }

    /// Resolve a live hosted device on a track or Master. Instruments have no audio insert slot.
    pub fn hosted_device(
        &self,
        track: TrackId,
        device: DeviceId,
        plugin: PluginId,
    ) -> Option<(Option<usize>, &Value)> {
        let (owner, slot, node) = self.hosted_automation_device(device, plugin)?;
        (owner.unwrap_or(TrackId::MASTER) == track).then_some((slot, node))
    }
}

pub(crate) fn insert(
    edit: &mut Candidate<'_>,
    track: TrackId,
    index: usize,
    plugin_id: PluginId,
    name: Option<&str>,
) -> Result<(), SessionError> {
    if track == TrackId::MASTER {
        if index != edit.ids.master_audio_devices_mut().len() {
            return Err(SessionError::InvalidEdit(
                "Master plug-ins are added at the end",
            ));
        }
        return append_master(edit, plugin_id, name.unwrap_or_default());
    }
    let effect = effect_row(plugin_id, name)?;
    let track = edit.track_index(track)?;
    let count = edit.ids.0[track].devices(DeviceKind::Audio).len();
    if index > count {
        return Err(SessionError::InvalidEdit(
            "plugin destination is out of bounds",
        ));
    }
    if index != count {
        let mapping: Vec<_> = (0..count)
            .map(|old| Some(old + usize::from(old >= index)))
            .collect();
        device::remap(edit, track, DeviceKind::Audio, &mapping)?;
    }
    list(&mut edit.manifest["tracks"][track], "devices")?.insert(index, effect);
    edit.ids.0[track]
        .device_chain_mut(DeviceKind::Audio)
        .insert(index, DeviceId::new());
    Ok(())
}

pub(crate) fn append_master(
    edit: &mut Candidate<'_>,
    plugin_id: PluginId,
    name: &str,
) -> Result<(), SessionError> {
    let effect = effect_row(plugin_id, Some(name))?;
    let master = object(&mut edit.manifest, "project")?
        .entry("master")
        .or_insert_with(|| json!({}));
    if master.is_null() {
        *master = json!({});
    }
    list(master, "devices")?.push(effect);
    edit.ids.master_audio_devices_mut().push(DeviceId::new());
    Ok(())
}

fn effect_row(plugin_id: PluginId, name: Option<&str>) -> Result<Value, SessionError> {
    if !plugin_id.supports_role(false) {
        return Err(SessionError::InvalidEdit(
            "AU instruments require an instrument slot",
        ));
    }
    let mut effect = json!({"builtinKind":-1,"pluginId":plugin_id,"bypassed":true,"params":[]});
    if let Some(name) = name.filter(|name| !name.trim().is_empty()) {
        effect["pluginName"] = json!(name);
    }
    Ok(effect)
}

/// Read a bounded, bundle-relative hosted device state without contacting its binary.
pub fn read_hosted_plugin_state(
    document: &ndms_project::ProjectDocument,
    plugin: PluginId,
    reference: &str,
) -> Result<PluginState, SessionError> {
    if !reference.starts_with("plugin-states/") {
        return Err(SessionError::InvalidEdit("invalid plugin state reference"));
    }
    let path = document.resolve_bundle_file(reference)?;
    let mut bytes = Vec::new();
    std::fs::File::open(path)?
        .take(STATE_LIMIT as u64 + 1)
        .read_to_end(&mut bytes)?;
    Ok(PluginState::from_bytes(plugin, bytes)?)
}

pub(crate) fn validate_state(plugin: PluginId, bytes: &[u8]) -> Result<(), SessionError> {
    if bytes.len() > STATE_LIMIT
        || (plugin.audio_unit_codes().is_some()
            && (bytes.len() < 40 || !bytes.starts_with(b"bplist00")))
    {
        return Err(PluginError::InvalidState.into());
    }
    PluginState::from_bytes(plugin, bytes.to_vec())?;
    Ok(())
}

pub(crate) fn set_state(
    edit: &mut Candidate<'_>,
    device_id: DeviceId,
    expected: Option<Option<&str>>,
    bytes: &[u8],
) -> Result<(), SessionError> {
    let master = edit.ids.master_audio_device_index(device_id);
    let (node, kind) = if let Some(index) = master {
        (
            &edit.manifest["master"]["devices"][index],
            DeviceKind::Audio,
        )
    } else {
        let position = device::position(edit, device_id)?;
        (device::get(edit, position), position.kind)
    };
    let plugin = id(node)?.ok_or(SessionError::InvalidEdit("plugin is not approved"))?;
    if !supports(node, kind, plugin) {
        return Err(SessionError::InvalidEdit("expected a hosted plugin"));
    }
    let reference = match node.get("state").filter(|value| !value.is_null()) {
        None => None,
        Some(value) => value
            .as_str()
            .ok_or(SessionError::MalformedField("state"))
            .map(Some)?,
    }
    .filter(|reference| !reference.is_empty());
    if expected.is_some_and(|expected| expected != reference) {
        return Err(SessionError::InvalidEdit(
            "plugin state changed since it was captured",
        ));
    }
    validate_state(plugin, bytes)?;
    if let Some(reference) = reference {
        let path = edit.document.resolve_bundle_file(reference)?;
        let mut file = std::fs::File::open(path)?;
        let mut original = Vec::with_capacity(bytes.len());
        (&mut file)
            .take(bytes.len() as u64 + 1)
            .read_to_end(&mut original)?;
        if original == bytes {
            return Ok(());
        }
    }
    let (document, reference) = edit.document.with_plugin_state(bytes)?;
    edit.document = Cow::Owned(document);
    let node = if let Some(index) = master {
        &mut edit.manifest["master"]["devices"][index]
    } else {
        device::get_mut(edit, device::position(edit, device_id)?)?
    };
    object(node, "plugin device")?.insert("state".into(), json!(reference));
    Ok(())
}

pub(crate) fn apply_preset(
    edit: &mut Candidate<'_>,
    track: TrackId,
    index: Option<usize>,
    existing: Option<DeviceId>,
    plugin: PluginId,
    name: &str,
    bytes: &[u8],
) -> Result<(), SessionError> {
    if !crate::preset::valid_preset_name(name) {
        return Err(SessionError::InvalidEdit("invalid plug-in preset name"));
    }
    let device = match index {
        Some(index) if track == TrackId::MASTER => edit.ids.master_audio_device_id(index),
        index => {
            let kind = if index.is_some() {
                DeviceKind::Audio
            } else {
                DeviceKind::Instrument
            };
            let track = edit.track_index(track)?;
            let devices = edit.ids.0[track].devices(kind);
            devices.get(index.unwrap_or_default()).copied()
        }
    }
    .ok_or(SessionError::InvalidEdit("missing plug-in preset target"))?;
    let location = Location::resolve(&edit.ids, device)?;
    if existing.is_some_and(|expected| expected != device)
        || id(location.node(&edit.manifest))? != Some(plugin)
    {
        return Err(SessionError::InvalidEdit("plug-in preset target changed"));
    }
    set_state(edit, device, None, bytes)?;
    location.get_mut(edit)?["preset"] = json!(crate::preset::PresetTag::new(
        String::new(),
        name.into(),
        Vec::new()
    ));
    Ok(())
}

/// Read a bounded JPEG envelope for the desktop to decode on demand.
pub fn read_hosted_plugin_preview(document: &ProjectDocument, reference: &str) -> Option<Vec<u8>> {
    document.read_plugin_preview(reference)
}

pub(crate) fn set_preview(
    edit: &mut Candidate<'_>,
    device_id: DeviceId,
    plugin: PluginId,
    bytes: &[u8],
) -> Result<(), SessionError> {
    let track_device = edit.ids.device_position(device_id);
    let master_device = edit.ids.master_audio_device_index(device_id);
    let (kind, node) = match (track_device, master_device) {
        (Some(position), _) => (position.kind, device::get(edit, position)),
        (None, Some(index)) => (
            DeviceKind::Audio,
            &edit.manifest["master"]["devices"][index],
        ),
        (None, None) => return Err(SessionError::UnknownDevice(device_id)),
    };
    if !supports(node, kind, plugin) || id(node)? != Some(plugin) {
        return Err(SessionError::InvalidEdit("hosted plugin identity changed"));
    }
    let previous = node["preview"].as_str().map(str::to_owned);
    let (document, reference) = edit.document.with_plugin_preview(bytes)?;
    if previous.as_deref() == Some(&reference) {
        return Ok(());
    }
    if let Some(previous) = previous {
        edit.state_prune_candidates.insert(previous);
    }
    edit.document = Cow::Owned(document);
    let node = if let Some(position) = track_device {
        device::get_mut(edit, position)?
    } else {
        &mut edit.manifest["master"]["devices"][master_device.expect("resolved master device")]
    };
    object(node, "plugin device")?.insert("preview".into(), json!(reference));
    Ok(())
}

/// Check a prepared hosted automation edit against the approved worker and engine limits.
pub fn validate_hosted_automation(
    document: &ndms_project::ProjectDocument,
    track: Option<usize>,
    slot: impl Into<Option<usize>>,
    plugin: PluginId,
    sample_rate: u32,
    sample_offsets: bool,
    known_parameter: impl Fn(u32) -> bool,
) -> Result<(), SessionError> {
    let manifest = document.manifest();
    let owner = track.map_or(&manifest["master"], |track| &manifest["tracks"][track]);
    let tempo = ndms_transport::TempoMap::from_manifest(manifest)?;
    ndms_plugins::automation::compile(
        owner,
        slot.into(),
        plugin,
        sample_offsets,
        known_parameter,
        |beat| tempo.sample_at(beat, sample_rate),
    )
    .ok_or(SessionError::InvalidEdit(
        "hosted automation cannot be played by the approved worker",
    ))?;
    Ok(())
}
