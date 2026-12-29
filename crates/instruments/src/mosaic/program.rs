// SPDX-License-Identifier: AGPL-3.0-only
// Copyright (c) 2026 Nota DAW Team and contributors. See AUTHORS and LICENSES/.
// Adapted from MosaicProgram.cpp and MosaicProgram.h at ea4778c2d0b1048340542d955fdaec28642636e7.

mod cache;

use std::collections::{BTreeMap, BTreeSet};
use std::fs::File;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::SystemTime;

use ndms_media::Audio;
use ndms_project::{ProjectDocument, ProjectError};
use serde_json::Value;

use crate::InstrumentError;

use super::soundfont::SoundFont;

// Match the authoring limits when opening a saved program, too.
const MAX_FILES: usize = 4096;
const MAX_PCM_FRAMES: usize = 32 * 1024 * 1024;

#[derive(Clone, Copy)]
pub(super) struct Group {
    pub gain_db: f32,
    pub tune: f32,
    pub round_robin: usize,
    pub steps: usize,
}

#[derive(Clone, Copy, Default, PartialEq, Eq)]
pub(super) enum LoopMode {
    #[default]
    Off,
    Forward,
    PingPong,
}

#[derive(Clone, Copy)]
pub(super) struct Zone {
    pub file: usize,
    pub group: usize,
    pub root: i32,
    pub keys: [u8; 2],
    pub velocities: [u8; 2],
    pub tune: f32,
    pub gain_db: f32,
    pub pan: f32,
    pub start: f64,
    pub end: f64,
    pub loop_mode: LoopMode,
    pub loop_start: f64,
    pub loop_end: f64,
    pub crossfade: f32,
    pub step: usize,
    pub random: [f32; 2],
    pub key_fade: [i32; 4],
    pub velocity_fade: [i32; 4],
    pub release: bool,
    pub exclusive: i32,
    pub off_by: i32,
    pub off_normal: bool,
}

impl Zone {
    pub fn matches(self, pitch: u8, velocity: u8, release: bool) -> bool {
        self.release == release
            && (self.keys[0]..=self.keys[1]).contains(&pitch)
            && (self.velocities[0]..=self.velocities[1]).contains(&velocity)
    }
}

/// Editable group and zone settings, without opening the sample files.
#[derive(Debug, PartialEq)]
pub struct MosaicLayout {
    pub groups: Vec<MosaicGroupLayout>,
    pub zones: Vec<MosaicZoneLayout>,
}

#[derive(Debug, PartialEq)]
pub struct MosaicGroupLayout {
    pub name: String,
    pub gain_db: f32,
    pub tune_cents: f32,
    pub steps: usize,
    pub round_robin: usize,
}

impl MosaicLayout {
    pub fn read(text: &str) -> Result<Self, InstrumentError> {
        if text.is_empty() {
            return Ok(Self {
                groups: Vec::new(),
                zones: Vec::new(),
            });
        }
        let (program, _) = Program::parse(text)?;
        let mut names = text.lines().filter_map(|line| {
            let mut fields = line.split_ascii_whitespace();
            (fields.next() == Some("group")).then(|| {
                fields
                    .find_map(|field| field.strip_prefix("name="))
                    .and_then(|name| unescape(name).ok())
                    .unwrap_or_default()
            })
        });
        let groups = program
            .groups
            .iter()
            .enumerate()
            .map(|(index, group)| {
                let name = names.next().unwrap_or_default();
                MosaicGroupLayout {
                    name: if name.is_empty() {
                        format!("Group {}", index + 1)
                    } else {
                        name
                    },
                    gain_db: group.gain_db,
                    tune_cents: group.tune,
                    steps: group.steps,
                    round_robin: group.round_robin,
                }
            })
            .collect();
        Ok(Self {
            groups,
            zones: program.zone_layout(),
        })
    }
}

