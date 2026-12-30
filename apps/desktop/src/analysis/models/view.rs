// SPDX-License-Identifier: AGPL-3.0-only

use eframe::egui::{self, Context, Ui};
use ndms_analysis::{
    AssetStatus, Model, ONNX_ENABLED,
    lilt::{DECODER_NAMES, DecoderPair, MAX_DECODER_BYTES},
    runtime_pin,
};

use crate::settings::Language;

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

// Nota translates the whole Models section (PreferencesWindow.Models.cs).
fn text(language: Language, english: &'static str) -> &'static str {
    if language == Language::English {
        return english;
    }
    match english {
        "Convert to MIDI" => "MIDI に変換",
        "Detect notes in melodies and chords for an editable MIDI track." => {
            "メロディーや和音から音符を検出し、編集できる MIDI トラックを作ります。"
        }
        "Separate stems" => "ステムに分離",
        "Split audio into drums, bass, other instruments and vocals." => {
            "オーディオをドラム、ベース、その他の楽器、ボーカルに分けます。"
        }
        "Manual search" => "マニュアル検索",
        "Find related manual sections by meaning. Enable it in Assistant > Ask." => {
            "意味が近いマニュアルの項目を探します。アシスタントの「質問」で有効にします。"
        }
        "Pitch expression" => "ピッチの表情付け",
        "Local decoders · Confirm the provider and license before use." => {
            "ローカルのデコーダー · 使う前に提供元とライセンスを確認してください。"
        }
        "Generate vibrato, attack and release. Drift retakes work without a model." => {
            "ビブラート、アタック、リリースを生成します。ドリフトの再生成はモデルなしで使えます。"
        }
        "Shared library" => "共有ライブラリ",
        "Installed with the first model and removed with the last." => {
            "最初のモデルと一緒に入り、最後のモデルと一緒に削除されます。"
        }
        "Source" => "配布元",
        "Open the project page in the browser." => "プロジェクトのページをブラウザーで開きます。",
        "Copy URL" => "URL をコピー",
        "Files and SHA-256" => "ファイルと SHA-256",
        "Provider verification for LILT" => "LILT の提供元の確認",
        "Provide both file sizes and SHA-256 values to enable installation." => {
            "インストールするには、両方のファイルサイズと SHA-256 を入力してください。"
        }
        "Installed · Verified" => "インストール済み · 確認済み",
        "Installed" => "インストール済み",
        "Remove the NDMS copies? The original files will stay in place." => {
            "NDMS のコピーを削除しますか？元のファイルは残ります。"
        }
        "This also removes the shared ONNX Runtime." => "共有の ONNX Runtime も削除されます。",
        "Confirm removal" => "削除する",
        "Keep model" => "モデルを残す",
        "Choose a local folder" => "ローカルフォルダーを選択",
        "Download a model or install it from a local folder. NDMS checks file sizes and SHA-256 before installation. Analysis runs on this computer." => {
            "モデルをダウンロードするか、ローカルフォルダーからインストールします。NDMS はインストールの前にファイルサイズと SHA-256 を確認します。解析はこのコンピューターで行います。"
        }
        "This build or platform does not support the pinned ONNX Runtime." => {
            "このビルドまたは環境では、指定の ONNX Runtime を使えません。"
        }
        "Installation requires an NDMS storage folder." => {
            "インストールには NDMS の保存フォルダーが必要です。"
        }
        "Verify and use installed models" => "インストール済みのモデルを確認して使う",
        "Download and install" => "ダウンロードしてインストール",
        "Cancel download" => "ダウンロードを中止",
        "Bytes" => "バイト数",
        "I checked both values with the provider and have permission to use these models." => {
            "両方の値を提供元で確認しました。これらのモデルを使う許可を得ています。"
        }
        _ => english,
    }
}

impl AnalysisPanel {
    fn installation_available(&self) -> bool {
        self.models.store.is_some() && ONNX_ENABLED && runtime_pin().is_some()
    }

    pub(crate) fn show_transcription_setup(&mut self) {
        self.show_model_setup(Model::BasicPitch);
    }

    /// Opens the models and asks for the download of one that is missing. Says whether it asks.
    pub(in crate::analysis) fn show_model_setup(&mut self, model: Model) -> bool {
        let package = super::package(model);
        self.show_model_manager();
        let asks = self.installation_available()
            && self.worker.is_none()
            && self.dialog.is_none()
            && !self.models.installed.status.contains_key(&package);
        if asks {
            self.models.pending = Some(Change::Download(package));
        }
        asks
    }

    pub(in crate::analysis) fn show_models(
        &mut self,
        ui: &mut Ui,
        ctx: &Context,
        language: Language,
    ) {
        let text = |english| text(language, english);
        ui.label(text("Download a model or install it from a local folder. NDMS checks file sizes and SHA-256 before installation. Analysis runs on this computer."));
        if !ONNX_ENABLED || runtime_pin().is_none() {
            ui.label(text(
                "This build or platform does not support the pinned ONNX Runtime.",
            ));
        } else if self.models.store.is_none() {
            ui.label(text("Installation requires an NDMS storage folder."));
        } else if let Some(runtime) = runtime_pin() {
            if self.models.installed.status.is_empty() {
                let library = &runtime.library.name;
                ui.label(match language {
                    Language::English => format!("For a local installation, include {library}, license.txt and third-party-notices.txt with the first model."),
                    Language::Japanese => format!("ローカルからインストールするときは、最初のモデルと一緒に {library}、license.txt、third-party-notices.txt を入れてください。"),
                });
            }
            if ui.button(text("Verify and use installed models")).clicked() {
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
                    ui.push_id(package as usize, |ui| {
                        self.model_row(ui, ctx, package, language)
                    });
                }
            });
    }

    fn model_row(&mut self, ui: &mut Ui, ctx: &Context, package: Package, language: Language) {
        let text = |english| text(language, english);
        let info = package.info();
        let installed = self.models.installed.status.get(&package).copied();
        ui.horizontal_wrapped(|ui| {
            ui.strong(info.name);
            ui.label(text(info.feature));
            if let Some(source) = info.source {
                // Only a press opens the page. Nothing is fetched before that.
                let link = ui.small_button(text("Source")).on_hover_text(format!(
                    "{}\n{source}",
                    text("Open the project page in the browser.")
                ));
                if link.clicked() {
                    ctx.open_url(egui::OpenUrl::same_tab(source));
                }
                link.context_menu(|ui| {
                    if ui.button(text("Copy URL")).clicked() {
                        ctx.copy_text(source.to_owned());
                        ui.close();
                    }
                });
            }
        });
        ui.small(text(info.credit));
        ui.label(text(info.description));
        let needs_pair =
            package == Package::Lilt && installed.is_none() && DecoderPair::configured().is_none();
        if needs_pair {
            ui.collapsing(text("Provider verification for LILT"), |ui| {
                self.models.verify_pair(ui, language)
            });
        }
        let pair = self.models.pair();
        if let Some(files) = package.files(pair.as_ref()) {
            let size = files.iter().map(|f| f.bytes).sum::<u64>();
            ui.collapsing(
                format!(
                    "{:.2} MB · {}",
                    size as f64 / 1e6,
                    text("Files and SHA-256")
                ),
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
            ui.small(text(
                "Provide both file sizes and SHA-256 values to enable installation.",
            ));
        }
        if let Some(status) = installed {
            if status == AssetStatus::Verified {
                ui.label(text("Installed · Verified"));
            } else {
                ui.colored_label(
                    crate::theme::role("Danger"),
                    format!("{} · {status}", text("Installed")),
                );
            }
            if package == Package::Runtime {
                return;
            }
            if self.models.pending == Some(Change::Remove(package)) {
                ui.label(text(
                    "Remove the NDMS copies? The original files will stay in place.",
                ));
                if self.models.installed.last_model() {
                    ui.label(text("This also removes the shared ONNX Runtime."));
                }
                ui.horizontal(|ui| {
                    if ui.button(text("Confirm removal")).clicked() {
                        self.remove_model(ctx, package);
                    }
                    if ui.button(text("Keep model")).clicked() {
                        self.models.pending = None;
                    }
                });
            } else if ui
                .add_enabled(
                    status == AssetStatus::Verified && self.models.pending.is_none(),
                    egui::Button::new(match language {
                        Language::English => format!("Remove {}…", info.name),
                        Language::Japanese => format!("{} を削除…", info.name),
                    }),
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
                self.confirm_download(ui, ctx, package, info.name, language);
                return;
            }
            let mut local = false;
            ui.horizontal_wrapped(|ui| {
                if package != Package::Lilt
                    && ui
                        .add_enabled(
                            enabled,
                            egui::Button::new(match language {
                                Language::English => format!("Download {}…", info.name),
                                Language::Japanese => format!("{} をダウンロード…", info.name),
                            }),
                        )
                        .clicked()
                {
                    self.models.pending = Some(Change::Download(package));
                }
                local = ui
                    .add_enabled(
                        enabled,
                        egui::Button::new(match language {
                            Language::English => format!("Install {}…", info.name),
                            Language::Japanese => format!("{} をインストール…", info.name),
                        }),
                    )
                    .on_hover_text(text("Choose a local folder"))
                    .clicked();
            });
            if local {
                self.open_dialog(ctx, async move {
                    crate::chooser::AsyncFileDialog::new()
                        .set_title(match language {
                            Language::English => format!("Choose a local folder for {}", info.name),
                            Language::Japanese => {
                                format!("{} のローカルフォルダーを選択", info.name)
                            }
                        })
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

    fn confirm_download(
        &mut self,
        ui: &mut Ui,
        ctx: &Context,
        package: Package,
        name: &str,
        language: Language,
    ) {
        let mut files = package.files(None).unwrap_or_default();
        let first = self.models.installed.status.is_empty();
        if first {
            files.extend(Package::Runtime.files(None).unwrap_or_default());
        }
        let size = files.iter().map(|pin| pin.bytes).sum::<u64>();
        let size = size as f64 / 1e6;
        ui.label(match language {
            Language::English => {
                let requirements = if first { " and ONNX Runtime" } else { "" };
                format!("Download {name}{requirements} ({size:.2} MB)?")
            }
            Language::Japanese => {
                let requirements = if first { "と ONNX Runtime " } else { "" };
                format!("{name} {requirements}をダウンロードしますか？（{size:.2} MB）")
            }
        });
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
            if ui.button(text(language, "Download and install")).clicked() {
                self.download_model(ctx, package, download::open);
            }
            if ui.button(text(language, "Cancel download")).clicked() {
                self.models.pending = None;
            }
        });
    }
}

impl Manager {
    fn verify_pair(&mut self, ui: &mut Ui, language: Language) {
        let limit = MAX_DECODER_BYTES / (1024 * 1024);
        ui.label(match language {
            Language::English => format!("Use independently published values from the trusted provider. Each decoder must be a standalone ONNX file, up to {limit} MiB."),
            Language::Japanese => format!("信頼できる提供元が別に公開した値を使ってください。デコーダーはそれぞれ単独の ONNX ファイルで、{limit} MiB までです。"),
        });
        for (filename, (bytes, digest)) in DECODER_NAMES.into_iter().zip(&mut self.identities) {
            ui.label(filename);
            ui.horizontal_wrapped(|ui| {
                for (value, hint, length, width) in [
                    (bytes, text(language, "Bytes"), 10, 86.0),
                    (digest, "SHA-256", 65, 345.0),
                ] {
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
                text(
                    language,
                    "I checked both values with the provider and have permission to use these models.",
                ),
            );
        });
    }
}
