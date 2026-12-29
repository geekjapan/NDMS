// SPDX-License-Identifier: AGPL-3.0-only
// Copyright (c) 2026 Nota DAW Team and contributors. See AUTHORS.
// Adapted from MosaicLibrary.cs at ea4778c2.

use std::collections::{BTreeMap, BTreeSet};
use std::io;
use std::sync::Arc;

use ndms_import::ImportReader;
use ndms_instruments::mosaic_sfz;
use ndms_mcp::{
    MosaicPresetDocument, MosaicPresetPlan, MosaicPresetRow, MultisampleSource, SfzSamples,
    mosaic_escape, mosaic_pack_folders, valid_mosaic_label, valid_mosaic_sample_path,
    valid_mosaic_storage_directory,
};
use ndms_media::Audio;
use ndms_project::StagedWav;
use serde::Deserialize;

use super::directory::{Directory, FileType, SCAN_BUDGET, bytes, invalid, text};

const EXTENSION: &str = ".notapreset";
const MAX_TEXT: u64 = 4 * 1024 * 1024;
const MAX_CATALOG_BYTES: u64 = 16 * 1024 * 1024;
const MAX_SFZ: usize = 64;
const MAX_PACKS: usize = 64;
pub(super) const MAX_PRESETS: usize = 512;
const MAX_PITCH_BYTES: u64 = 256 * 1024 * 1024;
/// One WAV file cannot be longer.
const MAX_SAMPLE_BYTES: u64 = u32::MAX as u64;
const MAX_PITCH_FRAMES: usize = 2 * 1024 * 1024;

#[derive(Clone)]
pub(super) struct Entry {
    pub(super) row: MosaicPresetRow,
    pub(super) preset: MosaicPresetDocument,
}

pub(super) fn list(root: &Directory) -> io::Result<Vec<Entry>> {
    index(root).map(|(entries, _)| entries)
}

pub(super) fn index(root: &Directory) -> io::Result<(Vec<Entry>, u64)> {
    let mut entries = Vec::new();
    let mut budget = SCAN_BUDGET;
    let mut bytes = MAX_CATALOG_BYTES;
    for (folder, kind) in root.entries(&mut budget)? {
        if kind != FileType::Directory || !valid_mosaic_label(&folder) {
            continue;
        }
        let directory = root.child(&folder)?;
        for (file, kind) in directory.entries(&mut budget)? {
            if kind != FileType::RegularFile {
                continue;
            }
            let Some(stem) = file
                .strip_suffix(EXTENSION)
                .filter(|stem| valid_mosaic_label(stem))
            else {
                continue;
            };
            let Ok(input) = directory.file(&file, MAX_TEXT) else {
                continue;
            };
            let contents = text(input, MAX_TEXT.min(bytes))?;
            bytes -= contents.len() as u64;
            if let Ok(preset) = MosaicPresetDocument::read(contents.as_bytes(), stem) {
                if entries.len() == MAX_PRESETS {
                    return Err(invalid());
                }
                entries.push(Entry {
                    row: preset.row(&folder),
                    preset,
                });
            }
        }
    }
    Ok((entries, bytes))
}

/// The plan's samples in order. One that is not there or cannot be read is `None`.
pub(super) fn prepare_audio(
    root: Option<&Directory>,
    plan: &MosaicPresetPlan,
    cancelled: impl Fn() -> bool,
) -> io::Result<Vec<Option<StagedWav>>> {
    prepare_audio_with(plan, cancelled, |path, limit| {
        match root.ok_or_else(invalid)?.file(path, limit) {
            Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(None),
            file => file.map(Some),
        }
    })
}

