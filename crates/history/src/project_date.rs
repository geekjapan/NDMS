// SPDX-License-Identifier: AGPL-3.0-only

use std::path::Path;
use std::time::{SystemTime, UNIX_EPOCH};

/// The bundle's last save time in the local timezone, falling back to its directory time.
pub fn project_modified_date(bundle: &Path) -> Option<String> {
    let folder = bundle.metadata().ok()?;
    if !folder.is_dir() {
        return None;
    }
    let modified = bundle
        .join("project.json")
        .metadata()
        .ok()
        .filter(|manifest| manifest.is_file())
        .and_then(|manifest| manifest.modified().ok())
        .or_else(|| folder.modified().ok())?;
    format_project_modified_date(modified)
}

/// Formats a save time already read from an approved project.
pub fn format_project_modified_date(modified: SystemTime) -> Option<String> {
    let seconds = match modified.duration_since(UNIX_EPOCH) {
        Ok(duration) => i128::from(duration.as_secs()),
        Err(error) => {
            let duration = error.duration();
            -i128::from(duration.as_secs()) - i128::from(duration.subsec_nanos() != 0)
        }
    };
    let local = chrono::DateTime::from_timestamp(seconds.try_into().ok()?, 0)?
        .with_timezone(&chrono::Local);
    let date = local.naive_utc().checked_add_offset(*local.offset())?;
    Some(date.format("%m/%d/%Y %H:%M").to_string())
}
