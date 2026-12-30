// SPDX-License-Identifier: AGPL-3.0-only

use std::fs;

use super::*;
use crate::analysis::tests::workflow::{Panel, node};
use ndms_analysis::{
    AnalysisError, Cancellation, Job, Model, Pin, lilt::DECODER_NAMES, runtime_pin,
};

const ABC: &str = "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad";
const HELLO: &str = "2cf24dba5fb0a30e26e83b2ac5b9e29e1b161e5c1fa7425e73043362938b9824";

fn open(state: &Path, source: &Path) -> Panel {
    let mut ui = Panel::new();
    ui.panel = AnalysisPanel::new(Some(state));
    let store = ui.panel.models.store.as_mut().unwrap();
    for (package, files) in [
        (Package::Runtime, vec![runtime_pin().unwrap().library.name]),
        (Package::Pitch, vec!["nmp.onnx"]),
        (
            Package::Manual,
            vec!["model_quantized.onnx", "tokenizer.json"],
        ),
    ] {
        let pins = files
            .into_iter()
            .map(|name| {
                fs::write(source.join(name), b"abc").unwrap();
                Pin {
                    name,
                    bytes: 3,
                    sha256: ABC,
                }
            })
            .collect();
        store.fixtures.insert(package, pins);
    }
    ui.panel.show_model_manager();
    ui.frame(None);
    ui.wait();
    ui
}

fn install(ui: &mut Panel, folder: &Path, model: Package) {
    ui.select(Selection::Install(Import {
        model,
        pair: ui.panel.models.pair(),
        folder: folder.into(),
    }));
    ui.wait();
    assert_eq!(ui.panel.error, None);
}

#[test]
fn a_download_requires_confirmation_and_shares_the_runtime_after_install() {
    if runtime_pin().is_none() {
        return;
    }
    let state = tempfile::tempdir().unwrap();
    let source = tempfile::tempdir().unwrap();
    let mut ui = open(state.path(), source.path());
    let frame = ui.frame(None);
    ui.click(&frame, "Download Basic Pitch…");
    let frame = ui.frame(None);
    node(&frame, "Download and install");
    assert!(ui.panel.worker.is_none());
    assert!(!ui.panel.models.store.as_ref().unwrap().exists());
    ui.click(&frame, "Cancel download");
    let ctx = eframe::egui::Context::default();
    ui.panel
        .download_model(&ctx, Package::Pitch, |_| panic!("cancelled"));
    assert!(ui.panel.worker.is_none());
    let frame = ui.frame(None);
    ui.click(&frame, "Download Basic Pitch…");
    ui.panel.download_model(&ctx, Package::Pitch, |_| {
        Ok(Box::new(std::io::Cursor::new(b"abc")))
    });
    assert!(ui.panel.worker.is_some());
    ui.wait();
    assert_eq!(ui.panel.error, None);
    assert!(ui.panel.assets.as_ref().unwrap().ready(Model::BasicPitch));
    assert_eq!(ui.panel.models.pending, None);
    let frame = ui.frame(None);
    node(&frame, "Remove Basic Pitch…");
    ui.click(&frame, "Download multilingual-e5-small…");
    ui.panel.download_model(&ctx, Package::Manual, |url| {
        assert!(url.starts_with("https://huggingface.co/"));
        Ok(Box::new(std::io::Cursor::new(b"abc")))
    });
    ui.wait();
    assert_eq!(ui.panel.error, None);
    assert!(ui.panel.installed_search_folder().is_some());
    assert!(ui.panel.assets.as_ref().unwrap().ready(Model::BasicPitch));
}

#[test]
fn local_install_restore_and_confirmation_use_only_the_managed_copy() {
    let Some(runtime) = runtime_pin() else { return };
    let state = tempfile::tempdir().unwrap();
    let source = tempfile::tempdir().unwrap();
    let mut ui = open(state.path(), source.path());
    let frame = ui.frame(None);
    assert!(!node(&frame, "Install Basic Pitch…").1.is_disabled());
    install(&mut ui, source.path(), Package::Pitch);
    let assets = ui.panel.assets.as_ref().unwrap();
    assert!(assets.ready(Model::BasicPitch));
    assert!(!assets.ready(Model::HtDemucs));
    let folder = assets.folder.clone();
    assert!(ui.panel.installed_search_folder().is_none());
    assert!(ui.panel.lilt_models().is_none());
    install(&mut ui, source.path(), Package::Manual);
    drop(ui);
    let mut ui = open(state.path(), source.path());
    assert_eq!(ui.panel.installed_search_folder(), Some(folder.as_path()));
    let frame = ui.frame(None);
    ui.click(&frame, "Remove Basic Pitch…");
    let frame = ui.frame(None);
    ui.click(&frame, "Keep model");
    assert!(folder.join("nmp.onnx").exists());
    let frame = ui.frame(None);
    ui.click(&frame, "Remove Basic Pitch…");
    let frame = ui.frame(None);
    ui.click(&frame, "Confirm removal");
    ui.wait();
    assert!(!ui.panel.assets.as_ref().unwrap().ready(Model::BasicPitch));
    assert!(!folder.join("nmp.onnx").exists());
    assert!(folder.join(runtime.library.name).exists());
    assert_eq!(fs::read(source.path().join("nmp.onnx")).unwrap(), b"abc");
    let frame = ui.frame(None);
    ui.click(&frame, "Remove multilingual-e5-small…");
    let frame = ui.frame(None);
    ui.click(&frame, "Confirm removal");
    ui.wait();
    assert!(ui.panel.installed_search_folder().is_none());
    assert!(ui.panel.assets.is_none());
    assert!(!folder.join(runtime.library.name).exists());
    assert!(source.path().join("tokenizer.json").exists());
}

