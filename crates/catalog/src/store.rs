// SPDX-License-Identifier: AGPL-3.0-only

mod packs;
pub(crate) mod space;

use std::{
    borrow::Cow,
    collections::BTreeSet,
    fs::{self, File, OpenOptions, TryLockError},
    io::{self, Write},
    path::{Path, PathBuf},
    time::{SystemTime, UNIX_EPOCH},
};

use serde::{Deserialize, Serialize};

use crate::{
    Cancellation, Catalog, Error, Key, Kind, Package, Source,
    catalog::{MAX_SKILL_BYTES, parse_version, valid_hash, valid_id, valid_license, valid_version},
    payload::{self, plugin::Skipped},
    source,
};

const REGISTRY: &str = "installed.json";
const DIRECTORY_PREFIX: &str = ".package-";
const MAX_RECEIPTS: usize = 256;
const MAX_RECEIPT_BYTES: u64 = 8 * 1024 * 1024;
const MAX_SELECTION: usize = 16;
const MAX_TRANSFER_BYTES: u64 = 4 * crate::catalog::MAX_PACK_BYTES;

#[derive(Clone, Debug)]
pub struct Store {
    root: PathBuf,
    sample_folder: Option<PathBuf>,
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Installed {
    pub key: Key,
    pub name: String,
    pub version: String,
    pub license: String,
    pub author: String,
    pub attribution: String,
    pub publisher_source: String,
    pub catalog_source: String,
    pub catalog_sha256: String,
    pub asset_source: String,
    pub sha256: String,
    pub size: u64,
    pub installed_at: u64,
    directory: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    sample_path: Option<PathBuf>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    plugin_bundle: Option<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub vst3_names: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    bundle_sha256: Option<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    other_bundles: Vec<PluginBundle>,
    #[serde(default, skip_serializing_if = "Skipped::is_empty")]
    pub skipped: Skipped,
    primary_sha256: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize, Serialize)]
struct PluginBundle {
    name: String,
    sha256: String,
}

impl Installed {
    /// Informational only. Reading or modifying the folder requires separate user approval.
    pub fn sample_path(&self) -> Option<&Path> {
        self.sample_path.as_deref()
    }

    /// The VST3 bundles of this package, in catalog order.
    pub fn plugin_bundles(&self) -> impl Iterator<Item = &str> {
        self.plugin_bundle
            .as_deref()
            .into_iter()
            .chain(self.other_bundles.iter().map(|bundle| bundle.name.as_str()))
    }

    fn valid_plugin_receipt(&self) -> bool {
        let mut names = BTreeSet::new();
        let official = self.catalog_source == source::index_url(Kind::Plugin);
        let valid_digest = match &self.bundle_sha256 {
            Some(hash) => valid_hash(hash),
            None => !official && self.vst3_names.is_empty(),
        };
        valid_digest
            && self.primary_sha256.is_none()
            && self.plugin_bundle.is_some()
            && self
                .plugin_bundles()
                .all(|name| payload::valid_bundle_name(name) && names.insert(name))
            && self
                .other_bundles
                .iter()
                .all(|bundle| valid_hash(&bundle.sha256))
            && if official {
                crate::catalog::plugin_version(&self.version).is_some()
            } else {
                valid_version(Kind::Plugin, &self.version)
            }
    }
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Deserialize, Serialize)]
struct Snapshot {
    installed: Vec<Installed>,
}

#[derive(Debug)]
pub struct Plan {
    root: PathBuf,
    previous: Snapshot,
    packs: Option<Box<packs::Placement>>,
    change: Changes,
}

#[derive(Debug)]
enum Changes {
    Acquire {
        packages: Vec<Package>,
        source: Source,
        sha256: String,
    },
    Remove(Vec<Installed>),
}

impl Plan {
    /// Installed packages in the exact snapshot tied to this transaction.
    pub fn prior_installations(&self) -> &[Installed] {
        &self.previous.installed
    }

