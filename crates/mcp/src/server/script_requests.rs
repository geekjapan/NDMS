// SPDX-License-Identifier: AGPL-3.0-only

use super::*;
use crate::host_request::{self, HostPublications};

const SCRIPT_TOOLS: &[&str] = &[
    "controller_inject",
    "controller_sent",
    "export_master",
    "export_stems",
    "convert_audio_to_midi",
    "separate_stems",
    "install_downloads",
    "remove_downloads",
    "save_preset",
    "scan_sample_packs",
    "open_plugin_editor",
    "close_plugin_editor",
    "set_plugin_state",
];

type ScriptReply = Box<dyn FnMut() -> Option<Result<(Stamp, Value), String>> + Send>;

fn normalize_downloads(args: &mut Value) -> Result<(), String> {
    let source = match args["source"]
        .as_str()
        .unwrap_or_default()
        .trim()
        .to_ascii_lowercase()
        .as_str()
    {
        "samples" | "packs" => "packs",
        "skills" => "skills",
        _ => return Err("Choose a shared local pack or skill catalog".into()),
    };
    args["source"] = json!(source);
    let ids = args["ids"].as_array_mut().ok_or("Expected download IDs")?;
    let skills = source == "skills";
    let limit = if skills { 20 } else { 10 };
    if ids.is_empty() || ids.len() > limit {
        return Err("Invalid download count".into());
    }
    let mut clean = Vec::new();
    for id in ids.iter() {
        let id = id.as_str().ok_or("Expected a download ID")?.trim();
        if id.is_empty()
            || (skills && (!(2..=63).contains(&id.len()) || id.starts_with('-')))
            || !id
                .bytes()
                .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == b'-')
        {
            return Err("Invalid local download ID".into());
        }
        if !clean.iter().any(|v: &Value| v == id) {
            clean.push(json!(id));
        }
    }
    *ids = clean;
    Ok(())
}

fn bind(name: &str, arguments: &mut Value, tools: &Toolsets) -> Result<(), String> {
    let tool = tools::catalog(tools)
        .find(|tool| tool.name == name && SCRIPT_TOOLS.contains(&name))
        .ok_or("Unknown script host operation")?;
    tool.bind(arguments)?;
    if matches!(name, "install_downloads" | "remove_downloads") {
        normalize_downloads(arguments)?;
    }
    Ok(())
}

fn action(
    name: &str,
    arguments: &Value,
    tools: &Toolsets,
    host: &HostPublications,
) -> Result<HostAction, String> {
    if name == "scan_sample_packs" {
        return Ok(HostAction::MosaicPack(crate::MosaicPackAction::Scan));
    }
    host_request::parse(name, arguments, tools, host)
}

impl McpServer {
    /// Validate in the isolated worker without a server, project or device access.
    pub fn bind_script_host_arguments(name: &str, arguments: &mut Value) -> Result<(), String> {
        let tools = Toolsets::default();
        bind(name, arguments, &tools)?;
        if name == "set_plugin_state" {
            crate::PluginAddress::parse(arguments)?;
            let base64 = arguments["base64State"].as_str().unwrap_or_default();
            if base64.is_empty()
                || base64.len() > crate::plugin_tools::MAX_SCRIPT_STATE.div_ceil(3) * 4
                || !base64.len().is_multiple_of(4)
                || !base64
                    .bytes()
                    .all(|b| b.is_ascii_alphanumeric() || b"+/=".contains(&b))
            {
                return Err("Invalid saved plug-in state".into());
            }
            return Ok(());
        }
        if matches!(name, "install_downloads" | "remove_downloads") {
            return Ok(());
        }
        action(name, arguments, &tools, &HostPublications::default()).map(|_| ())
    }

