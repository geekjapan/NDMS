// SPDX-License-Identifier: AGPL-3.0-only
// OS handoff adapted from Nota's MainWindow.Browser.cs at ea4778c2.
// Copyright (c) 2026 Nota DAW Team and contributors. See AUTHORS.

use std::{
    fs, io,
    path::Path,
    process::{Command, Stdio},
    thread::JoinHandle,
};

use super::ProjectTarget;

pub(crate) const SUPPORTED: bool = cfg!(any(target_os = "linux", target_os = "macos"));

#[derive(Default)]
pub(super) struct SystemTrash {
    pending: Option<JoinHandle<Result<String, String>>>,
    project: bool,
    #[cfg(test)]
    pub(super) mock: Option<std::path::PathBuf>,
}

enum Item {
    Project(ProjectTarget),
    Preset {
        path: std::path::PathBuf,
        directory: ndms_scripts::LibraryDirectory,
        identity: ndms_scripts::LibraryFileIdentity,
    },
}

impl Item {
    fn checked_path(&self) -> io::Result<(&Path, fs::File)> {
        match self {
            Self::Project(target) => Ok((&target.path, target.lock_for_system_trash()?)),
            Self::Preset {
                path,
                directory,
                identity,
            } => {
                directory.check_current()?;
                let name = path.file_name().ok_or(io::ErrorKind::InvalidInput)?;
                let (file, current) = directory.open_file_with_identity(name)?;
                if *identity != current {
                    return Err(io::Error::other("Preset copy changed before the move."));
                }
                Ok((path, file))
            }
        }
    }
}

/// Append the already checked, absolute path as one literal argument at handoff.
pub(crate) fn command() -> io::Result<Command> {
    let mut command = if cfg!(target_os = "linux") {
        let mut gio = Command::new("/usr/bin/gio");
        gio.args(["trash", "--"]);
        gio
    } else if cfg!(target_os = "macos") {
        let mut finder = Command::new("/usr/bin/osascript");
        finder.args([
            "-e",
            r#"on run argv
            set targetItem to POSIX file (item 1 of argv)
            tell application "Finder" to delete targetItem
        end run"#,
        ]);
        finder
    } else {
        return Err(io::ErrorKind::Unsupported.into());
    };
    command
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null());
    Ok(command)
}

impl SystemTrash {
    pub(super) fn busy(&self) -> bool {
        self.pending.is_some()
    }

    pub(super) fn start_project(&mut self, target: ProjectTarget) -> Result<(), String> {
        self.start(Item::Project(target))
    }

    pub(super) fn send_preset_copy(
        &mut self,
        settings: &Path,
        preset: &super::presets::Preset,
    ) -> Result<(), String> {
        let create_copy = || -> io::Result<Item> {
            let folder = settings.parent().ok_or(io::ErrorKind::InvalidInput)?;
            let directory = ndms_scripts::LibraryDirectory::open(folder, false)?;
            let copy = directory.stage_with(|file| {
                serde_json::to_writer_pretty(file, preset)?;
                Ok(())
            })?;
            let identity = copy.file_identity()?;
            let name = format!(
                "NDMS-Preset-{}.json",
                chrono::Utc::now().format("%Y%m%d-%H%M%S-%f")
            );
            copy.publish_new(&name)?;
            Ok(Item::Preset {
                path: folder.join(name),
                directory,
                identity,
            })
        };
        self.start(create_copy().map_err(|e| e.to_string())?)
    }

    fn start(&mut self, item: Item) -> Result<(), String> {
        if self.busy() {
            return Err("A System Trash operation is still in progress.".into());
        }
        #[cfg(test)]
        let mock = self.mock.clone();
        let project = matches!(item, Item::Project(_));
        let task = std::thread::Builder::new()
            .name("ndms-system-trash".into())
            .spawn(move || {
                let (path, _lock) = item.checked_path().map_err(|e| e.to_string())?;
                if !path.is_absolute() || !path.canonicalize().is_ok_and(|p| p == path) {
                    return Err("Trash location changed before the move.".into());
                }
                let mut request = command().map_err(|e| e.to_string())?;
                request.arg(path);
                #[cfg(not(test))]
                let accepted = request.status().is_ok_and(|status| status.success());
                #[cfg(test)]
                let accepted = mock.is_some_and(|dir| {
                    let source = std::path::Path::new(request.get_args().last().unwrap());
                    let to = dir.join(source.file_name().unwrap());
                    !to.exists() && fs::rename(source, to).is_ok()
                });
                let remaining = fs::symlink_metadata(path);
                if matches!(item, Item::Preset { .. }) {
                    return match remaining {
                        Err(e) if e.kind() == io::ErrorKind::NotFound && accepted =>
                            Ok("Copy sent to System Trash. Restore the preset from Preset Trash.".into()),
                        Ok(_) => Err(format!("Preset saved in Preset Trash. System Trash unavailable. Copy retained at {}.", path.display())),
                        _ => Err("Move unconfirmed. Restore the preset from Preset Trash.".into()),
                    };
                }
                match remaining {
                    Err(e) if e.kind() == io::ErrorKind::NotFound && accepted => {
                        Ok("Restore from System Trash first, then from Project Trash.".into())
                    }
                    Ok(_) => Err(
                        "System Trash unavailable. The project is still in Project Trash.".into(),
                    ),
                    _ => Err("Move unconfirmed. Check System Trash and Project Trash.".into()),
                }
            })
            .map_err(|e| e.to_string())?;
        self.project = project;
        self.pending = Some(task);
        Ok(())
    }

    pub(super) fn poll(
        &mut self,
        ctx: &eframe::egui::Context,
    ) -> Option<(Result<String, String>, bool)> {
        if !self.pending.as_ref()?.is_finished() {
            ctx.request_repaint_after(std::time::Duration::from_millis(50));
            return None;
        }
        let result = self.pending.take()?.join().unwrap_or_else(|_| {
            Err("Move interrupted. Check System Trash and the browser.".into())
        });
        Some((result, self.project))
    }
}
