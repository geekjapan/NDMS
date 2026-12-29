// SPDX-License-Identifier: AGPL-3.0-only

use super::*;
use crate::settings::{Page, Preferences, Settings, tests::Store};
use crate::workspace_ui::documentation;

impl Preferences {
    pub(crate) fn import_test_translation(&mut self, source: &Path) {
        self.translations.import(source).unwrap();
    }
}

const FRENCH: &str = r#"{
    "formatVersion": 2,
    "code": "fr-ca",
    "name": "Français de test",
    "plural": "one_is_0_1",
    "strings": {
        "common.file": "Fichier de test",
        "common.documentation": "Aide de test",
        "common.stop": "Arrêt de test",
        "common.close": {"other": "forme incorrecte"},
        "unavailable.example": "texte ignoré",
        "Invalid Key": "texte ignoré"
    }
}"#;

fn click(label: &str, output: &egui::FullOutput) -> egui::Event {
    let update = output.platform_output.accesskit_update.as_ref().unwrap();
    let target = update
        .nodes
        .iter()
        .find(|(_, node)| node.label() == Some(label))
        .unwrap_or_else(|| panic!("missing control: {label}"))
        .0;
    egui::Event::AccessKitActionRequest(egui::accesskit::ActionRequest {
        action: egui::accesskit::Action::Click,
        target,
        data: None,
    })
}

#[test]
fn translation_pack_preview_cancel_apply_reload_and_remove() {
    let folder = tempfile::tempdir().unwrap();
    let source = folder.path().join("explicit.json");
    std::fs::write(&source, FRENCH).unwrap();
    let outside = folder.path().join("other.json");
    std::fs::write(&outside, FRENCH.replace("Fichier de test", "Not selected")).unwrap();

    let ctx = egui::Context::default();
    ctx.enable_accesskit();
    crate::theme::install_offscreen(&ctx, false);
    let frame = |settings: &mut Settings, events| {
        ctx.run(
            egui::RawInput {
                events,
                ..Default::default()
            },
            |ctx| {
                settings.show(ctx, true, &[], &[], None, |_, _, _| {});
            },
        )
    };
    let stage = |settings: &mut Settings| {
        settings.open();
        settings.page = Page::Language;
        settings
            .draft
            .as_mut()
            .unwrap()
            .translations
            .import(&source)
            .unwrap();
    };
    let mut settings = Settings::default();
    stage(&mut settings);
    assert_eq!(
        settings.preview().translation().text("File"),
        "Fichier de test"
    );
    assert_eq!(settings.preview().translation().text("Close"), "Close");
    assert_eq!(settings.current.translation().text("File"), "File");

    frame(&mut settings, vec![]);
    let dialog = frame(&mut settings, vec![]);
    frame(&mut settings, vec![click("Cancel", &dialog)]);
    assert!(!settings.is_open());
    assert_eq!(settings.preview().translation().text("File"), "File");

    stage(&mut settings);
    frame(&mut settings, vec![]);
    let dialog = frame(&mut settings, vec![]);
    // The test session has no writable graphics settings path.
    settings
        .draft
        .as_mut()
        .unwrap()
        .graphics_options
        .presentation = crate::settings::graphics::Presentation::Immediate;
    frame(&mut settings, vec![click("Apply and restart", &dialog)]);
    assert!(settings.is_open());
    assert!(settings.graphics.save_error.is_some());
    assert_eq!(settings.take_settings_restart(), None);
    assert_eq!(settings.current.translation().text("File"), "File");
    assert_eq!(
        settings.preview().translation().text("File"),
        "Fichier de test"
    );
    settings.draft.as_mut().unwrap().graphics_options = settings.current.graphics_options;
    let dialog = frame(&mut settings, vec![]);
    frame(&mut settings, vec![click("Apply and restart", &dialog)]);
    assert!(!settings.is_open());
    assert_eq!(
        settings.take_settings_restart(),
        Some(crate::settings::Restart::Language)
    );
    assert_eq!(settings.take_settings_restart(), None);
    assert_eq!(
        settings.current.translation().text("File"),
        "Fichier de test"
    );

    let mut store = Store::default();
    eframe::set_value(&mut store, "preferences", &settings.current);
    std::fs::write(&source, "Changed after import").unwrap();
    let current = Preferences::load(Some(&store));
    assert_eq!(current.translation().text("File"), "Fichier de test");
    assert_eq!(current.translation().manual_folder(), "fr/");
    let mut desktop = crate::Desktop::empty(None, vec![]);
    desktop.settings.current = current.clone();
    desktop.settings.current.show_menu_bar = true;
    let mut actions = Vec::new();
    let shell = ctx.run(egui::RawInput::default(), |ctx| {
        desktop.draw(ctx, &mut actions)
    });
    assert!(
        shell
            .platform_output
            .accesskit_update
            .as_ref()
            .unwrap()
            .nodes
            .iter()
            .any(|(_, control)| control.label() == Some("Fichier de test"))
    );

    let mut settings = Settings {
        current,
        ..Settings::default()
    };
    settings.remember_startup_translation();
    settings.open();
    settings.page = Page::Language;
    assert!(
        settings
            .draft
            .as_mut()
            .unwrap()
            .translations
            .import(&source)
            .is_err()
    );
    assert_eq!(
        settings.preview().translation().text("File"),
        "Fichier de test"
    );

    frame(&mut settings, vec![]);
    let dialog = frame(&mut settings, vec![]);
    frame(&mut settings, vec![click("Remove translation", &dialog)]);
    assert_eq!(settings.preview().translation().text("File"), "File");
    let dialog = frame(&mut settings, vec![]);
    frame(&mut settings, vec![click("Undo language changes", &dialog)]);
    assert_eq!(
        settings.preview().translation().text("File"),
        "Fichier de test"
    );
    let dialog = frame(&mut settings, vec![]);
    frame(&mut settings, vec![click("Remove translation", &dialog)]);
    let dialog = frame(&mut settings, vec![]);
    frame(&mut settings, vec![click("Apply", &dialog)]);
    eframe::set_value(&mut store, "preferences", &settings.current);
    assert_eq!(
        Preferences::load(Some(&store)).translation().text("File"),
        "File"
    );
    assert_eq!(
        std::fs::read_to_string(source).unwrap(),
        "Changed after import"
    );
    assert!(outside.is_file());
}

