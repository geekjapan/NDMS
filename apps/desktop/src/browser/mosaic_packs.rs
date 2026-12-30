// SPDX-License-Identifier: AGPL-3.0-only
// The Packs folder of Nota Mosaic is adapted from Nota BrowserViewModel.cs at ea4778c2.
// Copyright (c) 2026 Nota DAW Team and contributors.

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering::Relaxed};
use std::sync::{Arc, mpsc};

use eframe::egui::{self, Context, Ui};
use ndms_session::preset::PresetPatch;
use ndms_session::{DeviceKind, PreparedFactoryMosaicPreset};

use super::audition::rows::{Item, Rows};
use super::factory_presets::{leaf, matches};
use crate::multisample::{
    PRESETS,
    saved::{self, Saved, Sources},
};
use crate::settings::Translation;
use crate::theme;
use crate::workspace_ui::project_focus;

pub(super) const MOSAIC: i32 = 17;

type Prepare =
    dyn Fn(&dyn Fn() -> bool) -> Result<PreparedFactoryMosaicPreset, String> + Send + Sync;

/// A Mosaic sound of an installed sample pack, or one that the Create multisample window saved.
/// Its samples are read when it is used.
pub(crate) struct PackPreset {
    pub(crate) name: String,
    pack: String,
    sfz: bool,
    pub(crate) patch: PresetPatch,
    prepare: Box<Prepare>,
}

impl PackPreset {
    pub(crate) fn pack(&self) -> &str {
        &self.pack
    }

    /// The name in the list of a Mosaic card.
    pub(crate) fn label(&self) -> String {
        format!("{} / {}", self.pack, self.name)
    }

    pub(crate) fn prepare(
        &self,
        cancelled: &dyn Fn() -> bool,
    ) -> Result<PreparedFactoryMosaicPreset, String> {
        (self.prepare)(cancelled)
    }
}

fn installed(samples: &Path, cancelled: &AtomicBool) -> Vec<PackPreset> {
    use crate::mcp_host::mosaic_packs::installed;

    installed::list(samples, || cancelled.load(Relaxed))
        .unwrap_or_default()
        .into_iter()
        .filter_map(|instrument| {
            Some(PackPreset {
                name: instrument.name().into(),
                pack: instrument.pack().into(),
                sfz: instrument.sfz(),
                patch: instrument.controls()?,
                prepare: Box::new(move |cancelled| instrument.prepare(cancelled)),
            })
        })
        .collect()
}

fn saved(sources: &Arc<Sources>, cancelled: &AtomicBool) -> Vec<PackPreset> {
    let presets = saved::list(sources, &|| cancelled.load(Relaxed));
    let preset = |preset: Saved| PackPreset {
        name: preset.name.clone(),
        pack: preset.folder.clone(),
        sfz: preset.sfz,
        patch: preset.patch.clone(),
        prepare: {
            let sources = sources.clone();
            Box::new(move |cancelled| preset.prepare(&sources, cancelled))
        },
    };
    presets.into_iter().map(preset).collect()
}
struct Scan {
    cancel: Arc<AtomicBool>,
    presets: mpsc::Receiver<Vec<PackPreset>>,
}

impl Scan {
    fn start(ctx: &Context, sources: Arc<Sources>) -> Option<Self> {
        let (send, presets) = mpsc::channel();
        let cancel = Arc::new(AtomicBool::new(false));
        let (cancelled, repaint) = (cancel.clone(), ctx.clone());
        std::thread::Builder::new()
            .name("browser-packs".into())
            .spawn(move || {
                let samples = sources.samples.as_deref();
                let mut presets = samples.map_or(Vec::new(), |path| installed(path, &cancelled));
                presets.extend(saved(&sources, &cancelled));
                let _ = send.send(presets);
                repaint.request_repaint();
            })
            .ok()?;
        Some(Self { cancel, presets })
    }
}

impl Drop for Scan {
    fn drop(&mut self) {
        self.cancel.store(true, Relaxed);
    }
}

/// The presets of the packs in the approved samples folder, and the saved multisamples.
#[derive(Default)]
pub(super) struct Packs {
    sources: Arc<Sources>,
    outdated: bool,
    scan: Option<Scan>,
    /// Sorted by pack and then by name.
    presets: Vec<Arc<PackPreset>>,
}

impl Packs {
    pub(super) fn rescan(&mut self) {
        self.outdated = true;
    }

