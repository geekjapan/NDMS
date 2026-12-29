// SPDX-License-Identifier: AGPL-3.0-only

//! The driver the user chose, and the record that keeps a broken one from ending every launch.

use std::{
    fs::{File, OpenOptions, TryLockError},
    io::{self, Read, Seek, Write},
    path::{Path, PathBuf},
    time::{Duration, Instant},
};

use ndms_io::{AsioDriver, ChannelPair, IoError, OutputSettings};
use serde::{Deserialize, Serialize};

use super::{Selection, start_error};

const OUTPUT_KEY: &str = "audio_output_device";

/// The output the user last asked for. A fallback to another device does not change it.
#[derive(Clone, Default, Debug, Deserialize, Serialize, PartialEq, Eq)]
#[serde(default)]
pub(in crate::playback) struct Preference {
    pub(in crate::playback) asio: Option<Driver>,
}

#[derive(Clone, Debug, Deserialize, Serialize, PartialEq, Eq)]
pub(in crate::playback) struct Driver {
    pub(in crate::playback) id: String,
    /// Registration name. It finds the driver after an update changes its class ID.
    #[serde(default)]
    pub(in crate::playback) name: String,
    pub(in crate::playback) input_pair: u16,
    pub(in crate::playback) output_pair: u16,
}

impl Preference {
    pub(in crate::playback) fn load(storage: Option<&dyn eframe::Storage>) -> Self {
        let mut saved: Self = storage
            .and_then(|storage| eframe::get_value(storage, OUTPUT_KEY))
            .unwrap_or_default();
        saved.asio = saved.asio.filter(|driver| !driver.id.is_empty());
        if let Some(driver) = &mut saved.asio {
            driver.input_pair = driver.input_pair.min(1023);
            driver.output_pair = driver.output_pair.min(1023);
        }
        saved
    }

    pub(in crate::playback) fn save(&self, storage: &mut dyn eframe::Storage) {
        eframe::set_value(storage, OUTPUT_KEY, self);
    }
}

impl From<&Selection> for Driver {
    fn from(selection: &Selection) -> Self {
        Self {
            id: selection.driver.id.clone(),
            name: selection.driver.key.clone(),
            input_pair: selection.input_pair,
            output_pair: selection.output_pair,
        }
    }
}

impl Driver {
    pub(in crate::playback) fn device_id(&self) -> String {
        format!("asio:{}", self.id)
    }

    pub(super) fn label(&self) -> &str {
        if self.name.is_empty() {
            &self.id
        } else {
            &self.name
        }
    }

    pub(super) fn select(&self, driver: AsioDriver) -> Selection {
        Selection {
            driver,
            input_pair: self.input_pair,
            output_pair: self.output_pair,
        }
    }

    pub(in crate::playback) fn settings(&self) -> OutputSettings {
        OutputSettings {
            device_id: Some(self.device_id()),
            pair: ChannelPair {
                left: self.output_pair,
                right: self.output_pair + 1,
            },
            ..Default::default()
        }
    }
}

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
