// SPDX-License-Identifier: AGPL-3.0-only

use eframe::egui::{self, ScrollArea, Ui};
use ndms_scripts::{BundleScript, CheckedJavaScript, new_script_id, review_session_script};
use ndms_session::{Command, ProjectSession, ScriptAsset, ScriptAssetKind, Stamp};
use serde_json::Value;

use super::{Intent, ScriptPanel, entries};
use crate::theme;

pub(super) struct McpDraft {
    stamp: Stamp,
    draft: Draft,
    request: String,
}

struct JavaScriptReview {
    stamp: Stamp,
    request: String,
}

pub(super) struct Draft {
    asset: ScriptAsset,
    mcp_javascript: Option<JavaScriptReview>,
    original: Option<BundleScript>,
    confirming_removal: bool,
}

pub(super) fn has_editable_id(entry: &Value) -> bool {
    entry["id"].as_str().is_some_and(|id| {
        id.len() == 36
            && id.bytes().enumerate().all(|(index, byte)| match index {
                8 | 13 | 18 | 23 => byte == b'-',
                _ => byte.is_ascii_digit() || (b'a'..=b'f').contains(&byte),
            })
    })
}

fn kind_label(kind: &ScriptAssetKind) -> &'static str {
    match kind {
        ScriptAssetKind::Script => "JavaScript script",
        ScriptAssetKind::Tool => "JavaScript tool",
        ScriptAssetKind::ToolPatch => "JSON tool patch",
    }
}

impl Draft {
    fn new() -> Self {
        Self {
            asset: ScriptAsset {
                id: new_script_id(),
                name: String::new(),
                kind: ScriptAssetKind::Script,
                source: String::new(),
                version: 1,
                enabled: true,
                author: None,
                description: None,
            },
            mcp_javascript: None,
            original: None,
            confirming_removal: false,
        }
    }

    fn open(session: &ProjectSession, index: usize) -> Result<Self, String> {
        let entry = entries(session.document())
            .get(index)
            .filter(|entry| has_editable_id(entry))
            .ok_or("This script does not have an editable Nota ID.")?;
        let original = review_session_script(session, index).map_err(|error| error.to_string())?;
        let kind = match entry["kind"].as_str() {
            Some("tool") => ScriptAssetKind::Tool,
            Some("toolPatch") => ScriptAssetKind::ToolPatch,
            _ => ScriptAssetKind::Script,
        };
        Ok(Self {
            asset: ScriptAsset {
                id: entry["id"].as_str().expect("checked Nota ID").into(),
                kind,
                name: original.name().into(),
                source: original.source().into(),
                version: entry["version"]
                    .as_u64()
                    .and_then(|value| value.try_into().ok())
                    .unwrap_or(1),
                enabled: original.enabled(),
                author: entry["author"].as_str().map(str::to_owned),
                description: entry["description"].as_str().map(str::to_owned),
            },
            mcp_javascript: None,
            original: Some(original),
            confirming_removal: false,
        })
    }