#[test]
fn translation_pack_rejects_bad_headers_and_reports_entries() {
    let pack = Pack::parse(FRENCH.as_bytes()).unwrap();
    let problems: Vec<_> = pack
        .0
        .problems
        .iter()
        .map(|(key, _)| key.as_str())
        .collect();
    assert_eq!(
        problems,
        ["common.close", "Invalid Key", "unavailable.example"]
    );
    for bad in [
        FRENCH.replace("\"formatVersion\": 2", "\"formatVersion\": 1"),
        FRENCH.replace("fr-ca", "../fr"),
        FRENCH.replace("one_is_0_1", "undefined"),
        FRENCH.replace("\"common.close\":", "\"common.file\":"),
        FRENCH.replace("\"strings\": {", "\"strings\": ["),
    ] {
        assert!(Pack::parse(bad.as_bytes()).is_err(), "{bad}");
    }
}

#[test]
fn translation_pack_manual_locales_use_supported_folders() {
    for (code, folder) in [("fr-ca", "fr/"), ("ru", "ru/"), ("ja", "")] {
        let pack = Pack::parse(FRENCH.replace("fr-ca", code).as_bytes()).unwrap();
        let translation = Translation {
            builtin: Language::English,
            pack: Some(pack),
        };
        let ctx = egui::Context::default();
        let output = ctx.run(egui::RawInput::default(), |ctx| {
            documentation::set_language(ctx, &translation);
            documentation::Page::FirstTrack.open(ctx);
        });
        assert_eq!(
            output.platform_output.commands,
            [egui::OutputCommand::OpenUrl(egui::OpenUrl::same_tab(
                format!("https://nota-daw.github.io/nota-docs/{folder}start-here/first-track/")
            ))]
        );
    }
}

