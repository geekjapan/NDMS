// SPDX-License-Identifier: AGPL-3.0-only
// Saved device conventions follow Nota DeviceLibrary.cs at ea4778c2.
// Copyright (c) 2026 Nota DAW Team and contributors. See AUTHORS and LICENSES/.

use std::ffi::OsStr;
use std::io;
use std::path::{Path, PathBuf};

use ndms_custom::{Kind, ProgramDigest};
use ndms_scripts::{LibraryDirectory, LibraryDirectoryIdentity};
use ndms_session::{Command, DeviceKind, EditPreview, ProjectSession, Stamp, TrackId};

use super::{Device, Review, package};
use package::{DraftFile, Package};

#[derive(Default)]
pub(crate) struct Library {
    path: Option<PathBuf>,
    entries: Vec<Entry>,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub(crate) struct Entry {
    file: String,
    directory: LibraryDirectoryIdentity,
    digest: ProgramDigest,
    pub(crate) name: String,
    pub(crate) kind: Kind,
    pub(crate) description: String,
    source: ProgramDigest,
    samples: Vec<String>,
}

pub(crate) enum Card {
    Save,
    SaveAs(String),
    UseSaved,
}

#[derive(Default)]
pub(crate) struct CardLibrary {
    pub(crate) name: String,
    pub(crate) available: bool,
    pub(crate) matching: Option<Entry>,
    pub(crate) differs: bool,
    pub(crate) can_save: bool,
}

#[derive(Clone)]
pub(crate) struct Drag {
    pub(crate) stamp: Stamp,
    path: PathBuf,
    pub(crate) entry: Entry,
}

impl Drag {
    pub(crate) fn insert(
        self,
        session: &ProjectSession,
        track: TrackId,
    ) -> Result<Command, String> {
        if self.stamp != session.stamp() {
            return Err("The project changed. Drag the saved device again.".into());
        }
        let stage = self.entry.stage();
        let index = destination(session, track, stage)?;
        self.insert_at(track, index)
    }

    pub(crate) fn instrument_command(
        &self,
        session: &ProjectSession,
        track: TrackId,
    ) -> Result<Command, String> {
        if self.stamp != session.stamp() || self.entry.stage() != DeviceKind::Instrument {
            return Err("Select the saved instrument again.".into());
        }
        self.insert_at(track, 0)
    }

    fn insert_at(&self, track: TrackId, index: usize) -> Result<Command, String> {
        let library = Library {
            path: Some(self.path.clone()),
            ..Library::default()
        };
        library.insert(&self.entry, Some(track), index)
    }
}

impl Entry {
    pub(crate) fn key(&self) -> String {
        format!("patch:{}", self.file)
    }

    pub(crate) fn stage(&self) -> DeviceKind {
        match self.kind {
            Kind::Audio => DeviceKind::Audio,
            Kind::Midi => DeviceKind::Midi,
            Kind::Instrument => DeviceKind::Instrument,
        }
    }
}

impl Library {
    pub(crate) fn configure(&mut self, root: Option<&Path>) -> Result<(), String> {
        self.path = root
            .filter(|root| root.is_absolute())
            .map(|root| root.join("scripting/devices/library"));
        self.refresh()
    }

    pub(crate) fn available(&self) -> bool {
        self.path.is_some()
    }

    pub(crate) fn entries(&self) -> &[Entry] {
        &self.entries
    }

    pub(crate) fn drag(&self, entry: &Entry, stamp: Stamp) -> Option<Drag> {
        Some(Drag {
            stamp,
            path: self.path.clone()?,
            entry: entry.clone(),
        })
    }

    fn directory(&self, create: bool) -> Result<Option<LibraryDirectory>, String> {
        let Some(path) = &self.path else {
            return Ok(None);
        };
        match LibraryDirectory::open(path, create) {
            Ok(directory) => Ok(Some(directory)),
            Err(error) if !create && error.kind() == io::ErrorKind::NotFound => Ok(None),
            Err(error) => Err(access(error)),
        }
    }

    pub(crate) fn refresh(&mut self) -> Result<(), String> {
        self.entries.clear();
        if let Some(directory) = self.directory(false)? {
            self.entries = listing(&directory)?;
        }
        Ok(())
    }

