// SPDX-License-Identifier: AGPL-3.0-only
// Time scale, curve shape and gestures follow Nota's VoltEnv.cs.

use crate::settings::loc;
use eframe::egui::{
    self, Align2, Color32, ComboBox, FontId, Pos2, Rect, Sense, Shape, Stroke, Ui, Vec2,
};
use ndms_session::{Command, DeviceKind, Stamp};

use super::parameters::graph_entry::{self, Edit, Field};
use super::{
    Card, Chain, builtin_kind,
    parameters::{Parameter, cv_control_region},
};
use crate::{mixer::parse_parameter_quantity, theme};

const HOLD: f32 = 0.18;
/// Room for the level names, left of the curve (VoltEnv.cs:58 and 196).
const GUTTER: f32 = 29.0;
const MIN_SPAN: f64 = 0.05;
const VOLT: [(f64, f64); 3] = [(0.001, 2.0), (0.002, 4.0), (0.002, 5.0)];
const SAMPLER: [(f64, f64); 3] = [(0.0005, 4.0), (0.002, 6.0), (0.002, 6.0)];
const FULL_IDS: [&str; 7] = [
    "attack", "decay", "sustain", "release", "dcurve", "rcurve", "envexp",
];
const OP_IDS: [&str; 7] = ["atk", "dec", "sus", "rel", "dcurve", "rcurve", "envexp"];
const TWIN_IDS: [&str; 7] = ["a", "d", "s", "r", "dcurve", "rcurve", "exp"];

#[derive(Clone, Copy)]
struct Spec {
    title: &'static str,
    prefix: &'static str,
    ids: [&'static str; 7],
    times: [(f64, f64); 3],
    scope: Option<usize>,
}

impl Spec {
    const fn new(
        title: &'static str,
        prefix: &'static str,
        times: [(f64, f64); 3],
        scope: Option<usize>,
    ) -> Self {
        Self {
            title,
            prefix,
            ids: FULL_IDS,
            times,
            scope,
        }
    }
}

fn specs(kind: i32, selection: usize) -> Vec<Spec> {
    let spec = Spec::new;
    match kind {
        0 => vec![Spec {
            ids: ["attack", "decay", "sustain", "release", "", "", ""],
            ..spec(
                "Amplitude envelope",
                "",
                [(0.001, 2.0), (0.002, 2.0), (0.002, 3.0)],
                None,
            )
        }],
        1 => vec![spec("Amplitude envelope", "", SAMPLER, Some(8))],
        2 => {
            let mut noise = spec("Noise envelope", "", VOLT, Some(100));
            noise.ids = [
                "noisea",
                "noised",
                "noises",
                "noiser",
                "noisedcurve",
                "noisercurve",
                "noiseenvexp",
            ];
            vec![noise]
        }
        5 => {
            let times = [(0.001, 2.0), (0.002, 3.0), (0.002, 4.0)];
            let mut second = spec("Envelope 2", "env2", times, Some(8));
            second.ids[6] = "exp";
            vec![spec("Envelope 1", "", times, Some(6)), second]
        }
        6 | 7 => vec![
            spec("Amplitude envelope", "", VOLT, Some(0)),
            spec("Filter envelope", "f", VOLT, Some(2)),
        ],
        9 => {
            let times = [(0.001, 4.0), (0.002, 6.0), (0.002, 8.0)];
            let mut operator = spec(
                "Operator envelope",
                ["a", "b", "c", "d"][selection],
                times,
                Some(32 + selection * 2),
            );
            operator.ids = OP_IDS;
            vec![operator]
        }
        13 => {
            let times = [(0.001, 10.0), (0.004, 20.0), (0.004, 20.0)];
            let mut filter = spec("Filter contour", "f", times, Some(0));
            filter.ids[3] = "decay";
            let amp = Spec {
                title: "Loudness contour",
                prefix: "a",
                scope: Some(2),
                ..filter
            };
            vec![filter, amp]
        }
        14 | 15 => {
            let (times, offset) = if kind == 14 {
                ([(0.0005, 10.0), (0.002, 15.0), (0.002, 15.0)], 24)
            } else {
                ([(0.001, 10.0), (0.003, 15.0), (0.003, 15.0)], 25)
            };
            vec![
                spec("Filter envelope", "f", times, Some(offset)),
                spec("Amplitude envelope", "a", times, Some(offset + 2)),
            ]
        }
        17 => vec![spec("Amplitude envelope", "", SAMPLER, Some(136))],
        18 => {
            let times = [(0.0005, 10.0), (0.003, 15.0), (0.003, 15.0)];
            [
                "Filter envelope",
                "Amplitude envelope",
                "Modulation envelope",
            ]
            .into_iter()
            .zip(["fenv", "aenv", "menv"])
            .enumerate()
            .map(|(i, (title, prefix))| Spec {
                ids: TWIN_IDS,
                ..spec(title, prefix, times, Some(26 + (selection / 2) * 6 + i * 2))
            })
            .collect()
        }
        _ => Vec::new(),
    }
}

#[derive(Clone, Copy)]
struct Envelope {
    spec: Spec,
    indices: [usize; 7],
    defaults: [f64; 7],
    values: [f64; 7],
    release_locked: bool,
    fixed_release: bool,
    sustain_db: bool,
}

impl Envelope {
    fn bind(
        spec: Spec,
        kind: i32,
        selection: usize,
        registry: &[ndms_instruments::Parameter],
        params: &[Parameter],
    ) -> Option<Self> {
        let bank = if kind == 18 {
            ["lo.a.", "lo.b.", "up.a.", "up.b."][selection]
        } else {
            ""
        };
        let lookup = |prefix, id| {
            let index = registry.iter().position(|entry| {
                entry
                    .id
                    .strip_prefix(bank)
                    .and_then(|id| id.strip_prefix(prefix))
                    == Some(id)
            })?;
            let value = params
                .iter()
                .find_map(|param| {
                    param
                        .snapshot()
                        .filter(|(param_index, value)| *param_index == index && value.is_finite())
                })?
                .1;
            Some((
                index,
                value.clamp(0.0, 1.0),
                f64::from(registry[index].default),
            ))
        };
        let mut envelope = Self {
            spec,
            indices: [0; 7],
            defaults: [0.0; 7],
            values: [0.0, 0.0, 0.0, 0.0, 0.5, 0.5, 0.0],
            release_locked: kind == 13,
            fixed_release: match kind {
                13 => lookup("", "decayon")?.1 <= 0.5,
                14 => lookup("", "releaseon")?.1 <= 0.5,
                _ => false,
            },
            sustain_db: matches!(kind, 0 | 1 | 9 | 17),
        };
        for (slot, id) in spec
            .ids
            .into_iter()
            .enumerate()
            .filter(|(_, id)| !id.is_empty())
        {
            let (index, value, default) = lookup(spec.prefix, id)?;
            envelope.indices[slot] = index;
            envelope.values[slot] = value;
            envelope.defaults[slot] = default;
        }
        Some(envelope)
    }

