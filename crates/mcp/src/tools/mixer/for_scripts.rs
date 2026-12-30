// SPDX-License-Identifier: AGPL-3.0-only
// Approved snapshots for a single local script invocation.

use std::sync::{Arc, Mutex, Weak};
use std::{borrow::Cow, collections::BTreeMap};

use ndms_session::{ProjectSession, preset::PresetPatch};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use super::{AudioInputView, EngineDiagnosticsView, MeterView, scene_count};
use crate::{Toolsets, local_catalog::LocalCatalogs, tools};

#[derive(Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ControllerReadSnapshot {
    pub devices: Value,
    pub controllers: Value,
    pub profiles: Value,
    pub mappings: Value,
    pub activity: Value,
    pub focus: Value,
}

pub type SharedMidiInputRoute = (String, String, String, &'static str);
pub type SharedMidiOutputRoute = (String, String, String);

pub struct LiveReadPublication {
    output: Option<(crate::SelectedMidiOutput, crate::ScriptMidiAccess)>,
    midi_inputs: Vec<crate::SelectedMidiInput>,
    controller: Option<ControllerReadSnapshot>,
    owner: Weak<Mutex<LocalCatalogs>>,
    lease: Weak<()>,
    edit_lease: Weak<()>,
    meters: Option<Arc<MeterView>>,
    inputs: Option<Arc<AudioInputView>>,
    diagnostics: Option<EngineDiagnosticsView>,
    scenes: Option<usize>,
    fonts: Option<Arc<[String]>>,
    presets: Option<Arc<crate::presets::UserPresets>>,
    user_preset_edits_granted: bool,
    plugins: Option<Arc<crate::plugin_tools::PluginPublication>>,
    plugin_project_edit_granted: bool,
    plugin_automation: Option<crate::automation_controls::ScriptAutomation>,
    rack_plugins: Option<crate::plugin_tools::ScriptRackPlugins>,
    downloads: Option<(Arc<crate::DownloadCatalog>, Toolsets)>,
    models: Option<Value>,
}

impl LiveReadPublication {
    pub(crate) fn capture(
        owner: &Arc<Mutex<LocalCatalogs>>,
        session: &ProjectSession,
        tools: Toolsets,
        controller: Option<ControllerReadSnapshot>,
    ) -> Option<Self> {
        let state = owner.lock().expect("MCP catalog lock");
        let stamp = session.stamp();
        let mixer = tools.includes("mixer");
        let settings = tools.includes("settings");
        let host = &state.host;
        let controller = controller.filter(|_| {
            host.script_controllers == Some(stamp.generation)
                && host.controllers.share
                && tools.includes("controllers")
                && tools.includes("scripting")
        });
        let output = host
            .script_output
            .as_ref()
            .filter(|(generation, _, _)| *generation == stamp.generation)
            .map(|(_, port, access)| (port.clone(), *access));
        let midi_inputs = if output.is_some() {
            state
                .midi_routes
                .as_ref()
                .filter(|view| view.generation == stamp.generation)
                .map(|view| view.selected_inputs.clone())
                .unwrap_or_default()
        } else {
            Vec::new()
        };
        let shared = host.script_catalogs == Some(stamp.generation);
        let fonts = host
            .system_fonts
            .as_ref()
            .filter(|_| shared && settings)
            .cloned();
        let presets = host
            .user_presets
            .as_ref()
            .filter(|_| shared && tools.includes("library"))
            .cloned();
        let plugins = host
            .plugins
            .as_ref()
            .filter(|p| shared && tools.includes("plugins") && p.generation == stamp.generation)
            .cloned();
        let plugin_automation = host
            .automation
            .as_ref()
            .filter(|_| {
                host.script_hosted_automation == Some(stamp.generation)
                    && tools.includes("arrangement")
                    && tools.includes("scripting")
            })
            .and_then(|grant| grant.for_scripts(session));
        let rack_plugins = plugins
            .as_ref()
            .and_then(|plugins| plugins.script_rack_plugins(session));
        let downloads = host
            .catalog
            .as_ref()
            .filter(|_| {
                shared
                    && ["library", "skills", "plugins"]
                        .iter()
                        .any(|s| tools.includes(s))
            })
            .map(|catalog| (Arc::clone(catalog), tools));
        let models = (shared && tools.includes("ai") && state.models_visible())
            .then(|| state.query("list_ai_models", &Value::Null).ok())
            .flatten();
        let meters = state
            .meters
            .as_ref()
            .filter(|v| mixer && v.stamp == stamp)
            .cloned();
        let inputs = state
            .audio_inputs
            .as_ref()
            .filter(|v| mixer && v.stamp == stamp)
            .cloned();
        let diagnostics = state.diagnostics.filter(|v| settings && v.stamp == stamp);
        if output.is_none()
            && controller.is_none()
            && meters.is_none()
            && inputs.is_none()
            && diagnostics.is_none()
            && fonts.is_none()
            && presets.is_none()
            && plugins.is_none()
            && plugin_automation.is_none()
            && downloads.is_none()
            && models.is_none()
        {
            return None;
        }
        Some(Self {
            output,
            midi_inputs,
            controller,
            owner: Arc::downgrade(owner),
            lease: Arc::downgrade(&state.host.live_lease),
            edit_lease: Arc::downgrade(&state.host.midi_edit_lease),
            fonts,
            presets,
            user_preset_edits_granted: host.script_user_preset_edits == Some(stamp.generation),
            plugins,
            plugin_project_edit_granted: host.script_plugin_edits == Some(stamp.generation),
            plugin_automation,
            rack_plugins,
            downloads,
            models,
            meters,
            inputs,
            diagnostics,
            scenes: diagnostics.and_then(|_| scene_count(session.document().manifest()).ok()),
        })
    }

    pub fn is_current(&self) -> bool {
        self.owner.upgrade().is_some_and(|owner| {
            let state = owner.lock().expect("MCP catalog lock");
            std::ptr::eq(self.lease.as_ptr(), Arc::as_ptr(&state.host.live_lease))
        })
    }

    /// Shared MIDI input and output ports visible to scripts under the current grant (F2315-7).
    /// Returns `(inputs, outputs)` where each input is `(project_uid, handle, name, availability)`
    /// and each output is `(project_uid, handle, name)`.
    pub fn shared_midi_routes(&self) -> (Vec<SharedMidiInputRoute>, Vec<SharedMidiOutputRoute>) {
        if !self.is_current() {
            return (Vec::new(), Vec::new());
        }
        let Some((port, _)) = &self.output else {
            return (Vec::new(), Vec::new());
        };
        let inputs = self
            .midi_inputs
            .iter()
            .map(|input| {
                let availability = match input.availability {
                    crate::MidiInputAvailability::Available => "available",
                    crate::MidiInputAvailability::OverLimit => "over-limit",
                    crate::MidiInputAvailability::Missing => "missing",
                    crate::MidiInputAvailability::Ambiguous => "ambiguous",
                };
                (
                    input.project_uid.clone(),
                    format!("midi-input-{}", input.handle),
                    crate::tools::midi_routes::midi_input_name(&input.name).to_owned(),
                    availability,
                )
            })
            .collect();
        let output_name = if port.name.trim().is_empty()
            || port.name.len() > 120
            || port
                .name
                .chars()
                .any(|ch| ch.is_control() || matches!(ch, '/' | '\\'))
        {
            ndms_session::ExternalMidiDestination::SELECTED_OUTPUT.to_owned()
        } else {
            port.name.clone()
        };
        let outputs = vec![(port.project_uid.clone(), port.handle(), output_name)];
        (inputs, outputs)
    }

    /// Host-only binding. No native port identifier crosses the script worker boundary.
    pub fn editable_midi_output(&self) -> Option<(String, String)> {
        let (port, crate::ScriptMidiAccess::Edit) = self.output.as_ref()? else {
            return None;
        };
        (self.is_current() && self.edit_lease.strong_count() != 0)
            .then(|| (port.handle(), port.project_uid.clone()))
    }

    /// Only the insert chosen for this run, under both catalog and saved-state grants.
    pub fn selected_insert_state(
        &self,
        session: &ProjectSession,
        device: ndms_session::DeviceId,
    ) -> Result<String, String> {
        session.audio_device_slot(device).ok_or("Unknown insert")?;
        Ok(self.selected_plugin_state(session, device)?.base64())
    }

    pub fn selected_plugin_state(
        &self,
        session: &ProjectSession,
        device: ndms_session::DeviceId,
    ) -> Result<crate::ScriptPluginState, String> {
        let denied = "No current permission to read this plug-in state";
        let grant = self
            .plugins
            .as_ref()
            .filter(|p| {
                p.generation == session.stamp().generation
                    && p.enabled("get_plugin_state")
                    && self.is_current()
            })
            .ok_or(denied)?;
        let address = if let Some((track, slot)) = session.audio_device_slot(device) {
            crate::PluginAddress {
                track: session.track_id(track).ok_or(denied)?,
                audio_index: Some(slot),
            }
        } else {
            let tracks = session.document().manifest()["tracks"]
                .as_array()
                .ok_or(denied)?;
            let track = (0..tracks.len())
                .find(|&i| {
                    session.device_id_at_track_index(i, ndms_session::DeviceKind::Instrument, 0)
                        == Some(device)
                })
                .and_then(|i| session.track_id(i))
                .ok_or(denied)?;
            crate::PluginAddress {
                track,
                audio_index: None,
            }
        };
        let (current, plugin, node) = grant.target(address, session)?;
        if current != device {
            return Err(denied.into());
        }
        let bytes = crate::plugin_tools::saved_bytes(session, plugin, node)?;
        if bytes.len() > crate::plugin_tools::MAX_SCRIPT_STATE {
            return Err("This plug-in state is too large for a local script".into());
        }
        Ok(crate::ScriptPluginState {
            lease: self.lease.clone(),
            device,
            plugin,
            bytes,
        })
    }

    pub fn snapshot(&self) -> Result<String, String> {
        self.encode(false, false, usize::MAX)
    }

    /// Keep independent reads in a saved-state run without requiring the whole catalog to fit.
    pub fn snapshot_for_selected_state(&self, max_bytes: usize) -> Result<String, String> {
        if max_bytes < 2 {
            return Err("A live snapshot needs room for an empty object".into());
        }
        self.encode(false, false, max_bytes)
    }

    /// Include owner-approved plug-in project edits for a direct local run.
    pub fn snapshot_with_plugin_project_edits(&self, max_bytes: usize) -> Result<String, String> {
        let snapshot = self.encode(true, false, max_bytes)?;
        if snapshot.len() > max_bytes {
            return self.snapshot();
        }
        Ok(snapshot)
    }

    /// Include separately approved catalog edits for a direct local run.
    pub fn snapshot_with_catalog_project_edits(
        &self,
        max_bytes: usize,
    ) -> Result<(String, bool), String> {
        if self.user_preset_edits_granted && self.presets.is_some() {
            let snapshot = self.encode(true, true, max_bytes)?;
            if snapshot.len() <= max_bytes {
                return Ok((snapshot, true));
            }
        }
        self.snapshot_with_plugin_project_edits(max_bytes)
            .map(|snapshot| (snapshot, false))
    }

    /// Resolve a worker's opaque reference against the current host publication.
    pub fn user_preset_patch(&self, reference: &str) -> Option<PresetPatch> {
        (self.user_preset_edits_granted && self.is_current()).then_some(())?;
        self.presets.as_ref()?.patch(reference).cloned()
    }

    fn encode(
        &self,
        include_plugin_edits: bool,
        include_user_preset_edits: bool,
        max_bytes: usize,
    ) -> Result<String, String> {
        if !self.is_current() {
            return Err("Live engine data is no longer shared".into());
        }
        let mut view = LiveReadSnapshot {
            outputs: self.output.as_ref().map(|(port, _)| port.listing()),
            controller: self.controller.clone(),
            fonts: self.fonts.as_deref().map(|names| json!(names)),
            presets: self.presets.as_ref().map(|p| p.script_listing()),
            user_preset_edits: self
                .presets
                .as_ref()
                .filter(|_| include_user_preset_edits && self.user_preset_edits_granted)
                .map(|p| p.script_patches()),
            plugins: self.plugins.as_ref().map(|p| p.listing()),
            plugin_project_edits: (include_plugin_edits
                && self.plugin_project_edit_granted
                && self.plugins.is_some())
            .then_some(true),
            plugin_automation: self
                .plugin_automation
                .as_ref()
                .filter(|_| include_plugin_edits)
                .cloned(),
            rack_plugins: self
                .rack_plugins
                .as_ref()
                .filter(|_| include_plugin_edits && self.plugin_project_edit_granted)
                .cloned(),
            downloads: self
                .downloads
                .as_ref()
                .and_then(|(v, tools)| v.for_scripts(tools)),
            models: self.models.clone(),
            master: self.meters.as_ref().map(|v| json!(v.master)),
            tracks: self.meters.as_ref().map(|v| json!(v.tracks)),
            inputs: self.inputs.as_ref().map(|v| v.listing()),
            engine: self
                .diagnostics
                .zip(self.scenes)
                .map(|(view, count)| view.info(count)),
            cpu: self
                .diagnostics
                .and_then(|v| v.cpu_load)
                .map(|cpu| json!(cpu)),
        };
        // Stop at the run budget before a large table can displace independent grants.
        while view.plugin_automation.is_some() {
            let mut out = LimitedSnapshot {
                bytes: Vec::new(),
                limit: max_bytes,
            };
            match serde_json::to_writer(&mut out, &view) {
                Ok(()) => return String::from_utf8(out.bytes).map_err(|e| e.to_string()),
                Err(e) if e.io_error_kind() == Some(std::io::ErrorKind::WriteZero) => {
                    // A large instrument must not take the shared effects along.
                    view.plugin_automation = view
                        .plugin_automation
                        .and_then(|automation| automation.without_instruments());
                }
                Err(e) => return Err(e.to_string()),
            }
        }
        let encode = |v: &LiveReadSnapshot| serde_json::to_string(v).map_err(|e| e.to_string());
        let mut snapshot = encode(&view)?;
        if !include_plugin_edits && snapshot.len() > max_bytes {
            view.plugins = None;
            snapshot = encode(&view)?;
            if snapshot.len() > max_bytes {
                snapshot = encode(&LiveReadSnapshot {
                    controller: view.controller,
                    ..Default::default()
                })?;
                if snapshot.len() > max_bytes {
                    return Ok("{}".into());
                }
            }
        }
        Ok(snapshot)
    }
}

struct LimitedSnapshot {
    bytes: Vec<u8>,
    limit: usize,
}

impl std::io::Write for LimitedSnapshot {
    fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
        if buf.len() > self.limit - self.bytes.len() {
            return Err(std::io::ErrorKind::WriteZero.into());
        }
        self.bytes.extend_from_slice(buf);
        Ok(buf.len())
    }

    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

#[derive(Default, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct LiveReadSnapshot {
    outputs: Option<Value>,
    controller: Option<ControllerReadSnapshot>,
    master: Option<Value>,
    tracks: Option<Value>,
    inputs: Option<Value>,
    engine: Option<Value>,
    cpu: Option<Value>,
    fonts: Option<Value>,
    presets: Option<Value>,
    #[serde(skip_serializing_if = "Option::is_none")]
    user_preset_edits: Option<BTreeMap<String, PresetPatch>>,
    plugins: Option<Value>,
    #[serde(skip_serializing_if = "Option::is_none")]
    plugin_project_edits: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    plugin_automation: Option<crate::automation_controls::ScriptAutomation>,
    #[serde(skip_serializing_if = "Option::is_none")]
    rack_plugins: Option<crate::plugin_tools::ScriptRackPlugins>,
    models: Option<Value>,
    downloads: Option<crate::host_request::ScriptDownloads>,
}

