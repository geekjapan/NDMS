// SPDX-License-Identifier: AGPL-3.0-only

use crate::settings::{Translation, loc};
use std::collections::HashSet;
use std::sync::Arc;

use eframe::egui::{self, ScrollArea, Ui};
use ndms_scripts::{
    BundleScript, BundleScriptKind, CallableTool, CheckedJavaScript, ImportedTool, new_script_id,
    review_session_script,
};
use ndms_session::{Command, ProjectSession, ScriptAsset, ScriptAssetKind, Stamp};
use serde_json::Value;

use super::{Intent, ScriptPanel, entries, library};
use crate::custom_devices::export::Confirmation;
use crate::theme;

mod check;
pub(super) mod line_diff;
mod patch_graph;
#[cfg(test)]
mod patch_graph_tests;
mod pending;
#[cfg(test)]
mod pending_tests;

pub(super) use pending::{McpDraft, Pending};

#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum DraftOrigin {
    Mcp,
    Script,
}

impl DraftOrigin {
    pub(crate) fn label(self) -> &'static str {
        match self {
            Self::Mcp => "MCP",
            Self::Script => "Script",
        }
    }
}

struct McpReview {
    draft: McpDraft,
    stamp: Stamp,
    show_original: bool,
    state: ReviewState,
}

enum ReviewState {
    Explicit,
    Preview(Box<ScriptAsset>),
    Withdrawn,
}

#[derive(PartialEq)]
enum CopyOrigin {
    Library,
    Import,
}

pub(super) struct Draft {
    asset: ScriptAsset,
    /// What the project, or an untouched new editor, holds. Any difference is unsaved work.
    saved: ScriptAsset,
    reviewed: Option<ScriptAsset>,
    save_graph_edits: bool,
    check: Option<check::Check>,
    mcp_review: Option<McpReview>,
    original: Option<BundleScript>,
    patch_graph: patch_graph::Editor,
    confirming_removal: bool,
    export: Option<Confirmation<ScriptAsset>>,
    error_line: Option<usize>,
    library_twin: Option<(library::Entry, ImportedTool)>,
    copy_origin: Option<CopyOrigin>,
    updating_project_from_library: bool,
}

pub(super) fn has_editable_id(entry: &Value) -> bool {
    entry["id"].as_str().is_some_and(valid_script_id)
}

pub(crate) fn valid_script_id(id: &str) -> bool {
    id.len() == 36
        && id.bytes().enumerate().all(|(index, byte)| match index {
            8 | 13 | 18 | 23 => byte == b'-',
            _ => byte.is_ascii_digit() || (b'a'..=b'f').contains(&byte),
        })
}

fn kind_label(kind: &ScriptAssetKind) -> &'static str {
    match kind {
        ScriptAssetKind::Script => "JavaScript script",
        ScriptAssetKind::Tool => "JavaScript tool",
        ScriptAssetKind::ToolPatch => "JSON tool patch",
    }
}

fn imported_asset(tool: &ImportedTool) -> ScriptAsset {
    ScriptAsset {
        id: tool.id().to_ascii_lowercase(),
        name: tool.name().trim_end().to_owned(),
        kind: match tool.kind() {
            BundleScriptKind::JavaScript => ScriptAssetKind::Script,
            BundleScriptKind::ToolPatch => ScriptAssetKind::ToolPatch,
        },
        source: tool.source().to_owned(),
        version: tool.version(),
        enabled: true,
        author: Some(tool.author().to_owned()),
        description: Some(tool.description().to_owned()),
    }
}

impl Draft {
    pub(super) fn mark_failed_block(&mut self, id: String) {
        self.patch_graph.mark_failed(id);
    }

    pub(super) fn clear_error(&mut self) {
        self.patch_graph.failed = None;
        self.check = None;
        self.error_line = None;
    }

    pub(super) fn mark_error(&mut self, line: usize) {
        self.error_line = Some(line);
        self.check = None;
    }

    pub(super) fn tools_changed(&mut self) {
        self.patch_graph.tools_changed();
    }

    pub(super) fn name(&self) -> &str {
        &self.asset.name
    }

    pub(super) fn reviews_proposal(&self) -> bool {
        self.mcp_review.is_some()
    }

