// SPDX-License-Identifier: AGPL-3.0-only
// Sample pack layout adapted from Nota's SampleStore.cs at ea4778c2.
// Copyright (c) 2026 Nota DAW Team and contributors. See AUTHORS.

use std::{
    collections::{BTreeMap, BTreeSet},
    fs::{self, File},
    io::{self, Read, Write},
    path::{Path, PathBuf},
};

use sha2::{Digest, Sha256};

use super::{Installed, Key, Kind, Plan};
use crate::{Cancellation, Error, catalog::MAX_PACK_EXPANDED_BYTES, payload, source};

const DOWNLOADS: &str = "Downloaded";
const MARKER: &str = ".nota-pack";
const UNAVAILABLE: Error = Error::Invalid(
    "Reconnect the original Samples folder and set it as default before changing this pack.",
);

fn valid_label(name: &str) -> bool {
    !name.starts_with('.') && !name.contains('/') && payload::safe_path(name).is_ok()
}

pub(super) fn valid_path(path: &Path) -> bool {
    path.is_absolute()
        && path
            .components()
            .all(|c| !matches!(c, std::path::Component::ParentDir))
        && path.parent().and_then(Path::file_name) == Some(DOWNLOADS.as_ref())
        && path
            .file_name()
            .and_then(|s| s.to_str())
            .is_some_and(valid_label)
}

#[derive(Debug, PartialEq)]
struct DirectoryId {
    #[cfg(unix)]
    id: (u64, u64),
    #[cfg(not(unix))]
    created: std::time::SystemTime,
}

fn directory(path: &Path) -> Result<DirectoryId, Error> {
    let meta = fs::symlink_metadata(path)?;
    if !meta.is_dir() || path.canonicalize()? != path {
        return Err(UNAVAILABLE);
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        Ok(DirectoryId {
            id: (meta.dev(), meta.ino()),
        })
    }
    #[cfg(not(unix))]
    Ok(DirectoryId {
        created: meta.created()?,
    })
}

#[derive(Debug)]
pub(super) struct Placement {
    home: PathBuf,
    identity: DirectoryId,
    downloaded: Option<DirectoryId>,
    pub(super) paths: BTreeMap<Key, PathBuf>,
}

fn free_destination(
    downloads: &Path,
    name: &str,
    id: &str,
    reserved: &BTreeSet<PathBuf>,
) -> Result<PathBuf, Error> {
    let name = name.trim().trim_end_matches('.');
    let fallback;
    let name = if valid_label(name) && name.len() <= 200 {
        name
    } else if valid_label(id) {
        id
    } else {
        fallback = format!("Pack-{id}");
        &fallback
    };
    for n in 1..=1024 {
        let path = if n == 1 {
            downloads.join(name)
        } else {
            downloads.join(format!("{name} ({n})"))
        };
        if !reserved.contains(&path) {
            match fs::symlink_metadata(&path) {
                Ok(_) => continue,
                Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(path),
                Err(e) => return Err(e.into()),
            }
        }
    }
    Err(Error::Invalid("No free folder for this sample pack."))
}

impl Plan {
    /// Only desktop review may authorize writes outside the catalog. A receipt is not a grant.
    pub(super) fn place_packs(mut self, selected: Option<&Path>) -> Result<Self, Error> {
        let mut paths = BTreeMap::new();
        // Missing packs may come back. Their receipts still own their original names.
        let mut reserved = self
            .previous
            .installed
            .iter()
            .filter_map(|item| item.sample_path.clone())
            .collect::<BTreeSet<_>>();
        let mut placement = None;
        let changes = self
            .packages()
            .iter()
            .map(|p| (&p.key, &p.name))
            .chain(self.removed().iter().map(|p| (&p.key, &p.name)));
        for (key, name) in changes.filter(|(key, _)| key.kind == Kind::SamplePack) {
            let prior = self.previous.installed.iter().find(|p| p.key == *key);
            // Updates of legacy catalog packs keep their original storage policy.
            if prior.is_some_and(|old| old.sample_path.is_none()) {
                continue;
            }
            let Some(home) = selected else {
                if prior.is_some() {
                    return Err(UNAVAILABLE);
                }
                continue;
            };
            let downloads = home.join(DOWNLOADS);
            let old_path = prior.and_then(Installed::sample_path);
            if old_path.is_some_and(|path| path.parent() != Some(&downloads)) {
                return Err(UNAVAILABLE);
            }
            if placement.is_none() {
                let identity = directory(home).map_err(|_| UNAVAILABLE)?;
                let downloaded = match directory(&downloads) {
                    Err(Error::Io(e)) if e.kind() == io::ErrorKind::NotFound => None,
                    result => Some(result?),
                };
                placement = Some(Placement {
                    home: home.to_owned(),
                    identity,
                    downloaded,
                    paths: BTreeMap::new(),
                });
            }
            let path = if let Some(path) = old_path {
                directory(path).map_err(|_| UNAVAILABLE)?;
                path.to_owned()
            } else {
                free_destination(&downloads, name, &key.id, &reserved)?
            };
            reserved.insert(path.clone());
            paths.insert(key.clone(), path);
        }
        if let Some(mut placement) = placement {
            placement.paths = paths;
            if placement.downloaded.is_some() {
                placement.check_duplicates()?;
            }
            self.packs = Some(Box::new(placement));
        }
        Ok(self)
    }

