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
    // InstalledLanguages.cs 80-97: each start reads the file in place. While it cannot be read,
    // the language runs in English and the page says why.
    for broken in [
        "Changed after import".to_owned(),
        FRENCH.replace("fr-ca", "de"),
    ] {
        std::fs::write(&source, broken).unwrap();
        let mut settings = Settings {
            current: Preferences::load(Some(&store)),
            ..Settings::default()
        };
        assert_eq!(settings.current.translation().text("File"), "File");
        settings.open();
        settings.page = Page::Language;
        frame(&mut settings, vec![]);
        let page = frame(&mut settings, vec![]);
        let nodes = page.platform_output.accesskit_update.unwrap().nodes;
        assert!(nodes.iter().any(|(_, node)| {
            node.label()
                .or(node.value())
                .is_some_and(|text| text.starts_with("Could not load translation. "))
        }));
        // What this start saves still leads to the file.
        eframe::set_value(&mut store, "preferences", &settings.current);
    }
    std::fs::write(&source, FRENCH.replace("Fichier de test", "Dossier")).unwrap();
    let edited = Preferences::load(Some(&store));
    assert_eq!(edited.translation().text("File"), "Dossier");
    std::fs::write(&source, FRENCH).unwrap();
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
    std::fs::write(&source, "Changed after import").unwrap();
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

#[test]
fn f2138_language_page_renders_valid_patterns_after_reload_without_replacing_arguments_twice() {
    let mut file = serde_json::json!({
        "formatVersion": 2, "code": "fr", "name": "Test {1}", "plural": "one_is_0_1",
        "strings": {
            "preferences.language.loaded_file": "{{{2}}} ignorée · {1} pour {0} · {1}",
            "ndms.unused_entries": {"one": "Ignorée", "other": "{0} ignorées"},
            "common.file": "Fichier {{test}}",
            "common.stop": "Arrêt",
            "common.track": "Piste",
            "common.close": "Fermer {2}"
        }
    });
    // Fills 1% of the table.
    for (key, label) in REFERENCE_BY_NAME
        .lines()
        .filter_map(|l| l.split_once('\t'))
        .take(10)
    {
        file["strings"][key] = label.into();
    }
    let mut prefs = Preferences::default();
    let root = tempfile::tempdir().unwrap();
    let source = root.path().join("test.json");
    std::fs::write(&source, file.to_string()).unwrap();
    prefs.import_test_translation(&source);
    let mut store = Store::default();
    eframe::set_value(&mut store, "preferences", &prefs);
    let mut settings = Settings {
        current: Preferences::load(Some(&store)),
        ..Settings::default()
    };
    let labels = language_page(&mut settings);
    assert!(
        labels
            .iter()
            .any(|s| s == "{1} ignorée · 1% pour Test {1} · 1%"),
        "{labels:?}"
    );
    assert!(labels.iter().any(|s| s == "Ignorée"));
    assert_eq!(
        settings.current.translation().text("File"),
        "Fichier {test}"
    );
    assert_eq!(settings.current.translation().text("Close"), "Close");
}

fn synthetic_language(strings: serde_json::Value, plural: &str) -> Translation {
    let file = serde_json::json!({
        "formatVersion": 2, "code": "fr", "name": "Test", "plural": plural, "strings": strings
    });
    Translation {
        pack: Some(Pack::parse(&serde_json::to_vec(&file).unwrap()).unwrap()),
        ..Default::default()
    }
}

