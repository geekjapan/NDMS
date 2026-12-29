// SPDX-License-Identifier: AGPL-3.0-only

use std::sync::Weak;

use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::{ScriptError, ScriptRun, ToolAccess, wire::RunMode};

pub(crate) const MAX_REQUESTS: usize = 16;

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

#[derive(Clone, Deserialize, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Request {
    pub name: String,
    pub arguments: Value,
}

impl Request {
    pub(crate) fn needs_result(&self) -> bool {
        matches!(
            self.name.as_str(),
            "controller_inject"
                | "controller_sent"
                | "export_master"
                | "export_stems"
                | "convert_audio_to_midi"
                | "separate_stems"
                | "install_downloads"
                | "remove_downloads"
                | "save_preset"
                | "scan_sample_packs"
        )
    }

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

#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Receipt {
    pub request: Request,
    pub value: Value,
}

pub(crate) struct Pending {
    pub request: Request,
    pub lease: Weak<()>,
    pub input: Option<Vec<u8>>,
}

impl crate::wire::Output {
    pub(crate) fn standalone(&self) -> bool {
        self.history.is_none()
            && self.transport_action.is_none()
            && self.midi_controller.is_none()
            && self.version_request.is_none()
            && self.draft.is_none()
            && self.edits.is_empty()
            && self.granted_edits.is_empty()
            && self.listeners.is_empty()
            && self.stop_mode.is_none()
    }
}

/// Re-evaluate only the original sandbox input, with one matching host call answered by data.
/// No dispatcher or project session is available during this pass.
pub struct HostContinuation {
    input: Vec<u8>,
    request: Request,
    host: crate::ScriptHost,
    fingerprint: crate::Fingerprint,
    approval: std::sync::Arc<crate::Approval>,
    lease: Weak<()>,
    cancel: crate::Cancellation,
}

impl crate::ScriptHost {
    /// Check the same approval and project as a standalone host request before dispatch.
    pub fn authorize_with_continuation(
        &self,
        session: &mut ndms_session::ProjectSession,
        mut staged: crate::StagedRun,
        cancel: &crate::Cancellation,
    ) -> Result<(crate::RunResult, Option<HostContinuation>), ScriptError> {
        let next = staged.host_request.as_mut().and_then(|pending| {
            Some(HostContinuation {
                input: pending.input.take()?,
                request: pending.request.clone(),
                host: self.clone(),
                fingerprint: staged.fingerprint,
                approval: staged.approval.clone(),
                lease: pending.lease.clone(),
                cancel: cancel.clone(),
            })
        });
        let outcome = self.authorize_host_request(session, staged, cancel)?;
        Ok((outcome, next))
    }
}

impl HostContinuation {
    /// Consume the actual owner receipt once. Only a value and console output can leave this pass.
    pub fn finish(self, value: Value) -> Result<(Value, Vec<String>), ScriptError> {
        let check = || {
            if self.cancel.is_cancelled() || self.lease.strong_count() == 0 {
                return Err(ScriptError::Cancelled);
            }
            crate::check_approval(
                &self.host.approvals.lock().unwrap(),
                self.fingerprint,
                &self.approval,
            )
        };
        check()?;
        let mut input: crate::wire::Request = serde_json::from_slice(&self.input)?;
        input.project.host_replies.push(Receipt {
            request: self.request.clone(),
            value,
        });
        let output =
            crate::process::evaluate(&self.host.executable, &input, check)?.map_err(|failure| {
                failure.into_error(crate::javascript_line_breaks(&input.source).count() + 1)
            })?;
        if output.answered != [self.request.clone()]
            || output.host_request.is_some()
            || !output.standalone()
            || output.theme_action.is_some()
            || !self.request.permitted(
                &input.project.host_tools,
                output.declaration.as_ref().map(|t| t.can),
            )
        {
            return Err(ScriptError::Input("expected only the approved host call"));
        }
        Ok((output.result, output.log))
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
        evaluate(names, can, body, Vec::new())
    }

