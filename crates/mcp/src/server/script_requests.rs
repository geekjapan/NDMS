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
    "save_preset",
    "scan_sample_packs",
];

type ScriptReply = Box<dyn FnMut() -> Option<Result<(Stamp, Value), String>> + Send>;

fn bind(
    name: &str,
    arguments: &mut Value,
    tools: &Toolsets,
    host: &HostPublications,
) -> Result<HostAction, String> {
    let tool = tools::catalog(tools)
        .find(|tool| tool.name == name && SCRIPT_TOOLS.contains(&name))
        .ok_or("Unknown script host operation")?;
    tool.bind(arguments)?;
    if name == "scan_sample_packs" {
        return Ok(HostAction::MosaicPack(crate::MosaicPackAction::Scan));
    }
    host_request::parse(name, arguments, tools, host)
}

impl McpServer {
    /// Validate in the isolated worker without a server, project or device access.
    pub fn bind_script_host_arguments(name: &str, arguments: &mut Value) -> Result<(), String> {
        bind(
            name,
            arguments,
            &Toolsets::default(),
            &HostPublications::default(),
        )
        .map(|_| ())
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
                            && (crate::AnalysisKind::tool(name).is_none()
                                || host.analysis_generation == Some(stamp.generation))
                    }),
            );
        }
        (host.version, names)
    }

    /// Called only after script review. Dropping the reply cancels outstanding work.
    pub fn script_host_request(
        &self,
        stamp: Stamp,
        version: u64,
        name: &str,
        mut arguments: Value,
    ) -> Result<(HostRequest, ScriptReply), String> {
        let (current, names) = self.script_host_tools(stamp);
        let tool = names
            .into_iter()
            .find(|&tool| tool == name && version == current)
            .ok_or("Script host permission or project changed")?;
        let action = {
            let catalogs = self.catalogs.lock().expect("MCP catalog lock");
            bind(tool, &mut arguments, &self.toolsets, &catalogs.host)?
        };
        let (reply, mut receiver) = oneshot::channel();
        let request = HostRequest {
            rpc_id: Value::Null,
            tool,
            action,
            stamp,
            version,
            publications: self.catalogs.clone(),
            owner_stamp: self.stamp.clone(),
            reply,
        };
        let poll = Box::new(move || match receiver.try_recv() {
            Ok(reply) => Some(decode_reply(reply)),
            Err(oneshot::error::TryRecvError::Empty) => None,
            Err(oneshot::error::TryRecvError::Closed) => {
                Some(Err(HostRequestError::Disconnected.message().into()))
            }
        });
        Ok((request, poll))
    }
}

fn decode_reply(reply: Value) -> Result<(Stamp, Value), String> {
    let result = &reply["result"];
    let invalid = "Invalid host receipt";
    let text = result["content"][0]["text"].as_str().ok_or(invalid)?;
    if result["isError"] != false {
        return Err(text.into());
    }
    let stamp = serde_json::from_value(result["_meta"]["ndms.dev/projectStamp"].clone())
        .map_err(|_| invalid)?;
    let value = serde_json::from_str(text).map_err(|_| invalid)?;
    Ok((stamp, value))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{ControllerAction, ControllerGrants, HostOutcome};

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
