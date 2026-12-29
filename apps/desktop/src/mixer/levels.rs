// SPDX-License-Identifier: AGPL-3.0-only
// Scale, clipping zones and peak hold follow Nota's Controls/MeterBar.cs.
// Copyright (c) 2026 Nota DAW Team and contributors. See AUTHORS.

use eframe::egui::{self, Id, Pos2, Rect, Response, Stroke, Ui, pos2, vec2};
use ndms_engine::MixerLevel;
use ndms_session::TrackId;

use crate::theme::*;
use crate::workspace_ui::project_focus;

#[derive(Clone, Copy, Hash)]
pub(super) enum Bus {
    Track(TrackId),
    Master,
    Cue,
}

#[derive(Clone, Copy, Default)]
struct PeakHold {
    peak: [f32; 2],
    playing: bool,
}

pub(super) fn meter(
    ui: &mut Ui,
    rect: Rect,
    rails: [Rect; 2],
    identity: (u64, Bus),
    name: &str,
    reading: Option<MixerLevel>,
    playing: bool,
) {
    if !ui.is_rect_visible(rect) {
        return;
    }
    let id = Id::new(("mixer-peak-hold", identity));
    let response = project_focus(
        ui,
        ui.interact(rect, ui.id().with(id), egui::Sense::click()),
    );
    let values = paint(ui, rails, identity, reading, playing, response.clicked());
    details(response, name, values);
}

pub(super) fn paint(
    ui: &Ui,
    rails: [Rect; 2],
    identity: (u64, Bus),
    reading: Option<MixerLevel>,
    playing: bool,
    clear_hold: bool,
) -> String {
    let horizontal = rails[0].left() == rails[1].left();
    let id = Id::new(("mixer-peak-hold", identity));
    let previous = ui.data(|data| data.get_temp::<PeakHold>(id).unwrap_or_default());
    let values = reading.unwrap_or_default();
    let peak = if clear_hold || previous.playing && !playing {
        values.peak
    } else {
        std::array::from_fn(|channel| previous.peak[channel].max(values.peak[channel]))
    };
    ui.data_mut(|data| data.insert_temp(id, PeakHold { peak, playing }));
    let safe = role_color("MeterSafe", GREEN);
    let caution = role_color("MeterHot", WARNING);
    let over = role_color("MeterOver", DANGER);
    let well = role_color("Well", color(WELL));
    for (i, rail) in rails.into_iter().enumerate() {
        let value = |level| coordinate(rail, horizontal, level);
        let painter = ui.painter();
        painter.rect_filled(rail, radius(RadiusStep::ValueBar, 2), well);
        let fill = |from, to, color| {
            if to > from {
                let filled = if horizontal {
                    Rect::from_x_y_ranges(value(from)..=value(to), rail.y_range())
                } else {
                    Rect::from_x_y_ranges(rail.x_range(), value(to)..=value(from))
                };
                painter.rect_filled(filled, 0.0, color);
            }
        };
        let level = fraction(values.peak[i]);
        let hot = db_fraction(-6.0);
        let clip = db_fraction(0.0);
        fill(0.0, level.min(hot), safe);
        fill(hot, level.min(clip), caution);
        fill(clip, level, over);
        if values.rms[i] > 0.0 {
            mark(
                ui,
                rail.shrink2(vec2(1.0, 1.0)),
                horizontal,
                fraction(values.rms[i]),
                color(INK),
            );
        }
        if values.true_peak[i] > values.peak[i] {
            mark(
                ui,
                rail,
                horizontal,
                fraction(values.true_peak[i]),
                if values.true_peak[i] >= 1.0 {
                    over
                } else {
                    color(AMBER)
                },
            );
        }
        if peak[i] > 0.0 {
            let hold = fraction(peak[i]);
            let ink = if hold >= clip {
                over
            } else if hold >= hot {
                caution
            } else {
                safe
            };
            mark(ui, rail, horizontal, hold, ink);
        }
    }
    readings(reading, peak)
}

pub(super) fn fraction(amplitude: f32) -> f32 {
    db_fraction(20.0 * amplitude.log10())
}

pub(super) fn db_fraction(db: f32) -> f32 {
    ((db + 60.0) / 66.0).clamp(0.0, 1.0)
}

fn coordinate(rail: Rect, horizontal: bool, fraction: f32) -> f32 {
    if horizontal {
        rail.left() + rail.width() * fraction
    } else {
        rail.bottom() - rail.height() * fraction
    }
}

fn mark(ui: &Ui, rail: Rect, horizontal: bool, level: f32, tone: egui::Color32) {
    if level <= 0.0 {
        return;
    }
    let at = coordinate(rail, horizontal, level);
    let endpoints = if horizontal {
        [Pos2::new(at, rail.top()), Pos2::new(at, rail.bottom())]
    } else {
        [pos2(rail.left(), at), pos2(rail.right(), at)]
    };
    ui.painter().line_segment(endpoints, Stroke::new(1.0, tone));
}