    fn seconds(self, stage: usize) -> f64 {
        if stage == 2 && self.fixed_release {
            return 0.004;
        }
        let (min, max) = self.spec.times[stage];
        let value = self.values[[0, 1, 3][stage]];
        min * (max / min).powf(value)
    }

    fn time_drag(self, stage: usize, seconds: f64) -> f64 {
        let (min, max) = self.spec.times[stage];
        (seconds.clamp(min, max) / min).ln() / (max / min).ln()
    }

    fn sustain_text(self) -> String {
        let sustain = self.values[2];
        if !self.sustain_db {
            format!("{:.1}%", sustain * 100.0)
        } else if sustain < 0.0001 {
            "−∞ dB".to_owned()
        } else {
            format!("{:.1} dB", 20.0 * sustain.log10())
        }
    }

    fn parse(self, slot: usize, text: &str) -> Option<f64> {
        if slot == 2 {
            if !self.sustain_db {
                return Some((parse_parameter_quantity(text, "%")? / 100.0).clamp(0.0, 1.0));
            }
            let db = text.trim().to_ascii_lowercase().replace('−', "-");
            if matches!(db.trim_end_matches("db").trim(), "-∞" | "-inf") {
                return Some(0.0);
            }
            return Some(10_f64.powf(parse_parameter_quantity(&db, "db")?.min(0.0) / 20.0));
        }
        let stage = if slot == 3 { 2 } else { slot };
        let seconds = if self.seconds(stage) >= 1.0 {
            parse_parameter_quantity(text, "s")?
        } else {
            parse_parameter_quantity(text, "ms")? / 1000.0
        };
        Some(self.time_drag(stage, seconds))
    }

