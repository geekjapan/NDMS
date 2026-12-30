// SPDX-License-Identifier: AGPL-3.0-only
// The rows of a modulator node follow Nota ModularView.cs 1041-1260 at ea4778c2.
// Copyright (c) 2026 Nota DAW Team and contributors.

use eframe::egui::{self, Rect, Ui, Vec2, style::NumberFormatter};
use ndms_session::{Command, CvEdit, CvOwner, ModulatorField, ProjectSession};

use super::model::{Node, NodeId};
use super::{HEADER, Language, StudioInput};
use crate::{mixer, theme};

const ROW: f32 = 24.0;
const WIDTH: f32 = 164.0;
const LABEL: f32 = 56.0;
/// The line under the rows that shows the live output.
const READOUT: f32 = 22.0;

/// The size of a node that shows all its settings.
pub(super) fn size(node: &Node, kind: u8) -> Vec2 {
    let rows = match kind {
        0 => 5,
        1 | 2 | 5 => 3,
        3 => 5,
        _ => 1,
    };
    egui::vec2(WIDTH, top(node) + ROW * rows as f32 + READOUT + 6.0)
}

/// The space above the rows, for the header and the ports.
fn top(node: &Node) -> f32 {
    HEADER + 12.0 + 21.0 * node.inputs.len().max(node.outputs.len()) as f32
}

/// The part of the node for the live output. The reader starts below its own header.
pub(super) fn readout(node: &Node, rect: Rect) -> Rect {
    let offset = if node.inputs.len() > 1 { 74.0 } else { 52.0 };
    Rect::from_min_max(
        egui::pos2(rect.left(), rect.bottom() - READOUT - offset),
        rect.max,
    )
}

struct Rows<'a> {
    session: &'a ProjectSession,
    owner: CvOwner,
    id: i32,
    title: &'a str,
    commands: &'a mut Vec<Command>,
}

/// How a row shows a stored value.
#[derive(Clone, Copy)]
enum Unit {
    Percent,
    Degrees,
    Milliseconds,
    Hertz,
    Beats,
    Plain,
}

impl Unit {
    fn scale(self) -> f64 {
        match self {
            Self::Percent => 100.0,
            Self::Degrees => 360.0,
            _ => 1.0,
        }
    }

    fn name(self) -> &'static str {
        match self {
            Self::Percent => "%",
            Self::Degrees => "°",
            Self::Milliseconds => "ms",
            Self::Hertz => "hz",
            Self::Beats => "note",
            Self::Plain => "",
        }
    }

    fn decimals(self) -> usize {
        match self {
            Self::Percent | Self::Degrees => 0,
            Self::Milliseconds => 1,
            Self::Hertz | Self::Plain => 2,
            Self::Beats => 4,
        }
    }
}

/// The nearest note length, as DivisionLabel shows it.
fn division(beats: f64) -> String {
    if beats >= 3.5 {
        return "1 bar".into();
    }
    let part = (4.0 / beats.max(0.0625)).round().clamp(1.0, 64.0);
    format!("1/{part}")
}

