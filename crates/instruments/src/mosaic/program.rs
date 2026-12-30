// SPDX-License-Identifier: AGPL-3.0-only
// Copyright (c) 2026 Nota DAW Team and contributors. See AUTHORS and LICENSES/.
// Adapted from MosaicProgram.cpp and MosaicProgram.h at ea4778c2d0b1048340542d955fdaec28642636e7.

mod cache;
mod files;
mod load;
mod named;
mod relink;

use std::collections::{BTreeMap, BTreeSet};
use std::fs::File;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::SystemTime;

use ndms_media::Audio;
use ndms_project::{ProjectDocument, ProjectError};
use serde_json::Value;

use crate::InstrumentError;

use super::{MosaicAddress, MosaicLoader, MosaicProgress, soundfont::SoundFont};
pub use files::{
    MosaicFile, MosaicFontRange, MosaicSoundFont, map_mosaic_files, mosaic_escape_field,
};
pub use named::mosaic_program_with_named_roots;

// Match the authoring limits when opening a saved program, too.
const MAX_FILES: usize = 4096;
const MAX_TEXT: usize = 8 * 1024 * 1024;
/// Frames that one program may keep in memory, 2 GiB as stereo floats. Nota has no limit
/// (MosaicProgram.cpp 163-233). Here a saved program cannot exhaust memory before it fails.
pub const MAX_MOSAIC_PCM_FRAMES: usize = 256 * 1024 * 1024;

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
    /// The note in the name of the file this zone was made from.
    pub named_root: Option<u8>,
}

impl Zone {
    /// Gain in decibels and tuning in cents with the group's. A saved program can hold any
    /// number, so stay within what a voice can apply.
    pub fn level(self, group: Group) -> [f32; 2] {
        [
            (self.gain_db + group.gain_db).clamp(-200.0, 96.0),
            (self.tune + group.tune).clamp(-25_600.0, 25_600.0),
        ]
    }

    pub fn matches(self, pitch: u8, velocity: u8, release: bool) -> bool {
        self.release == release
            && (self.keys[0]..=self.keys[1]).contains(&pitch)
            && (self.velocities[0]..=self.velocities[1]).contains(&velocity)
    }
}

/// Editable group and zone settings, without opening the sample files.
#[derive(Debug, Default, PartialEq)]
pub struct MosaicLayout {
    pub name: String,
    pub source_kind: String,
    pub source_preset: Option<(u16, u16)>,
    pub pack_id: String,
    pub pack_name: String,
    /// Project sample slot per file record. External files have no slot.
    pub file_slots: Vec<Option<usize>>,
    /// Unescaped file references in program order.
    pub file_references: Vec<String>,
    pub summary: MosaicSummary,
    pub groups: Vec<MosaicGroupLayout>,
    pub zones: Vec<MosaicZoneLayout>,
    pub import: Option<ImportInfo>,
    /// Zones that the import left out because their sample was not there.
    pub missing_on_import: usize,
    soundfont: Option<relink::LinkedFont>,
}

#[derive(Debug, Default, PartialEq)]
pub struct ImportInfo {
    pub file: String,
    pub label: String,
    pub catalog: Option<u64>,
    pub preset_index: Option<usize>,
    pub preset_address: Option<(u16, u16)>,
    pub controllers: BTreeMap<u8, u8>,
    pub regions: Option<usize>,
    pub imported: Option<usize>,
    pub groups: Option<usize>,
    pub includes: Option<usize>,
    pub paths_fixed: Option<usize>,
    pub missing: Option<usize>,
    pub ignored: Vec<(String, usize)>,
}

