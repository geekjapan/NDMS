// SPDX-License-Identifier: AGPL-3.0-only
// Platform scan locations adapted from Nota at ea4778c2.
// Copyright (c) 2026 Nota DAW Team and contributors.

use std::{
    collections::BTreeSet,
    fs,
    path::{Path, PathBuf},
    sync::mpsc::{self, Receiver, TryRecvError},
    time::Duration,
};

use eframe::egui;
use ndms_plugins::BinaryFormat;
use serde::{Deserialize, Serialize};

use super::Language;

const FORMAT_COUNT: usize = if cfg!(target_os = "macos") { 3 } else { 2 };
const FORMATS: [BinaryFormat; FORMAT_COUNT] = [
    BinaryFormat::Vst3,
    BinaryFormat::Vst2,
    #[cfg(target_os = "macos")]
    BinaryFormat::Au,
];

#[derive(Clone, Default, Deserialize, Serialize)]
#[serde(default)]
pub(crate) struct Paths {
    vst3: Option<Vec<PathBuf>>,
    vst2: Option<Vec<PathBuf>>,
    au: Option<Vec<PathBuf>>,
}

impl Paths {
    fn slot(&mut self, format: BinaryFormat) -> &mut Option<Vec<PathBuf>> {
        match format {
            BinaryFormat::Vst3 => &mut self.vst3,
            BinaryFormat::Vst2 => &mut self.vst2,
            BinaryFormat::Au => &mut self.au,
        }
    }
}

fn label(format: BinaryFormat) -> &'static str {
    match format {
        BinaryFormat::Vst3 => "VST3",
        BinaryFormat::Vst2 => "VST2",
        BinaryFormat::Au => "AU",
    }
}

fn defaults(format: BinaryFormat) -> Vec<PathBuf> {
    let mut paths = Vec::new();
    let home = || std::env::var_os(if cfg!(windows) { "USERPROFILE" } else { "HOME" });
    let mut add = |base: Option<std::ffi::OsString>, relative: &str| {
        if let Some(base) = base {
            let path = PathBuf::from(base).join(relative);
            if path.is_absolute() && !paths.contains(&path) {
                paths.push(path);
            }
        }
    };
    match (std::env::consts::OS, format) {
        ("macos", format) => {
            let relative = match format {
                BinaryFormat::Vst3 => "Library/Audio/Plug-Ins/VST3",
                BinaryFormat::Vst2 => "Library/Audio/Plug-Ins/VST",
                BinaryFormat::Au => "Library/Audio/Plug-Ins/Components",
            };
            add(home(), relative);
            add(Some("/".into()), relative);
        }
        ("windows", BinaryFormat::Vst3) => {
            add(std::env::var_os("CommonProgramFiles"), "VST3");
            add(std::env::var_os("LOCALAPPDATA"), "Programs/Common/VST3");
        }
        ("windows", BinaryFormat::Vst2) => {
            let program_files = std::env::var_os("ProgramFiles");
            add(program_files.clone(), "Steinberg/VstPlugins");
            add(program_files, "VstPlugins");
            add(std::env::var_os("CommonProgramFiles"), "VST2");
        }
        (_, format) => {
            let folder = match format {
                BinaryFormat::Vst3 => "vst3",
                BinaryFormat::Vst2 => "vst",
                BinaryFormat::Au => return paths,
            };
            add(home(), &format!(".{folder}"));
            add(Some("/usr/local/lib".into()), folder);
            add(Some("/usr/lib".into()), folder);
        }
    }
    if format == BinaryFormat::Vst2
        && let Some(value) = std::env::var_os("VST_PATH")
    {
        for path in std::env::split_paths(&value) {
            add(Some(path.into_os_string()), "");
        }
    }
    paths
}

fn restore(paths: &mut Vec<PathBuf>, defaults: &[PathBuf]) {
    for path in defaults {
        if !paths.contains(path) {
            paths.push(path.clone());
        }
    }
}

fn candidate(format: BinaryFormat, path: &Path, kind: fs::FileType) -> bool {
    match format {
        BinaryFormat::Au => {
            cfg!(target_os = "macos")
                && kind.is_dir()
                && path.extension().is_some_and(|ext| ext == "component")
        }
        BinaryFormat::Vst3 => kind.is_dir() && path.extension().is_some_and(|ext| ext == "vst3"),
        BinaryFormat::Vst2 => {
            let extension = match std::env::consts::OS {
                "macos" => "dylib",
                "windows" => "dll",
                _ => "so",
            };
            (kind.is_file() && path.extension().is_some_and(|ext| ext == extension))
                || (cfg!(target_os = "macos")
                    && kind.is_dir()
                    && path.extension().is_some_and(|ext| ext == "vst"))
        }
    }
}

struct Results {
    candidates: [BTreeSet<PathBuf>; FORMAT_COUNT],
    incomplete: bool,
}

