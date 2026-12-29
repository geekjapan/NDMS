// SPDX-License-Identifier: AGPL-3.0-only
// Wire shapes adapted from Nota DAW, Copyright (c) 2026 Nota DAW Team and contributors.

use ndms_session::{DeviceId, Stamp};
use serde::{Deserialize, Serialize};
use serde_json::Value;
#[cfg(feature = "worker")]
use serde_json::json;

use crate::{Fingerprint, ScriptError, ScriptRun, ToolAccess, wire::RunMode};

pub(crate) const MAX_BYTES: usize = crate::wire::MAX_RESPONSE;
pub(crate) const READ_OPERATIONS: &[(&str, &[&str])] = &[
    ("list_user_tools", &[]),
    ("read_user_tool", &["id"]),
    ("read_custom_device", &["trackId", "deviceIndex"]),
    ("get_plugin_state", &["trackId", "deviceIndex"]),
];

pub(crate) type PublicationCheck = Box<dyn Fn() -> bool + Send>;

pub(crate) fn check(publication: Option<&(dyn Fn() -> bool + Send)>) -> Result<(), ScriptError> {
    if publication.is_some_and(|is_current| !is_current()) {
        return Err(ScriptError::Input("reviewed sources are no longer shared"));
    }
    Ok(())
}

/// The single owner-selected script. Source and any declaration come from the reviewed version.
#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct SharedUserToolSource {
    pub id: String,
    pub name: String,
    pub patch: bool,
    pub draft: Option<SharedUserToolDraft>,
    pub source: String,
    pub declaration: Option<SharedUserToolDeclaration>,
}

/// The proposal that waits beside the selected script.
#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct SharedUserToolDraft {
    pub source: String,
    pub request: String,
}

#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct SharedUserToolDeclaration {
    pub slug: String,
    pub can: ToolAccess,
    pub json: String,
}

impl SharedUserToolSource {
    fn valid(&self) -> bool {
        self.id.len() == 36
            && uuid::Uuid::parse_str(&self.id).is_ok()
            && (1..=256).contains(&self.name.len())
            && Fingerprint::of(&self.source).is_ok()
            && self.draft.as_ref().is_none_or(|draft| {
                draft.request.len() <= 4 * 1024 && Fingerprint::of(&draft.source).is_ok()
            })
            && match &self.declaration {
                Some(declaration) => declaration.valid(),
                None => !self.patch,
            }
    }
}

impl SharedUserToolDeclaration {
    fn valid(&self) -> bool {
        self.can != ToolAccess::Destroy
            && (1..=64).contains(&self.slug.len())
            && self
                .slug
                .bytes()
                .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'_')
            && self.json.len() <= 32 * 1024
            && serde_json::from_str::<Value>(&self.json).is_ok_and(|v| v.is_object())
    }
}

/// A Custom audio effect's owner-shared view. Unreviewed source must remain absent.
#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct SharedCustomDeviceSource {
    pub device: DeviceId,
    pub source: Option<String>,
    pub state: SharedCustomDeviceState,
    pub params: Vec<String>,
}

#[derive(Clone, Copy, Deserialize, Serialize)]
pub enum SharedCustomDeviceState {
    #[serde(rename = "running")]
    Running,
    #[serde(rename = "no program")]
    NoProgram,
    #[serde(rename = "untrusted")]
    Untrusted,
    #[serde(rename = "stopped by a fault")]
    Faulted,
}

#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct SourceSnapshot {
    tool: Option<SharedUserToolSource>,
    devices: Vec<SharedCustomDeviceSource>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    insert: Option<SavedInsert>,
}

#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct SavedInsert {
    device: DeviceId,
    track: u32,
    slot: i32,
    base64: String,
}

impl SourceSnapshot {
    pub(crate) fn draft_target(&self, id: &str, patch: bool) -> bool {
        self.tool
            .as_ref()
            .is_some_and(|item| item.id == id && item.patch == patch && item.draft.is_none())
    }

    pub(crate) fn device_draft_target(
        &self,
        project: &crate::ProjectView,
        track: u32,
        slot: usize,
    ) -> bool {
        project
            .tracks
            .iter()
            .find(|row| row.id == track)
            .and_then(|row| row.audio_devices.0.as_ref()?.get(slot))
            .is_some_and(|device| {
                custom_audio(device)
                    && self
                        .devices
                        .iter()
                        .any(|grant| Some(grant.device) == device.id && grant.source.is_some())
            })
    }

