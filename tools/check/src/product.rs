// SPDX-License-Identifier: AGPL-3.0-only

use crate::{Result, baseline::Baseline};
use serde_json::Value;
use std::path::Path;

#[cfg(target_os = "macos")]
pub fn run(
    baseline: &Baseline,
    executable: &Path,
    bundle: &Path,
    block_size: usize,
    report: &mut Value,
) -> Result<()> {
    use crate::{FRAMES, RATE, compare_file, sha256_file};
    use serde_json::json;
    use std::process::Command;

    report["checks"]["product_identity"] = json!("FAIL");
    let executable = executable.canonicalize()?;
    let executable_sha = sha256_file(&executable)?;
    if executable_sha == baseline.library_sha256
        || baseline
            .library_path
            .as_ref()
            .is_some_and(|path| path == &executable)
        || is_original_library(&executable)
    {
        return Err("candidate executable is the original engine".into());
    }
    let headers = otool("-hv", &executable)?;
    if !headers.lines().any(|line| {
        line.trim_start().starts_with("MH_MAGIC")
            && line.split_whitespace().any(|field| field == "EXECUTE")
    }) {
        return Err("candidate must be a native Mach-O executable".into());
    }
    let bundle = bundle.canonicalize()?;
    if !bundle.is_dir() {
        return Err("candidate bundle must be a directory".into());
    }
    report["product"] = json!({
        "executable": executable.to_string_lossy(),
        "executable_sha256": executable_sha,
        "bundle": bundle.to_string_lossy(),
        "dependency_evidence": "Mach-O load commands and dyld runtime trace",
        "block_size": block_size,
        "frames": FRAMES,
        "sample_rate_hz": RATE,
        "format": "f32le",
    });
    report["checks"]["product_identity"] = json!("PASS");

    report["checks"]["declared_dependencies"] = json!("FAIL");
    let libraries = otool("-L", &executable)?;
    let declared: Vec<_> = libraries
        .lines()
        .filter_map(|line| {
            line.trim_start()
                .split_once(" (compatibility version ")
                .map(|(path, _)| path)
        })
        .collect();
    for path in &declared {
        reject_original_dependency(baseline, Path::new(path))?;
    }
    report["product"]["declared_libraries"] = json!(declared);
    report["checks"]["declared_dependencies"] = json!("PASS");

    let output_dir = tempfile::tempdir()?;
    let output_path = output_dir.path().join("candidate.wav");
    report["checks"]["product_exit"] = json!("FAIL");
    let output = Command::new(&executable)
        .env_clear()
        .env("DYLD_PRINT_LIBRARIES", "1")
        .current_dir(output_dir.path())
        .arg("render")
        .arg(&bundle)
        .arg(&output_path)
        .args([
            "--frames",
            &FRAMES.to_string(),
            "--rate",
            &RATE.to_string(),
            "--block-size",
            &block_size.to_string(),
            "--format",
            "f32le",
        ])
        .output()?;
    report["product"]["exit_code"] = json!(output.status.code());
    if output.status.success() {
        report["checks"]["product_exit"] = json!("PASS");
    }

    report["checks"]["runtime_dependencies"] = json!("FAIL");
    let stderr = String::from_utf8_lossy(&output.stderr);
    let loaded: Vec<_> = stderr.lines().filter_map(dyld_path).collect();
    let mut saw_executable = false;
    let mut loaded_libraries = Vec::new();
    for path in loaded.into_iter().map(Path::new) {
        if path == executable {
            saw_executable = true;
            continue;
        }
        reject_original_dependency(baseline, path)?;
        loaded_libraries.push(path);
    }
    report["product"]["loaded_libraries"] = json!(loaded_libraries);
    if saw_executable {
        report["checks"]["runtime_dependencies"] = json!("PASS");
    } else {
        report["checks"]["runtime_dependencies"] = json!("NOT RUN");
    }
    if !output.status.success() {
        let diagnostics = stderr
            .lines()
            .filter(|line| dyld_path(line).is_none())
            .collect::<Vec<_>>();
        return Err(format!(
            "candidate render exited with {}: {}",
            output.status,
            diagnostics.join("\n")
        )
        .into());
    }
    if !saw_executable {
        return Err("candidate runtime library trace unavailable".into());
    }
    compare_file(baseline, &output_path, report)
}

#[cfg(not(target_os = "macos"))]
pub fn run(_: &Baseline, _: &Path, _: &Path, _: usize, _: &mut Value) -> Result<()> {
    Err("product dependency verification currently requires macOS".into())
}

#[cfg(target_os = "macos")]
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

#[cfg(target_os = "macos")]
fn dyld_path(line: &str) -> Option<&str> {
    let (pid, payload) = line.strip_prefix("dyld[")?.split_once("]: <")?;
    let (_, path) = payload.split_once("> ")?;
    (pid.bytes().all(|byte| byte.is_ascii_digit()) && path.starts_with('/')).then_some(path)
}

#[cfg(target_os = "macos")]
fn reject_original_dependency(baseline: &Baseline, path: &Path) -> Result<()> {
    if is_original_library(path)
        || (path.is_absolute()
            && path.is_file()
            && crate::sha256_file(path)? == baseline.library_sha256)
    {
        return Err(format!(
            "candidate depends on the original engine: {}",
            path.display()
        )
        .into());
    }
    Ok(())
}

#[cfg(target_os = "macos")]
fn is_original_library(path: &Path) -> bool {
    path.file_name()
        .and_then(|name| name.to_str())
        .is_some_and(|name| {
            let name = name.to_ascii_lowercase().replace('-', "_");
            name.contains("nota_engine")
        })
}
