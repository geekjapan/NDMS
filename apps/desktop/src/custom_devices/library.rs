// SPDX-License-Identifier: AGPL-3.0-only
// Saved device conventions follow Nota DeviceLibrary.cs at ea4778c2.
// Copyright (c) 2026 Nota DAW Team and contributors. See AUTHORS and LICENSES/.

use std::collections::BTreeSet;
use std::ffi::{OsStr, OsString};
use std::io;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use ndms_custom::{Kind, ProgramDigest};
use ndms_scripts::{LibraryDirectory, LibraryDirectoryIdentity, LibraryFileIdentity};
use ndms_session::{Command, DeviceKind, EditPreview, ProjectSession, Stamp, TrackId};

use super::{Device, Review, export::Destination, package};
use package::{DraftFile, Package};

mod samples;
mod trash;
pub(crate) use trash::TrashPage;

#[derive(Default)]
pub(crate) struct Library {
    path: Option<PathBuf>,
    entries: Vec<Entry>,
    recovery: Option<RecoveryPage>,
    #[cfg(test)]
    pub(crate) mock_system_trash: Option<fn(&std::process::Command) -> bool>,
}

pub(crate) struct RecoveryPage {
    pub(crate) next: Option<String>,
    pub(crate) first: bool,
    later: bool,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub(crate) struct Entry {
    pub(crate) file: String,
    directory: LibraryDirectoryIdentity,
    file_identity: LibraryFileIdentity,
    digest: ProgramDigest,
    bytes: usize,
    pub(crate) name: String,
    pub(crate) kind: Kind,
    pub(crate) description: String,
    source: ProgramDigest,
    samples: Vec<String>,
    payload: usize,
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
    pub(crate) copies: Vec<SavedCopy>,
    pub(crate) selected: Option<usize>,
}

pub(crate) struct SavedCopy {
    pub(crate) entry: Arc<Entry>,
    pub(crate) differs: bool,
}

impl CardLibrary {
    pub(crate) fn matching(&self) -> Option<&SavedCopy> {
        self.copies.get(self.selected?)
    }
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
        let path = root
            .filter(|root| root.is_absolute())
            .map(|root| root.join("scripting/devices/library"));
        if self.path != path {
            self.entries.clear();
            self.recovery = None;
            self.path = path;
        }
        self.refresh()
    }

    pub(crate) fn available(&self) -> bool {
        self.path.is_some()
    }

    pub(crate) fn path(&self) -> Option<&Path> {
        self.path.as_deref()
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
        self.read_recovery_page(None, true)?.map_or(Ok(()), Err)
    }

    pub(crate) fn recovery(&self) -> Option<&RecoveryPage> {
        self.recovery.as_ref()
    }

    pub(crate) fn show_recovery_page(&mut self, from: Option<&str>) -> Result<(), String> {
        self.read_recovery_page(from, false).map(|_| ())
    }

    fn read_recovery_page(
        &mut self,
        from: Option<&str>,
        keep_cache: bool,
    ) -> Result<Option<String>, String> {
        let batch = match self.directory(false)? {
            Some(directory) => scan_page(&directory, from)?,
            None => Listing::default(),
        };
        let (next, warning) = match batch.next {
            Some((next, warning)) => (Some(next), Some(warning)),
            None => (None, None),
        };
        let later = from.is_some();
        let was_later = self.recovery.as_ref().is_some_and(|page| page.later);
        let keep = warning.is_some() && keep_cache && !self.entries.is_empty() && !was_later;
        if !keep {
            self.entries = batch.entries;
        }
        self.recovery = (next.is_some() || later).then_some(RecoveryPage {
            next,
            first: later || keep,
            later,
        });
        Ok(warning)
    }

