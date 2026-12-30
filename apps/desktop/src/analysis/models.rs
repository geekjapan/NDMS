// SPDX-License-Identifier: AGPL-3.0-only
// Model rows adapted from Nota PreferencesWindow.Models.cs at ea4778c2.
// Copyright (c) 2026 Nota DAW Team and contributors. See AUTHORS.

mod download;
mod store;
#[cfg(test)]
mod tests;
mod view;

use std::path::{Path, PathBuf};

use eframe::egui::Context;
use ndms_analysis::{AssetStatus, Model, lilt::DecoderPair};

use super::{AnalysisPanel, Assets, Completed, Selection, Task};
pub(super) use store::Inventory;
use store::{Package, Store};

#[derive(Default)]
pub(super) struct Manager {
    pub(super) visible: bool,
    store: Option<Store>,
    restore: bool,
    installed: Inventory,
    pending: Option<Change>,
    identities: [(String, String); 2],
    confirmed: bool,
}

pub(super) struct Import {
    model: Package,
    pair: Option<DecoderPair>,
    folder: PathBuf,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Change {
    Inspect,
    Install,
    Download(Package),
    Remove(Package),
}

impl Change {
    pub(super) fn label(self) -> &'static str {
        match self {
            Self::Inspect => "Checking installed models",
            Self::Install => "Installing verified local files",
            Self::Download(_) => "Downloading model files",
            Self::Remove(_) => "Removing managed files",
        }
    }
}

fn package(model: Model) -> Package {
    match model {
        Model::BasicPitch => Package::Pitch,
        Model::HtDemucs => Package::Stems,
    }
}

impl Manager {
    /// Whether the download of a model waits for the answer of the user.
    pub(super) fn asks_for(&self, model: Model) -> bool {
        self.visible && self.pending == Some(Change::Download(package(model)))
    }

    pub(super) fn close(&mut self) {
        self.visible = false;
        self.pending = None;
        self.confirmed = false;
    }

    fn pair(&self) -> Option<DecoderPair> {
        self.installed
            .pair
            .clone()
            .or_else(DecoderPair::configured)
            .or_else(|| {
                let [(v, a), (e, b)] = &self.identities;
                DecoderPair::from_provider([(v, a), (e, b)])
            })
    }

    fn active(&self, assets: &Assets) -> bool {
        self.store
            .as_ref()
            .is_some_and(|store| assets.folder == store.folder)
    }
}

impl AnalysisPanel {
    pub(crate) fn new(state_root: Option<&Path>) -> Self {
        let mut panel = Self::default();
        panel.models.store = state_root.map(Store::new);
        panel.models.restore = panel.models.store.as_ref().is_some_and(Store::exists);
        panel
    }

    pub(crate) fn show_model_manager(&mut self) {
        self.models.visible = true;
        self.models.pending = None;
    }

    pub(super) fn restore_models(&mut self, ctx: &Context) {
        if self.models.restore && self.worker.is_none() && self.dialog.is_none() {
            self.models.restore = false;
            self.check_installed(ctx);
        }
    }

    fn check_installed(&mut self, ctx: &Context) {
        if let Some(store) = self.models.store.clone() {
            self.start(ctx, Task::Manage(Change::Inspect), move |job| {
                store
                    .inspect(job)
                    .map(|installed| Completed::Managed(Box::new(installed)))
            });
        }
    }

    pub(super) fn apply_models(&mut self, installed: Inventory, task: Task) {
        let Some(store) = &self.models.store else {
            return;
        };
        let assets = (!installed.status.is_empty()).then(|| Assets {
            folder: store.folder.clone(),
            runtime: Some(installed.status(Package::Runtime)),
            pitch: installed.status(Package::Pitch),
            demucs: installed.status(Package::Stems),
            lilt: installed
                .status
                .get(&Package::Lilt)
                .map(|status| [*status; 2]),
        });
        let managed = self
            .assets
            .as_ref()
            .is_some_and(|active| self.models.active(active));
        if managed || (assets.is_some() && !matches!(task, Task::Manage(Change::Remove(_)))) {
            self.invalidate_model_sharing();
            self.assets = assets;
        }
        self.models.installed = installed;
        self.models.pending = None;
        self.models.confirmed = false;
    }

    pub(super) fn install_model(&mut self, ctx: &Context, import: Import) {
        let Some(store) = self.models.store.clone() else {
            return;
        };
        if import.model == Package::Lilt
            && DecoderPair::configured().is_none()
            && (!self.models.confirmed
                || import.pair.is_none()
                || import.pair != self.models.pair())
        {
            self.error = Some("Confirm both provider identities before installing LILT.".into());
            return;
        }
        let inventory = self.models.installed.clone();
        self.start(ctx, Task::Manage(Change::Install), move |job| {
            let installed =
                store.install(&inventory, import.model, import.pair, &import.folder, job)?;
            Ok(Completed::Managed(Box::new(installed)))
        });
    }

    fn download_model(
        &mut self,
        ctx: &Context,
        package: Package,
        open: impl FnMut(&str) -> Result<Box<dyn std::io::Read>, String> + Send + 'static,
    ) {
        let Some(store) = self.models.store.clone() else {
            return;
        };
        let change = Change::Download(package);
        if self.worker.is_some() || self.models.pending != Some(change) {
            return;
        }
        self.models.pending = None;
        let inventory = self.models.installed.clone();
        self.start(ctx, Task::Manage(change), move |job| {
            let installed = store.download(&inventory, package, open, job)?;
            Ok(Completed::Managed(Box::new(installed)))
        });
    }

    fn remove_model(&mut self, ctx: &Context, package: Package) {
        let Some(store) = self.models.store.clone() else {
            return;
        };
        let inventory = self.models.installed.clone();
        self.models.pending = None;
        if self
            .assets
            .as_ref()
            .is_some_and(|assets| self.models.active(assets))
        {
            self.revoke_model_sharing();
        }
        self.start(ctx, Task::Manage(Change::Remove(package)), move |job| {
            let installed = store.remove(&inventory, package, job)?;
            Ok(Completed::Managed(Box::new(installed)))
        });
    }

    fn removing(&self, package: Package) -> bool {
        matches!(
            self.worker.as_ref().map(|w| w.task),
            Some(Task::Manage(Change::Remove(active))) if active == package
        )
    }

    pub(super) fn manual_search_status(&self) -> AssetStatus {
        self.models.installed.status(Package::Manual)
    }

    pub(crate) fn installed_search_folder(&self) -> Option<&Path> {
        let installed = &self.models.installed;
        (!self.removing(Package::Manual)
            && installed.status(Package::Manual) == AssetStatus::Verified
            && installed.status(Package::Runtime) == AssetStatus::Verified)
            .then_some(self.models.store.as_ref()?.folder.as_path())
    }

    pub(super) fn lilt_pair(&self) -> Option<DecoderPair> {
        if self.models.active(self.assets.as_ref()?) {
            if self.removing(Package::Lilt) {
                return None;
            }
            return self.models.installed.pair.clone();
        }
        DecoderPair::configured()
    }
}
