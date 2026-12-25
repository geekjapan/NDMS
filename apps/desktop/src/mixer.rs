// SPDX-License-Identifier: AGPL-3.0-only

use std::ops::RangeInclusive;

use eframe::egui::{
    self, Align, Align2, Id, Layout, Rect, RichText, Sense, Stroke, Ui, pos2, vec2,
};
use ndms_session::{Command, TrackId};

use crate::arrangement::state_button;
use crate::song::{Song, Track};
use crate::theme::*;

#[derive(Default)]
pub struct MixerInput {
    pub selection: Option<TrackId>,
    pub commands: Vec<Command>,
}

pub fn show(
    ui: &mut Ui,
    song: &Song,
    selected: Option<TrackId>,
    peak: [f32; 2],
    playing: bool,
) -> MixerInput {
    let mut input = MixerInput::default();
    ui.horizontal_top(|ui| {
        let track_width = (ui.available_width() - 126.0).max(100.0);
        ui.allocate_ui_with_layout(
            vec2(track_width, 155.0),
            Layout::top_down(Align::Min),
            |ui| {
                ui.set_max_width(track_width);
                if song.tracks.is_empty() {
                    ui.label(secondary("Add a track to open its mixer controls."));
                }
                egui::ScrollArea::horizontal()
                    .id_salt("mixer-tracks")
                    .auto_shrink([false, true])
                    .show(ui, |ui| {
                        ui.horizontal_top(|ui| {
                            for track in &song.tracks {
                                ui.push_id(track.number, |ui| {
                                    strip(ui, track, selected == Some(track.id), &mut input)
                                });
                            }
                        });
                    });
            },
        );
        ui.separator();
        master(ui, peak, playing);
    });
    input
}

fn strip(ui: &mut Ui, track: &Track, selected: bool, input: &mut MixerInput) {
    let frame = egui::Frame::new()
        .fill(if selected { SELECTED } else { PANEL })
        .stroke(Stroke::new(1.0, if selected { SUBTLE } else { LINE }))
        .corner_radius(5.0)
        .inner_margin(egui::Margin::symmetric(9, 7));
    frame.show(ui, |ui| {
        ui.vertical(|ui| {
            ui.set_width(158.0);
            ui.spacing_mut().item_spacing.y = 4.0;
            ui.spacing_mut().interact_size.y = 21.0;
            ui.horizontal(|ui| {
                let (dot, _) = ui.allocate_exact_size(vec2(5.0, 16.0), Sense::hover());
                ui.painter().rect_filled(dot, 1.0, track_color(track.color));
                if ui
                    .add_sized(
                        [143.0, 22.0],
                        egui::Button::new(strong(&track.title, 12.0))
                            .frame(false)
                            .truncate(),
                    )
                    .on_hover_text(&track.title)
                    .clicked()
                {
                    input.selection = Some(track.id);
                }
            });
            let gain_label = ui.label(secondary("Gain · linear"));
            let gain_name = format!("{} gain, linear multiplier", track.title);
            if let Some(value) =
                slider(ui, track.volume, 0.0..=1.5, " ×", gain_label.id, &gain_name)
            {
                input.commands.push(Command::SetVolume {
                    track: track.id,
                    value,
                });
            }
            let pan_label = ui.label(secondary("Pan · L / R"));
            let pan_name = format!("{} pan, left to right", track.title);
            if let Some(value) = slider(ui, track.pan, -1.0..=1.0, "", pan_label.id, &pan_name) {
                input.commands.push(Command::SetPan {
                    track: track.id,
                    value,
                });
            }
            ui.horizontal(|ui| {
                let mute = ui
                    .add_sized([25.0, 21.0], state_button("M", track.mute, WARNING))
                    .on_hover_text("Mute");
                mute.widget_info(|| {
                    egui::WidgetInfo::selected(
                        egui::WidgetType::Checkbox,
                        true,
                        track.mute,
                        format!("Mute {}", track.title),
                    )
                });
                if mute.clicked() {
                    input.commands.push(Command::SetMute {
                        track: track.id,
                        value: !track.mute,
                    });
                }
                let solo = ui
                    .add_sized([25.0, 21.0], state_button("S", track.solo, SOLO))
                    .on_hover_text("Solo");
                solo.widget_info(|| {
                    egui::WidgetInfo::selected(
                        egui::WidgetType::Checkbox,
                        true,
                        track.solo,
                        format!("Solo {}", track.title),
                    )
                });
                if solo.clicked() {
                    input.commands.push(Command::SetSolo {
                        track: track.id,
                        value: !track.solo,
                    });
                }
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    let db = if track.volume <= 0.0 {
                        "−∞ dB".to_owned()
                    } else {
                        format!("{:+.1} dB", 20.0 * track.volume.log10()).replace('-', "−")
                    };
                    ui.label(digits(db, 10.0).color(MUTED));
                });
            });
        });
    });
}

