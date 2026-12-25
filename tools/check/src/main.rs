// SPDX-License-Identifier: AGPL-3.0-only

mod audio;
mod baseline;
mod product;

use baseline::Baseline;
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::{
    env,
    ffi::{OsStr, OsString},
    fs::{self, File, Metadata},
    io::{self, Write},
    path::{Path, PathBuf},
    process::ExitCode,
};

const RATE: usize = 48_000;
const FRAMES: usize = 8_192;
const CHANNELS: usize = 2;
const PCM_BYTES: usize = FRAMES * CHANNELS * size_of::<f32>();
const MAX_ERROR: f64 = 1e-6;
const USAGE: &str = "Usage:
  ndms-check verify BASELINE_JSON
  ndms-check compare BASELINE_JSON CANDIDATE_PCM [--report FILE]
  ndms-check run BASELINE_JSON PATH_TO_NDMS BUNDLE [--block-size N] [--report FILE]";

type Result<T> = std::result::Result<T, Box<dyn std::error::Error>>;

enum Operation {
    Verify,
    Compare(PathBuf),
    Run {
        executable: PathBuf,
        bundle: PathBuf,
        block_size: usize,
    },
}

struct Invocation {
    operation: Operation,
    baseline_path: PathBuf,
    report_path: Option<PathBuf>,
}

impl Invocation {
    fn parse(mut args: impl Iterator<Item = OsString>) -> Result<Self> {
        let command = args.next().ok_or("missing command")?;
        let baseline_path = required_path(&mut args, "BASELINE_JSON")?;
        let mut operation = match command.to_str() {
            Some("verify") => Operation::Verify,
            Some("compare") => Operation::Compare(required_path(&mut args, "CANDIDATE_PCM")?),
            Some("run") => Operation::Run {
                executable: required_path(&mut args, "PATH_TO_NDMS")?,
                bundle: required_path(&mut args, "BUNDLE")?,
                block_size: 128,
            },
            _ => return Err("unknown command".into()),
        };
        let mut report_path = None;
        let mut block_size_set = false;
        while let Some(option) = args.next() {
            match (option.to_str(), &mut operation) {
                (Some("--report"), Operation::Compare(_) | Operation::Run { .. })
                    if report_path.is_none() =>
                {
                    report_path = Some(required_path(&mut args, "report path")?);
                }
                (Some("--block-size"), Operation::Run { block_size, .. }) if !block_size_set => {
                    *block_size = args
                        .next()
                        .and_then(|arg| arg.to_str()?.parse().ok())
                        .filter(|size| *size > 0)
                        .ok_or("block size must be a positive integer")?;
                    block_size_set = true;
                }
                _ => {
                    return Err(format!("unexpected argument: {}", option.to_string_lossy()).into());
                }
            }
        }
        Ok(Self {
            operation,
            baseline_path,
            report_path,
        })
    }

    fn mode(&self) -> &'static str {
        match self.operation {
            Operation::Verify => "verify",
            Operation::Compare(_) => "compare",
            Operation::Run { .. } => "run",
        }
    }

    fn execute(&self, report: &mut Value) -> Result<()> {
        report["checks"]["baseline_identity"] = json!("FAIL");
        let baseline = Baseline::read(&self.baseline_path, report)?;
        match &self.operation {
            Operation::Verify => Ok(()),
            Operation::Compare(path) => compare_file(&baseline, path, report),
            Operation::Run {
                executable,
                bundle,
                block_size,
            } => product::run(&baseline, executable, bundle, *block_size, report),
        }
    }
}

fn required_path(args: &mut impl Iterator<Item = OsString>, name: &str) -> Result<PathBuf> {
    args.next()
        .map(PathBuf::from)
        .ok_or_else(|| format!("missing {name}").into())
}

fn sha256(bytes: &[u8]) -> String {
    format!("{:x}", Sha256::digest(bytes))
}