/// Editable zone values in program order, without loading samples.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct MosaicZoneLayout {
    pub keys: [u8; 2],
    pub velocities: [u8; 2],
    pub velocity_fade_in: u32,
    pub root: u8,
    pub tune_cents: f32,
    pub gain_db: f32,
    pub pan: f32,
    pub group: usize,
    pub release: bool,
    pub step: usize,
    pub exclusive_group: i32,
    pub off_by: i32,
}

impl MosaicZoneLayout {
    pub fn stacked_with(self, other: Self) -> bool {
        self.keys == other.keys
            && self.velocities == other.velocities
            && self.group == other.group
            && self.release == other.release
    }
}

#[derive(Default)]
pub(super) struct Program {
    pub readback: MosaicReadback,
    pub groups: Vec<Group>,
    pub zones: Vec<Zone>,
}

#[derive(Clone, Debug, Eq, Hash, Ord, PartialEq, PartialOrd)]
pub struct MosaicSourceKey {
    pub canonical_path: PathBuf,
    pub font_sample: i32,
    pub pre_frames: u64,
    pub post_frames: u64,
    pub disk_bytes: u64,
    pub modified: Option<SystemTime>,
    identity: cache::Identity,
}

#[derive(Clone, Debug)]
pub struct MosaicZoneAsset {
    pub key: MosaicSourceKey,
    pub audio: Arc<Audio>,
    pub channels: u16,
}

/// One selected zone, including its source sample and unmodified program markers.
#[derive(Debug)]
pub struct MosaicZoneSample {
    pub source: MosaicWaveformSource,
    pub markers: [f64; 4],
    pub loop_mode: u8,
}

/// Waveform input with WAV files left on disk for streaming analysis.
#[derive(Debug)]
pub enum MosaicWaveformSource {
    Audio(Arc<Audio>),
    Wav(PathBuf),
}

#[derive(Clone, Debug, Default)]
pub struct MosaicReadback {
    files: Arc<[Option<MosaicZoneAsset>]>,
    pub missing: usize,
    zones: Arc<[usize]>,
    pub disk_bytes: u64,
    pub pcm_bytes: u64,
}

impl MosaicReadback {
    pub fn file_count(&self) -> usize {
        self.files.len()
    }

    pub fn zone_count(&self) -> usize {
        self.zones.len()
    }

    pub fn zone(&self, index: usize) -> Option<&MosaicZoneAsset> {
        self.files.get(*self.zones.get(index)?)?.as_ref()
    }

    pub(super) fn sample(&self, file: usize) -> Option<&Audio> {
        Some(self.files[file].as_ref()?.audio.as_ref())
    }
}

struct Reference {
    reference: String,
    index: i32,
    pre: u64,
    post: u64,
}

impl Reference {
    fn name<'a>(&'a self, samples: &'a Value) -> Result<&'a str, InstrumentError> {
        if let Some(slot) = bundle_sample_index(&self.reference)? {
            samples
                .get(slot)
                .and_then(|sample| sample["sample"].as_str())
                .ok_or(InstrumentError::Invalid("Mosaic bundle sample reference"))
        } else {
            Ok(self
                .reference
                .strip_prefix("samples:")
                .unwrap_or(&self.reference))
        }
    }

    fn resolve_path(
        &self,
        doc: &ProjectDocument,
        reference: &str,
        fonts: &mut BTreeMap<PathBuf, File>,
    ) -> Result<Option<PathBuf>, InstrumentError> {
        let absolute = Path::new(reference);
        let imported = (self.index >= 0)
            .then(|| doc.imported_soundfont(absolute))
            .flatten();
        match (doc.resolve_sample(reference), imported) {
            (Ok(path), _) => Ok(Some(path)),
            (Err(_), Some(font)) => {
                let canonical = font.path().to_owned();
                if !fonts.contains_key(&canonical) {
                    let Some(file) = font.reopen(absolute) else {
                        return Ok(None);
                    };
                    fonts.insert(canonical.clone(), file);
                }
                Ok(Some(canonical))
            }
            (Err(ProjectError::MissingSample(_) | ProjectError::UnsafeReference(_)), None)
                if absolute.is_absolute()
                    && !reference.contains(['\\', '\0'])
                    && !absolute
                        .components()
                        .any(|part| part == std::path::Component::ParentDir) =>
            {
                Ok(None)
            }
            (Err(error), None) => Err(error.into()),
        }
    }
}

