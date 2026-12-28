// SPDX-License-Identifier: AGPL-3.0-only

use super::*;
use crate::settings::{Page, Preferences, Settings, tests::Store};
use crate::workspace_ui::documentation;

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
    settings.draft.as_mut().unwrap().graphics_presentation =
        crate::settings::graphics::Presentation::Immediate;
    frame(&mut settings, vec![click("Apply and restart", &dialog)]);
    assert!(settings.is_open());
    assert!(settings.graphics.save_error.is_some());
    assert!(!settings.take_translation_restart());
    assert_eq!(settings.current.translation().text("File"), "File");
    assert_eq!(
        settings.preview().translation().text("File"),
        "Fichier de test"
    );
    settings.draft.as_mut().unwrap().graphics_presentation = settings.current.graphics_presentation;
    let dialog = frame(&mut settings, vec![]);
    frame(&mut settings, vec![click("Apply and restart", &dialog)]);
    assert!(!settings.is_open());
    assert!(settings.take_translation_restart());
    assert!(!settings.take_translation_restart());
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
