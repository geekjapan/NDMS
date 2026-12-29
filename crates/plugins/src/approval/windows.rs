// SPDX-License-Identifier: AGPL-3.0-only

use crate::{
    BinaryFormat, PluginError,
    windows_support::{PrivateAttributes, checked, random_name, wide},
};
use sha2::{Digest, Sha256};
use std::{
    ffi::OsStr,
    fs::{self, File, OpenOptions},
    io::{self, Read, Write},
    mem::size_of,
    os::windows::{fs::OpenOptionsExt, io::AsRawHandle},
    path::{Component, Path, PathBuf, Prefix},
    ptr::null_mut,
    sync::Arc,
};
use windows_sys::Win32::{
    Foundation::{
        ERROR_FILE_NOT_FOUND, ERROR_HANDLE_EOF, ERROR_INVALID_NAME, ERROR_PATH_NOT_FOUND,
    },
    Storage::FileSystem::{
        BY_HANDLE_FILE_INFORMATION, CreateDirectoryW, FILE_ATTRIBUTE_DIRECTORY,
        FILE_ATTRIBUTE_READONLY, FILE_ATTRIBUTE_REPARSE_POINT, FILE_BASIC_INFO,
        FILE_FLAG_BACKUP_SEMANTICS, FILE_FLAG_OPEN_REPARSE_POINT, FILE_ID_INFO, FILE_SHARE_READ,
        FILE_TYPE_DISK, FileBasicInfo, FileIdInfo, FindClose, FindFirstStreamW, FindNextStreamW,
        FindStreamInfoStandard, GetDriveTypeW, GetFileInformationByHandle,
        GetFileInformationByHandleEx, GetFileType, GetVolumeInformationByHandleW,
        WIN32_FIND_STREAM_DATA,
    },
    System::{
        SystemServices::{FILE_NAMED_STREAMS, FILE_PERSISTENT_ACLS},
        WindowsProgramming::DRIVE_FIXED,
    },
};

const MAX_BYTES: u64 = 512 * 1024 * 1024;
const MAX_ENTRIES: usize = 8_192;
const MAX_DEPTH: usize = 24;
const MAX_RELATIVE_BYTES: usize = 4_096;
const INVALID_ARTIFACT: &str = "select a Windows VST3 bundle, single-file VST3 or VST2 DLL";
const UNSAFE_ENTRY: &str = "plugin contains a reparse point, link, named stream, or non-local file";
const LIMIT: &str = "plugin artifact exceeds the snapshot size, file count, or nesting limit";
const CHANGED_SOURCE: &str = "selected plugin artifact changed; select and approve it again";
const CHANGED_SNAPSHOT: &str = "approved plugin snapshot changed; select and approve it again";

/// A private snapshot awaiting explicit confirmation of its source and digest.
#[derive(Debug)]
pub struct StagedBinary(Selection);

/// In-memory authority for one approved collection of bytes.
#[derive(Clone, Debug)]
pub struct ApprovedBinary(Arc<Selection>);

impl StagedBinary {
    fn bundle_module(format: BinaryFormat, source: &Path) -> Result<Option<PathBuf>, PluginError> {
        let name = source.file_name().ok_or(invalid(INVALID_ARTIFACT))?;
        let directory = match (format, source.extension().and_then(OsStr::to_str)) {
            (BinaryFormat::Vst2, Some("dll")) => false,
            // Older VST3 plug-ins are one DLL. It gets the same checks as a VST2 DLL.
            // `inspect` opens the path again and refuses it if its kind has changed.
            (BinaryFormat::Vst3, Some("vst3")) => fs::symlink_metadata(source)?.is_dir(),
            _ => return Err(invalid(INVALID_ARTIFACT)),
        };
        #[cfg(target_arch = "x86_64")]
        let folder = "x86_64-win";
        #[cfg(target_arch = "aarch64")]
        let folder = "arm64-win";
        Ok(directory.then(|| Path::new("Contents").join(folder).join(name)))
    }