fn sha256_file(path: &Path) -> Result<String> {
    regular_file_metadata(path)?;
    let mut file = File::open(path)?;
    let mut hash = Sha256::new();
    io::copy(&mut file, &mut hash)?;
    Ok(format!("{:x}", hash.finalize()))
}

fn regular_file_metadata(path: &Path) -> Result<Metadata> {
    let metadata = fs::metadata(path).map_err(|error| format!("{}: {error}", path.display()))?;
    if !metadata.is_file() {
        return Err(format!("not a regular file: {}", path.display()).into());
    }
    Ok(metadata)
}

fn compare_file(baseline: &Baseline, path: &Path, report: &mut Value) -> Result<()> {
    report["checks"]["candidate_pcm"] = json!("FAIL");
    report["candidate"]["file"] = json!(path.file_name().map(OsStr::to_string_lossy));
    report["candidate"]["bytes"] = json!(regular_file_metadata(path)?.len());
    if same_file::is_same_file(&baseline.path, path)
        .map_err(|error| format!("candidate PCM {}: {error}", path.display()))?
    {
        return Err("candidate PCM refers to the original baseline file".into());
    }
    let bytes = audio::read_pcm_bytes(path, "candidate")?;
    report["candidate"]["bytes"] = json!(bytes.len());
    report["candidate"]["sha256"] = json!(sha256(&bytes));
    let samples = audio::decode_pcm(&bytes, "candidate")?;
    report["checks"]["candidate_pcm"] = json!("PASS");

    report["checks"]["sample_comparison"] = json!("FAIL");
    audio::compare(&baseline.pcm, &samples, report)?;
    report["checks"]["sample_comparison"] = json!("PASS");
    Ok(())
}

fn write_report(report: &Value, path: Option<&Path>) -> Result<()> {
    let report = serde_json::to_string_pretty(report)? + "\n";
    if let Some(path) = path {
        let directory = path
            .parent()
            .filter(|p| !p.as_os_str().is_empty())
            .unwrap_or(Path::new("."));
        let mut staged = tempfile::NamedTempFile::new_in(directory)?;
        staged.write_all(report.as_bytes())?;
        staged.as_file().sync_all()?;
        staged.persist_noclobber(path)?;
    } else {
        io::stdout().lock().write_all(report.as_bytes())?;
    }
    Ok(())
}

fn main() -> ExitCode {
    let mut args = env::args_os().skip(1).peekable();
    if args
        .peek()
        .is_some_and(|arg| arg == OsStr::new("--help") || arg == OsStr::new("-h"))
    {
        println!("{USAGE}");
        return ExitCode::SUCCESS;
    }
    let invocation = match Invocation::parse(args) {
        Ok(invocation) => invocation,
        Err(error) => {
            eprintln!("{error}\n{USAGE}");
            return ExitCode::from(2);
        }
    };
    let mut report = json!({
        "schema_version": 1,
        "mode": invocation.mode(),
        "platform": { "os": env::consts::OS, "arch": env::consts::ARCH },
        "checks": {
            "baseline_identity": "NOT RUN",
            "baseline_artifacts": "NOT RUN",
            "original_library": "NOT RUN",
            "product_identity": "NOT RUN",
            "declared_dependencies": "NOT RUN",
            "runtime_dependencies": "NOT RUN",
            "product_exit": "NOT RUN",
            "candidate_pcm": "NOT RUN",
            "sample_comparison": "NOT RUN",
        },
    });
    let result = invocation.execute(&mut report);
    let status = if result.is_ok() { "PASS" } else { "FAIL" };
    report["status"] = json!(status);
    if let Err(error) = &result {
        report["error"] = json!(error.to_string());
        eprintln!("{error}");
    }
    if let Err(error) = write_report(&report, invocation.report_path.as_deref()) {
        eprintln!("could not write report: {error}");
        return ExitCode::FAILURE;
    }
    if result.is_ok() {
        ExitCode::SUCCESS
    } else {
        ExitCode::FAILURE
    }
}
