// SPDX-License-Identifier: AGPL-3.0-only

use std::fs::File;
use std::io::Read;
use std::path::Path;

use ndms_custom::{ProgramDigest, SavedState};
use ndms_engine::custom::CustomSample;
use ndms_project::ProjectDocument;
use serde_json::Value;

use super::BundleIdentity;

pub(crate) const SOURCE_LIMIT: usize = 262_144;
const STATE_LIMIT: usize = 1024;
const MISSING_SOURCE: &str =
    "Saved DSP source unavailable. Restore the original program from a backup, then inspect again.";
pub(super) const SAMPLE_BYTES: usize = ndms_custom::MAX_SAMPLE_PCM_BYTES;
pub(super) const WAV_HEADER: usize = ndms_custom::sample_wav::HEADER;

pub(super) struct Stored {
    pub(super) identity: BundleIdentity,
    pub(super) source: String,
    pub(super) state: SavedState,
}

pub(super) fn read(document: &ProjectDocument, row: &Value) -> Result<Stored, String> {
    let state = row["state"]
        .as_str()
        .ok_or("This device has no saved custom program.")?;
    let state_bytes = asset(document, state, STATE_LIMIT)?;
    read_saved(document, &state_bytes)
}

pub(super) fn read_saved(document: &ProjectDocument, bytes: &[u8]) -> Result<Stored, String> {
    if bytes.len() > STATE_LIMIT {
        return Err("Saved custom program state exceeds the size limit.".into());
    }
    let state = SavedState::from_bytes(bytes).map_err(|error| error.to_string())?;
    let fingerprint = ProgramDigest::from_bytes(*state.source_fingerprint()).to_string();
    let expected = format!("custom/{fingerprint}.js");
    let reference = reference(document, "devices", &fingerprint, &expected)?;
    let bytes = asset(document, reference, SOURCE_LIMIT)?;
    let identity = BundleIdentity {
        program: *state.source_fingerprint(),
        source: ProgramDigest::of(&bytes),
        samples: state.sample_fingerprints().copied(),
    };
    let source = String::from_utf8(bytes).map_err(|_| "Custom source must be UTF-8.")?;
    Ok(Stored {
        identity,
        source,
        state,
    })
}

fn reference<'a>(
    document: &'a ProjectDocument,
    collection: &str,
    fingerprint: &str,
    expected: &str,
) -> Result<&'a str, String> {
    let mut matches = document.manifest()["scripting"][collection]
        .as_array()
        .into_iter()
        .flatten()
        .filter(|row| row["fingerprint"].as_str() == Some(fingerprint));
    let row = matches.next().ok_or_else(|| {
        if collection == "devices" {
            MISSING_SOURCE.to_owned()
        } else {
            format!("Missing embedded custom asset {expected}.")
        }
    })?;
    if matches.next().is_some() {
        return Err(format!("Ambiguous embedded custom asset {expected}."));
    }
    let path = row["file"]
        .as_str()
        .filter(|value| *value == expected)
        .ok_or_else(|| format!("Unexpected bundle path for {expected}."))?;
    Ok(path)
}

fn asset(document: &ProjectDocument, reference: &str, limit: usize) -> Result<Vec<u8>, String> {
    use ndms_project::ProjectError;
    let source = reference.ends_with(".js");
    let path = document.resolve_bundle_file(reference).map_err(|error| {
        let missing = matches!(&error,ProjectError::MissingSample(_))
            || matches!(&error,ProjectError::Io{source:err,..} if err.kind()==std::io::ErrorKind::NotFound);
        if source && missing {MISSING_SOURCE.to_owned()} else {error.to_string()}
    })?;
    let file = open_regular(&path).map_err(|error| {
        if source && error.kind() == std::io::ErrorKind::NotFound {
            MISSING_SOURCE.to_owned()
        } else {
            format!("{reference}: {error}")
        }
    })?;
    read_bounded(file, reference, limit)
}

pub(super) fn read_bounded(file: File, reference: &str, limit: usize) -> Result<Vec<u8>, String> {
    let metadata = file
        .metadata()
        .map_err(|error| format!("{reference}: {error}"))?;
    if !metadata.is_file() || metadata.len() > limit as u64 {
        return Err(format!(
            "{reference}: expected a regular file of at most {limit} bytes."
        ));
    }
    let mut bytes = Vec::with_capacity(metadata.len() as usize);
    file.take(limit as u64 + 1)
        .read_to_end(&mut bytes)
        .map_err(|error| format!("{reference}: {error}"))?;
    if bytes.len() > limit {
        return Err(format!("{reference}: input exceeds {limit} bytes."));
    }
    Ok(bytes)
}

pub(super) fn unpack(mut source: String) -> (String, Vec<u32>) {
    const MARKER: &str = "\n// nota:automation-slots ";
    if let Some((text, metadata)) = source.rsplit_once(MARKER)
        && let Some(slots) = metadata
            .split(',')
            .map(|part| part.trim().parse::<u32>().ok())
            .collect::<Option<Vec<_>>>()
        && slots.len() <= 64
        && slots
            .iter()
            .enumerate()
            .all(|(i, slot)| !slots[..i].contains(slot))
    {
        source.truncate(text.len());
        return (source, slots);
    }
    (source, Vec::new())
}

