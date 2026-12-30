// SPDX-License-Identifier: AGPL-3.0-only

use std::{fs, path::Path};

use eframe::egui::{self, Color32, FullOutput, RawInput, Rect, Vec2, accesskit};
use serde_json::json;

use super::{Preferences, Settings, tests::Store, theme};

fn write_theme(path: &Path, id: &str, name: &str, kind: &str, panel: &str) {
    let mut fixture = theme::templates().studio.data().clone();
    fixture["id"] = json!(id);
    fixture["name"] = json!(name);
    fixture["kind"] = json!(kind);
    fixture["colors"]["Panel"] = json!(panel);
    fs::write(path, fixture.to_string()).unwrap();
}

#[test]
fn f1916_appearance_discovers_user_themes_and_keeps_each_choice() {
    let fixture = tempfile::tempdir().unwrap();
    let root = fixture.path().canonicalize().unwrap();
    let themes = root.join("Themes");
    fs::create_dir(&themes).unwrap();
    fs::write(themes.join("broken.json"), "{ invalid").unwrap();
    write_theme(
        &themes.join("a.json"),
        "night-test",
        "Night Test",
        "dark",
        "#172538",
    );
    write_theme(
        &themes.join("b.json"),
        "day-test",
        "Day Test",
        "light",
        "#E7EEF5",
    );
    write_theme(
        &themes.join("duplicate.json"),
        "night-test",
        "Duplicate",
        "dark",
        "#112233",
    );

    let ctx = egui::Context::default();
    theme::install_offscreen(&ctx, false);
    ctx.enable_accesskit();
    let builtin = ctx.style().visuals.window_fill;
    let mut settings = Settings::with_state_root(Some(&root));
    settings.current.language = super::Language::English;
    let frame = |settings: &mut Settings, system, events| {
        ctx.run(
            RawInput {
                screen_rect: Some(Rect::from_min_size(
                    egui::Pos2::ZERO,
                    Vec2::new(1100.0, 900.0),
                )),
                system_theme: Some(system),
                events,
                ..RawInput::default()
            },
            |ctx| {
                settings.sync_os_appearance(ctx);
                settings.show(ctx, true, &[], &[], None, |_, _, _| {});
            },
        )
    };
    let find = |output: &FullOutput, contains: &dyn Fn(&str) -> bool| {
        output
            .platform_output
            .accesskit_update
            .as_ref()?
            .nodes
            .iter()
            .find_map(|(id, node)| {
                node.label()
                    .or(node.value())
                    .filter(|label| contains(label))
                    .map(|_| *id)
            })
    };
    let click = |settings: &mut Settings, output: &FullOutput, label: &str| {
        let target =
            find(output, &|text| text == label).unwrap_or_else(|| panic!("missing {label}"));
        frame(
            settings,
            egui::Theme::Dark,
            vec![egui::Event::AccessKitActionRequest(
                accesskit::ActionRequest {
                    action: accesskit::Action::Click,
                    target,
                    data: None,
                },
            )],
        )
    };

    settings.open();
    let page = frame(&mut settings, egui::Theme::Dark, vec![]);
    assert!(
        find(&page, &|text| text.contains("broken.json")
            && text.contains("JSON"))
        .is_some()
    );
    assert!(
        find(&page, &|text| text.contains("duplicate.json")
            && text.contains("already in use"))
        .is_some()
    );
    assert!(find(&page, &|text| text == "Duplicate").is_none());
    let page = click(&mut settings, &page, "Night Test");
    assert_eq!(
        ctx.style().visuals.window_fill,
        Color32::from_rgb(0x17, 0x25, 0x38)
    );
    // A choice is kept as it is made (PreferencesWindow.cs:1008-1015).
    click(&mut settings, &page, "Cancel");
    let night = Color32::from_rgb(0x17, 0x25, 0x38);
    assert_eq!(ctx.style().visuals.window_fill, night);
    assert!(!settings.is_open());

    let mut storage = Store::default();
    eframe::set_value(&mut storage, "preferences", &settings.current);
    // A second launch. The first one takes its theme off.
    drop(settings);
    let mut settings = Settings::with_state_root(Some(&root));
    settings.current = Preferences::load(Some(&storage));
    settings.apply_stored_appearance(&ctx);
    assert_eq!(ctx.style().visuals.window_fill, night);

    settings.open();
    let page = frame(&mut settings, egui::Theme::Dark, vec![]);
    let page = click(&mut settings, &page, "Follow system");
    let page = click(&mut settings, &page, "Night Test");
    let page = click(&mut settings, &page, "Day Test");
    click(&mut settings, &page, "Apply");
    assert!(!settings.is_open());
    eframe::set_value(&mut storage, "preferences", &settings.current);
    drop(settings);

    let mut reopened = Settings::with_state_root(Some(&root));
    reopened.current = Preferences::load(Some(&storage));
    reopened.apply_stored_appearance(&ctx);
    assert_eq!(
        ctx.style().visuals.window_fill,
        Color32::from_rgb(0x17, 0x25, 0x38)
    );
    frame(&mut reopened, egui::Theme::Light, vec![]);
    assert_eq!(
        ctx.style().visuals.window_fill,
        Color32::from_rgb(0xE7, 0xEE, 0xF5)
    );

    reopened.open();
    let output = frame(&mut reopened, egui::Theme::Dark, vec![]);
    fs::remove_file(themes.join("duplicate.json")).unwrap();
    fs::write(themes.join("a.json"), "{ invalid").unwrap();
    let output = click(&mut reopened, &output, "Reload themes");
    assert_eq!(ctx.style().visuals.window_fill, builtin);
    assert!(
        find(&output, &|text| text.contains("unavailable")
            && text.contains("night-test"))
        .is_some()
    );
    click(&mut reopened, &output, "Cancel");
    assert_eq!(
        ctx.style().visuals.window_fill,
        Color32::from_rgb(0x17, 0x25, 0x38)
    );
}

