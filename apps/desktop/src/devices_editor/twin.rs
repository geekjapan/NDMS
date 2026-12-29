// SPDX-License-Identifier: AGPL-3.0-only
// Copyright (c) 2026 Nota DAW Team and contributors.
// Expression pad and matrix interactions follow Nota at ea4778c2.

use std::sync::Arc;

use eframe::egui::{self, Button, ComboBox, Id, Key, PointerButton, Sense, Stroke, Ui};
use ndms_session::{
    Command, Stamp,
    twin::{
        TWIN_ROUTE_DESTINATIONS, TWIN_ROUTE_SOURCES, TwinEdit, TwinPart, TwinRoute, TwinSide,
        TwinView,
    },
};

use super::{Card, Chain, parameters::Parameter};
use crate::theme;

mod motion;
mod parts;
mod record;
mod sequencer;
mod sound;
mod views;

#[derive(Default, Clone, Copy)]
pub(super) struct Live<'a> {
    pub scope: &'a [f32],
    pub reader: Option<(usize, &'a ndms_engine::InstrumentReadback)>,
}

/// A Twin on a rack chain, with its own program and readback.
#[derive(Clone, Copy)]
pub(super) struct Rack<'a> {
    pub program: &'a Program,
    pub live: Option<(&'a ndms_racks::RackReadback, usize)>,
}

pub(super) struct Program(TwinView);

impl Program {
    pub(super) fn read(chain: &ndms_racks::Chain) -> Option<Self> {
        let state = chain.instrument.payload.bytes();
        let state = state.filter(|bytes| !bytes.is_empty());
        TwinView::read(state).ok().map(Self)
    }
}
#[cfg(test)]
mod tests;

#[derive(Clone, Copy, Default, PartialEq)]
enum Tab {
    #[default]
    Pad,
    Osc,
    Filter,
    Env,
    Lfo,
    Matrix,
    Fx,
    Seq,
    Voice,
}

struct Controls<'a> {
    card: Card<'a>,
    chain: Chain<'a>,
    params: &'a [Parameter],
    commands: &'a mut Vec<Command>,
    program: &'a TwinView,
    rack: Option<Rack<'a>>,
}

