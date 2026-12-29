// SPDX-License-Identifier: AGPL-3.0-only
// Schema-1 fields follow Nota's RegistryIndex, SampleIndex, ThemeRegistry and SkillStore.
// Copyright (c) 2026 Nota DAW Team and contributors. See AUTHORS and LICENSE.

use std::{
    collections::{BTreeMap, BTreeSet},
    path::Path,
};

use serde::{Deserialize, Serialize};
use serde_json::Value;
use unicode_normalization::UnicodeNormalization as _;

use crate::{Cancellation, Error, Source, source};

pub(crate) const MAX_CATALOG_BYTES: u64 = 2 * 1024 * 1024;
const MAX_ENTRIES: usize = 4096;
pub(crate) const MAX_THEME_BYTES: u64 = 256 * 1024;
pub(crate) const MAX_SKILL_ZIP_BYTES: u64 = 2 * 1024 * 1024;
pub(crate) const MAX_SKILL_BYTES: u64 = 1024 * 1024;
/// The largest file that a GitHub release can hold. Public packages come only from there.
pub(crate) const MAX_PACK_BYTES: u64 = 2 * 1024 * 1024 * 1024;
/// Counts every file of an archive, installed or not. This stops decompression bombs.
pub(crate) const MAX_PACK_EXPANDED_BYTES: u64 = 4 * 1024 * 1024 * 1024;

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Deserialize, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Kind {
    Plugin,
    SamplePack,
    Theme,
    Skill,
}

impl Kind {
    pub fn label(self) -> &'static str {
        match self {
            Self::Plugin => "Plug-in",
            Self::SamplePack => "Sample pack",
            Self::Theme => "Theme",
            Self::Skill => "Skill",
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Deserialize, Serialize)]
pub struct Key {
    pub kind: Kind,
    pub id: String,
}

#[derive(Clone, Debug)]
pub struct Package {
    pub key: Key,
    pub name: String,
    pub version: String,
    pub description: String,
    pub author: String,
    pub license: String,
    pub publisher_source: String,
    pub attribution: String,
    pub tags: Vec<String>,
    pub platforms: Vec<String>,
    pub vst3_names: Vec<String>,
    pub detail: String,
    /// Registry category, using the inline declaration for themes that have one.
    pub entry_kind: String,
    pub(crate) asset: Option<Asset>,
}

impl Package {
    pub fn size(&self) -> Option<u64> {
        self.asset.as_ref().map(|asset| asset.size)
    }

    pub fn sha256(&self) -> Option<&str> {
        self.asset.as_ref().map(|asset| asset.sha256.as_str())
    }

    /// Whether installing this plug-in opens a disk image and accepts its license agreement.
    pub fn opens_disk_image(&self) -> bool {
        self.key.kind == Kind::Plugin
            && self
                .asset
                .as_ref()
                .is_some_and(crate::payload::plugin::opens_disk_image)
    }

    pub fn asset_location(&self) -> Option<&str> {
        self.asset.as_ref().map(|asset| asset.location.as_str())
    }

    /// Validate and borrow the inline theme from the loaded catalog without staging it.
    pub fn inline_theme_text(&self) -> Result<&str, Error> {
        if self.key.kind != Kind::Theme {
            return Err(Error::Unavailable);
        }
        // Nota's public themes have no installation metadata. Only inspect colors already in the index.
        let bytes = self
            .asset
            .as_ref()
            .and_then(|asset| asset.inline.as_deref())
            .ok_or(Error::Unavailable)?;
        crate::payload::check_theme(self, bytes)
    }

