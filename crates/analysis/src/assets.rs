// SPDX-License-Identifier: AGPL-3.0-only
// Asset pins from Nota ModelCatalog.cs at ea4778c2d0b1048340542d955fdaec28642636e7.
// Copyright (c) 2026 Nota DAW Team and contributors. See AUTHORS.

use std::{fmt, fs::File, io::Read, path::Path};

use sha2::{Digest, Sha256};

use crate::{AnalysisError, Job, Stage};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Model {
    BasicPitch,
    HtDemucs,
}

impl Model {
    pub const fn pin(self) -> Pin<'static> {
        match self {
            Self::BasicPitch => Pin {
                name: "nmp.onnx",
                bytes: 230_444,
                sha256: "2c3c1d144bfa61ad236e92e169c13535c880469a12a047d4e73451f2c059a0ec",
            },
            Self::HtDemucs => Pin {
                name: "htdemucs.onnx",
                bytes: 174_264_717,
                sha256: "04c2b1a149788d048f710a6140446a72f7b4bab3171bc42189176a64ed609c78",
            },
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Pin<'a> {
    pub name: &'a str,
    pub bytes: u64,
    pub sha256: &'a str,
}

#[cfg(feature = "onnx")]
pub const E5_MODEL: Pin<'static> = Pin {
    name: "model_quantized.onnx",
    bytes: 118_308_185,
    sha256: "f80102d3f2a1229f387d3c81909990d8945513e347b0eab049f7de3c6f98c193",
};

#[cfg(feature = "onnx")]
pub const E5_TOKENIZER: Pin<'static> = Pin {
    name: "tokenizer.json",
    bytes: 17_082_730,
    sha256: "0b44a9d7b51c3c62626640cda0e2c2f70fdacdc25bbbd68038369d14ebdf4c39",
};

#[cfg(feature = "onnx")]
pub const RUNTIME_NOTICES: [Pin<'static>; 2] = [
    Pin {
        name: "license.txt",
        bytes: 1094,
        sha256: "c250d6278f0b47a6439fb7592b08b58a55eb9f535aa49a1db63211c3f982b674",
    },
    Pin {
        name: "third-party-notices.txt",
        bytes: 333022,
        sha256: "e00f828e0a33de591a355ae6606d2625f5758da7d2c844db7821c9dd3e3647b6",
    },
];

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct RuntimePin {
    pub version: &'static str,
    pub library: Pin<'static>,
}

pub fn runtime_pin() -> Option<RuntimePin> {
    let (name, bytes, sha256) = match (std::env::consts::OS, std::env::consts::ARCH) {
        ("macos", "aarch64") => (
            "libonnxruntime.1.23.2.dylib",
            35_138_784,
            "d306d2bc768540766c7ed8a1e0ff05d2870c77a934ebeee4a7bafa1b732ef299",
        ),
        ("macos", "x86_64") => (
            "libonnxruntime.1.23.2.dylib",
            39_742_608,
            "8c9c78de65ea3786f987c0d980e9c1b13a3a5fbc6b3e2965ba05b450e6e4c054",
        ),
        ("windows", "x86_64") => (
            "onnxruntime.dll",
            14_186_016,
            "dec964ab1ee36cc9b0ae247d13b376627992fc57dec0454354017ab8fd84f1ea",
        ),
        ("windows", "aarch64") => (
            "onnxruntime.dll",
            14_868_512,
            "99a11bb077f723a81d100fd98099f332e4178bbb7025ac10fd40699a0b82c2f0",
        ),
        ("linux", "x86_64") => (
            "libonnxruntime.so.1.23.2",
            22_326_072,
            "13ab8084954fa4a47c777880180b90810d6020f021441395712b48a75b74c68b",
        ),
        ("linux", "aarch64") => (
            "libonnxruntime.so.1.23.2",
            18_693_384,
            "648ffa64fbe027ae27139109410900cf776a030dec2dbbac51053318cc44c286",
        ),
        _ => return None,
    };
    Some(RuntimePin {
        version: "1.23.2",
        library: Pin {
            name,
            bytes,
            sha256,
        },
    })
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AssetStatus {
    Verified,
    Missing,
    NotAFile,
    Unreadable,
    LengthMismatch { expected: u64, actual: u64 },
    DigestMismatch,
    InvalidPin,
}

impl fmt::Display for AssetStatus {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Verified => f.write_str("asset verified"),
            Self::Missing => f.write_str("select a local copy of the required asset"),
            Self::NotAFile => f.write_str("asset must be a regular file"),
            Self::Unreadable => f.write_str("asset could not be read"),
            Self::LengthMismatch { expected, actual } => {
                write!(f, "asset has {actual} bytes, expected {expected}")
            }
            Self::DigestMismatch => f.write_str("asset SHA-256 differs from the expected digest"),
            Self::InvalidPin => f.write_str("expected SHA-256 or asset size is invalid"),
        }
    }
}

