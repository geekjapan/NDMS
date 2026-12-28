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
                settings.show(ctx, true, &[], |_, _, _| {});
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
