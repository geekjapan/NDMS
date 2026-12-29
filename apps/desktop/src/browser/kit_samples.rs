// SPDX-License-Identifier: AGPL-3.0-only

use std::path::{Path, PathBuf};
use std::sync::{Arc, LazyLock};

use eframe::egui;
use ndms_instruments::factory_kits::{Kit, KitLibrary, factory_kits};
use ndms_media::{Audio, WavEncoding};
use ndms_project::PreparedAudio;
use ndms_session::{AudioImportTarget, PreparedSampleTarget, Stamp};

use super::{Entry, Files, Mode, Row};

pub(super) const ROOT: &str = "Nota Kits";

pub(crate) fn start(ctx: &egui::Context, state: Option<&Path>) {
    let Some(state) = state.map(Path::to_owned) else {
        return;
    };
    let ctx = ctx.clone();
    let worker = std::thread::Builder::new()
        .name("ndms-factory-kits".into())
        .spawn(move || {
            let library = match KitLibrary::install(&state) {
                Ok(library) => library,
                Err(error) => {
                    eprintln!("Factory kit storage unavailable: {error}");
                    return;
                }
            };
            for files in library.kits() {
                match files.ensure() {
                    Ok(_) => ctx.request_repaint(),
                    Err(error) => {
                        eprintln!("Cannot prepare {}: {error}", files.directory().display())
                    }
                }
            }
        });
    if let Err(error) = worker {
        eprintln!("Cannot start factory kit generation: {error}");
    }
}

struct Folder {
    path: PathBuf,
    kit: &'static Kit,
    entries: Vec<Entry>,
}

static FOLDERS: LazyLock<Vec<Folder>> = LazyLock::new(|| {
    factory_kits()
        .iter()
        .map(|kit| {
            let path = Path::new(ROOT).join(&kit.name);
            let entries = kit
                .pads
                .iter()
                .enumerate()
                .map(|(index, pad)| {
                    Entry::new(
                        path.join(format!("{}.wav", pad.name)),
                        format!("{ROOT} · {} · {:02}", kit.name, index + 1),
                    )
                })
                .collect();
            Folder { path, kit, entries }
        })
        .collect()
});

pub(super) fn is_folder(path: &Path) -> bool {
    path == Path::new(ROOT) || folder(path).is_some()
}

pub(super) fn published_folder(path: &Path) -> Option<&'static Path> {
    if path == Path::new(ROOT) {
        let library = KitLibrary::active()?;
        return library
            .kits()
            .iter()
            .any(|files| files.is_ready())
            .then(|| library.root());
    }
    let files = folder(path)?.kit.files()?;
    files.is_ready().then(|| files.directory())
}

fn folder(path: &Path) -> Option<&'static Folder> {
    FOLDERS.iter().find(|folder| folder.path == path)
}

#[derive(Clone, Copy)]
pub(crate) struct Sound {
    kit: &'static Kit,
    pad: usize,
}

impl PartialEq for Sound {
    fn eq(&self, other: &Self) -> bool {
        self.kit.id == other.kit.id && self.pad == other.pad
    }
}

impl Sound {
    pub(super) fn demo_name(self) -> String {
        match self.file_name() {
            Some(name) => format!("{} · {name}", self.kit.name),
            None => format!("{} · {}.wav", self.kit.name, self.name()),
        }
    }

    pub(super) fn file_name(self) -> Option<&'static str> {
        self.path()?.file_name()?.to_str()
    }

    pub(crate) fn find(path: &Path) -> Option<Self> {
        let folder = folder(path.parent()?)?;
        let pad = folder.entries.iter().position(|entry| entry.path == path)?;
        Some(Self {
            kit: folder.kit,
            pad,
        })
    }

    pub(crate) fn note(self) -> u8 {
        self.kit.pads[self.pad].note
    }

    pub(crate) fn name(self) -> &'static str {
        &self.kit.pads[self.pad].name
    }

    /// The numbered name of the sound's file, which is the same before the files are written.
    pub(crate) fn file_stem(self) -> String {
        format!("{:02} {}", self.pad + 1, self.name())
    }

    pub(super) fn path(self) -> Option<&'static Path> {
        self.kit.files()?.path(self.pad)
    }

    pub(super) fn preview(self) -> (Audio, u16, Option<WavEncoding>) {
        if let Some((audio, channels)) = self.kit.files().and_then(|files| files.read(self.pad)) {
            return (audio, channels, Some(WavEncoding::Pcm24));
        }
        let (audio, channels) = self.kit.render_pad(self.pad).expect("factory catalog pad");
        (audio, channels, None)
    }

    pub(crate) fn render(self) -> (Audio, u16) {
        let (audio, channels, _) = self.preview();
        (audio, channels)
    }

    pub(crate) fn prepare(self) -> Result<PreparedAudio, String> {
        let (audio, channels) = self.render();
        PreparedAudio::stage(Arc::new(audio), channels).map_err(|error| error.to_string())
    }
}