fn readings(reading: Option<MixerLevel>, hold: [f32; 2]) -> String {
    let stereo = |values: [f32; 2], unit: &str| {
        let [l, r] = values.map(|value| {
            if value > 0.0 {
                format!("{:.1}", 20.0 * value.log10())
            } else {
                "−∞".into()
            }
        });
        format!("L {l} / R {r} {unit}")
    };
    if let Some(level) = reading {
        format!(
            "Peak {}\nRMS {}\nTrue peak {}\nHold {}",
            stereo(level.peak, "dBFS"),
            stereo(level.rms, "dBFS"),
            stereo(level.true_peak, "dBTP"),
            stereo(hold, "dBFS")
        )
    } else {
        format!("Waiting for audio\nHold {}", stereo(hold, "dBFS"))
    }
}

fn details(response: Response, name: &str, values: String) {
    let label = format!("Reset {name} meter peak hold");
    response.widget_info(|| egui::WidgetInfo {
        current_text_value: Some(values.clone()),
        ..egui::WidgetInfo::labeled(egui::WidgetType::Button, true, &label)
    });
    response.on_hover_text(format!("{label}\n{values}"));
}

#[cfg(test)]
mod tests {
    use super::*;
    use ndms_mcp::{AppearanceLook, ThemeDraft};
    use serde_json::json;

    #[test]
    fn f1898_studio_light_uses_distinct_meter_zones_in_each_look() {
        let ctx = egui::Context::default();
        let appearance = Appearance {
            color_mode: ColorMode::Light,
            ..Default::default()
        };
        for (classic, expected) in [
            (
                false,
                [[0x3E, 0x9E, 0x4A], [0xC9, 0x8A, 0x12], [0xC8, 0x34, 0x3A]],
            ),
            (
                true,
                [[0x22, 0x69, 0x2B], [0x7A, 0x4F, 0], [0xB3, 0x26, 0x2C]],
            ),
        ] {
            apply_appearance(&ctx, classic, appearance);
            let output = ctx.run(Default::default(), |ctx| {
                egui::CentralPanel::default().show(ctx, |ui| {
                    let rail = Rect::from_min_size(pos2(20., 20.), vec2(132., 10.));
                    paint(
                        ui,
                        [rail, rail.translate(vec2(0., 12.))],
                        (0, Bus::Master),
                        Some(MixerLevel {
                            peak: [2., 0.],
                            ..Default::default()
                        }),
                        true,
                        false,
                    );
                });
            });
            let colors = output
                .shapes
                .iter()
                .filter_map(|s| match &s.shape {
                    egui::Shape::Rect(rect)
                        if rect.rect.top() == 20. && rect.rect.width() < 132. =>
                    {
                        let [r, g, b, _] = rect.fill.to_array();
                        Some([r, g, b])
                    }
                    _ => None,
                })
                .collect::<Vec<_>>();
            assert_eq!(colors, expected);
        }
    }

    #[test]
    fn f1916_meter_colors_wear_and_revert_without_moving_the_db_zones() {
        let ctx = egui::Context::default();
        install_offscreen(&ctx, false);
        let draw = || {
            let output = ctx.run(Default::default(), |ctx| {
                egui::CentralPanel::default().show(ctx, |ui| {
                    let rail = Rect::from_min_size(pos2(20.0, 20.0), vec2(132.0, 10.0));
                    paint(
                        ui,
                        [rail, rail.translate(vec2(0.0, 12.0))],
                        (0, Bus::Master),
                        Some(MixerLevel {
                            peak: [2.0, 0.0],
                            ..Default::default()
                        }),
                        true,
                        false,
                    );
                });
            });
            output.shapes
        };
        let zones = |colors: [egui::Color32; 3]| {
            let shapes = draw();
            colors.map(|color| {
                shapes
                    .iter()
                    .find_map(|shape| match &shape.shape {
                        egui::Shape::Rect(rect) if rect.fill == color => Some(rect.rect),
                        _ => None,
                    })
                    .expect("painted meter zone")
            })
        };
        let studio = [
            egui::Color32::from_rgb(0x6c, 0xc6, 0x73),
            egui::Color32::from_rgb(0xf2, 0xb5, 0x3c),
            egui::Color32::from_rgb(0xf0, 0x6a, 0x6e),
        ];
        let stock = zones(studio);
        let mut draft = templates().studio.data().clone();
        let changed = [
            (
                "MeterSafe",
                "#005577",
                egui::Color32::from_rgb(0, 0x55, 0x77),
            ),
            (
                "MeterHot",
                "#AA7700",
                egui::Color32::from_rgb(0xaa, 0x77, 0),
            ),
            (
                "MeterOver",
                "#CC1100",
                egui::Color32::from_rgb(0xcc, 0x11, 0),
            ),
        ];
        for (role, hex, _) in changed {
            draft["colors"][role] = json!(hex);
        }
        let draft = ThemeDraft::parse(&draft.to_string()).unwrap();
        let skin = SkinPreview::apply(&ctx, AppearanceLook::New, &draft, true).unwrap();
        assert_eq!(zones(changed.map(|(_, _, color)| color)), stock);
        drop(skin);
        assert_eq!(zones(studio), stock);
    }
}
