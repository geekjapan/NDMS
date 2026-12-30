// SPDX-License-Identifier: AGPL-3.0-only
// Adapted from Nota DAW ThemeFolder at ea4778c2. Copyright (c) 2026 Nota DAW Team and contributors.

use std::{
    collections::BTreeSet,
    ffi::{OsStr, OsString},
    fs::File,
    io::{self, Read},
    path::Path,
    sync::Arc,
};

use ndms_mcp::ThemeDraft;

mod actions;
mod catalog;
pub(crate) use actions::{duplicate, open_folder};
pub(crate) use catalog::CatalogThemes;

const MAX_ENTRIES: usize = 128;
const MAX_FILE_BYTES: u64 = 256 * 1024;
const BUILT_IN_IDS: [&str; 4] = [
    "studio-dark",
    "studio-light",
    "ember-graphite",
    "ember-paper",
];

#[derive(Clone, Default)]
pub(crate) struct UserThemes {
    pub(crate) choices: Arc<[ThemeDraft]>,
    /// The file of each choice, in the same order.
    pub(crate) files: Arc<[OsString]>,
    pub(crate) problems: Vec<(String, String)>,
    pub(crate) shared_problems: Arc<[&'static str]>,
}

impl UserThemes {
    pub(crate) fn scan(path: &Path) -> Self {
        let mut catalog = Self::default();
        let (mut names, open) = match directory(path) {
            Ok(dir) => dir,
            Err(error) if error.kind() == io::ErrorKind::NotFound => return catalog,
            Err(error) => {
                catalog.problems.push(("Themes".into(), error.to_string()));
                catalog.shared_problems = ["The Themes folder could not be read"].into();
                return catalog;
            }
        };
        names.sort_unstable();
        let mut ids = BTreeSet::from(BUILT_IN_IDS.map(str::to_owned));
        let mut choices = Vec::new();
        let mut files = Vec::new();
        let mut shared_problems = Vec::new();
        for name in names {
            if !Path::new(&name)
                .extension()
                .is_some_and(|ext| ext.eq_ignore_ascii_case("json"))
            {
                continue;
            }
            let (reason, shared_reason) =
                match open(&name).map_err(|e| e.to_string()).and_then(parse) {
                    Ok(theme) if ids.insert(theme.id().to_owned()) => {
                        choices.push(theme);
                        files.push(name);
                        continue;
                    }
                    Ok(theme) => (
                        format!("Theme ID {} is already in use", label(theme.id())),
                        "Theme ID is already in use",
                    ),
                    Err(reason) => (reason, "Theme file could not be read or validated"),
                };
            catalog
                .problems
                .push((label(&name.to_string_lossy()), reason));
            shared_problems.push(shared_reason);
        }
        catalog.choices = choices.into();
        catalog.files = files.into();
        catalog.shared_problems = shared_problems.into();
        catalog
    }

    pub(crate) fn find(&self, id: &str, light: bool) -> Option<&ThemeDraft> {
        self.choices
            .iter()
            .find(|theme| theme.id() == id && is_light(theme) == light)
    }
}

pub(crate) fn is_light(theme: &ThemeDraft) -> bool {
    theme.data()["kind"] == "light"
}

pub(crate) fn label(value: &str) -> String {
    value
        .chars()
        .take(240)
        .map(|ch| if ch.is_control() { '�' } else { ch })
        .collect()
}

fn parse(file: File) -> Result<ThemeDraft, String> {
    let metadata = file.metadata().map_err(|e| e.to_string())?;
    if !metadata.is_file() {
        return Err("Expected a regular theme file".into());
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        if metadata.nlink() != 1 {
            return Err("Expected a theme file with one filesystem link".into());
        }
    }
    let too_large = || "Theme file exceeds 256 KiB".to_owned();
    if metadata.len() > MAX_FILE_BYTES {
        return Err(too_large());
    }
    let mut bytes = Vec::new();
    file.take(MAX_FILE_BYTES + 1)
        .read_to_end(&mut bytes)
        .map_err(|e| e.to_string())?;
    if bytes.len() as u64 > MAX_FILE_BYTES {
        return Err(too_large());
    }
    let source = std::str::from_utf8(&bytes).map_err(|_| "Theme file must be UTF-8")?;
    ThemeDraft::parse(source).map_err(|validation| {
        validation["problems"]
            .as_array()
            .into_iter()
            .flatten()
            .take(3)
            .filter_map(|p| p["message"].as_str())
            .map(label)
            .collect::<Vec<_>>()
            .join(". ")
    })
}

fn bounded(entries: impl Iterator<Item = io::Result<OsString>>) -> io::Result<Vec<OsString>> {
    let names = entries
        .take(MAX_ENTRIES + 1)
        .collect::<io::Result<Vec<_>>>()?;
    if names.len() > MAX_ENTRIES {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "Themes folder exceeds 128 entries",
        ));
    }
    Ok(names)
}

