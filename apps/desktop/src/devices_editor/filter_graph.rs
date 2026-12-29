// SPDX-License-Identifier: AGPL-3.0-only
// Filter graph behavior follows Nota at ea4778c2.
// Copyright (c) 2026 Nota DAW Team and contributors. See AUTHORS and LICENSES/.

use eframe::egui::{
    self, Align2, Color32, FontId, Pos2, Rect, Sense, Shape, Stroke, StrokeKind, Ui,
};
use ndms_session::{Command, DeviceKind, Stamp};

use super::{
    Card, Chain, kind,
    parameters::{Parameter, graph_entry, instrument_control, units::Quantity},
};
use crate::theme::{AMBER, GRID, INK, LINE, MUTED, SOLO, WELL};

mod response;
mod spectrum;
#[cfg(test)]
mod tests;

use response::Filter;
pub(super) use spectrum::{SPECTRUM_SAMPLES, spectrum_bands};

const HEIGHT: f32 = 104.0;
const AXIS: f32 = 19.0;
const TOP_DB: f64 = 18.0;
const FLOOR_DB: f64 = -48.0;

pub(super) fn show(
    ui: &mut Ui,
    card: Card<'_>,
    stamp: Stamp,
    parameters: &[Parameter],
    commands: &mut Vec<Command>,
    spectrum: Option<(f64, &[f32])>,
) {
    show_inner(ui, card, stamp, parameters, commands, spectrum, None);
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
        chain.session.stamp(),
        parameters,
        commands,
        spectrum,
        Some((chain, selected, height)),
    );
}