    fn update(&mut self, ctx: &Context, sources: Sources) {
        if *self.sources != sources {
            self.sources = sources.into();
            self.presets.clear();
            self.outdated = true;
        }
        if std::mem::take(&mut self.outdated) {
            self.scan = Scan::start(ctx, self.sources.clone());
        }
        let Some(scan) = &self.scan else { return };
        match scan.presets.try_recv() {
            Ok(presets) => {
                self.presets = presets.into_iter().map(Arc::new).collect();
                self.presets.sort_by_cached_key(|preset| {
                    [&preset.pack, &preset.name].map(|s| s.to_lowercase())
                });
                self.scan = None;
            }
            Err(mpsc::TryRecvError::Empty) => {}
            Err(mpsc::TryRecvError::Disconnected) => self.scan = None,
        }
    }

    pub(super) fn matches(&self, terms: &[&str]) -> bool {
        self.presets
            .iter()
            .any(|preset| matches(&preset.pack, terms) || matches(&preset.name, terms))
    }

    pub(super) fn show(
        &self,
        ui: &mut Ui,
        terms: &[&str],
        target: &super::BrowserTarget<'_>,
        preview_rows: &mut Rows,
    ) -> usize {
        if !self.matches(terms) {
            return 0;
        }
        let searching = !terms.is_empty();
        let folder = |ui: &mut Ui, name: &str, show: &mut dyn FnMut(&mut Ui) -> usize| {
            let mut header = egui::CollapsingHeader::new(theme::secondary(name)).id_salt((
                "pack presets",
                name,
                searching,
            ));
            if searching {
                header = header.open(Some(true));
            }
            let response = header.show(ui, show);
            project_focus(ui, response.header_response);
            1 + response.body_returned.unwrap_or_default()
        };
        let title = Translation::shared(ui.ctx()).text("Packs").to_owned();
        ui.indent("pack presets", |ui| {
            folder(ui, &title, &mut |ui| {
                let mut rows = 0;
                for presets in self.presets.chunk_by(|a, b| a.pack == b.pack) {
                    let whole = matches(&presets[0].pack, terms);
                    let shown = |preset: &&Arc<PackPreset>| whole || matches(&preset.name, terms);
                    if !presets.iter().any(|preset| shown(&preset)) {
                        continue;
                    }
                    rows += folder(ui, &presets[0].pack, &mut |ui| {
                        let mut leaves = 0;
                        for preset in presets.iter().filter(shown) {
                            leaf(
                                ui,
                                (&preset.name, if preset.sfz { "sfz" } else { "multi" }),
                                DeviceKind::Instrument,
                                target,
                                preview_rows,
                                || super::device_drop::Source::Pack(preset.clone()),
                                Item::Pack(preset.clone()),
                            );
                            leaves += 1;
                        }
                        leaves
                    });
                }
                rows
            })
        })
        .inner
    }

    #[cfg(test)]
    pub(super) fn find(&self, name: &str) -> Option<Arc<PackPreset>> {
        self.presets
            .iter()
            .find(|preset| preset.name == name)
            .cloned()
    }
}

impl super::BrowserState {
    pub(crate) fn set_extra_mosaic_packs_folder(&mut self, folder: Option<PathBuf>) {
        self.extra_mosaic_packs = folder;
    }

    /// Follows the folders of the packs. Presets that were found since the last call are listed.
    pub(super) fn update_packs(&mut self, ctx: &Context) {
        let mut presets = Vec::new();
        if let Some(root) = self.preset_storage() {
            presets.push(root.join(PRESETS));
        }
        if let Some(extra) = &self.extra_mosaic_packs {
            presets.push(extra.clone());
        }
        let sources = Sources {
            samples: self.sample_pack_folder().cloned(),
            presets,
            approved: self.approved_folders(),
        };
        self.devices.packs.update(ctx, sources);
    }

    pub(crate) fn rescan_packs(&mut self) {
        self.devices.packs.rescan();
    }

    /// The presets under Packs, after looking for new ones.
    pub(crate) fn pack_presets(&mut self, ctx: &Context) -> &[Arc<PackPreset>] {
        self.update_packs(ctx);
        self.listed_packs()
    }

    /// The presets under Packs that the last look found.
    pub(crate) fn listed_packs(&self) -> &[Arc<PackPreset>] {
        &self.devices.packs.presets
    }
}
