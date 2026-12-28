// SPDX-License-Identifier: AGPL-3.0-only
// Adapted from Nota DAW PreferencesWindow.Skins and ThemeFile at ea4778c2.
// Copyright (c) 2026 Nota DAW Team and contributors.

use std::{io, path::Path, process::Command};

use serde_json::Value;
use unicode_normalization::{UnicodeNormalization, char::is_combining_mark};

use super::{BUILT_IN_IDS, MAX_ENTRIES, directory, parse};

pub(crate) fn duplicate(path: &Path, mut data: Value, copy_name: &str) -> io::Result<String> {
    let save = writable(path)?;
    let (entries, open) = directory(path)?;
    if entries.len() == MAX_ENTRIES {
        return Err(io::Error::other("Themes folder exceeds 128 entries"));
    }

    let mut units = 0;
    let name: String = copy_name
        .chars()
        .take_while(|ch| {
            units += ch.len_utf16();
            units <= 40
        })
        .collect();
    let mut slug = String::new();
    for ch in name.nfd().filter(|ch| !is_combining_mark(*ch)) {
        if ch.is_ascii_alphanumeric() {
            slug.push(ch.to_ascii_lowercase());
        } else if !slug.is_empty() && !slug.ends_with('-') {
            slug.push('-');
        }
    }
    let slug = slug.trim_end_matches('-');
    let slug = if slug.is_empty() || slug == "system" {
        "theme"
    } else {
        slug
    };
    let taken: Vec<_> = entries
        .iter()
        .filter(|name| {
            Path::new(name)
                .extension()
                .is_some_and(|ext| ext.eq_ignore_ascii_case("json"))
        })
        .filter_map(|name| parse(open(name).ok()?).ok())
        .collect();
    data["name"] = Value::from(name.trim_end());
    for index in 1..=2 * MAX_ENTRIES + 1 {
        let id = if index == 1 {
            slug.to_owned()
        } else {
            format!("{slug}-{index}")
        };
        let filename = format!("{id}.json");
        if BUILT_IN_IDS.contains(&id.as_str())
            || taken.iter().any(|theme| theme.id() == id)
            || entries
                .iter()
                .any(|name| name.eq_ignore_ascii_case(&filename))
        {
            continue;
        }
        data["id"] = Value::from(id.as_str());
        let mut document = serde_json::to_string_pretty(&data)? + "\n";
        if document.len() as u64 > super::MAX_FILE_BYTES {
            document = serde_json::to_string(&data)?;
        }
        if document.len() as u64 > super::MAX_FILE_BYTES {
            return Err(io::Error::other("Theme file exceeds 256 KiB"));
        }
        match save(&filename, document.as_bytes()) {
            Ok(()) => return Ok(id),
            Err(error) if error.kind() == io::ErrorKind::AlreadyExists => {}
            Err(error) => return Err(error),
        }
    }
    Err(io::Error::other("Could not find a free theme ID"))
}

pub(crate) fn open_folder(
    path: &Path,
    launch: impl FnOnce(Command) -> io::Result<()>,
) -> io::Result<()> {
    let _folder = writable(path)?;
    launch(folder_command(path)?)
}

fn folder_command(path: &Path) -> io::Result<Command> {
    #[cfg(target_os = "macos")]
    let mut command = Command::new("/usr/bin/open");
    #[cfg(target_os = "linux")]
    let mut command = Command::new("xdg-open");
    #[cfg(windows)]
    let mut command = {
        let windows = std::env::var_os("SystemRoot").ok_or(io::ErrorKind::NotFound)?;
        Command::new(std::path::PathBuf::from(windows).join("explorer.exe"))
    };
    #[cfg(any(target_os = "macos", target_os = "linux", windows))]
    {
        #[cfg(windows)]
        let path = {
            let path = path.to_str().ok_or(io::ErrorKind::InvalidInput)?;
            path.strip_prefix(r"\\?\").unwrap_or(path)
        };
        command.arg(path);
        Ok(command)
    }
    #[cfg(not(any(target_os = "macos", target_os = "linux", windows)))]
    Err(io::ErrorKind::Unsupported.into())
}

#[cfg(unix)]
fn writable(path: &Path) -> io::Result<impl Fn(&str, &[u8]) -> io::Result<()>> {
    use rustix::fs::{AtFlags, Mode, OFlags, openat, unlinkat};
    use std::{fs::File, io::Write};

    let folder = super::open_directory(path, true)?;
    let path = path.to_owned();
    Ok(move |destination: &str, data: &[u8]| {
        // Cleanup and publication stay relative to the opened folder, even if it moves.
        let staging =
            tempfile::Builder::new()
                .disable_cleanup(true)
                .make_in(&path, |candidate| {
                    let flags = OFlags::WRONLY | OFlags::CREATE | OFlags::EXCL | OFlags::CLOEXEC;
                    let file = openat(
                        &folder,
                        candidate.file_name().unwrap(),
                        flags,
                        Mode::RUSR | Mode::WUSR,
                    )?;
                    Ok(File::from(file))
                })?;
        let name = staging.path().file_name().unwrap();
        let result = (|| {
            let mut file = staging.as_file();
            file.write_all(data)?;
            file.sync_all()?;
            publish(&folder, name, destination)
        })();
        if result.is_err() {
            let _ = unlinkat(&folder, name, AtFlags::empty());
        }
        result
    })
}

#[cfg(any(
    target_vendor = "apple",
    target_os = "linux",
    target_os = "android",
    target_os = "redox"
))]
fn publish(
    folder: &rustix::fd::OwnedFd,
    name: &std::ffi::OsStr,
    destination: &str,
) -> io::Result<()> {
    use rustix::fs::{RenameFlags, renameat_with};
    renameat_with(folder, name, folder, destination, RenameFlags::NOREPLACE)?;
    Ok(())
}

