// SPDX-License-Identifier: AGPL-3.0-only
// Version annotation contract adapted from Nota ea4778c2d0b1048340542d955fdaec28642636e7.
// Copyright (c) 2026 Nota DAW Team and contributors. See AUTHORS.

use ndms_session::Stamp;
use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::{ScriptError, ScriptRun, wire::RunMode};

/// A single owner-confirmed step in live project history.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum HistoryAction {
    Undo,
    Redo,
}

impl HistoryAction {
    pub(crate) fn available(self, session: &ndms_session::ProjectSession) -> bool {
        match self {
            Self::Undo => session.can_undo(),
            Self::Redo => session.can_redo(),
        }
    }
}

impl ScriptRun {
    /// Expose only the availability of the two steps, never past project data.
    pub fn with_history_actions(
        mut self,
        session: &ndms_session::ProjectSession,
    ) -> Result<Self, ScriptError> {
        if self.stamp != session.stamp()
            || !matches!(self.request.mode, RunMode::Run)
            || self.request.project.can_annotate_versions
        {
            return Err(ScriptError::Input(
                "history actions require a current local run",
            ));
        }
        self.request.project.history_actions = Some(
            [HistoryAction::Undo, HistoryAction::Redo]
                .into_iter()
                .filter(|action| action.available(session))
                .collect(),
        );
        Ok(self)
    }
}

pub(crate) const MAX_BYTES: usize = crate::wire::MAX_RESPONSE / 4;
#[cfg(feature = "worker")]
pub(crate) const ANNOTATE_OPERATION: (&str, &[&str]) = (
    "annotate_version",
    &["versionId", "label", "note", "starred"],
);

#[cfg(feature = "worker")]
pub(crate) const SAVE_OPERATION: (&str, &[&str]) = ("save_version", &["note"]);
#[cfg(feature = "worker")]
pub(crate) const SWITCH_OPERATION: (&str, &[&str]) =
    ("switch_version", &["versionId", "discardUnsavedChanges"]);

#[cfg(feature = "worker")]
pub(crate) fn copy_operation(name: &str) -> bool {
    name == SAVE_OPERATION.0 || name == SWITCH_OPERATION.0
}

#[derive(Debug, Deserialize, Serialize)]
#[serde(deny_unknown_fields, rename_all_fields = "camelCase")]
pub enum VersionRequest {
    #[serde(rename = "annotate_version")]
    Annotate(VersionAnnotation),
    #[serde(rename = "save_version")]
    Save { note: Option<String> },
    #[serde(rename = "switch_version")]
    Switch {
        version_id: String,
        #[serde(default)]
        discard_unsaved_changes: bool,
    },
}

impl VersionRequest {
    pub(crate) fn project(
        &self,
        history: &mut Value,
        copies: bool,
        destroy: bool,
    ) -> Result<Value, ScriptError> {
        match self {
            Self::Annotate(item) => return item.project(history),
            Self::Save { note } if copies => {
                if history["historyEnabled"] != true {
                    return Err(ScriptError::Input("Version recording is disabled."));
                }
                check_text(note)?;
            }
            Self::Switch {
                version_id,
                discard_unsaved_changes,
            } if copies && destroy => {
                if !history["versions"].as_array().is_some_and(|items| {
                    items.iter().any(|item| {
                        item["id"].as_str() == Some(version_id) && item["canOpen"] == true
                    })
                }) {
                    return Err(ScriptError::Input(
                        "unknown or incompatible project version",
                    ));
                }
                if history["unsavedChanges"] != false && !discard_unsaved_changes {
                    return Err(ScriptError::Input(
                        "switching versions would discard unsaved edits",
                    ));
                }
            }
            _ => {
                return Err(ScriptError::Input(
                    "version copy permission is required; switching also requires destroy access",
                ));
            }
        }
        // The owner chooses a fresh destination after this run, so the new ID is not known yet.
        Ok(Value::Null)
    }
}

fn check_text<'a>(values: impl IntoIterator<Item = &'a String>) -> Result<(), ScriptError> {
    for value in values {
        if value.len() > 1024
            || value.chars().any(|ch| {
                (ch.is_control() && !matches!(ch, '\n' | '\r' | '\t'))
                    || matches!(ch, '/' | '\\' | ':' | '~')
            })
        {
            return Err(ScriptError::Input("invalid version annotation text"));
        }
    }
    Ok(())
}

#[derive(Debug, Deserialize, Serialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct VersionAnnotation {
    pub version_id: String,
    pub label: Option<String>,
    pub note: Option<String>,
    pub starred: Option<bool>,
}

