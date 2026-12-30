// SPDX-License-Identifier: AGPL-3.0-only
// Catalog formats based on Nota DAW Team and contributors' schema-1 registries.

mod catalog;
mod payload;
mod saved;
mod source;
mod store;
pub use store::space::{free_space, readable_size};

use std::{
    io,
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
};

pub use catalog::{Catalog, Key, Kind, Package};
pub use payload::plugin::Skipped;
pub use saved::Saved;
pub use source::{Source, sha256};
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
    #[error(
        "{name} needs {} of free space in your Samples folder, which has {}.",
        readable_size(*.needed),
        readable_size(*.free)
    )]
    Space {
        name: String,
        needed: u64,
        free: u64,
    },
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
pub struct Cancellation {
    requested: Arc<AtomicBool>,
    guard: Option<Arc<dyn Fn() -> bool + Send + Sync>>,
}

impl Cancellation {
    /// Treat a false host predicate as cancellation at every operation checkpoint.
    pub fn with_guard(guard: impl Fn() -> bool + Send + Sync + 'static) -> Self {
        Self {
            requested: Arc::default(),
            guard: Some(Arc::new(guard)),
        }
    }

    pub fn cancel(&self) {
        self.requested.store(true, Ordering::Relaxed);
    }

    pub fn check(&self) -> Result<(), Error> {
        if self.requested.load(Ordering::Relaxed)
            || self.guard.as_ref().is_some_and(|guard| !guard())
        {
            return Err(Error::Cancelled);
        }
        Ok(())
    }
}
