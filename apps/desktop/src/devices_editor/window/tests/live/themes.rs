// SPDX-License-Identifier: AGPL-3.0-only

use std::collections::BTreeSet;

use eframe::egui::{
    Color32,
    epaint::{ColorMode as StrokeColor, PathStroke},
};

use super::*;
use crate::theme::{self, Appearance, ColorMode, Palette, SkinPreview};

/// Every colour of a picture, with the letters and the corners of its meshes.
fn colors(shape: &Shape, found: &mut BTreeSet<[u8; 4]>) {
    let path = |fill, stroke: &PathStroke| match stroke.color {
        StrokeColor::Solid(line) => vec![fill, line],
        StrokeColor::UV(_) => vec![fill],
    };
    let painted = match shape {
        Shape::Noop | Shape::Callback(_) => vec![],
        Shape::Vec(shapes) => {
            shapes.iter().for_each(|shape| colors(shape, found));
            vec![]
        }
        Shape::Circle(circle) => vec![circle.fill, circle.stroke.color],
        Shape::Ellipse(ellipse) => vec![ellipse.fill, ellipse.stroke.color],
        Shape::LineSegment { stroke, .. } => vec![stroke.color],
        Shape::Rect(rect) => vec![rect.fill, rect.stroke.color],
        Shape::Path(shape) => path(shape.fill, &shape.stroke),
        Shape::QuadraticBezier(curve) => path(curve.fill, &curve.stroke),
        Shape::CubicBezier(curve) => path(curve.fill, &curve.stroke),
        Shape::Mesh(mesh) => mesh.vertices.iter().map(|vertex| vertex.color).collect(),
        Shape::Text(text) => {
            let sections = text.galley.job.sections.iter();
            sections
                .flat_map(|section| {
                    let own = section.format.color;
                    let worn = if own == Color32::PLACEHOLDER {
                        text.fallback_color
                    } else {
                        own
                    };
                    let letters = text.override_text_color.unwrap_or(worn);
                    [letters, section.format.background]
                })
                .collect()
        }
    };
    found.extend(painted.iter().map(Color32::to_array));
}

/// What a card paints under Studio Dark, Studio Light and a skin whose tokens are all its own,
/// and the opaque colours in it that are not tokens of that theme.
fn worn(theme: usize, bench: &mut Bench) -> (BTreeSet<[u8; 4]>, Vec<[u8; 4]>) {
    let mut appearance = Appearance {
        color_mode: ColorMode::Dark,
        dark: Some(Palette::StudioDark),
        ..Default::default()
    };
    if theme == 1 {
        appearance.color_mode = ColorMode::Light;
        appearance.light = Palette::StudioLight;
    }
    theme::apply_appearance(&bench.ctx, false, appearance);
    let mut draft = theme::templates().studio.data().clone();
    let mut names = Vec::new();
    for (index, (name, color)) in draft["colors"]
        .as_object_mut()
        .unwrap()
        .iter_mut()
        .enumerate()
    {
        *color = json!(format!("#{:06X}", 0x30_4050 + index * 0x01_0203));
        names.push(&*name.clone().leak());
    }
    draft["id"] = "every-token".into();
    let skin = (theme == 2).then(|| {
        let file = ndms_mcp::theme_template(draft).unwrap();
        SkinPreview::wear_user(&bench.ctx, ndms_mcp::AppearanceLook::New, &file, true).unwrap()
    });
    let tokens: BTreeSet<_> = names
        .into_iter()
        .map(|name| theme::role(name).to_array())
        .collect();
    let mut found = BTreeSet::new();
    for shape in bench.shapes() {
        colors(&shape.shape, &mut found);
    }
    drop(skin);
    // Alpha 1 is what stays of a gradient at its end, whatever its colour.
    found.retain(|color| color[3] > 1);
    let opaque = found.iter().filter(|color| color[3] == 255);
    let foreign = opaque.filter(|color| !tokens.contains(*color)).copied();
    let foreign = foreign.collect();
    (found, foreign)
}

#[test]
fn f1898_every_device_card_paints_the_colours_of_the_worn_theme() {
    // The display of Color mixes its own shades from the accent (NotaPalette.cs:472-499).
    const COLOR: i32 = 27;
    let _clock = ndms_effects::HeldMeterClock::hold();
    let effects = (0..31).filter(|&kind| has_panel(kind));
    let effects = effects.map(|kind| ("effect", kind));
    let instruments = [1, 2, 5, 6, 8, 9, 10, 11, 13, 14, 15, 16, 17, 18];
    let mut wrong = Vec::new();
    for (stage, kind) in effects.chain(instruments.map(|kind| ("instrument", kind))) {
        let mut bench = if stage == "instrument" {
            instrument_window(kind, false, Some(48))
        } else {
            let song = effect_rack(kind, &[], [0.0; 2]);
            let mut bench = Bench::open(song, DeviceKind::Audio, FIRST);
            bench.play(if kind == 3 { 24_000 } else { 9_600 });
            bench
        };
        let looks = [0, 1, 2].map(|theme| worn(theme, &mut bench));
        if (stage, kind) != ("effect", COLOR) {
            for (theme, (_, foreign)) in ["dark", "light", "skin"].iter().zip(&looks) {
                if !foreign.is_empty() {
                    wrong.push(format!("{stage} {kind} {theme}: not a token {foreign:?}"));
                }
            }
        }
        let [(dark, _), (light, _), (skin, _)] = &looks;
        assert!(dark.len() > 5, "{stage} {kind} paints nothing");
        let both = dark.intersection(light);
        for color in both.filter(|color| skin.contains(*color)) {
            wrong.push(format!("{stage} {kind}: {color:?} stays"));
        }
    }
    assert_eq!(wrong, Vec::<String>::new());
}