    pub(crate) fn card(&self, review: &Review) -> Result<CardLibrary, String> {
        let Ok(description) = &review.validation else {
            return Ok(CardLibrary::default());
        };
        let name = package::name(&review.source)?;
        let source = ProgramDigest::of(review.source.as_bytes());
        let copies: Vec<_> = named(&self.entries, description.kind, &name)
            .map(|entry| SavedCopy {
                entry: Arc::new(entry.clone()),
                differs: differs(entry, review, source),
            })
            .collect();
        Ok(CardLibrary {
            name,
            available: self.available(),
            selected: (copies.len() == 1).then_some(0),
            copies,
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
                .filter(|entry| differs(entry, review, ProgramDigest::of(review.source.as_bytes())))
                .ok_or("There is no different saved copy to use.")?;
            let draft = self.draft(entry)?;
            let commands = super::source_edit(
                device,
                &draft.source,
                draft.samples.map(Arc::from),
                Some(review),
            );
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
                let name = free_name(&current.entries, kind, name)?;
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
            let mut copies = named(&current.entries, kind, &package.name);
            match expected {
                Some(selected) => Some(copies.find(|copy| *copy == selected).ok_or_else(changed)?),
                None if copies.next().is_some() => return Err(changed()),
                None => None,
            }
        } else {
            None
        };
        if let Some(entry) = replacing {
            package.keep_metadata(recheck_index(&directory, entry)?);
        }
        let file = replacing.map_or_else(|| filename(&package.id), |entry| entry.file.clone());
        let (text, payload) =
            samples::publish(&directory, &current, replacing, &file, &mut package)?;
        self.record(&directory, file, &text, payload, &package)?;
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
        let trash = self.trash_directory(false)?;
        while directory.exists(&file).map_err(access)?
            || trash
                .as_ref()
                .map_or(Ok(false), |trash| trash.exists(&file))
                .map_err(access)?
        {
            package.id = ndms_scripts::new_script_id();
            file = filename(&package.id);
        }
        let current = listing(&directory)?;
        let (text, payload) = samples::publish(&directory, &current, None, &file, &mut package)?;
        self.record(&directory, file, &text, payload, &package)
    }

    pub(crate) fn export_device(
        &self,
        session: &ProjectSession,
        stamp: Stamp,
        device: Device,
        reviewed: Option<&Review>,
        path: &Destination,
    ) -> Result<(), String> {
        if stamp != session.stamp() {
            return Err("The project changed. Open the current device before continuing.".into());
        }
        let review = Review::read(session, device)?;
        if reviewed
            .is_some_and(|old| old.target != device.into() || old.identity != review.identity)
        {
            return Err(
                "The saved inputs changed. Inspect the current device before exporting.".into(),
            );
        }
        let mut package = package::from_project(session.document(), &review, &review.source)?;
        // Only a unique saved copy with identical source can supply attribution.
        // Samples always come from the project, even if its slots have changed.
        let mut copies = named(&self.entries, package.kind()?, &package.name);
        if let Some(entry) = copies.next()
            && copies.next().is_none()
            && entry.source == ProgramDigest::of(package.source.as_bytes())
        {
            let directory = self.directory(false)?.ok_or_else(changed)?;
            let previous = recheck_index(&directory, entry)?;
            if previous.source == package.source {
                package.keep_metadata(previous);
            }
        }
        package::export(path, &package)
    }

    pub(crate) fn export(&self, path: &Destination, entry: &Entry) -> Result<(), String> {
        let package = self.recheck(entry)?;
        package.draft(entry.kind)?;
        package::export(path, &package)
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
        let DraftFile { source, samples } = self.draft(entry)?;
        Ok(Command::InsertCustomDevice {
            track,
            kind: entry.stage(),
            index,
            source,
            samples: samples.unwrap_or_default(),
        })
    }

    fn draft(&self, entry: &Entry) -> Result<DraftFile, String> {
        self.recheck(entry)?.draft(entry.kind)
    }

    fn recheck(&self, entry: &Entry) -> Result<Package, String> {
        let directory = self.directory(false)?.ok_or_else(changed)?;
        recheck(&directory, entry)
    }

    fn record(
        &mut self,
        directory: &LibraryDirectory,
        file: String,
        text: &str,
        payload: usize,
        package: &Package,
    ) -> Result<(), String> {
        let file_identity = directory.file_identity(OsStr::new(&file)).map_err(access)?;
        let entry = summary(directory, file, file_identity, text, payload, package)?;
        self.entries
            .retain(|current| current.directory == entry.directory && current.file != entry.file);
        self.entries.push(entry);
        sort(&mut self.entries);
        Ok(())
    }
}

const MAX_FILES: usize = 512;
const MAX_BYTES: usize = 128 * 1024 * 1024;

#[derive(Default)]
struct Listing {
    entries: Vec<Entry>,
    files: usize,
    bytes: usize,
    payload: usize,
    next: Option<(String, String)>,
}

impl Listing {
    fn check_write(
        &self,
        replacing: Option<&Entry>,
        bytes: usize,
        payload: usize,
    ) -> Result<(), String> {
        let files = self.files + usize::from(replacing.is_none());
        let bytes = self.bytes - replacing.map_or(0, |entry| entry.bytes) + bytes;
        let payload = self.payload - replacing.map_or(0, |entry| entry.payload) + payload;
        check_capacity(files, bytes, payload)
    }
}

fn check_capacity(files: usize, bytes: usize, payload: usize) -> Result<(), String> {
    if files > MAX_FILES {
        return Err("The device library is limited to 512 files.".into());
    }
    if payload > samples::MAX_PAYLOAD {
        return Err(
            "The saved device library is limited to 128 MiB of additional sample audio.".into(),
        );
    }
    if bytes > MAX_BYTES {
        return Err("The device library is limited to 128 MiB of package data.".into());
    }
    Ok(())
}

fn listing(directory: &LibraryDirectory) -> Result<Listing, String> {
    scan(directory, directory.names().map_err(access)?, false)
}

fn scan_page(directory: &LibraryDirectory, from: Option<&str>) -> Result<Listing, String> {
    let mut names = BTreeSet::new();
    for name in directory.names().map_err(access)? {
        let Ok(name) = name.map_err(access)?.into_string() else {
            continue;
        };
        if from.is_none_or(|from| name.as_str() >= from) && id_from_filename(&name).is_some() {
            names.insert(name);
            if names.len() > MAX_FILES + 1 {
                names.pop_last();
            }
        }
    }
    scan(
        directory,
        names.into_iter().map(|name| Ok(name.into())),
        true,
    )
}

fn scan(
    directory: &LibraryDirectory,
    names: impl Iterator<Item = io::Result<OsString>>,
    allow_next: bool,
) -> Result<Listing, String> {
    let mut listing = Listing::default();
    for file in names {
        let file = file.map_err(access)?;
        let Some(file) = file
            .to_str()
            .filter(|file| id_from_filename(file).is_some())
        else {
            continue;
        };
        let files = listing.files + 1;
        let read = if files <= MAX_FILES {
            samples::read_index(directory, OsStr::new(file)).ok()
        } else {
            None
        };
        let bytes = listing.bytes
            + read
                .as_ref()
                .map_or(0, |(text, _, payload)| samples::index_bytes(text, *payload));
        let payload = listing.payload + read.as_ref().map_or(0, |(_, _, len)| *len);
        if let Err(error) = check_capacity(files, bytes, payload) {
            if allow_next {
                listing.next = Some((file.into(), error));
                break;
            }
            return Err(error);
        }
        listing.files = files;
        listing.bytes = bytes;
        listing.payload = payload;
        if let Some((text, file_identity, len)) = read
            && let Ok(package) = Package::parse(&text)
            && let Ok(entry) = summary(directory, file.into(), file_identity, &text, len, &package)
        {
            listing.entries.push(entry);
        }
    }
    directory.check_current().map_err(access)?;
    sort(&mut listing.entries);
    Ok(listing)
}

fn sort(entries: &mut [Entry]) {
    entries.sort_by_cached_key(|entry| (entry.name.to_lowercase(), entry.file.clone()));
}

fn summary(
    directory: &LibraryDirectory,
    file: String,
    file_identity: LibraryFileIdentity,
    text: &str,
    payload: usize,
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
        file_identity,
        digest: ProgramDigest::of(text.as_bytes()),
        bytes: samples::index_bytes(text, payload),
        source: ProgramDigest::of(package.source.as_bytes()),
        samples: package.samples.clone(),
        payload,
        name: package.name.clone(),
        description: package.description.chars().take(512).collect(),
        kind: package.kind()?,
    })
}

