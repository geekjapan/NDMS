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
fn f1916_appearance_discovers_user_themes_and_previews_with_cancel_and_persistence() {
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
    click(&mut settings, &page, "Cancel");
    assert_eq!(ctx.style().visuals.window_fill, builtin);
    assert!(!settings.is_open());

    let mut storage = Store::default();
    eframe::set_value(&mut storage, "preferences", &settings.current);
    let mut settings = Settings::with_state_root(Some(&root));
    settings.current = Preferences::load(Some(&storage));
    settings.apply_stored_appearance(&ctx);
    assert_eq!(ctx.style().visuals.window_fill, builtin);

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
fn f1916_theme_discovery_refuses_links_and_bounds_files_and_directory_entries() {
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

    for index in 0..129 {
        fs::File::create(themes.join(index.to_string())).unwrap();
    }
    let result = UserThemes::scan(&themes);
    assert!(result.choices.is_empty());
    assert!(result.problems[0].1.contains("exceeds"));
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
