// SPDX-License-Identifier: AGPL-3.0-only
//! Disk images are mounted read-only and hidden. Installers are expanded, never run.

use std::{
    ffi::OsStr,
    fs::File,
    io::{self, Write as _},
    path::{Path, PathBuf},
    process::{Command, Stdio},
    time::Duration,
};

use super::{Format, Tree};
use crate::{Cancellation, Error};

pub(super) fn read(
    tree: &mut Tree,
    format: Format,
    mut file: File,
    cancel: &Cancellation,
) -> Result<(), Error> {
    let work = tempfile::tempdir()?;
    let image = work.path().join("package");
    io::copy(&mut file, &mut File::create_new(&image)?)?;
    let folder = work.path().join("contents");
    if format == Format::Installer {
        run(
            "/usr/sbin/pkgutil",
            &[
                OsStr::new("--expand-full"),
                image.as_os_str(),
                folder.as_os_str(),
            ],
            b"",
            cancel,
        )?;
        return tree.read_folder(&folder, cancel);
    }
    std::fs::create_dir(&folder)?;
    let _volume = Volume(folder.clone());
    let mut arguments = [
        "attach",
        "-nobrowse",
        "-readonly",
        "-noautoopen",
        "-mountpoint",
    ]
    .map(OsStr::new)
    .to_vec();
    arguments.extend([folder.as_os_str(), image.as_os_str()]);
    // Answers the license prompt that some images show, after the reviewed installation.
    run("/usr/bin/hdiutil", &arguments, b"Y\n", cancel)?;
    tree.read_folder(&folder, cancel)
}

struct Volume(PathBuf);

impl Drop for Volume {
    fn drop(&mut self) {
        let arguments = [
            OsStr::new("detach"),
            self.0.as_os_str(),
            OsStr::new("-force"),
        ];
        let _ = run(
            "/usr/bin/hdiutil",
            &arguments,
            b"",
            &Cancellation::default(),
        );
    }
}

fn run(
    program: impl AsRef<Path>,
    arguments: &[&OsStr],
    input: &[u8],
    cancel: &Cancellation,
) -> Result<(), Error> {
    let mut child = Command::new(program.as_ref())
        .args(arguments)
        .stdin(Stdio::piped())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()?;
    if let Some(mut stdin) = child.stdin.take() {
        let _ = stdin.write_all(input);
    }
    loop {
        if let Some(status) = child.try_wait()? {
            return if status.success() {
                Ok(())
            } else {
                Err(Error::Invalid("macOS could not open the plug-in archive"))
            };
        }
        if let Err(stop) = cancel.check() {
            let _ = child.kill();
            let _ = child.wait();
            return Err(stop);
        }
        std::thread::sleep(Duration::from_millis(20));
    }
}