    /// The owner chooses a subset of this publication for the reviewed local script.
    pub fn script_host_tools(&self, stamp: Stamp) -> (u64, Vec<&'static str>) {
        let catalogs = self.catalogs.lock().expect("MCP catalog lock");
        let host = &catalogs.host;
        let mut names = Vec::new();
        if self.has_toolset("scripting")
            && *self.stamp.lock().expect("MCP stamp lock") == Some(stamp)
        {
            names.extend(
                tools::catalog(&self.toolsets)
                    .map(|tool| tool.name)
                    .filter(|name| {
                        SCRIPT_TOOLS.contains(name)
                            && host.enabled(name)
                            && match *name {
                                "open_plugin_editor"
                                | "close_plugin_editor"
                                | "set_plugin_state" => {
                                    host.plugins
                                        .as_ref()
                                        .is_some_and(|p| p.generation == stamp.generation)
                                        && (*name != "set_plugin_state"
                                            || host.script_catalogs == Some(stamp.generation))
                                }
                                "install_downloads" | "remove_downloads" => {
                                    host.catalog.as_ref().is_some_and(|catalog| {
                                        catalog.offers_script_download(name, &self.toolsets)
                                    })
                                }
                                _ => {
                                    crate::AnalysisKind::tool(name).is_none()
                                        || host.analysis_generation == Some(stamp.generation)
                                }
                            }
                    }),
            );
        }
        (host.version, names)
    }

    /// Commit only the bytes captured by this script's explicit device selection.
    pub fn restore_script_plugin_state(
        &self,
        session: &mut ProjectSession,
        version: u64,
        saved: &crate::ScriptPluginState,
        args: &Value,
    ) -> Result<Stamp, String> {
        let stamp = session.stamp();
        let (current, tools) = self.script_host_tools(stamp);
        let denied = "Use a state shared with this script for the same approved device";
        if current != version || !tools.contains(&"set_plugin_state") {
            return Err(denied.into());
        }
        let catalogs = self.catalogs.lock().expect("MCP catalog lock");
        let host = &catalogs.host;
        let grant = host.plugins.as_ref().ok_or(denied)?;
        let (device, plugin, _) = grant.target(crate::PluginAddress::parse(args)?, session)?;
        if host.version != version
            || !saved.lease.ptr_eq(&Arc::downgrade(&host.live_lease))
            || saved.device != device
            || saved.plugin != plugin
            || saved.bytes.is_empty()
            || args["base64State"] != saved.base64()
        {
            return Err(denied.into());
        }
        session
            .set_plugin_state(stamp, device, &saved.bytes)
            .map_err(|_| "Could not restore saved plug-in state".into())
    }

    /// Called only after script review. Dropping the reply cancels outstanding work.
    pub fn script_host_request(
        &self,
        stamp: Stamp,
        version: u64,
        name: &str,
        mut arguments: Value,
    ) -> Result<(HostRequest, ScriptReply), String> {
        if name == "set_plugin_state" {
            return Err("Restoring state requires the owner's selected device".into());
        }
        let (current, names) = self.script_host_tools(stamp);
        let tool = names
            .into_iter()
            .find(|&tool| tool == name && version == current)
            .ok_or("Script host permission or project changed")?;
        let action = {
            let catalogs = self.catalogs.lock().expect("MCP catalog lock");
            bind(tool, &mut arguments, &self.toolsets)?;
            action(tool, &arguments, &self.toolsets, &catalogs.host)?
        };
        let downloads = matches!(action, HostAction::Downloads(_));
        let (reply, mut receiver) = oneshot::channel();
        let request = HostRequest {
            analysis: Default::default(),
            rpc_id: Value::Null,
            tool,
            action,
            stamp,
            version,
            publications: self.catalogs.clone(),
            owner_stamp: self.stamp.clone(),
            progress: Default::default(),
            reply,
        };
        let poll = Box::new(move || match receiver.try_recv() {
            Ok(reply) => Some(decode_reply(reply, downloads)),
            Err(oneshot::error::TryRecvError::Empty) => None,
            Err(oneshot::error::TryRecvError::Closed) => {
                Some(Err(HostRequestError::Disconnected.message().into()))
            }
        });
        Ok((request, poll))
    }
}

