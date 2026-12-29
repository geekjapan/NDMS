// SPDX-License-Identifier: AGPL-3.0-only

use std::fs::OpenOptions;
use std::path::Path;

use ndms_recording::{Recording, RecordingError, recover};

/// Only for these tests' private journals, after dropping the sole recorder.
/// Wait for the detached writer's final sync and unlock before the one recovery attempt.
pub fn recover_after_drop(directory: &Path) -> Result<Recording, RecordingError> {
    let lock = OpenOptions::new()
        .read(true)
        .write(true)
        .open(directory.join("lock"))
        .unwrap();
    lock.lock().unwrap();
    lock.unlock().unwrap();
    recover(directory)
}