#[test]
fn f2138_startup_language_override_applies_for_one_run() {
    #[derive(Default)]
    struct Profile(BTreeMap<String, String>);

    impl eframe::Storage for Profile {
        fn get_string(&self, key: &str) -> Option<String> {
            self.0.get(key).cloned()
        }

        fn set_string(&mut self, key: &str, value: String) {
            self.0.insert(key.into(), value);
        }

        fn flush(&mut self) {}
    }

    let folder = tempfile::tempdir().unwrap();
    let installed = folder.path().join("installed.json");
    let external = folder.path().join("external.JSON");
    std::fs::write(&installed, FRENCH).unwrap();
    std::fs::write(
        &external,
        FRENCH
            .replace("Fichier de test", "Fichier temporaire")
            .replace(
                "\"common.file\":",
                concat!(
                    "\"preferences.layout.detail_panel\": \"Volet temporaire\",",
                    "\"preferences.interface_scale\": \"Échelle temporaire\",",
                    "\"common.file\":",
                ),
            )
            .replace(
                "\"common.close\": {",
                "\"common.settings\": \"Paramètres temporaires\", \"common.close\": {",
            ),
    )
    .unwrap();

    let mut preferences = Preferences {
        language: Language::Japanese,
        show_menu_bar: true,
        ..Preferences::default()
    };
    preferences.import_test_translation(&installed);
    preferences.translations.use_builtin();
    let mut profile = Profile::default();
    eframe::set_value(&mut profile, "preferences", &preferences);

    let startup = |ctx: &egui::Context, profile: &Profile, language| {
        ctx.enable_accesskit();
        let mut app = crate::Desktop::initialize_preferences(
            ctx,
            None,
            Preferences::load(Some(profile)),
            Some(profile),
        );
        app.settings.apply_startup_language_override(language);
        app
    };
    let frame = |ctx: &egui::Context, app: &mut crate::Desktop, events| {
        ctx.run(
            egui::RawInput {
                screen_rect: Some(egui::Rect::from_min_size(
                    egui::Pos2::ZERO,
                    egui::vec2(1280.0, 800.0),
                )),
                events,
                ..Default::default()
            },
            |ctx| app.draw(ctx, &mut Vec::new()),
        )
    };

    let ctx = egui::Context::default();
    let mut app = startup(&ctx, &profile, Some(external.as_os_str()));
    click("Fichier temporaire", &frame(&ctx, &mut app, vec![]));
    assert_eq!(app.settings.preview().translation().text("Close"), "Close");

    app.settings.open();
    app.settings.draft.as_mut().unwrap().open_detail_on_select = true;
    let dialog_frame = |settings: &mut Settings, events| {
        ctx.run(
            egui::RawInput {
                events,
                ..Default::default()
            },
            |ctx| settings.show(ctx, true, &[], &[], None, |_, _, _| {}),
        )
    };
    let has_label = |output: &egui::FullOutput, label: &str| {
        output
            .platform_output
            .accesskit_update
            .as_ref()
            .unwrap()
            .nodes
            .iter()
            .any(|(_, node)| node.value().or(node.label()) == Some(label))
    };
    app.settings.page = Page::Appearance;
    let appearance = dialog_frame(&mut app.settings, vec![]);
    assert!(has_label(&appearance, "Échelle temporaire"));

    app.settings.page = Page::Layout;
    let layout = dialog_frame(&mut app.settings, vec![]);
    assert!(has_label(&layout, "Volet temporaire"));
    assert!(has_label(&layout, "Browser"));
    assert!(!has_label(&layout, Language::Japanese.text("Browser")));
    assert!(layout.shapes.iter().any(|shape| {
        matches!(&shape.shape, egui::Shape::Text(text) if text.galley.text() == "Volet temporaire")
    }));

    app.settings.page = Page::Language;
    let opening = dialog_frame(&mut app.settings, vec![]);
    assert!(has_label(&opening, "Paramètres temporaires"));
    let dialog = dialog_frame(&mut app.settings, vec![]);
    assert!(!has_label(&dialog, "Apply and restart"));
    dialog_frame(&mut app.settings, vec![click("Apply", &dialog)]);
    assert!(!app.settings.is_open());
    assert!(app.settings.current.open_detail_on_select);

    eframe::App::save(&mut app, &mut profile);
    assert!(!profile.0["preferences"].contains("temporaire"));
    assert_eq!(
        app.settings.current.translation().text("File"),
        "Fichier temporaire"
    );

    app.settings.open();
    app.settings.draft.as_mut().unwrap().language = Language::English;
    let edited = dialog_frame(&mut app.settings, vec![]);
    assert!(has_label(&edited, "Apply and restart"));
    assert_eq!(app.settings.current.language, Language::Japanese);

    for (code, expected) in [
        (None, "ファイル"),
        (Some(OsStr::new(" FR-CA ")), "Fichier de test"),
        (Some(OsStr::new(" EN ")), "File"),
        (Some(OsStr::new("ja")), "ファイル"),
        (Some(OsStr::new("unknown")), "File"),
    ] {
        let ctx = egui::Context::default();
        let mut reloaded = startup(&ctx, &profile, code);
        click(expected, &frame(&ctx, &mut reloaded, vec![]));
        assert!(reloaded.settings.current.open_detail_on_select);
    }
}