impl<'a> Controls<'a> {
    fn actions(&self, live: Live<'a>) -> Option<&'a ndms_effects::ActionSender> {
        match self.rack {
            Some(rack) => rack.live.and_then(|(rack, i)| rack.instrument_actions(i)),
            None => live.reader.and_then(|(i, r)| r.instrument_actions(i)),
        }
    }

    /// The notes the instrument gets.
    fn input(&self, live: Live<'a>) -> Option<&'a Arc<ndms_engine::TwinInput>> {
        match self.rack {
            Some(rack) => rack.live.and_then(|(rack, i)| rack.twin_input(i)),
            None => live.reader.and_then(|(i, r)| r.twin_input(i)),
        }
    }

    fn lfo_playback(
        &self,
        live: Live<'_>,
        [part, lfo]: [usize; 2],
    ) -> Option<ndms_instruments::LfoPlayback> {
        match self.rack {
            Some(rack) => rack
                .live
                .and_then(|(rack, i)| rack.lfo_playback(i, part, lfo)),
            None => live.reader.and_then(|(i, r)| r.lfo_playback(i, part, lfo)),
        }
    }
    fn parameter(&self, id: &str) -> (usize, f64) {
        let index =
            ndms_instruments::twin_authoring::twin_parameter_index(id).expect("Twin control");
        (index, self.params[index].value())
    }

    fn set(&mut self, index: usize, value: f64) {
        self.commands.push(Command::SetDeviceParameter {
            device: self.card.id,
            index,
            value,
        });
    }

    fn edit(&mut self, edit: TwinEdit) {
        self.commands.push(Command::EditTwin {
            track: self.chain.track,
            edit,
        });
    }

    fn number(&mut self, ui: &mut Ui, id: &str, label: &str) {
        let (index, _) = self.parameter(id);
        if ui.available_size_before_wrap().x < 144. {
            ui.end_row();
        }
        ui.push_id(index, |ui| {
            ui.label(label);
            self.field(ui, index, label);
        });
    }

    /// A bare number field; returns the value it shows, which a drag moves before it is written.
    fn field(&mut self, ui: &mut Ui, index: usize, label: &str) -> f64 {
        let parameter = &self.params[index];
        let (new, response, touch) =
            super::parameters::instrument_number(ui, self.card, self.chain, parameter, label);
        if let Some(new) = new {
            self.set(index, new);
        }
        let value = touch
            .map(|(value, _)| value)
            .or(new)
            .unwrap_or(parameter.value());
        self.sides(ui, response, index, value);
        value
    }

    /// Marks the other side's value and the one that sounds between the two under a field.
    fn sides(&self, ui: &Ui, response: egui::Response, index: usize, own: f64) {
        let registration = ndms_instruments::REGISTRATIONS
            .iter()
            .find(|entry| entry.kind == KIND)
            .expect("registered Twin");
        let id = registration.parameters[index].id;
        let Some((part, rest)) = id.split_at_checked(3) else {
            return;
        };
        let (edits_b, control) = match rest.split_at_checked(2) {
            Some(("a.", control)) => (false, control),
            Some(("b.", control)) => (true, control),
            _ => return,
        };
        let bank = if edits_b { "a" } else { "b" };
        let other = self.parameter(&format!("{part}{bank}.{control}")).1;
        let [a, b] = if edits_b { [other, own] } else { [own, other] };
        let now = a + (b - a) * self.parameter(&format!("{part}morph")).1;
        let rect = response.rect;
        let mark = |value: f64, color| {
            let x = egui::lerp(rect.shrink(2.).x_range(), value as f32);
            let y = rect.bottom() - 3.0..=rect.bottom();
            ui.painter()
                .vline(x, y, Stroke::new(2., theme::color(color)));
        };
        if (other - own).abs() > 1e-4 {
            mark(other, theme::MUTED);
        }
        if (now - own).abs() > 2e-3 {
            mark(now, theme::AMBER);
        }
        let [a, b, now] = [a, b, now].map(|value| self.params[index].text(value));
        response.on_hover_text(format!("A {a} · B {b} · now {now}"));
    }

    fn toggle(&mut self, ui: &mut Ui, id: &str, label: &str) {
        let (index, value) = self.parameter(id);
        let mut checked = value >= 0.5;
        let response = ui.checkbox(&mut checked, label);
        super::parameters::instrument_control(ui, &response, self.card, self.chain, index);
        if response.changed() {
            self.set(index, f64::from(checked));
        }
    }

    fn choice(&mut self, ui: &mut Ui, id: &str, labels: &[&str]) -> usize {
        let (index, value) = self.parameter(id);
        let scale = (labels.len() - 1) as f64;
        let selected = (value * scale).round() as usize;
        let mut next = selected;
        if ui.available_size_before_wrap().x < 96. {
            ui.end_row();
        }
        let response = ComboBox::from_id_salt(id)
            .width(88.)
            .truncate()
            .selected_text(labels[selected])
            .show_ui(ui, |ui| {
                for (i, label) in labels.iter().enumerate() {
                    ui.selectable_value(&mut next, i, *label);
                }
            })
            .response;
        super::parameters::instrument_control(ui, &response, self.card, self.chain, index);
        if next != selected {
            self.set(index, next as f64 / scale);
        }
        selected
    }
}

pub(super) const KIND: i32 = 18;

/// The side the card has just turned to, for the graphs under it.
pub(super) fn turned_to(ui: &Ui, card: Card<'_>) -> Option<usize> {
    let turned = ui.data(|data| data.get_temp::<(u64, usize)>(Id::new(("twin-turned", card.id))));
    turned
        .filter(|(frame, _)| *frame == ui.ctx().cumulative_frame_nr())
        .map(|(_, side)| side)
}
const EDIT_BEAT: &str = "twin-edit-beat";

impl super::DeviceEditor {
    pub(crate) fn prepare_twin(
        &mut self,
        ctx: &egui::Context,
        beat: f64,
        presets: impl FnOnce() -> Vec<(String, ndms_session::preset::PresetPatch)>,
    ) {
        parts::prepare(ctx, presets);
        ctx.data_mut(|d| d.insert_temp(Id::new(EDIT_BEAT), beat));
        motion::begin_frame(ctx);
    }
}
const SLOTS: usize = 64;
const AXES: [&str; 3] = ["padx", "pady", "padz"];
const DEFAULT_SOURCES: &[u8] = &[1, 2, 6, 7, 13, 10, 15];
const DEFAULT_DESTINATIONS: &[u8] = &[1, 28, 23, 2, 6, 5];

pub(super) fn show(
    ui: &mut Ui,
    card: Card<'_>,
    chain: Chain<'_>,
    params: &[Parameter],
    commands: &mut Vec<Command>,
    live: Live<'_>,
) {
    match chain.session.twin_view(chain.track) {
        Ok(program) => draw(ui, card, chain, params, commands, live, (&program, None)),
        Err(error) => {
            ui.colored_label(theme::color(theme::WARNING), error.to_string());
        }
    }
}

/// The same card on a rack chain (InstrumentEdit.cs:25-83 at ea4778c2).
pub(super) fn show_in_rack(
    ui: &mut Ui,
    card: Card<'_>,
    chain: Chain<'_>,
    params: &[Parameter],
    commands: &mut Vec<Command>,
    live: Live<'_>,
    rack: Rack<'_>,
) {
    let program = &rack.program.0;
    draw(
        ui,
        card,
        chain,
        params,
        commands,
        live,
        (program, Some(rack)),
    );
}

fn draw(
    ui: &mut Ui,
    card: Card<'_>,
    chain: Chain<'_>,
    params: &[Parameter],
    commands: &mut Vec<Command>,
    live: Live<'_>,
    (program, rack): (&TwinView, Option<Rack<'_>>),
) {
    let Some(registration) = ndms_instruments::REGISTRATIONS
        .iter()
        .find(|reg| reg.kind == KIND)
    else {
        return;
    };
    if params.len() != registration.parameters.len() {
        return;
    }
    let parameter = |id: &str| {
        let index = registration.parameters.iter().position(|p| p.id == id)?;
        let value = params.get(index)?.value();
        value.is_finite().then_some((index, value.clamp(0.0, 1.0)))
    };
    let [Some(x), Some(y), Some(z)] = AXES.map(parameter) else {
        return;
    };
    let Some((view, size)) = parameter("view") else {
        return;
    };
    let Some((_, mode)) = parameter("mode") else {
        return;
    };
    let compact = size >= 0.5;
    let stamp = chain.session.stamp();
    let edit_parameter = |index, value| Command::SetDeviceParameter {
        device: card.id,
        index,
        value,
    };

    ui.push_id(("twin", card.id, stamp.generation), |ui| {
        let key = ui.id();
        let mut tab: Tab = ui
            .data(|data| data.get_temp(key.with("tab")))
            .unwrap_or_default();
        let mut side = ui
            .data(|data| data.get_temp(key.with("side")))
            .unwrap_or(TwinSide::A);
        let mut part = ui
            .data(|data| data.get_temp(key.with("part")))
            .unwrap_or(TwinPart::Lower);
        if mode < 0.25 {
            part = TwinPart::Lower;
        }

        ui.horizontal_wrapped(|ui| {
            for (label, small) in [("S", true), ("L", false)] {
                if ui
                    .selectable_label(compact == small, label)
                    .on_hover_text(if small {
                        "Small Twin editor"
                    } else {
                        "Large Twin editor"
                    })
                    .clicked()
                    && compact != small
                {
                    commands.push(edit_parameter(view, if small { 1.0 } else { 0.0 }));
                }
            }
            if !compact {
                for (page, label) in [
                    (Tab::Pad, "Pad"),
                    (Tab::Osc, "Osc"),
                    (Tab::Filter, "Filter"),
                    (Tab::Env, "Env"),
                    (Tab::Lfo, "LFO"),
                    (Tab::Matrix, "Matrix"),
                    (Tab::Fx, "FX"),
                    (Tab::Seq, "Seq"),
                    (Tab::Voice, "Voice"),
                ] {
                    ui.selectable_value(&mut tab, page, label);
                }
            }
            if mode >= 0.25 {
                ui.selectable_value(&mut part, TwinPart::Lower, "Lower");
                ui.selectable_value(&mut part, TwinPart::Upper, "Upper");
            }
            ui.selectable_value(&mut side, TwinSide::A, "A")
                .on_hover_text("Edit side A");
            ui.selectable_value(&mut side, TwinSide::B, "B")
                .on_hover_text("Edit side B");
        });
        let edited = 2 * part as usize + side as usize;
        let frame = ui.ctx().cumulative_frame_nr();
        ui.data_mut(|data| {
            if data.get_temp(key.with("edited")).unwrap_or(0) != edited {
                data.insert_temp(key.with("edited"), edited);
                data.insert_temp(Id::new(("twin-turned", card.id)), (frame, edited));
            }
            data.insert_temp(key.with("tab"), tab);
            data.insert_temp(key.with("side"), side);
            data.insert_temp(key.with("part"), part);
        });

        let prefix = if part == TwinPart::Lower { "lo" } else { "up" };
        let mut controls = Controls {
            card,
            chain,
            params,
            commands,
            program,
            rack,
        };
        ui.horizontal_wrapped(|ui| {
            controls.choice(ui, "mode", &["Single", "Layer", "Split"]);
            controls.number(ui, &format!("{prefix}.morph"), "Morph");
            views::Morph::read(&controls, live.scope, part == TwinPart::Upper)
                .show(ui, side == TwinSide::B);
            if !compact {
                parts::sides(ui, &mut controls, part);
            }
        });
        let bank = if side == TwinSide::A { "a" } else { "b" };
        if compact {
            ui.horizontal_wrapped(|ui| {
                for (id, title) in [
                    ("ldcut", "Cutoff"),
                    ("ldres", "Resonance"),
                    ("aenva", "Attack"),
                    ("aenvr", "Release"),
                ] {
                    controls.number(ui, &format!("{prefix}.{bank}.{id}"), title);
                }
            });
        }
        if matches!(tab, Tab::Osc | Tab::Filter | Tab::Env | Tab::Lfo | Tab::Fx) && !compact {
            ui.push_id((tab as u8, side as u8, part as u8), |ui| {
                sound::show(ui, &mut controls, live, tab, prefix, bank)
            });
        } else if tab == Tab::Voice && !compact {
            parts::voice(ui, &mut controls, key, prefix, bank, live.scope);
        } else if tab == Tab::Seq && !compact {
            ui.push_id((side as u8, part as u8, (mode * 2.).round() as u8), |ui| {
                sequencer::show(ui, &mut controls, live, &format!("{prefix}.{bank}."))
            });
        } else if tab == Tab::Matrix && !compact {
            match program.routes(part) {
                Ok(routes) => {
                    show_matrix(ui, stamp, side, part, &routes, |edit| controls.edit(edit));
                    sound::macros(ui, &mut controls, prefix);
                    ui.weak("Macros are sources in the matrix");
                }
                Err(error) => {
                    ui.label(
                        egui::RichText::new(error.to_string()).color(theme::color(theme::WARNING)),
                    );
                }
            }
        } else {
            let axes = [x, y, z];
            let (held, commit) = pad(ui, stamp, axes.map(|(_, value)| value));
            // The pad plays while it moves and while Z falls (TwinInstrumentCard.cs:429-432).
            for ((index, _), value) in axes.into_iter().zip(held.into_iter().flatten()) {
                let touch = Some((value, commit.is_some()));
                super::parameters::record_touch(ui, card, chain, index, touch);
            }
            let values: Vec<_> = axes
                .into_iter()
                .zip(commit.into_iter().flatten())
                .filter_map(|((index, before), after)| (before != after).then_some((index, after)))
                .collect();
            if !values.is_empty() {
                commands.push(Command::SetBuiltinDeviceParameters {
                    track: chain.track,
                    chain: card.stage,
                    device_index: card.slot,
                    values,
                });
            }
        }
    });
}

#[derive(Clone, Copy)]
struct Gesture<T> {
    stamp: Stamp,
    frame: u64,
    value: T,
}

impl<T: Clone + Send + Sync + 'static> Gesture<T> {
    fn take(ui: &Ui, id: Id, stamp: Stamp) -> Option<T> {
        let previous = ui.data_mut(|data| {
            let previous = data.get_temp::<Self>(id);
            data.remove::<Self>(id);
            previous
        })?;
        let frame = ui.ctx().cumulative_frame_nr();
        (previous.stamp == stamp
            && frame.saturating_sub(previous.frame) <= 1
            && ui.input(|i| i.focused && !i.key_pressed(Key::Escape)))
        .then_some(previous.value)
    }

    fn store(ui: &Ui, id: Id, stamp: Stamp, value: T) {
        let frame = ui.ctx().cumulative_frame_nr();
        ui.data_mut(|data| {
            data.insert_temp(
                id,
                Self {
                    stamp,
                    frame,
                    value,
                },
            )
        });
    }
}

#[derive(Clone, Copy)]
struct PadDrag {
    axes: [f64; 3],
    time: f64,
    held: bool,
}

type Axes = [f64; 3];

/// Where a drag holds the pad, and what it leaves when Z has settled.
fn pad(ui: &mut Ui, stamp: Stamp, original: Axes) -> (Option<Axes>, Option<Axes>) {
    let width = ui.available_width().clamp(1.0, 260.0);
    let (rect, response) =
        ui.allocate_exact_size(egui::vec2(width, 124.0), Sense::click_and_drag());
    let response = response.on_hover_text("Drag X/Y, hold for Z. Double-click or Home to center.");
    let id = ui.id().with("pad-drag");
    let mut drag = Gesture::<PadDrag>::take(ui, id, stamp);
    let (now, pressed, released, pointer, fine) = ui.input(|input| {
        (
            input.time,
            input.pointer.button_pressed(PointerButton::Primary),
            input.pointer.button_released(PointerButton::Primary),
            input.pointer.latest_pos(),
            input.modifiers.shift,
        )
    });
    let down = response.is_pointer_button_down_on()
        && ui.input(|input| input.pointer.primary_down() && input.focused);
    if down && pressed {
        response.request_focus();
        let axes = drag.map_or(original, |drag| drag.axes);
        drag = Some(PadDrag {
            axes,
            time: now,
            held: true,
        });
    }

    let xy = |pos: egui::Pos2, z| {
        [
            f64::from(((pos.x - rect.left()) / rect.width()).clamp(0.0, 1.0)),
            f64::from(1.0 - ((pos.y - rect.top()) / rect.height()).clamp(0.0, 1.0)),
            z,
        ]
    };
    let click = response.clicked_by(PointerButton::Primary);
    let mut dragged = None;
    let mut commit = None;
    if response.double_clicked_by(PointerButton::Primary) && (drag.is_some() || pressed) {
        commit = Some([0.5, 0.5, original[2]]);
    } else if click
        && pressed
        && drag.is_none()
        && let Some(pos) = pointer
    {
        response.request_focus();
        commit = Some(xy(pos, original[2]));
    } else if let Some(mut drag) = drag
        && (!drag.held || down || released)
    {
        let dt = (now - drag.time).max(0.0);
        if (down || released)
            && drag.held
            && let Some(pos) = pointer
        {
            drag.axes = xy(pos, drag.axes[2]);
        }
        drag.axes[2] =
            (drag.axes[2] + if drag.held { dt / 0.5 } else { -dt / 0.25 }).clamp(0.0, 1.0);
        drag.held = down;
        drag.time = now;
        dragged = Some(drag.axes);
        if !down && drag.axes[2] == 0.0 {
            commit = Some(drag.axes);
        } else {
            Gesture::store(ui, id, stamp, drag);
            ui.ctx().request_repaint();
        }
    } else if response.has_focus() {
        let step = if fine { 0.01 } else { 0.05 };
        let mut next = original;
        ui.input_mut(|input| {
            for (key, axis, delta) in [
                (Key::ArrowLeft, 0, -step),
                (Key::ArrowRight, 0, step),
                (Key::ArrowDown, 1, -step),
                (Key::ArrowUp, 1, step),
            ] {
                if input.consume_key(input.modifiers, key) {
                    next[axis] = (next[axis] + delta).clamp(0.0, 1.0);
                }
            }
            if input.consume_key(egui::Modifiers::NONE, Key::Home) {
                next[0..2].fill(0.5);
            }
        });
        if next != original {
            commit = Some(next);
        }
    }
    let [x, y, z] = commit.or(dragged).unwrap_or(original);
    response.widget_info(|| {
        egui::WidgetInfo::labeled(
            egui::WidgetType::Other,
            true,
            format!("Expression pad. X {x:.2}, Y {y:.2}, Z {z:.2}"),
        )
    });

    let painter = ui.painter().with_clip_rect(rect.intersect(ui.clip_rect()));
    painter.rect_filled(rect, 4.0, theme::color(theme::WELL));
    let grid = Stroke::new(1.0, theme::color(theme::LINE));
    painter.hline(rect.x_range(), rect.center().y, grid);
    painter.vline(rect.center().x, rect.y_range(), grid);
    let point = rect.left_bottom() + egui::vec2(rect.width() * x as f32, -rect.height() * y as f32);
    let accent = ui.visuals().selection.bg_fill;
    if z > 0.0 {
        painter.circle_stroke(point, 7.0 + 12.0 * z as f32, Stroke::new(1.5, accent));
    }
    painter.circle_filled(
        point,
        5.0,
        if down || z > 0.0 {
            accent
        } else {
            theme::color(theme::INK)
        },
    );
    if response.has_focus() {
        painter.rect_stroke(
            rect,
            4.0,
            Stroke::new(1.0, accent),
            egui::StrokeKind::Inside,
        );
    }
    ui.horizontal_wrapped(|ui| {
        for (name, value) in [("X", 2.0 * x - 1.0), ("Y", 2.0 * y - 1.0), ("Z", z)] {
            ui.label(theme::secondary(format!("{name} {:+.0}%", value * 100.0)));
        }
    });
    (dragged, commit)
}

fn show_matrix(
    ui: &mut Ui,
    stamp: Stamp,
    side: TwinSide,
    part: TwinPart,
    routes: &[TwinRoute],
    mut edit: impl FnMut(TwinEdit),
) {
    let label = if side == TwinSide::A { "A" } else { "B" };
    ui.label(format!("Side {label} · {} / {SLOTS} routes", routes.len()));
    let used_sources = || routes.iter().map(|route| route.source);
    let used_destinations = || routes.iter().map(|route| route.destination);
    let key = ui.id().with(("matrix-axes", part as u8));
    let spacing = ui.spacing().item_spacing.x;
    let count = ((ui.available_width() - 98.0) / (82.0 + spacing))
        .floor()
        .clamp(1.0, 6.0) as usize;
    let width =
        ((ui.available_width() - count as f32 * spacing) / (count + 1) as f32).clamp(1.0, 100.0);
    // The rows and columns on show, and the one of each picked last, which stays put.
    let (mut sources, mut destinations, mut kept): (Vec<u8>, Vec<u8>, [Option<u8>; 2]) =
        ui.data(|data| data.get_temp(key)).unwrap_or_default();
    let rows = unique_count(used_sources(), TWIN_ROUTE_SOURCES.len()).clamp(6, 8);
    fit_axis(
        &mut sources,
        used_sources(),
        DEFAULT_SOURCES,
        rows,
        TWIN_ROUTE_SOURCES.len(),
        kept[0],
    );
    fit_axis(
        &mut destinations,
        used_destinations(),
        DEFAULT_DESTINATIONS,
        count,
        TWIN_ROUTE_DESTINATIONS.len(),
        kept[1],
    );

    let hidden: Vec<_> = routes
        .iter()
        .copied()
        .filter(|route| {
            valid_axis(route.source, TWIN_ROUTE_SOURCES.len())
                && valid_axis(route.destination, TWIN_ROUTE_DESTINATIONS.len())
                && (!sources.contains(&route.source) || !destinations.contains(&route.destination))
        })
        .collect();
    if !hidden.is_empty() {
        ComboBox::from_id_salt("hidden-routes")
            .width(ui.available_width().min(155.0))
            .truncate()
            .selected_text("Routes off the grid")
            .show_ui(ui, |ui| {
                for route in hidden {
                    if !ui
                        .button(route_label(route.source, route.destination))
                        .clicked()
                    {
                        continue;
                    }
                    bring(&mut sources, route.source, used_sources(), kept[0]);
                    bring(
                        &mut destinations,
                        route.destination,
                        used_destinations(),
                        kept[1],
                    );
                    kept = [Some(route.source), Some(route.destination)];
                    ui.close();
                }
            });
    }

    let entry_id = ui.id().with("route-entry");
    let entry_key = entry_id.with((side as u8, part as u8));
    let field_id = entry_id.with("field");
    let mut entry = Gesture::<RouteEntry>::take(ui, entry_key, stamp);
    let mut next_entry = None;

    egui::Grid::new("twin-matrix")
        .min_col_width(width)
        .show(ui, |ui| {
            ui.label("Source");
            for column in 0..destinations.len() {
                let picked = axis_picker(
                    ui,
                    ("destination", column),
                    &mut destinations,
                    column,
                    TWIN_ROUTE_DESTINATIONS,
                    width,
                );
                kept[1] = picked.or(kept[1]);
            }
            ui.end_row();
            for row in 0..sources.len() {
                let picked = axis_picker(
                    ui,
                    ("source", row),
                    &mut sources,
                    row,
                    TWIN_ROUTE_SOURCES,
                    width,
                );
                kept[0] = picked.or(kept[0]);
                let source = sources[row];
                for &destination in &destinations {
                    let current = routes
                        .iter()
                        .find(|r| r.source == source && r.destination == destination);
                    ui.push_id((source, destination, side as u8, part as u8), |ui| {
                        let cell = (source, destination);
                        let change = if let Some(route) =
                            current.filter(|_| entry.as_ref().is_some_and(|e| e.cell == cell))
                        {
                            let draft = entry.take().unwrap().draft;
                            let depth = route_depth(route, side);
                            match route_entry(ui, field_id, width, cell, depth, draft) {
                                EntryResult::Editing(draft) => {
                                    next_entry = Some((
                                        stamp,
                                        RouteEntry {
                                            cell,
                                            draft: Some(draft),
                                        },
                                    ));
                                    None
                                }
                                EntryResult::Commit(change, step) => {
                                    if let Some(step) = step {
                                        let occupied: Vec<_> = sources
                                            .iter()
                                            .flat_map(|&s| {
                                                destinations.iter().filter_map(move |&d| {
                                                    routes
                                                        .iter()
                                                        .any(|r| {
                                                            (r.source, r.destination) == (s, d)
                                                        })
                                                        .then_some((s, d))
                                                })
                                            })
                                            .collect();
                                        let i = occupied
                                            .iter()
                                            .position(|&other| other == cell)
                                            .unwrap();
                                        let next =
                                            (i as isize + step).rem_euclid(occupied.len() as isize);
                                        let owner = Stamp {
                                            revision: stamp
                                                .revision
                                                .saturating_add(u64::from(change.is_some())),
                                            ..stamp
                                        };
                                        next_entry = Some((
                                            owner,
                                            RouteEntry {
                                                cell: occupied[next as usize],
                                                draft: None,
                                            },
                                        ));
                                    }
                                    change
                                }
                            }
                        } else {
                            route_cell(ui, stamp, width, side, cell, current, routes.len() < SLOTS)
                        };
                        if let Some(change) = change {
                            edit(match change {
                                CellEdit::TypeValue => {
                                    next_entry = Some((stamp, RouteEntry { cell, draft: None }));
                                    return;
                                }
                                CellEdit::Remove(slot) => TwinEdit::RemoveRoute { part, slot },
                                CellEdit::Depth(depth) => TwinEdit::SetRoute {
                                    part,
                                    slot: current.map(|route| route.slot),
                                    source,
                                    destination,
                                    depth_a: current
                                        .filter(|_| side == TwinSide::B)
                                        .map_or(depth, |r| r.depth_a),
                                    depth_b: current
                                        .filter(|_| side == TwinSide::A)
                                        .map_or(depth, |r| r.depth_b),
                                },
                            });
                        }
                    });
                }
                ui.end_row();
            }
        });
    match next_entry {
        Some((owner, entry)) => {
            if entry.draft.is_none() {
                if !ui.memory(|memory| memory.has_focus(field_id)) {
                    egui::text_edit::TextEditState::default().store(ui.ctx(), field_id);
                    ui.memory_mut(|memory| memory.request_focus(field_id));
                }
                ui.ctx().request_repaint();
            }
            Gesture::store(ui, entry_key, owner, entry);
        }
        None => ui.memory_mut(|memory| memory.surrender_focus(field_id)),
    }
    ui.data_mut(|data| data.insert_temp(key, (sources, destinations, kept)));
}

fn valid_axis(id: u8, table_len: usize) -> bool {
    id != 0 && usize::from(id) < table_len
}

fn unique_count(ids: impl Iterator<Item = u8>, len: usize) -> usize {
    let mut seen = [false; 256];
    ids.filter(|id| valid_axis(*id, len) && !std::mem::replace(&mut seen[usize::from(*id)], true))
        .count()
}

fn fit_axis(
    entries: &mut Vec<u8>,
    used: impl Iterator<Item = u8>,
    defaults: &[u8],
    capacity: usize,
    table_len: usize,
    kept: Option<u8>,
) {
    let used: Vec<u8> = used.filter(|id| valid_axis(*id, table_len)).collect();
    entries.truncate(capacity);
    for id in used.iter().chain(defaults).copied() {
        if entries.len() == capacity {
            break;
        }
        if !entries.contains(&id) {
            entries.push(id);
        }
    }
    // A route that is not on show takes a row without one.
    for &id in used.iter() {
        if !entries.contains(&id)
            && let Some(free) = free_axis(entries, &used, kept)
        {
            entries[free] = id;
        }
    }
}

fn free_axis(entries: &[u8], used: &[u8], kept: Option<u8>) -> Option<usize> {
    entries
        .iter()
        .rposition(|id| Some(*id) != kept && !used.contains(id))
}

/// Puts an entry on show, in the last row without a route if there is one.
fn bring(entries: &mut [u8], id: u8, used: impl Iterator<Item = u8>, kept: Option<u8>) {
    if entries.contains(&id) {
        return;
    }
    let free = free_axis(entries, &used.collect::<Vec<_>>(), kept);
    let last = entries.len() - 1;
    entries[free.unwrap_or(last)] = id;
}

fn axis_picker(
    ui: &mut Ui,
    salt: impl std::hash::Hash,
    visible: &mut [u8],
    at: usize,
    names: &[&str],
    width: f32,
) -> Option<u8> {
    let selected = visible[at];
    let mut section = "";
    let picked = ComboBox::from_id_salt(salt)
        .width(width)
        .truncate()
        .selected_text(names[usize::from(selected)])
        .show_ui(ui, |ui| {
            names.iter().enumerate().skip(1).find_map(|(id, name)| {
                let group = axis_section(names, id);
                if group != section {
                    section = group;
                    if !group.is_empty() {
                        ui.weak(group);
                    }
                }
                if ui.selectable_label(id as u8 == selected, *name).clicked() {
                    ui.close();
                    Some(id as u8)
                } else {
                    None
                }
            })
        })
        .inner
        .flatten();
    if let Some(choice) = picked {
        if let Some(previous) = visible.iter().position(|&id| id == choice) {
            visible.swap(at, previous);
        } else {
            visible[at] = choice;
        }
    }
    picked
}

/// The section a name shares with its neighbours: "Ladder" for "Ladder Cutoff".
fn axis_section<'a>(names: &[&'a str], id: usize) -> &'a str {
    let section = |name: &'a str| name.split_once(' ').map_or("", |(section, _)| section);
    let own = section(names[id]);
    let shared = [id.checked_sub(1), Some(id + 1)]
        .into_iter()
        .flatten()
        .filter_map(|id| names.get(id))
        .any(|name| section(name) == own);
    if shared { own } else { "" }
}

