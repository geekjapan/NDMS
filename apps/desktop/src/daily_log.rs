// SPDX-License-Identifier: AGPL-3.0-only
// Based on Nota's LogSink.cs at ea4778c2.
// Copyright (c) 2026 Nota DAW Team and contributors. See AUTHORS and LICENSES/.

//! One text file a day in the logs folder. NDMS never deletes or shortens it.
//!
//! Lines hold fixed words and numbers only. Names, paths, error texts and anything that a
//! person typed stay out, so a file can be shown to someone else.

use std::{
    fmt::Display,
    fs::{self, File, OpenOptions},
    io::{self, Write},
    panic::PanicHookInfo,
    path::{Path, PathBuf},
    sync::{Mutex, OnceLock},
};

use chrono::{DateTime, Utc};

#[cfg(test)]
mod tests;

/// The folder that holds the logs folder. Nothing is written before [`start`].
static ROOT: OnceLock<Mutex<PathBuf>> = OnceLock::new();

#[derive(Clone, Copy)]
enum Level {
    Info,
    Warn,
    Error,
}

pub(crate) fn start(root: Option<&Path>) {
    let Some(root) = root else {
        return;
    };
    // The first start of all makes the folder.
    if fs::create_dir_all(root).is_err() || ROOT.set(Mutex::new(root.to_owned())).is_err() {
        return;
    }
    info(format_args!("--- session start · NDMS · {} ---", system()));
    let show = std::panic::take_hook();
    std::panic::set_hook(Box::new(move |panic| {
        // A panic inside a write would wait for itself.
        if let Some(root) = ROOT.get()
            && let Ok(root) = root.try_lock()
        {
            let _ = append(&root, Utc::now(), Level::Error, &panicked(panic));
        }
        show(panic);
    }));
}

pub(crate) fn info(message: impl Display) {
    write(Level::Info, &message);
}

pub(crate) fn warn(message: impl Display) {
    write(Level::Warn, &message);
}

pub(crate) fn error(message: impl Display) {
    write(Level::Error, &message);
}

/// A full disk or a folder without access must not stop the app.
fn write(level: Level, message: &dyn Display) {
    if let Some(root) = ROOT.get() {
        let root = root.lock().unwrap_or_else(|locked| locked.into_inner());
        let _ = append(&root, Utc::now(), level, message);
    }
}

fn append(root: &Path, now: DateTime<Utc>, level: Level, message: &dyn Display) -> io::Result<()> {
    let level = match level {
        Level::Info => "INFO",
        Level::Warn => "WARN",
        Level::Error => "ERROR",
    };
    let end = if cfg!(windows) { "\r\n" } else { "\n" };
    let line = format!(
        "{} {level} {message}{end}",
        now.to_rfc3339_opts(chrono::SecondsFormat::Millis, true)
    );
    let path = folder(root)?.join(format!("ndms-{}.log", now.format("%Y%m%d")));
    open(&path)?.write_all(line.as_bytes())
}

/// The logs folder, made when it is missing. A link in its place is refused.
pub(crate) fn folder(root: &Path) -> io::Result<PathBuf> {
    if !root.symlink_metadata()?.is_dir() {
        return Err(io::ErrorKind::NotADirectory.into());
    }
    let logs = root.join(crate::settings::storage::LOGS);
    match fs::create_dir(&logs) {
        Err(error) if error.kind() != io::ErrorKind::AlreadyExists => Err(error),
        _ if !logs.symlink_metadata()?.is_dir() => Err(io::ErrorKind::NotADirectory.into()),
        _ => Ok(logs),
    }
}

fn open(path: &Path) -> io::Result<File> {
    let mut options = OpenOptions::new();
    options.append(true).create(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        let flags = rustix::fs::OFlags::NOFOLLOW | rustix::fs::OFlags::NONBLOCK;
        options.mode(0o600).custom_flags(flags.bits() as i32);
    }
    #[cfg(windows)]
    {
        use std::os::windows::fs::OpenOptionsExt;
        const OPEN_REPARSE_POINT: u32 = 0x0020_0000;
        options.custom_flags(OPEN_REPARSE_POINT);
    }
    let file = options.open(path)?;
    if !file.metadata()?.is_file() {
        return Err(io::ErrorKind::InvalidInput.into());
    }
    Ok(file)
}

/// Where the app failed, without the message: that can hold a path or a name.
fn panicked(panic: &PanicHookInfo<'_>) -> String {
    let thread = std::thread::current();
    let place = panic.location().map(|at| {
        let file = at.file().rsplit(['/', '\\']).next().unwrap_or_default();
        format!(" at {file}:{}", at.line())
    });
    format!(
        "Unhandled exception{} in thread {}",
        place.unwrap_or_default(),
        thread.name().unwrap_or("without a name")
    )
}

fn system() -> String {
    #[cfg(unix)]
    let version = rustix::system::uname()
        .release()
        .to_string_lossy()
        .into_owned();
    #[cfg(windows)]
    let version = {
        use windows_sys::{
            Wdk::System::SystemServices::RtlGetVersion,
            Win32::System::SystemInformation::OSVERSIONINFOW,
        };
        let mut info = OSVERSIONINFOW {
            dwOSVersionInfoSize: size_of::<OSVERSIONINFOW>() as u32,
            ..Default::default()
        };
        // SAFETY: the structure is writable and states its own size.
        unsafe { RtlGetVersion(&mut info) };
        format!(
            "{}.{}.{}",
            info.dwMajorVersion, info.dwMinorVersion, info.dwBuildNumber
        )
    };
    format!("{} {version}", std::env::consts::OS)
}
