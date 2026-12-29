// SPDX-License-Identifier: AGPL-3.0-only

//! Standalone preset files. The settings record retains the recovery data and
//! original ordering even if the system trash is unavailable or later emptied.

use std::{
    collections::BTreeSet,
    io,
    path::{Path, PathBuf},
};

use ndms_scripts::{LibraryDirectory, LibraryFileIdentity};

use super::{Family, Preferences, Preset, document};

const ACTIVE: &str = "presets";
const TRASH: &str = "preset-trash";
/// Nota files name their samples here. Trashed presets keep using them.
const SAMPLES: &str = "preset-samples";
const NOTA: &str = ".notapreset";
const RECORD: &str = ".json";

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
    let stage = dir.stage(&preset.contents(root, file)?)?;
    let identity = stage.file_identity()?;
    stage.publish_new(file)?;
    Ok(identity)
}

fn folder(root: &Path, trashed: bool) -> io::Result<LibraryDirectory> {
    let folder = root.join(if trashed { TRASH } else { ACTIVE });
    Ok(LibraryDirectory::open(&folder, true)?.with_display_names())
}

/// The file name that Nota gives a preset, without the extension (PresetService.cs:264 and
/// 963-967). Nota keeps one file for each such name.
pub(super) fn stem(name: &str) -> String {
    let invalid = |ch: char| {
        matches!(ch, '\0' | '/')
            || cfg!(windows)
                && (ch < ' ' || matches!(ch, '"' | '<' | '>' | '|' | ':' | '*' | '?' | '\\'))
    };
    if name.trim().is_empty() {
        return "Preset".into();
    }
    let stem: String = name
        .chars()
        .map(|ch| if invalid(ch) { '_' } else { ch })
        .collect();
    stem.trim().to_owned()
}

/// Whether both presets have one file in Nota's folder.
pub(super) fn same_name(left: &str, right: &str) -> bool {
    folded(&stem(left)) == folded(&stem(right))
}

/// macOS and Windows keep one file for names that differ only in case.
fn folded(name: &str) -> String {
    if cfg!(any(windows, target_os = "macos")) {
        name.to_lowercase()
    } else {
        name.to_owned()
    }
}

/// The names in use. A file that no preset owns belongs to the user.
struct Names {
    taken: BTreeSet<String>,
    folders: [LibraryDirectory; 2],
}

impl Names {
    fn new(root: &Path, preferences: &Preferences) -> io::Result<Self> {
        let entries = preferences.presets.iter().chain(&preferences.preset_trash);
        Ok(Self {
            taken: entries
                .filter_map(|preset| Some(preset.file_name().ok()?.to_lowercase()))
                .collect(),
            folders: [folder(root, false)?, folder(root, true)?],
        })
    }

    /// Nota's file name, or the first numbered one that is free.
    fn free(&mut self, preset: &Preset, extension: &str) -> io::Result<String> {
        const LONGEST: usize = 255;
        let full = stem(&preset.name);
        for copy in 1.. {
            let end = if copy == 1 {
                format!(".{extension}")
            } else {
                format!(" ({copy}).{extension}")
            };
            let start = &full[..full.floor_char_boundary(LONGEST - end.len())];
            let name = format!("{}{end}", start.trim_end());
            if self.taken.contains(&name.to_lowercase())
                || self.folders[0].exists(&name)?
                || self.folders[1].exists(&name)?
            {
                continue;
            }
            self.taken.insert(name.to_lowercase());
            return Ok(name);
        }
        unreachable!("the folders are finite")
    }
}

