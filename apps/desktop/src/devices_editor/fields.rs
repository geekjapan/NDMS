// SPDX-License-Identifier: AGPL-3.0-only
// Readouts follow NotaNum.cs and the instrument cards at Nota ea4778c2.
// Copyright (c) 2026 Nota DAW Team and contributors. See AUTHORS and LICENSES/.

use crate::settings::loc;
use eframe::egui::{self, ComboBox, Label, Response, Sense, Shape, Slider, Stroke, Ui, vec2};
use ndms_session::{Command, Stamp};

use super::{
    Card, Chain, kind,
    parameters::{
        Parameter, cv_control, focus::Scope, instrument_control, record_touch, units::Quantity,
    },
    volt::{cell, wheel},
};
use crate::{
    mixer::{self, parse_parameter_quantity as number},
    theme,
};

pub(super) mod parts;
#[cfg(test)]
mod tests;
pub(super) mod tips;

/// How a stored 0–1 value reads in the engine's own unit.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) enum Unit {
    /// Linear, with a fixed number of decimals. A range below zero prints its sign.
    Range(f64, f64, &'static str, usize),
    /// A signed range in tenths whose middle also shows its tenths: `0.0 dB`.
    Tenths(f64, f64, &'static str),
    /// Linear, stored on whole steps.
    Steps(f64, f64, &'static str),
    Hertz(f64, f64),
    /// A rate that reads as its beat division while the LFO follows the song.
    Synced(&'static str, f64, f64),
    Seconds(f64, f64),
    /// Seconds, or off at the bottom of the range.
    Glide(f64, f64),
    /// Seconds, or off in the lowest 0.2 % of the range.
    Late(f64, f64),
    /// Seconds along a straight line, or along a square when the flag is set.
    Span(f64, bool),
    /// Percent, or off at the bottom of the range.
    Amount,
    Pan,
    /// Where a wave starts, or free at the bottom of the range.
    Phase,
    /// The equal-gain balance of two resonators.
    Mix,
    /// A position among this many wavetable frames.
    Frame(usize),
    /// Linear from nothing up to this much either way.
    Either(f64, &'static str),
    /// A linear gain that reads in decibels.
    Gain,
    /// Seconds, or none at the bottom of the range.
    Lag(f64, f64),
    /// Hertz along the first range that stay inside the second.
    Kept([f64; 2], [f64; 2]),
    /// Whole cents to either side.
    Within(f64),
    /// A MIDI key.
    Key,
    /// How this many voices divide between two layers.
    Voices(usize),
    /// A continuous value whose regions have names. Each reads up to its limit, and an
    /// empty name reads as a percentage.
    Regions(&'static [(f64, &'static str)]),
    /// An entry of a list, stored as its index over the scale.
    Entry(&'static [&'static str], f64),
}

pub(super) const PERCENT: Unit = Unit::Range(0., 100., "%", 0);
pub(super) const BIPOLAR: Unit = Unit::Range(-100., 100., "%", 0);
const BEND_STOPS: &[(f64, &str)] = &[(1. / 11., "±2"), (4. / 11., "±5"), (1., "±12")];
const OFF: f64 = 0.001;
const LATE: f64 = 0.002;

impl Unit {
    pub(super) fn format(self, raw: f64) -> String {
        let ratio = |lo: f64, hi: f64| lo * (hi / lo).powf(raw);
        match self {
            Self::Range(lo, hi, unit, decimals) => {
                let scale = 10_f64.powi(decimals as i32);
                let value = ((lo + raw * (hi - lo)) * scale).round() / scale;
                let space = if matches!(unit, "" | "%" | "×") {
                    ""
                } else {
                    " "
                };
                if value == 0. && lo < 0. {
                    format!("0{space}{unit}")
                } else if lo < 0. {
                    format!("{value:+.decimals$}{space}{unit}").replace('-', "−")
                } else {
                    format!("{value:.decimals$}{space}{unit}")
                }
            }
            Self::Tenths(lo, hi, unit) => {
                let text = Self::Range(lo, hi, unit, 1).format(raw);
                match text.strip_prefix('0') {
                    Some(unit) => format!("0.0{unit}"),
                    None => text,
                }
            }
            Self::Steps(lo, hi, unit) => Self::Range(lo, hi, unit, 0).format(raw),
            Self::Synced(division, ..) => division.into(),
            Self::Hertz(lo, hi) => hertz(ratio(lo, hi)),
            Self::Kept([lo, hi], [least, most]) => hertz(ratio(lo, hi).clamp(least, most)),
            Self::Seconds(lo, hi) => match ratio(lo, hi) {
                seconds if seconds < 0.9995 => format!("{:.0} ms", seconds * 1000.),
                seconds => format!("{seconds:.2} s"),
            },
            Self::Glide(..) | Self::Amount if raw <= OFF => "off".into(),
            Self::Lag(..) if raw <= OFF => "0 ms".into(),
            Self::Late(..) if raw < LATE => "off".into(),
            Self::Glide(lo, hi) | Self::Lag(lo, hi) | Self::Late(lo, hi) => {
                Self::Seconds(lo, hi).format(raw)
            }
            Self::Span(max, square) => {
                match max
                    * if square {
                        raw * raw
                    } else {
                        raw.max(0.001 / max)
                    } {
                    seconds if seconds < 0.9995 => format!("{:.0} ms", seconds * 1000.),
                    seconds => format!("{seconds:.2} s"),
                }
            }
            Self::Amount => PERCENT.format(raw),
            Self::Pan => match ((raw - 0.5) * 200.).round() {
                0. => "C".into(),
                pan if pan < 0. => format!("L{:.0}", -pan),
                pan => format!("R{pan:.0}"),
            },
            Self::Phase if raw <= OFF => "free".into(),
            Self::Phase => format!("{:.0}°", raw * 360.),
            Self::Mix => {
                let gain = |share: f64| (200. * share).min(100.);
                format!("{:.0} / {:.0}", gain(1. - raw), gain(raw))
            }
            Self::Either(_, unit) if raw < 0.0005 => format!("0 {unit}"),
            Self::Either(most, unit) => format!("±{:.1} {unit}", raw * most),
            Self::Frame(0 | 1) => "1/1".into(),
            Self::Frame(frames) => {
                format!("{:.0}/{frames}", 1. + (raw * (frames - 1) as f64).round())
            }
            Self::Gain => match 20. * raw.log10() {
                db if db > -99. => format!("{db:.1} dB").replace('-', "−"),
                _ => "−∞ dB".into(),
            },
            Self::Within(max) => format!("±{:.0} c", raw * max),
            Self::Key => crate::editor::note_name((raw * 127.).round() as u8),
            Self::Voices(all) => {
                let lower = Self::lower_voices(raw, all);
                format!("{lower} + {}", all - lower)
            }
            Self::Regions(regions) => match regions.iter().find(|&&(limit, _)| raw <= limit) {
                Some((_, name)) if !name.is_empty() => (*name).into(),
                _ => PERCENT.format(raw),
            },
            Self::Entry(names, scale) => names
                .get((raw * scale).round() as usize)
                .map_or_else(|| "—".into(), |name| (*name).into()),
        }
    }

    pub(super) fn parse(self, text: &str) -> Option<f64> {
        let text = text.trim();
        let ratio = |value: f64, lo: f64, hi: f64| (value.max(lo) / lo).ln() / (hi / lo).ln();
        let raw = match self {
            Self::Range(lo, hi, unit, _)
            | Self::Steps(lo, hi, unit)
            | Self::Tenths(lo, hi, unit) => {
                let unit = if unit == "c" { "ct" } else { unit };
                let cents = text.replace('¢', "ct");
                let text = match cents.strip_suffix(['c', 'C']) {
                    Some(value) if unit == "ct" => value,
                    _ => &cents,
                };
                (number(text, unit)? - lo) / (hi - lo)
            }
            Self::Hertz(lo, hi) | Self::Synced(_, lo, hi) | Self::Kept([lo, hi], _) => {
                ratio(number(text, "hz")?, lo, hi)
            }
            Self::Glide(..) | Self::Late(..) | Self::Amount if text.eq_ignore_ascii_case("off") => {
                0.
            }
            Self::Lag(..) if number(text, "ms")? <= 0. => 0.,
            Self::Seconds(lo, hi) | Self::Glide(lo, hi) | Self::Lag(lo, hi) => {
                ratio(number(text, "ms")? / 1000., lo, hi)
            }
            Self::Late(lo, hi) => match number(text, "ms")? / 1000. {
                seconds if seconds <= 0. => 0.,
                seconds => ratio(seconds, lo, hi).max(LATE),
            },
            Self::Span(max, square) => {
                let raw = (number(text, "ms")? / 1000. / max).max(0.);
                if square { raw.sqrt() } else { raw }
            }
            Self::Amount => number(text, "%")? / 100.,
            Self::Phase if text.eq_ignore_ascii_case("free") => 0.,
            Self::Phase => number(text, "°")? / 360.,
            Self::Pan => 0.5 + number(text, "balance")? / 200.,
            Self::Mix => {
                let (first, second) = text.split_once('/')?;
                let (first, second) = (number(first, "%")? / 200., number(second, "%")? / 200.);
                if first < 0.5 { 1. - first } else { second }
            }
            Self::Either(most, unit) => number(text.trim_start_matches('±'), unit)? / most,
            Self::Gain => {
                let text = text.to_lowercase().replace('−', "-");
                if matches!(text.trim_end_matches("db").trim(), "-∞" | "-inf") {
                    0.
                } else {
                    10_f64.powf(number(&text, "db")? / 20.)
                }
            }
            Self::Within(max) => {
                let text = text.trim_start_matches('±').replace('¢', "c");
                number(&text, "c")?.round() / max
            }
            Self::Key => {
                let named = |key: &u8| crate::editor::note_name(*key).eq_ignore_ascii_case(text);
                match (0..=127).find(named) {
                    Some(key) => f64::from(key) / 127.,
                    None => number(text, "")?.round() / 127.,
                }
            }
            Self::Voices(all) => {
                let lower = text.split_once('+').map_or(text, |(lower, _)| lower);
                let lower = number(lower, "")?.round() as usize;
                (0..=4)
                    .map(|step| f64::from(step) / 4.)
                    .find(|&raw| Self::lower_voices(raw, all) == lower)?
            }
            Self::Regions(regions) => {
                let mut start = 0.;
                for &(limit, name) in regions {
                    if !name.is_empty() && name.eq_ignore_ascii_case(text) {
                        // The ends of the range are exact, a region between them its middle.
                        return Some(match (start == 0., limit >= 1.) {
                            (true, _) => 0.,
                            (_, true) => 1.,
                            _ => (start + limit) / 2.,
                        });
                    }
                    start = limit;
                }
                number(text, "%")? / 100.
            }
            Self::Entry(names, scale) => {
                let entry = names
                    .iter()
                    .position(|name| name.eq_ignore_ascii_case(text))?;
                entry as f64 / scale
            }
            Self::Frame(0 | 1) => return None,
            Self::Frame(frames) => {
                let frame = text.split_once('/').map_or(text, |(frame, _)| frame);
                (number(frame, "")?.round() - 1.) / (frames - 1) as f64
            }
        };
        raw.is_finite().then(|| self.snap(raw.clamp(0., 1.)))
    }

    pub(super) fn snap(self, raw: f64) -> f64 {
        match self {
            Self::Steps(lo, hi, _) => (raw * (hi - lo)).round() / (hi - lo),
            Self::Key => (raw * 127.).round() / 127.,
            _ => raw,
        }
    }

    /// Two to all but two, in pairs (Twin::lowerShare).
    pub(super) fn lower_voices(raw: f64, all: usize) -> usize {
        (2 + 2 * (raw * 4.).round() as usize).clamp(2, all.max(4) - 2)
    }

    fn width(self) -> f32 {
        match self {
            Self::Mix => 72.,
            Self::Hertz(..) | Self::Kept(..) => 58.,
            Self::Regions(..) => 76.,
            _ => 52.,
        }
    }
}

fn hertz(hz: f64) -> String {
    match hz {
        hz if hz < 0.995 => format!("{hz:.2} Hz"),
        hz if hz < 9.995 => format!("{hz:.1} Hz"),
        hz if hz < 999.5 => format!("{hz:.0} Hz"),
        hz if hz < 9_950. => format!("{:.1} kHz", hz / 1000.),
        hz => format!("{:.0} kHz", hz / 1000.),
    }
}

#[derive(Clone, Copy)]
pub(super) enum Wave {
    Sine,
    Triangle,
    Saw,
    Square,
}

impl Wave {
    const NAMES: [&str; 4] = ["sine", "triangle", "saw", "square"];

    fn points(self) -> Vec<[f32; 2]> {
        match self {
            Self::Sine => (0..=16)
                .map(|i| i as f32 / 16.)
                .map(|x| [x, (x * std::f32::consts::TAU).sin()])
                .collect(),
            Self::Triangle => vec![[0., 0.], [0.25, 1.], [0.75, -1.], [1., 0.]],
            Self::Saw => vec![[0., -1.], [1., 1.], [1., -1.]],
            Self::Square => vec![[0., -1.], [0., 1.], [0.5, 1.], [0.5, -1.], [1., -1.]],
        }
    }
}

/// One instrument card's controls, looked up by parameter ID. Every control records
/// automation and carries the automation and CV menu.
pub(super) struct Fields<'a> {
    pub(super) card: Card<'a>,
    pub(super) chain: Chain<'a>,
    pub(super) params: &'a [Parameter],
    pub(super) commands: &'a mut Vec<Command>,
    kind: i32,
    definitions: &'static [ndms_instruments::Parameter],
}

