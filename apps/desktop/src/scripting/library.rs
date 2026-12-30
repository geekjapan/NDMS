// SPDX-License-Identifier: AGPL-3.0-only
// Library and exchange conventions adapted from Nota DAW Team and contributors (2026).

use crate::settings::loc;
use std::collections::BTreeSet;
use std::io::{self, Write};
use std::path::{Path, PathBuf};

use eframe::egui::{Label, ScrollArea, Ui};
use ndms_scripts::{
    BundleScriptKind, ImportedTool, LibraryDirectory, LibraryDirectoryIdentity, read_nota_tool,
    validate_reviewable_tool_patch,
};
use ndms_session::{ScriptAsset, ScriptAssetKind};
use serde_json::{Value, json};

use super::{Intent, display_source};
use crate::custom_devices::export::{Confirmation, Destination};
use crate::theme;

#[derive(Default)]
pub(super) struct Library {
    root: Option<PathBuf>,
    listing: Option<Listing>,
}

struct Listing {
    entries: Vec<Entry>,
    export: Option<Confirmation<Entry>>,
    reserved_ids: BTreeSet<String>,
    unreadable: usize,
}

#[derive(Clone, PartialEq, Eq)]
pub(super) struct Entry {
    id: String,
    name: String,
    kind: BundleScriptKind,
    pub(super) digest: [u8; 32],
    enabled: bool,
    fingerprint: ndms_scripts::Fingerprint,
    directory: LibraryDirectoryIdentity,
    format: Format,
    legacy_has_split: bool,
}

impl Entry {
    pub(super) fn name(&self) -> &str {
        &self.name
    }

