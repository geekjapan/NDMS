// SPDX-License-Identifier: AGPL-3.0-only
// Consort panel behavior follows Nota at ea4778c2.
// Copyright (c) 2026 Nota DAW Team and contributors. See AUTHORS and LICENSES/.

use crate::settings::loc;
use eframe::egui::{self, Button, Color32, Pos2, Response, RichText, Sense, Stroke, Ui};
use ndms_session::{Command, DeviceId, Stamp};

use super::{
    Card, Chain,
    parameters::{Parameter, instrument_control, record_touch},
};
use crate::theme::{
    self,
    menu::{self, Glyph},
};

mod controls;
mod lfo_delay;
use controls::Controls;
mod sequence;
#[cfg(test)]
mod tests;
pub(super) mod units;

pub(super) const KIND: i32 = 15;
const JACK_SCALE: f64 = 63.0;
const SLOTS: usize = 12;
const DEFAULT_DEPTH: f64 = 50.0;
const CABLE_HINT: &str =
    "Drag from jack to jack · Alt-click pulls the cables · right-click lists them";

const OUTPUTS: [(&str, &str); 20] = [
    ("LFO out", "LFO"),
    ("Env 1 out", "E1"),
    ("Env 2 out", "E2"),
    ("Osc 1 out", "O1"),
    ("Osc 2 out", "O2"),
    ("Osc 3 out", "O3"),
    ("Osc 4 out", "O4"),
    ("Noise out", "N"),
    ("Filt out", "F"),
    ("Seq pitch", "SP"),
    ("Seq gate", "SG"),
    ("Clock out", "CLK"),
    ("Kbd pitch", "KP"),
    ("Kbd gate", "KG"),
    ("Velocity", "VEL"),
    ("Aftertouch", "AT"),
    ("Mod wheel", "MW"),
    ("Atten 1 out", "A1→"),
    ("Atten 2 out", "A2→"),
    ("Sum out", "Σ→"),
];
const INPUTS: [(&str, &str); 22] = [
    ("LFO rate", "Rate"),
    ("Gate 1 in", "G1"),
    ("Gate 2 in", "G2"),
    ("Osc pitch", "P"),
    ("Osc 1 pitch", "P1"),
    ("Osc 2 pitch", "P2"),
    ("Osc 3 pitch", "P3"),
    ("Osc 4 pitch", "P4"),
    ("Osc PWM 1–4", "PW"),
    ("Filt 1 cutoff", "C1"),
    ("Filt 2 cutoff", "C2"),
    ("Filt res", "Res"),
    ("Filt in", "FI"),
    ("VCA CV", "CV"),
    ("VCA in", "VI"),
    ("Delay time", "Time"),
    ("Delay feedback", "FB"),
    ("Delay mix", "Mix"),
    ("Ext in", "Ext"),
    ("Atten 1 in", "A1"),
    ("Atten 2 in", "A2"),
    ("Sum in", "Σ"),
];

#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
enum Jack {
    Output(usize),
    Input(usize),
}
use Jack::{Input as I, Output as O};

const STRIP: &[(&str, &[Jack])] = &[
    ("LFO", &[O(1), I(1)]),
    ("Envelopes", &[O(2), O(3), I(2), I(3)]),
    ("Oscillator out", &[O(4), O(5), O(6), O(7), O(8)]),
    ("Sequencer", &[O(10), O(11), O(12)]),
    ("Oscillator in", &[I(4), I(5), I(6), I(7), I(8), I(9)]),
    ("Filter", &[I(10), I(11), I(12), I(13), O(9)]),
    ("VCA", &[I(14), I(15), I(19)]),
    ("Delay", &[I(16), I(17), I(18)]),
    ("Keyboard", &[O(13), O(14), O(15), O(16), O(17)]),
    ("Utilities", &[I(20), O(18), I(21), O(19), I(22), O(20)]),
];
const OVERLAY: &[(&str, &[Jack])] = &[
    (
        "Modulation",
        &[O(1), I(1), O(2), O(3), I(2), I(3), O(17), O(16)],
    ),
    (
        "Oscillators",
        &[I(4), I(5), I(6), I(7), I(8), I(9), O(4), O(5), O(6), O(7)],
    ),
    (
        "Filters / VCA",
        &[I(10), I(11), I(12), I(13), O(9), I(14), I(15), I(19)],
    ),
    ("Delay / Seq", &[I(16), I(17), I(18), O(10), O(11), O(12)]),
    (
        "Keyboard / Utilities",
        &[
            O(13),
            O(14),
            O(15),
            O(8),
            I(20),
            O(18),
            I(21),
            O(19),
            I(22),
            O(20),
        ],
    ),
];

impl Jack {
    fn labels(self) -> (&'static str, &'static str) {
        match self {
            O(index) => OUTPUTS[index - 1],
            I(index) => INPUTS[index - 1],
        }
    }

    fn description(self, patched: bool) -> String {
        let (side, normal) = self.side(patched);
        format!("{} · {}{normal}", self.labels().0, side.to_lowercase())
    }

