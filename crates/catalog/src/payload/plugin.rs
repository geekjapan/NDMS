// SPDX-License-Identifier: AGPL-3.0-only
//! Unpacks VST3 releases. Archives are only read: installer scripts never run.

use std::{
    cell::Cell,
    collections::{BTreeMap, BTreeSet, VecDeque, btree_map},
    fs::{self, File},
    io::{self, BufRead as _, BufReader, Read, Seek, SeekFrom},
    path::{Path, PathBuf},
};

use super::{
    MAX_BUNDLE_BYTES, MAX_FILES, Metered, create_file, folded_path, open_zip, plugin_module,
    safe_path, valid_bundle_name,
};
use serde::{Deserialize, Serialize};

use crate::{
    Cancellation, Error,
    catalog::{Asset, MAX_PACK_BYTES, MAX_PACK_EXPANDED_BYTES},
    source,
};

mod bzip2;
#[cfg(target_os = "macos")]
mod macos;

pub(super) const MAX_BUNDLES: usize = 64;
/// The names and links before an entry. The tar crate keeps each of them in memory.
const MAX_TAR_HEADERS: u64 = 1 << 20;
const MAX_LINKS: usize = 1024;
const MAX_LINKS_PER_PATH: usize = 32;
const FORBIDDEN: Error = Error::Invalid("Links and special files are forbidden in packages");
const UNSAFE_LINK: Error = Error::Invalid("A link leaves its VST3 bundle or leads nowhere");
const UNDECLARED: Error =
    Error::Invalid("Archive must contain exactly the declared VST3 directory bundles");

/// Links, special files and undeclared VST3 bundles that an archive has beside its declared
/// bundles. They are never extracted.
#[derive(Clone, Debug, Default, Deserialize, PartialEq, Eq, Serialize)]
pub struct Skipped {
    pub count: usize,
    /// The first few names, for the user.
    pub names: Vec<String>,
}

impl Skipped {
    pub(crate) const MAX_NAMES: usize = 5;

    pub fn is_empty(&self) -> bool {
        self.count == 0
    }

    fn add(&mut self, path: &Path) {
        self.count += 1;
        if self.names.len() < Self::MAX_NAMES {
            self.names.push(path.display().to_string());
        }
    }
}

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
        } else if ends(&[".tar", ".tar.gz", ".tgz", ".tar.xz", ".txz", ".tar.bz2"]) {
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
        Self::of(&format!(".{}", asset.archive))
    }
}

/// Sample packs come as ZIP or tar archives, as `SampleIndex.ParsePack` in Nota expects.
pub(crate) fn opens_pack(asset: &Asset) -> bool {
    matches!(&*asset.archive, "zip" | "tar") && Format::outer(asset).is_some()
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
            bytes: 0,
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
) -> Result<(Vec<String>, Skipped), Error> {
    let mut format = Format::outer(asset).ok_or(Error::Unavailable)?;
    let mut archive = archive;
    let mut skipped = Skipped::default();
    if let Some(inner) = &asset.inner {
        let mut outer = Tree::new(dir, Wanted::Archive(safe_path(inner)?, None));
        outer.read(format, archive, cancel)?;
        let Wanted::Archive(_, Some(mut nested)) = outer.wanted else {
            return Err(Error::Invalid("The download has no such nested archive"));
        };
        nested.rewind()?;
        archive = nested;
        format = Format::of(inner).ok_or(Error::Unavailable)?;
        skipped = outer.skipped;
    }
    let bundles = declared_bundles(asset).ok_or(Error::Unavailable)?;
    let mut tree = Tree::new(dir, Wanted::Bundles(bundles));
    tree.skipped = skipped;
    tree.read(format, archive, cancel)?;
    tree.create_links()?;
    let Wanted::Bundles(bundles) = tree.wanted else {
        return Err(Error::Unavailable);
    };
    if bundles.iter().any(|bundle| !bundle.complete) {
        return Err(Error::Invalid(
            "VST3 archive has no module for this platform",
        ));
    }
    let names = bundles.into_iter().map(|bundle| bundle.name).collect();
    Ok((names, tree.skipped))
}

