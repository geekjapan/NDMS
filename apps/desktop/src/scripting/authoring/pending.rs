// SPDX-License-Identifier: AGPL-3.0-only

use std::borrow::Cow;

use eframe::egui::Context;
use ndms_project::ProjectDocument;
use ndms_session::{ProjectSession, ScriptAssetKind, ScriptDraft};

use super::{Draft, DraftOrigin, McpReview, ReviewState, entries};
use crate::scripting::ScriptPanel;
use crate::{Desktop, GraphChange};

const MAX_DRAFTS: usize = 64;

/// A proposal waiting for the owner. It belongs to a script, not to one project revision.
#[derive(Clone)]
pub(in crate::scripting) struct McpDraft {
    pub(super) item: ScriptDraft,
    /// It ends when the owner withdraws the MCP permission that delivered it.
    pub(super) revocable: bool,
    /// The project already holds this draft.
    pub(super) saved: bool,
    /// The owner set it aside, so it must not open by itself again.
    pub(super) held: bool,
    /// The project's own draft that this one replaced since the last save.
    pub(super) previous: Option<Box<McpDraft>>,
}

impl McpDraft {
    pub(super) fn from_editor(origin: DraftOrigin, draft: &Draft, request: &str) -> Self {
        Self {
            item: ScriptDraft {
                id: draft.asset.id.clone(),
                kind: draft.asset.kind,
                name: draft.asset.name.clone(),
                source: draft.asset.source.clone(),
                by: origin.label().into(),
                request: request.into(),
                new: draft.original.is_none(),
            },
            revocable: origin == DraftOrigin::Mcp,
            saved: false,
            held: false,
            previous: None,
        }
    }

    /// Compare against the script as it is now, whatever changed since the proposal arrived.
    fn editor(&self, session: &ProjectSession) -> Result<Draft, String> {
        let patch = |kind: &ScriptAssetKind| *kind == ScriptAssetKind::ToolPatch;
        let index = entries(session.document())
            .iter()
            .position(|entry| entry["id"].as_str() == Some(&self.item.id));
        let mut draft = match index {
            Some(index) => Draft::open(session, index)?,
            None if self.item.new => {
                let mut draft = Draft::new();
                draft.asset.id.clone_from(&self.item.id);
                draft.asset.kind = self.item.kind;
                draft.asset.name.clone_from(&self.item.name);
                draft
            }
            None => return Err("The script for this draft is no longer in the project.".into()),
        };
        if patch(&draft.asset.kind) != patch(&self.item.kind) {
            return Err("The script for this draft has another kind.".into());
        }
        draft.asset.source.clone_from(&self.item.source);
        Ok(draft)
    }

    pub(super) fn into_editor(
        self,
        session: &ProjectSession,
        automatic: bool,
    ) -> Result<Draft, (Box<Self>, String)> {
        let mut draft = match self.editor(session) {
            Ok(draft) => draft,
            Err(error) => return Err((Box::new(self), error)),
        };
        draft.mcp_review = Some(McpReview {
            draft: self,
            stamp: session.stamp(),
            show_original: false,
            state: if automatic {
                ReviewState::Preview(Box::new(draft.asset.clone()))
            } else {
                ReviewState::Explicit
            },
        });
        Ok(draft)
    }

    /// The proposal with whatever the owner changed in the review.
    fn edited(&self, source: &str) -> Self {
        let mut draft = self.clone();
        if draft.item.source != source {
            if draft.saved {
                draft.previous = Some(Box::new(self.clone()));
            }
            draft.item.source = source.into();
            draft.saved = false;
        }
        draft
    }
}

/// At most one draft per script, oldest first.
#[derive(Default)]
pub(in crate::scripting) struct Pending {
    drafts: Vec<McpDraft>,
    /// Drafts that the project still holds although the owner decided on them.
    decided: Vec<String>,
}

