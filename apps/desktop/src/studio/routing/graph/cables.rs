// SPDX-License-Identifier: AGPL-3.0-only
// Cable picking adapted from Nota ModularView.EdgeLayer at ea4778c2.
// Copyright (c) 2026 Nota DAW Team and contributors.

use eframe::egui::{
    self, Color32, Pos2, Rect, Response, Sense, Stroke, Ui, epaint::CubicBezierShape,
};
use ndms_session::ProjectSession;

use super::model::{Graph, Port, Wire};
use super::{Language, Strip, StudioInput};
use crate::settings::{Preferences, Shortcut};

const REACH: f32 = 14.0;
const SEGMENTS: usize = 40;

/// A route as it is drawn. A CV route also needs its place among the links of its owner.
#[derive(Clone, Copy, Hash, PartialEq)]
struct Key {
    from: Port,
    to: Port,
    cv: Option<(usize, Option<usize>, usize)>,
}

impl Key {
    fn of(wire: &Wire) -> Self {
        Self {
            from: wire.from,
            to: wire.to,
            cv: wire.cv.as_ref().map(|link| {
                let source = link.identity.source().map(|source| source.parameter);
                (link.index, source, link.identity.target().parameter)
            }),
        }
    }
}

pub(super) struct Cable<'a> {
    pub(super) wire: &'a Wire,
    curve: CubicBezierShape,
}

impl<'a> Cable<'a> {
    pub(super) fn new(wire: &'a Wire, from: Pos2, to: Pos2) -> Self {
        Self {
            wire,
            curve: curve(from, to, Stroke::NONE),
        }
    }

    pub(super) fn draw(&self, painter: &egui::Painter, stroke: Stroke) {
        let mut curve = self.curve.clone();
        curve.stroke = stroke.into();
        painter.add(curve);
    }

    fn distance(&self, point: Pos2) -> f32 {
        let mut from = self.curve.points[0];
        let mut nearest = f32::INFINITY;
        for step in 1..=SEGMENTS {
            let to = self.curve.sample(step as f32 / SEGMENTS as f32);
            let segment = to - from;
            let along = (point - from).dot(segment) / segment.length_sq().max(f32::EPSILON);
            let closest = from + segment * along.clamp(0.0, 1.0);
            nearest = nearest.min(closest.distance(point));
            from = to;
        }
        nearest
    }
}

pub(super) fn curve(from: Pos2, to: Pos2, stroke: Stroke) -> CubicBezierShape {
    let bend = egui::vec2((to.x - from.x).abs().mul_add(0.45, 25.0), 0.0);
    CubicBezierShape::from_points_stroke(
        [from, from + bend, to - bend, to],
        false,
        Color32::TRANSPARENT,
        stroke,
    )
}

/// The clicked cable. It keeps the keyboard focus, so the delete key acts on it and on nothing else.
#[derive(Default)]
pub(super) struct Selection {
    selected: Option<Key>,
}

/// What the pointer and the keyboard did to the cables in one frame.
pub(super) struct Shown<'a> {
    response: Response,
    hot: [Option<Key>; 2],
    selected: Option<&'a Wire>,
    opened: bool,
    pub(super) delete: bool,
}

impl Selection {
    /// Senses the canvas behind the nodes. `covered` tells where a node hides the cables.
    pub(super) fn sense<'a>(
        &mut self,
        ui: &Ui,
        canvas: Rect,
        scale: f32,
        (graph, cables): (&Graph, &[Cable<'a>]),
        covered: impl Fn(Pos2) -> bool,
        keys: Option<&Preferences>,
    ) -> Shown<'a> {
        let find = |key: Option<Key>| {
            cables
                .iter()
                .map(|cable| cable.wire)
                .find(|wire| Some(Key::of(wire)) == key)
        };
        // Only a selected cable takes part in keyboard navigation.
        let sense = if find(self.selected).is_some() {
            Sense::click()
        } else {
            Sense::CLICK
        };
        let response = ui.interact(canvas, ui.id().with("routing-cables"), sense);
        let pick = |point: Pos2| {
            let reach = REACH / scale;
            cables
                .iter()
                .filter(|_| !covered(point))
                .map(|cable| (cable.wire, cable.distance(point)))
                .filter(|&(_, distance)| distance < reach)
                .min_by(|a, b| a.1.total_cmp(&b.1))
                .map(|(wire, _)| wire)
        };
        let clicked = response.clicked_by(egui::PointerButton::Primary);
        let mut opened = false;
        if clicked {
            let picked = response.interact_pointer_pos().and_then(pick);
            opened = picked.is_some();
            self.selected = picked.map(Key::of);
            if opened {
                response.request_focus();
            } else {
                response.surrender_focus();
            }
        } else if !response.has_focus() {
            self.selected = None;
        }
        let selected = find(self.selected);
        if let Some(wire) = selected {
            response.widget_info(|| {
                egui::WidgetInfo::labeled(egui::WidgetType::Button, true, title(graph, wire))
            });
        }
        let hovered = response.hover_pos().and_then(pick);
        let response = if let Some(wire) = hovered {
            response
                .on_hover_cursor(egui::CursorIcon::PointingHand)
                .on_hover_text_at_pointer(title(graph, wire))
        } else {
            response
        };
        Shown {
            hot: [hovered.map(Key::of), selected.map(Key::of)],
            selected,
            opened,
            delete: selected.is_some()
                && !clicked
                && ui.is_enabled()
                && keys.is_some_and(|keys| {
                    ui.input_mut(|input| keys.consume(input, Shortcut::EditDelete))
                }),
            response,
        }
    }
}

impl<'a> Shown<'a> {
    pub(super) fn hot(&self, wire: &Wire) -> bool {
        self.hot.contains(&Some(Key::of(wire)))
    }

    pub(super) fn popup(&self, inspect: impl FnOnce(&mut Ui, &'a Wire)) {
        let Some(wire) = self.selected else { return };
        egui::Popup::from_response(&self.response)
            .id(self.response.id.with(Key::of(wire)))
            .open_memory(self.opened.then_some(egui::SetOpenCommand::Bool(true)))
            .at_pointer_fixed()
            .close_behavior(egui::PopupCloseBehavior::CloseOnClickOutside)
            .show(|ui| inspect(ui, wire));
    }

    pub(super) fn selected(&self) -> Option<&'a Wire> {
        self.selected
    }
}

fn title(graph: &Graph, wire: &Wire) -> String {
    let name = |(id, _): Port| {
        graph
            .nodes
            .iter()
            .find(|node| node.id == id)
            .map_or("", |node| node.title.as_str())
    };
    format!("{} → {}", name(wire.from), name(wire.to))
}

/// An audio route, or a connection that the order of the devices fixes.
pub(super) fn inspect(
    ui: &mut Ui,
    session: &ProjectSession,
    strips: &[Strip<'_>],
    (graph, wire): (&Graph, &Wire),
    language: Language,
    input: &mut StudioInput,
) {
    ui.strong(title(graph, wire));
    let Some(command) = graph.command(session, strips, wire.from, wire.to, false) else {
        ui.label(match language {
            Language::English => "The device order fixes this connection.",
            Language::Japanese => "この接続はデバイスの並び順で決まります。",
        });
        return;
    };
    let disconnect = match language {
        Language::English => "Disconnect",
        Language::Japanese => "切断",
    };
    if ui.button(disconnect).clicked() {
        input.commands.push(command);
        ui.close();
    }
}
