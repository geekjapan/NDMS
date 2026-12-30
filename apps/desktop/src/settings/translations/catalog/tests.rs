// SPDX-License-Identifier: AGPL-3.0-only

use super::*;
use crate::settings::{Page, Preferences, Settings, tests::Store};
use serde_json::{Value, json};
use std::{
    sync::{
        Arc, Mutex,
        atomic::{AtomicUsize, Ordering},
    },
    time::Instant,
};

#[test]
fn f2138_the_translation_catalog_is_read_through_the_proxy() {
    let asked = crate::settings::updates::tests::asked_of_a_proxy(|network| {
        assert_eq!(fetch_through(network, INDEX, 1), Err(UNREACHABLE));
    });
    assert_eq!(asked, "CONNECT raw.githubusercontent.com:443 HTTP/1.1");
}

const COMMIT: &str = "0123456789abcdef0123456789abcdef01234567";
const HASH: &str = "7fb1533646276f1334f034cb374bd90620c3404856d1930e6942d62e2f08ff47";
const FRENCH: &str = r#"{"formatVersion":2,"code":"fr","name":"Francais","plural":"one_is_0_1","strings":{"common.file":"Fichier"}}"#;

fn entry(version: u32, bytes: &[u8]) -> Value {
    json!({
        "code": "fr",
        "name": "Français",
        "version": version,
        "commit": COMMIT,
        "path": "languages/fr.json",
        "size": bytes.len(),
        "sha256": ndms_catalog::sha256(bytes),
        "coverage": {"0123456789abcdef": 87}
    })
}

fn index(languages: Vec<Value>) -> Vec<u8> {
    serde_json::to_vec(&json!({
        "formatVersion": 1,
        "references": {"0.58.0": "0123456789abcdef", "develop": "0123456789abcdef"},
        "languages": languages
    }))
    .unwrap()
}