impl Pending {
    pub(in crate::scripting) fn load(session: &ProjectSession) -> Self {
        let drafts = ndms_session::script_drafts(session.document())
            .into_iter()
            .filter(|item| super::valid_script_id(&item.id))
            .map(|item| McpDraft {
                item,
                revocable: false,
                saved: true,
                held: false,
                previous: None,
            })
            .collect();
        Self {
            drafts,
            decided: Vec::new(),
        }
    }

    pub(super) fn iter(&self) -> impl Iterator<Item = &McpDraft> {
        self.drafts.iter()
    }

    pub(super) fn get(&self, id: &str) -> Option<&McpDraft> {
        self.drafts.iter().find(|draft| draft.item.id == id)
    }

    pub(super) fn check_room(&self, id: Option<&str>) -> Result<(), String> {
        if self.drafts.len() < MAX_DRAFTS || id.is_some_and(|id| self.get(id).is_some()) {
            Ok(())
        } else {
            Err("Review or discard a draft first.".into())
        }
    }

    pub(super) fn put(&mut self, mut draft: McpDraft) {
        let Some(old) = self
            .drafts
            .iter_mut()
            .find(|old| old.item.id == draft.item.id)
        else {
            self.drafts.push(draft);
            return;
        };
        if !draft.saved && draft.previous.is_none() {
            draft.previous = if old.saved {
                Some(Box::new(old.clone()))
            } else {
                old.previous.take()
            };
        }
        *old = draft;
    }

    pub(super) fn take(&mut self, id: &str) -> Option<McpDraft> {
        let index = self.drafts.iter().position(|draft| draft.item.id == id)?;
        Some(self.drafts.remove(index))
    }

    /// The owner accepted or discarded this proposal.
    pub(super) fn decide(&mut self, draft: McpDraft) {
        if draft.saved || draft.previous.is_some() {
            self.decided.push(draft.item.id);
        }
    }

    pub(super) fn forget_script(&mut self, id: &str) {
        self.take(id);
        self.decided.retain(|decided| decided != id);
    }

    /// End proposals that depend on the withdrawn MCP permission.
    pub(super) fn revoke(&mut self) {
        self.drafts.retain_mut(|draft| {
            if !draft.revocable {
                return true;
            }
            match draft.previous.take() {
                Some(previous) => {
                    *draft = *previous;
                    true
                }
                None => false,
            }
        });
    }

    fn retain_scripts(&mut self, session: &ProjectSession) {
        if self.drafts.iter().all(|draft| draft.item.new) {
            return;
        }
        let entries = entries(session.document());
        self.drafts.retain(|draft| {
            draft.item.new
                || entries
                    .iter()
                    .any(|entry| entry["id"].as_str() == Some(&draft.item.id))
        });
    }
}

impl ScriptPanel {
    /// Every proposal without a decision, including the one open for review.
    fn open_proposals(&self) -> Vec<McpDraft> {
        let reviewing = self.draft.as_ref().and_then(|draft| {
            draft
                .mcp_review
                .as_ref()
                .filter(|review| !matches!(review.state, ReviewState::Withdrawn))
                .map(|review| review.draft.edited(&draft.asset.source))
        });
        self.mcp_drafts.iter().cloned().chain(reviewing).collect()
    }

    fn unsaved_proposals(&self) -> bool {
        !self.mcp_drafts.decided.is_empty()
            || self.open_proposals().iter().any(|draft| !draft.saved)
    }

    /// Whether closing the project now would lose a proposal or typed text.
    pub(crate) fn unsaved_drafts(&self) -> bool {
        self.unsaved_proposals() || self.draft.as_ref().is_some_and(Draft::unsaved)
    }

    fn proposed_items(&self) -> Vec<ScriptDraft> {
        self.open_proposals()
            .into_iter()
            .map(|draft| draft.item)
            .collect()
    }

