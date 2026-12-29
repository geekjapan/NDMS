// SPDX-License-Identifier: AGPL-3.0-only
// Copyright (c) 2026 Nota DAW Team and contributors. See AUTHORS.

use eframe::egui::{
    self, Align2, Color32, Event, Painter, PointerButton, Shape, Stroke, StrokeKind,
};
use ndms_effects::EqBandResponse;

use super::*;
use crate::theme::role;

const POINTS: usize = 256;
const GRAB_WINDOW: usize = POINTS / 24;
const PLOT_LABEL: &str = "EQ response · Drag frequency and gain · Ctrl/⌘ drag or wheel for Q · Dynamic EQ: Alt drag for range";
const EQ_PLOT_LABEL: &str = "EQ response · Drag frequency and gain · Ctrl/⌘ drag or wheel for Q · Spectrum Grab: Left/Right to search, Enter or Space to add a band";

/// The channel's own ink, which stereo does not have (EqProCore.cs:116-123).
pub(super) fn channel_ink(channel: usize, bright: bool) -> Option<Color32> {
    Some(match channel {
        1 if bright => role("TealBright"),
        1 => role("Teal"),
        2 => role("Steel"),
        3 => role("Sage"),
        4 if bright => role("RoseBright"),
        4 => role("Rose"),
        _ => return None,
    })
}

// EqProCore.cs:711-718
fn channel_color(channel: usize) -> Color32 {
    channel_ink(channel, true).unwrap_or_else(|| role("AccentBright"))
}

pub(super) fn show(
    ui: &mut Ui,
    panel: &mut Panel<'_>,
    layout: Layout,
    bands: &mut [Band; 8],
    selection: &mut Selection,
    reference: Option<&[f32; POINTS]>,
    height: f32,
) -> bool {
    let label = if layout.is_dynamic() {
        PLOT_LABEL
    } else {
        EQ_PLOT_LABEL
    };
    let Some(plot) = panel.plot(ui, height, label) else {
        return false;
    };
    let piano = panel.value(layout.piano) >= 0.5;
    let rect = Rect::from_min_max(
        plot.rect.min + egui::vec2(8.0, 7.0),
        plot.rect.max - egui::vec2(8.0, 20.0),
    );
    if rect.width() < 16.0 {
        return false;
    }
    let axis = Axis {
        rect,
        range: GRAPH_RANGES[choice(panel, layout.graph_range)],
        scale: if layout.is_dynamic() {
            1.
        } else {
            panel.value(56) / 100.
        },
    };
    let hover = ui
        .rect_contains_pointer(plot.rect)
        .then(|| ui.input(|i| i.pointer.hover_pos()))
        .flatten();
    let analyzer = Analyzer::new(panel, layout);
    let marquee = interact(
        ui,
        panel,
        layout,
        (axis, &plot),
        bands,
        selection,
        &analyzer,
    );
    let plot_id = plot.response.id;
    let focused =
        plot.response.has_focus() && ui.is_enabled() && !egui::Popup::is_any_open(ui.ctx());
    if focused && crate::arrangement::delete_pressed(ui) {
        for b in 0..8 {
            if selection.contains(b) {
                panel.set(b * layout.stride, 0.);
            }
        }
    }
    let free = bands.iter().position(|band| !band.on);
    let keyboard = keyboard_peak(
        ui,
        axis,
        (focused && analyzer.grab.is_some() && free.is_some()).then_some(plot_id),
        bands[selection.band],
        hover,
    );
    let peak = (ui.is_enabled() && free.is_some() && plot.gesture.is_none())
        .then(|| {
            if let Some(x) = keyboard {
                return analyzer.peak_at(axis, x);
            }
            let at = hover.filter(|pos| rect.contains(*pos))?;
            matches!(
                target(at, axis, bands, selection.band, false, piano),
                Target::Empty
            )
            .then(|| analyzer.peak_at(axis, at.x))
            .flatten()
        })
        .flatten();
    if focused
        && let Some((peak, b)) = peak.zip(free)
        && ui.ctx().read_response(plot_id).is_some_and(|response| {
            response.clicked() && !response.clicked_by(PointerButton::Primary)
        })
    {
        ui.input_mut(|input| {
            input.consume_key(egui::Modifiers::NONE, egui::Key::Enter);
            input.consume_key(egui::Modifiers::NONE, egui::Key::Space);
        });
        configure_band(panel, layout, b, peak.band(bands[b]), selection);
    }
    let p = ui.painter().with_clip_rect(plot.rect);
    draw_grid(&p, axis, piano);
    analyzer.draw(&p, axis, reference);
    let curves = Curves::new(panel, layout, bands, axis.scale);
    curves.draw(&p, axis, selection.band);
    let band_labels = (panel.value(layout.labels) >= 0.5)
        .then(|| labels::read(ui, panel).ok())
        .flatten();
    let labels = curves.draw_handles(
        &p,
        axis,
        panel,
        layout,
        bands,
        (*selection, band_labels.as_ref()),
    );
    let mut rename = false;
    for (b, bounds) in labels.into_iter().enumerate() {
        if let Some(bounds) = bounds
            && ui
                .interact(bounds, plot_id.with(("label", b)), egui::Sense::click())
                .on_hover_cursor(egui::CursorIcon::PointingHand)
                .clicked()
        {
            selection.select(b);
            rename = true;
        }
    }
    if let Some(peak) = peak {
        if keyboard.is_none() {
            ui.ctx().set_cursor_icon(egui::CursorIcon::PointingHand);
        }
        analyzer.draw_grab(&p, axis, peak, piano);
    }
    if let Some(x) = keyboard {
        p.vline(
            x,
            rect.y_range(),
            Stroke::new(1.0, role("AccentBright").gamma_multiply(0.5)),
        );
    }
    if let Some(rect) = marquee {
        p.rect(
            rect,
            2,
            role("Accent").gamma_multiply_u8(0x16),
            Stroke::new(1.0, role("Accent")),
            StrokeKind::Inside,
        );
    }
    if let Some(at) = hover.filter(|p| rect.contains(*p)) {
        p.vline(
            at.x,
            rect.y_range(),
            Stroke::new(1.0, role("TextMuted").gamma_multiply(0.25)),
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
            role("TextSecondary"),
        );
    }
    band_fields(ui, panel, layout, &plot, axis, bands, selection);
    rename
}

