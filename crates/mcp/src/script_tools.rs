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

/// The source of the single selected, approved tool explicitly shared by its owner.
#[derive(Clone, Debug, PartialEq)]
pub struct ApprovedUserToolSource {
    pub stamp: Stamp,
    pub id: String,
    pub name: String,
    pub slug: String,
    pub patch: bool,
    pub has_draft: bool,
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
            && self.declaration_json.len() <= 32 * 1024
            && serde_json::from_str::<Value>(&self.declaration_json).is_ok_and(|v| v.is_object())
    }

    pub(crate) fn query(&self, name: &str, args: &Value, stamp: Stamp) -> Result<Value, String> {
        if self.stamp != stamp {
            return Err("No approved user tool source for this project revision".into());
        }
        match name {
            "list_user_tools" => Ok(json!([{
                "id": self.id, "name": self.name, "slug": self.slug,
                "kind": if self.patch { "toolPatch" } else { "script" },
                "can": if self.read_only { "read" } else { "change" },
                "enabled": true, "trust": "allowed", "hasDraft": self.has_draft
            }])),
            "read_user_tool" => {
                if let Some(id) = args["id"].as_str().filter(|id| !id.is_empty())
                    && (!item_id(id) || !id.eq_ignore_ascii_case(&self.id))
                {
                    return Err("No approved user tool source for this id".into());
                }
                Ok(json!({
                    "id": self.id, "name": self.name, "source": self.source,
                    "draftSource": null, "draftRequest": null,
                    "declarationJson": self.declaration_json
                }))
            }
            _ => Err("Unknown user tool source operation".into()),
        }
    }
}
