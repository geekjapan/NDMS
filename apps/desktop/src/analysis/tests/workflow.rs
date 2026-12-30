// SPDX-License-Identifier: AGPL-3.0-only

use std::{
    collections::BTreeMap,
    future::ready,
    path::PathBuf,
    thread,
    time::{Duration, Instant},
};

use eframe::egui::{self, accesskit};
use ndms_project::ProjectDocument;

use super::super::{AnalysisPanel, Completed, Selection, Task};
use super::*;

#[derive(Default)]
pub(in crate::analysis) struct Panel {
    ctx: egui::Context,
    pub(in crate::analysis) panel: AnalysisPanel,
    open_project: Option<PathBuf>,
}

impl Panel {
    pub(in crate::analysis) fn new() -> Self {
        let ui = Self::default();
        crate::theme::install(&ui.ctx);
        ui.ctx.enable_accesskit();
        ui.ctx.style_mut(|style| style.animation_time = 0.0);
        ui
    }

    pub(in crate::analysis) fn frame(&mut self, event: Option<egui::Event>) -> egui::FullOutput {
        let input = egui::RawInput {
            screen_rect: Some(egui::Rect::from_min_size(
                egui::Pos2::ZERO,
                egui::vec2(1200.0, 800.0),
            )),
            events: event.into_iter().collect(),
            ..Default::default()
        };
        self.ctx.run(input, |ctx| {
            let mut open = true;
            self.open_project = self
                .panel
                .show(ctx, &mut open, crate::settings::Language::English);
            assert!(open);
        })
    }

    pub(in crate::analysis) fn click(
        &mut self,
        frame: &egui::FullOutput,
        label: &str,
    ) -> egui::FullOutput {
        self.frame(Some(egui::Event::AccessKitActionRequest(
            accesskit::ActionRequest {
                target: node(frame, label).0,
                action: accesskit::Action::Click,
                data: None,
            },
        )))
    }

    pub(in crate::analysis) fn select(&mut self, selection: Selection) -> egui::FullOutput {
        self.panel.open_dialog(&self.ctx, ready(Some(selection)));
        self.frame(None)
    }

    pub(in crate::analysis) fn wait(&mut self) -> egui::FullOutput {
        let deadline = Instant::now() + Duration::from_secs(90);
        loop {
            let frame = self.frame(None);
            if self.panel.worker.is_none() {
                return frame;
            }
            assert!(Instant::now() < deadline, "analysis worker did not finish");
            thread::sleep(Duration::from_millis(5));
        }
    }
}

pub(in crate::analysis) fn node<'a>(
    frame: &'a egui::FullOutput,
    label: &str,
) -> (accesskit::NodeId, &'a accesskit::Node) {
    frame
        .platform_output
        .accesskit_update
        .as_ref()
        .expect("analysis accessibility tree")
        .nodes
        .iter()
        .find_map(|(id, node)| {
            [node.label(), node.value()]
                .contains(&Some(label))
                .then_some((*id, node))
        })
        .unwrap_or_else(|| panic!("analysis control is missing: {label}"))
}

fn paints(frame: &egui::FullOutput, expected: &str) -> bool {
    fn contains(shape: &egui::Shape, clip: egui::Rect, expected: &str) -> bool {
        match shape {
            egui::Shape::Text(text) => {
                text.galley.text() == expected
                    && !text.galley.elided
                    && clip.contains_rect(text.visual_bounding_rect())
            }
            egui::Shape::Vec(shapes) => shapes.iter().any(|shape| contains(shape, clip, expected)),
            _ => false,
        }
    }
    frame
        .shapes
        .iter()
        .any(|shape| contains(&shape.shape, shape.clip_rect, expected))
}

