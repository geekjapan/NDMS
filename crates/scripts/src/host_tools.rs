// SPDX-License-Identifier: AGPL-3.0-only

use std::sync::Weak;

use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::{ScriptError, ScriptRun, ToolAccess, wire::RunMode};

pub(crate) const READ_OPERATIONS: &[(&str, &[&str])] = &[("controller_sent", &["portName"])];
pub(crate) const CHANGE_OPERATIONS: &[(&str, &[&str])] =
    &[("controller_inject", &["portName", "bytes"])];

pub(crate) const MAX_BYTES: usize = 2048;

pub(crate) fn access(name: &str) -> Option<ToolAccess> {
    [
        (READ_OPERATIONS, ToolAccess::Read),
        (CHANGE_OPERATIONS, ToolAccess::Change),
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
            && self.arguments.to_string().len() <= MAX_BYTES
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
}