impl Rows<'_> {
    fn value(&self, field: ModulatorField) -> f64 {
        let value = self.session.modulator_value(self.owner, self.id, field);
        value.unwrap_or_default()
    }

    /// The row is disabled in a locked diagram. A value from a screen reader arrives anyway.
    fn set(&mut self, ui: &Ui, field: ModulatorField, value: f64) {
        if !ui.is_enabled() {
            return;
        }
        self.commands.push(Command::EditCv {
            edit: CvEdit::SetModulator {
                owner: self.owner,
                id: self.id,
                field,
                value,
            },
        });
    }

    /// One value and its name. `extra` is a control beside the name.
    fn number(
        &mut self,
        ui: &mut Ui,
        label: &str,
        field: ModulatorField,
        range: std::ops::RangeInclusive<f64>,
        unit: Unit,
    ) {
        let scale = unit.scale();
        let original = self.value(field) * scale;
        let (low, high) = (range.start() * scale, range.end() * scale);
        ui.horizontal(|ui| {
            caption(ui, label);
            if matches!(unit, Unit::Beats) {
                let show = |beats, _: _| division(beats);
                ui.style_mut().number_formatter = NumberFormatter::new(show);
            }
            let decimals = unit.decimals();
            let step = 10_f64.powi(-(decimals.min(2) as i32));
            let speed = ((high - low) / 150.0).max(step);
            let name = format!("{} · {label}", self.title);
            let unit = Some(unit.name());
            let (value, ..) = mixer::number_response_with_unit(
                ui,
                original,
                low..=high,
                speed,
                decimals,
                &name,
                unit,
            );
            if let Some(value) = value {
                self.set(ui, field, value / scale);
            }
        });
    }

    fn choice(&mut self, ui: &mut Ui, names: &[&str]) {
        let current = self.value(ModulatorField::Choice).max(0.0) as usize;
        ui.horizontal(|ui| {
            ui.spacing_mut().item_spacing.x = 2.0;
            ui.spacing_mut().button_padding.x = 2.0;
            for (index, name) in names.iter().enumerate() {
                let label = egui::RichText::new(*name).font(theme::readable(11.0));
                let choice = ui.selectable_label(index == current, label);
                choice.widget_info(|| {
                    egui::WidgetInfo::selected(
                        egui::WidgetType::SelectableLabel,
                        ui.is_enabled(),
                        index == current,
                        format!("{} · {name}", self.title),
                    )
                });
                if choice.clicked() && index != current {
                    self.set(ui, ModulatorField::Choice, index as f64);
                }
            }
        });
    }

    fn list(&mut self, ui: &mut Ui, label: &str, names: &[&str]) {
        let current = self.value(ModulatorField::Choice).max(0.0) as usize;
        ui.horizontal(|ui| {
            caption(ui, label);
            let list = egui::ComboBox::from_id_salt(label)
                .width(78.0)
                .selected_text(names.get(current).copied().unwrap_or_default())
                .show_ui(ui, |ui| {
                    for (index, name) in names.iter().enumerate() {
                        if ui.selectable_label(index == current, *name).clicked()
                            && index != current
                        {
                            self.set(ui, ModulatorField::Choice, index as f64);
                        }
                    }
                });
            list.response.widget_info(|| {
                let mut info = egui::WidgetInfo::labeled(
                    egui::WidgetType::ComboBox,
                    ui.is_enabled(),
                    format!("{} · {label}", self.title),
                );
                info.current_text_value = names.get(current).map(|name| (*name).to_owned());
                info
            });
        });
    }
}

fn caption(ui: &mut Ui, label: &str) {
    let size = egui::vec2(LABEL, ui.spacing().interact_size.y);
    let layout = egui::Layout::left_to_right(egui::Align::Center);
    ui.allocate_ui_with_layout(size, layout, |ui| {
        ui.set_min_width(LABEL);
        ui.add(egui::Label::new(theme::secondary(label)).truncate());
    });
}

