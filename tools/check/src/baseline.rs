// SPDX-License-Identifier: AGPL-3.0-only

use crate::{
    CHANNELS, FRAMES, PCM_BYTES, RATE, Result, audio, regular_file_metadata, sha256, sha256_file,
};
use serde::Deserialize;
use serde_json::{Value, json};
use std::{
    fs,
    path::{Component, Path, PathBuf},
};

const COMMIT: &str = "ea4778c2d0b1048340542d955fdaec28642636e7";
const ENGINE_VERSION: &str = "0.42.1";
const FORMAT: &str = "f32le-interleaved";
const PCM_SHA: &str = "5c081eeb97f575502e57e1e36c19d66d6b9f68be2ea49112d9319a9920b4a754";
const IMPULSE_SHA: &str = "00c197e22715fa0f07c9ef5819bf702bac3085df71f6d09c62d61520cf62a2c7";
const PEAKS: [usize; CHANNELS] = [257, 513];
const PEAK_VALUES: [f32; CHANNELS] = [0.17677669, -0.088388346];

#[derive(Deserialize)]
struct Manifest {
    schema_version: u32,
    original_commit: String,
    library: Library,
    reference: Artifact,
    impulse: Artifact,
    audio: Audio,
}

#[derive(Deserialize)]
struct Library {
    version: String,
    sha256: String,
    path: Option<PathBuf>,
}

#[derive(Deserialize)]
struct Artifact {
    path: PathBuf,
    sha256: String,
}

#[derive(Deserialize)]
struct Audio {
    sample_rate_hz: usize,
    frames: usize,
    channels: usize,
    format: String,
    peaks: [usize; CHANNELS],
}

pub struct Baseline {
    pub path: PathBuf,
    pub pcm: Vec<f32>,
    #[cfg(any(target_os = "macos", all(target_os = "linux", target_env = "gnu")))]
    pub library_path: Option<PathBuf>,
    #[cfg(any(target_os = "macos", all(target_os = "linux", target_env = "gnu")))]
    pub library_sha256: String,
}

impl Baseline {
    pub fn read(path: &Path, report: &mut Value) -> Result<Self> {
        let path = path.canonicalize()?;
        regular_file_metadata(&path)?;
        let manifest: Manifest = serde_json::from_reader(fs::File::open(&path)?)?;
        if manifest.schema_version != 1 {
            return Err(format!("unsupported baseline schema {}", manifest.schema_version).into());
        }
        if manifest.original_commit != COMMIT {
            return Err(format!(
                "wrong original commit: expected {COMMIT}, got {}",
                manifest.original_commit
            )
            .into());
        }
        if manifest.library.version != ENGINE_VERSION || !valid_sha(&manifest.library.sha256) {
            return Err("invalid original engine version or library SHA-256".into());
        }
        let audio = manifest.audio;
        if (
            audio.sample_rate_hz,
            audio.frames,
            audio.channels,
            audio.format.as_str(),
            audio.peaks,
        ) != (RATE, FRAMES, CHANNELS, FORMAT, PEAKS)
        {
            return Err("baseline audio metadata differs from the pinned calibration".into());
        }
        if manifest.reference.sha256 != PCM_SHA || manifest.impulse.sha256 != IMPULSE_SHA {
            return Err("baseline artifact SHA-256 differs from the pinned calibration".into());
        }
        report["checks"]["baseline_identity"] = json!("PASS");
        report["baseline"] = json!({
            "original_commit": manifest.original_commit,
            "engine_version": manifest.library.version,
            "library_sha256": manifest.library.sha256,
            "reference_path": manifest.reference.path,
            "reference_sha256": PCM_SHA,
            "impulse_path": manifest.impulse.path,
            "impulse_sha256": IMPULSE_SHA,
            "audio": {
                "sample_rate_hz": RATE, "frames": FRAMES, "channels": CHANNELS,
                "format": FORMAT, "peaks": PEAKS,
            },
        });

        let library_path = manifest
            .library
            .path
            .map(|path| -> Result<_> {
                report["checks"]["original_library"] = json!("FAIL");
                if !path.is_absolute() {
                    return Err("original library path must be absolute".into());
                }
                let path = path.canonicalize()?;
                if sha256_file(&path)? != manifest.library.sha256 {
                    return Err("original library SHA-256 mismatch".into());
                }
                Ok(path)
            })
            .transpose()?;
        if let Some(path) = &library_path {
            report["baseline"]["library_path"] = json!(path.to_string_lossy());
            report["checks"]["original_library"] = json!("PASS");
        }

        report["checks"]["baseline_artifacts"] = json!("FAIL");
        let directory = path
            .parent()
            .ok_or("baseline JSON has no parent directory")?;
        let impulse = data_path(directory, &manifest.impulse.path)?;
        if sha256_file(&impulse)? != IMPULSE_SHA {
            return Err("baseline impulse SHA-256 mismatch".into());
        }
        let path = data_path(directory, &manifest.reference.path)?;
        let bytes = audio::read_pcm_bytes(&path, "baseline")?;
        if sha256(&bytes) != PCM_SHA {
            return Err("baseline PCM SHA-256 mismatch".into());
        }
        let pcm = audio::decode_pcm(&bytes, "baseline")?;
        let peaks = audio::peaks(&pcm);
        if peaks
            .iter()
            .zip(PEAKS.into_iter().zip(PEAK_VALUES))
            .any(|(peak, (frame, value))| peak.frame != frame || peak.value != value)
        {
            return Err("baseline peaks differ from the pinned calibration".into());
        }
        report["baseline"]["peaks"] = json!(peaks);
        report["baseline"]["bytes"] = json!(PCM_BYTES);
        report["checks"]["baseline_artifacts"] = json!("PASS");
        Ok(Self {
            path,
            pcm,
            #[cfg(any(target_os = "macos", all(target_os = "linux", target_env = "gnu")))]
            library_path,
            #[cfg(any(target_os = "macos", all(target_os = "linux", target_env = "gnu")))]
            library_sha256: manifest.library.sha256,
        })
    }
}

fn data_path(directory: &Path, path: &Path) -> Result<PathBuf> {
    if !path
        .components()
        .all(|part| matches!(part, Component::Normal(_)))
    {
        return Err(format!(
            "baseline artifact path must be relative: {}",
            path.display()
        )
        .into());
    }
    let full_path = directory.join(path).canonicalize()?;
    if !full_path.starts_with(directory) {
        return Err(format!(
            "baseline artifact resolves outside its directory: {}",
            path.display()
        )
        .into());
    }
    Ok(full_path)
}

fn valid_sha(value: &str) -> bool {
    value.len() == 64
        && value
            .bytes()
            .all(|c| c.is_ascii_digit() || (b'a'..=b'f').contains(&c))
}