pub const MOSAIC_SAMPLE_PREFIX: &str = "bundleSample:";

fn bundle_sample_index(reference: &str) -> Result<Option<usize>, InstrumentError> {
    reference
        .strip_prefix(MOSAIC_SAMPLE_PREFIX)
        .map(|slot| {
            slot.parse()
                .map_err(|_| InstrumentError::Invalid("Mosaic bundle sample index"))
        })
        .transpose()
}

/// Decode an authored Mosaic file token and read its project sample slot, if any.
pub fn mosaic_bundle_sample_index(token: &str) -> Result<Option<usize>, InstrumentError> {
    bundle_sample_index(&unescape(token)?)
}

// MosaicProgram.h num() reads a signed decimal prefix, including in the exponent.
// Fold exponents from the right so an untrusted chain of 'e's cannot recurse.
fn program_number(text: &str, default: f64) -> Result<f64, InstrumentError> {
    let mut exponent = None;
    for part in text.rsplit(['e', 'E']) {
        let mut value = 0.0;
        let mut scale = 1.0;
        let mut decimal = false;
        let mut digits = false;
        for byte in part.strip_prefix(['-', '+']).unwrap_or(part).bytes() {
            match byte {
                b'0'..=b'9' => {
                    digits = true;
                    let digit = f64::from(byte - b'0');
                    if decimal {
                        scale *= 0.1;
                        value += digit * scale;
                    } else {
                        value = value * 10.0 + digit;
                    }
                }
                b'.' if !decimal => decimal = true,
                _ => {
                    exponent = None;
                    break;
                }
            }
        }
        if !digits {
            exponent = None;
            continue;
        }
        if let Some(exponent) = exponent {
            value *= 10.0_f64.powf(exponent);
        }
        exponent = Some(if part.starts_with('-') { -value } else { value });
    }
    let value = exponent.unwrap_or(default);
    value
        .is_finite()
        .then_some(value)
        .ok_or(InstrumentError::Invalid("Mosaic numeric field"))
}