    #[cfg(feature = "worker")]
    pub(crate) fn has_device_source(&self) -> bool {
        self.devices.iter().any(|device| device.source.is_some())
    }

    #[cfg(feature = "worker")]
    pub(crate) fn shares_instrument(&self) -> bool {
        self.insert.as_ref().is_some_and(|state| state.slot == -1)
    }

    fn valid(&self) -> bool {
        self.tool.as_ref().is_none_or(SharedUserToolSource::valid)
            && self.insert.as_ref().is_none_or(|state| {
                self.devices.is_empty()
                    && self.tool.is_none()
                    && state.base64.len() <= 32_768usize.div_ceil(3) * 4
                    && state.base64.len().is_multiple_of(4)
                    && state
                        .base64
                        .bytes()
                        .all(|b| b.is_ascii_alphanumeric() || b"+/=".contains(&b))
            })
            && self.devices.len() <= 8
            && self.devices.iter().enumerate().all(|(index, effect)| {
                self.devices[..index]
                    .iter()
                    .all(|other| other.device != effect.device)
                    && effect.source.as_ref().is_none_or(|source| {
                        !matches!(effect.state, SharedCustomDeviceState::Untrusted)
                            && source.len() <= 64 * 1024
                            && !source.contains('\0')
                    })
                    && effect.params.len() <= 64
                    && effect.params.iter().all(|param| param.len() <= 256)
            })
    }
}

impl ScriptRun {
    /// Attach reviewed, already available source to an approved local run at the captured revision.
    pub fn with_shared_sources(
        self,
        stamp: Stamp,
        tool: Option<SharedUserToolSource>,
        devices: Vec<SharedCustomDeviceSource>,
        is_current: impl Fn() -> bool + Send + 'static,
    ) -> Result<Self, ScriptError> {
        self.with_reviewed_snapshot(
            stamp,
            SourceSnapshot {
                tool,
                devices,
                insert: None,
            },
            is_current,
        )
    }

    /// Bind an explicitly reviewed, saved plug-in state to its current slot for just this invocation.
    pub fn with_saved_insert_state(
        self,
        stamp: Stamp,
        device: DeviceId,
        base64: String,
        is_current: impl Fn() -> bool + Send + 'static,
    ) -> Result<Self, ScriptError> {
        let (track, slot) = self
            .request
            .project
            .tracks
            .iter()
            .find_map(|track| {
                if track.hosted_instrument == Some(device) {
                    return Some((track.id, -1));
                }
                let slot = track
                    .audio_devices
                    .0
                    .as_ref()?
                    .iter()
                    .position(|d| d.id == Some(device) && d.hosted)?;
                Some((track.id, i32::try_from(slot).ok()?))
            })
            .ok_or(ScriptError::Input(
                "saved state is not for a current plug-in",
            ))?;
        self.with_reviewed_snapshot(
            stamp,
            SourceSnapshot {
                tool: None,
                devices: vec![],
                insert: Some(SavedInsert {
                    device,
                    track,
                    slot,
                    base64,
                }),
            },
            is_current,
        )
    }

    fn with_reviewed_snapshot(
        mut self,
        stamp: Stamp,
        view: SourceSnapshot,
        is_current: impl Fn() -> bool + Send + 'static,
    ) -> Result<Self, ScriptError> {
        if self.stamp != stamp || !matches!(self.request.mode, RunMode::Run) {
            return Err(ScriptError::Input(
                "reviewed sources are unavailable for this script run",
            ));
        }
        check(Some(&is_current))?;

        if !view.valid() {
            return Err(ScriptError::Input("invalid reviewed source snapshot"));
        }
        let available = self
            .request
            .project
            .tracks
            .iter()
            .flat_map(|track| track.audio_devices.0.iter().flatten());
        if view.devices.iter().any(|entry| {
            !available
                .clone()
                .any(|device| custom_audio(device) && device.id == Some(entry.device))
        }) {
            return Err(ScriptError::Input(
                "reviewed source is not for a current Custom audio effect",
            ));
        }
        let snapshot = serde_json::to_string(&view)?;
        if snapshot.len() > MAX_BYTES {
            return Err(ScriptError::Input(
                "reviewed sources exceed the script snapshot limit",
            ));
        }
        self.request.project.shared_sources = Some(snapshot);
        self.source_publication = Some(Box::new(is_current));
        Ok(self)
    }
}