    pub(super) fn state(&self) -> &'static str {
        match (self.enabled, self.format) {
            (false, _) => "Disabled",
            (true, Format::Legacy) => "Legacy file",
            (true, Format::Split) => "",
        }
    }

    pub(super) fn open(self) -> Intent {
        match self.format {
            Format::Split => Intent::ReviewLibrary(self),
            Format::Legacy => Intent::OpenLibrary(self),
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Format {
    Split,
    Legacy,
}

impl Library {
    pub(super) fn new(root: Option<&Path>) -> Self {
        Self {
            root: root
                .filter(|path| path.is_absolute())
                .map(Path::to_path_buf),
            listing: None,
        }
    }

    pub(super) fn available(&self) -> bool {
        self.root.is_some()
    }

    pub(super) fn listed(&self) -> impl Iterator<Item = (&str, &str)> {
        self.listing
            .iter()
            .flat_map(|listing| &listing.entries)
            .map(|entry| (entry.id.as_str(), entry.name.as_str()))
    }

    pub(super) fn contains_id(&self, id: &str) -> bool {
        self.listing
            .as_ref()
            .is_some_and(|listing| listing.reserved_ids.contains(id))
    }

    pub(super) fn close(&mut self) {
        self.listing = None;
    }

    fn directory(&self, create: bool) -> Result<Option<LibraryDirectory>, String> {
        let root = self
            .root
            .as_ref()
            .ok_or("No local script library is configured.")?;
        match LibraryDirectory::open(&root.join("scripting/library"), create) {
            Ok(directory) => Ok(Some(directory)),
            Err(error) if !create && error.kind() == io::ErrorKind::NotFound => Ok(None),
            Err(error) => Err(io_message(error)),
        }
    }

    pub(super) fn refresh(&mut self) -> Result<(), String> {
        self.listing = Some(self.read()?);
        Ok(())
    }

    /// What the library holds now, without opening its list in the panel.
    pub(super) fn names(&self) -> Result<Vec<Entry>, String> {
        if !self.available() {
            return Ok(Vec::new());
        }
        self.read().map(|listing| listing.entries)
    }

    fn read(&self) -> Result<Listing, String> {
        let mut listing = Listing {
            entries: Vec::new(),
            export: None,
            reserved_ids: BTreeSet::new(),
            unreadable: 0,
        };
        if let Some(directory) = self.directory(false)? {
            let mut files = BTreeSet::new();
            for name in directory.names().map_err(io_message)? {
                let name = name.map_err(io_message)?;
                if let Some(id) = name
                    .to_str()
                    .and_then(|name| {
                        [".tool.json", ".notatool", ".js", ".patch.json"]
                            .iter()
                            .find_map(|suffix| name.strip_suffix(suffix))
                    })
                    .map(str::to_ascii_lowercase)
                    .filter(|id| valid_id(id))
                {
                    listing.reserved_ids.insert(id);
                }
                let Some((id, is_legacy)) = name.to_str().and_then(|name| {
                    name.strip_suffix(".tool.json")
                        .map(|id| (id, false))
                        .or_else(|| name.strip_suffix(".notatool").map(|id| (id, true)))
                }) else {
                    continue;
                };
                if valid_id(id) {
                    files.insert((id.to_owned(), is_legacy));
                } else {
                    listing.unreadable += 1;
                }
            }
            for (id, is_legacy) in files {
                let format = if is_legacy {
                    Format::Legacy
                } else {
                    Format::Split
                };
                match load(&directory, &id, format) {
                    Ok((entry, _)) => listing.entries.push(entry),
                    Err(_) => listing.unreadable += 1,
                }
            }
            directory.check_current().map_err(io_message)?;
        }
        listing
            .entries
            .sort_by_cached_key(|entry| entry.name.to_lowercase());
        Ok(listing)
    }

    pub(super) fn show(
        &mut self,
        ui: &mut Ui,
        busy: bool,
        query: &str,
        review: Option<&super::Review>,
        intent: &mut Option<Intent>,
    ) {
        if !self.available() {
            return;
        }
        if self.listing.is_none() {
            if ui
                .add_enabled(!busy, theme::quiet_button(loc("Open script library")))
                .clicked()
            {
                *intent = Some(Intent::RefreshLibrary);
            }
            return;
        }
        let listing = self.listing.as_mut().expect("open library");
        ui.horizontal_wrapped(|ui| {
            ui.label(loc("Script library"));
            if ui
                .add_enabled(!busy, theme::quiet_button(loc("Refresh library")))
                .clicked()
            {
                *intent = Some(Intent::RefreshLibrary);
            }
            if ui.add(theme::quiet_button(loc("Close library"))).clicked() {
                *intent = Some(Intent::CloseLibrary);
            }
        });
        let filtered: Vec<_> = listing
            .entries
            .iter()
            .filter(|entry| entry.name.to_lowercase().contains(query))
            .collect();
        if listing.entries.is_empty() {
            ui.label(loc("No scripts or patches in the library."));
        } else if filtered.is_empty() {
            ui.label(loc("No matching library scripts."));
        }
        if listing.unreadable != 0 {
            ui.label(format!(
                "Unreadable library entries: {}",
                listing.unreadable
            ));
        }
        ScrollArea::vertical()
            .id_salt("user-script-library")
            .max_height(150.0)
            .show_rows(ui, 70.0, filtered.len(), |ui, rows| {
                for index in rows {
                    let entry = filtered[index];
                    ui.push_id((&entry.id, entry.format == Format::Legacy), |ui| {
                        let kind = match entry.kind {
                            BundleScriptKind::JavaScript => "Script",
                            BundleScriptKind::ToolPatch => "Tool patch",
                        };
                        let status = if !entry.enabled {
                            "Disabled"
                        } else if entry.format == Format::Split
                            && review.is_some_and(|r| {
                                r.bundle.reference() == format!("library/{}.tool.json", entry.id)
                                    && r.bundle.fingerprint() == entry.fingerprint
                                    && r.approval.is_some()
                            })
                        {
                            "Approved"
                        } else {
                            "Not approved"
                        };
                        ui.horizontal(|ui| {
                            ui.label(theme::secondary(status));
                            ui.add(
                                Label::new(format!(
                                    "{}{kind} · {}",
                                    if entry.format == Format::Legacy {
                                        "Legacy file · "
                                    } else {
                                        ""
                                    },
                                    display_source(&entry.name)
                                ))
                                .truncate(),
                            );
                        });
                        let action = if entry.format == Format::Legacy {
                            "Open legacy copy"
                        } else {
                            "Open library copy"
                        };
                        ui.horizontal_wrapped(|ui| {
                            if entry.format == Format::Split
                                && ui
                                    .add_enabled(
                                        !busy,
                                        theme::quiet_button(loc("Review library tool")),
                                    )
                                    .clicked()
                            {
                                *intent = Some(Intent::ReviewLibrary(entry.clone()));
                            }
                            if ui.add_enabled(!busy, theme::quiet_button(action)).clicked() {
                                *intent = Some(Intent::OpenLibrary(entry.clone()));
                            }
                            if ui
                                .add_enabled(!busy, theme::quiet_button(loc("Export…")))
                                .clicked()
                                && let Some(path) = choose_export(&entry.id)
                                && let Some((path, entry)) =
                                    Confirmation::select(&mut listing.export, path, entry.clone())
                            {
                                *intent = Some(Intent::ExportLibrary(entry, path));
                            }
                        });
                    });
                }
            });
        if let Some((path, entry)) = Confirmation::show(&mut listing.export, ui) {
            *intent = Some(Intent::ExportLibrary(entry, path));
        }
    }

    pub(super) fn find(&self, id: &str) -> Result<Option<(Entry, ImportedTool)>, String> {
        if !valid_id(id) {
            return Err("Invalid library tool ID.".into());
        }
        let Some(directory) = self.directory(false)? else {
            return Ok(None);
        };
        find(&directory, id)
    }

    pub(super) fn review(
        &self,
        session: &ndms_session::ProjectSession,
        entry: &Entry,
    ) -> Result<ndms_scripts::BundleScript, String> {
        if entry.format != Format::Split {
            return Err("Open a copy of this legacy tool first.".into());
        }
        let directory = self.directory(false)?.ok_or_else(changed)?;
        if directory.identity() != entry.directory {
            return Err(changed());
        }
        ndms_scripts::review_library_script_in(session, &directory, &entry.id, entry.digest)
            .map_err(|error| error.to_string())
    }

    pub(super) fn recheck(&self, entry: &Entry) -> Result<ImportedTool, String> {
        if let Some(directory) = self.directory(false)?
            && directory
                .exists(entry_name(&entry.id, entry.format))
                .map_err(io_message)?
        {
            let (current, tool) = load(&directory, &entry.id, entry.format)?;
            if current == *entry {
                return Ok(tool);
            }
        }
        Err(changed())
    }

    pub(super) fn write(
        &self,
        asset: &ScriptAsset,
        expected: Option<&Entry>,
    ) -> Result<(), String> {
        let mut metadata = asset_metadata(asset)?;
        let directory = self.directory(true)?.expect("created library");
        let _lock = directory
            .update_lock()
            .map_err(|error| format!("Could not lock the script library ({error})."))?;
        let id = &asset.id;
        let meta_name = entry_name(id, Format::Split);
        let kind = if asset.kind == ScriptAssetKind::ToolPatch {
            BundleScriptKind::ToolPatch
        } else {
            BundleScriptKind::JavaScript
        };
        let (extension, other_extension) = match kind {
            BundleScriptKind::JavaScript => ("js", "patch.json"),
            BundleScriptKind::ToolPatch => ("patch.json", "js"),
        };
        let source_name = format!("{id}.{extension}");
        let mut previous_split = None;

        match (expected, find(&directory, id)?) {
            (Some(expected), Some((current, tool))) if *expected == current => {
                if current.format == Format::Split {
                    let (_, digest, text) =
                        ImportedTool::open_library_with_metadata_in(&directory, id)
                            .map_err(|error| error.to_string())?;
                    if digest != current.digest {
                        return Err(changed());
                    }
                    let version = metadata["version"].clone();
                    let updated_kind = metadata["kind"].clone();
                    metadata = serde_json::from_str(text.strip_prefix('\u{feff}').unwrap_or(&text))
                        .map_err(|error| error.to_string())?;
                    metadata["version"] = version;
                    metadata["kind"] = updated_kind;
                    previous_split = Some((text, tool));
                } else {
                    metadata["name"] = json!(tool.name());
                    metadata["author"] = json!(tool.author());
                    metadata["description"] = json!(tool.description());
                }
            }
            (Some(_), _) => return Err(changed()),
            (None, Some(_)) => {
                return Err(
                    "A library copy already uses this ID. Reopen the draft or save a separate copy."
                        .into(),
                );
            }
            (None, None) => {}
        }

        if previous_split.is_none() {
            metadata["source"] = json!("");
            metadata["origin"] = json!("library");
            metadata["enabled"] = json!(asset.enabled);
        }
        if let Some(object) = metadata.as_object_mut() {
            object.remove("ndmsPendingUpdate");
        }
        let staged_meta = directory.stage(&metadata.to_string()).map_err(io_message)?;
        let staged_source = directory.stage(&asset.source).map_err(io_message)?;
        let recheck_destination = || {
            let current = find(&directory, id)?.map(|(entry, _)| entry);
            if current.as_ref() != expected {
                return Err(changed());
            }
            Ok(())
        };
        if let Some((previous_metadata, previous_tool)) = &previous_split
            && previous_tool.kind() == kind
        {
            let rollback = directory.stage(previous_metadata).map_err(io_message)?;
            let pending = previous_tool
                .pending_library_update(metadata, &asset.source, asset.version)
                .map_err(|error| error.to_string())?;
            let staged_pending = directory.stage(&pending).map_err(io_message)?;
            recheck_destination()?;
            staged_pending.replace(&meta_name).map_err(io_message)?;
            let update = ImportedTool::matches_library_source_in(
                &directory,
                id,
                kind,
                previous_tool.source(),
            )
            .map_err(|error| error.to_string())
            .and_then(|matches| matches.then_some(()).ok_or_else(changed))
            .and_then(|()| staged_source.replace(&source_name).map_err(io_message));
            if let Err(error) = update {
                let restored = ImportedTool::open_library_with_metadata_in(&directory, id)
                    .is_ok_and(|(_, _, text)| text == pending)
                    && rollback.replace(&meta_name).is_ok();
                return Err(if restored {
                    error
                } else {
                    format!("{error} Library metadata may have changed. Refresh before retrying.")
                });
            }
            let (saved, _, text) = ImportedTool::open_library_with_metadata_in(&directory, id)
                .map_err(|error| error.to_string())?;
            if text != pending || saved.source() != asset.source || saved.version() != asset.version
            {
                return Err(changed());
            }
            return staged_meta.replace(&meta_name).map_err(|error| {
                format!("{error} The source and its version were saved. Refresh the library.")
            });
        }

        recheck_destination()?;
        if expected.is_none()
            && directory
                .exists(format!("{id}.{other_extension}"))
                .map_err(io_message)?
        {
            return Err("An existing library source uses this ID. Save a separate copy.".into());
        }
        if directory.exists(&source_name).map_err(io_message)? {
            if !ImportedTool::matches_library_source_in(&directory, id, kind, &asset.source)
                .map_err(|error| error.to_string())?
            {
                return Err(
                    "An existing library source uses this ID. Save a separate copy.".into(),
                );
            }
        } else {
            staged_source
                .publish_new(&source_name)
                .map_err(publish_error)?;
        }
        recheck_destination()?;
        if !ImportedTool::matches_library_source_in(&directory, id, kind, &asset.source)
            .map_err(|error| error.to_string())?
        {
            return Err(changed());
        }
        if previous_split.is_some() {
            staged_meta.replace(&meta_name).map_err(io_message)
        } else {
            staged_meta.publish_new(&meta_name).map_err(publish_error)
        }
        .map_err(|error| format!("{error} The source was preserved in the library folder."))
    }
}

fn valid_id(id: &str) -> bool {
    id.len() == 36
        && id.bytes().enumerate().all(|(index, byte)| match index {
            8 | 13 | 18 | 23 => byte == b'-',
            _ => byte.is_ascii_digit() || (b'a'..=b'f').contains(&byte),
        })
        && id.bytes().any(|byte| !matches!(byte, b'0' | b'-'))
}

fn changed() -> String {
    "The library copy changed. Refresh or reopen it to review the new version.".into()
}

fn entry_name(id: &str, format: Format) -> String {
    let extension = match format {
        Format::Split => "tool.json",
        Format::Legacy => "notatool",
    };
    format!("{id}.{extension}")
}

fn find(directory: &LibraryDirectory, id: &str) -> Result<Option<(Entry, ImportedTool)>, String> {
    for format in [Format::Split, Format::Legacy] {
        if directory
            .exists(entry_name(id, format))
            .map_err(io_message)?
        {
            return load(directory, id, format).map(Some);
        }
    }
    directory.check_current().map_err(io_message)?;
    Ok(None)
}

fn load(
    directory: &LibraryDirectory,
    id: &str,
    format: Format,
) -> Result<(Entry, ImportedTool), String> {
    let (tool, digest, enabled) = match format {
        Format::Split => {
            let (tool, digest, metadata) =
                ImportedTool::open_library_with_metadata_in(directory, id)
                    .map_err(|error| error.to_string())?;
            let meta: Value = serde_json::from_str(metadata.trim_start_matches('\u{feff}'))
                .map_err(|e| e.to_string())?;
            (tool, digest, meta.get("enabled").is_none_or(|v| v == true))
        }
        Format::Legacy => {
            let (tool, digest) =
                ImportedTool::open_snapshot_in(directory, id).map_err(|e| e.to_string())?;
            (tool, digest, true)
        }
    };
    if !tool.id().eq_ignore_ascii_case(id) {
        return Err("The library tool ID does not match its filename.".into());
    }
    if tool.kind() == BundleScriptKind::ToolPatch {
        validate_reviewable_tool_patch(tool.source()).map_err(|error| error.to_string())?;
    }
    let entry = Entry {
        id: id.to_owned(),
        name: tool.name().to_owned(),
        kind: tool.kind(),
        enabled,
        fingerprint: tool.fingerprint(),
        digest,
        directory: directory.identity(),
        format,
        legacy_has_split: format == Format::Legacy
            && directory
                .exists(entry_name(id, Format::Split))
                .map_err(io_message)?,
    };
    Ok((entry, tool))
}

fn asset_metadata(asset: &ScriptAsset) -> Result<Value, String> {
    if !valid_id(&asset.id) {
        return Err("Invalid library tool ID.".into());
    }
    let name = asset.name.trim();
    if name.is_empty()
        || name.encode_utf16().count() > 48
        || !(1..=i32::MAX as u32).contains(&asset.version)
    {
        return Err("Provide a name of 1 to 48 characters and a positive version.".into());
    }
    let kind = match asset.kind {
        ScriptAssetKind::Script | ScriptAssetKind::Tool => "script",
        ScriptAssetKind::ToolPatch => {
            validate_reviewable_tool_patch(&asset.source).map_err(|error| error.to_string())?;
            "toolPatch"
        }
    };
    let metadata = json!({
        "id": asset.id,
        "kind": kind,
        "name": name,
        "author": asset.author.as_deref().unwrap_or_default(),
        "version": asset.version,
        "description": asset.description.as_deref().unwrap_or_default(),
        "source": asset.source,
    });
    let mut exchange = metadata.clone();
    exchange["format"] = json!("nota.tool");
    exchange["formatVersion"] = json!(1);
    read_nota_tool(&exchange.to_string()).map_err(|error| error.to_string())?;
    Ok(metadata)
}

pub(super) fn choose_export(id: &str) -> Option<PathBuf> {
    crate::files::choose_destination("Export a Nota tool", id, "notatool", None)
}

pub(super) fn export(destination: &Destination, asset: &ScriptAsset) -> Result<(), String> {
    let path = destination.path();
    if !path.is_absolute()
        || !path
            .extension()
            .is_some_and(|ext| ext.eq_ignore_ascii_case("notatool"))
    {
        return Err("Select a local .notatool destination.".into());
    }
    let mut exchange = asset_metadata(asset)?;
    exchange["format"] = json!("nota.tool");
    exchange["formatVersion"] = json!(1);
    destination.write(|file| {
        file.write_all(exchange.to_string().as_bytes())
            .map_err(io_message)
    })
}

fn publish_error(error: io::Error) -> String {
    if error.kind() == io::ErrorKind::AlreadyExists {
        "A file already exists at this destination.".into()
    } else {
        io_message(error)
    }
}

fn io_message(error: io::Error) -> String {
    format!(
        "Could not access the script library or export file ({}).",
        error.kind()
    )
}
