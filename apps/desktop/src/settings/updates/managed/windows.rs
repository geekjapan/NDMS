// SPDX-License-Identifier: AGPL-3.0-only

use super::{CURRENT, target};
use ndms_catalog::sha256;
use serde::Deserialize;
use std::{
    collections::{BTreeMap, BTreeSet},
    fs::{self, File},
    io::{self, Read},
    os::windows::{
        fs::{MetadataExt, OpenOptionsExt},
        io::AsRawHandle,
        process::CommandExt,
    },
    path::{Component, Path, PathBuf, Prefix},
    process::{Command, Stdio},
    ptr::null,
};
use windows_sys::Win32::{
    Foundation::{CloseHandle, WAIT_OBJECT_0},
    Storage::FileSystem::{
        BY_HANDLE_FILE_INFORMATION, FILE_ATTRIBUTE_REPARSE_POINT, FILE_FLAG_OPEN_REPARSE_POINT,
        FILE_SHARE_READ, GetFileInformationByHandle,
    },
    System::{
        Memory::{
            CreateFileMappingW, FILE_MAP_READ, MapViewOfFile, PAGE_READONLY, UnmapViewOfFile,
        },
        Threading::{CREATE_NO_WINDOW, WaitForSingleObject},
    },
};

const MANIFEST: &str = "licenses/package.json";
const DESKTOP: &str = "ndms-desktop.exe";
const PROGRAMS: [&str; 5] = [
    DESKTOP,
    "ndms.exe",
    "ndms-plugin-host.exe",
    "ndms-plugin-scan.exe",
    "ndms-script-host.exe",
];

fn require(valid: bool) -> io::Result<()> {
    if valid {
        Ok(())
    } else {
        Err(io::ErrorKind::InvalidData.into())
    }
}

fn directory(path: &Path) -> io::Result<()> {
    let info = path.symlink_metadata()?;
    require(info.is_dir() && info.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT == 0)
}

fn installed() -> io::Result<PathBuf> {
    let local = std::env::var_os("LOCALAPPDATA").ok_or(io::ErrorKind::NotFound)?;
    let root = PathBuf::from(local).join("Programs/NDMS");
    require(
        root.is_absolute()
            && matches!(
                root.components().next(),
                Some(Component::Prefix(p)) if matches!(p.kind(), Prefix::Disk(_))
            ),
    )?;
    for path in root.ancestors() {
        directory(path)?;
    }
    Ok(root)
}

fn locked(path: &Path) -> io::Result<File> {
    let file = File::options()
        .read(true)
        .share_mode(FILE_SHARE_READ)
        .custom_flags(FILE_FLAG_OPEN_REPARSE_POINT)
        .open(path)?;
    let mut info = BY_HANDLE_FILE_INFORMATION::default();
    // SAFETY: file owns the live handle and info receives a single file record.
    if unsafe { GetFileInformationByHandle(file.as_raw_handle(), &mut info) } == 0 {
        return Err(io::Error::last_os_error());
    }
    require(
        file.metadata()?.is_file()
            && info.nNumberOfLinks == 1
            && info.dwFileAttributes & FILE_ATTRIBUTE_REPARSE_POINT == 0,
    )?;
    Ok(file)
}

fn digest(file: &File) -> io::Result<String> {
    let len = file.metadata()?.len();
    if len == 0 {
        return Ok(sha256(&[]));
    }
    require(len <= 4 * 1024 * 1024 * 1024 && len <= isize::MAX as u64)?;
    // SAFETY: locked() denies writers and deletion. The read-only view spans the
    // entire nonempty file and stays mapped only while sha256 reads it.
    unsafe {
        let mapping = CreateFileMappingW(file.as_raw_handle(), null(), PAGE_READONLY, 0, 0, null());
        if mapping.is_null() {
            return Err(io::Error::last_os_error());
        }
        let view = MapViewOfFile(mapping, FILE_MAP_READ, 0, 0, 0);
        CloseHandle(mapping);
        if view.Value.is_null() {
            return Err(io::Error::last_os_error());
        }
        let hash = sha256(std::slice::from_raw_parts(view.Value.cast(), len as usize));
        UnmapViewOfFile(view);
        Ok(hash)
    }
}

#[derive(Deserialize)]
struct Manifest {
    schema_version: u32,
    version: String,
    target: String,
    source: Source,
    dependencies: BTreeMap<String, Dependency>,
    files: BTreeMap<String, String>,
}

#[derive(Deserialize)]
struct Source {
    cargo_lock_sha256: String,
}

#[derive(Deserialize)]
struct Dependency {
    architecture: String,
}

