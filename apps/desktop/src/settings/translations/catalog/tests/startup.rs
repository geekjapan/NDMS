// SPDX-License-Identifier: AGPL-3.0-only

use super::*;
use crate::{Action, Desktop, Modal, Transition, settings::Restart};

#[derive(Default)]
struct Profile(BTreeMap<String, String>);

impl eframe::Storage for Profile {
    fn get_string(&self, key: &str) -> Option<String> {
        self.0.get(key).cloned()
    }
    fn set_string(&mut self, key: &str, value: String) {
        self.0.insert(key.to_owned(), value);
    }
    fn flush(&mut self) {}
}

fn profile(enabled: bool) -> Profile {
    let mut profile = Profile::default();
    let prefs = Preferences {
        automatic_update_checks: enabled,
        translations: Packs {
            selected: Some("fr".into()),
            ..Default::default()
        },
        show_menu_bar: true,
        ..Default::default()
    };
    eframe::set_value(&mut profile, "preferences", &prefs);
    profile
}

type Requests = Arc<Mutex<Vec<String>>>;

fn launch(profile: &Profile) -> (egui::Context, Desktop, Requests) {
    let ctx = egui::Context::default();
    ctx.enable_accesskit();
    let mut app = Desktop::initialize_preferences(
        &ctx,
        None,
        Preferences::load(Some(profile)),
        Some(profile),
    );
    app.replace(crate::project_template::new(), &ctx);
    app.settings.updates.mock_release_for_test();
    let requests = Requests::default();
    let calls = requests.clone();
    app.settings.translation_catalog.test_fetch = Some(Arc::new(move |path, _| {
        calls.lock().unwrap().push(path.to_owned());
        if path == INDEX {
            Ok(index(vec![entry(1, FRENCH.as_bytes())]))
        } else {
            Ok(FRENCH.as_bytes().to_vec())
        }
    }));
    (ctx, app, requests)
}

fn draw(
    ctx: &egui::Context,
    app: &mut Desktop,
    click: Option<egui::accesskit::NodeId>,
) -> egui::FullOutput {
    let events = click
        .into_iter()
        .map(|target| {
            egui::Event::AccessKitActionRequest(egui::accesskit::ActionRequest {
                action: egui::accesskit::Action::Click,
                target,
                data: None,
            })
        })
        .collect();
    ctx.run(
        egui::RawInput {
            screen_rect: Some(egui::Rect::from_min_size(
                egui::Pos2::ZERO,
                egui::vec2(1440.0, 860.0),
            )),
            events,
            ..Default::default()
        },
        |ctx| eframe::App::update(app, ctx, &mut eframe::Frame::_new_kittest()),
    )
}

fn settled(ctx: &egui::Context, app: &mut Desktop) -> egui::FullOutput {
    draw(ctx, app, None);
    let deadline = Instant::now() + Duration::from_secs(5);
    while app.settings.translation_catalog.active.is_some() {
        assert!(Instant::now() < deadline);
        draw(ctx, app, None);
    }
    draw(ctx, app, None)
}

