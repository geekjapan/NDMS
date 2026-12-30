// SPDX-License-Identifier: AGPL-3.0-only

use super::super::{Inventory, Package, Store};
use super::*;
use ndms_analysis::{AssetStatus, Cancellation, Job, Model, Stage};
use std::{fs, io::Cursor};

#[test]
fn f1697_a_model_is_downloaded_through_the_proxy() {
    let asked = crate::settings::updates::tests::asked_of_a_proxy(|network| {
        assert!(open_through(network, &format!("{E5}/tokenizer.json")).is_err());
    });
    assert_eq!(asked, "CONNECT huggingface.co:443 HTTP/1.1");
}

const ABC: &str = "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad";

fn store(root: &std::path::Path) -> Store {
    let mut store = Store::new(root);
    for package in [
        Package::Pitch,
        Package::Stems,
        Package::Manual,
        Package::Runtime,
    ] {
        let files = package
            .files(None)
            .unwrap()
            .into_iter()
            .map(|pin| Pin {
                name: pin.name,
                bytes: 3,
                sha256: ABC,
            })
            .collect();
        store.fixtures.insert(package, files);
    }
    store
}

fn abc() -> Box<dyn Read> {
    Box::new(Cursor::new(b"abc"))
}

#[test]
fn catalog_uses_the_six_provider_runtime_names_and_the_fixed_model_versions() {
    for (os, cpu, expected) in [
        ("linux", "aarch64", "linux-aarch64.so"),
        ("linux", "x86_64", "linux-x64.so"),
        ("macos", "aarch64", "osx-arm64.dylib"),
        ("macos", "x86_64", "osx-x86_64.dylib"),
        ("windows", "aarch64", "win-arm64.dll"),
        ("windows", "x86_64", "win-x64.dll"),
    ] {
        assert_eq!(runtime_suffix(os, cpu), Some(expected));
    }
    assert!(runtime_suffix("linux", "riscv64").is_none());
    assert!(
        location(Model::BasicPitch.pin())
            .unwrap()
            .contains("/v0.4.0/")
    );
    assert!(
        location(Model::HtDemucs.pin())
            .unwrap()
            .ends_with("/htdemucs-v1/htdemucs.onnx")
    );
    assert!(
        location(Pin {
            name: "other",
            ..Model::BasicPitch.pin()
        })
        .is_none()
    );
    for pin in Package::Manual.files(None).unwrap() {
        assert!(location(pin).unwrap().starts_with(E5));
    }
}

#[test]
fn only_the_provider_and_its_artifact_hosts_can_serve_downloads() {
    let github = "https://github.com/nota-daw/nota-models/releases/download/v1/asset";
    let asset = "https://release-assets.githubusercontent.com/ticket?temporary=1";
    assert_eq!(redirect(github, asset).as_deref(), Some(asset));
    assert_eq!(
        redirect(E5, "/api/resolve-cache/a").as_deref(),
        Some("https://huggingface.co/api/resolve-cache/a")
    );
    assert!(redirect(E5, "https://cas-bridge.xethub.hf.co/x").is_some());
    for other in [
        "http://release-assets.githubusercontent.com/file",
        "//release-assets.githubusercontent.com/file",
        "https://release-assets.githubusercontent.com.other.invalid/",
        "https://huggingface.co/a",
        "https://other.invalid@release-assets.githubusercontent.com/file",
        "https://release-assets.githubusercontent.com:8000/file",
    ] {
        assert!(redirect(github, other).is_none(), "{other}");
    }
    assert!(redirect(E5, asset).is_none());
}

