// SPDX-License-Identifier: AGPL-3.0-only

use std::cell::{Cell, RefCell};
use std::collections::{BTreeMap, BTreeSet};
use std::ffi::{OsStr, OsString};
use std::fs::{self, File};
use std::hash::{DefaultHasher, Hasher};
use std::io::{self, BufReader, BufWriter, Read, Seek, Write};
use std::path::{self, Path, PathBuf};
use std::sync::Arc;

use ndms_scripts::{LibraryDirectory, LibraryDirectoryIdentity, LibraryFileIdentity};
use serde::{Deserialize, Serialize};
use unicode_normalization::UnicodeNormalization;

use super::{AUDIO_EXTENSIONS, is_midi, presets::Preset};

#[derive(Default, Deserialize, Serialize)]
#[serde(default)]
pub(super) struct Preferences {
    pub(super) roots: Vec<PathBuf>,
    pub(super) browse_mode: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(super) browse_folder: Option<PathBuf>,
    #[serde(skip_serializing_if = "BTreeMap::is_empty")]
    pub(super) folder_labels: BTreeMap<PathBuf, String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(super) default_folder: Option<PathBuf>,
    pub(super) favorites: Vec<PathBuf>,
    pub(super) tags: BTreeMap<PathBuf, Vec<String>>,
    pub(super) recent: Vec<PathBuf>,
    #[serde(skip_serializing_if = "BTreeSet::is_empty")]
    pub(super) older_sources: Arc<BTreeSet<String>>,
    pub(super) favorites_only: bool,
    pub(super) show_waveform: Option<bool>,
    pub(super) sample_player: super::sample_player::Preferences,
    pub(super) preset_preview: super::audition::Preferences,
    pub(super) warp_loops: Option<bool>,
    pub(super) match_key: bool,
    pub(super) folded: bool,
    pub(super) presets: Vec<Preset>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub(super) preset_trash: Vec<Preset>,
    #[serde(skip)]
    revision: Cell<Option<SettingsRevision>>,
    #[serde(skip)]
    location: RefCell<Option<SettingsLocation>>,
    pub(super) devices: super::devices::Preferences,
    pub(super) projects_folder: Option<PathBuf>,
    pub(super) projects_sort: super::projects::SortOrder,
}

#[derive(Clone, Copy, PartialEq)]
struct SettingsRevision {
    directory: LibraryDirectoryIdentity,
    file: LibraryFileIdentity,
    contents: SettingsContents,
}

#[derive(Clone, Copy, PartialEq)]
struct SettingsContents {
    bytes: u64,
    fingerprint: u64,
}

impl SettingsContents {
    fn read(file: &mut File, limit: u64) -> io::Result<Self> {
        let bytes = file.metadata()?.len();
        if bytes > limit {
            return Err(io::Error::other("Browser settings changed on disk"));
        }
        file.rewind()?;
        let mut hasher = DefaultHasher::new();
        let mut buffer = [0; 8192];
        let mut left = bytes;
        while left > 0 {
            let count = left.min(buffer.len() as u64) as usize;
            file.read_exact(&mut buffer[..count])?;
            hasher.write(&buffer[..count]);
            left -= count as u64;
        }
        if file.read(&mut buffer[..1])? != 0 {
            return Err(io::Error::other("Browser settings changed on disk"));
        }
        file.rewind()?;
        Ok(Self {
            bytes,
            fingerprint: hasher.finish(),
        })
    }
}

struct SettingsLocation {
    path: PathBuf,
    anchor: PathBuf,
    identity: LibraryDirectoryIdentity,
}