#[test]
fn f2138_startup_recovers_only_the_saved_language_and_restart_protects_edits() {
    let mut storage = profile(true);
    let (ctx, mut app, calls) = launch(&storage);
    let page = settled(&ctx, &mut app);
    assert_eq!(
        *calls.lock().unwrap(),
        [INDEX.to_owned(), format!("{COMMIT}/languages/fr.json")]
    );
    let restart = find("Francais is ready. Restart", &page).expect("no status bar restart");
    assert!(find("File", &page).is_some());
    let track = app.workspace.as_ref().unwrap().session.track_id(1).unwrap();
    app.dispatch(
        Action::Commands(vec![ndms_session::Command::SetVolume {
            track,
            value: 0.24,
        }]),
        &ctx,
    );
    draw(&ctx, &mut app, Some(restart));
    assert!(!app.exit_approved && app.restart.borrow().is_none());
    assert!(matches!(
        &app.modal,
        Some(Modal::Changes(Transition::RestartSettings(
            Restart::Language
        )))
    ));
    let dialog = draw(&ctx, &mut app, None);
    draw(&ctx, &mut app, Some(find("Cancel", &dialog).unwrap()));
    assert!(app.modal.is_none() && app.dirty());
    app.dispatch(Action::Undo, &ctx);
    assert!(!app.dirty());
    app.dispatch(Action::Redo, &ctx);
    assert!(app.dirty());
    let folder = tempfile::tempdir().unwrap();
    let path = folder.path().join("test.nota");
    assert!(app.save_to(&ctx, &path, false));
    let saved = ndms_project::ProjectDocument::open(&path).unwrap();
    assert!((saved.manifest()["tracks"][1]["volume"].as_f64().unwrap() - 0.24).abs() < 1e-6);
    assert!(!saved.manifest().to_string().contains("Fichier"));
    let view = settled(&ctx, &mut app);
    draw(&ctx, &mut app, Some(find("Not now", &view).unwrap()));
    assert!(find("Francais is ready. Restart", &settled(&ctx, &mut app)).is_none());
    assert_eq!(calls.lock().unwrap().len(), 2);
    eframe::App::save(&mut app, &mut storage);
    let (ctx, mut app, _) = launch(&storage);
    let view = settled(&ctx, &mut app);
    assert!(find("Fichier", &view).is_some());
    assert!(find("Francais is ready. Restart", &view).is_none());
}

#[test]
fn f2138_disabled_checks_wait_for_explicit_download_and_leave_it_in_the_draft() {
    let (ctx, mut app, calls) = launch(&profile(false));
    settled(&ctx, &mut app);
    app.settings.open();
    app.settings.page = Page::Language;
    let view = settled(&ctx, &mut app);
    assert!(calls.lock().unwrap().is_empty());
    click(&ctx, &mut app.settings, "Download fr", &view);
    let view = settle(&ctx, &mut app.settings);
    assert_eq!(calls.lock().unwrap().len(), 2);
    assert_eq!(app.settings.preview().translation().text("File"), "Fichier");
    click(&ctx, &mut app.settings, "Cancel", &view);
    assert_eq!(app.settings.current.translation().text("File"), "File");
    assert_eq!(app.settings.current.translations.missing_code(), Some("fr"));
}

#[test]
fn f2138_auto_checks_require_a_saved_opt_in_and_leave_local_files_alone() {
    let mut storage = profile(false);
    let (ctx, mut app, calls) = launch(&storage);
    app.settings.open();
    app.settings.page = Page::Language;
    app.settings.draft.as_mut().unwrap().automatic_update_checks = true;
    settled(&ctx, &mut app);
    assert!(calls.lock().unwrap().is_empty());
    for selected in ["  JA  ", "en", "../fr", "fr-latin-12345"] {
        let mut prefs = Preferences::load(Some(&storage));
        prefs.automatic_update_checks = true;
        prefs.translations.selected = Some(selected.to_owned());
        eframe::set_value(&mut storage, "preferences", &prefs);
        let (ctx, mut app, calls) = launch(&storage);
        settled(&ctx, &mut app);
        assert!(calls.lock().unwrap().is_empty());
        if selected.trim() == "JA" {
            assert_eq!(app.settings.current.translation().text("File"), "ファイル");
        }
    }
    let mut prefs = Preferences::load(Some(&storage));
    let root = tempfile::tempdir().unwrap();
    let path = root.path().join("test.json");
    std::fs::write(&path, FRENCH).unwrap();
    prefs.import_test_translation(&path);
    eframe::set_value(&mut storage, "preferences", &prefs);
    let (ctx, mut app, calls) = launch(&storage);
    settled(&ctx, &mut app);
    assert!(calls.lock().unwrap().is_empty());
    app.settings.open();
    app.settings.page = Page::Language;
    let view = settled(&ctx, &mut app);
    assert!(find("Local translation file", &view).is_some());
    assert_eq!(*calls.lock().unwrap(), [INDEX]);
    assert_eq!(app.settings.current.translation().text("File"), "Fichier");
    let (ctx, mut app, calls) = launch(&profile(true));
    app.settings
        .apply_startup_language_override(Some(std::ffi::OsStr::new("ja")));
    assert!(find("ファイル", &settled(&ctx, &mut app)).is_some());
    assert!(calls.lock().unwrap().is_empty());
}

