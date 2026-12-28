// SPDX-License-Identifier: AGPL-3.0-only
// Copyright (c) 2026 Nota DAW Team and contributors. See AUTHORS.

use eframe::egui::{
    self, Align2, Color32, Event, Painter, PointerButton, Shape, Stroke, StrokeKind,
};
use ndms_effects::EqBandResponse;

use super::*;
use crate::theme::{AMBER, DANGER, GRID, INK, MUTED, SOLO, WELL};

const POINTS: usize = 256;
const CHANNEL_COLORS: [Color32; 5] = [
    AMBER,
    Color32::from_rgb(126, 203, 172),
    Color32::from_rgb(189, 162, 229),
    SOLO,
    Color32::from_rgb(228, 149, 178),
];
const PLOT_LABEL: &str = "EQ response · Drag frequency and gain · Ctrl/⌘ drag or wheel for Q · Dynamic EQ: Alt drag for range";

pub(super) fn channel_color(channel: usize) -> Color32 {
    CHANNEL_COLORS[channel]
}

pub(super) fn show(
    ui: &mut Ui,
    panel: &mut Panel<'_>,
    layout: Layout,
    bands: &mut [Band; 8],
    selection: &mut Selection,
    reference: Option<&[f32; POINTS]>,
) {
    let height = match choice(panel, layout.view) {
        VIEW_SMALL => 122.0,
        VIEW_XL => 254.0,
        _ => 174.0,
    };
    let Some(plot) = panel.plot(ui, height, PLOT_LABEL) else {
        return;
    };
    let piano = panel.value(layout.piano) >= 0.5;
    let rect = Rect::from_min_max(
        plot.rect.min + egui::vec2(8.0, 7.0),
        plot.rect.max - egui::vec2(8.0, 20.0),
    );
    if rect.width() < 16.0 {
        return;
    }
    let axis = Axis {
        rect,
        range: GRAPH_RANGES[choice(panel, layout.graph_range)],
    };
    let hover = ui
        .rect_contains_pointer(plot.rect)
        .then(|| ui.input(|i| i.pointer.hover_pos()))
        .flatten();
    let marquee = interact(ui, panel, layout, axis, &plot, bands, selection);
    let p = ui.painter().with_clip_rect(plot.rect);
    draw_grid(&p, axis, piano);
    let analyzer = Analyzer::new(panel, layout);
    analyzer.draw(&p, axis, reference);
    let curves = Curves::new(panel, layout, bands);
    curves.draw(&p, axis, selection.band);
    let band_labels = (panel.value(layout.labels) >= 0.5)
        .then(|| labels::read(ui, panel).ok())
        .flatten();
    curves.draw_handles(
        &p,
        axis,
        panel,
        layout,
        bands,
        (*selection, band_labels.as_ref()),
    );
    if let Some(rect) = marquee {
        p.rect(
            rect,
            2,
            AMBER.gamma_multiply(0.12),
            Stroke::new(1.0, AMBER),
            StrokeKind::Inside,
        );
    }
    if let Some(at) = hover.filter(|p| rect.contains(*p)) {
        p.vline(
            at.x,
            rect.y_range(),
            Stroke::new(1.0, MUTED.gamma_multiply(0.25)),
        );
        p.text(
            rect.right_bottom() - egui::vec2(3.0, 3.0),
            Align2::RIGHT_BOTTOM,
            format!(
                "{}  {:+.1} dB",
                hz_text(axis.frequency_at(at.x)),
                axis.gain_at(at.y)
            ),
            crate::theme::numeric(9.0),
            INK,
        );
    }
}

