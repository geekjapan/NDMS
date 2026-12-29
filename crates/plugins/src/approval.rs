// SPDX-License-Identifier: AGPL-3.0-only

use crate::{BinaryFormat, PluginError};
use rustix::fs::{self as at, AtFlags, Dir, FileType, Mode, OFlags};
use sha2::{Digest, Sha256};
use std::collections::{BTreeMap, VecDeque};
use std::ffi::{OsStr, OsString};
use std::fs::{self, File, Metadata};
use std::io::{self, Read, Write};
use std::os::unix::{
    ffi::OsStrExt,
    fs::{MetadataExt, PermissionsExt},
};
use std::path::{Component, Path, PathBuf};
use std::sync::Arc;
use tempfile::TempDir;

#[cfg(all(test, target_os = "linux"))]
mod au_effect;

const MAX_BYTES: u64 = 512 * 1024 * 1024;
const MAX_ENTRIES: usize = 8_192;
const MAX_DEPTH: usize = 24;
const MAX_RELATIVE_BYTES: usize = 4_096;
const MAX_SYMLINKS_PER_PATH: usize = 32;

const INVALID_ARTIFACT: &str = "select a plugin artifact matching its format";
const UNSAFE_ENTRY: &str =
    "plugin artifact contains an unsafe symbolic link, special file, or external mount";
const LIMIT: &str = "plugin artifact exceeds the snapshot size, file count, or nesting limit";
const CHANGED_SOURCE: &str = "selected plugin artifact changed; select and approve it again";
const CHANGED_SNAPSHOT: &str = "approved plugin snapshot changed; select and approve it again";

/// A filesystem snapshot awaiting an explicit confirmation of its source and digest.
#[derive(Debug)]
pub struct StagedBinary {
    selection: Selection,
}

/// In-memory authority for one exact plugin artifact. Clones keep its snapshot alive.
#[derive(Clone, Debug)]
pub struct ApprovedBinary {
    selection: Arc<Selection>,
}

impl StagedBinary {
    fn source_kind(format: BinaryFormat, source: &Path) -> Result<Kind, PluginError> {
        Ok(match (format, source.extension().and_then(OsStr::to_str)) {
            #[cfg(any(target_os = "macos", all(test, target_os = "linux")))]
            (BinaryFormat::Au, Some("component")) => Kind::Directory,
            #[cfg(target_os = "macos")]
            (BinaryFormat::Vst2, Some("vst")) => Kind::Directory,
            (BinaryFormat::Vst3, Some("vst3")) => Kind::Directory,
            (BinaryFormat::Vst2, Some("dylib" | "so" | "dll")) => Kind::File,
            _ => return Err(invalid(INVALID_ARTIFACT)),
        })
    }

    /// Recheck catalog metadata without copying the artifact or granting launch permission.
    pub fn source_digest(format: BinaryFormat, source: &Path) -> Result<[u8; 32], PluginError> {
        let kind = Self::source_kind(format, source)?;
        Ok(inspect_path(source, kind, false)?.digest)
    }

