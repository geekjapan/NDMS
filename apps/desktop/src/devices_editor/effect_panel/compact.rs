// SPDX-License-Identifier: AGPL-3.0-only
// Compact layouts follow Nota DeviceCards at ea4778c2.
// Copyright (c) 2026 Nota DAW Team and contributors. See AUTHORS.

use eframe::egui::{self, Ui};
use ndms_session::{AutomationLaneKey, AutomationTarget, Command, TrackId};

use super::{
    Panel, auto_filter, auto_shift, beat_repeat, chamber, color, compressor, crush, delay, eq3,
    forge, levels, modulation, orbit, prism, reverb, strata, utility, valve, vintage,
};
use crate::devices_editor::{
    Card, is_plugin, kind,
    parameters::{cv_control, focus::Scope, units::Quantity},
};
use crate::{control_automation, mixer};

type Draw = fn(&mut Ui, &mut Panel<'_>, &Controls);

pub(super) fn layout(kind: u32) -> Option<Draw> {
    Some(match kind {
        1 => compressor::small,
        2 => reverb::small,
        3 => delay::small,
        4 => utility::small,
        6 => valve::small,
        7 => auto_filter::small,
        8 => vintage::small,
        9 => orbit::small,
        10 => auto_shift::small,
        11 => beat_repeat::small,
        14 => levels::small_ceiling,
        15 => strata::small,
        18 => levels::small_level,
        12 => crush::small,
        27 => color::small,
        23..=25 => modulation::small,
        16 => eq3::small,
        20 => chamber::small,
        22 => super::lens::small,
        26 => super::vocoder::small,
        29 => super::fusion::small,
        17 => forge::small,
        21 => prism::small,
        _ => return None,
    })
}

pub(in crate::devices_editor) fn view(card: Card<'_>) -> Option<(usize, bool)> {
    if card.stage != ndms_session::DeviceKind::Audio || is_plugin(card) {
        return None;
    }
    let kind = kind(card).filter(|&kind| super::supports_compact(kind))?;
    let kind = u32::try_from(kind).ok()?;
    let info = ndms_effects::builtin_parameters(kind)?;
    let index = info.iter().position(|parameter| {
        parameter.name == "View" && parameter.flags & ndms_effects::ParameterInfo::EDITOR_VIEW != 0
    })?;
    let value = card.value["params"][index]
        .as_f64()
        .filter(|value| value.is_finite())
        .unwrap_or(f64::from(info[index].default));
    Some((index, value.round_ties_even() == 1.0))
}

impl Panel<'_> {
    pub(super) fn sections(
        &mut self,
        ui: &mut Ui,
        center: impl FnOnce(&mut Ui, &mut Self),
        right: impl FnOnce(&mut Ui, &mut Self),
    ) {
        if ui.available_width() >= 560.0 {
            ui.columns(2, |columns| {
                center(&mut columns[0], self);
                right(&mut columns[1], self);
            });
        } else {
            center(ui, self);
            ui.separator();
            right(ui, self);
        }
    }
}

pub(super) struct Controls {
    pub(super) track: Option<TrackId>,
}

pub(super) const LFO_DIVISIONS: [&str; 8] =
    ["2/1", "1/1", "1/2", "1/4", "1/8", "1/16", "1/32", "1/64"];

#[derive(Clone, Copy)]
pub(super) enum Scale {
    Native,
    Linear(f64, f64),
    Log(f64, f64),
    ChamberDry,
    ReverbOut,
    LowOff(f64, f64),
    HighOff(f64, f64),
    Square(f64),
    FusionLevel,
    /// A percentage shown the way its shared unit writes it, without the sign.
    Percent(Quantity),
}

pub(super) const PERCENT: Scale = Scale::Linear(100.0, 0.0);

impl Scale {
    fn display(self, raw: f64) -> f64 {
        match self {
            Self::Native => raw,
            Self::Square(max) => max * raw * raw,
            Self::ReverbOut if raw <= 0.0005 => -100.,
            Self::ReverbOut => 20. * (raw * 2.).log10(),
            Self::FusionLevel => raw * 72. - 60.,
            Self::ChamberDry => 20.0 * (2.0 * raw * raw).max(1e-5).log10(),
            Self::Percent(_) => raw * 100.,
            Self::Linear(factor, offset) => raw * factor + offset,
            Self::Log(min, max) | Self::LowOff(min, max) | Self::HighOff(min, max) => {
                min * (max / min).powf(raw)
            }
        }
    }

    fn raw(self, value: f64) -> f64 {
        match self {
            Self::Native => value,
            Self::FusionLevel => (value + 60.) / 72.,
            Self::Square(max) => (value / max).sqrt(),
            Self::ChamberDry | Self::ReverbOut if value <= -100.0 => 0.0,
            Self::ReverbOut => 0.5 * 10_f64.powf(value / 20.0),
            Self::ChamberDry => (0.5 * 10_f64.powf(value / 20.0)).sqrt(),
            Self::Percent(_) => value / 100.,
            Self::Linear(factor, offset) => (value - offset) / factor,
            Self::Log(min, max) | Self::LowOff(min, max) | Self::HighOff(min, max) => {
                (value / min).ln() / (max / min).ln()
            }
        }
    }
}

