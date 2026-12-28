// SPDX-License-Identifier: AGPL-3.0-only
// Draft operations adapted from Nota DAW Team and contributors (2026).

use crate::{
    Cancellation, CheckedJavaScript, ProjectView, ScriptError, ScriptHost, ScriptRun, wire,
};
use serde::{Deserialize, Serialize};

#[cfg(feature = "worker")]
pub(crate) const OPERATIONS: &[(&str, &[&str])] = &[
    ("draft_user_tool", &["source", "id", "request"]),
    ("draft_tool_patch", &["patch", "id", "request"]),
];

#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Proposal {
    id: Option<String>,
    request: Option<String>,
    source: Option<String>,
    patch: Option<String>,
}

/// A validated editor proposal. Saving and approving it remain separate owner actions.
pub struct ToolDraft {
    pub id: String,
    pub new: bool,
    pub request: String,
    pub content: DraftContent,
}

pub enum DraftContent {
    JavaScript(CheckedJavaScript),
    ToolPatch(String),
}

impl std::fmt::Debug for ToolDraft {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ToolDraft")
            .field("id", &self.id)
            .finish_non_exhaustive()
    }
}

impl ScriptRun {
    /// Reserve a new identity on the owner side for a single interactive run.
    pub fn with_tool_drafts(mut self) -> Result<Self, ScriptError> {
        if !matches!(self.request.mode, wire::RunMode::Run)
            || self.request.project.can_annotate_versions
        {
            return Err(ScriptError::Input("tool drafts require a direct run"));
        }
        self.request.project.draft_id = Some(crate::new_script_id());
        Ok(self)
    }
}

impl Proposal {
    #[cfg(feature = "worker")]
    pub(crate) fn parse(name: &str, args: &str) -> Option<Self> {
        let draft: Self = serde_json::from_str(args).ok()?;
        match name {
            "draft_user_tool" if draft.source.is_some() => Some(draft),
            "draft_tool_patch" if draft.patch.is_some() => Some(draft),
            _ => None,
        }
    }

    pub(crate) fn target<'a>(
        &'a self,
        project: &'a ProjectView,
        sources: Option<&crate::source_reads::SourceSnapshot>,
    ) -> Result<&'a str, &'static str> {
        let reserved = project
            .draft_id
            .as_deref()
            .ok_or("tool drafts are unavailable")?;
        let text = match (&self.source, &self.patch) {
            (Some(text), None) | (None, Some(text)) => text,
            _ => return Err("expected either a script or a tool patch"),
        };
        if text.trim().is_empty() || text.len() > wire::MAX_SOURCE || text.contains('\0') {
            return Err("invalid tool draft source");
        }
        if self
            .request
            .as_ref()
            .is_some_and(|message| message.len() > 512 || message.chars().any(char::is_control))
        {
            return Err("invalid tool draft request");
        }
        match &self.id {
            None => Ok(reserved),
            Some(id) if sources.is_some_and(|v| v.draft_target(id, self.patch.is_some())) => Ok(id),
            Some(_) => Err("only the owner-shared tool can be revised"),
        }
    }

    pub(crate) fn check(
        self,
        project: &ProjectView,
        host: &ScriptHost,
        cancel: &Cancellation,
    ) -> Result<ToolDraft, ScriptError> {
        let sources = project
            .shared_sources
            .as_deref()
            .map(crate::source_reads::SourceSnapshot::decode)
            .transpose()
            .map_err(ScriptError::Input)?;
        let id = self
            .target(project, sources.as_ref())
            .map_err(ScriptError::Input)?
            .to_owned();
        let content = match self.source {
            Some(source) => DraftContent::JavaScript(host.check_javascript(source, cancel)?),
            None => {
                let patch = self.patch.expect("validated source kind");
                crate::validate_reviewable_tool_patch(&patch)?;
                DraftContent::ToolPatch(patch)
            }
        };
        Ok(ToolDraft {
            id,
            new: self.id.is_none(),
            request: self.request.unwrap_or_default(),
            content,
        })
    }
}