    pub(super) fn show(&mut self, ui: &mut Ui) -> Option<Intent> {
        let mut intent = None;
        let is_existing = self.original.is_some();
        let mcp_javascript = self.mcp_javascript.as_ref();
        if let Some(review) = mcp_javascript {
            ui.label(format!(
                "MCP JavaScript draft · {}",
                super::display_source(&review.request)
            ));
            ui.label("Review the source before saving. Running requires separate approval.");
        }
        let asset = &mut self.asset;
        ui.horizontal_wrapped(|ui| {
            ui.label("Name");
            crate::theme::text_edit(
                ui,
                egui::TextEdit::singleline(&mut asset.name).desired_width(180.0),
            );
            if is_existing || mcp_javascript.is_some() {
                ui.label(kind_label(&asset.kind));
            } else {
                egui::ComboBox::from_id_salt("script-draft-kind")
                    .selected_text(kind_label(&asset.kind))
                    .show_ui(ui, |ui| {
                        for kind in [
                            ScriptAssetKind::Script,
                            ScriptAssetKind::Tool,
                            ScriptAssetKind::ToolPatch,
                        ] {
                            let label = kind_label(&kind);
                            ui.selectable_value(&mut asset.kind, kind, label);
                        }
                    });
            }
        });
        ui.horizontal_wrapped(|ui| {
            ui.checkbox(&mut asset.enabled, "Enabled");
            ui.label("Version");
            ui.add(egui::DragValue::new(&mut asset.version).range(1..=i32::MAX as u32));
        });
        ui.collapsing("Author and description", |ui| {
            optional_text(ui, "Author", &mut asset.author);
            optional_text(ui, "Description", &mut asset.description);
        });
        let hint = if asset.kind == ScriptAssetKind::ToolPatch {
            "Tool patch JSON"
        } else {
            "JavaScript source"
        };
        ui.label(hint);
        ScrollArea::vertical()
            .id_salt(&asset.id)
            .max_height(300.0)
            .show(ui, |ui| {
                crate::theme::text_edit(
                    ui,
                    egui::TextEdit::multiline(&mut asset.source)
                        .code_editor()
                        .hint_text(hint)
                        .desired_rows(9)
                        .desired_width(f32::INFINITY)
                        .char_limit(256 * 1024),
                )
                .on_hover_text(hint);
            });
        ui.horizontal_wrapped(|ui| {
            if ui.add(theme::primary_button("Save to project")).clicked() {
                intent = Some(Intent::SaveDraft);
            }
            if ui.add(theme::quiet_button("Cancel")).clicked() {
                intent = Some(Intent::DiscardDraft);
            }
            if is_existing
                && mcp_javascript.is_none()
                && ui.add(theme::quiet_button("Remove…")).clicked()
            {
                self.confirming_removal = true;
            }
        });
        if self.confirming_removal {
            ui.horizontal_wrapped(|ui| {
                ui.label("Remove this script from the project?");
                if ui.add(theme::quiet_button("Confirm removal")).clicked() {
                    intent = Some(Intent::RemoveDraft);
                }
                if ui.add(theme::quiet_button("Keep script")).clicked() {
                    self.confirming_removal = false;
                }
            });
        }
        intent
    }

    fn command(&self, session: &ProjectSession, remove: bool) -> Result<Command, String> {
        if let Some(review) = &self.mcp_javascript {
            if remove {
                return Err("An MCP JavaScript draft cannot remove a script.".into());
            }
            if review.stamp != session.stamp() {
                return Err("The project changed since this MCP draft was opened.".into());
            }
        }
        if let Some(original) = &self.original {
            let current = review_session_script(session, original.index());
            if !current.is_ok_and(|bundle| bundle == *original) {
                return Err(
                    "The original script changed. Reopen it before replacing or removing it."
                        .into(),
                );
            }
        }
        if remove {
            if !self.confirming_removal || self.original.is_none() {
                return Err("Confirm removal first.".into());
            }
            return Ok(Command::RemoveScript {
                id: self.asset.id.clone(),
            });
        }
        Ok(Command::PutScript {
            asset: self.asset.clone(),
        })
    }
}

fn optional_text(ui: &mut Ui, label: &str, value: &mut Option<String>) {
    let mut text = value.clone().unwrap_or_default();
    ui.horizontal(|ui| {
        ui.label(label);
        if crate::theme::text_edit(ui, egui::TextEdit::singleline(&mut text)).changed() {
            *value = (!text.is_empty()).then_some(text);
        }
    });
}

impl ScriptPanel {
    pub(crate) fn stage_mcp_javascript(
        &mut self,
        session: &ProjectSession,
        id: Option<&str>,
        source: CheckedJavaScript,
        request: &str,
    ) -> Result<String, String> {
        self.sync_project(session);
        self.clear_mcp_draft_if_stale(Some(session.stamp()));
        if self.mcp_draft.is_some()
            || self
                .draft
                .as_ref()
                .is_some_and(|draft| draft.mcp_javascript.is_some())
        {
            return Err("Review or discard the current MCP draft first.".into());
        }
        let mut draft = if let Some(id) = id {
            let mut matches = entries(session.document())
                .iter()
                .enumerate()
                .filter(|(_, entry)| entry["id"].as_str() == Some(id));
            let (index, entry) = matches.next().ok_or("Unknown JavaScript item id.")?;
            if !matches!(entry["kind"].as_str(), None | Some("script" | "tool"))
                || matches.next().is_some()
            {
                return Err("The id does not uniquely identify a JavaScript item.".into());
            }
            Draft::open(session, index)
                .map_err(|_| "The existing JavaScript item cannot be reviewed.")?
        } else {
            let mut draft = Draft::new();
            draft.asset.name = "New script".into();
            draft
        };
        draft.asset.source = source.into_source();
        let id = draft.asset.id.clone();
        self.mcp_draft = Some(McpDraft {
            stamp: session.stamp(),
            draft,
            request: request.to_owned(),
        });
        Ok(id)
    }

