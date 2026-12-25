// SPDX-License-Identifier: AGPL-3.0-only

use std::{borrow::Cow, io::Read, str::FromStr};

use ndms_plugins::{PluginError, PluginId, PluginState};
use serde_json::{Value, json};

use crate::device;
use crate::edit::{Candidate, list, object};
use crate::{DeviceId, DeviceKind, SessionError, TrackId};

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
) -> Result<(), SessionError> {
    if !matches!(plugin, PluginId::Vst3(_)) {
        return Err(SessionError::InvalidEdit("hosted instruments require VST3"));
    }
    let index = edit.track_index(track)?;
    device::insert_instrument(
        edit,
        index,
        json!({"kind":-1,"pluginId":plugin,"bypassed":true}),
    )
}

fn supports(node: &Value, kind: DeviceKind, plugin: PluginId) -> bool {
    match kind {
        DeviceKind::Audio => node["builtinKind"].as_i64() == Some(-1),
        DeviceKind::Instrument => {
            node["kind"].as_i64() == Some(-1) && matches!(plugin, PluginId::Vst3(_))
        }
        DeviceKind::Midi => false,
    }
}

impl crate::ProjectSession {
    /// Resolve a live hosted device. Instruments have no audio insert slot.
    pub fn hosted_device(
        &self,
        track: TrackId,
        device: DeviceId,
        plugin: PluginId,
    ) -> Option<(Option<usize>, &Value)> {
        let pos = self.current.ids.device_position(device)?;
        if self.track_index(track)? != pos.track {
            return None;
        }
        let node = device::node(self.document().manifest(), pos);
        if !supports(node, pos.kind, plugin) || id(node).ok()?? != plugin {
            return None;
        }
        Some(((pos.kind == DeviceKind::Audio).then_some(pos.index), node))
    }
}

pub(crate) fn insert(
    edit: &mut Candidate<'_>,
    track: TrackId,
    index: usize,
    plugin_id: PluginId,
) -> Result<(), SessionError> {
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
    let effect = json!({"builtinKind":-1,"pluginId":plugin_id,"bypassed":true,"params":[]});
    list(&mut edit.manifest["tracks"][track], "devices")?.insert(index, effect);
    edit.ids.0[track]
        .device_chain_mut(DeviceKind::Audio)
        .insert(index, DeviceId::new());
    Ok(())
}

pub(crate) fn set_state(
    edit: &mut Candidate<'_>,
    device_id: DeviceId,
    expected: Option<Option<&str>>,
    bytes: &[u8],
) -> Result<(), SessionError> {
    let position = device::position(edit, device_id)?;
    let node = device::get(edit, position);
    let plugin = id(node)?.ok_or(SessionError::InvalidEdit("plugin is not approved"))?;
    if !supports(node, position.kind, plugin) {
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
    if bytes.len() > 32 * 1024
        || (plugin == PluginId::AppleLowPass
            && (bytes.len() < 40 || !bytes.starts_with(b"bplist00")))
    {
        return Err(PluginError::InvalidState.into());
    }
    PluginState::from_bytes(plugin, bytes.to_vec())?;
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
    object(device::get_mut(edit, position)?, "plugin device")?
        .insert("state".into(), json!(reference));
    Ok(())
}