#[cfg(unix)]
#[test]
fn f1916_theme_discovery_refuses_links_and_large_files_and_sorts_by_name() {
    use std::os::unix::fs::symlink;
    use theme::user::UserThemes;

    let fixture = tempfile::tempdir().unwrap();
    let root = fixture.path().canonicalize().unwrap();
    let themes = root.join("Themes");
    let outside = root.join("outside");
    fs::create_dir(&themes).unwrap();
    fs::create_dir(&outside).unwrap();
    write_theme(
        &outside.join("test.json"),
        "outside",
        "Outside",
        "dark",
        "#172538",
    );
    symlink(&outside, root.join("symlink")).unwrap();
    symlink(&outside, themes.join("subdir")).unwrap();
    symlink(outside.join("test.json"), themes.join("link.json")).unwrap();
    fs::hard_link(outside.join("test.json"), themes.join("hard.json")).unwrap();
    let large = fs::File::create(themes.join("large.json")).unwrap();
    large.set_len(256 * 1024 + 1).unwrap();

    let result = UserThemes::scan(&themes);
    assert!(result.choices.is_empty());
    assert_eq!(
        result
            .problems
            .iter()
            .map(|(name, _)| name.as_str())
            .collect::<Vec<_>>(),
        ["hard.json", "large.json", "link.json"]
    );
    for path in [root.join("symlink"), root.join("symlink/child")] {
        let result = UserThemes::scan(&path);
        assert!(result.choices.is_empty());
        assert_eq!(result.problems.len(), 1);
    }

    // ThemeFolder.cs:28 reads every file, and NotaColourTheme.cs:189 lists the themes by name.
    for index in 0..129 {
        fs::File::create(themes.join(index.to_string())).unwrap();
        let name = format!("theme {:03}", 128 - index);
        let file = themes.join(format!("many-{index:03}.json"));
        write_theme(&file, &format!("many-{index}"), &name, "dark", "#172538");
    }
    write_theme(&themes.join("zz.json"), "first", "THEME", "dark", "#172538");
    let result = UserThemes::scan(&themes);
    assert_eq!(result.problems.len(), 3);
    let names: Vec<_> = result
        .choices
        .iter()
        .map(|theme| theme.data()["name"].as_str().unwrap().to_owned())
        .collect();
    let mut expected = vec!["THEME".to_owned()];
    expected.extend((0..129).map(|index| format!("theme {index:03}")));
    assert_eq!(names, expected);
}

#[test]
fn f2090_context_menu_duplicates_classic_and_user_cards_and_wears_the_copies() {
    use egui::{Event, Modifiers, PointerButton, Pos2};
    use serde_json::Value;

    let fixture = tempfile::tempdir().unwrap();
    let root = fixture.path().canonicalize().unwrap();
    let themes = root.join("Themes");
    fs::create_dir(&themes).unwrap();
    let original_path = themes.join("original.json");
    let mut original = theme::templates().studio.data().clone();
    original["id"] = json!("user-fixture");
    original["name"] = json!("User Fixture");
    original["kind"] = json!("light");
    original["formatVersion"] = json!(3);
    original["font"] = json!({"family":"Fixture Sans","values":"Fixture Mono"});
    original["radius"] = json!({"steps":{"field":0}});
    original["colors"]["Accent"] = json!("#5266AA");
    original["colors"]["Panel"] = json!("#445566");
    original["colors"]["TextPrimary"] = json!("#445566");
    let original_text = original.to_string();
    fs::write(&original_path, &original_text).unwrap();
    write_theme(
        &themes.join("collision.json"),
        "user-fixture-copy",
        "Collision",
        "light",
        "#556677",
    );
    fs::write(themes.join("user-fixture-copy-2.json"), "broken").unwrap();

    let ctx = egui::Context::default();
    ctx.enable_accesskit();
    theme::install_offscreen(&ctx, false);
    ctx.style_mut(|style| style.animation_time = 0.);
    let mut settings = Settings::with_state_root(Some(&root));
    settings.current.classic = true;
    settings.current.appearance.color_mode = theme::ColorMode::System;
    settings.current.appearance.accent = theme::Accent::Aqua;
    settings.open();

    let draw = |settings: &mut Settings, system, events| {
        ctx.run(
            RawInput {
                screen_rect: Some(Rect::from_min_size(Pos2::ZERO, Vec2::new(1100., 900.))),
                system_theme: Some(system),
                events,
                ..RawInput::default()
            },
            |ctx| {
                settings.sync_os_appearance(ctx);
                settings.show(ctx, true, &[], &[], None, |_, _, _| {});
            },
        )
    };
    let duplicate = |settings: &mut Settings, system, name| {
        let initial = draw(settings, system, vec![]);
        let (_, card) = appearance_node(&initial, name);
        let bounds = card.bounds().unwrap();
        let point = Pos2::new(
            (bounds.x0 + bounds.x1) as f32 / 2.,
            (bounds.y0 + bounds.y1) as f32 / 2.,
        );
        let secondary = |pressed| Event::PointerButton {
            pos: point,
            button: PointerButton::Secondary,
            pressed,
            modifiers: Modifiers::NONE,
        };
        draw(
            settings,
            system,
            vec![Event::PointerMoved(point), secondary(true)],
        );
        draw(settings, system, vec![secondary(false)]);
        let menu = draw(settings, system, vec![]);
        draw(settings, system, vec![appearance_click(&menu, "Duplicate")]);
        draw(settings, system, vec![])
    };

    draw(&mut settings, egui::Theme::Dark, vec![]);
    let page = draw(&mut settings, egui::Theme::Dark, vec![]);
    let (_, user) = appearance_node(&page, "User Fixture");
    assert!(user.description().unwrap().starts_with("User theme · "));
    assert!(user.description().unwrap().contains("warning"));
    assert!(page.shapes.iter().any(|shape| {
        matches!(&shape.shape, egui::Shape::Rect(rect) if rect.fill == Color32::from_rgb(0x44, 0x55, 0x66))
    }), "unselected card paints its own panel color");

    let page = duplicate(&mut settings, egui::Theme::Dark, "Studio Dark");
    appearance_node(&page, "Studio Dark copy");
    assert_eq!(
        settings.preview().user_dark_theme.as_deref(),
        Some("studio-dark-copy")
    );
    assert_eq!(
        ctx.style().visuals.window_fill,
        Color32::from_rgb(0x2B, 0x2D, 0x31)
    );
    let studio: Value =
        serde_json::from_slice(&fs::read(themes.join("studio-dark-copy.json")).unwrap()).unwrap();
    assert_eq!(studio["colors"]["Panel"], "#2B2D31");
    assert_eq!(studio["colors"]["Accent"], "#FF9F1C");
    assert_eq!(studio["colors"]["SurfaceCard"], "#2B2D31");

    let page = duplicate(&mut settings, egui::Theme::Light, "User Fixture");
    appearance_node(&page, "User Fixture copy");
    assert_eq!(
        settings.preview().user_light_theme.as_deref(),
        Some("user-fixture-copy-3")
    );
    assert_eq!(
        settings.preview().user_dark_theme.as_deref(),
        Some("studio-dark-copy")
    );
    assert_eq!(
        settings.preview().appearance.color_mode,
        theme::ColorMode::System
    );
    assert_eq!(
        ctx.style().visuals.window_fill,
        Color32::from_rgb(0x44, 0x55, 0x66)
    );
    assert_eq!(fs::read_to_string(original_path).unwrap(), original_text);
    assert_eq!(
        fs::read_to_string(themes.join("user-fixture-copy-2.json")).unwrap(),
        "broken"
    );
    let mut copied: Value =
        serde_json::from_slice(&fs::read(themes.join("user-fixture-copy-3.json")).unwrap())
            .unwrap();
    copied["id"] = original["id"].clone();
    copied["name"] = original["name"].clone();
    assert_eq!(copied, original);
    assert_eq!(fs::read_dir(&themes).unwrap().count(), 5);

    draw(
        &mut settings,
        egui::Theme::Light,
        vec![appearance_click(&page, "Apply")],
    );
    let mut storage = Store::default();
    eframe::set_value(&mut storage, "preferences", &settings.current);
    let mut reopened = Settings::with_state_root(Some(&root));
    reopened.current = Preferences::load(Some(&storage));
    reopened.apply_stored_appearance(&ctx);
    assert_eq!(
        ctx.style().visuals.window_fill,
        Color32::from_rgb(0x44, 0x55, 0x66)
    );
}

