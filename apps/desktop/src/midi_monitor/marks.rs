// SPDX-License-Identifier: AGPL-3.0-only
// Marks follow Nota's ControllerFocusOverlay.cs, ArrangementView.ControllerBank.cs and
// MainWindow.Controllers.cs at ea4778c2.
// Copyright (c) 2026 Nota DAW Team and contributors.

//! What a hardware controller is on, drawn where the user looks for it. The poll works the
//! marks out once per frame. Each control, card and track row then looks itself up.

use std::sync::Arc;

use eframe::egui::{self, Context, Id, Pos2, Rect, Response, Stroke, StrokeKind, Ui, pos2, vec2};
use ndms_remote::{ControllerFocus, KnobTarget};
use ndms_session::{AutomationTarget, DeviceId, ProjectSession, TrackId};

use super::card_learn::{OnScreen, control as learn, outline};
use super::{
    Controller, DeviceKnob, Monitor, hosted,
    mapping::{Parameter, current, tracks},
    profiles::{Mode, Target},
    surface::{master, send_level},
};
use crate::{
    devices_editor::RackChild,
    settings::Translation,
    theme::{AMBER, INK, MUTED, PANEL, RadiusStep, color, numeric, radius, role_color},
};

const MARKS: &str = "controller-focus-marks";
const BANK: usize = 8;

/// A control whose hardware has not reached its value yet.
#[derive(PartialEq)]
struct Waiting {
    target: Target,
    hardware: f64,
    value: Option<f64>,
}

#[derive(PartialEq)]
struct Card {
    device: DeviceId,
    page: String,
}

/// What the lead controller's knobs are on.
#[derive(PartialEq)]
pub(crate) struct Readout {
    focus: ControllerFocus,
    track: String,
    tracks: usize,
    pages: usize,
}

#[derive(Default, PartialEq)]
struct Marks {
    readout: Option<Arc<Readout>>,
    card: Option<Card>,
    knobs: Vec<Option<Target>>,
    waiting: Vec<Waiting>,
    bank: Vec<TrackId>,
}

impl Readout {
    pub(crate) fn text(&self, translation: &Translation) -> String {
        let controller = &self.focus.controller;
        let (mode, origin) = match &self.focus.target {
            KnobTarget::Device { track: None, .. } => {
                return format!("{controller} · {}", translation.text("No track"));
            }
            KnobTarget::Device { device: None, .. } => {
                let none = translation.text("No device");
                return format!("{controller} · {} · {none}", self.track);
            }
            KnobTarget::Device {
                device: Some((_, device)),
                page,
                ..
            } => {
                let mut text = format!("{controller} · {} · {device}", self.track);
                if self.pages > 1 {
                    let page = page.min(&(self.pages - 1)) + 1;
                    text.push_str(&format!(" · {page} / {}", self.pages));
                }
                return text;
            }
            KnobTarget::Volume { origin } => (Mode::Volume, origin),
            KnobTarget::Pan { origin } => (Mode::Pan, origin),
            KnobTarget::Send { origin, bus } => (Mode::Send(*bus), origin),
        };
        let first = (*origin).min(self.tracks.saturating_sub(1));
        format!(
            "{controller} · {} {}–{}",
            translation.text(mode.label()),
            (first + 1).min(self.tracks),
            (first + BANK).min(self.tracks),
        )
    }

    fn device(&self) -> Option<(TrackId, DeviceId)> {
        match &self.focus.target {
            KnobTarget::Device { track, device, .. } => Some(((*track)?, device.as_ref()?.0)),
            _ => None,
        }
    }

    fn mode(&self) -> Mode {
        match self.focus.target {
            KnobTarget::Device { .. } => Mode::Device,
            KnobTarget::Volume { .. } => Mode::Volume,
            KnobTarget::Pan { .. } => Mode::Pan,
            KnobTarget::Send { bus, .. } => Mode::Send(bus),
        }
    }
}

impl Controller {
    /// The tracks that its strips count through. A surface follows the order on screen.
    fn strips(&self, session: &ProjectSession) -> Vec<TrackId> {
        if self.profile.protocol().is_some() {
            return self.surface_track_order.clone();
        }
        (0..tracks(session).len())
            .filter_map(|index| session.track_id(index))
            .collect()
    }
}

impl Monitor {
    pub(crate) fn publish_marks(&self, ctx: &Context, app: &crate::Desktop) {
        let marks = app
            .workspace
            .as_ref()
            .filter(|_| self.active().next().is_some())
            .map(|workspace| Arc::new(self.marks(workspace, &app.device_editor)));
        // The poll follows the drawing, so a change is on screen with the next frame.
        if self::marks(ctx) != marks {
            ctx.data_mut(|data| data.insert_temp(Id::new(MARKS), marks));
            ctx.request_repaint();
        }
    }