    pub fn unavailable_reason(&self) -> Option<&'static str> {
        self.unavailable_reason_for(false)
    }

    /// Availability for the interactive desktop catalog, including VST3 packages.
    pub fn desktop_unavailable_reason(&self) -> Option<&'static str> {
        self.unavailable_reason_for(true)
    }

    fn unavailable_reason_for(&self, desktop: bool) -> Option<&'static str> {
        if !valid_license(&self.license) {
            return Some("A supported license must be declared");
        }
        if self.author.is_empty() || self.publisher_source.is_empty() {
            return Some("Publisher and source must be declared");
        }
        let asset = match &self.asset {
            Some(asset) => asset,
            None => return Some("No payload for this platform"),
        };
        if !valid_hash(&asset.sha256) || asset.size == 0 {
            return Some("A valid SHA-256 and nonzero size are required");
        }
        if self.key.kind != Kind::Theme
            && (self.key.kind != Kind::Plugin || desktop)
            && asset.location.is_empty()
        {
            return Some("A usable asset source is required");
        }
        match self.key.kind {
            Kind::Plugin if !desktop => Some("External plug-in binaries are listed for reference"),
            Kind::Plugin if plugin_version(&self.version).is_none() => {
                Some("Unsupported plug-in version")
            }
            Kind::Plugin if self.vst3_names.is_empty() => Some("A VST3 provider must be declared"),
            Kind::Plugin if asset.size <= MAX_PACK_BYTES => {
                crate::payload::plugin::unavailable_reason(asset)
            }
            Kind::Skill if asset.size <= MAX_SKILL_ZIP_BYTES => None,
            Kind::Theme if asset.size <= MAX_THEME_BYTES => None,
            Kind::SamplePack if !crate::payload::plugin::opens_pack(asset) => {
                Some("This sample archive type is listed for reference")
            }
            Kind::SamplePack
                if asset.size <= MAX_PACK_BYTES
                    && (1..=MAX_PACK_EXPANDED_BYTES).contains(&asset.unpacked_size)
                    && (1..=crate::payload::MAX_FILES).contains(&asset.files) =>
            {
                None
            }
            _ => Some("Package exceeds its size limit or has an invalid file count"),
        }
    }

    pub fn is_newer_than(&self, version: &str, sha256: &str) -> bool {
        if self.key.kind == Kind::Plugin
            && let (Some(newer), Some(older)) =
                (plugin_version(&self.version), plugin_version(version))
        {
            return newer
                .0
                .cmp_precedence(&older.0)
                .then(newer.1.cmp(&older.1))
                .is_gt();
        }
        match (parse_version(&self.version), parse_version(version)) {
            (Some(newer), Some(older)) => {
                let precedence = newer.cmp_precedence(&older);
                precedence.is_gt()
                    || (self.key.kind == Kind::Theme
                        && precedence.is_eq()
                        && self.sha256().is_some_and(|sha| sha != sha256))
            }
            _ => false,
        }
    }
}

#[derive(Clone, Debug)]
pub(crate) struct Asset {
    pub location: String,
    pub size: u64,
    pub sha256: String,
    pub archive: String,
    pub root: Option<String>,
    pub inner: Option<String>,
    pub bundles: Vec<String>,
    pub unpacked_size: u64,
    pub files: usize,
    pub inline: Option<Vec<u8>>,
}

#[derive(Clone, Debug)]
pub struct Catalog {
    pub(crate) source: Source,
    pub(crate) sha256: String,
    packages: Vec<Package>,
    skipped: usize,
    pub(crate) saved: Option<crate::Saved>,
}

impl Catalog {
    pub fn load(source: Source, cancel: &Cancellation) -> Result<Self, Error> {
        let bytes = source.index(cancel)?;
        Self::from_bytes(source, &bytes, cancel)
    }

    pub(crate) fn from_bytes(
        source: Source,
        bytes: &[u8],
        cancel: &Cancellation,
    ) -> Result<Self, Error> {
        let index: Index = serde_json::from_slice(bytes)?;
        if index.schema != 1 {
            return Err(Error::Invalid("Unsupported catalog schema"));
        }
        let themes = match index.themes {
            Some(themes) => themes,
            None if source.registry_kind() == Some(Kind::Theme) => {
                return Err(Error::Invalid("Missing themes array in theme catalog"));
            }
            None => Vec::new(),
        };
        let count = index.plugins.len() + index.packs.len() + themes.len() + index.skills.len();
        if count > MAX_ENTRIES {
            return Err(Error::Invalid("Too many catalog entries"));
        }
        let packages = [
            (Kind::Plugin, index.plugins),
            (Kind::SamplePack, index.packs),
            (Kind::Theme, themes),
            (Kind::Skill, index.skills),
        ];
        let mut found = Vec::new();
        let mut keys = BTreeSet::new();
        for (kind, list) in packages {
            if !list.is_empty()
                && source
                    .registry_kind()
                    .is_some_and(|expected| expected != kind)
            {
                return Err(Error::Invalid("Unexpected package type in public catalog"));
            }
            for entry in list {
                cancel.check()?;
                if let Ok(package) = parse_package(&source, kind, entry)
                    && keys.insert(package.key.clone())
                {
                    found.push(package);
                }
            }
        }
        let skipped = count - found.len();
        Ok(Self {
            source,
            sha256: source::sha256(bytes),
            packages: found,
            skipped,
            saved: None,
        })
    }