fn interact(
    ui: &Ui,
    panel: &mut Panel<'_>,
    layout: Layout,
    axis: Axis,
    plot: &super::super::Plot,
    bands: &mut [Band; 8],
    selection: &mut Selection,
) -> Option<Rect> {
    let key = ui.id().with("band-drag");
    let hover = ui
        .rect_contains_pointer(plot.rect)
        .then(|| ui.input(|i| i.pointer.hover_pos()))
        .flatten();
    let piano = panel.value(layout.piano) >= 0.5;
    let primary = PointerButton::Primary;
    let (modifiers, pressed, released, double_clicked, escape) = ui.input(|i| {
        let pressed = i.events.iter().find_map(|event| match event {
            Event::PointerButton {
                pos,
                button,
                pressed: true,
                modifiers,
            } if *button == primary && plot.rect.contains(*pos) => Some((*pos, *modifiers)),
            _ => None,
        });
        (
            i.modifiers,
            pressed,
            i.pointer.button_released(primary),
            i.pointer.button_double_clicked(primary),
            i.key_pressed(egui::Key::Escape),
        )
    });
    if let Some((start, at_press)) = pressed.filter(|_| ui.is_enabled() && hover.is_some()) {
        let hit = target(
            start,
            axis,
            bands,
            layout.is_dynamic() && at_press.alt,
            piano,
        );
        match hit {
            Target::Band(b) if !double_clicked => selection.press(b, at_press.shift),
            Target::Range(b) => selection.select(b),
            _ => {}
        }
        ui.data_mut(|d| {
            d.insert_temp(
                key,
                Grab {
                    stamp: panel.stamp,
                    target: hit,
                    additive: at_press.shift,
                    start,
                },
            )
        });
    }
    let drag = ui
        .data(|d| d.get_temp::<Grab>(key))
        .filter(|grab| grab.stamp == panel.stamp && !escape);
    if released || escape {
        ui.data_mut(|d| d.remove::<Grab>(key));
    }
    let mut marquee = None;
    if let Some((grab, mut g)) = drag
        .zip(plot.gesture)
        .filter(|(grab, g)| grab.start == g.start)
    {
        g.reset = false;
        let delta = g.at - g.start;
        match grab.target {
            Target::Band(b) if double_clicked => {
                selection.select(b);
                panel.set(b * layout.stride, f64::from(!bands[b].on));
            }
            Target::Band(b) if delta.length_sq() > 0.0 && selection.contains(b) => {
                edit_bands(
                    panel,
                    layout,
                    bands,
                    Selection {
                        band: b,
                        ..*selection
                    },
                    axis,
                    g,
                    modifiers,
                );
            }
            Target::Range(b) if layout.is_dynamic() && delta.y != 0.0 => {
                let sense = if modifiers.shift { 0.15 } else { 1.0 };
                let db = -2.0 * axis.range * f64::from(delta.y / axis.rect.height()) * sense;
                let band = &mut bands[b];
                let base = b * layout.stride;
                if band.mode == 0 && delta.y.abs() > 3.0 {
                    band.mode = panel.edit(g, base + 5, if db < 0.0 { 1.0 } else { 2.0 }) as usize;
                }
                if band.mode > 0 {
                    band.range = panel.edit(g, base + 7, band.range + db);
                }
            }
            Target::Empty if double_clicked => {
                add_band(panel, layout, axis, g.at, bands, selection)
            }
            Target::Empty if delta.length_sq() >= 9.0 => {
                let rect = Rect::from_two_pos(g.start, g.at).intersect(axis.rect);
                marquee = Some(rect);
                if g.commit {
                    let mut group = if grab.additive {
                        selection.group | 1 << selection.band
                    } else {
                        0
                    };
                    for (b, band) in bands.iter().enumerate() {
                        if rect.contains(band.node(axis)) {
                            group |= 1 << b;
                        }
                    }
                    selection.group = group;
                    if group != 0 {
                        selection.band = group.trailing_zeros() as usize;
                    }
                }
            }
            Target::Empty if g.commit && !grab.additive => selection.group = 0,
            Target::Piano if g.commit => {
                let hz = note_hz(piano_note(axis.frequency_at(g.at.x)));
                panel.set(selection.band * layout.stride + 2, hz);
            }
            _ => {}
        }
    } else if drag.is_none()
        && let Some(pos) = hover.filter(|pos| axis.rect.contains(*pos))
        && let Some(b) = nearest(
            pos,
            bands
                .iter()
                .enumerate()
                .map(|(b, band)| (b, band.node(axis))),
        )
    {
        let wheel = ui.input(|i| i.raw_scroll_delta.y);
        if ui.is_enabled() && wheel != 0.0 && wheel.is_finite() {
            ui.input_mut(|i| i.smooth_scroll_delta.y = 0.0);
            if !selection.contains(b) {
                selection.select(b);
            }
            let sense = wheel.signum();
            let base = b * layout.stride;
            let band = bands[b];
            if layout.is_dynamic() && modifiers.alt && band.has_gain() {
                if band.mode == 0 {
                    panel.set(base + 5, if sense < 0.0 { 1.0 } else { 2.0 });
                }
                let step = if modifiers.shift { 0.25 } else { 1.0 };
                panel.set(base + 7, band.range + f64::from(sense) * step);
            } else if band.has_q() {
                let fine = modifiers.shift || modifiers.ctrl || modifiers.mac_cmd;
                let factor = if fine { 1.03_f64 } else { 1.15_f64 };
                for (b, band) in bands
                    .iter()
                    .enumerate()
                    .filter(|(b, band)| selection.contains(*b) && band.has_q())
                {
                    panel.set(b * layout.stride + 4, band.q * factor.powf(sense.into()));
                }
            }
        }
    }
    marquee
}

