// SPDX-License-Identifier: AGPL-3.0-only
// Exchange format adapted from Nota DAW Team and contributors (2026).

use std::borrow::Cow;
use std::fs::File;
use std::path::Path;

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
    #[serde(default)]
    version: serde_json::Value,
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
    version: u32,
}

impl ImportedTool {
    /// Open a user-selected tool file without evaluating or approving its contents.
    pub fn open(path: &Path) -> Result<Self, ScriptError> {
        if !path
            .extension()
            .is_some_and(|ext| ext.eq_ignore_ascii_case("notatool"))
        {
            return Err(ScriptError::Input("select a .notatool file"));
        }
        if !path.symlink_metadata()?.is_file() {
            return Err(ScriptError::Input("expected a regular .notatool file"));
        }
        #[cfg(unix)]
        let file = {
            use rustix::fs::{Mode, OFlags};
            File::from(
                rustix::fs::open(
                    path,
                    OFlags::RDONLY
                        | OFlags::NOFOLLOW
                        | OFlags::NONBLOCK
                        | OFlags::NOCTTY
                        | OFlags::CLOEXEC,
                    Mode::empty(),
                )
                .map_err(std::io::Error::from)?,
            )
        };
        #[cfg(windows)]
        let file = {
            use std::os::windows::fs::OpenOptionsExt;
            const FILE_FLAG_OPEN_REPARSE_POINT: u32 = 0x0020_0000;
            File::options()
                .read(true)
                .custom_flags(FILE_FLAG_OPEN_REPARSE_POINT)
                .open(path)?
        };
        if !file.metadata()?.is_file() {
            return Err(ScriptError::Input("expected a regular .notatool file"));
        }
        let bytes = crate::process::read_bounded(file, MAX_REQUEST)?;
        let text = std::str::from_utf8(&bytes)
            .map_err(|_| ScriptError::Input("tool exchange file must be UTF-8"))?;
        read_nota_tool(text)
    }

    pub fn version(&self) -> u32 {
        self.version
    }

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
    if file.source.is_empty()
        || file.name.contains('\0')
        || file.author.len() > 1024
        || file.description.len() > 4096
    {
        return Err(ScriptError::Input(
            "invalid exchanged tool metadata or source",
        ));
    }
    let name = file.name.trim();
    let name = if name.is_empty() {
        "Imported tool".into()
    } else {
        let mut units = 0;
        name.chars()
            .take_while(|character| {
                units += character.len_utf16();
                units <= 48
            })
            .collect()
    };
    let fingerprint = Fingerprint::of(&file.source)?;
    let version = file
        .version
        .as_i64()
        .and_then(|value| u32::try_from(value).ok())
        .filter(|&value| (1..=i32::MAX as u32).contains(&value))
        .unwrap_or(1);
    Ok(ImportedTool {
        id: file.id,
        name,
        author: file.author,
        description: file.description,
        kind,
        source: file.source,
        fingerprint,
        version,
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
