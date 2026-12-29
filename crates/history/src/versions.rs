// SPDX-License-Identifier: AGPL-3.0-only
// Based on Nota's ProjectHistory.cs and BundleContent.cs.
// Copyright (c) 2026 Nota DAW Team and contributors.

use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::fs;
#[cfg(any(target_os = "linux", target_os = "macos"))]
use std::fs::File;
use std::io::Read;
use std::path::{Path, PathBuf};

use chrono::{SecondsFormat, Utc};
use ndms_project::{MAX_CUSTOM_SAMPLE_BYTES, ProjectDocument};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use sha2::{Digest, Sha256};

use crate::{HistoryError, fs as io};

#[cfg(any(target_os = "linux", target_os = "macos"))]
mod annotation;
mod changes;
#[cfg(any(test, not(any(target_os = "linux", target_os = "macos"))))]
mod index_edit;

pub use changes::{VersionChanges, VersionSidecar};

pub(super) const INDEX: &str = ".history/versions.json";
pub(super) const MANIFEST: &str = "project.json";
const MAX_INDEX: u64 = 16 * 1024 * 1024;
const MAX_OBJECT: u64 = 64 * 1024 * 1024;
const MAX_COMPRESSED: u64 = MAX_OBJECT + 1024 * 1024;
const MAX_SNAPSHOT: u64 = 256 * 1024 * 1024;
const MAX_SCRIPT: u64 = 16 * 1024 * 1024;
const MAX_CUSTOM_SAMPLE_WAV: u64 = MAX_CUSTOM_SAMPLE_BYTES as u64 + 44;

#[derive(Debug, Clone, PartialEq, Deserialize, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct HistoryIndex {
    pub history_format: u32,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub head: Option<String>,
    pub versions: Vec<Version>,
    #[serde(flatten)]
    additional: BTreeMap<String, Value>,
}

