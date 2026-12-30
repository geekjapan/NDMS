// SPDX-License-Identifier: AGPL-3.0-only
// Copyright (c) 2026 Nota DAW Team and contributors. See AUTHORS and LICENSES/.

use std::collections::VecDeque;
use std::time::Duration;

use eframe::egui::{self, Rect, Sense, Shape, Stroke, StrokeKind, Ui};

use super::{Card, Chain};
use crate::theme;

const SAMPLES: usize = 150;
const INTERVAL: Duration = Duration::from_millis(33);

#[derive(Clone, Copy)]
pub(super) struct Snapshot {
    pub(super) vector: [f32; 2],
    envelope: f32,
    transient: f32,
    tilt: f32,
    reaction: f32,
    onsets: f32,
    connected: bool,
}

impl Snapshot {
    pub(super) fn read(values: &[f32]) -> Option<Self> {
        let &[env, transient, tilt, reaction, x, y, _, onsets, connected] = values else {
            return None;
        };
        if !values.iter().all(|value| value.is_finite()) {
            return None;
        }
        Some(Self {
            vector: [x.clamp(0.0, 1.0), y.clamp(0.0, 1.0)],
            envelope: (3.5 * env).clamp(0.0, 1.0),
            transient: transient.clamp(0.0, 1.0),
            tilt: tilt.clamp(0.0, 1.0),
            reaction: reaction.clamp(0.0, 1.0),
            onsets: onsets.max(0.0),
            connected: connected >= 0.5,
        })
    }
}

#[derive(Clone, Default)]
struct History {
    route: Option<(u64, i64)>,
    points: VecDeque<(f64, Snapshot)>,
    onsets: VecDeque<(f64, f32)>,
}

pub(super) fn show(
    ui: &mut Ui,
    card: Card<'_>,
    chain: Chain<'_>,
    snapshot: Option<Snapshot>,
    playhead: f64,
) {
    let route = card.value["sidechainSource"]
        .as_u64()
        .map(|source| (source, card.value["sidechainPart"].as_i64().unwrap_or(-1)));
    let stamp = chain.session.stamp();
    let id = ui.id().with(("react-scope", stamp.generation, card.id));
    let now = ui.input(|input| input.time);
    let mut history = ui.data(|data| data.get_temp::<History>(id).unwrap_or_default());
    let reading = snapshot.filter(|sample| sample.connected && route.is_some());
    if history.route != route
        || reading.is_none()
        || history.points.back().is_some_and(|(last, sample)| {
            now - last > 0.5 || reading.is_some_and(|current| current.onsets < sample.onsets)
        })
    {
        history = History {
            route,
            ..Default::default()
        };
    }
    let mut per_bar = 0;
    if let Some(reading) = reading {
        // The tempo at the playback position (FluxInstrumentCard.cs:426).
        let bpm = chain.session.playing_bpm(playhead).unwrap_or(120.0);
        let bar = 240.0 / bpm.max(20.0);
        if history
            .points
            .back()
            .is_none_or(|(last, _)| now - last >= INTERVAL.as_secs_f64())
        {
            if history.points.len() == SAMPLES {
                history.points.pop_front();
            }
            history.points.push_back((now, reading));
        }
        if history
            .onsets
            .back()
            .is_none_or(|(_, count)| *count != reading.onsets)
        {
            history.onsets.push_back((now, reading.onsets));
        }
        while history
            .onsets
            .get(1)
            .is_some_and(|(time, _)| now - time > bar)
        {
            history.onsets.pop_front();
        }
        if let Some((_, start)) = history.onsets.front() {
            per_bar = (reading.onsets - start).max(0.0) as u32;
        }
    }

    ui.strong("React");
    let (bounds, _) =
        ui.allocate_exact_size(egui::vec2(ui.available_width(), 64.0), Sense::hover());
    if bounds.width() > 14.0 && ui.is_rect_visible(bounds) {
        draw(
            ui,
            bounds,
            &history,
            reading.map_or(0.0, |sample| sample.reaction),
        );
    }
    if reading.is_some() {
        ui.add(
            egui::Label::new(theme::secondary(format!(
                "Envelope · Transients · Tilt · {per_bar}/bar"
            )))
            .wrap(),
        );
    } else {
        ui.label(theme::secondary(if route.is_some() {
            "Waiting for sidechain"
        } else {
            "No source assigned"
        }));
    }
    ui.data_mut(|data| data.insert_temp(id, history));
}

fn draw(ui: &Ui, bounds: Rect, history: &History, reaction: f32) {
    let plot = Rect::from_min_max(bounds.min, bounds.right_bottom() - egui::vec2(12.0, 0.0));
    let meter = Rect::from_min_max(
        bounds.left_top() + egui::vec2(bounds.width() - 8.0, 0.0),
        bounds.max,
    );
    let painter = ui.painter().with_clip_rect(bounds);
    let edge = Stroke::new(1.0, theme::role("GraphBorder"));
    let well = theme::role("BgSunken");
    for rect in [plot, meter] {
        painter.rect(rect, 4.0, well, edge, StrokeKind::Inside);
    }
    let center = plot.center().y;
    let mid = plot.height() * 0.42;
    painter.hline(
        plot.x_range(),
        center,
        Stroke::new(1.0, theme::role("VizGrid")),
    );
    // FluxReactScope.cs:79,91-92,110
    let tick = Stroke::new(1.0, theme::role("TextDisabled"));
    let ink = theme::role("VizInk");
    let mut envelope = Vec::with_capacity(history.points.len());
    let mut tilt = Vec::with_capacity(history.points.len());
    let mut previous = 0.0;
    let first = SAMPLES - history.points.len();
    for (i, (_, sample)) in history.points.iter().enumerate() {
        let x = plot.left() + plot.width() * (first + i) as f32 / SAMPLES as f32;
        if sample.transient > 0.35 && previous <= 0.35 {
            painter.vline(x, plot.y_range(), tick);
        }
        previous = sample.transient;
        envelope.push(egui::pos2(x, center - sample.envelope * mid));
        tilt.push(egui::pos2(x, center + sample.tilt * mid));
    }
    if envelope.len() > 1 {
        painter.add(Shape::line(envelope, Stroke::new(1.5, ink)));
        painter.add(Shape::line(
            tilt,
            Stroke::new(1.0, theme::role("TextTertiary")),
        ));
    }
    if reaction > 0.005 {
        let fill = meter.shrink(1.0);
        painter.rect_filled(
            Rect::from_min_max(
                fill.left_bottom() - egui::vec2(0.0, fill.height() * reaction),
                fill.max,
            ),
            2.0,
            ink,
        );
    }
}
