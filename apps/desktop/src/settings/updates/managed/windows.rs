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
/// The setup writes it beside the listed files, so the manifest cannot name it.
/// An install from before it existed lacks it, and nothing here runs it.
const UNINSTALLER: &str = "Uninstall.exe";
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
    use std::{ffi::OsString, os::windows::ffi::OsStringExt, ptr::null_mut};
    use windows_sys::Win32::{
        Foundation::MAX_PATH,
        UI::Shell::{CSIDL_LOCAL_APPDATA, SHGetFolderPathW},
    };
    let mut folder = [0; MAX_PATH as usize];
    // SAFETY: the shell writes up to MAX_PATH UTF-16 units for this user.
    let result = unsafe {
        SHGetFolderPathW(
            null_mut(),
            CSIDL_LOCAL_APPDATA as i32,
            null_mut(),
            0,
            folder.as_mut_ptr(),
        )
    };
    let len = folder
        .iter()
        .position(|&c| c == 0)
        .ok_or(io::ErrorKind::InvalidData)?;
    require(result == 0 && len != 0)?;
    let root = PathBuf::from(OsString::from_wide(&folder[..len])).join("Programs/NDMS");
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
            } else if relative == UNINSTALLER {
                locked(&entry.path())?;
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

fn run(mut command: Command, scratch: &Path, timeout_ms: u32) -> io::Result<Vec<u8>> {
    let system = std::env::var_os("SystemRoot").ok_or(io::ErrorKind::NotFound)?;
    let mut child = command
        .current_dir(scratch)
        .env_clear()
        .env("SystemRoot", &system)
        .env("WINDIR", system)
        .env("TEMP", scratch)
        .env("TMP", scratch)
        .env("NDMS_DESKTOP_STATE_DIR", scratch)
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
pub(crate) struct Installation {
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

    pub(super) fn staging(&self) -> io::Result<tempfile::TempDir> {
        self.check()?;
        super::update_dir(self.root.parent())
    }

    pub(super) fn check(&self) -> io::Result<()> {
        require(installed()? == self.root)?;
        verify(&self.root, CURRENT, &self.active)
    }

    pub(super) fn stage(&self, installer: &Path, version: &str, pin: &str) -> io::Result<String> {
        let scratch = installer.parent().ok_or(io::ErrorKind::InvalidInput)?;
        check_scratch(scratch, &self.root)?;
        let setup = locked(installer)?;
        require(digest(&setup)? == pin)?;
        let mut command = Command::new(installer);
        command.args(["/S", "/NDMS-STAGE"]);
        run(command, scratch, 120_000)?;
        let candidate = scratch.join("NDMS");
        let (_, hash) = manifest(&candidate, version)?;
        verify(&candidate, version, &hash)?;
        Ok(hash)
    }
}

const HELPER: &str = "ndms-apply.exe";
const APPLY: &str = "--apply-ndms-update";

#[derive(serde::Serialize, Deserialize)]
struct Handoff {
    parent_handle: usize,
    active: String,
    version: String,
    manifest: String,
    restart: bool,
}

impl Installation {
    pub(super) fn schedule(
        &self,
        scratch: &Path,
        version: &str,
        candidate: &str,
        restart: Option<Command>,
    ) -> io::Result<()> {
        check_scratch(scratch, &self.root)?;
        let source = self.root.join(DESKTOP);
        require(std::env::current_exe()? == source)?;
        let mut original = locked(&source)?;
        let helper = scratch.join(HELPER);
        io::copy(&mut original, &mut File::create_new(&helper)?)?;
        let copy = locked(&helper)?;
        require(digest(&copy)? == digest(&original)?)?;
        let mut command = Command::new(&helper);
        command
            .arg(APPLY)
            .current_dir(scratch)
            .stdin(Stdio::piped())
            .creation_flags(CREATE_NO_WINDOW);
        if let Some(restart) = &restart {
            command.args(restart.get_args());
            for (key, value) in restart.get_envs() {
                if let Some(value) = value {
                    command.env(key, value);
                } else {
                    command.env_remove(key);
                }
            }
        }
        let child = command.spawn()?;
        let job = Handoff {
            parent_handle: duplicate_parent_for(&child)?,
            active: self.active.clone(),
            version: version.to_owned(),
            manifest: candidate.to_owned(),
            restart: restart.is_some(),
        };
        serde_json::to_writer(child.stdin.ok_or(io::ErrorKind::BrokenPipe)?, &job)?;
        Ok(())
    }
}

fn check_scratch(scratch: &Path, root: &Path) -> io::Result<()> {
    require(
        scratch.parent() == root.parent()
            && scratch
                .file_name()
                .and_then(|name| name.to_str())
                .is_some_and(|name| name.starts_with(".ndms-update-")),
    )?;
    directory(scratch)
}

fn duplicate_parent_for(child: &std::process::Child) -> io::Result<usize> {
    use windows_sys::Win32::{
        Foundation::DuplicateHandle,
        System::Threading::{
            GetCurrentProcess, PROCESS_QUERY_LIMITED_INFORMATION, PROCESS_SYNCHRONIZE,
        },
    };
    let mut handle = std::ptr::null_mut();
    // SAFETY: both processes are live. Only the child owns the resulting handle,
    // which stays valid even if the parent exits before the helper starts.
    let copied = unsafe {
        let current = GetCurrentProcess();
        DuplicateHandle(
            current,
            current,
            child.as_raw_handle(),
            &mut handle,
            PROCESS_QUERY_LIMITED_INFORMATION | PROCESS_SYNCHRONIZE,
            0,
            0,
        )
    };
    if copied == 0 {
        return Err(io::Error::last_os_error());
    }
    Ok(handle as usize)
}

fn wait_for_exit(parent: usize) -> io::Result<()> {
    use windows_sys::Win32::{
        Foundation::HANDLE,
        System::Threading::{GetExitCodeProcess, GetProcessId},
    };
    let process = parent as HANDLE;
    let mut code = 1;
    // SAFETY: check that the pipe supplied a process handle before waiting on it.
    unsafe {
        let pid = GetProcessId(process);
        require(pid != 0 && pid != std::process::id())?;
        let clean = WaitForSingleObject(process, 120_000) == WAIT_OBJECT_0
            && GetExitCodeProcess(process, &mut code) != 0
            && code == 0;
        CloseHandle(process);
        require(clean)
    }
}

fn move_new(from: &Path, to: &Path) -> io::Result<()> {
    use std::os::windows::ffi::OsStrExt;
    use windows_sys::Win32::Storage::FileSystem::MoveFileW;
    let wide = |path: &Path| {
        path.as_os_str()
            .encode_wide()
            .chain([0])
            .collect::<Vec<_>>()
    };
    // SAFETY: both paths are terminated. MoveFileW refuses an existing destination.
    if unsafe { MoveFileW(wide(from).as_ptr(), wide(to).as_ptr()) } == 0 {
        return Err(io::Error::last_os_error());
    }
    Ok(())
}

fn probe(scratch: &Path, version: &str) -> io::Result<()> {
    for (exe, label) in [(DESKTOP, "ndms-desktop"), ("ndms.exe", "ndms-cli")] {
        let mut command = Command::new(scratch.join("NDMS").join(exe));
        command.arg("--version");
        let stdout = run(command, scratch, 10_000)?;
        require(String::from_utf8_lossy(&stdout).trim() == format!("{label} {version}"))?;
    }
    Ok(())
}

pub(crate) fn apply_pending(
    launch: impl FnOnce(&mut Command) -> io::Result<()>,
) -> io::Result<bool> {
    if std::env::args_os().nth(1).as_deref() != Some(std::ffi::OsStr::new(APPLY)) {
        return Ok(false);
    }
    let helper = std::env::current_exe()?;
    let scratch = helper.parent().ok_or(io::ErrorKind::InvalidInput)?;
    require(helper == scratch.join(HELPER))?;
    let job: Handoff = serde_json::from_reader(io::stdin().take(4096))?;
    let version = semver::Version::parse(&job.version).map_err(|_| io::ErrorKind::InvalidData)?;
    require(
        version.pre.is_empty()
            && version.build.is_empty()
            && version > semver::Version::parse(CURRENT).unwrap(),
    )?;
    wait_for_exit(job.parent_handle)?;
    let root = installed()?;
    check_scratch(scratch, &root)?;
    let candidate = scratch.join("NDMS");
    let previous = scratch.join("previous");
    verify(&root, CURRENT, &job.active)?;
    require(digest(&locked(&helper)?)? == digest(&locked(&root.join(DESKTOP))?)?)?;
    verify(&candidate, &job.version, &job.manifest)?;
    probe(scratch, &job.version)?;
    verify(&candidate, &job.version, &job.manifest)?;
    move_new(&root, &previous)?;
    if let Err(error) = move_new(&candidate, &root) {
        move_new(&previous, &root)?;
        return Err(error);
    }
    let result = verify(&previous, CURRENT, &job.active)
        .and_then(|_| verify(&root, &job.version, &job.manifest))
        .and_then(|_| {
            if job.restart {
                launch(Command::new(root.join(DESKTOP)).args(std::env::args_os().skip(2)))?;
            }
            Ok(())
        });
    if let Err(error) = result {
        move_new(&root, &candidate)?;
        move_new(&previous, &root)?;
        return Err(error);
    }
    Ok(true)
}