    /// Copies the selected artifact into a private read-only snapshot. This does not execute it.
    pub fn stage(format: BinaryFormat, path: &Path) -> Result<Self, PluginError> {
        let name = path.file_name().ok_or(invalid(INVALID_ARTIFACT))?;
        let parent = path.parent().ok_or(invalid(INVALID_ARTIFACT))?;
        let parent = if parent.as_os_str().is_empty() {
            Path::new(".")
        } else {
            parent
        };
        let source = fs::canonicalize(parent)?.join(name);
        if source.to_str().is_none() {
            return Err(invalid("plugin path cannot be sent to the worker as UTF-8"));
        }
        let kind = Self::source_kind(format, &source)?;
        let parent = open_absolute_directory(source.parent().ok_or(invalid(INVALID_ARTIFACT))?)?;
        let (source_file, actual_kind) = open_entry(&parent, name)?;
        if kind != actual_kind {
            return Err(invalid(INVALID_ARTIFACT));
        }

        let scratch = fs::canonicalize(std::env::temp_dir())?;
        if scratch.starts_with(&source) {
            return Err(invalid(
                "plugin snapshot directory is inside the selected bundle",
            ));
        }
        let directory = tempfile::Builder::new()
            .prefix("ndms-plugin-")
            .permissions(fs::Permissions::from_mode(0o700))
            .tempdir_in(scratch)?;
        let root = open_absolute_directory(directory.path())?;
        let snapshot = PrivateSnapshot { root, directory };
        let staged_path = snapshot.directory.path().join(name);
        if staged_path.to_str().is_none() {
            return Err(invalid(
                "plugin snapshot path cannot be sent to the worker as UTF-8",
            ));
        }
        let selected = Tree::inspect(source_file, kind, Some((&snapshot.root, name)), false)?;
        let (staged_file, staged_kind) = open_entry(&snapshot.root, name)?;
        let staged = Tree::inspect(staged_file, staged_kind, None, true)?;
        if kind != staged_kind || selected.digest != staged.digest {
            return Err(invalid(CHANGED_SNAPSHOT));
        }

        Ok(Self {
            selection: Selection {
                format,
                source,
                selected,
                staged,
                staged_path,
                snapshot,
                kind,
            },
        })
    }

    pub fn source_path(&self) -> &Path {
        &self.selection.source
    }

    pub fn digest(&self) -> [u8; 32] {
        self.selection.selected.digest
    }

    pub fn format(&self) -> BinaryFormat {
        self.selection.format
    }

    /// Call this only after the selected path and digest have been explicitly confirmed.
    pub fn approve(self) -> ApprovedBinary {
        ApprovedBinary {
            selection: Arc::new(self.selection),
        }
    }
}

impl ApprovedBinary {
    pub fn source_path(&self) -> &Path {
        &self.selection.source
    }

    pub fn digest(&self) -> [u8; 32] {
        self.selection.selected.digest
    }

    pub fn format(&self) -> BinaryFormat {
        self.selection.format
    }

    /// Matches the selected file identity and contents, independent of the approval session.
    pub fn same_source(&self, other: &Self) -> bool {
        self.format() == other.format()
            && self.source_path() == other.source_path()
            && self.selection.selected == other.selection.selected
    }

    /// Compares approval sessions, even when separate selections have identical bytes.
    pub fn same_approval(&self, other: &Self) -> bool {
        Arc::ptr_eq(&self.selection, &other.selection)
    }

    /// Checks both receipts immediately before spawning a worker. Load only the returned copy.
    pub fn validate_for_launch(&self) -> Result<&Path, PluginError> {
        let approved = &self.selection;
        approved.snapshot.validate_directory()?;
        let check = |path: &Path, expected: &Receipt, sealed, error| {
            let actual = inspect_path(path, approved.kind, sealed).map_err(|_| invalid(error))?;
            if actual != *expected {
                return Err(invalid(error));
            }
            Ok(())
        };
        check(&approved.source, &approved.selected, false, CHANGED_SOURCE)?;
        check(
            &approved.staged_path,
            &approved.staged,
            true,
            CHANGED_SNAPSHOT,
        )?;
        Ok(&approved.staged_path)
    }
}

#[derive(Debug)]
struct Selection {
    format: BinaryFormat,
    source: PathBuf,
    selected: Receipt,
    staged: Receipt,
    staged_path: PathBuf,
    snapshot: PrivateSnapshot,
    kind: Kind,
}

#[derive(Debug)]
struct PrivateSnapshot {
    root: File,
    directory: TempDir,
}

impl PrivateSnapshot {
    fn validate_directory(&self) -> Result<(), PluginError> {
        let current = open_absolute_directory(self.directory.path())
            .map_err(|_| invalid(CHANGED_SNAPSHOT))?;
        let approved = self.root.metadata()?;
        let current = current.metadata()?;
        if (current.dev(), current.ino()) != (approved.dev(), approved.ino())
            || current.mode() & 0o777 != 0o700
        {
            return Err(invalid(CHANGED_SNAPSHOT));
        }
        Ok(())
    }
}

