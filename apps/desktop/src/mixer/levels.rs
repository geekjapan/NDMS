// SPDX-License-Identifier: AGPL-3.0-only
// Scale, clipping zones and peak hold follow Nota's Controls/MeterBar.cs.
// Copyright (c) 2026 Nota DAW Team and contributors. See AUTHORS.

use eframe::egui::{self, Id, Pos2, Rect, Response, Stroke, Ui, pos2, vec2};
use ndms_engine::MixerLevel;
use ndms_session::TrackId;

use crate::theme::*;
use crate::workspace_ui::project_focus;

#[derive(Clone, Copy, Default)]
struct PeakHold {
    peak: [f32; 2],
    playing: bool,
}

pub(super) fn meter(
    ui: &mut Ui,
    rect: Rect,
    rails: [Rect; 2],
    identity: (u64, Option<TrackId>),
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
    identity: (u64, Option<TrackId>),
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
    for (i, rail) in rails.into_iter().enumerate() {
        let value = |level| coordinate(rail, horizontal, level);
        let painter = ui.painter();
        painter.rect_filled(rail, 2.0, WELL);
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
        fill(0.0, level.min(hot), GREEN);
        fill(hot, level.min(clip), WARNING);
        fill(clip, level, DANGER);
        if values.rms[i] > 0.0 {
            mark(
                ui,
                rail.shrink2(vec2(1.0, 1.0)),
                horizontal,
                fraction(values.rms[i]),
                INK,
            );
        }
        if values.true_peak[i] > values.peak[i] {
            mark(
                ui,
                rail,
                horizontal,
                fraction(values.true_peak[i]),
                if values.true_peak[i] >= 1.0 {
                    DANGER
                } else {
                    AMBER
                },
            );
        }
        if peak[i] > 0.0 {
            mark(ui, rail, horizontal, fraction(peak[i]), INK);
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