#[test]
fn f2138_existing_repository_language_only_checks_the_list_until_update_is_clicked() {
    let mut storage = profile(true);
    let mut prefs = Preferences::load(Some(&storage));
    let mut pack = Pack::parse(FRENCH.replace("Fichier", "Ancien").as_bytes()).unwrap();
    Arc::make_mut(&mut pack.0).repository = Some(RepositoryVersion {
        commit: COMMIT.into(),
        version: 1,
        sha256: "a".repeat(64),
    });
    prefs.translations.installed.insert("fr".into(), pack);
    eframe::set_value(&mut storage, "preferences", &prefs);
    let (ctx, mut app, calls) = launch(&storage);
    let requests = calls.clone();
    app.settings.translation_catalog.test_fetch = Some(Arc::new(move |path, _| {
        requests.lock().unwrap().push(path.to_owned());
        if path == INDEX {
            Ok(index(vec![entry(2, FRENCH.as_bytes())]))
        } else {
            Ok(FRENCH.as_bytes().to_vec())
        }
    }));
    settled(&ctx, &mut app);
    app.settings.open();
    app.settings.page = Page::Language;
    let view = settled(&ctx, &mut app);
    assert_eq!(*calls.lock().unwrap(), [INDEX]);
    assert_eq!(app.settings.current.translation().text("File"), "Ancien");
    click(
        &ctx,
        &mut app.settings,
        "Update translation · Français (fr)",
        &view,
    );
    let view = settle(&ctx, &mut app.settings);
    click(&ctx, &mut app.settings, "Apply", &view);
    assert_eq!(calls.lock().unwrap().len(), 2);
    assert_eq!(app.settings.current.translation().text("File"), "Fichier");
    assert!(find("Francais is ready. Restart", &settled(&ctx, &mut app)).is_some());
}

#[test]
fn f2138_background_install_merges_an_open_draft_or_discards_a_late_result() {
    for action in ["edit", "opt-out", "replace", "cancel"] {
        let (ctx, mut app, _) = launch(&profile(true));
        let (started, waiting) = mpsc::channel();
        let (resume, finish) = mpsc::channel();
        let finish = Mutex::new(finish);
        app.settings.translation_catalog.test_fetch = Some(Arc::new(move |path, _| {
            if path == INDEX {
                return Ok(index(vec![entry(1, FRENCH.as_bytes())]));
            }
            started.send(()).unwrap();
            finish
                .lock()
                .unwrap()
                .recv_timeout(Duration::from_secs(5))
                .unwrap();
            Ok(FRENCH.as_bytes().to_vec())
        }));
        let deadline = Instant::now() + Duration::from_secs(5);
        while waiting.try_recv().is_err() {
            assert!(Instant::now() < deadline);
            draw(&ctx, &mut app, None);
        }
        assert!(find("Downloading Français…", &draw(&ctx, &mut app, None)).is_some());
        app.settings.open();
        app.settings.page = Page::Language;
        let view = frame(&ctx, &mut app.settings, vec![]);
        let draft = app.settings.draft.as_mut().unwrap();
        draft.open_detail_on_select = true;
        match action {
            "opt-out" => draft.automatic_update_checks = false,
            "replace" => draft.translations.use_builtin(),
            "cancel" => {
                click(&ctx, &mut app.settings, "Cancel download", &view);
            }
            _ => (),
        }
        resume.send(()).unwrap();
        let view = settle(&ctx, &mut app.settings);
        click(&ctx, &mut app.settings, "Apply", &view);
        assert!(app.settings.current.open_detail_on_select);
        assert_eq!(
            app.settings
                .current
                .translations
                .installed
                .contains_key("fr"),
            action == "edit"
        );
        assert_eq!(app.settings.current.translation().text("File"), "File");
    }
}