fn appearance_node<'a>(
    frame: &'a FullOutput,
    label: &str,
) -> (accesskit::NodeId, &'a accesskit::Node) {
    frame
        .platform_output
        .accesskit_update
        .as_ref()
        .unwrap()
        .nodes
        .iter()
        .find(|(_, node)| node.label() == Some(label))
        .map(|(id, node)| (*id, node))
        .unwrap_or_else(|| panic!("Missing {label}"))
}

fn appearance_click(frame: &FullOutput, label: &str) -> egui::Event {
    egui::Event::AccessKitActionRequest(accesskit::ActionRequest {
        action: accesskit::Action::Click,
        target: appearance_node(frame, label).0,
        data: None,
    })
}

fn appearance_frame(
    ctx: &egui::Context,
    settings: &mut Settings,
    events: Vec<egui::Event>,
) -> FullOutput {
    ctx.run(
        RawInput {
            screen_rect: Some(Rect::from_min_size(
                egui::Pos2::ZERO,
                Vec2::new(1100., 900.),
            )),
            events,
            ..RawInput::default()
        },
        |ctx| {
            settings.sync_os_appearance(ctx);
            settings.show(ctx, true, &[], &[], None, |_, _, _| {});
        },
    )
}

fn key(key: egui::Key, modifiers: egui::Modifiers) -> egui::Event {
    egui::Event::Key {
        key,
        physical_key: None,
        pressed: true,
        repeat: false,
        modifiers,
    }
}

fn focus(frame: &FullOutput, label: &str) -> egui::Event {
    egui::Event::AccessKitActionRequest(accesskit::ActionRequest {
        action: accesskit::Action::Focus,
        target: appearance_node(frame, label).0,
        data: None,
    })
}

