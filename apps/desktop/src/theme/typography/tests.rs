// SPDX-License-Identifier: AGPL-3.0-only

use eframe::egui::{Color32, FontId, RawInput, TextStyle, ViewportId};
use ndms_mcp::{AppearanceLook, theme_template};
use serde_json::json;

use super::*;
use crate::theme;

pub(super) type Lookup = fn(&str) -> Option<Arc<FontData>>;

fn mock_fonts(ctx: &egui::Context) {
    let lookup: Lookup = |name| {
        assert!(
            !name.contains('/'),
            "font paths must not reach the resolver"
        );
        let key = match name {
            "Example Words" => "Hack",
            "Example Values" => "Ubuntu-Light",
            _ => return None,
        };
        Some(FontDefinitions::default().font_data[key].clone())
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
fn classic_changes_readouts_in_every_viewport_and_keeps_words_and_code() {
    let ctx = egui::Context::default();
    theme::install_offscreen(&ctx, false);
    let root = ViewportId::ROOT;
    let editor = ViewportId::from_hash_of("detached-editor");
    let [words, heading, value, code] = widths(&ctx, root);
    assert_eq!(words, value);
    assert_eq!(words, heading);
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
    let builtin @ [words, _, _, code] = widths(&ctx, root);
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
    assert!(!theme::SkinPreview::applicable(
        AppearanceLook::Classic,
        &values_only
    ));
    let path = skin(json!({"values": "C:\\untrusted.ttf"}));
    assert!(!theme::SkinPreview::applicable(AppearanceLook::New, &path));
    let active =
        theme::SkinPreview::wear_user(&ctx, AppearanceLook::Classic, &values_only, true).unwrap();
    assert_eq!(widths(&ctx, root), [words, words, words, code]);
    drop(active);
    assert_eq!(widths(&ctx, root), [words, words, code, code]);
}
