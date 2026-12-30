// SPDX-License-Identifier: AGPL-3.0-only

//! What the user approved: the exact bytes of one file or bundle, or one Audio Unit that
//! macOS itself supplies or checks.

use std::{
    path::{Path, PathBuf},
    sync::Arc,
};

use sha2::{Digest, Sha256};

use crate::{
    BinaryFormat, PluginError, RegisteredUnit, UnitKey,
    approval::{ApprovedFile, StagedFile},
    wire::Request,
};

/// A plug-in awaiting an explicit confirmation of its source and digest.
#[derive(Debug)]
pub struct StagedBinary(Staged);

#[derive(Debug)]
enum Staged {
    File(StagedFile),
    Unit(Unit),
}

/// In-memory authority for one exact plug-in. Clones keep its snapshot alive.
#[derive(Clone, Debug)]
pub struct ApprovedBinary(Approved);

#[derive(Clone, Debug)]
enum Approved {
    File(ApprovedFile),
    Unit(Arc<Unit>),
}

#[derive(Debug)]
struct Unit {
    listed: RegisteredUnit,
    /// Stands in for a path in lists and messages. It names no file.
    label: PathBuf,
}

impl Unit {
    /// Covers everything that the user saw when approving the entry.
    fn digest(&self) -> [u8; 32] {
        let key = self.listed.key();
        let mut digest = Sha256::new();
        digest.update(key.id.to_string());
        digest.update([0, u8::from(key.extension)]);
        digest.update(key.version.to_le_bytes());
        digest.update(&self.listed.descriptor.name);
        digest.finalize().into()
    }
}

impl StagedBinary {
    /// Copies the selected artifact into a private read-only snapshot. This does not execute it.
    pub fn stage(format: BinaryFormat, path: &Path) -> Result<Self, PluginError> {
        StagedFile::stage(format, path).map(|file| Self(Staged::File(file)))
    }

    /// Selects one Audio Unit from the macOS list. This does not load it.
    pub fn registered(listed: RegisteredUnit) -> Result<Self, PluginError> {
        if !listed.can_approve() {
            return Err(PluginError::InvalidRequest(
                "select the bundle of this Audio Unit to approve it",
            ));
        }
        let name = listed.descriptor.id.to_string().replace('/', "_");
        Ok(Self(Staged::Unit(Unit {
            label: Path::new("Audio Units").join(name),
            listed,
        })))
    }

    /// Recheck catalog metadata without copying the artifact or granting launch permission.
    pub fn source_digest(format: BinaryFormat, source: &Path) -> Result<[u8; 32], PluginError> {
        StagedFile::source_digest(format, source)
    }

    pub fn source_path(&self) -> &Path {
        match &self.0 {
            Staged::File(file) => file.source_path(),
            Staged::Unit(unit) => &unit.label,
        }
    }

    pub fn digest(&self) -> [u8; 32] {
        match &self.0 {
            Staged::File(file) => file.digest(),
            Staged::Unit(unit) => unit.digest(),
        }
    }

    pub fn format(&self) -> BinaryFormat {
        match &self.0 {
            Staged::File(file) => file.format(),
            Staged::Unit(_) => BinaryFormat::Au,
        }
    }

    /// The list entry, when macOS supplies the plug-in instead of a file.
    pub fn unit(&self) -> Option<&RegisteredUnit> {
        match &self.0 {
            Staged::File(_) => None,
            Staged::Unit(unit) => Some(&unit.listed),
        }
    }

    /// Call this only after the selected path and digest have been explicitly confirmed.
    pub fn approve(self) -> ApprovedBinary {
        ApprovedBinary(match self.0 {
            Staged::File(file) => Approved::File(file.approve()),
            Staged::Unit(unit) => Approved::Unit(Arc::new(unit)),
        })
    }
}