impl SettingsLocation {
    fn resolve(path: &Path) -> Result<Self, String> {
        let absolute = path::absolute(path).map_err(settings_access)?;
        let (folder, name) = absolute
            .parent()
            .zip(absolute.file_name())
            .ok_or("The Browser settings path is invalid.")?;
        // Resolve aliases above the settings folder, leaving the folder and file for no-follow opens.
        let mut ancestor = folder.parent().unwrap_or(folder);
        let canonical = loop {
            match ancestor.canonicalize() {
                Ok(canonical) => break canonical,
                Err(error) if error.kind() == io::ErrorKind::NotFound => {
                    ancestor = ancestor.parent().ok_or_else(|| settings_access(error))?;
                }
                Err(error) => return Err(settings_access(error)),
            }
        };
        let directory = LibraryDirectory::open(&canonical, false).map_err(settings_access)?;
        let tail = folder
            .strip_prefix(ancestor)
            .expect("ancestor is a folder prefix");
        Ok(Self {
            path: canonical.join(tail).join(name),
            anchor: canonical,
            identity: directory.identity(),
        })
    }

    fn folder(&self) -> &Path {
        self.path.parent().expect("settings directory")
    }

    fn name(&self) -> &OsStr {
        self.path.file_name().expect("settings filename")
    }

    fn pin_folder(mut self, directory: &LibraryDirectory) -> Self {
        self.anchor = directory.path().to_owned();
        self.identity = directory.identity();
        self
    }

    fn check(&self, current: &Self) -> Result<(), String> {
        if self.path != current.path
            || LibraryDirectory::open(&self.anchor, false)
                .map(|anchor| anchor.identity())
                .ok()
                != Some(self.identity)
        {
            return Err(
                "The preset storage folder changed. Reopen NDMS before making changes.".into(),
            );
        }
        Ok(())
    }
}

impl Preferences {
    pub(super) fn remember_import(&mut self, path: &str, state: Option<&Path>) {
        const RECENT_LIMIT: usize = 20;
        self.recent.retain(|file| file != Path::new(path));
        self.recent.insert(0, path.into());
        let older = Arc::make_mut(&mut self.older_sources);
        older.remove(path);
        if self.recent.len() > RECENT_LIMIT {
            older.extend(
                self.recent
                    .drain(RECENT_LIMIT..)
                    .filter(|file| super::is_original_source(file, None, state))
                    .filter_map(|file| file.into_os_string().into_string().ok()),
            );
        }
    }

    pub(super) fn load(path: &Path) -> Result<Self, String> {
        let mut location = SettingsLocation::resolve(path)?;
        let directory = match LibraryDirectory::open(location.folder(), false) {
            Ok(directory) => Some(directory),
            Err(error) if error.kind() == io::ErrorKind::NotFound => None,
            Err(error) => return Err(settings_access(error)),
        };
        location.check(&SettingsLocation::resolve(path)?)?;
        let settings = if let Some(directory) = directory {
            location = location.pin_folder(&directory);
            if let Some((mut file, revision)) =
                read_settings(&directory, location.name(), u64::MAX)?
            {
                let bytes = revision.contents.bytes;
                let settings: Self =
                    serde_json::from_reader(BufReader::new((&mut file).take(bytes)))
                        .map_err(settings_access)?;
                if file.stream_position().map_err(settings_access)? != bytes
                    || file.read(&mut [0]).map_err(settings_access)? != 0
                {
                    return Err(settings_access("Browser settings changed on disk"));
                }
                settings.revision.set(Some(revision));
                settings
            } else {
                Self::default()
            }
        } else {
            Self::default()
        };
        location.check(&SettingsLocation::resolve(path)?)?;
        super::presets::files::number_presets(&settings, None).map_err(settings_access)?;
        settings.location.replace(Some(location));
        Ok(settings)
    }

    pub(super) fn save(&self, path: &Path) -> Result<(), String> {
        self.save_with_move(path, None)
    }

