// SPDX-License-Identifier: AGPL-3.0-only
// Archive policy follows Nota's SkillStore and SampleIndex.
// Copyright (c) 2026 Nota DAW Team and contributors. See AUTHORS and LICENSE.

pub(crate) mod plugin;

use std::{
    cell::Cell,
    collections::{BTreeMap, BTreeSet},
    fs::{self, File, OpenOptions},
    io::{self, Read, Seek, SeekFrom, Write},
    path::{Path, PathBuf},
    rc::Rc,
};

use serde_json::Value;
use sha2::{Digest, Sha256};
use unicode_normalization::UnicodeNormalization as _;

use crate::{
    Cancellation, Error, Kind, Package, Source,
    catalog::{Asset, MAX_PACK_EXPANDED_BYTES, MAX_SKILL_BYTES, MAX_THEME_BYTES, parse_version},
    source,
};
use plugin::Entry;

pub(crate) const MAX_FILES: usize = 65_536;
/// `ndms_plugins::StagedBinary` accepts no larger bundle for approval.
const MAX_BUNDLE_BYTES: u64 = 512 * 1024 * 1024;
const MAX_BUNDLE_ENTRIES: usize = 8192;
const MAX_ZIP_DIRECTORY_BYTES: u64 = 32 * 1024 * 1024;
pub(crate) const MAX_SKILL_FILE_BYTES: u64 = 256 * 1024;
const MAX_SKILL_FILES: usize = 128;

pub(crate) enum Primary {
    DataSha256(String),
    PluginBundles(Vec<String>, plugin::Skipped),
}

pub(crate) fn stage(
    package: &Package,
    catalog: &Source,
    dir: &Path,
    cancel: &Cancellation,
    mut progress: impl FnMut(u64),
) -> Result<(String, Option<Primary>), Error> {
    cancel.check()?;
    let asset = package.asset.as_ref().ok_or(Error::Unavailable)?;
    if let Some(bytes) = &asset.inline {
        check_theme(package, bytes)?;
        write(dir, Path::new("theme.json"), bytes)?;
        return Ok((
            catalog.description(),
            Some(Primary::DataSha256(asset.sha256.clone())),
        ));
    }

    if asset.location.is_empty() {
        return Err(Error::Invalid("Package has no usable asset source"));
    }
    let source = catalog.asset(&asset.location)?;
    let mut archive = tempfile::tempfile_in(dir)?;
    let mut sha = Sha256::new();
    let size = source::copy(
        &mut *source.reader(cancel)?,
        &mut archive,
        asset.size,
        cancel,
        &mut progress,
    )?;
    if size != asset.size {
        return Err(Error::Invalid("Asset size does not match the catalog"));
    }
    archive.seek(SeekFrom::Start(0))?;
    source::copy(&mut archive, &mut sha, asset.size, cancel, |_| {})?;
    if format!("{:x}", sha.finalize()) != asset.sha256 {
        return Err(Error::Invalid("Asset SHA-256 does not match the catalog"));
    }
    archive.seek(SeekFrom::Start(0))?;
    let primary = if package.key.kind == Kind::Plugin {
        let (names, skipped) = plugin::stage(asset, archive, dir, cancel)?;
        Some(Primary::PluginBundles(names, skipped))
    } else {
        stage_files(package, archive, dir, cancel)?
    };
    Ok((source.description(), primary))
}