    pub fn can_update(&self, package: &Package, previous: &crate::Installed) -> bool {
        if package.key != previous.key {
            return false;
        }
        // Public packs use short Git revisions, including all-digit IDs. Local numeric releases remain ordered.
        if package.key.kind == Kind::SamplePack
            && ((self.source.registry_kind() == Some(Kind::SamplePack)
                && sample_revision(&package.version))
                || (previous.catalog_source == source::index_url(Kind::SamplePack)
                    && sample_revision(&previous.version)))
        {
            return false;
        }
        package.is_newer_than(&previous.version, &previous.sha256)
    }

    pub fn desktop_unavailable_reason(&self, package: &Package) -> Option<&'static str> {
        if package.key.kind == Kind::Plugin && !self.source.is_file() {
            if self.source.registry_kind() != Some(Kind::Plugin) {
                return Some("Choose the Nota plug-in index or a local catalog for VST3 packages");
            }
            if let Some(url) = package.asset_location()
                && !url
                    .split_once("/releases/download/")
                    .is_some_and(|(repo, _)| {
                        repo.eq_ignore_ascii_case(package.publisher_source.trim_end_matches('/'))
                    })
            {
                return Some("The VST3 archive must come from the publisher's GitHub releases");
            }
        }
        package.desktop_unavailable_reason().or_else(|| {
            (self.source.registry_kind().is_some()
                && package.key.kind != Kind::Theme
                && self.source.asset(package.asset_location()?).is_err())
            .then_some("This archive is unavailable through the public catalog")
        })
    }

    pub fn source(&self) -> &Source {
        &self.source
    }

    /// Set if this is a saved copy of a public index, not a new download.
    pub fn saved(&self) -> Option<crate::Saved> {
        self.saved
    }

    pub fn packages(&self) -> &[Package] {
        &self.packages
    }

    pub fn skipped(&self) -> usize {
        self.skipped
    }

    pub fn search(&self, query: &str, kind: Option<Kind>) -> impl Iterator<Item = &Package> {
        let words: Vec<_> = folded(query)
            .split_whitespace()
            .map(str::to_owned)
            .collect();
        self.packages.iter().filter(move |package| {
            kind.is_none_or(|kind| kind == package.key.kind)
                && (words.is_empty() || {
                    let corpus = folded(&format!(
                        "{} {} {} {} {} {} {}",
                        package.name,
                        package.key.id,
                        package.description,
                        package.author,
                        package.license,
                        package.detail,
                        package.tags.join(" ")
                    ));
                    words.iter().all(|word| corpus.contains(word))
                })
        })
    }
}

fn folded(text: &str) -> String {
    text.nfkc().flat_map(char::to_lowercase).collect()
}

pub(crate) fn valid_id(id: &str) -> bool {
    !id.is_empty()
        && id.len() <= 96
        && id
            .bytes()
            .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == b'-')
        && id.bytes().any(|c| c.is_ascii_alphanumeric())
}

pub(crate) fn valid_hash(hash: &str) -> bool {
    hash.len() == 64 && hash.bytes().all(|c| c.is_ascii_hexdigit())
}

pub(crate) fn valid_license(license: &str) -> bool {
    matches!(
        license,
        "0BSD"
            | "Apache-2.0"
            | "BSD-2-Clause"
            | "BSD-3-Clause"
            | "MIT"
            | "ISC"
            | "MPL-2.0"
            | "GPL-2.0-only"
            | "GPL-2.0-or-later"
            | "GPL-3.0-only"
            | "GPL-3.0-or-later"
            | "LGPL-2.1-only"
            | "LGPL-2.1-or-later"
            | "LGPL-3.0-only"
            | "LGPL-3.0-or-later"
            | "AGPL-3.0-only"
            | "AGPL-3.0-or-later"
            | "CC0-1.0"
            | "CC-BY-3.0"
            | "CC-BY-4.0"
            | "CC-BY-SA-3.0"
            | "CC-BY-SA-4.0"
            | "CC-BY-NC-4.0"
            | "CC-BY-NC-SA-4.0"
            | "Unlicense"
            | "Zlib"
    )
}

fn sample_revision(input: &str) -> bool {
    input.len() == 7
        && input
            .bytes()
            .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
}

pub(crate) fn valid_version(kind: Kind, version: &str) -> bool {
    parse_version(version).is_some() || (kind == Kind::SamplePack && sample_revision(version))
}