    pub(super) fn save_with_move(
        &self,
        path: &Path,
        movement: Option<(&Preset, &Preset, bool)>,
    ) -> Result<(), String> {
        let location = self.resolve_location(path)?;
        let expected = self.revision.get();
        let directory = LibraryDirectory::open(location.folder(), expected.is_none())
            .map_err(settings_access)?;
        location.check(&self.resolve_location(path)?)?;
        let location = location.pin_folder(&directory);
        let name = location.name();
        let _lock = directory.update_lock().map_err(settings_access)?;
        self.check_revision(&directory, name)?;
        super::presets::files::number_presets(self, Some(directory.path()))
            .map_err(settings_access)?;

        let mut contents = None;
        let stage = directory
            .stage_with(|file| {
                let mut writer = BufWriter::new(&mut *file);
                serde_json::to_writer_pretty(&mut writer, self)?;
                writer.flush()?;
                drop(writer);
                contents = Some(SettingsContents::read(file, u64::MAX)?);
                Ok(())
            })
            .map_err(settings_access)?;
        let file = stage.file_identity().map_err(settings_access)?;
        self.check_revision(&directory, name)?;
        location.check(&self.resolve_location(path)?)?;
        if let Some((before, after, restore)) = movement {
            super::presets::files::transfer(directory.path(), before, after, restore)
                .map_err(settings_access)?;
        }
        let published = if let Some(expected) = expected {
            stage.replace_checked(name, expected.file)
        } else {
            stage.publish_new(name)
        };
        if let Err(error) = published {
            if let Some((before, after, restore)) = movement {
                super::presets::files::transfer(directory.path(), after, before, !restore)
                    .map_err(settings_access)?;
            }
            return Err(settings_access(error));
        }

        self.revision.set(Some(SettingsRevision {
            directory: directory.identity(),
            file,
            contents: contents.expect("written settings"),
        }));
        self.location.replace(Some(location));
        Ok(())
    }

    pub(super) fn revealable_path(&self, path: &Path) -> Result<PathBuf, String> {
        let location = self.resolve_location(path)?;
        let directory =
            LibraryDirectory::open(location.folder(), false).map_err(settings_access)?;
        self.check_revision(&directory, location.name())?;
        if self.revision.get().is_none() {
            return Err("No saved preset storage is available.".into());
        }
        let canonical = location.folder().canonicalize().map_err(settings_access)?;
        let target = LibraryDirectory::open(&canonical, false).map_err(settings_access)?;
        if target.identity() != directory.identity() {
            return Err("The preset storage folder changed.".into());
        }
        let location = location.pin_folder(&directory);
        location.check(&self.resolve_location(path)?)?;
        Ok(canonical.join(location.name()))
    }

    fn resolve_location(&self, path: &Path) -> Result<SettingsLocation, String> {
        let location = SettingsLocation::resolve(path)?;
        if let Some(bound) = self.location.borrow().as_ref() {
            bound.check(&location)?;
        }
        Ok(location)
    }

    fn check_revision(&self, directory: &LibraryDirectory, name: &OsStr) -> Result<(), String> {
        let expected = self.revision.get();
        let actual = read_settings(
            directory,
            name,
            expected.map_or(0, |revision| revision.contents.bytes),
        )?
        .map(|(_, revision)| revision);
        if actual != expected {
            return Err(
                "Browser settings changed on disk. Reopen NDMS before making changes.".into(),
            );
        }
        Ok(())
    }
}

fn read_settings(
    directory: &LibraryDirectory,
    name: &OsStr,
    max_bytes: u64,
) -> Result<Option<(File, SettingsRevision)>, String> {
    let (mut file, identity) = match directory.open_file_with_identity(name) {
        Ok(opened) => opened,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(None),
        Err(error) => return Err(settings_access(error)),
    };
    let contents = SettingsContents::read(&mut file, max_bytes).map_err(settings_access)?;
    let revision = SettingsRevision {
        directory: directory.identity(),
        file: identity,
        contents,
    };
    Ok(Some((file, revision)))
}

fn settings_access(error: impl std::fmt::Display) -> String {
    format!("Browser settings could not be accessed: {error}")
}

#[derive(Clone)]
pub(super) struct Entry {
    pub(super) path: PathBuf,
    pub(super) name: String,
    pub(super) detail: String,
    pub(super) bytes: Option<u64>,
    query_text: String,
}