fn route_label(source: u8, destination: u8) -> String {
    format!(
        "{} → {}",
        TWIN_ROUTE_SOURCES[usize::from(source)],
        TWIN_ROUTE_DESTINATIONS[usize::from(destination)],
    )
}

enum CellEdit {
    TypeValue,
    Remove(u8),
    Depth(f32),
}

fn route_cell(
    ui: &mut Ui,
    stamp: Stamp,
    width: f32,
    side: TwinSide,
    (source, destination): (u8, u8),
    route: Option<&TwinRoute>,
    has_free_slot: bool,
) -> Option<CellEdit> {
    let id = ui.id().with("route-drag");
    let original = route.map(|route| route_depth(route, side));
    let mut drag = Gesture::<f32>::take(ui, id, stamp);
    let enabled = route.is_some() || has_free_slot;
    let preview = drag.or(original);
    let text = preview.map_or_else(|| "·".into(), |value| format!("{:+.0}%", value * 100.0));
    let title = route_label(source, destination);
    let tooltip = if enabled {
        format!("{title}. Drag to set depth. Alt-click to type. Double-click or Delete to clear.")
    } else {
        format!("{title}. Matrix is full.")
    };
    let response = ui
        .add_enabled(
            enabled,
            Button::new(&text)
                .min_size(egui::vec2(width, 19.0))
                .truncate()
                .sense(Sense::click_and_drag()),
        )
        .on_hover_text(tooltip);
    response.widget_info(|| {
        egui::WidgetInfo::labeled(
            egui::WidgetType::Button,
            enabled,
            format!("{title}, {text}"),
        )
    });
    // The other side's depth, where it differs.
    if let Some(route) = route
        && (route.depth_a - route.depth_b).abs() > 0.004
    {
        let other = if side == TwinSide::A {
            route.depth_b
        } else {
            route.depth_a
        };
        let rect = response.rect;
        ui.painter().vline(
            egui::lerp(rect.shrink(2.).x_range(), (other + 1.) / 2.),
            rect.bottom() - 4.0..=rect.bottom(),
            Stroke::new(2., theme::color(theme::MUTED)),
        );
    }

    let popup = egui::Popup::context_menu(&response);
    let menu_id = popup.get_id();
    let menu_gesture = Gesture::<()>::take(ui, menu_id.with("owner"), stamp);
    if let Some(route) = route.filter(|_| response.secondary_clicked() || menu_gesture.is_some()) {
        let choice = popup.show(|ui| {
            ui.label(&title);
            ui.separator();
            if ui.button("Type value…").clicked() {
                ui.close();
                Some(CellEdit::TypeValue)
            } else if ui.button("Clear").clicked() {
                ui.close();
                Some(CellEdit::Remove(route.slot))
            } else {
                None
            }
        });
        if egui::Popup::is_id_open(ui.ctx(), menu_id) {
            Gesture::store(ui, menu_id.with("owner"), stamp, ());
        }
        if let Some(choice) = choice.and_then(|menu| menu.inner) {
            return Some(choice);
        }
    } else if popup.is_open() {
        egui::Popup::close_id(ui.ctx(), menu_id);
    }

    let (pressed, alt, fine, up, down, delete) = ui.input(|input| {
        (
            input.pointer.button_pressed(PointerButton::Primary),
            input.modifiers.alt,
            input.modifiers.shift || input.modifiers.ctrl || input.modifiers.mac_cmd,
            input.key_pressed(Key::ArrowUp),
            input.key_pressed(Key::ArrowDown),
            input.key_pressed(Key::Delete) || input.key_pressed(Key::Backspace),
        )
    });
    if route.is_some() {
        if alt && response.clicked_by(PointerButton::Primary) {
            return Some(CellEdit::TypeValue);
        }
        if alt && response.is_pointer_button_down_on() {
            return None;
        }
    }
    if response.double_clicked_by(PointerButton::Primary) && (drag.is_some() || pressed)
        || response.has_focus() && delete
    {
        return route.map(|route| CellEdit::Remove(route.slot));
    }
    if response.has_focus() && (up || down) {
        let step = if fine { 0.01 } else { 0.05 };
        let delta = if up { step } else { -step };
        return Some(CellEdit::Depth(
            (original.unwrap_or(0.5) + delta).clamp(-1.0, 1.0),
        ));
    }
    let pointer_down =
        response.is_pointer_button_down_on() && ui.input(|input| input.pointer.primary_down());
    if pointer_down && pressed {
        response.request_focus();
        drag = Some(original.unwrap_or(0.5));
    }
    if let Some(mut value) = drag {
        let delta = response.drag_delta().y / if fine { 1000.0 } else { 100.0 };
        value = (value - delta).clamp(-1.0, 1.0);
        if pointer_down {
            Gesture::store(ui, id, stamp, value);
            if delta != 0.0 {
                ui.ctx().request_repaint();
            }
        } else if response.drag_stopped_by(PointerButton::Primary)
            || response.clicked_by(PointerButton::Primary)
        {
            return depth_edit(original, value);
        }
    } else if response.clicked()
        && route.is_none()
        && (!response.clicked_by(PointerButton::Primary) || pressed)
    {
        return Some(CellEdit::Depth(0.5));
    }
    None
}