    /// What a recovery copy should hold. The open project does not change.
    pub(crate) fn document_with_drafts<'a>(
        &self,
        session: &'a ProjectSession,
    ) -> Cow<'a, ProjectDocument> {
        let mut document = Cow::Borrowed(session.document());
        if let Some(draft) = self.draft.as_ref().filter(|draft| draft.unsaved())
            && let Ok(command) = draft.typed(session)
            && let Ok(preview) = session.preview(session.stamp(), &[command])
        {
            document = Cow::Owned(preview.document().clone());
        }
        if self.unsaved_proposals()
            && let Ok(Some(stored)) = ndms_session::document_with_script_drafts(
                &document,
                &self.proposed_items(),
                &self.mcp_drafts.decided,
            )
        {
            document = Cow::Owned(stored);
        }
        document
    }

    /// Write the waiting proposals beside their scripts before the project is saved.
    pub(crate) fn keep_drafts(&mut self, session: &mut ProjectSession) -> Result<bool, String> {
        if !self.unsaved_proposals() {
            return Ok(false);
        }
        self.sync_project(session);
        let before = session.stamp();
        let after = session
            .set_script_drafts(before, &self.proposed_items(), &self.mcp_drafts.decided)
            .map_err(|error| error.to_string())?;
        self.mcp_drafts.decided.clear();
        let review = self.draft.as_mut().and_then(|draft| {
            let review = draft.mcp_review.as_mut()?;
            review.draft = review.draft.edited(&draft.asset.source);
            Some(&mut review.draft)
        });
        for draft in self.mcp_drafts.drafts.iter_mut().chain(review) {
            draft.saved = true;
            draft.revocable = false;
            draft.previous = None;
        }
        Ok(before != after)
    }

    /// Put typed text in the project before it is written and when Scripts closes, as Nota does
    /// (MainWindow.Files.cs 361, MainWindow.Scripts.cs 79 and ScriptsPanel.cs 228-231). The editor
    /// stays open. Text that has not been reviewed is not approved.
    pub(crate) fn keep_typed_text(&mut self, session: &mut ProjectSession) -> Result<bool, String> {
        if !self.draft.as_ref().is_some_and(Draft::unsaved) {
            return Ok(false);
        }
        self.sync_project(session);
        let Some(draft) = self.draft.as_ref().filter(|draft| draft.unsaved()) else {
            return Ok(false);
        };
        if draft.updating_project_from_library {
            self.recheck_library_twin()?;
        }
        let before = session.stamp();
        let command = self.draft.as_ref().expect("typed text").typed(session)?;
        self.store_draft(session, command, false)?;
        let typed_name = self.draft.as_ref().expect("typed text").asset.name.clone();
        self.adopt_stored_draft(session)?;
        // The project holds the name without outer spaces. The field keeps what was typed.
        let draft = self.draft.as_mut().expect("typed text");
        if draft.asset.name == typed_name.trim() {
            draft.saved.name.clone_from(&typed_name);
            draft.asset.name = typed_name;
        }
        Ok(before != session.stamp())
    }

    /// Approvals stay with the scripts that this copy holds unchanged. What was shared with a run
    /// or an MCP client ends. Proposals that this copy does not hold go on waiting, and an editor
    /// stays open on the script it was editing.
    pub(crate) fn reset_for_saved_copy(&mut self, session: &ProjectSession) {
        let editor = self
            .draft
            .take_if(|draft| draft.mcp_review.is_none())
            .map(|draft| draft.after_save(session));
        let waiting: Vec<_> = self
            .open_proposals()
            .into_iter()
            .filter(|draft| !draft.saved)
            .collect();
        let decided = std::mem::take(&mut self.mcp_drafts.decided);
        let trust = std::mem::take(&mut self.project_trust);
        let listening = std::mem::take(&mut self.listening);
        let review = self.review.take();
        self.reset();
        self.sync_project(session);
        self.project_trust = trust.after_save(session);
        self.listening = listening.after_save(session);
        self.review = review.and_then(|review| review.after_save(session));
        for id in decided {
            if self.mcp_drafts.take(&id).is_some() {
                self.mcp_drafts.decided.push(id);
            }
        }
        for mut draft in waiting {
            // Saving also restarts the connections. That is not the owner's withdrawal.
            draft.revocable = false;
            self.mcp_drafts.put(draft);
        }
        self.draft = editor;
    }

    pub(in crate::scripting) fn follow_scripts(&mut self, session: &ProjectSession) {
        self.mcp_drafts.retain_scripts(session);
    }

    /// Put the proposal under review back in the list with the owner's edits.
    pub(in crate::scripting) fn hold_review(&mut self) -> Result<(), String> {
        let draft = self
            .draft
            .take_if(|draft| {
                draft
                    .mcp_review
                    .as_ref()
                    .is_some_and(|review| !matches!(review.state, ReviewState::Withdrawn))
            })
            .ok_or("No current draft.")?;
        let review = draft.mcp_review.expect("checked review");
        let mut pending = review.draft.edited(&draft.asset.source);
        pending.held = true;
        self.mcp_drafts.put(pending);
        Ok(())
    }

    /// Source and request of a proposal, for a reader that the owner chose.
    pub(crate) fn proposal(&self, id: &str) -> Option<(&str, &str)> {
        let draft = self.mcp_drafts.get(id).or_else(|| {
            let review = self.draft.as_ref()?.mcp_review.as_ref()?;
            (review.draft.item.id == id && !matches!(review.state, ReviewState::Withdrawn))
                .then_some(&review.draft)
        })?;
        Some((&draft.item.source, &draft.item.request))
    }

    /// Proposals that MCP clients sent since the project was opened or saved.
    pub(crate) fn mcp_proposals(&self) -> impl Iterator<Item = &ScriptDraft> {
        self.mcp_drafts
            .iter()
            .chain(
                self.draft
                    .as_ref()
                    .and_then(|draft| draft.mcp_review.as_ref())
                    .filter(|review| !matches!(review.state, ReviewState::Withdrawn))
                    .map(|review| &review.draft),
            )
            .filter(|draft| draft.revocable)
            .map(|draft| &draft.item)
    }

    #[cfg(test)]
    pub(crate) fn first_draft(&self) -> String {
        self.mcp_drafts
            .iter()
            .next()
            .map(|draft| draft.item.id.clone())
            .unwrap_or_default()
    }
}

