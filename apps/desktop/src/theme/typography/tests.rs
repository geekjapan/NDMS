// SPDX-License-Identifier: AGPL-3.0-only

use eframe::egui::{Color32, FontId, RawInput, TextStyle, ViewportId};
use ndms_mcp::{AppearanceLook, theme_template};
use serde_json::json;

use super::*;
use crate::theme;

pub(super) type Lookup = fn(&str) -> Option<Arc<FontData>>;

pub(crate) fn mock_fonts(ctx: &egui::Context) {
    let lookup: Lookup = |name| {
        assert!(
            !name.contains('/'),
            "font paths must not reach the resolver"
        );
        let bytes: &'static [u8] = match name {
            "Example Words" => include_bytes!("../../../fonts/GeistMono-Regular.ttf"),
            "Example Values" => include_bytes!("../../../fonts/Geist-Regular.ttf"),
            _ => return None,
        };
        Some(geist(bytes))
    };
    ctx.data_mut(|data| data.insert_temp(Id::NULL, lookup));
}

fn widths(ctx: &egui::Context, viewport_id: ViewportId) -> [f32; 4] {
    let mut widths = [0.0; 4];
    let mut input = RawInput {
        viewport_id,
        ..Default::default()
    };
    if viewport_id != ViewportId::ROOT {
        input.viewports.entry(viewport_id).or_default().parent = Some(ViewportId::ROOT);
    }
    let _ = ctx.run(input, |ctx| {
        let code = ctx.style().text_styles[&TextStyle::Monospace]
            .family
            .clone();
        for (width, font) in widths.iter_mut().zip([
            theme::readable(12.0),
            theme::display(12.0),
            theme::numeric(12.0),
            FontId::new(12.0, code),
        ]) {
            *width = ctx.fonts_mut(|fonts| {
                fonts
                    .layout_no_wrap("12.30 dB".into(), font, Color32::WHITE)
                    .size()
                    .x
            });
        }
    });
    widths
}

fn skin(font: serde_json::Value) -> ThemeDraft {
    let mut data = theme::templates().studio.data().clone();
    data["id"] = json!("test-font-roles");
    data["formatVersion"] = if font["values"].is_null() {
        json!(2)
    } else {
        json!(3)
    };
    data["font"] = font;
    theme_template(data).unwrap()
}

#[test]
fn f1908_stock_faces_are_bundled_without_any_installed_font_lookup() {
    let ctx = egui::Context::default();
    let lookup: Lookup = |_| panic!("stock appearance must not probe for installed fonts");
    ctx.data_mut(|data| data.insert_temp(Id::NULL, lookup));
    for classic in [false, true] {
        let fonts = definitions(&ctx, &Typography::stock(classic));
        let face = |family| fonts.font_data[&fonts.families[&family][0]].font.as_ref();
        let geist = include_bytes!("../../../fonts/Geist-Regular.ttf").as_slice();
        let mono = include_bytes!("../../../fonts/GeistMono-Regular.ttf").as_slice();
        assert!(face(FontFamily::Proportional) == geist);
        assert!(
            face(theme::display_family())
                == include_bytes!("../../../fonts/Geist-Medium.ttf").as_slice()
        );
        assert!(face(FontFamily::Monospace) == if classic { mono } else { geist });
        assert!(face(code_family()) == mono);
    }
}

#[test]
fn classic_changes_readouts_in_every_viewport_and_keeps_words_and_code() {
    let ctx = egui::Context::default();
    theme::install_offscreen(&ctx, false);
    let root = ViewportId::ROOT;
    let editor = ViewportId::from_hash_of("detached-editor");
    let [words, heading, value, code] = widths(&ctx, root);
    assert_eq!(words, value);
    assert_ne!(words, heading);
    assert_ne!(words, code);
    theme::apply(&ctx, true);
    assert_eq!(widths(&ctx, editor), [words, heading, code, code]);
    assert_eq!(widths(&ctx, root), [words, heading, code, code]);
    theme::apply(&ctx, false);
    assert_eq!(widths(&ctx, root), [words, heading, value, code]);
}