    fn marks(
        &self,
        workspace: &crate::Workspace,
        editor: &crate::devices_editor::DeviceEditor,
    ) -> Marks {
        let session = &workspace.session;
        let knobs = super::focused_knobs(editor, workspace);
        let mut marks = Marks::default();
        if let Some(focus) = self.remote_focus(session, workspace.selected_track(), editor) {
            let lead = self.active().find(|c| c.profile.has_knobs());
            marks.readout = Some(Arc::new(Readout {
                track: match focus.target {
                    KnobTarget::Device {
                        track: Some(track), ..
                    } => track_name(session, track),
                    _ => String::new(),
                },
                tracks: lead.map_or(0, |lead| lead.strips(session).len()),
                pages: lead.map_or(0, |lead| lead.page_at(session, &knobs).count),
                focus,
            }));
        }
        let on_device = self
            .active()
            .find(|c| c.profile.has_knobs() && c.profile.knob_mode() == Mode::Device);
        if let Some(controller) = on_device
            && let Some(track) = workspace.selected_track()
            && let Some((device, _)) = editor.hardware_focus_name(session, track)
        {
            let page = controller.page_at(session, &knobs);
            let mut text = format!("{} / {}", page.index + 1, page.count.max(1));
            if !page.name.is_empty() {
                text.push_str(&format!(" · {}", page.name));
            }
            marks.card = Some(Card { device, page: text });
            marks.knobs = page.knobs.iter().map(DeviceKnob::key).collect();
        }
        for controller in self.active() {
            let waiting = controller.profile.waiting();
            marks
                .waiting
                .extend(
                    waiting
                        .chain(controller.surface.waiting())
                        .map(|(target, hardware)| Waiting {
                            target,
                            hardware,
                            value: position(session, &knobs, target),
                        }),
                );
            if controller.profile.has_faders() {
                let strips = controller.strips(session);
                let origin = controller.profile.bank_origin(session);
                marks
                    .bank
                    .extend(strips.into_iter().skip(origin).take(BANK));
            }
        }
        marks
    }

    fn set_knob_mode(&mut self, mode: Mode) {
        for controller in self.active_mut() {
            if controller.profile.has_knobs() {
                controller.profile.set_mode(mode);
                controller.surface.reset_pickup();
            }
        }
    }
}

fn track_name(session: &ProjectSession, track: TrackId) -> String {
    let index = session.track_index(track);
    let name = index.and_then(|index| tracks(session)[index]["name"].as_str());
    name.unwrap_or_default().to_owned()
}

/// Where the value is on the travel of the hardware control.
fn position(session: &ProjectSession, knobs: &[DeviceKnob], target: Target) -> Option<f64> {
    match target {
        Target::Track(track, parameter) => current(session, track, parameter),
        Target::Send(track, bus) => send_level(session, track, bus).map(|level| level / 2.0),
        Target::Master => Some(master(session)),
        _ => knobs
            .iter()
            .find(|knob| knob.key() == Some(target))?
            .normalized(),
    }
}

fn marks(ctx: &Context) -> Option<Arc<Marks>> {
    ctx.data(|data| data.get_temp::<Option<Arc<Marks>>>(Id::new(MARKS)))
        .flatten()
}

fn describe(ctx: &Context, id: Id, text: &str) {
    ctx.accesskit_node_builder(id, |node| {
        let known = node.description().map(|known| format!("{known} · {text}"));
        node.set_description(known.unwrap_or_else(|| text.to_owned()));
    });
}

pub(crate) fn readout(ctx: &Context) -> Option<Arc<Readout>> {
    marks(ctx)?.readout.clone()
}

/// The transport bar's chip. It names what the knobs are on and changes their mode.
pub(crate) fn chip(ui: &mut Ui, app: &mut crate::Desktop, readout: &Readout, in_menu: bool) {
    let preview = app.settings.preview();
    let translation = preview.translation();
    let returns = app.workspace.as_ref().map_or(0, |workspace| {
        let tracks = tracks(&workspace.session).iter();
        tracks.filter(|node| node["type"] == 2).count().min(4) as u8
    });
    let mut mode = None;
    let mut show = false;
    let response = chip_button(ui, &readout.text(&translation), |ui| {
        if readout.device().is_some() {
            show = ui.button(translation.text("Show device")).clicked();
            ui.separator();
        }
        for choice in [Mode::Device, Mode::Volume, Mode::Pan]
            .into_iter()
            .chain((0..returns).map(Mode::Send))
        {
            let label = translation.text(choice.label());
            if ui.radio(choice == readout.mode(), label).clicked() {
                mode = Some(choice);
            }
        }
        if show || mode.is_some() {
            ui.close();
        }
    });
    if !in_menu {
        response.on_hover_text(translation.text("Click to change what the controller knobs move."));
    }
    if let Some(mode) = mode {
        app.midi_monitor.set_knob_mode(mode);
    }
    if show && let Some((track, device)) = readout.device() {
        if let Some(workspace) = &app.workspace {
            let stamp = workspace.session.stamp();
            app.device_editor
                .select_palette_device(stamp, track, device);
        }
        app.show_devices_detail();
    }
    if mode.is_some() || show {
        ui.ctx().request_repaint();
    }
}