#[cfg(unix)]
fn open_directory(path: &Path, create: bool) -> io::Result<rustix::fd::OwnedFd> {
    use rustix::fs::{Mode, OFlags, mkdirat, open, openat};
    use std::path::Component;

    let mut parts = path.components().peekable();
    if parts.next() != Some(Component::RootDir) {
        return Err(io::ErrorKind::InvalidInput.into());
    }
    let dirs = OFlags::RDONLY | OFlags::CLOEXEC | OFlags::NOFOLLOW | OFlags::DIRECTORY;
    let mut parent = open("/", dirs, Mode::empty())?;
    let mut depth = 0;
    while let Some(part) = parts.next() {
        let Component::Normal(name) = part else {
            return Err(io::ErrorKind::InvalidInput.into());
        };
        if depth >= 64 {
            return Err(io::ErrorKind::InvalidInput.into());
        }
        if create && parts.peek().is_none() {
            match mkdirat(&parent, name, Mode::RUSR | Mode::WUSR | Mode::XUSR) {
                Ok(()) | Err(rustix::io::Errno::EXIST) => {}
                Err(error) => return Err(error.into()),
            }
        }
        parent = openat(&parent, name, dirs, Mode::empty())?;
        depth += 1;
    }
    Ok(parent)
}

#[cfg(unix)]
fn directory(path: &Path) -> io::Result<(Vec<OsString>, impl Fn(&OsStr) -> io::Result<File>)> {
    use rustix::fs::{AtFlags, Dir, FileType, Mode, OFlags, openat, statat};
    use std::os::unix::ffi::OsStrExt;

    let parent = open_directory(path, false)?;
    let flags = OFlags::RDONLY | OFlags::CLOEXEC | OFlags::NOFOLLOW;
    let names = bounded(Dir::read_from(&parent)?.filter_map(|entry| match entry {
        Ok(entry) => {
            let name = entry.file_name().to_bytes();
            (!matches!(name, b"." | b"..")).then(|| Ok(OsStr::from_bytes(name).to_owned()))
        }
        Err(error) => Some(Err(error.into())),
    }))?;
    Ok((names, move |name: &OsStr| {
        let stat = statat(&parent, name, AtFlags::SYMLINK_NOFOLLOW)?;
        if FileType::from_raw_mode(stat.st_mode) != FileType::RegularFile || stat.st_nlink != 1 {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "Expected a regular theme file without links",
            ));
        }
        Ok(openat(
            &parent,
            name,
            flags | OFlags::NONBLOCK | OFlags::NOCTTY,
            Mode::empty(),
        )?
        .into())
    }))
}

#[cfg(windows)]
fn directory(path: &Path) -> io::Result<(Vec<OsString>, impl Fn(&OsStr) -> io::Result<File>)> {
    use std::{
        fs,
        os::windows::fs::MetadataExt,
        path::{Component, Prefix},
    };
    let mut parts = path.components();
    let Some(Component::Prefix(prefix)) = parts.next() else {
        return Err(io::ErrorKind::InvalidInput.into());
    };
    if !matches!(prefix.kind(), Prefix::Disk(_) | Prefix::VerbatimDisk(_))
        || parts.next() != Some(Component::RootDir)
    {
        return Err(io::ErrorKind::InvalidInput.into());
    }
    let mut ancestor = std::path::PathBuf::from(prefix.as_os_str());
    ancestor.push(r"\");
    for (depth, part) in parts.enumerate() {
        let Component::Normal(name) = part else {
            return Err(io::ErrorKind::InvalidInput.into());
        };
        if depth >= 64 {
            return Err(io::ErrorKind::InvalidInput.into());
        }
        ancestor.push(name);
        let meta = fs::symlink_metadata(&ancestor)?;
        if !meta.is_dir() || meta.file_attributes() & 0x0400 != 0 {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "Expected a Themes directory without links",
            ));
        }
    }
    let names = bounded(fs::read_dir(path)?.map(|entry| entry.map(|entry| entry.file_name())))?;
    let path = path.to_owned();
    Ok((names, move |name: &OsStr| {
        ndms_project::windows_files::open_source(&path.join(name)).map(|(file, _)| file)
    }))
}

#[cfg(not(any(unix, windows)))]
fn directory(_path: &Path) -> io::Result<(Vec<OsString>, fn(&OsStr) -> io::Result<File>)> {
    Err(io::ErrorKind::Unsupported.into())
}