#[test]
fn f2138_bad_fields_only_fall_back_for_the_broken_entry() {
    let english = "{0} · {1} translated · {2} unused";
    for invalid in [
        "{0} {1}",
        "{0} {1} {2} {3}",
        "{0} {1} {2} {name}",
        "{0} {1} {2} }",
        "{0} {1} {2",
        "{0} {1} {2,abc}",
        "{0} {1} {2,1000000}",
        "{0} {1} {2:{0}}",
        "{0} {1} {2} {9999999999999999999999}",
        "{0} {1} {2} {10}",
        "",
        "  ",
    ] {
        let tr = synthetic_language(
            serde_json::json!({
                "preferences.language.loaded_file": invalid, "common.file": "Fichier"
            }),
            "one_is_1",
        );
        assert_eq!(
            tr.format(english, &["Test", "50%", "1"]),
            "Test · 50% translated · 1 unused",
            "{invalid}"
        );
        assert_eq!(tr.text("File"), "Fichier");
        assert_eq!(tr.unused_label_count(), 1);
    }
    let tr = synthetic_language(
        serde_json::json!({
            "preferences.language.loaded_file": "{0}{1}{2,256}".repeat(500)
        }),
        "one_is_1",
    );
    assert_eq!(
        tr.format(english, &["Test", "50%", "1"]),
        "Test · 50% translated · 1 unused"
    );
}

#[test]
fn f2138_the_names_of_devices_have_no_translation() {
    let names: Vec<_> = (0..200)
        .filter_map(ndms_effects::builtin_id)
        .map(crate::devices_editor::device_name)
        .collect();
    assert!(names.len() > 20);
    // A script device shows the name that its author gave it, and "Color" heads the colors of a
    // tag, which Nota's caption for that device does not describe. The Browser writes the category
    // and the kind of a device, which Nota translates (DeviceCategories.cs, BuiltinDeviceCatalog.cs).
    for name in names
        .into_iter()
        .filter(|name| name != "Custom" && name != "Color")
    {
        let keys: Vec<_> = references()
            .filter(|entry| entry.label == name)
            .map(|entry| entry.key)
            .collect();
        assert!(
            keys.iter().all(|key| key.starts_with("palette.")),
            "{keys:?}"
        );
        assert!(
            !keys.is_empty() || Language::Japanese.builtin_text(&name) == name,
            "{name}"
        );
    }
}

/// Nota has several keys whose last word is the same. A label only follows the one that names the
/// same thing (texts of ea4778c2: "Nota Remote", "Press Loop.", "Lock bar", "→ Master").
#[test]
fn f2138_a_label_does_not_follow_a_key_with_another_meaning() {
    let others = [
        ("about.remote", "Remote"),
        ("controllers.setup.loop", "Loop"),
        ("controllers.setup.save", "Save"),
        ("controllers.menu.reset", "Reset"),
        ("midi.randomize.bar", "Bar"),
        ("mixer.master", "Master"),
        ("assistant.chats.untitled", "Untitled"),
        ("device.eq.match.ready", "Ready"),
        ("device.shifter.hold", "HOLD"),
        ("scripts.can.read", "Read"),
        ("articulations.manager.order", "Order"),
        ("preferences.theme_registry.installed", "Installed"),
        ("keys.scope.devices", "Devices"),
    ];
    let strings: serde_json::Map<_, _> = others
        .iter()
        .map(|(key, _)| ((*key).to_owned(), "autre sens".into()))
        .collect();
    let tr = synthetic_language(strings.into(), "one_is_1");
    for (key, label) in others {
        assert_eq!(tr.text(label), label, "{key}");
    }
    let tr = synthetic_language(
        serde_json::json!({
            "session.mixer.send": "Départ", "preferences.outputs_main": "Principale",
            "midi.generators.accents": "Accents (fr)",
            "metronome.sounds_hint": "Un court fichier audio.",
        }),
        "one_is_1",
    );
    for (label, text) in [
        ("Send", "Départ"),
        ("Main", "Principale"),
        ("Accents", "Accents (fr)"),
        (
            "A short audio file, up to 2 seconds.",
            "Un court fichier audio.",
        ),
    ] {
        assert_eq!(tr.text(label), text);
    }
}

