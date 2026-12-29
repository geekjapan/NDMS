// SPDX-License-Identifier: AGPL-3.0-only

use std::{fs, io, path::PathBuf};

fn main() -> io::Result<()> {
    let result = managed::apply_pending(|command| {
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
        fs::write("finishing", if result.is_ok() { "ok" } else { "failed" })?;
        fs::rename("finishing", "finished")?;
        return result.map(|_| ());
    }
    managed::exercise()
}

mod managed {
    include!("../../apps/desktop/src/settings/updates/managed.rs");

    pub(super) fn exercise() -> io::Result<()> {
        use std::env;
        let mut args = env::args().skip(1);
        let install = Installation::running().ok_or(io::ErrorKind::Unsupported)?;
        let Some(setup) = args.next() else {
            return install.check();
        };
        let path = PathBuf::from(setup);
        let pin = args.next().unwrap();
        let mode = args.next();
        let name = "NDMS-2.0.0-x86_64-pc-windows-msvc-Setup.exe";
        let asset = Asset::select("v2.0.0", &[serde_json::json!({
            "name": name,
            "browser_download_url": format!("https://github.com/geekjapan/NDMS/releases/download/v2.0.0/{name}"),
            "size": path.metadata()?.len(),
            "digest": format!("sha256:{pin}"),
        })]).unwrap();
        let approval = if mode.as_deref() == Some("unapproved") {
            ""
        } else {
            &pin
        };
        let job = Download::start(install.clone(), asset, approval, Some(path.clone()))?;
        assert!(!job.cancelled());
        assert!((0.0..=1.0).contains(&job.progress()));
        if mode.as_deref() == Some("cancel") {
            job.cancel();
            assert!(job.cancelled());
            let _ = job.worker.join().unwrap();
            return Ok(());
        }
        let ready = job.worker.join().unwrap()?;
        let scratch = ready.staging.path().to_owned();
        fs::write(
            path.parent().unwrap().join("location"),
            scratch.file_name().unwrap().to_str().unwrap(),
        )?;
        fs::write(scratch.join("verified"), &ready.manifest)?;
        if let Some(mode) = mode {
            if mode == "discard" {
                return Ok(());
            }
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
            ready.schedule(restart)?;
            if mode == "abnormal" {
                std::process::exit(9);
            }
            std::thread::sleep(std::time::Duration::from_millis(300));
            assert!(!scratch.join("finished").exists());
            assert_eq!(
                fs::read_to_string(install.root.join("licenses/LICENSE"))?,
                "fixture 1.0.0"
            );
            if mode == "late-project" {
                fs::write(install.root.join("personal.ndms"), "personal")?;
            }
            if mode == "change" {
                fs::write(scratch.join("NDMS/ndms.exe"), "changed")?;
            }
        } else {
            let _ = ready.staging.keep();
        }
        Ok(())
    }
}
