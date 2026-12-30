// SPDX-License-Identifier: AGPL-3.0-only

use base64::{Engine as _, engine::general_purpose::STANDARD};
use ndms_session::{FactoryMosaicPreset, PreparedFactoryMosaicPreset, ProjectSession, Stamp};
use serde_json::{Value, json};

use crate::host_request::{self, HostAction};
use crate::local_catalog::LocalCatalogs;
use crate::tools::{self, Access, Tool};
use crate::user_tool::Publications;
use crate::{ProjectOwnerCommand, Toolsets, TransportCommand, TransportView};

const CURRENT: &str = "2025-11-25";
const STAMP_KEY: &str = "ndms.dev/projectStamp";
const EXPECTED_KEY: &str = "ndms.dev/expectedStamp";

pub(crate) enum Dispatch {
    Notify,
    Reply(Value),
    Reference {
        id: Value,
        request: Reference,
    },
    LocalCatalog {
        id: Value,
        name: &'static str,
        arguments: Value,
    },
    Project(Box<Call>),
}

pub(crate) enum Reference {
    Tool(&'static str, Value),
    /// A theme file to check, with the font families that the owner shared.
    Theme(Value, std::sync::Arc<[String]>),
    Resource(String),
}

impl Reference {
    pub fn uses_skills(&self) -> bool {
        matches!(
            self,
            Self::Resource(_) | Self::Tool("list_skills" | "get_skill" | "search_skills", _)
        )
    }

    pub fn reply(self, id: Value, library: &tools::skills::SkillLibrary) -> Value {
        match self {
            Self::Tool(name, args) => {
                tool_response(id, tools::reference(name, &args, library), None)
            }
            Self::Theme(args, fonts) => {
                let theme = args["theme"].as_str().unwrap_or_default();
                let result = crate::theme_validation::query_with_fonts(theme, &fonts);
                tool_response(id, result, None)
            }
            Self::Resource(uri) => match library.read_resource(&uri) {
                Some(resource) => success(id, json!({"contents": [resource]})),
                None => error(id, -32002, "Resource not found"),
            },
        }
    }
}

pub(crate) struct Call {
    pub id: Value,
    pub target: Target,
    pub arguments: Value,
    pub expected: Option<Stamp>,
    transfer_catalog: Option<std::sync::Arc<crate::plugin_tools::PluginPublication>>,
    /// The samples of the factory Mosaic sound in `factory_mosaic`, rendered before queueing.
    pub mosaic: Option<Box<PreparedFactoryMosaicPreset>>,
    toolsets: Toolsets,
}

impl Call {
    /// The reply to this call may be as large as one saved plug-in state.
    pub fn reads_plugin_state(&self) -> bool {
        matches!(&self.target, Target::Builtin(tool) if tool.name == "get_plugin_state")
    }

    /// The factory Mosaic sound that this call applies, if its samples have to be rendered.
    pub fn factory_mosaic(&self) -> Option<&'static FactoryMosaicPreset> {
        let Target::Builtin(tool) = &self.target else {
            return None;
        };
        let name = matches!(
            tool.name,
            "apply_factory_preset" | "apply_factory_preset_in_place"
        )
        .then(|| self.arguments["id"].as_str()?.strip_prefix("mosaic/"))
        .flatten()?;
        ndms_session::factory_mosaic_presets()
            .iter()
            .find(|preset| preset.name == name && preset.program().is_some())
    }
}