impl LiveReadSnapshot {
    pub fn take_user_preset_edits(&mut self) -> Option<BTreeMap<String, PresetPatch>> {
        self.user_preset_edits.take()
    }

    fn view(&self, name: &str) -> Option<&Value> {
        match name {
            "list_midi_outputs" => self.outputs.as_ref(),
            "list_midi_devices" => Some(&self.controller.as_ref()?.devices),
            "list_controllers" => Some(&self.controller.as_ref()?.controllers),
            "list_controller_profiles" => Some(&self.controller.as_ref()?.profiles),
            "get_midi_mappings" => Some(&self.controller.as_ref()?.mappings),
            "get_midi_activity" => Some(&self.controller.as_ref()?.activity),
            "get_controller_focus" => Some(&self.controller.as_ref()?.focus),
            "get_master_meter" => self.master.as_ref(),
            "get_track_meter" => self.tracks.as_ref(),
            "list_audio_inputs" => self.inputs.as_ref(),
            "get_engine_info" => self.engine.as_ref(),
            "get_cpu_load" => self.cpu.as_ref(),
            "list_system_fonts" => self.fonts.as_ref(),
            "list_ai_models" => self.models.as_ref(),
            "list_user_presets" => self.presets.as_ref(),
            "list_plugins" | "find_plugin" => self.plugins.as_ref(),
            _ => None,
        }
    }

