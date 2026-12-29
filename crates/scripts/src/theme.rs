// SPDX-License-Identifier: AGPL-3.0-only

use std::sync::Weak;

use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::{ScriptError, ScriptRun, ToolAccess, wire::RunMode};

pub(crate) const MAX_BYTES: usize = crate::wire::MAX_RESPONSE / 4;
pub(crate) type PublicationCheck = Box<dyn Fn() -> bool + Send>;

pub(crate) const READ_OPERATIONS: &[(&str, &[&str])] =
    &[("list_themes", &[]), ("get_theme", &["id", "look"])];

pub(crate) const CHANGE_OPERATIONS: &[(&str, &[&str])] = &[
    ("set_look", &["look"]),
    ("apply_theme", &["id"]),
    ("try_on_theme", &["theme"]),
    ("revert_try_on", &[]),
];
pub(crate) const DESTROY_OPERATIONS: &[(&str, &[&str])] =
    &[("save_theme", &["theme", "overwrite"])];
pub(crate) const RENDER_OPERATIONS: &[(&str, &[&str])] =
    &[("preview_theme", &["theme", "surfaces", "accent", "look"])];

const MAX_THEME_TEXT_BYTES: usize = 256 * 1024;
const MAX_SELECTOR_BYTES: usize = 256;
const MAX_SURFACE_NAMES: usize = 32;
const MAX_SURFACE_NAME_BYTES: usize = 64;

fn action_kind(name: &str) -> Option<ToolAccess> {
    [
        (CHANGE_OPERATIONS, ToolAccess::Change),
        (DESTROY_OPERATIONS, ToolAccess::Destroy),
        (RENDER_OPERATIONS, ToolAccess::Read),
    ]
    .into_iter()
    .find_map(|(tools, kind)| {
        tools
            .iter()
            .any(|(operation, _)| *operation == name)
            .then_some(kind)
    })
}

#[cfg(feature = "worker")]
pub(crate) fn is_action(name: &str) -> bool {
    action_kind(name).is_some()
}

#[derive(Clone, Copy, Default, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct ActionOffer {
    pub changes: bool,
    pub save: bool,
    pub render: bool,
}

impl ActionOffer {
    pub fn offers(self, name: &str) -> bool {
        match action_kind(name) {
            Some(ToolAccess::Change) => self.changes,
            Some(ToolAccess::Destroy) => self.save,
            Some(ToolAccess::Read) => self.render,
            None => false,
        }
    }

    pub fn permits(self, name: &str, access: Option<ToolAccess>) -> bool {
        self.offers(name)
            && match action_kind(name) {
                Some(ToolAccess::Change) => access != Some(ToolAccess::Read),
                Some(ToolAccess::Destroy) => access == Some(ToolAccess::Destroy),
                Some(ToolAccess::Read) => true,
                None => false,
            }
    }
}

#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Action {
    pub name: String,
    pub arguments: Value,
}

impl Action {
    /// Check the worker output without relying on the worker's MCP binder.
    pub fn valid(&self) -> bool {
        let Some(args) = self.arguments.as_object() else {
            return false;
        };
        let has_text = |key, limit| {
            args.get(key)
                .and_then(Value::as_str)
                .is_some_and(|text| !text.is_empty() && text.len() <= limit)
        };
        match self.name.as_str() {
            "set_look" => args.len() == 1 && has_text("look", MAX_SELECTOR_BYTES),
            "apply_theme" => args.len() == 1 && has_text("id", MAX_SELECTOR_BYTES),
            "try_on_theme" => args.len() == 1 && has_text("theme", MAX_THEME_TEXT_BYTES),
            "revert_try_on" => args.is_empty(),
            "save_theme" => {
                has_text("theme", MAX_THEME_TEXT_BYTES)
                    && args.iter().all(|(key, value)| {
                        key == "theme" || (key == "overwrite" && value.as_bool() == Some(false))
                    })
            }
            "preview_theme" => {
                has_text("theme", MAX_THEME_TEXT_BYTES)
                    && args.iter().all(|(key, value)| match key.as_str() {
                        "theme" => true,
                        "look" | "accent" => value
                            .as_str()
                            .is_some_and(|text| text.len() <= MAX_SELECTOR_BYTES),
                        "surfaces" => value.as_array().is_some_and(|names| {
                            names.len() <= MAX_SURFACE_NAMES
                                && names.iter().all(|name| {
                                    name.is_null()
                                        || name.as_str().is_some_and(|text| {
                                            text.len() <= MAX_SURFACE_NAME_BYTES
                                        })
                                })
                        }),
                        _ => false,
                    })
            }
            _ => false,
        }
    }
}

pub(crate) fn check(publication: Option<&(dyn Fn() -> bool + Send)>) -> Result<(), ScriptError> {
    if publication.is_some_and(|is_current| !is_current()) {
        return Err(ScriptError::Input("desktop appearance is no longer shared"));
    }
    Ok(())
}

