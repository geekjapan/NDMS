// SPDX-License-Identifier: AGPL-3.0-only

use eframe::egui::{self, Context, Ui};
use ndms_analysis::{
    AssetStatus, ONNX_ENABLED,
    lilt::{DECODER_NAMES, DecoderPair, MAX_DECODER_BYTES},
    runtime_pin,
};

use super::{AnalysisPanel, Change, Import, Manager, Package, Selection, download};

struct ModelInfo {
    name: &'static str,
    feature: &'static str,
    credit: &'static str,
    description: &'static str,
    source: Option<&'static str>,
}

impl Package {
    fn info(self) -> ModelInfo {
        match self {
            Self::Pitch => ModelInfo {
                name: "Basic Pitch",
                feature: "Convert to MIDI",
                credit: "Spotify · Apache-2.0 · v0.4.0",
                description: "Detect notes in melodies and chords for an editable MIDI track.",
                source: Some("https://github.com/spotify/basic-pitch"),
            },
            Self::Stems => ModelInfo {
                name: "HTDemucs",
                feature: "Separate stems",
                credit: "Meta AI (Demucs v4) · MIT · nota-daw/htdemucs-v1",
                description: "Split audio into drums, bass, other instruments and vocals.",
                source: Some("https://github.com/facebookresearch/demucs"),
            },
            Self::Manual => ModelInfo {
                name: "multilingual-e5-small",
                feature: "Manual search",
                credit: "intfloat (Microsoft) · MIT · Xenova int8",
                description: "Find related manual sections by meaning. Enable it in Assistant > Ask.",
                source: Some("https://huggingface.co/intfloat/multilingual-e5-small"),
            },
            Self::Lilt => ModelInfo {
                name: "LILT",
                feature: "Pitch expression",
                credit: "Local decoders · Confirm the provider and license before use.",
                description: "Generate vibrato, attack and release. Drift retakes work without a model.",
                source: None,
            },
            Self::Runtime => ModelInfo {
                name: "ONNX Runtime 1.23.2",
                feature: "Shared library",
                credit: "Microsoft · MIT",
                description: "Installed with the first model and removed with the last.",
                source: Some("https://onnxruntime.ai"),
            },
        }
    }
}

impl AnalysisPanel {
    fn installation_available(&self) -> bool {
        self.models.store.is_some() && ONNX_ENABLED && runtime_pin().is_some()
    }

    pub(crate) fn show_transcription_setup(&mut self) {
        self.show_model_manager();
        if self.installation_available()
            && self.worker.is_none()
            && self.dialog.is_none()
            && !self.models.installed.status.contains_key(&Package::Pitch)
        {
            self.models.pending = Some(Change::Download(Package::Pitch));
        }
    }

    pub(in crate::analysis) fn show_models(&mut self, ui: &mut Ui, ctx: &Context) {
        ui.label("Download a model or install it from a local folder. NDMS checks file sizes and SHA-256 before installation. Analysis runs on this computer.");
        if !ONNX_ENABLED || runtime_pin().is_none() {
            ui.label("This build or platform does not support the pinned ONNX Runtime.");
        } else if self.models.store.is_none() {
            ui.label("Installation requires an NDMS storage folder.");
        } else if let Some(runtime) = runtime_pin() {
            if self.models.installed.status.is_empty() {
                ui.label(format!(
                    "For a local installation, include {}, license.txt and third-party-notices.txt with the first model.",
                    runtime.library.name
                ));
            }
            if ui.button("Verify and use installed models").clicked() {
                self.check_installed(ctx);
                return;
            }
        }
        egui::ScrollArea::vertical()
            .id_salt("ai-models")
            .max_height(460.0)
            .show(ui, |ui| {
                for package in Package::ALL {
                    ui.separator();
                    ui.push_id(package as usize, |ui| self.model_row(ui, ctx, package));
                }
            });
    }