    fn stage_text(self, slot: usize) -> String {
        match slot {
            2 => self.sustain_text(),
            3 => time_text(self.seconds(2)),
            _ => time_text(self.seconds(slot)),
        }
    }

    fn total(self) -> f64 {
        (0..3).map(|stage| self.seconds(stage)).sum()
    }

    fn progress(self, scope: &[f32]) -> Option<(usize, f32)> {
        let start = self.spec.scope?;
        let &[stage, progress] = scope.get(start..start + 2)? else {
            return None;
        };
        if !matches!(stage, 0.0 | 1.0 | 2.0 | 3.0) || !progress.is_finite() {
            return None;
        }
        Some((
            stage as usize,
            if stage == 2.0 {
                0.5
            } else {
                progress.clamp(0.0, 1.0)
            },
        ))
    }
}

#[derive(Clone, Copy)]
struct Plot {
    bounds: Rect,
    x: [f32; 5],
    sustain: f32,
    bend: [f64; 4],
}

impl Plot {
    fn new(bounds: Rect, envelope: Envelope, pixels_per_second: f64) -> Self {
        let width = bounds.width();
        let left = bounds.left();
        let right = bounds.right();
        let width_for = |stage| ((envelope.seconds(stage) * pixels_per_second) as f32).max(2.0);
        let attack = (left + width_for(0)).min(right);
        let decay = (attack + width_for(1)).min(right);
        let hold = (decay + HOLD * width).min(right);
        let release = (hold + width_for(2)).min(right);
        let analog = if envelope.values[6] >= 0.5 { 0.6 } else { 0.0 };
        let curve = |index: usize| (2.0 * (envelope.values[index] - 0.5) + analog).clamp(-1.0, 1.0);
        Self {
            bounds,
            x: [left, attack, decay, hold, release],
            sustain: envelope.values[2] as f32,
            bend: [analog, curve(4), 0.0, curve(5)],
        }
    }

    fn point(self, stage: usize, progress: f32) -> Pos2 {
        let bend = self.bend[stage] as f32;
        let exponent = 1.0 + 4.0 * bend.abs();
        let shaped = if bend > 0.0 {
            1.0 - (1.0 - progress).powf(exponent)
        } else {
            progress.powf(exponent)
        };
        let [from, to] = match stage {
            0 => [0.0, 1.0],
            1 => [1.0, self.sustain],
            2 => [self.sustain; 2],
            _ => [self.sustain, 0.0],
        };
        egui::pos2(
            egui::lerp(self.x[stage]..=self.x[stage + 1], progress),
            self.bounds.bottom() - egui::lerp(from..=to, shaped) * self.bounds.height(),
        )
    }

    fn handles(self, envelope: Envelope) -> [(Handle, Pos2, bool); 5] {
        [
            (Handle::Attack, self.point(0, 1.0), true),
            (Handle::DecaySustain, self.point(1, 1.0), true),
            (
                Handle::Release,
                self.point(3, 1.0),
                !envelope.release_locked && !envelope.fixed_release,
            ),
            (
                Handle::DecayCurve,
                self.point(1, 0.5),
                !envelope.spec.ids[4].is_empty(),
            ),
            (
                Handle::ReleaseCurve,
                self.point(3, 0.5),
                !envelope.spec.ids[5].is_empty(),
            ),
        ]
    }

    fn hit(self, envelope: Envelope, point: Pos2) -> Option<Handle> {
        let grab = self.grab(envelope, point)?;
        (grab.1.distance(point) <= 8.0).then_some(grab.0)
    }

    /// What a press moves: the nearest breakpoint wherever it lands. A curve's diamond is a
    /// small target and wins only when the press is right on it (VoltEnv.cs:260-275).
    fn grab(self, envelope: Envelope, point: Pos2) -> Option<(Handle, Pos2)> {
        let distance = |pos: Pos2| (pos.x - point.x).abs() + (pos.y - point.y).abs();
        self.handles(envelope)
            .into_iter()
            .filter(|(_, _, enabled)| *enabled)
            .map(|(handle, pos, _)| (handle, pos))
            .filter(|(handle, pos)| !handle.bends() || distance(*pos) <= 12.0)
            .min_by(|a, b| distance(a.1).total_cmp(&distance(b.1)))
    }