    fn new() -> Self {
        let asset = ScriptAsset {
            id: new_script_id(),
            name: String::new(),
            kind: ScriptAssetKind::Script,
            source: String::new(),
            version: 1,
            enabled: true,
            author: None,
            description: None,
        };
        Self {
            saved: asset.clone(),
            asset,
            reviewed: None,
            save_graph_edits: true,
            check: None,
            mcp_review: None,
            original: None,
            patch_graph: patch_graph::Editor::default(),
            confirming_removal: false,
            export: None,
            error_line: None,
            library_twin: None,
            copy_origin: None,
            updating_project_from_library: false,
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
        let asset = ScriptAsset {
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
        };
        Ok(Self {
            saved: asset.clone(),
            asset,
            reviewed: None,
            save_graph_edits: true,
            check: None,
            mcp_review: None,
            original: Some(original),
            patch_graph: patch_graph::Editor::default(),
            confirming_removal: false,
            export: None,
            error_line: None,
            library_twin: None,
            copy_origin: None,
            updating_project_from_library: false,
        })
    }

    fn imported(
        session: &ProjectSession,
        tool: &ImportedTool,
        library: Option<&library::Library>,
    ) -> Self {
        let items = entries(session.document());
        let mut draft = Self::new();
        draft.copy_origin = Some(CopyOrigin::Import);
        draft.asset = imported_asset(tool);
        let asset = &mut draft.asset;
        if script_slot_occupied(
            session.document(),
            &asset.id,
            &asset.kind,
            tool.source(),
            None,
        ) || library.is_some_and(|items| items.contains_id(&asset.id))
        {
            asset.id = new_script_id();
        }
        let mut base = asset.name.clone();
        let names: HashSet<_> = items
            .iter()
            .filter_map(|entry| entry["name"].as_str())
            .chain(
                library
                    .into_iter()
                    .flat_map(|items| items.listed().map(|(_, name)| name)),
            )
            .map(str::to_lowercase)
            .collect();
        for number in 2..=names.len() + 1 {
            if !names.contains(&asset.name.to_lowercase()) {
                break;
            }
            let suffix = format!(" {number}");
            while base.encode_utf16().count() + suffix.len() > 48 {
                base.pop();
            }
            asset.name = format!("{}{suffix}", base.trim_end());
        }
        draft
    }

    /// Typed text that the project does not hold yet. A proposal keeps its own record.
    fn unsaved(&self) -> bool {
        self.mcp_review.is_none() && self.asset != self.saved
    }

    /// Store the text as it is. A patch that does not compile yet is still the owner's work, and
    /// Nota writes it too (PatchEditor.cs 220-228). It cannot run before it is valid.
    fn typed(&self, session: &ProjectSession) -> Result<Command, String> {
        let mut command = self.checked_command(session, false)?;
        if let Command::PutScript { asset } = &mut command
            && asset.name.trim().is_empty()
        {
            asset.name = "New script".into();
        }
        Ok(command)
    }

    /// The same editor after the open project was written.
    fn after_save(mut self, session: &ProjectSession) -> Self {
        if let Some(moved) = self
            .original
            .as_ref()
            .and_then(|original| original.after_save(session).ok())
        {
            self.original = Some(moved);
        }
        self
    }

    fn is_new_source(&self) -> bool {
        self.original.is_none() && self.copy_origin.is_none() && self.mcp_review.is_none()
    }

    pub(super) fn show(
        &mut self,
        ui: &mut Ui,
        library_available: bool,
        session: &ProjectSession,
        tools: &[Arc<CallableTool>],
        source_editor: &mut Option<egui::Id>,
        can_run: bool,
    ) -> Option<Intent> {
        let mut intent = None;
        let is_existing = self.original.is_some();
        let new_source = self.is_new_source();
        if let Some(review) = &mut self.mcp_review {
            ui.label(format!(
                "{} draft · {}",
                super::display_source(&review.draft.item.by),
                super::display_source(&review.draft.item.request)
            ));
            if let Some(original) = &self.original {
                let label = if review.show_original {
                    "Show draft"
                } else {
                    "Show mine"
                };
                if ui.add(theme::quiet_button(label)).clicked() {
                    review.show_original = !review.show_original;
                }
                if review.show_original {
                    ui.label(loc("Saved source"));
                    ScrollArea::vertical()
                        .id_salt("saved-script-source")
                        .max_height(300.0)
                        .show(ui, |ui| {
                            ui.monospace(super::display_source(original.source()));
                        });
                    return None;
                }
            }
            if matches!(review.state, ReviewState::Withdrawn) {
                ui.colored_label(
                    theme::role("Danger"),
                    loc("Proposal withdrawn. Copy your edits before closing."),
                );
            } else {
                ui.label(loc(
                    "Review the source before saving. Running requires separate approval.",
                ));
            }
        }
        if self.asset.kind != ScriptAssetKind::ToolPatch {
            self.syntax_check(ui);
        } else {
            self.check = None;
        }
        let mcp_review = self.mcp_review.as_ref();
        let asset = &mut self.asset;
        ui.horizontal_wrapped(|ui| {
            ui.label(loc("Name"));
            crate::theme::text_edit(
                ui,
                egui::TextEdit::singleline(&mut asset.name).desired_width(180.0),
            );
            if is_existing || mcp_review.is_some() {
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
            ui.checkbox(&mut asset.enabled, loc("Enabled"));
            ui.label(loc("Version"));
            ui.add(egui::DragValue::new(&mut asset.version).range(1..=i32::MAX as u32));
        });
        ui.collapsing(loc("Author and description"), |ui| {
            optional_text(ui, "Author", &mut asset.author);
            optional_text(ui, "Description", &mut asset.description);
        });
        if mcp_review.is_some() {
            let original = self.original.as_ref().map_or("", BundleScript::source);
            ui.push_id(("mcp-draft", &asset.id), |ui| {
                line_diff::show(ui, original, &asset.source);
            });
        }
        if asset.kind == ScriptAssetKind::ToolPatch {
            ui.horizontal_wrapped(|ui| {
                ui.selectable_value(&mut self.patch_graph.raw, false, loc("Patch graph"));
                ui.selectable_value(&mut self.patch_graph.raw, true, loc("JSON source"));
                if mcp_review.is_none() && !self.patch_graph.raw && self.reviewed.is_some() {
                    ui.checkbox(&mut self.save_graph_edits, loc("Save each graph edit"))
                        .on_hover_text(loc("Save valid graph changes, Undo and Redo in this project. Each change ends approval."));
                }
            });
            if !self.patch_graph.raw {
                self.patch_graph.show(
                    ui,
                    &mut asset.source,
                    &asset.name,
                    session,
                    tools,
                    can_run && mcp_review.is_none(),
                );
                if self.patch_graph.take_run_requested() && can_run && mcp_review.is_none() {
                    intent = Some(Intent::Run);
                }
                // Only the owner's explicit Save and continue starts this session.
                // A raw edit or a failed save drops the reviewed snapshot.
                if mcp_review.is_none()
                    && self.save_graph_edits
                    && self
                        .reviewed
                        .as_ref()
                        .is_some_and(|saved| saved.source != asset.source)
                {
                    intent = Some(Intent::ContinueDraft);
                }
            }
        }
        let hint = if asset.kind == ScriptAssetKind::ToolPatch {
            "Tool patch JSON"
        } else {
            "JavaScript source"
        };
        if asset.kind != ScriptAssetKind::ToolPatch || self.patch_graph.raw {
            ui.label(hint);
            ScrollArea::vertical()
                .id_salt((&asset.id, mcp_review.is_some()))
                .max_height(300.0)
                .show(ui, |ui| {
                    let editor =
                        super::code_editor::edit(ui, &mut asset.source, hint, self.error_line);
                    *source_editor = Some(editor.id);
                    if editor.changed() {
                        self.error_line = None;
                        self.check = None;
                        self.patch_graph.source_changed();
                    }
                });
            if let Some(editor) = *source_editor {
                let text = super::code_editor::status(ui.ctx(), editor, &asset.source);
                let version = Translation::shared(ui.ctx())
                    .format("Version {0}", &[&asset.version.to_string()]);
                let draft = if mcp_review.is_some() {
                    format!(" · {}", loc("Draft"))
                } else {
                    String::new()
                };
                let text = format!("{text} · {version}{draft}");
                ui.label(theme::secondary(text));
            }
        }
        ui.horizontal_wrapped(|ui| {
            if mcp_review.is_none()
                && ui
                    .add(theme::primary_button("Save and continue"))
                    .on_hover_text(if asset.kind == ScriptAssetKind::ToolPatch {
                        "Save to the project and keep editing. Subsequent graph edits save automatically until switched off."
                    } else {
                        "Ctrl+S to save and review. Ctrl+Enter runs approved source."
                    })
                    .clicked()
            {
                intent = Some(Intent::ContinueDraft);
            }
            if ui
                .add_enabled(
                    mcp_review.is_none_or(|review| !matches!(review.state, ReviewState::Withdrawn)),
                    theme::primary_button("Save to project"),
                )
                .on_hover_text(loc("Save and close the editor"))
                .clicked()
            {
                intent = Some(Intent::SaveDraft);
            }
            if new_source && library_available && session.document().root().is_absolute() && asset.enabled
                && ui.add(theme::quiet_button(loc("Save and remember on this PC")))
                    .on_hover_text(loc("Save your new script to the project. Approve these bytes and store a local copy for review. No MCP sharing."))
                    .clicked()
            {
                intent = Some(Intent::SaveAndRemember(Box::new(asset.clone())));
            }
            if mcp_review.is_some_and(|review| !matches!(review.state, ReviewState::Withdrawn))
                && ui.add(theme::quiet_button(loc("Keep for later")))
                    .on_hover_text(loc("Close the review and keep the draft with your edits."))
                    .clicked()
            {
                intent = Some(Intent::HoldMcpDraft);
            }
            if ui.add(theme::quiet_button(loc("Cancel"))).clicked() {
                intent = Some(Intent::DiscardDraft);
            }
            if is_existing
                && mcp_review.is_none()
                && ui.add(theme::quiet_button(loc("Remove…"))).clicked()
            {
                self.confirming_removal = true;
            }
        });
        if mcp_review.is_none() && !self.updating_project_from_library {
            self.show_sharing(ui, library_available, &mut intent);
        }
        if self.confirming_removal {
            ui.horizontal_wrapped(|ui| {
                ui.label(loc("Remove this script from the project?"));
                if ui
                    .add(theme::quiet_button(loc("Confirm removal")))
                    .clicked()
                {
                    intent = Some(Intent::RemoveDraft);
                }
                if ui.add(theme::quiet_button(loc("Keep script"))).clicked() {
                    self.confirming_removal = false;
                }
            });
        }
        intent
    }

    fn show_sharing(&mut self, ui: &mut Ui, library_available: bool, intent: &mut Option<Intent>) {
        ui.horizontal_wrapped(|ui| {
            if library_available {
                let (label, action) = if self.library_twin.is_some()
                    || self.copy_origin == Some(CopyOrigin::Library)
                {
                    ("Save copy to library", Intent::SaveLibraryCopy)
                } else {
                    ("Save to library", Intent::SaveLibrary)
                };
                if ui.add(theme::quiet_button(label)).clicked() {
                    *intent = Some(action);
                }
            }
            if ui
                .add(theme::quiet_button(loc("Export .notatool…")))
                .clicked()
                && let Some(path) = library::choose_export(&self.asset.id)
                && let Some((destination, _)) =
                    Confirmation::select(&mut self.export, path, self.asset.clone())
            {
                *intent = Some(Intent::ExportTool(destination));
            }
        });
        if let Some((destination, original)) = Confirmation::show(&mut self.export, ui)
            && original == self.asset
        {
            *intent = Some(Intent::ExportTool(destination));
        }
        if let Some((_, tool)) = &self.library_twin
            && self.asset.source != tool.source()
        {
            ui.collapsing(loc("Changes between library and editor"), |ui| {
                line_diff::show(ui, tool.source(), &self.asset.source);
            });
            ui.horizontal_wrapped(|ui| {
                if ui.add(theme::quiet_button(loc("Update library"))).clicked() {
                    *intent = Some(Intent::UpdateLibrary);
                }
                if self.original.is_some()
                    && ui
                        .add(theme::quiet_button(loc(
                            "Review library version for project",
                        )))
                        .clicked()
                {
                    *intent = Some(Intent::UseLibraryVersion);
                }
            });
        }
    }

    fn copy_library_into_project(
        &mut self,
        session: &ProjectSession,
        library: &library::Library,
    ) -> Result<(), String> {
        let original = self
            .original
            .as_ref()
            .ok_or("Open a project script first.")?;
        if self.asset
            != Self::open(
                session,
                original
                    .project_index()
                    .ok_or("Open a project script first.")?,
            )?
            .asset
        {
            return Err(
                "Save or discard editor changes before choosing the library version.".into(),
            );
        }
        let (entry, _) = self
            .library_twin
            .as_ref()
            .ok_or("There is no library version.")?;
        let tool = library.recheck(entry)?;
        let asset = &mut self.asset;
        let version = next_version(asset.version, tool.version())?;
        let kind = match tool.kind() {
            BundleScriptKind::JavaScript if asset.kind == ScriptAssetKind::Tool => {
                ScriptAssetKind::Tool
            }
            BundleScriptKind::JavaScript => ScriptAssetKind::Script,
            BundleScriptKind::ToolPatch => ScriptAssetKind::ToolPatch,
        };
        if script_slot_occupied(
            session.document(),
            &asset.id,
            &kind,
            tool.source(),
            Some(original),
        ) {
            return Err("Another source already occupies the destination script file.".into());
        }
        asset.kind = kind;
        asset.version = version;
        asset.source = tool.source().to_owned();
        self.patch_graph = patch_graph::Editor::default();
        self.confirming_removal = false;
        self.clear_error();
        self.updating_project_from_library = true;
        Ok(())
    }

    fn command(
        &self,
        session: &ProjectSession,
        remove: bool,
        tools: Option<&[Arc<CallableTool>]>,
    ) -> Result<Command, String> {
        let command = self.checked_command(session, remove)?;
        if !remove
            && self.asset.kind == ScriptAssetKind::ToolPatch
            && (self.patch_graph.edited || self.mcp_review.is_some())
        {
            match tools {
                Some(tools) => {
                    ndms_scripts::preview_tool_patch_with_tools(&self.asset.source, tools)
                }
                None => ndms_scripts::validate_reviewable_tool_patch(&self.asset.source),
            }
            .map_err(|error| error.to_string())?;
        }
        Ok(command)
    }

    fn checked_command(&self, session: &ProjectSession, remove: bool) -> Result<Command, String> {
        if let Some(review) = &self.mcp_review {
            if remove {
                return Err("A proposed draft cannot remove a script.".into());
            }
            if review.show_original || matches!(review.state, ReviewState::Withdrawn) {
                return Err("Open a current proposal before saving it.".into());
            }
            if review.stamp != session.stamp() {
                return Err(
                    "The project changed since this draft was opened. Keep it for later, then review it again."
                        .into(),
                );
            }
        }
        if let Some(original) = &self.original {
            let current = review_session_script(
                session,
                original
                    .project_index()
                    .ok_or("Open a project script first.")?,
            );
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
        if script_slot_occupied(
            session.document(),
            &self.asset.id,
            &self.asset.kind,
            &self.asset.source,
            self.original.as_ref(),
        ) {
            return Err("This script ID is already in use. Close and reopen this draft.".into());
        }
        Ok(Command::PutScript {
            asset: self.asset.clone(),
        })
    }
}

fn next_version(first: u32, second: u32) -> Result<u32, String> {
    first
        .max(second)
        .checked_add(1)
        .filter(|version| *version <= i32::MAX as u32)
        .ok_or_else(|| "The script version cannot be increased.".into())
}

fn script_slot_occupied(
    document: &ndms_project::ProjectDocument,
    id: &str,
    kind: &ScriptAssetKind,
    source: &str,
    original: Option<&BundleScript>,
) -> bool {
    let extension = match kind {
        ScriptAssetKind::Script | ScriptAssetKind::Tool => "js",
        ScriptAssetKind::ToolPatch => "patch.json",
    };
    let reference = format!("scripting/{id}.{extension}");
    if original.is_some_and(|existing| existing.reference() == reference) {
        return false;
    }
    if entries(document).iter().any(|entry| {
        original.is_none()
            && entry["id"]
                .as_str()
                .is_some_and(|value| value.eq_ignore_ascii_case(id))
            || entry["file"]
                .as_str()
                .is_some_and(|value| value.eq_ignore_ascii_case(&reference))
    }) || document.staged_script_sidecar(&reference).is_some()
    {
        return true;
    }
    if !document.root().is_absolute() {
        return false;
    }
    match document.root().join(reference).symlink_metadata() {
        Err(error) => error.kind() != std::io::ErrorKind::NotFound,
        Ok(_) if original.is_some() => {
            let kind = if *kind == ScriptAssetKind::ToolPatch {
                BundleScriptKind::ToolPatch
            } else {
                BundleScriptKind::JavaScript
            };
            !ImportedTool::matches_library_source(
                &document.root().join("scripting"),
                id,
                kind,
                source,
            )
            .unwrap_or(false)
        }
        Ok(_) => true,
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
    pub(crate) fn patch_graph_history_shortcuts(&mut self, ctx: &egui::Context) {
        if !self.busy()
            && let Some(draft) = &mut self.draft
            && draft.asset.kind == ScriptAssetKind::ToolPatch
            && !draft.patch_graph.raw
            && !draft.mcp_review.as_ref().is_some_and(|r| r.show_original)
        {
            draft
                .patch_graph
                .history_shortcuts(ctx, &mut draft.asset.source, &draft.asset.name);
        }
    }

    pub(crate) fn stage_mcp_javascript(
        &mut self,
        session: &ProjectSession,
        id: Option<&str>,
        source: CheckedJavaScript,
        request: &str,
    ) -> Result<String, String> {
        self.sync_project(session);
        self.check_new_proposal(id)?;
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
        self.mcp_drafts
            .put(McpDraft::from_editor(DraftOrigin::Mcp, &draft, request));
        Ok(draft.asset.id)
    }

    pub(crate) fn stage_mcp_patch(
        &mut self,
        session: &ProjectSession,
        id: Option<&str>,
        patch: &str,
        request: &str,
    ) -> Result<String, String> {
        self.sync_project(session);
        self.check_new_proposal(id)?;
        let name = ndms_scripts::validate_reviewable_tool_patch(patch)
            .map_err(|error| error.to_string())?;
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
        self.mcp_drafts
            .put(McpDraft::from_editor(DraftOrigin::Mcp, &draft, request));
        Ok(draft.asset.id)
    }

    pub(crate) fn stage_script_draft(
        &mut self,
        session: &ProjectSession,
        draft: ndms_scripts::ToolDraft,
    ) -> Result<(), String> {
        if draft.new
            && (self.has_mcp_draft(&draft.id)
                || entries(session.document())
                    .iter()
                    .any(|entry| entry["id"] == draft.id))
        {
            return Err("The draft ID is already in use.".into());
        }
        let target = (!draft.new).then_some(draft.id.as_str());
        let staged = match draft.content {
            ndms_scripts::DraftContent::JavaScript(source) => {
                self.stage_mcp_javascript(session, target, source, &draft.request)?
            }
            ndms_scripts::DraftContent::ToolPatch(patch) => {
                self.stage_mcp_patch(session, target, &patch, &draft.request)?
            }
        };
        let mut staged = self
            .mcp_drafts
            .take(&staged)
            .expect("draft staged for review");
        staged.revocable = false;
        staged.item.by = DraftOrigin::Script.label().into();
        staged.item.id = draft.id;
        self.mcp_drafts.put(staged);
        Ok(())
    }

    /// Another script may gain a draft at any time. The one under review keeps the owner's edits.
    fn check_new_proposal(&self, id: Option<&str>) -> Result<(), String> {
        let reviewing = self
            .draft
            .as_ref()
            .and_then(|draft| draft.mcp_review.as_ref())
            .is_some_and(|review| Some(review.draft.item.id.as_str()) == id);
        if reviewing {
            return Err("Review or discard the current draft first.".into());
        }
        self.mcp_drafts.check_room(id)
    }

    /// A review that opened by itself ends with its revision. The proposal goes on waiting.
    pub(crate) fn clear_stale_draft(&mut self, stamp: Stamp) {
        let Some(draft) = &mut self.draft else {
            return;
        };
        let Some(review) = draft
            .mcp_review
            .as_mut()
            .filter(|review| review.stamp != stamp)
        else {
            return;
        };
        if let ReviewState::Preview(incoming) = &review.state {
            if draft.asset == **incoming {
                let draft = self.draft.take().and_then(|draft| draft.mcp_review);
                self.mcp_drafts.put(draft.expect("checked review").draft);
            } else {
                review.state = ReviewState::Explicit;
            }
        }
    }

    pub(crate) fn revoke_mcp_draft(&mut self) {
        self.mcp_drafts.revoke();
        if let Some(draft) = &mut self.draft
            && let Some(review) = &mut draft.mcp_review
            && let ReviewState::Preview(incoming) = &review.state
            && review.draft.revocable
        {
            if let Some(previous) = review.draft.previous.take() {
                self.mcp_drafts.put(*previous);
            }
            if draft.asset == **incoming {
                self.draft = None;
            } else {
                review.state = ReviewState::Withdrawn;
            }
        }
    }

    pub(crate) fn has_mcp_draft(&self, id: &str) -> bool {
        self.proposal(id).is_some()
    }

    /// The waiting draft of the script that is open here.
    fn open_script_draft(&self, session: &ProjectSession) -> Option<(&BundleScript, &McpDraft)> {
        let original = self.open_project_script()?;
        let id = entries(session.document()).get(original.project_index()?)?["id"].as_str()?;
        Some((original, self.mcp_drafts.get(id)?))
    }

    fn can_preview(&self, session: &ProjectSession, original: &BundleScript) -> bool {
        if self.busy() {
            return false;
        }
        let Some(editor) = &self.draft else {
            return original.verify_session(session).is_ok();
        };
        !editor.confirming_removal
            && !editor.updating_project_from_library
            && editor.asset.source == original.source()
            && original
                .project_index()
                .and_then(|index| Draft::open(session, index).ok())
                .is_some_and(|saved| {
                    saved.original == editor.original && saved.asset == editor.asset
                })
    }

    pub(super) fn show_mcp_draft(
        &mut self,
        ui: &mut Ui,
        session: &ProjectSession,
        intent: &mut Option<Intent>,
    ) {
        if let Some(id) = self
            .open_script_draft(session)
            .filter(|(original, draft)| !draft.held && self.can_preview(session, original))
            .map(|(_, draft)| draft.item.id.clone())
        {
            // The previous editor owns this frame's input, including consumed save shortcuts.
            if self.draft.is_some()
                && ui.input(|input| {
                    input.raw.events.iter().any(|event| {
                        matches!(
                            event,
                            egui::Event::Text(_)
                                | egui::Event::Paste(_)
                                | egui::Event::Cut
                                | egui::Event::Ime(_)
                                | egui::Event::Key { pressed: true, .. }
                                | egui::Event::PointerButton { .. }
                                | egui::Event::AccessKitActionRequest(_)
                        )
                    })
                })
            {
                ui.ctx().request_repaint();
                return;
            }
            let incoming = self.mcp_drafts.take(&id).expect("current proposal");
            match incoming.into_editor(session, true) {
                Ok(draft) => {
                    self.open_draft(draft);
                    return;
                }
                Err((mut draft, error)) => {
                    draft.held = true;
                    self.mcp_drafts.put(*draft);
                    self.feedback = Some(Err(error));
                }
            }
        }
        let active_editor = self.draft.is_some();
        for draft in self.mcp_drafts.iter() {
            ui.push_id(("mcp-draft-row", &draft.item.id), |ui| {
                ui.horizontal_wrapped(|ui| {
                    let label = if draft.item.kind == ScriptAssetKind::ToolPatch {
                        "Review tool patch"
                    } else {
                        "Review JavaScript draft"
                    };
                    let by = super::display_source(&draft.item.by);
                    ui.label(format!(
                        "{by} draft for {} · {}",
                        super::display_source(&draft.item.name),
                        super::display_source(&draft.item.request)
                    ));
                    if ui
                        .add_enabled(!self.busy() && !active_editor, theme::quiet_button(label))
                        .on_disabled_hover_text(loc("Finish editing before opening this draft."))
                        .clicked()
                    {
                        *intent = Some(Intent::ReviewMcpDraft(draft.item.id.clone()));
                    }
                    if ui
                        .add_enabled(
                            !self.busy(),
                            theme::quiet_button(format!("Discard {by} draft")),
                        )
                        .clicked()
                    {
                        *intent = Some(Intent::DiscardMcpDraft(draft.item.id.clone()));
                    }
                });
            });
        }
        if let Some((original, draft)) = self.open_script_draft(session) {
            ui.push_id(("mcp-draft", &draft.item.id), |ui| {
                line_diff::show(ui, original.source(), &draft.item.source);
            });
        }
    }

    /// Closing a review decides its proposal. Holding it is a separate choice.
    pub(super) fn close_editor(&mut self) {
        if let Some(review) = self.draft.take().and_then(|draft| draft.mcp_review) {
            self.mcp_drafts.decide(review.draft);
        }
    }

    fn open_project_script(&self) -> Option<&BundleScript> {
        match &self.draft {
            Some(draft) => draft.original.as_ref(),
            None => self.review.as_ref().map(|review| &review.bundle),
        }
        .filter(|bundle| bundle.project_index().is_some())
    }

    pub(crate) fn assistant_script_context(&self, session: &ProjectSession) -> Option<String> {
        let bundle = self.open_project_script()?;
        let index = bundle.project_index()?;
        let current = review_session_script(session, index).ok()?;
        if current != *bundle {
            return None;
        }
        let entry = entries(session.document()).get(index)?;
        let id = entry["id"].as_str()?;
        if !valid_script_id(id) || bundle.unambiguous_id(session).is_none() {
            return None;
        }
        let kind = match bundle.kind() {
            BundleScriptKind::JavaScript if entry["kind"] == "tool" => "JavaScript tool",
            BundleScriptKind::JavaScript => "JavaScript script",
            BundleScriptKind::ToolPatch => "JSON tool patch",
        };
        let pending = if self.has_mcp_draft(id) {
            " It has a pending proposal that the user has not accepted."
        } else {
            ""
        };
        Some(format!(
            "The user has a {kind} open in the Scripts panel (item ID {id}).{pending} References to \"this\", \"it\" or \"the script\" mean this item."
        ))
    }

    pub(super) fn has_manual_editor(&self) -> bool {
        self.draft
            .as_ref()
            .is_some_and(|draft| draft.mcp_review.is_none())
    }

    pub(super) fn reviewing_editor(&self) -> bool {
        self.draft.as_ref().is_some_and(|draft| {
            draft.mcp_review.is_none()
                && draft.reviewed.as_ref() == Some(&draft.asset)
                && self
                    .review
                    .as_ref()
                    .is_some_and(|review| draft.original.as_ref() == Some(&review.bundle))
        })
    }

    pub(super) fn invalidate_edited_review(&mut self) {
        if let Some(draft) = &mut self.draft
            && draft
                .reviewed
                .as_ref()
                .is_some_and(|asset| asset != &draft.asset)
        {
            draft.reviewed = None;
            self.revoke_approval();
            self.review = None;
            self.feedback = None;
            self.authoring_notice = None;
        }
    }

    fn open_draft(&mut self, mut draft: Draft) {
        if draft.mcp_review.is_none()
            && let Some(original) = &draft.original
        {
            Self::withdraw_kept(&mut self.kept, &mut self.script_calls, original);
            if let Some(review) = &mut self.review
                && review.bundle.same_item(original)
            {
                if review.bundle == *original {
                    draft.error_line = review.source_error.as_ref().map(|error| error.line);
                    if let Some(id) = &review.failed_block {
                        draft.mark_failed_block(id.clone());
                    }
                }
                review.revoke();
                self.review = None;
            }
        }
        self.draft = Some(draft);
    }

    pub(super) fn save_new_source(
        &mut self,
        session: &mut ProjectSession,
        expected: &ScriptAsset,
    ) -> Result<(), String> {
        if !self.library.available()
            || !session.document().root().is_absolute()
            || !expected.enabled
            || !self
                .draft
                .as_ref()
                .is_some_and(|draft| draft.is_new_source() && draft.asset == *expected)
        {
            return Err("Review the saved source before approving it.".into());
        }
        self.author(Intent::SaveDraft, session)?;
        let index = entries(session.document())
            .iter()
            .position(|item| item["id"] == expected.id)
            .ok_or("Saved script is no longer in this project.")?;
        let review = super::Review::load(session, index, &self.script_calls)?;
        if review.bundle.source() != expected.source {
            return Err("Saved bytes changed. Review the source again.".into());
        }
        self.close_review();
        self.review = Some(review);
        self.authoring_notice = Some("New script saved. Checking approval…");
        Ok(())
    }

    fn recheck_library_twin(&self) -> Result<(), String> {
        let (entry, _) = self
            .draft
            .as_ref()
            .and_then(|draft| draft.library_twin.as_ref())
            .ok_or("There is no library version.")?;
        self.library.recheck(entry).map(drop)
    }

    /// Apply the editor's command. Approval of any other text ends. Returns whether the project
    /// already held exactly this script.
    fn store_draft(
        &mut self,
        session: &mut ProjectSession,
        command: Command,
        remove: bool,
    ) -> Result<bool, String> {
        let draft = self.draft.as_ref().ok_or("Open a script editor first.")?;
        let unchanged = !remove
            && draft
                .original
                .as_ref()
                .and_then(BundleScript::project_index)
                .and_then(|index| Draft::open(session, index).ok())
                .is_some_and(|saved| saved.asset == draft.asset);
        if !unchanged {
            session
                .apply(session.stamp(), &[command])
                .map_err(|error| error.to_string())?;
        }
        if let Some(original) = &draft.original
            && original.verify_session(session).is_err()
        {
            Self::withdraw_kept(&mut self.kept, &mut self.script_calls, original);
            self.project_trust.revoke(original);
        }
        if let Some(review) = &mut self.review
            && review.verify(session).is_err()
        {
            review.revoke();
        }
        Ok(unchanged)
    }

    /// Go on editing the script that the project now holds.
    fn adopt_stored_draft(&mut self, session: &ProjectSession) -> Result<usize, String> {
        let draft = self.draft.as_mut().ok_or("Open a script editor first.")?;
        let index = entries(session.document())
            .iter()
            .position(|entry| entry["id"] == draft.asset.id)
            .ok_or("Cannot locate the saved script.")?;
        let saved = Draft::open(session, index)?;
        draft.saved = saved.asset.clone();
        draft.asset = saved.asset;
        draft.original = saved.original;
        draft.updating_project_from_library = false;
        draft.confirming_removal = false;
        Ok(index)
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
            Intent::New | Intent::NewPatch | Intent::Edit(_) => {
                if self.draft.is_some() {
                    return Err("Finish editing before opening another script.".into());
                }
                let mut draft = match intent {
                    Intent::Edit(index) => Draft::open(session, index)?,
                    Intent::NewPatch => {
                        let mut draft = Draft::new();
                        draft.asset.kind = ScriptAssetKind::ToolPatch;
                        draft.asset.name = "Untitled patch".into();
                        draft.saved = draft.asset.clone();
                        draft
                    }
                    _ => Draft::new(),
                };
                if draft.original.is_some() && self.library.available() {
                    match self.library.find(&draft.asset.id) {
                        Ok(twin) => draft.library_twin = twin,
                        Err(error) => self.feedback = Some(Err(error)),
                    }
                }
                self.open_draft(draft);
            }
            Intent::Import(path) => {
                if self.draft.is_some() {
                    return Err("Close the active editor before importing a tool.".into());
                }
                let tool = ImportedTool::open(&path).map_err(|error| error.to_string())?;
                if self.library.available() {
                    self.library.refresh()?;
                    let mut draft = Draft::imported(session, &tool, Some(&self.library));
                    if self.remembered.reserved_library_id(&draft.asset.id) {
                        draft.asset.id = new_script_id();
                    }
                    self.library.write(&draft.asset, None)?;
                    self.library.refresh()?;
                    self.authoring_notice =
                        Some("Imported into the library. Review and approve before running.");
                } else {
                    self.revoke_review();
                    self.review = None;
                    self.open_draft(Draft::imported(session, &tool, None));
                }
            }
            Intent::RefreshLibrary => self.library.refresh()?,
            Intent::CloseLibrary => self.library.close(),
            Intent::ExportLibrary(entry, destination) => {
                let tool = self.library.recheck(&entry)?;
                library::export(&destination, &imported_asset(&tool))?;
                self.authoring_notice = Some("Exported .notatool.");
            }
            Intent::OpenLibrary(entry) => {
                if self.draft.is_some() {
                    return Err("Close the active editor before opening a library copy.".into());
                }
                let tool = self.library.recheck(&entry)?;
                let mut draft = Draft::imported(session, &tool, None);
                draft.copy_origin = Some(CopyOrigin::Library);
                if self
                    .remembered
                    .reserved_project_id(session, &draft.asset.id)
                {
                    draft.asset.id = new_script_id();
                }
                // The library still holds an untouched copy.
                draft.saved = draft.asset.clone();
                if draft.asset.id.eq_ignore_ascii_case(tool.id()) {
                    draft.library_twin = Some((entry, tool));
                }
                self.revoke_review();
                self.review = None;
                self.open_draft(draft);
            }
            Intent::SaveLibrary
            | Intent::SaveLibraryCopy
            | Intent::UpdateLibrary
            | Intent::ExportTool(_) => {
                let draft = self.draft.as_mut().ok_or("Open a script editor first.")?;
                if draft.mcp_review.is_some() || draft.updating_project_from_library {
                    return Err("Finish reviewing this draft before sharing it.".into());
                }
                let Command::PutScript { mut asset } = draft.command(session, false, None)? else {
                    unreachable!("sharing uses a saved script asset")
                };
                match intent {
                    Intent::ExportTool(path) => {
                        library::export(&path, &asset)?;
                        self.authoring_notice = Some("Exported .notatool.");
                    }
                    Intent::SaveLibraryCopy => {
                        asset.id = new_script_id();
                        self.library.write(&asset, None)?;
                        self.authoring_notice =
                            Some("Saved a separate copy to the script library.");
                    }
                    Intent::SaveLibrary | Intent::UpdateLibrary => {
                        let expected = if matches!(intent, Intent::UpdateLibrary) {
                            let (entry, tool) = draft
                                .library_twin
                                .as_ref()
                                .ok_or("There is no library version.")?;
                            asset.version = next_version(asset.version, tool.version())?;
                            Some(entry)
                        } else {
                            None
                        };
                        self.library.write(&asset, expected)?;
                        draft.library_twin = self.library.find(&asset.id)?;
                        self.authoring_notice = Some("Saved to the script library.");
                    }
                    _ => unreachable!(),
                }
                self.library.close();
            }
            Intent::UseLibraryVersion => {
                let draft = self.draft.as_mut().ok_or("Open a script editor first.")?;
                draft.command(session, false, None)?;
                draft.copy_library_into_project(session, &self.library)?;
                self.authoring_notice =
                    Some("Review this library version, then save it to the project.");
            }
            Intent::ReviewMcpDraft(id) => {
                if self.draft.is_some() {
                    return Err("Close the active editor before opening a draft.".into());
                }
                let incoming = self.mcp_drafts.take(&id).ok_or("No current draft.")?;
                match incoming.into_editor(session, false) {
                    Ok(draft) => self.open_draft(draft),
                    Err((draft, error)) => {
                        self.mcp_drafts.put(*draft);
                        return Err(error);
                    }
                }
            }
            Intent::DiscardMcpDraft(id) => {
                let draft = self.mcp_drafts.take(&id).ok_or("No current draft.")?;
                self.mcp_drafts.decide(draft);
            }
            Intent::HoldMcpDraft => self.hold_review()?,
            Intent::DiscardDraft => {
                if self.reviewing_editor() {
                    self.revoke_review();
                    self.review = None;
                }
                self.close_editor();
            }
            Intent::SaveDraft | Intent::ContinueDraft | Intent::RemoveDraft => {
                let keep = matches!(intent, Intent::ContinueDraft);
                let remove = matches!(intent, Intent::RemoveDraft);
                let draft = self.draft.as_ref().ok_or("Open a script editor first.")?;
                if draft.updating_project_from_library {
                    self.recheck_library_twin()?;
                }
                if keep && draft.mcp_review.is_some() {
                    return Err("Finish reviewing the proposal before running it.".into());
                }
                let command = draft.command(session, remove, Some(&self.script_calls))?;
                let unchanged = self.store_draft(session, command, remove)?;
                if keep {
                    let index = self.adopt_stored_draft(session)?;
                    let draft = self.draft.as_ref().expect("active editor");
                    let bundle = draft.original.clone().expect("opened project script");
                    if !self.reviewing_editor() || !unchanged {
                        self.revoke_review();
                        self.project_trust.recheck(session, index);
                        let mut review = super::Review::new(bundle.clone(), &self.script_calls);
                        if review.validation_error.is_none() {
                            review.approval = self.project_trust.approval(&bundle);
                        }
                        self.review = Some(review);
                    }
                    let draft = self.draft.as_mut().expect("active editor");
                    draft.reviewed = Some(draft.asset.clone());
                } else {
                    if remove {
                        let id = &self.draft.as_ref().expect("active editor").asset.id;
                        self.mcp_drafts.forget_script(id);
                    }
                    self.close_editor();
                }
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
    use std::time::{Duration, Instant};

    use ndms_mcp::{McpServer, Toolsets, TransportView};
    use serde_json::json;

    use crate::mcp_scripts::McpScripts;
    use crate::scripting::mcp_tests::http;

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
        let second = panel
            .stage_mcp_patch(&session, None, patch, "Another item")
            .unwrap();
        assert_ne!(second, id);
        panel
            .author(Intent::DiscardMcpDraft(second.clone()), &mut session)
            .unwrap();
        assert!(!panel.has_mcp_draft(&second));
        assert_eq!(session.stamp(), before);
        assert!(entries(session.document()).is_empty());
        panel
            .author(Intent::ReviewMcpDraft(panel.first_draft()), &mut session)
            .unwrap();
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
        panel
            .author(Intent::DiscardMcpDraft(panel.first_draft()), &mut session)
            .unwrap();
        assert!(
            panel
                .author(Intent::ReviewMcpDraft(panel.first_draft()), &mut session)
                .is_err()
        );
        assert_eq!(review_session_script(&session, 0).unwrap().source(), patch);

        dispatch(&mut panel, &mut session, Intent::Review(0));
        let host = ScriptHost::new(&std::env::current_exe().unwrap()).unwrap();
        let review = panel.review.as_mut().unwrap();
        let fingerprint = review.bundle.fingerprint();
        host.approve(fingerprint);
        review.approval = Some(host.clone());
        for action in [Intent::DiscardDraft, Intent::SaveDraft] {
            panel
                .stage_mcp_patch(&session, Some(&id), &replacement, "")
                .unwrap();
            panel
                .author(Intent::ReviewMcpDraft(panel.first_draft()), &mut session)
                .unwrap();
            assert!(host.is_approved(fingerprint));
            panel.author(action, &mut session).unwrap();
        }
        assert!(!host.is_approved(fingerprint));
        assert_eq!(
            review_session_script(&session, 0).unwrap().source(),
            replacement
        );
    }

    #[test]
    fn kept_approved_tool_remains_callable_while_replacement_is_reviewed() {
        let mut session = ProjectSession::new(ProjectDocument::new());
        let mut panel = ScriptPanel::default();
        let old_patch = r#"{"format":"nota.patch","formatVersion":1,"kind":"tool","meta":{"name":"Synthetic"},"blocks":[{"id":"run","type":"event.run"}],"wires":[]}"#;
        let id = panel
            .stage_mcp_patch(&session, None, old_patch, "")
            .unwrap();
        panel
            .author(Intent::ReviewMcpDraft(panel.first_draft()), &mut session)
            .unwrap();
        panel.author(Intent::SaveDraft, &mut session).unwrap();
        let bundle = review_session_script(&session, 0).unwrap();
        let original = bundle.fingerprint();
        let host = ScriptHost::new(&std::env::current_exe().unwrap()).unwrap();
        host.approve(original);
        let declaration =
            serde_json::from_value(json!({"name":"Synthetic", "can":"read"})).unwrap();
        panel
            .kept
            .push(std::sync::Arc::new(super::super::ScriptPublication {
                host: host.clone(),
                bundle,
                declaration,
            }));
        let replacement = old_patch.replace("Synthetic", "Replacement");
        let before = session.stamp();
        panel
            .stage_mcp_patch(&session, Some(&id), &replacement, "Replace")
            .unwrap();
        panel
            .author(Intent::ReviewMcpDraft(panel.first_draft()), &mut session)
            .unwrap();

        let palette = panel.palette_tools(&session);
        assert_eq!(palette.len(), 1);
        assert_eq!(palette[0].fingerprint, original);
        let published = panel.mcp_publications().next().unwrap();
        assert_eq!(published.bundle.source(), old_patch);
        assert!(
            published
                .host
                .prepare_published_tool(
                    &session,
                    &published.bundle,
                    &published.declaration,
                    json!({})
                )
                .is_ok()
        );
        assert_eq!(session.stamp(), before);

        panel.author(Intent::SaveDraft, &mut session).unwrap();
        let saved = review_session_script(&session, 0).unwrap();
        assert_eq!(saved.source(), replacement);
        assert!(!host.is_approved(original));
        assert!(!host.is_approved(saved.fingerprint()));
        assert!(panel.palette_tools(&session).is_empty());
        assert!(panel.mcp_publications().next().is_none());
    }

    #[test]
    fn saves_exact_inert_bytes_from_new_project_and_removes_in_one_undo_step() {
        let mut session = ProjectSession::new(ProjectDocument::new());
        let mut panel = ScriptPanel::default();
        let id = create_tool(&mut panel, &mut session);
        assert!(panel.review.is_none());
        assert!(panel.pending.is_none());
        assert!(panel.mcp_publications().next().is_none());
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
        let review = Review::load(&session, 0, &[]).unwrap();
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
        let review = Review::load(&session, 0, &[]).unwrap();
        assert!(review.bundle.reference().ends_with(".patch.json"));
        assert_eq!(review.bundle.source(), source);
        assert!(review.validation_error.is_none());
        assert!(review.approval.is_none());
    }

    fn approve_and_inspect(panel: &mut ScriptPanel, session: &mut ProjectSession, index: usize) {
        let ctx = Context::default();
        let stamp = session.stamp();
        dispatch(panel, session, Intent::Review(index));
        dispatch(panel, session, Intent::Approve);
        crate::scripting::tests::wait_for_approval(panel, session, &ctx);
        assert!(
            panel.review.as_ref().unwrap().approval.is_some(),
            "approval failed: {:?}",
            panel
                .feedback
                .as_ref()
                .and_then(|result| result.as_ref().err())
        );
        dispatch(panel, session, Intent::Inspect);
        let limit = Instant::now() + Duration::from_secs(3);
        while panel.pending.is_some() {
            assert!(Instant::now() < limit, "tool inspection did not finish");
            panel.poll(session, &ctx);
            std::thread::sleep(Duration::from_millis(2));
        }
        assert!(
            panel.review.as_ref().unwrap().inspection.is_some(),
            "inspection failed: {:?}",
            panel
                .feedback
                .as_ref()
                .and_then(|result| result.as_ref().err())
        );
        assert_eq!(session.stamp(), stamp);
    }

    fn publish_dependent_tools(panel: &mut ScriptPanel, session: &mut ProjectSession) {
        dispatch(panel, session, Intent::New);
        let asset = &mut panel.draft.as_mut().unwrap().asset;
        asset.name = "Origin".into();
        asset.kind = ScriptAssetKind::Tool;
        asset.source = "tool({name:'Origin',run(){return 1;}});".into();
        assert!(dispatch(panel, session, Intent::SaveDraft));
        for (index, name, target) in [(0, "First", "origin"), (1, "Second", "first")] {
            approve_and_inspect(panel, session, index);
            dispatch(panel, session, Intent::Publish);
            dispatch(panel, session, Intent::KeepPublished);
            let source = json!({
                "format":"nota.patch", "formatVersion":1, "kind":"tool", "meta":{"name":name},
                "blocks":[{"id":"event","type":"event.run"},{"id":"call","type":format!("user.{target}")}],
                "wires":[{"from":"event.fired","to":"call.run"}]
            }).to_string();
            panel
                .stage_mcp_patch(session, None, &source, "Synthetic")
                .unwrap();
            let review = Intent::ReviewMcpDraft(panel.first_draft());
            dispatch(panel, session, review);
            let draft = panel.draft.as_ref().unwrap();
            assert!(draft.command(session, false, None).is_ok());
            assert!(!dispatch(panel, session, Intent::SaveDraft));
            let published = panel.kept[index].clone();
            dispatch(panel, session, Intent::SetCallable(published, true));
            assert!(dispatch(panel, session, Intent::SaveDraft));
        }
    }

    #[test]
    #[ignore = "requires sibling ndms-script-host and its native sandbox"]
    fn withdrawing_a_callable_tool_stops_the_watch_before_its_keep_edit_arrives() {
        let mut session = ProjectSession::new(ProjectDocument::new());
        let mut panel = ScriptPanel::default();
        for (kind, name, source) in [
            (
                ScriptAssetKind::Tool,
                "Set bpm",
                "tool({name:'Set bpm',can:'change',run(){nota.set_tempo({bpm:144});}});",
            ),
            (
                ScriptAssetKind::Script,
                "Listen",
                "on('beat',()=>nota.user_set_bpm(),{onStop:'keep'});",
            ),
        ] {
            dispatch(&mut panel, &mut session, Intent::New);
            let asset = &mut panel.draft.as_mut().unwrap().asset;
            asset.name = name.into();
            asset.kind = kind;
            asset.source = source.into();
            assert!(dispatch(&mut panel, &mut session, Intent::SaveDraft));
        }
        approve_and_inspect(&mut panel, &mut session, 0);
        dispatch(&mut panel, &mut session, Intent::Publish);
        dispatch(&mut panel, &mut session, Intent::KeepPublished);
        let tool = panel.kept[0].clone();
        dispatch(
            &mut panel,
            &mut session,
            Intent::SetCallable(tool.clone(), true),
        );
        approve_and_inspect(&mut panel, &mut session, 1);
        dispatch(&mut panel, &mut session, Intent::StartWatch);
        assert!(panel.listens());
        let ctx = Context::default();
        let frame = |panel: &mut ScriptPanel, session: &mut ProjectSession, beat| {
            panel.poll_with_transport(
                session,
                &ctx,
                ScriptTransport {
                    playing: true,
                    position_beats: beat,
                    ..Default::default()
                },
                None,
                None,
                &mut Default::default(),
            );
        };
        let drain = |panel: &mut ScriptPanel, session: &mut ProjectSession, beat| {
            let limit = Instant::now() + Duration::from_secs(5);
            while panel.handlers_busy() {
                assert!(Instant::now() < limit);
                frame(panel, session, beat);
                std::thread::sleep(Duration::from_millis(1));
            }
        };
        frame(&mut panel, &mut session, 0.);
        assert!(panel.handlers_busy());
        drain(&mut panel, &mut session, 0.);
        assert_eq!(session.document().manifest()["transport"]["bpm"], 144.);
        let stamp = session
            .apply(
                session.stamp(),
                &[ndms_session::Command::SetTempo { bpm: 130. }],
            )
            .unwrap();
        frame(&mut panel, &mut session, 1.);
        assert!(panel.handlers_busy());
        let other_run = panel.script_calls[0].clone();
        dispatch(&mut panel, &mut session, Intent::SetCallable(tool, false));
        assert!(panel.script_calls.is_empty());
        assert!(!panel.listens());
        drain(&mut panel, &mut session, 1.);
        assert_eq!(session.stamp(), stamp);
        assert_eq!(session.document().manifest()["transport"]["bpm"], 130.);
        dispatch(&mut panel, &mut session, Intent::StartWatch);
        assert!(!panel.listens());
        drop(other_run);
    }

    #[test]
    #[ignore = "requires sibling ndms-script-host"]
    fn recorder_revocation_withdraws_the_kept_publication_and_callable_grant() {
        let ctx = Context::default();
        let mut app = crate::Desktop::empty(None, Vec::new());
        app.replace(ProjectDocument::new(), &ctx);
        let session = &mut app.workspace.as_mut().unwrap().session;
        let panel = &mut app.scripts;
        publish_dependent_tools(panel, session);
        approve_and_inspect(panel, session, 0);
        assert_eq!((panel.kept.len(), panel.script_calls.len()), (2, 2));
        let action = ScriptAction {
            stamp: session.stamp(),
            intent: Intent::Revoke,
        };
        app.dispatch_active_recorder(&action, &ctx);
        assert_eq!(app.scripts.kept.len(), 1);
        assert!(app.scripts.script_calls.is_empty());
        assert!(app.scripts.review.as_ref().unwrap().approval.is_none());
    }

    #[test]
    #[ignore = "requires sibling ndms-script-host"]
    fn withdrawing_a_dependency_invalidates_patch_grants_and_open_review() {
        let mut session = ProjectSession::new(ProjectDocument::new());
        let mut panel = ScriptPanel::default();
        publish_dependent_tools(&mut panel, &mut session);
        let origin = panel.kept[0].clone();
        let first = panel.kept[1].clone();
        let old_grant = Arc::downgrade(&panel.script_calls[1]);
        dispatch(&mut panel, &mut session, Intent::Review(2));
        assert!(panel.review.as_ref().unwrap().validation_error.is_none());
        dispatch(
            &mut panel,
            &mut session,
            Intent::SetCallable(origin.clone(), false),
        );
        assert!(panel.script_calls.is_empty());
        assert!(old_grant.upgrade().is_none());
        assert!(panel.review.as_ref().unwrap().validation_error.is_some());
        dispatch(
            &mut panel,
            &mut session,
            Intent::SetCallable(first.clone(), true),
        );
        assert!(panel.script_calls.is_empty());
        dispatch(&mut panel, &mut session, Intent::SetCallable(origin, true));
        assert_eq!(panel.script_calls.len(), 1);
        assert!(panel.review.as_ref().unwrap().validation_error.is_some());
        dispatch(&mut panel, &mut session, Intent::SetCallable(first, true));
        assert!(panel.review.as_ref().unwrap().validation_error.is_none());
    }

    #[test]
    #[ignore = "requires sibling ndms-script-host"]
    fn kept_tools_are_individually_granted_routed_and_withdrawn() {
        let mut session = ProjectSession::new(ProjectDocument::new());
        let mut panel = ScriptPanel::default();
        for (name, access, body) in [
            ("Read tempo", "read", "return nota.get_transport().bpm;"),
            (
                "Write tempo",
                "change",
                "const bpm = nota.user_read_tempo({}) + 31; nota.set_tempo({ bpm }); return bpm;",
            ),
        ] {
            dispatch(&mut panel, &mut session, Intent::New);
            let asset = &mut panel.draft.as_mut().unwrap().asset;
            asset.name = name.into();
            asset.kind = ScriptAssetKind::Tool;
            asset.source = format!(
                r#"export default tool({{
                name: "{name}", description: "Synthetic", can: "{access}", params: {{}},
                run() {{ {body} }}
            }});"#
            );
            assert!(dispatch(&mut panel, &mut session, Intent::SaveDraft));
        }
        let ctx = Context::default();
        let mut scripts = McpScripts::default();
        let mut server =
            McpServer::start_with_toolsets(0, Toolsets::parse("scripting").unwrap()).unwrap();
        let endpoint = server.local_addr();
        let listed = || {
            http(
                endpoint,
                json!({"jsonrpc":"2.0","id":1,"method":"tools/list"}),
            )
        };
        let names = || {
            listed()["result"]["tools"]
                .as_array()
                .unwrap()
                .iter()
                .filter_map(|t| {
                    t["name"]
                        .as_str()
                        .filter(|n| n.starts_with("user_"))
                        .map(str::to_owned)
                })
                .collect::<Vec<_>>()
        };
        for index in 0..2 {
            approve_and_inspect(&mut panel, &mut session, index);
            assert_eq!(panel.mcp_publications().count(), index);
            dispatch(&mut panel, &mut session, Intent::Publish);
            dispatch(&mut panel, &mut session, Intent::ToggleSourceShare);
            scripts
                .sync_source(&mut server, &session, panel.mcp_source_share(&session))
                .unwrap();
            assert!(listed().to_string().contains("read_user_tool"));
            dispatch(&mut panel, &mut session, Intent::KeepPublished);
            assert!(panel.review.is_none());
            scripts
                .sync_source(&mut server, &session, panel.mcp_source_share(&session))
                .unwrap();
            assert!(!listed().to_string().contains("read_user_tool"));
            scripts.sync(&mut server, &mut panel, &session).unwrap();
            assert_eq!(names().len(), index + 1);
        }
        dispatch(&mut panel, &mut session, Intent::Review(0));
        scripts.sync(&mut server, &mut panel, &session).unwrap();
        assert_eq!(names().len(), 2);
        dispatch(&mut panel, &mut session, Intent::Approve);
        assert!(panel.pending_approval.is_some());
        dispatch(&mut panel, &mut session, Intent::Revoke);
        crate::scripting::tests::wait_for_approval(&mut panel, &mut session, &ctx);
        assert!(panel.review.as_ref().unwrap().approval.is_none());
        assert_eq!(panel.kept.len(), 2);
        let original_writer = panel.kept[1].clone();
        session.undo(session.stamp()).unwrap();
        assert!(scripts.sync(&mut server, &mut panel, &session).is_err());
        assert_eq!(names(), ["user_read_tempo"]);
        assert!(
            !original_writer
                .host
                .is_approved(original_writer.bundle.fingerprint())
        );
        session.redo(session.stamp()).unwrap();
        scripts.sync(&mut server, &mut panel, &session).unwrap();
        assert_eq!(names(), ["user_read_tempo"]);
        approve_and_inspect(&mut panel, &mut session, 1);
        dispatch(&mut panel, &mut session, Intent::Publish);
        dispatch(&mut panel, &mut session, Intent::KeepPublished);
        scripts.sync(&mut server, &mut panel, &session).unwrap();
        let reader = panel.kept[0].clone();
        assert!(panel.script_calls.is_empty());
        dispatch(
            &mut panel,
            &mut session,
            Intent::SetCallable(reader.clone(), true),
        );
        assert_eq!(panel.script_calls.len(), 1);
        assert_eq!(
            panel.tools_for(&reader.bundle)[0].id(),
            panel.script_calls[0].id()
        );
        let grant = Arc::downgrade(&panel.script_calls[0]);
        dispatch(
            &mut panel,
            &mut session,
            Intent::SetCallable(reader.clone(), false),
        );
        assert!(grant.upgrade().is_none());
        assert!(reader.host.is_approved(reader.bundle.fingerprint()));
        dispatch(&mut panel, &mut session, Intent::SetCallable(reader, true));
        let stamp = session.stamp();
        for (name, expected) in [("user_read_tempo", "120"), ("user_write_tempo", "151")] {
            server.poll(&mut session);
            let call = std::thread::spawn(move || {
                http(
                    endpoint,
                    json!({
                        "jsonrpc":"2.0","id":2,"method":"tools/call",
                        "params":{"name":name,"arguments":{}}
                    }),
                )
            });
            let limit = Instant::now() + Duration::from_secs(3);
            while !call.is_finished() {
                assert!(Instant::now() < limit);
                server.poll_with_user_tools(
                    &mut session,
                    TransportView::default(),
                    |session, call| {
                        scripts.submit(session, call, &ctx, &panel);
                    },
                );
                scripts.finish(&mut session);
                std::thread::sleep(Duration::from_millis(2));
            }
            let response = call.join().unwrap();
            assert_eq!(response["result"]["content"][0]["text"], expected);
            if name == "user_read_tempo" {
                assert_eq!(session.stamp(), stamp);
            }
        }
        assert_eq!(session.document().manifest()["transport"]["bpm"], 151.0);
        session.undo(session.stamp()).unwrap();
        assert_eq!(session.document().manifest()["transport"]["bpm"], 120.0);
        let reader = panel.kept[0].clone();
        dispatch(
            &mut panel,
            &mut session,
            Intent::WithdrawKept(reader.clone()),
        );
        assert!(!reader.host.is_approved(reader.bundle.fingerprint()));
        assert!(panel.script_calls.is_empty());
        scripts.sync(&mut server, &mut panel, &session).unwrap();
        assert_eq!(names(), ["user_write_tempo"]);
        dispatch(&mut panel, &mut session, Intent::Edit(0));
        panel.draft.as_mut().unwrap().confirming_removal = true;
        assert!(dispatch(&mut panel, &mut session, Intent::RemoveDraft));
        scripts.sync(&mut server, &mut panel, &session).unwrap();
        assert_eq!(names(), ["user_write_tempo"]);
        assert_eq!(panel.kept[0].bundle.project_index(), Some(0));
        session.undo(session.stamp()).unwrap();
        scripts.sync(&mut server, &mut panel, &session).unwrap();
        let writer = panel.kept[0].clone();
        assert_eq!(writer.bundle.project_index(), Some(1));
        // An owner edit can arrive after a remote Redo and before the next catalogue sync.
        session.redo(session.stamp()).unwrap();
        dispatch(&mut panel, &mut session, Intent::Edit(0));
        assert!(!writer.host.is_approved(writer.bundle.fingerprint()));
        scripts.sync(&mut server, &mut panel, &session).unwrap();
        assert!(names().is_empty());
        dispatch(&mut panel, &mut session, Intent::DiscardDraft);
        for change_project in [false, true] {
            approve_and_inspect(&mut panel, &mut session, 0);
            dispatch(&mut panel, &mut session, Intent::Publish);
            dispatch(&mut panel, &mut session, Intent::KeepPublished);
            scripts.sync(&mut server, &mut panel, &session).unwrap();
            let retained = panel.kept[0].clone();
            if change_project {
                session.replace(ProjectDocument::new());
                panel.poll(&mut session, &ctx);
            } else {
                panel.clear_mcp_publication();
            }
            scripts.sync(&mut server, &mut panel, &session).unwrap();
            assert!(names().is_empty());
            assert!(!retained.host.is_approved(retained.bundle.fingerprint()));
        }
    }

    #[test]
    #[ignore = "requires sibling ndms-script-host"]
    fn staged_tool_publication_tracks_edits_disable_undo_removal_and_reopen() {
        let mut session = ProjectSession::new(ProjectDocument::new());
        let mut panel = ScriptPanel::default();
        dispatch(&mut panel, &mut session, Intent::New);
        let asset = &mut panel.draft.as_mut().unwrap().asset;
        asset.name = "Synthetic tempo".into();
        asset.kind = ScriptAssetKind::Tool;
        asset.source = r#"export default tool({
            name: "Synthetic tempo", description: "Set tempo to 133",
            can: "change", params: {},
            run() { nota.set_tempo({ bpm: 133 }); return 133; }
        });"#
            .into();
        let replacement = asset.source.replace("133", "147");
        assert!(dispatch(&mut panel, &mut session, Intent::SaveDraft));
        let mut server =
            McpServer::start_with_toolsets(0, Toolsets::parse("scripting").unwrap()).unwrap();
        let endpoint = server.local_addr();
        let listed = |endpoint| {
            let response = http(
                endpoint,
                json!({"jsonrpc":"2.0","id":1,"method":"tools/list"}),
            );
            response["result"]["tools"]
                .as_array()
                .unwrap()
                .iter()
                .find(|tool| tool["name"] == "user_synthetic_tempo")
                .cloned()
        };
        let call = |endpoint| {
            http(
                endpoint,
                json!({
                    "jsonrpc":"2.0","id":2,"method":"tools/call",
                    "params":{"name":"user_synthetic_tempo","arguments":{}}
                }),
            )
        };
        let assert_unavailable = |endpoint| {
            assert!(listed(endpoint).is_none());
            assert_eq!(call(endpoint)["error"]["code"], -32602);
        };
        let ctx = Context::default();
        let mut scripts = McpScripts::default();
        assert_unavailable(endpoint);
        approve_and_inspect(&mut panel, &mut session, 0);
        scripts.sync(&mut server, &mut panel, &session).unwrap();
        assert_unavailable(endpoint);
        dispatch(&mut panel, &mut session, Intent::Publish);
        let original = panel.mcp_publications().next().cloned().unwrap();
        scripts.sync(&mut server, &mut panel, &session).unwrap();
        assert_eq!(
            listed(endpoint).unwrap()["description"],
            "Set tempo to 133. (User tool)"
        );

        let mut disabled =
            McpServer::start_with_toolsets(0, Toolsets::parse("core").unwrap()).unwrap();
        assert!(
            McpScripts::default()
                .sync(&mut disabled, &mut panel, &session)
                .is_err()
        );
        assert_unavailable(disabled.local_addr());

        server.poll(&mut session);
        let stale = std::thread::spawn(move || call(endpoint));
        let mut submitted = false;
        let limit = Instant::now() + Duration::from_secs(3);
        while !submitted {
            assert!(
                Instant::now() < limit && !stale.is_finished(),
                "old tool call did not reach the owner"
            );
            server.poll_with_user_tools(&mut session, TransportView::default(), |session, call| {
                scripts.submit(session, call, &ctx, &panel);
                submitted = true;
            });
            std::thread::sleep(Duration::from_millis(2));
        }

        dispatch(&mut panel, &mut session, Intent::Edit(0));
        panel.draft.as_mut().unwrap().asset.source = replacement.clone();
        assert!(dispatch(&mut panel, &mut session, Intent::SaveDraft));
        assert!(!original.host.is_approved(original.bundle.fingerprint()));
        let updated = session.stamp();
        scripts.finish(&mut session);
        let response = stale.join().unwrap();
        assert_eq!(response["result"]["isError"], true);
        assert_eq!(
            response["result"]["content"][0]["text"],
            "This user tool request is no longer current."
        );
        assert_eq!(session.stamp(), updated);
        assert_eq!(session.document().manifest()["transport"]["bpm"], 120.0);
        scripts.sync(&mut server, &mut panel, &session).unwrap();
        assert_unavailable(endpoint);

        approve_and_inspect(&mut panel, &mut session, 0);
        dispatch(&mut panel, &mut session, Intent::Publish);
        scripts.sync(&mut server, &mut panel, &session).unwrap();
        assert_eq!(
            listed(endpoint).unwrap()["description"],
            "Set tempo to 147. (User tool)"
        );
        server.poll(&mut session);
        let current = std::thread::spawn(move || call(endpoint));
        let limit = Instant::now() + Duration::from_secs(3);
        while !current.is_finished() {
            assert!(Instant::now() < limit, "replacement tool did not finish");
            server.poll_with_user_tools(&mut session, TransportView::default(), |session, call| {
                scripts.submit(session, call, &ctx, &panel);
            });
            scripts.finish(&mut session);
            std::thread::sleep(Duration::from_millis(2));
        }
        let response = current.join().unwrap();
        assert_eq!(response["result"]["isError"], false);
        assert_eq!(response["result"]["content"][0]["text"], "147");
        assert_eq!(session.document().manifest()["transport"]["bpm"], 147.0);
        session.undo(session.stamp()).unwrap();
        assert_eq!(session.document().manifest()["transport"]["bpm"], 120.0);
        assert_eq!(
            review_session_script(&session, 0).unwrap().source(),
            replacement
        );

        dispatch(&mut panel, &mut session, Intent::Edit(0));
        panel.draft.as_mut().unwrap().asset.enabled = false;
        assert!(dispatch(&mut panel, &mut session, Intent::SaveDraft));
        scripts.sync(&mut server, &mut panel, &session).unwrap();
        assert_unavailable(endpoint);
        dispatch(&mut panel, &mut session, Intent::Review(0));
        dispatch(&mut panel, &mut session, Intent::Approve);
        assert!(matches!(panel.feedback, Some(Err(_))));
        assert!(panel.pending_approval.is_none());
        session.undo(session.stamp()).unwrap();
        assert!(review_session_script(&session, 0).unwrap().enabled());
        panel.poll(&mut session, &ctx);
        scripts.sync(&mut server, &mut panel, &session).unwrap();
        assert_unavailable(endpoint);

        let root = tempfile::tempdir().unwrap();
        let bundle = root.path().join("Synthetic.nota");
        ndms_storage::save_as(session.document(), &bundle).unwrap();
        approve_and_inspect(&mut panel, &mut session, 0);
        dispatch(&mut panel, &mut session, Intent::Publish);
        scripts.sync(&mut server, &mut panel, &session).unwrap();
        assert!(listed(endpoint).is_some());
        dispatch(&mut panel, &mut session, Intent::Edit(0));
        panel.draft.as_mut().unwrap().confirming_removal = true;
        assert!(dispatch(&mut panel, &mut session, Intent::RemoveDraft));
        scripts.sync(&mut server, &mut panel, &session).unwrap();
        assert!(entries(session.document()).is_empty());
        assert_unavailable(endpoint);

        session.replace(ProjectDocument::open(&bundle).unwrap());
        panel.poll(&mut session, &ctx);
        dispatch(&mut panel, &mut session, Intent::Review(0));
        assert_eq!(
            review_session_script(&session, 0).unwrap().source(),
            replacement
        );
        dispatch(&mut panel, &mut session, Intent::Run);
        assert!(matches!(panel.feedback, Some(Err(_))));
        assert!(panel.pending.is_none());
        dispatch(&mut panel, &mut session, Intent::Publish);
        assert!(matches!(panel.feedback, Some(Err(_))));
        scripts.sync(&mut server, &mut panel, &session).unwrap();
        assert_unavailable(endpoint);
        assert_eq!(session.document().manifest()["transport"]["bpm"], 120.0);
        assert!(!session.can_undo());
    }
}

#[cfg(all(test, any(target_os = "macos", target_os = "linux")))]
mod javascript_tests;