    pub fn provides(&self, name: &str) -> bool {
        self.view(name).is_some() || (name == "list_downloads" && self.downloads.is_some())
    }

    pub fn query(
        &self,
        name: &str,
        mut args: Value,
        has_track: impl FnOnce(u32) -> bool,
    ) -> Result<Cow<'_, Value>, String> {
        tools::catalog(&Toolsets::default())
            .find(|tool| tool.name == name)
            .ok_or("Unknown live read operation")?
            .bind(&mut args)?;
        if name == "list_downloads" {
            return self
                .downloads
                .as_ref()
                .ok_or("Download catalog is not shared")?
                .query(&args)
                .map(Cow::Owned);
        }
        let view = self.view(name).ok_or("Unknown live read operation")?;
        if name == "get_controller_focus"
            && let crate::ControllerAction::Focus {
                port: Some(uid), ..
            } = crate::ControllerAction::parse(name, &args)?
            && !self
                .controller
                .as_ref()
                .and_then(|c| c.devices.as_array())
                .is_some_and(|ports| ports.iter().any(|p| p["uid"] == uid))
        {
            return Err("Controller input is not shared".into());
        }
        if name == "find_plugin" {
            let id = args["identifier"]
                .as_str()
                .and_then(|v| v.parse::<ndms_session::PluginId>().ok());
            let index = id.and_then(|id| {
                let id = id.to_string();
                view.as_array()?.iter().find(|row| row["id"] == id)?["index"].as_i64()
            });
            return Ok(Cow::Owned(json!(index.unwrap_or(-1))));
        }
        if name == "get_track_meter" {
            let id = u32::try_from(u64::from(tools::track_id(&args)?))
                .map_err(|_| "Unknown track id")?;
            if !has_track(id) {
                return Err("Unknown track id".into());
            }
            return view
                .get(id.to_string())
                .map(Cow::Borrowed)
                .ok_or_else(|| "No live meter for this track".into());
        }
        Ok(Cow::Borrowed(view))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{CpuLoad, McpServer, MeterLevels};
    use ndms_project::ProjectDocument;