fn slider(
    ui: &mut Ui,
    original: f64,
    range: RangeInclusive<f64>,
    suffix: &str,
    label: Id,
    name: &str,
) -> Option<f64> {
    let key = label.with("gesture-value");
    let mut value = ui
        .data(|data| data.get_temp::<f64>(key))
        .unwrap_or(original);
    let response = ui
        .horizontal(|ui| {
            ui.spacing_mut().slider_width = 86.0;
            ui.spacing_mut().slider_rail_height = 3.0;
            let slider = ui.add(
                egui::Slider::new(&mut value, range.clone())
                    .clamping(egui::SliderClamping::Edits)
                    .trailing_fill(true)
                    .fixed_decimals(2)
                    .show_value(false),
            );
            let field = ui.add(
                egui::DragValue::new(&mut value)
                    .range(range)
                    .clamp_existing_to_range(false)
                    .update_while_editing(false)
                    .fixed_decimals(2)
                    .speed(0.01)
                    .suffix(suffix),
            );
            slider.widget_info(|| {
                let mut info = egui::WidgetInfo::slider(true, value, name);
                info.current_text_value = Some(format!("{value:.2}{suffix}"));
                info
            });
            field.widget_info(|| {
                let mut info = egui::WidgetInfo::drag_value(true, value);
                info.label = Some(format!("{name} value"));
                info
            });
            slider.union(field)
        })
        .inner;
    finish_gesture(ui, key, original, value, &response)
}

pub fn number(
    ui: &mut Ui,
    original: f64,
    range: RangeInclusive<f64>,
    speed: f64,
    decimals: usize,
    name: &str,
) -> Option<f64> {
    ui.push_id(name, |ui| {
        let key = ui.id().with("number-value");
        let mut value = ui
            .data(|data| data.get_temp::<f64>(key))
            .unwrap_or(original);
        let response = ui
            .add(
                egui::DragValue::new(&mut value)
                    .range(range)
                    .clamp_existing_to_range(false)
                    .speed(speed)
                    .fixed_decimals(decimals)
                    .update_while_editing(false),
            )
            .on_hover_text(format!("Edit {name}"));
        response.widget_info(|| {
            let mut info = egui::WidgetInfo::drag_value(true, value);
            info.label = Some(name.into());
            info
        });
        finish_gesture(ui, key, original, value, &response)
    })
    .inner
}

fn finish_gesture(
    ui: &Ui,
    key: Id,
    original: f64,
    value: f64,
    response: &egui::Response,
) -> Option<f64> {
    if response.dragged() {
        ui.data_mut(|data| data.insert_temp(key, value));
        return None;
    }
    ui.data_mut(|data| data.remove::<f64>(key));
    ((response.changed() || response.drag_stopped()) && value != original && value.is_finite())
        .then_some(value)
}

fn master(ui: &mut Ui, peak: [f32; 2], playing: bool) {
    ui.vertical(|ui| {
        ui.set_width(98.0);
        ui.label(strong("Master", 13.0));
        let (rect, _) = ui.allocate_exact_size(vec2(94.0, 90.0), Sense::hover());
        let painter = ui.painter();
        let meter = Rect::from_min_max(
            rect.left_top() + vec2(20.0, 3.0),
            rect.right_bottom() - vec2(36.0, 5.0),
        );
        for (meter_index, sample) in peak.into_iter().enumerate() {
            let x = meter.left() + meter_index as f32 * 20.0;
            let rail = Rect::from_min_size(pos2(x, meter.top()), vec2(15.0, meter.height()));
            painter.rect_filled(rail, 2.0, WELL);
            let db = if sample > 0.0 {
                20.0 * sample.log10()
            } else {
                -60.0
            };
            let fraction = (1.0 + db / 60.0).clamp(0.0, 1.0);
            if fraction > 0.0 {
                let level = Rect::from_min_max(
                    pos2(rail.left(), rail.bottom() - rail.height() * fraction),
                    rail.max,
                );
                let tone = if sample >= 1.0 {
                    DANGER
                } else if db >= -6.0 {
                    WARNING
                } else {
                    GREEN
                };
                painter.rect_filled(level, 2.0, tone);
            }
        }
        for ordinate in [0, -12, -24, -48, -60] {
            let y = meter.top() - (ordinate as f32 / 60.0) * meter.height();
            let value = ordinate.to_string().replace('-', "−");
            painter.text(
                pos2(meter.right() + 3.0, y),
                Align2::LEFT_CENTER,
                value,
                numeric(9.0),
                MUTED,
            );
            painter.line_segment(
                [pos2(meter.left() - 5.0, y), pos2(meter.left() - 1.0, y)],
                Stroke::new(1.0, SUBTLE),
            );
        }
        let state = if playing { "Peak dBFS" } else { "Stopped" };
        ui.label(
            RichText::new(state)
                .size(10.0)
                .color(if playing { GREEN } else { MUTED }),
        );
    });
}