fn route_depth(route: &TwinRoute, side: TwinSide) -> f32 {
    if side == TwinSide::A {
        route.depth_a
    } else {
        route.depth_b
    }
}

#[derive(Clone)]
struct RouteEntry {
    cell: (u8, u8),
    draft: Option<String>,
}

enum EntryResult {
    Editing(String),
    Commit(Option<CellEdit>, Option<isize>),
}

fn route_entry(
    ui: &mut Ui,
    id: Id,
    width: f32,
    (source, destination): (u8, u8),
    depth: f32,
    draft: Option<String>,
) -> EntryResult {
    use egui::Modifiers;

    let start = draft.is_none();
    let initial = format!("{:+.0}%", depth * 100.0);
    let mut draft = draft.unwrap_or_else(|| initial.clone());
    if start {
        let mut state = egui::text_edit::TextEditState::default();
        state
            .cursor
            .set_char_range(Some(egui::text::CCursorRange::two(
                egui::text::CCursor::new(0),
                egui::text::CCursor::new(draft.chars().count()),
            )));
        state.store(ui.ctx(), id);
        ui.memory_mut(|memory| {
            if !memory.has_focus(id) {
                memory.request_focus(id);
            }
            memory.move_focus(egui::FocusDirection::None);
        });
    }

    let field = egui::TextEdit::singleline(&mut draft)
        .id(id)
        .desired_width(width)
        .margin(egui::Margin::ZERO)
        .min_size(egui::vec2(width, 19.0))
        .lock_focus(true)
        .return_key(None)
        .show(ui)
        .response;
    field.widget_info(|| {
        let mut info = egui::WidgetInfo::text_edit(true, &initial, &draft, "");
        info.label = Some(format!("{} depth", route_label(source, destination)));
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
                .is_some_and(|pos| !field.rect.contains(pos));
        (enter, step, outside)
    });
    if enter || step.is_some() || outside {
        let change = (draft != initial)
            .then(|| parse_depth(&draft))
            .flatten()
            .and_then(|value| depth_edit(Some(depth), value));
        EntryResult::Commit(change, step)
    } else if field.has_focus() {
        EntryResult::Editing(draft)
    } else {
        EntryResult::Commit(None, None)
    }
}

fn parse_depth(text: &str) -> Option<f32> {
    let text = text.trim();
    let text = text
        .strip_suffix('%')
        .unwrap_or(text)
        .replace('−', "-")
        .replace(',', ".");
    let number = |text: &str| {
        text.trim()
            .parse::<f64>()
            .ok()
            .filter(|value| value.is_finite())
    };
    let percent = if let Some((numerator, denominator)) = text.split_once('/') {
        number(numerator)? / number(denominator)?
    } else {
        number(&text)?
    };
    percent
        .is_finite()
        .then(|| (percent.clamp(-100.0, 100.0).round_ties_even() / 100.0) as f32)
}

fn depth_edit(original: Option<f32>, value: f32) -> Option<CellEdit> {
    let value = (value * 100.0).round() / 100.0;
    (original.is_none_or(|before| (before - value).abs() > 0.0001))
        .then_some(CellEdit::Depth(value))
}
