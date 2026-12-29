// SPDX-License-Identifier: AGPL-3.0-only
// User directory rules adapted from Nota's UserDirs.cs at ea4778c2.
// Copyright (c) 2026 Nota DAW Team and contributors. See AUTHORS.

use std::path::{Path, PathBuf};

#[derive(Default)]
pub(super) struct Locations {
    pub(super) projects: Option<PathBuf>,
    pub(super) samples: Option<PathBuf>,
}

impl Locations {
    pub(super) fn system() -> Self {
        if cfg!(test) {
            return Self::default();
        }
        let home = std::env::var_os(if cfg!(windows) { "USERPROFILE" } else { "HOME" })
            .map(PathBuf::from)
            .filter(|path| path.is_absolute());
        let (documents, music) = platform_dirs(home.as_deref());
        Self::from_base_dirs(home.as_deref(), documents, music)
    }

    fn from_base_dirs(
        home: Option<&Path>,
        documents: Option<PathBuf>,
        music: Option<PathBuf>,
    ) -> Self {
        let location = |known: Option<PathBuf>, fallback, name| {
            known
                .filter(|path| path.is_absolute())
                .or_else(|| home.map(|path| path.join(fallback)))
                .map(|base| base.join(name))
        };
        Self {
            projects: location(documents, "Documents", "NDMS Projects"),
            samples: location(music, "Music", "NDMS Samples"),
        }
    }
}

// A missing library folder is shown as configured, but the picker needs an existing location.
pub(super) fn picker_directory(path: &Path) -> Option<&Path> {
    if path.is_dir() {
        return Some(path);
    }
    path.parent()
        .filter(|parent| parent.is_absolute() && parent.is_dir())
}

pub(super) fn create_default_folder(path: &Path) -> Result<(), String> {
    use std::io::ErrorKind;

    let location_error = |error| {
        format!(
            "Could not use the default folder {}: {error}",
            path.display()
        )
    };
    let unicode_error = || {
        format!(
            "The default folder must have a Unicode path: {}",
            path.display()
        )
    };
    if path.to_str().is_none() {
        return Err(unicode_error());
    }
    for ancestor in path.ancestors() {
        match ancestor.symlink_metadata() {
            Ok(_) => {
                let target = ancestor.canonicalize().map_err(location_error)?;
                if target.to_str().is_none() {
                    return Err(unicode_error());
                }
                return std::fs::create_dir_all(path).map_err(location_error);
            }
            Err(error) if error.kind() == ErrorKind::NotFound => continue,
            Err(error) => return Err(location_error(error)),
        }
    }
    Err(format!(
        "Could not find a parent for the default folder {}.",
        path.display()
    ))
}

#[cfg(target_os = "macos")]
fn platform_dirs(_home: Option<&Path>) -> (Option<PathBuf>, Option<PathBuf>) {
    use objc2::{
        msg_send,
        rc::autoreleasepool,
        runtime::{AnyObject, Bool},
    };
    use std::ffi::{CStr, OsStr, c_char};
    use std::os::unix::ffi::OsStrExt;

    #[link(name = "Foundation", kind = "framework")]
    unsafe extern "C-unwind" {
        fn NSSearchPathForDirectoriesInDomains(
            directory: usize,
            domain_mask: usize,
            expand_tilde: Bool,
        ) -> *mut AnyObject;
    }

    let lookup = |directory| {
        autoreleasepool(|_| {
            // Foundation owns the array and its strings until the pool drains.
            unsafe {
                let paths =
                    NSSearchPathForDirectoriesInDomains(directory, 1, Bool::YES).as_ref()?;
                let path: *const AnyObject = msg_send![paths, firstObject];
                let bytes: *const c_char = msg_send![path.as_ref()?, fileSystemRepresentation];
                (!bytes.is_null())
                    .then(|| PathBuf::from(OsStr::from_bytes(CStr::from_ptr(bytes).to_bytes())))
            }
        })
    };
    const DOCUMENT_DIRECTORY: usize = 9;
    const MUSIC_DIRECTORY: usize = 18;
    (lookup(DOCUMENT_DIRECTORY), lookup(MUSIC_DIRECTORY))
}

#[cfg(windows)]
fn platform_dirs(_home: Option<&Path>) -> (Option<PathBuf>, Option<PathBuf>) {
    use std::ffi::{OsString, c_void};
    use std::os::windows::ffi::OsStringExt;
    use std::ptr::{NonNull, null_mut};
    use windows_sys::core::GUID;

    #[link(name = "shell32")]
    unsafe extern "system" {
        fn SHGetKnownFolderPath(
            folder: *const GUID,
            flags: u32,
            token: windows_sys::Win32::Foundation::HANDLE,
            path: *mut *mut u16,
        ) -> i32;
    }

    #[link(name = "ole32")]
    unsafe extern "system" {
        fn CoTaskMemFree(memory: *mut c_void);
    }

    const DOCUMENTS: GUID = GUID::from_u128(0xfdd39ad0_238f_46af_adb4_6c85480369c7);
    const MUSIC: GUID = GUID::from_u128(0x4bd8d571_6d19_48d3_be97_422220080e43);
    const DONT_VERIFY: u32 = 0x4000;
    let lookup = |folder: &GUID| {
        let mut path = null_mut();
        // Windows returns a NUL-terminated UTF-16 path in a COM allocation.
        unsafe {
            let result = SHGetKnownFolderPath(folder, DONT_VERIFY, null_mut(), &mut path);
            let path = NonNull::new(path)?;
            let value = (result >= 0).then(|| {
                let mut len = 0;
                while *path.as_ptr().add(len) != 0 {
                    len += 1;
                }
                PathBuf::from(OsString::from_wide(std::slice::from_raw_parts(
                    path.as_ptr(),
                    len,
                )))
            });
            CoTaskMemFree(path.as_ptr().cast());
            value
        }
    };
    (lookup(&DOCUMENTS), lookup(&MUSIC))
}