struct Bundle {
    path: PathBuf,
    module: PathBuf,
    name: String,
    bytes: u64,
    complete: bool,
}

enum Wanted {
    Archive(PathBuf, Option<File>),
    Bundles(Vec<Bundle>),
}

pub(super) enum Entry {
    Directory,
    File(u64),
    Link(String),
    Other,
}

impl Entry {
    fn link(target: &[u8]) -> Self {
        std::str::from_utf8(target).map_or(Self::Other, |target| Self::Link(target.to_owned()))
    }
}

/// Reads a plain or compressed tar archive. The size of the whole stream is bounded.
pub(super) fn each_in_tar(
    file: impl Read,
    cancel: &Cancellation,
    mut add: impl FnMut(&str, Entry, &mut dyn Read) -> Result<(), Error>,
) -> Result<(), Error> {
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
        Box::new(bzip2::Decoder::new(file))
    } else {
        Box::new(file)
    };
    let headers_end = Cell::new(MAX_TAR_HEADERS);
    let mut tar = tar::Archive::new(Bounded {
        data,
        left: MAX_PACK_EXPANDED_BYTES + MAX_PACK_BYTES,
        at: 0,
        headers_end: &headers_end,
        cancel,
    });
    for item in tar.entries()? {
        cancel.check()?;
        let mut item = item?;
        let kind = item.header().entry_type();
        let stored = if !kind.is_gnu_sparse() {
            item.size()
        } else if item.pax_extensions()?.is_none() {
            item.header().entry_size()?
        } else {
            0
        };
        let next = item.raw_file_position().saturating_add(stored);
        headers_end.set(u64::MAX);
        add_tar_item(&mut item, kind, &mut add)?;
        headers_end.set(next.saturating_add(MAX_TAR_HEADERS));
    }
    Ok(())
}

fn add_tar_item(
    item: &mut tar::Entry<'_, impl Read>,
    kind: tar::EntryType,
    add: &mut impl FnMut(&str, Entry, &mut dyn Read) -> Result<(), Error>,
) -> Result<(), Error> {
    if kind.is_pax_global_extensions() {
        return Ok(());
    }
    let name = String::from_utf8(item.path_bytes().into_owned())
        .map_err(|_| Error::Invalid("Archive paths must use UTF-8"))?;
    let name = name.strip_prefix("./").unwrap_or(&name);
    if kind.is_dir() && matches!(name, "" | ".") {
        return Ok(());
    }
    let entry = if kind.is_dir() {
        Entry::Directory
    } else if kind.is_file() {
        Entry::File(item.size())
    } else if kind.is_symlink() {
        item.link_name_bytes()
            .map_or(Entry::Other, |target| Entry::link(&target))
    } else {
        Entry::Other
    };
    add(name, entry, item)
}

/// Every path is checked, including those that are not installed.
struct Tree<'a> {
    dir: &'a Path,
    wanted: Wanted,
    names: BTreeSet<String>,
    paths: BTreeMap<String, (PathBuf, bool)>,
    /// Links by their place under `dir`. They are created after every file is written.
    links: BTreeMap<PathBuf, String>,
    skipped: Skipped,
    undeclared: BTreeSet<PathBuf>,
    /// Only Windows loads a VST3 that is one file, as JUCE's `getDLLFileFromBundle` does.
    single_file: bool,
    bytes: u64,
}

