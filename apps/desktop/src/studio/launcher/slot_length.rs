// SPDX-License-Identifier: AGPL-3.0-only
// Duration editing follows Nota SessionClipLengthControls.cs and ClipGeometry.cs at ea4778c2.
// Copyright (c) 2026 Nota DAW Team and contributors.

use eframe::egui::{self, Key, Modifiers, PointerButton, Ui};

use ndms_session::{Stamp, TrackId};

use crate::settings::Language;

const MIN_BEATS: f64 = 0.25;
const MAX_BARS: f64 = 256.;
const POINTS_PER_STEP: f64 = 6.;
const EPSILON: f64 = 1e-9;

#[derive(Clone, Copy, Eq, PartialEq)]
pub(super) struct Meter(pub u8);

impl Meter {
    pub(super) fn valid(self, beats: f64) -> bool {
        (MIN_BEATS..=self.max() + EPSILON).contains(&beats)
    }

    fn max(self) -> f64 {
        MAX_BARS * f64::from(self.0)
    }

    fn parse(self, text: &str) -> Option<f64> {
        let mut parts = text.trim().split(['.', ':']);
        let digits = |part: &str| {
            part.bytes()
                .all(|byte| byte.is_ascii_digit())
                .then(|| part.parse::<u32>().ok())
                .flatten()
        };
        let bars = digits(parts.next()?)?;
        let beats = digits(parts.next().unwrap_or("0"))?;
        let sixteenths = digits(parts.next().unwrap_or("0"))?;
        if parts.next().is_some() || beats >= u32::from(self.0) || sixteenths > 3 {
            return None;
        }
        let length =
            f64::from(bars) * f64::from(self.0) + f64::from(beats) + f64::from(sixteenths) / 4.;
        self.valid(length).then_some(length)
    }

    /// A clip's length as its cell shows it (SessionView.cs:835-842).
    pub(super) fn label(self, beats: f64, language: Language) -> String {
        let bar = f64::from(self.0);
        let number = |value: f64| ((value * 100.).round() / 100.).to_string();
        if !beats.is_finite() || beats <= 0. {
            return String::new();
        }
        let rest = beats % bar;
        let whole = rest < 1e-6 || bar - rest < 1e-6;
        let count = if whole { (beats / bar).round() } else { beats };
        match language {
            Language::Japanese if whole => format!("{count} 小節"),
            Language::Japanese if beats < bar => format!("{} 拍", number(beats)),
            Language::Japanese => {
                format!("{} 小節 {}", (beats / bar).floor(), number(rest))
            }
            Language::English if count == 1. && whole => "1 bar".into(),
            Language::English if whole => format!("{count} bars"),
            Language::English if (beats - 1.).abs() < 1e-6 => "1 beat".into(),
            Language::English if beats < bar => format!("{} beats", number(beats)),
            Language::English => format!("{} bars {}", (beats / bar).floor(), number(rest)),
        }
    }

    fn text(self, beats: f64) -> String {
        let quarters = (beats * 4.).round_ties_even() as u64;
        let bar = u64::from(self.0) * 4;
        format!("{}.{}.{}", quarters / bar, quarters % bar / 4, quarters % 4)
    }
}

#[derive(Clone)]
enum Interaction {
    Drag { origin_y: f32, value: f64 },
    Type { text: String, edited: bool },
}

#[derive(Clone)]
pub(super) struct State {
    target: (Stamp, TrackId, usize, Meter),
    interaction: Interaction,
}

