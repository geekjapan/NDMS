// SPDX-License-Identifier: AGPL-3.0-only
//! Unpacks VST3 releases. Archives are only read: installer scripts never run.

use std::{
    collections::{BTreeMap, BTreeSet, btree_map},
    fs::File,
    io::{self, BufRead as _, BufReader, Read, Seek, SeekFrom},
    path::{Path, PathBuf},
};

use super::{MAX_FILES, create_file, folded_path, plugin_module, safe_path, valid_bundle_name};
use crate::{
    Cancellation, Error,
    catalog::{Asset, MAX_PACK_BYTES, MAX_PACK_EXPANDED_BYTES},
    source,
};

#[cfg(target_os = "macos")]
mod macos;

pub(super) const MAX_BUNDLES: usize = 64;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Format {
    Zip,
    Tar,
    Deb,
    DiskImage,
    Installer,
}

impl Format {
    /// The archive type of a file name or URL.
    pub(crate) fn of(name: &str) -> Option<Self> {
        let name = name.to_ascii_lowercase();
        let ends = |suffixes: &[&str]| suffixes.iter().any(|suffix| name.ends_with(suffix));
        if ends(&[".zip"]) {
            Some(Self::Zip)
        } else if ends(&[".tar", ".tar.gz", ".tgz", ".tar.xz", ".txz"]) {
            Some(Self::Tar)
        } else if ends(&[".deb"]) {
            Some(Self::Deb)
        } else if ends(&[".dmg"]) {
            Some(Self::DiskImage)
        } else if ends(&[".pkg"]) {
            Some(Self::Installer)
        } else {
            None
        }
    }

    fn outer(asset: &Asset) -> Option<Self> {
        if asset.archive == "tar" && asset.location.to_ascii_lowercase().ends_with(".bz2") {
            return None;
        }
        Self::of(&format!(".{}", asset.archive))
    }
}

pub(crate) fn opens_disk_image(asset: &Asset) -> bool {
    let inner = asset.inner.as_deref().and_then(Format::of);
    [Format::outer(asset), inner].contains(&Some(Format::DiskImage))
}

pub(crate) fn unavailable_reason(asset: &Asset) -> Option<&'static str> {
    let mut formats = vec![Format::outer(asset)];
    if let Some(inner) = &asset.inner {
        if safe_path(inner).is_err() {
            return Some("The nested archive must have a safe path");
        }
        formats.push(Format::of(inner));
    }
    if asset.root.is_some() || formats.contains(&None) {
        return Some("This plug-in archive type is not supported");
    }
    if !cfg!(target_os = "macos")
        && formats
            .iter()
            .any(|format| matches!(format, Some(Format::DiskImage | Format::Installer)))
    {
        return Some("This plug-in archive can only be opened on macOS");
    }
    declared_bundles(asset)
        .is_none()
        .then_some("Declare VST3 directory bundles with unique, safe .vst3 paths")
}

fn declared_bundles(asset: &Asset) -> Option<Vec<Bundle>> {
    let mut names = BTreeSet::new();
    let mut bundles: Vec<Bundle> = Vec::new();
    if !(1..=MAX_BUNDLES).contains(&asset.bundles.len()) {
        return None;
    }
    for path in &asset.bundles {
        let path = safe_path(path).ok()?;
        let name = path.file_name()?.to_str()?.to_owned();
        if !valid_bundle_name(&name)
            || !names.insert(folded_path(Path::new(&name)))
            || bundles
                .iter()
                .any(|other| other.path.starts_with(&path) || path.starts_with(&other.path))
        {
            return None;
        }
        bundles.push(Bundle {
            module: path.join(plugin_module(&name)?),
            path,
            name,
            complete: false,
        });
    }
    Some(bundles)
}

/// Copies the declared bundles into `dir` and returns their names in catalog order.
pub(super) fn stage(
    asset: &Asset,
    archive: File,
    dir: &Path,
    cancel: &Cancellation,
) -> Result<Vec<String>, Error> {
    let mut format = Format::outer(asset).ok_or(Error::Unavailable)?;
    let mut archive = archive;
    if let Some(inner) = &asset.inner {
        let mut outer = Tree::new(dir, Wanted::Archive(safe_path(inner)?, None));
        outer.read(format, archive, cancel)?;
        let Wanted::Archive(_, Some(mut nested)) = outer.wanted else {
            return Err(Error::Invalid("The download has no such nested archive"));
        };
        nested.rewind()?;
        archive = nested;
        format = Format::of(inner).ok_or(Error::Unavailable)?;
    }
    let bundles = declared_bundles(asset).ok_or(Error::Unavailable)?;
    let mut tree = Tree::new(dir, Wanted::Bundles(bundles));
    tree.read(format, archive, cancel)?;
    let Wanted::Bundles(bundles) = tree.wanted else {
        return Err(Error::Unavailable);
    };
    if bundles.iter().any(|bundle| !bundle.complete) {
        return Err(Error::Invalid(
            "VST3 archive has no module for this platform",
        ));
    }
    Ok(bundles.into_iter().map(|bundle| bundle.name).collect())
}

