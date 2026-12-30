// SPDX-License-Identifier: AGPL-3.0-only
// A file for each day, after Nota.Infrastructure/Logging/LogSink.cs.
// Copyright (c) 2026 Nota DAW Team and contributors.
//
// NDMS writes tasks and states only. Unlike Nota, it leaves out names, paths, addresses and
// the text of an error, because they can tell what somebody is working on.

use std::fs::{self, OpenOptions};
use std::io::{self, Write};
use std::path::{Path, PathBuf};
use std::sync::OnceLock;

use chrono::{DateTime, Utc};

use crate::Desktop;

#[cfg(test)]
mod tests;

static LOG: OnceLock<Log> = OnceLock::new();

#[derive(Clone, Copy, Debug, PartialEq)]
enum Level {
    Info,
    Warn,
    Error,
}

struct Log {
    folder: PathBuf,
}

impl Log {
    fn write(&self, now: DateTime<Utc>, level: Level, text: &str) -> io::Result<()> {
        let tag = match level {
            Level::Info => "INFO",
            Level::Warn => "WARN",
            Level::Error => "ERROR",
        };
        let text = text.replace(char::is_control, " ");
        let stamp = now.to_rfc3339_opts(chrono::SecondsFormat::Millis, true);
        let line = format!("{stamp} {tag} {text}\n");
        let file = self
            .folder
            .join(format!("ndms-{}.log", now.format("%Y%m%d")));
        // One write, so lines of two threads do not mix.
        OpenOptions::new()
            .create(true)
            .append(true)
            .open(file)?
            .write_all(line.as_bytes())
    }
}

/// The folder of the logs, made when it is missing. A link in its place is refused.
pub(crate) fn folder(root: &Path) -> io::Result<PathBuf> {
    let logs = root.join(crate::settings::storage::LOGS);
    if !root.symlink_metadata()?.is_dir() {
        return Err(io::ErrorKind::NotADirectory.into());
    }
    match fs::create_dir(&logs) {
        Err(error) if error.kind() != io::ErrorKind::AlreadyExists => Err(error),
        _ if !logs.symlink_metadata()?.is_dir() => Err(io::ErrorKind::NotADirectory.into()),
        _ => Ok(logs),
    }
}

/// Starts the log of this process. Until then, nothing is written.
pub(crate) fn start(root: &Path) {
    let folder = fs::create_dir_all(root).and_then(|()| folder(root));
    let Ok(folder) = folder else {
        return;
    };
    if LOG.set(Log { folder }).is_err() {
        return;
    }
    info(&format!(
        "--- session start · NDMS · {} {} ---",
        std::env::consts::OS,
        std::env::consts::ARCH
    ));
    info(&format!("App started · v{}", env!("CARGO_PKG_VERSION")));
    let previous = std::panic::take_hook();
    std::panic::set_hook(Box::new(move |panic| {
        // The message can hold private text. The place in the source is enough to find it.
        let place = panic.location().map(|at| {
            let file: PathBuf = Path::new(at.file()).components().rev().take(4).collect();
            let file: PathBuf = file.components().rev().collect();
            format!(" · {}:{}", file.display(), at.line())
        });
        write(Level::Error, &format!("Panic{}", place.unwrap_or_default()));
        previous(panic);
    }));
}

fn write(level: Level, text: &str) {
    if let Some(log) = LOG.get() {
        // A full disk must not stop the app (LogSink.cs 43).
        let _ = log.write(Utc::now(), level, text);
    }
}

pub(crate) fn info(text: &str) {
    write(Level::Info, text);
}

pub(crate) fn warn(text: &str) {
    write(Level::Warn, text);
}

/// The type keeps out every text that is not written in the source.
pub(crate) fn error(task: &'static str) {
    write(Level::Error, task);
}

/// What the log said last about the audio output and the servers.
#[derive(Clone, Default, PartialEq)]
pub(crate) struct Seen {
    /// The rate and the chosen buffer.
    audio: Option<(u32, Option<u32>)>,
    dropouts: u64,
    mcp: Option<u16>,
    remote: Option<u16>,
}

impl Seen {
    fn changes(&self, now: &Self) -> Vec<(Level, String)> {
        let mut lines = Vec::new();
        if self.audio != now.audio {
            lines.push((
                Level::Info,
                match now.audio {
                    Some((rate, Some(frames))) => {
                        format!("Audio output · {rate} Hz · {frames} frames")
                    }
                    Some((rate, None)) => format!("Audio output · {rate} Hz"),
                    None => "Audio output closed".into(),
                },
            ));
        }
        if now.dropouts > self.dropouts {
            lines.push((Level::Warn, format!("Audio dropout #{}", now.dropouts)));
        }
        for (name, before, port) in [
            ("MCP server", self.mcp, now.mcp),
            ("Remote", self.remote, now.remote),
        ] {
            if before != port {
                lines.push((
                    Level::Info,
                    port.map_or_else(
                        || format!("{name} stopped"),
                        |port| format!("{name} listening on port {port}"),
                    ),
                ));
            }
        }
        lines
    }
}

impl Desktop {
    /// Writes what changed since the last frame.
    pub(crate) fn log_changes(&mut self) {
        if LOG.get().is_none() {
            return;
        }
        let audio = self.playback.audio_status();
        let now = Seen {
            audio: audio.rate.map(|rate| (rate, audio.requested_frames)),
            dropouts: audio.dropouts,
            mcp: self
                .mcp
                .server
                .as_ref()
                .map(|server| server.local_addr().port()),
            remote: self.remote.listening_port(),
        };
        for (level, line) in self.log_seen.changes(&now) {
            write(level, &line);
        }
        self.log_seen = now;
    }
}
