// SPDX-License-Identifier: AGPL-3.0-only

use std::fs::{self, File};
use std::io::{self, Write};
use std::os::windows::fs::MetadataExt;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use ndms_project::windows_files::{
    file_identity, lock_publish_directory, move_file, open_dependency,
};

use super::{FileType, invalid, temporary_name};

const REPARSE_POINT: u32 = 0x400;

/// A folder that nobody can rename or delete while this value lives, so its path stays true.
pub(in super::super) struct Directory {
    path: PathBuf,
    /// The drive, every folder above this one, and this folder.
    handles: Vec<File>,
}

impl Directory {
    pub(in super::super) fn open(path: &Path) -> io::Result<Self> {
        let handles = lock_publish_directory(path, false)?;
        // The drive itself is not a Mosaic library.
        if !(2..=65).contains(&handles.len()) {
            return Err(invalid());
        }
        Ok(Self {
            path: path.into(),
            handles,
        })
    }

    pub(in super::super) fn path(&self) -> &Path {
        &self.path
    }

    fn handle(&self) -> &File {
        self.handles.last().expect("checked folder handle")
    }

    fn identity(&self) -> io::Result<(u64, u64)> {
        file_identity(self.handle())
    }

    pub(in super::super) fn child(&self, name: &str) -> io::Result<Self> {
        Self::open(&self.path.join(name))
    }

    pub(in super::super) fn ensure_child(&self, name: &str) -> io::Result<Self> {
        match fs::create_dir(self.path.join(name)) {
            Err(error) if error.kind() != io::ErrorKind::AlreadyExists => Err(error),
            _ => self.child(name),
        }
    }

    pub(in super::super) fn entries(
        &self,
        budget: &mut usize,
    ) -> io::Result<Vec<(String, FileType)>> {
        let mut names = Vec::new();
        for entry in fs::read_dir(&self.path)? {
            let entry = entry?;
            *budget = budget.checked_sub(1).ok_or_else(invalid)?;
            let Ok(name) = entry.file_name().into_string() else {
                continue;
            };
            if !ndms_mcp::valid_mosaic_sample_path(&name) {
                continue;
            }
            let metadata = entry.metadata()?;
            if metadata.file_attributes() & REPARSE_POINT != 0 {
                continue;
            }
            if metadata.is_dir() {
                names.push((name, FileType::Directory));
            } else if self.regular(&name, u64::MAX).is_ok() {
                names.push((name, FileType::RegularFile));
            }
        }
        names.sort_by_cached_key(|(name, _)| (name.to_lowercase(), name.clone()));
        Ok(names)
    }

    pub(in super::super) fn file(&self, relative: &str, max_bytes: u64) -> io::Result<File> {
        if !ndms_mcp::valid_mosaic_sample_path(relative) {
            return Err(invalid());
        }
        self.regular(relative, max_bytes)
    }

    /// Links and files with more than one name are refused.
    pub(super) fn regular(&self, relative: &str, max_bytes: u64) -> io::Result<File> {
        let file = open_dependency(self.handle(), Path::new(relative))?;
        if file.metadata()?.len() > max_bytes {
            return Err(invalid());
        }
        Ok(file)
    }

    pub(in super::super) fn put_new(&self, name: &str, bytes: &[u8]) -> io::Result<bool> {
        let temp = self.path.join(temporary_name());
        let mut file = File::create_new(&temp)?;
        let written = file.write_all(bytes).and_then(|()| file.sync_all());
        drop(file);
        let result = match written.and_then(|()| move_file(&temp, &self.path.join(name), false)) {
            Ok(()) => return Ok(true),
            Err(error) if error.kind() == io::ErrorKind::AlreadyExists => Ok(false),
            Err(error) => Err(error),
        };
        let _ = fs::remove_file(&temp);
        result
    }
}

#[derive(PartialEq)]
struct Written {
    identity: (u64, u64),
    len: u64,
    modified: u64,
}

impl Written {
    fn of(file: &File) -> io::Result<Self> {
        let metadata = file.metadata()?;
        Ok(Self {
            identity: file_identity(file)?,
            len: metadata.len(),
            modified: metadata.last_write_time(),
        })
    }
}

pub(in super::super) struct StagedDirectory {
    parent: Arc<Directory>,
    /// Released for the move, because a held folder cannot be renamed.
    directory: Option<Directory>,
    identity: (u64, u64),
    name: String,
    final_name: String,
    files: Vec<(String, Written)>,
    keep: bool,
}

impl StagedDirectory {
    pub(in super::super) fn create(parent: Arc<Directory>, final_name: String) -> io::Result<Self> {
        if !ndms_mcp::valid_mosaic_label(&final_name) {
            return Err(invalid());
        }
        let name = format!(".ndms-mosaic-{final_name}");
        fs::create_dir(parent.path.join(&name))?;
        let directory = parent.child(&name)?;
        Ok(Self {
            identity: directory.identity()?,
            directory: Some(directory),
            parent,
            name,
            final_name,
            files: Vec::new(),
            keep: false,
        })
    }

    fn directory(&self) -> io::Result<&Directory> {
        self.directory.as_ref().ok_or_else(invalid)
    }

    pub(in super::super) fn write_new(
        &mut self,
        name: String,
        write: impl FnOnce(&mut File) -> io::Result<()>,
    ) -> io::Result<()> {
        if !ndms_mcp::valid_mosaic_sample_path(&name) || name.contains('/') {
            return Err(invalid());
        }
        let mut file = File::create_new(self.directory()?.path.join(&name))?;
        self.files.push((name.clone(), Written::of(&file)?));
        write(&mut file)?;
        file.sync_all()?;
        // Windows settles the time of the last write when the writer closes the file.
        drop(file);
        let written = Written::of(&self.directory()?.regular(&name, u64::MAX)?)?;
        let last = self.files.last_mut().unwrap();
        if written.identity != last.1.identity {
            return Err(invalid());
        }
        last.1 = written;
        Ok(())
    }

    pub(in super::super) fn publish(&mut self) -> io::Result<()> {
        // A script can wait for owner confirmation after the files have been written.
        let directory = self.directory()?;
        let mut remaining = self.files.len();
        if directory.entries(&mut remaining)?.len() != self.files.len() {
            return Err(invalid());
        }
        for (name, written) in &self.files {
            if Written::of(&directory.regular(name, written.len)?)? != *written {
                return Err(invalid());
            }
        }
        self.directory = None;
        let target = self.parent.path.join(&self.final_name);
        move_file(&self.parent.path.join(&self.name), &target, false)?;
        self.name.clone_from(&self.final_name);
        let published = self.parent.child(&self.name)?;
        if published.identity()? != self.identity {
            return Err(invalid());
        }
        self.directory = Some(published);
        Ok(())
    }

    pub(in super::super) fn keep(mut self) {
        self.keep = true;
    }
}

impl Drop for StagedDirectory {
    fn drop(&mut self) {
        self.directory = None;
        if self.keep {
            return;
        }
        let Ok(directory) = self.parent.child(&self.name) else {
            return;
        };
        if directory
            .identity()
            .is_ok_and(|identity| identity == self.identity)
        {
            for (file, original) in &self.files {
                let current = directory.regular(file, u64::MAX);
                if current
                    .and_then(|file| file_identity(&file))
                    .is_ok_and(|identity| identity == original.identity)
                {
                    let _ = fs::remove_file(directory.path.join(file));
                }
            }
            let path = directory.path.clone();
            drop(directory);
            let _ = fs::remove_dir(path);
        }
    }
}
