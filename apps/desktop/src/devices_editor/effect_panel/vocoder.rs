// SPDX-License-Identifier: AGPL-3.0-only
// The envelope graph follows Nota VocoderGraph at ea4778c2.
// Copyright (c) 2026 Nota DAW Team and contributors. See AUTHORS.

use crate::settings::loc;
use eframe::egui::{self, Align2, FontId, Rect, Shape, Stroke, Ui};

use super::{
    Panel,
    compact::{
        Controls, PERCENT,
        Scale::{Linear, Log},
    },
    fraction, frequency,
    spectral::meter,
};
use crate::devices_editor::sidechain;
use crate::theme::role;
use ndms_session::Command;

const RANGE: [(f64, f64); 2] = [(20.0, 1000.0), (2000.0, 20_000.0)];
const MAX_BANDS: usize = 32;

fn observed_bands(scope: &[f32]) -> impl Iterator<Item = (f32, f32, f32)> + '_ {
    let count = scope.get(3).copied().unwrap_or_default() as usize;
    (0..count.min(MAX_BANDS)).map_while(|i| {
        let center = *scope.get(4 + MAX_BANDS * 2 + i)?;
        let voice = scope[4 + i];
        let carrier = scope[4 + MAX_BANDS + i];
        (center.is_finite() && center > 0.0 && voice.is_finite() && carrier.is_finite())
            .then_some((center, voice, carrier))
    })
}

pub(super) fn show(ui: &mut Ui, panel: &mut Panel<'_>) {
    let controls = Controls::new(panel);
    if ui.available_width() >= 550. {
        ui.columns(2, |cols| {
            bands(&mut cols[0], panel, &controls);
            carrier(&mut cols[1], panel, &controls);
        });
    } else {
        bands(ui, panel, &controls);
        carrier(ui, panel, &controls);
    }
}

pub(super) fn small(ui: &mut Ui, panel: &mut Panel<'_>, controls: &Controls) {
    graph(ui, panel);
    carrier_choice(ui, panel, controls);
    ui.horizontal_wrapped(|ui| {
        band_controls(ui, panel, controls);
        output(ui, panel, controls);
    });
}

fn band_controls(ui: &mut Ui, panel: &mut Panel<'_>, controls: &Controls) {
    controls.number(ui, panel, 0, ("Bands", ""), Linear(24., 8.), 0);
    controls.number(ui, panel, 4, ("Formant st", "st"), Linear(24., -12.), 0);
}

fn output(ui: &mut Ui, panel: &mut Panel<'_>, controls: &Controls) {
    controls.number(ui, panel, 12, ("Dry/wet %", "%"), PERCENT, 0);
    controls.number(ui, panel, 13, ("Gain dB", "db"), Linear(24., -12.), 1);
}

fn bands(ui: &mut Ui, panel: &mut Panel<'_>, controls: &Controls) {
    graph(ui, panel);
    ui.horizontal_wrapped(|ui| {
        band_controls(ui, panel, controls);
        controls.toggle(ui, panel, 14, "Hold");
    });
    ui.horizontal_wrapped(|ui| {
        controls.number(ui, panel, 3, ("Q", ""), Linear(9., 1.), 1);
        controls.number(ui, panel, 5, ("Attack ms", "ms"), Log(0.5, 100.), 1);
        controls.number(ui, panel, 6, ("Release ms", "ms"), Log(5., 1000.), 1);
    });
}

fn vocoder_route(panel: &Panel<'_>) -> Option<(ndms_session::TrackId, sidechain::Route)> {
    if let Some(track) = panel.owner() {
        return Some((track, sidechain::Route::carrier(panel.card.value)));
    }
    let (owner, nested) = panel.nested_sidechain()?;
    Some((owner, nested.route(panel.session, owner)?))
}

fn carrier_choice(ui: &mut Ui, panel: &mut Panel<'_>, controls: &Controls) {
    let current = (panel.value(8) * 2.).round() as usize;
    let can_track = controls.track.is_some() || panel.nested_sidechain().is_some();
    ui.horizontal_wrapped(|ui| {
        for (i, name) in ["Saw", "Noise", "Track"].iter().enumerate() {
            let response = ui.add_enabled(
                i != 2 || can_track,
                egui::Button::selectable(current == i, *name),
            );
            controls.automation(ui, panel, 8, &response, None);
            if response.clicked() {
                panel.set(8, i as f64 / 2.);
            }
        }
    });
}

