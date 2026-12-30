// SPDX-License-Identifier: AGPL-3.0-only
// Nota ea4778c2 DeviceLibrary format and SampleWav conventions.
// Copyright (c) 2026 Nota DAW Team and contributors. See AUTHORS and LICENSES/.

use std::collections::BTreeMap;
use std::path::Path;

use base64::{Engine, engine::general_purpose::STANDARD};
use ndms_custom::{Kind, ProgramDigest};
use serde::{Deserialize, Serialize};

use super::{Review, bundle};
use bundle::{
    PACKAGE_SAMPLE_BYTES, SOURCE_LIMIT, WAV_HEADER, open_regular, read_bounded,
    valid_package_sample,
};

const FORMAT: &str = "nota.device";
const FORMAT_VERSION: u32 = 1;
const SLOTS: usize = 8;
pub(super) const PACKAGE_LIMIT: usize =
    SOURCE_LIMIT * 6 + (PACKAGE_SAMPLE_BYTES + SLOTS * WAV_HEADER).div_ceil(3) * 4 + 16_384;

pub(crate) struct DraftFile {
    pub(crate) source: String,
    // An instrument package defines every slot, including the empty ones.
    pub(crate) samples: Option<Vec<(u8, Vec<u8>)>>,
    /// The slots whose WAV the package names but does not hold.
    pub(super) absent: Vec<u8>,
}

#[derive(Deserialize, Serialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct Package {
    format: String,
    format_version: u32,
    pub(super) id: String,
    kind: String,
    pub(super) source: String,
    #[serde(default)]
    pub(super) name: String,
    #[serde(default)]
    pub(super) author: String,
    #[serde(default = "initial_version")]
    pub(super) version: String,
    #[serde(default)]
    pub(super) description: String,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub(super) samples: Vec<String>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub(super) sample_data: BTreeMap<String, String>,
}

pub(super) fn read(path: &Path, expected: Kind) -> Result<DraftFile, String> {
    load(path)?.draft(expected)
}

pub(super) fn load(path: &Path) -> Result<Package, String> {
    let file = open_regular(path)
        .map_err(|error| format!("Could not open {}: {error}", path.display()))?;
    let bytes = read_bounded(file, &path.display().to_string(), PACKAGE_LIMIT)?;
    let text = std::str::from_utf8(&bytes).map_err(|_| "Custom device files must be UTF-8.")?;
    Package::parse(text)
}

fn initial_version() -> String {
    "1".into()
}

impl Package {
    /// Keep what a new version of a saved device cannot supply: its metadata, and the
    /// WAVs that the project has lost but the library still has.
    pub(super) fn keep(&mut self, mut previous: Self) {
        self.id = previous.id;
        self.author = previous.author;
        self.version = previous.version;
        self.description = previous.description;
        let lost: Vec<_> = self.absent().map(|(_, key)| key.to_owned()).collect();
        for key in lost {
            if let Some(encoded) = previous.sample_data.remove(&key)
                && decode_base64(&encoded, PACKAGE_SAMPLE_BYTES + WAV_HEADER).is_some_and(|wav| {
                    ProgramDigest::of(&wav).to_string() == key && valid_package_sample(&wav)
                })
            {
                self.sample_data.insert(key, encoded);
            }
        }
    }

    /// The slots that name a sample whose WAV is not in this package.
    pub(super) fn absent(&self) -> impl Iterator<Item = (u8, &str)> {
        let named = (0..).zip(&self.samples).filter(|(_, key)| !key.is_empty());
        named
            .filter(|(_, key)| !self.sample_data.contains_key(*key))
            .map(|(slot, key)| (slot, key.as_str()))
    }

    pub(super) fn parse(text: &str) -> Result<Self, String> {
        let text = text.strip_prefix('\u{feff}').unwrap_or(text);
        let mut package: Self =
            serde_json::from_str(text).map_err(|error| format!("Invalid device file: {error}"))?;
        if package.format != FORMAT || !valid_id(&package.id) {
            return Err("Select an exported Nota device (.notadevice).".into());
        }
        if package.format_version != FORMAT_VERSION {
            return Err(format!(
                "Unsupported Nota device file version {}.",
                package.format_version
            ));
        }
        validate_source(&package.source)?;
        if package.samples.len() > SLOTS
            || package.samples.iter().any(|fingerprint| {
                !fingerprint.is_empty()
                    && (fingerprint.len() != 64
                        || !fingerprint.bytes().all(|byte| byte.is_ascii_hexdigit()))
            })
        {
            return Err("Invalid device library sample slots.".into());
        }

        package.name = clean_name(&package.name);
        if package.name.is_empty() {
            package.name = name(&package.source).unwrap_or_else(|_| "Untitled device".into());
        }
        Ok(package)
    }