#[test]
fn selected_samples_need_no_reference_or_comparison_and_reject_partial_batches() {
    use ndms_mcp::{McpServer, Toolsets};
    let scratch = tempfile::tempdir().unwrap();
    let paths: Vec<_> = (0..33)
        .map(|index| {
            let path = scratch.path().join(format!("private-{index}_F#3.wav"));
            tone(&path, 440., 0.25);
            path
        })
        .collect();
    let mut owner = Panel::new();
    let mut server =
        McpServer::start_with_toolsets(0, Toolsets::parse("library,devices,settings").unwrap())
            .unwrap();
    owner.select(Selection::McpSamples(paths.clone()));
    owner.wait();
    assert!(!has_tool(&server, "search_samples"));
    assert!(owner.panel.mcp_audition_references().is_empty());
    owner.panel.share_samples(&mut server).unwrap();
    let refs = owner.panel.mcp_audition_references();
    assert_eq!(refs.len(), 33);
    assert!(refs.iter().all(|reference| {
        owner
            .panel
            .mcp_audition_candidate(reference)
            .unwrap()
            .detected_root
            == Some(54)
    }));
    let stamp = ndms_session::Stamp {
        generation: 1,
        revision: 0,
    };
    server
        .set_sample_load_publication(stamp, false, &refs)
        .unwrap();
    server.set_file_preview_assets(stamp, &refs).unwrap();
    let samples = mcp_tool_value(&server, "search_samples", serde_json::json!({}));
    assert!(!samples.to_string().contains("private-"));

    let broken = scratch.path().join("broken.wav");
    fs::write(&broken, b"RIFF").unwrap();
    let large = scratch.path().join("large.wav");
    let mut file = fs::File::create(&large).unwrap();
    let frames = ndms_project::PreparedAudio::MAX_VERIFIED_FRAMES;
    Audio::write_wav_header(&mut file, 48_000, frames, 2).unwrap();
    file.set_len(44 + frames as u64 * 8).unwrap();
    drop(file);
    for invalid in [broken, large, paths[0].clone(), scratch.path().to_owned()] {
        owner.select(Selection::McpSamples(vec![paths[0].clone(), invalid]));
        owner.wait();
        owner.panel.sync_mcp(&mut server).unwrap();
        assert!(owner.panel.latest_samples.is_none());
        assert!(owner.panel.sharing.error.is_some());
        assert!(owner.panel.mcp_audition_references().is_empty());
        assert!(!has_tool(&server, "search_samples"));
    }
    let cancel = Cancellation::default();
    let result = jobs::selected_samples(
        &paths,
        &mut Job {
            cancellation: &cancel,
            progress: &mut |p| {
                if p.stage == Stage::Similarity && p.completed == p.total {
                    cancel.cancel()
                }
            },
        },
    );
    assert!(matches!(result, Err(AnalysisError::Cancelled)));
}

#[test]
fn device_only_sample_loading_needs_a_separate_owner_grant() {
    use ndms_mcp::{McpServer, Toolsets};
    let scratch = tempfile::tempdir().unwrap();
    let source = scratch.path().join("source.wav");
    let nearby = scratch.path().join("impulse.wav");
    tone(&source, 440.0, 1.0);
    tone(&nearby, 442.0, 1.0);
    let Output::Matches { profiles, .. } = jobs::run_with_samples(
        Operation::Similarity,
        &source,
        &[nearby],
        None,
        true,
        &mut Job {
            cancellation: &Cancellation::default(),
            progress: &mut |_| {},
        },
    )
    .unwrap() else {
        panic!("expected similarity results")
    };
    let mut server =
        McpServer::start_with_toolsets(0, Toolsets::parse("library,devices").unwrap()).unwrap();
    assert!(!server.has_toolset("session") && !server.has_toolset("instruments"));
    let mut owner = Panel::new();
    assert!(server.has_toolset("devices") && profiles[0].audio.is_some());
    owner.panel.latest_samples = Some(profiles);
    owner.panel.share_samples(&mut server).unwrap();
    let samples = mcp_tool_value(&server, "search_samples", serde_json::json!({}));
    let id = samples["samples"][0]["path"].as_str().unwrap();
    assert!(owner.panel.mcp_sample_candidate(id).is_none());
    let frame = |owner: &mut Panel, server: &mut McpServer, events| {
        owner.ctx.run(
            egui::RawInput {
                screen_rect: Some(egui::Rect::from_min_size(
                    egui::Pos2::ZERO,
                    egui::vec2(1000.0, 700.0),
                )),
                events,
                ..Default::default()
            },
            |ctx| {
                egui::CentralPanel::default().show(ctx, |ui| {
                    owner.panel.mcp_sharing(
                        ui,
                        server,
                        &mut crate::browser::BrowserState::default(),
                    )
                });
            },
        )
    };
    let mut output = frame(&mut owner, &mut server, vec![]);
    for (label, approved) in [
        ("Review approved sample loading requests", true),
        ("Revoke candidates", false),
    ] {
        let click = egui::Event::AccessKitActionRequest(accesskit::ActionRequest {
            target: node(&output, label).0,
            action: accesskit::Action::Click,
            data: None,
        });
        output = frame(&mut owner, &mut server, vec![click]);
        owner
            .panel
            .sync_sample_loads(
                &mut server,
                ndms_session::Stamp {
                    generation: 1,
                    revision: 0,
                },
                false,
            )
            .unwrap();
        assert_eq!(owner.panel.mcp_sample_candidate(id).is_some(), approved);
    }
    assert!(!has_tool(&server, "search_samples"));
}

