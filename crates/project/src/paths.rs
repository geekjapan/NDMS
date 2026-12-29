// SPDX-License-Identifier: AGPL-3.0-only

use std::collections::VecDeque;
use std::fs;
use std::io;
use std::path::{Component, Path, PathBuf};

use crate::ProjectError;

pub(crate) fn open_sidecar(path: &Path) -> io::Result<fs::File> {
    #[cfg(windows)]
    {
        crate::windows_files::open_source(path).map(|(file, _)| file)
    }
    #[cfg(not(windows))]
    {
        let mut options = fs::File::options();
        options.read(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt;
            #[cfg(target_os = "macos")]
            let no_follow = libc::O_NOFOLLOW_ANY;
            #[cfg(not(target_os = "macos"))]
            let no_follow = libc::O_NOFOLLOW;
            // A sidecar can be replaced between the directory check and this open.
            options.custom_flags(no_follow | libc::O_NONBLOCK);
        }
        options.open(path)
    }
}

#[derive(Debug, Eq, Ord, PartialEq, PartialOrd)]
pub(crate) struct FileVersion {
    identity: (u64, u64),
    changed: (i64, i64),
    modified: (i64, i64),
}

#[cfg(unix)]
pub(crate) fn file_version(_file: &fs::File, metadata: &fs::Metadata) -> Option<FileVersion> {
    use std::os::unix::fs::MetadataExt;

    Some(FileVersion {
        identity: (metadata.dev(), metadata.ino()),
        changed: (metadata.ctime(), metadata.ctime_nsec()),
        modified: (metadata.mtime(), metadata.mtime_nsec()),
    })
}

#[cfg(windows)]
pub(crate) fn file_version(file: &fs::File, _metadata: &fs::Metadata) -> Option<FileVersion> {
    use std::os::windows::io::AsRawHandle;
    use windows_sys::Win32::Storage::FileSystem::{
        FILE_BASIC_INFO, FileBasicInfo, GetFileInformationByHandleEx,
    };

    let identity = crate::windows_files::file_identity(file).ok()?;
    let mut info = FILE_BASIC_INFO::default();
    // SAFETY: the live handle and writable FILE_BASIC_INFO match the information class.
    if unsafe {
        GetFileInformationByHandleEx(
            file.as_raw_handle(),
            FileBasicInfo,
            (&mut info as *mut FILE_BASIC_INFO).cast(),
            size_of::<FILE_BASIC_INFO>() as u32,
        )
    } == 0
    {
        return None;
    }
    Some(FileVersion {
        identity,
        changed: (info.ChangeTime, 0),
        modified: (info.LastWriteTime, 0),
    })
}

#[cfg(not(any(unix, windows)))]
pub(crate) fn file_version(_file: &fs::File, _metadata: &fs::Metadata) -> Option<FileVersion> {
    None
}

/// Identity of the private WAV opened and validated for an audio import.
#[derive(Debug, Eq, PartialEq)]
pub struct StagedAudioBacking {
    path: PathBuf,
    size: u64,
    version: FileVersion,
}

impl StagedAudioBacking {
    pub fn path(&self) -> &Path {
        &self.path
    }

    pub(crate) fn open(path: PathBuf) -> Result<(Self, fs::File), ProjectError> {
        #[cfg(not(windows))]
        let file = open_sidecar(&path);
        #[cfg(windows)]
        let file = {
            use std::os::windows::fs::OpenOptionsExt;
            use windows_sys::Win32::Storage::FileSystem::FILE_FLAG_OPEN_REPARSE_POINT;
            fs::File::options()
                .read(true)
                .custom_flags(FILE_FLAG_OPEN_REPARSE_POINT)
                .open(&path)
        };
        let file = file.map_err(|error| ProjectError::io(&path, error))?;
        let metadata = file
            .metadata()
            .map_err(|error| ProjectError::io(&path, error))?;
        let version = file_version(&file, &metadata)
            .filter(|_| metadata.is_file())
            .ok_or_else(|| ProjectError::UnsafeReference(path.clone()))?;
        Ok((
            Self {
                path,
                size: metadata.len(),
                version,
            },
            file,
        ))
    }