    #[test]
    fn script_output_is_redacted_scoped_and_withdrawn_with_route_permission() {
        use crate::{MidiRouteView, ScriptMidiAccess, SelectedMidiOutput};
        let session = ProjectSession::new(ProjectDocument::new());
        let generation = session.stamp().generation;
        let route = |handle, allow_output_edit| {
            Some(MidiRouteView {
                generation,
                selected_inputs: Vec::new(),
                selected_outputs: vec![SelectedMidiOutput {
                    handle,
                    project_uid: "private-hardware-key".into(),
                    name: String::new(),
                    allow_edit: allow_output_edit,
                }],
                allow_input_edit: false,
                allow_role_edit: false,
                allow_role_delete: false,
            })
        };
        let mut server = McpServer::start(0).unwrap();
        let share = |server: &mut McpServer, handle, edit| {
            server.set_midi_route_view_and_scripts(route(handle, edit), ScriptMidiAccess::Edit)
        };
        server.set_midi_route_view(route(7, true));
        assert!(server.script_live_publication(&session).is_none());
        share(&mut server, 7, false);
        let list = server.script_live_publication(&session).unwrap();
        assert!(list.editable_midi_output().is_none());
        let raw = list.snapshot().unwrap();
        assert!(!raw.contains("private-hardware-key"));
        let snapshot: LiveReadSnapshot = serde_json::from_str(&raw).unwrap();
        assert_eq!(
            *snapshot
                .query("list_midi_outputs", json!({}), |_| false)
                .unwrap(),
            json!([{"uid":"midi-output-7","name":"Selected MIDI output"}])
        );
        share(&mut server, 7, true);
        assert!(!list.is_current());
        let edit = server.script_live_publication(&session).unwrap();
        assert_eq!(
            edit.editable_midi_output().unwrap(),
            (
                "midi-output-7".to_string(),
                "private-hardware-key".to_string()
            )
        );
        share(&mut server, 7, true);
        assert!(edit.is_current());
        server.set_midi_route_view_and_scripts(route(7, false), ScriptMidiAccess::Suspended);
        assert!(edit.snapshot().is_ok());
        assert!(edit.editable_midi_output().is_none());
        let during = server.script_live_publication(&session).unwrap();
        assert!(during.editable_midi_output().is_none());
        share(&mut server, 7, true);
        assert!(during.snapshot().is_ok());
        assert!(during.editable_midi_output().is_none());
        assert!(edit.editable_midi_output().is_none());
        let edit = server.script_live_publication(&session).unwrap();
        assert!(edit.editable_midi_output().is_some());
        share(&mut server, 8, true);
        assert!(!edit.is_current());
        assert!(edit.editable_midi_output().is_none());
        let edit = server.script_live_publication(&session).unwrap();
        share(&mut server, 8, false);
        assert!(edit.snapshot().is_err());
        let list = server.script_live_publication(&session).unwrap();
        server.set_midi_route_view(None);
        assert!(!list.is_current());
        let mut limited =
            McpServer::start_with_toolsets(0, Toolsets::parse("arrangement").unwrap()).unwrap();
        share(&mut limited, 8, true);
        assert!(limited.script_live_publication(&session).is_none());
    }

    #[test]
    fn live_script_controllers_require_both_grants_and_check_the_requested_port() {
        let session = ProjectSession::new(ProjectDocument::new());
        let generation = session.stamp().generation;
        let views = ControllerReadSnapshot {
            devices: json!([{"uid":"test:Keyboard"}]),
            controllers: json!([{"portUid":"test:Keyboard"}]),
            profiles: json!({"profiles":[],"warnings":[]}),
            activity: json!([{"number":60}]),
            mappings: json!([]),
            focus: json!({"section":"audio"}),
        };
        let capture =
            |server: &McpServer| server.script_live_with_controllers(&session, Some(views.clone()));
        let mut server = McpServer::start(0).unwrap();
        let share = crate::ControllerGrants {
            share: true,
            ..Default::default()
        };
        server.share_controllers_with_scripts(Some(generation));
        server.set_controller_grants(share);
        server.share_catalogs_with_scripts(Some(generation));
        assert!(capture(&server).is_none());
        server.share_controllers_with_scripts(Some(generation + 1));
        assert!(capture(&server).is_none());
        server.share_controllers_with_scripts(Some(generation));
        let publication = capture(&server).unwrap();
        let view: LiveReadSnapshot =
            serde_json::from_str(&publication.snapshot().unwrap()).unwrap();
        let small = publication.snapshot_for_selected_state(32).unwrap();
        assert!(small.len() <= 32);
        let limited: LiveReadSnapshot = serde_json::from_str(&small).unwrap();
        assert!(!limited.provides("get_midi_activity"));
        for (name, expected) in [
            ("list_midi_devices", &views.devices),
            ("list_controllers", &views.controllers),
            ("list_controller_profiles", &views.profiles),
            ("get_midi_activity", &views.activity),
            ("get_midi_mappings", &views.mappings),
            ("get_controller_focus", &views.focus),
        ] {
            assert!(view.provides(name));
            assert_eq!(
                view.query(name, json!({}), |_| false).unwrap().as_ref(),
                expected
            );
        }
        assert!(!view.provides("clear_midi_activity"));
        let focus = |port| view.query("get_controller_focus", json!({"portUid":port}), |_| false);
        assert_eq!(focus("test:Keyboard").unwrap().as_ref(), &views.focus);
        assert!(focus("test:Unknown").is_err());
        server.share_controllers_with_scripts(None);
        server.share_controllers_with_scripts(Some(generation));
        assert!(!publication.is_current());
        let regranted = capture(&server).unwrap();
        server.set_controller_grants(Default::default());
        server.set_controller_grants(share);
        assert!(regranted.snapshot().is_err());
        assert!(capture(&server).is_none());
    }