    /// Recheck catalog metadata without copying the artifact or granting launch permission.
    pub fn source_digest(format: BinaryFormat, source: &Path) -> Result<[u8; 32], PluginError> {
        let source = absolute_local(source)?;
        let module = Self::bundle_module(format, &source)?;
        Ok(inspect(&source, module.as_deref(), None, false)?.0.digest)
    }

    pub fn stage(format: BinaryFormat, path: &Path) -> Result<Self, PluginError> {
        let source = absolute_local(path)?;
        let name = source.file_name().ok_or(invalid(INVALID_ARTIFACT))?;
        let bundle_module = Self::bundle_module(format, &source)?;
        let temp = absolute_local(&std::env::temp_dir())?;
        if temp.starts_with(&source) {
            return Err(invalid(INVALID_ARTIFACT));
        }
        let (_temp_parents, temp_root, _) = pin(&temp, true)?;
        if volume_flags(&temp_root)? & FILE_PERSISTENT_ACLS == 0 {
            return Err(invalid(
                "plugin snapshots need a local filesystem with persistent ACLs",
            ));
        }
        let snapshot = PrivateSnapshot::new(&temp)?;
        let path = snapshot.path.join(name);
        let selected = inspect(&source, bundle_module.as_deref(), Some(&path), false)?.0;
        let staged = inspect(&path, bundle_module.as_deref(), None, true)?.0;
        if selected.digest != staged.digest {
            return Err(invalid(CHANGED_SNAPSHOT));
        }
        Ok(Self(Selection {
            format,
            source,
            bundle_module,
            selected,
            staged,
            path,
            snapshot,
        }))
    }

    pub fn source_path(&self) -> &Path {
        &self.0.source
    }
    pub fn digest(&self) -> [u8; 32] {
        self.0.selected.digest
    }
    pub fn format(&self) -> BinaryFormat {
        self.0.format
    }

    /// Call only after the selected path and digest have been explicitly confirmed.
    pub fn approve(self) -> ApprovedBinary {
        ApprovedBinary(Arc::new(self.0))
    }
}

impl ApprovedBinary {
    pub fn source_path(&self) -> &Path {
        &self.0.source
    }
    pub fn digest(&self) -> [u8; 32] {
        self.0.selected.digest
    }
    pub fn format(&self) -> BinaryFormat {
        self.0.format
    }
    /// Matches the selected file identity and contents, independent of the approval session.
    pub fn same_source(&self, other: &Self) -> bool {
        self.format() == other.format()
            && self.source_path() == other.source_path()
            && self.0.selected == other.0.selected
    }

    pub fn same_approval(&self, other: &Self) -> bool {
        Arc::ptr_eq(&self.0, &other.0)
    }

    /// Checks current identity and digest. Workers must hold an additional launch lock.
    pub fn validate_for_launch(&self) -> Result<&Path, PluginError> {
        let _ = self.lock_for_launch()?;
        Ok(&self.0.path)
    }

    pub(crate) fn lock_for_launch(&self) -> Result<(PathBuf, LaunchLock), PluginError> {
        let receipt = &self.0;
        let module = receipt.bundle_module.as_deref();
        let (selected, _source_lock) =
            inspect(&receipt.source, module, None, false).map_err(|_| invalid(CHANGED_SOURCE))?;
        if selected != receipt.selected {
            return Err(invalid(CHANGED_SOURCE));
        }
        let (staged, lock) =
            inspect(&receipt.path, module, None, true).map_err(|_| invalid(CHANGED_SNAPSHOT))?;
        receipt.snapshot.check_identity()?;
        if staged != receipt.staged {
            return Err(invalid(CHANGED_SNAPSHOT));
        }
        Ok((receipt.path.clone(), lock))
    }
}

/// A trusted worker path held open without sharing write or delete access.
#[derive(Clone, Debug)]
pub struct WorkerExecutable {
    path: PathBuf,
    stamp: Stamp,
    _lease: Arc<LaunchLock>,
}

