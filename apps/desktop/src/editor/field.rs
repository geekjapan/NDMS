// SPDX-License-Identifier: AGPL-3.0-only
// ClipGeometry.cs, BeatText.cs and EnvelopeFields.cs at Nota ea4778c2.
// Copyright (c) 2026 Nota DAW Team and contributors.

use super::*;

#[derive(Clone, Copy)]
pub(super) enum Beats {
    Position,
    Duration,
}

impl Beats {
    pub(super) fn format(self, beats: f64, bar: u32) -> String {
        let base = u64::from(matches!(self, Self::Position));
        let units = (beats.max(0.) * 4.).round_ties_even() as u64;
        let bar = u64::from(bar.max(1));
        format!(
            "{}.{}.{}",
            units / 4 / bar + base,
            units / 4 % bar + base,
            units % 4 + base
        )
    }

    pub(super) fn parse(self, typed: &str, bar: u32) -> Option<f64> {
        let base = u32::from(matches!(self, Self::Position));
        let mut parts = [0; 3];
        for (i, text) in typed.trim().split(['.', ':']).enumerate() {
            if !text.bytes().all(|b| b.is_ascii_digit()) {
                return None;
            }
            *parts.get_mut(i)? = text.parse::<u32>().ok()?.checked_sub(base)?;
        }
        let [bars, beats, six] = parts;
        (beats < bar && six < 4)
            .then(|| f64::from(bars) * f64::from(bar) + f64::from(beats) + f64::from(six) / 4.)
    }
}

#[derive(Clone)]
enum Draft {
    Text { text: String, start: bool },
    Drag(f32),
}

pub(super) enum Input {
    Typed(String),
    Drag {
        dy: f64,
        modifiers: Modifiers,
        released: bool,
    },
}

