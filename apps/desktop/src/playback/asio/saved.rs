// SPDX-License-Identifier: AGPL-3.0-only

//! Limits that keep a broken driver from ending every launch or reopening without end.

use std::{
    fs::{File, OpenOptions, TryLockError},
    io::{self, Read, Seek, Write},
    path::{Path, PathBuf},
    time::{Duration, Instant},
};

use ndms_io::IoError;

use super::start_error;

/// Records which driver is starting. A driver runs inside this process and can end it.
/// The record is emptied once audio runs or the start fails, so text survives only an interruption.
#[derive(Default)]
pub(in crate::playback) struct StartGuard {
    path: Option<PathBuf>,
    starting: Option<File>,
}

impl StartGuard {
    pub(super) fn new(state_root: &Path) -> Self {
        Self {
            path: Some(state_root.join("asio-start")),
            starting: None,
        }
    }

    /// Start a driver the user just chose.
    pub(super) fn begin(&mut self, id: &str) -> io::Result<()> {
        self.record(id, |_| Ok(()))
    }

    /// Start the saved driver, unless its last start ended the process.
    pub(super) fn resume(&mut self, id: &str) -> Result<(), IoError> {
        self.record(id, |interrupted| {
            if interrupted == id {
                Err(io::Error::other(
                    "NDMS stopped while starting it. Connect it again in Audio and MIDI devices",
                ))
            } else {
                Ok(())
            }
        })
        .map_err(|error| start_error(error.to_string()))
    }

    fn record(&mut self, id: &str, check: impl FnOnce(&str) -> io::Result<()>) -> io::Result<()> {
        self.finish();
        let Some(path) = &self.path else {
            return Ok(());
        };
        let mut file = OpenOptions::new()
            .read(true)
            .write(true)
            .create(true)
            .truncate(false)
            .open(path)?;
        file.try_lock().map_err(|error| match error {
            TryLockError::WouldBlock => {
                io::Error::other("Another NDMS window is starting an ASIO driver")
            }
            TryLockError::Error(error) => error,
        })?;
        let mut interrupted = Vec::new();
        (&file).take(1024).read_to_end(&mut interrupted)?;
        let recorded = check(&String::from_utf8_lossy(&interrupted)).and_then(|()| {
            file.set_len(0)?;
            file.rewind()?;
            file.write_all(id.as_bytes())?;
            file.sync_data()
        });
        if recorded.is_err() {
            // A worker started meanwhile can hold a copy of the handle, so release the lock itself.
            let _ = file.unlock();
            return recorded;
        }
        self.starting = Some(file);
        Ok(())
    }

    pub(super) fn starting(&self) -> bool {
        self.starting.is_some()
    }

    pub(super) fn finish(&mut self) {
        if let Some(file) = self.starting.take() {
            let _ = file.set_len(0);
            let _ = file.unlock();
        }
    }
}

impl Drop for StartGuard {
    fn drop(&mut self) {
        self.finish();
    }
}

/// Bounds the reopenings of a driver that asks for a reset whenever it starts.
#[derive(Default)]
pub(in crate::playback) struct Resets {
    last: Option<Instant>,
    in_a_row: u8,
}

impl Resets {
    const STEADY: Duration = Duration::from_secs(2);
    const LIMIT: u8 = 8;

    pub(super) fn allow(&mut self, now: Instant) -> bool {
        let steady = self
            .last
            .is_none_or(|last| now.saturating_duration_since(last) >= Self::STEADY);
        self.last = Some(now);
        self.in_a_row = if steady {
            1
        } else {
            self.in_a_row.saturating_add(1)
        };
        self.in_a_row <= Self::LIMIT
    }
}