/// Check a local catalog artifact without loading it or retaining its bytes.
/// An unset path is reported as missing.
pub fn availability(
    path: Option<&Path>,
    pin: Pin<'_>,
    job: &mut Job<'_>,
) -> Result<AssetStatus, AnalysisError> {
    job.cancellation.check()?;
    let Some(path) = path else {
        return Ok(AssetStatus::Missing);
    };
    match checked_bytes(path, pin, false, job) {
        Ok(_) => Ok(AssetStatus::Verified),
        Err(AnalysisError::Asset(status)) => Ok(status),
        Err(error) => Err(error),
    }
}

#[cfg(feature = "onnx")]
pub fn verified_asset(
    path: &Path,
    pin: Pin<'_>,
    job: &mut Job<'_>,
) -> Result<Vec<u8>, AnalysisError> {
    checked_bytes(path, pin, true, job)
}

pub(crate) fn checked_bytes(
    path: &Path,
    pin: Pin<'_>,
    keep: bool,
    job: &mut Job<'_>,
) -> Result<Vec<u8>, AnalysisError> {
    job.cancellation.check()?;
    let asset = AnalysisError::Asset;
    let mismatch = |actual| {
        asset(AssetStatus::LengthMismatch {
            expected: pin.bytes,
            actual,
        })
    };
    let length = usize::try_from(pin.bytes).map_err(|_| asset(AssetStatus::InvalidPin))?;
    if length == 0
        || pin.sha256.len() != 64
        || !pin.sha256.bytes().all(|byte| byte.is_ascii_hexdigit())
    {
        return Err(asset(AssetStatus::InvalidPin));
    }
    let metadata = path.symlink_metadata().map_err(|error| {
        asset(if error.kind() == std::io::ErrorKind::NotFound {
            AssetStatus::Missing
        } else {
            AssetStatus::Unreadable
        })
    })?;
    if !metadata.is_file() {
        return Err(asset(AssetStatus::NotAFile));
    }
    if path.file_name() != Some(pin.name.as_ref()) {
        return Err(asset(AssetStatus::InvalidPin));
    }
    let mut file = File::open(path).map_err(|_| asset(AssetStatus::Unreadable))?;
    let metadata = file
        .metadata()
        .map_err(|_| asset(AssetStatus::Unreadable))?;
    if !metadata.is_file() {
        return Err(asset(AssetStatus::NotAFile));
    }
    if metadata.len() != pin.bytes {
        return Err(mismatch(metadata.len()));
    }
    let mut bytes = Vec::new();
    if keep {
        bytes
            .try_reserve_exact(length)
            .map_err(|_| AnalysisError::TooLarge)?;
    }
    job.report(Stage::Verify, 0, length)?;
    let mut hasher = Sha256::new();
    let mut block = [0_u8; 64 * 1024];
    let mut read = 0_usize;
    while read < length {
        let remaining = block.len().min(length - read);
        let count = file
            .read(&mut block[..remaining])
            .map_err(|_| asset(AssetStatus::Unreadable))?;
        if count == 0 {
            return Err(mismatch(read as u64));
        }
        hasher.update(&block[..count]);
        if keep {
            bytes.extend_from_slice(&block[..count]);
        }
        read += count;
        if read < length {
            job.report(Stage::Verify, read, length)?;
        }
    }
    if file
        .read(&mut block[..1])
        .map_err(|_| asset(AssetStatus::Unreadable))?
        != 0
    {
        return Err(mismatch(
            metadata.len().max((length as u64).saturating_add(1)),
        ));
    }
    if !format!("{:x}", hasher.finalize()).eq_ignore_ascii_case(pin.sha256) {
        return Err(asset(AssetStatus::DigestMismatch));
    }
    job.report(Stage::Verify, length, length)?;
    Ok(bytes)
}