    /// What a drag moves, as VoltEnv.cs:447-459 writes it.
    fn drag_text(self, envelope: Envelope, handle: Handle) -> String {
        let bend = |stage: usize| {
            let percent = (self.bend[stage] * 100.0).round() as i32;
            match percent {
                0 => "0".to_owned(),
                _ => format!("{percent:+}").replace('-', "−"),
            }
        };
        match handle {
            Handle::Attack => format!("A {}", envelope.stage_text(0)),
            Handle::DecaySustain => format!("D {}", envelope.stage_text(1)),
            Handle::Release => format!("R {}", envelope.stage_text(3)),
            Handle::DecayCurve => format!("D curve {}", bend(1)),
            Handle::ReleaseCurve => format!("R curve {}", bend(3)),
        }
    }

    fn field_at(self, point: Pos2) -> Option<usize> {
        if let Some(slot) = [0, 1, 3]
            .into_iter()
            .map(|slot| (slot, self.point(slot, 1.0).distance(point)))
            .filter(|(_, distance)| *distance <= 8.0)
            .min_by(|a, b| a.1.total_cmp(&b.1))
            .map(|(slot, _)| slot)
        {
            return Some(slot);
        }
        (self.x[0] - 4.0..=self.x[4] + 6.0)
            .contains(&point.x)
            .then(|| self.x[1..4].partition_point(|&x| x <= point.x))
    }
}

#[derive(Clone, Copy, PartialEq)]
enum Handle {
    Attack,
    DecaySustain,
    Release,
    DecayCurve,
    ReleaseCurve,
}

impl Handle {
    fn bends(self) -> bool {
        matches!(self, Self::DecayCurve | Self::ReleaseCurve)
    }

    fn slots(self) -> &'static [usize] {
        match self {
            Self::Attack => &[0],
            Self::DecaySustain => &[1, 2],
            Self::Release => &[3],
            Self::DecayCurve => &[4],
            Self::ReleaseCurve => &[5],
        }
    }
}

#[derive(Clone, Copy)]
struct Drag {
    stamp: Stamp,
    handle: Handle,
    origin: Pos2,
    pps: f64,
    height: f32,
}

impl Drag {
    fn values(self, mut envelope: Envelope, delta: Vec2) -> Envelope {
        let time = |stage| {
            if delta.x == 0.0 {
                envelope.values[[0, 1, 3][stage]]
            } else {
                envelope.time_drag(
                    stage,
                    envelope.seconds(stage) + f64::from(delta.x) / self.pps,
                )
            }
        };
        match self.handle {
            Handle::Attack => envelope.values[0] = time(0),
            Handle::DecaySustain => {
                envelope.values[1] = time(1);
                envelope.values[2] =
                    (envelope.values[2] - f64::from(delta.y / self.height)).clamp(0.0, 1.0);
            }
            Handle::Release => envelope.values[3] = time(2),
            Handle::DecayCurve | Handle::ReleaseCurve => {
                let slot = self.handle.slots()[0];
                envelope.values[slot] =
                    (envelope.values[slot] - f64::from(delta.y) / 160.0).clamp(0.0, 1.0);
            }
        }
        envelope
    }
}

