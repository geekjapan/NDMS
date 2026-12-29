// SPDX-License-Identifier: AGPL-3.0-only
//! Builds the desktop app with the programs it starts, then opens it.

use std::{
    env, io,
    process::{Command, ExitCode, ExitStatus},
};

fn main() -> io::Result<ExitCode> {
    let cargo = env::var_os("CARGO").unwrap_or_else(|| "cargo".into());
    let mut build = Command::new(cargo);
    build.args(["build", "--locked"]);
    if !cfg!(debug_assertions) {
        build.arg("--release");
    }
    for package in ["ndms-desktop", "ndms-plugin-host", "ndms-script-host"] {
        build.args(["-p", package]);
    }
    let built = build.status()?;
    if !built.success() {
        return Ok(code(built));
    }
    // Cargo puts every program of one profile in the folder of this one.
    let desktop = format!("ndms-desktop{}", env::consts::EXE_SUFFIX);
    let desktop = env::current_exe()?.with_file_name(desktop);
    Ok(code(
        Command::new(desktop)
            .args(env::args_os().skip(1))
            .status()?,
    ))
}

/// A program that a signal ended has no code of its own.
fn code(status: ExitStatus) -> ExitCode {
    let code = status.code().and_then(|code| u8::try_from(code).ok());
    ExitCode::from(code.unwrap_or(1))
}
