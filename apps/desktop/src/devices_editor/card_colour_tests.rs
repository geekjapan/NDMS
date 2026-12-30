// SPDX-License-Identifier: AGPL-3.0-only

//! Nota paints every brush from the slots of the worn theme (NotaPalette.cs:351), so no card
//! keeps a colour when the theme changes.

use std::collections::{BTreeMap, BTreeSet};

use eframe::egui::{self, Color32, Context, Event, FullOutput, Pos2, Rect, Shape, accesskit};
use ndms_project::ProjectDocument;
use ndms_session::TrackKind;

use super::*;
use crate::theme::{self, Appearance, Palette, SkinPreview, apply_appearance};

/// The one colour of the skin in which every token is the same.
const ONE: Color32 = Color32::from_rgb(0x4A, 0x8C, 0x6E);

fn one_colour_skin() -> ndms_mcp::ThemeDraft {
    let mut draft = theme::templates().studio.data().clone();
    draft["id"] = "one-colour".into();
    for value in draft["colors"].as_object_mut().unwrap().values_mut() {
        let hex = value.as_str().unwrap();
        // Translucent tokens keep their alpha.
        let alpha = &hex[1..hex.len() - 6];
        *value = format!("#{alpha}4A8C6E").into();
    }
    ndms_mcp::theme_template(draft).unwrap()
}

pub(crate) fn paint(shape: &Shape, out: &mut Vec<Color32>) {
    match shape {
        Shape::Vec(shapes) => shapes.iter().for_each(|shape| paint(shape, out)),
        Shape::LineSegment { stroke, .. } => out.push(stroke.color),
        Shape::Rect(rect) => {
            // A texture keeps its own pixels, and white leaves them as they are.
            if rect.brush.is_none() {
                out.push(rect.fill);
            }
            if rect.stroke.width > 0.0 {
                out.push(rect.stroke.color);
            }
        }
        Shape::Circle(circle) => {
            out.push(circle.fill);
            if circle.stroke.width > 0.0 {
                out.push(circle.stroke.color);
            }
        }
        Shape::Ellipse(ellipse) => {
            out.push(ellipse.fill);
            if ellipse.stroke.width > 0.0 {
                out.push(ellipse.stroke.color);
            }
        }
        Shape::Path(path) => {
            out.push(path.fill);
            if path.stroke.width > 0.0
                && let egui::epaint::ColorMode::Solid(ink) = path.stroke.color
            {
                out.push(ink);
            }
        }
        Shape::QuadraticBezier(curve) => {
            out.push(curve.fill);
        }
        Shape::CubicBezier(curve) => {
            out.push(curve.fill);
        }
        Shape::Mesh(mesh) if mesh.texture_id == egui::TextureId::default() => {
            out.extend(mesh.vertices.iter().map(|vertex| vertex.color));
        }
        Shape::Text(text) if !text.galley.text().trim().is_empty() => {
            for section in &text.galley.job.sections {
                let ink = text.override_text_color.unwrap_or(section.format.color);
                out.push(if ink == Color32::PLACEHOLDER {
                    text.fallback_color
                } else {
                    ink
                });
                out.push(section.format.background);
            }
        }
        _ => {}
    }
}

fn near(a: Color32, b: Color32) -> bool {
    a.to_array()
        .into_iter()
        .zip(b.to_array())
        .all(|(a, b)| a.abs_diff(b) <= 2)
}

/// Every card with its slug, open on a track of the kind that takes it.
fn cards() -> Vec<(DeviceKind, i32, &'static str)> {
    [DeviceKind::Audio, DeviceKind::Midi, DeviceKind::Instrument]
        .into_iter()
        .flat_map(|stage| {
            available_devices(stage)
                .into_iter()
                .filter(|(_, slug)| !slug.starts_with("custom-"))
                .map(move |(kind, slug)| (stage, kind, slug))
        })
        .collect()
}

