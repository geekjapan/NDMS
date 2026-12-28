// SPDX-License-Identifier: AGPL-3.0-only

use std::collections::BTreeMap;
use std::fs::{self, File};
use std::io::{self, BufReader, BufWriter, Write};
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};
use unicode_normalization::UnicodeNormalization;

use super::{AUDIO_EXTENSIONS, is_midi, presets::Preset};

#[derive(Default, Deserialize, Serialize)]
#[serde(default)]
pub(super) struct Preferences {
    pub(super) roots: Vec<PathBuf>,
    #[serde(skip_serializing_if = "BTreeMap::is_empty")]
    pub(super) folder_labels: BTreeMap<PathBuf, String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(super) default_folder: Option<PathBuf>,
    pub(super) favorites: Vec<PathBuf>,
    pub(super) tags: BTreeMap<PathBuf, Vec<String>>,
    pub(super) recent: Vec<PathBuf>,
    pub(super) favorites_only: bool,
    pub(super) show_waveform: Option<bool>,
    pub(super) sample_player: super::sample_player::Preferences,
    pub(super) preset_preview: super::audition::Preferences,
    pub(super) warp_loops: Option<bool>,
    pub(super) match_key: bool,
    pub(super) presets: Vec<Preset>,
    pub(super) devices: super::devices::Preferences,
    pub(super) projects_folder: Option<PathBuf>,
    pub(super) projects_sort: super::projects::SortOrder,
}

impl Preferences {
    pub(super) fn load(path: &Path) -> Result<Self, String> {
        match File::open(path) {
            Ok(file) => serde_json::from_reader(BufReader::new(file))
                .map_err(|error| format!("Browser settings could not be read: {error}")),
            Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(Self::default()),
            Err(error) => Err(format!("Browser settings could not be opened: {error}")),
        }
    }

    pub(super) fn save(&self, path: &Path) -> Result<(), String> {
        let write = || -> io::Result<()> {
            let folder = path.parent().expect("browser settings have a parent");
            fs::create_dir_all(folder)?;
            let temp = tempfile::NamedTempFile::new_in(folder)?;
            {
                let mut writer = BufWriter::new(temp.as_file());
                serde_json::to_writer_pretty(&mut writer, self)?;
                writer.flush()?;
            }
            temp.as_file().sync_all()?;
            temp.persist(path).map_err(|error| error.error)?;
            Ok(())
        };
        write().map_err(|error| format!("Browser settings could not be saved: {error}"))
    }
}

pub(super) struct Entry {
    pub(super) path: PathBuf,
    pub(super) name: String,
    pub(super) detail: String,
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
            query_text,
        }
    }

    pub(super) fn playable(&self) -> bool {
        supported(&self.path) || is_midi(&self.path)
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

pub(super) fn supported(path: &Path) -> bool {
    path.extension().is_some_and(|extension| {
        AUDIO_EXTENSIONS
            .iter()
            .any(|known| extension.eq_ignore_ascii_case(known))
    })
}

pub(super) struct Scan {
    pub(super) files: Vec<Entry>,
    pub(super) other_files: Vec<Entry>,
    pub(super) directories: Vec<PathBuf>,
    pub(super) unreadable: usize,
}

pub(super) fn scan(root: &Path) -> io::Result<Scan> {
    if fs::canonicalize(root)? != root {
        return Err(io::Error::new(
            io::ErrorKind::PermissionDenied,
            "folder location changed",
        ));
    }
    let root = root.to_owned();
    let mut files = Vec::new();
    let mut other_files = Vec::new();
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
        directories.push(folder.clone());
        for item in items {
            let Ok(item) = item else {
                unreadable += 1;
                continue;
            };
            let Ok(kind) = item.file_type() else {
                unreadable += 1;
                continue;
            };
            let path = item.path();
            if kind.is_dir() {
                folders.push(path);
            } else if kind.is_file() {
                let detail = folder.strip_prefix(&root).unwrap_or(&folder);
                let detail = if detail.as_os_str().is_empty() {
                    root.file_name()
                        .unwrap_or(root.as_os_str())
                        .to_string_lossy()
                        .into_owned()
                } else {
                    detail.display().to_string()
                };
                let entry = Entry::new(path, detail);
                if entry.playable() {
                    files.push(entry);
                } else if !entry.name.starts_with('.') {
                    other_files.push(entry);
                }
            }
        }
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