#[test]
fn managed_lilt_needs_two_provider_values_and_rechecks_after_restart() {
    let Some(runtime) = runtime_pin() else { return };
    let state = tempfile::tempdir().unwrap();
    let source = tempfile::tempdir().unwrap();
    let mut ui = open(state.path(), source.path());
    if DecoderPair::configured().is_none() {
        let frame = ui.frame(None);
        assert!(node(&frame, "Install LILT…").1.is_disabled());
        ui.panel.models.identities = [("3".into(), ABC.into()), ("5".into(), HELLO.into())];
        let frame = ui.frame(None);
        assert!(node(&frame, "Install LILT…").1.is_disabled());
        ui.select(Selection::Install(Import {
            model: Package::Lilt,
            pair: ui.panel.models.pair(),
            folder: source.path().into(),
        }));
        assert!(ui.panel.worker.is_none());
        assert!(ui.panel.error.as_deref().unwrap().contains("Confirm both"));
        ui.panel.models.confirmed = true;
        let frame = ui.frame(None);
        assert!(!node(&frame, "Install LILT…").1.is_disabled());
    }
    fs::write(source.path().join(DECODER_NAMES[0]), b"abc").unwrap();
    fs::write(source.path().join(DECODER_NAMES[1]), b"hello").unwrap();
    install(&mut ui, source.path(), Package::Lilt);
    let folder = ui.panel.assets.as_ref().unwrap().folder.clone();
    drop(ui);
    let ui = open(state.path(), source.path());
    let models = ui.panel.lilt_models().unwrap();
    let mut job = Job {
        cancellation: &Cancellation::default(),
        progress: &mut |_| {},
    };
    assert!(
        matches!(models.open(&mut job), Err(AnalysisError::Asset(AssetStatus::LengthMismatch {expected, actual: 3})) if expected == runtime.library.bytes)
    );
    fs::write(folder.join(DECODER_NAMES[1]), b"other").unwrap();
    assert!(matches!(
        models.open(&mut job),
        Err(AnalysisError::Asset(AssetStatus::DigestMismatch))
    ));
    let ui = open(state.path(), source.path());
    assert!(ui.panel.lilt_models().is_none());
    assert_eq!(
        fs::read(source.path().join(DECODER_NAMES[1])).unwrap(),
        b"hello"
    );
}

#[test]
fn a_missing_tokenizer_cannot_activate_the_search_model_or_copy_its_runtime() {
    if runtime_pin().is_none() {
        return;
    }
    let state = tempfile::tempdir().unwrap();
    let source = tempfile::tempdir().unwrap();
    let mut ui = open(state.path(), source.path());
    fs::remove_file(source.path().join("tokenizer.json")).unwrap();
    ui.select(Selection::Install(Import {
        model: Package::Manual,
        pair: None,
        folder: source.path().into(),
    }));
    ui.wait();
    assert!(
        ui.panel
            .error
            .as_deref()
            .unwrap()
            .contains("tokenizer.json")
    );
    assert!(ui.panel.installed_search_folder().is_none());
    let store = ui.panel.models.store.as_ref().unwrap();
    assert!(!store.folder.join("model_quantized.onnx").exists());
    assert!(
        !store
            .folder
            .join(runtime_pin().unwrap().library.name)
            .exists()
    );
    assert!(!store.exists());
}

#[test]
fn removing_pitch_preserves_the_selected_external_folder_and_installed_search() {
    if runtime_pin().is_none() {
        return;
    }
    let state = tempfile::tempdir().unwrap();
    let source = tempfile::tempdir().unwrap();
    let mut ui = open(state.path(), source.path());
    install(&mut ui, source.path(), Package::Manual);
    install(&mut ui, source.path(), Package::Pitch);
    ui.select(Selection::Assets(source.path().to_owned()));
    ui.wait();
    let external = ui.panel.assets.as_ref().unwrap().folder.clone();
    let search = ui.panel.installed_search_folder().unwrap().to_owned();
    let ctx = Context::default();
    ui.panel.remove_model(&ctx, Package::Pitch);
    assert_eq!(ui.panel.installed_search_folder(), Some(search.as_path()));
    ui.wait();
    assert_eq!(ui.panel.assets.as_ref().unwrap().folder, external);
    assert_eq!(ui.panel.installed_search_folder(), Some(search.as_path()));
    ui.panel.remove_model(&ctx, Package::Manual);
    assert!(ui.panel.installed_search_folder().is_none());
    ui.wait();
    assert_eq!(ui.panel.assets.as_ref().unwrap().folder, external);
}

