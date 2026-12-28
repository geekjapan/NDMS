// SPDX-License-Identifier: AGPL-3.0-only

use crate::{ScriptError, ScriptRun, wire::RunMode};

pub(crate) const MAX_BYTES: usize = crate::wire::MAX_RESPONSE / 4;
pub(crate) type PublicationCheck = Box<dyn Fn() -> bool + Send>;

pub(crate) const READ_OPERATIONS: &[(&str, &[&str])] =
    &[("list_themes", &[]), ("get_theme", &["id", "look"])];

pub(crate) fn check(publication: Option<&(dyn Fn() -> bool + Send)>) -> Result<(), ScriptError> {
    if publication.is_some_and(|is_current| !is_current()) {
        return Err(ScriptError::Input("desktop appearance is no longer shared"));
    }
    Ok(())
}

impl ScriptRun {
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