#[test]
fn f2090_accent_escape_reverts_only_the_picker_and_enter_saves_a_valid_preview() {
    use egui::{Event, Key, Modifiers};
    let ctx = egui::Context::default();
    ctx.enable_accesskit();
    let mut settings = Settings::default();
    settings.current.language = super::Language::English;
    settings.apply_stored_appearance(&ctx);
    settings.open();
    let draw = |settings: &mut Settings, events| appearance_frame(&ctx, settings, events);
    let click = |settings: &mut Settings, name| {
        let page = draw(settings, vec![]);
        draw(settings, vec![appearance_click(&page, name)]);
    };
    let type_hex = |settings: &mut Settings, hex: &str| {
        draw(
            settings,
            vec![key(Key::A, Modifiers::COMMAND), Event::Text(hex.into())],
        );
        draw(settings, vec![])
    };
    click(&mut settings, "Classic");
    let page = draw(&mut settings, vec![]);
    draw(&mut settings, vec![focus(&page, "Lime")]);
    draw(&mut settings, vec![key(Key::ArrowRight, Modifiers::NONE)]);
    let page = draw(&mut settings, vec![]);
    assert_eq!(
        page.platform_output
            .accesskit_update
            .as_ref()
            .unwrap()
            .focus,
        appearance_node(&page, "Aqua").0
    );
    assert_eq!(settings.preview().appearance.accent, theme::Accent::Orange);
    draw(&mut settings, vec![key(Key::Space, Modifiers::NONE)]);
    let before = settings.preview().appearance;
    assert_eq!(before.accent, theme::Accent::Aqua);
    let saved = ctx.style().visuals.selection.stroke.color;
    let has_hex = |page: &FullOutput, hex: &str| {
        page.platform_output
            .accesskit_update
            .as_ref()
            .unwrap()
            .nodes
            .iter()
            .any(|(_, node)| node.value() == Some(hex))
    };
    click(&mut settings, "Custom colour");
    let page = draw(&mut settings, vec![]);
    // Aqua as the classic Studio Dark wears it (PreferencesWindow.Accent.cs:177, Accent.cs:137).
    assert!(has_hex(&page, "#45D1C2"), "start on the current accent");
    assert_eq!(ctx.style().visuals.selection.stroke.color, saved);
    draw(&mut settings, vec![Event::Text("#a3f".into())]);
    assert_eq!(settings.preview().appearance.custom_accent, [170, 51, 255]);
    let live = ctx.style().visuals.selection.stroke.color;
    assert_ne!(live, saved);
    let page = type_hex(&mut settings, "#777777");
    assert!(
        page.platform_output
            .accesskit_update
            .unwrap()
            .nodes
            .iter()
            .any(|(_, node)| node.value()
                == Some("Pick a colour, not a grey — the accent has to read as a colour."))
    );
    assert_eq!(ctx.style().visuals.selection.stroke.color, live);
    let page = draw(&mut settings, vec![key(Key::Escape, Modifiers::NONE)]);
    assert!(settings.is_open());
    assert!(settings.preview().classic);
    assert_eq!(settings.preview().appearance, before);
    assert_eq!(settings.current.appearance, before);
    assert_eq!(ctx.style().visuals.selection.stroke.color, saved);
    assert_eq!(
        page.platform_output
            .accesskit_update
            .as_ref()
            .unwrap()
            .focus,
        appearance_node(&page, "Custom colour").0
    );
    click(&mut settings, "Custom colour");
    draw(&mut settings, vec![]);
    type_hex(&mut settings, "#AA33FF");
    assert_eq!(settings.current.appearance, before, "live, not kept yet");
    draw(&mut settings, vec![key(Key::Enter, Modifiers::NONE)]);
    assert!(!egui::Popup::is_any_open(&ctx));
    assert_eq!(settings.current.appearance.custom_accent, [170, 51, 255]);
    assert_eq!(ctx.style().visuals.selection.stroke.color, live);
    click(&mut settings, "Apply");
    let mut storage = Store::default();
    eframe::set_value(&mut storage, "preferences", &settings.current);
    let saved = Preferences::load(Some(&storage));
    assert!(saved.classic);
    assert_eq!(saved.appearance.accent, theme::Accent::Custom);
    assert_eq!(saved.appearance.custom_accent, [170, 51, 255]);
    let mut settings = Settings {
        current: saved,
        ..Default::default()
    };
    settings.apply_stored_appearance(&ctx);
    settings.open();
    click(&mut settings, "Aqua");
    click(&mut settings, "Custom colour");
    for _ in 0..12 {
        draw(&mut settings, vec![]);
    }
    let page = draw(&mut settings, vec![]);
    assert!(has_hex(&page, "#AA33FF"), "remember the accepted colour");
    let swatches = page
        .shapes
        .iter()
        .filter_map(|shape| match &shape.shape {
            egui::Shape::Rect(r) if r.rect.size() == egui::vec2(50., 14.) => Some(r.fill),
            _ => None,
        })
        .collect::<Vec<_>>();
    assert_eq!(swatches.len(), 4);
    assert_eq!(
        swatches[0], live,
        "show the custom colour on Studio Dark before accepting it"
    );
    assert_eq!(
        ctx.style().visuals.selection.stroke.color,
        Color32::from_rgb(0x45, 0xD1, 0xC2)
    );
    draw(&mut settings, vec![key(Key::Enter, Modifiers::NONE)]);
    assert_eq!(settings.preview().appearance.accent, theme::Accent::Custom);
    assert_eq!(ctx.style().visuals.selection.stroke.color, live);
}

#[test]
fn f2090_accent_swatches_wear_the_theme_and_name_the_choice() {
    let ctx = egui::Context::default();
    ctx.enable_accesskit();
    let mut settings = Settings::default();
    settings.current.language = super::Language::English;
    settings.apply_stored_appearance(&ctx);
    ctx.style_mut(|style| style.animation_time = 0.);
    settings.open();
    // The first frame only measures the window.
    appearance_frame(&ctx, &mut settings, vec![]);
    let page = appearance_frame(&ctx, &mut settings, vec![]);
    let fills = |page: &FullOutput| {
        page.shapes
            .iter()
            .filter_map(|shape| match &shape.shape {
                egui::Shape::Rect(r) if r.rect.size() == egui::vec2(14., 14.) => Some(r.fill),
                _ => None,
            })
            .collect::<Vec<_>>()
    };
    let hex = |rgb: u32| Color32::from_rgb((rgb >> 16) as u8, (rgb >> 8) as u8, rgb as u8);
    let reads = |page: &FullOutput, text: &str| {
        page.shapes.iter().any(
            |shape| matches!(&shape.shape, egui::Shape::Text(shape) if shape.galley.text() == text),
        )
    };
    // As Studio Dark wears them, then the chip of a custom colour that was never picked
    // (PreferencesWindow.Accent.cs:43-44, 86-126).
    let presets = [
        0xFF9F1C, 0xA2C854, 0x45D1C2, 0x40C9F6, 0xBEA8FE, 0xF190E9, 0xFE90BD,
    ];
    assert_eq!(fills(&page)[..7], presets.map(hex));
    assert_eq!(fills(&page).len(), 8);
    assert!(reads(&page, "Orange"));
    assert!(reads(&page, "New") && !reads(&page, "Current"));

    appearance_frame(&ctx, &mut settings, vec![appearance_click(&page, "Aqua")]);
    let page = appearance_frame(&ctx, &mut settings, vec![]);
    assert!(reads(&page, "Aqua") && !reads(&page, "Orange"));
    assert_eq!(
        appearance_node(&page, "Aqua").1.toggled(),
        Some(accesskit::Toggled::True)
    );

    settings.draft.as_mut().unwrap().appearance = theme::Appearance {
        accent: theme::Accent::Custom,
        custom_accent: [0xAA, 0x33, 0xFF],
        has_custom_accent: true,
        light: theme::Palette::EmberPaper,
        color_mode: theme::ColorMode::Light,
        ..settings.current.appearance
    };
    let page = appearance_frame(&ctx, &mut settings, vec![]);
    assert!(reads(&page, "Custom · #AA33FF"));
    assert_ne!(fills(&page)[..7], presets.map(hex), "another theme");
    settings.draft.as_mut().unwrap().language = super::Language::Japanese;
    let page = appearance_frame(&ctx, &mut settings, vec![]);
    assert!(reads(&page, "新しい外観") && !reads(&page, "新着"));
    assert!(reads(&page, "カスタム · #AA33FF"));
}