pub(crate) enum Target {
    Builtin(&'static Tool),
    Sidechain(
        &'static Tool,
        std::sync::Arc<crate::plugin_tools::PluginPublication>,
    ),
    Automation(
        &'static Tool,
        std::sync::Arc<crate::automation_controls::AutomationPublication>,
    ),
    Host {
        tool: &'static Tool,
        action: HostAction,
        version: u64,
    },
    User {
        name: String,
        version: u64,
    },
}

pub(crate) fn supported_version(version: &str) -> bool {
    matches!(
        version,
        "2024-11-05" | "2025-03-26" | "2025-06-18" | CURRENT
    )
}

pub(crate) fn error(id: Value, code: i32, message: impl AsRef<str>) -> Value {
    json!({"jsonrpc": "2.0", "id": id, "error": {"code": code, "message": message.as_ref()}})
}

fn success(id: Value, result: Value) -> Value {
    json!({"jsonrpc": "2.0", "id": id, "result": result})
}

pub(crate) fn dispatch(
    body: &[u8],
    toolsets: &Toolsets,
    publications: &Publications,
    transport_allowed: bool,
    catalogs: &LocalCatalogs,
) -> Dispatch {
    let request: Value = match serde_json::from_slice(body) {
        Ok(request) => request,
        Err(_) => return Dispatch::Reply(error(Value::Null, -32700, "Parse error")),
    };
    let id = request.get("id").cloned().unwrap_or(Value::Null);
    let Some(method) = request["method"].as_str().filter(|_| {
        request["jsonrpc"] == "2.0"
            && (id.is_null() || id.is_string() || id.is_i64() || id.is_u64())
    }) else {
        return Dispatch::Reply(error(Value::Null, -32600, "Invalid Request"));
    };
    if request.get("id").is_none() {
        return Dispatch::Notify;
    }

    let params = request.get("params").cloned().unwrap_or_else(|| json!({}));
    let invalid = |message| Dispatch::Reply(error(id.clone(), -32602, message));
    if !params.is_object() {
        return invalid("params must be an object");
    }
    let available = || {
        tools::catalog(toolsets).filter(|tool| match tool.access {
            Access::Transport => transport_allowed,
            Access::Samples => catalogs.samples.is_some(),
            Access::Models => catalogs.models_visible(),
            Access::SessionView => catalogs.session.is_some(),
            Access::DspSource => !catalogs.dsp_sources.is_empty(),
            Access::ScriptView => {
                catalogs.script_source.is_some() || !catalogs.script_drafts.is_empty()
            }
            Access::Meters => catalogs.meters.is_some(),
            Access::AudioInputs => catalogs.audio_inputs.is_some(),
            Access::MidiRoutes => catalogs.midi_routes.is_some(),
            Access::MidiOutputRead => catalogs
                .midi_routes
                .as_ref()
                .is_some_and(|view| !view.selected_outputs.is_empty()),
            Access::MidiOutputEdit => catalogs
                .midi_routes
                .as_ref()
                .is_some_and(|view| view.selected_outputs.iter().any(|port| port.allow_edit)),
            Access::MidiInputEdit => catalogs
                .midi_routes
                .as_ref()
                .is_some_and(|view| view.allow_input_edit),
            Access::MidiRoleEdit => catalogs
                .midi_routes
                .as_ref()
                .is_some_and(|view| view.allow_role_edit),
            Access::MidiRoleDelete => catalogs
                .midi_routes
                .as_ref()
                .is_some_and(|view| view.allow_role_edit && view.allow_role_delete),
            Access::Diagnostics => catalogs.diagnostics.is_some(),
            Access::CpuLoad => catalogs
                .diagnostics
                .is_some_and(|view| view.cpu_load.is_some()),
            Access::MonitorControl => catalogs.monitor_control && catalogs.audio_inputs.is_some(),
            Access::AutomationChange => catalogs
                .host
                .automation
                .as_ref()
                .is_some_and(|grant| grant.enabled(tool.name)),
            Access::HostChange
            | Access::HostDestroy
            | Access::ControllerView
            | Access::DownloadCatalog
            | Access::AppearanceView
            | Access::SampleInstrumentInfo
            | Access::ProjectHistory
            | Access::UserPresetView
            | Access::MosaicPresetView
            | Access::UserPresetChange
            | Access::PluginRead
            | Access::PluginChange => catalogs.host.enabled(tool.name),
            _ => true,
        })
    };
    let result = match method {
        "initialize" => {
            let (Some(version), true, Some(_), Some(_)) = (
                params["protocolVersion"].as_str(),
                params["capabilities"].is_object(),
                params["clientInfo"]["name"].as_str(),
                params["clientInfo"]["version"].as_str(),
            ) else {
                return invalid(
                    "initialize requires protocolVersion, capabilities, and clientInfo",
                );
            };
            json!({
                "protocolVersion": if supported_version(version) { version } else { CURRENT },
                // Pinned Nota uses SDK 2.1.0's stateless HTTP defaults. Clients refresh with tools/list.
                "capabilities": {"tools": {}, "resources": {}},
                "serverInfo": {"name": "NDMS", "version": env!("CARGO_PKG_VERSION")},
                "instructions": "Use get_overview before editing. Pass its _meta ndms.dev/projectStamp value as ndms.dev/expectedStamp in tools/call _meta for an exact revision check."
            })
        }
        "ping" => json!({}),
        "tools/list" if params.get("cursor").is_none() => {
            json!({"tools": available().map(|tool| tool.definition(toolsets)).chain(publications.definitions()).collect::<Vec<_>>()})
        }
        "resources/list" if params.get("cursor").is_none() => json!({"resources": []}),
        "resources/templates/list" if params.get("cursor").is_none() => tools::resource_templates(),
        "tools/list" | "resources/list" | "resources/templates/list" => {
            return invalid("Unknown cursor");
        }
        "resources/read" => {
            let Some(uri) = params["uri"].as_str() else {
                return invalid("uri must be a string");
            };
            return Dispatch::Reference {
                id,
                request: Reference::Resource(uri.to_owned()),
            };
        }
        "tools/call" => {
            let Some(name) = params["name"].as_str() else {
                return invalid("name must be a string");
            };
            let mut arguments = params
                .get("arguments")
                .cloned()
                .unwrap_or_else(|| json!({}));
            if params.get("_meta").is_some_and(|meta| !meta.is_object()) {
                return invalid("_meta must be an object");
            }
            let expected = match params["_meta"].get(EXPECTED_KEY) {
                Some(stamp) => match serde_json::from_value::<Stamp>(stamp.clone()) {
                    Ok(stamp) => Some(stamp),
                    Err(_) => return invalid("Invalid expected generation or revision"),
                },
                None => None,
            };
            let target = if let Some(tool) = available().find(|tool| tool.name == name) {
                Target::Builtin(tool)
            } else if let Some(version) = publications.resolve(name) {
                if !publications.accepts(name, &arguments) {
                    return Dispatch::Reply(tool_response(
                        id,
                        Err("Invalid user tool arguments".into()),
                        None,
                    ));
                }
                return Dispatch::Project(Box::new(Call {
                    id,
                    target: Target::User {
                        name: name.into(),
                        version,
                    },
                    arguments,
                    expected,
                    toolsets: *toolsets,
                    transfer_catalog: None,
                    mosaic: None,
                }));
            } else {
                return invalid("Unknown or disabled tool");
            };
            let Target::Builtin(tool) = target else {
                unreachable!()
            };
            if let Err(message) = tool.bind(&mut arguments) {
                return Dispatch::Reply(success(id, tool_result(Err(message), None)));
            }
            if tool.access == Access::UserPresetView {
                let result = catalogs
                    .host
                    .user_presets
                    .as_ref()
                    .map(|presets| presets.listing())
                    .ok_or_else(|| "User presets are not shared".into());
                return Dispatch::Reply(tool_response(id, result, None));
            }
            if tool.name == "preview_theme" {
                return match crate::ThemePreview::parse(&arguments) {
                    Ok(Ok(preview)) => Dispatch::Project(Box::new(Call {
                        id,
                        target: Target::Host {
                            tool,
                            action: HostAction::Theme(crate::ThemeAction::Render(preview)),
                            version: catalogs.host.version,
                        },
                        arguments,
                        expected,
                        toolsets: *toolsets,
                        transfer_catalog: None,
                        mosaic: None,
                    })),
                    Ok(Err(validation)) => Dispatch::Reply(tool_response(id, Ok(validation), None)),
                    Err(message) => Dispatch::Reply(tool_response(id, Err(message), None)),
                };
            }
            if tool.access == Access::AppearanceView {
                let result = if tool.name == "list_system_fonts" {
                    catalogs
                        .host
                        .system_fonts
                        .as_deref()
                        .map(|names| json!(names))
                        .ok_or_else(|| {
                            "The owner has not shared installed font families".to_owned()
                        })
                } else if tool.name == "get_theme" {
                    catalogs
                        .host
                        .theme_templates
                        .as_ref()
                        .ok_or_else(|| {
                            "The owner has not published desktop theme templates".to_owned()
                        })
                        .and_then(|templates| {
                            catalogs
                                .host
                                .user_theme_view
                                .as_ref()
                                .and_then(|view| view.file(&arguments))
                                .unwrap_or_else(|| templates.file(&arguments))
                        })
                } else {
                    catalogs
                        .host
                        .appearance_view
                        .map(|appearance| {
                            appearance.listing(
                                catalogs.host.theme_preview.as_deref(),
                                catalogs.host.user_theme_view.as_ref(),
                                catalogs.host.system_fonts.as_deref(),
                            )
                        })
                        .ok_or_else(|| "The owner has not published the desktop appearance".into())
                };
                return Dispatch::Reply(tool_response(id, result, None));
            }
            if matches!(
                tool.name,
                "list_mosaic_presets" | "load_mosaic_preset" | "scan_sample_packs"
            ) {
                let library = catalogs
                    .host
                    .mosaic_presets
                    .as_ref()
                    .expect("enabled Mosaic library");
                if tool.access == Access::MosaicPresetView {
                    return Dispatch::Reply(tool_response(id, Ok(library.query()), None));
                }
                return match crate::mosaic_packs::parse(tool.name, &arguments, library) {
                    Ok(Some(action)) => Dispatch::Project(Box::new(Call {
                        id,
                        target: Target::Host {
                            tool,
                            action: HostAction::MosaicPack(action),
                            version: catalogs.host.version,
                        },
                        arguments,
                        expected,
                        toolsets: *toolsets,
                        transfer_catalog: None,
                        mosaic: None,
                    })),
                    Ok(None) => Dispatch::Reply(tool_response(id, Ok(json!(-1)), None)),
                    Err(message) => Dispatch::Reply(tool_response(id, Err(message.into()), None)),
                };
            }
            if tool.access == Access::DownloadCatalog {
                let result = catalogs
                    .host
                    .catalog
                    .as_ref()
                    .ok_or("No approved download catalog".to_owned())
                    .and_then(|catalog| catalog.query(&arguments, toolsets));
                return Dispatch::Reply(tool_response(id, result, None));
            }
            if matches!(tool.name, "try_on_theme" | "revert_try_on" | "save_theme") {
                return match crate::ThemeAction::from_call(tool.name, &arguments) {
                    Ok(action) => Dispatch::Project(Box::new(Call {
                        id,
                        target: Target::Host {
                            tool,
                            action: HostAction::Theme(action),
                            version: catalogs.host.version,
                        },
                        arguments,
                        expected,
                        toolsets: *toolsets,
                        transfer_catalog: None,
                        mosaic: None,
                    })),
                    Err(result) => Dispatch::Reply(tool_response(id, Ok(result), None)),
                };
            }
            if matches!(
                tool.access,
                Access::ControllerView | Access::HostChange | Access::HostDestroy
            ) || (tool.name == "set_mosaic_zone" && arguments["sampleFile"].is_string())
            {
                return match host_request::parse(tool.name, &arguments, toolsets, &catalogs.host) {
                    Ok(action) => Dispatch::Project(Box::new(Call {
                        id,
                        target: Target::Host {
                            tool,
                            action,
                            version: catalogs.host.version,
                        },
                        arguments,
                        expected,
                        toolsets: *toolsets,
                        transfer_catalog: None,
                        mosaic: None,
                    })),
                    Err(message) => Dispatch::Reply(tool_response(id, Err(message), None)),
                };
            }
            if matches!(tool.access, Access::Samples | Access::Models) {
                return Dispatch::LocalCatalog {
                    id,
                    name: tool.name,
                    arguments,
                };
            }
            if tool.access == Access::Reference {
                let request = match &catalogs.host.system_fonts {
                    Some(fonts) if tool.name == "validate_theme" => {
                        Reference::Theme(arguments, fonts.clone())
                    }
                    _ => Reference::Tool(tool.name, arguments),
                };
                return Dispatch::Reference { id, request };
            }
            let target = if (tool.access == Access::AutomationChange
                || matches!(
                    tool.name,
                    "describe_device" | "set_automation_points" | "add_instrument_param_automation"
                ))
                && let Some(grant) = &catalogs.host.automation
            {
                Target::Automation(tool, grant.clone())
            } else if matches!(tool.name, "get_device_sidechain" | "set_device_sidechain")
                && let Some(grant) = &catalogs.host.plugins
            {
                Target::Sidechain(tool, grant.clone())
            } else {
                target
            };
            return Dispatch::Project(Box::new(Call {
                id,
                target,
                arguments,
                expected,
                toolsets: *toolsets,
                transfer_catalog: catalogs
                    .host
                    .plugins
                    .as_ref()
                    .filter(|_| {
                        matches!(
                            tool.name,
                            "move_device_to_track" | "group_devices" | "ungroup_rack"
                        )
                    })
                    .cloned(),
                mosaic: None,
            }));
        }
        _ => return Dispatch::Reply(error(id, -32601, "Method not found")),
    };
    Dispatch::Reply(success(id, result))
}

impl Call {
    pub(crate) fn run(
        self,
        session: &mut ProjectSession,
        transport: &mut TransportView,
        observed: Option<Stamp>,
        published: &LocalCatalogs,
        consolidation_sample_rate: u32,
        mut owner: impl FnMut(
            &mut ProjectSession,
            &mut TransportView,
            ProjectOwnerCommand,
        ) -> Result<(), String>,
    ) -> Value {
        let mut plugins = None;
        let (tool, automation) = match &self.target {
            Target::Sidechain(tool, grant) => {
                plugins = published
                    .host
                    .plugins
                    .as_ref()
                    .filter(|owner| std::sync::Arc::ptr_eq(grant, owner))
                    .map(AsRef::as_ref);
                (*tool, None)
            }
            Target::Builtin(tool) => (*tool, None),
            Target::Automation(tool, grant) => (
                *tool,
                published
                    .host
                    .automation
                    .as_ref()
                    .filter(|owner| std::sync::Arc::ptr_eq(grant, owner))
                    .map(AsRef::as_ref),
            ),
            _ => unreachable!("user tools dispatch through the owner approval"),
        };
        let result = match tool.access {
            Access::Read if tool.name == "get_device_sidechain" && plugins.is_some() => {
                tools::device::sidechain_read(&self.arguments, session, plugins)
            }
            Access::Read if tool.name == "describe_device" => automation
                .and_then(|grant| grant.describe(&self.arguments, session))
                .unwrap_or_else(|| {
                    tools::query(
                        tool.name,
                        &self.arguments,
                        session,
                        *transport,
                        published.loop_record_replace,
                        &published.host,
                    )
                }),
            Access::Read => tools::query(
                tool.name,
                &self.arguments,
                session,
                *transport,
                published.loop_record_replace,
                &published.host,
            ),
            Access::AutomationChange if self.expected.or(observed) != Some(session.stamp()) => {
                Err("Stale project generation or revision. Read get_overview and retry.".into())
            }
            Access::AutomationChange => automation
                .ok_or_else(|| "The owner has not shared this automation operation".into())
                .and_then(|grant| grant.run(tool.name, &self.arguments, session, session.stamp())),
            Access::PluginChange if self.expected.or(observed) != Some(session.stamp()) => {
                Err("Stale project generation or revision. Read get_overview and retry.".into())
            }
            Access::PluginRead | Access::PluginChange => published
                .host
                .plugins
                .as_ref()
                .ok_or_else(|| "The owner has not shared the plug-in catalog".into())
                .and_then(|plugins| plugins.run(tool.name, &self.arguments, session)),
            Access::UserPresetChange if self.expected.or(observed) != Some(session.stamp()) => {
                Err("Stale project generation or revision. Read get_overview and retry.".into())
            }
            Access::UserPresetChange => published
                .host
                .user_presets
                .as_ref()
                .map(|presets| {
                    let plugins = published.host.plugins.as_deref();
                    presets.apply(&self.arguments, session, session.stamp(), plugins)
                })
                .ok_or_else(|| "User presets are not shared".into()),
            Access::MonitorControl
                if !published.monitor_control
                    || !tools::mixer::can_monitor(session, &self.arguments, published) =>
            {
                Err("Monitoring requires a currently shared physical input".into())
            }
            Access::Change
                if tools::mixer::opens_private_input(
                    tool.name,
                    session,
                    &self.arguments,
                    published,
                ) =>
            {
                Err(
                    "This track is monitoring. Turn its monitor off, or ask the owner to share this physical input."
                        .into(),
                )
            }
            Access::Change | Access::Destroy | Access::MonitorControl => {
                match self.expected.or(observed) {
                    Some(stamp)
                        if stamp == session.stamp()
                            && matches!(
                                tool.name,
                                "move_device_to_track" | "group_devices" | "ungroup_rack"
                            ) =>
                    {
                        let plugins =
                            self.transfer_catalog
                                .as_ref()
                                .filter(|grant| {
                                    published.host.plugins.as_ref().is_some_and(|current| {
                                        std::sync::Arc::ptr_eq(grant, current)
                                    })
                                })
                                .map(AsRef::as_ref);
                        let args = &self.arguments;
                        match tool.name {
                            "move_device_to_track" => {
                                tools::device::transfer_device(args, session, stamp, plugins)
                            }
                            name => tools::device_ops::group(name, args, session, stamp, plugins),
                        }
                    }
                    Some(stamp)
                        if stamp == session.stamp() && tool.name == "set_automation_points" =>
                    {
                        tools::automation::set_points(&self.arguments, session, stamp, automation)
                    }
                    Some(stamp)
                        if stamp == session.stamp()
                            && tool.name == "add_instrument_param_automation" =>
                    {
                        tools::automation::add_instrument_lane(
                            &self.arguments,
                            session,
                            stamp,
                            automation,
                        )
                    }
                    Some(stamp)
                        if stamp == session.stamp()
                            && published.automation_recording
                            && matches!(tool.name, "undo" | "redo") =>
                    {
                        Err(
                            "Finish the automation recording before editing project history."
                                .into(),
                        )
                    }
                    Some(stamp)
                        if stamp == session.stamp()
                            && tool.name == "set_device_sidechain"
                            && plugins.is_some() =>
                    {
                        tools::device::sidechain_edit(&self.arguments, session, stamp, plugins)
                    }
                    Some(stamp) if stamp == session.stamp() && tool.name == "set_device_params" => {
                        tools::device::edit_parameters(
                            &self.arguments,
                            session,
                            stamp,
                            *transport,
                            &published.host,
                            |session, edit| {
                                owner(
                                    session,
                                    transport,
                                    ProjectOwnerCommand::DeviceParameters(Box::new(edit)),
                                )
                            },
                        )
                    }
                    Some(stamp) if stamp == session.stamp() && tool.name == "set_tempo" => {
                        let tempo = ProjectOwnerCommand::Tempo(tools::tempo(&self.arguments));
                        owner(session, transport, tempo).map(|()| Value::Null)
                    }
                    Some(stamp)
                        if stamp == session.stamp()
                            && matches!(
                                tool.name,
                                "apply_factory_preset" | "apply_factory_preset_in_place"
                            ) =>
                    {
                        crate::presets::apply_factory(
                            tool.name,
                            &self.arguments,
                            session,
                            stamp,
                            self.mosaic.map(|sound| *sound),
                        )
                    }
                    Some(stamp) if stamp == session.stamp() => tools::edit(
                        tool.name,
                        &self.arguments,
                        session,
                        stamp,
                        self.toolsets,
                        consolidation_sample_rate,
                        transport.position_beats,
                    ),
                    Some(_) => Err(
                        "Stale project generation or revision. Read get_overview and retry.".into(),
                    ),
                    None => Err("Project owner has not published a revision yet.".into()),
                }
            }
            Access::MidiRoutes | Access::MidiOutputRead => tools::midi_routes::query(
                tool.name,
                &self.arguments,
                session,
                published.midi_routes.as_deref(),
                &published.midi_dropped,
            ),
            // Only a rebind moves several running tracks at once (MidiOutputRoles.cs:76-82).
            Access::MidiOutputEdit
                if transport.playing
                    && tool.name == "rebind_midi_output_role"
                    && self.arguments["preview"] != true =>
            {
                Err("Stop playback before rebinding a MIDI output role".into())
            }
            Access::MidiInputEdit
            | Access::MidiRoleEdit
            | Access::MidiRoleDelete
            | Access::MidiOutputEdit
                if self.expected.or(observed) != Some(session.stamp()) =>
            {
                Err("Stale project generation or revision. Read get_overview and retry.".into())
            }
            Access::MidiOutputEdit => tools::midi_routes::edit_output(
                tool.name,
                &self.arguments,
                session,
                published.midi_routes.as_deref(),
            ),
            Access::MidiInputEdit => tools::midi_routes::edit(
                &self.arguments,
                session,
                self.expected.or(observed).expect("verified stamp"),
                published.midi_routes.as_deref(),
            ),
            Access::MidiRoleEdit | Access::MidiRoleDelete => tools::midi_routes::edit_role(
                tool.name,
                &self.arguments,
                session,
                session.stamp(),
                published.midi_routes.as_deref(),
            ),
            Access::Meters | Access::AudioInputs | Access::Diagnostics | Access::CpuLoad => {
                tools::mixer::query(tool.name, &self.arguments, session, published)
            }
            Access::ProjectHistory => published
                .host
                .project_history
                .as_ref()
                .ok_or_else(|| "Project history is not shared".into())
                .and_then(|view| view.result(session.stamp(), session.is_dirty())),
            Access::SampleInstrumentInfo if published.host.enabled(tool.name) => {
                crate::sample_load::info(tool.name, &self.arguments, session, &published.host)
            }
            Access::SampleInstrumentInfo => Err("Sample instrument metadata is not shared".into()),
            Access::ScriptView => crate::script_tools::query(
                published.script_source.as_deref(),
                &published.script_drafts,
                tool.name,
                &self.arguments,
                session.stamp(),
            ),
            Access::DspSource => {
                tools::dsp_source::read(&self.arguments, session, &published.dsp_sources)
            }
            Access::SessionView => published
                .session
                .as_deref()
                .ok_or_else(|| "No approved Session playback view".into())
                .and_then(|view| tools::launcher::snapshot(session, view)),
            Access::Transport => {
                if self.expected.or(observed) != Some(session.stamp()) {
                    Err("Stale project generation or revision. Read get_overview and retry.".into())
                } else {
                    transport_command(tool.name, &self.arguments).and_then(|command| {
                        owner(session, transport, ProjectOwnerCommand::Transport(command))?;
                        Ok(Value::Null)
                    })
                }
            }
            Access::HostChange
            | Access::HostDestroy
            | Access::ControllerView
            | Access::DownloadCatalog
            | Access::AppearanceView
            | Access::UserPresetView
            | Access::MosaicPresetView
            | Access::Reference
            | Access::Samples
            | Access::Models => {
                unreachable!("read-only catalogs dispatch without a project")
            }
        };
        tool_response(self.id, result, Some(session.stamp()))
    }
}

fn transport_command(name: &str, args: &Value) -> Result<TransportCommand, String> {
    match name {
        "play" => Ok(TransportCommand::Play),
        "stop" => Ok(TransportCommand::Stop),
        "seek" => args["beat"]
            .as_f64()
            .map(|beat| beat.max(0.0))
            .filter(|beat| *beat <= 1e8)
            .map(|beat| TransportCommand::Seek { beat })
            .ok_or_else(|| "Beat must be at most 100000000".into()),
        _ => Err("Unknown transport command".into()),
    }
}

pub(crate) fn tool_response(
    id: Value,
    result: Result<Value, String>,
    stamp: Option<Stamp>,
) -> Value {
    success(id, tool_result(result, stamp))
}

fn tool_result(result: Result<Value, String>, stamp: Option<Stamp>) -> Value {
    let (text, is_error) = match result {
        Ok(value) => (value.to_string(), false),
        Err(message) => (message, true),
    };
    let mut result = json!({"content": [{"type": "text", "text": text}], "isError": is_error});
    if let Some(stamp) = stamp {
        result["_meta"] = json!({(STAMP_KEY): stamp});
    }
    result
}

pub(crate) fn content_response(
    id: Value,
    result: Result<Vec<Value>, crate::HostRequestError>,
    stamp: Stamp,
) -> Value {
    match result {
        Ok(content) => success(
            id,
            json!({
                "content":content, "isError":false, "_meta":{(STAMP_KEY):stamp},
            }),
        ),
        Err(error) => tool_response(id, Err(error.message().into()), Some(stamp)),
    }
}

pub(crate) fn encode_base64(bytes: &[u8]) -> String {
    STANDARD.encode(bytes)
}

/// Whether an oversized body calls the one tool that takes a large argument.
pub(crate) fn restores_plugin_state(body: &[u8]) -> bool {
    #[derive(serde::Deserialize)]
    struct Request<'a> {
        #[serde(borrow)]
        params: Params<'a>,
    }
    #[derive(serde::Deserialize)]
    struct Params<'a> {
        name: &'a str,
    }
    serde_json::from_slice::<Request<'_>>(body)
        .is_ok_and(|request| request.params.name == "set_plugin_state")
}