fn carrier(ui: &mut Ui, panel: &mut Panel<'_>, controls: &Controls) {
    carrier_choice(ui, panel, controls);
    if let Some((owner, route)) = vocoder_route(panel) {
        carrier_track(ui, panel, owner, route);
    }
    let mode = (panel.value(8) * 2.).round() as usize;
    ui.horizontal_wrapped(|ui| {
        ui.add_enabled_ui(mode != 1, |ui| {
            controls.number(ui, panel, 9, ("Tilt dB", "db"), Linear(24., -12.), 1);
        });
        ui.add_enabled_ui(mode == 0, |ui| {
            super::compact::cell(ui, |ui| {
                let mut pitch = (panel.value(10) * 84.).round() as usize;
                let response = egui::ComboBox::from_id_salt("vocoder-pitch")
                    .width(ui.available_width())
                    .show_index(ui, &mut pitch, 85, |i| {
                        crate::editor::note_name(i as u8 + 12)
                    });
                let label = ui.label(loc("Pitch"));
                let response = response.labelled_by(label.id);
                controls.automation(ui, panel, 10, &response, None);
                if response.changed() {
                    panel.set(10, pitch as f64 / 84.);
                }
            });
        });
        controls.number(ui, panel, 7, ("Mod gain dB", "db"), Linear(48., -24.), 1);
    });
    meter(ui, "Key", panel.scope.first().map(|&key| [key; 2]));
    meter(ui, "Out", panel.scope.get(1..3).map(|s| [s[0], s[1]]));
    ui.horizontal_wrapped(|ui| {
        controls.number(ui, panel, 11, ("Unvoiced %", "%"), PERCENT, 0);
        output(ui, panel, controls);
    });
}

fn carrier_track(
    ui: &mut Ui,
    panel: &mut Panel<'_>,
    track: ndms_session::TrackId,
    route: sidechain::Route,
) {
    let label = ui
        .horizontal(|ui| {
            let tracks =
                crate::devices_editor::array(&panel.session.document().manifest()["tracks"]);
            if let Some(index) = route.source().filter(|&i| i < tracks.len()) {
                let color =
                    crate::theme::track_color(crate::song::track_palette_index(tracks, index));
                ui.colored_label(color, "●");
            }
            ui.label(loc("Carrier track"))
        })
        .inner;
    let Some(change) = sidechain::picker(
        ui,
        panel.session,
        track,
        route,
        (label.id, "None"),
        true,
        true,
    ) else {
        return;
    };
    panel.commands.push(Command::SetTrackSidechain {
        track,
        device_index: Some(panel.card.slot),
        source: change.source,
        part: change.part,
        tap_pre: change.pre,
        gain_db: None,
    });
    // Selecting a source and activating it are a single session edit. Tap edits keep the oscillator.
    if change.source.is_some() && change.pre.is_none() && (panel.value(8) * 2.).round() != 2. {
        panel.set(8, 1.);
    }
}