    fn side(self, patched: bool) -> (&'static str, &'static str) {
        match self {
            O(_) => ("Output", ""),
            I(2 | 3 | 13 | 15 | 19) if patched => ("Input", " · normal broken"),
            I(19) => ("Input", " · normalled to VCA feedback"),
            I(2 | 3 | 13 | 15) => ("Input", " · normalled"),
            I(_) => ("Input", ""),
        }
    }
}

#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
struct Route {
    source: usize,
    destination: usize,
}

impl Route {
    fn between(from: Jack, to: Jack) -> Option<Self> {
        match (from, to) {
            (O(source), I(destination)) | (I(destination), O(source)) => Some(Self {
                source,
                destination,
            }),
            _ => None,
        }
    }

    fn touches(self, jack: Jack) -> bool {
        match jack {
            O(index) => self.source == index,
            I(index) => self.destination == index,
        }
    }

    fn name(self) -> String {
        format!(
            "{} → {}",
            O(self.source).labels().0,
            I(self.destination).labels().0
        )
    }

    fn color(self) -> Color32 {
        tone(self.source)
    }
}

/// ConsortViews.cs:88
fn tone(source: usize) -> Color32 {
    theme::role(match source {
        2 | 3 => "TextSecondary",
        4..=12 => "VizInk",
        _ => "TextTertiary",
    })
}

#[derive(Clone, Copy)]
struct Cable {
    slot: usize,
    route: Route,
    depth: f64,
}

struct Patch {
    slots: [[(usize, f64); 3]; SLOTS],
    atten: [(usize, f64); 2],
    cables: Vec<Cable>,
}

impl Patch {
    fn indicator(&self, ui: &mut Ui, jacks: &[Jack]) -> bool {
        let route = self
            .cables
            .iter()
            .map(|c| c.route)
            .find(|r| jacks.iter().any(|&jack| r.touches(jack)));
        let (rect, response) = ui.allocate_exact_size(egui::vec2(12., 14.), Sense::hover());
        if let Some(route) = route {
            ui.painter().circle_filled(rect.center(), 4., route.color());
            response.on_hover_text(route.name());
        } else {
            ui.painter().circle_stroke(
                rect.center(),
                4.,
                Stroke::new(1., theme::role("BorderStrong")),
            );
            response.on_hover_text(jacks[0].description(false));
        }
        route.is_some()
    }

    fn read(params: &[Parameter]) -> Option<Self> {
        let registration = ndms_instruments::REGISTRATIONS
            .iter()
            .find(|r| r.kind == KIND)?;
        let parameter = |id: &str| {
            let index = registration.parameters.iter().position(|p| p.id == id)?;
            params.get(index)?.snapshot()
        };
        let mut slots = [[(0, 0.0); 3]; SLOTS];
        let mut cables = Vec::new();
        for (slot, fields) in slots.iter_mut().enumerate() {
            let n = slot + 1;
            *fields = [
                parameter(&format!("c{n}src"))?,
                parameter(&format!("c{n}dst"))?,
                parameter(&format!("c{n}amt"))?,
            ];
            let [(_, source), (_, destination), (_, amount)] = *fields;
            let source = (source * JACK_SCALE).round() as usize;
            let destination = (destination * JACK_SCALE).round() as usize;
            if (1..=OUTPUTS.len()).contains(&source) && (1..=INPUTS.len()).contains(&destination) {
                cables.push(Cable {
                    slot,
                    route: Route {
                        source,
                        destination,
                    },
                    depth: (amount * 2.0 - 1.0) * 100.0,
                });
            }
        }
        Some(Self {
            slots,
            atten: [parameter("atten1")?, parameter("atten2")?],
            cables,
        })
    }

    fn cable(&self, route: Route) -> Option<Cable> {
        self.cables
            .iter()
            .copied()
            .find(|cable| cable.route == route)
    }

    /// The controls that `edit` writes, each with its current value. None when every slot is taken.
    fn writes(&self, edit: Edit) -> Option<Vec<((usize, f64), f64)>> {
        let amount = |depth: f64| 0.5 + depth.clamp(-100.0, 100.0).round() / 200.0;
        Some(match edit {
            Edit::Set(route, depth) => {
                if let Some(cable) = self.cable(route) {
                    vec![(self.slots[cable.slot][2], amount(depth))]
                } else {
                    let slot = (0..SLOTS)
                        .find(|slot| self.cables.iter().all(|cable| cable.slot != *slot))?;
                    let [source, destination, depth_param] = self.slots[slot];
                    vec![
                        (source, route.source as f64 / JACK_SCALE),
                        (destination, route.destination as f64 / JACK_SCALE),
                        (depth_param, amount(depth)),
                    ]
                }
            }
            Edit::Depth(slot, depth) => vec![(self.slots[slot][2], amount(depth))],
            Edit::Attenuator(index, depth) => vec![(self.atten[index], amount(depth))],
            Edit::Remove(remove) => self
                .cables
                .iter()
                .filter(|cable| match remove {
                    Remove::All => true,
                    Remove::Jack(jack) => cable.route.touches(jack),
                    Remove::Slot(slot) => cable.slot == slot,
                })
                .flat_map(|cable| {
                    let [source, destination, depth] = self.slots[cable.slot];
                    [
                        (source, 0.0),
                        (destination, 0.0),
                        (depth, amount(DEFAULT_DEPTH)),
                    ]
                })
                .collect(),
        })
    }

