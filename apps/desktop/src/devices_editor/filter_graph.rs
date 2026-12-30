// SPDX-License-Identifier: AGPL-3.0-only
// Filter graph behavior follows Nota at ea4778c2.
// Copyright (c) 2026 Nota DAW Team and contributors. See AUTHORS and LICENSES/.

use crate::settings::loc;
use eframe::egui::{
    self, Align2, Color32, FontId, Mesh, Pos2, Rect, Sense, Shape, Stroke, StrokeKind, TextFormat,
    Ui, text::LayoutJob,
};
use ndms_session::{Command, DeviceKind, Stamp};

use super::{
    Card, Chain,
    fields::Unit,
    kind,
    parameters::{Parameter, graph_entry, instrument_control, units::Quantity},
};
use crate::theme::{self, AMBER, INK, WELL};

mod response;
mod spectrum;
#[cfg(test)]
mod tests;

use response::Filter;
pub(crate) use spectrum::{SPECTRUM_SAMPLES, display_bands, spectrum_bands};

const HEIGHT: f32 = 104.0;
const AXIS: f32 = 19.0;
/// The Sampler's cutoff, which its page and its graph write the same way.
pub(super) const SAMPLER: Unit = Unit::Hertz(20.0, 20_000.0);

/// What the running instrument adds to its filter graph.
#[derive(Clone, Copy)]
pub(super) struct Live<'a> {
    pub spectrum: Option<(f64, &'a [f32])>,
    /// The Sampler and Mosaic report the cutoff of their loudest voice here.
    pub scope: &'a [f32],
}

impl<'a> From<Option<(f64, &'a [f32])>> for Live<'a> {
    fn from(spectrum: Option<(f64, &'a [f32])>) -> Self {
        Self {
            spectrum,
            scope: &[],
        }
    }
}

impl Live<'_> {
    fn cutoff(self, slug: &str) -> Option<f64> {
        let slot = match slug {
            "sampler" => 5,
            "mosaic" => 11,
            _ => return None,
        };
        let hz = f64::from(*self.scope.get(slot)?);
        (hz > 0.0).then_some(hz)
    }
}

pub(super) fn show<'a>(
    ui: &mut Ui,
    card: Card<'_>,
    chain: Chain<'_>,
    parameters: &[Parameter],
    commands: &mut Vec<Command>,
    live: impl Into<Live<'a>>,
) {
    show_inner(ui, card, chain, parameters, commands, live.into(), None);
}

pub(super) fn show_volt(
    ui: &mut Ui,
    card: Card<'_>,
    chain: Chain<'_>,
    parameters: &[Parameter],
    commands: &mut Vec<Command>,
    spectrum: Option<(f64, &[f32])>,
    (selected, height): (usize, f32),
) {
    show_inner(
        ui,
        card,
        chain,
        parameters,
        commands,
        spectrum.into(),
        Some((selected, height)),
    );
}