pub(super) fn show(
    ui: &mut Ui,
    card: Card<'_>,
    chain: Chain<'_>,
    params: &[Parameter],
    commands: &mut Vec<Command>,
    scope: &[f32],
) {
    if card.stage != DeviceKind::Instrument {
        return;
    }
    let Some(kind) = builtin_kind(card.stage, card.value) else {
        return;
    };
    let Some(reg) = ndms_instruments::REGISTRATIONS
        .iter()
        .find(|reg| reg.kind == kind)
    else {
        return;
    };
    let stamp = chain.session.stamp();
    let mut selection = if kind == super::operator::KIND {
        super::operator::envelope_target(ui)
    } else {
        0
    };
    ui.push_id(("instrument-envelope", card.id, stamp.generation), |ui| {
        let options: &[&str] = match kind {
            18 => &["Lower A", "Lower B", "Upper A", "Upper B"],
            _ => &[],
        };
        if !options.is_empty() {
            let key = ui.id().with("envelope-target");
            selection = super::twin::turned_to(ui, card)
                .or_else(|| ui.data(|data| data.get_temp(key)))
                .unwrap_or_default();
            ComboBox::from_id_salt("envelope-target").show_index(
                ui,
                &mut selection,
                options.len(),
                |index| options[index],
            );
            ui.data_mut(|data| data.insert_temp(key, selection));
        }
        let envelopes = specs(kind, selection)
            .into_iter()
            .filter_map(|spec| Envelope::bind(spec, kind, selection, reg.parameters, params))
            .collect::<Vec<_>>();
        let span = envelopes
            .iter()
            .map(|envelope| envelope.total())
            .fold(MIN_SPAN, f64::max);
        let mut panel = |ui: &mut Ui, envelope: Envelope| {
            ui.push_id((selection, envelope.spec.title), |ui| {
                let ctx = ui.ctx().clone();
                let mut edit = |slot: usize, value: f64, released: bool| {
                    let index = envelope.indices[slot];
                    let edit = Command::SetDeviceParameter {
                        device: card.id,
                        index,
                        value,
                    };
                    if ndms_instruments::named_automation_parameter(kind, index).is_some() {
                        crate::record::parameters::touch(&ctx, stamp, edit.clone(), released);
                    }
                    if released && envelope.values[slot] != value {
                        commands.push(edit);
                    }
                };
                ui.horizontal_wrapped(|ui| {
                    ui.label(envelope.spec.title);
                    if let Some(target) = target(kind, envelope.spec.prefix, reg.parameters, params)
                    {
                        ui.label(theme::secondary(target));
                    }
                    if !envelope.spec.ids[6].is_empty() {
                        let exponential = envelope.values[6] >= 0.5;
                        for (mode, label) in [(false, "Lin"), (true, "Exp")] {
                            let response = ui.selectable_label(exponential == mode, label);
                            super::parameters::instrument_control(
                                ui,
                                &response,
                                card,
                                chain,
                                envelope.indices[6],
                            );
                            if response.clicked() && exponential != mode {
                                edit(6, f64::from(mode), true);
                            }
                        }
                    }
                });
                let plot = draw(ui, envelope, span, (card.id, stamp), scope, edit);
                // A cable finds one stage in each quarter of the plot (VoltEnv.cs:178-186).
                let (response, bounds, stages) = plot;
                for (stage, &index) in envelope.indices[..stages].iter().enumerate() {
                    let quarter = bounds.width() / 4.0;
                    let region = Rect::from_min_size(
                        bounds.min + egui::vec2(quarter * stage as f32, 0.0),
                        egui::vec2(quarter, bounds.height()),
                    );
                    cv_control_region(ui, &response, index, region);
                }
            });
        };
        // These three cards draw their pair side by side on one time scale.
        if matches!(kind, 5..=7) && ui.available_width() >= 340.0 {
            ui.columns(2, |columns| {
                for (column, envelope) in columns.iter_mut().zip(envelopes) {
                    panel(column, envelope);
                }
            });
        } else {
            for envelope in envelopes {
                panel(ui, envelope);
            }
        }
    });
}

/// Where an envelope lands, as its card names it.
fn target(
    kind: i32,
    prefix: &str,
    definitions: &[ndms_instruments::Parameter],
    params: &[Parameter],
) -> Option<String> {
    match (kind, prefix) {
        (5, "") => Some("→ Amp".into()),
        (5, _) => Some(super::aurora::envelope_target(|id| {
            let index = definitions.iter().position(|p| p.id == id);
            index
                .and_then(|index| params.get(index))
                .map_or(0.5, Parameter::value)
        })),
        (6 | 7, "") => Some("→ Level".into()),
        (6 | 7, _) => Some("→ Cutoff".into()),
        _ => None,
    }
}

fn stage_slots(slot: usize) -> &'static [usize] {
    [&[0][..], &[1, 2], &[2], &[3]][slot]
}

