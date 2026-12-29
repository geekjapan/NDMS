// SPDX-License-Identifier: AGPL-3.0-only
// EQ-3 graph value entry follows Nota at ea4778c2.
// Copyright (c) 2026 Nota DAW Team and contributors. See AUTHORS.

use eframe::egui::{self, Event, Key, Modifiers, PointerButton, Pos2, Rect, Response, Ui};
use ndms_session::Stamp;

use super::super::Plot;
use super::{Panel, crossover_norm, fraction};
use crate::mixer::parse_parameter_quantity;

#[derive(Clone, Copy, PartialEq)]
pub(super) enum Handle {
    Crossover(usize),
    Band(usize),
}

const ORDER: [Handle; 5] = [
    Handle::Crossover(0),
    Handle::Crossover(1),
    Handle::Band(0),
    Handle::Band(1),
    Handle::Band(2),
];

impl Handle {
    fn index(self) -> usize {
        match self {
            Self::Crossover(i) => 6 + i,
            Self::Band(i) => i,
        }
    }

    fn label(self) -> &'static str {
        match self {
            Self::Crossover(i) => ["Low/Mid crossover", "Mid/High crossover"][i],
            Self::Band(i) => ["Low gain", "Mid gain", "High gain"][i],
        }
    }

    fn unit(self) -> &'static str {
        match self {
            Self::Crossover(_) => "hz",
            Self::Band(_) => "db",
        }
    }
}

pub(super) struct GraphFields {
    pub rect: Rect,
    pub plot: Rect,
    pub authored: [f64; 2],
    pub cutoffs: [f64; 2],
    pub offset: f64,
}

#[derive(Clone)]
struct Entry {
    handle: Handle,
    draft: Option<String>,
}

pub(super) fn option_clicked(ui: &Ui, response: &Response) -> bool {
    response.clicked_by(PointerButton::Primary)
        && ui.input(|input| {
            input.modifiers.alt
                || input.events.iter().any(|event| {
                    matches!(event, Event::PointerButton {
                        button: PointerButton::Primary, pressed: false, modifiers, ..
                    } if modifiers.alt)
                })
        })
}

impl GraphFields {
    fn edges(&self) -> [f32; 2] {
        self.cutoffs
            .map(|hz| egui::lerp(self.plot.x_range(), fraction(hz) as f32))
    }

    pub(super) fn hit(&self, at: Pos2) -> Option<Handle> {
        let edges = self.edges();
        let distance = edges.map(|edge| (at.x - edge).abs());
        let closest = usize::from(distance[1] < distance[0]);
        let on_strip = at.y > self.plot.bottom();
        let radius = if on_strip { 23.0 } else { 6.0 };
        if distance[closest] <= radius {
            Some(Handle::Crossover(closest))
        } else if !on_strip {
            Some(Handle::Band(
                edges.iter().filter(|&&edge| at.x >= edge).count(),
            ))
        } else {
            None
        }
    }

    fn anchor(&self, handle: Handle, clip: Rect) -> Option<Rect> {
        let [low, high] = self.edges();
        let center = match handle {
            Handle::Crossover(i) => egui::pos2([low, high][i], self.plot.bottom() + 8.5),
            Handle::Band(i) => {
                let edges = [self.plot.left(), low, high, self.plot.right()];
                egui::pos2((edges[i] + edges[i + 1]) * 0.5, self.plot.top() + 21.0)
            }
        };
        let visible = self.rect.intersect(clip);
        if visible.width() < 48.0 || visible.height() < 19.0 {
            return None;
        }
        let size = egui::vec2(visible.width().min(84.0), 19.0);
        let origin = (center - size * 0.5)
            .max(visible.min)
            .min(visible.max - size);
        Some(Rect::from_min_size(origin, size))
    }

    fn value(&self, handle: Handle, typed: f64) -> f64 {
        match handle {
            Handle::Crossover(i) => crossover_norm(i, typed, self.authored),
            Handle::Band(_) => (typed + self.offset) / 30.0,
        }
    }