impl ImportInfo {
    fn read(text: &str) -> Option<Self> {
        let mut info = Self::default();
        let mut source = false;
        for line in text.lines() {
            let mut fields = line.split_ascii_whitespace();
            match fields.next() {
                Some("source") => {
                    let kind = fields.next()?;
                    source = matches!(kind, "sf2" | "sfz");
                    if kind == "sf2" {
                        if let Some(path) = fields.next().and_then(|path| unescape(path).ok()) {
                            info.file = path.rsplit(['/', '\\']).next()?.to_owned();
                        }
                        info.preset_address = fields.next().and_then(|s| {
                            let (bank, program) = s.split_once(':')?;
                            Some((bank.parse().ok()?, program.parse().ok()?))
                        });
                    }
                }
                Some("pidx") => info.preset_index = fields.next().and_then(|s| s.parse().ok()),
                Some("ccs") => info.controllers.extend(fields.filter_map(|s| {
                    let (cc, value) = s.split_once('=')?;
                    let pair = (cc.parse::<u8>().ok()?, value.parse::<u8>().ok()?);
                    (pair.0 < 128 && pair.1 < 128).then_some(pair)
                })),
                Some("report") => {
                    for (key, value) in fields.filter_map(|s| s.split_once('=')) {
                        match key {
                            "file" => info.file = unescape(value).ok()?,
                            "label" => info.label = unescape(value).ok()?,
                            "catalog" => info.catalog = value.parse().ok(),
                            "reg" => info.regions = value.parse().ok(),
                            "imp" => info.imported = value.parse().ok(),
                            "grp" => info.groups = value.parse().ok(),
                            "inc" => info.includes = value.parse().ok(),
                            "pf" => info.paths_fixed = value.parse().ok(),
                            "miss" => info.missing = value.parse().ok(),
                            _ => {}
                        }
                    }
                }
                Some("rign") => info
                    .ignored
                    .push((unescape(fields.next()?).ok()?, fields.next()?.parse().ok()?)),
                _ => {}
            }
        }
        (source && !info.file.is_empty()).then_some(info)
    }
}

#[derive(Debug, Default, PartialEq)]
pub struct MosaicSummary {
    pub roots: usize,
    pub velocity_layers: usize,
    pub release_zones: usize,
    steps: usize,
}

impl std::fmt::Display for MosaicSummary {
    fn fmt(&self, out: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        if self.roots == 0 && self.release_zones == 0 {
            return out.write_str("no zones");
        }
        write!(
            out,
            "{} {}",
            self.roots,
            if self.roots == 1 { "root" } else { "roots" }
        )?;
        if self.velocity_layers > 1 {
            write!(out, " × {} velocity layers", self.velocity_layers)?;
        }
        if self.steps > 1 {
            write!(out, " · rr {}", self.steps)?;
        }
        if self.release_zones > 0 {
            write!(out, " · release {}", self.release_zones)?;
        }
        Ok(())
    }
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
            return Ok(Self::default());
        }
        let (program, files) = Program::parse(text)?;
        let mut layout = Self::default();
        let mut names = Vec::new();
        for line in text.lines() {
            let mut fields = line.split_ascii_whitespace();
            let label =
                |value: Option<&str>| value.and_then(|s| unescape(s).ok()).unwrap_or_default();
            match fields.next() {
                Some("name") => layout.name = label(fields.next()),
                Some("pack") => {
                    layout.pack_id = label(fields.next());
                    layout.pack_name = label(fields.next());
                }
                Some("source") => {
                    layout.source_kind = label(fields.next());
                    layout.source_preset = fields.nth(1).and_then(|address| {
                        let (bank, preset) = address.split_once(':')?;
                        Some((bank.parse().ok()?, preset.parse().ok()?))
                    });
                }
                Some("report") => {
                    layout.missing_on_import += fields
                        .find_map(|field| field.strip_prefix("miss=")?.parse().ok())
                        .unwrap_or(0usize);
                }
                Some("group") => {
                    names.push(label(fields.find_map(|field| field.strip_prefix("name="))))
                }
                _ => {}
            }
        }
        let mut names = names.into_iter();
        layout.groups = program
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
        layout.file_slots = files
            .iter()
            .map(|file| {
                file.copy
                    .or_else(|| bundle_sample_index(&file.reference).ok().flatten())
            })
            .collect();
        layout.file_references = files.iter().map(|file| file.reference.clone()).collect();
        layout.summary = program.describe();
        layout.zones = program.zone_layout(&files);
        layout.import = ImportInfo::read(text);
        layout.soundfont = relink::LinkedFont::read(text, files);
        Ok(layout)
    }

    /// The basename of the first file record, independent of platform path separators.
    pub fn first_file_name(&self) -> Option<&str> {
        let reference = self.file_references.first()?;
        let scheme = reference.find(':').filter(|&at| at >= 2);
        let cut = reference.rfind(['/', '\\']).max(scheme);
        Some(cut.map_or(reference.as_str(), |cut| &reference[cut + 1..]))
    }
}