fn recheck_index(directory: &LibraryDirectory, entry: &Entry) -> Result<Package, String> {
    let (text, identity, payload) = samples::read_index(directory, OsStr::new(&entry.file))?;
    directory.check_current().map_err(access)?;
    if entry.directory != directory.identity()
        || entry.file_identity != identity
        || entry.payload != payload
        || ProgramDigest::of(text.as_bytes()) != entry.digest
    {
        return Err(changed());
    }
    Package::parse(&text)
}

fn recheck(directory: &LibraryDirectory, entry: &Entry) -> Result<Package, String> {
    if entry.payload == 0 {
        return recheck_index(directory, entry);
    }
    if directory.identity() != entry.directory {
        return Err(changed());
    }
    let (file, identity) = directory
        .open_file_with_identity(OsStr::new(&entry.file))
        .map_err(|_| changed())?;
    if identity != entry.file_identity {
        return Err(changed());
    }
    let bytes = super::bundle::read_bounded(file, &entry.file, package::PACKAGE_LIMIT)?;
    let text = std::str::from_utf8(&bytes).map_err(|_| changed())?;
    let package = Package::parse(text)?;
    let header = samples::checked_header(text, entry, &package)?;
    directory.check_current().map_err(access)?;
    if ProgramDigest::of(header.as_bytes()) != entry.digest {
        return Err(changed());
    }
    Ok(package)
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

fn named<'a>(
    entries: &'a [Entry],
    kind: Kind,
    name: &str,
) -> impl Iterator<Item = &'a Entry> + use<'a> {
    let name = name.to_lowercase();
    entries
        .iter()
        .filter(move |entry| entry.kind == kind && entry.name.to_lowercase() == name)
}

fn free_name(entries: &[Entry], kind: Kind, requested: &str) -> Result<String, String> {
    let requested = package::clean_name(requested);
    if requested.is_empty() {
        return Err("Enter a device name.".into());
    }
    if named(entries, kind, &requested).next().is_none() {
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
        if named(entries, kind, &name).next().is_none() {
            return Ok(name);
        }
    }
    Err("Could not find an unused device name.".into())
}

fn differs(entry: &Entry, review: &Review, source: ProgramDigest) -> bool {
    entry.source != source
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