impl Desktop {
    /// Store typed text and waiting script drafts with the project that is about to be written.
    /// The error says what only the open window still holds.
    pub(crate) fn keep_script_drafts(&mut self, ctx: &Context) -> Result<(), String> {
        let typed = self.keep_typed_script(ctx);
        let Some(workspace) = &mut self.workspace else {
            return typed;
        };
        match self.scripts.keep_drafts(&mut workspace.session) {
            Ok(true) => self.revision_changed_for_graph(ctx, GraphChange::Presentation),
            Ok(false) => {}
            Err(error) => {
                return Err(format!("Could not save the script drafts. {error}"));
            }
        }
        typed
    }

    /// Leaving the project would drop text that it could not take.
    pub(crate) fn can_leave_script_text(
        &mut self,
        kept: &Result<(), String>,
        next: Option<&crate::Transition>,
    ) -> bool {
        match kept {
            Err(error) if next.is_some() => {
                self.error("Could not save project", error);
                false
            }
            _ => true,
        }
    }

    /// The project was written without this text. Say so in place of the success message.
    pub(crate) fn report_script_text(&mut self, kept: Result<(), String>) {
        if let Err(error) = kept {
            self.error("Saved without the open script", error);
        }
    }

    pub(crate) fn keep_typed_script(&mut self, ctx: &Context) -> Result<(), String> {
        let Some(workspace) = &mut self.workspace else {
            return Ok(());
        };
        match self.scripts.keep_typed_text(&mut workspace.session) {
            Ok(true) => self.revision_changed_for_graph(ctx, GraphChange::Presentation),
            Ok(false) => {}
            Err(error) => {
                return Err(format!(
                    "The text in the script editor is not saved. {error}"
                ));
            }
        }
        Ok(())
    }
}