fn band_fields(
    ui: &mut Ui,
    panel: &mut Panel<'_>,
    layout: Layout,
    plot: &super::super::Plot,
    axis: Axis,
    bands: &[Band; 8],
    selection: &mut Selection,
) {
    use crate::devices_editor::parameters::{
        graph_entry::{self, Edit, Field},
        units::Quantity,
    };
    let hit_band = plot.response.interact_pointer_pos().and_then(|p| {
        match target(p, axis, bands, selection.band, false, false) {
            Target::Band(b) | Target::Range(b) => Some(b),
            _ => None,
        }
    });
    if plot.response.secondary_clicked()
        && let Some(b) = hit_band
    {
        selection.select(b);
    }
    let mut fields = Vec::with_capacity(24);
    let mut values = Vec::with_capacity(24);
    let mut hit = None;
    for (b, band) in bands
        .iter()
        .enumerate()
        .filter(|(i, b)| b.on || *i == selection.band)
    {
        if Some(b) == hit_band {
            hit = Some(fields.len());
        }
        let base = b * layout.stride;
        let mut push = |index: usize, quantity: Quantity| {
            values.push((index, quantity));
            fields.push(Field {
                label: panel.info[index].name,
                center: band.node(axis),
                initial: quantity.format(panel.value(index)),
            });
        };
        push(base + 2, Quantity::Native("Hz", 0));
        if band.has_gain() {
            push(base + 3, Quantity::Native("dB", 1));
        }
        push(base + 4, Quantity::Native("", 2));
    }
    let stamp = panel.stamp;
    let solo = choice(panel, layout.solo);
    let mut choice = None;
    let mut menu = |ui: &mut Ui, slot: usize| {
        let b = values[slot].0 / layout.stride;
        if let Some(action) = actions::menu(ui, layout, bands, b, solo) {
            choice = Some((b, action));
            ui.close();
        }
    };
    let changed = graph_entry::show_with_menu(
        ui,
        &plot.response,
        (panel.card.id, stamp),
        plot.rect,
        &fields,
        graph_entry::Menu::WithActions(hit, &mut menu),
        |slot, edit| {
            let (index, quantity) = values[slot];
            let before = panel.commands.len();
            let value = match edit {
                Edit::Type(text) => quantity.parse(text),
                Edit::Reset => Some(f64::from(panel.info[index].default)),
            };
            if let Some(value) = value {
                panel.set(index, value);
            }
            panel.commands.len() != before
        },
    );
    if let Some((b, action)) = choice {
        action.apply(panel, layout, b);
    }
    if let Some(owner) = changed {
        plot.carry_new_press(ui, stamp, owner);
    }
}