impl Entry {
    pub(super) fn new(path: PathBuf, detail: String) -> Self {
        let name = path
            .file_name()
            .unwrap_or_default()
            .to_string_lossy()
            .into_owned();
        let query_text = normalize(&format!("{name} {detail}"));
        Self {
            path,
            name,
            detail,
            bytes: None,
            query_text,
        }
    }

    pub(super) fn playable(&self) -> bool {
        supported(&self.path) || is_midi(&self.path) || super::mosaic::supported(&self.path)
    }

    pub(super) fn matches(&self, terms: &[&str], tags: &[String]) -> bool {
        let mut normalized_tags = None;
        terms.iter().all(|term| {
            self.query_text.contains(term)
                || (!tags.is_empty()
                    && normalized_tags
                        .get_or_insert_with(|| normalize(&tags.join(" ")))
                        .contains(term))
        })
    }
}

pub(super) fn normalize(text: &str) -> String {
    text.nfkc().flat_map(char::to_lowercase).collect()
}

pub(crate) fn supported(path: &Path) -> bool {
    path.extension().is_some_and(|extension| {
        AUDIO_EXTENSIONS
            .iter()
            .any(|known| extension.eq_ignore_ascii_case(known))
    })
}

#[derive(Clone)]
pub(super) struct OtherFile {
    pub(super) name: OsString,
    pub(super) bytes: u64,
    search_name: String,
}

impl OtherFile {
    pub(super) fn matches(&self, terms: &[&str]) -> bool {
        terms.iter().all(|term| self.search_name.contains(term))
    }
}

pub(super) struct Scan {
    pub(super) files: Vec<Entry>,
    pub(super) other_files: BTreeMap<PathBuf, Vec<OtherFile>>,
    pub(super) directories: Vec<PathBuf>,
    pub(super) unreadable: usize,
}

pub(super) fn scan(root: &Path) -> io::Result<Scan> {
    read_directory(root, true)
}

pub(super) fn list_folder(root: &Path) -> io::Result<Scan> {
    read_directory(root, false)
}

