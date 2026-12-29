// SPDX-License-Identifier: AGPL-3.0-only
// PianoRollView.WheelVelocity, ClipPropsView and VelocityWheel at Nota ea4778c2.
// Copyright (c) 2026 Nota DAW Team and contributors.

use super::*;

pub(super) struct VelocityWheel {
    start: Stamp,
    expected: Stamp,
    last: f64,
    grid_carry: f64,
    readout_carry: f64,
}

impl Editor {
    pub(crate) fn set_velocity_wheel_reversed(&mut self, reversed: bool) {
        if self.velocity_wheel_reversed != reversed {
            self.velocity_wheel = None;
            self.velocity_wheel_reversed = reversed;
        }
    }

    pub(super) fn reset_velocity_wheel(&mut self, ui: &Ui, stamp: Stamp) {
        if let Some(wheel) = &self.velocity_wheel
            && (wheel.expected != stamp
                || ui.input(|input| {
                    input.time - wheel.last >= 0.6
                        || !input.focused
                        || input.pointer.any_pressed()
                        || input.key_pressed(Key::Escape)
                }))
        {
            self.velocity_wheel = None;
        }
    }

    pub(super) fn wheel_velocity(
        &mut self,
        ui: &Ui,
        clips: &ClipSet<'_>,
        grid: Option<RollGeometry<'_>>,
        out: &mut Vec<Command>,
    ) -> bool {
        if grid.is_some() && self.clip_panel.wheel_quarters == 0 {
            return false;
        }
        if !out.is_empty()
            || self.dragging_notes()
            || self.tools.active()
            || self.tools.generate.active()
            || !ui.is_enabled()
        {
            return false;
        }
        let (now, pointer, ticks) = ui.input(|input| {
            let mut ticks = Vec::new();
            if input.focused && !input.pointer.any_down() && !input.key_pressed(Key::Escape) {
                for event in &input.events {
                    let egui::Event::MouseWheel {
                        unit,
                        delta,
                        modifiers,
                    } = event
                    else {
                        continue;
                    };
                    if modifiers.matches_any(Modifiers::COMMAND)
                        || grid.is_some() && !modifiers.shift
                    {
                        continue;
                    }
                    let d = if grid.is_some() && delta.x.abs() > delta.y.abs() {
                        delta.x
                    } else {
                        delta.y
                    };
                    let notches = match unit {
                        egui::MouseWheelUnit::Line => d,
                        egui::MouseWheelUnit::Point => d / 50.,
                        egui::MouseWheelUnit::Page => d * input.viewport_rect().height() / 50.,
                    };
                    if notches.is_finite() && notches != 0. {
                        ticks.push((f64::from(notches.clamp(-2., 2.)), modifiers.shift));
                    }
                }
            }
            (input.time, input.pointer.hover_pos(), ticks)
        });
        if ticks.is_empty() {
            return false;
        }
        let hit = if let Some(grid) = grid {
            let Some(hit) = pointer.and_then(|p| ClipSet::hit(&clips.visible(grid), p)) else {
                return false;
            };
            Some(hit.note.id)
        } else {
            None
        };
        let targets = match hit {
            Some(note) if !self.selected_notes.contains(&note) => vec![note],
            _ => self.selected_notes.iter().copied().collect(),
        };
        let mut values: Vec<_> =
            ClipSet::unique_notes(targets.into_iter().filter_map(|id| clips.note(id)))
                .map(|note| (note.id, number(&note.data()["velocity"], 1.0)))
                .collect();
        if values.is_empty() {
            return false;
        }
        let stamp = clips.active.target.session.stamp();
        let wheel = self.velocity_wheel.get_or_insert(VelocityWheel {
            start: stamp,
            expected: stamp,
            last: now,
            grid_carry: 0.,
            readout_carry: 0.,
        });
        wheel.last = now;
        let carry = if grid.is_some() {
            &mut wheel.grid_carry
        } else {
            &mut wheel.readout_carry
        };
        for (notches, shift) in ticks {
            let notches = if grid.is_some() {
                notches * f64::from(self.clip_panel.wheel_quarters.min(8)) / 4.
            } else {
                notches
            };
            *carry += if grid.is_some() && self.velocity_wheel_reversed {
                -notches
            } else {
                notches
            };
            let mut steps = (*carry + carry.signum() * 1e-9).trunc();
            *carry -= steps;
            if grid.is_none() {
                if shift {
                    steps *= 10.;
                }
                // The selection readout stops the whole group at the first limit.
                for &(_, value) in &values {
                    let midi = (value * 127.).round_ties_even();
                    steps = steps.clamp((1. - midi).min(0.), (127. - midi).max(0.));
                }
            }
            if steps != 0. {
                for (_, value) in &mut values {
                    *value = ((*value * 127.).round_ties_even() + steps).clamp(1., 127.) / 127.;
                }
            }
        }
        values.retain(|&(id, v)| {
            clips
                .note(id)
                .is_some_and(|note| number(&note.data()["velocity"], 1.) != v)
        });
        if !values.is_empty() {
            out.push(Command::WheelNoteVelocity {
                start: wheel.start,
                values,
            });
            wheel.expected.revision += 1;
        }
        ui.input_mut(|input| {
            input.raw_scroll_delta = egui::Vec2::ZERO;
            input.smooth_scroll_delta = egui::Vec2::ZERO;
        });
        true
    }
}