    pub(super) fn kind(&self) -> Result<Kind, String> {
        parse_kind(&self.kind)
    }

    pub(super) fn check_archive(&self, expected: Kind) -> Result<(), String> {
        self.decode_samples(expected).map(drop)
    }

    /// A sample whose WAV is missing is skipped (CustomDeviceService.Library.cs:93-99).
    pub(super) fn draft(&self, expected: Kind) -> Result<DraftFile, String> {
        let samples = self.decode_samples(expected)?;
        Ok(DraftFile {
            source: self.source.clone(),
            samples: (expected == Kind::Instrument).then_some(samples),
            absent: self.absent().map(|(slot, _)| slot).collect(),
        })
    }

    fn decode_samples(&self, expected: Kind) -> Result<Vec<(u8, Vec<u8>)>, String> {
        if self.kind()? != expected {
            return Err(format!(
                "This device file does not contain a {expected:?} program."
            ));
        }
        let Self {
            samples,
            sample_data,
            ..
        } = self;
        if samples.len() > SLOTS
            || sample_data.len() > SLOTS
            || expected != Kind::Instrument && (!samples.is_empty() || !sample_data.is_empty())
        {
            return Err("Only a Custom instrument can import samples, up to eight slots.".into());
        }

        if sample_data
            .keys()
            .any(|key| key.is_empty() || !samples.contains(key))
        {
            return Err("The device file contains WAVs with no matching slot.".into());
        }
        let mut loaded = Vec::new();
        let mut remaining = PACKAGE_SAMPLE_BYTES;
        for (slot, fingerprint) in samples.iter().enumerate() {
            if fingerprint.is_empty() {
                continue;
            }
            let at = slot + 1;
            let Some(encoded) = sample_data.get(fingerprint) else {
                continue;
            };
            let wav = decode_base64(encoded, remaining + WAV_HEADER)
                .ok_or_else(|| format!("Invalid or oversized base64 WAV in sample slot {at}."))?;
            if ProgramDigest::of(&wav).to_string() != *fingerprint {
                return Err(format!("WAV fingerprint does not match sample slot {at}."));
            }
            if !valid_package_sample(&wav) {
                return Err(format!(
                    "Sample slot {at} is not a supported mono float WAV."
                ));
            }
            remaining -= wav.len() - WAV_HEADER;
            loaded.push((slot as u8, wav));
        }
        Ok(loaded)
    }
}

pub(super) fn from_project(
    document: &ndms_project::ProjectDocument,
    review: &Review,
    source: &str,
) -> Result<Package, String> {
    let description = review.validation.as_ref().map_err(Clone::clone)?;
    if description.source_fingerprint != review.identity.program {
        return Err("The saved source does not match the device program.".into());
    }
    validate_source(source)?;
    let mut package = Package {
        format: FORMAT.into(),
        format_version: FORMAT_VERSION,
        id: ndms_scripts::new_script_id(),
        kind: kind_name(description.kind).into(),
        name: name(source)?,
        author: String::new(),
        version: initial_version(),
        description: String::new(),
        source: source.into(),
        samples: Vec::new(),
        sample_data: BTreeMap::new(),
    };
    if let Some(last) = review.samples.iter().rposition(|digest| *digest != [0; 32]) {
        let mut slots = Vec::with_capacity(last + 1);
        let mut data = BTreeMap::new();
        let mut remaining = PACKAGE_SAMPLE_BYTES;
        for fingerprint in &review.samples[..=last] {
            if *fingerprint == [0; 32] {
                slots.push(String::new());
            } else {
                let key = ProgramDigest::from_bytes(*fingerprint).to_string();
                if let Some(wav) = bundle::package_sample(document, *fingerprint, &mut remaining)? {
                    data.entry(key.clone())
                        .or_insert_with(|| STANDARD.encode(wav));
                }
                slots.push(key);
            }
        }
        package.samples = slots;
        package.sample_data = data;
    }
    Ok(package)
}

pub(super) fn serialize(package: &Package) -> Result<String, String> {
    let text = serde_json::to_string(package).map_err(|error| error.to_string())?;
    if text.len() > PACKAGE_LIMIT {
        return Err("The device export exceeds the package size limit.".into());
    }
    Ok(text)
}

