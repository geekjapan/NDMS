// SPDX-License-Identifier: AGPL-3.0-only

use eframe::egui::{Color32, Context};

use super::*;
use crate::theme::{
    Accent, Appearance, ColorMode, SkinPreview, apply_appearance, ink_on, templates,
};

fn hex(value: u32) -> Color32 {
    let [_, r, g, b] = value.to_be_bytes();
    Color32::from_rgb(r, g, b)
}

fn wear(ctx: &Context, classic: bool, palette: Palette, accent: Accent) {
    let mode = if palette.is_light() {
        ColorMode::Light
    } else {
        ColorMode::Dark
    };
    let mut appearance = Appearance {
        color_mode: mode,
        accent,
        ..Default::default()
    };
    if palette.is_light() {
        appearance.light = palette;
    } else {
        appearance.dark = Some(palette);
    }
    apply_appearance(ctx, classic, appearance);
}

#[test]
fn f1916_every_token_of_every_palette_and_skin_reaches_the_painter() {
    let ctx = Context::default();
    let names = || studio_dark()["colors"].as_object().unwrap().keys();
    assert_eq!(names().count(), 122);
    for palette in Palette::DARK.into_iter().chain(Palette::LIGHT) {
        for classic in [false, true] {
            wear(&ctx, classic, palette, Accent::Orange);
            let colors = &palette.data(classic)["colors"];
            for name in names() {
                assert_eq!(
                    Some(role(name)),
                    preview::file_color(colors, name),
                    "{name}"
                );
            }
        }
    }

    // A skin whose tokens are all its own.
    wear(&ctx, false, Palette::StudioDark, Accent::Orange);
    let mut draft = templates().studio.data().clone();
    for (index, name) in names().enumerate() {
        draft["colors"][name] =
            serde_json::json!(format!("#{:06X}", 0x30_4050 + index * 0x01_0203));
    }
    draft["id"] = "every-token".into();
    let file = ndms_mcp::theme_template(draft).unwrap();
    let skin = SkinPreview::wear_user(&ctx, ndms_mcp::AppearanceLook::New, &file, true).unwrap();
    for name in names() {
        let own = preview::file_color(&file.data()["colors"], name);
        assert_eq!(Some(role(name)), own, "{name}");
    }
    drop(skin);
    assert_eq!(role("Record"), hex(0xF06A6E));
}

#[test]
fn f1916_a_look_without_a_palette_keeps_its_own_text_and_line_colours() {
    let ctx = Context::default();
    let appearance = Appearance {
        dark: None,
        ..Default::default()
    };
    apply_appearance(&ctx, false, appearance);
    assert_eq!(role("TextSecondary"), color(crate::theme::MUTED));
    assert_eq!(role("GraphBorder"), color(crate::theme::LINE));
    assert_eq!(role("Record"), hex(0xF06A6E));
}

#[test]
fn f1898_a_device_hue_follows_the_kind_of_the_theme() {
    let ctx = Context::default();
    // NotaPalette.cs:200-245: a derived counterpart, a pinned one, a token and an old Ember role.
    for (palette, expected) in [
        (
            Palette::StudioDark,
            [0xD06FB0, 0x8FC7E8, 0xCDEEF8, 0x5FB3A8, 0xFF9F1C],
        ),
        (
            Palette::EmberGraphite,
            [0xD06FB0, 0x8FC7E8, 0xCDEEF8, 0x5B9E9C, 0xD8A03D],
        ),
        (
            Palette::StudioLight,
            [0x9D2B77, 0x166593, 0x0E5470, 0x3A8A7F, 0xEF8A0C],
        ),
    ] {
        wear(&ctx, false, palette, Accent::Orange);
        let inks = [0xD06FB0, 0x8FC7E8, 0xCDEEF8, 0x5FB3A8, 0xD8A03D].map(ink);
        assert_eq!(inks, expected.map(hex), "{palette:?}");
    }
    assert_eq!(ink_on(hex(0xFF9F1C)), hex(0x17181A));
    assert_eq!(ink_on(hex(0x3F78B8)), hex(0xFFFFFF));
}

#[test]
fn f1898_a_chosen_accent_moves_every_shade_of_the_accent() {
    let ctx = Context::default();
    wear(&ctx, false, Palette::StudioDark, Accent::Sky);
    assert_eq!(role("Accent"), hex(0x40C9F6));
    // Accent.cs:151-164 for that accent over Studio Dark.
    for (name, shade) in [
        ("AccentBright", 0x7AD2FD),
        ("AccentHover", 0x7AD2FD),
        ("AccentPale", 0xB0E0FD),
        ("AccentDim", 0x239BBB),
        ("AccentEdge", 0x3E99BC),
        ("AccentSubtle", 0x34454D),
        ("BorderBrass", 0x3E99BC),
        ("Record", 0xF06A6E),
    ] {
        assert_eq!(role(name), hex(shade), "{name}");
    }
}

/// `role` takes any text, so a typing mistake would only show when the line paints.
#[test]
fn every_role_in_the_source_names_a_theme_token() {
    fn check(folder: &std::path::Path, unknown: &mut Vec<String>) {
        for entry in std::fs::read_dir(folder).unwrap() {
            let path = entry.unwrap().path();
            if path.is_dir() {
                check(&path, unknown);
            } else if path.extension().is_some_and(|kind| kind == "rs") {
                let source = std::fs::read_to_string(&path).unwrap();
                for call in ["role(\"", "role_color(\""] {
                    for (at, _) in source.match_indices(call) {
                        // Another function whose name ends in "role".
                        if source[..at].ends_with(['_', '.']) {
                            continue;
                        }
                        let name = source[at + call.len()..].split('"').next().unwrap();
                        if studio_dark()["colors"].get(name).is_none() {
                            unknown.push(format!("{}: {name}", path.display()));
                        }
                    }
                }
            }
        }
    }
    let mut unknown = Vec::new();
    let source = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("src");
    check(&source, &mut unknown);
    unknown.retain(|line| !line.contains("tokens/tests.rs"));
    assert_eq!(unknown, Vec::<String>::new());
}
