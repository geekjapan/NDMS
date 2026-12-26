// SPDX-License-Identifier: AGPL-3.0-only

use super::*;
use eframe::egui::{self, RawInput};

const UI_TEXT: &str = "検索、日本語。かなカナ";

fn push_u32(bytes: &mut Vec<u8>, value: u32) {
    bytes.extend(value.to_be_bytes());
}

fn table_records(font: &[u8]) -> std::ops::Range<usize> {
    let count = u16::from_be_bytes(font[4..6].try_into().unwrap());
    12..(12 + usize::from(count) * 16)
}

fn japanese_collection() -> Vec<u8> {
    let defaults = FontDefinitions::default();
    let latin = defaults.font_data["Ubuntu-Light"].as_ref().as_ref();
    let mut japanese = latin.to_vec();
    let cmap = table_records(latin)
        .step_by(16)
        .find(|&record| &latin[record..record + 4] == b"cmap")
        .unwrap();
    let mut chars: Vec<_> = SAMPLE.chars().chain(UI_TEXT.chars()).chain(['i']).collect();
    chars.sort_unstable();
    chars.dedup();

    // Use the bundled outlines with a synthetic format 12 Unicode mapping.
    let cmap_offset = japanese.len() as u32;
    let subtable_length = 16 + 12 * chars.len() as u32;
    japanese.extend([0, 0, 0, 1, 0, 3, 0, 10, 0, 0, 0, 12, 0, 12, 0, 0]);
    push_u32(&mut japanese, subtable_length);
    push_u32(&mut japanese, 0);
    push_u32(&mut japanese, chars.len() as u32);
    for (index, character) in chars.into_iter().enumerate() {
        push_u32(&mut japanese, character.into());
        push_u32(&mut japanese, character.into());
        push_u32(&mut japanese, 36 + index as u32);
    }
    japanese[cmap + 8..cmap + 12].copy_from_slice(&cmap_offset.to_be_bytes());
    japanese[cmap + 12..cmap + 16].copy_from_slice(&(12 + subtable_length).to_be_bytes());

    let first_face = 20;
    let second_face = first_face + latin.len() as u32;
    let mut collection = b"ttcf\0\x01\0\0\0\0\0\x02".to_vec();
    push_u32(&mut collection, first_face);
    push_u32(&mut collection, second_face);
    let mut latin = latin.to_vec();
    for (font, base) in [(&mut latin, first_face), (&mut japanese, second_face)] {
        for record in table_records(font).step_by(16) {
            let offset = u32::from_be_bytes(font[record + 8..record + 12].try_into().unwrap());
            font[record + 8..record + 12].copy_from_slice(&(offset + base).to_be_bytes());
        }
        collection.extend_from_slice(font);
    }
    collection
}

fn check_rendering(definitions: FontDefinitions, expected_japanese: bool) -> [f32; 3] {
    let context = egui::Context::default();
    context.set_fonts(definitions);
    let mut latin_width = [0.0; 3];
    let _ = context.run(RawInput::default(), |context| {
        context.fonts_mut(|fonts| {
            for (index, font) in [
                super::super::readable(16.0),
                super::super::display(16.0),
                super::super::numeric(16.0),
            ]
            .into_iter()
            .enumerate()
            {
                latin_width[index] = fonts.glyph_width(&font, 'i');
                assert_eq!(fonts.has_glyphs(&font, UI_TEXT), expected_japanese);
                if expected_japanese {
                    let galley = fonts.layout_no_wrap(UI_TEXT.into(), font, Color32::WHITE);
                    assert_eq!(galley.rows[0].glyphs.len(), UI_TEXT.chars().count());
                    for glyph in &galley.rows[0].glyphs {
                        assert_ne!(glyph.uv_rect.min, glyph.uv_rect.max);
                    }
                }
            }
        });
    });
    latin_width
}

#[test]
fn installed_collection_falls_back_to_japanese_in_all_theme_families() {
    let root = tempfile::tempdir().unwrap();
    let nested = root.path().join("opentype/noto");
    fs::create_dir_all(&nested).unwrap();
    let missing = nested.join("NotoSansJP-Missing.ttf");
    let malformed = nested.join("NotoSansJP-Regular.ttf");
    fs::write(&malformed, b"OTTO\0\0\0\0\0\0\0\0").unwrap();
    let truncated = nested.join("NotoSansJP-Bold.ttc");
    fs::write(&truncated, b"ttcf\0\x01\0\0\0\0\0\x02").unwrap();
    let collection = nested.join("NotoSansCJK-Regular.ttc");
    fs::write(&collection, japanese_collection()).unwrap();

    let mut definitions = super::super::builtin_fonts();
    let latin_width = check_rendering(definitions.clone(), false);
    assert!(select([missing.clone(), malformed, truncated]).is_none());
    let paths = std::iter::once(missing).chain(linux_candidates([root.path().to_owned()]));
    let data = select(paths).unwrap();
    add_fallback(&mut definitions, data);
    assert_eq!(check_rendering(definitions, true), latin_width);
}