struct Bundle {
    path: PathBuf,
    module: PathBuf,
    name: String,
    complete: bool,
}

enum Wanted {
    Archive(PathBuf, Option<File>),
    Bundles(Vec<Bundle>),
}

enum Entry {
    Directory,
    File(u64),
    Other,
}

/// Every entry is checked, including those that are not installed.
struct Tree<'a> {
    dir: &'a Path,
    wanted: Wanted,
    names: BTreeSet<String>,
    paths: BTreeMap<String, (PathBuf, bool)>,
    bytes: u64,
}

impl<'a> Tree<'a> {
    fn new(dir: &'a Path, wanted: Wanted) -> Self {
        Self {
            dir,
            wanted,
            names: BTreeSet::new(),
            paths: BTreeMap::new(),
            bytes: 0,
        }
    }

    fn read(&mut self, format: Format, file: File, cancel: &Cancellation) -> Result<(), Error> {
        match format {
            Format::Zip => self.read_zip(file, cancel),
            Format::Tar => self.read_tar(file, cancel),
            Format::Deb => self.read_tar(deb_data(file)?, cancel),
            #[cfg(target_os = "macos")]
            Format::DiskImage | Format::Installer => macos::read(self, format, file, cancel),
            #[cfg(not(target_os = "macos"))]
            Format::DiskImage | Format::Installer => Err(Error::Unavailable),
        }
    }

    fn read_zip(&mut self, file: File, cancel: &Cancellation) -> Result<(), Error> {
        let raw = file.try_clone()?;
        let mut zip = zip::ZipArchive::new(file)?;
        if zip.len() > MAX_FILES {
            return Err(Error::Invalid("Archive contains too many entries"));
        }
        check_zip(&mut zip, raw, cancel)?;
        for index in 0..zip.len() {
            cancel.check()?;
            let mut item = zip.by_index(index)?;
            // Some ZIP files made on Windows separate folders with backslashes.
            let name = std::str::from_utf8(item.name_raw())
                .map_err(|_| Error::Invalid("ZIP paths must use UTF-8"))?
                .replace('\\', "/");
            let special = item.is_symlink()
                || item
                    .unix_mode()
                    .is_some_and(|mode| !matches!(mode & 0o170000, 0 | 0o040000 | 0o100000));
            let entry = if special {
                Entry::Other
            } else if name.ends_with('/') {
                if item.size() != 0 {
                    return Err(Error::Invalid("A plug-in ZIP directory has file data"));
                }
                Entry::Directory
            } else {
                Entry::File(item.size())
            };
            self.add(&name, entry, &mut item, cancel)?;
        }
        Ok(())
    }

