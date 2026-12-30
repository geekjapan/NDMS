// SPDX-License-Identifier: AGPL-3.0-only
// Platform scan locations adapted from Nota at ea4778c2.
// Copyright (c) 2026 Nota DAW Team and contributors.

use std::{
    collections::BTreeSet,
    fs,
    path::{Path, PathBuf},
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
        mpsc::{self, Receiver, TryRecvError},
    },
    time::Duration,
};

use eframe::egui;
use ndms_plugins::BinaryFormat;
use serde::{Deserialize, Serialize};

use super::Language;

mod catalog;
pub(crate) mod registered;
pub(crate) use catalog::Store;

const FORMAT_COUNT: usize = if cfg!(target_os = "macos") { 3 } else { 2 };
const FORMATS: [BinaryFormat; FORMAT_COUNT] = [
    BinaryFormat::Vst3,
    BinaryFormat::Vst2,
    #[cfg(target_os = "macos")]
    BinaryFormat::Au,
];

#[derive(Clone, Default, PartialEq, Deserialize, Serialize)]
#[serde(default)]
pub(crate) struct Paths {
    vst3: Option<Vec<PathBuf>>,
    vst2: Option<Vec<PathBuf>>,
    au: Option<Vec<PathBuf>>,
}

#[derive(Clone, Default)]
pub(crate) struct Roots([Vec<PathBuf>; FORMAT_COUNT]);

pub(crate) struct ResolvedRoots([(Vec<PathBuf>, bool); FORMAT_COUNT]);

impl Roots {
    pub(crate) fn resolve(self) -> ResolvedRoots {
        ResolvedRoots(self.0.map(|roots| {
            let mut incomplete = false;
            let paths = roots
                .into_iter()
                .filter_map(|path| match fs::canonicalize(path) {
                    Ok(path) => Some(path),
                    Err(error) => {
                        incomplete |= error.kind() != std::io::ErrorKind::NotFound;
                        None
                    }
                })
                .collect();
            (paths, incomplete)
        }))
    }
}

impl ResolvedRoots {
    pub(crate) fn contains(&self, format: BinaryFormat, source: &Path) -> Option<bool> {
        let index = FORMATS.iter().position(|item| *item == format)?;
        let (roots, incomplete) = &self.0[index];
        let parent = source.parent()?;
        // Windows canonical paths have a verbatim prefix even when the approval does not.
        #[cfg(windows)]
        let resolved = fs::canonicalize(parent);
        #[cfg(windows)]
        let parent = match &resolved {
            Ok(parent) => parent,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Some(false),
            Err(_) => return None,
        };
        if roots.iter().any(|root| parent.starts_with(root)) {
            Some(true)
        } else if *incomplete {
            None
        } else {
            Some(false)
        }
    }
}

impl Paths {
    pub(super) fn roots(&self, state_root: Option<&Path>) -> Roots {
        Roots(FORMATS.map(|format| {
            match format {
                BinaryFormat::Vst3 => &self.vst3,
                BinaryFormat::Vst2 => &self.vst2,
                BinaryFormat::Au => &self.au,
            }
            .clone()
            .unwrap_or_else(|| defaults(format, state_root))
        }))
    }

    fn slot(&mut self, format: BinaryFormat) -> &mut Option<Vec<PathBuf>> {
        match format {
            BinaryFormat::Vst3 => &mut self.vst3,
            BinaryFormat::Vst2 => &mut self.vst2,
            BinaryFormat::Au => &mut self.au,
        }
    }
}

pub(crate) fn label(format: BinaryFormat) -> &'static str {
    match format {
        BinaryFormat::Vst3 => "VST3",
        BinaryFormat::Vst2 => "VST2",
        BinaryFormat::Au => "AU",
    }
}

