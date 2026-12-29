// SPDX-License-Identifier: AGPL-3.0-only
// References follow Nota MosaicProgram.cs (MosaicPaths) and SoundFontRelink.cs at ea4778c2.
// Copyright (c) 2026 Nota DAW Team and contributors. See AUTHORS.

//! Finds the samples that a preset file names and turns them into self-contained WAV files.

use std::path::{Component, PathBuf};

use ndms_import::{ImportError, decode_import};
use ndms_instruments::{
    MOSAIC_SAMPLE_PREFIX, MosaicFile, MosaicFontRange, MosaicSoundFont,
    factory_mosaic::factory_mosaic_source, map_mosaic_files, mosaic_escape_field,
};
use ndms_media::Audio;

use super::*;
use crate::custom_devices::open_regular;

const PACKS: &str = "samples:";
const FACTORY: &str = "data:mosaic-sources/";
const FRAME_BYTES: usize = 8;
const HEADER_BYTES: usize = 44;
/// Stop looking for a moved SoundFont after this many folder entries.
const SEARCH_LIMIT: usize = 200_000;

pub(super) struct Samples<'a> {
    /// The Samples folder comes first. The browser's other sample folders follow.
    folders: &'a [PathBuf],
    remaining: usize,
    pub(super) files: Vec<Vec<u8>>,
    slots: BTreeMap<String, usize>,
    fonts: BTreeMap<PathBuf, Option<MosaicSoundFont>>,
    font_files: Option<BTreeMap<String, PathBuf>>,
    pub(super) missing: BTreeSet<String>,
}

pub(super) const TOO_LARGE: &str = "This preset exceeds the sample size limit.";

impl<'a> Samples<'a> {
    pub(super) fn new(folders: &'a [PathBuf]) -> Self {
        Self {
            folders,
            remaining: ndms_project::MAX_STATE_BYTES,
            files: Vec::new(),
            slots: BTreeMap::new(),
            fonts: BTreeMap::new(),
            font_files: None,
            missing: BTreeSet::new(),
        }
    }

    fn frame_limit(&self) -> usize {
        self.remaining.saturating_sub(HEADER_BYTES) / FRAME_BYTES
    }

    fn encode(&mut self, audio: &Audio, channels: u16) -> Result<Vec<u8>, String> {
        if audio.frames.len() > self.frame_limit() {
            return Err(TOO_LARGE.into());
        }
        self.remaining -= audio.frames.len() * FRAME_BYTES + HEADER_BYTES;
        let mut wav = Vec::new();
        audio
            .write_wav_to(&mut wav, channels)
            .map_err(|error| error.to_string())?;
        Ok(wav)
    }

    /// Read an audio file. A missing or unreadable file is not an error.
    fn read(&self, path: &Path) -> Result<Option<(Audio, u16)>, String> {
        let file = open_regular(path)
            .ok()
            .filter(|file| file.metadata().is_ok_and(|data| data.is_file()));
        let Some(file) = file else {
            return Ok(None);
        };
        match decode_import(file, self.frame_limit()) {
            Ok(decoded) => Ok(Some(decoded).filter(|(audio, _)| !audio.frames.is_empty())),
            Err(ImportError::TooLarge) => Err(TOO_LARGE.into()),
            Err(_) => Ok(None),
        }
    }

    fn note_missing(&mut self, reference: &str) {
        self.missing.insert(file_name(reference).to_owned());
    }

    /// A single audio file, for a Grain. The path must be absolute, as Nota writes it.
    pub(super) fn wav(&mut self, path: &str) -> Result<Option<Vec<u8>>, String> {
        let place = Some(Path::new(path)).filter(|path| path.is_absolute());
        let audio = place.map(|path| self.read(path)).transpose()?.flatten();
        let Some((audio, channels)) = audio else {
            self.note_missing(path);
            return Ok(None);
        };
        self.encode(&audio, channels).map(Some)
    }

    fn store(&mut self, key: String, audio: &Audio, channels: u16) -> Result<usize, String> {
        let wav = self.encode(audio, channels)?;
        self.files.push(wav);
        self.slots.insert(key, self.files.len() - 1);
        Ok(self.files.len() - 1)
    }

    /// Store a sample once for each path and return its place in `files`.
    pub(super) fn slot(&mut self, path: &str) -> Result<Option<usize>, String> {
        // Rack Grain samples and Mosaic samples use separate slots.
        let key = format!("grain {path}");
        if let Some(&slot) = self.slots.get(&key) {
            return Ok(Some(slot));
        }
        let Some(wav) = self.wav(path)? else {
            return Ok(None);
        };
        self.files.push(wav);
        self.slots.insert(key, self.files.len() - 1);
        Ok(Some(self.files.len() - 1))
    }

    /// Point the `file` records of a program at `files`. The program keeps the references of
    /// samples that were not found. A program that cannot be read returns `None`.
    pub(super) fn mosaic(&mut self, program: &str) -> Result<Option<String>, String> {
        enum Failure {
            Program,
            Samples(String),
        }
        impl From<ndms_instruments::InstrumentError> for Failure {
            fn from(_: ndms_instruments::InstrumentError) -> Self {
                Self::Program
            }
        }
        let mapped = map_mosaic_files(program, |file| match self.locate(file) {
            Ok(Some(slot)) => Ok(Some(format!("{MOSAIC_SAMPLE_PREFIX}{slot}"))),
            Ok(None) => Ok(Some(kept_reference(file))),
            Err(error) => Err(Failure::Samples(error)),
        });
        match mapped {
            Ok(program) => Ok(Some(program)),
            Err(Failure::Program) => Ok(None),
            Err(Failure::Samples(error)) => Err(error),
        }
    }