fn draw_grid(p: &Painter, axis: Axis, piano: bool) {
    let font = crate::theme::numeric(9.0);
    let rect = axis.rect;
    for db in [
        -axis.range,
        -axis.range * 0.5,
        0.0,
        axis.range * 0.5,
        axis.range,
    ] {
        p.hline(
            rect.x_range(),
            axis.y(db),
            Stroke::new(
                1.0,
                if db == 0.0 {
                    MUTED.gamma_multiply(0.4)
                } else {
                    GRID
                },
            ),
        );
        if rect.width() >= 110.0 && db != 0.0 {
            p.text(
                egui::pos2(rect.left() + 2.0, axis.y(db)),
                Align2::LEFT_CENTER,
                format!("{db:+.0}"),
                font.clone(),
                MUTED,
            );
        }
    }
    for hz in [
        50.0, 100.0, 200.0, 500.0, 1_000.0, 2_000.0, 5_000.0, 10_000.0,
    ] {
        p.vline(axis.x(hz), rect.y_range(), Stroke::new(1.0, GRID));
    }
    if piano {
        for note in piano_note(20.0) as i32..=piano_note(20_000.0) as i32 {
            let left = axis.x(note_hz(f64::from(note) - 0.5));
            let right = axis.x(note_hz(f64::from(note) + 0.5));
            let sharp = matches!(note.rem_euclid(12), 1 | 3 | 6 | 8 | 10);
            let y = rect.bottom() + 4.0;
            p.rect_filled(
                Rect::from_min_max(
                    egui::pos2(left, y),
                    egui::pos2((right - 0.4).max(left), y + 11.0),
                ),
                0.0,
                if sharp {
                    GRID
                } else {
                    MUTED.gamma_multiply(0.65)
                },
            );
        }
    } else if rect.width() >= 110.0 {
        for (hz, label) in [(100.0, "100"), (1_000.0, "1k"), (10_000.0, "10k")] {
            p.text(
                egui::pos2(axis.x(hz), rect.bottom() + 4.0),
                Align2::CENTER_TOP,
                label,
                font.clone(),
                MUTED,
            );
        }
    }
}

pub(super) fn spectrum(scope: &[f32], layout: Layout, layer: usize) -> Option<&[f32; POINTS]> {
    let layout = layout.scope;
    let flag = if layer == 3 {
        layout.sidechain_valid
    } else {
        layout.analysis_valid
    };
    if *scope.get(flag)? < 0.5 || !scope[flag].is_finite() {
        return None;
    }
    let offset = layout.header + layer * POINTS;
    let bins = scope.get(offset..offset + POINTS)?.try_into().ok()?;
    let bins: &[f32; POINTS] = bins;
    bins.iter().all(|v| v.is_finite()).then_some(bins)
}

struct Analyzer<'a> {
    pre: Option<&'a [f32]>,
    post: Option<&'a [f32]>,
    peak: Option<&'a [f32]>,
    key: Option<&'a [f32]>,
    floor: f32,
    tilt: f32,
}