impl Program {
    fn parse(text: &str) -> Result<(Self, Vec<Reference>), InstrumentError> {
        let mut program = Self::default();
        let mut references = Vec::new();
        for line in text.lines() {
            let mut fields = line.split_ascii_whitespace();
            let Some(record) = fields.next() else {
                continue;
            };
            let values = |key: &str, default: f64| {
                let value = fields
                    .clone()
                    .filter_map(|field| field.split_once('='))
                    .find(|&(name, _)| name == key)
                    .map(|(_, value)| value);
                match value {
                    None => Ok(default),
                    Some(value) => program_number(value, default),
                }
            };
            let float = |key, default| {
                let value = values(key, default)? as f32;
                value
                    .is_finite()
                    .then_some(value)
                    .ok_or(InstrumentError::Invalid("Mosaic numeric field"))
            };
            let int =
                |key, default| -> Result<i32, InstrumentError> { Ok(values(key, default)? as i32) };
            let range = |lo, hi| -> Result<[u8; 2], InstrumentError> {
                let mut range = [
                    int(lo, 0.0)?.clamp(0, 127) as u8,
                    int(hi, 127.0)?.clamp(0, 127) as u8,
                ];
                range.sort_unstable();
                Ok(range)
            };
            match record {
                "file" => {
                    if references.len() >= MAX_FILES {
                        return Err(InstrumentError::Invalid("Mosaic file count exceeds limit"));
                    }
                    let reference = fields
                        .clone()
                        .next()
                        .ok_or(InstrumentError::Invalid("Mosaic sample reference"))?;
                    let sample = int("sf2", -1.0)?;
                    references.push(Reference {
                        reference: unescape(reference)?,
                        index: sample,
                        pre: values("pre", 0.0)?.max(0.0) as u64,
                        post: values("post", 0.0)?.max(0.0) as u64,
                    });
                }
                "group" => program.groups.push(Group {
                    gain_db: float("gain", 0.0)?,
                    tune: float("tune", 0.0)?,
                    round_robin: int("rr", 0.0)?.clamp(0, 2) as usize,
                    steps: int("seq", 1.0)?.clamp(1, 64) as usize,
                }),
                "zone" => {
                    let file = usize::try_from(int("f", -1.0)?)
                        .map_err(|_| InstrumentError::Invalid("Mosaic zone sample index"))?;
                    program.zones.push(Zone {
                        file,
                        group: int("g", 0.0)?.max(0) as usize,
                        root: int("root", 60.0)?.clamp(0, 127),
                        keys: range("klo", "khi")?,
                        velocities: range("vlo", "vhi")?,
                        tune: float("tune", 0.0)?,
                        gain_db: float("gain", 0.0)?,
                        pan: float("pan", 0.0)?.clamp(-1.0, 1.0),
                        start: values("s", 0.0)?.max(0.0),
                        end: values("e", -1.0)?,
                        loop_mode: match int("lm", 0.0)?.clamp(0, 2) {
                            1 => LoopMode::Forward,
                            2 => LoopMode::PingPong,
                            _ => LoopMode::Off,
                        },
                        loop_start: values("ls", -1.0)?,
                        loop_end: values("le", -1.0)?,
                        crossfade: float("xf", 0.0)?.clamp(0.0, 2.0),
                        step: int("seq", 1.0)?.max(1) as usize,
                        random: [float("rlo", 0.0)?, float("rhi", 1.0)?],
                        key_fade: [
                            int("xkil", -1.0)?,
                            int("xkih", -1.0)?,
                            int("xkol", -1.0)?,
                            int("xkoh", -1.0)?,
                        ],
                        velocity_fade: [
                            int("xvil", -1.0)?,
                            int("xvih", -1.0)?,
                            int("xvol", -1.0)?,
                            int("xvoh", -1.0)?,
                        ],
                        release: values("trig", 0.0)? >= 0.5,
                        exclusive: int("excl", 0.0)?,
                        off_by: int("off", 0.0)?,
                        off_normal: values("om", 0.0)? >= 0.5,
                    });
                }
                "mosaic" => {
                    if fields.next() != Some("1") {
                        return Err(InstrumentError::Unsupported("Mosaic program version"));
                    }
                }
                "name" | "source" | "pidx" | "pack" | "ccs" | "report" | "rign" => {}
                _ => return Err(InstrumentError::Unsupported("Mosaic program record")),
            }
        }
        if program.groups.is_empty() {
            program.groups.push(Group {
                gain_db: 0.0,
                tune: 0.0,
                round_robin: 0,
                steps: 1,
            });
        }
        for zone in &mut program.zones {
            if zone.file >= references.len() {
                return Err(InstrumentError::Invalid("Mosaic zone sample index"));
            }
            zone.group = zone.group.min(program.groups.len() - 1);
            let group = program.groups[zone.group];
            let gain = group.gain_db + zone.gain_db;
            let tune = group.tune + zone.tune;
            if !(-200.0..=96.0).contains(&gain) || !(-25_600.0..=25_600.0).contains(&tune) {
                return Err(InstrumentError::Invalid("Mosaic zone gain or tuning"));
            }
        }
        Ok((program, references))
    }

    pub(super) fn layout(text: &str) -> Result<Vec<MosaicZoneLayout>, InstrumentError> {
        let (program, _) = Self::parse(text)?;
        Ok(program.zone_layout())
    }