    pub fn confirmation(&self) -> &'static str {
        match self.change {
            Changes::Acquire { .. } => "INSTALL",
            Changes::Remove(_) => "REMOVE",
        }
    }

    pub fn catalog_provenance(&self) -> Option<(&Source, &str)> {
        match &self.change {
            Changes::Acquire { source, sha256, .. } => Some((source, sha256)),
            Changes::Remove(_) => None,
        }
    }

    pub fn packages(&self) -> &[Package] {
        match &self.change {
            Changes::Acquire { packages, .. } => packages,
            Changes::Remove(_) => &[],
        }
    }

    pub fn removed(&self) -> &[Installed] {
        match &self.change {
            Changes::Acquire { .. } => &[],
            Changes::Remove(installed) => installed,
        }
    }
}

#[derive(Clone, Debug, Default)]
pub struct Progress {
    pub package: String,
    pub position: usize,
    pub count: usize,
    pub received: u64,
    pub expected: u64,
}

impl Store {
    pub fn new(root: PathBuf) -> Self {
        Self {
            root,
            sample_folder: None,
        }
    }

    pub(crate) fn root(&self) -> &Path {
        &self.root
    }

    /// Only an explicitly selected, registered sample folder is a desktop install target.
    pub fn set_sample_folder(&mut self, root: Option<&Path>) -> bool {
        if self.sample_folder.as_deref() == root {
            return false;
        }
        self.sample_folder = root.map(Path::to_owned);
        true
    }

    pub fn installed(&self) -> Result<Vec<Installed>, Error> {
        let _lock = self.lock()?;
        let snapshot = self.snapshot()?;
        self.collect_unreferenced(&snapshot);
        Ok(snapshot.installed)
    }

    pub fn data_path(&self, package: &Installed) -> PathBuf {
        package
            .sample_path
            .clone()
            .unwrap_or_else(|| self.root.join(&package.directory))
    }

    /// Returns the first staged bundle for a separate interactive binary inspection.
    pub fn installed_plugin_path(&self, key: &Key) -> Result<Option<PathBuf>, Error> {
        self.plugin_path(key, None)
    }

    /// Returns one staged bundle of a package that may contain several.
    pub fn installed_plugin_bundle(&self, key: &Key, name: &str) -> Result<Option<PathBuf>, Error> {
        self.plugin_path(key, Some(name))
    }

    fn plugin_path(&self, key: &Key, name: Option<&str>) -> Result<Option<PathBuf>, Error> {
        if key.kind != Kind::Plugin {
            return Ok(None);
        }
        let _lock = self.lock()?;
        let snapshot = self.snapshot()?;
        let Some(item) = snapshot.installed.iter().find(|item| &item.key == key) else {
            return Ok(None);
        };
        let first = item.plugin_bundle.as_deref().ok_or(Error::Unavailable)?;
        let name = name.unwrap_or(first);
        let expected = if name == first {
            item.bundle_sha256.as_ref()
        } else {
            let Some(other) = item.other_bundles.iter().find(|other| other.name == name) else {
                return Ok(None);
            };
            Some(&other.sha256)
        };
        let bundle = self.data_path(item).join(name);
        // Installation accepts a single-file VST3 only where it can load.
        let single_file = expected.is_some()
            && fs::symlink_metadata(&bundle).is_ok_and(|metadata| metadata.is_file());
        let module = if single_file {
            bundle.clone()
        } else {
            bundle.join(payload::plugin_module(name).ok_or(Error::Unavailable)?)
        };
        if !module
            .ancestors()
            .skip(1)
            .take_while(|path| path.starts_with(&bundle))
            .all(|path| fs::symlink_metadata(path).is_ok_and(|metadata| metadata.is_dir()))
            || source::regular_file(&module)?.metadata()?.len() == 0
        {
            return Err(Error::Invalid("Staged VST3 bundle is missing or damaged"));
        }
        if let Some(expected) = expected
            && payload::bundle_sha256(&bundle, &Cancellation::default())? != *expected
        {
            return Err(Error::Invalid("The installed VST3 contents have changed"));
        }
        Ok(Some(bundle))
    }