#[test]
fn skin_fonts_apply_to_labels_headings_and_values_and_revert_live() {
    let ctx = egui::Context::default();
    mock_fonts(&ctx);
    theme::install_offscreen(&ctx, false);
    let root = ViewportId::ROOT;
    let builtin @ [words, heading, _, code] = widths(&ctx, root);
    let custom = skin(json!({"family":"Example Words", "values":"Example Values"}));
    let preview = theme::SkinPreview::apply(&ctx, AppearanceLook::New, &custom, true).unwrap();
    assert_eq!(widths(&ctx, root), [code, code, words, code]);
    drop(preview);
    assert_eq!(widths(&ctx, root), builtin);

    let words_only = skin(json!({"family":"Example Words"}));
    let active =
        theme::SkinPreview::wear_user(&ctx, AppearanceLook::New, &words_only, true).unwrap();
    assert_eq!(widths(&ctx, root), [code, code, code, code]);
    drop(active);
    let active =
        theme::SkinPreview::wear_user(&ctx, AppearanceLook::New, &words_only, true).unwrap();
    assert_eq!(widths(&ctx, root), [code, code, code, code]);
    drop(active);
    assert_eq!(widths(&ctx, root), builtin);

    theme::apply(&ctx, true);
    let values_only = skin(json!({"family":"/untrusted/path.ttf", "values":"Example Values"}));
    assert!(!theme::SkinPreview::applicable(&values_only));
    let path = skin(json!({"values": "C:\\untrusted.ttf"}));
    assert!(!theme::SkinPreview::applicable(&path));
    let active =
        theme::SkinPreview::wear_user(&ctx, AppearanceLook::Classic, &values_only, true).unwrap();
    assert_eq!(widths(&ctx, root), [words, heading, words, code]);
    drop(active);
    assert_eq!(widths(&ctx, root), [words, heading, code, code]);
}

#[test]
fn f1916_number_fields_wear_the_values_typeface() {
    let ctx = egui::Context::default();
    theme::install_offscreen(&ctx, false);
    for size in [13.0, 9.0] {
        let output = ctx.run(RawInput::default(), |ctx| {
            egui::CentralPanel::default().show(ctx, |ui| {
                if size != 13.0 {
                    theme::number_fields(ui.style_mut(), size);
                }
                ui.add(egui::DragValue::new(&mut 12.5));
            });
        });
        let fonts = output.shapes.iter().filter_map(|shape| match &shape.shape {
            egui::Shape::Text(text) if text.galley.text() == "12.5" => {
                Some(text.galley.job.sections[0].format.font_id.clone())
            }
            _ => None,
        });
        assert_eq!(fonts.collect::<Vec<_>>(), [theme::numeric(size)]);
    }
}