impl Controls {
    pub(super) fn new(panel: &Panel<'_>) -> Self {
        let count = panel.session.document().manifest()["tracks"]
            .as_array()
            .map_or(0, Vec::len);
        let track = (0..count).find_map(|index| {
            let track = panel.session.track_id(index)?;
            (panel
                .session
                .device_id(track, panel.card.stage, panel.card.slot)
                == Some(panel.card.id))
            .then_some(track)
        });
        Self { track }
    }

    pub(super) fn automation(
        &self,
        ui: &Ui,
        panel: &Panel<'_>,
        index: usize,
        response: &egui::Response,
        entry: Option<egui::Id>,
    ) {
        cv_control(ui, response, index);
        if let Some(track) = self.track {
            let control = control_automation::Control {
                session: panel.session,
                track: Some(track),
                key: AutomationLaneKey(2, panel.card.slot as i64, index as i64),
                target: AutomationTarget::Device {
                    device: panel.card.id,
                    param: index,
                },
                reset: Command::SetDeviceParameter {
                    device: panel.card.id,
                    index,
                    value: f64::from(panel.info[index].default),
                },
            };
            if let Some(entry) = entry {
                control.show_with_entry(ui, response, entry);
            } else {
                control.show(ui, response);
            }
        }
    }

    pub(super) fn number(
        &self,
        ui: &mut Ui,
        panel: &mut Panel<'_>,
        index: usize,
        (label, unit): (&str, &str),
        scale: Scale,
        decimals: usize,
    ) -> egui::Response {
        cell(ui, |ui| {
            self.field(
                ui,
                panel,
                (index, panel.value(index)),
                (label, unit),
                scale,
                decimals,
            )
        })
    }

    pub(super) fn field(
        &self,
        ui: &mut Ui,
        panel: &mut Panel<'_>,
        (index, raw): (usize, f64),
        (label, unit): (&str, &str),
        scale: Scale,
        decimals: usize,
    ) -> egui::Response {
        let info = &panel.info[index];
        let min = scale.display(info.minimum.into());
        let max = scale.display(info.maximum.into());
        let (min, max) = (min.min(max), min.max(max));
        let original = scale.display(raw);
        let display = |value: f64| if decimals == 0 { value.round() } else { value };
        let scope = Scope::new(ui, panel.card.id, panel.stamp);
        let nav = scope.before_number(ui, ui.id().with(("compact-number", index)));
        ui.push_id((index, panel.stamp.revision), |ui| {
            if matches!(scale, Scale::LowOff(..) | Scale::HighOff(..)) {
                ui.style_mut().number_formatter = egui::style::NumberFormatter::new(move |v, _| {
                    let off = match scale {
                        Scale::LowOff(..) => scale.raw(v) <= 0.001,
                        _ => scale.raw(v) >= 0.999,
                    };
                    if off { "off".into() } else { format!("{v:.0}") }
                });
            } else if let Scale::Percent(unit) = scale {
                ui.style_mut().number_formatter = egui::style::NumberFormatter::new(move |v, _| {
                    unit.format(scale.raw(v)).trim_end_matches('%').to_owned()
                });
            } else if matches!(
                scale,
                Scale::ChamberDry | Scale::ReverbOut | Scale::FusionLevel
            ) {
                let floor = if matches!(scale, Scale::FusionLevel) {
                    -60. + 0.001 * 72.
                } else {
                    -99.
                };
                ui.style_mut().number_formatter =
                    egui::style::NumberFormatter::new(move |db, _| {
                        if db <= floor {
                            "−∞".into()
                        } else {
                            format!("{db:.1}")
                        }
                    });
            }
            let (commit, response, touch) = mixer::number_response_with_unit(
                ui,
                original,
                min..=max,
                if decimals == 0 {
                    ((max - min) / 150.0).max(1.0)
                } else {
                    (max - min) / 150.0
                },
                decimals,
                label,
                Some(unit),
            );
            let text = ui.add(egui::Label::new(label).wrap());
            let response = response.labelled_by(text.id);
            cv_control(ui, &text, index);
            self.automation(ui, panel, index, &response, Some(response.id));
            if let Some((value, released)) = touch {
                let value = scale.raw(display(value));
                if !released {
                    panel.preview(index, value);
                }
                crate::record::parameters::touch(
                    ui.ctx(),
                    panel.stamp,
                    Command::SetDeviceParameter {
                        device: panel.card.id,
                        index,
                        value,
                    },
                    released,
                );
            }
            let before = panel.commands.len();
            if let Some(value) = commit {
                panel.set(index, scale.raw(display(value)));
            }
            scope.after_number(ui, nav, &response, panel.commands.len() != before, || {
                ui.style()
                    .number_formatter
                    .format(original, decimals..=decimals)
            });
            response
        })
        .inner
    }

