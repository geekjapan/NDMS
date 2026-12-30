// SPDX-License-Identifier: AGPL-3.0-only
// Cable picking adapted from Nota ModularView.EdgeLayer at ea4778c2.
// Copyright (c) 2026 Nota DAW Team and contributors.

use eframe::egui::{
    self, Color32, Pos2, Rect, Response, Sense, Stroke, Ui, epaint::CubicBezierShape,
};
use ndms_session::{Command, ProjectSession};

use super::super::{move_send, send_automated, send_gain};
use super::keys;
use super::model::{Graph, Jack, NodeId, Port, Wire, returns};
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
        } else if !response.has_focus()
            && self
                .selected
                .is_none_or(|key| !egui::Popup::is_id_open(ui.ctx(), response.id.with(key)))
        {
            // The popup keeps its cable while one of its fields has the focus.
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
                && response.has_focus()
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
            .show(|ui| {
                if self.opened {
                    crate::devices_editor::sidechain::forget_draft(ui);
                }
                inspect(ui, wire);
            });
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
        ui.label(language.text("The device order fixes this connection."));
        return;
    };
    match (wire.to.1, wire.to.0) {
        (Jack::Audio, NodeId::Input(to)) if wire.from.1 == Jack::Send => {
            if let Some(from) = strips
                .iter()
                .find(|strip| NodeId::Output(strip.id) == wire.from.0)
            {
                send(ui, from, to, strips, language, input);
            }
        }
        (Jack::Sidechain | Jack::MidiKey, id) => {
            let node = graph.nodes.iter().find(|node| node.id == id);
            if let Some(key) = node.and_then(|node| keys::Key::find(graph, session, node)) {
                input.commands.extend(key.inspect(ui, session, language));
            }
        }
        _ => (),
    }
    if ui.button(language.text("Disconnect")).clicked() {
        input.commands.push(command);
        ui.close();
    }
}

/// The return and the level of a send, after Nota ModularView.GlobalRouting.cs 203-268.
fn send(
    ui: &mut Ui,
    from: &Strip<'_>,
    to: ndms_session::TrackId,
    strips: &[Strip<'_>],
    language: Language,
    input: &mut StudioInput,
) {
    let mut buses: Vec<_> = returns(strips)
        .filter(|(id, _)| *id != from.id)
        .filter_map(|(id, bus)| Some((strips.iter().find(|strip| strip.id == id)?, bus)))
        .collect();
    buses.sort_by_key(|(_, bus)| *bus);
    let name = |strip: &Strip<'_>, bus: u8| format!("{} · {}", (b'A' + bus) as char, strip.name);
    let Some(&(target, bus)) = buses.iter().find(|(strip, _)| strip.id == to) else {
        return;
    };
    let gain = send_gain(from, bus.into());
    let caption = ui.label(language.text("Destination"));
    if send_automated(from, bus.into()) {
        // The lane belongs to this return and would stay behind.
        ui.label(format!(
            "{} · {}",
            name(target, bus),
            language.text("Automated")
        ));
    } else {
        let current = name(target, bus);
        crate::theme::menu::choices(ui, "send-destination", &current, 185.0, |ui| {
            for &(strip, other) in &buses {
                let taken = other != bus
                    && (send_gain(from, other.into()) != 0.0 || send_automated(from, other.into()));
                let choice = ui
                    .add_enabled(
                        !taken,
                        egui::Button::selectable(other == bus, name(strip, other)),
                    )
                    .on_disabled_hover_text(
                        language.text("The track already sends to this return."),
                    );
                if choice.clicked() && other != bus {
                    let pre = from.data["sendPre"][usize::from(bus)]
                        .as_bool()
                        .unwrap_or(false);
                    input
                        .commands
                        .extend(move_send(from.id, bus, other, gain, pre));
                    ui.close();
                }
            }
        })
        .labelled_by(caption.id);
    }
    let level = language.text("Send level %");
    ui.label(level);
    if let Some(level) = crate::mixer::number(ui, gain * 100.0, 0.0..=100.0, 1.0, 0, level) {
        input.commands.push(Command::SetSend {
            track: from.id,
            bus,
            value: level.clamp(0.0, 100.0) / 100.0,
        });
    }
}