    #[test]
    fn hosted_automation_for_scripts_requires_its_own_current_grant() {
        use crate::{ApprovedHostedAutomation, automation_controls::AutomationPublication};
        use ndms_session::{Command, DeviceKind, HostedEffect, PluginId};

        let document = ProjectDocument::new();
        let mut manifest = document.manifest().clone();
        let plugin = PluginId::Vst2(55);
        manifest["tracks"] = json!([
            {"type":0,"devices":[{"builtinKind":-1,"pluginId":plugin,"bypassed":false}]},
            {"type":0,"devices":[{"builtinKind":-1,"pluginId":plugin,"bypassed":true}]},
        ]);
        let mut session = ProjectSession::new(document.with_manifest(manifest).unwrap());
        let track = session.track_id(0).unwrap();
        let effect =
            |track| HostedEffect::Track(session.device_id(track, DeviceKind::Audio, 0).unwrap());
        let entry = |effect| {
            ApprovedHostedAutomation::new(
                effect,
                plugin,
                "Synthetic effect".into(),
                48_000,
                true,
                vec![(4, "Mix".into())],
            )
            .unwrap()
        };
        let stamp = session.stamp();
        let published = AutomationPublication {
            stamp,
            reenable: false,
            hosted: vec![
                entry(effect(track)),
                entry(effect(session.track_id(1).unwrap())),
            ],
        };
        let owner = Arc::new(Mutex::new(LocalCatalogs::default()));
        let capture = |session: &ProjectSession, tools| {
            LiveReadPublication::capture(&owner, session, tools, None)
        };
        let share = |generation| {
            owner
                .lock()
                .unwrap()
                .host
                .set_script_hosted_automation(generation)
        };
        let publish = |grant| owner.lock().unwrap().host.set_automation(grant);
        let tools = Toolsets::default();
        publish(Some(published.clone()));
        assert!(capture(&session, tools).is_none());
        share(Some(stamp.generation));
        assert!(capture(&session, Toolsets::parse("arrangement").unwrap()).is_none());
        let live = capture(&session, tools).unwrap();
        let read_only = live.snapshot().unwrap();
        assert!(!read_only.contains("plugin_automation"));
        assert_eq!(
            live.snapshot_with_plugin_project_edits(read_only.len())
                .unwrap(),
            read_only
        );
        let direct: Value =
            serde_json::from_str(&live.snapshot_with_plugin_project_edits(usize::MAX).unwrap())
                .unwrap();
        assert_eq!(
            direct["plugin_automation"],
            json!({
                "stamp": stamp, "effects": [{
                    "track":track,"slot":0,"effect":effect(track),"plugin":plugin,
                    "name":"Synthetic effect","parameters":[[4,"Mix"]],
                }],
            })
        );
        publish(Some(published.clone()));
        assert!(live.is_current());
        publish(None);
        publish(Some(published));
        assert!(!live.is_current());
        let renewed = capture(&session, tools).unwrap();
        share(None);
        share(Some(stamp.generation));
        assert!(!renewed.is_current());

        let large = ApprovedHostedAutomation::new(
            effect(track),
            plugin,
            "Large catalog".into(),
            48_000,
            true,
            (0..3072).map(|id| (id, "x".repeat(256))).collect(),
        )
        .unwrap();
        publish(Some(AutomationPublication {
            stamp,
            reenable: false,
            hosted: vec![large],
        }));
        let live = capture(&session, tools).unwrap();
        assert_eq!(live.snapshot().unwrap(), read_only);
        assert_eq!(
            live.snapshot_with_catalog_project_edits(768 * 1024)
                .unwrap(),
            (read_only, false)
        );
        session
            .apply(stamp, &[Command::SetMasterVolume { volume: 0.66 }])
            .unwrap();
        assert!(capture(&session, tools).is_none());
    }

    #[test]
    fn f1659_scripts_see_shared_rack_plug_ins_only_under_their_edit_grant() {
        use crate::{ApprovedPlugin, PluginPermissions, plugin_tools::PluginPublication};
        use ndms_session::{Command, DeviceKind, PluginId, RackEdit, RackHostedAddress};

        let id = PluginId::Vst2(11);
        let document = ProjectDocument::new();
        let mut manifest = document.manifest().clone();
        manifest["tracks"] = json!([{"type":0,"devices":[{"builtinKind":4},{"builtinKind":5}]}]);
        let mut session = ProjectSession::new(document.with_manifest(manifest).unwrap());
        let track = session.track_id(0).unwrap();
        let rack = session.device_id(track, DeviceKind::Audio, 1).unwrap();
        let add = RackEdit::AddHostedEffect {
            chain: 0,
            plugin_id: id,
        };
        let activate = |slot| RackEdit::ActivateHostedEffect {
            chain: 0,
            slot,
            plugin_id: id,
        };
        let edits = [
            RackEdit::AddChain {
                instrument_kind: None,
            },
            add.clone(),
            add,
            activate(0),
            activate(1),
        ];
        session
            .apply(
                session.stamp(),
                &edits.map(|edit| Command::EditRack { rack, edit }),
            )
            .unwrap();
        let child = |slot| {
            let address = RackHostedAddress {
                drum: None,
                chain: 0,
                slot: Some(slot),
            };
            session.rack_hosted_id(rack, address).unwrap()
        };
        let mut plugin = ApprovedPlugin::new(id, "Fixture Effect".into(), false, 1).unwrap();
        // A count alone shares nothing.
        plugin.share_parameter_count(child(0), 9);
        plugin.share_parameters(child(1));
        plugin.share_parameter_count(child(1), 7);

        let generation = session.stamp().generation;
        let owner = Arc::new(Mutex::new(LocalCatalogs::default()));
        {
            let host = &mut owner.lock().unwrap().host;
            host.plugins = Some(Arc::new(PluginPublication::new(
                generation,
                vec![plugin],
                PluginPermissions::default(),
                0,
            )));
            host.set_script_catalogs(Some(generation));
        }
        let direct = || {
            let view =
                LiveReadPublication::capture(&owner, &session, Toolsets::default(), None).unwrap();
            let raw = view.snapshot_with_plugin_project_edits(usize::MAX).unwrap();
            let read_only: Value = serde_json::from_str(&view.snapshot().unwrap()).unwrap();
            assert!(read_only.get("rack_plugins").is_none());
            serde_json::from_str::<Value>(&raw).unwrap()
        };
        assert!(direct().get("rack_plugins").is_none());
        owner
            .lock()
            .unwrap()
            .host
            .set_script_plugin_edits(Some(generation));
        assert_eq!(
            direct()["rack_plugins"],
            json!({"stamp":session.stamp(),"children":[
                {"track":track,"rack":1,"chain":0,"slot":1,"plugin":id,"parameters":7}
            ]})
        );
    }