/// Editable zone values in program order, without loading samples.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct MosaicZoneLayout {
    pub file: usize,
    pub loop_mode: u8,
    /// Loop crossfade in seconds.
    pub crossfade: f32,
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
    /// The note in the name of the file this zone was made from.
    pub named_root: Option<u8>,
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
    /// Loop crossfade in seconds.
    pub crossfade: f32,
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
        Some(self.shared(file)?.as_ref())
    }

    pub(super) fn shared(&self, file: usize) -> Option<&Arc<Audio>> {
        Some(&self.files.get(file)?.as_ref()?.audio)
    }

    /// The file that holds this decoded sample. An edit seldom moves one.
    pub(super) fn find(&self, sample: &Arc<Audio>, expected: usize) -> Option<usize> {
        let holds = |&file: &usize| {
            self.shared(file)
                .is_some_and(|other| Arc::ptr_eq(other, sample))
        };
        Some(expected)
            .filter(holds)
            .or_else(|| (0..self.files.len()).find(holds))
    }
}

#[derive(Debug, PartialEq)]
struct Reference {
    reference: String,
    index: i32,
    pre: u64,
    post: u64,
    copy: Option<usize>,
    imported: bool,
}

impl Reference {
    fn playback(mut self) -> Self {
        if let Some(slot) = self.copy {
            self.reference = format!("{MOSAIC_SAMPLE_PREFIX}{slot}");
            self.index = -1;
        }
        self
    }

    fn disk_key(&self, path: PathBuf, metadata: &std::fs::Metadata) -> MosaicSourceKey {
        MosaicSourceKey {
            canonical_path: path,
            font_sample: self.index.max(-1),
            pre_frames: if self.index >= 0 { self.pre } else { 0 },
            post_frames: if self.index >= 0 { self.post } else { 0 },
            disk_bytes: metadata.len(),
            modified: metadata.modified().ok(),
            identity: cache::Identity::disk(metadata),
        }
    }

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
            (Err(ProjectError::MissingSample(_)), None)
                if self.imported
                    || self.copy.is_some()
                    || self.reference.starts_with("samples:")
                    || (self.index >= 0 && !self.reference.starts_with(MOSAIC_SAMPLE_PREFIX)) =>
            {
                Ok(None)
            }
            (Err(ProjectError::MissingSample(_) | ProjectError::UnsafeReference(_)), None)
                if external_path(reference) =>
            {
                Ok(None)
            }
            (Err(error), None) => Err(error.into()),
        }
    }
}

fn external_path(name: &str) -> bool {
    let windows = matches!(name.as_bytes(), [drive, b':', b'\\' | b'/', ..] if drive.is_ascii_alphabetic())
        || name.starts_with(r"\\");
    (windows || name.starts_with('/'))
        && !name.contains('\0')
        && !name.split(['/', '\\']).any(|part| part == "..")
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
// A number past the range of f64 stops at its end, so that one field cannot spoil the program.
fn program_number(text: &str, default: f64) -> f64 {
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
    match exponent {
        Some(value) if !value.is_nan() => value.clamp(f64::MIN, f64::MAX),
        _ => default,
    }
}

fn number_field<'a>(mut fields: impl Iterator<Item = &'a str>, key: &str, default: f64) -> f64 {
    fields
        .find_map(|field| field.strip_prefix(key)?.strip_prefix('='))
        .map_or(default, |value| program_number(value, default))
}