#[test]
fn f2090_the_picker_names_the_themes_that_turn_a_colour_down() {
    let english = super::Preferences {
        language: super::Language::English,
        ..Preferences::default()
    }
    .translation();
    for (color, note, worn) in [
        (
            [0x20, 0x00, 0x40],
            "No lightness keeps this readable in Studio Dark, Ember Graphite — pick another colour. The accent stays as it was.",
            false,
        ),
        (
            [0xE0, 0xC8, 0xFF],
            "No lightness keeps this readable in Studio Light — pick another colour. The accent stays as it was.",
            false,
        ),
        (
            [0x80, 0x80, 0x80],
            "Pick a colour, not a grey — the accent has to read as a colour.",
            false,
        ),
        (
            [0x4C, 0x6F, 0xFF],
            "Lightness adjusted slightly in every theme so it stays readable.",
            true,
        ),
    ] {
        assert_eq!(
            super::appearance::accent_note(color, &english),
            (note.to_owned(), worn),
            "{color:02X?}"
        );
    }
    let (note, worn) = super::appearance::accent_note([0x3F, 0xA7, 0xFF], &english);
    assert!(
        note.starts_with("Too close to solo in Studio Light"),
        "{note}"
    );
    assert!(!worn);
}

#[test]
fn f2090_a_user_theme_shows_its_file_and_writes_its_name_in_its_own_font() {
    let fixture = tempfile::tempdir().unwrap();
    let root = fixture.path().canonicalize().unwrap();
    let themes = root.join("Themes");
    fs::create_dir(&themes).unwrap();
    for (file, id, name, family) in [
        ("a.json", "words", "Words Theme", "Example Words"),
        ("b.json", "missing", "Missing Theme", "Not Installed"),
    ] {
        let mut theme = theme::templates().studio.data().clone();
        theme["id"] = json!(id);
        theme["name"] = json!(name);
        theme["formatVersion"] = json!(2);
        theme["font"] = json!({"family": family});
        fs::write(themes.join(file), theme.to_string()).unwrap();
    }
    let ctx = egui::Context::default();
    ctx.enable_accesskit();
    theme::mock_fonts(&ctx);
    theme::install_offscreen(&ctx, false);
    ctx.style_mut(|style| style.animation_time = 0.);
    let mut settings = Settings::with_state_root(Some(&root));
    settings.current.language = super::Language::English;
    settings.apply_stored_appearance(&ctx);
    settings.open();
    let draw = |settings: &mut Settings, events| appearance_frame(&ctx, settings, events);
    draw(&mut settings, vec![]);
    let page = draw(&mut settings, vec![]);
    let family = |page: &FullOutput, text: &str| {
        page.shapes
            .iter()
            .find_map(|shape| match &shape.shape {
                egui::Shape::Text(shape) if shape.galley.text().starts_with(text) => {
                    Some(shape.galley.job.sections[0].format.font_id.family.clone())
                }
                _ => None,
            })
            .unwrap_or_else(|| panic!("missing {text}"))
    };
    // PreferencesWindow.Skins.cs:43-44: the name only, and only if the font is installed.
    let words = egui::FontFamily::Name("theme card example words".into());
    assert_eq!(family(&page, "Words Theme"), words);
    assert_eq!(family(&page, "User theme"), egui::FontFamily::Proportional);
    assert_eq!(
        family(&page, "Missing Theme"),
        egui::FontFamily::Proportional
    );

    let reveal = format!("Show in {}", crate::file_reveal::manager_name());
    for (card, shown) in [("Words Theme", true), ("Studio Dark", false)] {
        let page = draw(&mut settings, vec![]);
        draw(&mut settings, vec![focus(&page, card)]);
        draw(
            &mut settings,
            vec![key(egui::Key::F10, egui::Modifiers::SHIFT)],
        );
        let menu = draw(&mut settings, vec![]);
        let mut rows: Vec<_> = menu
            .platform_output
            .accesskit_update
            .as_ref()
            .unwrap()
            .nodes
            .iter()
            .filter_map(|(_, node)| {
                let label = node.label()?;
                ["Duplicate", "Submit theme…", &reveal]
                    .contains(&label)
                    .then(|| (node.bounds().map_or(f64::INFINITY, |b| b.y0), label))
            })
            .collect();
        rows.sort_by(|a, b| a.0.total_cmp(&b.0));
        let labels: Vec<_> = rows.into_iter().map(|(_, label)| label).collect();
        let expected: &[&str] = if shown {
            &["Duplicate", &reveal, "Submit theme…"]
        } else {
            &["Duplicate"]
        };
        assert_eq!(labels, expected, "{card}");
        draw(
            &mut settings,
            vec![key(egui::Key::Escape, egui::Modifiers::NONE)],
        );
        settings.open();
    }

    // The fonts go with the page.
    settings.draft = None;
    settings.open();
    let page = draw(&mut settings, vec![]);
    draw(&mut settings, vec![appearance_click(&page, "Cancel")]);
    draw(&mut settings, vec![]);
    ctx.fonts(|fonts| assert!(!fonts.definitions().families.contains_key(&words)));
}

