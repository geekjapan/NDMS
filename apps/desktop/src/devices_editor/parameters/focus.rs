// SPDX-License-Identifier: AGPL-3.0-only
// Reading order follows Nota ValueEntry.Step at ea4778c2.
// Copyright (c) 2026 Nota DAW Team and contributors. See AUTHORS.

use eframe::egui::{self, Id, Key, Modifiers, Rect, Ui};
use ndms_session::{DeviceId, Stamp};

#[derive(Clone, Copy)]
pub(in crate::devices_editor) struct Scope {
    id: Id,
    pub(super) stamp: Option<Stamp>,
}

#[derive(Clone, Copy)]
struct Host {
    id: Id,
    bounds: Rect,
    fields: usize,
}

#[derive(Default, Clone)]
struct Order {
    pass: u64,
    previous: Vec<Host>,
    current: Vec<Host>,
}

impl Scope {
    pub(in crate::devices_editor) fn new(ui: &Ui, device: DeviceId, stamp: Stamp) -> Self {
        Self {
            id: Id::new((
                "card-fields",
                ui.ctx().viewport_id(),
                ui.layer_id(),
                device,
                stamp.generation,
            )),
            stamp: Some(stamp),
        }
    }

    pub(super) fn local(ui: &Ui) -> Self {
        Self {
            id: ui.id().with("local-fields"),
            stamp: None,
        }
    }

    pub(in crate::devices_editor) fn register(self, ui: &Ui, id: Id, bounds: Rect, fields: usize) {
        if fields == 0 || !ui.is_enabled() {
            return;
        }
        let pass = ui.ctx().cumulative_pass_nr();
        ui.data_mut(|d| {
            let order = d.get_temp_mut_or_default::<Order>(self.id);
            if order.pass != pass {
                std::mem::swap(&mut order.previous, &mut order.current);
                order.current.clear();
                order.pass = pass;
            }
            order.current.push(Host { id, bounds, fields });
        });
    }

    pub(in crate::devices_editor) fn focus(self, ui: &Ui, id: Id) -> Option<usize> {
        if !ui.is_enabled() {
            return None;
        }
        let key = self.id.with(id);
        let frame = ui.ctx().cumulative_frame_nr();
        ui.data_mut(|d| {
            let (owner, at, index) = d.get_temp::<(Option<Stamp>, u64, usize)>(key)?;
            if at == frame {
                return None;
            }
            d.remove::<(Option<Stamp>, u64, usize)>(key);
            (owner == self.stamp && at + 1 == frame).then_some(index)
        })
    }

    pub(in crate::devices_editor) fn step(
        self,
        ui: &Ui,
        id: Id,
        sub: usize,
        direction: isize,
        changed: bool,
    ) {
        // The previous pass includes controls below and to the right of the active one.
        let mut hosts = ui
            .data(|d| d.get_temp::<Order>(self.id))
            .unwrap_or_default()
            .previous;
        hosts.sort_by(|a, b| a.bounds.top().total_cmp(&b.bounds.top()));
        let mut row = hosts.as_mut_slice();
        while let Some(first) = row.first() {
            let top = first.bounds.top();
            let height = first.bounds.height();
            let len = row
                .iter()
                .take_while(|host| {
                    host.bounds.top() - top <= host.bounds.height().min(height) * 0.5
                })
                .count();
            let (same, rest) = row.split_at_mut(len);
            same.sort_by(|a, b| a.bounds.left().total_cmp(&b.bounds.left()));
            row = rest;
        }
        let fields: Vec<_> = hosts
            .iter()
            .flat_map(|h| (0..h.fields).map(|i| (h.id, i)))
            .collect();
        let Some(i) = fields.iter().position(|&field| field == (id, sub)) else {
            return;
        };
        let (target, index) =
            fields[(i as isize + direction).rem_euclid(fields.len() as isize) as usize];
        let owner = self.stamp.map(|s| Stamp {
            revision: s.revision.saturating_add(u64::from(changed)),
            ..s
        });
        let frame = ui.ctx().cumulative_frame_nr();
        ui.data_mut(|d| d.insert_temp(self.id.with(target), (owner, frame, index)));
        ui.ctx().request_repaint();
    }
}

pub(in crate::devices_editor) fn direction(input: &mut egui::InputState) -> Option<isize> {
    if input.consume_key(Modifiers::SHIFT, Key::Tab) {
        Some(-1)
    } else if input.consume_key(Modifiers::NONE, Key::Tab) {
        Some(1)
    } else {
        None
    }
}