    pub(crate) fn stage_mcp_patch(
        &mut self,
        session: &ProjectSession,
        id: Option<&str>,
        patch: &str,
        request: &str,
    ) -> Result<String, String> {
        self.sync_project(session);
        self.clear_mcp_draft_if_stale(Some(session.stamp()));
        if self.mcp_draft.is_some() {
            return Err("Review or discard the pending MCP tool patch first.".into());
        }
        let name = ndms_scripts::validate_tool_patch(patch).map_err(|error| error.to_string())?;
        let mut draft = if let Some(id) = id {
            let mut matches = entries(session.document())
                .iter()
                .enumerate()
                .filter(|(_, entry)| entry["id"].as_str() == Some(id));
            let (index, entry) = matches.next().ok_or("Unknown tool patch id.")?;
            if entry["kind"] != "toolPatch" || matches.next().is_some() {
                return Err("The selected id does not uniquely identify a tool patch.".into());
            }
            Draft::open(session, index)
                .map_err(|_| "The existing tool patch cannot be reviewed.")?
        } else {
            let mut draft = Draft::new();
            draft.asset.kind = ScriptAssetKind::ToolPatch;
            draft.asset.name = name;
            draft
        };
        draft.asset.source = patch.to_owned();
        let id = draft.asset.id.clone();
        self.mcp_draft = Some(McpDraft {
            stamp: session.stamp(),
            draft,
            request: request.to_owned(),
        });
        Ok(id)
    }

    pub(crate) fn clear_mcp_draft_if_stale(&mut self, stamp: Option<Stamp>) {
        if self
            .mcp_draft
            .as_ref()
            .is_some_and(|draft| Some(draft.stamp) != stamp)
        {
            self.mcp_draft = None;
        }
    }

    pub(crate) fn has_mcp_draft(&self, id: &str) -> bool {
        self.mcp_draft
            .as_ref()
            .is_some_and(|draft| draft.draft.asset.id == id)
            || self
                .draft
                .as_ref()
                .is_some_and(|draft| draft.asset.id == id && draft.mcp_javascript.is_some())
    }

    pub(super) fn show_mcp_draft(
        &self,
        ui: &mut Ui,
        session: &ProjectSession,
        intent: &mut Option<Intent>,
    ) {
        if let Some(draft) = self
            .mcp_draft
            .as_ref()
            .filter(|d| d.stamp == session.stamp())
        {
            let label = if draft.draft.asset.kind == ScriptAssetKind::ToolPatch {
                "Review tool patch"
            } else {
                "Review JavaScript draft"
            };
            ui.horizontal_wrapped(|ui| {
                ui.label(format!(
                    "MCP draft · {}",
                    super::display_source(&draft.request)
                ));
                if ui
                    .add_enabled(!self.busy(), theme::quiet_button(label))
                    .clicked()
                {
                    *intent = Some(Intent::ReviewMcpDraft);
                }
                if ui.button("Discard MCP draft").clicked() {
                    *intent = Some(Intent::DiscardMcpDraft);
                }
            });
        }
    }