impl<'a> Analyzer<'a> {
    fn new(panel: &Panel<'a>, layout: Layout) -> Self {
        let [mode, range, peak, tilt, _, _, collision] = layout.analyzer;
        let mode = choice(panel, mode);
        let ext = |i| spectrum(panel.scope, layout, i).map(|v| v.as_slice());
        let legacy = (layout.is_dynamic()
            && panel.scope.len() == 128
            && panel.scope[layout.scope.analysis_valid] >= 0.5)
            .then(|| &panel.scope[layout.scope.header..])
            .filter(|bins| bins.iter().all(|v| v.is_finite()));
        Self {
            pre: (mode != 2)
                .then(|| ext(0).or(if mode == 0 { legacy } else { None }))
                .flatten(),
            post: (mode == 1).then(|| ext(1).or(legacy)).flatten(),
            peak: (mode != 2 && panel.value(peak) >= 0.5)
                .then(|| ext(2))
                .flatten(),
            key: (mode != 2 && panel.value(collision) >= 0.5)
                .then(|| ext(3))
                .flatten(),
            floor: [60.0, 90.0, 120.0][choice(panel, range)],
            tilt: 1.5 * choice(panel, tilt) as f32,
        }
    }

    fn draw(&self, p: &Painter, axis: Axis, reference: Option<&[f32; POINTS]>) {
        let area = axis.rect;
        let point = |i: usize, len: usize, db: f32, tilt: f32| {
            let t = i as f64 / (len - 1) as f64;
            let tilted = db + tilt * (frequency(t) as f32 / 1_000.0).log2();
            let level = ((tilted + self.floor) / self.floor).clamp(0.0, 1.0);
            egui::pos2(
                egui::lerp(area.x_range(), t as f32),
                egui::lerp(area.y_range(), 1.0 - level),
            )
        };
        let active = self.post.or(self.pre);
        if let Some((key, active)) = self
            .key
            .zip(active)
            .filter(|(key, main)| key.len() == main.len())
        {
            let color = DANGER.gamma_multiply(0.12);
            let width = area.width() / (key.len() - 1) as f32;
            for (i, (&k, &main)) in key.iter().zip(active).enumerate() {
                let at = point(i, key.len(), k, self.tilt);
                if at.y < area.bottom() - 6.0 / self.floor * area.height() && k >= main - 3.0 {
                    p.rect_filled(
                        Rect::from_min_max(
                            egui::pos2(at.x - width / 2.0, area.top()),
                            egui::pos2(at.x + width / 2.0, area.bottom()),
                        )
                        .intersect(area),
                        0.0,
                        color,
                    );
                }
            }
        }
        for (bins, color, filled, dashed) in [
            (
                self.pre,
                SOLO.gamma_multiply(if self.post.is_some() { 0.35 } else { 0.64 }),
                self.post.is_none(),
                false,
            ),
            (self.post, SOLO.gamma_multiply(0.64), true, false),
            (self.peak, MUTED.gamma_multiply(0.65), false, false),
            (self.key, DANGER.gamma_multiply(0.75), false, false),
            (
                reference.map(|bins| bins.as_slice()),
                INK.gamma_multiply(0.75),
                false,
                true,
            ),
        ] {
            if let Some(bins) = bins {
                let points = bins
                    .iter()
                    .enumerate()
                    .map(|(i, &db)| point(i, bins.len(), db, self.tilt))
                    .collect::<Vec<_>>();
                if filled {
                    fill(p, &points, area.bottom(), color.gamma_multiply(0.24));
                }
                if dashed {
                    p.extend(Shape::dashed_line(
                        &points,
                        Stroke::new(1.1, color),
                        4.0,
                        3.0,
                    ));
                } else {
                    p.add(Shape::line(points, Stroke::new(1.0, color)));
                }
            }
        }
    }
}

fn fill(p: &Painter, points: &[Pos2], zero: f32, color: Color32) {
    let mut mesh = egui::Mesh::default();
    for point in points {
        mesh.colored_vertex(*point, color);
        mesh.colored_vertex(egui::pos2(point.x, zero), Color32::TRANSPARENT);
    }
    for i in 0..points.len().saturating_sub(1) {
        let a = 2 * i as u32;
        mesh.add_triangle(a, a + 1, a + 2);
        mesh.add_triangle(a + 2, a + 1, a + 3);
    }
    p.add(Shape::mesh(mesh));
}

struct Curves {
    base: [Option<EqBandResponse>; 8],
    live: [Option<EqBandResponse>; 8],
    delta: [Option<f64>; 8],
    channels: [usize; 8],
    quality: Option<usize>,
}

