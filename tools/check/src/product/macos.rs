// SPDX-License-Identifier: AGPL-3.0-only

use crate::Result;
use std::path::Path;

pub(super) const EVIDENCE: &str = "Mach-O load commands and dyld runtime trace";
pub(super) const TRACE: (&str, &str) = ("DYLD_PRINT_LIBRARIES", "1");

pub(super) fn check_executable(executable: &Path) -> Result<()> {
    let headers = otool("-hv", executable)?;
    if !headers.lines().any(|line| {
        line.trim_start().starts_with("MH_MAGIC")
            && line.split_whitespace().any(|field| field == "EXECUTE")
    }) {
        return Err("candidate must be a native Mach-O executable".into());
    }
    Ok(())
}

pub(super) fn declared_libraries(executable: &Path) -> Result<Vec<String>> {
    let libraries = otool("-L", executable)?;
    Ok(libraries
        .lines()
        .filter_map(|line| {
            line.trim_start()
                .split_once(" (compatibility version ")
                .map(|(path, _)| path.to_owned())
        })
        .collect())
}

fn otool(flag: &str, path: &Path) -> Result<String> {
    let output = std::process::Command::new("/usr/bin/otool")
        .env_clear()
        .arg(flag)
        .arg(path)
        .output()?;
    if !output.status.success() {
        return Err(format!(
            "otool {flag} failed: {}",
            String::from_utf8_lossy(&output.stderr)
        )
        .into());
    }
    Ok(String::from_utf8(output.stdout)?)
}

pub(super) fn trace_path(line: &str) -> Option<&str> {
    let (pid, payload) = line.strip_prefix("dyld[")?.split_once("]: <")?;
    let (_, path) = payload.split_once("> ")?;
    (pid.bytes().all(|byte| byte.is_ascii_digit()) && path.starts_with('/')).then_some(path)
}