#[cfg(test)]
mod tests {
    use super::*;
    use ndms_project::ProjectDocument;

    #[test]
    fn f2249_queued_sidechain_cannot_use_a_reissued_catalog() {
        use crate::plugin_tools::{ApprovedPlugin, PluginPermissions, PluginPublication};

        let id = ndms_session::PluginId::Vst3([0x72; 16]);
        let mut session = ProjectSession::new(
            ProjectDocument::new()
                .with_manifest(json!({
                    "formatVersion":39, "tracks":[{"type":0}],
                    "master":{"devices":[{"builtinKind":-1,"pluginId":id,"bypassed":true}]}
                }))
                .unwrap(),
        );
        let stamp = session.stamp();
        let publish = || {
            let mut catalogs = LocalCatalogs::default();
            catalogs.host.plugins = Some(std::sync::Arc::new(PluginPublication::new(
                stamp.generation,
                vec![
                    ApprovedPlugin::new(id, "Synthetic".into(), false, 1)
                        .unwrap()
                        .with_sidechain(true),
                ],
                PluginPermissions {
                    edit_project: true,
                    ..Default::default()
                },
                0,
            )));
            catalogs
        };
        let request = json!({
            "jsonrpc":"2.0","id":1,"method":"tools/call",
            "params":{"name":"set_device_sidechain","arguments":{
                "trackId":0,"deviceIndex":0,"sourceTrackId":session.track_id(0).unwrap()
            },"_meta":{(EXPECTED_KEY):stamp}}
        });
        let Dispatch::Project(call) = dispatch(
            request.to_string().as_bytes(),
            &Toolsets::parse("devices,plugins").unwrap(),
            &Publications::default(),
            true,
            &publish(),
        ) else {
            panic!("expected project tool")
        };
        let reply = call.run(
            &mut session,
            &mut TransportView::default(),
            None,
            &publish(),
            48000,
            |_, _, _| unreachable!(),
        );
        assert_eq!(reply["result"]["isError"], true);
        assert_eq!(session.stamp(), stamp);
    }

