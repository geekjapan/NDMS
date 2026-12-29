// SPDX-License-Identifier: AGPL-3.0-only
// Copyright (c) 2026 Nota DAW Team and contributors. See AUTHORS and LICENSES/.
// The Twin card's own graphs, from TwinViews.cs at ea4778c2.

use eframe::egui::{
    self, Align2, Color32, FontId, Rect, Sense, Shape, Stroke, StrokeKind, Ui, pos2,
};

use super::{Controls, Gesture, Live};
use crate::devices_editor::fields::Unit;
use crate::theme;

/// The width of a graph that shares its row with the fields.
const WIDTH: f32 = 220.;
const HEIGHT: f32 = 40.;

/// A graph window, wide as the card allows.
fn window(ui: &mut Ui, height: f32, sense: Sense, name: &str) -> (Rect, egui::Response) {
    let width = ui.available_width().clamp(1., WIDTH);
    let (rect, response) = ui.allocate_exact_size(egui::vec2(width, height), sense);
    ui.painter().rect(
        rect,
        3.,
        theme::color(theme::WELL),
        Stroke::new(1., theme::color(theme::LINE)),
        StrokeKind::Inside,
    );
    let enabled = ui.is_enabled();
    response.widget_info(|| egui::WidgetInfo::labeled(egui::WidgetType::Other, enabled, name));
    (rect, response)
}

fn axis(ui: &Ui, rect: Rect, corner: Align2, text: &str) {
    ui.painter().text(
        corner.pos_in_rect(&rect.shrink2(egui::vec2(4., 2.))),
        corner,
        text,
        FontId::monospace(9.),
        theme::color(theme::MUTED),
    );
}

fn ink(on: bool) -> Color32 {
    theme::color(if on { theme::INK } else { theme::LINE })
}

fn curve(ui: &Ui, rect: Rect, points: usize, stroke: Stroke, y: impl Fn(f32) -> f32) {
    let area = rect.shrink(3.);
    let line = (0..points).map(|i| {
        let x = i as f32 / (points - 1) as f32;
        pos2(area.left() + x * area.width(), y(x))
    });
    let painter = ui.painter_at(rect);
    painter.add(Shape::line(line.collect(), stroke));
}

/// One sample of an oscillator's cycle: triangle to saw to square, with Metal folding the
/// triangle's share.
fn sample(phase: f64, wave: f64, width: f64, metal: f64) -> f64 {
    let triangle = (1. - 2. * wave).max(0.);
    let saw = 1. - (2. * wave - 1.).abs();
    let pulse = 0.6 * (2. * wave - 1.).max(0.);
    let duty = 0.05 + 0.9 * width;
    let mut y = triangle
        * if phase < 0.5 {
            4. * phase - 1.
        } else {
            3. - 4. * phase
        }
        + saw * (2. * phase - 1.)
        + pulse * (if phase < duty { 1. } else { -1. } - (2. * duty - 1.));
    let fold = metal * triangle;
    if fold > 0. {
        y += fold * ((std::f64::consts::FRAC_PI_2 * (1. + 3. * fold) * y).sin() - y);
    }
    y
}

/// One cycle of an oscillator. A sideways drag sets its wave.
pub(super) fn wave(ui: &mut Ui, controls: &mut Controls<'_>, side: &str, oscillator: usize) {
    let prefix = format!("{side}o{oscillator}");
    let (index, stored) = controls.parameter(&format!("{prefix}wave"));
    let name = format!("Oscillator {oscillator} wave");
    let (rect, response) = window(ui, HEIGHT, Sense::click_and_drag(), &name);
    let response = response.on_hover_text("Drag sideways to change the wave");
    let stamp = controls.chain.session.stamp();
    let key = response.id.with("wave");
    let mut drag = Gesture::<f64>::take(ui, key, stamp);
    let (pressed, released, pointer) = ui.input(|input| {
        (
            input.pointer.primary_pressed(),
            input.pointer.primary_released(),
            input.pointer.interact_pos(),
        )
    });
    if (drag.is_some()
        || pressed
            && (response.is_pointer_button_down_on()
                || response.clicked_by(egui::PointerButton::Primary)))
        && let Some(at) = pointer
    {
        drag = Some(f64::from(
            ((at.x - rect.left()) / rect.width()).clamp(0., 1.),
        ));
    }
    if let Some(value) = drag {
        super::super::parameters::record_touch(
            ui,
            controls.card,
            controls.chain,
            index,
            Some((value, released)),
        );
        if !released {
            Gesture::store(ui, key, stamp, value);
        } else if value != stored {
            controls.set(index, value);
        }
    }
    super::super::parameters::instrument_control(
        ui,
        &response,
        controls.card,
        controls.chain,
        index,
    );
    let [width, metal] = ["pw", "metal"].map(|id| controls.parameter(&format!("{prefix}{id}")).1);
    let shape = drag.unwrap_or(stored);
    let stroke = if drag.is_some() {
        Stroke::new(1.4, theme::color(theme::AMBER))
    } else {
        Stroke::new(1.2, ink(true))
    };
    curve(ui, rect, 200, stroke, |x| {
        let y = sample(f64::from(x), shape, width, metal) as f32;
        rect.center().y - y * (rect.height() / 2. - 3.) / 1.2
    });
}

