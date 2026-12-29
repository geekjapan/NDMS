// SPDX-License-Identifier: AGPL-3.0-only

use crate::Result;
use std::{path::Path, process::Command};

pub(super) const EVIDENCE: &str = "ELF DT_NEEDED entries and glibc loader trace";
pub(super) const TRACE: (&str, &str) = ("LD_DEBUG", "libs");

fn readelf(flags: &str, path: &Path) -> Result<String> {
    let mut command = Command::new("readelf");
    command.env_clear();
    if let Some(search) = std::env::var_os("PATH") {
        command.env("PATH", search);
    }
    let output = command
        .args(["--wide", flags, "--"])
        .arg(path)
        .output()
        .map_err(|error| format!("could not run readelf: {error}"))?;
    if !output.status.success() {
        return Err(format!(
            "readelf {flags} failed: {}",
            String::from_utf8_lossy(&output.stderr)
        )
        .into());
    }
    Ok(String::from_utf8(output.stdout)?)
}

pub(super) fn check_executable(executable: &Path) -> Result<()> {
    let headers = readelf("-hl", executable)?;
    let kind = headers.lines().find_map(|line| {
        line.trim_start()
            .strip_prefix("Type:")?
            .split_whitespace()
            .next()
    });
    // PIE executables are ET_DYN like shared objects, but request an interpreter.
    let interpreter = headers
        .lines()
        .any(|line| line.split_whitespace().next() == Some("INTERP"));
    if !matches!(kind, Some("DYN" | "EXEC")) || !interpreter {
        return Err("candidate must be a dynamically linked ELF executable".into());
    }
    Ok(())
}

pub(super) fn declared_libraries(executable: &Path) -> Result<Vec<String>> {
    let entries = readelf("-d", executable)?;
    let mut paths = Vec::new();
    for line in entries.lines().filter(|line| line.contains("(NEEDED)")) {
        let name = line
            .split_once('[')
            .and_then(|(_, name)| name.strip_suffix(']'))
            .filter(|name| !name.is_empty())
            .ok_or("unrecognized ELF dependency entry")?;
        paths.push(name.to_owned());
    }
    if paths.is_empty() {
        return Err("no ELF DT_NEEDED entries found".into());
    }
    Ok(paths)
}

pub(super) fn trace_path(line: &str) -> Option<&str> {
    let (pid, payload) = line.trim_start().split_once(':')?;
    if pid.is_empty() || !pid.bytes().all(|byte| byte.is_ascii_digit()) {
        return None;
    }
    let payload = payload.trim_start();
    let path = payload
        .strip_prefix("calling init: ")
        .or_else(|| payload.strip_prefix("transferring control: "))?;
    path.starts_with('/').then_some(path)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn trace_distinguishes_loaded_libraries_from_search_candidates() {
        assert_eq!(trace_path("   19:\ttrying file=/lib/skipped.so"), None);
        assert_eq!(
            trace_path("   19:\tcalling init: /lib/actual.so"),
            Some("/lib/actual.so")
        );
        assert_eq!(
            trace_path("   19:\ttransferring control: /tmp/test app"),
            Some("/tmp/test app")
        );
        assert_eq!(trace_path("error: calling init: /lib/message.so"), None);
        assert_eq!(trace_path("   19:\tcalling fini: /lib/actual.so [0]"), None);
    }
}