fn show_inner(
    ui: &mut Ui,
    card: Card<'_>,
    chain: Chain<'_>,
    parameters: &[Parameter],
    commands: &mut Vec<Command>,
    live: Live<'_>,
    target: Option<(usize, f32)>,
) {
    let stamp = chain.session.stamp();
    if card.stage != DeviceKind::Instrument {
        return;
    }
    let Some(registration) = kind(card).and_then(|kind| {
        ndms_instruments::REGISTRATIONS
            .iter()
            .find(|r| r.kind == kind)
    }) else {
        return;
    };
    let choices = response::choices(registration.slug);
    if choices.is_empty() {
        return;
    }
    ui.push_id(("filter-graph", card.id), |ui| {
        let selection = ui.id().with("filter");
        let mut selected = ui.data(|data| data.get_temp::<usize>(selection).unwrap_or_default());
        if registration.slug == "twin"
            && let Some(side) = super::twin::turned_to(ui, card)
        {
            selected = side;
        }
        if let Some((index, _)) = target {
            selected = index;
        } else if choices.len() > 1 {
            ui.horizontal_wrapped(|ui| {
                for (index, title) in choices.iter().enumerate() {
                    ui.selectable_value(&mut selected, index, *title);
                }
            });
        } else {
            ui.label(loc("Filter"));
        }
        if target.is_none() {
            ui.data_mut(|data| data.insert_temp(selection, selected));
        }
        let parameter = |id: &str| {
            let index = registration.parameters.iter().position(|p| p.id == id)?;
            parameters.get(index)?.snapshot()
        };
        let Some(mut filter) = Filter::new(registration.slug, selected, parameter) else {
            return;
        };
        ui.push_id(selected, |ui| {
            let height = target.map_or(HEIGHT, |(_, height)| height);
            let (_, outer) = ui.allocate_space(egui::vec2(ui.available_width(), height + AXIS));
            let plot =
                Rect::from_min_max(outer.min, egui::pos2(outer.right(), outer.bottom() - AXIS));
            let response = ui.interact(plot, ui.id().with("plot"), Sense::click_and_drag());
            if !ui.is_rect_visible(outer) || plot.width() < 16.0 {
                return;
            }
            let typed = matches!(
                registration.slug,
                "synth"
                    | "volt"
                    | "aurora"
                    | "bass"
                    | "operator"
                    | "mosaic"
                    | "consort"
                    | "sampler"
            );
            let capture = response.id.with("stamp");
            if (response.is_pointer_button_down_on() || response.clicked())
                && ui.input(|input| input.pointer.primary_pressed())
            {
                ui.data_mut(|data| data.insert_temp(capture, stamp));
            }
            if ui.input(|input| !input.focused || input.key_pressed(egui::Key::Escape)) {
                ui.data_mut(|data| data.remove::<Stamp>(capture));
            }
            let stored = ui.data(|data| data.get_temp::<Stamp>(capture));
            let primary = egui::PointerButton::Primary;
            let committed = response.drag_stopped_by(primary) || response.clicked();
            let active = stored == Some(stamp)
                && (response.dragged_by(primary) || committed)
                && !(typed
                    && (graph_entry::option_clicked(ui, &response)
                        || response.double_clicked_by(primary)));
            if active && let Some(at) = response.interact_pointer_pos() {
                let x = f64::from(((at.x - plot.left()) / plot.width()).clamp(0.0, 1.0));
                let y = f64::from(((plot.bottom() - at.y) / plot.height()).clamp(0.0, 1.0));
                let [x, y] = if matches!(registration.slug, "sampler" | "mosaic") {
                    nudged(ui, &response, plot, at, &filter)
                } else {
                    [x, y]
                };
                let axes = [filter.cutoff, filter.resonance];
                let changes =
                    graph_entry::pad_drag(ui, &response, (card, chain), axes, [x, y], committed);
                for ((index, _), change) in axes.into_iter().zip(changes) {
                    if let Some(value) = change {
                        commands.push(Command::SetDeviceParameter {
                            device: card.id,
                            index,
                            value,
                        });
                    }
                }
                filter.cutoff.1 = x;
                filter.resonance.1 = y;
            }
            if response.drag_stopped() || response.clicked() {
                ui.data_mut(|data| data.remove::<Stamp>(capture));
            }
            let hover = response.hover_pos();
            if response.hovered() || active {
                ui.ctx().set_cursor_icon(egui::CursorIcon::Crosshair);
            }
            let heard = live.cutoff(registration.slug);
            let held = active && !committed;
            let bands = spectrum::follow(ui, response.id, live.spectrum, &filter);
            draw(ui, plot, &filter, hover, bands.as_ref(), (heard, held));
            if typed {
                let cutoff = Quantity::Log(filter.hz(0.), filter.hz(1.), "Hz", 0);
                let reso = match registration.slug {
                    "synth" => Quantity::Linear(0., 1., "", 2),
                    "consort" => Quantity::Linear(0., 10., "", 1),
                    _ => Quantity::Linear(0., 100., "%", 0),
                };
                let changed = graph_entry::instrument_pad(
                    ui,
                    &response,
                    plot,
                    (card, chain),
                    registration.parameters,
                    [
                        ("Cutoff", filter.cutoff, cutoff),
                        ("Reso", filter.resonance, reso),
                    ],
                    |index, value| {
                        commands.push(Command::SetDeviceParameter {
                            device: card.id,
                            index,
                            value,
                        })
                    },
                );
                if let Some(owner) = changed
                    && response.is_pointer_button_down_on()
                {
                    ui.data_mut(|data| data.insert_temp(capture, owner));
                }
            } else {
                instrument_control(ui, &response, card, chain, filter.cutoff.0);
            }
        });
    });
}