/// The noise colour as a tilt from 20 Hz to 20 kHz.
pub(super) fn noise(ui: &mut Ui, controls: &Controls<'_>, side: &str) {
    let color = controls.parameter(&format!("{side}noisecolor")).1 as f32;
    let (rect, _) = window(ui, HEIGHT, Sense::hover(), "Noise spectrum");
    curve(ui, rect, 2, Stroke::new(1.2, ink(true)), |x| {
        rect.top() + 6. + x * color * (rect.height() - 14.)
    });
    axis(ui, rect, Align2::LEFT_BOTTOM, "20");
    axis(ui, rect, Align2::RIGHT_BOTTOM, "20k");
}

/// How the two filters are wired: one after the other, or side by side from half way on.
pub(super) fn route(ui: &mut Ui, controls: &Controls<'_>, side: &str) {
    let route = controls.parameter(&format!("{side}route")).1;
    let name = match route {
        r if r <= 0.01 => "series".into(),
        r if r >= 0.99 => "parallel".into(),
        r => format!("{:.0}% parallel", r * 100.),
    };
    let (rect, _) = window(ui, 62., Sense::hover(), &format!("Filter routing, {name}"));
    axis(ui, rect, Align2::LEFT_TOP, &name);
    let painter = ui.painter_at(rect);
    let pen = Stroke::new(1., ink(true));
    let size = egui::vec2(44., 14.);
    let (middle, center) = (rect.center().y + 5., rect.center().x);
    let block = |x: f32, y: f32, name: &str| {
        let block = Rect::from_min_size(pos2(x, y - size.y / 2.), size);
        painter.rect_stroke(block, 2., pen, StrokeKind::Inside);
        painter.text(
            block.center(),
            Align2::CENTER_CENTER,
            name,
            FontId::monospace(9.),
            theme::color(theme::MUTED),
        );
    };
    if route >= 0.5 {
        let (left, right) = (rect.left() + 10., rect.right() - 10.);
        painter.hline(rect.left() + 4.0..=left, middle, pen);
        painter.hline(right..=rect.right() - 4., middle, pen);
        for x in [left, right] {
            painter.vline(x, middle - 10.0..=middle + 10., pen);
        }
        for (y, name) in [(middle - 10., "multi"), (middle + 10., "ladder")] {
            painter.hline(left..=center - size.x / 2., y, pen);
            painter.hline(center + size.x / 2.0..=right, y, pen);
            block(center - size.x / 2., y, name);
        }
    } else {
        let (first, second) = (center - size.x - 4., center + 4.);
        painter.hline(rect.left() + 4.0..=first, middle, pen);
        painter.hline(first + size.x..=second, middle, pen);
        painter.hline(second + size.x..=rect.right() - 4., middle, pen);
        block(first, middle, "multi");
        block(second, middle, "ladder");
    }
}

