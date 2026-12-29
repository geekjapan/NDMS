// SPDX-License-Identifier: AGPL-3.0-only
// Wire shapes adapted from Nota DAW, Copyright (c) 2026 Nota DAW Team and contributors.

use ndms_session::{Stamp, TrackId};
use serde_json::{Value, json};

#[derive(Clone, Debug, PartialEq)]
pub enum ScriptDraft {
    JavaScript {
        id: Option<String>,
        source: String,
        request: String,
    },
    ToolPatch {
        id: Option<String>,
        patch: String,
        request: String,
    },
    Device {
        track: TrackId,
        slot: usize,
        source: String,
        request: String,
    },
}

pub(crate) fn item_id(id: &str) -> bool {
    id.len() == 36
        && id.bytes().enumerate().all(|(index, byte)| match index {
            8 | 13 | 18 | 23 => byte == b'-',
            _ => byte.is_ascii_hexdigit(),
        })
}

impl ScriptDraft {
    pub(crate) fn parse(name: &str, args: &Value) -> Result<Self, String> {
        let request = args["request"].as_str().unwrap_or_default();
        if request.len() > 512 || request.chars().any(char::is_control) {
            return Err("request must be at most 512 bytes of display text".into());
        }
        let text = |field: &str, limit: usize| -> Result<String, String> {
            let text = args[field].as_str().unwrap_or_default();
            if text.trim().is_empty() || text.len() > limit || text.contains('\0') {
                return Err(format!(
                    "{field} must contain 1 to {limit} bytes of source text"
                ));
            }
            Ok(text.to_owned())
        };
        Ok(match name {
            "draft_user_tool" | "draft_tool_patch" => {
                let id = args["id"].as_str();
                if id.is_some_and(|id| !item_id(id)) {
                    return Err("id must be a script item UUID".into());
                }
                let id = id.map(str::to_ascii_lowercase);
                let request = request.to_owned();
                if name == "draft_user_tool" {
                    Self::JavaScript {
                        id,
                        source: text("source", 256 * 1024)?,
                        request,
                    }
                } else {
                    Self::ToolPatch {
                        id,
                        patch: text("patch", 256 * 1024)?,
                        request,
                    }
                }
            }
            "draft_custom_device" => Self::Device {
                track: crate::tools::track_id(args)?,
                slot: crate::tools::index(args, "deviceIndex")?,
                source: text("source", 64 * 1024)?,
                request: request.to_owned(),
            },
            _ => return Err("Unknown script draft operation".into()),
        })
    }
}

/// The proposal that waits beside a tool, and the reason its author gave.
#[derive(Clone, Debug, PartialEq)]
pub struct UserToolDraft {
    pub source: String,
    pub request: String,
}

impl UserToolDraft {
    fn valid(&self) -> bool {
        self.source.len() <= 256 * 1024
            && !self.source.contains('\0')
            && self.request.len() <= 4 * 1024
    }
}

/// A proposal that MCP clients sent for a tool whose own source stays private.
#[derive(Clone, Debug, PartialEq)]
pub struct PendingUserTool {
    pub id: String,
    pub name: String,
    pub patch: bool,
    /// Nothing is saved under this id yet.
    pub new: bool,
    pub draft: UserToolDraft,
}

impl PendingUserTool {
    pub(crate) fn valid(&self) -> bool {
        item_id(&self.id) && self.name.len() <= 256 && self.draft.valid()
    }

    fn list_entry(&self) -> Value {
        json!({
            "id": self.id, "name": self.name, "slug": null,
            "kind": if self.patch { "toolPatch" } else { "script" },
            "can": null, "enabled": true, "trust": "untrusted", "hasDraft": true
        })
    }

    fn read(&self) -> Value {
        json!({
            "id": self.id, "name": self.name,
            "source": if self.new { json!("") } else { Value::Null },
            "draftSource": self.draft.source, "draftRequest": self.draft.request,
            "declarationJson": null
        })
    }
}

/// Answer from the owner-shared tool and the proposals that the clients sent themselves.
pub(crate) fn query(
    approved: Option<&ApprovedUserToolSource>,
    pending: &[PendingUserTool],
    name: &str,
    args: &Value,
    stamp: Stamp,
) -> Result<Value, String> {
    let shared = approved.filter(|tool| tool.stamp == stamp);
    let others = || {
        pending
            .iter()
            .filter(|item| shared.is_none_or(|tool| !tool.id.eq_ignore_ascii_case(&item.id)))
    };
    let id = args["id"].as_str().filter(|id| !id.is_empty());
    match name {
        "list_user_tools" if shared.is_some() || !pending.is_empty() => Ok(shared
            .map(ApprovedUserToolSource::list_entry)
            .into_iter()
            .chain(others().map(PendingUserTool::list_entry))
            .collect()),
        "read_user_tool" if id.is_some() => {
            let id = id.expect("checked id");
            if let Some(tool) = shared.filter(|tool| tool.id.eq_ignore_ascii_case(id)) {
                return Ok(tool.read());
            }
            others()
                .find(|item| item.id.eq_ignore_ascii_case(id))
                .map(PendingUserTool::read)
                .ok_or_else(|| "No approved user tool source for this id".into())
        }
        "read_user_tool" => shared
            .map(ApprovedUserToolSource::read)
            .ok_or_else(|| "No approved user tool source for this project revision".into()),
        "list_user_tools" => Err("No approved user tool source for this project revision".into()),
        _ => Err("Unknown user tool source operation".into()),
    }
}

/// The source of the single selected, approved tool explicitly shared by its owner.
#[derive(Clone, Debug, PartialEq)]
pub struct ApprovedUserToolSource {
    pub stamp: Stamp,
    pub id: String,
    pub name: String,
    pub slug: String,
    pub patch: bool,
    pub draft: Option<UserToolDraft>,
    pub read_only: bool,
    pub source: String,
    pub declaration_json: String,
}

impl ApprovedUserToolSource {
    pub(crate) fn valid(&self) -> bool {
        item_id(&self.id)
            && !self.name.is_empty()
            && self.name.len() <= 256
            && !self.slug.is_empty()
            && self.slug.len() <= 64
            && self
                .slug
                .bytes()
                .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'_')
            && self.source.len() <= 256 * 1024
            && !self.source.contains('\0')
            && self.draft.as_ref().is_none_or(UserToolDraft::valid)
            && self.declaration_json.len() <= 32 * 1024
            && serde_json::from_str::<Value>(&self.declaration_json).is_ok_and(|v| v.is_object())
    }

    fn list_entry(&self) -> Value {
        json!({
            "id": self.id, "name": self.name, "slug": self.slug,
            "kind": if self.patch { "toolPatch" } else { "script" },
            "can": if self.read_only { "read" } else { "change" },
            "enabled": true, "trust": "allowed", "hasDraft": self.draft.is_some()
        })
    }

    fn read(&self) -> Value {
        json!({
            "id": self.id, "name": self.name, "source": self.source,
            "draftSource": self.draft.as_ref().map(|draft| &draft.source),
            "draftRequest": self.draft.as_ref().map(|draft| &draft.request),
            "declarationJson": self.declaration_json
        })
    }
}