#[test]
fn downloads_opens_the_local_model_manager_without_starting_an_install() {
    let mut app = crate::Desktop::empty(None, Vec::new());
    let ctx = Panel::new().ctx;
    app.downloads_visible = true;
    let mut frame = |events| {
        ctx.run(
            egui::RawInput {
                screen_rect: Some(egui::Rect::from_min_size(
                    egui::Pos2::ZERO,
                    egui::vec2(1200.0, 900.0),
                )),
                events,
                ..Default::default()
            },
            |ctx| app.draw(ctx, &mut vec![]),
        )
    };
    frame(vec![]);
    let downloads = frame(vec![]);
    frame(vec![egui::Event::AccessKitActionRequest(
        accesskit::ActionRequest {
            target: node(&downloads, "AI models…").0,
            action: accesskit::Action::Click,
            data: None,
        },
    )]);
    frame(vec![]);
    let analysis = frame(vec![]);
    node(&analysis, "Install Basic Pitch…");
    assert!(app.analysis_visible && !app.downloads_visible);
    assert!(app.analysis.worker.is_none());
    assert!(app.analysis.assets.is_none());
}

#[test]
fn model_manager_lists_the_pinned_packages_without_installing_or_loading_them() {
    let mut ui = Panel::new();
    ui.frame(None);
    let frame = ui.frame(None);
    ui.click(&frame, "AI models");
    let frame = ui.frame(None);
    for label in [
        "Basic Pitch",
        "HTDemucs",
        "multilingual-e5-small",
        "LILT",
        "ONNX Runtime 1.23.2",
    ] {
        node(&frame, label);
    }
    assert!(node(&frame, "Install Basic Pitch…").1.is_disabled());
    assert!(ui.panel.worker.is_none());
    assert!(ui.panel.assets.is_none());
}

// Nota PreferencesWindow.Models.cs, line 105.
#[test]
fn a_model_source_opens_only_when_pressed_and_its_card_is_translated() {
    let mut ui = Panel::new();
    ui.frame(None);
    let frame = ui.frame(None);
    ui.click(&frame, "AI models");
    let frame = ui.frame(None);
    assert!(frame.platform_output.commands.is_empty());
    let pressed = ui.click(&frame, "Source");
    let opened: Vec<_> = pressed
        .platform_output
        .commands
        .iter()
        .chain(&ui.frame(None).platform_output.commands)
        .cloned()
        .collect();
    assert_eq!(
        opened,
        [egui::OutputCommand::OpenUrl(egui::OpenUrl::same_tab(
            "https://github.com/spotify/basic-pitch"
        ))]
    );

    let mut open = true;
    let japanese = ui.ctx.clone().run(egui::RawInput::default(), |ctx| {
        ui.panel
            .show(ctx, &mut open, crate::settings::Language::Japanese);
    });
    for label in [
        "配布元",
        "MIDI に変換",
        "Basic Pitch をインストール…",
        "モデルをダウンロードするか、ローカルフォルダーからインストールします。NDMS はインストールの前にファイルサイズと SHA-256 を確認します。解析はこのコンピューターで行います。",
    ] {
        node(&japanese, label);
    }
}

