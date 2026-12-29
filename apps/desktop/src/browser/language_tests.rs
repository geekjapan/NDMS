// SPDX-License-Identifier: AGPL-3.0-only

use super::{category_tests::*, row_tests::shown, *};
use crate::settings::{Language, Preferences, Translation};
use std::collections::BTreeSet;

/// A made-up language with the keys of Nota's own language files. Its types start in lower case.
const FRENCH: &str = r#"{
    "formatVersion": 2,
    "code": "fr-ca",
    "name": "Français de test",
    "plural": "one_is_0_1",
    "strings": {
        "palette.categories.dynamics": "Dynamique de test",
        "palette.devices.gate": "écrêteur de test",
        "palette.devices.custom": "sur mesure",
        "common.other": "Autres",
        "browser.built_in": "{1} et {0} fournis",
        "browser.plug_ins": {"one": "{0} greffon", "other": "{0} greffons"},
        "browser.samples": {"one": "{0} son", "other": "{0} sons"},
        "browser.no_matches": "Rien ici",
        "browser.warp_loops_to_project_tempo": "Caler les boucles"
    }
}"#;

fn french() -> Translation {
    let folder = tempfile::tempdir().unwrap();
    let file = folder.path().join("language.json");
    std::fs::write(&file, FRENCH).unwrap();
    let mut preferences = Preferences::default();
    preferences.import_test_translation(&file);
    preferences.translation()
}

pub(super) fn japanese() -> Translation {
    let mut preferences = Preferences::default();
    preferences.language = Language::Japanese;
    preferences.translation()
}

/// Every text on screen, and every name and description a screen reader gets.
fn texts(output: &egui::FullOutput) -> BTreeSet<String> {
    fn painted(shape: &egui::Shape, found: &mut BTreeSet<String>) {
        match shape {
            egui::Shape::Text(text) => {
                found.insert(text.galley.text().to_owned());
            }
            egui::Shape::Vec(group) => group.iter().for_each(|shape| painted(shape, found)),
            _ => {}
        }
    }
    let mut found = BTreeSet::new();
    for shape in &output.shapes {
        painted(&shape.shape, &mut found);
    }
    let update = output.platform_output.accesskit_update.as_ref().unwrap();
    for (_, node) in &update.nodes {
        let named = [node.label(), node.description(), node.placeholder()];
        found.extend(named.into_iter().flatten().map(str::to_owned));
    }
    found
}

#[test]
fn a_language_file_reaches_the_chips_types_counts_and_search() {
    let mystery = plugin(PluginId::Vst3([1; 16]), "Mystery Box", false, Some("Fx"));
    let mut rail = Rail::new(vec![mystery]);
    french().remember(&rail.context);
    rail.frame(Vec::new());
    let all = texts(&rail.frame(Vec::new()));
    for text in ["Dynamique de test", "Autres", "Distortion", "Custom"] {
        assert!(all.contains(text), "{text}: {all:?}");
    }
    assert!(
        all.iter().any(|text| text.starts_with("1 greffon et ")),
        "{all:?}"
    );

    rail.press("Dynamique de test");
    let output = rail.frame(Vec::new());
    assert_ne!(
        shown(&output, "Écrêteur de test").0,
        row_tests::Shown::Hidden
    );
    assert!(
        texts(&output)
            .iter()
            .any(|text| text.starts_with("0 greffon et "))
    );

    rail.press("Dynamique de test");
    rail.browser.devices.query = "ÉCRÊTEUR".into();
    let all = texts(&rail.frame(Vec::new()));
    assert!(
        all.contains("Shutter") && !all.contains("Vintage"),
        "{all:?}"
    );
    rail.browser.devices.query = "zzz".into();
    assert!(texts(&rail.frame(Vec::new())).contains("Rien ici"));

    rail.browser.tab = Tab::Files;
    assert!(texts(&rail.frame(Vec::new())).contains("1 son"));
    rail.browser.tab = Tab::Settings;
    assert!(texts(&rail.frame(Vec::new())).contains("Caler les boucles"));
}

/// Names of devices, makers, formats and files. They stay as they are in every language.
const NAMES: [&str; 21] = [
    "Custom instrument",
    "Custom audio effect",
    "Custom MIDI effect",
    "Custom",
    "External",
    "Studio Fixture",
    "Fixture",
    "Mystery Box",
    "Tone Box",
    "Old Box",
    "Nota Kits",
    "Take.wav",
    "Line.mid",
    "Finder",
    "MIDI",
    "AIFF",
    "FLAC",
    "Enter",
    "Mute",
    "Solo",
    "synth",
];