fn draw(
    ui: &mut Ui,
    envelope: Envelope,
    span: f64,
    (device, stamp): (ndms_session::DeviceId, Stamp),
    scope: &[f32],
    mut edit: impl FnMut(usize, f64, bool),
) -> (egui::Response, Rect, usize) {
    let (rect, response) = ui.allocate_exact_size(
        egui::vec2(ui.available_width().max(32.0), 100.0),
        Sense::click_and_drag(),
    );
    let bounds = Rect::from_min_max(
        rect.min + egui::vec2(GUTTER, 8.0),
        rect.max - egui::vec2(8.0, 24.0),
    );
    let key = response.id.with("envelope-gesture");
    let pps = f64::from(bounds.width() * (1.0 - HOLD)) / span;
    let plot = Plot::new(bounds, envelope, pps);
    let escape = ui.input(|input| input.key_pressed(egui::Key::Escape) || !input.focused);
    let mut drag = ui
        .data_mut(|data| data.get_temp::<Drag>(key))
        .filter(|drag| drag.stamp == stamp);
    let pointer = response.interact_pointer_pos();
    let mut preview = envelope;
    let count = if envelope.release_locked || envelope.fixed_release {
        3
    } else {
        4
    };
    let hit = pointer
        .and_then(|p| plot.field_at(p))
        .filter(|&slot| slot < count);
    if escape || graph_entry::option_clicked(ui, &response) {
        drag = None;
    } else if response.double_clicked_by(egui::PointerButton::Primary) {
        let slots = pointer
            .and_then(|pos| plot.hit(envelope, pos))
            .map(Handle::slots)
            .or_else(|| hit.map(stage_slots))
            .unwrap_or_default();
        for &slot in slots {
            preview.values[slot] = envelope.defaults[slot];
            if preview.values[slot] != envelope.values[slot] {
                edit(slot, preview.values[slot], true);
            }
        }
    } else {
        if response.drag_started_by(egui::PointerButton::Primary)
            && let Some(origin) = ui.input(|input| input.pointer.press_origin())
            && let Some((handle, at)) = plot.grab(envelope, origin)
        {
            drag = Some(Drag {
                stamp,
                handle,
                // A breakpoint goes to the pointer; a bend follows how far the pointer moves.
                origin: if handle.bends() { origin } else { at },
                pps,
                height: bounds.height(),
            });
        }
        if let Some(active) = drag {
            if let Some(pos) = pointer {
                preview = active.values(envelope, pos - active.origin);
                let released = response.drag_stopped_by(egui::PointerButton::Primary);
                for &slot in active.handle.slots() {
                    edit(slot, preview.values[slot], released);
                }
            }
            if !response.dragged_by(egui::PointerButton::Primary) {
                drag = None;
            }
        }
    }
    ui.data_mut(|data| {
        if let Some(drag) = drag {
            data.insert_temp(key, drag);
        } else {
            data.remove::<Drag>(key);
        }
    });
    let active = drag
        .map(|drag| match drag.handle {
            Handle::Attack => 0,
            Handle::DecaySustain | Handle::DecayCurve => 1,
            Handle::Release | Handle::ReleaseCurve => 3,
        })
        .or_else(|| response.hover_pos().and_then(|pos| plot.field_at(pos)));
    paint(
        ui,
        rect,
        Plot::new(bounds, preview, drag.map_or(pps, |drag| drag.pps)),
        preview,
        scope,
        drag.map_or(pps, |drag| drag.pps),
        (active, drag.map(|drag| drag.handle)),
    );
    let fields = [0, 1, 2, 3].map(|slot| Field {
        label: ["Attack", "Decay", "Sustain", "Release"][slot],
        center: plot.point([0, 1, 1, 3][slot], 1.0),
        initial: envelope.stage_text(slot),
    });
    graph_entry::show(
        ui,
        &response,
        (device, stamp),
        rect,
        &fields[..count],
        hit,
        |slot, change| {
            let value = match change {
                Edit::Reset => {
                    for &index in stage_slots(slot) {
                        if envelope.defaults[index] != envelope.values[index] {
                            edit(index, envelope.defaults[index], true);
                        }
                    }
                    return false;
                }
                Edit::Type(text) => envelope.parse(slot, text),
            };
            if let Some(value) = value
                && value as f32 != envelope.values[slot] as f32
            {
                edit(slot, value, true);
                return true;
            }
            false
        },
    );
    let response = response.on_hover_text(loc(
        "Option-click a stage to type · Tab to move · Double-click a handle to reset",
    ));
    ui.label(theme::secondary(format!(
        "A {}  ·  D {}  ·  S {}  ·  R {}",
        time_text(preview.seconds(0)),
        time_text(preview.seconds(1)),
        preview.sustain_text(),
        time_text(preview.seconds(2))
    )));
    (response, bounds, count)
}