impl Default for HistoryIndex {
    fn default() -> Self {
        Self {
            history_format: 1,
            head: None,
            versions: Vec::new(),
            additional: BTreeMap::new(),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Deserialize, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Version {
    pub id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub parent: Option<String>,
    pub created_at: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub label: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub note: Option<String>,
    #[serde(default)]
    pub starred: bool,
    pub app_version: String,
    pub project_format: u32,
    pub added_bytes: u64,
    pub files: BTreeMap<String, String>,
    pub binaries: Vec<String>,
    #[serde(flatten)]
    additional: BTreeMap<String, Value>,
}

/// Reads Nota's history graph. An absent index is an empty history.
pub fn read_history(bundle: &Path) -> Result<HistoryIndex, HistoryError> {
    let root = io::real_dir(bundle)?;
    parse_index(read_index_bytes(&root)?.as_deref())
}

#[derive(Debug, Clone, Default)]
pub struct VersionAnnotation {
    pub label: Option<String>,
    pub note: Option<String>,
    pub starred: Option<bool>,
}

/// Updates only the history index after checking the reviewed index under the writer lock.
pub fn annotate_version(
    bundle: &Path,
    expected: &HistoryIndex,
    id: &str,
    annotation: &VersionAnnotation,
) -> Result<HistoryIndex, HistoryError> {
    let root = io::real_dir(bundle)?;
    #[cfg(any(target_os = "macos", target_os = "linux"))]
    {
        annotate_version_at(&root, None, expected, id, annotation)
    }
    #[cfg(not(any(target_os = "macos", target_os = "linux")))]
    {
        index_edit::edit(&root, expected, |index| annotate(index, id, annotation))
    }
}

/// Removes reviewed versions from the index. The current version and all stored files stay.
pub fn remove_versions(
    bundle: &Path,
    expected: &HistoryIndex,
    ids: &[String],
) -> Result<HistoryIndex, HistoryError> {
    let root = io::real_dir(bundle)?;
    #[cfg(any(target_os = "macos", target_os = "linux"))]
    {
        let bundle = io::lock_directory(&root)?;
        edit_index_locked(
            &root,
            &bundle,
            expected,
            |index| remove(index, ids),
            |_| Ok(()),
        )
        .map(|(index, ())| index)
    }
    #[cfg(not(any(target_os = "macos", target_os = "linux")))]
    {
        index_edit::edit(&root, expected, |index| remove(index, ids))
    }
}

/// Updates an annotation only on the same bundle directory the owner reviewed.
#[cfg(any(target_os = "macos", target_os = "linux"))]
pub fn annotate_version_pinned(
    bundle: &Path,
    identity: (u64, u64),
    expected: &HistoryIndex,
    id: &str,
    annotation: &VersionAnnotation,
) -> Result<HistoryIndex, HistoryError> {
    let root = io::real_dir(bundle)?;
    annotate_version_at(&root, Some(identity), expected, id, annotation)
}

#[cfg(any(target_os = "macos", target_os = "linux"))]
fn annotate_version_at(
    root: &Path,
    identity: Option<(u64, u64)>,
    expected: &HistoryIndex,
    id: &str,
    annotation: &VersionAnnotation,
) -> Result<HistoryIndex, HistoryError> {
    use std::os::unix::fs::MetadataExt;

    let bundle = io::lock_directory(root)?;
    if let Some(identity) = identity {
        let actual = bundle.metadata().map_err(|err| io::io_at(root, err))?;
        if (actual.dev(), actual.ino()) != identity {
            return Err(HistoryError::ChangedProject(root.to_owned()));
        }
    }
    edit_index_locked(
        root,
        &bundle,
        expected,
        |index| annotate(index, id, annotation),
        |_| Ok(()),
    )
    .map(|(index, ())| index)
}

pub(super) fn annotate(
    index: &mut HistoryIndex,
    id: &str,
    annotation: &VersionAnnotation,
) -> Result<(), HistoryError> {
    let version = index
        .versions
        .iter_mut()
        .find(|version| version.id == id)
        .ok_or_else(|| HistoryError::UnknownVersion(id.into()))?;
    let text = |value: &str| (!value.trim().is_empty()).then(|| value.trim().to_owned());
    if let Some(label) = &annotation.label {
        version.label = text(label);
    }
    if let Some(note) = &annotation.note {
        version.note = text(note);
    }
    if let Some(starred) = annotation.starred {
        version.starred = starred;
    }
    Ok(())
}

pub(super) fn remove(index: &mut HistoryIndex, ids: &[String]) -> Result<(), HistoryError> {
    let parents: HashMap<_, _> = index
        .versions
        .iter()
        .map(|version| (version.id.as_str(), version.parent.as_deref()))
        .collect();
    let mut removed = HashMap::new();
    for id in ids {
        if index.head.as_ref() == Some(id) {
            return Err(HistoryError::InvalidIndex(
                "cannot remove the current version".into(),
            ));
        }
        let parent = parents
            .get(id.as_str())
            .ok_or_else(|| HistoryError::UnknownVersion(id.clone()))?;
        removed.insert(id.as_str(), *parent);
    }

    let mut nearest = HashMap::new();
    let mut path = Vec::new();
    let mut reparented = HashMap::new();
    for version in &index.versions {
        if removed.contains_key(version.id.as_str()) {
            continue;
        }
        let mut parent = version.parent.as_deref();
        while let Some(id) = parent {
            if let Some(&cached) = nearest.get(id) {
                parent = cached;
                break;
            }
            let Some(&next) = removed.get(id) else { break };
            path.push(id);
            parent = next;
        }
        nearest.extend(path.drain(..).map(|id| (id, parent)));
        if parent != version.parent.as_deref() {
            reparented.insert(version.id.clone(), parent.map(str::to_owned));
        }
    }
    let removed: HashSet<_> = removed.into_keys().map(str::to_owned).collect();
    index.versions.retain_mut(|version| {
        if let Some(parent) = reparented.remove(&version.id) {
            version.parent = parent;
            version.additional.remove("changes");
        }
        !removed.contains(&version.id)
    });
    Ok(())
}

#[cfg(any(target_os = "macos", target_os = "linux"))]
pub(super) fn edit_index_locked<T>(
    root: &Path,
    bundle: &File,
    expected: &HistoryIndex,
    edit: impl FnOnce(&mut HistoryIndex) -> Result<(), HistoryError>,
    after: impl FnOnce(bool) -> Result<T, HistoryError>,
) -> Result<(HistoryIndex, T), HistoryError> {
    let target = annotation::Index::open(root, bundle, false)?;
    #[cfg(test)]
    crate::working_copy::tests::pause("annotation-locked", root);
    let previous = target.read()?;
    if &parse_index(previous.as_deref())? != expected {
        return Err(HistoryError::Changed(root.join(INDEX)));
    }
    let mut index = expected.clone();
    edit(&mut index)?;
    let mut published = previous;
    let changed = &index != expected;
    if changed {
        write_index(root, &index, |_, bytes| {
            target.publish(published.as_deref(), bytes)?;
            published = Some(bytes.to_vec());
            Ok(())
        })?;
    }
    #[cfg(test)]
    crate::working_copy::tests::pause("annotation-published", root);
    let result = after(changed)?;
    if target.read()? != published {
        return Err(HistoryError::Changed(root.join(INDEX)));
    }
    target.verify()?;
    Ok((index, result))
}

/// Records the saved state of an isolated bundle. A byte-identical HEAD adds no version.
///
/// Nota history versions regular visible top-level files and tracks shared sample and plug-in
/// state filenames. Subdirectories such as scripting/ and custom/ remain current bundle data.
pub fn commit_version(bundle: &Path, note: Option<&str>) -> Result<Option<Version>, HistoryError> {
    let root = io::real_dir(bundle)?;
    let history = Path::new(".history");
    #[cfg(any(target_os = "macos", target_os = "linux"))]
    let bundle = io::lock_directory(&root)?;
    let original = read_index_bytes(&root)?;
    parse_index(original.as_deref())?;
    ProjectDocument::open(&root)?;
    #[cfg(any(target_os = "macos", target_os = "linux"))]
    io::verify_opened(&bundle, &root)?;
    io::create_dir(&root, history)?;
    #[cfg(any(target_os = "macos", target_os = "linux"))]
    let target = annotation::Index::open(&root, &bundle, true)?;
    #[cfg(any(target_os = "macos", target_os = "linux"))]
    let original = target.read()?;
    #[cfg(not(any(target_os = "macos", target_os = "linux")))]
    let _lock = io::lock_file(&root.join(history), ".ndms-lock")?;
    #[cfg(not(any(target_os = "macos", target_os = "linux")))]
    let original = read_index_bytes(&root)?;
    let mut index = parse_index(original.as_deref())?;
    let snapshot = capture(&root)?;
    let head = index
        .head
        .as_deref()
        .and_then(|id| index.versions.iter().find(|v| v.id == id));
    if head.is_some_and(|v| {
        v.files == snapshot.files
            && v.binaries.len() == snapshot.binaries.len()
            && v.binaries
                .iter()
                .all(|binary| snapshot.binaries.contains(binary))
    }) {
        for hash in snapshot.contents.keys() {
            read_object(&root, hash, MAX_OBJECT)?;
        }
        #[cfg(any(target_os = "macos", target_os = "linux"))]
        {
            if target.read()? != original {
                return Err(HistoryError::Changed(root.join(INDEX)));
            }
            target.verify()?;
        }
        return Ok(None);
    }

    let mut added_bytes = 0;
    for (hash, content) in snapshot.contents {
        added_bytes += store_object(&root, &hash, &content)?;
    }
    let known: BTreeSet<_> = index
        .versions
        .iter()
        .flat_map(|v| v.binaries.iter())
        .collect();
    for binary in &snapshot.binaries {
        if !known.contains(binary) {
            let path = Path::new(binary);
            let file = io::required_file(&root, path)?;
            added_bytes = added_bytes.saturating_add(
                file.metadata()
                    .map_err(|e| io::io_at(&root.join(path), e))?
                    .len(),
            );
        }
    }
    let time = Utc::now();
    let mut prefix = time.format("v-%Y%m%d-%H%M%S-").to_string();
    let suffix_start = prefix.len();
    let ids: HashSet<_> = index.versions.iter().map(|v| v.id.as_str()).collect();
    let id = (0..=u16::MAX)
        .find_map(|suffix| {
            prefix.truncate(suffix_start);
            prefix.push_str(&format!("{suffix:04x}"));
            (!ids.contains(prefix.as_str())).then(|| prefix.clone())
        })
        .ok_or_else(|| {
            HistoryError::InvalidIndex("no version ID available for this second".into())
        })?;
    let version = Version {
        id,
        parent: index.head.clone(),
        created_at: time.to_rfc3339_opts(SecondsFormat::Millis, true),
        label: None,
        note: note
            .map(str::trim)
            .filter(|text| !text.is_empty())
            .map(str::to_owned),
        starred: false,
        app_version: format!("NDMS {}", env!("CARGO_PKG_VERSION")),
        project_format: snapshot.project_format,
        added_bytes,
        files: snapshot.files,
        binaries: snapshot.binaries.into_iter().collect(),
        additional: BTreeMap::new(),
    };
    index.head = Some(version.id.clone());
    index.versions.push(version.clone());
    #[cfg(any(target_os = "macos", target_os = "linux"))]
    write_index(&root, &index, |_, bytes| {
        target.publish(original.as_deref(), bytes)
    })?;
    #[cfg(not(any(target_os = "macos", target_os = "linux")))]
    {
        if read_index_bytes(&root)? != original {
            return Err(HistoryError::Changed(root.join(INDEX)));
        }
        write_index(&root, &index, io::atomic_write)?;
    }
    Ok(Some(version))
}

/// Saves a fresh copy and records it together with the existing graph in one publication.
pub fn save_version(
    document: &ProjectDocument,
    destination: &Path,
    note: Option<&str>,
) -> Result<ProjectDocument, HistoryError> {
    save_version_pinned(document, destination, note, None)
}

/// The history and source folder the owner reviewed for a copy.
#[derive(Clone, Copy)]
pub struct ReviewedHistory<'a> {
    pub index: &'a HistoryIndex,
    #[cfg(unix)]
    pub identity: (u64, u64),
}

impl ReviewedHistory<'_> {
    fn verify_source(self, source: &Path) -> Result<(), HistoryError> {
        if &read_history(source)? != self.index {
            return Err(HistoryError::Changed(source.join(INDEX)));
        }
        self.verify_identity(source)
    }

    fn verify_identity(self, source: &Path) -> Result<(), HistoryError> {
        #[cfg(not(unix))]
        let _ = source;
        #[cfg(unix)]
        {
            use std::os::unix::fs::MetadataExt;
            let metadata = fs::symlink_metadata(source).map_err(|err| io::io_at(source, err))?;
            if !metadata.is_dir() || (metadata.dev(), metadata.ino()) != self.identity {
                return Err(HistoryError::Changed(source.into()));
            }
        }
        Ok(())
    }
}

/// Check the staged copy and the source history before publishing a new version.
pub fn save_version_pinned(
    document: &ProjectDocument,
    destination: &Path,
    note: Option<&str>,
    reviewed: Option<ReviewedHistory<'_>>,
) -> Result<ProjectDocument, HistoryError> {
    let (target, stage) =
        io::destination_stage(destination, document.root(), io::DestinationMode::New)?;
    let prepared = stage.path().join("project.nota");
    ndms_storage::save_as(document, &prepared)?;
    if let Some(reviewed) = reviewed
        && &read_history(&prepared)? != reviewed.index
    {
        return Err(HistoryError::Changed(document.root().join(INDEX)));
    }
    if commit_version(&prepared, note)?.is_none()
        && let Some(note) = note.map(str::trim).filter(|note| !note.is_empty())
    {
        let mut index = read_history(&prepared)?;
        if let Some(head) = index
            .versions
            .iter_mut()
            .find(|version| Some(&version.id) == index.head.as_ref())
        {
            head.note = Some(match &head.note {
                Some(previous) if !previous.is_empty() => format!("{previous}\n{note}"),
                _ => note.to_owned(),
            });
            write_index(&prepared, &index, io::atomic_write)?;
        }
    }
    #[cfg(all(test, any(target_os = "macos", target_os = "linux")))]
    crate::working_copy::tests::pause("before-version", &prepared);
    if let Some(reviewed) = reviewed {
        reviewed.verify_source(document.root())?;
    }
    io::publish_bundle(&prepared, &target)?;
    let destination = target.path;
    #[cfg(all(test, any(target_os = "macos", target_os = "linux")))]
    crate::working_copy::tests::pause("after-version", &destination);
    Ok(ProjectDocument::open(&destination)?)
}

/// Materializes the selected version in a fresh bundle, carrying its complete branch graph.
///
/// Historical top-level files are restored from Nota objects. Shared assets and unversioned
/// subdirectories are copied from the source bundle. Missing or changed script content is reported
/// when the historical manifest requires a file the current bundle cannot supply.
pub fn checkout_version(
    bundle: &Path,
    version_id: &str,
    destination: &Path,
) -> Result<ProjectDocument, HistoryError> {
    checkout_version_pinned(bundle, version_id, destination, None)
}

/// Like checkout_version, with an optional history snapshot approved by the caller.
pub fn checkout_version_pinned(
    bundle: &Path,
    version_id: &str,
    destination: &Path,
    reviewed: Option<ReviewedHistory<'_>>,
) -> Result<ProjectDocument, HistoryError> {
    let root = io::real_dir(bundle)?;
    let expected = read_index_bytes(&root)?;
    let mut index = parse_index(expected.as_deref())?;
    if reviewed.is_some_and(|reviewed| reviewed.index != &index) {
        return Err(HistoryError::Changed(root.join(INDEX)));
    }
    let version = index
        .versions
        .iter()
        .find(|v| v.id == version_id)
        .ok_or_else(|| HistoryError::UnknownVersion(version_id.to_owned()))?;
    let mode = if reviewed.is_some() {
        io::DestinationMode::New
    } else {
        io::DestinationMode::VersionCopy
    };
    let (target, stage) = io::destination_stage(destination, &root, mode)?;
    let prepared = stage.path().join("project.nota");
    ndms_storage::private::create_dir(&prepared).map_err(|e| io::io_at(&prepared, e))?;
    for entry in fs::read_dir(&root).map_err(|e| io::io_at(&root, e))? {
        let entry = entry.map_err(|e| io::io_at(&root, e))?;
        let name = entry.file_name();
        let ty = entry.file_type().map_err(|e| io::io_at(&entry.path(), e))?;
        if ty.is_file() && name.to_str().is_some_and(snapshot_name) {
            continue;
        }
        io::copy_tree(&root, Path::new(&name), &prepared.join(&name))?;
    }
    let mut budget = MAX_SNAPSHOT;
    for (name, hash) in version
        .files
        .iter()
        .filter(|(name, _)| name.as_str() != MANIFEST)
        .chain(version.files.get_key_value(MANIFEST))
    {
        let bytes = read_object(&prepared, hash, budget.min(MAX_OBJECT))?;
        budget -= bytes.len() as u64;
        #[cfg(test)]
        if name == MANIFEST {
            tests::pause_checkout("before-manifest", &prepared);
        }
        io::write_new(&prepared.join(name), &bytes)?;
        if name == MANIFEST {
            #[cfg(test)]
            tests::pause_checkout("after-manifest", &prepared);
            let manifest = parse_manifest(&bytes)?;
            if project_format(&manifest)? != version.project_format {
                return Err(HistoryError::InvalidIndex(format!(
                    "{} does not match its project format",
                    version.id
                )));
            }
            verify_unversioned_assets(&prepared, &manifest, AssetValidation::Checkout)?;
            for binary in manifest_binaries(&manifest)? {
                io::required_file(&prepared, Path::new(&binary))?;
            }
        }
    }
    for binary in &version.binaries {
        io::required_file(&prepared, Path::new(binary))?;
    }
    ProjectDocument::open(&prepared)?;
    index.head = Some(version_id.to_owned());
    write_index(&prepared, &index, io::write_new)?;
    io::sync_staged_dir(&prepared.join(".history"))?;
    io::sync_dir(&prepared)?;
    if read_index_bytes(&root)? != expected {
        return Err(HistoryError::Changed(root.join(INDEX)));
    }
    if let Some(reviewed) = reviewed {
        reviewed.verify_identity(&root)?;
    }
    io::publish_bundle(&prepared, &target)?;
    let destination = target.path;
    #[cfg(test)]
    tests::pause_checkout("after-publication", &destination);
    Ok(ProjectDocument::open(&destination)?)
}

fn read_index_bytes(root: &Path) -> Result<Option<Vec<u8>>, HistoryError> {
    io::file_if_present(root, Path::new(INDEX))?
        .map(|file| io::read_bounded(file, &root.join(INDEX), MAX_INDEX))
        .transpose()
}

fn parse_index(bytes: Option<&[u8]>) -> Result<HistoryIndex, HistoryError> {
    let Some(bytes) = bytes else {
        return Ok(HistoryIndex::default());
    };
    let index: HistoryIndex =
        serde_json::from_slice(bytes).map_err(|e| HistoryError::InvalidIndex(e.to_string()))?;
    if index.history_format != 1 {
        return Err(HistoryError::InvalidIndex(format!(
            "unsupported format {}",
            index.history_format
        )));
    }
    let mut parents = HashMap::new();
    for version in &index.versions {
        if version.id.is_empty()
            || parents
                .insert(version.id.as_str(), version.parent.as_deref())
                .is_some()
        {
            return Err(HistoryError::InvalidIndex(
                "empty or duplicate version ID".into(),
            ));
        }
        let mut names = BTreeSet::new();
        if !version.files.contains_key(MANIFEST)
            || version.files.iter().any(|(name, hash)| {
                !snapshot_name(name) || !names.insert(name.to_lowercase()) || !valid_hash(hash)
            })
        {
            return Err(HistoryError::InvalidIndex(format!(
                "invalid filenames or object references for {}",
                version.id
            )));
        }
        let mut distinct_binaries = BTreeSet::new();
        if version
            .binaries
            .iter()
            .any(|binary| !content_named(binary) || !distinct_binaries.insert(binary))
        {
            return Err(HistoryError::InvalidIndex(format!(
                "invalid binaries for {}",
                version.id
            )));
        }
    }
    match &index.head {
        Some(head) if parents.contains_key(head.as_str()) => {}
        None if parents.is_empty() => {}
        _ => return Err(HistoryError::InvalidIndex("missing or unknown HEAD".into())),
    }
    let mut complete = HashSet::new();
    for &id in parents.keys() {
        let mut seen = HashSet::new();
        let mut next = Some(id);
        while let Some(id) = next {
            if complete.contains(id) {
                break;
            }
            if !seen.insert(id) {
                return Err(HistoryError::InvalidIndex(
                    "cycle in version parents".into(),
                ));
            }
            next = *parents
                .get(id)
                .ok_or_else(|| HistoryError::InvalidIndex("unknown version parent".into()))?;
        }
        complete.extend(seen);
    }
    Ok(index)
}

fn write_index(
    root: &Path,
    index: &HistoryIndex,
    write: impl FnOnce(&Path, &[u8]) -> Result<(), HistoryError>,
) -> Result<(), HistoryError> {
    let bytes =
        serde_json::to_vec_pretty(index).map_err(|e| HistoryError::InvalidIndex(e.to_string()))?;
    let path = root.join(INDEX);
    if bytes.len() as u64 > MAX_INDEX {
        return Err(HistoryError::SizeLimit(path));
    }
    write(&path, &bytes)
}

struct Snapshot {
    files: BTreeMap<String, String>,
    binaries: BTreeSet<String>,
    contents: BTreeMap<String, Vec<u8>>,
    project_format: u32,
}

fn capture(root: &Path) -> Result<Snapshot, HistoryError> {
    let mut files = BTreeMap::new();
    let mut contents = BTreeMap::new();
    let mut aliases = BTreeSet::new();
    let mut budget = MAX_SNAPSHOT;
    for entry in fs::read_dir(root).map_err(|e| io::io_at(root, e))? {
        let entry = entry.map_err(|e| io::io_at(root, e))?;
        let ty = entry.file_type().map_err(|e| io::io_at(&entry.path(), e))?;
        if ty.is_dir() {
            continue;
        }
        let name = entry
            .file_name()
            .into_string()
            .map_err(|_| HistoryError::UnsafePath(entry.path()))?;
        if excluded(&name) {
            continue;
        }
        if !snapshot_name(&name) || !aliases.insert(name.to_lowercase()) {
            return Err(HistoryError::UnsafePath(entry.path()));
        }
        let file = io::required_file(root, Path::new(&name))?;
        let bytes = io::read_bounded(file, &entry.path(), budget.min(MAX_OBJECT))?;
        budget -= bytes.len() as u64;
        let hash = blob_hash(&bytes);
        files.insert(name, hash.clone());
        contents.insert(hash, bytes);
    }
    let manifest = files
        .get(MANIFEST)
        .and_then(|hash| contents.get(hash))
        .ok_or_else(|| HistoryError::InvalidIndex("missing project.json".into()))?;
    let manifest = parse_manifest(manifest)?;
    let project_format = project_format(&manifest)?;
    verify_unversioned_assets(root, &manifest, AssetValidation::Recording)?;
    let mut binaries = BTreeSet::new();
    for binary in manifest_binaries(&manifest)? {
        if !content_named(&binary) {
            return Err(HistoryError::InvalidIndex(format!(
                "save a content-named copy before recording {binary}"
            )));
        }
        io::required_file(root, Path::new(&binary))?;
        binaries.insert(binary);
    }
    Ok(Snapshot {
        files,
        binaries,
        contents,
        project_format,
    })
}

fn parse_manifest(bytes: &[u8]) -> Result<Value, HistoryError> {
    let value: Value =
        serde_json::from_slice(bytes).map_err(|e| HistoryError::InvalidIndex(e.to_string()))?;
    if !value.is_object() {
        return Err(HistoryError::InvalidIndex(
            "project.json must contain an object".into(),
        ));
    }
    Ok(value)
}

fn project_format(manifest: &Value) -> Result<u32, HistoryError> {
    match manifest.get("formatVersion") {
        None | Some(Value::Null) => Ok(1),
        Some(value) => value
            .as_u64()
            .and_then(|n| u32::try_from(n).ok())
            .ok_or_else(|| HistoryError::InvalidIndex("invalid project format".into())),
    }
}

fn manifest_binaries(value: &Value) -> Result<BTreeSet<String>, HistoryError> {
    let mut pending = vec![value];
    let mut binaries = BTreeSet::new();
    while let Some(value) = pending.pop() {
        match value {
            Value::Object(fields) => pending.extend(fields.values()),
            Value::Array(items) => pending.extend(items),
            Value::String(path)
                if path.starts_with("samples/") || path.starts_with("plugin-states/") =>
            {
                let (_, name) = path.split_once('/').expect("prefix includes slash");
                if !portable_name(name) {
                    return Err(HistoryError::UnsafePath(PathBuf::from(path)));
                }
                binaries.insert(path.clone());
            }
            _ => {}
        }
    }
    Ok(binaries)
}

#[derive(Clone, Copy)]
enum AssetValidation {
    Recording,
    Checkout,
}

fn verify_unversioned_assets(
    root: &Path,
    manifest: &Value,
    validation: AssetValidation,
) -> Result<(), HistoryError> {
    let mut verified_samples = HashSet::new();
    for (field, prefix) in [
        ("items", "scripting/"),
        ("devices", "custom/"),
        ("samples", "custom/samples/"),
    ] {
        if field != "items" && matches!(validation, AssetValidation::Recording) {
            continue;
        }
        let Some(entries) = manifest["scripting"][field].as_array() else {
            continue;
        };
        for entry in entries {
            let fingerprint = &entry["fingerprint"];
            if matches!(validation, AssetValidation::Recording)
                && (fingerprint.is_null() || fingerprint.as_str() == Some(""))
            {
                continue;
            }
            let path = entry["file"].as_str().unwrap_or_default();
            let failure = |reason| HistoryError::UnversionedState {
                path: if path.is_empty() {
                    PathBuf::from(prefix)
                } else {
                    PathBuf::from(path)
                },
                reason,
            };
            let Some(name) = path.strip_prefix(prefix).filter(|name| portable_name(name)) else {
                return Err(failure(
                    "the manifest does not reference a valid bundle file",
                ));
            };
            let file = io::file_if_present(root, Path::new(path))?
                .ok_or_else(|| failure("the current bundle does not contain the file"))?;
            if field == "items" {
                let bytes = io::read_bounded(file, &root.join(path), MAX_SCRIPT)?;
                let text = std::str::from_utf8(&bytes)
                    .map_err(|_| failure("the source is not valid UTF-8"))?;
                let normalized = text
                    .strip_prefix('\u{feff}')
                    .unwrap_or(text)
                    .replace("\r\n", "\n")
                    .replace('\r', "\n");
                let hash = format!("{:x}", Sha256::digest(normalized.as_bytes()));
                let expected = fingerprint
                    .as_str()
                    .filter(|hash| !hash.is_empty())
                    .ok_or_else(|| failure("the version has no script fingerprint"))?;
                if !hash.eq_ignore_ascii_case(expected) {
                    return Err(failure(
                        "the file no longer matches the historical script fingerprint",
                    ));
                }
            } else if field == "samples" {
                let expected = fingerprint
                    .as_str()
                    .filter(|hash| hash.len() == 64 && hash.bytes().all(|c| c.is_ascii_hexdigit()))
                    .filter(|hash| name.strip_suffix(".wav") == Some(*hash))
                    .ok_or_else(|| failure("the filename does not match the sample fingerprint"))?;
                if !verified_samples.insert(expected) {
                    continue;
                }
                let path = root.join(path);
                let size = file.metadata().map_err(|e| io::io_at(&path, e))?.len();
                if size > MAX_CUSTOM_SAMPLE_WAV {
                    return Err(HistoryError::SizeLimit(path));
                }
                let mut hash = Sha256::new();
                let read = std::io::copy(&mut file.take(MAX_CUSTOM_SAMPLE_WAV + 1), &mut hash)
                    .map_err(|e| io::io_at(&path, e))?;
                if read > MAX_CUSTOM_SAMPLE_WAV {
                    return Err(HistoryError::SizeLimit(path));
                }
                if !format!("{:x}", hash.finalize()).eq_ignore_ascii_case(expected) {
                    return Err(failure(
                        "the file no longer matches the historical sample fingerprint",
                    ));
                }
            }
        }
    }
    Ok(())
}

fn excluded(name: &str) -> bool {
    name.starts_with('.') || name.to_ascii_lowercase().ends_with(".tmp")
}

fn snapshot_name(name: &str) -> bool {
    !excluded(name) && portable_name(name)
}

fn portable_name(name: &str) -> bool {
    if name.is_empty()
        || name.ends_with([' ', '.'])
        || name
            .chars()
            .any(|character| character.is_control() || "/\\:<>|\"?*".contains(character))
    {
        return false;
    }
    let stem = name
        .split('.')
        .next()
        .expect("split always yields a stem")
        .trim_end()
        .to_ascii_uppercase();
    !matches!(
        stem.as_str(),
        "CON" | "PRN" | "AUX" | "NUL" | "CONIN$" | "CONOUT$"
    ) && !((stem.starts_with("COM") || stem.starts_with("LPT"))
        && stem.chars().count() == 4
        && stem.ends_with(['1', '2', '3', '4', '5', '6', '7', '8', '9', '¹', '²', '³']))
}

fn content_named(path: &str) -> bool {
    path.strip_prefix("samples/")
        .and_then(|p| p.strip_suffix(".wav"))
        .or_else(|| {
            path.strip_prefix("plugin-states/")
                .and_then(|p| p.strip_suffix(".bin"))
        })
        .is_some_and(valid_hash)
}

fn valid_hash(hash: &str) -> bool {
    hash.len() == 32
        && hash
            .bytes()
            .all(|byte| byte.is_ascii_digit() || (b'a'..=b'f').contains(&byte))
}

fn blob_hash(bytes: &[u8]) -> String {
    format!("{:x}", Sha256::digest(bytes))[..32].to_owned()
}

fn object_path(hash: &str) -> PathBuf {
    PathBuf::from(".history")
        .join("objects")
        .join(&hash[..2])
        .join(format!("{}.br", &hash[2..]))
}

/// Whether a version in `project` holds the content of a top-level file of `bundle`.
#[cfg(any(target_os = "macos", target_os = "linux"))]
pub(super) fn holds_file(
    project: &Path,
    index: &HistoryIndex,
    bundle: &Path,
    file: &Path,
) -> Result<bool, HistoryError> {
    let Some(name) = file.to_str().filter(|name| snapshot_name(name)) else {
        return Ok(false);
    };
    let bytes = match io::read_bounded(
        io::required_file(bundle, file)?,
        &bundle.join(file),
        MAX_OBJECT,
    ) {
        Err(HistoryError::SizeLimit(_)) => return Ok(false),
        bytes => bytes?,
    };
    let hash = blob_hash(&bytes);
    Ok(index
        .versions
        .iter()
        .any(|version| version.files.get(name) == Some(&hash))
        && read_object(project, &hash, MAX_OBJECT).is_ok_and(|stored| stored == bytes))
}

fn read_object(root: &Path, hash: &str, budget: u64) -> Result<Vec<u8>, HistoryError> {
    let relative = object_path(hash);
    let path = root.join(&relative);
    let file = io::required_file(root, &relative)?;
    if file.metadata().map_err(|e| io::io_at(&path, e))?.len() > MAX_COMPRESSED {
        return Err(HistoryError::SizeLimit(path));
    }
    decode_object(file.take(MAX_COMPRESSED + 1), &path, hash, budget)
}

fn decode_object(
    reader: impl Read,
    path: &Path,
    hash: &str,
    budget: u64,
) -> Result<Vec<u8>, HistoryError> {
    let decoder = brotli::Decompressor::new(reader, 16 * 1024);
    let bytes = io::read_bounded(decoder, path, budget)?;
    if blob_hash(&bytes) != hash {
        return Err(HistoryError::InvalidObject(path.to_owned()));
    }
    Ok(bytes)
}

fn store_object(root: &Path, hash: &str, bytes: &[u8]) -> Result<u64, HistoryError> {
    let relative = object_path(hash);
    if io::file_if_present(root, &relative)?.is_some() {
        if read_object(root, hash, MAX_OBJECT)? != bytes {
            return Err(HistoryError::InvalidObject(root.join(relative)));
        }
        return Ok(0);
    }
    io::create_dir(root, Path::new(".history/objects"))?;
    io::create_dir(root, relative.parent().expect("object has parent"))?;
    let path = root.join(&relative);
    let compressor = brotli::CompressorReader::new(bytes, 16 * 1024, 5, 22);
    let compressed = io::read_bounded(compressor, &path, MAX_COMPRESSED)?;
    io::atomic_write(&path, &compressed)?;
    Ok(compressed.len() as u64)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    use std::process::{Command, Stdio};
    use std::time::{Duration, Instant};

    const CRASH_CASE: &str = "versions::tests::checkout_process_stops_at_manifest_and_publication";
    const CRASH_ROOT: &str = "NDMS_HISTORY_TEST_CHECKOUT_ROOT";
    const CRASH_PHASE: &str = "NDMS_HISTORY_TEST_CHECKOUT_PHASE";

    pub(super) fn pause_checkout(phase: &str, visible: &Path) {
        if std::env::var(CRASH_PHASE).as_deref() != Ok(phase) {
            return;
        }
        let root = PathBuf::from(std::env::var_os(CRASH_ROOT).unwrap());
        fs::write(root.join("checkpoint.tmp"), visible.to_str().unwrap()).unwrap();
        fs::rename(root.join("checkpoint.tmp"), root.join("checkpoint")).unwrap();
        std::thread::sleep(Duration::from_secs(30));
        panic!("checkout child was not terminated");
    }

    #[test]
    fn checkout_process_stops_at_manifest_and_publication() {
        if let Some(root) = std::env::var_os(CRASH_ROOT) {
            let root = PathBuf::from(root);
            let source = root.join("source.nota");
            let id = &read_history(&source).unwrap().versions[0].id;
            checkout_version(&source, id, &root.join("restored.nota")).unwrap();
            panic!("checkout did not reach the selected checkpoint");
        }

        for (phase, existing) in [
            ("before-manifest", false),
            ("after-manifest", false),
            ("after-publication", false),
            #[cfg(any(target_os = "linux", target_os = "macos"))]
            ("after-manifest", true),
            #[cfg(any(target_os = "linux", target_os = "macos"))]
            ("after-publication", true),
        ] {
            let temp = tempfile::tempdir().unwrap();
            let root = temp.path();
            let source = root.join("source.nota");
            let visible = root.join("restored.nota");
            if existing {
                fs::create_dir(&visible).unwrap();
            }
            fs::create_dir(&source).unwrap();
            let mut history = Vec::new();
            for (tempo, sidecar) in [(100, "old-sidecar"), (120, "new-sidecar")] {
                fs::write(
                    source.join(MANIFEST),
                    json!({"formatVersion": 39, "transport":{"bpm":tempo}}).to_string(),
                )
                .unwrap();
                fs::write(source.join("layout.json"), sidecar).unwrap();
                history.push(commit_version(&source, None).unwrap().unwrap().id);
            }

            let mut child = Command::new(std::env::current_exe().unwrap())
                .args(["--exact", CRASH_CASE])
                .env(CRASH_ROOT, root)
                .env(CRASH_PHASE, phase)
                .stdout(Stdio::null())
                .spawn()
                .unwrap();
            let checkpoint = root.join("checkpoint");
            let started = Instant::now();
            while !checkpoint.is_file() && started.elapsed() < Duration::from_secs(10) {
                assert!(
                    child.try_wait().unwrap().is_none(),
                    "child exited at {phase}"
                );
                std::thread::sleep(Duration::from_millis(10));
            }
            child.kill().unwrap();
            assert!(!child.wait().unwrap().success());
            let stage = PathBuf::from(fs::read_to_string(checkpoint).unwrap());
            assert_eq!(
                fs::read_to_string(stage.join("layout.json")).unwrap(),
                "old-sidecar"
            );

            let after_publication = phase == "after-publication";
            assert_eq!(visible.exists(), existing || after_publication, "{phase}");
            if existing && !after_publication {
                assert_eq!(fs::read_dir(&visible).unwrap().count(), 0);
            }
            assert_eq!(
                stage.join(MANIFEST).is_file(),
                phase != "before-manifest",
                "{phase}"
            );
            assert_eq!(stage.join(INDEX).is_file(), after_publication, "{phase}");
            if after_publication {
                assert_eq!(
                    ProjectDocument::open(&visible).unwrap().manifest()["transport"]["bpm"],
                    100
                );
                assert_eq!(
                    read_history(&visible).unwrap().head.as_ref(),
                    Some(&history[0])
                );
            }
            assert_eq!(
                ProjectDocument::open(&source).unwrap().manifest()["transport"]["bpm"],
                120
            );
            assert_eq!(
                read_history(&source).unwrap().head.as_ref(),
                Some(&history[1])
            );
            assert_eq!(
                fs::read_to_string(source.join("layout.json")).unwrap(),
                "new-sidecar"
            );
        }
    }

    #[test]
    fn rejects_objects_exceeding_the_remaining_expansion_budget() {
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path();
        io::create_dir(root, Path::new(".history")).unwrap();
        let data = [0u8; 4096];
        let hash = blob_hash(&data);
        assert!(store_object(root, &hash, &data).unwrap() < 32);
        assert!(matches!(
            read_object(root, &hash, 32),
            Err(HistoryError::SizeLimit(_))
        ));
        assert_eq!(read_object(root, &hash, 4096).unwrap(), data);
    }
}
