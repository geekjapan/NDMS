// SPDX-License-Identifier: AGPL-3.0-only

use std::sync::Weak;

use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::{ScriptError, ScriptRun, ToolAccess, wire::RunMode};

pub(crate) const READ_OPERATIONS: &[(&str, &[&str])] = &[("controller_sent", &["portName"])];
pub(crate) const CHANGE_OPERATIONS: &[(&str, &[&str])] = &[
    ("controller_inject", &["portName", "bytes"]),
    ("convert_audio_to_midi", &["trackId", "clipIndex", "mode"]),
    ("separate_stems", &["trackId", "clipIndex"]),
    ("scan_sample_packs", &[]),
    ("open_plugin_editor", &["trackId", "deviceIndex"]),
    ("close_plugin_editor", &["trackId", "deviceIndex"]),
    (
        "set_plugin_state",
        &["trackId", "deviceIndex", "base64State"],
    ),
];
pub(crate) const DESTROY_OPERATIONS: &[(&str, &[&str])] = &[
    ("install_downloads", &["source", "ids", "update"]),
    ("remove_downloads", &["source", "ids"]),
    ("save_preset", &["trackId", "deviceIndex", "displayName"]),
    (
        "export_master",
        &[
            "path",
            "totalBeats",
            "bitDepth",
            "format",
            "bitrateKbps",
            "startBeat",
        ],
    ),
    (
        "export_stems",
        &[
            "folder",
            "totalBeats",
            "bitDepth",
            "format",
            "bitrateKbps",
            "startBeat",
        ],
    ),
];

pub(crate) fn argument_limit(name: &str) -> usize {
    if name == "set_plugin_state" {
        // Saved states are capped at 32 KiB before Base64 encoding.
        32_768usize.div_ceil(3) * 4 + 128
    } else {
        2048
    }
}

pub(crate) fn access(name: &str) -> Option<ToolAccess> {
    [
        (READ_OPERATIONS, ToolAccess::Read),
        (CHANGE_OPERATIONS, ToolAccess::Change),
        (DESTROY_OPERATIONS, ToolAccess::Destroy),
    ]
    .into_iter()
    .find_map(|(operations, kind)| operations.iter().any(|(op, _)| *op == name).then_some(kind))
}

#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Request {
    pub name: String,
    pub arguments: Value,
}

impl Request {
    pub fn permitted(&self, offered: &[String], declared: Option<ToolAccess>) -> bool {
        offered.contains(&self.name)
            && self.arguments.is_object()
            && self.arguments.to_string().len() <= argument_limit(&self.name)
            && match access(&self.name) {
                Some(ToolAccess::Read) => declared.is_some(),
                Some(ToolAccess::Change) => {
                    matches!(declared, Some(ToolAccess::Change | ToolAccess::Destroy))
                }
                Some(ToolAccess::Destroy) => declared == Some(ToolAccess::Destroy),
                None => false,
            }
    }
}

impl ScriptRun {
    /// Offer a subset of the owner's local host tools to one direct script invocation.
    pub fn with_host_tools(mut self, names: &[&str], lease: Weak<()>) -> Result<Self, ScriptError> {
        if !matches!(self.request.mode, RunMode::Run)
            || self.request.project.can_annotate_versions
            || lease.strong_count() == 0
            || names.iter().any(|name| access(name).is_none())
        {
            return Err(ScriptError::Input("invalid local host permission"));
        }
        self.request.project.host_tools = names.iter().map(|name| (*name).into()).collect();
        self.host_lease = Some(lease);
        Ok(self)
    }
}

#[cfg(all(test, feature = "worker"))]
mod tests {
    use super::*;
    use crate::{
        arrangement::Arrangement,
        project_view::ProjectView,
        wire::{Outcome, Request},
    };
    use serde_json::json;

    fn run(names: &[&str], can: &str, body: &str) -> Outcome<crate::wire::Failure> {
        let request = Request {
            mode: RunMode::Run,
            source: format!("tool({{can:'{can}',run(){{{body}}}}});"),
            arguments: json!({}),
            project: ProjectView {
                host_tools: names.iter().map(|name| (*name).into()).collect(),
                ..Default::default()
            },
            new_track_ids: None,
            user_tools: Vec::new(),
            arrangement: Arrangement::default(),
        };
        let mut response = Vec::new();
        crate::worker::serve(
            serde_json::to_vec(&request).unwrap().as_slice(),
            &mut response,
        )
        .unwrap();
        serde_json::from_slice(&response).unwrap()
    }