fn decode_reply(reply: Value, downloads: bool) -> Result<(Stamp, Value), String> {
    let result = &reply["result"];
    let invalid = "Invalid host receipt";
    let text = result["content"][0]["text"].as_str().ok_or(invalid)?;
    if result["isError"] != false {
        return Err(text.into());
    }
    let stamp = serde_json::from_value(result["_meta"]["ndms.dev/projectStamp"].clone())
        .map_err(|_| invalid)?;
    let mut value: Value = serde_json::from_str(text).map_err(|_| invalid)?;
    if downloads {
        // The desktop MCP receipt uses status/skipped. CatalogBridge returns outcome/denied.
        for row in value.as_array_mut().ok_or(invalid)? {
            let status = row["status"].as_str().ok_or(invalid)?;
            let outcome = if status == "skipped" {
                "denied"
            } else {
                status
            };
            *row = json!({"id":row["id"], "outcome":outcome});
        }
    }
    Ok((stamp, value))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{ControllerAction, ControllerGrants, HostOutcome};

    #[test]
    fn script_downloads_use_pinned_names_limits_and_only_current_managed_items() {
        use crate::{DownloadEntry, DownloadSource};
        let mut session = ProjectSession::new(ndms_project::ProjectDocument::new());
        let mut server =
            McpServer::start_with_toolsets(0, Toolsets::parse("scripting,library").unwrap())
                .unwrap();
        server.poll(&mut session);
        let stamp = session.stamp();
        let entry = DownloadEntry {
            source: DownloadSource::Packs,
            id: "local".into(),
            name: "Local test".into(),
            version: "1".into(),
            installed_version: None,
            available: true,
        };
        server.set_download_requests_enabled(true);
        server.set_download_catalog(Some(
            DownloadCatalog::new(vec![entry.clone()], true).unwrap(),
        ));
        assert!(server.script_host_tools(stamp).1.is_empty());
        server.set_download_catalog(Some(DownloadCatalog::new(vec![entry], false).unwrap()));
        let (version, names) = server.script_host_tools(stamp);
        assert_eq!(names, ["install_downloads"]);
        let call = |name, args| server.script_host_request(stamp, version, name, args);
        let args = json!({"source":"samples","ids":["local"]});
        for name in ["INSTALL_DOWNLOADS", "remove_downloads"] {
            assert!(call(name, args.clone()).is_err());
        }
        for bad in [
            json!({"source":"packs","ids":["local"],"Update":true}),
            json!({"source":"packs","ids":["LOCAL"]}),
            json!({"source":"packs","ids":["../local"]}),
            json!({"source":"packs","ids":["local","missing"]}),
            json!({"source":"packs","ids":vec!["local";11]}),
            json!({"source":"skills","ids":["local"]}),
            json!({"source":"plugins","ids":["local"]}),
        ] {
            assert!(call(names[0], bad).is_err());
        }
        let (request, mut result) = call(names[0], args).unwrap();
        server.set_download_request_permissions(false, true);
        assert!(request.is_cancelled());
        drop(request);
        assert!(result().unwrap().is_err());
    }

    #[test]
    fn local_requests_intersect_unique_catalog_entries_with_enabled_toolsets() {
        let all = Toolsets::default();
        let mut seen = std::collections::BTreeSet::new();
        for &name in SCRIPT_TOOLS {
            assert!(seen.insert(name));
            assert_eq!(
                tools::catalog(&all).filter(|t| t.name == name).count(),
                1,
                "{name}"
            );
        }
        let mut session = ProjectSession::new(ndms_project::ProjectDocument::new());
        let stamp = session.stamp();
        for (groups, expected) in [
            ("export,controllers", &[][..]),
            ("scripting", &[]),
            ("scripting,export", &["export_master", "export_stems"]),
            ("scripting,controllers", &["controller_sent"]),
        ] {
            let mut server =
                McpServer::start_with_toolsets(0, Toolsets::parse(groups).unwrap()).unwrap();
            server.set_export_requests_enabled(true);
            server.set_controller_grants(ControllerGrants {
                share: true,
                simulate: true,
                ..Default::default()
            });
            assert!(server.script_host_tools(stamp).1.is_empty());
            server.poll(&mut session);
            assert_eq!(server.script_host_tools(stamp).1, expected, "{groups}");
        }
    }

    #[cfg(feature = "local-models")]
    #[test]
    fn script_analysis_requires_the_matching_model_and_project_until_completion() {
        use crate::AssetStatus::{Missing, Verified};
        let mut server =
            McpServer::start_with_toolsets(0, Toolsets::parse("scripting,ai").unwrap()).unwrap();
        let mut session = ProjectSession::new(ndms_project::ProjectDocument::new());
        let stamp = session.stamp();
        server.poll(&mut session);
        let mut models = ApprovedModelInventory {
            runtime: Verified,
            basic_pitch: Verified,
            ht_demucs: Missing,
            manual_search: Missing,
        };
        server.set_model_inventory(Some(models)).unwrap();
        assert!(server.script_host_tools(stamp).1.is_empty());
        server.set_analysis_requests(Some(stamp));
        let (version, names) = server.script_host_tools(stamp);
        assert_eq!(names, ["convert_audio_to_midi"]);
        let args = json!({"trackId":1,"clipIndex":0});
        assert!(
            server
                .script_host_request(stamp, version, "separate_stems", args.clone())
                .is_err()
        );
        let (request, mut receive) = server
            .script_host_request(stamp, version, names[0], args)
            .unwrap();
        models.basic_pitch = Missing;
        models.ht_demucs = Verified;
        server.set_model_inventory(Some(models)).unwrap();
        assert!(request.is_cancelled());
        drop(request);
        assert!(receive().unwrap().is_err());
        assert_eq!(server.script_host_tools(stamp).1, ["separate_stems"]);
        let mut second = ProjectSession::new(ndms_project::ProjectDocument::new());
        server.poll(&mut second);
        assert!(server.script_host_tools(stamp).1.is_empty());
        assert!(server.script_host_tools(second.stamp()).1.is_empty());
    }

    #[test]
    fn script_requests_use_only_the_published_virtual_ports_and_return_real_replies() {
        let mut server = McpServer::start(0).unwrap();
        let mut session = ProjectSession::new(ndms_project::ProjectDocument::new());
        server.poll(&mut session);
        let stamp = session.stamp();
        let args = json!({"portName":"Synthetic","bytes":"B0,07,7F"});
        assert!(server.script_host_tools(stamp).1.is_empty());
        let grants = ControllerGrants {
            share: true,
            change: true,
            simulate: true,
            ..Default::default()
        };
        server.set_controller_grants(grants);
        let (version, tools) = server.script_host_tools(stamp);
        assert_eq!(tools, ["controller_inject", "controller_sent"]);
        let call =
            |server: &McpServer, name, args| server.script_host_request(stamp, version, name, args);
        assert!(call(&server, "set_controller", json!({"portUid":"other"})).is_err());
        assert!(
            call(
                &server,
                "controller_inject",
                json!({"portName":"Synthetic","bytes":"B0 07 FF"})
            )
            .is_err()
        );
        assert!(call(&server, "controller_sent", args.clone()).is_err());
        let (request, mut poll) = call(&server, "controller_inject", args.clone()).unwrap();
        assert!(
            matches!(request.action(),HostAction::Controller(ControllerAction::Inject { packets, .. }) if packets == &[[0xb0,7,127]])
        );
        assert!(poll().is_none());
        request.finish(Ok(HostOutcome::Controller(json!("test:Synthetic"))), stamp);
        assert_eq!(poll().unwrap().unwrap(), (stamp, json!("test:Synthetic")));
        let (request, poll) = call(&server, "controller_inject", args.clone()).unwrap();
        drop(poll);
        assert!(request.is_cancelled());
        let (request, mut poll) = call(&server, "controller_inject", args.clone()).unwrap();
        server.set_controller_grants(Default::default());
        server.set_controller_grants(grants);
        assert!(request.is_cancelled());
        request.finish(Ok(HostOutcome::Controller(json!("test:Synthetic"))), stamp);
        assert!(poll().unwrap().is_err());
        assert!(call(&server, "controller_inject", args).is_err());
    }
}