    pub(super) fn toggle(&self, ui: &mut Ui, panel: &mut Panel<'_>, index: usize, label: &str) {
        let on = panel.value(index) >= 0.5;
        let response = ui.selectable_label(on, label);
        self.automation(ui, panel, index, &response, None);
        if response.clicked() {
            panel.set(index, f64::from(!on));
        }
    }

    pub(super) fn segments(
        &self,
        ui: &mut Ui,
        panel: &mut Panel<'_>,
        index: usize,
        title: &str,
        names: &[&str],
    ) {
        let (current, first, step) = selection(panel, index, names.len());
        ui.push_id(index, |ui| {
            ui.horizontal_wrapped(|ui| {
                for (i, name) in names.iter().enumerate() {
                    let response = ui.selectable_label(i == current, *name);
                    response.widget_info(|| {
                        egui::WidgetInfo::selected(
                            egui::WidgetType::SelectableLabel,
                            response.enabled(),
                            i == current,
                            format!("{title} {name}"),
                        )
                    });
                    self.automation(ui, panel, index, &response, None);
                    if response.clicked() {
                        panel.set(index, first + step * i as f64);
                    }
                }
            });
        });
    }

    pub(super) fn choice(
        &self,
        ui: &mut Ui,
        panel: &mut Panel<'_>,
        index: usize,
        label: &str,
        names: &[&str],
    ) -> egui::Response {
        let (current, first, step) = selection(panel, index, names.len());
        let mut selected = current;
        let response = cell(ui, |ui| {
            let text = ui.add(egui::Label::new(label).wrap());
            cv_control(ui, &text, index);
            egui::ComboBox::from_id_salt((index, label))
                .width(ui.available_width())
                .truncate()
                .show_index(ui, &mut selected, names.len(), |i| names[i])
                .labelled_by(text.id)
                .on_hover_text(names[current])
        });
        self.automation(ui, panel, index, &response, None);
        if selected != current {
            panel.set(index, first + step * selected as f64);
        }
        response
    }
}

/// The width from which a large card lays out in columns like Nota's.
pub(super) const WIDE: f32 = 600.0;

/// Side panels keep their width and the centre takes the rest (CardLayout.cs:8-14).
pub(super) fn card_columns<const N: usize>(
    ui: &mut Ui,
    widths: [Option<f32>; N],
    show: impl FnOnce(&mut [Ui; N]),
) {
    let gap = ui.spacing().item_spacing.x;
    let fixed: f32 = widths.iter().flatten().sum();
    let open = widths.iter().filter(|width| width.is_none()).count();
    let rest = (ui.available_width() - gap * (N - 1) as f32 - fixed).max(0.0) / open.max(1) as f32;
    let top = ui.next_widget_position();
    let mut left = top.x;
    let mut columns = widths.map(|width| {
        let width = width.unwrap_or(rest);
        let area = egui::Rect::from_min_max(
            egui::pos2(left, top.y),
            egui::pos2(left + width, ui.max_rect().bottom()),
        );
        left += width + gap;
        let mut column = ui.new_child(
            egui::UiBuilder::new()
                .max_rect(area)
                .layout(egui::Layout::top_down_justified(egui::Align::LEFT)),
        );
        column.set_width(width);
        column
    });
    show(&mut columns);
    let bottom = columns
        .iter()
        .map(|column| column.min_rect().bottom())
        .fold(top.y, f32::max);
    ui.advance_cursor_after_rect(egui::Rect::from_min_max(
        top,
        egui::pos2(left - gap, bottom),
    ));
}

/// Selectors side by side, close enough to share one row of a column.
pub(super) fn selector_row(ui: &mut Ui, show: impl FnOnce(&mut Ui)) {
    ui.horizontal_wrapped(|ui| {
        ui.spacing_mut().item_spacing.x = 4.0;
        ui.spacing_mut().button_padding.x = 6.0;
        show(ui);
    });
}

/// Keep the inputs aligned even when their labels wrap to different heights.
pub(super) fn number_row(ui: &mut Ui, show: impl FnOnce(&mut Ui)) {
    ui.allocate_ui_with_layout(
        egui::vec2(ui.available_width(), 0.),
        egui::Layout::left_to_right(egui::Align::Min).with_main_wrap(true),
        show,
    );
}

pub(super) fn cell<R>(ui: &mut Ui, show: impl FnOnce(&mut Ui) -> R) -> R {
    let width = ((ui.max_rect().width() - ui.spacing().item_spacing.x) * 0.5).clamp(0.0, 100.0);
    ui.allocate_ui_with_layout(
        egui::vec2(width, 0.0),
        egui::Layout::top_down(egui::Align::Min),
        |ui| {
            ui.set_min_width(width);
            show(ui)
        },
    )
    .inner
}

fn selection(panel: &Panel<'_>, index: usize, count: usize) -> (usize, f64, f64) {
    let info = &panel.info[index];
    let first = f64::from(info.minimum);
    let step = f64::from(info.maximum - info.minimum) / (count - 1) as f64;
    (
        ((panel.value(index) - first) / step).round() as usize,
        first,
        step,
    )
}

#[cfg(test)]
mod tests;