    fn read_tar(&mut self, file: impl Read, cancel: &Cancellation) -> Result<(), Error> {
        let mut file = BufReader::new(file);
        let start = file.fill_buf()?;
        let data: Box<dyn Read + '_> = if start.starts_with(b"\x1f\x8b") {
            Box::new(flate2::bufread::MultiGzDecoder::new(file))
        } else if start.starts_with(b"\xfd7zXZ\0") {
            Box::new(lzma_rust2::XzReader::new_mem_limit(file, true, 256 * 1024))
        } else if start.starts_with(b"\x28\xb5\x2f\xfd") {
            Box::new(
                ruzstd::decoding::StreamingDecoder::new(file)
                    .map_err(|_| Error::Invalid("The Zstandard data is damaged"))?,
            )
        } else if start.starts_with(b"BZh") {
            return Err(Error::Invalid("bzip2 archives are not supported"));
        } else {
            Box::new(file)
        };
        let mut tar = tar::Archive::new(Bounded {
            data,
            left: MAX_PACK_EXPANDED_BYTES + MAX_PACK_BYTES,
        });
        for item in tar.entries()? {
            cancel.check()?;
            let mut item = item?;
            let kind = item.header().entry_type();
            if kind.is_pax_global_extensions() {
                continue;
            }
            let name = String::from_utf8(item.path_bytes().into_owned())
                .map_err(|_| Error::Invalid("Archive paths must use UTF-8"))?;
            let name = name.strip_prefix("./").unwrap_or(&name);
            if kind.is_dir() && matches!(name, "" | ".") {
                continue;
            }
            let entry = if kind.is_dir() {
                Entry::Directory
            } else if kind.is_file() {
                Entry::File(item.size())
            } else {
                Entry::Other
            };
            self.add(name, entry, &mut item, cancel)?;
        }
        Ok(())
    }

    fn add(
        &mut self,
        name: &str,
        entry: Entry,
        data: &mut dyn Read,
        cancel: &Cancellation,
    ) -> Result<(), Error> {
        let path = safe_path(name.trim_end_matches('/'))?;
        if !self.names.insert(folded_path(&path)) {
            return Err(Error::Invalid(
                "Archive has duplicate or case-colliding paths",
            ));
        }
        if self.names.len() > MAX_FILES {
            return Err(Error::Invalid("Archive contains too many entries"));
        }
        let size = match entry {
            Entry::Other => {
                return Err(Error::Invalid(
                    "Links and special files are forbidden in packages",
                ));
            }
            Entry::Directory => None,
            Entry::File(size) => Some(size),
        };
        self.check_path(&path, size.is_none())?;
        let Some(size) = size else { return Ok(()) };
        self.bytes = size
            .checked_add(self.bytes)
            .filter(|bytes| *bytes <= MAX_PACK_EXPANDED_BYTES)
            .ok_or(Error::Invalid("Expanded package exceeds its size limit"))?;
        let mut output = match &mut self.wanted {
            Wanted::Archive(wanted, found) => {
                if path != *wanted {
                    return Ok(());
                }
                found.insert(tempfile::tempfile_in(self.dir)?).try_clone()?
            }
            Wanted::Bundles(bundles) => {
                let Some((bundle, relative)) = bundles.iter_mut().find_map(|bundle| {
                    let relative = path.strip_prefix(&bundle.path).ok()?.to_owned();
                    Some((bundle, relative))
                }) else {
                    return Ok(());
                };
                bundle.complete |= path == bundle.module && size != 0;
                create_file(self.dir, &Path::new(&bundle.name).join(relative))?
            }
        };
        if source::copy(data, &mut output, size, cancel, |_| {})? != size {
            return Err(Error::Invalid("Extracted plug-in file has the wrong size"));
        }
        output.sync_all()?;
        Ok(())
    }

    fn check_path(&mut self, path: &Path, directory: bool) -> Result<(), Error> {
        for prefix in path
            .ancestors()
            .take_while(|prefix| !prefix.as_os_str().is_empty())
        {
            let is_dir = prefix != path || directory;
            let normalized = folded_path(prefix);
            // A Windows VST3 package uses a same-named .vst3 file as its binary.
            if let Wanted::Bundles(bundles) = &self.wanted
                && normalized.ends_with(".vst3")
                && !bundles.iter().any(|bundle| {
                    prefix
                        == if is_dir {
                            &*bundle.path
                        } else {
                            &*bundle.module
                        }
                })
            {
                return Err(Error::Invalid(
                    "Archive must contain exactly the declared VST3 directory bundles",
                ));
            }
            match self.paths.entry(normalized) {
                btree_map::Entry::Vacant(entry) => {
                    entry.insert((prefix.to_owned(), is_dir));
                }
                btree_map::Entry::Occupied(entry) => {
                    let (prior, prior_is_dir) = entry.get();
                    if prior != prefix || *prior_is_dir != is_dir {
                        return Err(Error::Invalid("Archive has conflicting path components"));
                    }
                }
            }
        }
        Ok(())
    }

    /// Reads only the wanted paths of a mounted image or an expanded installer.
    #[cfg(any(target_os = "macos", test))]
    fn read_folder(&mut self, root: &Path, cancel: &Cancellation) -> Result<(), Error> {
        let mut pending = match &self.wanted {
            Wanted::Archive(path, _) => vec![path.clone()],
            Wanted::Bundles(bundles) => bundles.iter().map(|bundle| bundle.path.clone()).collect(),
        };
        for parent in pending
            .iter()
            .flat_map(|path| path.ancestors().skip(1))
            .map(|parent| root.join(parent))
        {
            if !std::fs::symlink_metadata(parent)?.is_dir() {
                return Err(Error::Invalid("Archive has conflicting path components"));
            }
        }
        while let Some(path) = pending.pop() {
            cancel.check()?;
            let name = path
                .to_str()
                .ok_or(Error::Invalid("Archive paths must use UTF-8"))?;
            let name = name.replace(std::path::MAIN_SEPARATOR, "/");
            let full = root.join(&path);
            let kind = std::fs::symlink_metadata(&full)?.file_type();
            if kind.is_dir() {
                self.add(&name, Entry::Directory, &mut io::empty(), cancel)?;
                for item in std::fs::read_dir(full)? {
                    pending.push(path.join(item?.file_name()));
                }
            } else if kind.is_file() {
                let mut file = source::regular_file(&full)?;
                let size = file.metadata()?.len();
                self.add(&name, Entry::File(size), &mut file, cancel)?;
            } else {
                self.add(&name, Entry::Other, &mut io::empty(), cancel)?;
            }
        }
        Ok(())
    }
}