#[test]
fn f2138_startup_language_override_rejects_invalid_files_without_leaking_details() {
    let folder = tempfile::tempdir().unwrap();
    let bad = folder.path().join("bad-sensitive-name.json");
    std::fs::write(&bad, r#"{"formatVersion":"sensitive-data"}"#).unwrap();
    let large = folder.path().join("large.json");
    File::create(&large)
        .unwrap()
        .set_len(MAX_FILE_BYTES + 1)
        .unwrap();
    let missing = folder.path().join("missing.json");
    let directory = folder.path().join("directory.json");
    std::fs::create_dir(&directory).unwrap();

    let packs = Packs::default();
    for invalid in [&bad, &large, &missing, &directory] {
        assert_eq!(
            packs.startup_override(Some(invalid.as_os_str()), folder.path()),
            (None, Some("Could not read a valid local translation file."))
        );
    }
    for remote in [
        "https://invalid.example/translation.json",
        r"\\server\translation.json",
        "//server/translation.json",
    ] {
        assert_eq!(
            packs.startup_override(Some(OsStr::new(remote)), folder.path()),
            (
                None,
                Some("Use an installed language code or a local translation file.")
            )
        );
    }
    assert_eq!(
        packs.startup_override(Some(OsStr::new("  ")), folder.path()),
        (None, None)
    );

    let mut settings = Settings::default();
    settings.current.language = Language::Japanese;
    settings.apply_startup_language_override(Some(bad.as_os_str()));
    assert_eq!(settings.current.translation().text("File"), "ファイル");
}

#[test]
fn f2138_startup_accepts_an_extensionless_file_but_prefers_installed_codes() {
    let folder = tempfile::tempdir().unwrap();
    for name in ["locale", "en", "ja"] {
        std::fs::write(folder.path().join(name), FRENCH).unwrap();
    }
    let packs = Packs::default();
    for (value, label) in [
        ("locale", "Fichier de test"),
        ("./locale", "Fichier de test"),
        ("en", "File"),
        ("ja", "ファイル"),
    ] {
        let (translation, diagnostic) =
            packs.startup_override(Some(OsStr::new(value)), folder.path());
        assert_eq!(diagnostic, None);
        assert_eq!(translation.unwrap().text("File"), label);
    }
}

fn language_page(settings: &mut Settings) -> Vec<String> {
    let ctx = egui::Context::default();
    ctx.enable_accesskit();
    crate::theme::install_offscreen(&ctx, false);
    settings.open();
    settings.page = Page::Language;
    let frame = |settings: &mut Settings| {
        ctx.run(egui::RawInput::default(), |ctx| {
            settings.show(ctx, true, &[], &[], None, |_, _, _| {});
        })
    };
    frame(settings);
    frame(settings)
        .platform_output
        .accesskit_update
        .unwrap()
        .nodes
        .into_iter()
        .filter_map(|(_, node)| node.value().or(node.label()).map(str::to_owned))
        .collect()
}

#[test]
fn f2138_missing_language_survives_saves_and_recovers_when_installed() {
    let initial = Preferences {
        language: Language::Japanese,
        translations: Packs {
            selected: Some("fr-ca".into()),
            ..Default::default()
        },
        ..Preferences::default()
    };
    let mut store = Store::default();
    eframe::set_value(&mut store, "preferences", &initial);
    let mut settings = Settings {
        current: Preferences::load(Some(&store)),
        ..Default::default()
    };
    settings.remember_startup_translation();
    assert_eq!(settings.current.translation().text("File"), "File");
    assert_eq!(settings.current.ui_language(), Language::English);
    let labels = language_page(&mut settings);
    assert!(
        labels
            .iter()
            .any(|text| text == "fr-ca · Language not installed. Using English.")
    );
    assert!(
        !labels
            .iter()
            .any(|text| text == "Remove translation" || text == "Apply and restart")
    );
    eframe::set_value(&mut store, "preferences", &settings.current);
    let mut recovered = Preferences::load(Some(&store));
    recovered
        .translations
        .installed
        .insert("fr-ca".into(), Pack::parse(FRENCH.as_bytes()).unwrap());
    assert_eq!(recovered.translation().text("File"), "Fichier de test");
}

#[test]
fn f2138_pack_fallback_follows_the_selection_instead_of_the_previous_builtin() {
    let mut preferences = Preferences {
        language: Language::Japanese,
        ..Preferences::default()
    };
    let folder = tempfile::tempdir().unwrap();
    let file = folder.path().join("fr-ca.json");
    std::fs::write(&file, FRENCH).unwrap();
    preferences.import_test_translation(&file);
    assert_eq!(preferences.translation().text("File"), "Fichier de test");
    assert_eq!(preferences.translation().text("Browser"), "Browser");
    assert_eq!(preferences.ui_language(), Language::English);
    preferences.translations.remove_selected();
    assert_eq!(preferences.ui_language(), Language::Japanese);
}

#[test]
fn f2138_restart_guidance_tracks_pending_language_until_relaunch() {
    let mut settings = Settings::default();
    settings.remember_startup_translation();
    settings.current.language = Language::Japanese;
    let labels = language_page(&mut settings);
    assert!(labels.iter().any(|s| s == "適用して再起動"));
    assert!(
        labels
            .iter()
            .any(|s| s == "再起動すると、画面全体に言語の変更が反映されます。")
    );
    let mut store = Store::default();
    eframe::set_value(&mut store, "preferences", &settings.current);
    let mut relaunched = Settings {
        current: Preferences::load(Some(&store)),
        ..Default::default()
    };
    relaunched.remember_startup_translation();
    let labels = language_page(&mut relaunched);
    assert_eq!(relaunched.current.ui_language(), Language::Japanese);
    assert!(!labels.iter().any(
        |s| s == "適用して再起動" || s == "再起動すると、画面全体に言語の変更が反映されます。"
    ));
}