fn stage_files(
    package: &Package,
    file: File,
    dir: &Path,
    cancel: &Cancellation,
) -> Result<Option<Primary>, Error> {
    let is_skill = package.key.kind == Kind::Skill;
    let asset = package.asset.as_ref().ok_or(Error::Unavailable)?;
    let (max_files, max_bytes) = if is_skill {
        (MAX_SKILL_FILES, MAX_SKILL_BYTES)
    } else {
        (MAX_FILES, MAX_PACK_EXPANDED_BYTES)
    };
    let root = if is_skill {
        None
    } else {
        asset.root.as_deref().map(safe_path).transpose()?
    };
    let mut files = Files {
        package,
        dir,
        cancel,
        root,
        max_files,
        max_bytes,
        names: BTreeSet::new(),
        bytes: 0,
        audio_count: 0,
        installed_bytes: 0,
        skill_sha256: None,
    };
    if !is_skill && asset.archive == "tar" {
        plugin::each_in_tar(file, cancel, |name, entry, data| {
            files.add(name, entry, data)
        })?;
    } else {
        let mut zip = open_zip(file)?;
        if zip.len() > max_files {
            return Err(TOO_MANY_ENTRIES);
        }
        for index in 0..zip.len() {
            cancel.check()?;
            let mut item = zip.by_index(index)?;
            let mut name = std::str::from_utf8(item.name_raw())
                .map_err(|_| Error::Invalid("ZIP paths must use UTF-8"))?
                .to_owned();
            if !is_skill {
                // Some ZIP files made on Windows separate folders with backslashes.
                name = name.replace('\\', "/");
            }
            let entry = if item.is_symlink()
                || item
                    .unix_mode()
                    .is_some_and(|mode| !matches!(mode & 0o170000, 0 | 0o040000 | 0o100000))
            {
                Entry::Other
            } else if name.ends_with('/') {
                Entry::Directory
            } else {
                Entry::File(item.size())
            };
            files.add(&name, entry, &mut item)?;
        }
    }
    files.finish(asset)
}

const TOO_MANY_ENTRIES: Error = Error::Invalid("Archive contains too many entries");
const MISMATCH: Error =
    Error::Invalid("Sample file count or expanded size does not match the catalog");

/// The files of a sample pack or a skill. ZIP and tar archives follow the same rules.
struct Files<'a> {
    package: &'a Package,
    dir: &'a Path,
    cancel: &'a Cancellation,
    root: Option<PathBuf>,
    max_files: usize,
    max_bytes: u64,
    names: BTreeSet<String>,
    bytes: u64,
    audio_count: usize,
    installed_bytes: u64,
    skill_sha256: Option<String>,
}