    /// Recheck path, file identity, size and timestamps without reading PCM.
    pub fn check_backing(&self) -> Result<(), ProjectError> {
        let resolved = self
            .path
            .canonicalize()
            .map_err(|error| ProjectError::io(&self.path, error))?;
        if resolved != self.path || Self::open(resolved)?.0 != *self {
            return Err(ProjectError::UnsafeReference(self.path.clone()));
        }
        Ok(())
    }
}

// Nota BundleContent.cs uses the first 16 digest bytes in lowercase hex.
fn prefix(digest: &[u8; 32]) -> u128 {
    u128::from_be_bytes(*digest.first_chunk().unwrap())
}

pub fn sample_reference(digest: &[u8; 32]) -> String {
    format!("samples/{:032x}.wav", prefix(digest))
}

pub fn plugin_state_reference(digest: &[u8; 32]) -> String {
    format!("plugin-states/{:032x}.bin", prefix(digest))
}

#[derive(Debug, Clone)]
pub(crate) struct SearchRoot {
    supplied: PathBuf,
    canonical: PathBuf,
}

impl SearchRoot {
    pub(crate) fn new(path: &Path) -> Result<Self, ProjectError> {
        let supplied =
            std::path::absolute(path).map_err(|source| ProjectError::io(path, source))?;
        let canonical = supplied
            .canonicalize()
            .map_err(|source| ProjectError::io(path, source))?;
        if !canonical.is_dir() {
            return Err(ProjectError::NotDirectory(canonical));
        }
        Ok(Self {
            supplied,
            canonical,
        })
    }

    pub(crate) fn path(&self) -> &Path {
        &self.canonical
    }

    pub(crate) fn resolve_absolute(&self, path: &Path) -> Option<Result<PathBuf, ProjectError>> {
        let relative = path
            .strip_prefix(&self.supplied)
            .or_else(|_| path.strip_prefix(&self.canonical))
            .ok()?;
        Some(self.resolve(relative))
    }

    pub(crate) fn resolve(&self, relative: &Path) -> Result<PathBuf, ProjectError> {
        let requested = self.canonical.join(relative);
        #[cfg(target_os = "macos")]
        if relative
            .components()
            .any(|part| matches!(part, Component::Normal(_)))
            && relative
                .components()
                .all(|part| matches!(part, Component::Normal(_) | Component::CurDir))
            && is_exact_regular_file_without_symlinks(&requested)
        {
            return Ok(requested);
        }
        let mut pending = VecDeque::new();
        for component in relative.components() {
            match component {
                Component::Normal(name) => pending.push_back(name.to_owned()),
                Component::CurDir => {}
                _ => return Err(ProjectError::UnsafeReference(requested)),
            }
        }

        let mut current = self.canonical.clone();
        let mut links = 0;
        while let Some(name) = pending.pop_front() {
            if name == ".." {
                if current == self.canonical {
                    return Err(ProjectError::UnsafeReference(requested));
                }
                current.pop();
                continue;
            }
            let candidate = current.join(name);
            let metadata = fs::symlink_metadata(&candidate)
                .map_err(|source| ProjectError::io(&candidate, source))?;
            if metadata.is_symlink() {
                links += 1;
                if links > 40 {
                    return Err(ProjectError::UnsafeReference(requested));
                }
                let target = fs::read_link(&candidate)
                    .map_err(|source| ProjectError::io(&candidate, source))?;
                let target = if target.is_absolute() {
                    current.clone_from(&self.canonical);
                    target
                        .strip_prefix(&self.canonical)
                        .or_else(|_| target.strip_prefix(&self.supplied))
                        .map_err(|_| ProjectError::UnsafeReference(requested.clone()))?
                } else {
                    &target
                };
                let mut components = VecDeque::new();
                for component in target.components() {
                    match component {
                        Component::Normal(name) => components.push_back(name.to_owned()),
                        Component::ParentDir => components.push_back("..".into()),
                        Component::CurDir => {}
                        _ => return Err(ProjectError::UnsafeReference(requested)),
                    }
                }
                components.append(&mut pending);
                pending = components;
            } else if pending.is_empty() {
                if metadata.is_file() {
                    let resolved = candidate
                        .canonicalize()
                        .map_err(|source| ProjectError::io(&candidate, source))?;
                    if !resolved.starts_with(&self.canonical) {
                        return Err(ProjectError::UnsafeReference(requested));
                    }
                    return Ok(resolved);
                }
                return Err(ProjectError::NotFile(candidate));
            } else if metadata.is_dir() {
                current = candidate;
            } else {
                return Err(ProjectError::NotDirectory(candidate));
            }
        }
        Err(ProjectError::NotFile(current))
    }
}