/// MainWindow.Stems.cs:23, 78-97: the download needs a yes, and the separation follows it.
#[test]
fn f0938_a_download_that_the_clip_menu_asked_for_goes_on_with_the_separation() {
    use crate::{Desktop, Workspace, analysis::ClipAnalysis};
    use serde_json::json;
    use std::time::{Duration, Instant};

    if runtime_pin().is_none() || !ndms_analysis::ONNX_ENABLED {
        return;
    }
    #[derive(Clone, Copy, Debug, PartialEq)]
    enum Answer {
        Download,
        FailedDownload,
        Cancel,
        Close,
        ReplaceProject,
        RemoveClip,
    }
    let song = tempfile::tempdir().unwrap();
    let wave = song.path().join("mix.wav");
    crate::analysis::tests::tone(&wave, 440., 1.);
    let document = ndms_project::ProjectDocument::new()
        .with_sample_file(song.path(), &wave)
        .unwrap();
    let sample = document.sample_files().next().unwrap().1.to_owned();
    let mut manifest = document.manifest().clone();
    manifest["tracks"] = json!([{"type": 0, "name": "Input", "audioClips": [
        {"sample": sample, "name": "Other", "startBeat": 4, "lengthFrames": 20_000},
        {"sample": sample, "name": "Mix", "startBeat": 0, "lengthFrames": 40_000},
    ]}]);
    let document = document.with_manifest(manifest).unwrap();
    for answer in [
        Answer::Download,
        Answer::FailedDownload,
        Answer::Cancel,
        Answer::Close,
        Answer::ReplaceProject,
        Answer::RemoveClip,
    ] {
        let state = tempfile::tempdir().unwrap();
        let source = tempfile::tempdir().unwrap();
        let mut ui = open(state.path(), source.path());
        ui.panel.models.close();
        let store = ui.panel.models.store.as_mut().unwrap();
        let pin = Pin {
            name: "htdemucs.onnx",
            bytes: 3,
            sha256: ABC,
        };
        store.fixtures.insert(Package::Stems, vec![pin]);
        let ctx = Context::default();
        let mut app = Desktop::empty(None, vec![]);
        app.analysis = std::mem::take(&mut ui.panel);
        app.workspace = Some(Workspace::new(document.clone(), &ctx, false));
        let session = &app.workspace.as_ref().unwrap().session;
        let (stamp, track) = (session.stamp(), session.track_id(0).unwrap());
        let clip = session
            .clip_id(track, ndms_session::ClipKind::Audio, 1)
            .unwrap();
        app.begin_clip_analysis(&ctx, stamp, track, 1, ClipAnalysis::Stems);
        app.tick_clip_analysis(&ctx);
        assert!(app.analysis_visible && app.analysis.worker.is_none());
        assert!(app.analysis.models.asks_for(Model::HtDemucs));
        assert!(app.analysis.waiting.is_some(), "{answer:?}");

        match answer {
            Answer::Cancel => app.analysis.models.pending = None,
            Answer::Close => app.analysis_visible = false,
            _ => {
                let fails = answer == Answer::FailedDownload;
                app.analysis
                    .download_model(&ctx, Package::Stems, move |url| {
                        assert!(url.starts_with("https://"));
                        let body: &[u8] = if fails { b"xyz" } else { b"abc" };
                        Ok(Box::new(std::io::Cursor::new(body)))
                    });
                assert!(app.analysis.worker.is_some());
            }
        }
        match answer {
            Answer::ReplaceProject => {
                app.workspace = Some(Workspace::new(document.clone(), &ctx, false));
            }
            Answer::RemoveClip => {
                let session = &mut app.workspace.as_mut().unwrap().session;
                let remove = ndms_session::Command::DeleteClip { clip };
                session.apply(session.stamp(), &[remove]).unwrap();
            }
            _ => {}
        }
        let deadline = Instant::now() + Duration::from_secs(10);
        while app.analysis.waiting.is_some() {
            app.tick_clip_analysis(&ctx);
            assert!(Instant::now() < deadline, "{answer:?}");
            std::thread::sleep(Duration::from_millis(2));
        }
        let goes_on = answer == Answer::Download;
        assert_eq!(app.analysis.converting(), goes_on, "{answer:?}");
        assert_eq!(
            app.analysis.error.is_some(),
            answer == Answer::FailedDownload
        );
        if goes_on {
            assert!(!app.analysis_visible && !app.analysis.models.visible);
            // The stand-in is no model, so the analysis ends without a change.
            while app.analysis.converting() {
                app.tick_clip_analysis(&ctx);
                assert!(Instant::now() < deadline);
                std::thread::sleep(Duration::from_millis(2));
            }
            assert!(!app.workspace.as_ref().unwrap().session.can_undo());
        }
    }
}