impl<'a> Fields<'a> {
    pub(super) fn new(
        card: Card<'a>,
        chain: Chain<'a>,
        params: &'a [Parameter],
        commands: &'a mut Vec<Command>,
    ) -> Option<Self> {
        let kind = kind(card)?;
        let registration = ndms_instruments::REGISTRATIONS
            .iter()
            .find(|entry| entry.kind == kind)?;
        Some(Self {
            card,
            chain,
            params,
            commands,
            kind,
            definitions: registration.parameters,
        })
    }

    pub(super) fn parameter(&self, id: &str) -> Option<(usize, f64)> {
        let index = self.definitions.iter().position(|p| p.id == id)?;
        Some((index, self.params.get(index)?.value().clamp(0., 1.)))
    }

    pub(super) fn value(&self, id: &str) -> f64 {
        self.parameter(id).map_or(0., |(_, value)| value)
    }

    pub(super) fn default_value(&self, index: usize) -> f64 {
        f64::from(self.definitions[index].default)
    }

    pub(super) fn on(&self, id: &str) -> bool {
        self.value(id) >= 0.5
    }

    pub(super) fn set(&mut self, id: &str, value: f64) {
        if (self.value(id) - value).abs() > 1e-7 {
            self.commit(id, value);
        }
    }

    /// Writes even an unchanged value, which ends a recorded gesture that came back.
    pub(super) fn commit(&mut self, id: &str, value: f64) {
        if let Some((index, _)) = self.parameter(id) {
            self.commands.push(Command::SetDeviceParameter {
                device: self.card.id,
                index,
                value,
            });
        }
    }