/// One cycle of an LFO, with where the newest voice is in it.
pub(super) fn lfo(
    ui: &mut Ui,
    controls: &Controls<'_>,
    live: Live<'_>,
    (part, side, lfo): (usize, usize, usize),
) {
    let mut cycle = [0.; 240];
    let playing = live
        .reader
        .and_then(|(track, reader)| reader.lfo_playback(track, part, lfo));
    let preview = ndms_instruments::instrument_lfo_preview(
        controls.chain.session.document(),
        controls.card.value,
        None,
        [part, side, lfo],
        playing,
        &mut cycle,
    );
    let phase = preview.as_ref().map_or(-1., |(_, now)| now.phase);
    let name = if phase >= 0. {
        format!("LFO {}, at {:.0}%", lfo + 1, phase * 100.)
    } else {
        format!("LFO {}", lfo + 1)
    };
    let (rect, _) = window(ui, 96., Sense::hover(), &name);
    let painter = ui.painter_at(rect);
    painter.hline(
        rect.x_range(),
        rect.center().y,
        Stroke::new(1., theme::color(theme::GRID)),
    );
    let Ok((count @ 2.., _)) = preview else {
        return;
    };
    curve(
        ui,
        rect,
        count,
        Stroke::new(1.5, theme::color(theme::AMBER)),
        |x| {
            let sample = cycle[((x * (count - 1) as f32).round() as usize).min(count - 1)];
            rect.center().y - sample * (rect.height() / 2. - 4.)
        },
    );
    if phase >= 0. {
        let area = rect.shrink(3.);
        painter.vline(
            area.left() + phase * area.width(),
            area.y_range(),
            Stroke::new(1., theme::color(theme::INK)),
        );
        ui.ctx()
            .request_repaint_after(std::time::Duration::from_millis(32));
    }
}

/// The sweep of the mod effect; the ensemble has three.
pub(super) fn sweep(ui: &mut Ui, controls: &Controls<'_>, side: &str, address: [usize; 2]) {
    let on = controls.parameter(&format!("{side}modfxon")).1 >= 0.5;
    let (rect, _) = window(ui, HEIGHT, Sense::hover(), "Mod effect sweep");
    axis(ui, rect, Align2::RIGHT_TOP, "sweep");
    let mut frames = [[0.; 3]; 145];
    let voices = ndms_instruments::instrument_mod_fx_preview(
        controls.chain.session.document(),
        controls.card.value,
        None,
        address[0],
        address[1],
        &mut frames,
    );
    for voice in (0..voices.unwrap_or_default()).rev() {
        let stroke = Stroke::new(if voice == 0 { 1.2 } else { 0.8 }, ink(on));
        curve(ui, rect, frames.len(), stroke, |x| {
            let at = (x * (frames.len() - 1) as f32).round() as usize;
            rect.center().y - frames[at][voice] * (rect.height() / 2. - 4.)
        });
    }
}

/// The delay's taps over two seconds: height and x of each, and whether it is on the left.
/// A synced time reads at 120 BPM.
fn taps(controls: &Controls<'_>, side: &str) -> Vec<(f64, f64, bool)> {
    const BEATS: [f64; 8] = [0.25, 1. / 3., 0.5, 0.75, 2. / 3., 1., 1.5, 2.];
    let value = |id: &str| controls.parameter(&format!("{side}{id}")).1;
    let seconds = if value("dlysync") >= 0.5 {
        BEATS[(value("dlydiv") * 7.).round() as usize] * 0.5
    } else {
        (value("dlytime") * 2.).max(0.001)
    };
    let step = (seconds / 2.).max(0.025);
    let bounce = value("dlypingpong") >= 0.5;
    let feedback = value("dlyfb").max(0.05);
    let mut taps = Vec::new();
    let mut level = 0.8;
    for tap in 1.. {
        let at = f64::from(tap) * step;
        if at >= 1. || level <= 0.03 {
            break;
        }
        taps.push((at, level, !bounce || tap % 2 == 1));
        level *= feedback;
    }
    taps
}

pub(super) fn delay(ui: &mut Ui, controls: &Controls<'_>, side: &str) {
    let on = controls.parameter(&format!("{side}dlyon")).1 >= 0.5;
    let taps = taps(controls, side);
    let name = format!("Delay taps, {}", taps.len());
    let (rect, _) = window(ui, HEIGHT, Sense::hover(), &name);
    let painter = ui.painter_at(rect);
    let (middle, tall) = (rect.center().y, rect.height() / 2. - 4.);
    let area = rect.shrink(4.);
    painter.hline(
        rect.x_range(),
        middle,
        Stroke::new(1., theme::color(theme::GRID)),
    );
    let bar = |x: f32, height: f32, left: bool, color| {
        let end = if left {
            middle - height
        } else {
            middle + height
        };
        painter.line_segment([pos2(x, middle), pos2(x, end)], Stroke::new(2., color));
    };
    bar(area.left(), tall, true, theme::color(theme::MUTED));
    for (at, level, left) in taps {
        let x = area.left() + at as f32 * area.width();
        bar(x, (level as f32 * tall).max(1.), left, ink(on));
    }
    axis(ui, rect, Align2::RIGHT_TOP, "L");
    axis(ui, rect, Align2::RIGHT_BOTTOM, "R");
}