fn custom_audio(device: &crate::project_view::Device) -> bool {
    !device.hosted && device.kind == 28
}

impl SourceSnapshot {
    pub(crate) fn decode(snapshot: &str) -> Result<Self, &'static str> {
        let view: Self =
            serde_json::from_str(snapshot).map_err(|_| "invalid reviewed source snapshot")?;
        view.valid()
            .then_some(view)
            .ok_or("invalid reviewed source snapshot")
    }
}

#[cfg(feature = "worker")]
impl SourceSnapshot {
    pub(crate) fn provides(&self, operation: &str) -> bool {
        match operation {
            "list_user_tools" | "read_user_tool" => self.tool.is_some(),
            "read_custom_device" => !self.devices.is_empty(),
            "get_plugin_state" => self.insert.is_some(),
            _ => false,
        }
    }

    pub(crate) fn query(
        &self,
        operation: &str,
        args: Value,
        project: &crate::project_view::ProjectView,
    ) -> Result<Value, &'static str> {
        if !args.is_object() {
            return Err("expected reviewed source query arguments");
        }
        match operation {
            "list_user_tools" | "read_user_tool" => {
                let tool = self.tool.as_ref().ok_or("No approved user tool source")?;
                let declaration = tool.declaration.as_ref();
                if operation == "list_user_tools" {
                    if !args.as_object().is_some_and(|fields| fields.is_empty()) {
                        return Err("expected empty user tool list arguments");
                    }
                    return Ok(json!([{
                        "id": tool.id, "name": tool.name, "slug": declaration.map(|item| &item.slug),
                        "kind": if tool.patch { "toolPatch" } else { "script" },
                        "can": declaration.map(|item| item.can),
                        "enabled": true, "trust": "allowed", "hasDraft": tool.draft.is_some(),
                    }]));
                }
                #[derive(Deserialize)]
                #[serde(deny_unknown_fields)]
                struct ToolQuery {
                    id: Option<String>,
                }
                let ToolQuery { id } =
                    serde_json::from_value(args).map_err(|_| "expected optional id")?;
                if id
                    .as_deref()
                    .filter(|id| !id.is_empty())
                    .is_some_and(|id| !id.eq_ignore_ascii_case(&tool.id))
                {
                    return Err("No approved user tool source for this id");
                }
                Ok(json!({
                    "id": tool.id, "name": tool.name, "source": tool.source,
                    "draftSource": tool.draft.as_ref().map(|draft| &draft.source),
                    "draftRequest": tool.draft.as_ref().map(|draft| &draft.request),
                    "declarationJson": declaration.map(|item| &item.json),
                }))
            }
            "read_custom_device" | "get_plugin_state" => {
                #[derive(Deserialize)]
                #[serde(rename_all = "camelCase", deny_unknown_fields)]
                struct DeviceQuery {
                    track_id: u32,
                    device_index: i32,
                }
                let DeviceQuery {
                    track_id,
                    device_index,
                } = serde_json::from_value(args).map_err(|_| "expected trackId and deviceIndex")?;
                let track = project
                    .tracks
                    .iter()
                    .find(|track| track.id == track_id)
                    .ok_or("Unknown track")?;
                let device = usize::try_from(device_index)
                    .ok()
                    .and_then(|slot| track.audio_devices.0.as_ref()?.get(slot));
                if operation == "get_plugin_state" {
                    let grant = self
                        .insert
                        .as_ref()
                        .filter(|v| {
                            v.track == track_id
                                && v.slot == device_index
                                && match device_index {
                                    -1 => track.hosted_instrument == Some(v.device),
                                    _ => device.is_some_and(|d| d.hosted && d.id == Some(v.device)),
                                }
                        })
                        .ok_or("This plug-in state was not shared")?;
                    return Ok(json!(grant.base64));
                }
                let device = device.ok_or("Unknown insert")?;
                if !custom_audio(device) {
                    return Err("The selected insert is not a Custom audio effect");
                }
                let effect = self
                    .devices
                    .iter()
                    .find(|entry| Some(entry.device) == device.id)
                    .ok_or("No current approved source for this device")?;
                Ok(json!({
                    "trackId": track_id, "deviceIndex": device_index, "source": effect.source,
                    "draft": null, "state": effect.state, "params": effect.params,
                }))
            }
            _ => Err("unknown reviewed source operation"),
        }
    }
}