pub(super) fn prepare_relocated_audio(
    root: &Directory,
    plan: &MosaicPresetPlan,
    cancelled: impl Fn() -> bool,
) -> io::Result<Vec<Option<StagedWav>>> {
    if plan.sample_paths.is_empty() {
        return Ok(Vec::new());
    }
    let mut budget = SCAN_BUDGET;
    let paths: BTreeSet<_> = root
        .files(&cancelled, &mut budget)?
        .into_iter()
        .filter(|path| audio(path))
        .collect();
    let mut folded = BTreeMap::new();
    for path in &paths {
        folded
            .entry(path.to_ascii_lowercase())
            .and_modify(|candidate| *candidate = None)
            .or_insert(Some(path));
    }
    let mut sources = BTreeMap::new();
    prepare_audio_with(plan, cancelled, |path, limit| {
        let mut found = std::iter::successors(Some(path), |tail| {
            tail.split_once('/').map(|(_, rest)| rest)
        })
        .find_map(|tail| {
            paths.get(tail).map(Ok).or_else(|| {
                folded
                    .get(&tail.to_ascii_lowercase())
                    .map(|candidate| candidate.ok_or_else(invalid))
            })
        })
        .transpose()?;
        if found.is_none() {
            let name = path.rsplit('/').next();
            let mut matches = paths.iter().filter(|candidate| {
                candidate
                    .rsplit('/')
                    .next()
                    .zip(name)
                    .is_some_and(|(file, name)| file.eq_ignore_ascii_case(name))
            });
            found = matches.next();
            if matches.next().is_some() {
                return Err(invalid());
            }
        }
        let Some(selected) = found else {
            return Ok(None);
        };
        let original = sources.entry(selected).or_insert_with(|| path.to_owned());
        if original != path {
            return Err(invalid());
        }
        root.file(selected, limit).map(Some)
    })
}

fn prepare_audio_with(
    plan: &MosaicPresetPlan,
    cancelled: impl Fn() -> bool,
    mut open: impl FnMut(&str, u64) -> io::Result<Option<std::fs::File>>,
) -> io::Result<Vec<Option<StagedWav>>> {
    let mut samples = SfzSamples::default();
    let mut read = Vec::with_capacity(plan.sample_paths.len());
    for path in &plan.sample_paths {
        if cancelled() || !valid_mosaic_sample_path(path) || !audio(path) {
            return Err(invalid());
        }
        read.push(match open(path, MAX_SAMPLE_BYTES)? {
            Some(input) => samples.add(input, &cancelled).map_err(|_| invalid())?,
            None => false,
        });
    }
    if !read.is_empty() && !read.contains(&true) {
        return Err(invalid());
    }
    let mut files = samples.into_files().into_iter();
    Ok(read
        .into_iter()
        .map(|read| read.then(|| files.next()).flatten())
        .collect())
}

struct NewPreset {
    folder: String,
    name: String,
    bytes: Vec<u8>,
}

pub(super) struct Scan(Vec<NewPreset>);

impl Scan {
    pub(super) fn generate(
        samples: &Directory,
        preset_root: &Directory,
        cancelled: impl Fn() -> bool,
    ) -> io::Result<Self> {
        let mut budget = SCAN_BUDGET;
        let mut text_budget = MAX_CATALOG_BYTES;
        let mut sample_budget = MAX_PITCH_FRAMES;
        let mut wav_budget = MAX_PITCH_BYTES;
        let mut generated = Vec::new();
        let mut total_bytes = 0_u64;
        for pack in installed(samples, &mut budget)? {
            let Pack {
                id,
                folder,
                version,
                ..
            } = &pack;
            if cancelled() {
                return Err(invalid());
            }
            let existing = match preset_root.child(folder) {
                Ok(dir) => dir
                    .entries(&mut budget)?
                    .into_iter()
                    .map(|(name, _)| name.to_lowercase())
                    .collect(),
                Err(error) if error.kind() == io::ErrorKind::NotFound => BTreeSet::new(),
                Err(error) => return Err(error),
            };
            if let Some(version) = version.as_deref()
                && preset_root
                    .child(folder)
                    .ok()
                    .and_then(|dir| dir.marker(".nota-mosaic", 512).ok())
                    .is_some_and(|stamp| stamp.trim() == format!("v1 {id} {version}"))
            {
                continue;
            }
            let instruments = pack.instruments(
                &mut budget,
                &mut text_budget,
                &mut sample_budget,
                &mut wav_budget,
                &cancelled,
            )?;
            let mut names = existing;
            for preset in instruments {
                let name = format!("{}{EXTENSION}", preset.display_name);
                if !names.insert(name.to_lowercase()) {
                    continue;
                }
                if generated.len() == MAX_PRESETS {
                    return Err(invalid());
                }
                let bytes = serde_json::to_vec_pretty(&preset).map_err(|_| invalid())?;
                total_bytes += bytes.len() as u64;
                if bytes.len() as u64 > MAX_TEXT || total_bytes > MAX_CATALOG_BYTES {
                    return Err(invalid());
                }
                generated.push(NewPreset {
                    folder: folder.clone(),
                    name,
                    bytes,
                });
            }
        }
        Ok(Self(generated))
    }