fn discover(roots: [Vec<PathBuf>; FORMAT_COUNT]) -> Results {
    let mut results = Results {
        candidates: Default::default(),
        incomplete: false,
    };
    let mut entries_left: u32 = 32_768;
    for ((format, roots), found) in FORMATS.into_iter().zip(roots).zip(&mut results.candidates) {
        let mut pending: Vec<_> = roots.into_iter().map(|path| (path, 0)).collect();
        let mut visited = BTreeSet::new();
        while let Some((path, depth)) = pending.pop() {
            if !path.is_absolute() || !visited.insert(path.clone()) {
                continue;
            }
            if depth > 24 {
                results.incomplete = true;
                continue;
            }
            let entries = match fs::read_dir(path) {
                Ok(entries) => entries,
                Err(error) if error.kind() == std::io::ErrorKind::NotFound && depth == 0 => {
                    continue;
                }
                Err(_) => {
                    results.incomplete = true;
                    continue;
                }
            };
            for entry in entries {
                let Some(remaining) = entries_left.checked_sub(1) else {
                    results.incomplete = true;
                    return results;
                };
                entries_left = remaining;
                let Ok(entry) = entry else {
                    results.incomplete = true;
                    continue;
                };
                let path = entry.path();
                let Ok(kind) = entry.file_type() else {
                    results.incomplete = true;
                    continue;
                };
                if candidate(format, &path, kind) {
                    found.insert(path);
                } else if kind.is_dir()
                    && path
                        .extension()
                        .is_none_or(|ext| ext != "vst3" && ext != "vst" && ext != "component")
                {
                    pending.push((path, depth + 1));
                }
            }
        }
    }
    results
}

#[derive(Default)]
pub(super) struct Editor {
    selected: usize,
    scan: Option<Receiver<Results>>,
    results: Option<Results>,
    error: Option<String>,
}

