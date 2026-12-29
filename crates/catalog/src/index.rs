// SPDX-License-Identifier: AGPL-3.0-only

//! The last copy of each public index, as Nota's RegistryClient keeps it (Nota DAW Team and
//! contributors). NDMS asks the network only after a click, so the copy shows until then.

use std::{
    fs,
    io::Write as _,
    path::PathBuf,
    time::{Duration, SystemTime},
};

use crate::{Cancellation, Catalog, Error, Kind, Source, Store, source};

/// A younger copy answers without a request (RegistryClient.cs 20).
const FRESH: Duration = Duration::from_secs(24 * 60 * 60);

impl Store {
    /// The kept copy of a public index, whatever its age.
    pub fn saved_index(&self, kind: Kind, cancel: &Cancellation) -> Option<Catalog> {
        let mut file = source::regular_file(&self.index_path(kind)).ok()?;
        let saved = file.metadata().and_then(|info| info.modified()).ok()?;
        let bytes = source::read(&mut file, cancel).ok()?;
        let mut catalog = Catalog::from_bytes(Source::nota(kind), &bytes, cancel).ok()?;
        catalog.saved = Some(saved);
        Some(catalog)
    }

    /// A public index from a copy of today or from the network. An unreachable registry falls
    /// back to the copy.
    pub fn public_index(
        &self,
        kind: Kind,
        refresh: bool,
        cancel: &Cancellation,
    ) -> Result<Catalog, Error> {
        cancel.check()?;
        if !refresh
            && let Some(copy) = self.saved_index(kind, cancel)
            && (copy.saved_at().and_then(|saved| saved.elapsed().ok()))
                .is_some_and(|age| age < FRESH)
        {
            return Ok(copy);
        }
        let origin = Source::nota(kind);
        let fetched = origin
            .reader(cancel)
            .and_then(|mut reader| source::read(&mut *reader, cancel))
            .and_then(|bytes| Ok((Catalog::from_bytes(origin, &bytes, cancel)?, bytes)));
        match fetched {
            Ok((catalog, bytes)) => {
                // The list is here already. A copy that cannot be written is only missed later.
                let _ = self.keep_index(kind, &bytes);
                Ok(catalog)
            }
            Err(Error::Cancelled) => Err(Error::Cancelled),
            Err(error) => self.saved_index(kind, cancel).ok_or(error),
        }
    }

    fn index_path(&self, kind: Kind) -> PathBuf {
        self.root.join(match kind {
            Kind::Plugin => "index-plugin.json",
            Kind::SamplePack => "index-sample-pack.json",
            Kind::Theme => "index-theme.json",
            Kind::Skill => "index-skill.json",
        })
    }

    fn keep_index(&self, kind: Kind, bytes: &[u8]) -> Result<(), Error> {
        fs::create_dir_all(&self.root)?;
        let mut copy = tempfile::NamedTempFile::new_in(&self.root)?;
        copy.write_all(bytes)?;
        copy.persist(self.index_path(kind))
            .map_err(|error| error.error)?;
        Ok(())
    }
}

impl Catalog {
    /// When this list was fetched. A list that has just arrived has no such time.
    pub fn saved_at(&self) -> Option<SystemTime> {
        self.saved
    }
}