impl Drop for PrivateSnapshot {
    fn drop(&mut self) {
        restore_directory_permissions(&self.root, 0, &mut MAX_ENTRIES.saturating_add(1));
    }
}

fn restore_directory_permissions(directory: &File, depth: usize, remaining: &mut usize) {
    if depth > MAX_DEPTH + 1 || *remaining == 0 {
        return;
    }
    *remaining -= 1;
    let _ = at::fchmod(directory, Mode::RUSR | Mode::WUSR | Mode::XUSR);
    if let Ok(names) = directory_names(directory, *remaining) {
        for name in names {
            if let Ok(child) = at::openat(directory, &name, directory_flags(), Mode::empty()) {
                restore_directory_permissions(&File::from(child), depth + 1, remaining);
            }
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Kind {
    Directory,
    File,
}

#[derive(Debug, PartialEq, Eq)]
struct Receipt {
    digest: [u8; 32],
    identities: [u8; 32],
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Stamp {
    device: u64,
    inode: u64,
    size: u64,
    mode: u32,
    modified: [i64; 2],
    changed: [i64; 2],
}

impl Stamp {
    fn from(metadata: &Metadata) -> Self {
        Self {
            device: metadata.dev(),
            inode: metadata.ino(),
            size: metadata.size(),
            mode: metadata.mode(),
            modified: [metadata.mtime(), metadata.mtime_nsec()],
            changed: [metadata.ctime(), metadata.ctime_nsec()],
        }
    }

    fn hash(self, digest: &mut Sha256) {
        for value in [self.device, self.inode, self.size, u64::from(self.mode)] {
            digest.update(value.to_le_bytes());
        }
        for value in self.modified.into_iter().chain(self.changed) {
            digest.update(value.to_le_bytes());
        }
    }
}

fn invalid(reason: &'static str) -> PluginError {
    PluginError::InvalidRequest(reason)
}

fn directory_flags() -> OFlags {
    OFlags::RDONLY | OFlags::DIRECTORY | OFlags::NOFOLLOW | OFlags::CLOEXEC
}

fn open_absolute_directory(path: &Path) -> Result<File, PluginError> {
    if !path.is_absolute() {
        return Err(invalid(INVALID_ARTIFACT));
    }
    let mut directory = at::open("/", directory_flags(), Mode::empty()).map_err(io::Error::from)?;
    for component in path.components() {
        match component {
            Component::RootDir => {}
            Component::Normal(name) => {
                directory = at::openat(&directory, name, directory_flags(), Mode::empty())
                    .map_err(io::Error::from)?;
            }
            _ => return Err(invalid(UNSAFE_ENTRY)),
        }
    }
    Ok(File::from(directory))
}

fn open_entry(directory: &File, name: &OsStr) -> Result<(File, Kind), PluginError> {
    let expected =
        at::statat(directory, name, AtFlags::SYMLINK_NOFOLLOW).map_err(io::Error::from)?;
    let (kind, flags) = match FileType::from_raw_mode(expected.st_mode) {
        FileType::Directory => (Kind::Directory, directory_flags()),
        FileType::RegularFile => (
            Kind::File,
            OFlags::RDONLY | OFlags::NOFOLLOW | OFlags::CLOEXEC | OFlags::NONBLOCK | OFlags::NOCTTY,
        ),
        _ => return Err(invalid(UNSAFE_ENTRY)),
    };
    let opened = at::openat(directory, name, flags, Mode::empty()).map_err(io::Error::from)?;
    let current = at::fstat(&opened).map_err(io::Error::from)?;
    if (current.st_dev, current.st_ino, current.st_mode)
        != (expected.st_dev, expected.st_ino, expected.st_mode)
    {
        return Err(invalid(CHANGED_SOURCE));
    }
    Ok((File::from(opened), kind))
}

fn directory_names(directory: &File, remaining: usize) -> Result<Vec<OsString>, PluginError> {
    let mut names = Vec::new();
    for entry in Dir::read_from(directory).map_err(io::Error::from)? {
        let entry = entry.map_err(io::Error::from)?;
        let name = entry.file_name().to_bytes();
        if name == b"." || name == b".." {
            continue;
        }
        if names.len() >= remaining {
            return Err(invalid(LIMIT));
        }
        names.push(OsStr::from_bytes(name).to_owned());
    }
    names.sort_unstable();
    Ok(names)
}

#[cfg(target_os = "macos")]
fn copy_quarantine(source: &File, target: &File) -> Result<(), PluginError> {
    use rustix::io::Errno;
    let mut data = [0_u8; 4_096];
    match at::fgetxattr(source, "com.apple.quarantine", &mut data[..]) {
        Ok(size) => at::fsetxattr(
            target,
            "com.apple.quarantine",
            &data[..size],
            at::XattrFlags::empty(),
        )
        .map_err(io::Error::from)?,
        Err(Errno::NOATTR | Errno::NOTSUP) => {}
        Err(error) => return Err(io::Error::from(error).into()),
    }
    Ok(())
}

fn inspect_path(path: &Path, kind: Kind, sealed: bool) -> Result<Receipt, PluginError> {
    let parent = open_absolute_directory(path.parent().ok_or(invalid(INVALID_ARTIFACT))?)?;
    let name = path.file_name().ok_or(invalid(INVALID_ARTIFACT))?;
    let (file, actual) = open_entry(&parent, name)?;
    if kind != actual {
        return Err(invalid(INVALID_ARTIFACT));
    }
    Tree::inspect(file, kind, None, sealed)
}

#[derive(Debug)]
enum Entry {
    Regular(Kind),
    Link(PathBuf),
}

fn resolve_bundle_links(entries: &BTreeMap<PathBuf, Entry>) -> Result<(), PluginError> {
    for (link, entry) in entries {
        let Entry::Link(target) = entry else { continue };
        let mut current = link.parent().unwrap_or(Path::new("")).to_owned();
        let mut remaining = link_components(target)?;
        let mut expanded = 0;
        while let Some(component) = remaining.pop_front() {
            match component.as_os_str().as_bytes() {
                b"." => {}
                b".." => {
                    if !current.pop() {
                        return Err(invalid(UNSAFE_ENTRY));
                    }
                }
                _ => {
                    current.push(component);
                    match entries.get(&current) {
                        Some(Entry::Regular(Kind::Directory)) => {}
                        Some(Entry::Regular(Kind::File)) if remaining.is_empty() => {}
                        Some(Entry::Link(target)) => {
                            current.pop();
                            expanded += 1;
                            let mut head = link_components(target)?;
                            if expanded > MAX_SYMLINKS_PER_PATH
                                || head.len() + remaining.len() > MAX_RELATIVE_BYTES
                            {
                                return Err(invalid(UNSAFE_ENTRY));
                            }
                            head.append(&mut remaining);
                            remaining = head;
                        }
                        _ => return Err(invalid(UNSAFE_ENTRY)),
                    }
                }
            }
        }
    }
    Ok(())
}

fn link_components(path: &Path) -> Result<VecDeque<OsString>, PluginError> {
    if path.as_os_str().is_empty() {
        return Err(invalid(UNSAFE_ENTRY));
    }
    path.components()
        .map(|part| match part {
            Component::Normal(name) => Ok(name.to_owned()),
            Component::CurDir => Ok(OsString::from(".")),
            Component::ParentDir => Ok(OsString::from("..")),
            _ => Err(invalid(UNSAFE_ENTRY)),
        })
        .collect()
}

struct Tree {
    digest: Sha256,
    identities: Sha256,
    remaining_bytes: u64,
    remaining_entries: usize,
    root_device: u64,
    bundle: bool,
    sealed: bool,
    entries: BTreeMap<PathBuf, Entry>,
}

impl Tree {
    fn inspect(
        file: File,
        kind: Kind,
        copy_to: Option<(&File, &OsStr)>,
        sealed: bool,
    ) -> Result<Receipt, PluginError> {
        let mut tree = Self {
            digest: Sha256::new(),
            identities: Sha256::new(),
            remaining_bytes: MAX_BYTES,
            remaining_entries: MAX_ENTRIES,
            root_device: file.metadata()?.dev(),
            bundle: kind == Kind::Directory,
            sealed,
            entries: BTreeMap::new(),
        };
        if tree.bundle {
            tree.digest.update(b"ndms-plugin-bundle-v1\0");
        }
        tree.visit(file, kind, Path::new(""), 0, copy_to)?;
        resolve_bundle_links(&tree.entries)?;
        Ok(Receipt {
            digest: tree.digest.finalize().into(),
            identities: tree.identities.finalize().into(),
        })
    }

    fn record_path(&mut self, relative: &Path, depth: usize) -> Result<(), PluginError> {
        let relative_bytes = relative.as_os_str().as_bytes();
        if depth > MAX_DEPTH
            || self.remaining_entries == 0
            || relative_bytes.len() > MAX_RELATIVE_BYTES
        {
            return Err(invalid(LIMIT));
        }
        self.remaining_entries -= 1;
        let size = (relative_bytes.len() as u32).to_le_bytes();
        self.identities.update(size);
        self.identities.update(relative_bytes);
        if self.bundle {
            self.digest.update(size);
            self.digest.update(relative_bytes);
        }
        Ok(())
    }

    fn visit(
        &mut self,
        file: File,
        kind: Kind,
        relative: &Path,
        depth: usize,
        copy_to: Option<(&File, &OsStr)>,
    ) -> Result<(), PluginError> {
        self.record_path(relative, depth)?;
        if self.bundle {
            self.entries
                .insert(relative.to_owned(), Entry::Regular(kind));
        }
        let before = Stamp::from(&file.metadata()?);
        if before.device != self.root_device {
            return Err(invalid(UNSAFE_ENTRY));
        }
        let executable = before.mode & 0o111 != 0;
        let mode = match kind {
            Kind::Directory => Mode::RUSR | Mode::XUSR,
            Kind::File if executable => Mode::RUSR | Mode::XUSR,
            Kind::File => Mode::RUSR,
        };
        if self.sealed && Mode::from_raw_mode((before.mode & 0o7777) as _) != mode {
            return Err(invalid(CHANGED_SNAPSHOT));
        }

        before.hash(&mut self.identities);
        if self.bundle {
            match kind {
                Kind::Directory => self.digest.update([0]),
                Kind::File => {
                    self.digest.update([1, u8::from(executable)]);
                    self.digest.update(before.size.to_le_bytes());
                }
            }
        }

        match kind {
            Kind::Directory => self.visit_directory(&file, relative, depth, copy_to)?,
            Kind::File => self.visit_file(&file, before.size, copy_to, mode)?,
        }
        if Stamp::from(&file.metadata()?) != before {
            return Err(invalid(CHANGED_SOURCE));
        }
        Ok(())
    }

    fn visit_directory(
        &mut self,
        directory: &File,
        relative: &Path,
        depth: usize,
        copy_to: Option<(&File, &OsStr)>,
    ) -> Result<(), PluginError> {
        let target = if let Some((parent, name)) = copy_to {
            at::mkdirat(parent, name, Mode::RUSR | Mode::WUSR | Mode::XUSR)
                .map_err(io::Error::from)?;
            Some(File::from(
                at::openat(parent, name, directory_flags(), Mode::empty())
                    .map_err(io::Error::from)?,
            ))
        } else {
            None
        };

        for name in directory_names(directory, self.remaining_entries)? {
            let selected =
                at::statat(directory, &name, AtFlags::SYMLINK_NOFOLLOW).map_err(io::Error::from)?;
            let relative = relative.join(&name);
            let copy_to = target.as_ref().map(|dir| (dir, name.as_os_str()));
            if FileType::from_raw_mode(selected.st_mode) == FileType::Symlink {
                self.record_path(&relative, depth + 1)?;
                self.visit_link(directory, &name, selected, relative, copy_to)?;
            } else {
                let (child, kind) = open_entry(directory, &name)?;
                self.visit(child, kind, &relative, depth + 1, copy_to)?;
            }
        }
        if let Some(target) = target {
            #[cfg(target_os = "macos")]
            copy_quarantine(directory, &target)?;
            at::fchmod(target, Mode::RUSR | Mode::XUSR).map_err(io::Error::from)?;
        }
        Ok(())
    }

    fn visit_link(
        &mut self,
        directory: &File,
        name: &OsStr,
        before: at::Stat,
        relative: PathBuf,
        copy_to: Option<(&File, &OsStr)>,
    ) -> Result<(), PluginError> {
        let mut bytes = [0_u8; MAX_RELATIVE_BYTES + 1];
        let len = at::readlinkat_raw(directory, name, &mut bytes[..]).map_err(io::Error::from)?;
        if len == 0 || len > MAX_RELATIVE_BYTES {
            return Err(invalid(LIMIT));
        }
        let stamp = |stat: at::Stat| {
            (
                stat.st_dev,
                stat.st_ino,
                stat.st_mode,
                stat.st_size,
                stat.st_mtime,
                stat.st_mtime_nsec,
                stat.st_ctime,
                stat.st_ctime_nsec,
            )
        };
        let after =
            at::statat(directory, name, AtFlags::SYMLINK_NOFOLLOW).map_err(io::Error::from)?;
        if stamp(before) != stamp(after) {
            return Err(invalid(CHANGED_SOURCE));
        }

        let target = PathBuf::from(OsStr::from_bytes(&bytes[..len]));
        link_components(&target)?;
        self.identities.update(before.st_dev.to_le_bytes());
        self.identities.update(before.st_ino.to_le_bytes());
        self.identities.update(before.st_mode.to_le_bytes());
        self.identities.update(before.st_size.to_le_bytes());
        self.identities.update(before.st_mtime.to_le_bytes());
        self.identities.update(before.st_mtime_nsec.to_le_bytes());
        self.identities.update(before.st_ctime.to_le_bytes());
        self.identities.update(before.st_ctime_nsec.to_le_bytes());
        self.digest.update([2]);
        self.digest.update((len as u32).to_le_bytes());
        self.digest.update(&bytes[..len]);
        if let Some((directory, name)) = copy_to {
            at::symlinkat(&target, directory, name).map_err(io::Error::from)?;
        }
        self.entries.insert(relative, Entry::Link(target));
        Ok(())
    }

    fn visit_file(
        &mut self,
        mut source: &File,
        len: u64,
        copy_to: Option<(&File, &OsStr)>,
        mode: Mode,
    ) -> Result<(), PluginError> {
        self.remaining_bytes = self
            .remaining_bytes
            .checked_sub(len)
            .ok_or(invalid(LIMIT))?;
        let mut target = if let Some((directory, name)) = copy_to {
            let flags =
                OFlags::WRONLY | OFlags::CREATE | OFlags::EXCL | OFlags::CLOEXEC | OFlags::NOFOLLOW;
            Some(File::from(
                at::openat(directory, name, flags, Mode::RUSR | Mode::WUSR)
                    .map_err(io::Error::from)?,
            ))
        } else {
            None
        };
        let mut buffer = [0_u8; 64 * 1024];
        let mut left = len;
        while left != 0 {
            let count = buffer.len().min(left as usize);
            source.read_exact(&mut buffer[..count])?;
            self.digest.update(&buffer[..count]);
            if let Some(target) = &mut target {
                target.write_all(&buffer[..count])?;
            }
            left -= count as u64;
        }
        if source.read(&mut buffer[..1])? != 0 {
            return Err(invalid(CHANGED_SOURCE));
        }
        if let Some(target) = target {
            #[cfg(target_os = "macos")]
            copy_quarantine(source, &target)?;
            at::fchmod(target, mode).map_err(io::Error::from)?;
        }
        Ok(())
    }
}
