// SPDX-License-Identifier: AGPL-3.0-only

use crate::{Result, baseline::Baseline};
use serde_json::Value;
use std::path::Path;

#[cfg(target_os = "macos")]
#[path = "product/macos.rs"]
mod platform;
#[cfg(all(target_os = "linux", target_env = "gnu"))]
#[path = "product/linux.rs"]
mod platform;

#[cfg(any(target_os = "macos", all(target_os = "linux", target_env = "gnu")))]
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
    platform::check_executable(&executable)?;
    let bundle = bundle.canonicalize()?;
    if !bundle.is_dir() {
        return Err("candidate bundle must be a directory".into());
    }
    report["product"] = json!({
        "executable": executable.to_string_lossy(),
        "executable_sha256": executable_sha,
        "bundle": bundle.to_string_lossy(),
        "dependency_evidence": platform::EVIDENCE,
        "block_size": block_size,
        "frames": FRAMES,
        "sample_rate_hz": RATE,
        "format": "f32le",
    });
    report["checks"]["product_identity"] = json!("PASS");

    report["checks"]["declared_dependencies"] = json!("FAIL");
    let declared = platform::declared_libraries(&executable)?;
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
        .env(platform::TRACE.0, platform::TRACE.1)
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
    let loaded = stderr.lines().filter_map(platform::trace_path);
    let mut saw_executable = false;
    let mut loaded_libraries = Vec::new();
    for path in loaded.map(Path::new) {
        if path == executable {
            saw_executable = true;
            continue;
        }
        reject_original_dependency(baseline, path)?;
        loaded_libraries.push(path);
    }
    let traced = saw_executable && !loaded_libraries.is_empty();
    report["product"]["loaded_libraries"] = json!(loaded_libraries);
    if traced {
        report["checks"]["runtime_dependencies"] = json!("PASS");
    } else {
        report["checks"]["runtime_dependencies"] = json!("NOT RUN");
    }
    if !output.status.success() {
        let diagnostics = stderr
            .lines()
            .filter(|line| platform::trace_path(line).is_none())
            .collect::<Vec<_>>();
        return Err(format!(
            "candidate render exited with {}: {}",
            output.status,
            diagnostics.join("\n")
        )
        .into());
    }
    if !traced {
        return Err("candidate runtime library trace unavailable".into());
    }
    compare_file(baseline, &output_path, report)
}

#[cfg(not(any(target_os = "macos", all(target_os = "linux", target_env = "gnu"))))]
pub fn run(_: &Baseline, _: &Path, _: &Path, _: usize, _: &mut Value) -> Result<()> {
    Err("product dependency verification requires macOS or Linux with glibc".into())
}

#[cfg(any(target_os = "macos", all(target_os = "linux", target_env = "gnu")))]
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

#[cfg(any(target_os = "macos", all(target_os = "linux", target_env = "gnu")))]
fn is_original_library(path: &Path) -> bool {
    path.file_name()
        .and_then(|name| name.to_str())
        .is_some_and(|name| {
            let name = name.to_ascii_lowercase().replace('-', "_");
            name.contains("nota_engine")
        })
}