pub(crate) fn plugin_version(input: &str) -> Option<(semver::Version, u64)> {
    if let Some(version) = parse_version(input) {
        return Some((version, 0));
    }
    let numeric = input.strip_prefix('v').unwrap_or(input);
    if input.len() > 64
        || !numeric
            .bytes()
            .all(|byte| byte.is_ascii_digit() || byte == b'.')
    {
        return None;
    }
    let (base, build) = numeric.rsplit_once('.')?;
    Some((semver::Version::parse(base).ok()?, build.parse().ok()?))
}

pub(crate) fn parse_version(input: &str) -> Option<semver::Version> {
    if input.len() > 64 {
        return None;
    }
    let version = input.strip_prefix('v').unwrap_or(input);
    semver::Version::parse(version).ok().or_else(|| {
        let parts: Vec<_> = version.split('.').collect();
        match parts.as_slice() {
            [major] => Some(semver::Version::new(major.parse().ok()?, 0, 0)),
            [major, minor] => Some(semver::Version::new(
                major.parse().ok()?,
                minor.parse().ok()?,
                0,
            )),
            _ => None,
        }
    })
}

fn current_platforms() -> Vec<String> {
    let cpu = match std::env::consts::ARCH {
        "aarch64" => "arm64",
        "x86_64" => "x64",
        _ => return vec![],
    };
    let os = std::env::consts::OS;
    match os {
        "macos" => vec![format!("{os}-{cpu}"), "macos-universal".into()],
        "linux" | "windows" => vec![format!("{os}-{cpu}")],
        _ => vec![],
    }
}

#[derive(Deserialize)]
struct Index {
    schema: u32,
    #[serde(default)]
    plugins: Vec<Value>,
    #[serde(default)]
    packs: Vec<Value>,
    #[serde(default, deserialize_with = "theme_array")]
    themes: Option<Vec<Value>>,
    #[serde(default)]
    skills: Vec<Value>,
}

fn theme_array<'de, D: serde::Deserializer<'de>>(input: D) -> Result<Option<Vec<Value>>, D::Error> {
    Vec::deserialize(input).map(Some)
}

#[derive(Deserialize)]
struct Entry {
    id: String,
    #[serde(default)]
    name: String,
    #[serde(default)]
    title: String,
    #[serde(default)]
    description: String,
    #[serde(default)]
    summary: String,
    #[serde(default)]
    author: String,
    #[serde(default)]
    developer: String,
    #[serde(default)]
    license: String,
    #[serde(default)]
    repo: String,
    #[serde(default)]
    source: String,
    #[serde(default)]
    attribution: String,
    #[serde(default)]
    tags: Vec<String>,
    #[serde(default)]
    provides: Vec<Provides>,
    #[serde(default)]
    kind: String,
    #[serde(default)]
    version: String,
    #[serde(default)]
    versions: Vec<Version>,
    theme: Option<Value>,
    #[serde(flatten)]
    skill_asset: Option<RawAsset>,
}

#[derive(Deserialize)]
struct Provides {
    format: String,
    name: String,
}

