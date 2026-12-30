// SPDX-License-Identifier: AGPL-3.0-only

mod fs;
mod interrupted;
mod previous;
mod project_date;
mod recovery;
mod versions;
mod working_copy;

pub use interrupted::{
    RestoredSave, RestoredState, restore_interrupted_save, save_in_steps, stop_in_steps,
};
pub use previous::{RetainedCopy, RetainedKind, retained_copies};
pub use project_date::{format_project_modified_date, project_modified_date};
pub use recovery::{RecoveryInfo, RecoverySession, RecoveryStore, RunningSave, UnfinishedSave};
pub use versions::{
    HistoryIndex, ReviewedHistory, Version, VersionAnnotation, VersionChanges, VersionSidecar,
    annotate_version, annotate_version_pinned, bundle_identity, checkout_version,
    checkout_version_pinned, commit_version, read_history, remove_versions, save_version,
    save_version_pinned,
};
pub use working_copy::{Replacement, WorkingCopy};

use std::io;
use std::path::PathBuf;

use ndms_project::ProjectError;
use ndms_storage::SaveError;
use thiserror::Error;

#[derive(Debug, Error)]
pub enum HistoryError {
    #[error("history I/O at {path}: {source}")]
    Io { path: PathBuf, source: io::Error },
    #[error("unsafe history path: {0}")]
    UnsafePath(PathBuf),
    #[error("invalid history index: {0}")]
    InvalidIndex(String),
    #[error("invalid history object: {0}")]
    InvalidObject(PathBuf),
    #[error("history data exceeds its size limit: {0}")]
    SizeLimit(PathBuf),
    #[error("cannot restore unversioned project data at {path}: {reason}")]
    UnversionedState { path: PathBuf, reason: &'static str },
    #[error("project version {0} does not exist")]
    UnknownVersion(String),
    #[error("another process is using {0}")]
    Busy(PathBuf),
    #[error("history changed while the operation was preparing: {0}")]
    Changed(PathBuf),
    #[error("project changed on disk. Save to a new destination to keep both copies: {0}")]
    ChangedProject(PathBuf),
    #[error(
        "another program has a file of this project open. Nothing changed. Close it there and save again: {0}"
    )]
    InUse(PathBuf),
    #[error(
        "a save of {path} did not finish, and {reason}. Nothing changed. Look at {places}",
        places = places.iter().map(|place| place.display().to_string()).collect::<Vec<_>>().join(", ")
    )]
    Interrupted {
        path: PathBuf,
        reason: &'static str,
        places: Vec<PathBuf>,
    },
    #[error(
        "project was exchanged but could not be verified. Check {path} and the retained copy at {previous}: {source}"
    )]
    SaveUnverified {
        path: PathBuf,
        previous: PathBuf,
        #[source]
        source: Box<HistoryError>,
    },
    #[error("invalid recovery state: {0}")]
    InvalidRecovery(String),
    #[error(transparent)]
    Project(#[from] ProjectError),
    #[error(transparent)]
    Save(#[from] SaveError),
}