/// Later sessions add rows by hand, so check what the loader relies on.
#[test]
fn f2138_the_table_holds_each_key_once_with_one_form_per_label() {
    let mut keys = BTreeSet::new();
    let mut forms = BTreeMap::new();
    for entry in references() {
        assert!(valid_key(entry.key), "{}", entry.key);
        assert!(keys.insert(entry.key), "{}", entry.key);
        assert_eq!(
            *forms.entry(entry.label).or_insert(entry.counted),
            entry.counted,
            "{}",
            entry.label
        );
    }
    let rows = REFERENCE.lines().chain(REFERENCE_BY_NAME.lines());
    assert_eq!(rows.filter(|row| !row.starts_with('#')).count(), keys.len());
}

#[test]
fn f2138_counted_forms_preserve_the_rule_and_english_fallback() {
    let count =
        |tr: &Translation, n| tr.count("Unused translations ({0})", "Unused translation ({0})", n);
    for (rule, zero) in [("one_is_0_1", "Une"), ("one_is_1", "  0.0 lignes")] {
        let tr = synthetic_language(
            serde_json::json!({
                "ndms.unused_entries": {"one": "Une", "other": "{0,5:0.0} lignes"}
            }),
            rule,
        );
        let saved = serde_json::to_vec(&tr.pack).unwrap();
        let restored = Translation {
            pack: serde_json::from_slice(&saved).unwrap(),
            ..Default::default()
        };
        assert_eq!(count(&restored, 0), zero);
        assert_eq!(count(&restored, 1), "Une");
        assert_eq!(count(&restored, 3), "  3.0 lignes");
    }
    for invalid in [
        serde_json::json!("Seulement {0}"),
        serde_json::json!({"other":"Seulement"}),
        serde_json::json!({"other":"{0}", "one":"{1}"}),
        serde_json::json!({"one":"Une"}),
    ] {
        let tr = synthetic_language(
            serde_json::json!({"ndms.unused_entries": invalid}),
            "one_is_0_1",
        );
        assert_eq!(count(&tr, 0), "Unused translations (0)");
        assert_eq!(count(&tr, 1), "Unused translation (1)");
    }
}

#[test]
fn f2138_stored_labels_are_checked_against_the_current_reference() {
    let saved = serde_json::json!({
        "name": "Test", "code": "fr", "problems": [],
        "labels": {
            "File": "Fichier", "Close": "{0}",
            "{0} · Language not installed. Using English.": "Cassé {1}"
        }
    });
    let tr = Translation {
        pack: Some(serde_json::from_value(saved).unwrap()),
        ..Default::default()
    };
    assert_eq!(tr.text("File"), "Fichier");
    assert_eq!(tr.text("Close"), "Close");
    assert_eq!(
        tr.format("{0} · Language not installed. Using English.", &["fr"]),
        "fr · Language not installed. Using English."
    );
}

/// Every label with a Nota key reads in Japanese. The rest are names that Nota writes in
/// capitals on small controls, and MIDI.
#[test]
fn every_keyed_label_has_built_in_japanese() {
    let same: Vec<_> = ENGLISH
        .iter()
        .filter(|entry| entry.indices == 0 && Language::Japanese.text(entry.label) == entry.label)
        .map(|entry| entry.label)
        .collect::<BTreeSet<_>>()
        .into_iter()
        .collect();
    assert_eq!(same, ["KEY", "MIDI", "TAP"]);
}

#[test]
fn transport_and_meter_wording_has_built_in_japanese() {
    for label in [
        "count-in",
        "Options",
        "Choose…",
        "Snap",
        "Hide mixer",
        "Slot settings",
        "Clear input",
        "Selected device unavailable",
        "Move project to Trash?",
        "You can restore the project from Project Trash in the Projects tab.",
        "Move to Trash",
        "This bar already has a time signature.",
        "The project's time-signature markers could not be loaded.",
        "the project's time-signature markers could not be loaded and stay as saved",
    ] {
        assert_ne!(Language::Japanese.text(label), label);
    }
}