#[derive(Clone, Copy)]
pub(crate) struct Drag {
    pub(crate) sound: Sound,
    pub(crate) stamp: Stamp,
}

impl Drag {
    pub(crate) fn import(self, ctx: &egui::Context, target: AudioImportTarget) {
        Drop {
            source: self,
            target: PreparedSampleTarget::ImportedAudio {
                target,
                name: self.sound.name().to_owned(),
            },
        }
        .enqueue(ctx);
    }

    pub(crate) fn take(ui: &egui::Ui, rect: egui::Rect) -> Option<Self> {
        if !ui.is_enabled()
            || !ui.rect_contains_pointer(rect)
            || !ui.input(|input| input.pointer.button_released(egui::PointerButton::Primary))
        {
            return None;
        }
        let source = *egui::DragAndDrop::payload::<Self>(ui.ctx())?;
        egui::DragAndDrop::clear_payload(ui.ctx());
        Some(source)
    }
}

#[derive(Clone)]
pub(crate) struct Drop {
    pub(crate) source: Drag,
    pub(crate) target: PreparedSampleTarget,
}

impl Drop {
    fn key() -> egui::Id {
        egui::Id::new("ndms-factory-sample-drop")
    }

    pub(crate) fn enqueue(self, ctx: &egui::Context) {
        ctx.data_mut(|data| data.insert_temp(Self::key(), Some(self)));
        ctx.request_repaint();
    }

    pub(crate) fn take(ctx: &egui::Context) -> Option<Self> {
        ctx.data_mut(|data| data.remove_temp::<Option<Self>>(Self::key()).flatten())
    }
}

pub(super) fn rows<'a>(
    rows: &mut Vec<Row<'a>>,
    files: &Files,
    searching: bool,
    favorites_only: bool,
    matches: impl Fn(&Entry) -> bool,
) {
    let root = Path::new(ROOT);
    let location = files.location.as_deref();
    if let Some(library) = KitLibrary::active()
        && files.mode == Mode::Tree
        && files
            .roots
            .iter()
            .any(|path| library.root().starts_with(path) || path.starts_with(library.root()))
    {
        rows.retain(|row| !library.contains_pad(row.path));
    }
    if favorites_only {
        rows.extend(FOLDERS.iter().flat_map(|folder| {
            folder
                .entries
                .iter()
                .filter(|entry| matches(entry))
                .map(|entry| Row::file(entry, 0))
        }));
    } else if files.mode == Mode::Browse {
        match location {
            None if !searching || rows_match_root(&matches) => rows.push(Row::folder(root, 0)),
            Some(path) if path == root => rows.extend(
                FOLDERS
                    .iter()
                    .filter(|folder| !searching || folder.entries.iter().any(&matches))
                    .map(|folder| Row::folder(&folder.path, 0)),
            ),
            Some(path) => {
                if let Some(folder) = folder(path) {
                    rows.extend(
                        folder
                            .entries
                            .iter()
                            .filter(|entry| matches(entry))
                            .map(|entry| Row::file(entry, 0)),
                    );
                }
            }
            None => {}
        }
    } else {
        if searching && !rows_match_root(&matches) {
            return;
        }
        rows.push(Row::folder(root, 0));
        if searching || files.expanded.contains(root) {
            for folder in FOLDERS.iter() {
                if searching && !folder.entries.iter().any(&matches) {
                    continue;
                }
                rows.push(Row::folder(&folder.path, 1));
                if searching || files.expanded.contains(&folder.path) {
                    rows.extend(
                        folder
                            .entries
                            .iter()
                            .filter(|entry| matches(entry))
                            .map(|entry| Row::file(entry, 2)),
                    );
                }
            }
        }
    }
}

fn rows_match_root(matches: &impl Fn(&Entry) -> bool) -> bool {
    FOLDERS
        .iter()
        .any(|folder| folder.entries.iter().any(matches))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn factory_sound_catalog_lists_25_kits_and_400_individually_addressable_pads() {
        let files = Files::default();
        let mut found = Vec::new();
        rows(&mut found, &files, true, false, |_| true);
        assert_eq!(found.iter().filter(|row| row.file.is_none()).count(), 26);
        let paths = found
            .iter()
            .filter(|row| row.file.is_some())
            .map(|row| {
                assert!(Sound::find(row.path).is_some());
                row.path
            })
            .collect::<std::collections::BTreeSet<_>>();
        assert_eq!(paths.len(), 400);
    }
}

#[cfg(test)]
mod file_tests;