    pub fn skill_text<'a>(
        &self,
        id: &str,
        bundled: Option<(&str, &'a str)>,
    ) -> Result<Option<Cow<'a, str>>, Error> {
        let _lock = self.lock()?;
        let snapshot = self.snapshot()?;
        let installed = snapshot
            .installed
            .iter()
            .find(|item| item.key.kind == Kind::Skill && item.key.id == id);
        if let Some(item) = installed
            && bundled
                .is_none_or(|(version, _)| parse_version(&item.version) > parse_version(version))
        {
            return self
                .read_data(item, "SKILL.md", MAX_SKILL_BYTES)
                .map(|text| Some(Cow::Owned(text)));
        }
        Ok(bundled.map(|(_, text)| Cow::Borrowed(text)))
    }

    /// Only the main document has a digest in the installation receipt.
    pub fn official_skill_snapshot(&self) -> Result<Vec<(Installed, String)>, Error> {
        let before = self.published_receipts()?;
        let registry = Source::nota(Kind::Skill);
        let skills = before
            .installed
            .iter()
            .filter(|item| {
                item.key.kind == Kind::Skill
                    && item.catalog_source == source::index_url(Kind::Skill)
                    && registry.asset(&item.asset_source).is_ok()
                    && (1..=crate::catalog::MAX_SKILL_ZIP_BYTES).contains(&item.size)
                    && !item.author.is_empty()
                    && !item.publisher_source.is_empty()
                    && self.has_directory(item)
            })
            .filter_map(|item| {
                self.read_data(item, "SKILL.md", payload::MAX_SKILL_FILE_BYTES)
                    .ok()
                    .map(|text| (item.clone(), text))
            })
            .collect();
        if self.receipts()? != before {
            return Err(Error::Busy);
        }
        Ok(skills)
    }

    fn published_receipts(&self) -> Result<Snapshot, Error> {
        match fs::symlink_metadata(&self.root) {
            Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(Snapshot::default()),
            Err(error) => return Err(error.into()),
            Ok(meta) if !meta.is_dir() => {
                return Err(Error::Invalid("Catalog storage must be a directory"));
            }
            _ => (),
        }
        self.receipts()
    }

    /// Read the published themes without locking out an install or collecting its staged files.
    pub fn theme_snapshot(&self) -> Result<Vec<(Installed, String)>, Error> {
        self.read_themes(&self.published_receipts()?)
    }

    fn read_themes(&self, before: &Snapshot) -> Result<Vec<(Installed, String)>, Error> {
        // A publisher can retire the previous directories while we read their files.
        let themes = before
            .installed
            .iter()
            .filter(|item| item.key.kind == Kind::Theme && self.has_directory(item))
            .filter_map(|item| {
                self.read_data(item, "theme.json", crate::catalog::MAX_THEME_BYTES)
                    .ok()
                    .map(|text| (item.clone(), text))
            })
            .collect();
        if &self.receipts()? != before {
            return Err(Error::Busy);
        }
        Ok(themes)
    }

    pub fn theme_text(&self, id: &str) -> Result<Option<String>, Error> {
        let _lock = self.lock()?;
        let snapshot = self.snapshot()?;
        snapshot
            .installed
            .iter()
            .find(|item| item.key.kind == Kind::Theme && item.key.id == id)
            .map(|item| self.read_data(item, "theme.json", crate::catalog::MAX_THEME_BYTES))
            .transpose()
    }

    fn read_data(&self, item: &Installed, file: &str, limit: u64) -> Result<String, Error> {
        let mut bytes = Vec::new();
        let file = self.data_path(item).join(file);
        source::copy(
            &mut source::regular_file(&file)?,
            &mut bytes,
            limit,
            &Cancellation::default(),
            |_| {},
        )?;
        if item.primary_sha256.as_deref() != Some(source::sha256(&bytes).as_str()) {
            return Err(Error::Invalid(
                "Stored package data no longer matches its verified SHA-256",
            ));
        }
        String::from_utf8(bytes).map_err(|_| Error::Invalid("Stored package data is not UTF-8"))
    }

    pub fn plan_install(&self, catalog: &Catalog, selected: &[Key]) -> Result<Plan, Error> {
        self.plan_install_for(catalog, selected, false)
    }

    /// Only the interactive desktop Downloads flow may opt into staging VST3 packages.
    pub fn plan_desktop_install(&self, catalog: &Catalog, selected: &[Key]) -> Result<Plan, Error> {
        self.plan_install_for(catalog, selected, true)
    }

    fn plan_install_for(
        &self,
        catalog: &Catalog,
        selected: &[Key],
        desktop: bool,
    ) -> Result<Plan, Error> {
        let selected = selection(selected)?;
        let _lock = self.lock()?;
        let previous = self.snapshot()?;
        let mut retained = previous.installed.len();
        let mut bytes = 0;
        let mut packages = Vec::with_capacity(selected.len());
        for key in selected {
            let package = catalog
                .packages()
                .iter()
                .find(|package| &package.key == key)
                .ok_or(Error::Unavailable)?;
            let unavailable = if desktop && package.key.kind == Kind::Plugin {
                catalog.desktop_unavailable_reason(package)
            } else if desktop {
                package.desktop_unavailable_reason()
            } else {
                package.unavailable_reason()
            };
            if let Some(reason) = unavailable {
                return Err(if desktop && package.key.kind == Kind::Plugin {
                    Error::Invalid(reason)
                } else {
                    Error::Unavailable
                });
            }
            if let Some(asset) = package.asset.as_ref()
                && asset.inline.is_none()
            {
                catalog.source.asset(&asset.location)?;
            }
            if let Some(installed) = previous.installed.iter().find(|item| &item.key == key) {
                if !catalog.can_update(package, installed) {
                    return Err(Error::Invalid("Select a newer package version to update"));
                }
            } else {
                retained += 1;
            }
            bytes += package.size().ok_or(Error::Unavailable)?;
            packages.push(package.clone());
        }
        if retained > MAX_RECEIPTS || bytes > MAX_TRANSFER_BYTES {
            return Err(Error::Invalid(
                "Installed packages or this selection would exceed the store limit",
            ));
        }
        Plan {
            root: self.root.clone(),
            previous,
            packs: None,
            change: Changes::Acquire {
                packages,
                source: catalog.source.clone(),
                sha256: catalog.sha256.clone(),
            },
        }
        .place_packs(if desktop {
            self.sample_folder.as_deref()
        } else {
            None
        })
    }

    pub fn plan_remove(&self, selected: &[Key]) -> Result<Plan, Error> {
        self.plan_remove_for(selected, false)
    }

    /// Only the interactive desktop Downloads flow may opt into removing staged VST3s.
    pub fn plan_desktop_remove(&self, selected: &[Key]) -> Result<Plan, Error> {
        self.plan_remove_for(selected, true)
    }

    fn plan_remove_for(&self, selected: &[Key], desktop: bool) -> Result<Plan, Error> {
        let selected = selection(selected)?;
        if !desktop && selected.iter().any(|key| key.kind == Kind::Plugin) {
            return Err(Error::Unavailable);
        }
        let _lock = self.lock()?;
        let previous = self.snapshot()?;
        let removed = selected
            .into_iter()
            .map(|key| {
                previous
                    .installed
                    .iter()
                    .find(|item| &item.key == key)
                    .cloned()
                    .ok_or(Error::Unavailable)
            })
            .collect::<Result<_, _>>()?;
        Plan {
            root: self.root.clone(),
            previous,
            packs: None,
            change: Changes::Remove(removed),
        }
        .place_packs(if desktop {
            self.sample_folder.as_deref()
        } else {
            None
        })
    }

    pub fn apply(
        &self,
        plan: Plan,
        typed: &str,
        cancel: &Cancellation,
        mut progress: impl FnMut(Progress),
    ) -> Result<Vec<Installed>, Error> {
        if typed != plan.confirmation() {
            return Err(Error::Confirmation(plan.confirmation()));
        }
        if self.root != plan.root {
            return Err(Error::Changed);
        }
        cancel.check()?;
        let _lock = self.lock()?;
        let mut snapshot = self.snapshot()?;
        if snapshot != plan.previous {
            return Err(Error::Changed);
        }
        self.collect_unreferenced(&snapshot);
        let downloads = plan
            .packs
            .as_ref()
            .map(|packs| packs.open(self.sample_folder.as_deref()))
            .transpose()?;
        let mut staged = Vec::new();
        match plan.change {
            Changes::Acquire {
                packages,
                source,
                sha256,
            } => {
                let count = packages.len();
                for (index, package) in packages.into_iter().enumerate() {
                    cancel.check()?;
                    let asset = package.asset.as_ref().ok_or(Error::Unavailable)?;
                    let mut builder = tempfile::Builder::new();
                    builder.prefix(DIRECTORY_PREFIX).rand_bytes(12);
                    #[cfg(unix)]
                    if package.key.kind == Kind::Plugin {
                        use std::os::unix::fs::PermissionsExt as _;
                        builder.permissions(fs::Permissions::from_mode(0o700));
                    }
                    let sample_path = plan
                        .packs
                        .as_ref()
                        .and_then(|packs| packs.paths.get(&package.key))
                        .cloned();
                    let stage_root = if sample_path.is_some() {
                        &downloads.as_ref().ok_or(Error::Changed)?.anchor
                    } else {
                        &self.root
                    };
                    if package.key.kind == Kind::SamplePack {
                        space::check(&package, stage_root)?;
                    }
                    let directory = builder.tempdir_in(stage_root)?;
                    let mut status = Progress {
                        package: package.name.clone(),
                        position: index + 1,
                        count,
                        received: 0,
                        expected: asset.size,
                    };
                    progress(status.clone());
                    let (asset_source, primary) =
                        payload::stage(&package, &source, directory.path(), cancel, |received| {
                            status.received = received;
                            progress(status.clone());
                        })?;
                    let mut bundles = Vec::new();
                    let mut skipped = Skipped::default();
                    let primary_sha256 = match primary {
                        Some(payload::Primary::DataSha256(hash)) => Some(hash),
                        Some(payload::Primary::PluginBundles(names, items)) => {
                            skipped = items;
                            for name in names {
                                let path = directory.path().join(&name);
                                let sha256 = payload::bundle_sha256(&path, cancel)?;
                                bundles.push(PluginBundle { name, sha256 });
                            }
                            None
                        }
                        None if sample_path.is_some() => {
                            Some(packs::mark(directory.path(), &package.key, cancel)?)
                        }
                        None => None,
                    };
                    let mut other_bundles = bundles.into_iter();
                    let (plugin_bundle, bundle_sha256) = other_bundles
                        .next()
                        .map(|first| (first.name, first.sha256))
                        .unzip();
                    payload::sync_tree(directory.path())?;
                    snapshot.installed.retain(|item| item.key != package.key);
                    snapshot.installed.push(Installed {
                        key: package.key,
                        name: package.name,
                        version: package.version,
                        license: package.license,
                        author: package.author,
                        attribution: package.attribution,
                        publisher_source: package.publisher_source,
                        catalog_source: source.description(),
                        catalog_sha256: sha256.clone(),
                        asset_source,
                        primary_sha256,
                        sample_path,
                        plugin_bundle,
                        vst3_names: package.vst3_names,
                        bundle_sha256,
                        other_bundles: other_bundles.collect(),
                        skipped,
                        sha256: asset.sha256.clone(),
                        size: asset.size,
                        installed_at: SystemTime::now()
                            .duration_since(UNIX_EPOCH)
                            .unwrap_or_default()
                            .as_secs(),
                        directory: directory
                            .path()
                            .file_name()
                            .ok_or(Error::Invalid("Missing package directory"))?
                            .to_string_lossy()
                            .into_owned(),
                    });
                    staged.push(directory);
                }
            }
            Changes::Remove(items) => {
                snapshot
                    .installed
                    .retain(|item| !items.iter().any(|other| item.key == other.key));
            }
        }
        snapshot.installed.sort_by(|a, b| a.key.cmp(&b.key));
        Self::validate_receipts(&snapshot)?;
        let bytes = serde_json::to_vec(&snapshot)?;
        if bytes.len() as u64 > MAX_RECEIPT_BYTES {
            return Err(Error::Invalid("Installed metadata exceeds the store limit"));
        }
        let mut candidate = tempfile::NamedTempFile::new_in(&self.root)?;
        candidate.write_all(&bytes)?;
        candidate.as_file().sync_all()?;
        payload::sync_dir(&self.root)?;
        cancel.check()?;
        let moves = if let (Some(downloads), Some(placement)) = (&downloads, &plan.packs) {
            downloads.publish(
                placement,
                &plan.previous.installed,
                &snapshot.installed,
                cancel,
            )?
        } else {
            packs::Moves::default()
        };
        cancel.check()?;
        candidate
            .persist(self.root.join(REGISTRY))
            .map_err(|error| error.error)?;
        moves.commit();
        for directory in staged {
            let _ = directory.keep();
        }
        if payload::sync_dir(&self.root).is_ok() {
            self.collect_unreferenced(&snapshot);
        }
        Ok(snapshot.installed)
    }

    fn lock(&self) -> Result<StoreLock, Error> {
        fs::create_dir_all(&self.root)?;
        if !fs::symlink_metadata(&self.root)?.is_dir() {
            return Err(Error::Invalid("Catalog storage must be a directory"));
        }
        let path = self.root.join(".lock");
        let mut options = OpenOptions::new();
        options.read(true).write(true).create(true).truncate(false);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt as _;
            options
                .custom_flags(libc::O_NONBLOCK | libc::O_NOFOLLOW)
                .mode(0o600);
        }
        if fs::symlink_metadata(&path).is_ok_and(|metadata| !metadata.is_file()) {
            return Err(Error::Invalid("Catalog lock is not a regular file"));
        }
        let file = options.open(path)?;
        match file.try_lock() {
            Ok(()) => Ok(StoreLock(file)),
            Err(TryLockError::WouldBlock) => Err(Error::Busy),
            Err(TryLockError::Error(error)) => Err(error.into()),
        }
    }

    fn has_directory(&self, item: &Installed) -> bool {
        fs::symlink_metadata(self.data_path(item)).is_ok_and(|meta| meta.is_dir())
    }

    fn snapshot(&self) -> Result<Snapshot, Error> {
        let snapshot = self.receipts()?;
        if !snapshot
            .installed
            .iter()
            // A disconnected Samples volume must not invalidate unrelated packages.
            .all(|item| item.sample_path.is_some() || self.has_directory(item))
        {
            return Err(Error::Invalid("Invalid installed catalog record"));
        }
        Ok(snapshot)
    }

    fn receipts(&self) -> Result<Snapshot, Error> {
        let file = source::regular_file(&self.root.join(REGISTRY));
        let mut file = match file {
            Ok(file) => file,
            Err(Error::Io(error)) if error.kind() == io::ErrorKind::NotFound => {
                return Ok(Snapshot::default());
            }
            Err(error) => return Err(error),
        };
        let mut bytes = Vec::new();
        source::copy(
            &mut file,
            &mut bytes,
            MAX_RECEIPT_BYTES,
            &Cancellation::default(),
            |_| {},
        )?;
        let snapshot: Snapshot = serde_json::from_slice(&bytes)?;
        Self::validate_receipts(&snapshot)?;
        Ok(snapshot)
    }

    fn validate_receipts(snapshot: &Snapshot) -> Result<(), Error> {
        let mut keys = BTreeSet::new();
        let mut directories = BTreeSet::new();
        let mut sample_paths = BTreeSet::new();
        if snapshot.installed.len() > MAX_RECEIPTS
            || snapshot.installed.iter().any(|item| {
                !valid_id(&item.key.id)
                    || !valid_hash(&item.sha256)
                    || !valid_hash(&item.catalog_sha256)
                    || !valid_license(&item.license)
                    || match item.key.kind {
                        Kind::Skill | Kind::Theme => item
                            .primary_sha256
                            .as_deref()
                            .is_none_or(|hash| !valid_hash(hash)),
                        Kind::SamplePack if item.sample_path.is_some() => item
                            .primary_sha256
                            .as_deref()
                            .is_none_or(|hash| !valid_hash(hash)),
                        Kind::SamplePack => item.primary_sha256.is_some(),
                        Kind::Plugin => !item.valid_plugin_receipt(),
                    }
                    || (item.key.kind != Kind::Plugin
                        && (!valid_version(item.key.kind, &item.version)
                            || item.plugin_bundle.is_some()
                            || item.bundle_sha256.is_some()
                            || !item.other_bundles.is_empty()
                            || !item.vst3_names.is_empty()))
                    || item.sample_path().is_some_and(|path| {
                        item.key.kind != Kind::SamplePack
                            || !packs::valid_path(path)
                            || !sample_paths.insert(path)
                    })
                    || !valid_directory(&item.directory)
                    || !directories.insert(&item.directory)
                    || !keys.insert(&item.key)
            })
        {
            return Err(Error::Invalid("Invalid installed catalog record"));
        }
        Ok(())
    }

    fn collect_unreferenced(&self, snapshot: &Snapshot) {
        // The lock protects unpublished directories; a valid snapshot protects the live ones.
        let referenced: BTreeSet<_> = snapshot
            .installed
            .iter()
            .map(|item| item.directory.as_str())
            .collect();
        if let Ok(entries) = fs::read_dir(&self.root) {
            for entry in entries.flatten() {
                let name = entry.file_name();
                if name
                    .to_str()
                    .is_some_and(|name| valid_directory(name) && !referenced.contains(name))
                    && entry.file_type().is_ok_and(|kind| kind.is_dir())
                {
                    let _ = fs::remove_dir_all(entry.path());
                }
            }
        }
    }
}

