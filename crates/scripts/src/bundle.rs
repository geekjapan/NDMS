// SPDX-License-Identifier: AGPL-3.0-only

use std::path::{Component, Path, PathBuf};

use ndms_project::ProjectDocument;
use ndms_session::ProjectSession;

use crate::{Fingerprint, LibraryDirectory, LibraryDirectoryIdentity, ScriptError};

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

#[derive(Clone, PartialEq)]
enum Location {
    Project(usize),
    Library {
        directory: PathBuf,
        identity: LibraryDirectoryIdentity,
        digest: [u8; 32],
    },
}

#[derive(Clone, PartialEq)]
pub struct BundleScript {
    location: Location,
    root: PathBuf,
    generation: Option<u64>,
    entry: serde_json::Value,
    reference: String,
    name: String,
    enabled: bool,
    kind: BundleScriptKind,
    source: String,
    fingerprint: Fingerprint,
}

impl BundleScript {
    pub fn project_index(&self) -> Option<usize> {
        match self.location {
            Location::Project(index) => Some(index),
            Location::Library { .. } => None,
        }
    }

    /// Identify the target of an edit or revocation even if an earlier item was removed.
    /// Approval still requires verifying the entire entry and its source.
    pub fn same_item(&self, other: &Self) -> bool {
        self.generation == other.generation
            && self.root == other.root
            && match (&self.location, &other.location) {
                (Location::Project(_), Location::Project(_)) => true,
                (
                    Location::Library { directory, .. },
                    Location::Library {
                        directory: other, ..
                    },
                ) => directory == other,
                _ => false,
            }
            && match (self.entry["id"].as_str(), other.entry["id"].as_str()) {
                (Some(id), Some(other_id)) if !id.is_empty() => id == other_id,
                _ => self.reference == other.reference,
            }
    }

    pub fn stable_id(&self) -> Option<[u8; 16]> {
        Some(
            *uuid::Uuid::try_parse(self.entry["id"].as_str()?)
                .ok()?
                .as_bytes(),
        )
    }

    pub fn unambiguous_id(&self, session: &ProjectSession) -> Option<[u8; 16]> {
        let id = self.stable_id()?;
        let project_matches = session.document().manifest()["scripting"]["items"]
            .as_array()
            .into_iter()
            .flatten()
            .filter(|item| {
                item["id"]
                    .as_str()
                    .and_then(|id| uuid::Uuid::try_parse(id).ok())
                    .is_some_and(|candidate| candidate.as_bytes() == &id)
            })
            .take(2)
            .count();
        (project_matches == usize::from(self.project_index().is_some())).then_some(id)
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
        self.verify_current(document, None)
    }

    /// Check exact bytes and metadata in the originating session generation.
    pub fn verify_session(&self, session: &ProjectSession) -> Result<(), ScriptError> {
        self.verify_current(session.document(), Some(session.stamp().generation))
    }

    /// Revalidate a retained tool after sibling edits. Only a unique script ID
    /// may move, and the complete entry, source, generation and root must still match.
    pub fn verified_relocation(
        &self,
        session: &ProjectSession,
    ) -> Result<Option<Self>, ScriptError> {
        let Some(current) = self.project_index() else {
            self.verify_session(session)?;
            return Ok(None);
        };
        if let Some(id) = self.entry["id"]
            .as_str()
            .filter(|id| uuid::Uuid::try_parse(id).is_ok())
        {
            let mut matches = session.document().manifest()["scripting"]["items"]
                .as_array()
                .into_iter()
                .flatten()
                .enumerate()
                .filter(|(_, item)| item["id"].as_str() == Some(id));
            let Some((index, _)) = matches.next() else {
                return Err(ScriptError::Input("bundle script is missing"));
            };
            if matches.next().is_some() {
                return Err(ScriptError::Input("duplicate bundle script ID"));
            }
            if index != current {
                let moved = Self {
                    location: Location::Project(index),
                    ..self.clone()
                };
                moved.verify_session(session)?;
                return Ok(Some(moved));
            }
        }
        self.verify_session(session)?;
        Ok(None)
    }

    /// The same script after its open project was written, possibly under another name. The
    /// session, the complete entry and the source must be unchanged.
    pub fn after_save(&self, session: &ProjectSession) -> Result<Self, ScriptError> {
        let moved = Self {
            root: session.document().root().into(),
            ..self.clone()
        };
        match moved.project_index() {
            // A disabled script is still the same script.
            Some(index) if review_session_script(session, index)? == moved => Ok(moved),
            Some(_) => Err(ScriptError::Input("bundle script changed after review")),
            None => moved.verify_session(session).map(|()| moved),
        }
    }

    fn verify_current(
        &self,
        document: &ProjectDocument,
        generation: Option<u64>,
    ) -> Result<(), ScriptError> {
        if self.generation.is_some() && self.generation != generation {
            return Err(ScriptError::Input(
                "review belongs to another project session",
            ));
        }
        if document.root() != self.root {
            return Err(ScriptError::Input("review belongs to another bundle"));
        }
        match &self.location {
            Location::Project(index) => {
                if read_bundle_script(document, *index, self.generation)? != *self {
                    return Err(ScriptError::Input("bundle script changed after review"));
                }
            }
            Location::Library {
                directory,
                identity,
                digest,
            } => {
                let id = self.entry["id"]
                    .as_str()
                    .ok_or(ScriptError::Input("missing library tool ID"))?;
                let directory = LibraryDirectory::open(directory, false)?;
                if directory.identity() != *identity
                    || crate::ImportedTool::open_library_with_metadata_in(&directory, id)?.1
                        != *digest
                {
                    return Err(ScriptError::Input("library script changed after review"));
                }
            }
        }
        if !self.enabled {
            return Err(ScriptError::Input("bundle script is disabled"));
        }
        Ok(())
    }
}

