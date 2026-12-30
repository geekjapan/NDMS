// SPDX-License-Identifier: AGPL-3.0-only
//! A chain's devices from left to right (RackCard.Chains.cs:478-548 at ea4778c2).

use std::hash::Hash;

use eframe::egui::{
    self, Rect, ScrollArea, Sense, Shape, Stroke, Ui, collapsing_header::CollapsingState, vec2,
};
use ndms_session::DeviceKind;

use super::{ChildDetails, collapse_title};
use crate::{browser::device_drop, devices_editor::row, theme};

const GAP: f32 = 3.0;
/// The width of a closed card (RcCompactWidth).
const CLOSED: f32 = 96.0;
/// An open one shows its controls in place, as wide as a small card of the device row.
const OPEN: f32 = 260.0;

/// Draws the cards beside each other, or under each other in the Inspector.
/// `cards` learns whether they are in a lane.
pub(super) fn show(ui: &mut Ui, id: impl Hash, cards: impl FnOnce(&mut Ui, bool)) {
    if row::is_narrow(ui) {
        cards(ui, false);
        return;
    }
    ScrollArea::horizontal()
        .id_salt(("rack-lane", id))
        .auto_shrink([false, true])
        .show(ui, |ui| {
            ui.horizontal_top(|ui| {
                ui.spacing_mut().item_spacing.x = GAP;
                cards(ui, true);
            });
        });
}

pub(super) fn card(
    ui: &mut Ui,
    in_lane: bool,
    slot: usize,
    child: &ChildDetails,
    add: impl FnOnce(&mut Ui),
) {
    if !in_lane {
        ui.push_id(slot, add);
        return;
    }
    let view = ui.clip_rect().width();
    if slot > 0 {
        chevron(ui);
    }
    ui.push_id(slot, |ui| {
        ui.vertical(|ui| {
            let id = match child.address {
                Some(address) if address.kind == DeviceKind::Instrument => {
                    let title = collapse_title(ui, &child.name);
                    ui.make_persistent_id(egui::Id::new(title.text()))
                }
                _ => ui.make_persistent_id("rack-child-header"),
            };
            let open = CollapsingState::load(ui.ctx(), id).is_some_and(|state| state.is_open());
            // A rack in a chain has a lane of its own.
            ui.set_width(match (open, child.rack.is_some()) {
                (false, _) => CLOSED,
                (true, false) => OPEN.min(view),
                (true, true) => view,
            });
            add(ui);
        });
    });
}

fn chevron(ui: &mut Ui) {
    let height = ui.spacing().interact_size.y;
    let (rect, _) = ui.allocate_exact_size(vec2(8.0, height), Sense::hover());
    let tip = rect.center() + vec2(1.5, 0.0);
    let points = [tip - vec2(3.0, 3.0), tip, tip - vec2(3.0, -3.0)];
    let ink = theme::role_color("TextDisabled", theme::color(theme::SUBTLE));
    ui.painter()
        .add(Shape::line(points.into(), Stroke::new(1.2, ink)));
}

/// Where a dragged device would land beside this card (RackCard.Clipboard.cs:231-256).
pub(super) fn insertion_line(ui: &Ui, card: Rect, in_lane: bool, after: bool) {
    device_drop::insertion_line(ui, card, GAP, !in_lane, after);
}