// The displayed value can be rounded, mixed, or a range. Opening and leaving
// the field must never parse that text back into the project.
pub(super) fn readout(
    ui: &mut Ui,
    target: SelectedClip<'_>,
    name: &str,
    value: &str,
    drag_label: impl Fn(f64, Modifiers) -> String,
) -> Option<Input> {
    let stamp = target.session.stamp();
    let id = ui.make_persistent_id((name, target.id, stamp.generation, stamp.revision));
    let frame = ui.ctx().cumulative_frame_nr();
    let draft = ui
        .data_mut(|data| {
            let d = data.get_temp::<(u64, Draft)>(id);
            data.remove::<(u64, Draft)>(id);
            d
        })
        .filter(|(last, _)| *last + 1 >= frame)
        .map(|(_, d)| d);
    let cancel = !ui.is_enabled()
        || ui.input(|i| {
            !i.focused
                || i.key_pressed(Key::Escape)
                || i.events.contains(&egui::Event::WindowFocused(false))
        });
    let width = ui.available_width().clamp(48., 140.);
    let size = vec2(width, ui.spacing().interact_size.y);
    let ctx = ui.ctx().clone();
    let keep = |d| ctx.data_mut(|data| data.insert_temp(id, (frame, d)));
    if let Some(Draft::Text { mut text, start }) = draft {
        if cancel {
            // Escape belongs to the entry, not the selection on the canvas.
            consume(ui, Key::Escape);
        }
        let field = id.with("type");
        if start {
            ui.memory_mut(|mem| mem.request_focus(field));
        }
        let confirm = ui.memory(|mem| mem.has_focus(field))
            && ui.input(|i| {
                !i.pointer.any_pressed() && (i.key_pressed(Key::Enter) || i.key_pressed(Key::Tab))
            });
        let mut output = egui::TextEdit::singleline(&mut text)
            .id(field)
            .desired_width(width)
            .show(ui);
        if start {
            let range = egui::text::CCursorRange::two(
                egui::text::CCursor::new(0),
                egui::text::CCursor::new(text.chars().count()),
            );
            output.state.cursor.set_char_range(Some(range));
            output.state.store(ui.ctx(), field);
        }
        if !cancel && confirm {
            output.response.surrender_focus();
            return (text != value).then_some(Input::Typed(text));
        }
        if !cancel && output.response.has_focus() {
            keep(Draft::Text { text, start: false });
        } else {
            output.response.surrender_focus();
        }
        return None;
    }
    let (rect, response) = ui.allocate_exact_size(size, Sense::click_and_drag());
    let response = response
        .on_hover_cursor(egui::CursorIcon::ResizeVertical)
        .on_hover_text(crate::settings::loc(
            "Drag vertically. Double-click or Alt-click to type. Enter confirms. Esc cancels.",
        ));
    response.widget_info(|| WidgetInfo::labeled(WidgetType::Button, ui.is_enabled(), name));
    let mut input = None;
    let mut label = value.to_owned();
    if !cancel {
        let mods = ui.input(|i| i.modifiers);
        let released = audio_view::primary_release(&response);
        if response.double_clicked()
            || response.clicked() && released.is_some_and(|(_, m)| m.alt)
            || response.has_focus() && ui.input(|i| i.key_pressed(Key::Enter))
        {
            keep(Draft::Text {
                text: value.to_owned(),
                start: true,
            });
            ui.ctx().request_repaint();
        } else if response.drag_started_by(egui::PointerButton::Primary)
            || matches!(draft, Some(Draft::Drag(_)))
        {
            let from = match draft {
                Some(Draft::Drag(y)) => Some(y),
                _ => ui.input(|i| i.pointer.press_origin().map(|p| p.y)),
            };
            if let Some(from) = from
                && let Some((to, modifiers)) = released.or_else(|| {
                    response
                        .dragged_by(egui::PointerButton::Primary)
                        .then(|| response.interact_pointer_pos().map(|p| (p, mods)))
                        .flatten()
                })
            {
                let dy = f64::from(from - to.y);
                if released.is_none() {
                    keep(Draft::Drag(from));
                }
                label = drag_label(dy, modifiers);
                input = Some(Input::Drag {
                    dy,
                    modifiers,
                    released: released.is_some(),
                });
            }
        }
    }
    let style = ui.style().interact(&response);
    ui.painter().rect_filled(rect, 3., style.bg_fill);
    ui.painter().with_clip_rect(rect).text(
        rect.center(),
        Align2::CENTER_CENTER,
        label,
        numeric(11.),
        style.text_color(),
    );
    input
}

pub(super) fn duration(
    ui: &mut Ui,
    target: SelectedClip<'_>,
    label: &str,
    current: f64,
) -> Option<f64> {
    let bar = target
        .song
        .meter
        .at_beat(target.clip.start)
        .marker
        .numerator;
    let adjust = |dy: f64, mods: Modifiers| {
        let step = if mods.shift { 0.25 } else { 1. };
        let steps = (dy / 6.).round_ties_even();
        if steps == 0. {
            return current;
        }
        (((current + steps * step) / step).round_ties_even() * step).max(0.25)
    };
    let field = Beats::Duration;
    let edit = ui
        .horizontal(|ui| {
            ui.label(secondary(label));
            readout(ui, target, label, &field.format(current, bar), |dy, m| {
                field.format(adjust(dy, m), bar)
            })
        })
        .inner?;
    let value = match edit {
        Input::Typed(text) => field.parse(&text, bar)?,
        Input::Drag {
            dy,
            modifiers,
            released: true,
        } => adjust(dy, modifiers),
        _ => return None,
    };
    ((0.25..=1e6).contains(&value) && (value - current).abs() > 1e-9).then_some(value)
}

pub(super) fn length(ui: &mut Ui, target: SelectedClip<'_>, current: f64) -> Option<f64> {
    let value = duration(ui, target, "Clip length", current)?;
    let start = target.clip.start;
    let overlaps = target
        .track
        .clips
        .iter()
        .any(|other| other.start > start + 1e-9 && start + value > other.start + 1e-9);
    (!overlaps).then_some(value)
}
