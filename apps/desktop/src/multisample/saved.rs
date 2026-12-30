// SPDX-License-Identifier: AGPL-3.0-only
// Copyright (c) 2026 Nota DAW Team and contributors. See AUTHORS.
// Adapted from MosaicLibrary.cs and MosaicProgram.cs at ea4778c2.

//! The presets that the Create multisample window saved. A preset names its samples by path, and
//! only the approved sample folders are read for it.

use std::collections::BTreeMap;
use std::fs;
use std::io::Read as _;
use std::path::{Component, Path, PathBuf};

use ndms_instruments::{InstrumentError, map_mosaic_files, mosaic_program_with_samples};
use ndms_mcp::SfzSamples;
use ndms_session::preset::PresetPatch;
use ndms_session::{DeviceKind, PreparedFactoryMosaicPreset};

use super::files::EXTENSION;
use crate::devices_editor::open_sample;

const MOSAIC: i32 = 17;
/// A program with the most samples, each with a long path, stays below this.
const MAX_BYTES: u64 = 16 * 1024 * 1024;
const MAX_PRESETS: usize = 4096;

/// The folders of the sample packs, the saved presets, and everything that may be read.
#[derive(Clone, Default, PartialEq)]
pub(crate) struct Sources {
    /// The folder that `samples:` stands for.
    pub(crate) samples: Option<PathBuf>,
    pub(crate) presets: Vec<PathBuf>,
    pub(crate) approved: Vec<PathBuf>,
}

pub(crate) struct Saved {
    pub(crate) name: String,
    pub(crate) folder: String,
    pub(crate) sfz: bool,
    pub(crate) patch: PresetPatch,
    path: PathBuf,
}

#[derive(serde::Deserialize)]
#[serde(rename_all = "PascalCase")]
struct Document {
    format_version: u32,
    #[serde(default)]
    display_name: String,
    r#type: String,
    builtin_kind: i32,
    #[serde(default)]
    named_params: BTreeMap<String, f32>,
    #[serde(default)]
    mosaic_program: String,
}

impl Document {
    fn read(path: &Path) -> Option<Self> {
        let file = open_sample(path).ok()?;
        let mut text = Vec::new();
        file.take(MAX_BYTES + 1).read_to_end(&mut text).ok()?;
        if text.len() as u64 > MAX_BYTES {
            return None;
        }
        let document: Self = serde_json::from_slice(&text).ok()?;
        let mosaic = document.format_version == 1
            && document.r#type == "builtin-instrument"
            && document.builtin_kind == MOSAIC
            && !document.mosaic_program.is_empty();
        mosaic.then_some(document)
    }

    fn is_sfz(&self) -> bool {
        let mut lines = self.mosaic_program.lines().map(str::split_ascii_whitespace);
        lines.any(|mut fields| fields.next() == Some("source") && fields.next() == Some("sfz"))
    }

    /// Every setting but the card size: the one of the preset, or the default.
    fn settings(&self) -> Vec<(&'static str, f32)> {
        ndms_instruments::REGISTRATIONS
            .iter()
            .find(|entry| entry.kind == MOSAIC)
            .into_iter()
            .flat_map(|entry| entry.parameters)
            .filter(|parameter| parameter.id != "view")
            .map(|parameter| {
                let named = self.named_params.get(parameter.id).copied();
                (parameter.id, named.unwrap_or(parameter.default))
            })
            .collect()
    }
}

