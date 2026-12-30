// SPDX-License-Identifier: AGPL-3.0-only
// EQ-3 graph value entry follows Nota at ea4778c2.
// Copyright (c) 2026 Nota DAW Team and contributors. See AUTHORS.

use eframe::egui::{self, Pos2, Rect, Ui};

use super::super::{Plot, compact::Controls};
use super::{Panel, crossover_norm, fraction};
pub(super) use crate::devices_editor::parameters::graph_entry::option_clicked;
use crate::devices_editor::parameters::graph_entry::{self, Edit, Field};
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

    fn center(&self, handle: Handle) -> Pos2 {
        let [low, high] = self.edges();
        match handle {
            Handle::Crossover(i) => egui::pos2([low, high][i], self.plot.bottom() + 8.5),
            Handle::Band(i) => {
                let edges = [self.plot.left(), low, high, self.plot.right()];
                egui::pos2((edges[i] + edges[i + 1]) * 0.5, self.plot.top() + 21.0)
            }
        }
    }

    fn value(&self, handle: Handle, typed: f64) -> f64 {
        match handle {
            Handle::Crossover(i) => crossover_norm(i, typed, self.authored),
            Handle::Band(_) => (typed + self.offset) / 30.0,
        }
    }

    pub(super) fn show(&self, ui: &mut Ui, panel: &mut Panel<'_>, plot: &Plot) {
        let hit = plot
            .response
            .interact_pointer_pos()
            .and_then(|p| self.hit(p))
            .and_then(|h| ORDER.iter().position(|&entry| entry == h));
        let fields = ORDER.map(|handle| Field {
            label: handle.label(),
            center: self.center(handle),
            initial: match handle {
                Handle::Crossover(i) => format!("{:.0} Hz", self.authored[i]),
                Handle::Band(i) => format!("{:+.1} dB", 30.0 * panel.value(i) - self.offset),
            },
        });
        let stamp = panel.stamp;
        let controls = Controls::new(panel);
        let lanes = ORDER.map(|handle| controls.lane(ui, panel, handle.index()));
        let changed = graph_entry::show_automated(
            ui,
            &plot.response,
            (panel.card.id, stamp),
            self.rect,
            &fields,
            (hit, &lanes),
            |slot, edit| {
                let handle = ORDER[slot];
                let count = panel.commands.len();
                let value = match edit {
                    Edit::Type(text) => parse_parameter_quantity(text, handle.unit()),
                    Edit::Reset => Some(match handle {
                        Handle::Crossover(i) => [250.0, 2500.0][i],
                        Handle::Band(i) => {
                            panel.set(3 + i, 0.0);
                            0.0
                        }
                    }),
                };
                if let Some(value) = value {
                    panel.set(handle.index(), self.value(handle, value));
                }
                panel.commands.len() != count
            },
        );
        if let Some(owner) = changed {
            plot.carry_new_press(ui, stamp, owner);
        }
    }
}