    #[test]
    fn f1022_device_edits_record_atomically_without_overwriting_a_latch() {
        record_device_edits(false);
    }

    #[test]
    fn f2211_master_edits_record_atomically_without_overwriting_a_latch() {
        record_device_edits(true);
    }

    fn record_device_edits(master: bool) {
        use ndms_session::{AutomationTarget, DeviceKind, TrackId};

        let document = ProjectDocument::new();
        let mut manifest = document.manifest().clone();
        let row = json!({"type":0,"devices":[{"builtinKind":4},{"builtinKind":0}]});
        let path = if master {
            manifest["master"] = row;
            "/master/automation"
        } else {
            manifest["tracks"] = json!([row]);
            "/tracks/0/automation"
        };
        let mut session = ProjectSession::new(document.with_manifest(manifest).unwrap());
        let before = session.stamp();
        let original = session.document().manifest().clone();
        let track = session.track_id(0).unwrap_or(TrackId::MASTER);
        let gain = if master {
            AutomationTarget::MasterDevice { index: 0, param: 0 }
        } else {
            let device = session.device_id(track, DeviceKind::Audio, 0).unwrap();
            AutomationTarget::Device { device, param: 0 }
        };
        let catalogs = LocalCatalogs::default();
        let toolsets = Toolsets::parse("devices").unwrap();
        let call = |session: &mut ProjectSession, index, raw, recording: bool, owned| {
            let request = json!({
                "jsonrpc":"2.0","id":1,"method":"tools/call",
                "params":{"name":"set_device_params","arguments":{
                    "device":{"track":track,"chain":"audio","index":index},"raw":raw
                },"_meta":{(EXPECTED_KEY):session.stamp()}}
            });
            let Dispatch::Project(call) = dispatch(
                request.to_string().as_bytes(),
                &toolsets,
                &Publications::default(),
                true,
                &catalogs,
            ) else {
                panic!("expected a project tool");
            };
            call.run(
                session,
                &mut TransportView {
                    playing: true,
                    position_beats: 7.0,
                },
                None,
                &catalogs,
                48_000,
                |session, transport, command| match command {
                    ProjectOwnerCommand::DeviceParameters(edit) => edit.commit(
                        session,
                        recording.then_some(transport.position_beats),
                        |target| owned == Some(target),
                    ),
                    _ => unreachable!(),
                },
            )
        };
        let batch =
            json!([{"index":1,"value":0.5},{"index":0,"value":-9.0},{"index":0,"value":-6.0}]);
        for (reply, reason) in [
            (
                call(&mut session, 0, batch.clone(), true, Some(gain)),
                "active automation write",
            ),
            (
                call(
                    &mut session,
                    1,
                    json!([{"index":3,"value":-6.0},{"index":64,"value":1.0}]),
                    true,
                    None,
                ),
                "cannot be recorded",
            ),
        ] {
            assert_eq!(reply["result"]["isError"], true, "{reason}");
            assert!(
                reply["result"]["content"][0]["text"]
                    .as_str()
                    .unwrap()
                    .contains(reason)
            );
            assert_eq!(reply["result"]["_meta"][STAMP_KEY], json!(before));
        }
        assert_eq!(session.document().manifest(), &original);
        assert!(!session.can_undo());

        let reply = call(&mut session, 0, batch.clone(), true, None);
        assert_eq!(reply["result"]["isError"], false, "{reply}");
        let readback: Value =
            serde_json::from_str(reply["result"]["content"][0]["text"].as_str().unwrap()).unwrap();
        assert_eq!(readback["parameters"][0]["value"], -6.0);
        assert_eq!(readback["parameters"][1]["value"], 0.5);
        assert_eq!(reply["result"]["_meta"][STAMP_KEY], json!(session.stamp()));
        let lanes = session
            .document()
            .manifest()
            .pointer(path)
            .unwrap()
            .as_array()
            .unwrap();
        assert_eq!(lanes.len(), 2);
        assert_eq!(lanes[0]["points"][1], json!({"beat":7.0,"value":0.5}));
        assert_eq!(lanes[1]["points"][1], json!({"beat":7.0,"value":-6.0}));
        session.undo(session.stamp()).unwrap();
        assert_eq!(session.document().manifest(), &original);
        assert!(!session.can_undo());

        let reply = call(&mut session, 0, batch, false, None);
        assert_eq!(reply["result"]["isError"], false, "{reply}");
        let ordinary: Value =
            serde_json::from_str(reply["result"]["content"][0]["text"].as_str().unwrap()).unwrap();
        assert_eq!(ordinary, readback);
        assert_eq!(
            session.document().manifest().pointer(path),
            original.pointer(path)
        );
        session.undo(session.stamp()).unwrap();
        assert_eq!(session.document().manifest(), &original);
        assert!(!session.can_undo());
    }