#[test]
fn f2090_theme_arrows_pick_local_and_builtin_cards_and_preserve_a_missing_skin() {
    use egui::{Key, Modifiers};
    let folder = tempfile::tempdir().unwrap();
    let root = folder.path().canonicalize().unwrap();
    let themes = root.join("Themes");
    fs::create_dir(&themes).unwrap();
    let path = themes.join("night.json");
    write_theme(&path, "night", "Night", "dark", "#123456");
    let ctx = egui::Context::default();
    ctx.enable_accesskit();
    let mut settings = Settings::with_state_root(Some(&root));
    settings.current.language = super::Language::English;
    settings.apply_stored_appearance(&ctx);
    settings.open();
    let draw = |settings: &mut Settings, events| appearance_frame(&ctx, settings, events);
    let page = draw(&mut settings, vec![]);
    draw(&mut settings, vec![focus(&page, "Studio Dark")]);
    for (direction, label, panel) in [
        (Key::ArrowRight, "Ember Graphite", [0x14, 0x13, 0x10]),
        (Key::ArrowRight, "Night", [0x12, 0x34, 0x56]),
        (Key::ArrowLeft, "Ember Graphite", [0x14, 0x13, 0x10]),
        (Key::ArrowRight, "Night", [0x12, 0x34, 0x56]),
    ] {
        draw(&mut settings, vec![key(direction, Modifiers::NONE)]);
        let page = draw(&mut settings, vec![]);
        let (id, node) = appearance_node(&page, label);
        assert_eq!(
            page.platform_output
                .accesskit_update
                .as_ref()
                .unwrap()
                .focus,
            id
        );
        assert_eq!(node.toggled(), Some(accesskit::Toggled::True), "{label}");
        assert_eq!(ctx.style().visuals.window_fill.to_array()[..3], panel);
    }
    let page = draw(&mut settings, vec![]);
    draw(&mut settings, vec![appearance_click(&page, "Apply")]);
    let mut storage = Store::default();
    eframe::set_value(&mut storage, "preferences", &settings.current);
    drop(settings);
    fs::write(&path, "bad data").unwrap();
    let mut settings = Settings::with_state_root(Some(&root));
    settings.current = Preferences::load(Some(&storage));
    settings.apply_stored_appearance(&ctx);
    settings.open();
    let page = draw(&mut settings, vec![]);
    assert_eq!(
        ctx.style().visuals.window_fill,
        Color32::from_rgb(0x26, 0x28, 0x2c)
    );
    assert_eq!(
        appearance_node(&page, "Studio Dark").1.toggled(),
        Some(accesskit::Toggled::True)
    );
    write_theme(&path, "night", "Night", "dark", "#314159");
    draw(
        &mut settings,
        vec![appearance_click(&page, "Reload themes")],
    );
    let page = draw(&mut settings, vec![]);
    assert_eq!(
        appearance_node(&page, "Night").1.toggled(),
        Some(accesskit::Toggled::True)
    );
    assert_eq!(
        ctx.style().visuals.window_fill,
        Color32::from_rgb(0x31, 0x41, 0x59)
    );
}

#[test]
fn f1898_first_launch_matches_the_selected_card_before_and_after_an_explicit_pick() {
    let ctx = egui::Context::default();
    ctx.enable_accesskit();
    let mut settings = Settings::default();
    settings.current.language = super::Language::English;
    settings.apply_stored_appearance(&ctx);
    let initial = ctx.style().visuals.clone();
    settings.open();
    let page = appearance_frame(&ctx, &mut settings, vec![]);
    assert_eq!(
        appearance_node(&page, "Studio Dark").1.toggled(),
        Some(accesskit::Toggled::True)
    );
    appearance_frame(
        &ctx,
        &mut settings,
        vec![appearance_click(&page, "Studio Dark")],
    );
    assert_eq!(initial.window_fill, Color32::from_rgb(0x26, 0x28, 0x2C));
    assert_eq!(
        initial.selection.stroke.color,
        Color32::from_rgb(0xFF, 0x9F, 0x1C)
    );
    assert_eq!(initial, ctx.style().visuals);
}

#[test]
fn f1908_legacy_default_keeps_studio_dark_when_classic_is_applied_and_reopened() {
    let mut storage = Store::default();
    for dark in ["None", "Some(StudioLight)"] {
        eframe::Storage::set_string(
            &mut storage,
            "preferences",
            format!("(language:English,appearance:(dark:{dark},scale:125))"),
        );
        let ctx = egui::Context::default();
        ctx.enable_accesskit();
        let mut settings = Settings {
            current: Preferences::load(Some(&storage)),
            ..Default::default()
        };
        settings.apply_stored_appearance(&ctx);
        settings.open();
        let page = appearance_frame(&ctx, &mut settings, vec![]);
        let page = appearance_frame(
            &ctx,
            &mut settings,
            vec![appearance_click(&page, "Classic")],
        );
        let panel = Color32::from_rgb(0x2B, 0x2D, 0x31);
        assert_eq!(ctx.style().visuals.window_fill, panel);
        assert!(theme::solid_clips());
        appearance_frame(&ctx, &mut settings, vec![appearance_click(&page, "Apply")]);
        eframe::set_value(&mut storage, "preferences", &settings.current);
        let mut reopened = Settings {
            current: Preferences::load(Some(&storage)),
            ..Default::default()
        };
        let fresh = egui::Context::default();
        reopened.apply_stored_appearance(&fresh);
        assert_eq!(reopened.current.appearance.scale, 125);
        assert_eq!(fresh.style().visuals.window_fill, panel);
        assert_eq!(fresh.style().visuals.window_corner_radius.nw, 3);
        assert_eq!(theme::track_color(0), Color32::from_rgb(0x7F, 0xB8, 0x7A));
    }
}