impl Editor {
    pub(super) fn show(
        &mut self,
        ui: &mut egui::Ui,
        lang: Language,
        paths: &mut Paths,
        can_review: bool,
    ) -> Option<(BinaryFormat, PathBuf)> {
        let tr = |label| lang.text(label);
        ui.strong(tr("Plug-in scan folders"));
        ui.horizontal(|ui| {
            for (index, format) in FORMATS.into_iter().enumerate() {
                ui.selectable_value(&mut self.selected, index, label(format));
            }
        });
        let format = FORMATS[self.selected];
        let standard = defaults(format);
        let slot = paths.slot(format);
        let mut folders = slot.clone().unwrap_or_else(|| standard.clone());
        let mut changed = false;
        let mut remove = None;
        for (index, path) in folders.iter().enumerate() {
            ui.push_id(index, |ui| {
                let path_label = path.display().to_string();
                ui.horizontal(|ui| {
                    if ui
                        .add_enabled(
                            self.scan.is_none(),
                            egui::Button::new(tr("Remove scan folder")),
                        )
                        .on_hover_text(&path_label)
                        .clicked()
                    {
                        remove = Some(index);
                    }
                    if standard.contains(path) {
                        ui.weak(tr("Default"));
                    }
                    ui.add(egui::Label::new(&path_label).truncate())
                        .on_hover_text(path_label);
                });
            });
        }
        if let Some(index) = remove {
            folders.remove(index);
            changed = true;
        }
        ui.horizontal_wrapped(|ui| {
            if ui
                .add_enabled(self.scan.is_none(), egui::Button::new(tr("Add folder…")))
                .clicked()
                && let Some(path) = rfd::FileDialog::new()
                    .set_title(tr("Choose a plug-in scan folder"))
                    .pick_folder()
                && path.is_absolute()
                && !folders.contains(&path)
            {
                folders.push(path);
                changed = true;
            }
            if ui
                .add_enabled(
                    self.scan.is_none(),
                    egui::Button::new(tr("Restore scan defaults")),
                )
                .clicked()
            {
                restore(&mut folders, &standard);
                changed = true;
            }
        });
        if changed {
            *slot = Some(folders);
            self.scan = None;
            self.results = None;
            self.error = None;
        }

        if let Some(scan) = &self.scan {
            match scan.try_recv() {
                Ok(results) => {
                    self.results = Some(results);
                    self.scan = None;
                }
                Err(TryRecvError::Empty) => {
                    ui.ctx().request_repaint_after(Duration::from_millis(50))
                }
                Err(TryRecvError::Disconnected) => {
                    self.error = Some(tr("The folder scan stopped.").into());
                    self.scan = None;
                }
            }
        }
        if ui
            .add_enabled(
                self.scan.is_none(),
                egui::Button::new(tr("Rescan plug-ins")),
            )
            .clicked()
        {
            let roots = FORMATS.map(|format| {
                paths
                    .slot(format)
                    .clone()
                    .unwrap_or_else(|| defaults(format))
            });
            let (sender, receiver) = mpsc::channel();
            self.error = None;
            self.results = None;
            match std::thread::Builder::new()
                .name("ndms-plugin-discovery".into())
                .spawn(move || {
                    let _ = sender.send(discover(roots));
                }) {
                Ok(_) => {
                    self.scan = Some(receiver);
                    ui.ctx().request_repaint_after(Duration::from_millis(50));
                }
                Err(error) => self.error = Some(error.to_string()),
            }
        }
        if self.scan.is_some() {
            ui.spinner();
        }
        if let Some(error) = self.error.as_ref() {
            ui.label(error);
        }
        let results = self.results.as_ref()?;
        if results.incomplete {
            ui.weak(tr(
                "Some folders could not be searched within the scan limits.",
            ));
        }
        let found = &results.candidates[self.selected];
        if found.is_empty() {
            ui.weak(tr("No plug-in candidates found."));
        } else {
            ui.weak(tr("Review each binary before scanning it."));
        }
        let mut selected = None;
        let found: Vec<_> = found.iter().collect();
        let row_height = ui.spacing().interact_size.y;
        egui::ScrollArea::vertical()
            .id_salt("discovered-plugins")
            .max_height(120.0)
            .show_rows(ui, row_height, found.len(), |ui, rows| {
                for path in &found[rows] {
                    ui.push_id(path, |ui| {
                        let name = path
                            .file_name()
                            .unwrap_or(path.as_os_str())
                            .to_string_lossy();
                        if ui
                            .add_enabled(
                                can_review,
                                egui::Button::new(format!("{} · {name}", tr("Review binary")))
                                    .truncate(),
                            )
                            .on_disabled_hover_text(tr(
                                "Open a project or wait for the current binary scan to finish.",
                            ))
                            .on_hover_text(path.display().to_string())
                            .clicked()
                        {
                            selected = Some((format, (*path).clone()));
                        }
                    });
                }
            });
        selected
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::settings::{Preferences, tests::Store};
    use eframe::Storage;

    #[test]
    fn plugin_scan_profile_keeps_removed_defaults_and_custom_paths_per_format() {
        let scratch = tempfile::tempdir().unwrap();
        let custom = scratch.path().join("custom");
        let standard = scratch.path().join("standard");
        let mut storage = Store::default();
        storage.set_string("preferences", "(classic:true)".into());
        let mut profile = Preferences::load(Some(&storage));
        assert!(!profile.open_plugin_editor_on_insert);
        assert!(profile.plugin_scan_paths.vst3.is_none());
        profile.open_plugin_editor_on_insert = true;
        profile.plugin_scan_paths.vst3 = Some(vec![custom.clone()]);
        profile.plugin_scan_paths.vst2 = Some(Vec::new());

        eframe::set_value(&mut storage, "preferences", &profile);
        let mut restored = Preferences::load(Some(&storage));
        assert!(restored.open_plugin_editor_on_insert);
        let paths = restored.plugin_scan_paths.vst3.as_mut().unwrap();
        assert_eq!(paths, std::slice::from_ref(&custom));
        restore(paths, std::slice::from_ref(&standard));
        restore(paths, std::slice::from_ref(&standard));
        assert_eq!(paths, &[custom, standard]);
        assert_eq!(restored.plugin_scan_paths.vst2, Some(Vec::new()));
    }

    #[test]
    fn plugin_scan_discovery_filters_nested_candidates_without_opening_bundles() {
        let scratch = tempfile::tempdir().unwrap();
        let root = scratch.path().join("root");
        let nested = root.join("nested");
        let bundle = nested.join("実験.vst3");
        fs::create_dir_all(bundle.join("should-not-discover.vst3")).unwrap();
        fs::write(nested.join("not-a-bundle.vst3"), b"fixture").unwrap();
        let extension = if cfg!(target_os = "macos") {
            "dylib"
        } else if cfg!(windows) {
            "dll"
        } else {
            "so"
        };
        let binary = nested.join("non-executable").with_extension(extension);
        fs::write(&binary, b"fixture").unwrap();
        fs::write(bundle.join("inside").with_extension(extension), b"fixture").unwrap();
        #[cfg(unix)]
        std::os::unix::fs::symlink(&bundle, nested.join("alias.vst3")).unwrap();

        #[cfg(target_os = "macos")]
        let (vst_bundle, au_bundle) = {
            let vst_bundle = nested.join("Instrument.vst");
            let au_bundle = nested.join("Instrument.component");
            fs::create_dir(&vst_bundle).unwrap();
            fs::create_dir(&au_bundle).unwrap();
            (vst_bundle, au_bundle)
        };
        let results = discover([
            vec![root.clone(), nested],
            vec![root.clone()],
            #[cfg(target_os = "macos")]
            vec![root],
        ]);
        assert!(!results.incomplete);
        assert_eq!(
            results.candidates,
            [
                BTreeSet::from([bundle]),
                BTreeSet::from([
                    binary,
                    #[cfg(target_os = "macos")]
                    vst_bundle,
                ]),
                #[cfg(target_os = "macos")]
                BTreeSet::from([au_bundle]),
            ]
        );
    }
}