    pub(super) fn commit(self, root: &Directory) -> io::Result<u32> {
        let mut count = 0;
        for preset in self.0 {
            let target = root.ensure_child(&preset.folder)?;
            count += u32::from(target.put_new(&preset.name, &preset.bytes)?);
        }
        Ok(count)
    }
}

struct Pack {
    id: String,
    folder: String,
    prefix: String,
    version: Option<String>,
    root: Directory,
}

/// Whether Windows can store a folder under this name. A pack name such as "Vol. 1." cannot, and
/// its ID names the folder instead.
fn windows_folder_name(name: &str) -> bool {
    let base = name.split('.').next().unwrap_or_default().trim_end();
    let device = ["con", "prn", "aux", "nul", "conin$", "conout$"]
        .iter()
        .any(|device| base.eq_ignore_ascii_case(device))
        || base.len() == 4
            && base.is_char_boundary(3)
            && ["com", "lpt"]
                .iter()
                .any(|port| base[..3].eq_ignore_ascii_case(port))
            && base.as_bytes()[3].is_ascii_digit();
    !device && !name.ends_with(['.', ' ']) && !name.contains(['<', '>', ':', '"', '|', '?', '*'])
}

impl Pack {
    /// Its SFZ programs, or else what its file names map to.
    fn instruments(
        &self,
        budget: &mut usize,
        text_budget: &mut u64,
        sample_budget: &mut usize,
        wav_budget: &mut u64,
        cancelled: &impl Fn() -> bool,
    ) -> io::Result<Vec<MosaicPresetDocument>> {
        let Self {
            id,
            folder,
            prefix,
            root,
            ..
        } = self;
        let paths = root.files(cancelled, budget)?;
        let programs = sfz_presets(root, &paths, id, folder, prefix, text_budget, cancelled)?;
        if !programs.is_empty() {
            return Ok(programs);
        }
        let sources = pitch_inputs(root, &paths, sample_budget, wav_budget, cancelled)?;
        mosaic_pack_folders(folder, id, prefix, &sources).map_err(|_| invalid())
    }
}

/// The instruments of every installed pack. A pack that cannot be read is left out.
pub(super) fn instruments(
    samples: &Directory,
    cancelled: impl Fn() -> bool,
) -> io::Result<Vec<Entry>> {
    let mut entries = Vec::new();
    let mut text_budget = MAX_CATALOG_BYTES;
    let mut bytes = MAX_CATALOG_BYTES;
    for pack in installed(samples, &mut { SCAN_BUDGET })? {
        let instruments = pack.instruments(
            &mut { SCAN_BUDGET },
            &mut text_budget,
            &mut { MAX_PITCH_FRAMES },
            &mut { MAX_PITCH_BYTES },
            &cancelled,
        );
        if cancelled() {
            return Err(invalid());
        }
        let mut names = BTreeSet::new();
        for mut preset in instruments.unwrap_or_default() {
            // MosaicLibrary.cs:294 writes a mapped name in words. The MCP scan keeps the file's.
            if preset.display_name != pack.folder {
                preset.display_name = pretty(&preset.display_name);
            }
            if !names.insert(preset.display_name.to_lowercase()) {
                continue;
            }
            let size = serde_json::to_vec(&preset).map_err(|_| invalid())?.len() as u64;
            let Some(left) = bytes
                .checked_sub(size)
                .filter(|_| entries.len() < MAX_PRESETS)
            else {
                return Ok(entries);
            };
            bytes = left;
            entries.push(Entry {
                row: preset.row(&pack.folder),
                preset,
            });
        }
    }
    Ok(entries)
}