pub(super) fn show(
    ui: &mut Ui,
    state_id: egui::Id,
    state: Option<State>,
    target: (Stamp, TrackId, usize, Meter),
    value: f64,
    enabled: bool,
    language: Language,
) -> Option<f64> {
    let id = ui.make_persistent_id("slot-length");
    let meter = target.3;
    let mut interaction = state
        .filter(|state| state.target == target)
        .map(|state| state.interaction);
    let mut changed = None;
    let focused = ui.input(|input| input.focused);
    if !enabled || !focused {
        interaction = None;
    }
    let cancelled = interaction.is_some()
        && ui.input_mut(|input| input.consume_key(Modifiers::NONE, Key::Escape));
    if cancelled {
        interaction = None;
    }
    let label = ui.label(language.text("Length"));
    let width = 78.;
    let text_id = id.with("text");
    if let Some(Interaction::Type { text, edited }) = &mut interaction {
        let entered = ui.input_mut(|input| input.consume_key(Modifiers::NONE, Key::Enter));
        let response = ui
            .add(
                egui::TextEdit::singleline(text)
                    .id(text_id)
                    .desired_width(width - 8.)
                    .hint_text("0.0.0"),
            )
            .labelled_by(label.id);
        *edited |= response.changed();
        if entered || response.lost_focus() {
            if *edited {
                changed = meter.parse(text);
            }
            response.surrender_focus();
            interaction = None;
        }
    } else {
        if cancelled {
            ui.memory_mut(|memory| memory.surrender_focus(text_id));
        }
        let preview = match interaction {
            Some(Interaction::Drag { value, .. }) => value,
            _ => value,
        };
        let text = if preview.is_finite() && preview > 0. {
            meter.text(preview)
        } else {
            "—".to_owned()
        };
        let response = ui
            .add_enabled(
                enabled,
                egui::Button::new(egui::RichText::new(text.clone()).font(crate::theme::numeric(12.0)))
                    .min_size(egui::vec2(width, 0.))
                    .sense(egui::Sense::click_and_drag()),
            )
            .on_hover_cursor(egui::CursorIcon::ResizeVertical)
            .on_hover_text(match language {
                Language::Japanese => "上下にドラッグして調整。Shiftで16分音符単位。ダブルクリックまたはAlt＋クリックで小節・拍・16分音符を入力。",
                _ => "Drag vertically by a beat (Shift: a sixteenth). Double-click or Alt-click to type bars.beats.sixteenths.",
            });
        response.widget_info(|| {
            egui::WidgetInfo::labeled(
                egui::WidgetType::Button,
                response.enabled(),
                format!("{} · {text}", language.text("Length")),
            )
        });
        let primary = PointerButton::Primary;
        let modifiers = ui.input(|input| input.modifiers);
        if enabled && focused && !cancelled {
            if response.double_clicked()
                || response.clicked() && (modifiers.alt || !response.clicked_by(primary))
            {
                let text = if value.is_finite() && value > 0. {
                    meter.text(value)
                } else {
                    String::new()
                };
                let mut state = egui::text_edit::TextEditState::default();
                state
                    .cursor
                    .set_char_range(Some(egui::text::CCursorRange::two(
                        egui::text::CCursor::new(0),
                        egui::text::CCursor::new(text.len()),
                    )));
                state.store(ui.ctx(), text_id);
                interaction = Some(Interaction::Type {
                    text,
                    edited: false,
                });
                ui.memory_mut(|memory| memory.request_focus(text_id));
                ui.ctx().request_repaint();
            } else if response.is_pointer_button_down_on()
                && !modifiers.alt
                && value.is_finite()
                && let Some(origin) = ui.input(|input| {
                    input
                        .pointer
                        .button_pressed(primary)
                        .then(|| input.pointer.press_origin())
                        .flatten()
                })
            {
                interaction = Some(Interaction::Drag {
                    origin_y: origin.y,
                    value,
                });
            } else if let Some(Interaction::Drag {
                origin_y,
                value: preview,
            }) = &mut interaction
            {
                let released = response.drag_stopped_by(primary);
                if (response.dragged_by(primary) || released)
                    && let Some(pos) = ui.input(|input| {
                        (input.pointer.delta() != egui::Vec2::ZERO)
                            .then(|| input.pointer.latest_pos())
                            .flatten()
                    })
                {
                    let step = if modifiers.shift { 0.25 } else { 1. };
                    let steps = (f64::from(*origin_y - pos.y) / POINTS_PER_STEP).round_ties_even();
                    let next = ((value / step + steps).round_ties_even() * step).max(MIN_BEATS);
                    if next != *preview {
                        *preview = next;
                        ui.ctx().request_repaint();
                    }
                }
                if released {
                    changed = Some(*preview);
                }
                if released || !response.is_pointer_button_down_on() {
                    interaction = None;
                }
            }
        }
    }
    let preset_label = match language {
        Language::Japanese => "長さのプリセット",
        _ => "Length presets",
    };
    ui.add_enabled_ui(enabled, |ui| {
        let response = egui::ComboBox::from_id_salt(id.with("presets"))
            .width(16.)
            .selected_text("")
            .show_ui(ui, |ui| {
                let labels = match language {
                    Language::Japanese => ["1 拍", "2 拍", "1 小節"],
                    _ => ["1 beat", "2 beats", "1 bar"],
                };
                for (beats, label) in [(1., labels[0]), (2., labels[1])]
                    .into_iter()
                    .map(|(beats, label)| (beats, label.to_owned()))
                    .chain([1, 2, 4, 8, 16, 32, 64].map(|bars| {
                        let label = if bars == 1 {
                            labels[2].to_owned()
                        } else if language == Language::Japanese {
                            format!("{bars} 小節")
                        } else {
                            format!("{bars} bars")
                        };
                        (f64::from(bars) * f64::from(meter.0), label)
                    }))
                {
                    if ui
                        .selectable_label((value - beats).abs() < EPSILON, label)
                        .clicked()
                    {
                        changed = Some(beats);
                        interaction = None;
                        ui.close();
                    }
                }
            })
            .response
            .on_hover_text(preset_label);
        response.widget_info(|| {
            egui::WidgetInfo::labeled(egui::WidgetType::Button, response.enabled(), preset_label)
        });
    });
    if let Some(interaction) = interaction {
        ui.data_mut(|data| {
            data.insert_temp(
                state_id,
                Some(State {
                    target,
                    interaction,
                }),
            )
        });
    }
    changed.filter(|beats| {
        enabled
            && focused
            && meter.valid(*beats)
            && (!value.is_finite() || (value - *beats).abs() > EPSILON)
    })
}