impl<'a> Tree<'a> {
    fn new(dir: &'a Path, wanted: Wanted) -> Self {
        Self {
            dir,
            wanted,
            names: BTreeSet::new(),
            paths: BTreeMap::new(),
            links: BTreeMap::new(),
            skipped: Skipped::default(),
            undeclared: BTreeSet::new(),
            single_file: cfg!(windows),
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
        let mut zip = open_zip(file)?;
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
            let special = item
                .unix_mode()
                .is_some_and(|mode| !matches!(mode & 0o170000, 0 | 0o040000 | 0o100000));
            let entry = if item.is_symlink() && item.size() <= 4096 {
                let mut target = Vec::new();
                item.read_to_end(&mut target)?;
                Entry::link(&target)
            } else if special {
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
        each_in_tar(file, cancel, |name, entry, data| {
            self.add(name, entry, data, cancel)
        })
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
        let place = match &self.wanted {
            Wanted::Archive(wanted, _) => (path == *wanted).then_some(0),
            Wanted::Bundles(bundles) => bundles
                .iter()
                .position(|bundle| path.starts_with(&bundle.path)),
        };
        let undeclared = self.check_path(&path, matches!(entry, Entry::Directory), place)?;
        if let Entry::File(size) = entry {
            self.bytes = size
                .checked_add(self.bytes)
                .filter(|bytes| *bytes <= MAX_PACK_EXPANDED_BYTES)
                .ok_or(Error::Invalid("Expanded package exceeds its size limit"))?;
        }
        if let Some(bundle) = undeclared {
            if self.undeclared.insert(bundle.clone()) {
                self.skipped.add(&bundle);
            }
            return Ok(());
        }
        let Some(place) = place else {
            if matches!(entry, Entry::Link(_) | Entry::Other) {
                self.skipped.add(&path);
            }
            return Ok(());
        };
        let (target, size) = match (&mut self.wanted, entry) {
            (Wanted::Archive(_, found), Entry::File(size)) => (
                found.insert(tempfile::tempfile_in(self.dir)?).try_clone()?,
                size,
            ),
            (Wanted::Archive(..), Entry::Directory) => return Ok(()),
            (Wanted::Bundles(bundles), entry) => {
                let bundle = &mut bundles[place];
                let relative = path
                    .strip_prefix(&bundle.path)
                    .map_err(|_| Error::Unavailable)?;
                let mut target = PathBuf::from(&bundle.name);
                if !relative.as_os_str().is_empty() {
                    target.push(relative);
                }
                match entry {
                    Entry::Directory => {
                        fs::create_dir_all(self.dir.join(target))?;
                        return Ok(());
                    }
                    Entry::File(size) => {
                        bundle.bytes += size;
                        if bundle.bytes > MAX_BUNDLE_BYTES {
                            return Err(Error::Invalid(
                                "A VST3 bundle is larger than NDMS can approve",
                            ));
                        }
                        let module = path == bundle.module || relative.as_os_str().is_empty();
                        bundle.complete |= module && size != 0;
                        (create_file(self.dir, &target)?, size)
                    }
                    Entry::Link(link) if !relative.as_os_str().is_empty() => {
                        link_parts(&link)?;
                        self.links.insert(target, link);
                        if self.links.len() > MAX_LINKS {
                            return Err(Error::Invalid("A VST3 bundle has too many links"));
                        }
                        return Ok(());
                    }
                    Entry::Link(_) | Entry::Other => return Err(FORBIDDEN),
                }
            }
            (Wanted::Archive(..), _) => return Err(FORBIDDEN),
        };
        let mut output = target;
        if source::copy(data, &mut output, size, cancel, |_| {})? != size {
            return Err(Error::Invalid("Extracted plug-in file has the wrong size"));
        }
        output.sync_all()?;
        Ok(())
    }

    /// Returns the undeclared VST3 bundle that holds this path, if it is not in a declared one.
    fn check_path(
        &mut self,
        path: &Path,
        directory: bool,
        place: Option<usize>,
    ) -> Result<Option<PathBuf>, Error> {
        let mut undeclared = None;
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
                    prefix == bundle.path && (is_dir || self.single_file)
                        || prefix == bundle.module && !is_dir
                })
            {
                if place.is_some() {
                    return Err(UNDECLARED);
                }
                undeclared = Some(prefix.to_owned());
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
        Ok(undeclared)
    }

    /// Follows every link through the files that were written, then creates the links.
    fn create_links(&mut self) -> Result<(), Error> {
        for link in self.links.keys() {
            let folder = link.parent().ok_or(Error::Unavailable)?;
            fs::create_dir_all(self.dir.join(folder))?;
        }
        let mut targets = BTreeMap::new();
        for link in self.links.keys() {
            targets.insert(link, self.resolve(link)?);
        }
        // A link is on a cycle if following the links below its target never ends.
        while !targets.is_empty() {
            let before = targets.len();
            let endless: BTreeSet<_> = targets
                .iter()
                .filter(|(_, target)| {
                    let below = targets.range::<PathBuf, _>(*target..).next();
                    below.is_some_and(|(link, _)| link.starts_with(target))
                })
                .map(|(link, _)| *link)
                .collect();
            if endless.len() == before {
                return Err(UNSAFE_LINK);
            }
            targets.retain(|link, _| endless.contains(link));
        }
        #[cfg(unix)]
        for (link, target) in &self.links {
            std::os::unix::fs::symlink(target, self.dir.join(link))?;
        }
        // Windows approval refuses reparse points, and creating links needs a privilege there.
        #[cfg(not(unix))]
        if !self.links.is_empty() {
            return Err(Error::Invalid(
                "This VST3 bundle contains links, which NDMS cannot install on Windows",
            ));
        }
        Ok(())
    }

    /// The approval snapshot follows the same rule. See `resolve_bundle_links`.
    fn resolve(&self, link: &Path) -> Result<PathBuf, Error> {
        let mut current = link.parent().ok_or(UNSAFE_LINK)?.to_owned();
        let mut remaining = link_parts(&self.links[link])?;
        let mut followed = 0;
        while let Some(part) = remaining.pop_front() {
            match &*part {
                "." => {}
                // The first component names the bundle, which a link must not leave.
                ".." if current.components().count() > 1 => {
                    current.pop();
                }
                ".." => return Err(UNSAFE_LINK),
                _ => {
                    current.push(&part);
                    if let Some(target) = self.links.get(&current) {
                        current.pop();
                        followed += 1;
                        if followed > MAX_LINKS_PER_PATH {
                            return Err(UNSAFE_LINK);
                        }
                        let mut next = link_parts(target)?;
                        next.append(&mut remaining);
                        remaining = next;
                        continue;
                    }
                    let kind = fs::symlink_metadata(self.dir.join(&current))
                        .map_err(|_| UNSAFE_LINK)?
                        .file_type();
                    if !(kind.is_dir() || kind.is_file() && remaining.is_empty()) {
                        return Err(UNSAFE_LINK);
                    }
                }
            }
        }
        Ok(current)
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
                let entry = if kind.is_symlink() {
                    Entry::link(std::fs::read_link(&full)?.as_os_str().as_encoded_bytes())
                } else {
                    Entry::Other
                };
                self.add(&name, entry, &mut io::empty(), cancel)?;
            }
        }
        Ok(())
    }
}

