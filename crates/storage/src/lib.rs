// SPDX-License-Identifier: AGPL-3.0-only

use std::fs;
use std::io::{self, Write};
use std::path::{Path, PathBuf};

use ndms_project::{
    CONTROLLER_OVERRIDES_SIDECAR, FREEZE_LINKS_SIDECAR, MIDI_MAP_SIDECAR, PATTERN_ROWS_SIDECAR,
    PatternRowsWrite, ProjectDocument, ProjectError,
};
use thiserror::Error;
use uuid::Uuid;

mod assets;
mod filesystem;
mod preservation;
pub mod private;

#[cfg(windows)]
pub use filesystem::publish_new_bundle_on_windows;
use filesystem::{Destination, Stage};
#[cfg(any(target_vendor = "apple", target_os = "linux", target_os = "android"))]
pub use filesystem::{lacks_rename_flags, rename_new};

#[derive(Debug, Error)]
pub enum SaveError {
    #[error("expected a .nota bundle path: {0}")]
    BundlePath(PathBuf),
    #[error("destination already exists: {0}")]
    DestinationExists(PathBuf),
    #[error("source bundle overlaps the destination: {0}")]
    Overlap(PathBuf),
    #[error("unsafe bundle path or filesystem entry: {0}")]
    UnsafePath(PathBuf),
    #[error("input changed while saving: {0}")]
    InputChanged(PathBuf),
    #[error("could not access {path}: {source}")]
    Io {
        path: PathBuf,
        #[source]
        source: io::Error,
    },
    #[error("bundle could not be validated: {0}")]
    Project(#[from] ProjectError),
    #[error("bundle JSON could not be written: {0}")]
    Json(#[from] serde_json::Error),
    #[error("invalid project UID: {0}")]
    Uid(String),
    #[error("cannot preserve manifest data at {0}")]
    Metadata(String),
    #[error("invalid bundle asset reference at {0}")]
    Reference(String),
    #[error("bundle content name collides with another file: {0}")]
    AssetCollision(PathBuf),
    #[error("cannot normalize WAV {path}: {source}")]
    Media {
        path: PathBuf,
        #[source]
        source: ndms_media::MediaError,
    },
    #[error("cannot decode external audio {path}: {source}")]
    AudioImport {
        path: PathBuf,
        #[source]
        source: ndms_import::ImportError,
    },
    #[error("bundle was saved to {path}, but final verification failed: {source}")]
    Committed {
        path: PathBuf,
        #[source]
        source: Box<SaveError>,
    },
}

impl SaveError {
    fn io(path: &Path, source: io::Error) -> Self {
        Self::Io {
            path: path.to_owned(),
            source,
        }
    }
}

/// Save the edited document as an independent v39 .nota bundle at an unused path.
pub fn save_as(
    document: &ProjectDocument,
    destination: &Path,
) -> Result<ProjectDocument, SaveError> {
    save_as_with(document, destination, sync_staged_entry)
}

/// Flush one entry in an unpublished bundle. The caller must still sync the
/// finished bundle before publishing it and the destination directory afterwards.
pub fn sync_staged_entry(file: &fs::File) -> io::Result<()> {
    // On Apple platforms sync_all asks for a drive-wide cache flush. Reserve
    // those barriers for publication instead of repeating them per history object.
    #[cfg(target_vendor = "apple")]
    return rustix::fs::fsync(file).map_err(Into::into);
    #[cfg(not(target_vendor = "apple"))]
    file.sync_all()
}

fn save_as_with(
    document: &ProjectDocument,
    destination: &Path,
    sync: impl Fn(&fs::File) -> io::Result<()>,
) -> Result<ProjectDocument, SaveError> {
    let destination = Destination::open(destination, document.root())?;
    let stage = Stage::new(&destination, &sync)?;
    let mut manifest = document.manifest().clone();
    let edited_uid = uid_of(&manifest)?;
    let (pattern_update, freeze_update) = if !document.root().as_os_str().is_empty() {
        stage.copy_bundle(document.root())?;
        let source = ProjectDocument::open(stage.path())?;
        let mut original = source.manifest().clone();
        if !document.midi_map_matches_source(&source) {
            return Err(SaveError::InputChanged(
                document.root().join(MIDI_MAP_SIDECAR),
            ));
        }
        if !document.controller_overrides_match_source(&source) {
            return Err(SaveError::InputChanged(
                document.root().join(CONTROLLER_OVERRIDES_SIDECAR),
            ));
        }
        assets::apply_script_removals(document, &stage, &mut original, &manifest)?;
        let (managed_pattern, pattern_update) = document.pattern_rows_save_plan(Some(&source))?;
        let (managed_freeze, freeze_update) = document.freeze_links_save_plan(Some(&source))?;
        preservation::validate(
            &original,
            &source,
            document,
            stage.path(),
            managed_pattern,
            managed_freeze,
        )?;
        let uid = uid_of(source.manifest())?;
        if uid.is_some() && uid != edited_uid {
            return Err(SaveError::Uid("the source UID changed".into()));
        }
        (pattern_update, freeze_update)
    } else {
        (
            document.pattern_rows_save_plan(None)?.1,
            document.freeze_links_save_plan(None)?.1,
        )
    };
    if edited_uid.is_none() {
        manifest["uid"] = Uuid::new_v4().hyphenated().to_string().into();
    }

    assets::prepare(document, &stage, &mut manifest)?;
    document.project_legacy_freeze_edit_mix(&mut manifest)?;
    if let Some(rows) = document.midi_map_update() {
        stage.write_bundle_json(MIDI_MAP_SIDECAR, rows)?;
    }
    if document.controller_overrides_changed() {
        if let Some(overrides) = document.controller_overrides() {
            stage.write_bundle_json(CONTROLLER_OVERRIDES_SIDECAR, overrides)?;
        } else {
            stage.remove_bundle_entry(&stage.path().join(CONTROLLER_OVERRIDES_SIDECAR))?;
        }
    }
    if let Some(links) = &freeze_update {
        if links.as_array().is_some_and(Vec::is_empty) {
            stage.remove_bundle_entry(&stage.path().join(FREEZE_LINKS_SIDECAR))?;
        } else {
            stage.write_bundle_json(FREEZE_LINKS_SIDECAR, links)?;
        }
    }
    match pattern_update {
        PatternRowsWrite::Keep => {}
        PatternRowsWrite::Replace(pattern_rows) => {
            stage.write_bundle_json(PATTERN_ROWS_SIDECAR, pattern_rows)?;
        }
        PatternRowsWrite::Remove => {
            stage.remove_bundle_entry(&stage.path().join(PATTERN_ROWS_SIDECAR))?;
        }
    }
    #[cfg(test)]
    tests::pause_save("before-manifest", stage.path());
    stage.write_manifest(|file| {
        let mut writer = io::BufWriter::new(file);
        serde_json::to_writer_pretty(&mut writer, &manifest)?;
        writer
            .write_all(b"\n")
            .and_then(|()| writer.flush())
            .map_err(|source| SaveError::io(stage.path(), source))
    })?;
    #[cfg(test)]
    tests::pause_save("after-manifest", stage.path());
    let staged = ProjectDocument::open(stage.path())?;
    if document.midi_map_rows() != staged.midi_map_rows() {
        return Err(SaveError::Metadata(MIDI_MAP_SIDECAR.into()));
    }
    if !document.same_controller_overrides(&staged) {
        return Err(SaveError::Metadata(CONTROLLER_OVERRIDES_SIDECAR.into()));
    }
    if !document.same_pattern_rows(&staged) {
        return Err(SaveError::Metadata(PATTERN_ROWS_SIDECAR.to_owned()));
    }
    if !document.freeze_links_match_saved(&staged, freeze_update.as_ref()) {
        return Err(SaveError::Metadata(FREEZE_LINKS_SIDECAR.to_owned()));
    }
    stage.publish(&destination)?;
    let committed = |source| SaveError::Committed {
        path: destination.path().to_owned(),
        source: Box::new(source),
    };
    destination.sync().map_err(committed)?;
    #[cfg(test)]
    tests::pause_save("published", destination.path());
    ProjectDocument::open(destination.path()).map_err(|error| committed(error.into()))
}

fn uid_of(manifest: &serde_json::Value) -> Result<Option<&str>, SaveError> {
    let Some(value) = manifest.get("uid").filter(|value| !value.is_null()) else {
        return Ok(None);
    };
    let uid = value
        .as_str()
        .ok_or_else(|| SaveError::Uid("expected a UUID string".into()))?;
    if uid.len() != 36 || Uuid::parse_str(uid).is_err() {
        return Err(SaveError::Uid(uid.to_owned()));
    }
    Ok(Some(uid))
}

#[cfg(test)]
mod tests;
