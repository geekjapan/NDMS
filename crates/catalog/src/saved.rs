// SPDX-License-Identifier: AGPL-3.0-only
// Follows RegistryClient.cs in Nota.
// Copyright (c) 2026 Nota DAW Team and contributors. See AUTHORS and LICENSES/.
//! Copies of the public indexes. A copy is shown for a day, and later only while the
//! registry cannot be reached. Loading still needs an explicit action of the user.

use std::{
    fs,
    io::Write as _,
    path::{Path, PathBuf},
    time::{Duration, SystemTime},
};

use crate::{
    Cancellation, Catalog, Error, Kind, Source, Store,
    catalog::MAX_CATALOG_BYTES,
    source::{self, sha256},
};

const FRESH_FOR: Duration = Duration::from_secs(24 * 60 * 60);

/// A saved copy that is shown in place of a new download.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Saved {
    pub fetched: SystemTime,
    /// The registry could not be reached.
    pub offline: bool,
}

impl Store {
    /// The public index: a copy that is under a day old, unless `refresh` is set, or a new
    /// download. If the registry cannot be reached, the copy is used whatever its age.
    pub fn public_catalog(
        &self,
        kind: Kind,
        refresh: bool,
        cancel: &Cancellation,
    ) -> Result<Catalog, Error> {
        let path = self.index_path(kind);
        let read = |offline: bool| -> Result<Catalog, Error> {
            let mut file = source::regular_file(&path)?;
            let fetched = file.metadata()?.modified()?;
            let is_fresh = fetched.elapsed().is_ok_and(|age| age < FRESH_FOR);
            if !is_fresh && !offline {
                return Err(Error::Unavailable);
            }
            let mut bytes = Vec::new();
            source::copy(&mut file, &mut bytes, MAX_CATALOG_BYTES, cancel, |_| {})?;
            let mut catalog = Catalog::from_bytes(Source::nota(kind), &bytes, cancel)?;
            catalog.saved = Some(Saved { fetched, offline });
            Ok(catalog)
        };
        if !refresh && let Ok(catalog) = read(false) {
            return Ok(catalog);
        }
        let source = Source::nota(kind);
        let new = source.index(cancel).and_then(|bytes| {
            // Text that is not a list at all comes from something between us and the registry.
            serde_json::from_slice::<serde::de::IgnoredAny>(&bytes)?;
            Ok(bytes)
        });
        let bytes = match new {
            Ok(bytes) => bytes,
            Err(Error::Cancelled) => return Err(Error::Cancelled),
            Err(error) => {
                return read(true).map_err(|_| match cancel.check() {
                    Ok(()) => error,
                    Err(cancelled) => cancelled,
                });
            }
        };
        let catalog = Catalog::from_bytes(source, &bytes, cancel)?;
        // The list is here already, so a full disk does not withhold it.
        let _ = self.save_index(&path, &bytes);
        Ok(catalog)
    }

    /// One file for each registry address, so that another registry never shows this list.
    fn index_path(&self, kind: Kind) -> PathBuf {
        let address = sha256(source::index_url(kind).as_bytes());
        self.root()
            .join(format!("registry-index-{}.json", &address[..16]))
    }

    fn save_index(&self, path: &Path, bytes: &[u8]) -> Result<(), Error> {
        fs::create_dir_all(self.root())?;
        let mut file = tempfile::NamedTempFile::new_in(self.root())?;
        file.write_all(bytes)?;
        file.persist(path).map_err(|error| error.error)?;
        Ok(())
    }
}

#[cfg(test)]
mod tests;