impl WorkerExecutable {
    pub fn new(path: &Path) -> Result<Self, PluginError> {
        if !path.is_absolute() {
            return Err(invalid(UNSAFE_ENTRY));
        }
        let path = absolute_local(path)?;
        let (mut paths, file, stamp) = pin(&path, false)?;
        paths.push(file);
        Ok(Self {
            path,
            stamp,
            _lease: Arc::new(LaunchLock { _handles: paths }),
        })
    }

    pub fn path(&self) -> &Path {
        &self.path
    }

    pub fn check(&self) -> Result<(), PluginError> {
        let (_, _, stamp) = pin(&self.path, false)?;
        if stamp != self.stamp {
            return Err(invalid("approved host executable changed"));
        }
        Ok(())
    }
}

#[derive(Debug)]
struct Selection {
    format: BinaryFormat,
    source: PathBuf,
    bundle_module: Option<PathBuf>,
    selected: Receipt,
    staged: Receipt,
    path: PathBuf,
    snapshot: PrivateSnapshot,
}

/// Holds the verified snapshot's files and path components without sharing write or delete access.
#[derive(Debug)]
pub(crate) struct LaunchLock {
    _handles: Vec<File>,
}

#[derive(Debug)]
struct PrivateSnapshot {
    path: PathBuf,
    identity: (u64, [u8; 16]),
}

impl PrivateSnapshot {
    fn new(temp: &Path) -> Result<Self, PluginError> {
        let path = temp.join(random_name("ndms-plugin-")?);
        let encoded = wide(path.as_os_str());
        let attrs = PrivateAttributes::new(true)?;
        // SAFETY: path is a local NUL-terminated string and security attributes remain live.
        checked(unsafe { CreateDirectoryW(encoded.as_ptr(), &attrs.attributes) })?;
        let (_, _, stamp) = pin(&path, true)?;
        Ok(Self {
            path,
            identity: (stamp.volume, stamp.id),
        })
    }

    fn check_identity(&self) -> Result<(), PluginError> {
        let (_, _, stamp) = pin(&self.path, true).map_err(|_| invalid(CHANGED_SNAPSHOT))?;
        if (stamp.volume, stamp.id) != self.identity {
            return Err(invalid(CHANGED_SNAPSHOT));
        }
        Ok(())
    }
}

impl Drop for PrivateSnapshot {
    fn drop(&mut self) {
        if self.check_identity().is_ok() {
            let _ = fs::remove_dir_all(&self.path);
        }
    }
}

fn invalid(reason: &'static str) -> PluginError {
    PluginError::InvalidRequest(reason)
}

fn absolute_local(path: &Path) -> Result<PathBuf, PluginError> {
    if path
        .components()
        .any(|component| component == Component::ParentDir)
    {
        return Err(invalid(UNSAFE_ENTRY));
    }
    let absolute = std::path::absolute(path)?;
    let mut components = absolute.components();
    let Some(Component::Prefix(prefix)) = components.next() else {
        return Err(invalid(UNSAFE_ENTRY));
    };
    let (Prefix::Disk(drive) | Prefix::VerbatimDisk(drive)) = prefix.kind() else {
        return Err(invalid(UNSAFE_ENTRY));
    };
    if components.next() != Some(Component::RootDir) {
        return Err(invalid(UNSAFE_ENTRY));
    }
    let mut result = PathBuf::from(format!("{}:\\", char::from(drive)));
    // SAFETY: the root is a local drive-letter path with an explicit terminator.
    let kind = unsafe { GetDriveTypeW(wide(result.as_os_str()).as_ptr()) };
    if kind != DRIVE_FIXED {
        return Err(invalid(UNSAFE_ENTRY));
    }
    for component in components {
        let Component::Normal(name) = component else {
            return Err(invalid(UNSAFE_ENTRY));
        };
        validate_name(name)?;
        result.push(name);
    }
    Ok(result)
}

