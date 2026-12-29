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