#[test]
fn download_reuses_verified_runtime_and_refuses_unapproved_or_stale_packages() {
    if runtime_pin().is_none() {
        return;
    }
    let dir = tempfile::tempdir().unwrap();
    let store = store(dir.path());
    let mut urls = Vec::new();
    let mut progress = Vec::new();
    let mut job = Job {
        cancellation: &Cancellation::default(),
        progress: &mut |p| {
            if p.stage == Stage::Download {
                progress.push(p.completed);
            }
        },
    };
    let mut fetch = |url: &str| {
        urls.push(url.to_owned());
        Ok(abc())
    };
    let first = store
        .download(&Inventory::default(), Package::Manual, &mut fetch, &mut job)
        .unwrap();
    let second = store
        .download(&first, Package::Pitch, &mut fetch, &mut job)
        .unwrap();
    for package in [Package::Lilt, Package::Runtime, Package::Pitch] {
        assert!(
            store
                .download(&second, package, |_| panic!("unexpected request"), &mut job)
                .is_err()
        );
    }
    assert!(
        store
            .download(
                &first,
                Package::Stems,
                |_| panic!("stale inventory"),
                &mut job
            )
            .is_err()
    );
    assert_eq!(store.inspect(&mut job).unwrap(), second);
    assert_eq!(urls.len(), 6);
    assert_eq!(
        urls.iter()
            .filter(|url| url.contains("onnxruntime-1.23.2"))
            .count(),
        3
    );
    assert_eq!(
        urls.iter()
            .filter(|url| url.ends_with("ThirdPartyNotices.txt"))
            .count(),
        1
    );
    assert_eq!(
        urls.iter()
            .filter(|url| url.ends_with("LICENSE.txt"))
            .count(),
        1
    );
    assert_eq!(urls.last().unwrap(), PITCH);
    assert_eq!(progress, [0, 3].repeat(6));
}

#[test]
fn interrupted_oversized_short_and_wrong_files_never_publish_a_partial_model() {
    if runtime_pin().is_none() {
        return;
    }
    let dir = tempfile::tempdir().unwrap();
    let store = store(dir.path());
    for invalid in [&b"abcd"[..], b"ab", b"xyz", b""] {
        let mut job = Job {
            cancellation: &Cancellation::default(),
            progress: &mut |_| {},
        };
        let failed = store
            .download(
                &Inventory::default(),
                Package::Manual,
                |url| {
                    if !url.ends_with("tokenizer.json") {
                        return Ok(abc());
                    }
                    if invalid.is_empty() {
                        return Err("interrupted".into());
                    }
                    Ok(Box::new(Cursor::new(invalid)))
                },
                &mut job,
            )
            .unwrap_err();
        assert!(failed.contains("tokenizer.json"), "{failed}");
        assert!(!store.exists());
        assert!(
            fs::read_dir(&store.folder)
                .unwrap()
                .all(|file| file.unwrap().file_name() == ".ndms-lock")
        );
    }
    let stop = Cancellation::default();
    let mut job = Job {
        cancellation: &stop,
        progress: &mut |p| {
            if p.stage == Stage::Download && p.completed > 0 {
                stop.cancel();
            }
        },
    };
    let mut calls = 0;
    assert!(
        store
            .download(
                &Inventory::default(),
                Package::Pitch,
                |_| {
                    calls += 1;
                    Ok(abc())
                },
                &mut job
            )
            .is_err()
    );
    assert_eq!(calls, 1);
    assert!(!store.exists());
    assert!(!store.folder.join("nmp.onnx").exists());
}

#[test]
#[ignore = "requires all seven pinned files in NDMS_ANALYSIS_ASSETS"]
fn pinned_model_files_stream_through_the_install_and_removal_path_offline() {
    let source = std::path::PathBuf::from(std::env::var_os("NDMS_ANALYSIS_ASSETS").unwrap());
    let dir = tempfile::tempdir().unwrap();
    let store = Store::new(dir.path());
    let packages = [Package::Pitch, Package::Stems, Package::Manual];
    let files = packages
        .into_iter()
        .chain([Package::Runtime])
        .flat_map(|package| package.files(None).unwrap())
        .map(|pin| (location(pin).unwrap(), source.join(pin.name)))
        .collect::<std::collections::BTreeMap<_, _>>();
    let mut job = Job {
        cancellation: &Cancellation::default(),
        progress: &mut |_| {},
    };
    let mut installed = Inventory::default();
    let mut requested = Vec::new();
    for package in packages {
        installed = store
            .download(
                &installed,
                package,
                |url| {
                    requested.push(url.to_owned());
                    Ok(Box::new(fs::File::open(&files[url]).unwrap()))
                },
                &mut job,
            )
            .unwrap();
        assert_eq!(installed.status(package), AssetStatus::Verified);
        assert_eq!(store.inspect(&mut job).unwrap(), installed);
    }
    requested.sort();
    assert_eq!(requested, files.into_keys().collect::<Vec<_>>());
    for package in packages {
        installed = store.remove(&installed, package, &mut job).unwrap();
    }
    assert_eq!(store.inspect(&mut job).unwrap(), Inventory::default());
}
