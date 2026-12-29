// SPDX-License-Identifier: AGPL-3.0-only

#[path = "../../apps/desktop/src/settings/updates/managed/windows.rs"]
mod windows;

use std::{env, fs, io, path::PathBuf, process::Command};

const CURRENT: &str = "1.0.0";

fn target() -> String {
    format!("{}-pc-windows-msvc", env::consts::ARCH)
}

fn main() -> io::Result<()> {
    let result = windows::apply_pending(|command| {
        if command.get_args().any(|arg| arg == "--deny") {
            let installed = PathBuf::from(command.get_program());
            fs::copy(
                installed.with_file_name("licenses").join("LICENSE"),
                "launch-attempt",
            )?;
            return Err(io::ErrorKind::PermissionDenied.into());
        }
        command.spawn().map(|_| ())
    });
    if !matches!(result, Ok(false)) {
        fs::write("finished", if result.is_ok() { "ok" } else { "failed" })?;
        return result.map(|_| ());
    }
    let mut args = env::args().skip(1);
    let install = windows::Installation::running().ok_or(io::ErrorKind::Unsupported)?;
    install.check()?;
    if let Some(setup) = args.next() {
        let path = PathBuf::from(setup);
        let scratch = path.parent().unwrap();
        let staged = install.stage(&path, "2.0.0", &args.next().unwrap())?;
        fs::write(scratch.join("verified"), &staged)?;
        if let Some(mode) = args.next() {
            let restart = match mode.as_str() {
                "restart" => Some({
                    let mut command = Command::new(env::current_exe()?);
                    command.args(["--safe-graphics", "--", "C:\\作業 場所\\song.ndms"]);
                    command
                }),
                "deny" => Some({
                    let mut command = Command::new(env::current_exe()?);
                    command.arg("--deny");
                    command
                }),
                "collision" => {
                    fs::write(scratch.join("previous"), "personal")?;
                    None
                }
                _ => None,
            };
            install.schedule(scratch, "2.0.0", &staged, restart)?;
            std::thread::sleep(std::time::Duration::from_millis(300));
            assert!(!scratch.join("finished").exists());
            assert_eq!(
                fs::read_to_string(install.root.join("licenses/LICENSE"))?,
                "fixture 1.0.0"
            );
            if mode == "change" {
                fs::write(scratch.join("NDMS/ndms.exe"), "changed")?;
            }
        }
    }
    Ok(())
}