/// The settings of a modulator node in a track diagram. Returns whether to remove the node.
pub(super) fn show(
    ui: &mut Ui,
    session: &ProjectSession,
    (node, kind): (&Node, u8),
    rect: Rect,
    language: Language,
    input: &mut StudioInput,
) {
    use ModulatorField::*;
    let NodeId::Modulator(track, id) = node.id else {
        return;
    };
    let area = Rect::from_min_max(
        egui::pos2(rect.left() + 8.0, rect.top() + top(node)),
        egui::pos2(rect.right() - 8.0, rect.bottom() - READOUT),
    );
    if !area.is_positive() {
        return;
    }
    let mut rows = Rows {
        session,
        owner: track.map_or(CvOwner::Master, CvOwner::from),
        id,
        title: &node.title,
        commands: &mut input.commands,
    };
    let english = language == Language::English;
    let pick = |label, japanese| if english { label } else { japanese };
    let depth = pick("Depth", "深さ");
    let attack = pick("Attack", "アタック");
    let release = pick("Release", "リリース");
    let mut body = ui.new_child(
        egui::UiBuilder::new()
            .id_salt((node.id, "settings"))
            .max_rect(area),
    );
    body.set_clip_rect(area.intersect(ui.clip_rect()));
    egui::ScrollArea::vertical()
        .auto_shrink([false, false])
        .show(&mut body, |ui| {
            ui.spacing_mut().item_spacing.y = ROW - ui.spacing().interact_size.y;
            match kind {
                0 => {
                    rows.choice(
                        ui,
                        &if english {
                            ["Sine", "Tri", "Saw", "Sqr", "Rnd"]
                        } else {
                            ["正弦", "三角", "鋸", "矩形", "乱数"]
                        },
                    );
                    let sync = rows.value(TempoSync) > 0.5;
                    ui.horizontal(|ui| {
                        caption(ui, pick("Timing", "同期"));
                        let label = if sync {
                            pick("Sync", "同期")
                        } else {
                            pick("Free", "フリー")
                        };
                        let toggle = ui.selectable_label(sync, label);
                        toggle.widget_info(|| {
                            egui::WidgetInfo::selected(
                                egui::WidgetType::Checkbox,
                                ui.is_enabled(),
                                sync,
                                format!("{} · {}", node.title, pick("Sync", "同期")),
                            )
                        });
                        if toggle.clicked() {
                            rows.set(ui, TempoSync, f64::from(u8::from(!sync)));
                        }
                    });
                    let rate = pick("Rate", "レート");
                    if sync {
                        rows.number(ui, rate, RateBeats, 0.0625..=4.0, Unit::Beats);
                    } else {
                        rows.number(ui, rate, RateHz, 0.01..=20.0, Unit::Hertz);
                    }
                    rows.number(ui, depth, Depth, 0.0..=1.0, Unit::Percent);
                    rows.number(ui, pick("Phase", "位相"), Phase, 0.0..=1.0, Unit::Degrees);
                }
                1 => {
                    rows.number(ui, attack, Attack, 0.1..=500.0, Unit::Milliseconds);
                    rows.number(ui, release, Release, 1.0..=2000.0, Unit::Milliseconds);
                    rows.number(ui, depth, Depth, 0.0..=1.0, Unit::Percent);
                }
                2 => {
                    rows.choice(
                        ui,
                        &if english {
                            ["Vel", "Gate", "Note"]
                        } else {
                            ["ベロシティ", "ゲート", "音高"]
                        },
                    );
                    let smooth = pick("Smooth", "平滑化");
                    rows.number(ui, smooth, Attack, 0.1..=500.0, Unit::Milliseconds);
                    rows.number(ui, depth, Depth, 0.0..=1.0, Unit::Percent);
                }
                3 => {
                    let decay = pick("Decay", "ディケイ");
                    let sustain = pick("Sustain", "サステイン");
                    rows.number(ui, attack, Attack, 0.1..=2000.0, Unit::Milliseconds);
                    rows.number(ui, decay, Decay, 1.0..=2000.0, Unit::Milliseconds);
                    rows.number(ui, sustain, Sustain, 0.0..=1.0, Unit::Percent);
                    rows.number(ui, release, Release, 1.0..=4000.0, Unit::Milliseconds);
                    rows.number(ui, depth, Depth, 0.0..=1.0, Unit::Percent);
                }
                4 => rows.number(ui, pick("Macro", "マクロ"), Depth, 0.0..=1.0, Unit::Percent),
                5 => {
                    rows.list(
                        ui,
                        pick("Operation", "演算"),
                        &if english {
                            [
                                "Add", "Subtract", "Multiply", "Invert", "Scale", "Min", "Max",
                            ]
                        } else {
                            ["加算", "減算", "乗算", "反転", "拡大", "最小", "最大"]
                        },
                    );
                    rows.number(ui, pick("Gain", "ゲイン"), Depth, 0.0..=2.0, Unit::Plain);
                    let offset = pick("Offset", "オフセット");
                    rows.number(ui, offset, Offset, -1.0..=1.0, Unit::Plain);
                }
                _ => {}
            }
        });
}

/// The bin in the header (ModularView.cs:1545), and the delete key on a clicked node (2214).
pub(super) fn remove(
    ui: &mut Ui,
    node: &Node,
    header: &egui::Response,
    keys: Option<&crate::settings::Preferences>,
    language: Language,
    input: &mut StudioInput,
) {
    let NodeId::Modulator(track, id) = node.id else {
        return;
    };
    if header.clicked() {
        header.request_focus();
    }
    let rect = header.rect;
    let spot = Rect::from_min_max(
        egui::pos2(rect.right() - 26.0, rect.top() + 2.0),
        egui::pos2(rect.right() - 2.0, rect.bottom() - 2.0),
    );
    let label = match language {
        Language::English => "Delete",
        Language::Japanese => "削除",
    };
    let bin = ui
        .put(spot, egui::Button::new("×").frame(false))
        .on_hover_text(label);
    bin.widget_info(|| {
        egui::WidgetInfo::labeled(
            egui::WidgetType::Button,
            ui.is_enabled(),
            format!("{label} {}", node.title),
        )
    });
    let key = header.has_focus()
        && !header.clicked()
        && ui.is_enabled()
        && keys.is_some_and(|keys| {
            ui.input_mut(|input| keys.consume(input, crate::settings::Shortcut::EditDelete))
        });
    if bin.clicked() && ui.is_enabled() || key {
        input.commands.push(Command::EditCv {
            edit: CvEdit::RemoveModulator {
                owner: track.map_or(CvOwner::Master, CvOwner::from),
                id,
            },
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_synced_rate_reads_as_a_note_length() {
        // DivisionLabel in ModularView.cs:1255-1260.
        for (beats, label) in [
            (0.0625, "1/64"),
            (0.1, "1/40"),
            (0.5, "1/8"),
            (1.0, "1/4"),
            (3.0, "1/1"),
            (3.5, "1 bar"),
            (4.0, "1 bar"),
        ] {
            assert_eq!(division(beats), label);
        }
    }
}