    #[test]
    fn local_script_plugin_project_edits_follow_the_catalog_lease() {
        use crate::{ApprovedPlugin, PluginPermissions, plugin_tools::PluginPublication};
        use ndms_session::PluginId;

        let mut session = ProjectSession::new(ProjectDocument::new());
        let generation = session.stamp().generation;
        let owner = Arc::new(Mutex::new(LocalCatalogs::default()));
        let id = PluginId::Vst2(11);
        let plugin = ApprovedPlugin::new(id, "Fixture Effect".into(), false, 1).unwrap();
        let instrument =
            ApprovedPlugin::new(PluginId::Vst3([1; 16]), "Fixture Keys".into(), true, 1).unwrap();
        let operations = [
            "add_plugin_effect",
            "add_plugin_instrument",
            "set_track_instrument_plugin",
        ];
        let publish = |generation, index, edit_project| {
            let mut state = owner.lock().unwrap();
            state.host.catalog_changed();
            state.host.plugins = Some(Arc::new(PluginPublication::new(
                generation,
                vec![plugin.clone(), instrument.clone()],
                PluginPermissions {
                    edit_project,
                    ..Default::default()
                },
                index,
            )));
        };
        let capture = |tools| LiveReadPublication::capture(&owner, &session, tools, None);
        let direct = |view: &LiveReadPublication| {
            view.snapshot_with_plugin_project_edits(usize::MAX)
                .and_then(|raw| {
                    serde_json::from_str::<Value>(&raw).map_err(|error| error.to_string())
                })
        };

        publish(generation, 31, true);
        assert!(capture(Toolsets::default()).is_none());
        owner
            .lock()
            .unwrap()
            .host
            .set_script_plugin_edits(Some(generation));
        owner
            .lock()
            .unwrap()
            .host
            .set_script_catalogs(Some(generation));
        assert!(capture(Toolsets::parse("scripting").unwrap()).is_none());
        let catalog_reads = capture(Toolsets::default()).unwrap();
        assert!(
            operations
                .iter()
                .all(|name| owner.lock().unwrap().host.enabled(name))
        );
        let read_only = direct(&catalog_reads).unwrap();
        assert_eq!(read_only["plugins"][0]["index"], 31);
        assert!(read_only.get("plugin_project_edits").is_none());

        owner
            .lock()
            .unwrap()
            .host
            .set_script_plugin_edits(Some(generation + 1));
        assert!(
            direct(&catalog_reads)
                .unwrap()
                .get("plugin_project_edits")
                .is_none()
        );
        owner
            .lock()
            .unwrap()
            .host
            .set_script_plugin_edits(Some(generation));
        assert!(direct(&catalog_reads).is_err());

        publish(generation + 1, 32, true);
        assert!(capture(Toolsets::default()).is_none());
        publish(generation, 33, false);
        let mut local_edits = capture(Toolsets::default()).unwrap();
        let read_only_catalog = {
            let state = owner.lock().unwrap();
            assert!(state.host.enabled("list_plugins"));
            assert!(operations.iter().all(|name| !state.host.enabled(name)));
            Arc::clone(state.host.plugins.as_ref().unwrap())
        };
        assert_eq!(direct(&local_edits).unwrap()["plugin_project_edits"], true);
        let baseline = local_edits
            .snapshot_with_plugin_project_edits(usize::MAX)
            .unwrap();
        local_edits.plugin_automation =
            Some(serde_json::from_value(json!({"stamp":session.stamp(),"effects":[]})).unwrap());
        assert_eq!(
            local_edits
                .snapshot_with_catalog_project_edits(baseline.len())
                .unwrap(),
            (baseline, false)
        );

        publish(generation, 34, false);
        assert!(direct(&local_edits).is_err());
        let granted = capture(Toolsets::default()).unwrap();
        let raw_read_only = granted.snapshot().unwrap();
        let read_only: Value = serde_json::from_str(&raw_read_only).unwrap();
        assert!(read_only.get("plugin_project_edits").is_none());
        let editable = direct(&granted).unwrap();
        assert_eq!(editable["plugins"], read_only["plugins"]);
        assert_eq!(editable["plugins"][0]["index"], 34);
        assert_eq!(editable["plugin_project_edits"], true);
        assert_eq!(
            granted
                .snapshot_with_plugin_project_edits(raw_read_only.len())
                .unwrap(),
            raw_read_only
        );

        owner.lock().unwrap().host.set_script_plugin_edits(None);
        assert!(!granted.is_current());
        assert!(direct(&granted).is_err());
        let after_revoke = capture(Toolsets::default()).unwrap();
        assert_eq!(direct(&after_revoke).unwrap(), read_only);

        owner
            .lock()
            .unwrap()
            .host
            .set_script_plugin_edits(Some(generation));
        let regranted = capture(Toolsets::default()).unwrap();
        assert_eq!(direct(&regranted).unwrap()["plugin_project_edits"], true);
        owner.lock().unwrap().host.set_script_catalogs(None);
        owner
            .lock()
            .unwrap()
            .host
            .set_script_catalogs(Some(generation));
        assert!(direct(&regranted).is_err());
        let restored_reads = capture(Toolsets::default()).unwrap();
        assert_eq!(direct(&restored_reads).unwrap(), read_only);

        {
            let mut state = owner.lock().unwrap();
            state.host.catalog_changed();
            state.host.set_script_plugin_edits(Some(generation));
            state.host.plugins = Some(Arc::new(PluginPublication::new(
                generation,
                (0..2500u128)
                    .map(|id| {
                        ApprovedPlugin::new(
                            PluginId::Vst3(id.to_le_bytes()),
                            "K".repeat(128),
                            true,
                            1,
                        )
                        .unwrap()
                    })
                    .collect(),
                PluginPermissions::default(),
                40,
            )));
        }
        let large = capture(Toolsets::default()).unwrap();
        let read_bytes = large.snapshot().unwrap();
        let edit_bytes = large
            .snapshot_with_plugin_project_edits(read_bytes.len() + 64)
            .unwrap();
        let edit: Value = serde_json::from_str(&edit_bytes).unwrap();
        assert_eq!(edit["plugin_project_edits"], true);
        assert_eq!(edit["plugins"].as_array().unwrap().len(), 2500);

        let stamp = session.stamp();
        for operation in operations {
            let args = json!({"catalogIndex":if operation == "add_plugin_effect" {33} else {34},"trackId":1});
            assert_eq!(
                read_only_catalog
                    .run(operation, &args, &mut session)
                    .unwrap_err(),
                "The owner has not shared this plug-in operation"
            );
        }
        assert_eq!(session.stamp(), stamp);
    }