    #[test]
    fn f1022_transport_checks_the_request_before_recording_and_reports_the_new_stamp() {
        let mut session = ProjectSession::new(ProjectDocument::new());
        let before = session.stamp();
        let stale = Stamp {
            revision: before.revision + 1,
            ..before
        };
        let catalogs = LocalCatalogs {
            automation_recording: true,
            ..LocalCatalogs::default()
        };
        let toolsets = Toolsets::parse("core").unwrap();
        let mut transport = TransportView {
            playing: true,
            position_beats: 7.0,
        };
        let mut call = |name, arguments, stamp| {
            let request = json!({
                "jsonrpc": "2.0", "id": 1, "method": "tools/call",
                "params": {"name":name,"arguments":arguments,"_meta":{(EXPECTED_KEY):stamp}}
            });
            match dispatch(
                request.to_string().as_bytes(),
                &toolsets,
                &Publications::default(),
                true,
                &catalogs,
            ) {
                Dispatch::Project(call) => call.run(
                    &mut session,
                    &mut transport,
                    None,
                    &catalogs,
                    48_000,
                    |session, transport, command| {
                        assert!(matches!(
                            command,
                            ProjectOwnerCommand::Transport(TransportCommand::Seek { beat: 9.0 })
                        ));
                        session
                            .apply_recorded_parameters(
                                session.stamp(),
                                &[(
                                    ndms_session::Command::SetMasterVolume { volume: 0.25 },
                                    vec![ndms_session::AutomationBreakpoint {
                                        beat: 7.0,
                                        value: 0.25,
                                        curve: 0.0,
                                    }],
                                )],
                            )
                            .map_err(|error| error.to_string())?;
                        *transport = TransportView {
                            playing: true,
                            position_beats: 9.0,
                        };
                        Ok(())
                    },
                ),
                Dispatch::Reply(reply) => reply,
                _ => panic!("expected a project tool"),
            }
        };

        for denied in [
            call("stop", json!({}), stale),
            // Only the NDMS upper limit refuses a seek. TransportTools.cs:46 clamps a negative beat.
            call("seek", json!({"beat":1e9}), before),
            call("undo", json!({}), before),
        ] {
            assert_eq!(denied["result"]["isError"], true, "{denied}");
            assert_eq!(denied["result"]["_meta"][STAMP_KEY], json!(before));
        }
        let accepted = call("seek", json!({"beat":9.0}), before);
        assert_eq!(accepted["result"]["isError"], false);
        assert_eq!(
            accepted["result"]["_meta"][STAMP_KEY],
            json!(session.stamp())
        );
        assert_eq!(transport.position_beats, 9.0);
        assert_eq!(
            session.document().manifest()["masterVolumeAutomation"][1],
            json!({"beat":7.0,"value":0.25})
        );
    }