fn zone_file<'a>(fields: impl Iterator<Item = &'a str>) -> Option<usize> {
    usize::try_from(number_field(fields, "f", -1.0) as i32).ok()
}

/// The lines that Nota keeps. It leaves out a file without a path and a zone whose file is not
/// in the program (MosaicProgram.cpp 71-116), so the n-th `zone` line here is the n-th zone.
pub fn mosaic_program_lines(text: &str) -> impl Iterator<Item = &str> {
    let files = text
        .lines()
        .map(|line| line.split_ascii_whitespace())
        .filter_map(|mut fields| (fields.next()? == "file").then(|| fields.next())?)
        .count();
    text.lines().filter(move |line| {
        let mut fields = line.split_ascii_whitespace();
        match fields.next() {
            Some("file") => fields.next().is_some(),
            Some("zone") => zone_file(fields).is_some_and(|file| file < files),
            _ => true,
        }
    })
}

/// Point each `file` record at its project sample, in order. A file without one could not be read:
/// leave it out with its zones and count them, as an import does. The others still play, as in Nota
/// (MosaicProgram.cpp 163-233).
pub fn mosaic_program_with_samples(text: &str, samples: &[Option<usize>]) -> String {
    use std::fmt::Write;

    let mut kept = 0;
    let files: Vec<_> = samples
        .iter()
        .map(|sample| {
            sample.map(|_| {
                kept += 1;
                kept - 1
            })
        })
        .collect();
    let text = &named::keep(text);
    let mut program = String::with_capacity(text.len());
    let mut samples = samples.iter();
    let mut missing = 0;
    for line in mosaic_program_lines(text) {
        let mut fields = line.split_ascii_whitespace();
        match fields.next() {
            Some("file") => {
                if let Some(Some(sample)) = samples.next() {
                    writeln!(program, "file {MOSAIC_SAMPLE_PREFIX}{sample}").unwrap();
                }
            }
            Some("zone") => {
                let old = zone_file(fields.clone());
                let Some(file) = old.and_then(|file| *files.get(file)?) else {
                    missing += 1;
                    continue;
                };
                if old == Some(file) {
                    writeln!(program, "{line}").unwrap();
                    continue;
                }
                program.push_str("zone");
                for field in fields {
                    if field.starts_with("f=") {
                        write!(program, " f={file}").unwrap();
                    } else {
                        write!(program, " {field}").unwrap();
                    }
                }
                program.push('\n');
            }
            _ => writeln!(program, "{line}").unwrap(),
        }
    }
    if missing > 0 {
        writeln!(program, "report miss={missing}").unwrap();
    }
    program
}

impl Program {
    /// A program that only this host refuses. It is whole, so no part of it may be dropped.
    pub(super) fn exceeds_limits(text: &str) -> bool {
        let file = |line: &&str| line.split_ascii_whitespace().next() == Some("file");
        text.len() > MAX_TEXT || mosaic_program_lines(text).filter(file).count() > MAX_FILES
    }

    pub(super) fn is_readable(text: &str) -> bool {
        Self::parse(text).is_ok()
    }

    /// Point a `file` record that cannot be read at a missing sample. Its zones stay silent and
    /// the zone numbers of the others stand, as with a file that Nota cannot open.
    pub(super) fn readable_text(text: &str) -> String {
        let mut readable = String::with_capacity(text.len());
        for line in text.lines() {
            let mut fields = line.split_ascii_whitespace();
            let damaged = fields.next() == Some("file")
                && fields.next().is_some()
                && !Self::is_readable(line);
            readable.push_str(if damaged {
                "file samples:unreadable"
            } else {
                line
            });
            readable.push('\n');
        }
        readable
    }