#[cfg(unix)]
#[test]
fn f2090_folder_command_is_local_and_linked_theme_paths_refuse_actions() {
    use std::os::unix::fs::symlink;

    let fixture = tempfile::tempdir().unwrap();
    let root = fixture.path().canonicalize().unwrap();
    let path = root.join("Themes");
    theme::user::open_folder(&path, |command| {
        assert!(path.is_dir());
        assert_eq!(command.get_args().collect::<Vec<_>>(), [path.as_os_str()]);
        #[cfg(target_os = "macos")]
        assert_eq!(command.get_program(), "/usr/bin/open");
        #[cfg(target_os = "linux")]
        assert_eq!(command.get_program(), "xdg-open");
        Ok(())
    })
    .unwrap();

    let outside = root.join("outside");
    let linked = root.join("linked");
    fs::create_dir(&outside).unwrap();
    symlink(&outside, &linked).unwrap();
    for path in [linked.clone(), linked.join("Themes")] {
        assert!(theme::user::open_folder(&path, |_| panic!("Unexpected folder command")).is_err());
        assert!(
            theme::user::duplicate(&path, theme::templates().studio.data().clone(), "Copy")
                .is_err()
        );
    }
    assert_eq!(fs::read_dir(&outside).unwrap().count(), 0);
}

