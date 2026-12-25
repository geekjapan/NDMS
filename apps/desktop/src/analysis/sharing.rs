// SPDX-License-Identifier: AGPL-3.0-only

use std::{
    hash::{BuildHasher, RandomState},
    io,
};

use eframe::egui::{self, Ui};
use ndms_analysis::{Model, ONNX_ENABLED, runtime_pin};
use ndms_mcp::{
    ApprovedModelInventory, ApprovedSample, ApprovedSampleCatalog, McpServer, SampleKind,
    TempoSource,
};

use super::{AnalysisPanel, jobs::SampleProfile};

#[derive(Clone, Copy, Default, PartialEq, Eq)]
enum Grant {
    #[default]
    Off,
    Published,
    Withdraw,
}

impl Grant {
    fn withdraw(&mut self) {
        if *self == Self::Published {
            *self = Self::Withdraw;
        }
    }
}

#[derive(Default)]
pub(super) struct Sharing {
    models: Grant,
    samples: Grant,
    error: Option<String>,
}

impl AnalysisPanel {
    pub(crate) fn mcp_sharing(&mut self, ui: &mut Ui, server: &mut McpServer) {
        let models = server.has_toolset("ai") && ONNX_ENABLED && runtime_pin().is_some();
        let samples = server.has_toolset("library");
        if !models && !samples {
            return;
        }
        ui.separator();
        ui.strong("Share audio analysis with local MCP clients");
        if models {
            ui.label("Models share the pinned names, features, installed status, and required download sizes.");
            ui.horizontal_wrapped(|ui| {
                if self.sharing.models == Grant::Published {
                    ui.label("Model status shared");
                    if ui.button("Revoke model status").clicked() {
                        self.revoke_model_sharing();
                    }
                } else if self.model_inventory().is_some() {
                    if ui.button("Share model status").clicked() {
                        self.sharing.error =
                            self.share_models(server).err().map(|err| err.to_string());
                    }
                } else {
                    ui.label("Verify a local runtime and model in Audio analysis.");
                }
            });
        }
        if samples {
            ui.label("Candidates share generated IDs, labels, and durations. Similarity uses their timbre profiles.");
            if let Some(profiles) = &self.latest_samples {
                ui.collapsing(
                    format!("{} candidates from the last comparison", profiles.len()),
                    |ui| {
                        egui::ScrollArea::vertical()
                            .id_salt("mcp-sample-share-labels")
                            .max_height(132.0)
                            .show(ui, |ui| {
                                for (index, profile) in profiles.iter().enumerate() {
                                    ui.label(format!(
                                        "{} · {} · {:.3} s",
                                        shared_name(index),
                                        profile.name,
                                        profile.duration_sec
                                    ));
                                }
                            });
                    },
                );
            }
            ui.horizontal_wrapped(|ui| {
                if self.sharing.samples == Grant::Published {
                    ui.label("Candidates shared");
                    if ui.button("Revoke candidates").clicked() {
                        self.revoke_sample_sharing();
                    }
                } else if self.latest_samples.is_some() {
                    if ui.button("Share candidates").clicked() {
                        self.sharing.error =
                            self.share_samples(server).err().map(|err| err.to_string());
                    }
                } else {
                    ui.label("Compare local samples in Audio analysis to prepare candidates.");
                }
            });
        }
        if let Err(error) = self.sync_mcp(server) {
            self.sharing.error = Some(error.to_string());
        }
        if let Some(error) = &self.sharing.error {
            ui.colored_label(crate::theme::DANGER, error);
        }
    }

    /// Forget grants once their local MCP server has been stopped.
    pub(crate) fn clear_mcp(&mut self) {
        self.sharing = Sharing::default();
    }

    pub(crate) fn sync_mcp(&mut self, server: &mut McpServer) -> io::Result<()> {
        self.poll_worker();
        if self.sharing.models == Grant::Withdraw {
            server.set_model_inventory(None)?;
            self.sharing.models = Grant::Off;
        }
        if self.sharing.samples == Grant::Withdraw {
            server.set_sample_catalog(None)?;
            self.sharing.samples = Grant::Off;
        }
        Ok(())
    }

    pub(super) fn invalidate_model_sharing(&mut self) {
        self.assets = None;
        self.revoke_model_sharing();
    }

    pub(super) fn invalidate_sample_sharing(&mut self) {
        self.latest_samples = None;
        self.revoke_sample_sharing();
    }

    pub(super) fn revoke_model_sharing(&mut self) {
        self.sharing.models.withdraw();
        self.sharing.error = None;
    }

    pub(super) fn revoke_sample_sharing(&mut self) {
        self.sharing.samples.withdraw();
        self.sharing.error = None;
    }

    fn model_inventory(&self) -> Option<ApprovedModelInventory> {
        let assets = self.assets.as_ref()?;
        (assets.ready(Model::BasicPitch) || assets.ready(Model::HtDemucs)).then_some(
            ApprovedModelInventory {
                runtime: assets.runtime?,
                basic_pitch: assets.pitch,
                ht_demucs: assets.demucs,
            },
        )
    }

    pub(super) fn share_models(&mut self, server: &mut McpServer) -> io::Result<()> {
        let inventory = self
            .model_inventory()
            .ok_or_else(|| io::Error::other("Verify a local runtime and model first"))?;
        server.set_model_inventory(Some(inventory))?;
        self.sharing.models = Grant::Published;
        Ok(())
    }

    pub(super) fn share_samples(&mut self, server: &mut McpServer) -> io::Result<()> {
        let profiles = self
            .latest_samples
            .as_deref()
            .ok_or_else(|| io::Error::other("Compare local samples first"))?;
        server.set_sample_catalog(Some(sample_catalog(profiles)?))?;
        self.sharing.samples = Grant::Published;
        Ok(())
    }
}

fn sample_catalog(profiles: &[SampleProfile]) -> io::Result<ApprovedSampleCatalog> {
    // Each grant has new opaque references, including when re-sharing the same candidates.
    let nonce = RandomState::new().hash_one(());
    let samples = profiles
        .iter()
        .enumerate()
        .map(|(index, profile)| ApprovedSample {
            id: format!("{nonce:016x}-{index}"),
            name: shared_name(index),
            kind: SampleKind::Unknown,
            bpm: 0.0,
            key: None,
            duration_sec: profile.duration_sec,
            bpm_source: TempoSource::Unknown,
            timbre: Some(profile.timbre),
        })
        .collect();
    ApprovedSampleCatalog::new(samples, 0)
}

fn shared_name(index: usize) -> String {
    format!("Sample {}", index + 1)
}