/// The same guard as `ndms_project::LockedFile`. This crate depends on no other NDMS crate.
struct StoreLock(File);

impl Drop for StoreLock {
    fn drop(&mut self) {
        // Closing the file alone leaves the lock with any process that was
        // launched meanwhile and still shares the open file until exec.
        let _ = self.0.unlock();
    }
}

fn selection(keys: &[Key]) -> Result<BTreeSet<&Key>, Error> {
    let selected: BTreeSet<_> = keys.iter().collect();
    if keys.is_empty()
        || keys.len() > MAX_SELECTION
        || selected.len() != keys.len()
        || keys.iter().any(|key| !valid_id(&key.id))
    {
        return Err(Error::Invalid("Select between 1 and 16 distinct items"));
    }
    Ok(selected)
}

fn valid_directory(name: &str) -> bool {
    name.strip_prefix(DIRECTORY_PREFIX).is_some_and(|suffix| {
        suffix.len() == 12 && suffix.bytes().all(|byte| byte.is_ascii_alphanumeric())
    })
}

#[test]
fn retired_theme_directories_require_a_new_snapshot() {
    let root = tempfile::tempdir().unwrap();
    let index = root.path().canonicalize().unwrap().join("catalog.json");
    let theme = serde_json::json!({
        "formatVersion": 1, "id": "night", "name": "Night", "kind": "dark",
        "colors": {"BgApp": "#112233"}
    });
    let entry = serde_json::json!({
        "id": "night", "name": "Night", "kind": "dark", "theme": theme,
        "license": "MIT", "source": "synthetic", "author": "Catalog Test"
    });
    fs::write(
        &index,
        serde_json::json!({"schema":1, "themes":[entry]}).to_string(),
    )
    .unwrap();
    let store = Store::new(root.path().join("store"));
    let cancel = Cancellation::default();
    let catalog = Catalog::load(Source::file(&index).unwrap(), &cancel).unwrap();
    let keys = [catalog.packages()[0].key.clone()];
    let install = store.plan_install(&catalog, &keys).unwrap();
    store.apply(install, "INSTALL", &cancel, |_| {}).unwrap();
    let before = store.receipts().unwrap();
    assert_eq!(store.read_themes(&before).unwrap().len(), 1);
    let remove = store.plan_remove(&keys).unwrap();
    store.apply(remove, "REMOVE", &cancel, |_| {}).unwrap();
    assert!(!store.has_directory(&before.installed[0]));
    assert!(matches!(store.read_themes(&before), Err(Error::Busy)));
    assert!(store.theme_snapshot().unwrap().is_empty());
}

#[cfg(unix)]
#[test]
fn a_finished_change_releases_the_store_while_another_process_inherits_it() {
    let root = tempfile::tempdir().unwrap();
    let store = Store::new(root.path().join("store"));
    let lock = store.lock().unwrap();
    // A process launched during the change shares its open file until exec.
    let _inherited = lock.0.try_clone().unwrap();
    assert!(matches!(store.lock(), Err(Error::Busy)));
    drop(lock);
    store.lock().unwrap();
}