    #[test]
    fn live_script_catalogs_require_project_and_source_grants_and_expire() {
        use crate::{ApprovedPlugin, DownloadCatalog, DownloadEntry, DownloadSource, UserPreset};
        use ndms_session::{DeviceKind, PluginId};

        let session = ProjectSession::new(ProjectDocument::new());
        let generation = session.stamp().generation;
        let mut server = McpServer::start(0).unwrap();
        let fonts: Arc<[String]> = vec!["Fixture Family".into()].into();
        server.set_system_fonts(Some(fonts.clone())).unwrap();
        let params: Vec<_> = ndms_effects::builtin_parameters(4)
            .unwrap()
            .iter()
            .map(|parameter| f64::from(parameter.default))
            .collect();
        let presets =
            [UserPreset::new("Fixture Utility".into(), DeviceKind::Audio, 4, &params).unwrap()];
        server.set_user_presets(Some(&presets));
        let plugin =
            ApprovedPlugin::new(PluginId::Vst2(11), "Fixture Delay".into(), false, 42).unwrap();
        server.set_plugin_catalog(generation, Some(vec![plugin.clone()]), Default::default());
        let catalog = DownloadCatalog::new(
            vec![
                DownloadEntry {
                    source: DownloadSource::Packs,
                    id: "fixture".into(),
                    name: "Shared Kit".into(),
                    version: "1".into(),
                    installed_version: None,
                    available: true,
                },
                DownloadEntry {
                    source: DownloadSource::Plugins,
                    id: "other".into(),
                    name: "Unshared Plug-in".into(),
                    version: "2".into(),
                    installed_version: None,
                    available: true,
                },
            ],
            true,
        )
        .unwrap();
        server.set_download_catalog(Some(catalog.clone()));
        assert!(server.script_live_publication(&session).is_none());
        server.share_catalogs_with_scripts(Some(generation + 1));
        assert!(server.script_live_publication(&session).is_none());
        server.share_catalogs_with_scripts(Some(generation));
        let grant = server.script_live_publication(&session).unwrap();
        // Owner sync repeats every frame and must not cancel pending edits.
        server.set_system_fonts(Some(fonts.clone())).unwrap();
        server.set_user_presets(Some(&presets));
        server.set_plugin_catalog(generation, Some(vec![plugin.clone()]), Default::default());
        server.set_download_catalog(Some(catalog.clone()));
        let data: LiveReadSnapshot = serde_json::from_str(&grant.snapshot().unwrap()).unwrap();
        let read = |name, args| data.query(name, args, |_| false).map(Cow::into_owned);
        assert_eq!(
            read("list_system_fonts", json!({})).unwrap(),
            json!(["Fixture Family"])
        );
        let users = read("list_user_presets", json!({})).unwrap();
        assert_eq!(users[0]["displayName"], "Fixture Utility");
        assert!(users[0]["path"].as_str().unwrap().starts_with("preset-"));
        assert_eq!(users[0].as_object().unwrap().len(), 3);
        let plugins = read("list_plugins", json!({})).unwrap();
        assert_eq!(plugins[0]["id"], "vst2:0000000b");
        assert_eq!(
            read("find_plugin", json!({"identifier":plugins[0]["id"]})).unwrap(),
            plugins[0]["index"]
        );
        assert_eq!(
            read("find_plugin", json!({"identifier":"missing"})).unwrap(),
            -1
        );
        assert!(read("find_plugin", json!({})).is_err());
        assert!(read("get_plugin_state", json!({})).is_err());
        assert!(read("list_downloads", json!({"source":"packs","refresh":true})).is_err());
        assert_eq!(
            read("list_downloads", json!({"source":"packs","filter":"KIT"})).unwrap()["items"][0]["id"],
            "fixture"
        );
        server.set_system_fonts(None).unwrap();
        server.set_system_fonts(Some(fonts)).unwrap();
        assert!(!grant.is_current());
        let grant = server.script_live_publication(&session).unwrap();
        server.set_user_presets(None);
        server.set_user_presets(Some(&presets));
        assert!(!grant.is_current());
        let grant = server.script_live_publication(&session).unwrap();
        server.set_plugin_catalog(generation, None, Default::default());
        server.set_plugin_catalog(generation, Some(vec![plugin]), Default::default());
        assert!(!grant.is_current());
        let grant = server.script_live_publication(&session).unwrap();
        server.share_catalogs_with_scripts(None);
        server.share_catalogs_with_scripts(Some(generation));
        assert!(grant.snapshot().is_err());
        let mut limited =
            McpServer::start_with_toolsets(0, Toolsets::parse("library,scripting").unwrap())
                .unwrap();
        limited.set_download_catalog(Some(catalog));
        limited.share_catalogs_with_scripts(Some(generation));
        let saved = limited.script_live_publication(&session).unwrap();
        let encoded = saved.snapshot().unwrap();
        assert!(!encoded.contains("Unshared Plug-in"));
        let data: LiveReadSnapshot = serde_json::from_str(&encoded).unwrap();
        assert!(
            data.query("list_downloads", json!({"source":"plugins"}), |_| false)
                .is_err()
        );
        assert_eq!(
            data.query("list_downloads", json!({"source":"packs"}), |_| false)
                .unwrap()["total"],
            1
        );
        limited.set_download_catalog(None);
        assert!(!saved.is_current());
        let mut disabled =
            McpServer::start_with_toolsets(0, Toolsets::parse("library").unwrap()).unwrap();
        disabled.set_user_presets(Some(&presets));
        disabled.share_catalogs_with_scripts(Some(generation));
        assert!(disabled.script_live_publication(&session).is_none());
    }