#[test]
fn incomplete_models_show_status_and_cannot_start_analysis() {
    let mut ui = Panel::new();
    let scratch = tempfile::tempdir().unwrap();
    let src = scratch.path().join("source.wav");
    tone(&src, 440.0, 0.5);
    ui.select(Selection::Source(src));

    if !ndms_analysis::ONNX_ENABLED || runtime_pin().is_none() {
        let frame = ui.frame(None);
        assert!(paints(
            &frame,
            "This build or platform does not support the pinned ONNX Runtime."
        ));
        assert!(node(&frame, "Transcribe to MIDI").1.is_disabled());
        return;
    }

    fs::write(scratch.path().join("nmp.onnx"), b"broken").unwrap();
    ui.select(Selection::Assets(scratch.path().to_owned()));
    let frame = ui.wait();
    assert!(paints(&frame, "nmp.onnx"));
    assert!(paints(&frame, "asset has 6 bytes, expected 230444"));
    assert!(paints(&frame, "htdemucs.onnx"));
    assert!(paints(&frame, "select a local copy of the required asset"));
    assert!(paints(&frame, runtime_pin().unwrap().library.name));
    assert!(node(&frame, "Transcribe to MIDI").1.is_disabled());
    let frame = ui.click(&frame, "Stem separation");
    assert!(node(&frame, "Separate stems").1.is_disabled());
    let frame = ui.click(&frame, "Separate stems");
    assert!(node(&frame, "Separate stems").1.is_disabled());
    assert!(ui.panel.worker.is_none());
}

#[test]
fn cancel_discards_a_late_successful_result() {
    let mut ui = Panel::new();
    ui.panel.output = Some(
        Output::Midi(vec![ndms_analysis::Note {
            start_seconds: 0.0,
            end_seconds: 0.1,
            midi: 69,
            amplitude: 0.5,
        }])
        .into(),
    );
    ui.panel.saved = Some(PathBuf::from("previous.nota"));
    let (finish, pending) = std::sync::mpsc::channel();
    ui.panel.start(&ui.ctx, Task::Analyze, move |_| {
        pending.recv_timeout(Duration::from_secs(5)).unwrap();
        Ok(Completed::Analysis(Output::Midi(vec![])))
    });

    ui.frame(None);
    let frame = ui.frame(None);
    ui.click(&frame, "Cancel operation");
    let frame = ui.frame(None);
    assert!(node(&frame, "Cancel operation").1.is_disabled());
    finish.send(()).unwrap();
    let frame = ui.wait();
    assert!(paints(&frame, "analysis was cancelled"));
    assert!(paints(&frame, "1 editable notes detected."));
    assert!(paints(&frame, "Saved previous.nota"));
}

#[test]
fn conversion_modal_shows_worker_progress_and_waits_for_cancellation() {
    let mut ui = Panel::new();
    let (started, active) = std::sync::mpsc::channel();
    let (finish, pending) = std::sync::mpsc::channel();
    ui.panel.start(&ui.ctx, Task::Convert, move |job| {
        (job.progress)(ndms_analysis::Progress {
            stage: Stage::Inference,
            completed: 1,
            total: 4,
        });
        started.send(()).unwrap();
        pending.recv_timeout(Duration::from_secs(5)).unwrap();
        Ok(Completed::Analysis(Output::Midi(vec![])))
    });
    active.recv_timeout(Duration::from_secs(5)).unwrap();
    ui.frame(None);
    let frame = ui.frame(None);
    assert!(paints(&frame, "Converting audio"));
    assert!(paints(&frame, "Running the model"));
    assert!(paints(&frame, "25%"));
    ui.click(&frame, "Cancel operation");
    let frame = ui.frame(None);
    assert!(node(&frame, "Cancel operation").1.is_disabled());
    assert!(paints(&frame, "Cancelling…"));
    finish.send(()).unwrap();
    let frame = ui.wait();
    assert!(paints(&frame, "analysis was cancelled"));
    assert!(ui.panel.output.is_none());
}

