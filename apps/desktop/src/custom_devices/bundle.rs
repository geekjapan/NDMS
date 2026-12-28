// SPDX-License-Identifier: AGPL-3.0-only

use std::fs::File;
use std::io::Read;
use std::path::Path;

use ndms_custom::{ProgramDigest, SavedState};
use ndms_engine::custom::CustomSample;
use ndms_project::ProjectDocument;
use serde_json::Value;

use super::BundleIdentity;

pub(super) const SOURCE_LIMIT: usize = 262_144;
const STATE_LIMIT: usize = 1024;
pub(super) const SAMPLE_BYTES: usize = 16 << 20;
pub(super) const WAV_HEADER: usize = 44;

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
    let row = matches
        .next()
        .ok_or_else(|| format!("Missing embedded custom asset {expected}."))?;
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
    let path = document
        .resolve_bundle_file(reference)
        .map_err(|error| error.to_string())?;
    let file = open_regular(&path).map_err(|error| format!("{reference}: {error}"))?;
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
    let mut bytes = Vec::new();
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

pub(super) fn samples(
    document: &ProjectDocument,
    wanted: &[[u8; 32]; 8],
) -> Result<[Option<CustomSample>; 8], String> {
    let mut result = std::array::from_fn(|_| None);
    let mut remaining = SAMPLE_BYTES;
    for (fingerprint, slot) in wanted.iter().zip(&mut result) {
        if *fingerprint == [0; 32] {
            continue;
        }
        let Sample { rate, pcm, .. } = sample(document, *fingerprint, &mut remaining)?;
        *slot = Some(CustomSample {
            rate,
            channels: 1,
            data: pcm.into(),
            fingerprint: *fingerprint,
        });
    }
    Ok(result)
}

pub(super) struct Sample {
    pub(super) wav: Vec<u8>,
    rate: u32,
    pcm: Vec<f32>,
}

pub(super) fn sample(
    document: &ProjectDocument,
    fingerprint: [u8; 32],
    remaining: &mut usize,
) -> Result<Sample, String> {
    let digest = ProgramDigest::from_bytes(fingerprint);
    let expected = format!("custom/samples/{digest}.wav");
    let reference = reference(document, "samples", &digest.to_string(), &expected)?;
    let wav = asset(document, reference, *remaining + WAV_HEADER)?;
    if ProgramDigest::of(&wav) != digest {
        return Err(format!(
            "{reference}: WAV fingerprint does not match the saved sample."
        ));
    }
    let (rate, pcm) = pcm(&wav).ok_or_else(|| {
        format!(
            "{reference}: expected finite mono 32-bit float WAV, 8–384 kHz, at most 30 seconds."
        )
    })?;
    *remaining -= wav.len() - WAV_HEADER;
    Ok(Sample { wav, rate, pcm })
}

pub(super) fn pcm(bytes: &[u8]) -> Option<(u32, Vec<f32>)> {
    let header = bytes.get(..WAV_HEADER)?;
    let data = &bytes[WAV_HEADER..];
    let u32_at = |n| u32::from_le_bytes(header[n..n + 4].try_into().unwrap());
    let u16_at = |n| u16::from_le_bytes(header[n..n + 2].try_into().unwrap());
    let rate = u32_at(24);
    if &header[..4] != b"RIFF"
        || u32_at(4) as usize != bytes.len() - 8
        || &header[8..16] != b"WAVEfmt "
        || u32_at(16) != 16
        || u16_at(20) != 3
        || u16_at(22) != 1
        || !(8_000..=384_000).contains(&rate)
        || u32_at(28) != rate * 4
        || u16_at(32) != 4
        || u16_at(34) != 32
        || &header[36..40] != b"data"
        || u32_at(40) as usize != data.len()
        || data.len() < 8
        || !data.len().is_multiple_of(4)
        || data.len() / 4 > rate as usize * 30
    {
        return None;
    }
    let samples = data
        .chunks_exact(4)
        .map(|sample| f32::from_le_bytes(sample.try_into().unwrap()))
        .map(|sample| sample.is_finite().then_some(sample))
        .collect::<Option<Vec<_>>>()?;
    Some((rate, samples))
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