fn installed(samples: &Directory, budget: &mut usize) -> io::Result<Vec<Pack>> {
    let mut packs = Vec::new();
    let mut seen = BTreeSet::new();
    let mut folders = BTreeSet::new();
    match samples.child("Downloaded") {
        Ok(downloaded) => {
            for (folder, kind) in downloaded.entries(budget)? {
                if kind != FileType::Directory || !valid_mosaic_label(&folder) {
                    continue;
                }
                let root = downloaded.child(&folder)?;
                let Ok(marker) = root.marker(".nota-pack", 256) else {
                    continue;
                };
                let id = marker.trim().to_owned();
                if !pack_id(&id) || !seen.insert(id.clone()) || packs.len() >= MAX_PACKS {
                    return Err(invalid());
                }
                folders.insert(folder.to_lowercase());
                packs.push(Pack {
                    id,
                    prefix: format!("Downloaded/{folder}"),
                    root,
                    folder,
                    version: None,
                });
            }
        }
        Err(error) if error.kind() == io::ErrorKind::NotFound => {}
        Err(error) => return Err(error),
    }
    let receipt = match samples.file("installed.json", MAX_TEXT) {
        Ok(receipt) => receipt,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(packs),
        Err(error) => return Err(error),
    };
    #[derive(Deserialize)]
    struct Catalog {
        installed: Vec<CatalogItem>,
    }
    #[derive(Deserialize)]
    struct CatalogItem {
        key: ndms_catalog::Key,
        name: String,
        version: String,
        directory: String,
    }
    let contents = text(receipt, MAX_TEXT)?;
    let catalog: Catalog = serde_json::from_str(&contents).map_err(|_| invalid())?;
    if catalog.installed.len() > 256 {
        return Err(invalid());
    }
    for item in catalog
        .installed
        .into_iter()
        .filter(|item| item.key.kind == ndms_catalog::Kind::SamplePack)
    {
        let id = item.key.id;
        if !pack_id(&id)
            || !valid_mosaic_storage_directory(&item.directory)
            || !valid_mosaic_label(&item.version)
            || !seen.insert(id.clone())
            || packs.len() >= MAX_PACKS
        {
            return Err(invalid());
        }
        let root = samples.child(&item.directory)?;
        let folder = if valid_mosaic_label(&item.name)
            && (!cfg!(windows) || windows_folder_name(&item.name))
            && folders.insert(item.name.to_lowercase())
        {
            item.name
        } else if folders.insert(id.to_lowercase()) {
            id.clone()
        } else {
            return Err(invalid());
        };
        packs.push(Pack {
            id,
            folder,
            prefix: item.directory,
            root,
            version: Some(item.version),
        });
    }
    Ok(packs)
}

fn sfz_presets(
    pack: &Directory,
    paths: &[String],
    id: &str,
    folder: &str,
    prefix: &str,
    text_budget: &mut u64,
    cancelled: &impl Fn() -> bool,
) -> io::Result<Vec<MosaicPresetDocument>> {
    let mut text_files = BTreeMap::new();
    let audio_files: BTreeSet<_> = paths
        .iter()
        .filter(|path| audio(path))
        .map(String::as_str)
        .collect();
    for path in paths.iter().filter(|path| has_extension(path, "sfz")) {
        if text_files.len() == MAX_SFZ || cancelled() {
            return Err(invalid());
        }
        let limit = MAX_TEXT.min(*text_budget);
        let contents = bytes(pack.file(path, limit)?, limit)?;
        *text_budget -= contents.len() as u64;
        text_files.insert(path.as_str(), mosaic_sfz::sfz_text(&contents));
    }
    let mut included = BTreeSet::new();
    let mut top = Vec::new();
    for (&entry, body) in &text_files {
        if cancelled() {
            return Err(invalid());
        }
        let parsed = mosaic_sfz::convert_sfz(
            entry,
            body,
            &BTreeMap::new(),
            |path| {
                let key = match_path(path, text_files.keys().copied())?;
                included.insert(key);
                text_files.get(key).cloned()
            },
            |path| match_path(path, audio_files.iter().copied()).map(str::to_owned),
        );
        if let Ok(parsed) = parsed
            && !parsed.sample_paths.is_empty()
        {
            top.push((entry, parsed));
        }
    }
    top.retain(|(entry, _)| !included.contains(entry));
    let count = top.len();
    top.into_iter()
        .map(|(entry, parsed)| {
            let stem = entry
                .rsplit('/')
                .next()
                .unwrap()
                .rsplit_once('.')
                .unwrap()
                .0;
            let display_name = if count == 1
                || stem.eq_ignore_ascii_case("main")
                || stem.eq_ignore_ascii_case(folder)
            {
                folder.to_owned()
            } else {
                pretty(stem)
            };
            let sample_paths: Vec<_> = parsed
                .sample_paths
                .iter()
                .map(|path| format!("{prefix}/{path}"))
                .collect();
            let program = parsed.program.replacen(
                "source sfz\n",
                &format!(
                    "source sfz samples:{}\npack {} {}\n",
                    mosaic_escape(&format!("{prefix}/{entry}")),
                    mosaic_escape(id),
                    mosaic_escape(folder)
                ),
                1,
            );
            MosaicPresetDocument::from_program(
                &display_name,
                &program,
                &sample_paths,
                &parsed.parameter_overrides,
            )
            .map_err(|_| invalid())
        })
        .collect()
}