pub(crate) fn chip_button(ui: &mut Ui, text: &str, menu: impl FnOnce(&mut Ui)) -> Response {
    let inner = ui.scope(|ui| {
        ui.set_max_width(ui.available_width().min(320.0));
        ui.style_mut().wrap_mode = Some(egui::TextWrapMode::Truncate);
        let response = ui.menu_button(text, menu).response;
        response.widget_info(|| egui::WidgetInfo::labeled(egui::WidgetType::Button, true, text));
        response
    });
    inner.inner
}

/// Number the control that a knob is on, and show where hardware is that has not caught it.
pub(crate) fn control(ui: &Ui, response: &Response, target: AutomationTarget) {
    let target = match target {
        AutomationTarget::Volume { track } => Target::Track(track, Parameter::Gain),
        AutomationTarget::Pan { track } => Target::Track(track, Parameter::Pan),
        AutomationTarget::Send { track, bus } => Target::Send(track, bus),
        AutomationTarget::MasterVolume => Target::Master,
        AutomationTarget::Device { device, param } => Target::Device {
            id: device,
            index: param,
        },
        _ => return,
    };
    learn(ui, response, OnScreen::Known(target));
    mark(ui, response, |known| known == target);
}

/// MacroPanel.cs 168.
pub(crate) fn rack_macro(ui: &Ui, response: &Response, rack: DeviceId, index: usize) {
    let target = Target::Macro { rack, index };
    learn(ui, response, OnScreen::Known(target));
    mark(ui, response, |known| known == target);
}

pub(crate) fn rack_child(ui: &Ui, response: &Response, child: RackChild, index: usize) {
    mark(ui, response, |known| {
        known == Target::Child { child, index }
    });
}

/// PluginCard.cs 448.
pub(crate) fn hosted(ui: &Ui, response: &Response, address: hosted::Address, name: &str) {
    let target = Target::Hosted(address);
    if outline(ui, response, OnScreen::Known(target)) {
        hosted::learn(ui, address, name);
    }
    mark(ui, response, |known| known == target);
}

/// The Mute button of a track, or its Solo button. MixerView.cs 1190 and 1191.
pub(crate) fn mute(ui: &Ui, response: &Response, track: TrackId, solo: bool) {
    let parameter = if solo {
        Parameter::Solo
    } else {
        Parameter::Mute
    };
    learn(
        ui,
        response,
        OnScreen::Known(Target::Track(track, parameter)),
    );
}

/// MixerView.Cue.cs 112.
pub(crate) fn cue_level(ui: &Ui, response: &Response) {
    learn(ui, response, OnScreen::CueLevel);
}

pub(crate) fn send(ui: &Ui, response: &Response, track: TrackId, bus: usize) {
    control(
        ui,
        response,
        AutomationTarget::Send {
            track,
            bus: bus as u8,
        },
    );
}

fn mark(ui: &Ui, response: &Response, is: impl Fn(Target) -> bool) {
    let Some(marks) = marks(ui.ctx()) else {
        return;
    };
    let knob = marks
        .knobs
        .iter()
        .position(|target| target.is_some_and(&is));
    let waiting = marks.waiting.iter().find(|waiting| is(waiting.target));
    if knob.is_none() && waiting.is_none() {
        return;
    }
    // A value field beside its slider or dial belongs to the control that is marked already.
    let latest = Id::new((MARKS, "latest"));
    let here = (
        ui.ctx().cumulative_pass_nr(),
        ui.ctx().viewport_id(),
        knob,
        waiting.map(|waiting| waiting.hardware.to_bits()),
    );
    if ui.data(|data| data.get_temp(latest)) == Some(here) {
        return;
    }
    ui.data_mut(|data| data.insert_temp(latest, here));
    let rect = response.rect;
    if let Some(knob) = knob {
        number(ui, rect, knob + 1, waiting.is_none());
        describe(
            ui.ctx(),
            response.id,
            &format!("Controller knob {}", knob + 1),
        );
    }
    if let Some(waiting) = waiting {
        hint(ui, rect, waiting);
        let percent = (waiting.hardware * 100.0).round();
        describe(ui.ctx(), response.id, &format!("Hardware at {percent}%"));
    }
}

