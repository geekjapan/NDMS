// SPDX-License-Identifier: AGPL-3.0-only

//! Standalone preset files. The settings record retains the recovery data and
//! original ordering even if the system trash is unavailable or later emptied.

use std::{
    collections::BTreeSet,
    io,
    path::{Path, PathBuf},
};

use ndms_scripts::{LibraryDirectory, LibraryFileIdentity};

use super::{Preferences, Preset, document};

const ACTIVE: &str = "presets";
const TRASH: &str = "preset-trash";
/// Mosaic files name their samples here. Trashed presets keep using them.
const SAMPLES: &str = "preset-samples";

fn sample_folder(root: &Path) -> io::Result<PathBuf> {
    Ok(std::path::absolute(root)?.join(SAMPLES))
}

fn publish(
    root: &Path,
    dir: &LibraryDirectory,
    file: &str,
    preset: &Preset,
) -> io::Result<LibraryFileIdentity> {
    preset.store_samples(&sample_folder(root)?)?;
    let stage = dir.stage(&preset.contents(root)?)?;
    let identity = stage.file_identity()?;
    stage.publish_new(file)?;
    Ok(identity)
}

fn folder(root: &Path, trashed: bool) -> io::Result<LibraryDirectory> {
    LibraryDirectory::open(&root.join(if trashed { TRASH } else { ACTIVE }), true)
}

/// Assign deterministic numbers to older settings in memory. Do not touch the
/// filesystem on load. New saves publish each new file under the settings lock.
pub(in crate::browser) fn number_presets(
    preferences: &Preferences,
    root: Option<&Path>,
) -> io::Result<()> {
    let entries = preferences.presets.iter().chain(&preferences.preset_trash);
    let mut next = entries.clone().map(|p| p.file_id.get()).max().unwrap_or(0);
    let mut used = BTreeSet::new();
    for preset in entries {
        let id = preset.file_id.get();
        if id > 0 && used.insert(id) {
            continue;
        }
        let dir = root
            .map(|root| folder(root, preset.trash_position.is_some()))
            .transpose()?;
        loop {
            next = next
                .checked_add(1)
                .ok_or_else(|| io::Error::other("Preset numbering is exhausted."))?;
            let (Some(root), Some(dir)) = (root, &dir) else {
                break;
            };
            let file = file_name(next, preset);
            // A file left over after a settings rollback belongs to the user.
            if dir.exists(&file)? {
                continue;
            }
            publish(root, dir, &file, preset)?;
            break;
        }
        preset.file_id.set(next);
        used.insert(next);
    }
    Ok(())
}

fn file_name(id: u64, preset: &Preset) -> String {
    let extension = if preset.uses_document() {
        document::EXTENSION
    } else {
        "json"
    };
    format!("Preset-{id:08}.{extension}")
}

pub(super) fn active_folder(root: &Path, entries: &[Preset]) -> io::Result<std::path::PathBuf> {
    let dir = folder(root, false)?;
    for preset in entries {
        let name = preset.file_name()?;
        if !dir.exists(&name)? {
            publish(root, &dir, &name, preset)?;
        }
    }
    dir.check_current()?;
    Ok(dir.path().to_owned())
}

impl Preset {
    fn file_name(&self) -> io::Result<String> {
        let id = self.file_id.get();
        if id == 0 {
            return Err(io::Error::other(
                "Save the preset before showing its location.",
            ));
        }
        Ok(file_name(id, self))
    }

    fn contents(&self, root: &Path) -> io::Result<String> {
        if self.uses_document() {
            let document = self.document(&sample_folder(root)?)?;
            return Ok(serde_json::to_string_pretty(&document)?);
        }
        let mut record = self.clone();
        record.file_id.set(0);
        record.trash_position = None;
        Ok(serde_json::to_string_pretty(&record)?)
    }

    pub(in crate::browser) fn checked_preset_file(
        &self,
        settings: &Path,
        trashed: bool,
    ) -> io::Result<(LibraryDirectory, String, LibraryFileIdentity)> {
        let root = settings.parent().ok_or(io::ErrorKind::InvalidInput)?;
        let directory = folder(root, trashed)?;
        let name = self.file_name()?;
        let identity = checked_file(root, &directory, &name, self, !trashed)?;
        Ok((directory, name, identity))
    }
}

fn checked_file(
    root: &Path,
    dir: &LibraryDirectory,
    file: &str,
    preset: &Preset,
    create_missing: bool,
) -> io::Result<LibraryFileIdentity> {
    let expected = preset.contents(root)?;
    dir.check_current()?;
    if create_missing && !dir.exists(file)? {
        return publish(root, dir, file, preset);
    }
    let (actual, identity) = dir
        .read_with_identity(file.as_ref(), expected.len().saturating_add(4096))
        .map_err(io::Error::other)?;
    // Some floating point values shorten by one digit on JSON round-trip.
    if actual != expected && document::comparable(&actual)? != document::comparable(&expected)? {
        return Err(io::Error::other(format!(
            "{} changed on disk. The preset was left in place.",
            dir.path().join(file).display()
        )));
    }
    Ok(identity)
}

/// Move the existing file, retaining its identity on the trip to OS trash.
/// Only a name collision on restore requires replacing the verified contents.
pub(in crate::browser) fn transfer(
    root: &Path,
    before: &Preset,
    after: &Preset,
    restore: bool,
) -> io::Result<()> {
    let source = folder(root, restore)?;
    let destination = folder(root, !restore)?;
    let name = before.file_name()?;
    let identity = checked_file(root, &source, &name, before, true)?;
    source.move_checked_to(name.as_ref(), identity, &destination)?;
    if before.name != after.name {
        let update = || {
            destination
                .stage(&after.contents(root)?)?
                .replace_checked(&name, identity)
        };
        if let Err(error) = update() {
            destination.move_checked_to(name.as_ref(), identity, &source)?;
            return Err(error);
        }
    }
    Ok(())
}