#[cfg(target_os = "macos")]
fn is_exact_regular_file_without_symlinks(path: &Path) -> bool {
    use std::ffi::{CStr, CString, c_void};
    use std::os::unix::ffi::OsStrExt;

    // Darwin packs the requested common attributes in ascending bitmap order,
    // with the returned bitmap first and variable-sized data after the header.
    #[repr(C)]
    struct Attributes {
        length: u32,
        returned: libc::attribute_set_t,
        object_type: u32,
        name: libc::attrreference_t,
        name_data: [u8; libc::PATH_MAX as usize],
    }

    let bytes = path.as_os_str().as_bytes();
    let Ok(path) = CString::new(bytes) else {
        return false;
    };
    let mut attributes = libc::attrlist {
        bitmapcount: libc::ATTR_BIT_MAP_COUNT,
        reserved: 0,
        commonattr: libc::ATTR_CMN_RETURNED_ATTRS
            | libc::ATTR_CMN_OBJTYPE
            | libc::ATTR_CMN_FULLPATH,
        volattr: 0,
        dirattr: 0,
        fileattr: 0,
        forkattr: 0,
    };
    // Zero is valid for all integer and byte fields. The OS writes into this
    // bounded buffer and its header is checked before accepting the path.
    let mut output: Attributes = unsafe { std::mem::zeroed() };
    let result = unsafe {
        libc::getattrlist(
            path.as_ptr(),
            (&mut attributes as *mut libc::attrlist).cast::<c_void>(),
            (&mut output as *mut Attributes).cast::<c_void>(),
            std::mem::size_of::<Attributes>(),
            libc::FSOPT_NOFOLLOW_ANY | libc::FSOPT_REPORT_FULLSIZE,
        )
    };
    // The Darwin vnode type for a regular file is VREG (1).
    result == 0
        && output.length as usize <= std::mem::size_of::<Attributes>()
        && std::mem::offset_of!(Attributes, name_data)
            .checked_add(output.name.attr_length as usize)
            .is_some_and(|end| end <= output.length as usize)
        && output.returned.commonattr & attributes.commonattr == attributes.commonattr
        && output.object_type == 1
        && output.name.attr_dataoffset as usize == std::mem::size_of::<libc::attrreference_t>()
        && output
            .name_data
            .get(..output.name.attr_length as usize)
            .and_then(|name| CStr::from_bytes_with_nul(name).ok())
            .is_some_and(|name| name.to_bytes() == bytes)
}

pub(crate) fn reference_path(reference: &str) -> Result<PathBuf, ProjectError> {
    let normalized = reference.replace(['\\', '/'], std::path::MAIN_SEPARATOR_STR);
    let path = PathBuf::from(normalized);
    if reference.is_empty()
        || reference.contains('\0')
        || path.components().any(|part| part == Component::ParentDir)
    {
        return Err(ProjectError::UnsafeReference(path));
    }
    #[cfg(not(windows))]
    if reference.as_bytes().get(1) == Some(&b':') || reference.starts_with("\\\\") {
        return Err(ProjectError::UnsafeReference(path));
    }
    Ok(path)
}

pub(crate) fn is_missing(error: &ProjectError) -> bool {
    matches!(error, ProjectError::Io { source, .. } if source.kind() == io::ErrorKind::NotFound)
}