    pub fn sample_path(&self, key: &Key) -> Option<&Path> {
        self.packs.as_ref()?.paths.get(key).map(PathBuf::as_path)
    }
}

impl Placement {
    // A pack imported outside NDMS may have a different display name but the same Nota ID.
    fn check_duplicates(&self) -> Result<(), Error> {
        let downloads = self.home.join(DOWNLOADS);
        for entry in fs::read_dir(&downloads)? {
            let entry = entry?;
            if entry.file_name().to_string_lossy().starts_with('.') || !entry.file_type()?.is_dir()
            {
                continue;
            }
            let path = entry.path();
            if !path.canonicalize().is_ok_and(|canonical| canonical == path) {
                continue;
            }
            let Ok(marker) = source::regular_file(&path.join(MARKER)) else {
                continue;
            };
            let mut id = String::new();
            if marker.take(256).read_to_string(&mut id).is_ok()
                && self
                    .paths
                    .iter()
                    .any(|(key, target)| key.id == id.trim() && *target != path)
            {
                return Err(Error::Invalid(
                    "A pack with this ID already exists in Downloaded.",
                ));
            }
        }
        Ok(())
    }

    pub(super) fn open(&self, selected: Option<&Path>) -> Result<Downloads, Error> {
        if selected != Some(&self.home) || directory(&self.home)? != self.identity {
            return Err(UNAVAILABLE);
        }
        let path = self.home.join(DOWNLOADS);
        if self.downloaded.is_none() {
            fs::create_dir(&path)?;
        }
        let id = directory(&path)?;
        if self.downloaded.as_ref().is_some_and(|old| old != &id) {
            return Err(UNAVAILABLE);
        }
        #[cfg(target_os = "linux")]
        let handle = File::open(&path)?;
        #[cfg(target_os = "linux")]
        let anchor = {
            use std::os::fd::AsRawFd;
            let anchor = PathBuf::from(format!("/proc/self/fd/{}", handle.as_raw_fd()));
            if anchor.canonicalize()? != path || directory(&path)? != id {
                return Err(UNAVAILABLE);
            }
            anchor
        };
        #[cfg(not(target_os = "linux"))]
        let anchor = path.clone();
        Ok(Downloads {
            path,
            id,
            anchor,
            #[cfg(target_os = "linux")]
            _handle: handle,
        })
    }
}

pub(super) struct Downloads {
    path: PathBuf,
    id: DirectoryId,
    pub(super) anchor: PathBuf,
    #[cfg(target_os = "linux")]
    _handle: File,
}

impl Downloads {
    pub(super) fn publish(
        &self,
        placement: &Placement,
        previous: &[Installed],
        next: &[Installed],
        cancel: &Cancellation,
    ) -> Result<Moves, Error> {
        if directory(&self.path)? != self.id {
            return Err(UNAVAILABLE);
        }
        placement.check_duplicates()?;
        let mut moves = Moves::default();
        for (key, path) in &placement.paths {
            cancel.check()?;
            if directory(&self.path)? != self.id {
                return Err(UNAVAILABLE);
            }
            let target = self.anchor.join(path.file_name().ok_or(Error::Changed)?);
            if let Some(old) = previous.iter().find(|item| item.key == *key) {
                let retired = self.anchor.join(format!(
                    ".ndms-retired-{}-{}",
                    old.key.id,
                    old.directory.trim_start_matches(super::DIRECTORY_PREFIX)
                ));
                if !fs::symlink_metadata(&target)?.is_dir()
                    || fingerprint(&target, cancel)?
                        != old.primary_sha256.as_deref().ok_or(Error::Changed)?
                {
                    return Err(Error::Invalid(
                        "Pack contents changed. The folder was left intact.",
                    ));
                }
                moves.relocate(&target, &retired)?;
            }
            if let Some(item) = next.iter().find(|item| item.key == *key) {
                moves.relocate(&self.anchor.join(&item.directory), &target)?;
            }
        }
        payload::sync_dir(&self.anchor)?;
        if directory(&self.path)? != self.id {
            return Err(UNAVAILABLE);
        }
        Ok(moves)
    }
}