fn project_bytes(root: &Path) -> BTreeMap<PathBuf, Vec<u8>> {
    fn scan(root: &Path, folder: &Path, bytes: &mut BTreeMap<PathBuf, Vec<u8>>) {
        for child in fs::read_dir(folder).unwrap() {
            let path = child.unwrap().path();
            if path.is_dir() {
                scan(root, &path, bytes);
            } else {
                bytes.insert(
                    path.strip_prefix(root).unwrap().to_owned(),
                    fs::read(&path).unwrap(),
                );
            }
        }
    }
    let mut bytes = BTreeMap::new();
    scan(root, root, &mut bytes);
    bytes
}

#[test]
#[ignore = "requires approved local ONNX model and runtime files"]
fn cancel_stem_separation_preserves_source_and_previous_export() {
    let approved = std::env::var_os("NDMS_TEST_ANALYSIS_ASSETS")
        .expect("set the approved asset folder for this test");
    let scratch = tempfile::tempdir().unwrap();
    let source = scratch.path().join("private_source.wav");
    let destination = scratch.path().join("existing_stems.nota");
    tone(&source, 440.0, 32.0);
    let source_before = fs::read(&source).unwrap();

    let mut ui = Panel::new();
    let frame = ui.select(Selection::Source(source.clone()));
    ui.click(&frame, "Stem separation");
    ui.select(Selection::Assets(approved.into()));
    let frame = ui.wait();
    assert!(paints(&frame, "Verified"));
    assert!(!node(&frame, "Separate stems").1.is_disabled());

    ui.click(&frame, "Separate stems");
    let frame = ui.wait();
    assert!(paints(
        &frame,
        "Four stereo stems are ready to save as tracks."
    ));
    ui.select(Selection::Destination(destination.clone()));
    let frame = ui.wait();
    assert!(paints(&frame, "Saved existing_stems.nota"));
    let document = ProjectDocument::open(&destination).unwrap();
    assert_eq!(document.manifest()["tracks"].as_array().unwrap().len(), 4);
    let before = project_bytes(&destination);
    assert!(before.len() >= 5);

    ui.click(&frame, "Separate stems");
    let deadline = Instant::now() + Duration::from_secs(90);
    loop {
        let frame = ui.frame(None);
        let worker = ui
            .panel
            .worker
            .as_ref()
            .expect("separation finished before cancellation");
        let progress = *worker.progress.lock().unwrap();
        if progress.is_some_and(|progress| {
            progress.stage == Stage::Inference
                && progress.completed > 0
                && progress.completed < progress.total
        }) {
            assert!(paints(&frame, "Running the model"));
            ui.click(&frame, "Cancel operation");
            break;
        }
        assert!(
            Instant::now() < deadline,
            "separation did not finish its first segment"
        );
        thread::sleep(Duration::from_millis(5));
    }

    let frame = ui.wait();
    assert!(paints(&frame, "analysis was cancelled"));
    assert!(paints(
        &frame,
        "Four stereo stems are ready to save as tracks."
    ));
    assert!(paints(&frame, "Saved existing_stems.nota"));
    assert!(!node(&frame, "Separate stems").1.is_disabled());
    ui.click(&frame, "Open saved project…");
    assert_eq!(ui.open_project.as_deref(), Some(destination.as_path()));
    assert!(
        fs::read(&source).unwrap() == source_before,
        "source bytes changed"
    );
    assert!(
        project_bytes(&destination) == before,
        "export bytes changed"
    );
}