/// Absolute targets have an empty first part, which is unsafe.
fn link_parts(target: &str) -> Result<VecDeque<String>, Error> {
    let target = target.strip_suffix('/').unwrap_or(target);
    let parts: VecDeque<_> = target.split('/').map(str::to_owned).collect();
    let safe = |part: &String| matches!(&**part, "." | "..") || safe_path(part).is_ok();
    if parts.len() > MAX_LINKS_PER_PATH || !parts.iter().all(safe) {
        return Err(UNSAFE_LINK);
    }
    Ok(parts)
}

/// Limits headers and skipped files too, not only the files that are installed.
struct Bounded<'a, R> {
    data: R,
    left: u64,
    at: u64,
    /// Where the headers of the next entry must have ended. No limit while an entry is read.
    headers_end: &'a Cell<u64>,
    cancel: &'a Cancellation,
}

impl<R: Read> Read for Bounded<'_, R> {
    fn read(&mut self, buffer: &mut [u8]) -> io::Result<usize> {
        let between = self.headers_end.get() != u64::MAX;
        if between && self.cancel.check().is_err() {
            return Err(io::Error::other("Cancelled"));
        }
        let count = self.data.read(buffer)?;
        self.at += count as u64;
        if between && self.at > self.headers_end.get() {
            return Err(io::Error::other("An archive header exceeds its size limit"));
        }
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
    zip: &mut zip::ZipArchive<Metered>,
    mut file: File,
    cancel: &Cancellation,
) -> Result<(), Error> {
    if zip.offset() != 0 {
        return Err(Error::Invalid("VST3 requires a standalone ZIP archive"));
    }
    // zip collapses exact central-directory duplicates before exposing entries.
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
        let Some(end) = entry
            .data_start()
            .and_then(|start| start.checked_add(entry.compressed_size()))
        else {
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