impl VersionAnnotation {
    pub(crate) fn project(&self, history: &mut Value) -> Result<Value, ScriptError> {
        check_text(self.label.iter().chain(&self.note))?;
        let version = history
            .get_mut("versions")
            .and_then(Value::as_array_mut)
            .and_then(|versions| {
                versions
                    .iter_mut()
                    .find(|version| version["id"].as_str() == Some(self.version_id.as_str()))
            })
            .ok_or(ScriptError::Input("unknown shared version"))?;
        for (field, value) in [("label", &self.label), ("note", &self.note)] {
            if let Some(value) = value {
                let value = value.trim();
                version[field] = if value.is_empty() {
                    Value::Null
                } else {
                    value.into()
                };
            }
        }
        if let Some(starred) = self.starred {
            version["starred"] = starred.into();
        }
        Ok(version.clone())
    }
}

pub(crate) type PublicationCheck = Box<dyn Fn() -> bool + Send>;

pub(crate) fn check(publication: Option<&(dyn Fn() -> bool + Send)>) -> Result<(), ScriptError> {
    if publication.is_some_and(|is_current| !is_current()) {
        return Err(ScriptError::Input(
            "project version history is no longer shared",
        ));
    }
    Ok(())
}

impl ScriptRun {
    /// Offer a single reviewed annotation or a fresh version copy. A script never selects a path.
    pub fn with_version_review(
        self,
        stamp: Stamp,
        versions: Value,
        is_current: impl Fn() -> bool + Send + 'static,
    ) -> Result<Self, ScriptError> {
        let mut run = self.with_version_annotations(stamp, versions, is_current)?;
        run.request.project.can_copy_versions = true;
        Ok(run)
    }

    /// Attach a one-run snapshot for a saved project's directly reviewed JavaScript.
    pub fn with_version_annotations(
        mut self,
        stamp: Stamp,
        versions: Value,
        is_current: impl Fn() -> bool + Send + 'static,
    ) -> Result<Self, ScriptError> {
        if self.request.project.draft_id.is_some()
            || self.request.project.history_actions.is_some()
            || !self.request.user_tools.is_empty()
            || !self.review.as_ref().is_some_and(|review| {
                review.project_index().is_some()
                    && review.kind() == crate::BundleScriptKind::JavaScript
            })
        {
            return Err(ScriptError::Input(
                "version annotation requires a directly reviewed project script",
            ));
        }
        self = self.with_shared_versions(stamp, versions, is_current)?;
        self.request.project.can_annotate_versions = true;
        Ok(self)
    }

    /// Attach the Desktop's sanitized history to a local run already approved for these bytes.
    pub fn with_shared_versions(
        mut self,
        stamp: Stamp,
        versions: Value,
        is_current: impl Fn() -> bool + Send + 'static,
    ) -> Result<Self, ScriptError> {
        if self.stamp != stamp || !matches!(self.request.mode, RunMode::Run) {
            return Err(ScriptError::Input(
                "history is unavailable for this script run",
            ));
        }
        let snapshot = versions.to_string();
        if snapshot.len() > MAX_BYTES {
            return Err(ScriptError::Input(
                "project version history exceeds 128 KiB",
            ));
        }
        check(Some(&is_current))?;
        self.request.project.shared_versions = Some(snapshot);
        self.version_publication = Some(Box::new(is_current));
        Ok(self)
    }
}

#[cfg(all(test, feature = "worker"))]
mod tests {
    use super::*;
    use crate::{
        arrangement::Arrangement,
        project_view::ProjectView,
        wire::{Failure, Outcome, Request},
    };
    use serde_json::json;