#[test]
fn f2080_catalog_themes_are_copied_only_on_explicit_duplicate_and_survive_removal() {
    use ndms_catalog::{Cancellation, Catalog, Source, Store as CatalogStore};
    use std::time::{Duration, Instant};

    let fixture = tempfile::tempdir().unwrap();
    let root = fixture.path().canonicalize().unwrap();
    let themes = root.join("Themes");
    fs::create_dir(&themes).unwrap();
    let local_file = themes.join("manual.json");
    write_theme(&local_file, "local-id", "Local Theme", "dark", "#263738");
    let local_content = fs::read(&local_file).unwrap();

    let ctx = egui::Context::default();
    theme::install_offscreen(&ctx, false);
    ctx.enable_accesskit();
    let mut settings = Settings::with_state_root(Some(&root));
    settings.current.language = super::Language::English;
    settings.apply_stored_appearance(&ctx);
    let builtin = ctx.style().visuals.window_fill;
    settings.open();
    let frame = |settings: &mut Settings, events| {
        ctx.run(
            RawInput {
                screen_rect: Some(Rect::from_min_size(
                    egui::Pos2::ZERO,
                    Vec2::new(1100., 900.),
                )),
                events,
                ..RawInput::default()
            },
            |ctx| {
                settings.sync_os_appearance(ctx);
                settings.show(ctx, true, &[], &[], None, |_, _, _| {});
            },
        )
    };
    let button = |output: &FullOutput, name: &str| {
        let update = output.platform_output.accesskit_update.as_ref()?;
        update.nodes.iter().find_map(|(id, node)| {
            (node.label() == Some(name)).then(|| (*id, node.description().map(str::to_owned)))
        })
    };
    let click = |settings: &mut Settings, output: &FullOutput, label: &str| {
        let (target, _) = button(output, label).unwrap_or_else(|| panic!("missing {label}"));
        frame(
            settings,
            vec![egui::Event::AccessKitActionRequest(
                accesskit::ActionRequest {
                    action: accesskit::Action::Click,
                    target,
                    data: None,
                },
            )],
        )
    };
    let wait_for = |settings: &mut Settings, ready: &dyn Fn(&FullOutput) -> bool| {
        let deadline = Instant::now() + Duration::from_secs(5);
        loop {
            let output = frame(settings, vec![]);
            if ready(&output) {
                break output;
            }
            assert!(
                Instant::now() < deadline,
                "Appearance catalog did not refresh"
            );
            std::thread::sleep(Duration::from_millis(5));
        }
    };

    let page = frame(&mut settings, vec![]);
    assert!(button(&page, "Catalog Night").is_none());
    let index = root.join("fixture-catalog.json");
    let entry = |id: &str, name: &str| {
        let mut draft = theme::templates().studio.data().clone();
        draft["id"] = json!(id);
        draft["name"] = json!(name);
        draft["colors"]["Panel"] = json!("#285067");
        json!({
            "id": id, "name": name, "kind": "dark", "theme": draft,
            "license": "CC-BY-4.0", "source": "https://example.invalid/themes",
            "author": "Example Designer", "attribution": "Synthetic attribution"
        })
    };
    fs::write(
        &index,
        json!({"schema": 1, "themes": [
            entry("catalog-night", "Catalog Night"),
            entry("studio-dark", "Reserved Catalog Name"),
            entry("local-id", "Conflicting Catalog Name"),
        ]})
        .to_string(),
    )
    .unwrap();
    let cancel = Cancellation::default();
    let catalog = Catalog::load(Source::file(&index).unwrap(), &cancel).unwrap();
    let store = CatalogStore::new(root.join("catalog"));
    let keys = catalog
        .packages()
        .iter()
        .map(|package| package.key.clone())
        .collect::<Vec<_>>();
    let installed = store
        .apply(
            store.plan_install(&catalog, &keys).unwrap(),
            "INSTALL",
            &cancel,
            |_| {},
        )
        .unwrap();
    // An in-flight download holds this lock until it publishes or rolls back.
    let writer = fs::OpenOptions::new()
        .read(true)
        .write(true)
        .open(root.join("catalog/.lock"))
        .unwrap();
    writer.try_lock().unwrap();
    assert!(matches!(store.installed(), Err(ndms_catalog::Error::Busy)));
    settings.refresh_catalog_themes(&ctx);
    let page = wait_for(&mut settings, &|out| button(out, "Catalog Night").is_some());
    assert_eq!(ctx.style().visuals.window_fill, builtin);
    assert!(button(&page, "Local Theme").is_some());
    assert!(button(&page, "Conflicting Catalog Name").is_none());
    assert!(button(&page, "Reserved Catalog Name").is_none());
    assert_eq!(
        appearance_node(&page, "Catalog Night").1.has_popup(),
        Some(accesskit::HasPopup::Menu)
    );
    assert_eq!(
        appearance_node(&page, "Local Theme").1.has_popup(),
        Some(accesskit::HasPopup::Menu)
    );
    let description = button(&page, "Catalog Night").unwrap().1.unwrap();
    for field in [
        "Example Designer",
        "CC-BY-4.0",
        "https://example.invalid/themes",
        "Synthetic attribution",
    ] {
        assert!(description.contains(field), "missing attribution {field}");
    }

    let page = click(&mut settings, &page, "Catalog Night");
    let catalog_color = Color32::from_rgb(0x28, 0x50, 0x67);
    assert_eq!(ctx.style().visuals.window_fill, catalog_color);
    click(&mut settings, &page, "Cancel");
    assert_eq!(ctx.style().visuals.window_fill, catalog_color);

    settings.open();
    let page = frame(&mut settings, vec![]);
    let page = click(&mut settings, &page, "Studio Dark");
    assert_eq!(ctx.style().visuals.window_fill, builtin);
    let page = click(&mut settings, &page, "Catalog Night");
    click(&mut settings, &page, "Apply");
    let mut storage = Store::default();
    eframe::set_value(&mut storage, "preferences", &settings.current);
    drop(settings);

    let mut reopened = Settings::with_state_root(Some(&root));
    reopened.current = Preferences::load(Some(&storage));
    reopened.apply_stored_appearance(&ctx);
    wait_for(&mut reopened, &|_| {
        ctx.style().visuals.window_fill == catalog_color
    });
    drop(writer);
    assert!(
        reopened
            .mcp_user_theme_view()
            .themes
            .iter()
            .all(|draft| draft.id() != "catalog-night")
    );

    let receipt = installed
        .iter()
        .find(|item| item.key.id == "catalog-night")
        .unwrap();
    let theme_file = store.data_path(receipt).join("theme.json");
    let valid = fs::read(&theme_file).unwrap();
    let mut tampered: serde_json::Value = serde_json::from_slice(&valid).unwrap();
    tampered["colors"]["Panel"] = json!("#173455");
    fs::write(&theme_file, tampered.to_string()).unwrap();
    reopened.open();
    let page = frame(&mut reopened, vec![]);
    click(&mut reopened, &page, "Reload themes");
    let fallback = wait_for(&mut reopened, &|_| {
        ctx.style().visuals.window_fill == builtin
    });
    assert!(button(&fallback, "Catalog Night").is_none());

    fs::write(&theme_file, &valid).unwrap();
    let page = click(&mut reopened, &fallback, "Reload themes");
    assert_ne!(
        ctx.style().visuals.window_fill,
        Color32::from_rgb(0x17, 0x34, 0x55)
    );
    assert!(button(&page, "Local Theme").is_some());
    let page = wait_for(&mut reopened, &|_| {
        ctx.style().visuals.window_fill == catalog_color
    });
    assert_eq!(fs::read_dir(&themes).unwrap().count(), 1);
    frame(&mut reopened, vec![focus(&page, "Catalog Night")]);
    frame(
        &mut reopened,
        vec![key(egui::Key::F10, egui::Modifiers::SHIFT)],
    );
    let menu = frame(&mut reopened, vec![]);
    assert!(button(&menu, "Submit theme…").is_none());
    let page = click(&mut reopened, &menu, "Duplicate");
    let copy = themes.join("catalog-night-copy.json");
    assert_eq!(fs::read(&theme_file).unwrap(), valid);
    let data: serde_json::Value = serde_json::from_slice(&fs::read(&copy).unwrap()).unwrap();
    assert_eq!(data["colors"]["Panel"], "#285067");
    assert_eq!(
        reopened.preview().user_dark_theme.as_deref(),
        Some("catalog-night-copy")
    );
    // The new card moves the others, so the click waits for the next frame.
    drop(page);
    let page = frame(&mut reopened, vec![]);
    let page = click(&mut reopened, &page, "Catalog Night");
    assert_eq!(
        reopened.current.user_dark_theme.as_deref(),
        Some("catalog:catalog-night")
    );
    click(&mut reopened, &page, "Cancel");
    reopened.open();
    store
        .apply(
            store
                .plan_remove(std::slice::from_ref(&receipt.key))
                .unwrap(),
            "REMOVE",
            &cancel,
            |_| {},
        )
        .unwrap();
    reopened.refresh_catalog_themes(&ctx);
    let page = wait_for(&mut reopened, &|_| {
        ctx.style().visuals.window_fill == builtin
    });
    assert!(button(&page, "Catalog Night").is_none());
    click(&mut reopened, &page, "Cancel");
    assert_eq!(ctx.style().visuals.window_fill, builtin);
    assert_eq!(fs::read(&local_file).unwrap(), local_content);
    assert_eq!(fs::read_dir(themes).unwrap().count(), 2);
    assert!(copy.is_file());
}