fn defaults(format: BinaryFormat, state_root: Option<&Path>) -> Vec<PathBuf> {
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
    if let Some(root) = state_root.filter(|root| root.is_absolute())
        && matches!(format, BinaryFormat::Vst2 | BinaryFormat::Vst3)
    {
        let path = root.join("plugins").join(label(format));
        if !paths.contains(&path) {
            paths.push(path);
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

fn candidate(os: &str, format: BinaryFormat, path: &Path, kind: fs::FileType) -> bool {
    match format {
        BinaryFormat::Au => {
            os == "macos" && kind.is_dir() && path.extension().is_some_and(|ext| ext == "component")
        }
        // JUCE opens a .vst3 file itself only on Windows. See `getDLLFileFromBundle`.
        BinaryFormat::Vst3 => {
            (kind.is_dir() || os == "windows" && kind.is_file())
                && path.extension().is_some_and(|ext| ext == "vst3")
        }
        BinaryFormat::Vst2 => {
            let extension = match os {
                "macos" => "dylib",
                "windows" => "dll",
                _ => "so",
            };
            (kind.is_file() && path.extension().is_some_and(|ext| ext == extension))
                || (os == "macos"
                    && kind.is_dir()
                    && path.extension().is_some_and(|ext| ext == "vst"))
        }
    }
}

struct Results {
    candidates: [BTreeSet<PathBuf>; FORMAT_COUNT],
    incomplete: bool,
}

fn discover(Roots(roots): Roots, cancelled: &AtomicBool) -> Results {
    let mut results = Results {
        candidates: Default::default(),
        incomplete: false,
    };
    let mut entries_left: u32 = 32_768;
    for ((format, roots), found) in FORMATS.into_iter().zip(roots).zip(&mut results.candidates) {
        let mut pending: Vec<_> = roots.into_iter().map(|path| (path, 0)).collect();
        let mut visited = BTreeSet::new();
        while let Some((path, depth)) = pending.pop() {
            if cancelled.load(Ordering::Relaxed) {
                return results;
            }
            // Staging records the resolved parent, including aliases of a configured folder.
            #[cfg(unix)]
            let path = if depth == 0 && path.is_absolute() {
                fs::canonicalize(&path).unwrap_or(path)
            } else {
                path
            };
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
                if cancelled.load(Ordering::Relaxed) {
                    return results;
                }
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
                if candidate(std::env::consts::OS, format, &path, kind) {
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

struct Discovery {
    results: Receiver<Results>,
    cancelled: Arc<AtomicBool>,
}

impl Drop for Discovery {
    fn drop(&mut self) {
        self.cancelled.store(true, Ordering::Relaxed);
    }
}

/// What the user picked for a review.
pub(crate) enum Candidate {
    File(BinaryFormat, PathBuf),
    /// An Audio Unit that macOS supplies or checks, so no file needs a review.
    Unit(ndms_plugins::RegisteredUnit),
}

#[derive(Default)]
pub(super) struct Editor {
    selected: usize,
    units: registered::List,
    catalog: catalog::View,
    rescan: bool,
    all_formats: bool,
    scan: Option<Discovery>,
    results: Option<Results>,
    error: Option<String>,
}

impl Editor {
    pub(super) fn check_history(
        &mut self,
        ui: &mut egui::Ui,
        store: &Arc<Store>,
        roots: impl FnOnce() -> Roots,
        lang: Language,
    ) {
        self.refresh_history(ui.ctx(), store, roots);
        self.catalog.show(ui, store, lang);
    }

    /// Checks the saved scans against their files without drawing anything.
    pub(super) fn refresh_history(
        &mut self,
        ctx: &egui::Context,
        store: &Arc<Store>,
        roots: impl FnOnce() -> Roots,
    ) {
        self.catalog.poll(ctx, store, roots, self.rescan);
    }

    pub(super) fn ready(&self) -> bool {
        self.catalog.ready()
    }

    pub(super) fn previous(
        &self,
    ) -> impl Iterator<Item = (&ndms_plugins::PluginDescriptor, &Path)> {
        self.catalog.history.records.values().flat_map(|record| {
            record
                .plugins
                .iter()
                .map(|plugin| (plugin, record.source.as_path()))
        })
    }

    pub(super) fn search(&mut self, roots: Roots, lang: Language, rescan: bool) {
        self.catalog = catalog::View::default();
        self.rescan = rescan;
        self.scan = None;
        let (sender, receiver) = mpsc::channel();
        let cancelled = Arc::new(AtomicBool::new(false));
        let cancellation = Arc::clone(&cancelled);
        self.error = None;
        self.results = None;
        if cfg!(target_os = "macos") {
            self.units.search(registered::installed);
        }
        match std::thread::Builder::new()
            .name("ndms-plugin-discovery".into())
            .spawn(move || {
                let _ = sender.send(discover(roots, &cancellation));
            }) {
            Ok(_) => {
                self.scan = Some(Discovery {
                    results: receiver,
                    cancelled,
                });
            }
            Err(_) => self.error = Some(lang.text("The folder scan stopped.").into()),
        }
    }

    pub(super) fn show(
        &mut self,
        ui: &mut egui::Ui,
        lang: Language,
        paths: &mut Paths,
        can_review: bool,
        state_root: Option<&Path>,
    ) -> Option<Candidate> {
        let file = self.show_files(ui, lang, paths, can_review, state_root);
        let unit = self.units.show(ui, lang, can_review);
        unit.map(|unit| match unit.source {
            ndms_plugins::UnitSource::Bundle(path) => Candidate::File(BinaryFormat::Au, path),
            _ => Candidate::Unit(unit),
        })
        .or(file.map(|(format, path)| Candidate::File(format, path)))
    }

    fn show_files(
        &mut self,
        ui: &mut egui::Ui,
        lang: Language,
        paths: &mut Paths,
        can_review: bool,
        state_root: Option<&Path>,
    ) -> Option<(BinaryFormat, PathBuf)> {
        let tr = |label| lang.text(label);
        ui.strong(tr("Plug-in scan folders"));
        ui.horizontal(|ui| {
            for (index, format) in FORMATS.into_iter().enumerate() {
                ui.selectable_value(&mut self.selected, index, label(format));
            }
        });
        let format = FORMATS[self.selected];
        let standard = defaults(format, state_root);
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
                && let Some(path) = crate::chooser::FileDialog::new()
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
            match scan.results.try_recv() {
                Ok(_) if scan.cancelled.load(Ordering::Relaxed) => {
                    self.scan = None;
                }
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
                egui::Button::new(tr("Find plug-in candidates")),
            )
            .clicked()
        {
            self.search(paths.roots(state_root), lang, false);
            ui.ctx().request_repaint_after(Duration::from_millis(50));
        }
        if let Some(scan) = &self.scan {
            ui.horizontal(|ui| {
                ui.spinner();
                if ui
                    .add_enabled(
                        !scan.cancelled.load(Ordering::Relaxed),
                        egui::Button::new(tr("Cancel folder search")),
                    )
                    .clicked()
                {
                    scan.cancelled.store(true, Ordering::Relaxed);
                    self.error = Some(tr("The folder search was cancelled.").into());
                }
            });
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
        if !self.catalog.ready() {
            return None;
        }
        ui.horizontal_wrapped(|ui| {
            ui.checkbox(&mut self.all_formats, tr("All formats"));
            for (format, paths) in FORMATS.into_iter().zip(&results.candidates) {
                ui.weak(format!("{} {}", label(format), paths.len()));
            }
        });
        let mut skipped = 0;
        let mut found = Vec::new();
        for (kind, paths) in FORMATS.into_iter().zip(&results.candidates) {
            if kind != format && !self.all_formats {
                continue;
            }
            for path in paths {
                if !self.rescan
                    && self
                        .catalog
                        .history
                        .records
                        .get(path)
                        .is_some_and(|entry| entry.failed)
                {
                    skipped += 1;
                } else {
                    found.push((kind, path));
                }
            }
        }
        if skipped > 0 {
            ui.weak(format!(
                "{} {skipped}",
                tr("Previous failures skipped. Rescan to retry.")
            ));
        }
        if found.is_empty() {
            if skipped == 0 {
                ui.weak(tr("No plug-in candidates found."));
            }
            return None;
        }
        ui.weak(tr("Review each binary before scanning it."));
        let mut selected = None;
        let row_height = ui.spacing().interact_size.y;
        egui::ScrollArea::vertical()
            .id_salt("discovered-plugins")
            .max_height(120.0)
            .show_rows(ui, row_height, found.len(), |ui, rows| {
                for &(kind, path) in &found[rows] {
                    ui.push_id(path, |ui| {
                        let name = path
                            .file_name()
                            .unwrap_or(path.as_os_str())
                            .to_string_lossy();
                        let mut button = format!("{} · {name}", tr("Review binary"));
                        if self.all_formats {
                            button.push_str(" · ");
                            button.push_str(label(kind));
                        }
                        if ui
                            .add_enabled(can_review, egui::Button::new(button).truncate())
                            .on_disabled_hover_text(tr(
                                "Open a project or wait for the current binary scan to finish.",
                            ))
                            .on_hover_text(path.display().to_string())
                            .clicked()
                        {
                            selected = Some((kind, path.clone()));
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
    fn f1715_new_profiles_open_editors_on_insert_and_keep_a_saved_choice() {
        let mut storage = Store::default();
        storage.set_string("preferences", "(classic:true)".into());
        let mut profile = Preferences::load(Some(&storage));
        let default = !cfg!(target_os = "linux");
        assert_eq!(profile.open_plugin_editor_on_insert, default);
        profile.open_plugin_editor_on_insert = !default;
        eframe::set_value(&mut storage, "preferences", &profile);
        let restored = Preferences::load(Some(&storage));
        assert_eq!(restored.open_plugin_editor_on_insert, !default);
    }

    #[test]
    fn f1706_picture_and_editor_choices_are_independent_and_persistent() {
        let mut storage = Store::default();
        storage.set_string("preferences", "(classic:true)".into());
        let mut profile = Preferences::load(Some(&storage));
        assert!(!profile.save_plugin_card_pictures);
        for (open, capture) in [(true, false), (false, true), (true, true), (false, false)] {
            profile.open_plugin_editor_on_insert = open;
            profile.save_plugin_card_pictures = capture;
            eframe::set_value(&mut storage, "preferences", &profile);
            profile = Preferences::load(Some(&storage));
            assert_eq!(profile.open_plugin_editor_on_insert, open);
            assert_eq!(profile.save_plugin_card_pictures, capture);
        }
    }

    #[test]
    fn plugin_scan_profile_keeps_removed_defaults_and_custom_paths_per_format() {
        let scratch = tempfile::tempdir().unwrap();
        let custom = scratch.path().join("custom");
        let standard = scratch.path().join("standard");
        let mut storage = Store::default();
        storage.set_string("preferences", "(classic:true)".into());
        let mut profile = Preferences::load(Some(&storage));
        assert!(profile.plugin_scan_paths.vst3.is_none());
        profile.plugin_scan_paths.vst3 = Some(vec![custom.clone()]);
        profile.plugin_scan_paths.vst2 = Some(Vec::new());

        eframe::set_value(&mut storage, "preferences", &profile);
        let mut restored = Preferences::load(Some(&storage));
        let paths = restored.plugin_scan_paths.vst3.as_mut().unwrap();
        assert_eq!(paths, std::slice::from_ref(&custom));
        restore(paths, std::slice::from_ref(&standard));
        restore(paths, std::slice::from_ref(&standard));
        assert_eq!(paths, &[custom, standard]);
        assert_eq!(restored.plugin_scan_paths.vst2, Some(Vec::new()));
    }

    #[test]
    fn plugin_scan_only_retains_coverage_under_configured_format_roots() {
        let scratch = tempfile::tempdir().unwrap();
        let old = scratch.path().join("removed");
        let active = scratch.path().join("active");
        fs::create_dir(&old).unwrap();
        fs::create_dir(&active).unwrap();
        let old = old.canonicalize().unwrap();
        let active = active.canonicalize().unwrap();
        let paths = Paths {
            vst3: Some(vec![active.clone()]),
            vst2: Some(vec![old.clone()]),
            au: Some(Vec::new()),
        };
        let scope = paths.roots(None).resolve();
        assert_eq!(
            scope.contains(BinaryFormat::Vst3, &active.join("Fixture.vst3")),
            Some(true)
        );
        assert_eq!(
            scope.contains(BinaryFormat::Vst3, &old.join("Fixture.vst3")),
            Some(false)
        );
        assert_eq!(
            scope.contains(BinaryFormat::Vst2, &old.join("Fixture.dll")),
            Some(true)
        );
        assert_eq!(
            scope.contains(
                BinaryFormat::Vst3,
                &scratch.path().join("active-other/Fixture.vst3")
            ),
            Some(false)
        );
    }

    #[test]
    fn f0033_a_single_file_vst3_is_found_only_on_windows() {
        let scratch = tempfile::tempdir().unwrap();
        let file = scratch.path().join("Single.vst3");
        let folder = scratch.path().join("Bundle.vst3");
        fs::write(&file, b"fixture").unwrap();
        fs::create_dir(&folder).unwrap();
        for os in ["windows", "macos", "linux"] {
            let found = |path: &Path| {
                let kind = fs::symlink_metadata(path).unwrap().file_type();
                candidate(os, BinaryFormat::Vst3, path, kind)
            };
            assert!(found(&folder), "{os}");
            assert_eq!(found(&file), os == "windows", "{os}");
        }
    }

    #[test]
    fn plugin_scan_discovery_filters_nested_candidates_without_opening_bundles() {
        let scratch = tempfile::tempdir().unwrap();
        let root = scratch.path().join("root");
        fs::create_dir(&root).unwrap();
        #[cfg(unix)]
        let root = root.canonicalize().unwrap();
        let nested = root.join("nested");
        let bundle = nested.join("実験.vst3");
        fs::create_dir_all(bundle.join("should-not-discover.vst3")).unwrap();
        #[cfg(not(windows))]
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
        let results = discover(
            Roots([
                vec![root.clone(), nested],
                vec![root.clone()],
                #[cfg(target_os = "macos")]
                vec![root],
            ]),
            &AtomicBool::new(false),
        );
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
