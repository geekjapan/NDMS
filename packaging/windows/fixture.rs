// SPDX-License-Identifier: AGPL-3.0-only

#[path = "../../apps/desktop/src/settings/updates/managed/windows.rs"]
mod windows;

use std::{env, io, path::PathBuf};

const CURRENT: &str = "1.0.0";

fn target() -> String {
    format!("{}-pc-windows-msvc", env::consts::ARCH)
}

fn main() -> io::Result<()> {
    let mut args = env::args().skip(1);
    let install = windows::Installation::running().ok_or(io::ErrorKind::Unsupported)?;
    install.check()?;
    if let Some(setup) = args.next() {
        let path = PathBuf::from(setup);
        let staged = install.stage(&path, "2.0.0", &args.next().unwrap())?;
        std::fs::write(path.parent().unwrap().join("verified"), staged)?;
    }
    Ok(())
}