#[cfg(all(
    unix,
    not(any(
        target_vendor = "apple",
        target_os = "linux",
        target_os = "android",
        target_os = "redox"
    ))
))]
fn publish(
    folder: &rustix::fd::OwnedFd,
    name: &std::ffi::OsStr,
    destination: &str,
) -> io::Result<()> {
    use rustix::fs::{AtFlags, linkat, unlinkat};
    linkat(folder, name, folder, destination, AtFlags::empty())?;
    unlinkat(folder, name, AtFlags::empty())?;
    Ok(())
}

#[cfg(windows)]
fn writable(path: &Path) -> io::Result<impl Fn(&str, &[u8]) -> io::Result<()>> {
    use std::{
        fs::{self, File},
        io::Write,
        os::windows::{
            ffi::OsStrExt,
            fs::{MetadataExt, OpenOptionsExt},
        },
        path::{Component, PathBuf, Prefix},
    };
    use windows_sys::Win32::{
        Storage::FileSystem::{
            FILE_FLAG_BACKUP_SEMANTICS, FILE_FLAG_OPEN_REPARSE_POINT, FILE_SHARE_READ,
            GetDriveTypeW,
        },
        System::WindowsProgramming::{DRIVE_FIXED, DRIVE_REMOVABLE},
    };

    let mut parts = path.components().peekable();
    let Some(Component::Prefix(prefix)) = parts.next() else {
        return Err(io::ErrorKind::InvalidInput.into());
    };
    let (Prefix::Disk(drive) | Prefix::VerbatimDisk(drive)) = prefix.kind() else {
        return Err(io::ErrorKind::InvalidInput.into());
    };
    if parts.next() != Some(Component::RootDir) {
        return Err(io::ErrorKind::InvalidInput.into());
    }
    let mut ancestor = PathBuf::from(format!("{}:\\", char::from(drive)));
    let wide: Vec<_> = ancestor.as_os_str().encode_wide().chain([0]).collect();
    // SAFETY: wide is a NUL-terminated drive root and lives through the call.
    if !matches!(
        unsafe { GetDriveTypeW(wide.as_ptr()) },
        DRIVE_FIXED | DRIVE_REMOVABLE
    ) {
        return Err(io::ErrorKind::InvalidInput.into());
    }
    let mut handles = Vec::new();
    while let Some(part) = parts.next() {
        let Component::Normal(name) = part else {
            return Err(io::ErrorKind::InvalidInput.into());
        };
        if handles.len() >= 64
            || name.to_str().is_none_or(|name| {
                name.ends_with(['.', ' '])
                    || name.chars().any(|ch| {
                        ch.is_control()
                            || matches!(ch, ':' | '/' | '\\' | '*' | '?' | '"' | '<' | '>' | '|')
                    })
            })
        {
            return Err(io::ErrorKind::InvalidInput.into());
        }
        ancestor.push(name);
        if parts.peek().is_none() {
            match fs::create_dir(&ancestor) {
                Ok(()) => {}
                Err(error) if error.kind() == io::ErrorKind::AlreadyExists => {}
                Err(error) => return Err(error),
            }
        }
        let handle = File::options()
            .read(true)
            .share_mode(FILE_SHARE_READ)
            .custom_flags(FILE_FLAG_BACKUP_SEMANTICS | FILE_FLAG_OPEN_REPARSE_POINT)
            .open(&ancestor)?;
        let metadata = handle.metadata()?;
        if !metadata.is_dir() || metadata.file_attributes() & 0x0400 != 0 {
            return Err(io::Error::other(
                "Expected a Themes directory without links",
            ));
        }
        handles.push(handle);
    }
    Ok(move |destination: &str, data: &[u8]| {
        let _held = &handles;
        let mut staging = tempfile::NamedTempFile::new_in(&ancestor)?;
        staging.write_all(data)?;
        staging.as_file().sync_all()?;
        staging.persist_noclobber(ancestor.join(destination))?;
        Ok(())
    })
}

#[cfg(not(any(unix, windows)))]
fn writable(_path: &Path) -> io::Result<fn(&str, &[u8]) -> io::Result<()>> {
    Err(io::ErrorKind::Unsupported.into())
}