    pub(super) fn show(&self, ui: &mut Ui, panel: &mut Panel<'_>, plot: &Plot, typing: bool) {
        let response = &plot.response;
        let stamp = panel.stamp;
        let at = |response: &Response| response.interact_pointer_pos().and_then(|p| self.hit(p));
        let mut open = typing.then(|| at(response)).flatten();
        let target = response.id.with("parameter-menu");
        if response.secondary_clicked() {
            ui.data_mut(|data| data.insert_temp(target, (stamp, at(response))));
        }
        response.context_menu(|ui| {
            let Some((_, Some(handle))) = ui.data(|data| {
                data.get_temp::<(Stamp, Option<Handle>)>(target)
                    .filter(|(owner, _)| *owner == stamp)
            }) else {
                ui.close();
                return;
            };
            ui.label(handle.label());
            if ui.button("Type value…").clicked() {
                open = Some(handle);
                ui.close();
            }
            if ui.button("Reset to default").clicked() {
                let default = match handle {
                    Handle::Crossover(i) => [250.0, 2500.0][i],
                    Handle::Band(_) => 0.0,
                };
                panel.set(handle.index(), self.value(handle, default));
                if let Handle::Band(i) = handle {
                    panel.set(3 + i, 0.0);
                }
                ui.close();
            }
        });

        let key = response.id.with("parameter-entry");
        let field = key.with("field");
        let frame = ui.ctx().cumulative_frame_nr();
        let active = ui
            .data_mut(|data| {
                let previous = data.get_temp::<(Stamp, u64, Entry)>(key);
                data.remove::<(Stamp, u64, Entry)>(key);
                previous
            })
            .filter(|(owner, shown, _)| *owner == stamp && frame.saturating_sub(*shown) <= 1)
            .map(|(_, _, entry)| entry);
        let (mut next, mut changed) = (open, false);
        if let Some(Entry { handle, draft }) = active
            && let Some(bounds) = self.anchor(handle, ui.clip_rect())
            && ui.input(|input| input.focused && !input.key_pressed(Key::Escape))
        {
            let starting = draft.is_none();
            let initial = match handle {
                Handle::Crossover(i) => format!("{:.0} Hz", self.authored[i]),
                Handle::Band(i) => format!("{:+.1} dB", 30.0 * panel.value(i) - self.offset),
            };
            let mut draft = draft.unwrap_or_else(|| initial.clone());
            if starting {
                let mut state = egui::text_edit::TextEditState::default();
                state
                    .cursor
                    .set_char_range(Some(egui::text::CCursorRange::two(
                        egui::text::CCursor::new(0),
                        egui::text::CCursor::new(draft.chars().count()),
                    )));
                state.store(ui.ctx(), field);
                ui.memory_mut(|memory| {
                    memory.request_focus(field);
                    memory.move_focus(egui::FocusDirection::None);
                });
            }

            let mut overlay = ui.new_child(egui::UiBuilder::new().max_rect(bounds));
            let text = egui::TextEdit::singleline(&mut draft)
                .id(field)
                .margin(egui::Margin::ZERO)
                .min_size(bounds.size())
                .desired_width(bounds.width())
                .lock_focus(true)
                .return_key(None)
                .show(&mut overlay)
                .response;
            text.widget_info(|| {
                let mut info = egui::WidgetInfo::text_edit(text.enabled(), &initial, &draft, "");
                info.label = Some(handle.label().into());
                info
            });
            let (enter, step, outside) = ui.input_mut(|input| {
                let enter = input.consume_key(Modifiers::NONE, Key::Enter);
                let step = if input.consume_key(Modifiers::SHIFT, Key::Tab) {
                    Some(-1)
                } else if input.consume_key(Modifiers::NONE, Key::Tab) {
                    Some(1)
                } else {
                    None
                };
                let outside = input.pointer.any_pressed()
                    && input
                        .pointer
                        .interact_pos()
                        .is_some_and(|pos| !text.rect.contains(pos));
                (enter, step, outside)
            });
            if enter || step.is_some() || outside || open.is_some() {
                let count = panel.commands.len();
                if draft != initial
                    && let Some(value) = parse_parameter_quantity(&draft, handle.unit())
                {
                    panel.set(handle.index(), self.value(handle, value));
                }
                changed = panel.commands.len() != count;
                if let Some(step) = step {
                    let slot = ORDER.iter().position(|&entry| entry == handle).unwrap() as isize;
                    next = Some(ORDER[(slot + step).rem_euclid(ORDER.len() as isize) as usize]);
                }
            } else if text.has_focus() {
                ui.data_mut(|data| {
                    data.insert_temp(
                        key,
                        (
                            stamp,
                            frame,
                            Entry {
                                handle,
                                draft: Some(draft),
                            },
                        ),
                    )
                });
                return;
            }
        }
        ui.memory_mut(|memory| memory.surrender_focus(field));
        let owner = Stamp {
            revision: stamp.revision.saturating_add(u64::from(changed)),
            ..stamp
        };
        if changed {
            plot.carry_new_press(ui, stamp, owner);
        }
        if let Some(handle) = next {
            ui.data_mut(|data| {
                data.insert_temp(
                    key,
                    (
                        owner,
                        frame,
                        Entry {
                            handle,
                            draft: None,
                        },
                    ),
                )
            });
            ui.ctx().request_repaint();
        }
    }
}
