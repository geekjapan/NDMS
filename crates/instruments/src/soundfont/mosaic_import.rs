// SPDX-License-Identifier: AGPL-3.0-only
// Copyright (c) 2026 Nota DAW Team and contributors. See AUTHORS and LICENSES/.
// Adapted from Sf2Importer.cs and SfzImporter.cs at ea4778c2d0b1048340542d955fdaec28642636e7.

use std::collections::BTreeMap;
use std::fmt::Write as _;
use std::io::{Cursor, Read, Seek};

use ndms_media::Audio;

use super::{
    Envelope, Error, MAX_SAMPLE_FRAMES, MappedZone, decode_sample, flatten_preset, parse,
    preset_layout,
};

pub const MAX_SF2_INPUT_BYTES: usize = 128 * 1024 * 1024;

#[derive(Clone, Copy, Debug, Default)]
pub enum Sf2PresetSelector<'a> {
    #[default]
    Default,
    BankProgram {
        bank: u16,
        program: u16,
    },
    Index(usize),
    Name(&'a str),
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Sf2Preset {
    pub bank: u16,
    pub program: u16,
    pub index: usize,
    pub name: String,
}

impl Sf2Preset {
    pub fn label(&self) -> String {
        format!("{:03}:{:03} {}", self.bank, self.program, self.name)
    }
}

#[derive(Debug)]
pub struct Sf2ImportReport {
    pub regions: usize,
    pub imported: usize,
    pub missing: usize,
    pub groups: usize,
    pub ignored: BTreeMap<&'static str, usize>,
}

#[derive(Debug)]
pub struct PreparedSf2Preset {
    pub program: String,
    pub samples: Vec<Audio>,
    pub parameter_overrides: Vec<(&'static str, f32)>,
    pub preset: Sf2Preset,
    /// First 128 presets in bank/program order, with stable order for duplicates.
    pub presets: Vec<Sf2Preset>,
    pub report: Sf2ImportReport,
}

#[derive(Debug, thiserror::Error)]
pub enum Sf2ImportError {
    #[error("not an SF2 file")]
    NotSf2,
    #[error("truncated SF2 data")]
    Truncated,
    #[error("inconsistent SF2 data")]
    Invalid,
    #[error("SoundFont uses compressed or ROM samples")]
    Unsupported,
    #[error("SoundFont preset not found")]
    PresetNotFound,
    #[error("SoundFont import exceeds limit: {0}")]
    Limit(&'static str),
    #[error("cannot decode SoundFont sample: {0}")]
    Sample(#[from] std::io::Error),
}

fn read_font(reader: impl Read + Seek) -> Result<super::SoundFont, Sf2ImportError> {
    parse(reader, &mut String::new()).map_err(|error| match error {
        Error::NotSf2 => Sf2ImportError::NotSf2,
        Error::Truncated => Sf2ImportError::Truncated,
        Error::Invalid => Sf2ImportError::Invalid,
        Error::Unsupported => Sf2ImportError::Unsupported,
    })
}

fn presets(font: &super::SoundFont) -> Vec<Sf2Preset> {
    let mut ordered: Vec<_> = font.presets[..font.presets.len() - 1]
        .iter()
        .enumerate()
        .map(|(index, preset)| Sf2Preset {
            bank: preset.bank,
            program: preset.program,
            index,
            name: preset.name.clone(),
        })
        .collect();
    ordered.sort_by_key(|preset| (preset.bank, preset.program));
    ordered
}

/// All presets in display order, with original header indices even for duplicate addresses.
pub fn soundfont_presets(reader: impl Read + Seek) -> Result<Vec<Sf2Preset>, Sf2ImportError> {
    Ok(presets(&read_font(reader)?))
}

/// Prepare one preset from caller-supplied SF2 bytes. File records refer to the returned samples
/// by zero-based bundle index. The caller owns sample staging and project edits.
pub fn prepare_mosaic_soundfont(
    bytes: &[u8],
    name: &str,
    selector: Sf2PresetSelector<'_>,
) -> Result<PreparedSf2Preset, Sf2ImportError> {
    if bytes.len() > MAX_SF2_INPUT_BYTES {
        return Err(Sf2ImportError::Limit("128 MiB input"));
    }
    if name.len() > 4096
        || matches!(selector, Sf2PresetSelector::Name(wanted) if wanted.len() > 4096)
    {
        return Err(Sf2ImportError::Limit("4 KiB name"));
    }
    let mut reader = Cursor::new(bytes);
    let font = read_font(&mut reader)?;
    let mut ordered = presets(&font);
    let chosen = match selector {
        Sf2PresetSelector::Default => ordered.first(),
        Sf2PresetSelector::BankProgram { bank, program } => ordered
            .iter()
            .find(|preset| preset.bank == bank && preset.program == program),
        Sf2PresetSelector::Index(index) => ordered.iter().find(|p| p.index == index),
        Sf2PresetSelector::Name(name) => {
            let name = name.trim().to_lowercase();
            ordered
                .iter()
                .find(|preset| preset.name.to_lowercase() == name)
        }
    }
    .ok_or(Sf2ImportError::PresetNotFound)?;
    let preset = chosen.clone();
    ordered.truncate(128);
    let (mut zones, mut missing) =
        flatten_preset(&font, preset.index).map_err(Sf2ImportError::Limit)?;
    let regions = zones.len() + missing;
    zones.retain(|zone| {
        let sample = &font.samples[zone.sample];
        let playable =
            sample.start < sample.end && sample.end <= font.sample_frames && sample.rate > 0;
        if !playable {
            missing += 1;
        }
        playable
    });
    let layout = preset_layout(&font, zones);
    let mut remaining = MAX_SAMPLE_FRAMES;
    let mut samples = Vec::with_capacity(layout.files.len());
    for file in layout.files {
        let sample = &font.samples[file.sample];
        let first = (sample.start - file.pre) as u64;
        let count = (sample.end + file.post) as u64 - first;
        remaining = remaining
            .checked_sub(count)
            .ok_or(Sf2ImportError::Limit("16,777,216 decoded sample frames"))?;
        samples.push(decode_sample(
            &mut reader,
            font.sample_offset + first * 2,
            font.low_sample_offset.map(|offset| offset + first),
            count as usize,
            sample.rate,
        )?);
    }

    let name = escape_metadata(name);
    let mut program = format!(
        "mosaic 1\nname {name}\nsource sf2 {name} {}:{}\npidx {}\n",
        preset.bank, preset.program, preset.index
    );
    let report = Sf2ImportReport {
        regions,
        imported: layout.zones.len(),
        missing,
        groups: layout.groups.len(),
        ignored: layout.ignored,
    };
    writeln!(
        program,
        "report file={name} reg={regions} imp={} grp={} inc=0 pf=0 miss={missing} sec=0",
        report.imported, report.groups
    )
    .unwrap();
    for (family, count) in &report.ignored {
        writeln!(program, "rign {} {count}", escape_metadata(family)).unwrap();
    }
    for file in 0..samples.len() {
        writeln!(program, "file bundleSample:{file}").unwrap();
    }
    for group in layout.groups {
        writeln!(
            program,
            "group name={}",
            escape_metadata(&font.instruments[group].name)
        )
        .unwrap();
    }
    for MappedZone { file, group, zone } in layout.zones {
        writeln!(
            program,
            "zone f={file} g={group} root={} klo={} khi={} vlo={} vhi={} tune={} gain={} pan={} s={} e={} lm={} ls={} le={} excl={} off={}",
            zone.root,
            zone.key.0,
            zone.key.1,
            zone.velocity.0,
            zone.velocity.1,
            zone.tune,
            -f64::from(zone.attenuation) * 0.04,
            zone.pan,
            zone.start,
            zone.end,
            u8::from(zone.loops),
            zone.loop_start,
            zone.loop_end,
            zone.exclusive,
            zone.exclusive,
        )
        .unwrap();
    }
    let parameter_overrides = parameters(layout.envelope);
    Ok(PreparedSf2Preset {
        program,
        samples,
        parameter_overrides,
        preset,
        presets: ordered,
        report,
    })
}

fn parameters(envelope: Option<Envelope>) -> Vec<(&'static str, f32)> {
    let normalize = |value: f64, min: f64, max: f64| {
        ((value.max(min) / min).ln() / (max / min).ln()).clamp(0.0, 1.0) as f32
    };
    let mut parameters = Vec::new();
    if let Some(env) = envelope {
        parameters.extend([
            ("attack", normalize(env.attack, 0.0005, 4.0)),
            ("decay", normalize(env.decay, 0.002, 6.0)),
            ("sustain", env.sustain as f32),
            ("release", normalize(env.release, 0.002, 6.0)),
        ]);
        if let Some(cutoff) = env.cutoff.filter(|&cutoff| cutoff < 18_000.0) {
            parameters.push(("filtertype", 1.0 / 3.0));
            parameters.push(("cutoff", normalize(cutoff, 20.0, 20_000.0)));
            return parameters;
        }
    }
    parameters.push(("filtertype", 0.0));
    parameters
}

/// Keep the chosen preset or articulation beside the import report. Nota ignores extra report
/// fields when it reads a program.
pub fn label_mosaic_import(program: &mut String, catalog: Option<u64>, label: &str) {
    let Some(end) = program
        .find("\nreport ")
        .and_then(|start| program[start + 1..].find('\n').map(|n| start + 1 + n))
    else {
        return;
    };
    let mut fields = String::new();
    if let Some(id) = catalog {
        write!(fields, " catalog={id}").unwrap();
    }
    write!(fields, " label={}", escape_metadata(label)).unwrap();
    program.insert_str(end, &fields);
}

fn escape_metadata(value: &str) -> String {
    let mut output = String::with_capacity(value.len());
    for byte in value.bytes() {
        if byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_' | b'.' | b'~') {
            output.push(char::from(byte));
        } else {
            write!(output, "%{byte:02X}").unwrap();
        }
    }
    output
}