    fn zone_layout(self) -> Vec<MosaicZoneLayout> {
        self.zones
            .into_iter()
            .map(|zone| MosaicZoneLayout {
                keys: zone.keys,
                velocities: zone.velocities,
                velocity_fade_in: zone.velocity_fade[1]
                    .saturating_sub(zone.velocity_fade[0])
                    .max(0) as u32,
                root: zone.root as u8,
                tune_cents: zone.tune,
                gain_db: zone.gain_db,
                pan: zone.pan,
                group: zone.group,
                release: zone.release,
                step: zone.step,
                exclusive_group: zone.exclusive,
                off_by: zone.off_by,
            })
            .collect()
    }

    pub(super) fn summary(text: &str) -> Result<String, InstrumentError> {
        let (program, _) = Self::parse(text)?;
        if program.zones.is_empty() {
            return Ok("no zones".into());
        }
        let held = program.zones.iter().filter(|zone| !zone.release);
        let roots: BTreeSet<_> = held.clone().map(|zone| zone.root).collect();
        let layers: BTreeSet<_> = held.map(|zone| zone.velocities).collect();
        let release = program.zones.iter().filter(|zone| zone.release).count();
        let steps = program
            .groups
            .iter()
            .map(|group| group.steps)
            .max()
            .unwrap_or(1);
        let count = roots.len();
        let mut summary = format!("{count} {}", if count == 1 { "root" } else { "roots" });
        if layers.len() > 1 {
            summary.push_str(&format!(" × {} velocity layers", layers.len()));
        }
        if steps > 1 {
            summary.push_str(&format!(" · rr {steps}"));
        }
        if release > 0 {
            summary.push_str(&format!(" · release {release}"));
        }
        Ok(summary)
    }

    pub fn read(
        doc: &ProjectDocument,
        text: &str,
        sample_references: &Value,
    ) -> Result<Self, InstrumentError> {
        let (program, references) = Self::parse(text)?;
        program.load(doc, references, sample_references)
    }

    pub(super) fn zone_sample(
        doc: &ProjectDocument,
        text: &str,
        sample_references: &Value,
        index: usize,
    ) -> Result<Option<MosaicZoneSample>, InstrumentError> {
        let (program, mut references) = Self::parse(text)?;
        let zone = *program
            .zones
            .get(index)
            .ok_or(InstrumentError::Invalid("unknown Mosaic zone"))?;
        let reference = references.swap_remove(zone.file);
        let source = if reference.index < 0 {
            let name = reference.name(sample_references)?;
            if name.starts_with("data:") {
                return Ok(None);
            }
            if let Some(asset) = doc.prepared_audio(Path::new(name)) {
                Some(MosaicWaveformSource::Audio(Arc::clone(asset.audio())))
            } else {
                reference
                    .resolve_path(doc, name, &mut BTreeMap::new())?
                    .map(MosaicWaveformSource::Wav)
            }
        } else {
            let selected = Self {
                zones: vec![Zone { file: 0, ..zone }],
                ..Self::default()
            };
            let selected = selected.load(doc, vec![reference], sample_references)?;
            selected
                .readback
                .zone(0)
                .map(|asset| MosaicWaveformSource::Audio(Arc::clone(&asset.audio)))
        };
        Ok(source.map(|source| MosaicZoneSample {
            source,
            markers: [zone.start, zone.end, zone.loop_start, zone.loop_end],
            loop_mode: zone.loop_mode as u8,
        }))
    }