impl Curves {
    fn new(panel: &Panel<'_>, layout: Layout, bands: &[Band; 8]) -> Self {
        let dynamic = layout.is_dynamic();
        let phase = choice(panel, layout.phase);
        let rate = panel.rate;
        let dsp_rate = if phase == 1 { 2.0 * rate } else { rate };
        let solo = choice(panel, layout.solo).checked_sub(1);
        let scale = if dynamic {
            1.0
        } else {
            panel.value(56) / 100.0
        };
        let adaptive_q = !dynamic && panel.value(73) >= 0.5;
        let has_dynamic = dynamic && panel.value(83) >= 0.5;
        let band_live = |b: usize, band: Band| {
            (has_dynamic
                && solo.is_none()
                && band.mode != 0
                && band.has_gain()
                && band.on
                && panel.scope.len() >= layout.scope.header)
                .then(|| panel.scope[b])
                .filter(|v| v.is_finite())
                .map(f64::from)
        };
        let delta = std::array::from_fn(|b| band_live(b, bands[b]));
        let response = |b: usize, gain: f64| {
            let band = bands[b];
            if !solo.map_or(band.on, |solo| solo == b) {
                return None;
            }
            if dynamic && solo.is_some() {
                let (shape, slope, q) = match band.shape {
                    1 => (5, 0, std::f64::consts::FRAC_1_SQRT_2),
                    4 => (0, 0, std::f64::consts::FRAC_1_SQRT_2),
                    2 | 3 | 9 => (6, 0, band.q),
                    shape => (shape, band.slope, band.q),
                };
                return EqBandResponse::new(shape as u8, slope, rate, band.hz, 0.0, q);
            }
            let gain = if band.has_gain() {
                band.gain * scale + gain
            } else {
                0.0
            };
            let q = if adaptive_q && band.shape == 2 {
                band.q * (1.0 + 0.045 * gain.abs())
            } else {
                band.q
            };
            EqBandResponse::new(
                band.shape as u8,
                band.slope,
                dsp_rate,
                band.hz.min(rate * 0.49),
                gain,
                q,
            )
        };
        Self {
            base: std::array::from_fn(|b| response(b, 0.0)),
            live: std::array::from_fn(|b| {
                delta[b]
                    .filter(|db| db.abs() > 0.05)
                    .and_then(|db| response(b, db))
            }),
            delta,
            channels: bands.map(|band| band.channel),
            quality: (phase == 2).then(|| choice(panel, 65)),
        }
    }

    fn draw(&self, p: &Painter, axis: Axis, selected: usize) {
        let count = (axis.rect.width() as usize).clamp(32, 360) + 1;
        let mut active = [false; 5];
        for (b, base) in self.base.iter().enumerate() {
            active[self.channels[b]] |= base.is_some();
        }
        active[0] |= !active[1..].iter().any(|&on| on);
        let mut current: [Vec<Pos2>; 5] = std::array::from_fn(|c| {
            if active[c] {
                Vec::with_capacity(count)
            } else {
                Vec::new()
            }
        });
        let moving = self.live.iter().any(Option::is_some);
        let mut stationary: [Vec<Pos2>; 5] = std::array::from_fn(|c| {
            if moving && active[c] {
                Vec::with_capacity(count)
            } else {
                Vec::new()
            }
        });
        let mut selection = Vec::with_capacity(count);
        for i in 0..count {
            let hz = frequency(i as f64 / (count - 1) as f64);
            let mut current_sum = [0.0; 5];
            let mut base_sum = [0.0; 5];
            for (b, base) in self.base.iter().enumerate() {
                if let Some(base) = base {
                    let raw_db = base.db_at(hz, self.quality);
                    let db = self.live[b]
                        .as_ref()
                        .map_or(raw_db, |live| live.db_at(hz, self.quality));
                    current_sum[self.channels[b]] += db;
                    base_sum[self.channels[b]] += raw_db;
                    if b == selected {
                        selection.push(axis.point(hz, db));
                    }
                }
            }
            for c in 0..5 {
                if active[c] {
                    let stereo = if c == 0 { 0.0 } else { current_sum[0] };
                    current[c].push(axis.point(hz, current_sum[c] + stereo));
                    if moving {
                        let stereo = if c == 0 { 0.0 } else { base_sum[0] };
                        stationary[c].push(axis.point(hz, base_sum[c] + stereo));
                    }
                }
            }
        }
        if let Some(c) = active.iter().position(|&on| on) {
            fill(
                p,
                &current[c],
                axis.y(0.0),
                channel_color(c).gamma_multiply(0.21),
            );
        }
        if !selection.is_empty() {
            let color = channel_color(self.channels[selected]);
            fill(p, &selection, axis.y(0.0), color.gamma_multiply(0.21));
            p.extend(Shape::dashed_line(
                &selection,
                Stroke::new(1.2, color.gamma_multiply(0.8)),
                4.0,
                3.0,
            ));
        }
        let mut legend_x = axis.rect.right() - 3.0;
        for (c, (curve, static_curve)) in current.into_iter().zip(stationary).enumerate().rev() {
            let color = channel_color(c);
            if !static_curve.is_empty() {
                p.extend(Shape::dashed_line(
                    &static_curve,
                    Stroke::new(1.1, color.gamma_multiply(0.48)),
                    3.0,
                    3.0,
                ));
            }
            if !curve.is_empty() {
                p.add(Shape::line(curve, Stroke::new(1.6, color)));
                if axis.rect.width() >= 165.0 {
                    let label =
                        p.layout_no_wrap(CHANNELS[c].into(), crate::theme::numeric(9.0), color);
                    legend_x -= label.size().x;
                    p.galley(egui::pos2(legend_x, axis.rect.top() + 2.0), label, color);
                    legend_x -= 7.0;
                }
            }
        }
    }