fn validate_name(name: &OsStr) -> Result<(), PluginError> {
    let name = name.to_str().ok_or(invalid(UNSAFE_ENTRY))?;
    if name.is_empty()
        || name.ends_with(['.', ' '])
        || name.chars().any(|char| {
            char.is_control()
                || matches!(char, ':' | '/' | '\\' | '*' | '?' | '"' | '<' | '>' | '|')
        })
    {
        return Err(invalid(UNSAFE_ENTRY));
    }
    Ok(())
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
struct Stamp {
    volume: u64,
    id: [u8; 16],
    size: u64,
    attributes: u32,
    written: i64,
    changed: i64,
}

impl Stamp {
    fn read(file: &File, directory: bool) -> Result<Self, PluginError> {
        let handle = file.as_raw_handle();
        let mut info = BY_HANDLE_FILE_INFORMATION::default();
        let mut basic = FILE_BASIC_INFO::default();
        let mut identifier = FILE_ID_INFO::default();
        // SAFETY: the handle and output buffers stay live during these metadata queries.
        unsafe {
            if GetFileType(handle) != FILE_TYPE_DISK {
                return Err(invalid(UNSAFE_ENTRY));
            }
            checked(GetFileInformationByHandle(handle, &mut info))?;
            checked(GetFileInformationByHandleEx(
                handle,
                FileBasicInfo,
                (&raw mut basic).cast(),
                size_of::<FILE_BASIC_INFO>() as u32,
            ))?;
            checked(GetFileInformationByHandleEx(
                handle,
                FileIdInfo,
                (&raw mut identifier).cast(),
                size_of::<FILE_ID_INFO>() as u32,
            ))?;
        }
        let attributes = info.dwFileAttributes;
        if attributes & FILE_ATTRIBUTE_REPARSE_POINT != 0
            || ((attributes & FILE_ATTRIBUTE_DIRECTORY != 0) != directory)
            || (!directory && info.nNumberOfLinks != 1)
        {
            return Err(invalid(UNSAFE_ENTRY));
        }
        let id = identifier.FileId.Identifier;
        if id == [0; 16] {
            return Err(invalid(UNSAFE_ENTRY));
        }
        Ok(Self {
            id,
            volume: identifier.VolumeSerialNumber,
            attributes,
            size: (u64::from(info.nFileSizeHigh) << 32) | u64::from(info.nFileSizeLow),
            written: basic.LastWriteTime,
            changed: basic.ChangeTime,
        })
    }

    fn record(self, hash: &mut Sha256) {
        hash.update(self.volume.to_le_bytes());
        hash.update(self.id);
        hash.update(self.size.to_le_bytes());
        hash.update(self.attributes.to_le_bytes());
        hash.update(self.written.to_le_bytes());
        hash.update(self.changed.to_le_bytes());
    }
}

fn open_locked(path: &Path, directory: bool) -> Result<(File, Stamp), PluginError> {
    let file = OpenOptions::new()
        .read(true)
        .share_mode(FILE_SHARE_READ)
        .custom_flags(FILE_FLAG_OPEN_REPARSE_POINT | FILE_FLAG_BACKUP_SEMANTICS)
        .open(path)?;
    let stamp = Stamp::read(&file, directory)?;
    Ok((file, stamp))
}

fn pin(path: &Path, directory: bool) -> Result<(Vec<File>, File, Stamp), PluginError> {
    let mut ancestors: Vec<_> = path.ancestors().collect();
    ancestors.reverse();
    let mut handles = Vec::with_capacity(ancestors.len());
    let mut volume = None;
    for ancestor in &ancestors[..ancestors.len() - 1] {
        let (file, stamp) = open_locked(ancestor, true)?;
        if *volume.get_or_insert(stamp.volume) != stamp.volume {
            return Err(invalid(UNSAFE_ENTRY));
        }
        handles.push(file);
    }
    let (file, stamp) = open_locked(path, directory)?;
    if volume.is_some_and(|expected| expected != stamp.volume) {
        return Err(invalid(UNSAFE_ENTRY));
    }
    Ok((handles, file, stamp))
}

fn volume_flags(file: &File) -> io::Result<u32> {
    let mut flags = 0;
    // SAFETY: only the optional flags output is requested; the file handle is still live.
    checked(unsafe {
        GetVolumeInformationByHandleW(
            file.as_raw_handle(),
            null_mut(),
            0,
            null_mut(),
            null_mut(),
            &mut flags,
            null_mut(),
            0,
        )
    })?;
    Ok(flags)
}

fn reject_named_streams(path: &Path, file: &File, directory: bool) -> Result<(), PluginError> {
    if volume_flags(file)? & FILE_NAMED_STREAMS == 0 {
        // Also reject a visible Mark of the Web on filesystems or compatibility
        // layers that omit FILE_NAMED_STREAMS from their volume capabilities.
        let mut zone = path.as_os_str().to_owned();
        zone.push(":Zone.Identifier");
        return match File::open(&zone) {
            Ok(_) => Err(invalid(UNSAFE_ENTRY)),
            Err(error)
                if matches!(error.raw_os_error(), Some(code) if
                code == ERROR_FILE_NOT_FOUND as i32 || code == ERROR_PATH_NOT_FOUND as i32
                    || code == ERROR_INVALID_NAME as i32) =>
            {
                Ok(())
            }
            Err(error) => Err(error.into()),
        };
    }
    let mut stream = WIN32_FIND_STREAM_DATA::default();
    let path = wide(path.as_os_str());
    // SAFETY: the path is NUL-terminated and the output buffer has the documented size.
    let handle = unsafe {
        FindFirstStreamW(
            path.as_ptr(),
            FindStreamInfoStandard,
            (&raw mut stream).cast(),
            0,
        )
    };
    if handle == windows_sys::Win32::Foundation::INVALID_HANDLE_VALUE {
        let error = io::Error::last_os_error();
        return if directory && error.raw_os_error() == Some(ERROR_HANDLE_EOF as i32) {
            Ok(())
        } else {
            Err(error.into())
        };
    }
    let result = (|| {
        let expected = [
            u16::from(b':'),
            u16::from(b':'),
            u16::from(b'$'),
            u16::from(b'D'),
            u16::from(b'A'),
            u16::from(b'T'),
            u16::from(b'A'),
            0,
        ];
        if !stream.cStreamName.starts_with(&expected) {
            return Err(invalid(UNSAFE_ENTRY));
        }
        // SAFETY: handle is a live enumeration and stream is the matching output type.
        if unsafe { FindNextStreamW(handle, (&raw mut stream).cast()) } != 0 {
            return Err(invalid(UNSAFE_ENTRY));
        }
        let error = io::Error::last_os_error();
        if error.raw_os_error() != Some(ERROR_HANDLE_EOF as i32) {
            return Err(error.into());
        }
        Ok(())
    })();
    // SAFETY: FindFirstStreamW returned a valid enumeration handle, closed once here.
    unsafe { FindClose(handle) };
    result
}

#[derive(Debug, Eq, PartialEq)]
struct Receipt {
    digest: [u8; 32],
    identities: [u8; 32],
}

struct Tree<'a> {
    root: &'a Path,
    module: Option<&'a Path>,
    found_module: bool,
    sealed: bool,
    digest: Sha256,
    identities: Sha256,
    volume: u64,
    bytes: u64,
    handles: Vec<File>,
}

