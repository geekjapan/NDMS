// SPDX-License-Identifier: AGPL-3.0-only
// Nota ea4778c2 DeviceLibrary format and SampleWav conventions.
// Copyright (c) 2026 Nota DAW Team and contributors. See AUTHORS and LICENSES/.

use std::collections::BTreeMap;
use std::path::Path;

use ndms_custom::{Kind, ProgramDigest};
use serde::Deserialize;

use crate::custom_devices::bundle::{
    SAMPLE_BYTES, SOURCE_LIMIT, WAV_HEADER, open_regular, pcm, read_bounded,
};

const SLOTS: usize = 8;
const PACKAGE_LIMIT: usize =
    SOURCE_LIMIT * 6 + (SAMPLE_BYTES + SLOTS * WAV_HEADER).div_ceil(3) * 4 + 16_384;

pub(crate) struct DraftFile {
    pub(crate) source: String,
    pub(crate) samples: Vec<(u8, Vec<u8>)>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Package {
    format: String,
    format_version: u32,
    id: String,
    kind: String,
    source: String,
    #[serde(default)]
    samples: Vec<String>,
    #[serde(default)]
    sample_data: BTreeMap<String, String>,
}

pub(super) fn read(path: &Path, expected: Kind) -> Result<DraftFile, String> {
    let file = open_regular(path)
        .map_err(|error| format!("Could not open {}: {error}", path.display()))?;
    let bytes = read_bounded(file, &path.display().to_string(), PACKAGE_LIMIT)?;
    let package: Package =
        serde_json::from_slice(&bytes).map_err(|error| format!("Invalid device file: {error}"))?;
    let Package {
        format,
        format_version,
        id,
        kind,
        source,
        samples,
        sample_data,
    } = package;
    if format != "nota.device" || !valid_id(&id) {
        return Err("Select an exported Nota device (.notadevice).".into());
    }
    if format_version != 1 {
        return Err(format!(
            "Unsupported Nota device file version {format_version}."
        ));
    }
    if kind
        != match expected {
            Kind::Audio => "audioEffect",
            Kind::Midi => "midiEffect",
            Kind::Instrument => "instrument",
        }
    {
        return Err(format!(
            "This device file does not contain a {expected:?} program."
        ));
    }
    if source.trim().is_empty() || source.len() > SOURCE_LIMIT || source.contains('\0') {
        return Err("The device source is empty, too large, or contains NUL.".into());
    }
    if samples.len() > SLOTS
        || sample_data.len() > SLOTS
        || expected != Kind::Instrument && (!samples.is_empty() || !sample_data.is_empty())
    {
        return Err("Only a Custom instrument can import samples, up to eight slots.".into());
    }

    let mut loaded = Vec::new();
    let mut remaining = SAMPLE_BYTES;
    for (slot, fingerprint) in samples.into_iter().enumerate() {
        if fingerprint.is_empty() {
            continue;
        }
        let at = slot + 1;
        let encoded = sample_data
            .get(&fingerprint)
            .ok_or_else(|| format!("Device file is missing the WAV for sample slot {at}."))?;
        let wav = decode_base64(encoded, remaining + WAV_HEADER)
            .ok_or_else(|| format!("Invalid or oversized base64 WAV in sample slot {at}."))?;
        if ProgramDigest::of(&wav).to_string() != fingerprint {
            return Err(format!("WAV fingerprint does not match sample slot {at}."));
        }
        if pcm(&wav).is_none() {
            return Err(format!(
                "Sample slot {at} is not a supported mono float WAV."
            ));
        }
        remaining -= wav.len() - WAV_HEADER;
        loaded.push((slot as u8, wav));
    }
    Ok(DraftFile {
        source,
        samples: loaded,
    })
}

fn valid_id(id: &str) -> bool {
    id.len() == 36
        && id.bytes().enumerate().all(|(index, byte)| {
            if matches!(index, 8 | 13 | 18 | 23) {
                byte == b'-'
            } else {
                byte.is_ascii_hexdigit()
            }
        })
        && id.bytes().any(|byte| !matches!(byte, b'-' | b'0'))
}

fn decode_base64(encoded: &str, limit: usize) -> Option<Vec<u8>> {
    use base64::{Engine, engine::general_purpose::STANDARD};

    if encoded.len() > limit.div_ceil(3) * 4 {
        return None;
    }
    STANDARD
        .decode(encoded)
        .ok()
        .filter(|wav| wav.len() <= limit)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn package_import_rejects_unknown_versions_mismatched_kinds_and_bad_sample_data() {
        const WAV: &str =
            "UklGRiwAAABXQVZFZm10IBAAAAADAAEAgLsAAADuAgAEACAAZGF0YQgAAAAAAAA/AAAAPw==";
        let fingerprint = "a".repeat(64);
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("Bad.notadevice");
        let mut package = serde_json::json!({
            "format": "nota.device",
            "formatVersion": 2,
            "id": "a54f18bd-b780-4821-b4d9-e3aba36ae954",
            "kind": "instrument",
            "source": "export default device({kind:'instrument', voice:{process(){return [0,0];}}});",
            "samples": [fingerprint],
            "sampleData": { (&fingerprint): WAV },
        });
        let failure = |package: &serde_json::Value, kind| {
            std::fs::write(&path, serde_json::to_vec(package).unwrap()).unwrap();
            read(&path, kind).err().expect("package must be refused")
        };
        assert!(failure(&package, Kind::Instrument).contains("version"));
        package["formatVersion"] = 1.into();
        assert!(failure(&package, Kind::Midi).contains("Midi"));
        assert!(failure(&package, Kind::Instrument).contains("fingerprint"));
        package["sampleData"][&fingerprint] = "A=BC".into();
        assert!(failure(&package, Kind::Instrument).contains("base64"));
        package["sampleData"] = serde_json::json!({});
        assert!(failure(&package, Kind::Instrument).contains("missing"));
        std::fs::File::create(&path)
            .unwrap()
            .set_len(PACKAGE_LIMIT as u64 + 1)
            .unwrap();
        assert!(
            read(&path, Kind::Instrument)
                .err()
                .unwrap()
                .contains("at most")
        );
    }
}