fn open_sample(
    document: &ProjectDocument,
    digest: ProgramDigest,
    budget: usize,
) -> Result<(File, usize), String> {
    let expected = format!("custom/samples/{digest}.wav");
    let reference = reference(document, "samples", &digest.to_string(), &expected)?;
    let path = document
        .resolve_bundle_file(reference)
        .map_err(|e| e.to_string())?;
    let file = open_regular(&path).map_err(|e| format!("{reference}: {e}"))?;
    let metadata = file.metadata().map_err(|e| format!("{reference}: {e}"))?;
    if !metadata.is_file() || metadata.len() > (budget + WAV_HEADER) as u64 {
        return Err(format!(
            "{reference}: expected a regular WAV within the remaining sample budget."
        ));
    }
    Ok((file, metadata.len() as usize))
}

// Read the header once for the card. Approval still checks every frame and fingerprint.
pub(super) fn sample_info(
    document: &ProjectDocument,
    fingerprint: [u8; 32],
) -> Option<(usize, f64)> {
    let (mut file, size) = open_sample(
        document,
        ProgramDigest::from_bytes(fingerprint),
        ndms_custom::MAX_SAMPLE_PCM_BYTES,
    )
    .ok()?;
    let bytes = size.checked_sub(WAV_HEADER)?;
    let mut header = [0; WAV_HEADER];
    file.read_exact(&mut header).ok()?;
    let rate = ndms_custom::sample_wav::sample_rate(&header, bytes)?;
    Some((bytes, (bytes / 4) as f64 / f64::from(rate)))
}

pub(super) fn samples(
    document: &ProjectDocument,
    wanted: &[[u8; 32]; 8],
    available: usize,
) -> Result<[Option<CustomSample>; 8], String> {
    let mut result = std::array::from_fn(|_| None);
    let mut remaining = available.min(ndms_custom::MAX_SAMPLE_PCM_BYTES);
    for (fingerprint, slot) in wanted.iter().zip(&mut result) {
        if *fingerprint == [0; 32] {
            continue;
        }
        let digest = ProgramDigest::from_bytes(*fingerprint);
        let (file, size) = open_sample(document, digest, remaining)?;
        let (rate, data) = ndms_custom::sample_wav::read_verified(file, size, digest)
            .map_err(|e| format!("custom/samples/{digest}.wav: {e}"))?;
        remaining -= size_of_val(data.as_ref());
        *slot = Some(CustomSample {
            rate,
            channels: 1,
            data,
            fingerprint: *fingerprint,
        });
    }
    Ok(result)
}

pub(super) fn package_sample(
    document: &ProjectDocument,
    fingerprint: [u8; 32],
    remaining: &mut usize,
) -> Result<Vec<u8>, String> {
    let digest = ProgramDigest::from_bytes(fingerprint);
    let expected = format!("custom/samples/{digest}.wav");
    let reference = reference(document, "samples", &digest.to_string(), &expected)?;
    let wav = asset(document, reference, *remaining + WAV_HEADER)?;
    if ProgramDigest::of(&wav) != digest {
        return Err(format!(
            "{reference}: WAV fingerprint does not match the saved sample."
        ));
    }
    if !valid_package_sample(&wav) {
        return Err(format!(
            "{reference}: expected finite mono 32-bit float WAV, 8–384 kHz, at most 600 seconds."
        ));
    }
    *remaining -= wav.len() - WAV_HEADER;
    Ok(wav)
}

pub(super) fn valid_package_sample(bytes: &[u8]) -> bool {
    let Some(data) = bytes.get(WAV_HEADER..) else {
        return false;
    };
    data.len() >= 8
        && ndms_custom::sample_wav::sample_rate(bytes, data.len()).is_some()
        && data
            .chunks_exact(4)
            .all(|frame| f32::from_le_bytes(frame.try_into().unwrap()).is_finite())
}

#[cfg(unix)]
pub(super) fn open_regular(path: &Path) -> std::io::Result<File> {
    use rustix::fs::{Mode, OFlags};
    rustix::fs::open(
        path,
        OFlags::RDONLY | OFlags::NOFOLLOW | OFlags::NONBLOCK | OFlags::NOCTTY | OFlags::CLOEXEC,
        Mode::empty(),
    )
    .map(File::from)
    .map_err(Into::into)
}

#[cfg(windows)]
pub(super) fn open_regular(path: &Path) -> std::io::Result<File> {
    use std::os::windows::fs::OpenOptionsExt;
    const FILE_FLAG_OPEN_REPARSE_POINT: u32 = 0x0020_0000;
    if !std::fs::symlink_metadata(path)?.is_file() {
        return Err(std::io::Error::new(
            std::io::ErrorKind::InvalidInput,
            "expected a regular file",
        ));
    }
    File::options()
        .read(true)
        .custom_flags(FILE_FLAG_OPEN_REPARSE_POINT)
        .open(path)
}