    fn model_row(&mut self, ui: &mut Ui, ctx: &Context, package: Package) {
        let info = package.info();
        let installed = self.models.installed.status.get(&package).copied();
        ui.horizontal_wrapped(|ui| {
            ui.strong(info.name);
            ui.label(info.feature);
            if let Some(source) = info.source
                && ui
                    .small_button("Copy source URL")
                    .on_hover_text(source)
                    .clicked()
            {
                ctx.copy_text(source.to_owned());
            }
        });
        ui.small(info.credit);
        ui.label(info.description);
        let needs_pair =
            package == Package::Lilt && installed.is_none() && DecoderPair::configured().is_none();
        if needs_pair {
            ui.collapsing("Provider verification for LILT", |ui| {
                self.models.verify_pair(ui)
            });
        }
        let pair = self.models.pair();
        if let Some(files) = package.files(pair.as_ref()) {
            let size = files.iter().map(|f| f.bytes).sum::<u64>();
            ui.collapsing(
                format!("{:.2} MB · Files and SHA-256", size as f64 / 1e6),
                |ui| {
                    for pin in files {
                        ui.label(format!("{} · {} bytes", pin.name, pin.bytes));
                        ui.add(
                            egui::Label::new(egui::RichText::new(pin.sha256).monospace().small())
                                .wrap(),
                        );
                    }
                },
            );
        } else if package == Package::Lilt {
            ui.small("Provide both file sizes and SHA-256 values to enable installation.");
        }
        if let Some(status) = installed {
            if status == AssetStatus::Verified {
                ui.label("Installed · Verified");
            } else {
                ui.colored_label(crate::theme::DANGER, format!("Installed · {status}"));
            }
            if package == Package::Runtime {
                return;
            }
            if self.models.pending == Some(Change::Remove(package)) {
                ui.label("Remove the NDMS copies? The original files will stay in place.");
                if self.models.installed.last_model() {
                    ui.label("This also removes the shared ONNX Runtime.");
                }
                ui.horizontal(|ui| {
                    if ui.button("Confirm removal").clicked() {
                        self.remove_model(ctx, package);
                    }
                    if ui.button("Keep model").clicked() {
                        self.models.pending = None;
                    }
                });
            } else if ui
                .add_enabled(
                    status == AssetStatus::Verified && self.models.pending.is_none(),
                    egui::Button::new(format!("Remove {}…", info.name)),
                )
                .clicked()
            {
                self.models.pending = Some(Change::Remove(package));
            }
        } else if package != Package::Runtime {
            let enabled = self.installation_available()
                && (!needs_pair || self.models.confirmed && pair.is_some())
                && self.models.pending.is_none();
            if self.models.pending == Some(Change::Download(package)) {
                self.confirm_download(ui, ctx, package, info.name);
                return;
            }
            let mut local = false;
            ui.horizontal_wrapped(|ui| {
                if package != Package::Lilt
                    && ui
                        .add_enabled(
                            enabled,
                            egui::Button::new(format!("Download {}…", info.name)),
                        )
                        .clicked()
                {
                    self.models.pending = Some(Change::Download(package));
                }
                local = ui
                    .add_enabled(
                        enabled,
                        egui::Button::new(format!("Install {}…", info.name)),
                    )
                    .on_hover_text("Choose a local folder")
                    .clicked();
            });
            if local {
                self.open_dialog(ctx, async move {
                    crate::chooser::AsyncFileDialog::new()
                        .set_title(format!("Choose a local folder for {}", info.name))
                        .pick_folder()
                        .await
                        .map(|folder| {
                            Selection::Install(Import {
                                model: package,
                                pair,
                                folder: folder.path().to_owned(),
                            })
                        })
                });
            }
        }
    }

    fn confirm_download(&mut self, ui: &mut Ui, ctx: &Context, package: Package, name: &str) {
        let mut files = package.files(None).unwrap_or_default();
        let first = self.models.installed.status.is_empty();
        if first {
            files.extend(Package::Runtime.files(None).unwrap_or_default());
        }
        let size = files.iter().map(|pin| pin.bytes).sum::<u64>();
        let requirements = if first { " and ONNX Runtime" } else { "" };
        ui.label(format!(
            "Download {name}{requirements} ({:.2} MB)?",
            size as f64 / 1e6
        ));
        if first {
            let runtime = Package::Runtime.info();
            ui.small(format!("{} · {}", runtime.name, runtime.credit));
        }
        for pin in files {
            if let Some(url) = download::location(pin) {
                ui.small(format!(
                    "{} · {}",
                    pin.name,
                    url.split('/').nth(2).unwrap_or_default()
                ))
                .on_hover_text(url);
            }
        }
        ui.horizontal_wrapped(|ui| {
            if ui.button("Download and install").clicked() {
                self.download_model(ctx, package, download::open);
            }
            if ui.button("Cancel download").clicked() {
                self.models.pending = None;
            }
        });
    }
}

impl Manager {
    fn verify_pair(&mut self, ui: &mut Ui) {
        ui.label(format!("Use independently published values from the trusted provider. Each decoder must be a standalone ONNX file, up to {} MiB.", MAX_DECODER_BYTES / (1024 * 1024)));
        for (filename, (bytes, digest)) in DECODER_NAMES.into_iter().zip(&mut self.identities) {
            ui.label(filename);
            ui.horizontal_wrapped(|ui| {
                for (value, hint, length, width) in
                    [(bytes, "Bytes", 10, 86.0), (digest, "SHA-256", 65, 345.0)]
                {
                    if ui
                        .add(
                            egui::TextEdit::singleline(value)
                                .hint_text(hint)
                                .char_limit(length)
                                .desired_width(width),
                        )
                        .changed()
                    {
                        self.confirmed = false;
                    }
                }
            });
        }
        ui.add_enabled_ui(self.pair().is_some(), |ui| {
            ui.checkbox(
                &mut self.confirmed,
                "I checked both values with the provider and have permission to use these models.",
            );
        });
    }
}
