// SPDX-License-Identifier: AGPL-3.0-only

use std::process::{Command, Stdio};

use super::{
    Entry, Library, LibraryDirectory, OsStr, PathBuf, access, changed, io, listing, recheck,
    scan_page, sort,
};

#[derive(Default)]
pub(crate) struct TrashPage {
    pub(crate) entries: Vec<Entry>,
    pub(crate) next: Option<String>,
    pub(crate) later: bool,
}

impl Library {
    pub(crate) fn trash_path(&self) -> Option<PathBuf> {
        Some(self.path.as_ref()?.join(".trash"))
    }

    pub(crate) fn trash_page(&self, from: Option<&str>) -> Result<TrashPage, String> {
        let mut page = TrashPage {
            later: from.is_some(),
            ..TrashPage::default()
        };
        let Some(directory) = self.trash_directory(false)? else {
            return Ok(page);
        };
        let batch = scan_page(&directory, from)?;
        page.entries = batch.entries;
        page.next = batch.next.map(|(next, _)| next);
        Ok(page)
    }

    pub(crate) fn move_to_trash(&mut self, entry: &Entry) -> Result<(), String> {
        self.move_to_trash_with(entry, None)
    }

    pub(crate) fn move_to_system_trash(&mut self, entry: &Entry) -> Result<(), String> {
        let mut command = if cfg!(target_os = "linux") {
            let mut gio = Command::new("/usr/bin/gio");
            gio.args(["trash", "--"]);
            gio
        } else if cfg!(target_os = "macos") {
            // Pass the local path as data, never as Finder script text.
            let mut finder = Command::new("/usr/bin/osascript");
            finder.args([
                "-e",
                r#"on run argv
                set savedFile to POSIX file (item 1 of argv)
                tell application "Finder" to delete savedFile
            end run"#,
            ]);
            finder
        } else {
            return Err("Use Library Trash on this system.".into());
        };
        command
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null());
        self.move_to_trash_with(entry, Some(command))
    }

    fn move_to_trash_with(&mut self, entry: &Entry, system: Option<Command>) -> Result<(), String> {
        let directory = self
            .directory(false)?
            .filter(|directory| directory.identity() == entry.directory)
            .ok_or_else(changed)?;
        let _lock = directory.update_lock().map_err(access)?;
        super::recheck_index(&directory, entry)?;
        let trash = self.trash_directory(true)?.ok_or_else(changed)?;
        move_entry(
            &directory,
            entry,
            &trash,
            false,
            "A copy with the same ID is already in Library Trash. Both copies were kept.",
        )?;
        // Only offer the checked, recoverable Library Trash copy to the OS.
        // Restoring it in the file manager returns it to Library Trash.
        if let Some(mut command) = system {
            command.arg(trash.path().join(&entry.file));
            #[cfg(test)]
            let accepted = self.mock_system_trash.is_some_and(|run| run(&command));
            #[cfg(not(test))]
            let accepted = command.status().is_ok_and(|status| status.success());
            if trash.exists(&entry.file).map_err(access)? {
                let mut staged = entry.clone();
                staged.directory = trash.identity();
                super::recheck_index(&trash, &staged)?;
                move_entry(
                    &trash,
                    &staged,
                    &directory,
                    false,
                    "A different copy is in the library. The original is in Library Trash.",
                )?;
                return Err(
                    "System Trash was unavailable. The saved device was returned to the library."
                        .into(),
                );
            }
            if !accepted {
                self.entries.retain(|current| current != entry);
                return Err("Could not confirm the move. Check System Trash and Library Trash, then refresh the library.".into());
            }
        }
        self.entries.retain(|current| current != entry);
        if self.recovery.is_some() {
            self.show_recovery_page(None)
                .map_err(|error| format!("Saved device moved to Trash. Refresh failed: {error}"))?;
        }
        Ok(())
    }

    pub(crate) fn restore_from_trash(&mut self, entry: &Entry) -> Result<(), String> {
        let directory = self.directory(false)?.ok_or_else(changed)?;
        let _lock = directory.update_lock().map_err(access)?;
        let trash = self.trash_directory(false)?.ok_or_else(changed)?;
        listing(&directory)?.check_write(None, entry.bytes, entry.payload)?;
        // A broken file must not enter the live library, even if interrupted after rename.
        recheck(&trash, entry)?.draft(entry.kind)?;
        move_entry(
            &trash,
            entry,
            &directory,
            true,
            "A saved device with the same ID is already in the library. Move the Trash copy to another folder if you want to import it as a separate device.",
        )?;
        let mut restored = entry.clone();
        restored.directory = directory.identity();
        self.entries.retain(|current| current.file != restored.file);
        self.entries.push(restored);
        sort(&mut self.entries);
        Ok(())
    }

    pub(super) fn trash_directory(&self, create: bool) -> Result<Option<LibraryDirectory>, String> {
        let Some(path) = self.trash_path() else {
            return Ok(None);
        };
        match LibraryDirectory::open(&path, create) {
            Ok(directory) => Ok(Some(directory)),
            Err(error) if !create && error.kind() == io::ErrorKind::NotFound => Ok(None),
            Err(error) => Err(access(error)),
        }
    }
}