impl ApprovedBinary {
    /// The approved file. For an Audio Unit that macOS supplies, a label that names no file.
    pub fn source_path(&self) -> &Path {
        match &self.0 {
            Approved::File(file) => file.source_path(),
            Approved::Unit(unit) => &unit.label,
        }
    }

    pub fn digest(&self) -> [u8; 32] {
        match &self.0 {
            Approved::File(file) => file.digest(),
            Approved::Unit(unit) => unit.digest(),
        }
    }

    pub fn format(&self) -> BinaryFormat {
        match &self.0 {
            Approved::File(file) => file.format(),
            Approved::Unit(_) => BinaryFormat::Au,
        }
    }

    /// The list entry, when macOS supplies the plug-in instead of a file.
    pub fn unit(&self) -> Option<&RegisteredUnit> {
        match &self.0 {
            Approved::File(_) => None,
            Approved::Unit(unit) => Some(&unit.listed),
        }
    }

    /// Matches the selected plug-in and its contents, independent of the approval session.
    pub fn same_source(&self, other: &Self) -> bool {
        match (&self.0, &other.0) {
            (Approved::File(file), Approved::File(other)) => file.same_source(other),
            (Approved::Unit(unit), Approved::Unit(other)) => unit.listed == other.listed,
            _ => false,
        }
    }

    /// Compares approval sessions, even when separate selections have identical bytes.
    pub fn same_approval(&self, other: &Self) -> bool {
        match (&self.0, &other.0) {
            (Approved::File(file), Approved::File(other)) => file.same_approval(other),
            (Approved::Unit(unit), Approved::Unit(other)) => Arc::ptr_eq(unit, other),
            _ => false,
        }
    }

    /// Checks an approved file and its private copy. The worker checks an Audio Unit that
    /// macOS supplies against the list when it opens the unit.
    pub fn validate_for_launch(&self) -> Result<&Path, PluginError> {
        match &self.0 {
            Approved::File(file) => file.validate_for_launch(),
            Approved::Unit(unit) => Ok(&unit.label),
        }
    }

    /// Checks the approval immediately before a worker starts. Load only what this returns.
    #[cfg(unix)]
    pub(crate) fn launch(&self) -> Result<Launch, PluginError> {
        Ok(match &self.0 {
            Approved::File(file) => Launch::File {
                format: file.format(),
                path: file.validate_for_launch()?.to_owned(),
            },
            Approved::Unit(unit) => Launch::Unit(unit.listed.key()),
        })
    }

    /// Like the Unix version, and holds the files so that nothing can replace them.
    #[cfg(windows)]
    pub(crate) fn launch(
        &self,
    ) -> Result<(Launch, Option<crate::approval::LaunchLock>), PluginError> {
        Ok(match &self.0 {
            Approved::File(file) => {
                let (path, lock) = file.lock_for_launch()?;
                let format = file.format();
                (Launch::File { format, path }, Some(lock))
            }
            Approved::Unit(unit) => (Launch::Unit(unit.listed.key()), None),
        })
    }
}

/// The one thing that a worker may load for an approval.
pub(crate) enum Launch {
    File { format: BinaryFormat, path: PathBuf },
    Unit(UnitKey),
}

impl Launch {
    pub(crate) fn scan(self) -> Request {
        match self {
            Self::File { format, path } => Request::ScanBinary { format, path },
            Self::Unit(unit) => Request::ProbeRegistered { unit },
        }
    }

    pub(crate) fn probe(self, id: crate::PluginId) -> Request {
        match self {
            Self::File { path, .. } => Request::ProbeBinary { id, path },
            Self::Unit(unit) => Request::ProbeRegistered { unit },
        }
    }

    pub(crate) fn open(self, id: crate::PluginId, sample_rate: f64) -> Request {
        match self {
            Self::File { path, .. } => Request::OpenBinary {
                id,
                path,
                sample_rate,
            },
            Self::Unit(unit) => Request::OpenRegistered { unit, sample_rate },
        }
    }
}
