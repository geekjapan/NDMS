// SPDX-License-Identifier: AGPL-3.0-only
// Exchange format adapted from Nota DAW Team and contributors (2026).

use std::borrow::Cow;

use serde::Deserialize;

use crate::{BundleScriptKind, Fingerprint, ScriptError, wire::MAX_REQUEST};

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Exchange {
    format: String,
    format_version: u32,
    id: String,
    kind: String,
    #[serde(default)]
    name: String,
    #[serde(default)]
    author: String,
    #[serde(default)]
    description: String,
    source: String,
}

/// An inert copy of a user-selected .notatool file.
pub struct ImportedTool {
    id: String,
    name: String,
    author: String,
    description: String,
    kind: BundleScriptKind,
    source: String,
    fingerprint: Fingerprint,
}

impl ImportedTool {
    pub fn id(&self) -> &str {
        &self.id
    }

    pub fn name(&self) -> &str {
        &self.name
    }

    pub fn author(&self) -> &str {
        &self.author
    }

    pub fn description(&self) -> &str {
        &self.description
    }

    pub fn kind(&self) -> BundleScriptKind {
        self.kind
    }

    pub fn source(&self) -> &str {
        &self.source
    }

    pub fn fingerprint(&self) -> Fingerprint {
        self.fingerprint
    }

    pub fn javascript(&self) -> Result<Cow<'_, str>, ScriptError> {
        self.kind.javascript(&self.source)
    }
}

/// Parse a Nota v1 tool exchange file without evaluating or approving its contents.
pub fn read_nota_tool(text: &str) -> Result<ImportedTool, ScriptError> {
    if text.len() > MAX_REQUEST {
        return Err(ScriptError::Input(
            "tool exchange file exceeds its size limit",
        ));
    }
    let file: Exchange = serde_json::from_str(text.strip_prefix('\u{feff}').unwrap_or(text))?;
    if file.format != "nota.tool" || file.format_version != 1 || !valid_id(&file.id) {
        return Err(ScriptError::Input("expected a Nota v1 tool exchange file"));
    }
    let kind = match file.kind.as_str() {
        "script" => BundleScriptKind::JavaScript,
        "toolPatch" => BundleScriptKind::ToolPatch,
        _ => return Err(ScriptError::Input("unsupported exchanged tool kind")),
    };
    if file.source.is_empty() || file.author.len() > 1024 || file.description.len() > 4096 {
        return Err(ScriptError::Input(
            "invalid exchanged tool metadata or source",
        ));
    }
    let name = file.name.trim();
    let name = if name.is_empty() {
        "Imported tool".into()
    } else {
        name.chars().take(48).collect()
    };
    let fingerprint = Fingerprint::of(&file.source)?;
    Ok(ImportedTool {
        id: file.id,
        name,
        author: file.author,
        description: file.description,
        kind,
        source: file.source,
        fingerprint,
    })
}

fn valid_id(id: &str) -> bool {
    id.len() == 36
        && id.bytes().enumerate().all(|(index, byte)| match index {
            8 | 13 | 18 | 23 => byte == b'-',
            _ => byte.is_ascii_hexdigit(),
        })
        && id.bytes().any(|byte| !matches!(byte, b'0' | b'-'))
}
