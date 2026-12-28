// SPDX-License-Identifier: AGPL-3.0-only

mod fs;
mod project_date;
mod recovery;
mod versions;
#[cfg(any(target_os = "macos", target_os = "linux"))]
mod working_copy;

pub use project_date::{format_project_modified_date, project_modified_date};
pub use recovery::{RecoveryInfo, RecoverySession, RecoveryStore};
#[cfg(any(target_os = "macos", target_os = "linux"))]
pub use versions::annotate_version_pinned;
pub use versions::{
    HistoryIndex, Version, VersionAnnotation, VersionChanges, VersionSidecar, annotate_version,
    checkout_version, commit_version, read_history, save_version,
};
#[cfg(any(target_os = "macos", target_os = "linux"))]
pub use working_copy::WorkingCopy;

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
        "project was exchanged but could not be verified. Check {path} and the retained copy at {previous}: {source}"
    )]
    SaveUnverified {
        path: PathBuf,
        previous: PathBuf,
        #[source]
        source: Box<HistoryError>,
    },
    #[error("version annotation is unsupported on this platform: {0}")]
    UnsupportedAnnotation(PathBuf),
    #[error("invalid recovery state: {0}")]
    InvalidRecovery(String),
    #[error(transparent)]
    Project(#[from] ProjectError),
    #[error(transparent)]
    Save(#[from] SaveError),
}