    #[test]
    fn f2269_mcp_routes_multiple_approved_inputs_atomically() {
        use ndms_session::MidiInputRouting;

        let document = ProjectDocument::new()
            .with_manifest(json!({"formatVersion":39,"tracks":[
                {"type":1,"midiInputs":[]},
                {"type":1,"midiInputs":[{"uid":"private-third","channels":1}]},
                {"type":1},
            ]}))
            .unwrap();
        let mut session = ProjectSession::new(document);
        let track = session.track_id(0).unwrap();
        let all = session.track_id(2).unwrap();
        let before = session.stamp();
        let mut view = crate::MidiRouteView {
            generation: before.generation,
            selected_inputs: vec![
                crate::SelectedMidiInput {
                    project_uid: "private-source-a".into(),
                    handle: 7,
                    name: "Twin".into(),
                    availability: crate::MidiInputAvailability::Available,
                },
                crate::SelectedMidiInput {
                    project_uid: "private-source-b".into(),
                    handle: 9,
                    name: "Twin".into(),
                    availability: crate::MidiInputAvailability::OverLimit,
                },
            ],
            selected_outputs: Vec::new(),
            allow_input_edit: true,
            allow_role_edit: false,
            allow_role_delete: false,
        };
        let mut catalogs = LocalCatalogs::default();
        let toolsets = Toolsets::parse("mixer,arrangement").unwrap();
        let call = |session: &mut ProjectSession,
                    catalogs: &LocalCatalogs,
                    name,
                    arguments,
                    playing| {
            let request = json!({
                "jsonrpc":"2.0","id":1,"method":"tools/call",
                "params":{"name":name,"arguments":arguments,"_meta":{(EXPECTED_KEY):session.stamp()}}
            });
            match dispatch(
                request.to_string().as_bytes(),
                &toolsets,
                &Publications::default(),
                true,
                catalogs,
            ) {
                Dispatch::Project(call) => call.run(
                    session,
                    &mut TransportView {
                        playing,
                        ..Default::default()
                    },
                    None,
                    catalogs,
                    48_000,
                    |_, _, _| panic!("MIDI routing must not change transport"),
                ),
                Dispatch::Reply(reply) => reply,
                _ => panic!("expected a tool reply"),
            }
        };
        let result = |reply: Value| -> Value {
            assert_eq!(reply["result"]["isError"], false, "{reply}");
            serde_json::from_str(reply["result"]["content"][0]["text"].as_str().unwrap()).unwrap()
        };
        let denied = |reply: Value| {
            assert!(
                reply["error"].is_object() || reply["result"]["isError"] == true,
                "{reply}"
            );
        };
        let get = "get_track_midi_input";
        let set = "set_track_midi_input";
        let arguments = json!({"trackId":track});
        let edit = json!({"trackId":track,"inputs":[
            {"uid":"midi-input-9","channels":[4,15]},
            {"uid":"midi-input-7","channels":[5,16]}
        ]});
        denied(call(&mut session, &catalogs, set, edit.clone(), false));

        catalogs.midi_routes = Some(std::sync::Arc::new(view.clone()));
        let no_input = result(call(&mut session, &catalogs, get, arguments.clone(), false));
        assert_eq!(no_input["connected"], false);
        assert_eq!(no_input["selectedInput"]["uid"], "midi-input-7");
        assert_eq!(no_input["selectedInputs"][1]["uid"], "midi-input-9");
        assert_eq!(no_input["selectedInputs"][1]["name"], "Twin");
        assert_eq!(no_input["selectedInputs"][1]["availability"], "over-limit");
        assert_eq!(no_input["selectedInputs"][1]["available"], false);
        for invalid in [
            json!({"trackId":track,"uid":"midi-input-7","inputs":edit["inputs"]}),
            json!({"trackId":track,"channel":4,"inputs":edit["inputs"]}),
            json!({"trackId":track,"inputs":[{"uid":"midi-input-7","channels":[5]},
                {"uid":"midi-input-7","channels":[6]}]}),
            json!({"trackId":track,"inputs":[{"uid":"midi-input-7","channels":[5]},
                {"uid":"private-third","channels":[1]}]}),
            json!({"trackId":track,"inputs":[{"uid":"midi-input-7","channels":[5]},
                {"uid":"midi-input-9","channels":[17]}]}),
        ] {
            denied(call(&mut session, &catalogs, set, invalid, false));
        }
        assert_eq!(session.stamp(), before);
        assert!(!session.can_undo());

        // The original also edits a track that is playing (MixerTools.cs:110-133).
        result(call(&mut session, &catalogs, set, edit.clone(), true));
        let routes = result(call(
            &mut session,
            &catalogs,
            "get_midi_routes",
            json!({"source":"midi-input-9"}),
            false,
        ));
        // A track on every input is listed for "all" only (MidiRoutesQuery.cs:111).
        assert_eq!(routes.as_array().unwrap().len(), 1);
        assert_eq!(routes[0]["trackId"], json!(track));
        let routes = result(call(
            &mut session,
            &catalogs,
            "get_midi_routes",
            json!({"source":"all"}),
            false,
        ));
        assert_eq!(routes.as_array().unwrap().len(), 1);
        assert_eq!(routes[0]["trackId"], json!(all));
        let input = result(call(&mut session, &catalogs, get, arguments.clone(), false));
        assert_eq!(input["uid"], "midi-input-9");
        assert_eq!(input["inputs"][0]["channels"], json!([4, 15]));
        assert_eq!(input["inputs"][0]["availability"], "over-limit");
        assert_eq!(input["inputs"][1]["availability"], "available");
        assert_eq!(input["inputs"][1]["name"], "Twin");
        assert_eq!(input["inputs"][1]["uid"], "midi-input-7");
        assert_eq!(input["inputs"][1]["channels"], json!([5, 16]));
        assert!(!input.to_string().contains("private-"));
        let configured = MidiInputRouting::from_track(&session.document().manifest()["tracks"][0]);
        assert_eq!(configured.channels_for(Some("private-source-a")), 0x8010);
        assert_eq!(configured.channels_for(Some("private-source-b")), 0x4008);
        assert_eq!(configured.channels_for(Some("private-third")), 0);
        assert_eq!(configured.channels_for(None), 0);

        view.selected_inputs.remove(1);
        catalogs.midi_routes = Some(std::sync::Arc::new(view));
        let revoked = result(call(&mut session, &catalogs, get, arguments.clone(), false));
        assert!(revoked["inputs"][0]["uid"].is_null());
        assert_eq!(revoked["inputs"][0]["availability"], "missing");
        let after = session.stamp();
        denied(call(&mut session, &catalogs, set, edit, false));
        assert_eq!(session.stamp(), after);

        session.undo(session.stamp()).unwrap();
        assert_eq!(
            result(call(&mut session, &catalogs, get, arguments, false))["inputs"],
            json!([])
        );
        assert!(!session.can_undo());
        result(call(
            &mut session,
            &catalogs,
            set,
            json!({"trackId":track,"uid":"midi-input-7","channel":8}),
            false,
        ));
        let legacy = result(call(
            &mut session,
            &catalogs,
            get,
            json!({"trackId":track}),
            false,
        ));
        assert_eq!(legacy["channel"], 8);
        assert_eq!(legacy["inputs"][0]["uid"], "midi-input-7");
        result(call(
            &mut session,
            &catalogs,
            set,
            json!({"trackId":track,"inputs":[]}),
            false,
        ));
        let all = result(call(
            &mut session,
            &catalogs,
            get,
            json!({"trackId":track}),
            false,
        ));
        assert_eq!(all["inputs"], json!([]));
        assert_eq!(all["connected"], true);
    }