#[test]
fn f1916_font_swaps_preserve_the_shared_atlas_between_root_and_detached_frames() {
    use eframe::egui::{Align2, ColorImage, FullOutput, ImageData, Pos2, Shape, TextureId};
    use ndms_mcp::AppearanceAction;

    fn apply_atlas(atlas: &mut Option<ColorImage>, output: &FullOutput) {
        for (_, delta) in output
            .textures_delta
            .set
            .iter()
            .filter(|(id, _)| *id == TextureId::default())
        {
            let ImageData::Color(image) = &delta.image;
            if let Some([x, y]) = delta.pos {
                let atlas = atlas.as_mut().unwrap();
                for row in 0..image.size[1] {
                    let start = x + (y + row) * atlas.size[0];
                    let source = row * image.size[0];
                    atlas.pixels[start..start + image.size[0]]
                        .copy_from_slice(&image.pixels[source..source + image.size[0]]);
                }
            } else {
                *atlas = Some((**image).clone());
            }
        }
    }

    fn check_glyphs(output: &FullOutput, backend: &ColorImage, expected: &ColorImage) {
        for shape in &output.shapes {
            let Shape::Text(text) = &shape.shape else {
                continue;
            };
            for glyph in text.galley.rows.iter().flat_map(|row| &row.glyphs) {
                let [x, y] = glyph.uv_rect.min.map(usize::from);
                let [right, bottom] = glyph.uv_rect.max.map(usize::from);
                for row in y..bottom {
                    let actual = row * backend.size[0];
                    let wanted = row * expected.size[0];
                    assert!(
                        backend.pixels[actual + x..actual + right]
                            == expected.pixels[wanted + x..wanted + right],
                        "atlas pixels for glyph {:?}",
                        glyph.chr,
                    );
                }
            }
        }
    }

    fn painted_widths(output: &FullOutput) -> Vec<f32> {
        output
            .shapes
            .iter()
            .filter_map(|shape| match &shape.shape {
                Shape::Text(text) if text.galley.text() == "12.30 dB" => Some(text.galley.size().x),
                _ => None,
            })
            .collect()
    }

    let ctx = egui::Context::default();
    mock_fonts(&ctx);
    theme::install_offscreen(&ctx, false);

    let root = ViewportId::ROOT;
    let child = ViewportId::from_hash_of("detached-editor");
    let fixtures = tempfile::tempdir().unwrap();
    let path = fixtures.path().canonicalize().unwrap();
    let themes = path.join("Themes");
    std::fs::create_dir(&themes).unwrap();
    let file_theme = |id: &str, font| {
        let mut file = skin(font).data().clone();
        file["id"] = json!(id);
        let file = file.to_string();
        std::fs::write(themes.join(format!("{id}.json")), &file).unwrap();
        ThemeDraft::parse(&file).unwrap()
    };
    let active = file_theme(
        "synthetic-fonts",
        json!({"family":"Example Words", "values":"Example Values"}),
    );
    let reversed = file_theme(
        "synthetic-fonts-reversed",
        json!({"family":"Example Values", "values":"Example Words"}),
    );
    let mut settings = crate::settings::Settings::with_state_root(Some(&path));
    settings.apply_stored_appearance(&ctx);
    let paint = |ctx: &egui::Context| {
        let painter = ctx.debug_painter();
        for (y, font) in [(30., theme::readable(12.0)), (60., theme::numeric(12.0))] {
            painter.text(
                Pos2::new(30., y),
                Align2::LEFT_TOP,
                "12.30 dB",
                font,
                Color32::WHITE,
            );
        }
    };
    let reference = egui::Context::default();
    theme::install_offscreen(&reference, false);
    let [words, _, values, mono] = widths(&reference, root);

    let mut backend_atlas = None;
    let mut frame = |selection: Option<AppearanceAction>, relayout| {
        let mut pending = selection;
        let mut detached = Vec::new();
        let mut input = RawInput::default();
        input.viewports.entry(child).or_default().parent = Some(root);
        let root_output = ctx.run(input.clone(), |ctx| {
            let mut child_input = input.clone();
            child_input.viewport_id = child;
            let child_output = ctx.run(child_input, paint);
            detached = painted_widths(&child_output);
            apply_atlas(&mut backend_atlas, &child_output);
            check_glyphs(
                &child_output,
                backend_atlas.as_ref().unwrap(),
                &ctx.fonts(|fonts| fonts.image()),
            );

            paint(ctx);
            if let Some(selection) = pending.take() {
                ctx.debug_painter().text(
                    Pos2::new(30., 90.),
                    Align2::LEFT_TOP,
                    "Settings glyphs in the switching pass",
                    theme::readable(18.0),
                    Color32::WHITE,
                );
                assert!(settings.apply_mcp_appearance(ctx, &selection));
                if relayout {
                    ctx.request_discard("settings layout changed");
                }
            }
        });
        apply_atlas(&mut backend_atlas, &root_output);
        assert!(
            backend_atlas.as_ref() == Some(&ctx.fonts(|fonts| fonts.image())),
            "atlas used to paint root window"
        );
        let root = painted_widths(&root_output);
        assert_eq!(root, detached, "root and detached text in the same frame");
        root
    };
    let stock = frame(None, false);
    assert_eq!(stock, [words, values]);
    let mut previous = stock;
    for (index, (selection, expected)) in [
        (
            AppearanceAction::ApplyUserTheme(active.clone()),
            [mono, words],
        ),
        (AppearanceAction::ApplyUserTheme(reversed), [words, mono]),
        (
            AppearanceAction::ApplyTheme(AppearanceLook::New),
            [words, values],
        ),
        (AppearanceAction::ApplyUserTheme(active), [mono, words]),
        (
            AppearanceAction::ApplyTheme(AppearanceLook::New),
            [words, values],
        ),
    ]
    .into_iter()
    .enumerate()
    {
        assert_eq!(frame(Some(selection), index == 1), previous);
        previous = frame(None, false);
        assert_eq!(previous, expected);
    }
}

#[cfg(target_os = "linux")]
#[test]
#[ignore = "requires system DejaVu Serif and DejaVu Sans Mono"]
fn f1916_installed_fonts_match_across_viewports_and_revert() {
    let ctx = egui::Context::default();
    use_installed_fonts(&ctx);
    theme::install_offscreen(&ctx, false);
    let root = ViewportId::ROOT;
    let detached = ViewportId::from_hash_of("device");
    let builtin = widths(&ctx, root);
    let custom = skin(json!({"family":"DejaVu Serif", "values":"DejaVu Sans Mono"}));
    let preview = theme::SkinPreview::apply(&ctx, AppearanceLook::New, &custom, true).unwrap();
    let active = widths(&ctx, root);
    assert_eq!(widths(&ctx, detached), active);
    for i in 0..3 {
        assert_ne!(active[i], builtin[i]);
    }
    assert_eq!(active[3], builtin[3]);
    drop(preview);
    assert_eq!(widths(&ctx, root), builtin);
    assert_eq!(widths(&ctx, detached), builtin);
}