    fn name(&self, index: usize) -> &'static str {
        ndms_instruments::parameter_name(self.kind, index).unwrap_or(self.definitions[index].id)
    }

    /// Tells on hover what a control does, where its caption leaves that open.
    fn explain(&self, response: Response, id: &str) -> Response {
        match tips::parameter(self.kind, id) {
            Some(tip) => response.on_hover_text(tip),
            None => response,
        }
    }

    /// Adds the automation and CV menu for a parameter to any control.
    pub(super) fn control(&self, ui: &Ui, response: &Response, id: &str) {
        if let Some((index, _)) = self.parameter(id) {
            instrument_control(ui, response, self.card, self.chain, index);
        }
    }

    pub(super) fn touch(&self, ui: &Ui, id: &str, touch: Option<(f64, bool)>) {
        if let Some((index, _)) = self.parameter(id) {
            record_touch(ui, self.card, self.chain, index, touch);
        }
    }

    pub(super) fn number(&mut self, ui: &mut Ui, id: &str, caption: &str, unit: Unit) {
        self.number_showing(ui, id, caption, unit, self.value(id));
    }

    /// A number that reads `shown` instead of the stored value, for a drag elsewhere on the card.
    pub(super) fn number_showing(
        &mut self,
        ui: &mut Ui,
        id: &str,
        caption: &str,
        unit: Unit,
        shown: f64,
    ) {
        let Some((index, _)) = self.parameter(id) else {
            return;
        };
        // A grid centres a cell in its row by the asked height, so a bare value asks for all of it.
        let height = if caption.is_empty() {
            ui.spacing().interact_size.y
        } else {
            0.
        };
        let layout = egui::Layout::top_down(egui::Align::Min);
        // The cell comes first: a wrapping row places it, but not a scope around it.
        ui.allocate_ui_with_layout(vec2(unit.width(), height), layout, |ui| {
            ui.push_id(id, |ui| {
                if !caption.is_empty() {
                    let name = self.name(index);
                    let about = tips::parameter(self.kind, id)
                        .map_or_else(|| name.to_owned(), |tip| format!("{name}\n{tip}"));
                    let title = ui
                        .add(Label::new(theme::secondary(caption)).truncate())
                        .on_hover_text(about);
                    cv_control(ui, &title, index);
                }
                ui.spacing_mut().interact_size.x = unit.width();
                self.field(ui, id, unit, shown);
            });
        });
    }

    /// A bare number of the given width.
    pub(super) fn number_in(&mut self, ui: &mut Ui, id: &str, unit: Unit, width: f32) {
        ui.scope(|ui| {
            ui.spacing_mut().interact_size.x = width;
            self.field(ui, id, unit, self.value(id));
        });
    }

    /// Whether the pointer or the keyboard holds the number.
    fn field(&mut self, ui: &mut Ui, id: &str, unit: Unit, shown: f64) -> bool {
        let Some((index, _)) = self.parameter(id) else {
            return false;
        };
        let (commit, response, touch) = Scope::new(ui, self.card.id, self.chain.session.stamp())
            .field(
                ui,
                index,
                self.name(index),
                Quantity::Card(unit),
                shown,
                self.default_value(index),
            );
        record_touch(ui, self.card, self.chain, index, touch);
        instrument_control(ui, &response, self.card, self.chain, index);
        if let Some(value) = commit {
            self.set(id, value);
        }
        response.has_focus() || response.dragged()
    }

    /// Side-by-side choices spread evenly over the parameter.
    pub(super) fn chips(&mut self, ui: &mut Ui, id: &str, name: &str, options: &[&str]) {
        let last = (options.len() - 1) as f64;
        let selected = (self.value(id) * last).round() as usize;
        for (i, label) in options.iter().enumerate() {
            self.chip(ui, id, name, label, i as f64 / last, i == selected);
        }
    }

    /// Side-by-side presets of a continuous parameter.
    fn stops(&mut self, ui: &mut Ui, id: &str, stops: &[(f64, &str)]) {
        let value = self.value(id);
        for &(stop, label) in stops {
            self.chip(ui, id, "", label, stop, (value - stop).abs() < 1e-4);
        }
    }

    fn chip(&mut self, ui: &mut Ui, id: &str, name: &str, label: &str, stop: f64, selected: bool) {
        if self.choice(ui, id, name, label, selected) && !selected {
            self.set(id, stop);
        }
    }

    /// One of several choices that share a parameter. Says whether it was clicked.
    pub(super) fn choice(
        &self,
        ui: &mut Ui,
        id: &str,
        name: &str,
        label: &str,
        selected: bool,
    ) -> bool {
        let response = ui.selectable_label(selected, label);
        if !name.is_empty() {
            response.widget_info(|| {
                egui::WidgetInfo::selected(
                    egui::WidgetType::SelectableLabel,
                    ui.is_enabled(),
                    selected,
                    format!("{name} {label}"),
                )
            });
        }
        self.control(ui, &response, id);
        self.explain(response, id).clicked()
    }

    pub(super) fn waves(
        &mut self,
        ui: &mut Ui,
        id: &str,
        name: &str,
        waves: &[(f64, Wave)],
        selected: usize,
    ) {
        for (i, &(stop, wave)) in waves.iter().enumerate() {
            let on = i == selected;
            let (rect, response) =
                ui.allocate_exact_size(vec2(24., ui.spacing().interact_size.y), Sense::click());
            let label = format!("{name} {}", Wave::NAMES[wave as usize]);
            response.widget_info(|| {
                egui::WidgetInfo::selected(
                    egui::WidgetType::SelectableLabel,
                    ui.is_enabled(),
                    on,
                    &label,
                )
            });
            let visuals = ui.style().interact_selectable(&response, on);
            if on || response.hovered() || response.has_focus() {
                ui.painter().rect_filled(rect, 3., visuals.weak_bg_fill);
            }
            let area = rect.shrink2(vec2(5., 5.));
            let line = wave
                .points()
                .into_iter()
                .map(|[x, y]| {
                    egui::pos2(
                        area.left() + x * area.width(),
                        area.center().y - y * area.height() * 0.5,
                    )
                })
                .collect();
            ui.painter()
                .add(Shape::line(line, Stroke::new(1.5, visuals.text_color())));
            let response = response.on_hover_text(label);
            self.control(ui, &response, id);
            if response.clicked() {
                self.set(id, stop);
            }
        }
    }

    pub(super) fn menu(&mut self, ui: &mut Ui, id: &str, caption: &str, options: &[&str]) {
        self.pick(ui, id, caption, options);
    }

    /// A menu that the scroll wheel also steps through.
    pub(super) fn scrolled_menu(&mut self, ui: &mut Ui, id: &str, caption: &str, options: &[&str]) {
        let response = self.pick(ui, id, caption, options);
        let steps = scrolled(ui, &response);
        if steps != 0 {
            let last = options.len() - 1;
            let current = (self.value(id) * last as f64).round() as usize;
            let next = current.saturating_add_signed(-steps).min(last);
            self.set(id, next as f64 / last as f64);
        }
    }

    fn pick(&mut self, ui: &mut Ui, id: &str, caption: &str, options: &[&str]) -> Response {
        let last = (options.len() - 1) as f64;
        let current = (self.value(id) * last).round() as usize;
        let mut selected = current;
        let response = cell(ui, 76., |ui| {
            let title = ui.label(theme::secondary(caption));
            ComboBox::from_id_salt(id)
                .width(ui.available_width())
                .truncate()
                .show_index(ui, &mut selected, options.len(), |index| options[index])
                .labelled_by(title.id)
        });
        self.control(ui, &response, id);
        if selected != current {
            self.set(id, selected as f64 / last);
        }
        response
    }

    pub(super) fn toggle(&mut self, ui: &mut Ui, id: &str, label: &str) {
        let mut on = self.on(id);
        let response = ui.checkbox(&mut on, label);
        self.control(ui, &response, id);
        if self.explain(response, id).changed() {
            self.set(id, f64::from(on));
        }
    }

    /// The wheels as the controller left them, or as stored while nothing plays.
    pub(super) fn live_wheels(&self, ui: &Ui, live: Option<[f32; 2]>) -> [f64; 2] {
        match live {
            Some(wheels) => {
                let refresh = std::time::Duration::from_millis(32);
                ui.ctx().request_repaint_after(refresh);
                wheels.map(f64::from)
            }
            None => ["bend", "modwheel"].map(|id| self.value(id)),
        }
    }

    /// The sprung pitch wheel and the mod wheel, which shows `amount` until it is dragged.
    pub(super) fn wheels(
        &mut self,
        ui: &mut Ui,
        route: Option<wheel::Route<'_>>,
        pitch: wheel::Pitch,
        amount: f64,
        modulates: &str,
    ) {
        let sampler = self.kind == super::sampler::KIND;
        let range = if sampler {
            self.value("bendrange") * 24.
        } else {
            1. + self.value("bendrange") * 11.
        }
        .round();
        ui.horizontal_top(|ui| {
            ui.vertical(|ui| {
                ui.set_width(60.);
                let (response, held) = wheel::turn(ui, self.chain.session, route, range, pitch);
                self.control(ui, &response, "bend");
                self.touch(ui, "bend", held);
                if response.double_clicked() {
                    self.set("bend", 0.5);
                }
            });
            ui.vertical(|ui| {
                ui.set_width(66.);
                self.mod_wheel(ui, amount, modulates);
            });
        });
        if !sampler {
            row(ui, |ui| self.stops(ui, "bendrange", BEND_STOPS));
        }
    }

    fn mod_wheel(&mut self, ui: &mut Ui, amount: f64, modulates: &str) {
        let stamp = self.chain.session.stamp();
        let key = ui.id().with("mod-wheel");
        let dragged = ui
            .data(|data| data.get_temp::<(Stamp, f64)>(key))
            .filter(|(start, _)| *start == stamp);
        let mut value = dragged.map_or(amount, |(_, value)| value);
        ui.spacing_mut().slider_width = 54.;
        let slider = Slider::new(&mut value, 0.0..=1.0);
        let wheel = ui.add(slider.vertical().show_value(false));
        let title = ui.label(theme::secondary(loc("Mod wheel")));
        let wheel = wheel.labelled_by(title.id).on_hover_text(modulates);
        self.control(ui, &wheel, "modwheel");
        let focused = ui.input(|input| input.focused && !input.key_pressed(egui::Key::Escape));
        // A drag that began before the patch changed must not write to the new one.
        let owned = focused && (wheel.drag_started() || dragged.is_some());
        if owned {
            let touch = mixer::pointer_touch(ui, &wheel, value, self.value("modwheel"));
            self.touch(ui, "modwheel", touch);
        }
        if owned && wheel.dragged() {
            ui.data_mut(|data| data.insert_temp(key, (stamp, value)));
        } else {
            ui.data_mut(|data| data.remove::<(Stamp, f64)>(key));
            if owned && wheel.drag_stopped() || focused && !wheel.dragged() && wheel.changed() {
                self.set("modwheel", value);
            } else {
                value = amount;
            }
        }
        self.field(ui, "modwheel", PERCENT, value);
    }
}