    #[test]
    fn user_preset_edit_publication_is_separate_current_and_opaque() {
        use ndms_session::DeviceKind;

        let owner = Arc::new(Mutex::new(LocalCatalogs::default()));
        let session = ProjectSession::new(ProjectDocument::new());
        let generation = session.stamp().generation;
        let publication =
            || LiveReadPublication::capture(&owner, &session, Toolsets::default(), None).unwrap();
        let values = DeviceKind::Audio.builtin_parameter_defaults(4).unwrap();
        let preset =
            crate::UserPreset::new("Fixture Utility".into(), DeviceKind::Audio, 4, &values)
                .unwrap();
        let catalog = || {
            Arc::new(crate::presets::UserPresets::new(std::slice::from_ref(
                &preset,
            )))
        };
        {
            let mut state = owner.lock().unwrap();
            state.host.user_presets = Some(catalog());
            state.host.set_script_catalogs(Some(generation));
            state
                .host
                .set_script_user_preset_edits(Some(generation + 1));
        }
        let read_only = publication();
        let (raw, offered) = read_only
            .snapshot_with_catalog_project_edits(usize::MAX)
            .unwrap();
        assert!(!offered);
        let mut snapshot: LiveReadSnapshot = serde_json::from_str(&raw).unwrap();
        let listing = snapshot
            .query("list_user_presets", json!({}), |_| false)
            .unwrap();
        let reference = listing[0]["path"].as_str().unwrap().to_owned();
        assert_eq!(listing[0].as_object().unwrap().len(), 3);
        assert!(snapshot.take_user_preset_edits().is_none());
        assert!(read_only.user_preset_patch(&reference).is_none());

        owner
            .lock()
            .unwrap()
            .host
            .set_script_user_preset_edits(Some(generation));
        let mut edit = publication();
        assert!(!read_only.is_current());
        let (raw, offered) = edit
            .snapshot_with_catalog_project_edits(usize::MAX)
            .unwrap();
        assert!(offered);
        edit.plugin_automation =
            Some(serde_json::from_value(json!({"stamp":session.stamp(),"effects":[]})).unwrap());
        assert_eq!(
            edit.snapshot_with_catalog_project_edits(raw.len()).unwrap(),
            (raw.clone(), true)
        );
        let mut snapshot: LiveReadSnapshot = serde_json::from_str(&raw).unwrap();
        assert_eq!(
            snapshot.take_user_preset_edits().unwrap().get(&reference),
            edit.user_preset_patch(&reference).as_ref()
        );
        assert!(
            edit.user_preset_patch("/synthetic/foreign.notapreset")
                .is_none()
        );
        assert!(edit.user_preset_patch(&format!("{reference}0")).is_none());
        let mut normal: LiveReadSnapshot = serde_json::from_str(&edit.snapshot().unwrap()).unwrap();
        assert!(normal.take_user_preset_edits().is_none());
        assert!(!edit.snapshot_with_catalog_project_edits(0).unwrap().1);

        {
            let mut state = owner.lock().unwrap();
            state.host.user_presets = Some(catalog());
            state.host.catalog_changed();
        }
        assert!(edit.user_preset_patch(&reference).is_none());
        let replaced = publication();
        assert!(replaced.user_preset_patch(&reference).is_none());

        owner
            .lock()
            .unwrap()
            .host
            .set_script_user_preset_edits(None);
        owner
            .lock()
            .unwrap()
            .host
            .set_script_user_preset_edits(Some(generation));
        assert!(!replaced.is_current());
    }

    #[cfg(feature = "local-models")]
    #[test]
    fn live_script_model_status_expires_when_unpublished() {
        use crate::{ApprovedModelInventory, AssetStatus};
        let mut server = McpServer::start(0).unwrap();
        let session = ProjectSession::new(ProjectDocument::new());
        server.share_catalogs_with_scripts(Some(session.stamp().generation));
        assert!(server.script_live_publication(&session).is_none());
        let inventory = ApprovedModelInventory {
            runtime: AssetStatus::Missing,
            basic_pitch: AssetStatus::Missing,
            ht_demucs: AssetStatus::Missing,
            manual_search: AssetStatus::Missing,
        };
        server.set_model_inventory(Some(inventory)).unwrap();
        let saved = server.script_live_publication(&session).unwrap();
        let data: LiveReadSnapshot = serde_json::from_str(&saved.snapshot().unwrap()).unwrap();
        let models = data.query("list_ai_models", json!({}), |_| false).unwrap();
        assert_eq!(models[0]["id"], "htdemucs");
        assert_eq!(models[1]["installed"], false);
        server.set_model_inventory(None).unwrap();
        server.set_model_inventory(Some(inventory)).unwrap();
        assert!(saved.snapshot().is_err());
    }

    #[test]
    fn live_script_snapshot_honors_toolsets_and_revokes_old_readings() {
        let mut server = McpServer::start(0).unwrap();
        let session = ProjectSession::new(ProjectDocument::new());
        let stamp = session.stamp();
        let other = ProjectSession::new(ProjectDocument::new());
        assert!(server.script_live_publication(&session).is_none());
        let view = |peak_l| MeterView {
            stamp,
            master: MeterLevels {
                peak_l,
                peak_r: 0.1,
                rms_l: 0.05,
                rms_r: 0.02,
            },
            tracks: Default::default(),
        };
        let inputs = |label: &str| AudioInputView {
            stamp,
            channels: vec![Some(label.into())],
        };
        let load = CpuLoad {
            dsp_load: 0.125,
            process_cpu: None,
            logical_cpus: 4,
        };
        let diagnostics = |cpu_load| EngineDiagnosticsView {
            stamp,
            sample_rate: 48000,
            xruns: 1,
            cpu_load,
        };
        server.set_meter_view(Some(view(0.25))).unwrap();
        server.set_audio_input_view(Some(inputs("Mic"))).unwrap();
        server
            .set_engine_diagnostics(Some(diagnostics(Some(load))))
            .unwrap();
        assert!(server.script_live_publication(&other).is_none());
        let saved = server.script_live_publication(&session).unwrap();
        server.set_meter_view(Some(view(0.5))).unwrap();
        let data: LiveReadSnapshot = serde_json::from_str(&saved.snapshot().unwrap()).unwrap();
        let read = |name| data.query(name, json!({}), |_| false).unwrap();
        assert_eq!(read("get_master_meter")["peakL"], 0.25);
        assert_eq!(
            read("list_audio_inputs")[0],
            json!({"index":1, "name":"Mic"})
        );
        assert_eq!(read("get_engine_info")["xruns"], 1);
        assert_eq!(read("get_cpu_load")["dspLoad"], 0.125);
        assert!(
            data.query("get_master_meter", json!({"x":true}), |_| false)
                .is_err()
        );
        assert!(data.query("get_track_meter", json!({}), |_| true).is_err());
        server.set_meter_view(None).unwrap();
        server.set_meter_view(Some(view(0.25))).unwrap();
        assert!(!saved.is_current());
        assert!(saved.snapshot().is_err());
        let old = server.script_live_publication(&session).unwrap();
        server.set_audio_input_view(Some(inputs("Line"))).unwrap();
        assert!(!old.is_current());
        let old = server.script_live_publication(&session).unwrap();
        server
            .set_engine_diagnostics(Some(diagnostics(None)))
            .unwrap();
        assert!(!old.is_current());
        let mut limited =
            McpServer::start_with_toolsets(0, Toolsets::parse("settings").unwrap()).unwrap();
        limited.set_meter_view(Some(view(0.5))).unwrap();
        limited.set_audio_input_view(Some(inputs("Mic"))).unwrap();
        limited
            .set_engine_diagnostics(Some(diagnostics(None)))
            .unwrap();
        let settings = limited.script_live_publication(&session).unwrap();
        let data: LiveReadSnapshot = serde_json::from_str(&settings.snapshot().unwrap()).unwrap();
        assert!(data.provides("get_engine_info"));
        assert!(!data.provides("get_cpu_load"));
        assert!(!data.provides("get_master_meter"));
        assert!(!data.provides("list_audio_inputs"));
        let retained_catalog = settings.owner.upgrade().unwrap();
        drop(limited);
        assert!(!settings.is_current());
        drop(retained_catalog);
    }
}