fn time_text(seconds: f64) -> String {
    if seconds < 1.0 {
        format!("{:.1} ms", seconds * 1000.0)
    } else {
        format!("{seconds:.2} s")
    }
}

fn paint(
    ui: &Ui,
    rect: Rect,
    plot: Plot,
    envelope: Envelope,
    scope: &[f32],
    pps: f64,
    (active, held): (Option<usize>, Option<Handle>),
) {
    if !ui.is_rect_visible(rect) {
        return;
    }
    let painter = ui.painter_at(rect);
    let panel = ui.visuals().extreme_bg_color;
    let grid = ui.visuals().widgets.noninteractive.bg_stroke;
    let ink = ui.visuals().selection.stroke.color;
    let axis = ui.visuals().weak_text_color();
    let font = FontId::monospace(9.0);
    painter.rect_filled(rect, 4.0, panel);
    for level in [75, 50, 25] {
        let y = plot.bounds.bottom() - plot.bounds.height() * level as f32 / 100.0;
        painter.hline(plot.bounds.left() - 3.0..=rect.right() - 1.0, y, grid);
        painter.text(
            egui::pos2(plot.bounds.left() - 6.0, y),
            Align2::RIGHT_CENTER,
            format!("{level}%"),
            FontId::monospace(7.5),
            axis,
        );
    }
    painter.rect_filled(
        Rect::from_x_y_ranges(plot.x[2]..=plot.x[3], plot.bounds.y_range()),
        0.0,
        axis.gamma_multiply(0.13),
    );
    let mut line = Vec::with_capacity(74);
    line.push(plot.point(0, 0.0));
    for stage in 0..4 {
        let steps = if stage == 2 { 1 } else { 24 };
        for step in 1..=steps {
            line.push(plot.point(stage, step as f32 / steps as f32));
        }
        let bar = Rect::from_min_size(
            egui::pos2(plot.x[stage] + 0.5, plot.bounds.bottom() + 3.0),
            egui::vec2((plot.x[stage + 1] - plot.x[stage] - 1.).max(1.), 9.0),
        );
        let lit = active == Some(stage);
        painter.rect_filled(
            bar,
            1.0,
            if lit {
                ink.gamma_multiply(0.30)
            } else {
                ui.visuals().widgets.inactive.bg_fill
            },
        );
        if bar.width() > 8.0 {
            painter.text(
                bar.center(),
                Align2::CENTER_CENTER,
                ["A", "D", "S", "R"][stage],
                font.clone(),
                if lit { ui.visuals().text_color() } else { axis },
            );
        }
    }
    // Pair each curve vertex with its projection on the baseline. The outline is not convex.
    let mut area = egui::Mesh::default();
    area.reserve_vertices(2 * line.len());
    area.reserve_triangles(2 * (line.len() - 1));
    let wash = ink.gamma_multiply(0.14);
    for (index, &point) in line.iter().enumerate() {
        area.colored_vertex(point, wash);
        area.colored_vertex(egui::pos2(point.x, plot.bounds.bottom()), wash);
        if index > 0 {
            let i = (index * 2) as u32;
            area.add_triangle(i - 2, i - 1, i);
            area.add_triangle(i, i - 1, i + 1);
        }
    }
    painter.add(area);
    painter.add(Shape::line(line, Stroke::new(1.5, ink)));

    let level = painter.layout_no_wrap(envelope.sustain_text(), font.clone(), ink);
    let size = level.size() + egui::vec2(6., 2.);
    let hold = plot.point(2, 1.);
    if size.x < rect.width() {
        let left = rect.right() - size.x - 2.;
        let mut top = hold.y - size.y * 0.5;
        if left <= hold.x + 4. {
            // Leave the sustain point and short release handles accessible on narrow cards.
            top = if hold.y < plot.bounds.center().y {
                hold.y + 6.
            } else {
                hold.y - size.y - 6.
            };
        }
        let badge = Rect::from_min_size(
            egui::pos2(
                left,
                top.clamp(rect.top() + 1., plot.bounds.bottom() + 1. - size.y),
            ),
            size,
        );
        if left > hold.x + 4. {
            painter.extend(Shape::dashed_line(
                &[hold, egui::pos2(left - 1., hold.y)],
                Stroke::new(1., ink.gamma_multiply(0.56)),
                3.,
                3.,
            ));
        }
        painter.rect_filled(badge, 2., panel);
        painter.rect_filled(badge, 2., wash);
        painter.galley(badge.min + egui::vec2(3., 1.), level, ink);
    }
    for (handle, pos, enabled) in plot.handles(envelope) {
        // The dragged one fills, and a breakpoint gets a halo.
        let on = held == Some(handle);
        let ground = if on { ink } else { panel };
        if handle.bends() {
            if !enabled {
                continue;
            }
            let reach = if on { 4.5 } else { 3.5 };
            let corners = [
                egui::vec2(0.0, -reach),
                egui::vec2(reach, 0.0),
                egui::vec2(0.0, reach),
                egui::vec2(-reach, 0.0),
            ];
            painter.add(Shape::convex_polygon(
                corners.map(|offset| pos + offset).to_vec(),
                ground,
                Stroke::new(1.0, ink),
            ));
        } else if enabled {
            if on {
                painter.circle_filled(pos, 8.0, ink.gamma_multiply(0.25));
            }
            painter.circle(pos, 3.5, ground, Stroke::new(1.3, ink));
        } else {
            painter.circle_filled(pos, 2.0, ink);
        }
    }
    if plot.x[3] - plot.x[2] > 26.0 {
        painter.text(
            egui::pos2((plot.x[3] + plot.x[2]) / 2.0, plot.bounds.top()),
            Align2::CENTER_TOP,
            "Held",
            font.clone(),
            axis,
        );
    }
    if let Some((stage, progress)) = envelope.progress(scope) {
        ui.ctx()
            .request_repaint_after(std::time::Duration::from_millis(32));
        painter.circle(
            plot.point(stage, progress),
            3.2,
            ui.visuals().text_color(),
            Stroke::new(1.2, panel),
        );
    }
    let step = f64::from(plot.bounds.width() * (1.0 - HOLD)) / pps / 3.0;
    let order = 10_f64.powf(step.log10().floor());
    let step = [1.0, 2.0, 5.0, 10.0]
        .into_iter()
        .map(|multiple| multiple * order)
        .min_by(|a, b| (a - step).abs().total_cmp(&(b - step).abs()))
        .unwrap();
    let mut label_end = rect.left();
    for [from, to] in [[plot.x[0], plot.x[2]], [plot.x[3], plot.x[4]]] {
        for tick in 0..7 {
            let seconds = f64::from(tick) * step;
            let x = from + (seconds * pps) as f32;
            if x > to {
                break;
            }
            painter.vline(x, plot.bounds.y_range(), grid);
            let caption = if tick == 0 {
                "0".into()
            } else {
                time_text(seconds)
            };
            let galley = painter.layout_no_wrap(caption, font.clone(), axis);
            let x = x.min(rect.right() - galley.size().x);
            if x >= label_end {
                label_end = x + galley.size().x + 5.0;
                painter.galley(egui::pos2(x, rect.bottom() - 10.0), galley, axis);
            }
        }
    }
    if let Some((held, anchor, _)) =
        (plot.handles(envelope).into_iter()).find(|(handle, ..)| held == Some(*handle))
    {
        let text = plot.drag_text(envelope, held);
        let text = painter.layout_no_wrap(text, font, ui.visuals().text_color());
        let size = text.size() + egui::vec2(8.0, 3.0);
        let left = (anchor.x - size.x / 2.0)
            .min(rect.right() - size.x - 1.0)
            .max(rect.left() + 1.0);
        let above = anchor.y - size.y - 9.0;
        let top = if above < rect.top() + 1.0 {
            anchor.y + 10.0
        } else {
            above
        };
        let tip = Rect::from_min_size(egui::pos2(left, top), size);
        let raised = ui.visuals().widgets.inactive.bg_fill;
        painter.rect(tip, 2.0, raised, grid, egui::StrokeKind::Inside);
        painter.galley(tip.min + egui::vec2(4.0, 1.5), text, Color32::PLACEHOLDER);
    }
}

#[cfg(test)]
mod tests;