    fn locate(&mut self, file: &MosaicFile) -> Result<Option<usize>, String> {
        let reference = &file.reference;
        let key = format!("{reference} {:?}", file.font);
        if let Some(&slot) = self.slots.get(&key) {
            return Ok(Some(slot));
        }
        let audio = if let Some(rest) = reference.strip_prefix(FACTORY) {
            factory_sample(rest).map(|audio| (audio, 1))
        } else if let Some(range) = file.font {
            let limit = self.frame_limit();
            let path = self.font_path(reference);
            let font = path.and_then(|path| self.font(path));
            font.and_then(|font| font.sample(range, limit).ok())
                .map(|audio| (audio, 1))
        } else {
            let path = self.path(reference);
            path.map(|path| self.read(&path)).transpose()?.flatten()
        };
        let Some((audio, channels)) = audio else {
            self.note_missing(reference);
            return Ok(None);
        };
        self.store(key, &audio, channels).map(Some)
    }

    /// The file of a reference: `samples:` names a file in the Samples folder.
    fn path(&self, reference: &str) -> Option<PathBuf> {
        let Some(relative) = reference.strip_prefix(PACKS) else {
            let path = PathBuf::from(reference);
            return path.is_absolute().then_some(path);
        };
        let relative = Path::new(relative);
        relative
            .components()
            .all(|part| matches!(part, Component::Normal(_)))
            .then_some(())?;
        let mut paths = self.folders.iter().map(|folder| folder.join(relative));
        paths.find(|path| path.is_file())
    }

    fn font_path(&mut self, reference: &str) -> Option<PathBuf> {
        if let Some(path) = self.path(reference).filter(|path| path.is_file()) {
            return Some(path);
        }
        // Nota looks for a moved SoundFont by its name (SoundFontRelink.cs:21-30).
        let folders = self.folders;
        let fonts = self.font_files.get_or_insert_with(|| find_fonts(folders));
        fonts.get(&file_name(reference).to_lowercase()).cloned()
    }

    fn font(&mut self, path: PathBuf) -> Option<&mut MosaicSoundFont> {
        let font = self.fonts.entry(path).or_insert_with_key(|path| {
            let file = open_regular(path).ok()?;
            MosaicSoundFont::open(file).ok()
        });
        font.as_mut()
    }
}

pub(super) fn file_name(reference: &str) -> &str {
    let reference = reference.strip_prefix(PACKS).unwrap_or(reference);
    reference.rsplit(['/', '\\']).next().unwrap_or_default()
}

fn factory_sample(rest: &str) -> Option<Audio> {
    let (id, name) = rest.split_once('/')?;
    let program = factory_mosaic_source(id, "")?;
    let mut samples = program.samples.iter();
    Some(samples.find(|sample| sample.file_name == name)?.render())
}

/// The record of a sample that was not found. NDMS can only prepare references that name a
/// place on their own, so a relative one moves to the Samples folder.
fn kept_reference(file: &MosaicFile) -> String {
    let reference = &file.reference;
    let place = reference.strip_prefix(PACKS).or_else(|| {
        let absolute = Path::new(reference).is_absolute() || reference.starts_with("data:");
        absolute.then_some(reference)
    });
    let stable = place.is_some_and(|place| {
        !place.is_empty()
            && !place
                .split(['/', '\\'])
                .any(|part| matches!(part, "." | ".."))
    });
    let mut kept = if stable {
        mosaic_escape_field(reference)
    } else {
        let name = file_name(reference).replace(':', "-");
        let name = if matches!(name.as_str(), "" | "." | "..") {
            "sample"
        } else {
            &name
        };
        format!("{PACKS}{}", mosaic_escape_field(name))
    };
    if let Some(MosaicFontRange { sample, pre, post }) = file.font {
        kept.push_str(&format!(" sf2={sample} pre={pre} post={post}"));
    }
    kept
}

fn find_fonts(folders: &[PathBuf]) -> BTreeMap<String, PathBuf> {
    let mut found = BTreeMap::new();
    let mut left = SEARCH_LIMIT;
    let mut pending: Vec<_> = folders.iter().rev().cloned().collect();
    while let Some(folder) = pending.pop() {
        let Ok(entries) = std::fs::read_dir(&folder) else {
            continue;
        };
        let mut entries: Vec<_> = entries.flatten().take(left).collect();
        left -= entries.len();
        entries.sort_by_key(std::fs::DirEntry::file_name);
        for entry in entries {
            let Ok(kind) = entry.file_type() else {
                continue;
            };
            let path = entry.path();
            if kind.is_dir() {
                pending.push(path);
            } else if kind.is_file()
                && path
                    .extension()
                    .is_some_and(|extension| extension.eq_ignore_ascii_case("sf2"))
            {
                let name = entry.file_name().to_string_lossy().to_lowercase();
                found.entry(name).or_insert(path);
            }
        }
    }
    found
}