fn plate(ui: &Ui, at: Pos2, text: &str, ink: egui::Color32) {
    let painter = ui.painter();
    let galley = painter.layout_no_wrap(text.to_owned(), numeric(9.0), ink);
    let rect = Rect::from_min_size(at, galley.size() + vec2(6.0, 2.0));
    painter.rect(
        rect,
        radius(RadiusStep::Fine, 3),
        color(PANEL),
        Stroke::new(1.0, role_color("AccentEdge", color(AMBER))),
        StrokeKind::Inside,
    );
    painter.galley(rect.min + vec2(3.0, 1.0), galley, ink);
}

fn number(ui: &Ui, rect: Rect, number: usize, underline: bool) {
    if underline {
        ui.painter().hline(
            rect.left() + 2.0..=rect.right() - 2.0,
            rect.bottom() + 1.0,
            Stroke::new(1.5, color(AMBER)),
        );
    }
    let ink = role_color("AccentBright", color(AMBER));
    plate(ui, rect.min - vec2(6.0, 5.0), &number.to_string(), ink);
}

/// A dial shows the hardware on its own arc. Anything else gets a rail with both positions.
fn hint(ui: &Ui, rect: Rect, waiting: &Waiting) {
    let painter = ui.painter();
    let hardware = waiting.hardware.clamp(0.0, 1.0) as f32;
    let dot = |at: Pos2| painter.circle(at, 3.0, color(PANEL), Stroke::new(1.5, color(INK)));
    if rect.height() >= 24.0 && (rect.width() - rect.height()).abs() < 2.0 {
        let angle = std::f32::consts::PI * (0.75 + hardware * 1.5);
        dot(rect.center() + egui::Vec2::angled(angle) * (rect.width() / 2.0 - 2.0));
        return;
    }
    let vertical = rect.height() > rect.width() * 1.5;
    let at = |t: f32| {
        if vertical {
            pos2(
                rect.right() + 4.0,
                egui::lerp(rect.bottom() - 2.0..=rect.top() + 2.0, t),
            )
        } else {
            pos2(
                egui::lerp(rect.left() + 2.0..=rect.right() - 2.0, t),
                rect.bottom() + 1.0,
            )
        }
    };
    painter.line_segment([at(0.0), at(1.0)], Stroke::new(1.0, color(MUTED)));
    if let Some(value) = waiting.value {
        let value = at(value.clamp(0.0, 1.0) as f32);
        let half = if vertical {
            vec2(3.0, 0.0)
        } else {
            vec2(0.0, 3.0)
        };
        painter.line_segment([value - half, value + half], Stroke::new(2.0, color(AMBER)));
    }
    dot(at(hardware));
}

/// The card that the knobs are on gets a line along its top edge and the page.
pub(crate) fn card(ui: &Ui, rect: Rect, device: DeviceId) {
    let Some(marks) = marks(ui.ctx()) else {
        return;
    };
    let Some(card) = marks.card.as_ref().filter(|card| card.device == device) else {
        return;
    };
    ui.painter().hline(
        rect.left() + 4.0..=rect.right() - 4.0,
        rect.top() + 1.0,
        Stroke::new(2.0, color(AMBER)),
    );
    let text = format!("Controller · {}", card.page);
    let ink = role_color("AccentBright", color(AMBER));
    let width = ui
        .painter()
        .layout_no_wrap(text.clone(), numeric(9.0), ink)
        .size()
        .x;
    let left = (rect.right() - width - 14.0).max(rect.left() + 4.0);
    plate(ui, pos2(left, rect.top() - 5.0), &text, ink);
}

/// Whether a controller's faders are on this track.
pub(crate) fn banked(ctx: &Context, track: TrackId) -> bool {
    marks(ctx).is_some_and(|marks| marks.bank.contains(&track))
}

pub(crate) fn track_row(ui: &Ui, header: &Response, rect: Rect, track: TrackId) {
    if banked(ui.ctx(), track) {
        let bar = Rect::from_min_max(
            pos2(rect.right() - 3.0, rect.top() + 1.0),
            pos2(rect.right() - 1.0, rect.bottom() - 1.0),
        );
        ui.painter().rect_filled(bar, 0.0, color(AMBER));
        describe(ui.ctx(), header.id, "Controller bank");
    }
}