    fn load(
        mut self,
        doc: &ProjectDocument,
        references: Vec<Reference>,
        sample_references: &Value,
    ) -> Result<Self, InstrumentError> {
        let mut sources = BTreeMap::<MosaicSourceKey, (Arc<Audio>, u16)>::new();
        let mut granted = BTreeMap::new();
        let mut fonts = BTreeMap::new();
        let mut files = Vec::with_capacity(references.len());
        let mut shares = BTreeMap::new();
        for source in references {
            let Reference {
                index, pre, post, ..
            } = source;
            let reference = source.name(sample_references)?;
            if reference.starts_with("data:") {
                files.push(None);
                continue;
            }
            let staged = (index < 0)
                .then(|| doc.prepared_audio(Path::new(reference)))
                .flatten();
            let (path, disk_bytes, modified, identity) = if let Some(asset) = staged {
                let info = asset.info();
                (
                    asset.path().to_path_buf(),
                    44 + info.frames as u64 * u64::from(info.channels) * 4,
                    None,
                    cache::Identity::Staged(info.digest),
                )
            } else {
                let Some(path) = source.resolve_path(doc, reference, &mut granted)? else {
                    files.push(None);
                    continue;
                };
                let metadata = if index >= 0
                    && let Some(font) = granted.get(&path)
                {
                    font.metadata()?
                } else {
                    std::fs::metadata(&path)?
                };
                (
                    path,
                    metadata.len(),
                    metadata.modified().ok(),
                    cache::Identity::disk(&metadata),
                )
            };
            let key = MosaicSourceKey {
                canonical_path: path.clone(),
                font_sample: index,
                pre_frames: pre,
                post_frames: post,
                disk_bytes,
                modified,
                identity,
            };
            if index >= 0 {
                *shares.entry(path.clone()).or_insert(0_u64) += 1;
            }
            let (audio, channels) = match sources.entry(key.clone()) {
                std::collections::btree_map::Entry::Occupied(existing) => existing.get().clone(),
                std::collections::btree_map::Entry::Vacant(empty) => {
                    let sample = if let Some(asset) = staged {
                        (Arc::clone(asset.audio()), asset.channels())
                    } else if let Some(live) = key.cached() {
                        live
                    } else if index < 0 {
                        let file = File::open(&path)?;
                        key.verify(file.metadata()?)?;
                        let (sample, channels) = Audio::read_wav_file(&file)?;
                        key.verify(file.metadata()?)?;
                        key.remember((Arc::new(sample), channels))
                    } else {
                        if !fonts.contains_key(&path) {
                            let file = match granted.get(&path) {
                                Some(file) => file.try_clone()?,
                                None => File::open(&path)?,
                            };
                            key.verify(file.metadata()?)?;
                            fonts.insert(path.clone(), SoundFont::read(file)?);
                        }
                        let font = fonts.get_mut(&path).unwrap();
                        let audio = font.sample(index as u64, pre, post)?;
                        key.verify(font.metadata()?)?;
                        key.remember((Arc::new(audio), 1))
                    };
                    if sample.0.frames.is_empty() {
                        return Err(InstrumentError::Invalid("Mosaic sample is empty"));
                    }
                    empty.insert(sample).clone()
                }
            };
            files.push(Some(MosaicZoneAsset {
                key,
                audio,
                channels,
            }));
        }
        let disk_bytes = files.iter().flatten().fold(0_u64, |total, file| {
            let file_bytes = if file.key.font_sample < 0 {
                file.key.disk_bytes
            } else {
                file.key.disk_bytes / shares[&file.key.canonical_path]
            };
            total.saturating_add(file_bytes)
        });
        let pcm_bytes = files.iter().flatten().fold(0_u64, |total, file| {
            total.saturating_add(file.audio.frames.len() as u64 * u64::from(file.channels) * 4)
        });
        self.readback = MosaicReadback {
            missing: files.iter().filter(|file| file.is_none()).count(),
            files: files.into(),
            zones: self.zones.iter().map(|zone| zone.file).collect(),
            disk_bytes,
            pcm_bytes,
        };
        Ok(self)
    }
}

fn unescape(reference: &str) -> Result<String, InstrumentError> {
    let hex = |byte: u8| (byte as char).to_digit(16).map(|value| value as u8);
    let mut bytes = reference.as_bytes();
    let mut output = Vec::with_capacity(bytes.len());
    while let [byte, rest @ ..] = bytes {
        if let [b'%', hi, lo, remaining @ ..] = bytes
            && let (Some(hi), Some(lo)) = (hex(*hi), hex(*lo))
        {
            output.push(hi * 16 + lo);
            bytes = remaining;
        } else {
            output.push(*byte);
            bytes = rest;
        }
    }
    String::from_utf8(output).map_err(|_| InstrumentError::Invalid("Mosaic sample path encoding"))
}
