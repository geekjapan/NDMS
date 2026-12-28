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
    (
        "draft_custom_device",
        &["trackId", "deviceIndex", "source", "request"],
    ),
];

#[derive(Deserialize, Serialize)]
#[serde(untagged, deny_unknown_fields, rename_all_fields = "camelCase")]
pub(crate) enum Proposal {
    Tool {
        id: Option<String>,
        request: Option<String>,
        source: Option<String>,
        patch: Option<String>,
    },
    Device {
        track_id: u32,
        device_index: usize,
        source: String,
        request: Option<String>,
    },
}

pub enum EditorDraft {
    Tool(ToolDraft),
    CustomDevice {
        track: ndms_session::TrackId,
        slot: usize,
        source: String,
        request: String,
    },
}

impl std::fmt::Debug for EditorDraft {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Tool(tool) => tool.fmt(f),
            Self::CustomDevice { track, slot, .. } => f
                .debug_struct("CustomDevice")
                .field("track", track)
                .field("slot", slot)
                .finish_non_exhaustive(),
        }
    }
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
        match (name, &draft) {
            (
                "draft_user_tool",
                Self::Tool {
                    source: Some(_), ..
                },
            )
            | ("draft_tool_patch", Self::Tool { patch: Some(_), .. })
            | ("draft_custom_device", Self::Device { .. }) => Some(draft),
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
        let (text, limit, request, reply) = match self {
            Self::Tool {
                id,
                source,
                patch,
                request,
            } => {
                let text = match (source, patch) {
                    (Some(text), None) | (None, Some(text)) => text,
                    _ => return Err("expected either a script or a tool patch"),
                };
                let id = match id {
                    None => reserved,
                    Some(id) if sources.is_some_and(|v| v.draft_target(id, patch.is_some())) => id,
                    Some(_) => return Err("only the owner-shared tool can be revised"),
                };
                (text, wire::MAX_SOURCE, request, id)
            }
            Self::Device {
                track_id,
                device_index,
                source,
                request,
            } => {
                if !sources
                    .is_some_and(|v| v.device_draft_target(project, *track_id, *device_index))
                {
                    return Err("only the owner-shared Custom audio effect can be revised");
                }
                (
                    source,
                    64 * 1024,
                    request,
                    "Draft proposed for owner review in the device editor.",
                )
            }
        };
        if text.trim().is_empty() || text.len() > limit || text.contains('\0') {
            return Err("invalid tool draft source");
        }
        if request
            .as_ref()
            .is_some_and(|message| message.len() > 512 || message.chars().any(char::is_control))
        {
            return Err("invalid tool draft request");
        }
        Ok(reply)
    }

    pub(crate) fn check(
        self,
        run: &ScriptRun,
        host: &ScriptHost,
        cancel: &Cancellation,
    ) -> Result<EditorDraft, ScriptError> {
        let project = &run.request.project;
        let sources = project
            .shared_sources
            .as_deref()
            .map(crate::source_reads::SourceSnapshot::decode)
            .transpose()
            .map_err(ScriptError::Input)?;
        let reply = self
            .target(project, sources.as_ref())
            .map_err(ScriptError::Input)?
            .to_owned();
        match self {
            Self::Device {
                track_id,
                device_index,
                source,
                request,
            } => Ok(EditorDraft::CustomDevice {
                track: crate::track_order::resolve_track(&run.ids, track_id)?,
                slot: device_index,
                source,
                request: request.unwrap_or_default(),
            }),
            Self::Tool {
                id,
                request,
                source,
                patch,
            } => {
                let content = match source {
                    Some(source) => {
                        DraftContent::JavaScript(host.check_javascript(source, cancel)?)
                    }
                    None => {
                        let patch = patch.expect("validated source kind");
                        crate::validate_reviewable_tool_patch(&patch)?;
                        DraftContent::ToolPatch(patch)
                    }
                };
                Ok(EditorDraft::Tool(ToolDraft {
                    id: reply,
                    new: id.is_none(),
                    request: request.unwrap_or_default(),
                    content,
                }))
            }
        }
    }
}