#[test]
fn f2138_catalog_validates_entries_and_pinned_payloads() {
    let bytes = FRENCH.as_bytes();
    let mut valid = entry(1, bytes);
    valid["sha256"] = json!(HASH);
    let mut entries = vec![Value::Null, json!({"code": "xx"}), valid.clone()];
    for (key, malicious) in [
        ("code", json!("../fr")),
        ("code", json!("fr-east-123456")),
        ("code", json!("en")),
        ("code", json!("ja")),
        ("commit", json!("published")),
        ("commit", json!("0123456")),
        ("path", json!("/languages/fr.json")),
        ("path", json!("languages/../fr.json")),
        ("path", json!("languages/%2e%2e/fr.json")),
        ("path", json!("languages/fr.json?x=1")),
        ("path", json!("languages/#fr.json")),
        ("path", json!("languages\\fr.json")),
        ("path", json!("https://example.invalid/fr.json")),
        ("version", json!(0)),
        ("size", json!(MAX_FILE_BYTES + 1)),
        ("sha256", json!("missing")),
        ("name", json!(" \n ")),
    ] {
        let mut invalid = valid.clone();
        invalid[key] = malicious;
        entries.push(invalid);
    }
    let offers = parse_index(&index(entries)).unwrap();
    let [offer] = offers.as_slice() else {
        panic!("expected one safe offer")
    };
    assert_eq!(offer.code, "fr");
    assert!(parse_index(&index(vec![valid.clone(), valid])).is_err());
    assert!(parse_index(br#"{"formatVersion":2,"languages":[]}"#).is_err());
    assert!(parse_index(&vec![b' '; MAX_INDEX_BYTES as usize + 1]).is_err());

    let download = |offer: Offer, payload: &[u8]| {
        Request::Download(offer).read(|path, limit| {
            assert_eq!(path, format!("{COMMIT}/languages/fr.json"));
            assert_eq!(limit, bytes.len() as u64);
            Ok(payload.to_vec())
        })
    };
    let Ok(Reply::Download(_, pack)) = download(offer.clone(), bytes) else {
        panic!("valid published pack was rejected")
    };
    assert_eq!(pack.0.labels["File"], "Fichier");

    let tampered = FRENCH.replace("Fichier", "FichieR");
    assert_eq!(tampered.len(), bytes.len());
    assert_eq!(
        download(offer.clone(), tampered.as_bytes()).err(),
        Some(INVALID_DOWNLOAD)
    );
    assert_eq!(
        download(offer.clone(), &bytes[..bytes.len() - 1]).err(),
        Some(INVALID_DOWNLOAD)
    );

    for invalid in [
        FRENCH.replace("\"fr\"", "\"de\""),
        FRENCH.replace("Version\":2", "Version\":3"),
    ] {
        let [pinned] = parse_index(&index(vec![entry(1, invalid.as_bytes())]))
            .unwrap()
            .try_into()
            .ok()
            .unwrap();
        assert_eq!(
            download(pinned, invalid.as_bytes()).err(),
            Some(INVALID_DOWNLOAD)
        );
    }
}

fn frame(
    ctx: &egui::Context,
    settings: &mut Settings,
    events: Vec<egui::Event>,
) -> egui::FullOutput {
    ctx.run(
        egui::RawInput {
            events,
            screen_rect: Some(egui::Rect::from_min_size(
                egui::Pos2::ZERO,
                egui::vec2(840.0, 680.0),
            )),
            ..Default::default()
        },
        |ctx| settings.show(ctx, true, &[], &[], None, |_, _, _| {}),
    )
}

fn find(label: &str, output: &egui::FullOutput) -> Option<egui::accesskit::NodeId> {
    output
        .platform_output
        .accesskit_update
        .as_ref()
        .unwrap()
        .nodes
        .iter()
        .find(|(_, node)| node.label().or(node.value()) == Some(label))
        .map(|(id, _)| *id)
}

fn click(
    ctx: &egui::Context,
    settings: &mut Settings,
    label: &str,
    output: &egui::FullOutput,
) -> egui::FullOutput {
    let target = find(label, output).unwrap_or_else(|| panic!("missing control: {label}"));
    frame(
        ctx,
        settings,
        vec![egui::Event::AccessKitActionRequest(
            egui::accesskit::ActionRequest {
                action: egui::accesskit::Action::Click,
                target,
                data: None,
            },
        )],
    )
}

fn new_settings() -> (egui::Context, Settings) {
    let ctx = egui::Context::default();
    ctx.enable_accesskit();
    crate::theme::install_offscreen(&ctx, false);
    let mut settings = Settings::default();
    settings.open();
    settings.page = Page::Language;
    frame(&ctx, &mut settings, vec![]);
    (ctx, settings)
}

fn settle(ctx: &egui::Context, settings: &mut Settings) -> egui::FullOutput {
    let deadline = Instant::now() + Duration::from_secs(3);
    while settings.translation_catalog.active.is_some() {
        assert!(
            Instant::now() < deadline,
            "translation request did not finish"
        );
        frame(ctx, settings, vec![]);
        std::thread::yield_now();
    }
    frame(ctx, settings, vec![])
}

#[test]
fn f2138_catalog_settings_install_update_and_failure_paths() {
    let (ctx, mut settings) = new_settings();
    let responses = Arc::new(Mutex::new((1, FRENCH.to_owned(), false, false)));
    let requests = Arc::new(AtomicUsize::new(0));
    settings.translation_catalog.test_fetch = Some({
        let responses = Arc::clone(&responses);
        let requests = Arc::clone(&requests);
        Arc::new(move |path, limit| {
            requests.fetch_add(1, Ordering::Relaxed);
            let responses = responses.lock().unwrap();
            let (version, bytes, tampered, offline) = &*responses;
            if *offline {
                return Err(UNREACHABLE);
            }
            if path == INDEX {
                assert_eq!(limit, MAX_INDEX_BYTES);
                return Ok(index(vec![entry(*version, bytes.as_bytes())]));
            }
            assert_eq!(path, format!("{COMMIT}/languages/fr.json"));
            assert_eq!(limit, bytes.len() as u64);
            Ok(if *tampered {
                bytes.replace("Fichier", "FichieR").into_bytes()
            } else {
                bytes.as_bytes().to_vec()
            })
        })
    });

    let view = frame(&ctx, &mut settings, vec![]);
    assert_eq!(requests.load(Ordering::Relaxed), 0);
    click(&ctx, &mut settings, "Show available languages", &view);
    let view = settle(&ctx, &mut settings);
    assert_eq!(requests.load(Ordering::Relaxed), 1);
    click(&ctx, &mut settings, "Install · Français (fr)", &view);
    let view = settle(&ctx, &mut settings);
    assert_eq!(settings.preview().translation().text("File"), "Fichier");
    assert_eq!(settings.current.translation().text("File"), "File");
    click(&ctx, &mut settings, "Cancel", &view);
    assert!(!settings.is_open());
    assert_eq!(settings.current.translation().text("File"), "File");

    settings.open();
    let view = frame(&ctx, &mut settings, vec![]);
    click(&ctx, &mut settings, "Install · Français (fr)", &view);
    let view = settle(&ctx, &mut settings);
    click(&ctx, &mut settings, "Apply", &view);

    let mut store = Store::default();
    eframe::set_value(&mut store, "preferences", &settings.current);
    settings.current = Preferences::load(Some(&store));
    assert_eq!(settings.current.translation().text("File"), "Fichier");
    settings.remember_startup_translation();
    settings.open();
    let view = frame(&ctx, &mut settings, vec![]);
    assert!(find("Installed", &view).is_some());
    assert!(find("Update translation · Français (fr)", &view).is_none());

    *responses.lock().unwrap() = (2, FRENCH.replace("Fichier", "Fichier v2"), true, false);
    click(&ctx, &mut settings, "Refresh languages", &view);
    let view = settle(&ctx, &mut settings);
    click(
        &ctx,
        &mut settings,
        "Update translation · Français (fr)",
        &view,
    );
    let view = settle(&ctx, &mut settings);
    assert!(
        find(
            &format!("Could not download Français. {INVALID_DOWNLOAD}"),
            &view
        )
        .is_some()
    );
    assert_eq!(settings.preview().translation().text("File"), "Fichier");

    responses.lock().unwrap().3 = true;
    click(&ctx, &mut settings, "Refresh languages", &view);
    let view = settle(&ctx, &mut settings);
    assert!(find(UNREACHABLE, &view).is_some());
    assert!(find("Update translation · Français (fr)", &view).is_some());

    {
        let mut response = responses.lock().unwrap();
        response.2 = false;
        response.3 = false;
    }
    click(
        &ctx,
        &mut settings,
        "Update translation · Français (fr)",
        &view,
    );
    let view = settle(&ctx, &mut settings);
    assert_eq!(settings.preview().translation().text("File"), "Fichier v2");
    assert_eq!(settings.current.translation().text("File"), "Fichier");
    assert!(find("Update translation · Français (fr)", &view).is_none());
    click(&ctx, &mut settings, "Cancel", &view);
    assert_eq!(settings.current.translation().text("File"), "Fichier");

    settings.open();
    let view = frame(&ctx, &mut settings, vec![]);
    click(
        &ctx,
        &mut settings,
        "Update translation · Français (fr)",
        &view,
    );
    let view = settle(&ctx, &mut settings);
    click(&ctx, &mut settings, "Apply and restart", &view);
    assert_eq!(
        settings.take_settings_restart(),
        Some(crate::settings::Restart::Language)
    );

    eframe::set_value(&mut store, "preferences", &settings.current);
    settings.current = Preferences::load(Some(&store));
    assert_eq!(settings.current.translation().text("File"), "Fichier v2");
    settings.open();
    responses.lock().unwrap().0 = 1;
    let view = frame(&ctx, &mut settings, vec![]);
    click(&ctx, &mut settings, "Refresh languages", &view);
    let view = settle(&ctx, &mut settings);
    assert!(find("Installed", &view).is_some());
    assert!(find("Update translation · Français (fr)", &view).is_none());

    let folder = tempfile::tempdir().unwrap();
    let local = folder.path().join("fr.json");
    std::fs::write(&local, FRENCH.replace("Fichier", "Fichier local")).unwrap();
    settings
        .draft
        .as_mut()
        .unwrap()
        .translations
        .import(&local)
        .unwrap();
    responses.lock().unwrap().0 = 99;
    let view = frame(&ctx, &mut settings, vec![]);
    click(&ctx, &mut settings, "Refresh languages", &view);
    let view = settle(&ctx, &mut settings);
    assert_eq!(
        settings.preview().translation().text("File"),
        "Fichier local"
    );
    assert!(find("Local translation file", &view).is_some());
    assert!(find("Update translation · Français (fr)", &view).is_none());
}

#[test]
fn f2138_catalog_discarded_download_cannot_reach_reopened_settings() {
    for escape in [false, true] {
        let (ctx, mut settings) = new_settings();
        settings.startup_translation =
            Packs::default().translation(crate::settings::Language::Japanese);
        let (started, waiting) = mpsc::channel();
        let (resume, finish) = mpsc::channel();
        let finish = Mutex::new(finish);
        settings.translation_catalog.test_fetch = Some(Arc::new(move |path, _| {
            if path == INDEX {
                return Ok(index(vec![entry(1, FRENCH.as_bytes())]));
            }
            started.send(()).unwrap();
            finish
                .lock()
                .unwrap()
                .recv_timeout(Duration::from_secs(4))
                .unwrap();
            Ok(FRENCH.as_bytes().to_vec())
        }));

        let view = frame(&ctx, &mut settings, vec![]);
        click(&ctx, &mut settings, "Show available languages", &view);
        let view = settle(&ctx, &mut settings);
        click(&ctx, &mut settings, "Install · Français (fr)", &view);
        waiting.recv_timeout(Duration::from_secs(3)).unwrap();
        let disabled = |label, output: &egui::FullOutput| {
            let id = find(label, output).unwrap_or_else(|| panic!("missing control: {label}"));
            output
                .platform_output
                .accesskit_update
                .as_ref()
                .unwrap()
                .nodes
                .iter()
                .find(|(node_id, _)| *node_id == id)
                .unwrap()
                .1
                .is_disabled()
        };
        let view = frame(&ctx, &mut settings, vec![]);
        assert!(disabled("Apply", &view));
        assert!(disabled("Apply and restart", &view));
        let view = click(&ctx, &mut settings, "Apply and restart", &view);
        assert!(settings.is_open());
        assert!(settings.take_settings_restart().is_none());

        click(&ctx, &mut settings, "Graphics", &view);
        assert!(settings.page == Page::Graphics);
        let view = frame(&ctx, &mut settings, vec![]);
        assert!(disabled("Apply", &view));
        assert!(!disabled("Cancel", &view));
        let view = click(&ctx, &mut settings, "Apply", &view);
        assert!(settings.is_open());
        if escape {
            frame(
                &ctx,
                &mut settings,
                vec![egui::Event::Key {
                    key: egui::Key::Escape,
                    physical_key: None,
                    pressed: true,
                    repeat: false,
                    modifiers: egui::Modifiers::NONE,
                }],
            );
        } else {
            click(&ctx, &mut settings, "Cancel", &view);
        }
        assert!(!settings.is_open());

        settings.open();
        settings.page = Page::Language;
        resume.send(()).unwrap();
        let view = settle(&ctx, &mut settings);
        assert_eq!(settings.preview().translation().text("File"), "File");
        assert!(find("Install · Français (fr)", &view).is_some());
        click(&ctx, &mut settings, "Apply", &view);
        assert!(settings.current.translations.is_empty());
    }
}

#[test]
#[ignore = "fetches only the published public index over HTTPS"]
fn f2138_public_translation_index_metadata() {
    let Ok(Reply::Index(offers, _)) = Request::Refresh.read(fetch) else {
        panic!("could not fetch and validate the public translation index");
    };
    assert!(
        !offers.is_empty(),
        "public index contained no supported offers"
    );
    println!("validated {} public translation offers", offers.len());
}

#[test]
#[ignore = "fetches the public index and up to eight published translation packs in memory"]
fn f2138_public_translations_load_and_round_trip() {
    let Ok(Reply::Index(offers, _)) = Request::Refresh.read(fetch) else {
        panic!("could not read the public language index")
    };
    assert!(!offers.is_empty());
    for offer in offers.into_iter().take(8) {
        let code = offer.code.clone();
        let Ok(Reply::Download(_, pack)) = Request::Download(offer).read(fetch) else {
            panic!("could not verify the published {code} translation")
        };
        let bytes = serde_json::to_vec(&pack).unwrap();
        let restored: Pack = serde_json::from_slice(&bytes).unwrap();
        assert_eq!(restored.0.code, code);
        assert!(!restored.0.labels.is_empty());
        assert_eq!(restored.0.labels, pack.0.labels);
        println!("verified {code}: {} labels", restored.0.labels.len());
    }
}

#[test]
fn f2138_picker_compares_published_and_installed_coverage_and_selects_an_offer() {
    let (ctx, mut settings) = new_settings();
    let version = Arc::new(AtomicUsize::new(1));
    let release = Arc::clone(&version);
    settings.translation_catalog.test_fetch = Some(Arc::new(move |path, _| {
        let v = release.load(Ordering::Relaxed);
        let body = FRENCH.replace("Fichier", &format!("Fichier {v}"));
        if path != INDEX {
            return Ok(body.into_bytes());
        }
        let mut french = entry(v as u32, body.as_bytes());
        french["coverage"] = json!({"old": 35, "stable": 86 + v, "later": 100, "next": 99});
        let mut german = french.clone();
        german["code"] = json!("de");
        german["name"] = json!("Deutsch");
        german["coverage"] = json!({"old": 30, "stable": 101, "later": 95});
        let mut unknown = french.clone();
        unknown["code"] = json!("es");
        unknown["name"] = json!("Español");
        unknown["coverage"] = json!({"next": 90, "later": 95});
        Ok(serde_json::to_vec(&json!({
            "formatVersion": 1,
            "references": {"develop":"next", "0.65.0":"later", "0.64.1-rc1":"stable", "0.9.0":"old"},
            "languages": [french, german, unknown]
        })).unwrap())
    }));
    let view = frame(&ctx, &mut settings, vec![]);
    click(&ctx, &mut settings, "Show available languages", &view);
    let view = settle(&ctx, &mut settings);
    for label in ["Français (fr) · 87%", "Deutsch (de) · 30%", "Español (es)"] {
        assert!(find(label, &view).is_some(), "{label}");
    }
    click(&ctx, &mut settings, "English", &view);
    let view = frame(&ctx, &mut settings, vec![]);
    click(&ctx, &mut settings, "Français (fr) · 87% · Install", &view);
    let view = settle(&ctx, &mut settings);
    assert!(find("Francais (fr) · 87%", &view).is_some());
    assert_eq!(settings.preview().translation().text("File"), "Fichier 1");
    version.store(2, Ordering::Relaxed);
    click(&ctx, &mut settings, "Refresh languages", &view);
    let view = settle(&ctx, &mut settings);
    assert!(find("Francais (fr) · 0% NDMS", &view).is_some());
    assert!(find("Français (fr) · 88%", &view).is_some());
    click(
        &ctx,
        &mut settings,
        "Update translation · Français (fr)",
        &view,
    );
    let view = settle(&ctx, &mut settings);
    assert!(find("Francais (fr) · 88%", &view).is_some());
    click(&ctx, &mut settings, "Apply", &view);
    assert_eq!(settings.current.translation().text("File"), "Fichier 2");
}

#[test]
fn f2138_catalog_prefers_the_running_key_set_and_skips_unusable_percentages() {
    let mut french = entry(1, FRENCH.as_bytes());
    let mut data: Value = serde_json::from_slice(&index(vec![])).unwrap();
    data["references"] =
        json!({"0.64.1": "stable", "0.64.1.1":"future", "0.64.0":"older", "develop":"dev"});
    let parse = |coverage: Value| {
        let mut index = data.clone();
        let mut lang = french.clone();
        lang["coverage"] = coverage;
        index["languages"] = json!([lang]);
        parse_index(&serde_json::to_vec(&index).unwrap())
            .unwrap()
            .remove(0)
            .coverage
    };
    assert_eq!(parse(json!({(KEY_SET.as_str()):0,"stable":97})), Some(0));
    assert_eq!(
        parse(json!({"stable":100,"older":47,"future":1})),
        Some(100)
    );
    assert_eq!(parse(json!({"stable":-1,"older":47})), Some(47));
    assert_eq!(
        parse(json!({"stable":50.2,"older":"70","dev":14,"future":99})),
        None
    );
    assert_eq!(parse(Value::Null), None);
    french["coverage"] = json!({});
    assert!(
        parse_index(&index(vec![french])).unwrap()[0]
            .coverage
            .is_none()
    );
}

mod startup;