impl Files<'_> {
    fn add(&mut self, name: &str, entry: Entry, data: &mut dyn Read) -> Result<(), Error> {
        let path = safe_path(name.trim_end_matches('/'))?;
        if !self.names.insert(folded_path(&path)) {
            return Err(Error::Invalid(
                "Archive has duplicate or case-colliding paths",
            ));
        }
        if self.names.len() > self.max_files {
            return Err(TOO_MANY_ENTRIES);
        }
        let size = match entry {
            Entry::File(size) => size,
            Entry::Directory => return Ok(()),
            Entry::Link(_) | Entry::Other => {
                return Err(Error::Invalid(
                    "Links and special files are forbidden in packages",
                ));
            }
        };
        self.bytes = size
            .checked_add(self.bytes)
            .filter(|bytes| *bytes <= self.max_bytes)
            .ok_or(Error::Invalid("Expanded package exceeds its size limit"))?;
        let path = match &self.root {
            Some(root) => match path.strip_prefix(root) {
                Ok(path) if !path.as_os_str().is_empty() => path,
                _ => return Ok(()),
            },
            None => &path,
        };
        let hidden = path.components().any(|part| {
            let name = part.as_os_str().to_string_lossy();
            name.starts_with('.')
                || matches!(name.as_ref(), "__MACOSX" | "Thumbs.db" | "desktop.ini")
        });
        let extension = path
            .extension()
            .and_then(|ext| ext.to_str())
            .unwrap_or("")
            .to_ascii_lowercase();
        if self.package.key.kind == Kind::Skill {
            self.add_skill_file(path, hidden, &extension, size, data)
        } else if !hidden {
            self.add_pack_file(path, &extension, size, data)
        } else {
            Ok(())
        }
    }

    fn add_skill_file(
        &mut self,
        path: &Path,
        hidden: bool,
        extension: &str,
        size: u64,
        data: &mut dyn Read,
    ) -> Result<(), Error> {
        if hidden || size > MAX_SKILL_FILE_BYTES || !matches!(extension, "md" | "txt" | "json") {
            return Err(Error::Invalid(
                "Skill contains a hidden, oversized or unsupported file",
            ));
        }
        let mut content = Vec::new();
        if source::copy(data, &mut content, size, self.cancel, |_| {})? != size {
            return Err(Error::Invalid("Extracted skill file has the wrong size"));
        }
        let text = std::str::from_utf8(&content)
            .map_err(|_| Error::Invalid("Skill files must be UTF-8 text"))?;
        if text
            .chars()
            .any(|ch| ch.is_control() && !matches!(ch, '\n' | '\r' | '\t'))
        {
            return Err(Error::Invalid("Skill contains non-text data"));
        }
        if extension == "json" {
            serde_json::from_str::<Value>(text)?;
        }
        if path == Path::new("SKILL.md") {
            check_skill(self.package, text)?;
            self.skill_sha256 = Some(source::sha256(&content));
        }
        write(self.dir, path, &content)
    }

    fn add_pack_file(
        &mut self,
        path: &Path,
        extension: &str,
        size: u64,
        data: &mut dyn Read,
    ) -> Result<(), Error> {
        let mut header = [0; 12];
        let mut head = &header[..0];
        if matches!(extension, "wav" | "flac" | "mp3") {
            data.read_exact(&mut header)?;
            if size < header.len() as u64 || !audio_header(extension, &header) {
                return Err(Error::Invalid("A sample has an invalid audio header"));
            }
            head = &header;
            self.audio_count += 1;
        } else if !is_document(path, extension) {
            return Ok(());
        }
        self.installed_bytes += size;
        // Checked before the file is written. The free space was compared with this size.
        let declared = self.package.asset.as_ref().map(|asset| asset.unpacked_size);
        if declared.is_none_or(|declared| self.installed_bytes > declared) {
            return Err(MISMATCH);
        }
        let mut output = create_file(self.dir, path)?;
        output.write_all(head)?;
        let rest = size - head.len() as u64;
        if source::copy(data, &mut output, rest, self.cancel, |_| {})? != rest {
            return Err(Error::Invalid("Extracted pack file has the wrong size"));
        }
        output.sync_all()?;
        Ok(())
    }

    fn finish(self, asset: &Asset) -> Result<Option<Primary>, Error> {
        if self.package.key.kind == Kind::Skill {
            return self
                .skill_sha256
                .map(|sha| Some(Primary::DataSha256(sha)))
                .ok_or(Error::Invalid(
                    "Skill archive must contain SKILL.md at its root",
                ));
        }
        if self.audio_count != asset.files {
            return Err(MISMATCH);
        }
        Ok(None)
    }
}

/// A file whose reads can be limited while a ZIP directory is loaded into memory.
struct Metered {
    file: File,
    left: Rc<Cell<u64>>,
}

impl Read for Metered {
    fn read(&mut self, buffer: &mut [u8]) -> io::Result<usize> {
        let count = self.file.read(buffer)?;
        self.left.set(self.left.get().saturating_sub(count as u64));
        if self.left.get() == 0 {
            return Err(io::Error::other("ZIP directory exceeds its size limit"));
        }
        Ok(count)
    }
}

impl Seek for Metered {
    fn seek(&mut self, position: SeekFrom) -> io::Result<u64> {
        self.file.seek(position)
    }
}

fn open_zip(file: File) -> Result<zip::ZipArchive<Metered>, Error> {
    let left = Rc::new(Cell::new(MAX_ZIP_DIRECTORY_BYTES));
    let zip = zip::ZipArchive::new(Metered {
        file,
        left: left.clone(),
    });
    if left.replace(u64::MAX) == 0 {
        return Err(Error::Invalid("ZIP directory exceeds its size limit"));
    }
    Ok(zip?)
}

pub(crate) fn valid_bundle_name(name: &str) -> bool {
    !name.contains('/') && safe_path(name).is_ok() && plugin_module(name).is_some()
}