fn graph(ui: &mut Ui, panel: &mut Panel<'_>) {
    let Some(plot) = panel.plot(ui, 116.0, "Drag a range edge · double-click to reset") else {
        return;
    };
    let rect = plot.rect;
    let x = |hz| egui::lerp(rect.x_range(), fraction(hz) as f32);
    let map_hz = |i, value: f64| {
        let (min, max): (f64, f64) = RANGE[i];
        min * (max / min).powf(value)
    };
    let mut edges = [map_hz(0, panel.value(1)), map_hz(1, panel.value(2))];
    let hit = |at: f32, edges: [f64; 2]| {
        let distances = edges.map(|hz| (at - x(hz)).abs());
        let nearest = usize::from(distances[1] < distances[0]);
        (distances[nearest] <= 6.0).then_some(nearest)
    };
    let mut hot = ui
        .input(|input| input.pointer.hover_pos())
        .and_then(|pos| rect.contains(pos).then(|| hit(pos.x, edges)).flatten());
    if let Some(g) = plot.drag(ui)
        && let Some(edge) = hit(g.start.x, edges)
    {
        hot = Some(edge);
        if g.reset || g.at != g.start {
            let (min, max) = RANGE[edge];
            let hz = frequency(f64::from((g.at.x - rect.left()) / rect.width()));
            let hz = if edge == 0 {
                hz.min(edges[1] * 0.5)
            } else {
                hz.max(edges[0] * 2.0)
            };
            edges[edge] = map_hz(
                edge,
                panel.edit(g, 1 + edge, (hz / min).ln() / (max / min).ln()),
            );
        }
    }
    if hot.is_some() {
        ui.ctx().set_cursor_icon(egui::CursorIcon::ResizeHorizontal);
    }

    let top = rect.top() + 12.0;
    let bottom = rect.bottom() - 16.0;
    let p = ui.painter().with_clip_rect(rect.intersect(ui.clip_rect()));
    // VocoderGraph.cs:113-160
    let grid = Stroke::new(1.0, role("VizGrid"));
    for hz in [50.0, 100.0, 200.0, 500.0, 1000.0, 2000.0, 5000.0, 10_000.0] {
        p.vline(x(hz), top..=bottom, grid);
    }
    for (pos, anchor, label) in [
        (
            rect.left_bottom() + egui::vec2(4.0, -2.0),
            Align2::LEFT_BOTTOM,
            "20 Hz",
        ),
        (
            rect.right_bottom() + egui::vec2(-4.0, -2.0),
            Align2::RIGHT_BOTTOM,
            "20 kHz",
        ),
    ] {
        if rect.width() >= 90.0 {
            p.text(
                pos,
                anchor,
                label,
                FontId::monospace(10.0),
                role("TextAxis"),
            );
        }
    }
    let passing = (panel.value(8) as f32 * 2.0).round() == 2.0
        && vocoder_route(panel)
            .and_then(|(_, route)| route.source())
            .is_none();
    let on = panel.card.value["bypassed"] != true;
    let ink = role(if on { "VizInk" } else { "TextDisabled" });
    let mut bands = observed_bands(panel.scope).peekable();
    let status = if passing {
        "Choose a carrier track · audio passes through"
    } else if bands.peek().is_none() {
        "No live band levels"
    } else {
        let y = |level: f32| bottom - level.clamp(0.0, 1.0) * (bottom - top) * 0.92;
        let mut carrier_points = Vec::with_capacity(MAX_BANDS);
        let mut previous = None;
        while let Some((center, voice, carrier)) = bands.next() {
            let center = x(center.into());
            let next = bands.peek().map(|&(hz, _, _)| x(hz.into()));
            let left = (previous
                .or_else(|| next.map(|n| 2.0 * center - n))
                .unwrap_or(center)
                + center)
                * 0.5;
            let right = (next
                .or_else(|| previous.map(|p| 2.0 * center - p))
                .unwrap_or(center)
                + center)
                * 0.5;
            previous = Some(center);
            let height = bottom - y(voice);
            if height >= 0.5 {
                p.rect_filled(
                    Rect::from_min_size(
                        egui::pos2(left + 1.0, bottom - height),
                        egui::vec2((right - left - 2.0).max(1.0), height),
                    ),
                    1.0,
                    ink,
                );
            }
            carrier_points.push(egui::pos2(center, y(carrier)));
        }
        if on && carrier_points.len() > 1 {
            p.add(Shape::line(
                carrier_points,
                Stroke::new(1.4, role("TextTertiary")),
            ));
        }
        ""
    };

    for (i, hz) in edges.into_iter().enumerate() {
        let active = hot == Some(i);
        let color = role(if active { "Accent" } else { "Rule" });
        p.vline(
            x(hz),
            (top - 4.0)..=bottom,
            Stroke::new(if active { 1.5 } else { 1.0 }, color),
        );
        p.circle_filled(egui::pos2(x(hz), top - 4.0), 2.5, color);
    }
    let count = 8 + (panel.value(0) as f32 * 24.0).round() as usize;
    ui.horizontal_wrapped(|ui| {
        ui.label(format!("{count} bands"));
        ui.label(format!("Low {:.0} Hz", edges[0]));
        ui.label(format!("High {:.0} Hz", edges[1]));
    });
    if status.is_empty() {
        ui.horizontal_wrapped(|ui| {
            ui.colored_label(ink, loc("Modulator"));
            if on {
                ui.colored_label(role("TextTertiary"), loc("Carrier"));
            }
        });
    } else {
        ui.label(status);
    }
    panel.graph_fields(
        ui,
        &plot,
        [
            (1, egui::pos2(x(edges[0]), top)),
            (2, egui::pos2(x(edges[1]), top)),
        ],
        hot,
    );
}

#[cfg(test)]
mod tests;