fn pitch_inputs(
    pack: &Directory,
    paths: &[String],
    sample_budget: &mut usize,
    wav_budget: &mut u64,
    cancelled: &impl Fn() -> bool,
) -> io::Result<Vec<MultisampleSource>> {
    let mut sources = Vec::new();
    for path in paths.iter().filter(|path| audio(path)) {
        if sources.len() >= 1024 || cancelled() {
            return Err(invalid());
        }
        let input = pack.file(path, *wav_budget)?;
        let size = input.metadata()?.len();
        *wav_budget = wav_budget.checked_sub(size).ok_or_else(invalid)?;
        let Ok(mut reader) = ImportReader::open_file(input) else {
            continue;
        };
        let source = reader.metadata();
        if !(8000..=192_000).contains(&source.sample_rate) {
            continue;
        }
        let wanted = (source.sample_rate as usize * 3 / 2).min(*sample_budget);
        let Ok(frames) = reader.read(wanted) else {
            continue;
        };
        *sample_budget -= frames.len();
        let audio = Audio {
            sample_rate: source.sample_rate,
            frames,
        };
        if audio.validate().is_err() {
            continue;
        }
        sources.push(MultisampleSource {
            reference: path.clone(),
            name: path.rsplit('/').next().unwrap().into(),
            audio: Arc::new(audio),
            channels: source.channels,
        });
    }
    Ok(sources)
}

fn match_path<'a>(path: &str, paths: impl Iterator<Item = &'a str>) -> Option<&'a str> {
    let mut folded = None;
    let mut ambiguous = false;
    for candidate in paths {
        if candidate == path {
            return Some(candidate);
        }
        if path.eq_ignore_ascii_case(candidate) && folded.replace(candidate).is_some() {
            ambiguous = true;
        }
    }
    (!ambiguous).then_some(folded).flatten()
}

fn pack_id(value: &str) -> bool {
    !value.is_empty()
        && value.len() <= 120
        && value
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'.' | b'-' | b'_'))
        && !value.starts_with('.')
}

fn has_extension(path: &str, ext: &str) -> bool {
    path.rsplit_once('.')
        .is_some_and(|(_, suffix)| suffix.eq_ignore_ascii_case(ext))
}

/// The formats that Nota decodes.
fn audio(path: &str) -> bool {
    ["wav", "flac", "mp3"]
        .iter()
        .any(|kind| has_extension(path, kind))
}

fn pretty(stem: &str) -> String {
    stem.split(['_', ' '])
        .filter(|word| !word.is_empty())
        .map(|word| {
            let mut chars = word.chars();
            let head: String = chars.next().unwrap().to_uppercase().collect();
            format!("{head}{}", chars.as_str())
        })
        .collect::<Vec<_>>()
        .join(" ")
}

#[cfg(test)]
mod tests {
    use std::fs;
    #[cfg(unix)]
    use std::os::unix::fs::symlink;
    use std::path::Path;

    use super::*;

    fn fixture() -> (tempfile::TempDir, std::path::PathBuf) {
        let temp = tempfile::tempdir().unwrap();
        let path = temp.path().canonicalize().unwrap();
        (temp, path)
    }

    fn level(sample: &Option<StagedWav>) -> f32 {
        Audio::read(sample.as_ref().unwrap().path()).unwrap().frames[0][0]
    }

    fn wave(path: &Path) {
        Audio {
            sample_rate: 48_000,
            frames: vec![[0.3; 2]; 2048],
        }
        .write_wav_with_channels(path, 1)
        .unwrap();
    }