    pub(super) fn author(
        &mut self,
        intent: Intent,
        session: &mut ProjectSession,
    ) -> Result<(), String> {
        if self.busy() {
            return Err("Stop the current run or event watch before editing a script.".into());
        }
        match intent {
            Intent::New | Intent::Edit(_) => {
                let draft = match intent {
                    Intent::Edit(index) => Draft::open(session, index)?,
                    _ => Draft::new(),
                };
                if let Some(original) = &draft.original
                    && self
                        .review
                        .as_ref()
                        .is_some_and(|review| review.bundle.index() == original.index())
                    && let Some(mut review) = self.review.take()
                {
                    review.revoke();
                }
                self.draft = Some(draft);
            }
            Intent::ReviewMcpDraft => {
                if self.draft.is_some() {
                    return Err("Close the active editor before opening an MCP draft.".into());
                }
                self.clear_mcp_draft_if_stale(Some(session.stamp()));
                let McpDraft {
                    stamp,
                    mut draft,
                    request,
                } = self.mcp_draft.take().ok_or("No current MCP draft.")?;
                if draft.asset.kind != ScriptAssetKind::ToolPatch {
                    draft.mcp_javascript = Some(JavaScriptReview { stamp, request });
                }
                self.draft = Some(draft);
            }
            Intent::DiscardMcpDraft => self.mcp_draft = None,
            Intent::DiscardDraft => self.draft = None,
            Intent::SaveDraft | Intent::RemoveDraft => {
                let remove = matches!(intent, Intent::RemoveDraft);
                let command = self
                    .draft
                    .as_ref()
                    .ok_or("Open a script editor first.")?
                    .command(session, remove)?;
                session
                    .apply(session.stamp(), &[command])
                    .map_err(|error| error.to_string())?;
                if let Some(review) = &mut self.review
                    && review.verify(session).is_err()
                {
                    review.revoke();
                }
                self.draft = None;
                self.authoring_notice = Some(if remove {
                    "Script removed from the project."
                } else {
                    "Saved to the project. Review the source before running it."
                });
            }
            _ => unreachable!("only script editor actions reach authoring"),
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::scripting::{Review, ScriptAction};
    use eframe::egui::Context;
    use ndms_project::ProjectDocument;
    use ndms_scripts::{ScriptHost, ScriptTransport, review_bundle_script};
    use std::fs;

    fn dispatch(panel: &mut ScriptPanel, session: &mut ProjectSession, intent: Intent) -> bool {
        panel.dispatch(
            ScriptAction {
                stamp: session.stamp(),
                intent,
            },
            session,
            &Context::default(),
            ScriptTransport::default(),
        )
    }

    fn create_tool(panel: &mut ScriptPanel, session: &mut ProjectSession) -> String {
        assert!(!dispatch(panel, session, Intent::New));
        let asset = &mut panel.draft.as_mut().unwrap().asset;
        asset.name = "Synthetic tool".into();
        asset.kind = ScriptAssetKind::Tool;
        asset.source = "// synthetic\r\n".into();
        let id = asset.id.clone();
        assert!(dispatch(panel, session, Intent::SaveDraft));
        id
    }

    #[test]
    fn script_tools_mcp_patch_proposal_preserves_saved_source_until_owner_save() {
        let mut session = ProjectSession::new(ProjectDocument::new());
        let mut panel = ScriptPanel::default();
        let patch = r#"{"format":"nota.patch","formatVersion":1,"kind":"tool","meta":{"name":"Synthetic"},"blocks":[{"id":"run","type":"event.run"}],"wires":[]}"#;
        let replacement = patch.replace("Synthetic", "Replacement");
        let before = session.stamp();
        assert!(panel.stage_mcp_patch(&session, None, "{}", "").is_err());
        let id = panel
            .stage_mcp_patch(&session, None, patch, "Synthetic")
            .unwrap();
        assert!(
            panel
                .stage_mcp_patch(&session, None, patch, "Duplicate")
                .is_err()
        );
        assert_eq!(session.stamp(), before);
        assert!(entries(session.document()).is_empty());
        panel.author(Intent::ReviewMcpDraft, &mut session).unwrap();
        assert!(entries(session.document()).is_empty());
        panel.author(Intent::SaveDraft, &mut session).unwrap();
        assert_eq!(entries(session.document())[0]["id"], id);
        assert_eq!(review_session_script(&session, 0).unwrap().source(), patch);
        assert!(panel.review.is_none());
        let saved = session.stamp();
        assert_eq!(
            panel
                .stage_mcp_patch(&session, Some(&id), &replacement, "")
                .unwrap(),
            id
        );
        assert_eq!(session.stamp(), saved);
        assert_eq!(review_session_script(&session, 0).unwrap().source(), patch);
        panel.author(Intent::DiscardMcpDraft, &mut session).unwrap();
        assert!(panel.author(Intent::ReviewMcpDraft, &mut session).is_err());
        assert_eq!(review_session_script(&session, 0).unwrap().source(), patch);
    }

    #[test]
    fn saves_exact_inert_bytes_from_new_project_and_removes_in_one_undo_step() {
        let mut session = ProjectSession::new(ProjectDocument::new());
        let mut panel = ScriptPanel::default();
        let id = create_tool(&mut panel, &mut session);
        assert!(panel.review.is_none());
        assert!(panel.pending.is_none());
        assert!(panel.mcp_publication().is_none());
        assert!(session.is_dirty());

        let root = tempfile::tempdir().unwrap();
        let folder = root.path().join("Synthetic.nota");
        let saved = ndms_storage::save_as(session.document(), &folder).unwrap();
        let sidecar = format!("scripting/{id}.js");
        assert_eq!(
            fs::read(folder.join(&sidecar)).unwrap(),
            b"// synthetic\r\n"
        );
        assert_eq!(
            review_bundle_script(&saved, 0).unwrap().source(),
            "// synthetic\r\n"
        );

        assert!(!dispatch(&mut panel, &mut session, Intent::Edit(0)));
        assert!(!dispatch(&mut panel, &mut session, Intent::RemoveDraft));
        assert_eq!(entries(session.document()).len(), 1);
        panel.draft.as_mut().unwrap().confirming_removal = true;
        assert!(dispatch(&mut panel, &mut session, Intent::RemoveDraft));
        assert!(entries(session.document()).is_empty());
        assert!(session.document().staged_script_sidecar(&sidecar).is_none());
        session.undo(session.stamp()).unwrap();
        assert_eq!(
            review_session_script(&session, 0).unwrap().source(),
            "// synthetic\r\n"
        );

        session.replace(saved);
        assert!(!dispatch(&mut panel, &mut session, Intent::Edit(0)));
        panel.draft.as_mut().unwrap().confirming_removal = true;
        assert!(dispatch(&mut panel, &mut session, Intent::RemoveDraft));
        let without = root.path().join("Without tool.nota");
        let removed = ndms_storage::save_as(session.document(), &without).unwrap();
        assert!(entries(&removed).is_empty());
        assert!(!without.join(&sidecar).exists());
        assert!(folder.join(&sidecar).is_file());
    }

    #[test]
    fn authoring_revokes_existing_approval_and_stale_drafts_preserve_changes() {
        let mut session = ProjectSession::new(ProjectDocument::new());
        let mut panel = ScriptPanel::default();
        create_tool(&mut panel, &mut session);
        assert!(!dispatch(&mut panel, &mut session, Intent::Review(0)));
        let executable = std::env::current_exe().unwrap();
        let host = ScriptHost::new(&executable).unwrap();
        let review = panel.review.as_mut().unwrap();
        let fingerprint = review.bundle.fingerprint();
        host.approve(fingerprint);
        review.approval = Some(host.clone());

        assert!(!dispatch(&mut panel, &mut session, Intent::Edit(0)));
        assert!(!host.is_approved(fingerprint));
        assert!(panel.review.is_none());
        let mut other = panel.draft.as_ref().unwrap().asset.clone();
        other.source = "// synthetic\n".into();
        session
            .apply(session.stamp(), &[Command::PutScript { asset: other }])
            .unwrap();
        panel.draft.as_mut().unwrap().asset.source = "// draft\n".into();
        assert!(!dispatch(&mut panel, &mut session, Intent::SaveDraft));
        assert!(panel.feedback.as_ref().unwrap().is_err());
        assert!(panel.draft.is_some());
        assert_eq!(
            review_session_script(&session, 0).unwrap().source(),
            "// synthetic\n"
        );
        assert!(panel.pending.is_none());
    }

    #[test]
    fn staged_review_cannot_cross_generations_or_ignore_metadata() {
        let mut session = ProjectSession::new(ProjectDocument::new());
        let mut panel = ScriptPanel::default();
        create_tool(&mut panel, &mut session);
        let other = ProjectSession::new(session.document().clone());
        let review = Review::load(&session, 0).unwrap();
        assert!(review.verify(&session).is_ok());
        assert!(review.verify(&other).is_err());
        assert!(review_bundle_script(session.document(), 0).is_err());

        let mut replacement = Draft::open(&session, 0).unwrap().asset;
        replacement.description = Some("Updated description".into());
        session
            .apply(
                session.stamp(),
                &[Command::PutScript { asset: replacement }],
            )
            .unwrap();
        assert!(review.verify(&session).is_err());
    }

    #[test]
    fn invalid_tool_patch_preserves_draft_until_valid_json_is_saved() {
        let mut session = ProjectSession::new(ProjectDocument::new());
        let mut panel = ScriptPanel::default();
        dispatch(&mut panel, &mut session, Intent::New);
        let asset = &mut panel.draft.as_mut().unwrap().asset;
        asset.kind = ScriptAssetKind::ToolPatch;
        asset.name = "Synthetic patch".into();
        asset.source = "{".into();
        assert!(!dispatch(&mut panel, &mut session, Intent::SaveDraft));
        assert!(entries(session.document()).is_empty());
        let asset = &mut panel.draft.as_mut().unwrap().asset;
        assert_eq!(asset.source, "{");
        asset.source = r#"{"format":"nota.patch","formatVersion":1,"kind":"tool","blocks":[{"id":"start","type":"event.run"}],"wires":[]}"#.into();
        let source = asset.source.clone();
        assert!(dispatch(&mut panel, &mut session, Intent::SaveDraft));
        let review = Review::load(&session, 0).unwrap();
        assert!(review.bundle.reference().ends_with(".patch.json"));
        assert_eq!(review.bundle.source(), source);
        assert!(review.validation_error.is_none());
        assert!(review.approval.is_none());
    }

    #[test]
    #[ignore = "requires sibling ndms-script-host"]
    fn staged_tool_requires_explicit_publication_and_removal_withdraws_it() {
        use std::time::{Duration, Instant};

        use ndms_mcp::{McpServer, Toolsets};
        use serde_json::json;

        use crate::mcp_scripts::McpScripts;
        use crate::scripting::mcp_tests::http;

        let mut session = ProjectSession::new(ProjectDocument::new());
        let mut panel = ScriptPanel::default();
        dispatch(&mut panel, &mut session, Intent::New);
        let asset = &mut panel.draft.as_mut().unwrap().asset;
        asset.name = "Synthetic read".into();
        asset.kind = ScriptAssetKind::Tool;
        asset.source = r#"export default tool({
            name: "Synthetic read", description: "Return a test value",
            can: "read", params: {}, run() { return 7; }
        });"#
            .into();
        assert!(dispatch(&mut panel, &mut session, Intent::SaveDraft));
        let revision = session.stamp();
        let mut server =
            McpServer::start_with_toolsets(0, Toolsets::parse("scripting").unwrap()).unwrap();
        let endpoint = server.local_addr();
        let listed = || {
            http(
                endpoint,
                json!({"jsonrpc":"2.0","id":1,"method":"tools/list"}),
            )["result"]["tools"]
                .as_array()
                .unwrap()
                .iter()
                .any(|tool| tool["name"] == "user_synthetic_read")
        };
        let mut scripts = McpScripts::default();
        scripts
            .sync(&mut server, panel.mcp_publication(), &session)
            .unwrap();
        assert!(!listed());
        let ctx = Context::default();
        for intent in [Intent::Review(0), Intent::Approve, Intent::Inspect] {
            if matches!(intent, Intent::Inspect) {
                crate::scripting::tests::wait_for_approval(&mut panel, &mut session, &ctx);
            }
            dispatch(&mut panel, &mut session, intent);
        }
        let limit = Instant::now() + Duration::from_secs(3);
        while panel.pending.is_some() && Instant::now() < limit {
            panel.poll(&mut session, &ctx);
            std::thread::sleep(Duration::from_millis(2));
        }
        assert!(panel.review.as_ref().unwrap().inspection.is_some());
        assert_eq!(session.stamp(), revision);
        assert!(!listed());
        dispatch(&mut panel, &mut session, Intent::Publish);
        scripts
            .sync(&mut server, panel.mcp_publication(), &session)
            .unwrap();
        assert!(listed());

        dispatch(&mut panel, &mut session, Intent::Edit(0));
        panel.draft.as_mut().unwrap().confirming_removal = true;
        assert!(dispatch(&mut panel, &mut session, Intent::RemoveDraft));
        scripts
            .sync(&mut server, panel.mcp_publication(), &session)
            .unwrap();
        assert!(!listed());
    }
}

#[cfg(all(test, target_os = "macos"))]
mod javascript_tests;