fn interact(
    ui: &Ui,
    panel: &mut Panel<'_>,
    layout: Layout,
    (axis, plot): (Axis, &super::super::Plot),
    bands: &mut [Band; 8],
    selection: &mut Selection,
    analyzer: &Analyzer<'_>,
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
    if let Some((start, at_press)) = pressed.filter(|_| {
        ui.is_enabled()
            && hover.is_some()
            && (plot.response.is_pointer_button_down_on() || plot.response.clicked_by(primary))
    }) {
        plot.response.request_focus();
        let hit = target(
            start,
            axis,
            bands,
            selection.band,
            layout.is_dynamic() && at_press.alt,
            piano,
        );
        let hit = match hit {
            Target::Empty if axis.rect.contains(start) && bands.iter().any(|band| !band.on) => {
                analyzer
                    .peak_at(axis, start.x)
                    .map_or(Target::Empty, |peak| Target::Spectrum(peak.bin))
            }
            hit => hit,
        };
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
        .zip(plot.drag(ui))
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
                let db = (axis.gain_at(g.at.y) - axis.gain_at(g.start.y)) * sense;
                let band = &mut bands[b];
                let base = b * layout.stride;
                if band.mode == 0 && delta.y.abs() > 3.0 {
                    band.mode = panel.edit(g, base + 5, if db < 0.0 { 1.0 } else { 2.0 }) as usize;
                }
                if band.mode > 0 {
                    band.range = panel.edit(g, base + 7, band.range + db);
                }
            }
            Target::Spectrum(bin)
                if !double_clicked
                    && let Some(peak) = analyzer.peak_at(axis, g.start.x)
                    && peak.bin == bin
                    && let Some(b) = bands.iter().position(|band| !band.on) =>
            {
                let band = peak.band(bands[b]);
                bands[b] = band;
                if delta.length_sq() > 0.0 {
                    edit_bands(
                        panel,
                        layout,
                        bands,
                        Selection { band: b, group: 0 },
                        axis,
                        Gesture { commit: false, ..g },
                        modifiers,
                    );
                }
                if g.commit {
                    // Placing the band above also auditioned it.
                    super::super::take_effect_previews(&panel.ctx, panel.session);
                    configure_band(panel, layout, b, bands[b], selection);
                } else {
                    // The free band is still off in the playing graph.
                    for (index, value) in band_values(layout, b, bands[b]) {
                        panel.preview(index, value);
                    }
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
                        if band.on && rect.contains(band.node(axis)) {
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
        && let Some(b) = hit_node(pos, axis, bands, selection.band)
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
                let range = if band.mode == 0 {
                    let mode = if sense < 0. { 1 } else { 2 };
                    panel.set(base + 5, mode as f64);
                    actions::signed_range(band.range, mode)
                } else {
                    band.range
                };
                let step = if modifiers.shift { 0.25 } else { 1.0 };
                panel.set(base + 7, range + f64::from(sense) * step);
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

fn keyboard_peak(
    ui: &Ui,
    axis: Axis,
    focused: Option<egui::Id>,
    selected: Band,
    hover: Option<Pos2>,
) -> Option<f32> {
    let key = ui.id().with("spectrum-keyboard");
    let Some(id) = focused else {
        ui.data_mut(|data| data.remove::<f32>(key));
        return None;
    };
    ui.memory_mut(|m| {
        m.set_focus_lock_filter(
            id,
            egui::EventFilter {
                horizontal_arrows: true,
                ..Default::default()
            },
        );
    });
    let (moved, step) = ui.input_mut(|input| {
        let moved = input
            .events
            .iter()
            .any(|e| matches!(e, Event::PointerMoved(_)));
        let right = input.consume_key(egui::Modifiers::NONE, egui::Key::ArrowRight);
        let left = input.consume_key(egui::Modifiers::NONE, egui::Key::ArrowLeft);
        (moved, i32::from(right) - i32::from(left))
    });
    if moved {
        ui.data_mut(|data| data.remove::<f32>(key));
    }
    let position = ui.data(|data| data.get_temp::<f32>(key));
    let base = || {
        hover
            .filter(|pos| axis.rect.contains(*pos))
            .map_or(fraction(selected.hz) as f32, |pos| {
                (pos.x - axis.rect.left()) / axis.rect.width()
            })
    };
    let position = if step != 0 {
        let x = position.unwrap_or_else(base);
        let x = (x + step as f32 * GRAB_WINDOW as f32 / (POINTS - 1) as f32).clamp(0.0, 1.0);
        ui.data_mut(|data| data.insert_temp(key, x));
        x
    } else if let Some(position) = position {
        position
    } else if hover.is_none() {
        base()
    } else {
        return None;
    };
    Some(egui::lerp(axis.rect.x_range(), position))
}

fn draw_grid(p: &Painter, axis: Axis, piano: bool) {
    let font = crate::theme::numeric(9.0);
    let rect = axis.rect;
    let grid = role("TrackOff"); // Eq8Views.cs:71,685
    let mark = role("TextAxis");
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
                    role("TextTertiary") // EqProCore.cs:484
                } else {
                    grid
                },
            ),
        );
        if rect.width() >= 110.0 && db != 0.0 {
            p.text(
                egui::pos2(rect.left() + 2.0, axis.y(db)),
                Align2::LEFT_CENTER,
                format!("{db:+.0}"),
                font.clone(),
                mark,
            );
        }
    }
    for hz in [
        50.0, 100.0, 200.0, 500.0, 1_000.0, 2_000.0, 5_000.0, 10_000.0,
    ] {
        p.vline(axis.x(hz), rect.y_range(), Stroke::new(1.0, grid));
    }
    if piano {
        let [white, black] = [role("MiniKeyWhite"), role("MiniKeyBlack")];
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
                if sharp { black } else { white },
            );
        }
    } else if rect.width() >= 110.0 {
        for (hz, label) in [(100.0, "100"), (1_000.0, "1k"), (10_000.0, "10k")] {
            p.text(
                egui::pos2(axis.x(hz), rect.bottom() + 4.0),
                Align2::CENTER_TOP,
                label,
                font.clone(),
                mark,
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

#[derive(Clone, Copy)]
struct Peak {
    bin: usize,
    db: f32,
}

impl Peak {
    fn hz(self) -> f64 {
        frequency(self.bin as f64 / (POINTS - 1) as f64)
    }

    fn band(self, previous: Band) -> Band {
        Band {
            on: true,
            shape: 2,
            hz: self.hz(),
            gain: 0.0,
            q: 3.5,
            slope: 0,
            channel: 0,
            mode: 0,
            ..previous
        }
    }
}

struct Analyzer<'a> {
    grab: Option<&'a [f32; POINTS]>,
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
        let grab = (mode != 2
            && panel.card.value["bypassed"] != true
            && panel.scope.len() >= layout.scope.header + 3 * POINTS
            && panel.scope[layout.scope.analysis_valid] > 0.5)
            .then(|| spectrum(panel.scope, layout, mode))
            .flatten();
        Self {
            grab,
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

    fn tilted(&self, db: f32, t: f64) -> f32 {
        db + self.tilt * (frequency(t) as f32 / 1_000.0).log2()
    }

    fn peak_at(&self, axis: Axis, x: f32) -> Option<Peak> {
        let bins = self.grab?;
        let t = ((x - axis.rect.left()) / axis.rect.width()).clamp(0.0, 1.0);
        let center = ((t * (POINTS - 1) as f32).round() as usize).clamp(2, POINTS - 3);
        let start = center.saturating_sub(GRAB_WINDOW).max(2);
        let end = (center + GRAB_WINDOW).min(POINTS - 3);
        let value = |i| self.tilted(bins[i], i as f64 / (POINTS - 1) as f64);
        let mut best = None;
        let mut min_db = 12.0 - self.floor;
        for bin in start..=end {
            let db = value(bin);
            if db.is_finite() && db > min_db && db >= value(bin - 1) && db >= value(bin + 1) {
                best = Some(Peak { bin, db });
                min_db = db;
            }
        }
        best
    }

    fn draw_grab(&self, p: &Painter, axis: Axis, peak: Peak, piano: bool) {
        let hz = peak.hz();
        let y = (-peak.db / self.floor).clamp(0.04, 0.96);
        let at = egui::pos2(axis.x(hz), egui::lerp(axis.rect.y_range(), y));
        // EqProCore.cs:480-483,758-766
        let card = role("SurfaceCard");
        let edge = role("AccentBright");
        let ink = role("TextStrong");
        p.circle(at, 4.5, role("AccentSubtle"), Stroke::new(1.5, edge));
        let mut caption = hz_text(hz);
        if piano {
            caption += " · ";
            caption += &crate::editor::note_name(piano_note(hz) as u8);
        }
        let text = p.layout_no_wrap(caption, crate::theme::numeric(9.0), ink);
        let size = text.size() + egui::vec2(8.0, 4.0);
        let left = (at.x + 7.0).min(axis.rect.right() - size.x);
        let top = (at.y - size.y / 2.0).clamp(axis.rect.top(), axis.rect.bottom() - size.y);
        let label = Rect::from_min_size(egui::pos2(left.max(axis.rect.left()), top), size);
        p.rect(label, 3.0, card, Stroke::new(1.0, edge), StrokeKind::Inside);
        p.galley(label.min + egui::vec2(4.0, 2.0), text, ink);
    }

    fn draw(&self, p: &Painter, axis: Axis, reference: Option<&[f32; POINTS]>) {
        let area = axis.rect;
        let point = |i: usize, len: usize, db: f32| {
            let t = i as f64 / (len - 1) as f64;
            let tilted = self.tilted(db, t);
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
            let color = role("Rose").gamma_multiply_u8(0x3A);
            let width = area.width() / (key.len() - 1) as f32;
            for (i, (&k, &main)) in key.iter().zip(active).enumerate() {
                let at = point(i, key.len(), k);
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
        // SpectrumFill.cs:18-22, Eq8Views.cs:72-73
        let edge = role("TextSecondary").gamma_multiply_u8(0xB2);
        for (bins, color, filled, dashed) in [
            (
                self.pre,
                if self.post.is_some() {
                    role("TextAxis").gamma_multiply_u8(0x4E)
                } else {
                    edge
                },
                self.post.is_none(),
                false,
            ),
            (self.post, edge, true, false),
            (
                self.peak,
                role("TextAxis").gamma_multiply_u8(0xB0),
                false,
                false,
            ),
            (self.key, role("Rose").gamma_multiply_u8(0xA8), false, false),
            (
                reference.map(|bins| bins.as_slice()),
                role("TextSecondary").gamma_multiply_u8(0x99),
                false,
                true,
            ),
        ] {
            if let Some(bins) = bins {
                let points = bins
                    .iter()
                    .enumerate()
                    .map(|(i, &db)| point(i, bins.len(), db))
                    .collect::<Vec<_>>();
                if filled {
                    fill(
                        p,
                        &points,
                        area.bottom(),
                        role("TextAxis").gamma_multiply_u8(0x36),
                    );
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
    fn new(panel: &Panel<'_>, layout: Layout, bands: &[Band; 8], scale: f64) -> Self {
        let dynamic = layout.is_dynamic();
        let phase = choice(panel, layout.phase);
        let rate = panel.rate;
        let dsp_rate = if phase == 1 { 2.0 * rate } else { rate };
        let solo = choice(panel, layout.solo).checked_sub(1);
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
                role("Accent").gamma_multiply_u8(0x1E),
            );
        }
        if !selection.is_empty() {
            // Eq8Views.cs:74,820-824
            let ink = channel_ink(self.channels[selected], true);
            let wash = match ink {
                Some(ink) => ink.gamma_multiply_u8(0x24),
                None => role("Accent").gamma_multiply_u8(0x1D),
            };
            let color = ink.unwrap_or_else(|| role("TextSecondary"));
            fill(p, &selection, axis.y(0.0), wash);
            p.extend(Shape::dashed_line(
                &selection,
                Stroke::new(1.2, color),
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
                    Stroke::new(1.1, role("TextTertiary")), // DynamicEqCurve.cs:73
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
    ) -> [Option<Rect>; 8] {
        let mut label_colors = [None; 8];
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
            let channel = channel_ink(band.channel, chosen);
            if layout.is_dynamic() && active && band.mode != 0 && band.has_gain() {
                let cap = band.range_handle(axis);
                // DynamicEqCurve.cs:950-959
                let ink = match (band.range >= 0.0, chosen) {
                    (true, true) => role("TextPrimary"),
                    (false, false) => role("TextTertiary"),
                    _ => role("TextSecondary"),
                };
                p.line_segment([at, cap], Stroke::new(if chosen { 1.8 } else { 1.2 }, ink));
                p.hline(cap.x - 4.0..=cap.x + 4.0, cap.y, Stroke::new(1.5, ink));
                if let Some(delta) = self.delta[b] {
                    p.circle(
                        axis.point(band.hz, band.gain + delta),
                        1.75,
                        role("BgSunken"),
                        Stroke::new(1.5, ink),
                    );
                }
            }
            let hot = p
                .ctx()
                .pointer_hover_pos()
                .is_some_and(|h| h.distance_sq(at) <= 9.5_f32.powi(2));
            p.circle(
                at,
                if chosen || hot { 6.5 } else { 5.0 },
                if !active {
                    role("BorderStrong")
                } else if chosen {
                    role("Accent")
                } else {
                    channel.unwrap_or_else(|| role("VizInk"))
                },
                Stroke::new(
                    if chosen { 2.0 } else { 1.0 },
                    match channel {
                        Some(ring) if active => ring,
                        _ if chosen && !active => role("Accent"),
                        _ => role("BgSunken"),
                    },
                ),
            );
            if labels && (active || chosen || hot) {
                label_colors[b] = Some(if active {
                    role("TextPrimary")
                } else {
                    role("TextDisabled")
                });
            }
        }
        // Keep labels in a stable order when selection changes the draw order of the nodes.
        let mut hits = [None; 8];
        for (b, color) in label_colors.into_iter().enumerate() {
            if let Some(color) = color {
                let at = bands[b].node(axis);
                let text = names
                    .and_then(|names| names.get(b))
                    .filter(|name| !name.is_empty())
                    .map_or_else(|| (b + 1).to_string(), |name| format!("{} {name}", b + 1));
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
                let size = galley.size();
                let below = at.y < axis.rect.top() + 0.34 * axis.rect.height();
                let candidate = |step: usize| {
                    let offset = 10. + (step / 2) as f32 * (size.y + 2.);
                    let y = if step.is_multiple_of(2) == below {
                        at.y + offset
                    } else {
                        at.y - offset - size.y
                    };
                    Rect::from_min_size(egui::pos2(x, y), size)
                };
                let Some(bounds) = (0..18).map(candidate).find(|rect| {
                    axis.rect.contains_rect(*rect)
                        && hits
                            .iter()
                            .flatten()
                            .all(|other: &Rect| !other.intersects(rect.expand(1.)))
                        && bands
                            .iter()
                            .all(|b| !rect.expand(8.).contains(b.node(axis)))
                }) else {
                    continue;
                };
                hits[b] = Some(bounds);
                p.galley(bounds.min, galley, color);
            }
        }
        if names.is_some() { hits } else { [None; 8] }
    }
}
