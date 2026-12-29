// SPDX-License-Identifier: AGPL-3.0-only

use std::{
    collections::BTreeMap,
    hash::{BuildHasher, RandomState},
    io,
    sync::Arc,
};

use eframe::egui::{self, Ui};
use ndms_analysis::{Model, ONNX_ENABLED, runtime_pin};
use ndms_mcp::{
    ApprovedModelInventory, ApprovedSample, ApprovedSampleCatalog, McpServer, SampleKind,
    TempoSource,
};
use ndms_media::Audio;

use super::{
    AnalysisPanel, Completed, Selection, Task,
    jobs::{self, SampleProfile},
};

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
    pub(super) analysis_requests: bool,
    samples: Grant,
    sample_metadata: bool,
    sample_requests: bool,
    candidates: BTreeMap<String, Arc<SampleCandidate>>,
    pub(super) error: Option<String>,
}

pub(crate) struct SampleCandidate {
    pub(crate) audio: Arc<Audio>,
    pub(crate) right_input: Option<Arc<Audio>>,
    pub(crate) channels: u16,
    pub(crate) name: String,
    pub(crate) detected_root: Option<u8>,
}

impl SampleCandidate {
    pub(crate) fn prepare(
        &self,
    ) -> Result<ndms_project::PreparedAudio, ndms_project::ProjectError> {
        ndms_project::PreparedAudio::stage_chamber_ir(
            Arc::clone(&self.audio),
            self.channels,
            self.right_input.clone(),
        )
    }
}

impl AsRef<[[f32; 2]]> for SampleCandidate {
    fn as_ref(&self) -> &[[f32; 2]] {
        &self.audio.frames
    }
}

pub(crate) fn detect_root(file_name: &str) -> Option<u8> {
    let name = std::path::Path::new(file_name).file_stem()?.to_str()?;
    let mut result = None;
    let mut previous = None;
    for (position, letter) in name.char_indices() {
        let may_start = previous.is_none_or(|previous: char| !previous.is_ascii_alphanumeric());
        previous = Some(letter);
        if !may_start {
            continue;
        }
        let pitch = match letter.to_ascii_uppercase() {
            'C' => 0,
            'D' => 2,
            'E' => 4,
            'F' => 5,
            'G' => 7,
            'A' => 9,
            'B' => 11,
            _ => continue,
        };
        let mut ending = name[position + letter.len_utf8()..].chars().peekable();
        let accidental = match ending.peek() {
            Some('#' | '♯') => {
                ending.next();
                1
            }
            Some('b' | '♭') => {
                ending.next();
                -1
            }
            _ => 0,
        };
        let sign = if ending.peek() == Some(&'-') {
            ending.next();
            -1
        } else {
            1
        };
        if let Some(octave) = ending.next().and_then(|octave| octave.to_digit(10))
            && ending.peek().is_none_or(|next| !next.is_ascii_digit())
            && let Ok(note) = u8::try_from((sign * octave as i32 + 1) * 12 + pitch + accidental)
            && note <= 127
        {
            result = Some(note);
        }
    }
    result
}

impl AnalysisPanel {
    pub(crate) fn prepare_mcp_samples(
        &mut self,
        ctx: &egui::Context,
        paths: Vec<std::path::PathBuf>,
    ) {
        self.invalidate_sample_sharing();
        if matches!(self.output.as_deref(), Some(jobs::Output::Matches { .. })) {
            self.output = None;
        }
        self.start(ctx, Task::McpSamples, move |job| {
            jobs::selected_samples(&paths, job)
                .map(Completed::McpSamples)
                .map_err(|error| error.to_string())
        });
    }