#[test]
fn f2138_failed_startup_preserves_the_missing_choice_and_accepts_a_manual_retry() {
    for failure in [
        UNREACHABLE,
        INVALID_DOWNLOAD,
        "The selected language is not in the catalog.",
    ] {
        let (ctx, mut app, calls) = launch(&profile(true));
        let mock = app.settings.translation_catalog.test_fetch.take();
        app.settings.translation_catalog.test_fetch =
            Some(Arc::new(move |path, _| match failure {
                UNREACHABLE => Err(UNREACHABLE),
                INVALID_DOWNLOAD if path == INDEX => Ok(index(vec![entry(1, FRENCH.as_bytes())])),
                INVALID_DOWNLOAD => Ok(vec![]),
                _ => Ok(index(vec![])),
            }));
        settled(&ctx, &mut app);
        app.settings.open();
        app.settings.page = Page::Language;
        let view = settled(&ctx, &mut app);
        let expected = if failure == INVALID_DOWNLOAD {
            format!("Could not download Français. {failure}")
        } else {
            failure.to_owned()
        };
        assert!(find(&expected, &view).is_some());
        assert!(find("Apply and restart", &view).is_none());
        assert_eq!(app.settings.current.translations.missing_code(), Some("fr"));
        app.settings.translation_catalog.test_fetch = mock;
        let button = if failure == INVALID_DOWNLOAD {
            "Download Français"
        } else {
            "Download fr"
        };
        click(&ctx, &mut app.settings, button, &view);
        let view = settle(&ctx, &mut app.settings);
        assert_eq!(calls.lock().unwrap().len(), 2);
        assert!(find(&expected, &view).is_none());
        click(&ctx, &mut app.settings, "Apply", &view);
        assert_eq!(app.settings.current.translation().text("File"), "Fichier");
    }
}

#[test]
fn f2138_cached_catalog_restores_offline_without_disclosing_or_installing_the_choice() {
    let mut storage = profile(false);
    let (ctx, mut app, calls) = launch(&storage);
    app.settings.open();
    app.settings.page = Page::Language;
    let view = settled(&ctx, &mut app);
    click(&ctx, &mut app.settings, "Show available languages", &view);
    settle(&ctx, &mut app.settings);
    assert_eq!(*calls.lock().unwrap(), [INDEX]);
    eframe::App::save(&mut app, &mut storage);
    assert!(!storage.0["preferences"].contains("languages/fr.json"));
    let (ctx, mut restored, calls) = launch(&storage);
    restored.settings.open();
    restored.settings.page = Page::Language;
    let view = settled(&ctx, &mut restored);
    assert!(find("Français (fr) · 87%", &view).is_some());
    assert!(calls.lock().unwrap().is_empty());
    assert_eq!(
        restored.settings.current.translations.missing_code(),
        Some("fr")
    );
    let mut prefs = Preferences::load(Some(&storage));
    prefs.automatic_update_checks = true;
    eframe::set_value(&mut storage, "preferences", &prefs);
    let (ctx, mut restored, calls) = launch(&storage);
    let view = settled(&ctx, &mut restored);
    assert_eq!(
        *calls.lock().unwrap(),
        [format!("{COMMIT}/languages/fr.json")]
    );
    assert!(find("Francais is ready. Restart", &view).is_some());
}