#[cfg(target_os = "linux")]
fn platform_dirs(home: Option<&Path>) -> (Option<PathBuf>, Option<PathBuf>) {
    let config_home = std::env::var_os("XDG_CONFIG_HOME").map(PathBuf::from);
    let content =
        xdg_file(home, config_home.as_deref()).and_then(|file| std::fs::read_to_string(file).ok());
    let lookup = |key| xdg_base(content.as_deref()?, key, home);
    (lookup("XDG_DOCUMENTS_DIR"), lookup("XDG_MUSIC_DIR"))
}

#[cfg(not(any(target_os = "macos", target_os = "linux", windows)))]
fn platform_dirs(_home: Option<&Path>) -> (Option<PathBuf>, Option<PathBuf>) {
    (None, None)
}

#[cfg(any(test, target_os = "linux"))]
fn xdg_file(home: Option<&Path>, config_home: Option<&Path>) -> Option<PathBuf> {
    config_home
        .filter(|path| path.is_absolute())
        .map(Path::to_path_buf)
        .or_else(|| home.map(|path| path.join(".config")))
        .map(|config| config.join("user-dirs.dirs"))
}

#[cfg(any(test, target_os = "linux"))]
fn xdg_base(content: &str, key: &str, home: Option<&Path>) -> Option<PathBuf> {
    let value = content.lines().find_map(|line| {
        let (name, value) = line.trim().split_once('=')?;
        (name == key).then(|| value.trim())
    })?;
    let value = if let Some(quoted) = value.strip_prefix('"') {
        let mut chars = quoted.chars().peekable();
        let mut path = String::new();
        loop {
            match chars.next()? {
                '"' => break path,
                '\\' if matches!(chars.peek(), Some('"' | '\\' | '$' | '`')) => {
                    path.push(chars.next()?);
                }
                character => path.push(character),
            }
        }
    } else {
        value.split('#').next()?.trim().to_owned()
    };
    let unquoted = value.trim_end_matches('/');
    if unquoted == "$HOME" {
        return home.map(Path::to_path_buf);
    }
    if let Some(relative) = value.strip_prefix("$HOME/") {
        return home.map(|path| path.join(relative.trim_start_matches('/')));
    }
    Path::new(&value)
        .is_absolute()
        .then(|| PathBuf::from(value))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    #[cfg(unix)]
    fn f2085_localized_known_directories_and_xdg_paths() {
        let home = Path::new("/fixture/home");
        let config = xdg_file(Some(home), Some(Path::new("/fixture/config"))).unwrap();
        assert_eq!(config, Path::new("/fixture/config/user-dirs.dirs"));
        assert_eq!(
            xdg_file(Some(home), Some(Path::new("relative"))).unwrap(),
            home.join(".config/user-dirs.dirs")
        );
        let content = r#"
# Synthetic localized and redirected locations
XDG_DOCUMENTS_DIR="$HOME/Dokumente \"Studio\"" # notes
XDG_MUSIC_DIR="/Volumes/Scratch/Musik Aufnahme\\Live"
"#;
        let resolved = Locations::from_base_dirs(
            Some(home),
            xdg_base(content, "XDG_DOCUMENTS_DIR", Some(home)),
            xdg_base(content, "XDG_MUSIC_DIR", Some(home)),
        );
        assert_eq!(
            resolved.projects.unwrap(),
            home.join("Dokumente \"Studio\"/NDMS Projects")
        );
        assert_eq!(
            resolved.samples.unwrap(),
            Path::new("/Volumes/Scratch/Musik Aufnahme\\Live/NDMS Samples")
        );
        let defaults = Locations::from_base_dirs(
            Some(home),
            Some(PathBuf::from("/fixtures/書類")),
            xdg_base("XDG_MUSIC_DIR=\"$HOME/\"", "XDG_MUSIC_DIR", Some(home)),
        );
        assert_eq!(
            defaults.projects.unwrap(),
            Path::new("/fixtures/書類/NDMS Projects")
        );
        assert_eq!(defaults.samples.unwrap(), home.join("NDMS Samples"));
        let fallback = Locations::from_base_dirs(
            Some(home),
            xdg_base(
                "XDG_DOCUMENTS_DIR=\"unfinished",
                "XDG_DOCUMENTS_DIR",
                Some(home),
            ),
            None,
        );
        assert_eq!(
            fallback.projects.unwrap(),
            home.join("Documents/NDMS Projects")
        );
        assert_eq!(fallback.samples.unwrap(), home.join("Music/NDMS Samples"));
    }
}