    fn parse(text: &str) -> Result<(Self, Vec<Reference>), InstrumentError> {
        if text.len() > MAX_TEXT {
            return Err(InstrumentError::Invalid("Mosaic program is too large"));
        }
        let mut program = Self::default();
        let mut references = Vec::new();
        let mut imported = false;
        for line in mosaic_program_lines(text) {
            let mut fields = line.split_ascii_whitespace();
            let Some(record) = fields.next() else {
                continue;
            };
            let values = |key: &str, default| number_field(fields.clone(), key, default);
            let float = |key, default| (values(key, default) as f32).clamp(f32::MIN, f32::MAX);
            let int = |key, default| values(key, default) as i32;
            let range = |lo, hi| {
                let mut range = [
                    int(lo, 0.0).clamp(0, 127) as u8,
                    int(hi, 127.0).clamp(0, 127) as u8,
                ];
                range.sort_unstable();
                range
            };
            match record {
                "source" => imported = matches!(fields.next(), Some("sf2" | "sfz")),
                "file" => {
                    if references.len() >= MAX_FILES {
                        return Err(InstrumentError::Invalid("Mosaic file count exceeds limit"));
                    }
                    let reference = fields
                        .clone()
                        .next()
                        .ok_or(InstrumentError::Invalid("Mosaic sample reference"))?;
                    let mut copies = fields
                        .clone()
                        .skip(1)
                        .filter_map(|v| v.strip_prefix("copy="));
                    let copy = if let Some(token) = copies.next() {
                        Some(
                            bundle_sample_index(token)?
                                .filter(|_| copies.next().is_none())
                                .ok_or(InstrumentError::Invalid("Mosaic copy reference"))?,
                        )
                    } else {
                        None
                    };
                    references.push(Reference {
                        reference: unescape(reference)?,
                        index: int("sf2", -1.0),
                        pre: values("pre", 0.0).max(0.0) as u64,
                        post: values("post", 0.0).max(0.0) as u64,
                        copy,
                        imported,
                    });
                }
                "group" => program.groups.push(Group {
                    gain_db: float("gain", 0.0),
                    tune: float("tune", 0.0),
                    round_robin: int("rr", 0.0).clamp(0, 2) as usize,
                    steps: int("seq", 1.0).clamp(1, 64) as usize,
                }),
                "zone" => program.zones.push(Zone {
                    file: zone_file(fields.clone())
                        .ok_or(InstrumentError::Invalid("Mosaic zone sample index"))?,
                    group: int("g", 0.0).max(0) as usize,
                    root: int("root", 60.0).clamp(0, 127),
                    keys: range("klo", "khi"),
                    velocities: range("vlo", "vhi"),
                    tune: float("tune", 0.0),
                    gain_db: float("gain", 0.0),
                    pan: float("pan", 0.0).clamp(-1.0, 1.0),
                    start: values("s", 0.0).max(0.0),
                    end: values("e", -1.0),
                    loop_mode: match int("lm", 0.0).clamp(0, 2) {
                        1 => LoopMode::Forward,
                        2 => LoopMode::PingPong,
                        _ => LoopMode::Off,
                    },
                    loop_start: values("ls", -1.0),
                    loop_end: values("le", -1.0),
                    crossfade: float("xf", 0.0).clamp(0.0, 2.0),
                    step: int("seq", 1.0).max(1) as usize,
                    random: [float("rlo", 0.0), float("rhi", 1.0)],
                    key_fade: [
                        int("xkil", -1.0),
                        int("xkih", -1.0),
                        int("xkol", -1.0),
                        int("xkoh", -1.0),
                    ],
                    velocity_fade: [
                        int("xvil", -1.0),
                        int("xvih", -1.0),
                        int("xvol", -1.0),
                        int("xvoh", -1.0),
                    ],
                    release: values("trig", 0.0) >= 0.5,
                    exclusive: int("excl", 0.0),
                    off_by: int("off", 0.0),
                    off_normal: values("om", 0.0) >= 0.5,
                    named_root: named::read(fields.clone()),
                }),
                // A newer program still loads the part that is known here (MosaicProgram.h).
                _ => {}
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
            zone.group = zone.group.min(program.groups.len() - 1);
        }
        Ok((program, references))
    }

    pub(super) fn layout(text: &str) -> Result<Vec<MosaicZoneLayout>, InstrumentError> {
        let (program, files) = Self::parse(text)?;
        Ok(program.zone_layout(&files))
    }

    fn zone_layout(self, files: &[Reference]) -> Vec<MosaicZoneLayout> {
        self.zones
            .into_iter()
            .map(|zone| MosaicZoneLayout {
                file: zone.file,
                loop_mode: zone.loop_mode as u8,
                crossfade: zone.crossfade,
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
                named_root: zone
                    .named_root
                    .or_else(|| named::note(&files[zone.file].reference)),
            })
            .collect()
    }

    pub(super) fn summary(text: &str) -> Result<String, InstrumentError> {
        let (program, _) = Self::parse(text)?;
        Ok(program.describe().to_string())
    }

    fn describe(&self) -> MosaicSummary {
        let held = self.zones.iter().filter(|zone| !zone.release);
        let roots: BTreeSet<_> = held.clone().map(|zone| zone.root).collect();
        let layers: BTreeSet<_> = held.map(|zone| zone.velocities).collect();
        MosaicSummary {
            roots: roots.len(),
            velocity_layers: layers.len(),
            release_zones: self.zones.iter().filter(|zone| zone.release).count(),
            steps: self
                .groups
                .iter()
                .map(|group| group.steps)
                .max()
                .unwrap_or(1),
        }
    }

    pub fn read(
        doc: &ProjectDocument,
        text: &str,
        sample_references: &Value,
        loading: Option<(&MosaicLoader, MosaicAddress)>,
    ) -> Result<Self, InstrumentError> {
        let (program, references) = Self::parse(text)?;
        let sources = references.into_iter().map(Reference::playback).collect();
        program.load(doc, sources, sample_references, loading)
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
        let reference = references.swap_remove(zone.file).playback();
        let source = if reference.index < 0 {
            let name = reference.name(sample_references)?;
            if name.starts_with("data:") {
                return Ok(None);
            }
            if let Some(asset) = doc.prepared_audio(Path::new(name)) {
                Some(MosaicWaveformSource::Audio(Arc::clone(asset.audio())))
            } else if let Some(path) = reference.resolve_path(doc, name, &mut BTreeMap::new())? {
                let metadata = std::fs::metadata(&path)?;
                let key = reference.disk_key(path, &metadata);
                Some(match key.cached() {
                    Some((audio, _)) => MosaicWaveformSource::Audio(audio),
                    None => MosaicWaveformSource::Wav(key.canonical_path),
                })
            } else {
                None
            }
        } else {
            let selected = Self {
                zones: vec![Zone { file: 0, ..zone }],
                ..Self::default()
            };
            let selected = selected.load(doc, vec![reference], sample_references, None)?;
            selected
                .readback
                .zone(0)
                .map(|asset| MosaicWaveformSource::Audio(Arc::clone(&asset.audio)))
        };
        Ok(source.map(|source| MosaicZoneSample {
            source,
            markers: [zone.start, zone.end, zone.loop_start, zone.loop_end],
            loop_mode: zone.loop_mode as u8,
            crossfade: zone.crossfade,
        }))
    }

    fn load(
        mut self,
        doc: &ProjectDocument,
        references: Vec<Reference>,
        sample_references: &Value,
        loading: Option<(&MosaicLoader, MosaicAddress)>,
    ) -> Result<Self, InstrumentError> {
        self.readback = load::read(doc, references, sample_references, loading)?;
        self.readback.zones = self.zones.iter().map(|zone| zone.file).collect();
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