pub(super) fn mark(path: &Path, key: &Key, cancel: &Cancellation) -> Result<String, Error> {
    let mut marker = File::create_new(path.join(MARKER))?;
    marker.write_all(key.id.as_bytes())?;
    marker.sync_all()?;
    fingerprint(path, cancel)
}

// Include names, empty folders and file contents. A user addition, even an empty file,
// prevents a later update or removal from withdrawing their material.
fn fingerprint(root: &Path, cancel: &Cancellation) -> Result<String, Error> {
    let mut paths = BTreeSet::new();
    let mut folders = vec![root.to_owned()];
    while let Some(folder) = folders.pop() {
        for entry in fs::read_dir(folder)? {
            cancel.check()?;
            let entry = entry?;
            let path = entry.path();
            if paths.len() > payload::MAX_FILES * 12
                || path.strip_prefix(root).unwrap().components().count() > 12
            {
                return Err(Error::Changed);
            }
            if entry.file_type()?.is_dir() {
                folders.push(path.clone());
            }
            paths.insert(path);
        }
    }
    let mut hash = Sha256::new();
    let mut left = MAX_PACK_EXPANDED_BYTES + 96;
    for path in paths {
        let name = path
            .strip_prefix(root)
            .unwrap()
            .as_os_str()
            .as_encoded_bytes();
        hash.update((name.len() as u64).to_le_bytes());
        hash.update(name);
        let metadata = fs::symlink_metadata(&path)?;
        if metadata.is_dir() {
            hash.update(b"D");
        } else {
            hash.update(b"F");
            hash.update(metadata.len().to_le_bytes());
            left -= source::copy(
                &mut source::regular_file(&path)?,
                &mut hash,
                left,
                cancel,
                |_| {},
            )?;
        }
    }
    Ok(format!("{:x}", hash.finalize()))
}

#[derive(Default)]
pub(super) struct Moves(Vec<(PathBuf, PathBuf)>);

impl Moves {
    fn relocate(&mut self, from: &Path, to: &Path) -> io::Result<()> {
        rename_new(from, to)?;
        self.0.push((from.to_owned(), to.to_owned()));
        Ok(())
    }

    pub(super) fn commit(mut self) {
        self.0.clear();
    }
}

impl Drop for Moves {
    fn drop(&mut self) {
        for (from, to) in self.0.iter().rev() {
            let _ = rename_new(to, from);
        }
    }
}

#[cfg(any(target_os = "linux", target_os = "macos"))]
fn rename_new(from: &Path, to: &Path) -> io::Result<()> {
    use std::ffi::CString;
    use std::os::unix::ffi::OsStrExt;
    let from = CString::new(from.as_os_str().as_bytes())?;
    let to = CString::new(to.as_os_str().as_bytes())?;
    // SAFETY: both C strings live through the call, which does not retain the pointers.
    let status = unsafe {
        #[cfg(target_os = "linux")]
        {
            libc::syscall(
                libc::SYS_renameat2,
                libc::AT_FDCWD,
                from.as_ptr(),
                libc::AT_FDCWD,
                to.as_ptr(),
                libc::RENAME_NOREPLACE,
            )
        }
        #[cfg(target_os = "macos")]
        {
            libc::renamex_np(from.as_ptr(), to.as_ptr(), libc::RENAME_EXCL)
        }
    };
    if status == 0 {
        Ok(())
    } else {
        Err(io::Error::last_os_error())
    }
}

#[cfg(windows)]
fn rename_new(from: &Path, to: &Path) -> io::Result<()> {
    // Windows directory renames refuse an existing destination.
    fs::rename(from, to)
}

#[cfg(not(any(target_os = "linux", target_os = "macos", windows)))]
fn rename_new(_: &Path, _: &Path) -> io::Result<()> {
    Err(io::ErrorKind::Unsupported.into())
}