    fn apply(&self, device: DeviceId, edit: Edit, commands: &mut Vec<Command>) -> bool {
        let Some(writes) = self.writes(edit) else {
            return false;
        };
        for ((index, current), value) in writes {
            if current as f32 != value as f32 {
                commands.push(Command::SetDeviceParameter {
                    device,
                    index,
                    value,
                });
            }
        }
        true
    }
}

#[derive(Clone, Copy, Default, PartialEq, Eq)]
enum View {
    #[default]
    Summary,
    Matrix,
    Strip,
    Overlay,
}

#[derive(Clone, Copy)]
enum Remove {
    All,
    Jack(Jack),
    Slot(usize),
}

#[derive(Clone, Copy)]
enum Edit {
    Set(Route, f64),
    Depth(usize, f64),
    Attenuator(usize, f64),
    Remove(Remove),
}

#[derive(Clone, Copy, Hash, PartialEq, Eq)]
enum Depth {
    Cell(Route),
    Cable(usize),
    Attenuator(usize),
}

impl Depth {
    fn edit(self, value: f64) -> Edit {
        match self {
            Self::Cell(route) => Edit::Set(route, value),
            Self::Cable(slot) => Edit::Depth(slot, value),
            Self::Attenuator(index) => Edit::Attenuator(index, value),
        }
    }
}

#[derive(Clone, Copy)]
struct DepthDrag {
    target: Depth,
    y: f32,
    value: f64,
}

#[derive(Clone)]
struct Entry {
    target: Depth,
    label: String,
    value: f64,
    before: f64,
}

impl Entry {
    fn new(target: Depth, label: &str, value: f64) -> Self {
        Self {
            target,
            label: label.into(),
            value,
            before: value,
        }
    }
}

#[derive(Clone, Default)]
struct Interaction {
    stamp: Option<Stamp>,
    frame: u64,
    origin: Option<Jack>,
    wire_drag: bool,
    depth_drag: Option<DepthDrag>,
    last_depth_click: Option<(Depth, f64)>,
    entry: Option<Entry>,
    paint: Option<[Option<sequence::Step>; 16]>,
    pitch: Option<sequence::PitchDrag>,
}

impl Interaction {
    fn double_click(&mut self, ui: &Ui, response: &Response, target: Depth) -> bool {
        if !response.clicked() {
            return false;
        }
        // egui counts clicks across controls. Never reset or remove a different cable.
        let previous = self.last_depth_click.take();
        if ui.input(|input| input.modifiers.alt) {
            return false;
        }
        let now = ui.input(|input| input.time);
        let delay = ui
            .ctx()
            .options(|opts| opts.input_options.max_double_click_delay);
        if previous.is_some_and(|(last, time)| last == target && now - time < delay) {
            self.entry = None;
            return true;
        }
        self.last_depth_click = Some((target, now));
        false
    }
}

#[derive(Clone)]
struct State {
    view: View,
    voicing: bool,
    panel: Panel,
    brush: sequence::Step,
    rows: [usize; 5],
    columns: [usize; 5],
    interaction: Interaction,
    full: bool,
}

