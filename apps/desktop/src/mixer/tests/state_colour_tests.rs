// SPDX-License-Identifier: AGPL-3.0-only

use eframe::egui::{Color32, Shape};

use super::*;
use crate::theme::{self, ColorMode, SkinPreview, role, templates};

const KEYS: [(&str, &str, &str); 5] = [
    // MixerView.cs:1210-1212, 1227-1230, CueKey.cs:56-58 and ArrangementView.Link.cs:175-177.
    ("Arm Lead", "Record", "RecordInk"),
    ("Mute Lead", "Mute", ""),
    ("Solo Lead", "Solo", ""),
    ("Cue Lead", "Accent", "TextOnAccent"),
    ("Link tracks in Bus", "Accent", "TextOnAccent"),
];

fn strip(on: bool) -> ProjectDocument {
    let project = ProjectDocument::new();
    let mut manifest = project.manifest().clone();
    manifest["tracks"] = json!([
        {"type":3,"name":"Bus","editLink":on},
        {"type":1,"name":"Lead","armed":on,"mute":on,"solo":on,"cue":on},
        {"type":1,"name":"Cued","cue":true}
    ]);
    project.with_manifest(manifest).unwrap()
}

fn key(output: &egui::FullOutput, label: &str) -> [Color32; 3] {
    let bounds = control(output, label).1.bounds().unwrap();
    let rect = Rect::from_min_max(
        pos2(bounds.x0 as f32, bounds.y0 as f32),
        pos2(bounds.x1 as f32, bounds.y1 as f32),
    );
    let key = output
        .shapes
        .iter()
        .find_map(|clipped| match &clipped.shape {
            Shape::Rect(shape) if shape.fill != Color32::TRANSPARENT => {
                let near = shape.visual_bounding_rect().center() - rect.center();
                (near.length() < 1.5 && shape.rect.width() > 8.).then_some(shape)
            }
            _ => None,
        })
        .unwrap_or_else(|| panic!("{label} has no key"));
    let ink = output
        .shapes
        .iter()
        .find_map(|clipped| match &clipped.shape {
            Shape::Text(text) if rect.contains_rect(text.visual_bounding_rect().shrink(1.)) => {
                let format = &text.galley.job.sections.first()?.format;
                (!text.galley.text().is_empty()).then(|| {
                    text.override_text_color.unwrap_or(match format.color {
                        Color32::PLACEHOLDER => text.fallback_color,
                        color => color,
                    })
                })
            }
            _ => None,
        });
    [
        key.fill,
        key.stroke.color,
        ink.unwrap_or(Color32::TRANSPARENT),
    ]
}

#[test]
fn f1898_the_strip_keys_wear_the_record_mute_solo_and_accent_colours() {
    for on in [true, false] {
        let mut dock = Dock::new(strip(on), vec2(1700.0, 850.0));
        let ctx = dock.ctx.clone();
        let mut draft = templates().studio.data().clone();
        draft["id"] = json!("state-colours");
        for (token, hex) in [
            ("Record", "#D01060"),
            ("RecordInk", "#FFEEDD"),
            ("Mute", "#C0D010"),
            ("Solo", "#10C0D0"),
            ("Seam", "#223344"),
            ("TextSecondary", "#AABBCC"),
        ] {
            draft["colors"][token] = json!(hex);
        }
        let skin = ndms_mcp::theme_template(draft).unwrap();
        for look in ["studio-dark", "studio-light", "skin"] {
            dock.app.settings.current.appearance.color_mode = if look == "studio-light" {
                ColorMode::Light
            } else {
                ColorMode::Dark
            };
            theme::apply_appearance(&ctx, false, dock.app.settings.current.appearance);
            let worn = (look == "skin").then(|| {
                SkinPreview::wear_user(&ctx, ndms_mcp::AppearanceLook::New, &skin, true).unwrap()
            });
            dock.frame(vec![]);
            let output = dock.frame(vec![]);
            for (label, fill, ink) in KEYS {
                let [painted, edge, text] = key(&output, label);
                if on {
                    assert_eq!([painted, edge], [role(fill); 2], "{look} {label}");
                } else {
                    let rest = [role("SurfaceRaised"), role("Seam")];
                    assert_eq!([painted, edge], rest, "{look} {label}");
                }
                let expected = match (on, ink) {
                    (true, "") => theme::ink_on(role(fill)),
                    (true, ink) => role(ink),
                    // A red disc marks the arm key while it rests.
                    (false, "RecordInk") => role("Record"),
                    (false, _) => role("TextSecondary"),
                };
                // The Cue key paints its headphones as lines.
                if !label.starts_with("Cue") {
                    assert_eq!(text, expected, "{look} {label}");
                }
            }
            drop(worn);
        }
        assert_ne!(role("Record"), role("Mute"));
    }
}