fn read_directory(root: &Path, recursive: bool) -> io::Result<Scan> {
    if fs::canonicalize(root)? != root {
        return Err(io::Error::new(
            io::ErrorKind::PermissionDenied,
            "folder location changed",
        ));
    }
    let root = root.to_owned();
    let mut files = Vec::new();
    let mut other_files = BTreeMap::new();
    let mut directories = Vec::new();
    let mut folders = vec![root.clone()];
    let mut unreadable = 0;
    while let Some(folder) = folders.pop() {
        if folder != root && !fs::canonicalize(&folder).is_ok_and(|canonical| canonical == folder) {
            unreadable += 1;
            continue;
        }
        let items = match fs::read_dir(&folder) {
            Ok(items) => items,
            Err(error) if folder == root => return Err(error),
            Err(_) => {
                unreadable += 1;
                continue;
            }
        };
        if recursive {
            directories.push(folder.clone());
        }
        let mut others = Vec::new();
        for item in items {
            let Ok(item) = item else {
                unreadable += 1;
                continue;
            };
            let filename = item.file_name();
            let name = filename.to_string_lossy();
            if name.starts_with('.') {
                continue;
            }
            #[cfg(windows)]
            let metadata = {
                use std::os::windows::fs::MetadataExt;
                const HIDDEN: u32 = 0x2;
                const SYSTEM: u32 = 0x4;
                const REPARSE_POINT: u32 = 0x400;
                let Ok(metadata) = item.metadata() else {
                    unreadable += 1;
                    continue;
                };
                if metadata.file_attributes() & (HIDDEN | SYSTEM | REPARSE_POINT) != 0 {
                    continue;
                }
                Some(metadata)
            };
            let Ok(kind) = item.file_type() else {
                unreadable += 1;
                continue;
            };
            let path = item.path();
            if kind.is_dir() {
                if recursive {
                    folders.push(path);
                } else {
                    directories.push(path);
                }
                continue;
            }
            if !kind.is_file() {
                continue;
            }
            #[cfg(not(windows))]
            let metadata = item.metadata().ok();
            let bytes = metadata
                .filter(fs::Metadata::is_file)
                .map(|info| info.len());
            if supported(&path) || is_midi(&path) || super::mosaic::supported(&path) {
                let detail = folder.strip_prefix(&root).unwrap_or(&folder);
                let detail = if detail.as_os_str().is_empty() {
                    root.file_name()
                        .unwrap_or(root.as_os_str())
                        .to_string_lossy()
                        .into_owned()
                } else {
                    detail.display().to_string()
                };
                let mut entry = Entry::new(path, detail);
                entry.bytes = bytes;
                files.push(entry);
            } else if let Some(bytes) = bytes {
                others.push(OtherFile {
                    search_name: normalize(&name),
                    name: filename,
                    bytes,
                });
            }
        }
        if !others.is_empty() {
            other_files.insert(folder, others);
        }
    }
    if !recursive {
        directories.sort_by_cached_key(|p| normalize(super::navigation::name(p)));
    }
    files.sort_by(|a, b| {
        a.query_text
            .cmp(&b.query_text)
            .then_with(|| a.path.cmp(&b.path))
    });
    Ok(Scan {
        files,
        other_files,
        directories,
        unreadable,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn searches_unicode_names_and_tags_in_selected_tree() {
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path().join("素材");
        fs::create_dir(&root).unwrap();
        fs::write(root.join("カフェ Cafe\u{301}.WAV"), []).unwrap();
        fs::write(root.join("notes.txt"), []).unwrap();
        #[cfg(unix)]
        std::os::unix::fs::symlink(temp.path(), root.join("loop")).unwrap();
        let scanned = scan(&fs::canonicalize(root).unwrap()).unwrap();
        assert_eq!(scanned.unreadable, 0);
        let entries = scanned.files;
        assert_eq!(entries.len(), 1);
        let query = normalize("カフェ CAFÉ drums");
        let terms: Vec<_> = query.split_whitespace().collect();
        assert!(entries[0].matches(&terms, &["Drums".into()]));
        assert!(!entries[0].matches(&terms, &[]));
    }

    #[test]
    fn discovers_aiff_extensions_in_selected_tree() {
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path().canonicalize().unwrap();
        for name in ["one.AIF", "two.aiff", "three.aiff.txt"] {
            fs::write(root.join(name), []).unwrap();
        }

        let scanned = scan(&root).unwrap();
        assert_eq!(scanned.unreadable, 0);
        let names: Vec<_> = scanned
            .files
            .iter()
            .map(|entry| entry.name.as_str())
            .collect();
        assert_eq!(names, ["one.AIF", "two.aiff"]);
    }

    #[test]
    fn durable_favorite_order_tags_and_corrupt_settings_are_distinct() {
        let temp = tempfile::tempdir().unwrap();
        let path = temp.path().join("browser/settings.json");
        let a = PathBuf::from("音.wav");
        let b = PathBuf::from("音2.flac");
        let prefs = Preferences {
            favorites: vec![b.clone(), a.clone()],
            tags: BTreeMap::from([(a.clone(), vec!["素材".into()])]),
            recent: vec![a.clone(), b.clone()],
            favorites_only: true,
            ..Default::default()
        };
        prefs.save(&path).unwrap();
        let loaded = Preferences::load(&path).unwrap();
        assert_eq!(loaded.favorites, [b.clone(), a.clone()]);
        assert_eq!(loaded.recent, [a.clone(), b]);
        assert_eq!(loaded.tags[&a], ["素材"]);
        assert!(loaded.favorites_only);
        fs::write(&path, b"{ corrupt").unwrap();
        assert!(Preferences::load(&path).is_err());
        assert_eq!(fs::read(&path).unwrap(), b"{ corrupt");
    }
}