    fn evaluate(
        names: &[&str],
        can: &str,
        body: &str,
        host_replies: Vec<Receipt>,
    ) -> Outcome<crate::wire::Failure> {
        let request = Request {
            mode: RunMode::Run,
            source: format!("tool({{can:'{can}',run(){{{body}}}}});"),
            arguments: json!({}),
            project: ProjectView {
                host_tools: names.iter().map(|name| (*name).into()).collect(),
                host_replies,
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
    fn local_catalog_lists_only_reviewed_names_with_their_original_safety_and_fields() {
        for (name, safety, fields) in [
            (
                "install_downloads",
                "destroy",
                json!(["ids", "source", "update"]),
            ),
            ("remove_downloads", "destroy", json!(["ids", "source"])),
            (
                "save_preset",
                "destroy",
                json!(["deviceIndex", "displayName", "trackId"]),
            ),
            ("scan_sample_packs", "change", json!([])),
            (
                "open_plugin_editor",
                "change",
                json!(["deviceIndex", "trackId"]),
            ),
            (
                "close_plugin_editor",
                "change",
                json!(["deviceIndex", "trackId"]),
            ),
            (
                "set_plugin_state",
                "change",
                json!(["base64State", "deviceIndex", "trackId"]),
            ),
        ] {
            let query = format!(
                r#"
                const name='{name}';
                const entries=nota.list().filter(e=>e.name===name);
                if (!nota[name]) {{
                    try {{ nota.describe(name); return 'exposed'; }} catch (_) {{ return entries.length; }}
                }}
                return [entries.length, entries[0].safety, Object.keys(nota.describe(name).properties ?? {{}}).sort(), typeof nota[name.toUpperCase()]];
            "#
            );
            assert_eq!(run(&[], "destroy", &query).unwrap().result, 0, "{name}");
            assert_eq!(
                run(&[name], "destroy", &query).unwrap().result,
                json!([1, safety, fields, "undefined"]),
                "{name}"
            );
        }
    }

    #[test]
    fn only_a_matching_owner_result_can_reach_the_next_statement() {
        let names = ["install_downloads", "remove_downloads"];
        let body = "const rows=nota.install_downloads({source:'packs',ids:['alpha']});";
        let call = format!("{body}return rows[0].outcome;");
        let staged = run(&names, "destroy", &call).unwrap();
        assert!(staged.result.is_null());
        let request = staged.host_request.unwrap();
        let finish = |code: &str| {
            evaluate(
                &names,
                "destroy",
                code,
                vec![Receipt {
                    request: request.clone(),
                    value: json!([{"id":"alpha","outcome":"installed"}]),
                }],
            )
        };
        assert_eq!(finish(&call).unwrap().result, "installed");
        for invalid in [
            call.replace("alpha", "bravo"),
            call.replace("install_downloads", "remove_downloads"),
            "return 42;".to_owned(),
            format!("{body}nota.set_tempo({{bpm:90}});"),
        ] {
            assert!(finish(&invalid).is_err(), "{invalid}");
        }
        assert!(run(&names, "change", &call).is_err());
        assert!(
            run(
                &names,
                "destroy",
                &call.replace("install_downloads", "INSTALL_DOWNLOADS")
            )
            .is_err()
        );
    }

    #[test]
    fn a_receipt_can_supply_arguments_to_a_second_review_but_cannot_approve_it() {
        let names = ["controller_inject", "controller_sent"];
        let body = "const uid=nota.controller_inject({portName:'Local',bytes:'B0 07 7F'});
            return nota.controller_sent({portName:uid.slice(5)}).split(' ').length;";
        let first = run(&names, "change", body).unwrap().host_request.unwrap();
        let answers = || {
            vec![Receipt {
                request: first.clone(),
                value: json!("test:Local"),
            }]
        };
        let second = evaluate(&names, "change", body, answers()).unwrap();
        assert!(second.result.is_null());
        let pending = second.host_request.unwrap();
        assert_eq!(pending.name, "controller_sent");
        assert_eq!(pending.arguments, json!({"portName":"Local"}));
        let both = || {
            let mut receipts = answers();
            receipts.push(Receipt {
                request: pending.clone(),
                value: json!("B0 07 7F"),
            });
            receipts
        };
        assert_eq!(evaluate(&names, "change", body, both()).unwrap().result, 3);
        for changed in [
            body.replace("uid.slice(5)", "'Other'"),
            body.replace("const uid=", "return "),
            body.replace("controller_inject", "controller_sent"),
            "try { nota.controller_sent({portName:'Local'}); } catch (_) {}".into(),
        ] {
            assert!(
                evaluate(&names, "change", &changed, both()).is_err(),
                "{changed}"
            );
        }
    }

    #[test]
    fn repeated_identical_reads_consume_one_receipt_each_and_stop_at_the_limit() {
        let names = ["controller_sent"];
        let read = "nota.controller_sent({portName:'Local'})";
        let body = format!("return [{read},{read}];");
        let request = run(&names, "read", &body).unwrap().host_request.unwrap();
        let answer = |value| Receipt {
            request: request.clone(),
            value,
        };
        let both = vec![answer(json!("01")), answer(json!(""))];
        assert_eq!(
            evaluate(&names, "read", &body, both).unwrap().result,
            json!(["01", ""])
        );
        let all = (0..MAX_REQUESTS).map(|_| answer(json!(""))).collect();
        let forever = format!("while(true) {{ {read}; }}");
        assert!(matches!(evaluate(&names,"read",&forever,all),
            Err(crate::wire::Failure::Rejected(reason)) if reason.contains("host request limit")));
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
        assert!(
            run(
                &names,
                "change",
                &format!("try {{ {inject} }} catch (_) {{ {sent} }}")
            )
            .is_err()
        );
        assert!(
            run(
                &names,
                "change",
                &format!("nota.set_tempo({{bpm:90}});{inject}")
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