/// A drag anywhere moves the filter from where it stands, and Shift slows it down
/// (SamplerViews.cs:729-760).
fn nudged(ui: &Ui, response: &egui::Response, plot: Rect, at: Pos2, filter: &Filter) -> [f64; 2] {
    let key = response.id.with("nudged");
    let started = ui.input(|input| input.pointer.primary_pressed());
    let held = ui.data(|data| data.get_temp::<(Pos2, [f64; 2])>(key));
    let (last, [x, y]) = held.filter(|_| !started).unwrap_or_else(|| {
        let from = ui.input(|input| input.pointer.press_origin()).unwrap_or(at);
        (from, [filter.cutoff.1, filter.resonance.1])
    });
    let speed = if ui.input(|input| input.modifiers.shift) {
        0.2
    } else {
        1.0
    };
    let moved = (at - last) / plot.size();
    let next = [
        (x + speed * filter.travel() * f64::from(moved.x)).clamp(0.0, 1.0),
        (y - speed * f64::from(moved.y)).clamp(0.0, 1.0),
    ];
    ui.data_mut(|data| data.insert_temp(key, (at, next)));
    next
}

fn draw(
    ui: &Ui,
    plot: Rect,
    filter: &Filter,
    hover: Option<Pos2>,
    spectrum: Option<&[f32; spectrum::BANDS]>,
    (heard, held): (Option<f64>, bool),
) {
    let painter = ui.painter();
    let clipped = painter.with_clip_rect(plot);
    let x_at = |hz| plot.left() + filter.fraction(hz) as f32 * plot.width();
    let [top, floor] = filter.decibels;
    let y_at = |db: f64| {
        plot.top()
            + 3.0
            + ((top - db) / (top - floor)).clamp(0.0, 1.0) as f32 * (plot.height() - 6.0)
    };

    let [amber, ink, well] = [AMBER, INK, WELL].map(theme::color);
    let [bright, axis_ink] = ["AccentBright", "TextAxis"].map(theme::role);
    let grid = theme::role("VizGrid"); // FilterGraphBase.cs:146-147
    let frame = theme::role("GraphBorder"); // NotaGraph.cs:52
    painter.rect(plot, 3, well, Stroke::new(1.0, frame), StrokeKind::Inside);
    for hz in [100.0, 1_000.0, 10_000.0] {
        clipped.vline(x_at(hz), plot.y_range(), Stroke::new(1.0, grid));
    }
    for db in [0.0, -24.0] {
        clipped.hline(plot.x_range(), y_at(db), Stroke::new(1.0, grid));
    }

    if let Some(bands) = spectrum {
        let points = bands
            .iter()
            .enumerate()
            .map(|(i, &db)| {
                let x = plot.left() + plot.width() * (i as f32 + 0.5) / bands.len() as f32;
                let y = plot.bottom() - ((db + 90.0) / 90.0).clamp(0.0, 1.0) * plot.height();
                clipped.line_segment(
                    [egui::pos2(x, y), egui::pos2(x, plot.bottom())],
                    Stroke::new(
                        plot.width() / bands.len() as f32,
                        axis_ink.gamma_multiply_u8(0x2E), // FilterGraphBase.cs:29
                    ),
                );
                egui::pos2(x, y)
            })
            .collect::<Vec<_>>();
        clipped.add(Shape::line(
            points,
            Stroke::new(1.0, axis_ink.gamma_multiply_u8(0x8C)),
        ));
    }

    let steps = (plot.width() as usize).clamp(32, 320);
    let cutoff = filter.hz(filter.cutoff.1);
    let cutoff_response = filter.response(cutoff);
    let mut points = Vec::with_capacity(steps + 1);
    let mut edited = Vec::new();
    let mut secondary = Vec::new();
    for i in 0..=steps {
        let hz = filter.axis_hz(i as f64 / steps as f64);
        let response = filter.response(hz);
        let point = |db| egui::pos2(x_at(hz), y_at(db));
        points.push(point(response.gain_db));
        edited.extend(response.edited_db.map(point));
        secondary.extend(response.secondary_db.map(point));
    }
    let [quiet, second] = ["TextTertiary", "TextSecondary"].map(theme::role);
    // TwinViews.cs:312-313 and ConsortViews.cs:235
    let edited_ink = if secondary.is_empty() { quiet } else { second };
    if !secondary.is_empty() {
        clipped.add(Shape::line(secondary, Stroke::new(1.0, quiet)));
    }
    if !edited.is_empty() {
        clipped.add(Shape::line(edited, Stroke::new(1.0, edited_ink)));
    }
    let marker = egui::pos2(
        x_at(cutoff),
        match filter.on_line() {
            // Only the exact cutoff reaches the bottom of a notch, so the handle keeps to the
            // line as drawn (VoltFilter.cs, `Render`).
            true => {
                let at = filter.cutoff.1.clamp(0.0, 1.0) as f32 * steps as f32;
                let left = (at as usize).min(steps - 1);
                egui::lerp(points[left].y..=points[left + 1].y, at - left as f32)
            }
            false => y_at(cutoff_response.edited_db.unwrap_or(cutoff_response.gain_db)),
        },
    );
    // An Off filter is a thin line that lights no cutoff (SamplerViews.cs:714,771-772).
    let line_ink = if filter.idle() { axis_ink } else { bright };
    if !filter.idle() {
        clipped.add(wash(&points, plot.bottom(), bright.gamma_multiply(0.12)));
    }
    let width = if filter.idle() { 1.2 } else { 1.5 };
    clipped.add(Shape::line(points, Stroke::new(width, line_ink)));
    if !filter.idle() {
        clipped.extend(Shape::dashed_line(
            &[marker, egui::pos2(marker.x, plot.bottom())],
            Stroke::new(1.0, amber.gamma_multiply_u8(if held { 0x90 } else { 0x55 })),
            3.0,
            3.0,
        ));
        if held {
            clipped.circle_filled(marker, 8.0, bright.gamma_multiply(0.25));
        }
        let core = if held { bright } else { well };
        clipped.circle(marker, 3.5, core, Stroke::new(1.5, bright));
    }

    let font = FontId::monospace(10.0);
    // SamplerViews.cs:776-785 leaves the line out while the voice sits on the set cutoff, and
    // while the filter is off.
    if let Some(hz) = heard.filter(|hz| !filter.idle() && (hz / cutoff).log2().abs() > 0.05) {
        let x = x_at(hz);
        clipped.vline(x, plot.y_range(), Stroke::new(1.2, second));
        let label = painter.layout_no_wrap("live".into(), font.clone(), second);
        let left = if x + 5.0 + label.size().x <= plot.right() {
            x + 3.0
        } else {
            x - 3.0 - label.size().x
        };
        let top = plot.top() + 3.0 + label.size().y;
        clipped.galley(egui::pos2(left, top), label, Color32::PLACEHOLDER);
        ui.ctx()
            .request_repaint_after(std::time::Duration::from_millis(33));
    }
    for (label, db, align) in [
        (format!("+{top}"), top, Align2::LEFT_TOP),
        (format!("−{} dB", -floor), floor, Align2::LEFT_BOTTOM),
    ] {
        clipped.text(
            egui::pos2(plot.left() + 4.0, y_at(db)),
            align,
            label,
            font.clone(),
            axis_ink,
        );
    }
    if let Some(amount) = filter.sweep {
        clipped.text(
            egui::pos2(plot.right() - 4.0, y_at(top)),
            Align2::RIGHT_TOP,
            format!("env {:+.0} %", amount * 100.0).replace('-', "−"),
            font.clone(),
            axis_ink,
        );
    }
    let axis_y = plot.bottom() + AXIS / 2.0;
    let place = |hz: f64, text: String, ink| {
        let label = painter.layout_no_wrap(text, font.clone(), ink);
        let end = (plot.right() - label.size().x).max(plot.left());
        let left = (x_at(hz) - label.size().x / 2.0).clamp(plot.left(), end);
        (egui::pos2(left, axis_y - label.size().y / 2.0), label)
    };
    let lit = (!filter.idle())
        .then(|| place(cutoff, hz_label(cutoff), if held { bright } else { amber }));
    let taken = (lit.as_ref()).map(|(at, text)| Rect::from_min_size(*at, text.size()).expand(4.0));
    let mut end = f32::NEG_INFINITY;
    for hz in filter.marks() {
        let (at, text) = place(hz, axis_label(hz), axis_ink);
        let bounds = Rect::from_min_size(at, text.size());
        if at.x > end + 3.0 && taken.is_none_or(|taken| !taken.intersects(bounds)) {
            end = bounds.right();
            painter.galley(at, text, Color32::PLACEHOLDER);
        }
    }
    if let Some((at, text)) = lit {
        painter.galley(at, text, Color32::PLACEHOLDER);
    }

    if let Some(at) = hover {
        let hz = filter.axis_hz(f64::from((at.x - plot.left()) / plot.width()).clamp(0.0, 1.0));
        let db = filter.response(hz).gain_db;
        let y = y_at(db);
        // FilterGraphBase.cs:215-223
        clipped.vline(
            at.x,
            plot.y_range(),
            Stroke::new(1.0, ink.gamma_multiply_u8(0x70)),
        );
        clipped.circle_filled(egui::pos2(at.x, y), 2.5, ink);
        let mut text = LayoutJob::default();
        for (line, tone) in [
            (format!("{} · {}\n", hz_label(hz), note_name(hz)), ink),
            (format!("{db:+.1} dB"), second),
        ] {
            text.append(&line, 0.0, TextFormat::simple(font.clone(), tone));
        }
        let label = painter.layout_job(text);
        let size = label.size() + egui::vec2(10.0, 6.0);
        let x = if at.x + size.x + 6.0 <= plot.right() {
            at.x + 6.0
        } else {
            at.x - size.x - 6.0
        };
        let tip = Rect::from_min_size(
            egui::pos2(x.max(plot.left()), (y - size.y - 6.0).max(plot.top())),
            size,
        );
        let [ground, edge] = ["SurfaceRaised", "BorderDefault"].map(theme::role);
        clipped.rect(tip, 3, ground, Stroke::new(1.0, edge), StrokeKind::Inside);
        clipped.galley(tip.min + egui::vec2(5.0, 3.0), label, Color32::PLACEHOLDER);
    }
}