/// Installed receipts keep this digest, so a bundle without links must keep its value.
pub(crate) fn bundle_sha256(root: &Path, cancel: &Cancellation) -> Result<String, Error> {
    let mut pending = Vec::new();
    let mut files = BTreeSet::new();
    let mut links = BTreeMap::new();
    if fs::symlink_metadata(root)?.is_dir() {
        pending.push(root.to_path_buf());
    } else {
        // A single-file VST3 has no paths inside it.
        files.insert(PathBuf::new());
    }
    let mut count = 0;
    while let Some(dir) = pending.pop() {
        for entry in fs::read_dir(&dir)? {
            cancel.check()?;
            let entry = entry?;
            let path = entry.path();
            let relative = path.strip_prefix(root).map_err(|_| Error::Unavailable)?;
            count += 1;
            if count > MAX_BUNDLE_ENTRIES || relative.components().count() > 12 {
                return Err(Error::Invalid("VST3 bundle exceeds the directory limits"));
            }
            let kind = entry.file_type()?;
            if kind.is_dir() {
                pending.push(path);
            } else if kind.is_file() {
                files.insert(relative.to_owned());
            } else if kind.is_symlink() {
                links.insert(relative.to_owned(), fs::read_link(&path)?);
            } else {
                return Err(Error::Invalid("Unexpected entry in VST3 bundle"));
            }
        }
    }
    let mut sha = Sha256::new();
    let mut remaining = MAX_BUNDLE_BYTES;
    for relative in files {
        let path = match relative.as_os_str().is_empty() {
            true => root.to_owned(),
            false => root.join(&relative),
        };
        let mut file = source::regular_file(&path)?;
        let name = relative.to_str().ok_or(Error::Unavailable)?;
        sha.update((name.len() as u64).to_le_bytes());
        sha.update(name.as_bytes());
        sha.update(file.metadata()?.len().to_le_bytes());
        remaining -= source::copy(&mut file, &mut sha, remaining, cancel, |_| {})?;
    }
    for (relative, target) in links {
        // No file name has this length, so a link cannot stand in for a file.
        sha.update(u64::MAX.to_le_bytes());
        for text in [&relative, &target] {
            let text = text.to_str().ok_or(Error::Unavailable)?;
            sha.update((text.len() as u64).to_le_bytes());
            sha.update(text.as_bytes());
        }
    }
    Ok(format!("{:x}", sha.finalize()))
}

pub(crate) fn plugin_module(bundle: &str) -> Option<PathBuf> {
    let stem = bundle
        .strip_suffix(".vst3")
        .filter(|stem| !stem.is_empty())?;
    let (folder, name) = match (std::env::consts::OS, std::env::consts::ARCH) {
        ("macos", "x86_64" | "aarch64") => ("MacOS", stem.to_owned()),
        ("linux", "x86_64") => ("x86_64-linux", format!("{stem}.so")),
        ("linux", "aarch64") => ("aarch64-linux", format!("{stem}.so")),
        ("windows", "x86_64") => ("x86_64-win", bundle.into()),
        ("windows", "aarch64") => ("arm64-win", bundle.into()),
        _ => return None,
    };
    Some(Path::new("Contents").join(folder).join(name))
}

fn folded_path(path: &Path) -> String {
    path.to_string_lossy()
        .nfkc()
        .flat_map(char::to_lowercase)
        .collect()
}

pub(super) fn safe_path(path: &str) -> Result<PathBuf, Error> {
    if path.len() > 384
        || path.split('/').count() > 12
        || path.split('/').any(|part| {
            let comparison: String = part.nfkc().flat_map(char::to_lowercase).collect();
            let base = comparison.split('.').next().unwrap_or("");
            matches!(comparison.as_str(), "" | "." | "..")
                || comparison.ends_with(['.', ' '])
                || comparison
                    .chars()
                    .any(|ch| ch.is_control() || "<>:\"/\\|?*".contains(ch))
                || matches!(base, "con" | "prn" | "aux" | "nul" | "conin$" | "conout$")
                || (base.starts_with("com") || base.starts_with("lpt"))
                    && base.len() == 4
                    && base.as_bytes()[3].is_ascii_digit()
        })
    {
        return Err(Error::Invalid("Archive contains an unsafe path"));
    }
    Ok(path.split('/').collect())
}

fn is_document(path: &Path, extension: &str) -> bool {
    let name = path.file_name().and_then(|name| name.to_str());
    matches!(extension, "txt" | "md" | "json" | "csv" | "nfo")
        || extension.is_empty()
            && name.is_some_and(|name| {
                ["license", "readme", "copying", "notice"]
                    .contains(&name.to_ascii_lowercase().as_str())
            })
}