#[test]
fn f2138_opening_settings_during_automatic_catalog_check_keeps_the_pending_list() {
    let mut storage = profile(true);
    let mut prefs = Preferences::load(Some(&storage));
    let mut pack = Pack::parse(FRENCH.as_bytes()).unwrap();
    Arc::make_mut(&mut pack.0).repository = Some(RepositoryVersion {
        commit: COMMIT.into(),
        version: 1,
        sha256: HASH.into(),
    });
    prefs.translations.installed.insert("fr".into(), pack);
    eframe::set_value(&mut storage, "preferences", &prefs);
    let (ctx, mut app, _) = launch(&storage);
    let (resume, finish) = mpsc::channel();
    let finish = Mutex::new(finish);
    app.settings.translation_catalog.test_fetch = Some(Arc::new(move |path, _| {
        assert_eq!(path, INDEX);
        finish
            .lock()
            .unwrap()
            .recv_timeout(Duration::from_secs(5))
            .unwrap();
        Ok(index(vec![entry(2, FRENCH.as_bytes())]))
    }));
    draw(&ctx, &mut app, None);
    app.settings.open();
    app.settings.page = Page::Language;
    resume.send(()).unwrap();
    let view = settled(&ctx, &mut app);
    assert!(find("Update translation · Français (fr)", &view).is_some());
}

#[test]
fn f2138_cache_expiry_refreshes_once_and_a_broken_cache_cannot_change_preferences() {
    let mut storage = profile(true);
    let cache = CachedIndex {
        checked: chrono::Utc::now().timestamp() - 86401,
        json: String::from_utf8(index(vec![entry(1, FRENCH.as_bytes())])).unwrap(),
    };
    eframe::set_value(&mut storage, CACHE, &cache);
    let (ctx, mut app, calls) = launch(&storage);
    let requests = calls.clone();
    app.settings.translation_catalog.test_fetch = Some(Arc::new(move |path, _| {
        requests.lock().unwrap().push(path.to_owned());
        Err(UNREACHABLE)
    }));
    settled(&ctx, &mut app);
    app.settings.open();
    app.settings.page = Page::Language;
    let view = settled(&ctx, &mut app);
    assert_eq!(*calls.lock().unwrap(), [INDEX]);
    assert!(find("Français (fr) · 87%", &view).is_some());
    assert!(find(UNREACHABLE, &view).is_some());
    assert_eq!(app.settings.current.translations.missing_code(), Some("fr"));
    let invalid = CachedIndex {
        checked: chrono::Utc::now().timestamp(),
        json: cache.json.replace("languages/fr.json", "../fr.json"),
    };
    eframe::set_value(&mut storage, CACHE, &invalid);
    let (ctx, mut app, calls) = launch(&storage);
    settled(&ctx, &mut app);
    assert_eq!(
        *calls.lock().unwrap(),
        [INDEX.to_owned(), format!("{COMMIT}/languages/fr.json")]
    );
    assert_eq!(
        app.settings.current.saved_translation().text("File"),
        "Fichier"
    );
}

#[test]
fn f2138_installed_pack_translates_the_restart_and_download_error_with_literal_names() {
    let (ctx, mut app, _) = launch(&Profile::default());
    settled(&ctx, &mut app);
    let root = tempfile::tempdir().unwrap();
    let local = root.path().join("fixture.json");
    let pack = json!({
        "formatVersion": 2, "name": "007", "code":"zz", "plural":"one_is_1",
        "strings":{
            "main.updates.language_is_ready_restart": "Redémarrer avec {0:0.0}",
            "preferences.language.couldnt_download":"{1} ({0})",
            "ndms.translation_verification_failed":"Erreur",
            "main.not_now":"Plus tard",
            "common.file":"Fichiers"
        }
    });
    std::fs::write(&local, pack.to_string()).unwrap();
    app.settings.open();
    app.settings.page = Page::Language;
    app.settings
        .draft
        .as_mut()
        .unwrap()
        .import_test_translation(&local);
    let view = settled(&ctx, &mut app);
    click(&ctx, &mut app.settings, "Apply", &view);
    let view = settled(&ctx, &mut app);
    assert!(find("Redémarrer avec 007", &view).is_some());
    assert!(find("Plus tard", &view).is_some());
    app.settings.translation_catalog.test_fetch = Some(Arc::new(|path, _| {
        if path == INDEX {
            Ok(index(vec![entry(1, FRENCH.as_bytes())]))
        } else {
            Ok(vec![])
        }
    }));
    app.settings.open();
    let view = settled(&ctx, &mut app);
    click(&ctx, &mut app.settings, "Show available languages", &view);
    let view = settle(&ctx, &mut app.settings);
    click(&ctx, &mut app.settings, "Install · Français (fr)", &view);
    let view = settle(&ctx, &mut app.settings);
    assert!(find("Erreur (Français)", &view).is_some());
    assert_eq!(app.settings.current.translation().text("File"), "Fichiers");
}