fn show_inner(
    ui: &mut Ui,
    card: Card<'_>,
    stamp: Stamp,
    parameters: &[Parameter],
    commands: &mut Vec<Command>,
    spectrum: Option<(f64, &[f32])>,
    target: Option<(Chain<'_>, usize, f32)>,
) {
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
        if let Some((_, index, _)) = target {
            selected = index;
        } else if choices.len() > 1 {
            ui.horizontal_wrapped(|ui| {
                for (index, title) in choices.iter().enumerate() {
                    ui.selectable_value(&mut selected, index, *title);
                }
            });
        } else {
            ui.label("Filter");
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
            let height = target.map_or(HEIGHT, |(_, _, height)| height);
            let (_, outer) = ui.allocate_space(egui::vec2(ui.available_width(), height + AXIS));
            let plot =
                Rect::from_min_max(outer.min, egui::pos2(outer.right(), outer.bottom() - AXIS));
            let response = ui.interact(plot, ui.id().with("plot"), Sense::click_and_drag());
            if !ui.is_rect_visible(outer) || plot.width() < 16.0 {
                return;
            }
            if let Some((chain, _, _)) = target {
                instrument_control(ui, &response, card, chain, filter.cutoff.0);
            }
            let typed = matches!(
                registration.slug,
                "synth" | "volt" | "aurora" | "bass" | "operator" | "mosaic"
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
                for ((index, value), next) in [(filter.cutoff, x), (filter.resonance, y)] {
                    if typed && (response.dragged_by(primary) || response.drag_stopped_by(primary))
                    {
                        crate::record::parameters::touch(
                            ui.ctx(),
                            stamp,
                            Command::SetDeviceParameter {
                                device: card.id,
                                index,
                                value: next,
                            },
                            committed,
                        );
                    }
                    if committed && (value - next).abs() > f64::from(f32::EPSILON) {
                        commands.push(Command::SetDeviceParameter {
                            device: card.id,
                            index,
                            value: next,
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
            draw(ui, plot, &filter, hover, spectrum);
            if typed {
                let cutoff = Quantity::Log(filter.hz(0.), filter.hz(1.), "Hz", 0);
                let reso = if registration.slug == "synth" {
                    Quantity::Linear(0., 1., "", 2)
                } else {
                    Quantity::Linear(0., 100., "%", 0)
                };
                let changed = graph_entry::instrument_pad(
                    ui,
                    &response,
                    (card.id, stamp),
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
            }
        });
    });
}

fn draw(
    ui: &Ui,
    plot: Rect,
    filter: &Filter,
    hover: Option<Pos2>,
    spectrum: Option<(f64, &[f32])>,
) {
    let painter = ui.painter();
    let clipped = painter.with_clip_rect(plot);
    let x_at = |hz| plot.left() + filter.fraction(hz) as f32 * plot.width();
    let y_at = |db: f64| {
        plot.top()
            + 3.0
            + ((TOP_DB - db) / (TOP_DB - FLOOR_DB)).clamp(0.0, 1.0) as f32 * (plot.height() - 6.0)
    };

    painter.rect(plot, 3, WELL, Stroke::new(1.0, LINE), StrokeKind::Inside);
    for hz in [100.0, 1_000.0, 10_000.0] {
        clipped.vline(x_at(hz), plot.y_range(), Stroke::new(1.0, GRID));
    }
    for db in [0.0, -24.0] {
        clipped.hline(plot.x_range(), y_at(db), Stroke::new(1.0, GRID));
    }

    if let Some(bands) = spectrum.and_then(|(rate, samples)| spectrum::bands(rate, samples, filter))
    {
        let points = bands
            .iter()
            .enumerate()
            .map(|(i, &db)| {
                let x = plot.left() + plot.width() * (i as f32 + 0.5) / bands.len() as f32;
                let y = plot.bottom() - ((db + 90.0) / 90.0).clamp(0.0, 1.0) * plot.height();
                clipped.line_segment(
                    [egui::pos2(x, y), egui::pos2(x, plot.bottom())],
                    Stroke::new(plot.width() / bands.len() as f32, SOLO.gamma_multiply(0.22)),
                );
                egui::pos2(x, y)
            })
            .collect::<Vec<_>>();
        clipped.add(Shape::line(
            points,
            Stroke::new(1.0, SOLO.gamma_multiply(0.7)),
        ));
    }

    let steps = (plot.width() as usize).clamp(32, 320);
    let cutoff = filter.hz(filter.cutoff.1);
    let cutoff_response = filter.response(cutoff);
    let mut points = Vec::with_capacity(steps + 1);
    let mut edited = Vec::new();
    let mut secondary = Vec::new();
    for i in 0..=steps {
        let hz = filter.hz(i as f64 / steps as f64);
        let response = filter.response(hz);
        let point = |db| egui::pos2(x_at(hz), y_at(db));
        points.push(point(response.gain_db));
        edited.extend(response.edited_db.map(point));
        secondary.extend(response.secondary_db.map(point));
    }
    if !secondary.is_empty() {
        clipped.add(Shape::line(
            secondary,
            Stroke::new(1.0, MUTED.gamma_multiply(0.65)),
        ));
    }
    if !edited.is_empty() {
        clipped.add(Shape::line(edited, Stroke::new(1.0, MUTED)));
    }
    clipped.add(Shape::line(points, Stroke::new(1.5, AMBER)));

    let marker = egui::pos2(
        x_at(cutoff),
        y_at(cutoff_response.edited_db.unwrap_or(cutoff_response.gain_db)),
    );
    clipped.vline(
        marker.x,
        marker.y..=plot.bottom(),
        Stroke::new(1.0, AMBER.gamma_multiply(0.55)),
    );
    clipped.circle(marker, 3.5, WELL, Stroke::new(1.5, AMBER));

    let font = FontId::monospace(10.0);
    for (label, db, align) in [
        ("+18", TOP_DB, Align2::LEFT_TOP),
        ("−48 dB", FLOOR_DB, Align2::LEFT_BOTTOM),
    ] {
        clipped.text(
            egui::pos2(plot.left() + 4.0, y_at(db)),
            align,
            label,
            font.clone(),
            MUTED,
        );
    }
    let axis_y = plot.bottom() + AXIS / 2.0;
    let label = painter.layout_no_wrap(hz_label(cutoff), font.clone(), AMBER);
    let text_x = (marker.x - label.size().x / 2.0).clamp(
        plot.left(),
        (plot.right() - label.size().x).max(plot.left()),
    );
    let cutoff_pos = egui::pos2(text_x, axis_y - label.size().y / 2.0);
    for (hz, text) in [(100.0, "100"), (1_000.0, "1k"), (10_000.0, "10k")] {
        let axis = painter.layout_no_wrap(text.into(), font.clone(), MUTED);
        let pos = egui::pos2(x_at(hz) - axis.size().x / 2.0, axis_y - axis.size().y / 2.0);
        if !Rect::from_min_size(pos, axis.size())
            .intersects(Rect::from_min_size(cutoff_pos, label.size()).expand(4.0))
        {
            painter.galley(pos, axis, Color32::PLACEHOLDER);
        }
    }
    painter.galley(cutoff_pos, label, Color32::PLACEHOLDER);

    if let Some(at) = hover {
        let hz = filter.hz(f64::from((at.x - plot.left()) / plot.width()).clamp(0.0, 1.0));
        let db = filter.response(hz).gain_db;
        let y = y_at(db);
        clipped.vline(at.x, plot.y_range(), Stroke::new(1.0, MUTED));
        clipped.circle_filled(egui::pos2(at.x, y), 2.5, INK);
        let label = painter.layout_no_wrap(
            format!("{} · {}\n{db:+.1} dB", hz_label(hz), note_name(hz)),
            font,
            INK,
        );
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
        clipped.rect(tip, 3, WELL, Stroke::new(1.0, LINE), StrokeKind::Inside);
        clipped.galley(tip.min + egui::vec2(5.0, 3.0), label, Color32::PLACEHOLDER);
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
