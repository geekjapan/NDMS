// SPDX-License-Identifier: AGPL-3.0-only

use std::fs;
use std::io;
use std::path::{Path, PathBuf};
use std::time::SystemTime;

use eframe::egui;
use ndms_scripts::LibraryDirectory;
use tempfile::NamedTempFile;

use crate::settings::Translation;

#[derive(PartialEq)]
struct ExistingFile {
    length: u64,
    modified: SystemTime,
    #[cfg(unix)]
    identity: (u64, u64, i64, i64),
    #[cfg(windows)]
    created: SystemTime,
}

impl ExistingFile {
    fn read(path: &Path) -> Option<Self> {
        #[cfg(unix)]
        use std::os::unix::fs::MetadataExt;

        let info = fs::symlink_metadata(path).ok()?;
        if !info.is_file() || info.permissions().readonly() {
            return None;
        }
        Some(Self {
            length: info.len(),
            modified: info.modified().ok()?,
            #[cfg(unix)]
            identity: (info.dev(), info.ino(), info.ctime(), info.ctime_nsec()),
            #[cfg(windows)]
            created: info.created().ok()?,
        })
    }
}

pub(crate) struct Destination {
    path: PathBuf,
    replace: Option<ExistingFile>,
}

pub(crate) struct Confirmation<T> {
    destination: Destination,
    item: T,
}

impl<T> Confirmation<T> {
    pub(crate) fn select(
        pending: &mut Option<Self>,
        path: PathBuf,
        item: T,
    ) -> Option<(Destination, T)> {
        let replace = ExistingFile::read(&path);
        let destination = Destination { path, replace };
        if destination.replace.is_some() {
            *pending = Some(Self { destination, item });
            None
        } else {
            *pending = None;
            Some((destination, item))
        }
    }

    pub(crate) fn show(pending: &mut Option<Self>, ui: &egui::Ui) -> Option<(Destination, T)> {
        let request = pending.as_ref()?;
        let tr = Translation::shared(ui.ctx());
        let modal = egui::Modal::new(ui.id().with("replace-export")).show(ui.ctx(), |ui| {
            ui.set_max_width(420.0_f32.min(ui.ctx().content_rect().width() - 32.0));
            ui.heading(tr.text("Replace existing file?"));
            ui.label(request.destination.path.display().to_string());
            ui.horizontal(|ui| {
                (
                    ui.button(tr.text("Cancel export")).clicked(),
                    ui.button(tr.text("Replace")).clicked(),
                )
            })
            .inner
        });
        let (cancel, replace) = modal.inner;
        if cancel || modal.should_close() {
            *pending = None;
        } else if replace {
            return pending.take().map(Self::accept);
        }
        None
    }

    pub(crate) fn accept(self) -> (Destination, T) {
        (self.destination, self.item)
    }
}

/// A file that does not exist yet.
impl From<PathBuf> for Destination {
    fn from(path: PathBuf) -> Self {
        Self {
            path,
            replace: None,
        }
    }
}

impl Destination {
    #[cfg(test)]
    pub(crate) fn new(path: impl Into<PathBuf>) -> Self {
        path.into().into()
    }

    /// Whether the user agreed to replace the file at this path.
    pub(crate) fn replaces(&self) -> bool {
        self.replace.is_some()
    }

    pub(crate) fn path(&self) -> &Path {
        &self.path
    }

    pub(crate) fn write(
        &self,
        write: impl FnOnce(&mut fs::File) -> Result<(), String>,
    ) -> Result<(), String> {
        self.publish(write, |message| message)
    }

    /// Move what `write` returned successfully to the destination in one step. Until then, and
    /// after any error, the destination keeps its bytes. `refuse` makes an error of a message.
    pub(crate) fn publish<T, E>(
        &self,
        write: impl FnOnce(&mut fs::File) -> Result<T, E>,
        refuse: impl Fn(String) -> E,
    ) -> Result<T, E> {
        let access = |error| refuse(access(error));
        let parent = self
            .path
            .parent()
            .ok_or_else(|| refuse("Choose a destination folder.".into()))?;
        let directory = LibraryDirectory::open(parent, false).map_err(access)?;
        self.require_unchanged().map_err(&refuse)?;
        let mut output = NamedTempFile::new_in(parent).map_err(access)?;
        let written = write(output.as_file_mut())?;
        output.as_file().sync_all().map_err(access)?;
        directory.check_current().map_err(access)?;
        self.require_unchanged().map_err(&refuse)?;
        let result = if self.replaces() {
            output.persist(&self.path)
        } else {
            output.persist_noclobber(&self.path)
        };
        result.map_err(|error| access(error.error))?;
        Ok(written)
    }

    fn require_unchanged(&self) -> Result<(), String> {
        if self.replace.is_some() && ExistingFile::read(&self.path) != self.replace {
            return Err("The destination changed. Choose the export file again.".into());
        }
        Ok(())
    }
}

fn access(error: io::Error) -> String {
    if error.kind() == io::ErrorKind::AlreadyExists {
        "A file already exists at this destination.".into()
    } else {
        format!("Could not save the export ({}).", error.kind())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Write;

    #[test]
    fn f2402_failed_write_and_late_collisions_leave_original_bytes_and_no_stage() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().canonicalize().unwrap();
        let path = root.join("old.notadevice");
        let (new, ()) = Confirmation::select(&mut None, path.clone(), ()).unwrap();
        fs::write(&path, "original").unwrap();
        assert!(
            new.write(|file| file.write_all(b"new").map_err(access))
                .is_err()
        );
        let existing = Destination {
            replace: ExistingFile::read(&path),
            path: path.clone(),
        };
        let failure = existing.write(|file| {
            file.write_all(b"partial").unwrap();
            Err("write failed".into())
        });
        assert_eq!(failure.unwrap_err(), "write failed");
        assert_eq!(fs::read(&path).unwrap(), b"original");
        assert_eq!(fs::read_dir(root).unwrap().count(), 1);
    }

    #[cfg(unix)]
    #[test]
    fn f2402_exports_do_not_replace_links_or_write_through_linked_folders() {
        use std::os::unix::fs::symlink;
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().canonicalize().unwrap();
        let file = root.join("original.notatool");
        fs::write(&file, "untouched").unwrap();
        let link = root.join("link.notatool");
        symlink(&file, &link).unwrap();
        symlink(&root, root.join("folder")).unwrap();
        for path in [&link, &root.join("folder/new.notatool")] {
            let (destination, ()) = Confirmation::select(&mut None, path.clone(), ()).unwrap();
            assert!(destination.write(|_| Ok(())).is_err());
        }
        assert!(link.is_symlink());
        assert_eq!(fs::read(&file).unwrap(), b"untouched");
        assert!(!root.join("new.notatool").exists());
    }
}
