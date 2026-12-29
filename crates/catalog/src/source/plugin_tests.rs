// SPDX-License-Identifier: AGPL-3.0-only

use super::*;
use crate::{Catalog, Store};
use serde_json::{Value, json};
use std::{cell::RefCell, collections::VecDeque, io::Cursor};
use zip::{ZipWriter, write::SimpleFileOptions};

const RELEASE: &str = "https://github.com/example/fixture/releases/download/v2.0/plugin.zip";
const REDIRECT: &str = "https://release-assets.githubusercontent.com/fixture?temporary=1";
type Response = ureq::http::Response<ureq::Body>;

thread_local! {
    pub(super) static RESPONSES: RefCell<Option<VecDeque<(&'static str, Response)>>> = const { RefCell::new(None) };
}

pub(super) fn respond(address: &str) -> Result<Response, Error> {
    let (url, response) = RESPONSES.with_borrow_mut(|q| q.as_mut().unwrap().pop_front().unwrap());
    assert_eq!(address, url);
    Ok(response)
}

fn serve(url: &'static str, response: Response) {
    RESPONSES.with_borrow_mut(|q| q.get_or_insert_default().push_back((url, response)));
}

fn data(bytes: Vec<u8>) -> Response {
    ureq::http::Response::builder()
        .body(ureq::Body::builder().data(bytes))
        .unwrap()
}

fn index(version: &str, bytes: &[u8], url: &str) -> Value {
    let platform = match (std::env::consts::OS, std::env::consts::ARCH) {
        ("macos", _) => "macos-universal",
        ("linux", "aarch64") => "linux-arm64",
        ("linux", _) => "linux-x64",
        ("windows", "aarch64") => "windows-arm64",
        ("windows", _) => "windows-x64",
        _ => unreachable!(),
    };
    json!({"schema":1,"plugins":[{
        "id":"synthetic","name":"Synth","developer":"Example","license":"MIT",
        "repo":"https://github.com/example/fixture",
        "provides":[{"format":"VST3","name":"Synth"}],
        "versions":[{"version":version,"assets":{(platform):{
            "url":url, "size":bytes.len(),"sha256":sha256(bytes),"bundles":["Synth.vst3"]
        }}}]
    }]})
}

fn load(index: Value) -> Catalog {
    serve(
        index_url(Kind::Plugin),
        data(serde_json::to_vec(&index).unwrap()),
    );
    Catalog::load(Source::nota(Kind::Plugin), &Cancellation::default()).unwrap()
}

/// RegistryClient.cs 20 and 47-92 at ea4778c2.
#[test]
fn f1687_a_public_index_is_kept_for_a_day_and_answers_without_the_network() {
    let root = tempfile::tempdir().unwrap();
    let store = Store::new(root.path().join("catalog"));
    let cancel = Cancellation::default();
    let list = |version| serde_json::to_vec(&index(version, b"synthetic", RELEASE)).unwrap();
    let failure = || {
        ureq::http::Response::builder()
            .status(503)
            .body(ureq::Body::builder().data(Vec::new()))
            .unwrap()
    };
    let url = index_url(Kind::Plugin);
    let version = |catalog: &Catalog| catalog.packages()[0].version.clone();
    assert!(store.saved_index(Kind::Plugin, &cancel).is_none());
    serve(url, failure());
    assert!(store.public_index(Kind::Plugin, false, &cancel).is_err());

    serve(url, data(list("v1.0")));
    let first = store.public_index(Kind::Plugin, false, &cancel).unwrap();
    assert_eq!(version(&first), "v1.0");
    assert!(first.saved_at().is_none());

    // A copy of today answers without a request, and each registry has its own copy.
    let copy = store.public_index(Kind::Plugin, false, &cancel).unwrap();
    assert_eq!(version(&copy), "v1.0");
    assert!(copy.saved_at().is_some());
    assert_eq!(copy.source(), &Source::nota(Kind::Plugin));
    assert!(store.saved_index(Kind::Skill, &cancel).is_none());

    serve(url, data(list("v2.0")));
    let fresh = store.public_index(Kind::Plugin, true, &cancel).unwrap();
    assert_eq!(version(&fresh), "v2.0");

    // A damaged list never replaces the copy, and an unreachable registry falls back to it.
    for response in [data(b"{".to_vec()), failure()] {
        serve(url, response);
        let copy = store.public_index(Kind::Plugin, true, &cancel).unwrap();
        assert_eq!(version(&copy), "v2.0");
        assert!(copy.saved_at().is_some());
    }

    // After a day the registry is asked again.
    let file = std::fs::read_dir(root.path().join("catalog")).unwrap();
    let file = file.flatten().find(|file| file.path().is_file()).unwrap();
    let old = std::time::SystemTime::now() - Duration::from_secs(25 * 60 * 60);
    let copy = File::options().write(true).open(file.path()).unwrap();
    copy.set_modified(old).unwrap();
    let kept = store.saved_index(Kind::Plugin, &cancel).unwrap();
    assert_eq!(kept.saved_at(), Some(old));
    serve(url, data(list("v3.0")));
    let renewed = store.public_index(Kind::Plugin, false, &cancel).unwrap();
    assert_eq!(version(&renewed), "v3.0");

    std::fs::write(file.path(), b"damaged").unwrap();
    assert!(store.saved_index(Kind::Plugin, &cancel).is_none());
    cancel.cancel();
    assert!(matches!(
        store.public_index(Kind::Plugin, true, &cancel),
        Err(Error::Cancelled)
    ));
}

#[test]
fn approved_public_vst3_verifies_release_and_keeps_previous_build_on_failed_update() {
    let Some(module) = crate::payload::plugin_module("Synth.vst3") else {
        return;
    };
    let mut zip = ZipWriter::new(Cursor::new(Vec::new()));
    zip.start_file_from_path(
        Path::new("Synth.vst3").join(&module),
        SimpleFileOptions::default(),
    )
    .unwrap();
    zip.write_all(b"synthetic module").unwrap();
    let bytes = zip.finish().unwrap().into_inner();
    let root = tempfile::tempdir().unwrap();
    let store = Store::new(root.path().to_owned());
    let cancel = Cancellation::default();
    let catalog = load(index("2.0.0.9", &bytes, RELEASE));
    let plugin = &catalog.packages()[0];
    let selected = std::slice::from_ref(&plugin.key);
    assert_eq!(catalog.desktop_unavailable_reason(plugin), None);
    assert!(matches!(
        store.plan_install(&catalog, selected),
        Err(Error::Unavailable)
    ));
    let plan = || store.plan_desktop_install(&catalog, selected).unwrap();
    assert!(matches!(
        store.apply(plan(), "", &cancel, |_| {}),
        Err(Error::Confirmation("INSTALL"))
    ));
    serve(
        RELEASE,
        ureq::http::Response::builder()
            .status(302)
            .header("Location", REDIRECT)
            .body(ureq::Body::builder().data(Vec::<u8>::new()))
            .unwrap(),
    );
    serve(REDIRECT, data(bytes.clone()));
    let receipt = store.apply(plan(), "INSTALL", &cancel, |_| {}).unwrap();
    assert_eq!(receipt[0].catalog_source, index_url(Kind::Plugin));
    assert_eq!(receipt[0].asset_source, RELEASE);
    assert_eq!(receipt[0].version, "2.0.0.9");
    let store = Store::new(root.path().to_owned());
    assert_eq!(store.installed().unwrap(), receipt);
    assert!(
        !fs::read_to_string(root.path().join("installed.json"))
            .unwrap()
            .contains("temporary")
    );
    let path = store.installed_plugin_path(&plugin.key).unwrap().unwrap();
    assert_eq!(fs::read(path.join(module)).unwrap(), b"synthetic module");
    assert!(store.plan_desktop_install(&catalog, selected).is_err());
    let update = load(index("2.0.0.10", &bytes, RELEASE));
    for corrupt in [vec![0; bytes.len()], bytes[1..].to_vec()] {
        serve(RELEASE, data(corrupt));
        let plan = store.plan_desktop_install(&update, selected).unwrap();
        assert!(store.apply(plan, "INSTALL", &cancel, |_| {}).is_err());
        assert_eq!(store.installed().unwrap(), receipt);
        assert!(path.exists());
    }
    serve(RELEASE, data(bytes));
    store
        .apply(
            store.plan_desktop_install(&update, selected).unwrap(),
            "INSTALL",
            &cancel,
            |_| {},
        )
        .unwrap();
    assert_eq!(store.installed().unwrap()[0].version, "2.0.0.10");
    assert!(store.plan_desktop_install(&catalog, selected).is_err());
    assert!(!path.exists());
    RESPONSES.with_borrow_mut(|q| assert!(q.take().unwrap().is_empty()));
}

#[test]
fn f1687_public_tar_release_follows_one_redirect_and_installs() {
    const RELEASE: &str =
        "https://github.com/example/fixture/releases/download/v2.0/plugin-linux.tar.gz";
    let Some(module) = crate::payload::plugin_module("Synth.vst3") else {
        return;
    };
    let mut tar = tar::Builder::new(flate2::write::GzEncoder::new(
        Vec::new(),
        flate2::Compression::fast(),
    ));
    let mut header = tar::Header::new_gnu();
    header.set_size(9);
    tar.append_data(
        &mut header,
        Path::new("Synth.vst3").join(&module),
        &b"synthetic"[..],
    )
    .unwrap();
    let bytes = tar.into_inner().unwrap().finish().unwrap();
    let root = tempfile::tempdir().unwrap();
    let store = Store::new(root.path().to_owned());
    let catalog = load(index("2.0", &bytes, RELEASE));
    let key = catalog.packages()[0].key.clone();
    let redirect = ureq::http::Response::builder()
        .status(302)
        .header("Location", REDIRECT)
        .body(ureq::Body::builder().data(Vec::<u8>::new()));
    serve(RELEASE, redirect.unwrap());
    serve(REDIRECT, data(bytes));
    let plan = store
        .plan_desktop_install(&catalog, std::slice::from_ref(&key))
        .unwrap();
    store
        .apply(plan, "INSTALL", &Cancellation::default(), |_| {})
        .unwrap();
    let bundle = store.installed_plugin_path(&key).unwrap().unwrap();
    assert_eq!(fs::read(bundle.join(module)).unwrap(), b"synthetic");
    RESPONSES.with_borrow_mut(|q| assert!(q.take().unwrap().is_empty()));
}

#[test]
fn public_vst3_requires_the_publishers_release_and_a_supported_build() {
    if crate::payload::plugin_module("Synth.vst3").is_none() {
        return;
    }
    let root = tempfile::tempdir().unwrap();
    let store = Store::new(root.path().to_owned());
    for url in [
        "https://github.com/other/fixture/releases/download/v2/plugin.zip",
        "https://github.com/example/fixture/archive/v2.zip",
        "https://github.com/example/fixture/archive/v2.tar.gz",
        "https://github.com/example/fixture/releases/download/v2/plugin.exe",
        "https://github.com/example/fixture/releases/download/v2/plugin.zip?key=1",
        "https://github.com/example/fixture/releases/download/v2/../plugin.zip",
        "https://github.com.invalid/example/fixture/releases/download/v2/plugin.zip",
        "http://github.com/example/fixture/releases/download/v2/plugin.zip",
        "file:///tmp/plugin.zip",
    ] {
        let catalog = load(index("2.0", b"fixture", url));
        let plugin = &catalog.packages()[0];
        assert!(
            catalog.desktop_unavailable_reason(plugin).is_some(),
            "{url}"
        );
        assert!(
            store
                .plan_desktop_install(&catalog, std::slice::from_ref(&plugin.key))
                .is_err()
        );
    }
    let catalog = load(index("1..2", b"fixture", RELEASE));
    assert!(
        catalog
            .packages()
            .iter()
            .all(|item| catalog.desktop_unavailable_reason(item).is_some())
    );
    let catalog = load(index("2.0", b"fixture", RELEASE));
    let plugin = &catalog.packages()[0];
    assert!(
        store
            .plan_desktop_install(&catalog, std::slice::from_ref(&plugin.key))
            .is_ok()
    );
    RESPONSES.with_borrow_mut(|q| assert!(q.take().unwrap().is_empty()));
}