/// Limits headers and skipped files too, not only the files that are installed.
struct Bounded<R> {
    data: R,
    left: u64,
}

impl<R: Read> Read for Bounded<R> {
    fn read(&mut self, buffer: &mut [u8]) -> io::Result<usize> {
        let count = self.data.read(buffer)?;
        self.left = self
            .left
            .checked_sub(count as u64)
            .ok_or_else(|| io::Error::other("Expanded package exceeds its size limit"))?;
        Ok(count)
    }
}

/// A .deb is an `ar` archive whose files are in its data.tar member.
fn deb_data(mut file: File) -> Result<impl Read, Error> {
    const DAMAGED: Error = Error::Invalid("The .deb package is damaged");
    let mut magic = [0; 8];
    file.read_exact(&mut magic)?;
    if &magic != b"!<arch>\n" {
        return Err(DAMAGED);
    }
    let mut header = [0; 60];
    loop {
        file.read_exact(&mut header)?;
        let header = std::str::from_utf8(&header).map_err(|_| DAMAGED)?;
        let size = header
            .get(48..58)
            .filter(|_| header.ends_with("`\n"))
            .and_then(|size| size.trim().parse::<u32>().ok())
            .ok_or(DAMAGED)?;
        if header.starts_with("data.tar") {
            return Ok(file.take(size.into()));
        }
        file.seek(SeekFrom::Current(i64::from(size) + i64::from(size % 2)))?;
    }
}

fn check_zip(
    zip: &mut zip::ZipArchive<File>,
    mut file: File,
    cancel: &Cancellation,
) -> Result<(), Error> {
    if zip.offset() != 0 {
        return Err(Error::Invalid("VST3 requires a standalone ZIP archive"));
    }
    // zip 6 collapses exact central-directory duplicates before exposing entries.
    let inconsistent = Error::Invalid("VST3 ZIP has duplicate or inconsistent directory entries");
    let central_start = zip.central_directory_start();
    let mut next = central_start;
    let mut ranges = Vec::with_capacity(zip.len());
    let invalid_file = Error::Invalid("VST3 ZIP contains overlapping or inconsistent files");
    for index in 0..zip.len() {
        cancel.check()?;
        let entry = zip.by_index_raw(index)?;
        if entry.central_header_start() != next {
            return Err(inconsistent);
        }
        let Some(end) = entry.data_start().checked_add(entry.compressed_size()) else {
            return Err(invalid_file);
        };
        if end > central_start {
            return Err(invalid_file);
        }
        ranges.push((entry.header_start(), end));
        // The six bytes at offset 28 are the filename, extra field and comment lengths.
        file.seek(SeekFrom::Start(next + 28))?;
        let mut lengths = [0; 6];
        file.read_exact(&mut lengths)?;
        next += 46
            + lengths
                .chunks_exact(2)
                .map(|bytes| u16::from_le_bytes([bytes[0], bytes[1]]) as u64)
                .sum::<u64>();
    }
    file.seek(SeekFrom::Start(next))?;
    let mut signature = [0; 4];
    file.read_exact(&mut signature)?;
    if !matches!(&signature, b"PK\x05\x06" | b"PK\x06\x06") {
        return Err(inconsistent);
    }
    ranges.sort_unstable();
    if ranges.windows(2).any(|pair| pair[0].1 > pair[1].0) {
        return Err(invalid_file);
    }
    Ok(())
}

#[cfg(test)]
mod tests;