#[derive(Deserialize)]
struct Version {
    version: String,
    asset: Option<RawAsset>,
    #[serde(default)]
    assets: BTreeMap<String, RawAsset>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct RawAsset {
    url: String,
    size: u64,
    sha256: String,
    archive: Option<String>,
    root: Option<String>,
    inner: Option<Value>,
    bundles: Option<Value>,
    #[serde(default)]
    unpacked_size: u64,
    #[serde(default)]
    files: usize,
}

impl RawAsset {
    fn asset(self) -> Asset {
        // An empty path is refused later, so a malformed value cannot be mistaken for absence.
        let text = |value: &Value| value.as_str().unwrap_or_default().to_owned();
        let archive = self.archive.unwrap_or_else(|| {
            let lower = self.url.to_ascii_lowercase();
            if [".tar", ".tar.gz", ".tgz", ".tar.xz", ".txz", ".tar.bz2"]
                .iter()
                .any(|ext| lower.ends_with(ext))
            {
                "tar".into()
            } else {
                Path::new(&lower)
                    .extension()
                    .and_then(|ext| ext.to_str())
                    .unwrap_or("")
                    .into()
            }
        });
        Asset {
            location: cleaned_location(self.url),
            size: self.size,
            sha256: self.sha256.to_ascii_lowercase(),
            archive,
            root: self.root,
            inner: self.inner.as_ref().map(text),
            bundles: self
                .bundles
                .as_ref()
                .and_then(Value::as_array)
                .map(|bundles| bundles.iter().map(text).collect())
                .unwrap_or_default(),
            unpacked_size: self.unpacked_size,
            files: self.files,
            inline: None,
        }
    }
}

fn parse_package(source: &Source, kind: Kind, entry: Value) -> Result<Package, Error> {
    let mut entry: Entry = serde_json::from_value(entry)?;
    if !valid_id(&entry.id) {
        return Err(Error::Invalid("Invalid catalog ID"));
    }
    let entry_kind = entry
        .theme
        .as_ref()
        .filter(|_| kind == Kind::Theme)
        .and_then(|theme| theme["kind"].as_str())
        .filter(|kind| matches!(*kind, "dark" | "light"))
        .unwrap_or(&entry.kind)
        .to_owned();
    let mut platforms = Vec::new();
    let version;
    let asset = match kind {
        Kind::Plugin | Kind::SamplePack => {
            let mut latest = entry
                .versions
                .into_iter()
                .next()
                .ok_or(Error::Invalid("Missing version"))?;
            version = latest.version;
            if kind == Kind::Plugin {
                platforms.extend(latest.assets.keys().cloned());
                current_platforms()
                    .into_iter()
                    .find_map(|key| latest.assets.remove(&key))
                    .map(RawAsset::asset)
            } else {
                latest.asset.map(RawAsset::asset)
            }
        }
        Kind::Skill => {
            if !matches!(
                entry.kind.as_str(),
                "device" | "plugin" | "genre" | "workflow"
            ) {
                return Err(Error::Invalid("Unknown skill kind"));
            }
            version = entry.version;
            entry.skill_asset.map(RawAsset::asset)
        }
        Kind::Theme => {
            let data = entry
                .theme
                .filter(Value::is_object)
                .ok_or(Error::Invalid("Missing inline theme"))?;
            let bytes = serde_json::to_vec(&data)?;
            version = if entry.version.is_empty() {
                "1.0.0".into()
            } else {
                entry.version
            };
            Some(Asset {
                location: String::new(),
                size: bytes.len() as u64,
                sha256: source::sha256(&bytes),
                archive: "json".into(),
                root: None,
                inner: None,
                bundles: Vec::new(),
                unpacked_size: bytes.len() as u64,
                files: 1,
                inline: Some(bytes),
            })
        }
    };
    let reference_build = source.registry_kind() == Some(Kind::Plugin)
        && kind == Kind::Plugin
        && (1..=64).contains(&version.len())
        && version.starts_with(|c: char| c.is_ascii_digit())
        && version
            .bytes()
            .all(|b| b.is_ascii_digit() || b".-".contains(&b));
    if !reference_build && !valid_version(kind, &version) {
        return Err(Error::Invalid("Invalid catalog version"));
    }
    if entry.author.is_empty() {
        entry.author = entry.developer;
    }
    if source.registry_kind() == Some(Kind::Plugin) {
        entry.source = entry.repo;
    } else if entry.source.is_empty() {
        entry.source = if !entry.repo.is_empty() {
            entry.repo
        } else if kind == Kind::Skill {
            asset
                .as_ref()
                .map(|asset| asset.location.clone())
                .unwrap_or_default()
        } else {
            String::new()
        };
    }
    // Only the official schema-1 theme registry publishes its submissions under CC0 as a group.
    if source.registry_kind() == Some(Kind::Theme)
        && kind == Kind::Theme
        && entry.license.is_empty()
        && entry.author.is_empty()
        && entry.source.is_empty()
    {
        entry.author = "Nota theme registry".into();
        entry.source = "https://github.com/nota-daw/nota-themes-registry".into();
        entry.license = "CC0-1.0".into();
    }
    if entry.name.is_empty() {
        entry.name = entry.title;
    }
    if entry.name.trim().is_empty() || entry.name.len() > 256 {
        return Err(Error::Invalid("Missing or oversized package title"));
    }
    if [
        entry.description.as_str(),
        entry.summary.as_str(),
        entry.attribution.as_str(),
        entry.author.as_str(),
        entry.source.as_str(),
    ]
    .iter()
    .any(|field| field.len() > 4096)
        || entry.tags.len() > 40
        || entry.tags.iter().any(|tag| tag.len() > 128)
        || entry.kind.len() > 128
        || entry.license.len() > 128
        || platforms.len() > 32
        || platforms.iter().any(|platform| platform.len() > 128)
    {
        return Err(Error::Invalid("Package metadata exceeds its size limit"));
    }
    let vst3_names: Vec<_> = if kind == Kind::Plugin {
        entry
            .provides
            .into_iter()
            .filter(|item| item.format == "VST3")
            .map(|item| item.name.trim().to_owned())
            .filter(|name| {
                !name.is_empty() && name.len() <= 256 && !name.chars().any(char::is_control)
            })
            .collect()
    } else {
        Vec::new()
    };
    let detail = if kind == Kind::Plugin {
        vst3_names.join(", ")
    } else {
        entry.kind
    };
    Ok(Package {
        key: Key { kind, id: entry.id },
        name: entry.name,
        version,
        description: if entry.description.is_empty() {
            entry.summary
        } else {
            entry.description
        },
        author: entry.author.trim().to_owned(),
        license: entry.license,
        publisher_source: cleaned_location(entry.source),
        attribution: entry.attribution,
        tags: entry.tags,
        platforms,
        vst3_names,
        detail,
        entry_kind,
        asset,
    })
}

fn cleaned_location(location: String) -> String {
    if location.len() > 4096 || location.chars().any(char::is_control) {
        return String::new();
    }
    if location.contains("://") {
        let Ok(url) = url::Url::parse(&location) else {
            return String::new();
        };
        if !url.username().is_empty()
            || url.password().is_some()
            || url.query().is_some()
            || url.fragment().is_some()
        {
            return String::new();
        }
    }
    location
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn official_theme_index_requires_an_explicit_array_even_when_empty() {
        let parse =
            |source, bytes: &[u8]| Catalog::from_bytes(source, bytes, &Cancellation::default());
        let source = Source::nota(Kind::Theme);
        for bytes in [
            br#"{"schema":1}"#.as_slice(),
            br#"{"schema":1,"themes":null}"#,
            br#"{"schema":1,"themes":{}}"#,
        ] {
            assert!(parse(source.clone(), bytes).is_err());
        }
        assert!(
            parse(source, br#"{"schema":1,"themes":[]}"#)
                .unwrap()
                .packages()
                .is_empty()
        );
        assert!(parse(Source::nota(Kind::Plugin), br#"{"schema":1,"plugins":[]}"#).is_ok());
        let local = Source::loopback("http://127.0.0.1/index.json").unwrap();
        assert!(parse(local, br#"{"schema":1,"packs":[]}"#).is_ok());
    }

    #[test]
    fn registry_terms_only_fill_missing_official_inline_theme_metadata() {
        let data = br##"{"schema":1,"themes":[{"id":"sunset","name":"Sunset","kind":"dark",
            "theme":{"formatVersion":1,"id":"sunset","name":"Sunset","kind":"dark","colors":{"BgApp":"#010203"}}}]}"##;
        let parse = |source, bytes: &[u8]| {
            Catalog::from_bytes(source, bytes, &Cancellation::default()).unwrap()
        };
        let official = parse(Source::nota(Kind::Theme), data);
        let package = &official.packages()[0];
        assert_eq!(package.license, "CC0-1.0");
        assert_eq!(package.author, "Nota theme registry");
        assert!(official.desktop_unavailable_reason(package).is_none());
        let local = parse(
            Source::loopback("http://127.0.0.1/index.json").unwrap(),
            data,
        );
        assert!(
            local
                .desktop_unavailable_reason(&local.packages()[0])
                .is_some()
        );

        let mut declared: Value = serde_json::from_slice(data).unwrap();
        declared["themes"][0]["license"] = "unknown".into();
        let catalog = parse(
            Source::nota(Kind::Theme),
            &serde_json::to_vec(&declared).unwrap(),
        );
        assert!(
            catalog
                .desktop_unavailable_reason(&catalog.packages()[0])
                .is_some()
        );
    }

    #[test]
    fn public_catalog_kinds_are_fixed_and_builds_without_assets_are_for_display_only() {
        let data = br#"{"schema":1,"plugins":[{"id":"reference","name":"Reference",
            "versions":[{"version":"2.0.0.1"}]}]}"#;
        let parse = |kind| Catalog::from_bytes(Source::nota(kind), data, &Cancellation::default());
        let catalog = parse(Kind::Plugin).unwrap();
        let plugin = &catalog.packages()[0];
        assert_eq!(plugin.version, "2.0.0.1");
        assert!(catalog.desktop_unavailable_reason(plugin).is_some());
        assert!(parse(Kind::Skill).is_err());
    }
}
