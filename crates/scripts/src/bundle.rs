// SPDX-License-Identifier: AGPL-3.0-only

use std::path::{Component, Path, PathBuf};

use ndms_project::ProjectDocument;

use crate::{Fingerprint, ScriptError};

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum BundleScriptKind {
    JavaScript,
    ToolPatch,
}

impl BundleScriptKind {
    pub(crate) fn javascript(self, source: &str) -> Result<std::borrow::Cow<'_, str>, ScriptError> {
        match self {
            Self::JavaScript => Ok(std::borrow::Cow::Borrowed(source)),
            Self::ToolPatch => crate::patch::compile(source).map(std::borrow::Cow::Owned),
        }
    }
}

#[derive(Clone)]
pub struct BundleScript {
    index: usize,
    root: PathBuf,
    reference: String,
    id: Option<String>,
    name: String,
    enabled: bool,
    kind: BundleScriptKind,
    source: String,
    fingerprint: Fingerprint,
}

impl BundleScript {
    pub fn index(&self) -> usize {
        self.index
    }

    pub fn reference(&self) -> &str {
        &self.reference
    }

    pub fn name(&self) -> &str {
        &self.name
    }

    pub fn enabled(&self) -> bool {
        self.enabled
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

    /// Return the executable source. Patch review remains bound to the original JSON bytes.
    pub fn javascript(&self) -> Result<std::borrow::Cow<'_, str>, ScriptError> {
        self.kind.javascript(&self.source)
    }

    /// Check that the manifest selection is enabled and the byte-for-byte source is unchanged.
    pub fn verify(&self, document: &ProjectDocument) -> Result<(), ScriptError> {
        if document.root() != self.root {
            return Err(ScriptError::Input("review belongs to another bundle"));
        }
        let current = review_bundle_script(document, self.index)?;
        if current.id != self.id
            || current.reference != self.reference
            || current.name != self.name
            || current.kind != self.kind
            || current.source != self.source
        {
            return Err(ScriptError::Input("bundle script changed after review"));
        }
        if !current.enabled {
            return Err(ScriptError::Input("bundle script is disabled"));
        }
        Ok(())
    }
}

/// Open the manifest's selected source as inert, bounded UTF-8 text.
pub fn review_bundle_script(
    document: &ProjectDocument,
    index: usize,
) -> Result<BundleScript, ScriptError> {
    let entry = document.manifest()["scripting"]["items"]
        .get(index)
        .and_then(serde_json::Value::as_object)
        .ok_or(ScriptError::Input("bundle script is missing"))?;
    let kind = match entry.get("kind").and_then(serde_json::Value::as_str) {
        None | Some("script" | "tool") => BundleScriptKind::JavaScript,
        Some("toolPatch") => BundleScriptKind::ToolPatch,
        _ => return Err(ScriptError::Input("unsupported bundle script kind")),
    };
    let reference = entry
        .get("file")
        .and_then(serde_json::Value::as_str)
        .ok_or(ScriptError::Input("bundle script has no reference"))?;
    let mut path = Path::new(reference).components();
    let suffix = match kind {
        BundleScriptKind::JavaScript => ".js",
        BundleScriptKind::ToolPatch => ".patch.json",
    };
    if !matches!(path.next(), Some(Component::Normal(name)) if name == "scripting")
        || !matches!(path.next(), Some(Component::Normal(name)) if name.to_str().is_some_and(|name| name.ends_with(suffix)))
        || path.next().is_some()
        || reference.contains('\\')
    {
        return Err(ScriptError::Input("invalid bundle script reference"));
    }
    let root = document.root();
    if !root.is_absolute() {
        return Err(ScriptError::Input(
            "bundle script has no saved project root",
        ));
    }
    let source = read_source(root, Path::new(reference))?;
    Ok(BundleScript {
        index,
        root: root.to_owned(),
        fingerprint: Fingerprint::of(&source)?,
        reference: reference.into(),
        id: entry
            .get("id")
            .and_then(serde_json::Value::as_str)
            .map(str::to_owned),
        name: entry
            .get("name")
            .and_then(serde_json::Value::as_str)
            .filter(|name| !name.trim().is_empty())
            .unwrap_or(reference)
            .into(),
        enabled: entry.get("enabled").is_none_or(|value| value == true),
        kind,
        source,
    })
}

#[cfg(unix)]
fn read_source(root: &Path, path: &Path) -> Result<String, ScriptError> {
    use rustix::fs::{Mode, OFlags, open, openat};
    use std::fs::File;
    use std::io;

    let read = OFlags::RDONLY | OFlags::NOFOLLOW | OFlags::CLOEXEC | OFlags::NONBLOCK;
    let directory = read | OFlags::DIRECTORY;
    let mut fd = open("/", directory, Mode::empty()).map_err(io::Error::from)?;
    let full_path = root.join(path);
    let mut components = full_path.components().peekable();
    while let Some(component) = components.next() {
        if let Component::Normal(name) = component {
            let flags = if components.peek().is_some() {
                directory
            } else {
                read
            };
            fd = openat(&fd, name, flags, Mode::empty()).map_err(io::Error::from)?;
        }
    }
    let file = File::from(fd);
    if !file.metadata()?.is_file() {
        return Err(ScriptError::Input("bundle script must be a regular file"));
    }
    let raw = crate::process::read_bounded(file, crate::wire::MAX_SOURCE)?;
    String::from_utf8(raw).map_err(|_| ScriptError::Input("bundle script is not UTF-8"))
}

#[cfg(not(unix))]
fn read_source(_: &Path, _: &Path) -> Result<String, ScriptError> {
    Err(ScriptError::Input(
        "safe bundle script reads are unavailable on this platform",
    ))
}