pub(super) fn export(
    destination: &super::export::Destination,
    package: &Package,
) -> Result<(), String> {
    use std::io::Write;

    let path = destination.path();
    if !path.is_absolute() || !has_extension(path) {
        return Err("Select a local .notadevice destination.".into());
    }
    destination.write(|file| {
        let mut writer = std::io::BufWriter::new(file);
        serde_json::to_writer(&mut writer, package)
            .map_err(|error| format!("Could not write the device export: {error}"))?;
        writer.flush().map_err(|error| error.to_string())?;
        if writer
            .get_ref()
            .metadata()
            .map_err(|e| e.to_string())?
            .len()
            > PACKAGE_LIMIT as u64
        {
            return Err("The device export exceeds the package size limit.".into());
        }
        Ok(())
    })
}

pub(super) fn has_extension(path: &Path) -> bool {
    path.extension()
        .is_some_and(|ext| ext.eq_ignore_ascii_case("notadevice"))
}

fn parse_kind(kind: &str) -> Result<Kind, String> {
    match kind {
        "audioEffect" => Ok(Kind::Audio),
        "midiEffect" => Ok(Kind::Midi),
        "instrument" => Ok(Kind::Instrument),
        _ => Err("Unknown Custom device kind.".into()),
    }
}

fn kind_name(kind: Kind) -> &'static str {
    match kind {
        Kind::Audio => "audioEffect",
        Kind::Midi => "midiEffect",
        Kind::Instrument => "instrument",
    }
}

fn validate_source(source: &str) -> Result<(), String> {
    if source.trim().is_empty() || source.len() > SOURCE_LIMIT || source.contains('\0') {
        return Err("The device source is empty, too large, or contains NUL.".into());
    }
    Ok(())
}

pub(super) fn source_kind(source: &str) -> Result<Kind, String> {
    use ndms_session::device_patch::{self, DevicePatch};

    if let Ok(bytes) = device_patch::compile(source, &[]) {
        let program = ndms_custom::inspect_bytes(&bytes).map_err(|error| error.to_string())?;
        device_patch::faceplate::validate(source, &program.parameters)
            .map_err(|error| error.to_string())?;
        return Ok(program.kind);
    }
    // Nota's library keeps unfinished devices. Insertion still requires a verified program.
    if DevicePatch::looks_like(source) {
        DevicePatch::parse(source).map_err(|error| error.to_string())?;
        #[derive(Deserialize)]
        struct Header<'a> {
            kind: &'a str,
        }
        let header: Header<'_> = serde_json::from_str(source).map_err(|e| e.to_string())?;
        return parse_kind(header.kind);
    }
    let mut kind = Kind::Audio;
    for (at, _) in source.match_indices("kind") {
        if source[..at].ends_with(|ch: char| ch.is_alphanumeric() || ch == '_') {
            continue;
        }
        let Some(value) = source[at + 4..].trim_start().strip_prefix(':') else {
            continue;
        };
        let value = value.trim_start();
        if value.starts_with("'instrument'") || value.starts_with(r#""instrument""#) {
            return Ok(Kind::Instrument);
        }
        if value.starts_with("'midi'") || value.starts_with(r#""midi""#) {
            kind = Kind::Midi;
        }
    }
    Ok(kind)
}

pub(super) fn name(source: &str) -> Result<String, String> {
    use ndms_session::device_patch::DevicePatch;

    let name = if DevicePatch::looks_like(source) {
        DevicePatch::parse(source).map(|patch| Some(patch.name().to_owned()))
    } else {
        ndms_custom::compiler::device_name(source)
    }
    .map_err(|error| error.to_string())?;
    let clean = clean_name(&name.unwrap_or_default());
    Ok(if clean.is_empty() {
        "Untitled device".into()
    } else {
        clean
    })
}

pub(super) fn clean_name(name: &str) -> String {
    let clean = name
        .split(char::is_control)
        .filter(|part| !part.is_empty())
        .collect::<Vec<_>>()
        .join(" ");
    let mut remaining = 64_usize;
    let name: String = clean
        .trim()
        .chars()
        .take_while(|ch| {
            let Some(left) = remaining.checked_sub(ch.len_utf16()) else {
                return false;
            };
            remaining = left;
            true
        })
        .collect();
    name.trim_end().to_owned()
}

pub(super) fn valid_id(id: &str) -> bool {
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
        std::fs::write(&path, serde_json::to_vec(&package).unwrap()).unwrap();
        let draft = read(&path, Kind::Instrument).unwrap();
        assert_eq!((draft.samples, draft.absent), (Some(Vec::new()), vec![0]));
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