fn manifest(root: &Path, version: &str) -> io::Result<(Manifest, String)> {
    directory(root)?;
    directory(&root.join("licenses"))?;
    let mut file = locked(&root.join(MANIFEST))?;
    require(file.metadata()?.len() <= 16 * 1024 * 1024)?;
    let mut bytes = Vec::new();
    file.read_to_end(&mut bytes)?;
    let doc: Manifest = serde_json::from_slice(&bytes)?;
    require(
        doc.schema_version == 1
            && doc.target == target()
            && doc.version == version
            && doc.dependencies.len() == PROGRAMS.len()
            && PROGRAMS.iter().all(|&name| {
                doc.files.contains_key(name)
                    && doc
                        .dependencies
                        .get(name)
                        .is_some_and(|entry| entry.architecture == std::env::consts::ARCH)
            })
            && doc.files.contains_key("licenses/LICENSE")
            && doc.files.contains_key("licenses/AUTHORS")
            && doc.files.get("licenses/Cargo.lock") == Some(&doc.source.cargo_lock_sha256)
            && doc
                .files
                .keys()
                .all(|name| PROGRAMS.contains(&name.as_str()) || name.starts_with("licenses/"))
            && !doc.files.contains_key(MANIFEST),
    )?;
    Ok((doc, sha256(&bytes)))
}

fn check_machine(mut file: &File) -> io::Result<()> {
    use std::io::{Seek, SeekFrom};
    let mut header = [0; 64];
    file.read_exact(&mut header)?;
    require(&header[..2] == b"MZ")?;
    let offset = u32::from_le_bytes(header[60..].try_into().unwrap());
    file.seek(SeekFrom::Start(offset.into()))?;
    let mut pe = [0; 6];
    file.read_exact(&mut pe)?;
    let machine = if cfg!(target_arch = "aarch64") {
        0xaa64
    } else {
        0x8664
    };
    require(&pe[..4] == b"PE\0\0" && u16::from_le_bytes([pe[4], pe[5]]) == machine)
}

fn verify(root: &Path, version: &str, expected: &str) -> io::Result<()> {
    let (mut doc, hash) = manifest(root, version)?;
    require(hash == expected)?;
    doc.files.insert(MANIFEST.to_owned(), hash);
    let mut dirs = BTreeSet::new();
    for name in doc.files.keys() {
        for (index, _) in name.match_indices('/') {
            dirs.insert(name[..index].to_owned());
        }
    }
    let mut pending = vec![(root.to_owned(), String::new())];
    while let Some((path, prefix)) = pending.pop() {
        for entry in fs::read_dir(path)? {
            let entry = entry?;
            let name = entry
                .file_name()
                .into_string()
                .map_err(|_| io::ErrorKind::InvalidData)?;
            let relative = format!("{prefix}{name}");
            if dirs.remove(&relative) {
                directory(&entry.path())?;
                pending.push((entry.path(), format!("{relative}/")));
            } else {
                let expected = doc
                    .files
                    .remove(&relative)
                    .ok_or(io::ErrorKind::InvalidData)?;
                let file = locked(&entry.path())?;
                require(digest(&file)? == expected)?;
                if PROGRAMS.contains(&relative.as_str()) {
                    check_machine(&file)?;
                }
            }
        }
    }
    require(dirs.is_empty() && doc.files.is_empty())
}

fn run(mut command: Command, timeout_ms: u32) -> io::Result<Vec<u8>> {
    let mut child = command
        .creation_flags(CREATE_NO_WINDOW)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .spawn()?;
    // SAFETY: child owns the process handle until after the wait.
    if unsafe { WaitForSingleObject(child.as_raw_handle(), timeout_ms) } != WAIT_OBJECT_0 {
        let _ = child.kill();
        let _ = child.wait();
        return Err(io::ErrorKind::TimedOut.into());
    }
    let output = child.wait_with_output()?;
    require(output.status.success())?;
    Ok(output.stdout)
}

#[derive(Clone)]
pub(super) struct Installation {
    pub(super) root: PathBuf,
    active: String,
}

impl Installation {
    pub(crate) fn running() -> Option<Self> {
        if !cfg!(any(target_arch = "x86_64", target_arch = "aarch64")) {
            return None;
        }
        let root = installed().ok()?;
        if std::env::current_exe().ok()? != root.join(DESKTOP) {
            return None;
        }
        let (_, active) = manifest(&root, CURRENT).ok()?;
        Some(Self { root, active })
    }

    pub(super) fn check(&self) -> io::Result<()> {
        require(installed()? == self.root)?;
        verify(&self.root, CURRENT, &self.active)
    }

    pub(super) fn stage(&self, installer: &Path, version: &str, pin: &str) -> io::Result<String> {
        let scratch = installer.parent().ok_or(io::ErrorKind::InvalidInput)?;
        directory(scratch)?;
        let setup = locked(installer)?;
        require(digest(&setup)? == pin)?;
        let mut command = Command::new(installer);
        command.current_dir(scratch).args(["/S", "/NDMS-STAGE"]);
        run(command, 120_000)?;
        let candidate = scratch.join("NDMS");
        let (_, hash) = manifest(&candidate, version)?;
        verify(&candidate, version, &hash)?;
        Ok(hash)
    }
}