    pub(crate) fn mcp_sharing(
        &mut self,
        ui: &mut Ui,
        server: &mut McpServer,
        browser: &mut crate::browser::BrowserState,
    ) {
        let models = server.has_toolset("ai") && ONNX_ENABLED && runtime_pin().is_some();
        let samples = server.has_toolset("library");
        let instruments = server.has_toolset("instruments");
        if !models && !samples && !instruments {
            return;
        }
        ui.separator();
        ui.strong("Share audio analysis with local MCP clients");
        if models {
            ui.label("Models share the pinned names, features, installed status, and required download sizes.");
            ui.horizontal_wrapped(|ui| {
                if self.sharing.models == Grant::Published {
                    ui.label("Model status shared");
                    ui.checkbox(
                        &mut self.sharing.analysis_requests,
                        "Review requests to analyze project audio clips",
                    );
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
        if self.mcp_analysis_running() {
            ui.horizontal(|ui| {
                ui.label("Running approved audio analysis");
                if ui.button("Cancel analysis").clicked() {
                    self.cancel_mcp_analysis();
                }
            });
        }
        let sharing_folders = samples
            && self.sharing.samples == Grant::Off
            && browser.show_mcp_sample_folders(ui, server);
        if samples && !sharing_folders {
            ui.label("Candidates share generated IDs, labels, and durations. Similarity uses their timbre profiles.");
            if self.sharing.samples != Grant::Published {
                if ui
                    .add_enabled(
                        self.worker.is_none() && self.dialog.is_none(),
                        egui::Button::new("Choose samples for MCP…"),
                    )
                    .clicked()
                {
                    self.open_dialog(ui.ctx(), async {
                        crate::chooser::AsyncFileDialog::new()
                            .set_title("Choose local samples for review")
                            .add_filter("Audio", &["wav", "flac", "mp3", "aif", "aiff"])
                            .pick_files()
                            .await
                            .map(|files| {
                                Selection::McpSamples(
                                    files
                                        .into_iter()
                                        .map(|file| file.path().to_owned())
                                        .collect(),
                                )
                            })
                    });
                }
                ui.small(format!(
                    "Choose up to {} files and {} million frames in total. Review them before sharing.",
                    McpServer::MAX_SAMPLE_REFERENCES,
                    ndms_project::PreparedAudio::MAX_VERIFIED_FRAMES / 1_000_000
                ));
            }
            if self
                .worker
                .as_ref()
                .is_some_and(|w| matches!(w.task, Task::McpSamples))
            {
                self.show_progress(ui, &ui.ctx().clone());
            }
            if let Some(profiles) = &self.latest_samples {
                ui.collapsing(format!("{} selected candidates", profiles.len()), |ui| {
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
                });
            }
            ui.horizontal_wrapped(|ui| {
                if self.sharing.samples == Grant::Published {
                    ui.label("Candidates shared. Revoke them to share folders.");
                    if ui.button("Revoke candidates").clicked() {
                        self.revoke_sample_sharing();
                    }
                } else if self.latest_samples.is_some() && ui.button("Share candidates").clicked() {
                    self.sharing.error =
                        self.share_samples(server).err().map(|err| err.to_string());
                }
            });
        }
        if instruments {
            ui.checkbox(
                &mut self.sharing.sample_metadata,
                "Share metadata for approved instrument samples, including detected root notes",
            );
        }
        if (instruments || server.has_toolset("session") || server.has_toolset("devices"))
            && (sharing_folders
                || self.sharing.samples == Grant::Published && !self.sharing.candidates.is_empty())
        {
            ui.checkbox(
                &mut self.sharing.sample_requests,
                "Review approved sample loading requests",
            );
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
        if let Some(worker) = self
            .worker
            .as_ref()
            .filter(|w| matches!(w.task, Task::McpSamples))
        {
            worker.cancellation.cancel();
        }
        self.clear_analysis_requests();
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

    pub(crate) fn sync_analysis_requests(
        &self,
        server: &mut McpServer,
        stamp: ndms_session::Stamp,
    ) {
        let allowed = self.sharing.models == Grant::Published && self.sharing.analysis_requests;
        server.set_analysis_requests(allowed.then_some(stamp));
    }

    pub(super) fn mcp_analysis_allowed(&self, model: Model) -> bool {
        self.sharing.models == Grant::Published
            && self.sharing.analysis_requests
            && self
                .assets
                .as_ref()
                .is_some_and(|assets| assets.ready(model))
    }

    pub(crate) fn sync_sample_loads(
        &mut self,
        server: &mut McpServer,
        stamp: ndms_session::Stamp,
        folders: bool,
    ) -> io::Result<()> {
        if self.sharing.samples == Grant::Off {
            // The grant ends with the last shared folder. Sharing one again does not renew it.
            self.sharing.sample_requests &= folders;
            if self.sharing.sample_requests {
                return server
                    .set_sample_folder_load_publication(stamp, self.sharing.sample_metadata);
            }
        }
        let references = if self.sharing.sample_requests && self.sharing.samples == Grant::Published
        {
            self.sharing.candidates.keys().cloned().collect::<Vec<_>>()
        } else {
            Vec::new()
        };
        server.set_sample_load_publication(stamp, self.sharing.sample_metadata, &references)?;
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
        self.sharing.analysis_requests = false;
        self.cancel_mcp_analysis();
        self.sharing.error = None;
    }

    pub(super) fn revoke_sample_sharing(&mut self) {
        self.sharing.samples.withdraw();
        self.sharing.sample_requests = false;
        self.sharing.candidates.clear();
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
            .ok_or_else(|| io::Error::other("Choose local samples first"))?;
        let (catalog, candidates) = sample_catalog(profiles)?;
        server.set_sample_catalog(Some(catalog))?;
        self.sharing.candidates = candidates;
        self.sharing.samples = Grant::Published;
        Ok(())
    }
}

impl AnalysisPanel {
    pub(crate) fn mcp_sample_candidate(&self, reference: &str) -> Option<Arc<SampleCandidate>> {
        if !self.sharing.sample_requests {
            return None;
        }
        self.mcp_audition_candidate(reference)
    }

    /// Whether a client may ask to load samples of the shared folders.
    pub(crate) fn mcp_folder_requests(&self) -> bool {
        self.sharing.samples == Grant::Off && self.sharing.sample_requests
    }

    pub(crate) fn mcp_audition_references(&self) -> Vec<String> {
        if self.sharing.samples == Grant::Published {
            self.sharing.candidates.keys().cloned().collect()
        } else {
            Vec::new()
        }
    }

    pub(crate) fn mcp_audition_candidate(&self, reference: &str) -> Option<Arc<SampleCandidate>> {
        if self.sharing.samples != Grant::Published {
            return None;
        }
        self.sharing.candidates.get(reference).cloned()
    }
}

fn sample_catalog(
    profiles: &[SampleProfile],
) -> io::Result<(
    ApprovedSampleCatalog,
    BTreeMap<String, Arc<SampleCandidate>>,
)> {
    let nonce = RandomState::new().hash_one(());
    let mut candidates = BTreeMap::new();
    let samples = profiles
        .iter()
        .enumerate()
        .map(|(index, profile)| {
            let id = format!("{nonce:016x}-{index}");
            if let Some(audio) = &profile.audio {
                candidates.insert(format!("ndms-sample:{id}"), audio.clone());
            }
            ApprovedSample {
                id,
                name: shared_name(index),
                kind: SampleKind::Unknown,
                bpm: 0.0,
                key: None,
                duration_sec: profile.duration_sec,
                bpm_source: TempoSource::Unknown,
                timbre: Some(profile.timbre),
            }
        })
        .collect();
    Ok((ApprovedSampleCatalog::new(samples, 0)?, candidates))
}

fn shared_name(index: usize) -> String {
    format!("Sample {}", index + 1)
}

#[cfg(test)]
mod root_note_tests {
    use super::detect_root;

    #[test]
    fn file_note_detection_uses_the_last_valid_note_at_a_token_boundary() {
        assert_eq!(detect_root("Pulse-C♯4.wav"), Some(61));
        assert_eq!(detect_root("C4 A-1.flac"), Some(9));
        assert_eq!(detect_root("cycleF3 G12.wav"), None);
        assert_eq!(detect_root("C4 G9.wav"), Some(127));
    }
}

#[cfg(all(test, target_os = "macos"))]
mod script_tests;