impl Default for State {
    fn default() -> Self {
        Self {
            view: View::Summary,
            voicing: false,
            panel: Panel::Oscillators,
            brush: sequence::Step::Note,
            rows: [1, 2, 10, 6, 15],
            columns: [4, 9, 16, 10, 14],
            interaction: Interaction::default(),
            full: false,
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Panel {
    Oscillators,
    Filters,
    Envelopes,
    LfoDelay,
    Sequencer,
}

fn voices(ui: &mut Ui, scope: &[f32]) {
    if scope.len() >= 20 {
        ui.ctx()
            .request_repaint_after(std::time::Duration::from_millis(32));
    }
    ui.horizontal_wrapped(|ui| {
        ui.spacing_mut().item_spacing.x = 3.0;
        ui.strong(loc("Voices"));
        if let [mode, active, ..] = scope {
            let count = *active as usize;
            ui.label(theme::secondary(match *mode as usize {
                0 => "Mono".to_owned(),
                1 => format!("Duo {count}/2"),
                2 => format!("Para {count}/4"),
                _ => format!("Poly {count}/16"),
            }));
        }
        ui.allocate_ui_with_layout(
            egui::vec2(145.0, 18.0),
            egui::Layout::left_to_right(egui::Align::Center),
            |ui| {
                for i in 0..4 {
                    let note = scope
                        .get(12 + i)
                        .copied()
                        .filter(|v| (0.0..=127.0).contains(v));
                    let lit = note.is_some() && scope.get(16 + i).is_some_and(|v| *v > 0.01);
                    let label =
                        note.map_or_else(|| "—".to_owned(), |n| crate::editor::note_name(n as u8));
                    // ConsortInstrumentCard.cs:821-823
                    let (ink, fill, stroke) = if lit {
                        ("AccentBright", theme::role("AccentSubtle"), "Accent")
                    } else {
                        (
                            if note.is_some() {
                                "TextSecondary"
                            } else {
                                "TextDisabled"
                            },
                            Color32::TRANSPARENT,
                            "BorderStrong",
                        )
                    };
                    ui.add_sized(
                        [34.0, 18.0],
                        Button::new(RichText::new(label).small().color(theme::role(ink)))
                            .fill(fill)
                            .stroke(Stroke::new(1.0, theme::role(stroke)))
                            .sense(Sense::hover()),
                    )
                    .on_hover_text(if scope.first() == Some(&3.0) {
                        format!("Most recent sounding voices · {}", i + 1)
                    } else {
                        format!("Oscillator {}", i + 1)
                    });
                }
            },
        );
    });
}

pub(super) fn show(
    ui: &mut Ui,
    card: Card<'_>,
    chain: Chain<'_>,
    params: &[Parameter],
    commands: &mut Vec<Command>,
    super::volt::Live {
        scope,
        spectrum,
        pitch_wheel,
    }: super::volt::Live<'_>,
) {
    let Some(patch) = Patch::read(params) else {
        return;
    };
    let stamp = chain.session.stamp();
    ui.push_id(("consort", stamp.generation, card.id), |ui| {
        let id = ui.id().with("state");
        let mut state = ui.data(|data| data.get_temp::<State>(id).unwrap_or_default());
        let frame = ui.ctx().cumulative_frame_nr();
        let escape = ui.input(|input| input.key_pressed(egui::Key::Escape));
        if state.interaction.stamp != Some(stamp)
            || frame.saturating_sub(state.interaction.frame) > 1
            || escape
            || !ui.is_enabled()
            || ui.input(|input| !input.focused)
        {
            state.interaction = Interaction::default();
            state.full = false;
        }
        state.interaction.stamp = Some(stamp);
        state.interaction.frame = frame;
        if escape && state.view == View::Overlay {
            state.view = View::Summary;
        }
        voices(ui, scope);
        ui.horizontal_wrapped(|ui| {
            ui.selectable_value(&mut state.panel, Panel::Oscillators, "Osc · Mix");
            ui.selectable_value(&mut state.panel, Panel::Filters, loc("Filters"));
            ui.selectable_value(&mut state.panel, Panel::Envelopes, loc("Env"));
            ui.selectable_value(&mut state.panel, Panel::LfoDelay, "LFO · Delay");
            ui.selectable_value(&mut state.panel, Panel::Sequencer, "Sequencer");
            ui.toggle_value(&mut state.voicing, "Voice / Output");
        });
        let mut controls = Controls {
            card,
            chain,
            commands,
        };
        if state.voicing {
            ui.push_id("voice-output", |ui| {
                controls.voicing(ui, params, scope, pitch_wheel);
            });
        }
        if state.panel != Panel::Sequencer {
            state.interaction.paint = None;
            state.interaction.pitch = None;
        }
        match state.panel {
            Panel::Oscillators => controls.oscillators(ui, params, &patch),
            Panel::Filters => controls.filters(ui, params, &patch, spectrum),
            Panel::Envelopes => controls.envelopes(ui, params, scope),
            Panel::LfoDelay => lfo_delay::show(ui, &mut controls, params, &patch),
            Panel::Sequencer => {
                sequence::show(ui, &mut controls, params, &patch, &mut state, scope);
            }
        }
        let previous = state.view;
        ui.horizontal_wrapped(|ui| {
            ui.strong("Patch bay");
            ui.label(format!(
                "{} / {SLOTS} cables · {} points",
                patch.cables.len(),
                OUTPUTS.len() + INPUTS.len()
            ));
            for (view, label) in [
                (View::Matrix, "Matrix"),
                (View::Strip, "Cables"),
                (View::Overlay, "Expand"),
            ] {
                if ui.selectable_label(state.view == view, label).clicked() {
                    state.view = if state.view == view {
                        View::Summary
                    } else {
                        view
                    };
                }
            }
        });
        if previous != state.view {
            state.interaction = Interaction {
                stamp: Some(stamp),
                frame,
                ..Default::default()
            };
            state.full = false;
        }
        let mut edit = None;
        let held = state.interaction.depth_drag;
        ui.push_id(stamp.revision, |ui| match state.view {
            View::Summary => {
                if patch.cables.is_empty() {
                    ui.label("No cables · normalled connections are active");
                } else {
                    ui.horizontal_wrapped(|ui| {
                        for cable in &patch.cables {
                            let route = cable.route;
                            if ui
                                .button(format!(
                                    "{} → {}",
                                    O(route.source).labels().1,
                                    I(route.destination).labels().1
                                ))
                                .on_hover_text(format!(
                                    "{} · {}",
                                    route.name(),
                                    percent(cable.depth)
                                ))
                                .clicked()
                            {
                                state.view = View::Strip;
                            }
                        }
                    });
                }
            }
            View::Matrix => {
                matrix(ui, &patch, &mut state, &mut edit);
                attenuators(ui, (card, chain), &patch, &mut state.interaction, &mut edit);
                entry(ui, &mut state.interaction, &mut edit);
            }
            View::Strip => {
                jacks(ui, &patch, &mut state.interaction, STRIP, false, &mut edit);
                ui.weak(CABLE_HINT);
                cable_list(ui, (card, chain), &patch, &mut state.interaction, &mut edit);
                entry(ui, &mut state.interaction, &mut edit);
            }
            View::Overlay => {
                let mut open = true;
                let enabled = ui.is_enabled();
                egui::Window::new("Consort patch bay")
                    .id(id.with("overlay"))
                    .default_size([700.0, 510.0])
                    .min_width(150.0)
                    .vscroll(true)
                    .open(&mut open)
                    .show(ui.ctx(), |ui| {
                        ui.push_id(stamp.revision, |ui| {
                            ui.add_enabled_ui(enabled, |ui| {
                                ui.horizontal_wrapped(|ui| {
                                    if ui.button("Matrix").clicked() {
                                        state.view = View::Matrix;
                                    }
                                    if ui
                                        .add_enabled(
                                            !patch.cables.is_empty(),
                                            Button::new(loc("Clear all")),
                                        )
                                        .clicked()
                                    {
                                        edit = Some(Edit::Remove(Remove::All));
                                    }
                                });
                                jacks(ui, &patch, &mut state.interaction, OVERLAY, true, &mut edit);
                                cable_list(
                                    ui,
                                    (card, chain),
                                    &patch,
                                    &mut state.interaction,
                                    &mut edit,
                                );
                                entry(ui, &mut state.interaction, &mut edit);
                                if state.full {
                                    ui.colored_label(
                                        theme::role("Warning"),
                                        "All 12 cable slots are in use",
                                    );
                                }
                                ui.weak(CABLE_HINT);
                                ui.weak("A cable into a normalled input breaks its normal");
                            })
                        });
                    });
                if !open {
                    state.view = View::Summary;
                }
            }
        });
        if previous == View::Overlay && state.view != View::Overlay {
            state.interaction = Interaction::default();
            state.full = false;
        }
        // A held amount writes its control all the time (ConsortInstrumentCard.cs:189-199, 688-697).
        let drag = state.interaction.depth_drag;
        let touch = drag
            .map(|drag| (drag.target.edit(drag.value), false))
            .or(edit.filter(|_| held.is_some()).map(|edit| (edit, true)));
        if let Some((edit, released)) = touch {
            for ((index, _), value) in patch.writes(edit).into_iter().flatten() {
                record_touch(ui, card, chain, index, Some((value, released)));
            }
        }
        if let Some(edit) = edit {
            state.full = !patch.apply(card.id, edit, commands);
        }
        if state.full && state.view != View::Overlay {
            ui.colored_label(theme::role("Warning"), "All 12 cable slots are in use");
        }
        ui.data_mut(|data| data.insert_temp(id, state));
    });
}

fn percent(depth: f64) -> String {
    if depth.abs() < 0.5 {
        "0%".into()
    } else {
        format!("{depth:+.0}%")
    }
}

fn visible_axis(preferred: [usize; 5], used: impl Iterator<Item = usize>) -> Vec<usize> {
    let mut axis = Vec::new();
    for value in used.chain(preferred) {
        if !axis.contains(&value) {
            axis.push(value);
        }
        if axis.len() == preferred.len() {
            break;
        }
    }
    axis
}

fn axis_header(ui: &mut Ui, jack: Jack, width: f32, preferences: &mut [usize; 5]) {
    let (name, short) = jack.labels();
    egui::ComboBox::from_id_salt(jack)
        .width(width)
        .selected_text(short)
        .show_ui(ui, |ui| {
            let jacks = match jack {
                O(_) => &OUTPUTS[..],
                I(_) => &INPUTS[..],
            };
            for (index, (name, _)) in jacks.iter().enumerate() {
                if ui.button(*name).clicked() {
                    let index = index + 1;
                    let previous = preferences
                        .iter()
                        .position(|&value| value == index)
                        .unwrap_or(preferences.len() - 1);
                    preferences[..=previous].rotate_right(1);
                    preferences[0] = index;
                    ui.close();
                }
            }
        })
        .response
        .on_hover_text(name);
}

fn matrix(ui: &mut Ui, patch: &Patch, state: &mut State, edit: &mut Option<Edit>) {
    let rows = visible_axis(state.rows, patch.cables.iter().map(|c| c.route.source));
    let columns = visible_axis(
        state.columns,
        patch.cables.iter().map(|c| c.route.destination),
    );
    egui::ScrollArea::horizontal()
        .id_salt("matrix")
        .show(ui, |ui| {
            let width = ((ui.available_width() - 62.0) / columns.len() as f32).clamp(40.0, 74.0);
            egui::Grid::new("cells").spacing([3.0, 3.0]).show(ui, |ui| {
                ui.label("Src → dst");
                for &destination in &columns {
                    axis_header(ui, I(destination), width, &mut state.columns);
                }
                ui.end_row();
                for source in rows {
                    axis_header(ui, O(source), 54.0, &mut state.rows);
                    for &destination in &columns {
                        let route = Route {
                            source,
                            destination,
                        };
                        let cable = patch.cable(route);
                        let depth = cable.map_or(DEFAULT_DEPTH, |cable| cable.depth);
                        let response = depth_button(
                            ui,
                            &mut state.interaction,
                            (Depth::Cell(route), &route.name()),
                            depth,
                            cable.map(|_| theme::role("TextPrimary")),
                            Some(width),
                            edit,
                        );
                        if let Some(cable) = cable
                            && state
                                .interaction
                                .double_click(ui, &response, Depth::Cell(route))
                        {
                            *edit = Some(Edit::Remove(Remove::Slot(cable.slot)));
                        } else if response.clicked()
                            && cable.is_none()
                            && !ui.input(|input| input.modifiers.alt)
                        {
                            *edit = Some(Edit::Set(route, DEFAULT_DEPTH));
                        }
                        response.context_menu(|ui| {
                            let interaction = &mut state.interaction;
                            cell_menu(ui, route, cable, interaction, edit);
                        });
                    }
                    ui.end_row();
                }
            });
        });
}

/// The menu of every matrix cell (ConsortViews.cs 672-692). An empty cell reads 0 %.
fn cell_menu(
    ui: &mut Ui,
    route: Route,
    cable: Option<Cable>,
    interaction: &mut Interaction,
    edit: &mut Option<Edit>,
) {
    let name = route.name();
    menu::header(ui, &name, None, "Parameter");
    if menu::item(ui, Glyph::Edit, "Type value…", true, "") {
        interaction.last_depth_click = None;
        interaction.entry = Some(Entry::new(
            Depth::Cell(route),
            &name,
            cable.map_or(0.0, |cable| cable.depth.round()),
        ));
        ui.close();
    }
    let clear = Button::new(RichText::new(crate::settings::loc("Clear")).color(theme::DANGER));
    if ui.add(clear).clicked() {
        if let Some(cable) = cable {
            *edit = Some(Edit::Remove(Remove::Slot(cable.slot)));
        }
        ui.close();
    }
}

fn attenuators(
    ui: &mut Ui,
    (card, chain): (Card<'_>, Chain<'_>),
    patch: &Patch,
    interaction: &mut Interaction,
    edit: &mut Option<Edit>,
) {
    ui.horizontal_wrapped(|ui| {
        for (index, (parameter, value)) in patch.atten.into_iter().enumerate() {
            let label = format!("Atten {}", index + 1);
            ui.label(&label);
            let response = depth_button(
                ui,
                interaction,
                (Depth::Attenuator(index), &label),
                (value * 2.0 - 1.0) * 100.0,
                Some(theme::role("TextPrimary")),
                None,
                edit,
            );
            instrument_control(ui, &response, card, chain, parameter);
        }
        ui.label("Sum");
        patch.indicator(ui, &[I(22)]);
        patch.indicator(ui, &[O(20)]);
    })
    .response
    .on_hover_text("Attenuators scale whatever is patched into them. Sum adds its cables");
}

fn cable_list(
    ui: &mut Ui,
    (card, chain): (Card<'_>, Chain<'_>),
    patch: &Patch,
    interaction: &mut Interaction,
    edit: &mut Option<Edit>,
) {
    for cable in &patch.cables {
        ui.push_id(cable.slot, |ui| {
            ui.horizontal_wrapped(|ui| {
                let label = cable.route.name();
                ui.colored_label(theme::role("TextPrimary"), &label);
                let response = depth_button(
                    ui,
                    interaction,
                    (Depth::Cable(cable.slot), &label),
                    cable.depth,
                    Some(cable.route.color()),
                    None,
                    edit,
                );
                instrument_control(ui, &response, card, chain, patch.slots[cable.slot][2].0);
                if interaction.double_click(ui, &response, Depth::Cable(cable.slot)) {
                    *edit = Some(Edit::Depth(cable.slot, DEFAULT_DEPTH));
                }
                if ui
                    .button("Remove")
                    .on_hover_text(format!("Remove {label}"))
                    .clicked()
                {
                    *edit = Some(Edit::Remove(Remove::Slot(cable.slot)));
                }
            });
        });
    }
}

fn depth_button(
    ui: &mut Ui,
    interaction: &mut Interaction,
    (target, label): (Depth, &str),
    value: f64,
    color: Option<Color32>,
    width: Option<f32>,
    edit: &mut Option<Edit>,
) -> Response {
    ui.push_id(target, |ui| {
        let active = interaction.depth_drag.filter(|drag| drag.target == target);
        let moved = active.and_then(|drag| {
            ui.input(|input| {
                let pointer = input.pointer.interact_pos()?;
                let fine = input.modifiers.shift || input.modifiers.command || input.modifiers.ctrl;
                let value = (drag.value
                    + f64::from(drag.y - pointer.y) / if fine { 10.0 } else { 1.0 })
                .clamp(-100.0, 100.0);
                Some(DepthDrag {
                    target,
                    y: pointer.y,
                    value,
                })
            })
        });
        let caption = if color.is_some() || moved.is_some() {
            percent(moved.map_or(value, |drag| drag.value))
        } else {
            "·".into()
        };
        // ConsortViews.cs:791-801
        let ink = color.unwrap_or_else(|| theme::role("TextDisabled"));
        if let Depth::Cell(route) = target {
            let (fill, edge) = if color.is_some() || moved.is_some() {
                (route.color().gamma_multiply_u8(0x30), route.color())
            } else {
                (theme::role("BgSunken"), theme::role("BorderDefault"))
            };
            let widgets = &mut ui.visuals_mut().widgets;
            for widget in [&mut widgets.inactive, &mut widgets.hovered] {
                widget.weak_bg_fill = fill;
                widget.bg_stroke.color = edge;
            }
        }
        let button = Button::new(RichText::new(caption).color(ink)).sense(Sense::click_and_drag());
        let response = if let Some(width) = width {
            ui.add_sized([width, 20.0], button)
        } else {
            ui.add(button)
        }
        .on_hover_text(format!("{label} · Drag depth or click to enter a value"));
        if !response.clicked() && !response.gained_focus() {
            response.widget_info(|| {
                egui::WidgetInfo::labeled(
                    egui::WidgetType::Button,
                    response.enabled(),
                    color.map_or_else(
                        || format!("{label}, unpatched"),
                        |_| format!("{label} depth, {}", percent(value)),
                    ),
                )
            });
        }
        let primary = egui::PointerButton::Primary;
        if response.is_pointer_button_down_on()
            && ui.input(|input| input.pointer.primary_pressed())
            && let Some(pointer) = response.interact_pointer_pos()
        {
            interaction.depth_drag = Some(DepthDrag {
                target,
                y: pointer.y,
                value,
            });
        }
        if active.is_some() {
            if response.drag_stopped_by(primary) {
                if let Some(drag) = moved {
                    *edit = Some(target.edit(drag.value));
                }
                interaction.depth_drag = None;
            } else {
                interaction.depth_drag =
                    moved.filter(|_| ui.input(|input| input.pointer.primary_down()));
            }
        }
        if response.clicked() && (color.is_some() || ui.input(|input| input.modifiers.alt)) {
            let value = if color.is_some() { value.round() } else { 0.0 };
            interaction.entry = Some(Entry::new(target, label, value));
        }
        response
    })
    .inner
}

fn entry(ui: &mut Ui, interaction: &mut Interaction, edit: &mut Option<Edit>) {
    let Some(entry) = &mut interaction.entry else {
        return;
    };
    let mut close = false;
    ui.horizontal_wrapped(|ui| {
        ui.label(format!("{} depth", entry.label));
        ui.add(
            egui::DragValue::new(&mut entry.value)
                .range(-100.0..=100.0)
                .suffix("%")
                .fixed_decimals(0),
        );
        if ui.button("Apply depth").clicked() {
            // An unchanged number edits nothing, so 0 % makes no cable (ValueEntry.cs).
            if entry.value != entry.before {
                *edit = Some(entry.target.edit(entry.value));
            }
            close = true;
        }
        close |= ui.button(loc("Cancel")).clicked();
    });
    if close {
        interaction.entry = None;
    }
}

fn jacks(
    ui: &mut Ui,
    patch: &Patch,
    interaction: &mut Interaction,
    groups: &[(&str, &[Jack])],
    expanded: bool,
    edit: &mut Option<Edit>,
) {
    let painter = ui.painter().clone();
    let wire_layer = painter.add(egui::Shape::Noop);
    let mut anchors = Vec::with_capacity(OUTPUTS.len() + INPUTS.len());
    let mut clicked = None;
    let mut started = None;
    let mut released = false;
    let mut group = |ui: &mut Ui, name: &str, jacks: &[Jack]| {
        ui.push_id(name, |ui| {
            ui.small(name);
            let draw = |ui: &mut Ui| {
                for &jack in jacks {
                    let plugged = patch.cables.iter().find(|cable| cable.route.touches(jack));
                    // ConsortViews.cs:607-616
                    let free = if expanded {
                        "TextTertiary"
                    } else {
                        "TextDisabled"
                    };
                    let color =
                        plugged.map_or_else(|| theme::role(free), |cable| cable.route.color());
                    let (name, short) = jack.labels();
                    let fill = if plugged.is_some() { "●" } else { "○" };
                    let response = ui
                        .add(
                            Button::new(
                                RichText::new(format!(
                                    "{fill} {}",
                                    if expanded { name } else { short }
                                ))
                                .color(color),
                            )
                            .sense(Sense::click_and_drag())
                            .selected(interaction.origin == Some(jack)),
                        )
                        .on_hover_text(jack.description(plugged.is_some()));
                    if !response.clicked() && !response.gained_focus() {
                        response.widget_info(|| {
                            egui::WidgetInfo::selected(
                                egui::WidgetType::Button,
                                response.enabled(),
                                interaction.origin == Some(jack),
                                jack.description(plugged.is_some()),
                            )
                        });
                    }
                    anchors.push((
                        jack,
                        response.rect,
                        response.rect.intersect(ui.clip_rect()),
                        ui.layer_id(),
                    ));
                    if response.drag_started_by(egui::PointerButton::Primary) {
                        started = Some(jack);
                    }
                    released |= response.drag_stopped_by(egui::PointerButton::Primary);
                    if response.clicked() {
                        if ui.input(|input| input.modifiers.alt) {
                            *edit = Some(Edit::Remove(Remove::Jack(jack)));
                            interaction.origin = None;
                        } else {
                            clicked = Some(jack);
                        }
                    }
                    response.context_menu(|ui| {
                        let (side, normal) = jack.side(plugged.is_some());
                        menu::header(ui, jack.labels().0, None, &format!("{side}{normal}"));
                        menu::submenu(
                            ui,
                            Glyph::Patch,
                            if matches!(jack, O(_)) {
                                "Patch to"
                            } else {
                                "Patch from"
                            },
                            |ui| {
                                let (count, opposite): (_, fn(usize) -> Jack) = match jack {
                                    O(_) => (INPUTS.len(), I),
                                    I(_) => (OUTPUTS.len(), O),
                                };
                                for index in 1..=count {
                                    if ui.button(opposite(index).labels().0).clicked()
                                        && let Some(route) = Route::between(jack, opposite(index))
                                    {
                                        *edit = Some(Edit::Set(route, DEFAULT_DEPTH));
                                        ui.close();
                                    }
                                }
                            },
                        );
                        let cables = patch.cables.iter();
                        let mut mine = cables.filter(|cable| cable.route.touches(jack)).peekable();
                        if mine.peek().is_some() {
                            ui.separator();
                        }
                        for cable in mine {
                            let depth = percent(cable.depth);
                            let label = format!("Remove {} · {depth}", cable.route.name());
                            if menu::danger(ui, &label, true) {
                                *edit = Some(Edit::Remove(Remove::Slot(cable.slot)));
                            }
                        }
                    });
                }
            };
            if expanded {
                ui.vertical(draw);
            } else {
                ui.horizontal_wrapped(draw);
            }
        });
    };
    let column_width = if expanded { 132.0 } else { 118.0 };
    let columns = ((ui.available_width() / column_width) as usize).clamp(1, groups.len());
    for row in groups.chunks(columns) {
        ui.columns(row.len(), |uis| {
            for (ui, &(name, jacks)) in uis.iter_mut().zip(row) {
                group(ui, name, jacks);
            }
        });
    }
    if let Some(jack) = started {
        interaction.origin = Some(jack);
        interaction.wire_drag = true;
    }
    let pointer = ui.input(|input| input.pointer.interact_pos());
    if interaction.wire_drag && released {
        let target = pointer.and_then(|pos| {
            anchors
                .iter()
                .find(|(_, _, clip, layer)| {
                    clip.contains(pos) && ui.ctx().layer_id_at(pos) == Some(*layer)
                })
                .map(|(jack, ..)| *jack)
        });
        if let Some(route) = interaction
            .origin
            .zip(target)
            .and_then(|(from, to)| Route::between(from, to))
        {
            *edit = Some(Edit::Set(route, DEFAULT_DEPTH));
        }
        interaction.origin = None;
        interaction.wire_drag = false;
    } else if interaction.wire_drag && !ui.input(|input| input.pointer.primary_down()) {
        interaction.origin = None;
        interaction.wire_drag = false;
    } else if let Some(to) = clicked {
        if let Some(route) = interaction.origin.and_then(|from| Route::between(from, to)) {
            *edit = Some(Edit::Set(route, DEFAULT_DEPTH));
            interaction.origin = None;
        } else {
            interaction.origin = (interaction.origin != Some(to)).then_some(to);
        }
    }
    let at = |jack| {
        anchors
            .iter()
            .find(|(candidate, ..)| *candidate == jack)
            .map(|(_, rect, ..)| rect.left_center() + egui::vec2(10.0, 0.0))
    };
    let mut wires = Vec::new();
    for &Cable { route, .. } in &patch.cables {
        if let (Some(from), Some(to)) = (at(O(route.source)), at(I(route.destination))) {
            wires.push(curve(
                from,
                to,
                route.color().gamma_multiply_u8(0xDC),
                expanded,
            ));
        }
    }
    if interaction.wire_drag
        && let Some((from, to)) = interaction.origin.and_then(at).zip(pointer)
    {
        // ConsortViews.cs:630-631
        let color = match interaction.origin {
            Some(O(source)) => tone(source),
            _ => theme::role("AccentBright"),
        };
        wires.push(curve(from, to, color.gamma_multiply_u8(0x90), expanded));
    }
    painter.set(wire_layer, egui::Shape::Vec(wires));
}

fn curve(from: Pos2, to: Pos2, color: Color32, expanded: bool) -> egui::Shape {
    let sag = 15.0 + 0.16 * (to.x - from.x).abs();
    let offset = if expanded {
        egui::vec2((to.x - from.x) * 0.45, 7.0)
    } else {
        egui::vec2(0.0, sag)
    };
    let end_offset = if expanded {
        egui::vec2(-offset.x, offset.y)
    } else {
        offset
    };
    egui::epaint::CubicBezierShape::from_points_stroke(
        [from, from + offset, to + end_offset, to],
        false,
        Color32::TRANSPARENT,
        Stroke::new(1.5, color),
    )
    .into()
}