    fn run(mode: RunMode, grant: bool, source: &str) -> Outcome<Failure> {
        version_request(mode, grant, false, source)
    }
    fn version_request(mode: RunMode, grant: bool, copies: bool, source: &str) -> Outcome<Failure> {
        let request = Request {
            mode,
            source: source.into(),
            arguments: json!({}),
            project: ProjectView {
                shared_versions: grant.then(|| {
                    json!({"historyEnabled": true, "unsavedChanges": true, "versions": [{
                        "id": "saved", "parent": null, "savedAt": "2026-01-01T00:00:00Z",
                        "label": "Before", "note": "Old note", "starred": false,
                        "current": true, "canOpen": true, "changes": null,
                    }]})
                    .to_string()
                }),
                can_annotate_versions: grant,
                can_copy_versions: copies,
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
    fn version_copy_grants_are_explicit_and_switch_requires_discard_confirmation() {
        let source = r#"tool({can:"change",run(){
            return [typeof nota.save_version, typeof nota.switch_version,
                nota.list().filter(t=>["save_version","switch_version"].includes(t.name)).map(t=>t.safety).sort()];
        }});"#;
        assert_eq!(
            run(RunMode::Run, true, source).unwrap().result,
            json!(["undefined", "undefined", []])
        );
        let reviewed = |source: &str| version_request(RunMode::Run, true, true, source);
        assert_eq!(
            reviewed(source).unwrap().result,
            json!(["function", "function", ["change", "destroy"]])
        );
        let save = reviewed(
            r#"tool({can:"change",run(){ return nota.save_version({note:"New take"}); }});"#,
        )
        .unwrap();
        assert!(
            matches!(save.version_request,Some(VersionRequest::Save{note:Some(note)}) if note=="New take")
        );
        assert!(save.result.is_null());
        let mut disabled = json!({"historyEnabled": false});
        assert!(
            VersionRequest::Save { note: None }
                .project(&mut disabled, true, false)
                .is_err()
        );
        for args in ["", "null", "{}"] {
            let script =
                format!(r#"tool({{can:"change",run(){{return nota.save_version({args});}}}});"#);
            assert!(matches!(
                reviewed(&script).unwrap().version_request,
                Some(VersionRequest::Save { note: None })
            ));
        }
        let switch = reviewed(r#"tool({can:"destroy",run(){ return nota.switch_version({versionId:"saved",discardUnsavedChanges:true}); }});"#).unwrap();
        assert!(
            matches!(switch.version_request,Some(VersionRequest::Switch{version_id,discard_unsaved_changes:true}) if version_id=="saved")
        );
        for source in [
            r#"tool({can:"destroy",run(){nota.switch_version({versionId:"saved"});}});"#,
            r#"tool({can:"change",run(){nota.switch_version({versionId:"saved",discardUnsavedChanges:true});}});"#,
            r#"tool({can:"destroy",run(){nota.switch_version({versionId:"missing",discardUnsavedChanges:true});}});"#,
            r#"tool({can:"change",run(){nota.save_version({path:"custom.nota"});}});"#,
            r#"tool({can:"change",run(){nota.save_version({note:"/private"});}});"#,
            r#"tool({can:"change",run(){nota.save_version({});nota.save_version({});}});"#,
            r#"tool({can:"change",run(){nota.set_tempo({bpm:90});nota.save_version({});}});"#,
        ] {
            assert!(reviewed(source).is_err(), "{source}");
        }
    }

    #[test]
    fn version_annotation_returns_the_projected_version_and_requires_direct_change_access() {
        let source = r#"tool({can:"change", run() {
            const name = "annotate_version";
            if (typeof nota[name] !== "function") {
                let described = true;
                try { nota.describe(name); } catch { described = false; }
                return [typeof nota[name], nota.list().some(t => t.name === name), described];
            }
            const result = nota[name]({versionId:"saved", label:"  New label ", note:"", starred:true});
            return [result, nota.list_versions({}).versions[0],
                nota.list().find(t => t.name === name).safety, nota.describe(name).required];
        }});"#;
        assert_eq!(
            run(RunMode::Run, false, source).unwrap().result,
            json!(["undefined", false, false])
        );
        let output = run(RunMode::Run, true, source).unwrap();
        let expected = json!({
            "id": "saved", "parent": null, "savedAt": "2026-01-01T00:00:00Z",
            "label": "New label", "note": null, "starred": true,
            "current": true, "canOpen": true, "changes": null,
        });
        assert_eq!(
            output.result,
            json!([expected, expected, "change", ["versionId"]])
        );
        assert!(
            matches!(output.version_request,Some(VersionRequest::Annotate(item)) if item.version_id=="saved")
        );
        assert!(output.edits.is_empty());
        for mode in [
            RunMode::Inspect,
            RunMode::Published {
                expected: serde_json::from_value(json!({"can":"change"})).unwrap(),
            },
            RunMode::Event {
                event: "stop".into(),
                target: None,
            },
        ] {
            assert!(run(mode, true, source).is_err());
        }

        let call = r#"nota.annotate_version({versionId:"saved", label:"Replacement"})"#;
        for (access, body) in [
            ("read", format!("try {{ {call} }} catch {{}}")),
            ("change", format!("{call}; {call};")),
            ("change", format!("{call}; throw Error('discard');")),
            ("change", format!("{call}; nota.set_tempo({{bpm:137}});")),
            ("change", format!("nota.set_tempo({{bpm:137}}); {call};")),
            (
                "change",
                r#"nota.annotate_version({versionId:"saved", label:"/private/path"});"#.into(),
            ),
        ] {
            let source = format!("tool({{can:{access:?}, run() {{ {body} }} }});");
            assert!(run(RunMode::Run, true, &source).is_err(), "{source}");
        }
    }
}