    #[test]
    fn names_that_windows_cannot_store_do_not_name_a_folder() {
        for name in [
            "Keys",
            "Vol. 1",
            "Console",
            "Comet",
            "COM",
            "冬の弦",
            "Lpté",
        ] {
            assert!(windows_folder_name(name), "{name}");
        }
        for name in [
            "Who?", "Vol. 1.", "Pads ", "A|B", "\"Q\"", "con", "Aux.v2", "COM1", "lpt9.x",
        ] {
            assert!(!windows_folder_name(name), "{name}");
        }
    }

    #[test]
    fn mosaic_packs_scan_real_local_sfz_presets_without_following_links() {
        let (_temp, root) = fixture();
        let pack = root.join("Samples/Downloaded/Synthetic Pack");
        let target = root.join("Mosaic Packs");
        fs::create_dir_all(pack.join("Audio")).unwrap();
        fs::create_dir_all(&target).unwrap();
        fs::write(pack.join(".nota-pack"), "synthetic-pack").unwrap();
        fs::write(pack.join("main.sfz"), "#include \"fragment.sfz\"").unwrap();
        fs::write(
            pack.join("fragment.sfz"),
            "<region> sample=Audio/Key.wav key=60\n",
        )
        .unwrap();
        wave(&pack.join("Audio/Key.wav"));
        wave(&root.join("ungranted.wav"));
        #[cfg(unix)]
        symlink(root.join("ungranted.wav"), pack.join("Audio/link.wav")).unwrap();
        #[cfg(unix)]
        symlink(&root, root.join("Samples/Downloaded/Other")).unwrap();
        fs::write(
            pack.join("Bad.sfz"),
            "<region> sample=Audio/link.wav key=61\n",
        )
        .unwrap();

        let samples = Directory::open(&root.join("Samples")).unwrap();
        let presets = Directory::open(&target).unwrap();
        let scan = Scan::generate(&samples, &presets, || false).unwrap();
        assert_eq!(scan.commit(&presets).unwrap(), 1);
        let rows = list(&presets).unwrap();
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0].row.kind, ndms_mcp::MosaicPresetKind::Sfz);
        assert_eq!(rows[0].row.name, "Synthetic Pack");
        let saved = target.join("Synthetic Pack/Synthetic Pack.notapreset");
        let canonical = fs::read_to_string(&saved).unwrap();
        assert!(canonical.contains("samples:Downloaded/Synthetic%20Pack/Audio/Key.wav"));
        assert!(!canonical.contains(&*root.to_string_lossy()));
        let plan = rows[0].preset.plan().unwrap();
        let audio = prepare_audio(Some(&samples), &plan, || false).unwrap();
        assert_eq!(audio.len(), 1);
        assert_eq!(audio[0].as_ref().unwrap().frames(), 2048);
        assert_eq!(
            Scan::generate(&samples, &presets, || false)
                .unwrap()
                .commit(&presets)
                .unwrap(),
            0
        );
        assert_eq!(fs::read_to_string(&saved).unwrap(), canonical);
        assert!(Scan::generate(&samples, &presets, || true).is_err());

        fs::remove_file(pack.join("Audio/Key.wav")).unwrap();
        #[cfg(unix)]
        symlink(root.join("ungranted.wav"), pack.join("Audio/Key.wav")).unwrap();
        assert!(prepare_audio(Some(&samples), &plan, || false).is_err());
        assert!(Directory::open(&root.join("Samples/Downloaded/Other")).is_err());
    }

    #[test]
    fn mosaic_packs_play_flac_and_count_the_samples_that_cannot_be_read() {
        let (_temp, root) = fixture();
        let pack = root.join("Samples/Downloaded/Mixed Pack");
        let target = root.join("Mosaic Packs");
        fs::create_dir_all(&pack).unwrap();
        fs::create_dir_all(&target).unwrap();
        fs::write(pack.join(".nota-pack"), "mixed-pack").unwrap();
        fs::write(
            pack.join("main.sfz"),
            "<region> sample=lost.wav key=59\n<region> sample=a.flac key=60\n\
             <region> sample=broken.wav key=61\n<region> sample=key.wav key=62\n",
        )
        .unwrap();
        let flac = include_bytes!("../../../../../crates/import/tests/fixtures/impulses.flac");
        fs::write(pack.join("a.flac"), flac).unwrap();
        for name in ["lost.wav", "broken.wav", "key.wav"] {
            wave(&pack.join(name));
        }
        let samples = Directory::open(&root.join("Samples")).unwrap();
        let presets = Directory::open(&target).unwrap();
        let scan = Scan::generate(&samples, &presets, || false).unwrap();
        assert_eq!(scan.commit(&presets).unwrap(), 1);
        let preset = &list(&presets).unwrap()[0].preset;
        assert_eq!(preset.plan().unwrap().sample_paths.len(), 4);

        fs::remove_file(pack.join("lost.wav")).unwrap();
        fs::write(pack.join("broken.wav"), "not audio").unwrap();
        let picked = Directory::open(&pack).unwrap();
        for relocated in [false, true] {
            let plan = preset.plan().unwrap();
            let read = if relocated {
                prepare_relocated_audio(&picked, &plan, || false)
            } else {
                prepare_audio(Some(&samples), &plan, || false)
            };
            let (plan, files) = plan.with_readable(read.unwrap());
            assert_eq!(
                files.iter().map(StagedWav::frames).collect::<Vec<_>>(),
                [5000, 2048]
            );
            let layout =
                ndms_instruments::MosaicLayout::read(plan.program.as_deref().unwrap()).unwrap();
            assert_eq!(layout.missing_on_import, 2);
            assert_eq!(layout.file_slots, [Some(0), Some(1)]);
            let zones: Vec<_> = layout.zones.iter().map(|z| (z.file, z.root)).collect();
            assert_eq!(zones, [(0, 60), (1, 62)]);
            let mut session = ndms_session::ProjectSession::new(Default::default());
            let (preview, track) = session
                .prepare_mosaic_preset(session.stamp(), None, None, "Mixed")
                .unwrap()
                .unwrap()
                .prepare(plan.program.as_deref(), files, &[])
                .unwrap();
            session.commit_preview(preview).unwrap();
            assert_eq!(session.mosaic_layout(track).unwrap().zones.len(), 2);
        }
    }

    #[test]
    fn mosaic_packs_scan_native_catalog_with_filename_mapping_and_leave_existing_preset() {
        let (_temp, root) = fixture();
        let native = root.join("Catalog");
        let pack = native.join(".package-abc123DEF456");
        let target = root.join("Mosaic Packs");
        fs::create_dir_all(&pack).unwrap();
        fs::create_dir(&target).unwrap();
        wave(&pack.join("guitar_c4.wav"));
        wave(&pack.join("guitar_g4.wav"));
        wave(&pack.join("single_d4.wav"));
        fs::write(native.join("installed.json"), br#"{"installed":[
            {"key":{"kind":"sample_pack","id":"acoustic"},"name":"Fixture","version":"1.0.0","directory":".package-abc123DEF456"},
            {"key":{"kind":"plugin","id":"outside"},"name":"Outside","version":"1.0.0","directory":"../../outside"}
        ]}"#).unwrap();
        let samples = Directory::open(&native).unwrap();
        let presets = Directory::open(&target).unwrap();
        assert_eq!(
            Scan::generate(&samples, &presets, || false)
                .unwrap()
                .commit(&presets)
                .unwrap(),
            1
        );
        let rows = list(&presets).unwrap();
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0].row.kind, ndms_mcp::MosaicPresetKind::Pack);
        let plan = rows[0].preset.plan().unwrap();
        assert_eq!(plan.sample_paths.len(), 2);
        assert!(
            plan.sample_paths
                .iter()
                .all(|path| path.starts_with(".package-abc123DEF456/guitar_"))
        );
        assert_eq!(
            prepare_audio(Some(&samples), &plan, || false)
                .unwrap()
                .len(),
            2
        );
        fs::write(
            target.join("Fixture/Fixture.notapreset"),
            b"owner's later edit",
        )
        .unwrap();
        assert_eq!(
            Scan::generate(&samples, &presets, || false)
                .unwrap()
                .commit(&presets)
                .unwrap(),
            0
        );
        assert_eq!(
            fs::read(target.join("Fixture/Fixture.notapreset")).unwrap(),
            b"owner's later edit"
        );
    }

    #[test]
    fn mosaic_packs_load_saved_preset_from_owner_selected_replacement_folder() {
        let (_temp, root) = fixture();
        let native = root.join("Catalog");
        let old = native.join(".package-abc123DEF456");
        let new = native.join(".package-ghi567JKL890");
        let target = root.join("Mosaic Packs");
        fs::create_dir_all(old.join("Audio")).unwrap();
        fs::create_dir(&target).unwrap();
        fs::write(
            old.join("main.sfz"),
            "<region> sample=Audio/Key.wav key=60\n",
        )
        .unwrap();
        wave(&old.join("Audio/Key.wav"));
        let receipt = |directory| {
            fs::write(
                native.join("installed.json"),
                serde_json::to_vec(&serde_json::json!({"installed": [{
                    "key": {"kind": "sample_pack", "id": "acoustic"},
                    "name": "Fixture", "version": "1.0.0", "directory": directory,
                }]}))
                .unwrap(),
            )
            .unwrap()
        };
        receipt(".package-abc123DEF456");

        let samples = Directory::open(&native).unwrap();
        let presets = Directory::open(&target).unwrap();
        assert_eq!(
            Scan::generate(&samples, &presets, || false)
                .unwrap()
                .commit(&presets)
                .unwrap(),
            1
        );
        let saved = target.join("Fixture/Fixture.notapreset");
        let original = fs::read(&saved).unwrap();
        let plan = list(&presets).unwrap()[0].preset.plan().unwrap();
        assert!(
            (level(&prepare_audio(Some(&samples), &plan, || false).unwrap()[0]) - 0.3).abs()
                < 0.001
        );

        fs::rename(old, &new).unwrap();
        receipt(".package-ghi567JKL890");
        fs::remove_file(new.join("Audio/Key.wav")).unwrap();
        Audio {
            sample_rate: 48_000,
            frames: vec![[0.75; 2]; 2048],
        }
        .write_wav_with_channels(&new.join("Audio/Key.wav"), 1)
        .unwrap();
        wave(&new.join("Key.wav"));
        assert!(prepare_audio(Some(&samples), &plan, || false).is_err());
        let picked = Directory::open(&new).unwrap();
        let relocated = prepare_relocated_audio(&picked, &plan, || false).unwrap();
        assert!((level(&relocated[0]) - 0.75).abs() < 0.001);
        assert_eq!(fs::read(&saved).unwrap(), original);
        assert!(prepare_audio(Some(&samples), &plan, || false).is_err());

        fs::rename(new.join("Audio/Key.wav"), new.join("Audio/temporary.wav")).unwrap();
        fs::rename(new.join("Audio/temporary.wav"), new.join("Audio/KEY.WAV")).unwrap();
        let relocated = prepare_relocated_audio(&picked, &plan, || false).unwrap();
        assert!((level(&relocated[0]) - 0.75).abs() < 0.001);

        fs::create_dir(new.join("Other")).unwrap();
        fs::create_dir(new.join("Sibling")).unwrap();
        fs::remove_file(new.join("Key.wav")).unwrap();
        fs::rename(new.join("Audio/KEY.WAV"), new.join("Other/KEY.WAV")).unwrap();
        let relocated = prepare_relocated_audio(&picked, &plan, || false).unwrap();
        assert!((level(&relocated[0]) - 0.75).abs() < 0.001);

        wave(&new.join("Sibling/key.wav"));
        assert!(prepare_relocated_audio(&picked, &plan, || false).is_err());
        fs::remove_file(new.join("Sibling/key.wav")).unwrap();
        fs::remove_file(new.join("Other/KEY.WAV")).unwrap();
        wave(&root.join("Key.wav"));
        #[cfg(unix)]
        symlink(root.join("Key.wav"), new.join("Audio/Key.wav")).unwrap();
        #[cfg(unix)]
        symlink(&root, new.join("Linked")).unwrap();
        assert!(prepare_relocated_audio(&picked, &plan, || false).is_err());

        fs::remove_file(new.join("Audio/Key.wav")).unwrap();
        wave(&new.join("Audio/Key.wav"));
        assert!(prepare_relocated_audio(&picked, &plan, || true).is_err());
        let mut traversal = list(&presets).unwrap()[0].preset.plan().unwrap();
        traversal.sample_paths[0] = "../Audio/Key.wav".into();
        assert!(prepare_relocated_audio(&picked, &traversal, || false).is_err());
        let mut ambiguous = list(&presets).unwrap()[0].preset.plan().unwrap();
        ambiguous.sample_paths.push("Elsewhere/Key.wav".into());
        assert!(prepare_relocated_audio(&picked, &ambiguous, || false).is_err());
        assert_eq!(fs::read(&saved).unwrap(), original);
    }
}