/// The reverb's tail over four seconds.
pub(super) fn tail(ui: &mut Ui, controls: &Controls<'_>, side: &str) {
    let value = |id: &str| controls.parameter(&format!("{side}{id}")).1 as f32;
    let (rect, _) = window(ui, HEIGHT, Sense::hover(), "Reverb tail");
    let (size, damping) = (0.3 + 3. * value("revsize"), value("revdamp"));
    let stroke = Stroke::new(1.2, ink(value("revon") >= 0.5));
    curve(ui, rect, 120, stroke, |x| {
        let level = (-4. * x * (1. + 1.5 * damping) / size).exp();
        rect.top() + 4. + (1. - level) * (rect.height() - 8.)
    });
    axis(ui, rect, Align2::RIGHT_TOP, "tail");
}

/// Where the part sounds between A and B, and each of its voices, from the running synth.
pub(super) struct Morph {
    pub part: Option<f32>,
    pub voices: Vec<f32>,
}

impl Morph {
    pub(super) fn read(controls: &Controls<'_>, scope: &[f32], upper: bool) -> Self {
        let morph = |slot: usize| {
            let value = scope.get(slot).copied()?;
            (value.is_finite() && value >= 0.).then(|| value.min(1.))
        };
        let all = 4 + (controls.parameter("voices").1 * 8.).round() as usize;
        let lower = if controls.parameter("mode").1 < 0.25 {
            all
        } else {
            Unit::lower_voices(controls.parameter("share").1, all)
        };
        let voices = if upper { lower..all } else { 0..lower };
        Self {
            part: morph(6 + usize::from(upper)),
            voices: voices.filter_map(|voice| morph(8 + voice)).collect(),
        }
    }

    pub(super) fn show(&self, ui: &mut Ui, edits_b: bool) {
        let end = |ui: &mut Ui, name: &str, edited: bool| {
            let color = if edited { theme::AMBER } else { theme::MUTED };
            ui.label(egui::RichText::new(name).small().color(theme::color(color)));
        };
        end(ui, "A", !edits_b);
        let (rect, response) = ui.allocate_exact_size(egui::vec2(92., 12.), Sense::hover());
        let x = |value: f32| rect.left() + 3. + value * (rect.width() - 6.);
        let y = rect.center().y;
        let groove = Stroke::new(3., theme::color(theme::WELL));
        ui.painter().hline(x(0.)..=x(1.), y, groove);
        for &voice in &self.voices {
            let color = theme::color(theme::INK);
            ui.painter().circle_filled(pos2(x(voice), y), 2., color);
        }
        let name = match self.part {
            Some(part) => {
                let mark = Stroke::new(2., theme::color(theme::AMBER));
                ui.painter().vline(x(part), rect.y_range(), mark);
                format!(
                    "Morph as it sounds, {:.0}%, voices {}",
                    part * 100.,
                    self.voices.len()
                )
            }
            None => "Morph as it sounds, not playing".into(),
        };
        response.widget_info(|| egui::WidgetInfo::labeled(egui::WidgetType::Other, true, &name));
        response.on_hover_text(name);
        end(ui, "B", edits_b);
        if self.part.is_some() {
            ui.ctx()
                .request_repaint_after(std::time::Duration::from_millis(32));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::sample;

    // TwinWaveView.Sample (TwinViews.cs:202-212), worked by hand.
    #[test]
    fn one_cycle_follows_wave_width_and_metal() {
        for (phase, wave, width, metal, expected) in [
            (0., 0., 0.5, 0., -1.),
            (0.25, 0., 0.5, 0., 0.),
            (0.5, 0., 0.5, 0., 1.),
            (0.25, 0.5, 0.5, 0., -0.5),
            (0.25, 1., 0.5, 0., 0.6),
            (0.75, 1., 0.5, 0., -0.6),
            (0.5, 1., 0., 0., -0.6 * 0.1),
            (0.25, 0.25, 0.5, 0., -0.25),
            // sin(π/2 · 4 · 1) = 0: a full fold sends the peak to the middle.
            (0.5, 0., 0.5, 1., 0.),
        ] {
            let got = sample(phase, wave, width, metal);
            assert!(
                (got - expected).abs() < 1e-9,
                "{phase} {wave} {width} {metal}: {got}"
            );
        }
    }
}