#[test]
fn analysis_and_manual_inputs_stay_out_of_saved_desktop_preferences() {
    struct Storage<'a>(&'a Path);

    impl eframe::Storage for Storage<'_> {
        fn get_string(&self, key: &str) -> Option<String> {
            fs::read_to_string(self.0.join(key)).ok()
        }

        fn set_string(&mut self, key: &str, value: String) {
            fs::write(self.0.join(key), value).unwrap();
        }

        fn flush(&mut self) {}
    }

    const PATH_CANARY: &str = "ndms_private_path_canary_74113";
    const QUERY_CANARY: &str = "ndms_conversation_canary_42701";

    let scratch = tempfile::tempdir().unwrap();
    let private = scratch.path().join(PATH_CANARY);
    fs::create_dir(&private).unwrap();
    let models = private.join("models");
    fs::create_dir(&models).unwrap();
    fs::write(models.join("nmp.onnx"), b"incomplete").unwrap();
    let source = private.join("opaque_sample.wav");
    tone(&source, 440.0, 0.5);

    let mut analysis = Panel::new();
    analysis.select(Selection::Source(source));
    analysis.select(Selection::Assets(models));
    let frame = analysis.wait();
    assert!(paints(&frame, "opaque_sample.wav"));

    let mut app = crate::Desktop::empty(None, vec![]);
    app.analysis = analysis.panel;
    let ctx = egui::Context::default();
    crate::theme::install_offscreen(&ctx, false);
    ctx.enable_accesskit();
    let mut searched = false;
    let mut manual = |events| {
        ctx.run(
            egui::RawInput {
                events,
                screen_rect: Some(egui::Rect::from_min_size(
                    egui::Pos2::ZERO,
                    egui::vec2(1000.0, 800.0),
                )),
                ..Default::default()
            },
            |ctx| {
                egui::CentralPanel::default().show(ctx, |ui| {
                    if let Some(action) = app.assistant.show(ui, None, false, None) {
                        searched = matches!(action, crate::connections::AssistantAction::Search);
                        app.assistant.dispatch(action, None, false);
                    }
                });
            },
        )
    };
    let initial = manual(vec![]);
    let query = initial
        .platform_output
        .accesskit_update
        .unwrap()
        .nodes
        .into_iter()
        .find(|(_, node)| {
            // The question may have several lines (Nota AssistantView.cs 73-77 at ea4778c2).
            node.role() == accesskit::Role::MultilineTextInput
                && node.placeholder() == Some("Search manual")
        })
        .expect("manual search field")
        .0;
    let frame = manual(vec![
        egui::Event::AccessKitActionRequest(accesskit::ActionRequest {
            target: query,
            action: accesskit::Action::Focus,
            data: None,
        }),
        egui::Event::Text(QUERY_CANARY.into()),
    ]);
    assert!(paints(&frame, QUERY_CANARY));
    manual(vec![egui::Event::AccessKitActionRequest(
        accesskit::ActionRequest {
            target: node(&frame, "Search").0,
            action: accesskit::Action::Click,
            data: None,
        },
    )]);
    assert!(searched);

    let settings = scratch.path().join("settings");
    fs::create_dir(&settings).unwrap();
    let mut storage = Storage(&settings);
    eframe::App::save(&mut app, &mut storage);
    let saved = project_bytes(&settings);
    assert!(saved.contains_key(Path::new("preferences")));
    for bytes in saved.values() {
        let value = std::str::from_utf8(bytes).unwrap();
        assert!(!value.contains(PATH_CANARY));
        assert!(!value.contains(QUERY_CANARY));
    }
}

#[test]
fn replacement_cancels_the_previous_conversion_without_publishing_its_result() {
    let ctx = egui::Context::default();
    let mut app = crate::Desktop::initialize(&ctx, vec![], None, None, Default::default());
    let (finish, pending) = std::sync::mpsc::channel();
    let (outcome, received) = std::sync::mpsc::channel();
    app.analysis.start(&ctx, Task::Convert, move |job| {
        pending.recv_timeout(Duration::from_secs(3)).unwrap();
        outcome.send(job.cancellation.is_cancelled()).unwrap();
        Ok(Completed::Analysis(Output::Midi(vec![])))
    });
    assert!(app.operation_modal_active());
    app.request_transition(crate::Transition::New, &ctx);
    finish.send(()).unwrap();
    assert!(received.recv_timeout(Duration::from_secs(3)).unwrap());
    app.analysis.poll_worker();
    assert!(!app.operation_modal_active());
    assert!(app.analysis.output.is_none());
    assert!(app.analysis.error.is_none());
}
