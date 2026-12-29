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
    let reference =
        reference(document, "devices", &fingerprint, &expected)?.ok_or(MISSING_SOURCE)?;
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
) -> Result<Option<&'a str>, String> {
    let rows = &document.manifest()["scripting"][collection];
    if !rows.is_null() && !rows.is_array() {
        return Err(format!(
            "Invalid embedded custom asset list for {expected}."
        ));
    }
    let mut matches = rows
        .as_array()
        .into_iter()
        .flatten()
        .filter(|row| row["fingerprint"].as_str() == Some(fingerprint));
    let Some(row) = matches.next() else {
        return Ok(None);
    };
    if matches.next().is_some() {
        return Err(format!("Ambiguous embedded custom asset {expected}."));
    }
    let path = row["file"]
        .as_str()
        .filter(|value| *value == expected)
        .ok_or_else(|| format!("Unexpected bundle path for {expected}."))?;
    Ok(Some(path))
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
) -> Result<Option<(File, usize)>, String> {
    use ndms_project::ProjectError;
    let expected = format!("custom/samples/{digest}.wav");
    let Some(reference) = reference(document, "samples", &digest.to_string(), &expected)? else {
        return Ok(None);
    };
    let path = match document.resolve_bundle_file(reference) {
        Ok(path) => path,
        Err(ProjectError::MissingSample(_)) => return Ok(None),
        Err(ProjectError::Io { source, .. }) if source.kind() == std::io::ErrorKind::NotFound => {
            return Ok(None);
        }
        Err(error) => return Err(error.to_string()),
    };
    let file = open_regular(&path).map_err(|e| format!("{reference}: {e}"))?;
    let metadata = file.metadata().map_err(|e| format!("{reference}: {e}"))?;
    if !metadata.is_file() || metadata.len() > (budget + WAV_HEADER) as u64 {
        return Err(format!(
            "{reference}: expected a regular WAV within the remaining sample budget."
        ));
    }
    Ok(Some((file, metadata.len() as usize)))
}

#[derive(Clone, Copy)]
pub(super) enum SampleInfo {
    Empty,
    Missing,
    Invalid,
    Seconds(f64),
}

// Only read the duration here. Approval verifies every frame and the full fingerprint.
pub(super) fn sample_info(document: &ProjectDocument, fingerprint: [u8; 32]) -> SampleInfo {
    if fingerprint == [0; 32] {
        return SampleInfo::Empty;
    }
    let digest = ProgramDigest::from_bytes(fingerprint);
    let (mut file, size) = match open_sample(document, digest, SAMPLE_BYTES) {
        Ok(Some(sample)) => sample,
        Ok(None) => return SampleInfo::Missing,
        Err(_) => return SampleInfo::Invalid,
    };
    let bytes = size.saturating_sub(WAV_HEADER);
    let mut header = [0; WAV_HEADER];
    if file.read_exact(&mut header).is_ok()
        && let Some(rate) = ndms_custom::sample_wav::sample_rate(&header, bytes)
    {
        SampleInfo::Seconds((bytes / 4) as f64 / f64::from(rate))
    } else {
        SampleInfo::Invalid
    }
}

pub(super) fn samples(
    document: &ProjectDocument,
    review: &super::Review,
    available: usize,
) -> Result<[Option<CustomSample>; 8], String> {
    let mut result = std::array::from_fn(|_| None);
    let mut remaining = available.min(ndms_custom::MAX_SAMPLE_PCM_BYTES);
    for (i, slot) in result.iter_mut().enumerate() {
        let fingerprint = review.samples[i];
        if fingerprint == [0; 32] {
            continue;
        }
        let digest = ProgramDigest::from_bytes(fingerprint);
        let opened = open_sample(document, digest, remaining)?;
        if opened.is_none() != review.missing_samples[i] {
            return Err(format!(
                "Sample {} changed. Review the current device.",
                i + 1
            ));
        }
        let Some((file, size)) = opened else { continue };
        let (rate, data) = ndms_custom::sample_wav::read_verified(file, size, digest)
            .map_err(|e| format!("custom/samples/{digest}.wav: {e}"))?;
        remaining -= size_of_val(data.as_ref());
        *slot = Some(CustomSample {
            rate,
            channels: 1,
            data,
            fingerprint,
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
    let reference = reference(document, "samples", &digest.to_string(), &expected)?
        .ok_or_else(|| format!("Missing embedded custom asset {expected}."))?;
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