    pub(crate) fn card(&self, review: &Review) -> Result<CardLibrary, String> {
        let Ok(description) = &review.validation else {
            return Ok(CardLibrary::default());
        };
        let name = package::name(&review.source)?;
        let found = named(&self.entries, description.kind, &name);
        let can_save = found.is_ok();
        let matching = found.unwrap_or(None).cloned();
        let differs = matching
            .as_ref()
            .is_some_and(|entry| differs(entry, review));
        Ok(CardLibrary {
            name,
            available: self.available(),
            matching,
            differs,
            can_save,
        })
    }

    pub(crate) fn apply_card(
        &mut self,
        session: &ProjectSession,
        stamp: Stamp,
        device: Device,
        review: &Review,
        expected: Option<&Entry>,
        intent: Card,
    ) -> Result<Option<EditPreview>, String> {
        if stamp != session.stamp() || review.target != device.into() || !review.matches(session) {
            return Err("The project device changed. Inspect it again.".into());
        }
        if matches!(intent, Card::UseSaved) {
            let entry = expected
                .filter(|entry| differs(entry, review))
                .ok_or("There is no different saved copy to use.")?;
            let draft = self.recheck(entry)?.draft(entry.kind)?;
            let mut commands = vec![Command::SetCustomDeviceSource {
                device: device.id,
                source: draft.source,
            }];
            for (slot, digest) in review.samples.iter().enumerate() {
                if *digest != [0; 32] {
                    commands.push(Command::SetCustomDeviceSample {
                        device: device.id,
                        slot: slot as u8,
                        wav: None,
                    });
                }
            }
            for (slot, wav) in draft.samples {
                commands.push(Command::SetCustomDeviceSample {
                    device: device.id,
                    slot,
                    wav: Some(wav),
                });
            }
            return session
                .preview(stamp, &commands)
                .map(Some)
                .map_err(|e| e.to_string());
        }
        let directory = self
            .directory(true)?
            .ok_or("No local device library is configured.")?;
        let _lock = directory.update_lock().map_err(access)?;
        let kind = review.validation.as_ref().map_err(Clone::clone)?.kind;
        let current = listing(&directory)?;
        let (source, preview) = match &intent {
            Card::Save => (review.source.clone(), None),
            Card::SaveAs(name) => {
                let name = free_name(&current, kind, name)?;
                let source = rename_source(&review.source, &name)?;
                let preview = session
                    .preview(
                        stamp,
                        &[Command::SetCustomDeviceSource {
                            device: device.id,
                            source: source.clone(),
                        }],
                    )
                    .map_err(|e| e.to_string())?;
                (source, Some(preview))
            }
            Card::UseSaved => unreachable!(),
        };
        let mut package = package::from_project(session.document(), review, &source)?;
        let replacing = if matches!(intent, Card::Save) {
            let found = named(&current, kind, &package.name)?;
            if found != expected {
                return Err(changed());
            }
            found
        } else {
            None
        };
        if let Some(entry) = replacing {
            let previous = recheck(&directory, entry)?;
            package.id = previous.id;
            package.author = previous.author;
            package.version = previous.version;
            package.description = previous.description;
        }
        let file = replacing.map_or_else(|| filename(&package.id), |entry| entry.file.clone());
        let text = package::serialize(&package)?;
        let staged = directory.stage(&text).map_err(access)?;
        if let Some(entry) = replacing {
            recheck(&directory, entry)?;
            staged.replace(&file).map_err(access)?;
        } else {
            staged.publish_new(&file).map_err(access)?;
        }
        self.record(&directory, file, &text, &package)?;
        Ok(preview)
    }

    pub(crate) fn import(&mut self, path: &Path) -> Result<(), String> {
        if !path.is_absolute() || !package::has_extension(path) {
            return Err("Select a local .notadevice file.".into());
        }
        let mut package = package::load(path)?;
        let expected = package.kind()?;
        let program = ndms_session::device_patch::compile(&package.source, &[])
            .map_err(|error| error.to_string())?;
        let program = ndms_custom::inspect_bytes(&program).map_err(|error| error.to_string())?;
        if program.kind != expected {
            return Err("The device file kind does not match its source.".into());
        }
        ndms_session::device_patch::faceplate::validate(&package.source, &program.parameters)
            .map_err(|error| error.to_string())?;
        // Parsing the draft verifies embedded samples before keeping the package.
        package.draft(expected)?;
        let directory = self
            .directory(true)?
            .ok_or("No local device library is configured.")?;
        let _lock = directory.update_lock().map_err(access)?;
        package.id.make_ascii_lowercase();
        let mut file = filename(&package.id);
        if directory.exists(&file).map_err(access)? {
            package.id = ndms_scripts::new_script_id();
            file = filename(&package.id);
        }
        let text = package::serialize(&package)?;
        directory
            .stage(&text)
            .map_err(access)?
            .publish_new(&file)
            .map_err(access)?;
        self.record(&directory, file, &text, &package)
    }