    fn draw_handles(
        &self,
        p: &Painter,
        axis: Axis,
        panel: &Panel<'_>,
        layout: Layout,
        bands: &[Band; 8],
        (selection, names): (Selection, Option<&[String; 8]>),
    ) {
        let solo = choice(panel, layout.solo).checked_sub(1);
        let labels = axis.rect.width() >= 110.0 && panel.value(layout.labels) >= 0.5;
        for b in (0..8)
            .filter(|&b| b != selection.band)
            .chain(std::iter::once(selection.band))
        {
            let band = bands[b];
            let at = band.node(axis);
            let chosen = selection.contains(b);
            let active = solo.map_or(band.on, |solo| solo == b);
            let color = channel_color(band.channel);
            if layout.is_dynamic() && active && band.mode != 0 && band.has_gain() {
                let cap = band.range_handle(axis);
                p.line_segment([at, cap], Stroke::new(if chosen { 1.8 } else { 1.2 }, SOLO));
                p.hline(cap.x - 4.0..=cap.x + 4.0, cap.y, Stroke::new(1.5, SOLO));
                if let Some(delta) = self.delta[b] {
                    p.circle_filled(axis.point(band.hz, band.gain + delta), 2.5, INK);
                }
            }
            let hot = p
                .ctx()
                .pointer_hover_pos()
                .is_some_and(|h| h.distance_sq(at) <= 9.5_f32.powi(2));
            p.circle(
                at,
                if chosen || hot { 6.5 } else { 5.0 },
                if active { color } else { WELL },
                Stroke::new(
                    if chosen { 2.0 } else { 1.0 },
                    if chosen { INK } else { color },
                ),
            );
            if labels && (active || chosen || hot) {
                let text = names
                    .and_then(|names| names.get(b))
                    .filter(|name| !name.is_empty())
                    .map_or_else(|| (b + 1).to_string(), |name| format!("{} {name}", b + 1));
                let color = if active { color } else { MUTED };
                let mut job = egui::text::LayoutJob::simple_singleline(
                    text,
                    crate::theme::numeric(9.0),
                    color,
                );
                job.wrap.max_width = axis.rect.width().min(108.0);
                job.wrap.max_rows = 1;
                job.wrap.break_anywhere = true;
                let galley = p.layout_job(job);
                let x = (at.x - galley.size().x / 2.0).clamp(
                    axis.rect.left(),
                    (axis.rect.right() - galley.size().x).max(axis.rect.left()),
                );
                p.galley(egui::pos2(x, at.y - 8.0 - galley.size().y), galley, color);
            }
        }
    }
}
