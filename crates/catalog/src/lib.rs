// SPDX-License-Identifier: AGPL-3.0-only
// Catalog formats based on Nota DAW Team and contributors' schema-1 registries.

mod catalog;
mod payload;
mod source;
mod store;

use std::{
    io,
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
};

pub use catalog::{Catalog, Key, Kind, Package};
pub use source::Source;
pub use store::{Installed, Plan, Progress, Store};

#[derive(Debug, thiserror::Error)]
pub enum Error {
    #[error("{0}")]
    Invalid(&'static str),
    #[error("Catalog operation cancelled")]
    Cancelled,
    #[error("Catalog store is busy")]
    Busy,
    #[error("Installed packages changed. Review the selection again.")]
    Changed,
    #[error("Type {0} to confirm")]
    Confirmation(&'static str),
    #[error("The selected package cannot be acquired from this catalog")]
    Unavailable,
    #[error("Could not read catalog source: {0}")]
    Source(ureq::Error),
    #[error("Invalid catalog or package metadata: {0}")]
    Json(#[from] serde_json::Error),
    #[error("Invalid ZIP archive: {0}")]
    Zip(#[from] zip::result::ZipError),
    #[error(transparent)]
    Io(#[from] io::Error),
}

#[derive(Clone, Default)]
pub struct Cancellation(Arc<AtomicBool>);

impl Cancellation {
    pub fn cancel(&self) {
        self.0.store(true, Ordering::Relaxed);
    }

    pub fn check(&self) -> Result<(), Error> {
        if self.0.load(Ordering::Relaxed) {
            return Err(Error::Cancelled);
        }
        Ok(())
    }
}