/// Open saved bundle source as inert, bounded UTF-8 text.
///
/// Use [review_session_script] for an edited or unsaved project.
pub fn review_bundle_script(
    document: &ProjectDocument,
    index: usize,
) -> Result<BundleScript, ScriptError> {
    read_bundle_script(document, index, None)
}

/// Open inert source, including staged content in a project that has never been saved.
pub fn review_session_script(
    session: &ProjectSession,
    index: usize,
) -> Result<BundleScript, ScriptError> {
    read_bundle_script(session.document(), index, Some(session.stamp().generation))
}

/// Open the exact local library snapshot selected for this project session.
pub fn review_library_script(
    session: &ProjectSession,
    directory: &Path,
    id: &str,
    expected: [u8; 32],
) -> Result<BundleScript, ScriptError> {
    review_library_script_in(
        session,
        &LibraryDirectory::open(directory, false)?,
        id,
        expected,
    )
}

/// Review a split tool relative to the same checked directory used for its selection.
pub fn review_library_script_in(
    session: &ProjectSession,
    directory: &LibraryDirectory,
    id: &str,
    expected: [u8; 32],
) -> Result<BundleScript, ScriptError> {
    let (tool, digest, metadata) =
        crate::ImportedTool::open_library_with_metadata_in(directory, id)?;
    if digest != expected {
        return Err(ScriptError::Input("library script changed since selection"));
    }
    let metadata: serde_json::Value =
        serde_json::from_str(metadata.strip_prefix('\u{feff}').unwrap_or(&metadata))?;
    Ok(BundleScript {
        location: Location::Library {
            directory: directory.path().into(),
            identity: directory.identity(),
            digest,
        },
        root: session.document().root().into(),
        generation: Some(session.stamp().generation),
        entry: serde_json::json!({"id": id}),
        reference: format!("library/{id}.tool.json"),
        enabled: metadata
            .get("enabled")
            .is_none_or(|enabled| enabled == true),
        name: tool.name().into(),
        kind: tool.kind(),
        source: tool.source().into(),
        fingerprint: tool.fingerprint(),
    })
}

/// Allocate a canonical Nota identifier for a newly authored script.
pub fn new_script_id() -> String {
    uuid::Uuid::new_v4().to_string()
}

fn read_bundle_script(
    document: &ProjectDocument,
    index: usize,
    generation: Option<u64>,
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
    let source = if let Some(path) = document.staged_script_sidecar(reference) {
        if generation.is_none() {
            return Err(ScriptError::Input(
                "staged script review requires a project session",
            ));
        }
        read_source(path)?
    } else {
        if !root.is_absolute() {
            return Err(ScriptError::Input(
                "bundle script has no saved project root",
            ));
        }
        read_source(&root.join(reference))?
    };
    Ok(BundleScript {
        location: Location::Project(index),
        root: root.to_owned(),
        generation,
        entry: {
            // A waiting proposal is not part of the reviewed script.
            let mut entry = entry.clone();
            entry.remove("draft");
            serde_json::Value::Object(entry)
        },
        fingerprint: Fingerprint::of(&source)?,
        reference: reference.into(),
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
fn open_source(path: &Path) -> Result<std::fs::File, ScriptError> {
    use rustix::fs::{Mode, OFlags, open, openat};
    use std::fs::File;
    use std::io;

    let read = OFlags::RDONLY | OFlags::NOFOLLOW | OFlags::CLOEXEC | OFlags::NONBLOCK;
    let directory = read | OFlags::DIRECTORY;
    let mut fd = open("/", directory, Mode::empty()).map_err(io::Error::from)?;
    let mut components = path.components().peekable();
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
    Ok(file)
}

fn read_source(path: &Path) -> Result<String, ScriptError> {
    read_local_source(path, crate::wire::MAX_SOURCE)
}

#[cfg(any(unix, windows))]
pub(crate) fn read_local_source(path: &Path, limit: usize) -> Result<String, ScriptError> {
    if !path.is_absolute() || path.components().any(|part| part == Component::ParentDir) {
        return Err(ScriptError::Input("expected an absolute local source path"));
    }
    #[cfg(unix)]
    let file = open_source(path)?;
    #[cfg(windows)]
    let (file, _parent) = ndms_project::windows_files::open_source(path)?;
    let raw = crate::process::read_bounded(file, limit)?;
    String::from_utf8(raw).map_err(|_| ScriptError::Input("bundle script is not UTF-8"))
}

#[cfg(not(any(unix, windows)))]
pub(crate) fn read_local_source(_: &Path, _: usize) -> Result<String, ScriptError> {
    Err(ScriptError::Input(
        "safe bundle script reads are unavailable on this platform",
    ))
}