/// The presets one folder below each root in `sources.presets`. What is no Mosaic preset is left
/// out, and links are not followed.
pub(crate) fn list(sources: &Sources, cancelled: &dyn Fn() -> bool) -> Vec<Saved> {
    let entries = |folder: &Path| {
        let entries = fs::read_dir(folder).into_iter().flatten().flatten();
        entries.filter_map(|entry| Some((entry.path(), entry.file_type().ok()?)))
    };
    let mut seen_roots = std::collections::BTreeSet::new();
    let mut roots = Vec::new();
    for candidate in &sources.presets {
        if let Ok(root) = candidate.canonicalize()
            && seen_roots.insert(root.clone())
        {
            roots.push(root);
        }
    }
    let files = roots.into_iter().flat_map(move |root| {
        entries(&root)
            .filter(|(_, kind)| kind.is_dir())
            .flat_map(move |(folder, _)| entries(&folder))
    });
    files
        .take_while(|_| !cancelled())
        .filter(|(path, kind)| {
            kind.is_file() && path.extension().is_some_and(|found| found == EXTENSION)
        })
        .filter_map(|(path, _)| {
            let document = Document::read(&path)?;
            let sfz = document.is_sfz();
            let named = &document.named_params;
            let patch = PresetPatch::factory(DeviceKind::Instrument, MOSAIC, named, true)?;
            let text = |part: Option<&std::ffi::OsStr>| Some(part?.to_string_lossy().into_owned());
            Some(Saved {
                name: match document.display_name {
                    name if name.is_empty() => text(path.file_stem())?,
                    name => name,
                },
                folder: text(path.parent()?.file_name())?,
                sfz,
                patch,
                path,
            })
        })
        .take(MAX_PRESETS)
        .collect()
}

struct Failure(String);

impl From<InstrumentError> for Failure {
    fn from(error: InstrumentError) -> Self {
        Self(error.to_string())
    }
}

impl Saved {
    /// Reads the preset again with its samples. The zones of a sample that is gone or damaged are
    /// left out.
    pub(crate) fn prepare(
        &self,
        sources: &Sources,
        cancelled: &dyn Fn() -> bool,
    ) -> Result<PreparedFactoryMosaicPreset, String> {
        let document =
            Document::read(&self.path).ok_or("This preset is gone or cannot be read.")?;
        let mut samples = SfzSamples::default();
        let mut slots = Vec::new();
        let mut known = BTreeMap::new();
        let mut next = 0..;
        map_mosaic_files(&document.mosaic_program, |file| {
            if cancelled() {
                return Err(Failure("Cancelled.".into()));
            }
            // The window makes no records of a SoundFont.
            let path = match file.font {
                None => sources.resolve(&file.reference).map_err(Failure)?,
                Some(_) => None,
            };
            let slot = match path {
                None => None,
                Some(path) => match known.get(&path) {
                    Some(slot) => *slot,
                    None => {
                        let read = match open_sample(&path) {
                            Ok(file) => samples
                                .add(file, cancelled)
                                .map_err(|error| Failure(error.into()))?,
                            Err(_) => false,
                        };
                        let slot = read.then(|| next.next()).flatten();
                        known.insert(path, slot);
                        slot
                    }
                },
            };
            slots.push(slot);
            Ok(None)
        })
        .map_err(|Failure(error)| error)?;
        if !slots.iter().any(Option::is_some) {
            return Err("None of the samples could be read.".into());
        }
        let program = mosaic_program_with_samples(&document.mosaic_program, &slots);
        PreparedFactoryMosaicPreset::from_import(program, samples.into_files(), document.settings())
            .map_err(|error| error.to_string())
    }
}

impl Sources {
    /// The file that a reference names, or `None` when it is not there. A file outside the
    /// approved folders is an error (MosaicPaths.Resolve opens it).
    fn resolve(&self, reference: &str) -> Result<Option<PathBuf>, String> {
        let path = match reference.strip_prefix("samples:") {
            Some(relative) => self
                .samples
                .as_ref()
                .ok_or("Choose a sample folder in the browser first.")?
                .join(relative.split('/').collect::<PathBuf>()),
            None => PathBuf::from(reference),
        };
        if !path.is_absolute() {
            return Ok(None);
        }
        let approved = |path: &Path| self.approved.iter().any(|root| path.starts_with(root));
        let plain = !path.components().any(|part| part == Component::ParentDir);
        let outside = || {
            let name = path.file_name().unwrap_or_default().to_string_lossy();
            format!("{name} is outside the sample folders. Add its folder in the browser first.")
        };
        if !plain || !approved(&path) {
            return Err(outside());
        }
        match path.canonicalize() {
            Err(_) => Ok(None),
            Ok(real) if approved(&real) => Ok(Some(real)),
            Ok(_) => Err(outside()),
        }
    }
}
