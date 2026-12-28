// SPDX-License-Identifier: AGPL-3.0-only
// Exchange format adapted from Nota DAW Team and contributors (2026).

use std::borrow::Cow;
use std::ffi::OsStr;
use std::fs::File;
use std::path::Path;

use serde::Deserialize;
use sha2::{Digest, Sha256};

use crate::{
    BundleScriptKind, Fingerprint, LibraryDirectory, ScriptError,
    wire::{MAX_REQUEST, MAX_SOURCE},
};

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

#[derive(serde::Serialize, Deserialize)]
struct PendingUpdate {
    before: String,
    after: String,
    version: u32,
}

impl ImportedTool {
    /// Open a user-selected tool file without evaluating or approving its contents.
    pub fn open(path: &Path) -> Result<Self, ScriptError> {
        Self::open_snapshot(path).map(|(tool, _)| tool)
    }

    /// Read a stored Nota v1 tool and identify the exact file presented to the user.
    pub fn open_snapshot(path: &Path) -> Result<(Self, [u8; 32]), ScriptError> {
        if !path
            .extension()
            .is_some_and(|ext| ext.eq_ignore_ascii_case("notatool"))
        {
            return Err(ScriptError::Input("select a .notatool file"));
        }
        snapshot(&read_text(path, MAX_REQUEST)?)
    }

    /// Read a legacy tool through the checked library directory.
    pub fn open_snapshot_in(
        directory: &LibraryDirectory,
        id: &str,
    ) -> Result<(Self, [u8; 32]), ScriptError> {
        if !valid_id(id) {
            return Err(ScriptError::Input("invalid library tool ID"));
        }
        let text = directory.read(OsStr::new(&format!("{id}.notatool")), MAX_REQUEST)?;
        directory.check_current()?;
        snapshot(&text)
    }

    /// Read Nota's split library format without using its enabled or draft state.
    pub fn open_library(directory: &Path, id: &str) -> Result<(Self, [u8; 32]), ScriptError> {
        Self::open_library_with_metadata(directory, id).map(|(tool, digest, _)| (tool, digest))
    }

    /// Read a split library snapshot and its original metadata for a guarded update.
    pub fn open_library_with_metadata(
        directory: &Path,
        id: &str,
    ) -> Result<(Self, [u8; 32], String), ScriptError> {
        Self::open_library_with_metadata_in(&LibraryDirectory::open(directory, false)?, id)
    }

    /// Read the metadata and source of a split tool in the same checked library directory.
    pub fn open_library_with_metadata_in(
        directory: &LibraryDirectory,
        id: &str,
    ) -> Result<(Self, [u8; 32], String), ScriptError> {
        if !valid_id(id) {
            return Err(ScriptError::Input("invalid library tool ID"));
        }
        #[derive(Deserialize)]
        struct Metadata {
            id: String,
            name: String,
            kind: String,
            #[serde(default)]
            author: String,
            #[serde(default)]
            description: String,
            #[serde(default)]
            version: serde_json::Value,
            #[serde(rename = "ndmsPendingUpdate")]
            pending: Option<PendingUpdate>,
        }
        let text = directory.read(OsStr::new(&format!("{id}.tool.json")), MAX_REQUEST)?;
        let metadata: Metadata =
            serde_json::from_str(text.strip_prefix('\u{feff}').unwrap_or(&text))?;
        if !metadata.id.eq_ignore_ascii_case(id) {
            return Err(ScriptError::Input(
                "library tool ID does not match its filename",
            ));
        }
        let extension = match metadata.kind.as_str() {
            "script" => "js",
            "toolPatch" => "patch.json",
            _ => return Err(ScriptError::Input("unsupported library tool kind")),
        };
        let source = directory.read(OsStr::new(&format!("{id}.{extension}")), MAX_SOURCE)?;
        directory.check_current()?;
        let mut hash = Sha256::new();
        hash.update(text.len().to_le_bytes());
        hash.update(text.as_bytes());
        hash.update(source.as_bytes());
        let mut tool = exchange_tool(Exchange {
            format: "nota.tool".into(),
            format_version: 1,
            id: metadata.id,
            kind: metadata.kind,
            name: metadata.name,
            author: metadata.author,
            description: metadata.description,
            source,
            version: metadata.version,
        })?;
        if let Some(pending) = metadata.pending {
            let current = tool.fingerprint().to_string();
            if !(1..=i32::MAX as u32).contains(&pending.version) {
                return Err(ScriptError::Input("invalid pending library version"));
            }
            if current == pending.after {
                tool.version = pending.version;
            } else if current != pending.before {
                return Err(ScriptError::Input(
                    "library update no longer matches its source",
                ));
            }
        }
        Ok((tool, hash.finalize().into(), text))
    }

    /// The source rename commits a split-file update. Either side of the rename
    /// has a known version even if the application exits before cleanup.
    pub fn pending_library_update(
        &self,
        mut metadata: serde_json::Value,
        source: &str,
        version: u32,
    ) -> Result<String, ScriptError> {
        if !metadata.is_object() || !(1..=i32::MAX as u32).contains(&version) {
            return Err(ScriptError::Input("invalid library update"));
        }
        metadata["version"] = self.version().into();
        metadata["ndmsPendingUpdate"] = serde_json::to_value(PendingUpdate {
            before: self.fingerprint().to_string(),
            after: Fingerprint::of(source)?.to_string(),
            version,
        })?;
        let text = metadata.to_string();
        if text.len() > MAX_REQUEST {
            return Err(ScriptError::Input(
                "library update metadata exceeds its size limit",
            ));
        }
        Ok(text)
    }

    /// Compare an unpublished split library source without following links.
    pub fn matches_library_source(
        directory: &Path,
        id: &str,
        kind: BundleScriptKind,
        expected: &str,
    ) -> Result<bool, ScriptError> {
        Self::matches_library_source_in(
            &LibraryDirectory::open(directory, false)?,
            id,
            kind,
            expected,
        )
    }

    /// Compare a source relative to the held library directory.
    pub fn matches_library_source_in(
        directory: &LibraryDirectory,
        id: &str,
        kind: BundleScriptKind,
        expected: &str,
    ) -> Result<bool, ScriptError> {
        if !valid_id(id) {
            return Err(ScriptError::Input("invalid library tool ID"));
        }
        let extension = match kind {
            BundleScriptKind::JavaScript => "js",
            BundleScriptKind::ToolPatch => "patch.json",
        };
        let source = directory.read(OsStr::new(&format!("{id}.{extension}")), MAX_SOURCE)?;
        directory.check_current()?;
        Ok(source == expected)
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

fn snapshot(text: &str) -> Result<(ImportedTool, [u8; 32]), ScriptError> {
    Ok((
        read_nota_tool(text)?,
        Sha256::digest(text.as_bytes()).into(),
    ))
}

fn read_text(path: &Path, limit: usize) -> Result<String, ScriptError> {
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
    let bytes = crate::process::read_bounded(file, limit)?;
    String::from_utf8(bytes).map_err(|_| ScriptError::Input("tool file must be UTF-8"))
}

/// Parse a Nota v1 tool exchange file without evaluating or approving its contents.
pub fn read_nota_tool(text: &str) -> Result<ImportedTool, ScriptError> {
    if text.len() > MAX_REQUEST {
        return Err(ScriptError::Input(
            "tool exchange file exceeds its size limit",
        ));
    }
    let file: Exchange = serde_json::from_str(text.strip_prefix('\u{feff}').unwrap_or(text))?;
    exchange_tool(file)
}

fn exchange_tool(file: Exchange) -> Result<ImportedTool, ScriptError> {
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