fn move_entry(
    source: &LibraryDirectory,
    entry: &Entry,
    destination: &LibraryDirectory,
    restoring: bool,
    occupied: &str,
) -> Result<(), String> {
    source
        .move_checked_to(OsStr::new(&entry.file), entry.file_identity, destination)
        .map_err(|error| match error.kind() {
            io::ErrorKind::AlreadyExists => occupied.to_owned(),
            _ => access(error),
        })?;
    verify_move(source, entry, destination, restoring)
}

fn verify_move(
    source: &LibraryDirectory,
    entry: &Entry,
    destination: &LibraryDirectory,
    restoring: bool,
) -> Result<(), String> {
    let mut moved = entry.clone();
    moved.directory = destination.identity();
    let verification = if restoring {
        recheck(destination, &moved).and_then(|package| package.draft(entry.kind).map(drop))
    } else {
        super::recheck_index(destination, &moved).map(drop)
    };
    if verification.is_ok() {
        return Ok(());
    }
    if destination
        .move_checked_to(OsStr::new(&entry.file), entry.file_identity, source)
        .is_ok()
    {
        return Err(
            "The saved device changed during the move. It was returned to its original folder."
                .into(),
        );
    }
    Err(format!(
        "Could not verify or return the moved device. Check for {} in {} and {}.",
        entry.file,
        source.path().display(),
        destination.path().display(),
    ))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::custom_devices::library::summary;
    use crate::custom_devices::package::Package;
    use std::fs;

    #[test]
    fn f2402_move_verification_returns_changed_contents_without_overwriting() {
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path().canonicalize().unwrap();
        let live = LibraryDirectory::open(&root.join("live"), true).unwrap();
        let trash = LibraryDirectory::open(&root.join("trash"), true).unwrap();
        let id = "cb188481-6179-457a-a53b-cd1c824961c0";
        let filename = format!("{id}.notadevice");
        let original = serde_json::json!({
            "format":"nota.device", "formatVersion":1, "id":id,
            "kind":"audioEffect", "name":"Original",
            "source":"export default device({process(l,r){return [l,r];}});",
        })
        .to_string();
        let live_file = live.path().join(&filename);
        let trash_file = trash.path().join(&filename);
        fs::write(&live_file, &original).unwrap();
        let identity = live.file_identity(OsStr::new(&filename)).unwrap();
        let package = Package::parse(&original).unwrap();
        let entry = summary(&live, filename, identity, &original, 0, &package).unwrap();
        live.move_checked_to(OsStr::new(&entry.file), identity, &trash)
            .unwrap();
        let edited = original.replace("Original", "External edit");
        fs::write(&trash_file, &edited).unwrap();
        assert!(
            verify_move(&live, &entry, &trash, false)
                .unwrap_err()
                .contains("returned")
        );
        assert_eq!(fs::read_to_string(&live_file).unwrap(), edited);
        assert!(!trash_file.exists());

        live.move_checked_to(OsStr::new(&entry.file), identity, &trash)
            .unwrap();
        fs::write(&live_file, "another file").unwrap();
        let error = verify_move(&live, &entry, &trash, false).unwrap_err();
        assert!(error.contains("Check for"));
        assert!(error.contains(&trash.path().display().to_string()));
        assert_eq!(fs::read_to_string(&live_file).unwrap(), "another file");
        assert_eq!(fs::read_to_string(&trash_file).unwrap(), edited);
    }
}