fn inspect(
    root: &Path,
    module: Option<&Path>,
    copy: Option<&Path>,
    sealed: bool,
) -> Result<(Receipt, LaunchLock), PluginError> {
    let (handles, file, stamp) = pin(root, module.is_some())?;
    let mut tree = Tree {
        root,
        module,
        found_module: false,
        sealed,
        digest: Sha256::new(),
        identities: Sha256::new(),
        volume: stamp.volume,
        bytes: MAX_BYTES,
        handles: Vec::new(),
    };
    if module.is_some() {
        tree.digest.update(b"ndms-plugin-windows-bundle-v1\0");
    }
    tree.visit(Path::new(""), file, stamp, module.is_some(), copy, 0)?;
    if module.is_some() && !tree.found_module {
        return Err(invalid(INVALID_ARTIFACT));
    }
    let mut pinned = handles;
    pinned.append(&mut tree.handles);
    Ok((
        Receipt {
            digest: tree.digest.finalize().into(),
            identities: tree.identities.finalize().into(),
        },
        LaunchLock { _handles: pinned },
    ))
}

impl Tree<'_> {
    fn visit(
        &mut self,
        relative: &Path,
        file: File,
        stamp: Stamp,
        directory: bool,
        copy: Option<&Path>,
        depth: usize,
    ) -> Result<(), PluginError> {
        let name = relative.to_str().ok_or(invalid(UNSAFE_ENTRY))?.as_bytes();
        if depth > MAX_DEPTH || self.handles.len() == MAX_ENTRIES || name.len() > MAX_RELATIVE_BYTES
        {
            return Err(invalid(LIMIT));
        }
        if stamp.volume != self.volume
            || (self.sealed && !directory && stamp.attributes & FILE_ATTRIBUTE_READONLY == 0)
        {
            return Err(invalid(UNSAFE_ENTRY));
        }
        let path = self.root.join(relative);
        let path = if relative.as_os_str().is_empty() {
            self.root
        } else {
            &path
        };
        reject_named_streams(path, &file, directory)?;
        self.identities.update((name.len() as u32).to_le_bytes());
        self.identities.update(name);
        stamp.record(&mut self.identities);
        if self.module.is_some() {
            self.digest.update((name.len() as u32).to_le_bytes());
            self.digest.update(name);
            self.digest.update([u8::from(!directory)]);
            if !directory {
                self.digest.update(stamp.size.to_le_bytes());
            }
        }
        self.handles.push(file);
        let index = self.handles.len() - 1;
        if directory {
            self.walk_children(path, relative, copy, depth)?;
        } else {
            self.found_module |= self.module == Some(relative);
            self.file(index, stamp.size, copy)?;
        }
        if Stamp::read(&self.handles[index], directory)? != stamp {
            return Err(invalid(CHANGED_SOURCE));
        }
        Ok(())
    }

    fn walk_children(
        &mut self,
        path: &Path,
        relative: &Path,
        copy: Option<&Path>,
        depth: usize,
    ) -> Result<(), PluginError> {
        if let Some(target) = copy {
            fs::create_dir(target)?;
        }
        let mut children = Vec::new();
        for entry in fs::read_dir(path)? {
            let entry = entry?;
            let name = entry.file_name();
            validate_name(&name)?;
            if children.len() >= MAX_ENTRIES - self.handles.len() {
                return Err(invalid(LIMIT));
            }
            children.push((name, entry.file_type()?.is_dir()));
        }
        children.sort_unstable_by(|a, b| a.0.cmp(&b.0));
        for (name, directory) in children {
            let (file, stamp) = open_locked(&path.join(&name), directory)?;
            self.visit(
                &relative.join(&name),
                file,
                stamp,
                directory,
                copy.map(|target| target.join(&name)).as_deref(),
                depth + 1,
            )?;
        }
        Ok(())
    }

    fn file(&mut self, index: usize, size: u64, copy: Option<&Path>) -> Result<(), PluginError> {
        self.bytes = self.bytes.checked_sub(size).ok_or(invalid(LIMIT))?;
        let mut out = copy
            .map(|path| OpenOptions::new().write(true).create_new(true).open(path))
            .transpose()?;
        let mut input = (&self.handles[index]).take(size + 1);
        let mut bytes = [0; 64 * 1024];
        let mut copied = 0;
        loop {
            let read = input.read(&mut bytes)?;
            if read == 0 {
                break;
            }
            copied += read as u64;
            if copied > size {
                return Err(invalid(CHANGED_SOURCE));
            }
            self.digest.update(&bytes[..read]);
            if let Some(target) = out.as_mut() {
                target.write_all(&bytes[..read])?;
            }
        }
        if copied != size {
            return Err(invalid(CHANGED_SOURCE));
        }
        if let Some(target) = out {
            target.sync_all()?;
            let mut permissions = target.metadata()?.permissions();
            permissions.set_readonly(true);
            target.set_permissions(permissions)?;
        }
        Ok(())
    }
}