impl ScriptRun {
    /// Offer one reviewed desktop theme request until the owner revokes access.
    pub fn with_theme_actions(
        mut self,
        changes: bool,
        save: bool,
        render: bool,
        lease: Weak<()>,
    ) -> Result<Self, ScriptError> {
        if !matches!(self.request.mode, RunMode::Run)
            || self.request.project.can_annotate_versions
            || lease.strong_count() == 0
        {
            return Err(ScriptError::Input(
                "theme actions require a current local grant",
            ));
        }
        self.request.project.theme_actions = Some(ActionOffer {
            changes,
            save,
            render,
        });
        self.theme_action_lease = Some(lease);
        Ok(self)
    }

    /// Attach the already shared appearance view to an approved local run.
    pub fn with_shared_appearance(
        mut self,
        snapshot: String,
        is_current: impl Fn() -> bool + Send + 'static,
    ) -> Result<Self, ScriptError> {
        if !matches!(self.request.mode, RunMode::Run) || snapshot.len() > MAX_BYTES {
            return Err(ScriptError::Input(
                "desktop appearance is unavailable for this script run",
            ));
        }
        check(Some(&is_current))?;
        self.request.project.shared_appearance = Some(snapshot);
        self.appearance_publication = Some(Box::new(is_current));
        Ok(self)
    }
}

#[cfg(all(test, feature = "worker"))]
mod tests {
    use serde_json::{Value, json};

    use crate::{
        arrangement::Arrangement,
        project_view::ProjectView,
        wire::{Outcome, Request},
    };

    use super::*;

    const READ: &str = r#"
        tool({can:'read', run() {
            const names = nota.list().filter(tool => ['get_theme', 'list_themes'].includes(tool.name));
            const result = {names, get: typeof nota.get_theme, list: typeof nota.list_themes,
                            setLook: typeof nota.set_look};
            if (nota.list_themes) result.view = nota.list_themes();
            if (nota.get_theme) {
                result.theme = JSON.parse(nota.get_theme({id:'ndms-classic', look:'new'}));
                result.requiresId = nota.describe('get_theme').required;
                result.invalid = [{id:'unknown'}, {id:'ndms-studio', look:'old'}, {id:7},
                                  {id:'ndms-studio', path:'/synthetic/private'}].map(args => {
                    try { nota.get_theme(args); return null; } catch (error) { return error.name; }
                });
            }
            try { nota.describe('get_theme'); result.described = true; }
            catch { result.described = false; }
            return result;
        }})
    "#;

    fn run(mode: RunMode, files: Option<Value>) -> Outcome {
        let shared_appearance = files.map(|files| {
            json!({
                "listing":{"worn":"ndms-classic","choice":{"look":"classic"}},
                "files":files,
            })
            .to_string()
        });
        let request = Request {
            mode,
            source: READ.into(),
            arguments: json!({}),
            project: ProjectView {
                shared_appearance,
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
    fn approved_local_script_theme_reads_are_scoped_to_a_shared_snapshot() {
        let run = |files| run(RunMode::Run, files).unwrap().result;
        let closed = run(None);
        assert_eq!(
            closed,
            json!({"names":[],"get":"undefined","list":"undefined", "setLook":"undefined","described":false})
        );

        let listing_only = run(Some(Value::Null));
        assert_eq!(listing_only["names"].as_array().unwrap().len(), 1);
        assert_eq!(listing_only["names"][0]["name"], "list_themes");
        assert_eq!(listing_only["view"]["worn"], "ndms-classic");
        assert_eq!(listing_only["get"], "undefined");
        assert_eq!(listing_only["described"], false);

        let open = run(Some(json!([
            ["{}", "{}"],
            [
                "{\"id\":\"ndms-classic\",\"colors\":{\"Panel\":\"#253040\"}}",
                "{}"
            ],
        ])));
        assert_eq!(open["names"].as_array().unwrap().len(), 2);
        assert!(
            open["names"]
                .as_array()
                .unwrap()
                .iter()
                .all(|tool| tool["safety"] == "read")
        );
        assert_eq!(open["view"]["choice"]["look"], "classic");
        assert_eq!(open["theme"]["id"], "ndms-classic");
        assert_eq!(open["theme"]["colors"]["Panel"], "#253040");
        assert_eq!(open["requiresId"], json!(["id"]));
        assert_eq!(
            open["invalid"],
            json!(["NotaError", "NotaError", "NotaError", "NotaError"])
        );
        assert_eq!(open["setLook"], "undefined");
        assert_eq!(open["described"], true);
    }

    #[test]
    fn script_theme_payloads_are_rejected_for_non_local_runs() {
        for mode in [
            RunMode::Inspect,
            RunMode::Published {
                expected: serde_json::from_value(json!({"can":"read"})).unwrap(),
            },
            RunMode::Event {
                event: "stop".into(),
                target: None,
            },
        ] {
            assert!(
                matches!(run(mode, Some(Value::Null)), Err(error) if error == "invalid worker request")
            );
        }
    }
}