fn audio_header(extension: &str, bytes: &[u8; 12]) -> bool {
    match extension {
        "wav" => matches!(&bytes[..4], b"RIFF" | b"RF64") && &bytes[8..] == b"WAVE",
        "flac" => bytes.starts_with(b"fLaC"),
        "mp3" => bytes.starts_with(b"ID3") || (bytes[0] == 0xff && bytes[1] & 0xe0 == 0xe0),
        _ => false,
    }
}

fn create_file(dir: &Path, path: &Path) -> Result<File, Error> {
    let path = dir.join(path);
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent)?;
    }
    Ok(OpenOptions::new().write(true).create_new(true).open(path)?)
}

fn write(dir: &Path, path: &Path, data: &[u8]) -> Result<(), Error> {
    let mut output = create_file(dir, path)?;
    output.write_all(data)?;
    output.sync_all()?;
    Ok(())
}

fn check_skill(package: &Package, text: &str) -> Result<(), Error> {
    let invalid = Error::Invalid("Skill front matter does not match its catalog entry");
    let mut lines = text.trim_start_matches('\u{feff}').lines();
    if lines.next().map(str::trim_end) != Some("---") {
        return Err(invalid);
    }
    let mut header = [None; 4];
    for line in lines {
        if line.trim_end() == "---" {
            let [id, kind, version, license] = header;
            if id == Some(package.key.id.as_str())
                && kind == Some(package.detail.as_str())
                && version.and_then(parse_version) == parse_version(&package.version)
                && license == Some(package.license.as_str())
            {
                return Ok(());
            }
            break;
        }
        if let Some((key, value)) = line.split_once(':')
            && let Some(index) = ["name", "kind", "version", "license"]
                .iter()
                .position(|field| *field == key)
        {
            let value = value
                .split('#')
                .next()
                .unwrap_or("")
                .trim()
                .trim_matches(['\'', '"']);
            if header[index].replace(value).is_some() {
                return Err(invalid);
            }
        }
    }
    Err(invalid)
}

pub(crate) fn check_theme<'a>(package: &Package, bytes: &'a [u8]) -> Result<&'a str, Error> {
    if bytes.len() as u64 > MAX_THEME_BYTES {
        return Err(Error::Invalid("Inline theme exceeds its size limit"));
    }
    let text =
        std::str::from_utf8(bytes).map_err(|_| Error::Invalid("Inline theme is not UTF-8"))?;
    let value: Value = serde_json::from_str(text)?;
    let colors = value["colors"].as_object();
    let okay = matches!(value["formatVersion"].as_u64(), Some(1..=3))
        && value["id"].as_str() == Some(package.key.id.as_str())
        && package.key.id != "system"
        && value["name"]
            .as_str()
            .is_some_and(|name| name == package.name && name.chars().count() <= 40)
        && matches!(value["kind"].as_str(), Some("dark" | "light"))
        && colors.is_some_and(|colors| {
            !colors.is_empty()
                && colors.values().all(|value| {
                    value.as_str().is_some_and(|hex| {
                        hex.strip_prefix('#').is_some_and(|hex| {
                            matches!(hex.len(), 6 | 8)
                                && hex.bytes().all(|byte| byte.is_ascii_hexdigit())
                        })
                    })
                })
        });
    if !okay {
        return Err(Error::Invalid("Invalid inline theme data"));
    }
    Ok(text)
}

#[cfg(unix)]
pub(crate) fn sync_dir(path: &Path) -> io::Result<()> {
    File::open(path)?.sync_all()
}

#[cfg(not(unix))]
pub(crate) fn sync_dir(_: &Path) -> io::Result<()> {
    Ok(())
}

pub(crate) fn sync_tree(path: &Path) -> io::Result<()> {
    for entry in fs::read_dir(path)? {
        let entry = entry?;
        if entry.file_type()?.is_dir() {
            sync_tree(&entry.path())?;
        }
    }
    sync_dir(path)
}