    pub(crate) fn export(&self, path: &Path, entry: &Entry) -> Result<(), String> {
        package::export(path, &self.recheck(entry)?)
    }

    pub(crate) fn activate(
        &self,
        session: &ProjectSession,
        target: Option<TrackId>,
        entry: &Entry,
    ) -> Result<Command, String> {
        let track = target
            .ok_or_else(|| "Select a track to add an effect.".to_owned())
            .and_then(|track| {
                destination(session, track, entry.stage()).map(|index| (track, index))
            });
        match track {
            Ok((track, index)) => self.insert(entry, Some(track), index),
            Err(_) if entry.kind == Kind::Instrument => self.insert(entry, None, 0),
            Err(error) => Err(error),
        }
    }

    fn insert(
        &self,
        entry: &Entry,
        track: Option<TrackId>,
        index: usize,
    ) -> Result<Command, String> {
        let DraftFile { source, samples } = self.recheck(entry)?.draft(entry.kind)?;
        Ok(Command::InsertCustomDevice {
            track,
            kind: entry.stage(),
            index,
            source,
            samples,
        })
    }

    fn recheck(&self, entry: &Entry) -> Result<Package, String> {
        recheck(&self.directory(false)?.ok_or_else(changed)?, entry)
    }

    fn record(
        &mut self,
        directory: &LibraryDirectory,
        file: String,
        text: &str,
        package: &Package,
    ) -> Result<(), String> {
        self.entries
            .retain(|entry| entry.directory == directory.identity() && entry.file != file);
        self.entries.push(summary(directory, file, text, package)?);
        sort(&mut self.entries);
        Ok(())
    }
}

fn listing(directory: &LibraryDirectory) -> Result<Vec<Entry>, String> {
    const MAX_FILES: usize = 512;
    const MAX_BYTES: usize = 128 * 1024 * 1024;
    let mut entries = Vec::new();
    let mut bytes = 0;
    let mut files = 0;
    for file in directory.names().map_err(access)? {
        let file = file.map_err(access)?;
        let Some(file) = file
            .to_str()
            .filter(|file| id_from_filename(file).is_some())
        else {
            continue;
        };
        files += 1;
        if files > MAX_FILES {
            return Err("The device library has more than 512 files.".into());
        }
        let Ok(text) = directory.read(OsStr::new(file), package::PACKAGE_LIMIT) else {
            continue;
        };
        bytes += text.len();
        if bytes > MAX_BYTES {
            return Err("The device library exceeds the 128 MiB scan limit.".into());
        }
        if let Ok(package) = Package::parse(&text)
            && let Ok(entry) = summary(directory, file.into(), &text, &package)
        {
            entries.push(entry);
        }
    }
    directory.check_current().map_err(access)?;
    sort(&mut entries);
    Ok(entries)
}

fn sort(entries: &mut [Entry]) {
    entries.sort_by_cached_key(|entry| (entry.name.to_lowercase(), entry.file.clone()));
}

fn summary(
    directory: &LibraryDirectory,
    file: String,
    text: &str,
    package: &Package,
) -> Result<Entry, String> {
    if !id_from_filename(&file).is_some_and(|id| id.eq_ignore_ascii_case(&package.id)) {
        return Err("The device library file ID does not match its filename.".into());
    }
    if package.samples.len() > 8
        || package.samples.iter().any(|fingerprint| {
            !fingerprint.is_empty()
                && (fingerprint.len() != 64
                    || !fingerprint.bytes().all(|byte| byte.is_ascii_hexdigit()))
        })
    {
        return Err("Invalid device library sample slots.".into());
    }
    Ok(Entry {
        file,
        directory: directory.identity(),
        digest: ProgramDigest::of(text.as_bytes()),
        source: ProgramDigest::of(package.source.as_bytes()),
        samples: package.samples.clone(),
        name: package.name.clone(),
        description: package.description.chars().take(512).collect(),
        kind: package.kind()?,
    })
}

fn recheck(directory: &LibraryDirectory, entry: &Entry) -> Result<Package, String> {
    if directory.identity() != entry.directory {
        return Err(changed());
    }
    let text = directory
        .read(OsStr::new(&entry.file), package::PACKAGE_LIMIT)
        .map_err(|_| changed())?;
    directory.check_current().map_err(access)?;
    if ProgramDigest::of(text.as_bytes()) != entry.digest {
        return Err(changed());
    }
    Package::parse(&text)
}

fn changed() -> String {
    "The saved device changed. Refresh the device library, then inspect the project device again."
        .into()
}

fn access(error: io::Error) -> String {
    format!("Could not access the custom device library ({error}).")
}

fn filename(id: &str) -> String {
    format!("{id}.notadevice")
}

fn id_from_filename(file: &str) -> Option<&str> {
    let (id, ext) = file.rsplit_once('.')?;
    (ext.eq_ignore_ascii_case("notadevice") && package::valid_id(id)).then_some(id)
}

fn named<'a>(entries: &'a [Entry], kind: Kind, name: &str) -> Result<Option<&'a Entry>, String> {
    let name = name.to_lowercase();
    let mut matches = entries
        .iter()
        .filter(|entry| entry.kind == kind && entry.name.to_lowercase() == name);
    let first = matches.next();
    if matches.next().is_some() {
        return Err(
            "More than one saved device has this name. Use Save as to choose a distinct name."
                .into(),
        );
    }
    Ok(first)
}