fn has_live_status(view: &egui::FullOutput, label: &str) -> bool {
    view.platform_output
        .accesskit_update
        .as_ref()
        .unwrap()
        .nodes
        .iter()
        .any(|(_, node)| {
            node.value().or(node.label()) == Some(label)
                && node.live() == Some(egui::accesskit::Live::Polite)
        })
}

#[test]
fn f2138_update_switch_explains_language_checks_and_never_uses_a_cancelled_setting() {
    let mut storage = profile(false);
    let (ctx, mut app, calls) = launch(&storage);
    let settings = &mut app.settings;
    settings.open_updates(&ctx, false);
    frame(&ctx, settings, vec![]);
    let view = frame(&ctx, settings, vec![]);
    assert!(find("Automatic checks also look for translations and download your saved language if it is missing.", &view).is_some());
    let toggle = "Check automatically at startup and daily";
    let view = click(&ctx, settings, toggle, &view);
    click(&ctx, settings, "Language", &view);
    let view = settle(&ctx, settings);
    click(&ctx, settings, "Cancel", &view);
    assert!(!settings.current.automatic_update_checks);
    assert!(calls.lock().unwrap().is_empty());
    settings.open_updates(&ctx, true);
    frame(&ctx, settings, vec![]);
    settings.updates.finish_check(&ctx, &mut settings.current);
    let view = frame(&ctx, settings, vec![]);
    assert!(has_live_status(&view, "Update available"));
    let view = click(&ctx, settings, toggle, &view);
    click(&ctx, settings, "Apply", &view);
    assert!(settings.current.automatic_update_checks);
    assert!(calls.lock().unwrap().is_empty());
    eframe::App::save(&mut app, &mut storage);
    let (ctx, mut app, calls) = launch(&storage);
    settled(&ctx, &mut app);
    assert_eq!(
        *calls.lock().unwrap(),
        [INDEX.to_owned(), format!("{COMMIT}/languages/fr.json")]
    );
}

#[test]
fn f2138_japanese_translation_consent_preserves_the_live_release_status() {
    let ctx = egui::Context::default();
    ctx.enable_accesskit();
    crate::theme::install_offscreen(&ctx, false);
    let mut app = Desktop::empty(None, Vec::new());
    app.settings.current.language = crate::settings::Language::Japanese;
    app.settings.updates.mock_release_for_test();
    ctx.data_mut(|data| data.insert_temp(egui::Id::new("app-menu-test-platform"), true));
    let show = |app: &mut Desktop| {
        ctx.run(
            egui::RawInput {
                screen_rect: Some(egui::Rect::from_min_size(
                    egui::Pos2::ZERO,
                    egui::vec2(1024.0, 780.0),
                )),
                ..Default::default()
            },
            |ctx| app.draw(ctx, &mut vec![]),
        )
    };
    app.settings.open_updates(&ctx, true);
    show(&mut app);
    show(&mut app);
    app.settings
        .updates
        .finish_check(&ctx, &mut app.settings.current);
    let view = show(&mut app);
    assert!(
        find(
            "自動確認を有効にすると翻訳も確認し、保存した言語が未導入の場合はダウンロードします。",
            &view
        )
        .is_some()
    );
    assert!(has_live_status(&view, "新しいバージョン"));
}