    #[test]
    fn midi_routes_distinguish_disabled_inputs_from_all_channels() {
        let document = ProjectDocument::new().with_manifest(json!({
            "formatVersion":39,
            "tracks":[
                {"type":1,"name":"Default"},
                {"type":1,"name":"Disabled","midiInputAllChannels":0,"midiFromTracks":[0]},
                {"type":1,"name":"Every port on 2 and 7","midiInputAllChannels":66},
                {"type":1,"name":"One port","midiInputs":[{"uid":"synthetic-port","channels":32784}]}
            ]
        })).unwrap();
        let mut session = ProjectSession::new(document);
        let stamp = session.stamp();
        let ids = (0..4)
            .map(|index| session.track_id(index).unwrap())
            .collect::<Vec<_>>();
        let catalogs = LocalCatalogs {
            midi_routes: Some(std::sync::Arc::new(crate::MidiRouteView {
                generation: stamp.generation,
                selected_inputs: vec![crate::SelectedMidiInput {
                    project_uid: "synthetic-port".into(),
                    handle: 7,
                    name: String::new(),
                    availability: crate::MidiInputAvailability::Available,
                }],
                selected_outputs: Vec::new(),
                allow_input_edit: false,
                allow_role_edit: false,
                allow_role_delete: false,
            })),
            ..Default::default()
        };
        let mut call = |arguments| {
            let request = json!({"jsonrpc":"2.0","id":1,"method":"tools/call",
                                 "params":{"name":"get_midi_routes","arguments":arguments}});
            match dispatch(
                request.to_string().as_bytes(),
                &Toolsets::parse("arrangement").unwrap(),
                &Publications::default(),
                false,
                &catalogs,
            ) {
                Dispatch::Reply(reply) => reply,
                Dispatch::Project(call) => call.run(
                    &mut session,
                    &mut TransportView::default(),
                    None,
                    &catalogs,
                    48_000,
                    |_, _, _| panic!("route reads must not control transport"),
                ),
                _ => panic!("expected a project call or an argument error"),
            }
        };
        let mut read = |arguments| -> Value {
            let reply = call(arguments);
            assert_eq!(reply["result"]["isError"], false, "{reply}");
            serde_json::from_str(reply["result"]["content"][0]["text"].as_str().unwrap()).unwrap()
        };
        let routes = read(json!({}));
        assert_eq!(routes.as_array().unwrap().len(), 4);
        assert_eq!(routes[0]["allInputs"], true);
        assert_eq!(routes[0]["allInputsChannels"], "");
        assert_eq!(routes[1]["allInputs"], false);
        assert_eq!(routes[1]["allInputsChannels"], "");
        assert_eq!(routes[1]["inputs"], json!([]));
        assert_eq!(routes[2]["allInputs"], true);
        assert_eq!(routes[2]["allInputsChannels"], "2, 7");
        assert_eq!(routes[3]["allInputs"], false);
        assert_eq!(
            routes[3]["inputs"],
            json!([{"key":"midi-input-7","name":"Selected MIDI input","detail":"5, 16","availability":"available"}])
        );
        let track_ids = |routes: Value| {
            routes
                .as_array()
                .unwrap()
                .iter()
                .map(|row| row["trackId"].clone())
                .collect::<Vec<_>>()
        };
        assert_eq!(
            track_ids(read(json!({"source":"all"}))),
            vec![json!(ids[0]), json!(ids[2])]
        );
        assert_eq!(
            // A track on every input is listed for "all" only (MidiRoutesQuery.cs:111).
            track_ids(read(json!({"source":"midi-input-7"}))),
            vec![json!(ids[3])]
        );
        let source = format!("track:{}", json!(ids[0]));
        let internal = read(json!({"source":source}));
        assert_eq!(track_ids(internal.clone()), vec![json!(ids[1])]);
        assert_eq!(internal[0]["midiSources"][0]["key"], source);
        assert_eq!(internal[0]["midiFrom"], internal[0]["midiSources"][0]);
        assert_eq!(read(json!({"source":"","destination":""})), routes);
        assert_eq!(read(json!({"source":null})), routes);
        assert_eq!(read(json!({"source":"synthetic-port"})), json!([]));
        for invalid in [
            json!({"source":1}),
            json!({"destination":[]}),
            json!({"unexpected":"all"}),
            json!([]),
        ] {
            let reply = call(invalid);
            assert_eq!(reply["result"]["isError"], true, "{reply}");
        }
        assert_eq!(session.stamp(), stamp);
    }