/// Whole notches the wheel turned over a control, up being positive (WheelInput.cs). A
/// trackpad steps once for each notch of travel. The page does not scroll meanwhile.
pub(super) fn scrolled(ui: &Ui, response: &Response) -> isize {
    let key = response.id.with("notches");
    if !response.enabled() || !response.hovered() {
        ui.data_mut(|data| data.remove::<f32>(key));
        return 0;
    }
    let turned: f32 = ui.input_mut(|input| {
        input.smooth_scroll_delta.y = 0.;
        let turns = input.events.iter().filter_map(|event| match event {
            egui::Event::MouseWheel { unit, delta, .. } => Some(match unit {
                egui::MouseWheelUnit::Point => delta.y / 50.,
                _ => delta.y,
            }),
            _ => None,
        });
        turns.sum()
    });
    let left = ui.data(|data| data.get_temp::<f32>(key).unwrap_or_default());
    let total = if left * turned < 0. {
        turned
    } else {
        left + turned
    };
    let steps = (total + total.signum() * 1e-3).trunc();
    ui.data_mut(|data| data.insert_temp(key, total - steps));
    steps as isize
}

/// A wrapping row that lines its cells up at the top.
pub(super) fn row(ui: &mut Ui, add: impl FnOnce(&mut Ui)) {
    ui.allocate_ui_with_layout(
        vec2(ui.available_width(), ui.spacing().interact_size.y),
        egui::Layout::left_to_right(egui::Align::Min).with_main_wrap(true),
        add,
    );
}

/// Draws controls that a mode elsewhere on the card leaves without effect. They stay editable.
pub(super) fn dimmed(ui: &mut Ui, dim: bool, add: impl FnOnce(&mut Ui)) {
    let opacity = ui.opacity();
    if dim {
        ui.multiply_opacity(0.45);
    }
    add(ui);
    ui.set_opacity(opacity);
}

/// The card's tabs, remembered while the song stays open.
pub(super) fn tabs(ui: &mut Ui, titles: &[&str]) -> usize {
    tabs_with(ui, titles, |_, _| {})
}

/// Tabs followed by what the selected one holds, in a few words.
pub(super) fn tabs_with(
    ui: &mut Ui,
    titles: &[&str],
    summary: impl FnOnce(&mut Ui, usize),
) -> usize {
    let key = ui.id().with("tab");
    let mut selected = ui.data(|data| data.get_temp::<usize>(key).unwrap_or_default());
    ui.horizontal_wrapped(|ui| {
        for (index, title) in titles.iter().enumerate() {
            ui.selectable_value(&mut selected, index, *title);
        }
        summary(ui, selected);
    });
    ui.data_mut(|data| data.insert_temp(key, selected));
    selected
}