/// A light fill from a line down to the floor of the plot.
fn wash(line: &[Pos2], floor: f32, color: Color32) -> Mesh {
    let mut mesh = Mesh::default();
    for (i, &at) in line.iter().enumerate() {
        mesh.colored_vertex(at, color);
        mesh.colored_vertex(egui::pos2(at.x, floor), color);
        if let Some(left) = (i as u32 * 2).checked_sub(2) {
            mesh.add_triangle(left, left + 1, left + 2);
            mesh.add_triangle(left + 1, left + 2, left + 3);
        }
    }
    mesh
}

fn axis_label(hz: f64) -> String {
    let thousands = hz / 1_000.0;
    if hz < 999.5 {
        format!("{hz:.0} Hz")
    } else if (thousands - thousands.round()).abs() < 0.025 {
        format!("{thousands:.0} k")
    } else {
        format!("{thousands:.1} k")
    }
}

fn hz_label(hz: f64) -> String {
    if hz >= 1_000.0 {
        format!("{:.2} kHz", hz / 1_000.0)
    } else {
        format!("{hz:.0} Hz")
    }
}

fn note_name(hz: f64) -> String {
    const NAMES: [&str; 12] = [
        "C", "C♯", "D", "D♯", "E", "F", "F♯", "G", "G♯", "A", "A♯", "B",
    ];
    let midi = 69.0 + 12.0 * (hz / 440.0).log2();
    let nearest = midi.round() as i32;
    let note = NAMES[nearest.rem_euclid(12) as usize];
    let octave = nearest.div_euclid(12) - 1;
    let cents = ((midi - f64::from(nearest)) * 100.0).round() as i32;
    if cents == 0 {
        format!("{note}{octave}")
    } else {
        format!("{note}{octave} {cents:+} c")
    }
}