/// Assign deterministic numbers to older settings in memory. Do not touch the
/// filesystem on load. New saves publish each new file under the settings lock.
pub(in crate::browser) fn number_presets(
    preferences: &Preferences,
    root: Option<&Path>,
) -> io::Result<()> {
    let entries = || preferences.presets.iter().chain(&preferences.preset_trash);
    let mut next = entries().map(|p| p.file_id.get()).max().unwrap_or(0);
    let mut used = BTreeSet::new();
    let mut files = BTreeSet::new();
    let mut unnumbered = Vec::new();
    for preset in entries() {
        // The settings can hold a copied or edited name. The number then names the file.
        let mut file = preset.file.borrow_mut();
        if file.as_ref().is_some_and(|name| {
            !(name.ends_with(NOTA) || name.ends_with(RECORD)) || !files.insert(name.to_lowercase())
        }) {
            *file = None;
        }
        let id = preset.file_id.get();
        if id == 0 || !used.insert(id) {
            *file = None;
            preset.file_id.set(0);
            unnumbered.push(preset);
        }
    }
    let mut names = None;
    for preset in unnumbered {
        next = next
            .checked_add(1)
            .ok_or_else(|| io::Error::other("Preset numbering is exhausted."))?;
        if let Some(root) = root {
            let names = match &mut names {
                Some(names) => names,
                None => names.insert(Names::new(root, preferences)?),
            };
            // A preset that Nota could not open keeps every detail in the NDMS format.
            let nota = matches!(preset.document(&sample_folder(root)?), Ok(Some(_)));
            let extension = if nota { document::EXTENSION } else { "json" };
            let name = names.free(preset, extension)?;
            let folder = &names.folders[usize::from(preset.trash_position.is_some())];
            publish(root, folder, &name, preset)?;
            preset.file.replace(Some(name));
        }
        preset.file_id.set(next);
    }
    Ok(())
}

/// Another file name for `preset` if it has the one that a new preset called `name` gets.
pub(super) fn set_aside(
    root: &Path,
    preferences: &Preferences,
    preset: &Preset,
    name: &str,
) -> io::Result<Option<String>> {
    let file = preset.file_name()?;
    let (stem, extension) = match file.strip_suffix(NOTA) {
        Some(stem) => (stem, document::EXTENSION),
        None => (file.strip_suffix(RECORD).unwrap_or(&file), "json"),
    };
    if !same_name(stem, name) {
        return Ok(None);
    }
    let mut names = Names::new(root, preferences)?;
    names.free(preset, extension).map(Some)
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
    pub(super) fn file_name(&self) -> io::Result<String> {
        let id = self.file_id.get();
        if id == 0 {
            return Err(io::Error::other(
                "Save the preset before showing its location.",
            ));
        }
        if let Some(name) = &*self.file.borrow() {
            return Ok(name.clone());
        }
        // Presets from before files had the preset's name.
        let nota = self.effect_state.is_some()
            || self.mosaic.is_some()
            || self.custom.is_some()
            || (self.family == Family::Instrument && matches!(self.kind, 12 | 17));
        let extension = if nota { NOTA } else { RECORD };
        Ok(format!("Preset-{id:08}{extension}"))
    }

    fn contents(&self, root: &Path, file: &str) -> io::Result<String> {
        if file.ends_with(NOTA) {
            let document = self.document(&sample_folder(root)?)?;
            let document =
                document.ok_or_else(|| io::Error::other("The saved preset is damaged."))?;
            return Ok(serde_json::to_string_pretty(&document)?);
        }
        let mut record = self.clone();
        record.file = Default::default();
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
    let expected = preset.contents(root, file)?;
    dir.check_current()?;
    if create_missing && !dir.exists(file)? {
        return publish(root, dir, file, preset);
    }
    let (actual, identity) = dir
        // The folder of the samples can have another length.
        .read_with_identity(
            file.as_ref(),
            expected.len().saturating_mul(2).saturating_add(4096),
        )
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
    let new_name = after.file_name()?;
    let identity = checked_file(root, &source, &name, before, true)?;
    source.move_checked_as(name.as_ref(), identity, &destination, new_name.as_ref())?;
    if before.name != after.name {
        let update = || {
            destination
                .stage(&after.contents(root, &new_name)?)?
                .replace_checked(&new_name, identity)
        };
        if let Err(error) = update() {
            destination.move_checked_as(new_name.as_ref(), identity, &source, name.as_ref())?;
            return Err(error);
        }
    }
    Ok(())
}