fn open_card(ctx: &Context, stage: DeviceKind, kind: i32, slug: &str) -> FullOutput {
    let title = device_name(slug);
    let mut editor = DeviceEditor::default();
    let mut session = ProjectSession::new(ProjectDocument::new());
    let track = Command::CreateTrack {
        kind: if stage == DeviceKind::Audio {
            TrackKind::Audio
        } else {
            TrackKind::Instrument
        },
        name: "Colours".into(),
    };
    session.apply(session.stamp(), &[track]).unwrap();
    let track = session.track_id(0).unwrap();
    let mut setup = Vec::new();
    if stage == DeviceKind::Instrument {
        setup.push(Command::RemoveDevice {
            device: session.device_id(track, stage, 0).unwrap(),
        });
    }
    setup.push(Command::InsertDevice {
        track,
        kind: stage,
        builtin_kind: kind,
        index: 0,
    });
    session.apply(session.stamp(), &setup).unwrap();
    let mut frame = |events| {
        let mut commands = Vec::new();
        editor.refresh(&session, Some(track));
        let input = egui::RawInput {
            screen_rect: Some(Rect::from_min_size(Pos2::ZERO, egui::vec2(1200.0, 1600.0))),
            events,
            ..Default::default()
        };
        ctx.run(input, |ctx| {
            egui::CentralPanel::default().show(ctx, |ui| {
                editor.show(ui, &session, Some(track), &mut commands)
            });
        })
    };
    let closed = frame(vec![]).platform_output.accesskit_update.unwrap();
    // A tab, a field or the instrument selector of a card can carry its name too. egui lists the
    // nodes by id, and ids follow how many the other tests have taken, so take the header by its
    // place: the topmost button with that name.
    let (header, _) = closed
        .nodes
        .iter()
        .filter(|(_, node)| {
            node.role() == accesskit::Role::Button && node.label() == Some(title.as_str())
        })
        .min_by(|(_, a), (_, b)| a.bounds().unwrap().y0.total_cmp(&b.bounds().unwrap().y0))
        .unwrap_or_else(|| panic!("missing card {title}"));
    frame(vec![Event::AccessKitActionRequest(
        accesskit::ActionRequest {
            action: accesskit::Action::Click,
            target: *header,
            data: None,
        },
    )]);
    frame(vec![]);
    frame(vec![])
}

fn context() -> Context {
    let ctx = tests::test_context();
    ctx.enable_accesskit();
    ctx
}

fn colours(output: &FullOutput) -> BTreeSet<[u8; 4]> {
    let mut all = Vec::new();
    for entry in &output.shapes {
        paint(&entry.shape, &mut all);
    }
    all.retain(|ink| ink.a() > 0);
    all.into_iter().map(|ink| ink.to_array()).collect()
}

/// The colours of each card that are none of `given`, under any alpha.
fn foreign(ctx: &Context, given: &[Color32]) -> BTreeMap<&'static str, Vec<String>> {
    let accent = theme::role("Accent");
    // The tuned spectrum of Color is the inverse of the accent (NotaPalette.cs:472-476).
    let tuned = Color32::from_rgb(255 - accent.r(), 255 - accent.g(), 255 - accent.b());
    let inks = [theme::ink_on(accent), theme::ink_on(theme::role("Panel"))];
    let mut foreign = BTreeMap::new();
    for (stage, kind, slug) in cards() {
        let own: Vec<_> = colours(&open_card(ctx, stage, kind, slug))
            .into_iter()
            .map(|[r, g, b, a]| Color32::from_rgba_premultiplied(r, g, b, a))
            .filter(|color| {
                let wash =
                    |ink: &Color32| near(*color, ink.to_opaque().gamma_multiply_u8(color.a()));
                !(given.iter().any(wash)
                    || inks.iter().any(wash)
                    || (slug == "color" && wash(&tuned)))
            })
            .map(|color| format!("{color:?}"))
            .collect();
        if !own.is_empty() {
            foreign.insert(slug, own);
        }
    }
    foreign
}

#[test]
fn f1898_no_card_paints_a_colour_that_the_skin_did_not_give() {
    let ctx = context();
    apply_appearance(&ctx, false, Appearance::default());
    let look = ndms_mcp::AppearanceLook::New;
    let _worn = SkinPreview::wear_user(&ctx, look, &one_colour_skin(), true).unwrap();
    let foreign = foreign(&ctx, &[ONE]);
    assert!(foreign.is_empty(), "{foreign:#?}");
}

fn assert_cards_wear(palette: Palette) {
    let ctx = context();
    let mut appearance = Appearance::default();
    if palette.is_light() {
        appearance.color_mode = theme::ColorMode::Light;
        appearance.light = palette;
    } else {
        appearance.color_mode = theme::ColorMode::Dark;
        appearance.dark = Some(palette);
    }
    apply_appearance(&ctx, false, appearance);
    // The values of the theme file itself (Theme/Themes/studio-dark.json, studio-light.json).
    let given: Vec<_> = palette.data(false)["colors"]
        .as_object()
        .unwrap()
        .values()
        .map(|hex| {
            let hex = hex.as_str().unwrap();
            Color32::from_hex(&format!("#{}", &hex[hex.len() - 6..])).unwrap()
        })
        .collect();
    let foreign = foreign(&ctx, &given);
    assert!(foreign.is_empty(), "{palette:?} {foreign:#?}");
}

#[test]
fn f1898_every_card_wears_studio_dark() {
    assert_cards_wear(Palette::StudioDark);
}

#[test]
fn f1898_every_card_wears_studio_light() {
    assert_cards_wear(Palette::StudioLight);
}