    #[test]
    fn instrument_replacement_keeps_track_links_and_is_one_authorized_edit() {
        let document = ProjectDocument::new();
        let mut manifest = document.manifest().clone();
        manifest["tracks"] = json!([
            {"type":1,"name":"Instrument","volume":0.7,
             "instrument":{"kind":4,"bypassed":true},
             "midiClips":[{"start":1,"length":4,"notes":[]}],
             "devices":[{"builtinKind":4}],
             "midiEffects":[{"kind":0,"ccDestDevice":-1,"ccDestParam":3}],
             "automation":[{"target":2,"deviceIndex":-1,"paramIndex":0,"points":[]},
                           {"target":2,"deviceIndex":-100000,"chain":0,"slot":0,"paramIndex":0,"points":[]}],
             "nestedSidechains":[{"host":0,"chain":0,"slot":0,"source":1}]},
            {"type":0,"cvLinks":[{"targetTrack":0,"targetKind":1,"device":-1}]},
            {"type":1,"instrument":{"kind":6,"pluginId":"synthetic"}},
            {"type":1,"instrument":{"kind":20}}
        ]);
        let mut session = ProjectSession::new(document.with_manifest(manifest).unwrap());
        let before = session.document().manifest().clone();
        let track = session.track_id(0).unwrap();
        let audio = session.track_id(1).unwrap();
        let hosted = session.track_id(2).unwrap();
        let custom = session.track_id(3).unwrap();
        let stamp = session.stamp();
        let catalogs = LocalCatalogs::default();
        let publications = Publications::default();
        let toolsets = Toolsets::parse("instruments,arrangement").unwrap();
        let prepare = |toolsets: &Toolsets, name: &str, arguments: Value| {
            let request = json!({"jsonrpc":"2.0","id":1,"method":"tools/call",
                                 "params":{"name":name,"arguments":arguments}});
            dispatch(
                request.to_string().as_bytes(),
                toolsets,
                &publications,
                false,
                &catalogs,
            )
        };
        let run = |session: &mut ProjectSession, request: Dispatch, observed| match request {
            Dispatch::Reply(reply) => reply,
            Dispatch::Project(call) => call.run(
                session,
                &mut TransportView {
                    playing: true,
                    position_beats: 0.0,
                },
                observed,
                &catalogs,
                48_000,
                |_, _, _| panic!("instrument replacement must not grant transport access"),
            ),
            _ => panic!("expected a project call or an argument error"),
        };
        let replace = |arguments| prepare(&toolsets, "set_track_instrument", arguments);
        let args = |track, kind| json!({"trackId":track,"kind":kind});

        let disabled = prepare(
            &Toolsets::parse("core").unwrap(),
            "set_track_instrument",
            args(track, 1),
        );
        assert!(matches!(disabled, Dispatch::Reply(reply) if reply["error"].is_object()));
        let bad = run(&mut session, replace(args(track, 1)), None);
        assert_eq!(bad["result"]["isError"], true, "{bad}");
        for invalid in [
            args(track, 20),
            args(track, -1),
            args(track, i64::from(i32::MAX) + 1),
            json!({"trackId":track,"kind":1.5}),
            json!({"trackId":track}),
            json!({"trackId":track,"kind":1,"outputUid":"synthetic"}),
            args(audio, 1),
            args(hosted, 1),
        ] {
            let rejected = run(&mut session, replace(invalid), Some(stamp));
            assert_eq!(rejected["result"]["isError"], true, "{rejected}");
            assert_eq!(session.stamp(), stamp);
            assert_eq!(session.document().manifest(), &before);
            assert!(!session.can_undo());
        }

        let reply = run(&mut session, replace(args(track, 1)), Some(stamp));
        assert_eq!(reply["result"]["isError"], false, "{reply}");
        assert_eq!(reply["result"]["content"][0]["text"], "true");
        let mut expected = before.clone();
        expected["tracks"][0]["instrument"] =
            json!({"kind":1,"sampler":{"sample":"","rootNote":60,"loop":false,"params":[]}});
        assert_eq!(session.document().manifest(), &expected);
        let replaced = session.stamp();
        // Nota replaces a custom instrument too (EngineDevices.cpp:768).
        let reply = run(&mut session, replace(args(custom, 1)), Some(replaced));
        assert_eq!(reply["result"]["isError"], false, "{reply}");
        session.undo(session.stamp()).unwrap();
        let stale = run(&mut session, replace(args(track, 19)), Some(stamp));
        assert_eq!(stale["result"]["isError"], true, "{stale}");
        assert_eq!(session.document().manifest(), &expected);

        let undone = session.undo(session.stamp()).unwrap();
        assert_eq!(session.document().manifest(), &before);
        assert!(!session.can_undo());
        let redone = session.redo(undone).unwrap();
        assert_eq!(session.document().manifest(), &expected);
        let reply = run(&mut session, replace(args(track, 19)), Some(redone));
        assert_eq!(reply["result"]["isError"], false, "{reply}");
        assert_eq!(
            session.document().manifest()["tracks"][0]["instrument"],
            json!({"kind":19})
        );
        let routed = prepare(
            &toolsets,
            "set_external_midi",
            json!({"trackId":track,"outputUid":"synthetic"}),
        );
        assert!(matches!(routed, Dispatch::Reply(reply) if reply["error"].is_object()));
    }
    #[test]
    fn queued_device_transfer_requires_the_original_publication_and_project() {
        use crate::plugin_tools::{ApprovedPlugin, PluginPermissions, PluginPublication};
        use ndms_session::PluginId;
        let id = PluginId::Vst2(0x2345);
        let mut session = ProjectSession::new(
            ProjectDocument::new()
                .with_manifest(json!({"formatVersion":39,
        "tracks":[{"type":0,"devices":[{"builtinKind":-1,"pluginId":id}]},{"type":0}]}))
                .unwrap(),
        );
        let stamp = session.stamp();
        let request = json!({"jsonrpc":"2.0","id":1,"method":"tools/call",
        "params":{"name":"move_device_to_track","arguments":{"trackId":session.track_id(0).unwrap(),
            "chain":"audio","index":0,"targetTrackId":session.track_id(1).unwrap()},"_meta":{(EXPECTED_KEY):stamp}}});
        let catalog = |generation, revision| {
            let mut catalogs = LocalCatalogs::default();
            catalogs.host.plugins = Some(std::sync::Arc::new(PluginPublication::new(
                generation,
                vec![ApprovedPlugin::new(id, "Fixture".into(), false, revision).unwrap()],
                PluginPermissions {
                    edit_project: true,
                    ..Default::default()
                },
                0,
            )));
            catalogs
        };
        let initial = catalog(stamp.generation, 1);
        let replaced = catalog(stamp.generation, 2);
        let wrong_project = catalog(stamp.generation + 1, 1);
        let absent = LocalCatalogs::default();
        for (queued, current, permitted) in [
            (&initial, &absent, false),
            (&absent, &initial, false),
            (&initial, &replaced, false),
            (&wrong_project, &wrong_project, false),
            (&initial, &initial, true),
        ] {
            let Dispatch::Project(call) = dispatch(
                request.to_string().as_bytes(),
                &Toolsets::parse("devices,plugins").unwrap(),
                &Publications::default(),
                true,
                queued,
            ) else {
                panic!("expected a project tool")
            };
            let reply = call.run(
                &mut session,
                &mut TransportView::default(),
                None,
                current,
                48000,
                |_, _, _| unreachable!(),
            );
            assert_eq!(reply["result"]["isError"], !permitted, "{reply}");
            assert_eq!(session.stamp() == stamp, !permitted);
        }
    }
}