    #[test]
    fn virtual_port_requests_are_individual_and_never_report_staged_success() {
        let names = ["controller_inject", "controller_sent"];
        let inspect = "return [typeof nota.controller_inject, typeof nota.controller_sent, nota.list().filter(t=>t.name==='controller_sent').length];";
        assert_eq!(
            run(&[], "read", inspect).unwrap().result,
            json!(["undefined", "undefined", 0])
        );
        assert_eq!(
            run(&names[1..], "read", inspect).unwrap().result,
            json!(["undefined", "function", 1])
        );
        let inject = "nota.controller_inject({portName:'Local',bytes:'90 3C 7F'});";
        let sent = "nota.controller_sent({portName:'Local'});";
        assert!(run(&names, "read", inject).is_err());
        assert!(run(&names, "change", &format!("{inject}{sent}")).is_err());
        assert!(
            run(
                &names,
                "change",
                &format!("{inject}nota.set_tempo({{bpm:90}});")
            )
            .is_err()
        );
        assert!(run(&names, "change", &inject.replace("90 3C 7F", "F0")).is_err());
        assert!(
            run(
                &names,
                "read",
                &sent.replace("'Local'", "'Local',uid:'other'")
            )
            .is_err()
        );
        for (can, call, name) in [("read", sent, names[1]), ("change", inject, names[0])] {
            let output = run(&names, can, &format!("{call}return 'forged';")).unwrap();
            assert!(output.result.is_null());
            let staged = output.host_request.unwrap();
            assert_eq!(staged.name, name);
            assert_eq!(staged.arguments["portName"], "Local");
        }
    }

    #[test]
    fn audio_requests_preserve_host_defaults_and_require_the_declared_access() {
        for (name, arguments, can, lower) in [
            (
                "export_master",
                "{path:'test.wav',totalBeats:2}",
                "destroy",
                "change",
            ),
            (
                "export_stems",
                "{folder:'test',totalBeats:2}",
                "destroy",
                "change",
            ),
            (
                "convert_audio_to_midi",
                "{trackId:1,clipIndex:0}",
                "change",
                "read",
            ),
            (
                "separate_stems",
                "{trackId:1,clipIndex:0}",
                "change",
                "read",
            ),
        ] {
            let body = format!("return nota.{name}({arguments});");
            assert!(run(&[], can, &body).is_err());
            assert!(run(&[name], lower, &body).is_err());
            let output = run(&[name], can, &body).unwrap();
            assert!(output.result.is_null());
            let request = output.host_request.unwrap();
            assert_eq!(request.name, name);
            match name {
                "convert_audio_to_midi" => assert_eq!(request.arguments["mode"], "harmony"),
                "separate_stems" => {
                    assert_eq!(request.arguments, json!({"trackId":1,"clipIndex":0}))
                }
                _ => {
                    assert_eq!(request.arguments["format"], "wav");
                    assert_eq!(request.arguments["bitDepth"], "float32");
                    assert_eq!(request.arguments["startBeat"], 0);
                    assert_eq!(request.arguments["bitrateKbps"], 320);
                }
            }
        }
        for args in [
            "{path:'../x',totalBeats:1}",
            "{path:'a',totalBeats:4097}",
            "{path:'a',totalBeats:NaN}",
            "{path:'a',totalBeats:1,bitrateKbps:129}",
        ] {
            assert!(
                run(
                    &["export_master"],
                    "destroy",
                    &format!("return nota.export_master({args});")
                )
                .is_err()
            );
        }
        assert!(
            run(
                &["convert_audio_to_midi"],
                "change",
                "return nota.convert_audio_to_midi({trackId:1,clipIndex:0,mode:'mix'});"
            )
            .is_err()
        );
        assert!(
            run(
                &["separate_stems"],
                "change",
                "return nota.separate_stems({trackId:1,clipIndex:-1});"
            )
            .is_err()
        );
    }
}