fn free_name(entries: &[Entry], kind: Kind, requested: &str) -> Result<String, String> {
    let requested = package::clean_name(requested);
    if requested.is_empty() {
        return Err("Enter a device name.".into());
    }
    if matches!(named(entries, kind, &requested), Ok(None)) {
        return Ok(requested);
    }
    for n in 2..=entries.len() + 2 {
        let suffix = format!(" {n}");
        let mut remaining = 64 - suffix.len();
        let prefix: String = requested
            .chars()
            .take_while(|ch| {
                let Some(left) = remaining.checked_sub(ch.len_utf16()) else {
                    return false;
                };
                remaining = left;
                true
            })
            .collect();
        let name = format!("{}{suffix}", prefix.trim_end());
        if matches!(named(entries, kind, &name), Ok(None)) {
            return Ok(name);
        }
    }
    Err("Could not find an unused device name.".into())
}

fn differs(entry: &Entry, review: &Review) -> bool {
    entry.source != ProgramDigest::of(review.source.as_bytes())
        || review.samples.iter().enumerate().any(|(slot, digest)| {
            let saved = entry.samples.get(slot).map_or("", String::as_str);
            if *digest == [0; 32] {
                !saved.is_empty()
            } else {
                ProgramDigest::from_bytes(*digest).to_string() != saved
            }
        })
}

fn rename_source(source: &str, name: &str) -> Result<String, String> {
    if ndms_session::device_patch::DevicePatch::looks_like(source) {
        let mut patch: serde_json::Value =
            serde_json::from_str(source).map_err(|e| e.to_string())?;
        patch["meta"]["name"] = name.into();
        serde_json::to_string_pretty(&patch).map_err(|e| e.to_string())
    } else {
        ndms_custom::compiler::rename_device(source, name).map_err(|e| e.to_string())
    }
}

fn destination(
    session: &ProjectSession,
    track: TrackId,
    stage: DeviceKind,
) -> Result<usize, String> {
    let index = session
        .track_index(track)
        .ok_or("The selected track no longer exists.")?;
    let node = &session.document().manifest()["tracks"][index];
    if !node["frozenState"].is_null() && node["frozenState"] != "" {
        return Err("Select an unfrozen track.".into());
    }
    if stage != DeviceKind::Audio && node["type"] != 1 {
        return Err("Select an instrument track.".into());
    }
    if stage == DeviceKind::Instrument {
        if !crate::devices_editor::can_insert_custom_instrument(session, track, index) {
            return Err("Select a track with an empty instrument slot.".into());
        }
        return Ok(0);
    }
    Ok(crate::devices_editor::stage_values(node, stage).len())
}