/// The texts of the frame that still have an English word once the names are taken out.
fn english(rail: &mut Rail) -> Vec<String> {
    let mut names: Vec<_> = [DeviceKind::Instrument, DeviceKind::Audio, DeviceKind::Midi]
        .into_iter()
        .flat_map(super::super::devices::palette_builtins)
        .map(|(_, name, ..)| name)
        .chain(NAMES.map(str::to_owned))
        .chain(crate::palette::MODULAR_NODES.map(|(name, _)| name.to_owned()))
        .collect();
    names.sort_by_key(|name| std::cmp::Reverse(name.len()));
    rail.frame(Vec::new());
    let tab = rail.browser.tab;
    texts(&rail.frame(Vec::new()))
        .into_iter()
        .filter(|text| {
            let rest = names
                .iter()
                .fold(text.clone(), |rest, name| rest.replace(name.as_str(), " "));
            !text.contains('/')
                && rest
                    .split(|letter: char| !letter.is_ascii_alphabetic())
                    .any(|word| word.len() > 3)
        })
        .map(|text| format!("{tab:?}: {text}"))
        .collect()
}

#[test]
fn every_browser_tab_speaks_japanese() {
    let mut rail = Rail::new(vec![
        plugin(PluginId::Vst3([1; 16]), "Mystery Box", false, Some("Fx")),
        plugin(PluginId::Vst2(2), "Tone Box", true, None),
    ]);
    let old = plugin(PluginId::Vst3([3; 16]), "Old Box", false, Some("Reverb"));
    rail.browser.list_unreviewed(vec![old]);
    japanese().remember(&rail.context);
    rail.height = 6000.0;
    let mut left = Vec::new();
    for track in [None, Some(TrackKind::Audio), Some(TrackKind::Instrument)] {
        if let Some(kind) = track {
            rail.session = ProjectSession::new(ProjectDocument::new());
            rail.track(kind);
        }
        for tab in [
            Tab::Instruments,
            Tab::AudioEffects,
            Tab::MidiEffects,
            Tab::Files,
            Tab::Presets,
            Tab::Projects,
            Tab::Settings,
            Tab::TrackInspector,
            Tab::Modular,
        ] {
            rail.browser.tab = tab;
            left.extend(english(&mut rail));
        }
    }

    rail.browser.tab = Tab::AudioEffects;
    let warning = "VST3 · Studio Fixture · 使用前に要確認";
    let output = rail.frame(Vec::new());
    assert_ne!(shown(&output, warning).0, row_tests::Shown::Hidden);
    for menu in [
        "プラグインの絞り込み",
        "プラグインの表示",
        "ブラウザーの表示設定",
    ] {
        rail.press(menu);
        left.extend(english(&mut rail));
        rail.press(menu);
    }
    let row = rail.position("Shutter");
    for pressed in [true, false] {
        rail.frame(pointer(row, egui::PointerButton::Primary, pressed));
    }
    let output = rail.frame(Vec::new());
    assert!(texts(&output).contains("プレビューを再生"));
    left.extend(english(&mut rail));
    assert_eq!(left, Vec::<String>::new());
}

#[test]
fn a_listed_file_and_its_menu_speak_japanese() {
    let folder = tempfile::tempdir().unwrap();
    let root = folder.path().canonicalize().unwrap();
    std::fs::write(root.join("Line.mid"), b"").unwrap();
    ndms_media::Audio {
        sample_rate: 8000,
        frames: vec![[0.0; 2]; 8000],
    }
    .write_wav(&root.join("Take.wav"))
    .unwrap();
    let mut rail = Rail::new(Vec::new());
    japanese().remember(&rail.context);
    rail.browser.preferences.roots.push(root.clone());
    rail.browser.library = ["Line.mid", "Take.wav"]
        .map(|name| Entry::new(root.join(name), String::new()))
        .into();
    rail.browser.rebuild_files();
    rail.browser.tab = Tab::Files;
    let mut left = Vec::new();
    for file in ["Take.wav", "Line.mid"] {
        rail.browser.query = file[1..6].into();
        rail.press(file);
        left.extend(english(&mut rail));
        let output = rail.frame(Vec::new());
        let row = text_position(&output, file).unwrap();
        for pressed in [true, false] {
            rail.frame(pointer(row, egui::PointerButton::Secondary, pressed));
        }
        let menu = texts(&rail.frame(Vec::new()));
        assert!(menu.contains("パスをコピー"), "{menu:?}");
        left.extend(english(&mut rail));
        rail.frame(vec![Event::Key {
            key: egui::Key::Escape,
            physical_key: None,
            pressed: true,
            repeat: false,
            modifiers: egui::Modifiers::NONE,
        }]);
    }
    rail.browser.query.clear();
    rail.press("参照");
    left.extend(english(&mut rail));
    left.retain(|text| {
        !root
            .iter()
            .any(|part| text.ends_with(part.to_str().unwrap()))
    });
    assert_eq!(left, Vec::<String>::new());
}
