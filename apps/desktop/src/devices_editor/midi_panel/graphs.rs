// SPDX-License-Identifier: AGPL-3.0-only
// Note maps and telemetry graphs follow Nota ea4778c2.
// Copyright (c) 2026 Nota DAW Team and contributors.

use eframe::egui::{
    self, Align2, Color32, Painter, Pos2, Rect, Sense, Stroke, StrokeKind, Ui, pos2, vec2,
};

use super::{Panel, note, pitch};
use crate::theme;

pub(super) fn plot(ui: &mut Ui, height: f32, sense: Sense) -> (egui::Response, Painter) {
    let (response, painter) =
        ui.allocate_painter(vec2(ui.available_width().max(1.0), height), sense);
    painter.rect_filled(response.rect, 3.0, ui.visuals().extreme_bg_color);
    let painter = painter.with_clip_rect(response.rect);
    (response, painter)
}

fn mark(r: Rect, x: f32, y: f32) -> Pos2 {
    pos2(r.left() + x * r.width(), r.bottom() - y * r.height())
}

fn grid(p: &Painter, r: Rect, columns: usize, rows: usize, color: Color32) {
    let stroke = Stroke::new(1.0, color);
    for i in 1..columns {
        let x = i as f32 / columns as f32;
        p.line_segment([mark(r, x, 0.0), mark(r, x, 1.0)], stroke);
    }
    for i in 1..rows {
        let y = i as f32 / rows as f32;
        p.line_segment([mark(r, 0.0, y), mark(r, 1.0, y)], stroke);
    }
}

pub(super) fn fold_pitch(pitch: i32, root: i32, mask: u16, fold: i32) -> i32 {
    let has = |shift: i32| mask & (1 << (pitch + shift - root).rem_euclid(12)) != 0;
    for d in 0..12 {
        if fold != 1 && has(d) {
            return pitch + d;
        }
        if fold != 2 && has(-d) {
            return pitch - d;
        }
    }
    pitch
}

#[derive(Clone)]
struct ScaleGlow {
    hits: [f32; 24],
    primed: bool,
    last_time: f64,
    in_level: [f32; 12],
    out_level: [f32; 12],
}

pub(super) fn scale_flash(ui: &Ui, scope: &[f32], bypassed: bool) -> ([f32; 12], [f32; 12]) {
    // ScaleNoteMap.cs at ea4778c2: lit while held, fades at 4.5 / s (≈ ¼ s) after release.
    const FADE_PER_SECOND: f32 = 4.5;
    let id = ui.id().with("scale-flash");
    let now = ui.input(|input| input.time);
    let (in_level, out_level, active) = ui.data_mut(|data| {
        let glow = data.get_temp_mut_or_insert_with(id, || ScaleGlow {
            hits: [0.0; 24],
            primed: false,
            last_time: now,
            in_level: [0.0; 12],
            out_level: [0.0; 12],
        });
        let dt = (now - glow.last_time).clamp(0.0, 0.25) as f32;
        glow.last_time = now;
        let (mut held_in, mut held_out, mut hit_in, mut hit_out) = (0_u16, 0_u16, 0_u16, 0_u16);
        if let Some(hits) = scope.get(8..32) {
            for (pc, &count) in hits[..12].iter().enumerate() {
                if glow.primed && glow.hits[pc] != count {
                    hit_in |= 1 << pc;
                }
                glow.hits[pc] = count;
            }
            for (pc, &count) in hits[12..24].iter().enumerate() {
                if glow.primed && glow.hits[12 + pc] != count {
                    hit_out |= 1 << pc;
                }
                glow.hits[12 + pc] = count;
            }
            glow.primed = true;
            held_in = scope[4] as u16;
            held_out = scope[5] as u16;
        }
        if bypassed {
            held_in = 0;
            held_out = 0;
            hit_in = 0;
            hit_out = 0;
        }
        let mut any = false;
        for pc in 0..12 {
            let in_lit = ((held_in | hit_in) >> pc) & 1 != 0;
            let out_lit = ((held_out | hit_out) >> pc) & 1 != 0;
            glow.in_level[pc] = if in_lit {
                1.0
            } else {
                (glow.in_level[pc] - dt * FADE_PER_SECOND).max(0.0)
            };
            glow.out_level[pc] = if out_lit {
                1.0
            } else {
                (glow.out_level[pc] - dt * FADE_PER_SECOND).max(0.0)
            };
            any |= glow.in_level[pc] > 0.01 || glow.out_level[pc] > 0.01;
        }
        (glow.in_level, glow.out_level, any)
    });
    if active {
        ui.ctx()
            .request_repaint_after(std::time::Duration::from_millis(16));
    }
    (in_level, out_level)
}

const VELOCITY_SAMPLES: usize = 41;

#[derive(Clone)]
struct VelocityAnim {
    curve: [f32; VELOCITY_SAMPLES],
    top: [f32; VELOCITY_SAMPLES],
    bot: [f32; VELOCITY_SAMPLES],
    lo: f32,
    hi: f32,
    primed: bool,
    last_count: Option<u64>,
    pop_at: Option<f64>,
}

fn ease_out_back(t: f32) -> f32 {
    const C1: f32 = 1.70158;
    const C3: f32 = C1 + 1.0;
    1.0 + C3 * (t - 1.0).powi(3) + C1 * (t - 1.0).powi(2)
}

fn dashed_line(p: &Painter, a: Pos2, b: Pos2, stroke: Stroke, dash: f32, gap: f32) {
    let delta = b - a;
    let total = delta.length();
    if total <= 0.5 {
        return;
    }
    let dir = delta / total;
    let step = dash + gap;
    let mut d = 0.0;
    while d < total {
        let end = (d + dash).min(total);
        p.line_segment([a + dir * d, a + dir * end], stroke);
        d += step;
    }
}

fn velocity_transfer(panel: &Panel<'_>, input: f32) -> (f32, f32, f32, f32, f32) {
    let a = panel.p(2).clamp(1.0 / 127.0, 1.0);
    let b = panel.p(5).clamp(1.0 / 127.0, 1.0);
    let (lo, hi) = (a.min(b), a.max(b));
    let exp = 1.0 / panel.p(0).clamp(0.05, 4.0);
    let shaped = match panel.i(4) {
        2 => panel.p(1).clamp(1.0 / 127.0, 1.0),
        1 => {
            let centered = 2.0 * input - 1.0;
            0.5 + centered.signum() * centered.abs().powf(exp) * 0.5
        }
        _ => input.powf(exp),
    };
    let value = lo + shaped.clamp(0.0, 1.0) * (hi - lo);
    let deviation = if panel.on(7) {
        panel.p(3) * 64.0 / 127.0
    } else {
        0.0
    };
    let lower = if panel.i(6) != 1 { deviation } else { 0.0 };
    let upper = if panel.i(6) != 2 { deviation } else { 0.0 };
    (
        value,
        (value - lower).clamp(lo, hi),
        (value + upper).clamp(lo, hi),
        lo,
        hi,
    )
}

pub(super) fn velocity(ui: &mut Ui, panel: &Panel<'_>) {
    const POP_MS: f32 = 220.0;
    const RING_MS: f32 = 650.0;
    let line = ui.visuals().widgets.noninteractive.bg_stroke.color;
    let muted = ui.visuals().widgets.noninteractive.fg_stroke.color;
    let accent = panel.accent(ui);
    let bypassed = panel.card.value["bypassed"] == true;
    let total_count = panel.scope.get(24).copied().unwrap_or_default().max(0.0) as u64;
    let count = (total_count as usize).min(12);
    let samples: Vec<_> = if count > 0 && panel.scope.len() >= 25 {
        panel.scope[(12 - count) * 2..24]
            .chunks_exact(2)
            .map(|xy| (xy[0], xy[1]))
            .collect()
    } else {
        Vec::new()
    };
    let mut t_curve = [0.0; VELOCITY_SAMPLES];
    let mut t_top = [0.0; VELOCITY_SAMPLES];
    let mut t_bot = [0.0; VELOCITY_SAMPLES];
    let mut t_lo = 1.0 / 127.0;
    let mut t_hi = 1.0;
    for i in 0..VELOCITY_SAMPLES {
        let x = i as f32 / (VELOCITY_SAMPLES - 1) as f32;
        let (v, b, t, lo, hi) = velocity_transfer(panel, x);
        t_curve[i] = v;
        t_bot[i] = b;
        t_top[i] = t;
        t_lo = lo;
        t_hi = hi;
    }

    let now = ui.input(|input| input.time);
    let anim_id = ui.id().with("velocity-transfer-anim");
    let (anim, animating) = ui.data_mut(|data| {
        let anim = data.get_temp_mut_or_insert_with(anim_id, || VelocityAnim {
            curve: t_curve,
            top: t_top,
            bot: t_bot,
            lo: t_lo,
            hi: t_hi,
            primed: false,
            last_count: None,
            pop_at: None,
        });
        let mut moving = false;
        if !anim.primed {
            anim.curve = t_curve;
            anim.top = t_top;
            anim.bot = t_bot;
            anim.lo = t_lo;
            anim.hi = t_hi;
            anim.primed = true;
        } else {
            // VelocityTransferViz.cs at ea4778c2: glide 40% toward target per tick.
            const K: f32 = 0.4;
            for i in 0..VELOCITY_SAMPLES {
                for (shown, target) in [
                    (&mut anim.curve[i], t_curve[i]),
                    (&mut anim.top[i], t_top[i]),
                    (&mut anim.bot[i], t_bot[i]),
                ] {
                    let delta = target - *shown;
                    if delta.abs() > 1e-3 {
                        *shown += delta * K;
                        moving = true;
                    } else {
                        *shown = target;
                    }
                }
            }
            for (shown, target) in [(&mut anim.lo, t_lo), (&mut anim.hi, t_hi)] {
                let delta = target - *shown;
                if delta.abs() > 1e-3 {
                    *shown += delta * K;
                    moving = true;
                } else {
                    *shown = target;
                }
            }
        }
        if anim.last_count.is_some_and(|prev| total_count > prev) {
            anim.pop_at = Some(now);
        }
        anim.last_count = Some(total_count);
        if anim
            .pop_at
            .is_some_and(|at| ((now - at) * 1000.0) as f32 > RING_MS)
        {
            anim.pop_at = None;
        }
        moving |= anim.pop_at.is_some();
        (anim.clone(), moving)
    });
    if animating {
        ui.ctx()
            .request_repaint_after(std::time::Duration::from_millis(16));
    }

    ui.label(crate::settings::loc("Transfer · input → output velocity"));
    let (well, painter) = plot(ui, if panel.mini { 78.0 } else { 128.0 }, Sense::hover());
    let r = well.rect.shrink(4.0);
    grid(&painter, r, 4, 4, line);
    if !panel.mini {
        dashed_line(
            &painter,
            mark(r, 0.0, 0.0),
            mark(r, 1.0, 1.0),
            Stroke::new(1.0, line),
            3.0,
            3.0,
        );
    }
    let limit_stroke = Stroke::new(1.0, muted.gamma_multiply(0.8));
    dashed_line(
        &painter,
        mark(r, 0.0, anim.lo),
        mark(r, 1.0, anim.lo),
        limit_stroke,
        3.0,
        3.0,
    );
    dashed_line(
        &painter,
        mark(r, 0.0, anim.hi),
        mark(r, 1.0, anim.hi),
        limit_stroke,
        3.0,
        3.0,
    );

    let curve_color = if bypassed { muted } else { accent };
    let mut curve = Vec::with_capacity(VELOCITY_SAMPLES);
    for i in 0..VELOCITY_SAMPLES {
        let x = i as f32 / (VELOCITY_SAMPLES - 1) as f32;
        curve.push(mark(r, x, anim.curve[i]));
        if anim.top[i] - anim.bot[i] > 0.002 {
            painter.line_segment(
                [mark(r, x, anim.bot[i]), mark(r, x, anim.top[i])],
                Stroke::new(2.0, curve_color.gamma_multiply(0.25)),
            );
        }
    }
    painter.add(egui::Shape::line(curve, Stroke::new(1.5, curve_color)));

    let n = samples.len();
    let pop_ms = anim.pop_at.map(|at| ((now - at).max(0.0) * 1000.0) as f32);
    for (i, &(x, y)) in samples.iter().enumerate() {
        let center = mark(r, x, y);
        let latest = i + 1 == n;
        if !latest {
            let alpha = 0.25 + 0.5 * (i + 12 - n) as f32 / 12.0;
            let dot_color = if bypassed {
                muted.gamma_multiply(alpha)
            } else {
                accent.gamma_multiply(alpha)
            };
            let radius = if panel.mini { 2.0 } else { 2.5 };
            painter.circle_filled(center, radius, dot_color);
            continue;
        }
        let r0 = if panel.mini { 3.5 } else { 4.5 };
        let grow = pop_ms.map_or(1.0, |ms| ease_out_back((ms / POP_MS).clamp(0.0, 1.0)));
        if let Some(ms) = pop_ms
            && !bypassed
        {
            let u = (ms / RING_MS).clamp(0.0, 1.0);
            let ring_r = r0 + 2.0 + u * if panel.mini { 8.0 } else { 12.0 };
            painter.circle_stroke(
                center,
                ring_r,
                Stroke::new(1.5, accent.gamma_multiply((1.0 - u) * 0.6)),
            );
        }
        if !panel.mini && !bypassed {
            painter.circle_filled(center, (r0 + 3.0) * grow, accent.gamma_multiply(0.25));
        }
        painter.circle_filled(center, r0 * grow, curve_color);
    }

    let caption = samples.last().map_or_else(
        || "Last 12 notes · waiting for MIDI".into(),
        |&(x, y)| format!("Last 12 notes · {:.0} → {:.0}", x * 127.0, y * 127.0),
    );
    ui.label(caption);
    let (well, painter) = plot(ui, if panel.mini { 32.0 } else { 58.0 }, Sense::hover());
    let r = well.rect.shrink(3.0);
    for (i, &(x, y)) in samples.iter().enumerate() {
        let column = (12 - count + i) as f32 / 12.0;
        let bar = |value, side| {
            Rect::from_two_pos(
                mark(r, column + side, 0.0),
                mark(r, column + side + 0.03, value),
            )
        };
        painter.rect_stroke(
            bar(x, 0.003),
            0.0,
            Stroke::new(1.0, line),
            StrokeKind::Inside,
        );
        let fill = if bypassed {
            muted
        } else if i + 1 == count {
            accent
        } else {
            accent.gamma_multiply(0.55)
        };
        painter.rect_filled(bar(y, 0.042), 0.0, fill);
    }
}

pub(super) fn format_ms(ms: f32) -> String {
    if ms >= 1000.0 {
        format!("{:.2}\u{2009}s", ms / 1000.0)
    } else {
        format!("{:.0}\u{2009}ms", ms.round())
    }
}

fn format_ruler_ms(ms: f32) -> String {
    if ms >= 1000.0 {
        let secs = ms / 1000.0;
        let text = format!("{secs:.2}");
        let trimmed = text.trim_end_matches('0');
        let trimmed = if trimmed.ends_with('.') {
            format!("{trimmed}0")
        } else {
            trimmed.to_owned()
        };
        format!("{trimmed}\u{2009}s")
    } else {
        format!("{:.0}\u{2009}ms", ms.round())
    }
}

pub(super) fn length(ui: &mut Ui, panel: &Panel<'_>, bpm: f32) {
    // LengthGateViz.cs:42 at Nota ea4778c2.
    const NOTES: [(f32, f32, f32, f32); 5] = [
        (0.0, 0.76, 48.0, 112.0),
        (1.0, 0.32, 55.0, 64.0),
        (1.5, 1.04, 60.0, 96.0),
        (2.5, 0.40, 67.0, 44.0),
        (3.0, 0.72, 72.0, 124.0),
    ];
    const BAR: f32 = 4.0;
    const WINDOW: f32 = 5.0;
    const MIN_LENGTH: f32 = 1.0 / 256.0;
    let accent = panel.accent(ui);
    let line = ui.visuals().widgets.noninteractive.bg_stroke.color;
    let idle = ui.visuals().widgets.noninteractive.fg_stroke.color;
    let text_ink = ui.visuals().text_color();
    let weak_ink = ui.visuals().weak_text_color();
    let bypassed = panel.card.value["bypassed"].as_bool().unwrap_or(false);
    ui.label(crate::settings::loc("Gate · input / output"));
    let (well, painter) = plot(ui, if panel.mini { 70.0 } else { 115.0 }, Sense::hover());
    let full = well
        .rect
        .shrink2(vec2(4.0_f32.min(well.rect.width() * 0.25), 4.0));
    let label_w = if panel.mini { 0.0 } else { 44.0 };
    let ruler_h = if panel.mini { 0.0 } else { 16.0 };
    let r = Rect::from_min_max(
        pos2((full.left() + label_w).min(full.right() - 10.0), full.top()),
        pos2(
            full.right(),
            (full.bottom() - ruler_h).max(full.top() + 10.0),
        ),
    );
    let x = |beat: f32| (beat / WINDOW).clamp(0.0, 1.0);
    painter.rect_filled(
        Rect::from_two_pos(mark(r, x(BAR), 0.0), r.right_top()),
        0.0,
        line.gamma_multiply(0.35),
    );
    grid(&painter, r, WINDOW as usize, 0, line);

    let playing_beat =
        ui.data(|data| data.get_temp::<f64>(egui::Id::new(crate::workspace_ui::PLAYING_BEAT_ID)));
    let clock_id = ui.id().with("gate-preview-clock");
    let beat = if bypassed {
        ui.data(|data| data.get_temp::<f64>(clock_id))
            .unwrap_or(0.0)
    } else {
        let beat = playing_beat.unwrap_or_else(|| ui.input(|i| i.time) * f64::from(bpm) / 60.0);
        ui.data_mut(|data| data.insert_temp(clock_id, beat));
        ui.ctx()
            .request_repaint_after(std::time::Duration::from_millis(40));
        beat
    };
    let bar_index = (beat / f64::from(BAR)).floor();
    let phase = beat.rem_euclid(f64::from(BAR)) as f32;
    let trigger_off = panel.on(5);
    let legato = panel.on(9);
    let clip = panel.on(10);
    let starts = NOTES.map(|(start, held, _, _)| if trigger_off { start + held } else { start });
    let jitter = panel.p(8).clamp(0.0, 1.0);
    let ms_per_beat = 60_000.0 / bpm;
    let row_h = r.height() / NOTES.len() as f32;
    for (i, &(start, held, pitch_midi, velocity)) in NOTES.iter().enumerate() {
        let start_out = starts[i];
        let mut length = match panel.i(2) {
            1 => panel.p(3).clamp(1.0, 2000.0) * bpm / 60_000.0,
            2 => held * panel.p(4).clamp(1.0, 200.0) / 100.0,
            _ => {
                [0.125, 0.25, 0.5, 1.0, 2.0, 4.0, 0.75, 2.0 / 3.0][panel.i(11).clamp(0, 7) as usize]
                    * panel.p(1).clamp(0.05, 2.0)
            }
        };
        length *= (1.0 + panel.p(6) * (velocity - 64.0) / 64.0).max(0.05);
        length *= (1.0 - panel.p(7) * (pitch_midi - 60.0) / 24.0).max(0.05);
        let cap = if clip || legato { BAR } else { f32::INFINITY };
        let end = |duration: f32| (start_out + duration).min(cap).max(start_out + MIN_LENGTH);
        let (out, lo, hi) = if legato {
            let next = starts
                .iter()
                .copied()
                .filter(|&next| next > start_out)
                .fold(BAR, f32::min);
            (end(next - start_out), 0.0, 0.0)
        } else {
            // LengthGateViz.cs at ea4778c2 seeds the demo per note and bar.
            let hash = ((i + 1) as f64 * 12.9898 + bar_index * 78.233).sin() * 43758.5453;
            let roll = ((hash - hash.floor()) * 2.0 - 1.0) as f32;
            (
                end(length * (1.0 + jitter * roll)),
                end(length * (1.0 - jitter)),
                end(length * (1.0 + jitter)),
            )
        };
        let row_top = r.top() + i as f32 * row_h;
        let pad = if panel.mini {
            (row_h * 0.18).min(3.0)
        } else {
            3.0
        };
        let bar_top = row_top + pad;
        let bar_bottom = (row_top + row_h - pad).max(bar_top + 5.5);
        let cy = (bar_top + bar_bottom) * 0.5;
        let x_pos = |beat: f32| r.left() + x(beat) * r.width();
        if hi > lo {
            painter.rect_filled(
                Rect::from_min_max(pos2(x_pos(lo), cy - 1.5), pos2(x_pos(hi), cy + 1.5)),
                0.0,
                accent.gamma_multiply(0.25),
            );
        }
        let lit = !bypassed && (start_out..out).contains(&phase);
        let fill = if lit {
            accent
        } else {
            idle.gamma_multiply(if bypassed { 0.35 } else { 0.65 })
        };
        let ox = x_pos(start_out);
        let oe = x_pos(out).max(ox + 1.5);
        painter.rect_filled(
            Rect::from_min_max(pos2(ox, bar_top), pos2(oe, bar_bottom)),
            0.0,
            fill,
        );
        let ix = x_pos(start);
        let ie = x_pos(start + held).max(ix + 1.5);
        painter.rect_stroke(
            Rect::from_min_max(pos2(ix, bar_top), pos2(ie, bar_bottom)),
            0.0,
            Stroke::new(1.0, line),
            StrokeKind::Inside,
        );
        if !panel.mini {
            painter.text(
                pos2(full.left(), row_top + row_h * 0.33),
                Align2::LEFT_CENTER,
                pitch(pitch_midi as i32),
                egui::FontId::proportional(9.0),
                if lit { accent } else { text_ink },
            );
            painter.text(
                pos2(full.left(), row_top + row_h * 0.78),
                Align2::LEFT_CENTER,
                format!("vel {}", velocity as i32),
                egui::FontId::proportional(8.0),
                weak_ink,
            );
            let tag_x = oe.max(ie).max(x_pos(hi)).min(r.left() + r.width() * 0.72) + 4.0;
            painter.text(
                pos2(tag_x, cy),
                Align2::LEFT_CENTER,
                format_ms((out - start_out) * ms_per_beat),
                egui::FontId::proportional(8.5),
                if lit { accent } else { weak_ink },
            );
        }
    }
    painter.line_segment(
        [mark(r, x(phase), 0.0), mark(r, x(phase), 1.0)],
        Stroke::new(1.0, accent),
    );
    if !panel.mini {
        let ruler_y = full.bottom() - ruler_h * 0.45;
        for b in 0..=(WINDOW as usize) {
            let label = if b == 0 {
                "0".to_owned()
            } else {
                format_ruler_ms(b as f32 * ms_per_beat)
            };
            let align = if b == 0 {
                Align2::LEFT_CENTER
            } else if b == WINDOW as usize {
                Align2::RIGHT_CENTER
            } else {
                Align2::CENTER_CENTER
            };
            painter.text(
                pos2(r.left() + x(b as f32) * r.width(), ruler_y),
                align,
                label,
                egui::FontId::proportional(8.0),
                weak_ink,
            );
        }
    }
    if panel.scope.len() >= 7 && panel.scope[3] >= 0.0 {
        ui.label(format!(
            "{} · {:.2} beats out · {:.0} sounding",
            super::pitch(panel.scope[3] as i32),
            panel.scope[4],
            panel.scope[5]
        ));
    } else {
        ui.label(crate::settings::loc("Gate preview"));
    }
}

pub(super) fn random(ui: &mut Ui, panel: &Panel<'_>, bpm: f32) -> i32 {
    let accent = panel.accent(ui);
    let secondary = ui.visuals().widgets.noninteractive.fg_stroke.color;
    let bypassed = panel.card.value["bypassed"] == true;
    let playing_beat =
        ui.data(|data| data.get_temp::<f64>(egui::Id::new(crate::workspace_ui::PLAYING_BEAT_ID)));
    let clock_id = ui.id().with("random-preview-clock");
    let (now_beat, displayed_bar) = if bypassed {
        ui.data(|data| data.get_temp::<(f32, i32)>(clock_id))
            .unwrap_or((0.0, 0))
    } else {
        let pos = playing_beat.unwrap_or_else(|| ui.input(|i| i.time) * f64::from(bpm) / 60.0);
        let now = pos.rem_euclid(4.0) as f32;
        let bar = (pos / 4.0).floor().max(0.0) as i32;
        ui.data_mut(|data| data.insert_temp(clock_id, (now, bar)));
        ui.ctx()
            .request_repaint_after(std::time::Duration::from_millis(40));
        (now, bar)
    };
    let live = panel.scope.len() >= 13 && panel.scope[10] > 0.0;
    let played_bar = if live {
        panel.scope[0].max(0.0).round() as i32
    } else {
        displayed_bar
    };
    let lock_bar = if live { played_bar } else { displayed_bar };
    let base_caption = if live {
        format!(
            "Bar {:.0} · {:.0} notes · {:.0} changed · {:.0} dropped",
            panel.scope[0] + 1.0,
            panel.scope[10],
            panel.scope[11],
            panel.scope[12]
        )
    } else {
        crate::settings::loc("Random output preview · waiting for MIDI").to_owned()
    };
    if panel.on(9) {
        let tr = crate::settings::Translation::shared(ui.ctx());
        let held_bar = (panel.i(12).max(0) + 1).to_string();
        ui.label(tr.format("{0} · Lock {1}", &[&base_caption, &held_bar]));
    } else {
        ui.label(base_caption);
    }
    let bar_key = if panel.on(9) {
        panel.i(12).max(0)
    } else {
        displayed_bar
    };
    let notes = if live {
        panel.scope[13..]
            .chunks_exact(8)
            .map(|note| <[f32; 8]>::try_from(note).expect("MIDI note tuple"))
            .collect()
    } else {
        random_preview(ui, panel, bpm, bar_key)
    };
    let show_playhead =
        !bypassed && (!live || (playing_beat.is_some() && displayed_bar == played_bar));
    let (well, painter) = plot(ui, if panel.mini { 74.0 } else { 126.0 }, Sense::hover());
    let r = well.rect.shrink(4.0);
    grid(
        &painter,
        r,
        4,
        4,
        ui.visuals().widgets.noninteractive.bg_stroke.color,
    );
    let low = notes
        .iter()
        .flat_map(|n| [n[2], n[3]])
        .filter(|p| *p >= 0.0)
        .fold(61.0, f32::min)
        - 3.0;
    let high = notes.iter().flat_map(|n| [n[2], n[3]]).fold(65.0, f32::max) + 3.0;
    for n in &notes {
        let x = |beat: f32| beat.clamp(0.0, 4.0) / 4.0;
        let y = |pitch: f32| (pitch - low) / (high - low);
        let width = n[1].clamp(0.04, 1.0);
        let draw = |beat, pitch, velocity: f32, color| {
            painter.line_segment(
                [
                    mark(r, x(beat), y(pitch)),
                    mark(r, x(beat + width), y(pitch)),
                ],
                Stroke::new(1.0 + velocity.clamp(0.0, 1.0) * 2.5, color),
            )
        };
        draw(n[0], n[2], n[4], secondary);
        if n[3] >= 0.0 {
            if !bypassed {
                let out_start = n[0] + n[6];
                let lit = show_playhead && (out_start..out_start + width).contains(&now_beat);
                let fill = if lit {
                    accent
                } else {
                    accent.gamma_multiply(0.45 + 0.55 * n[5].clamp(0.0, 1.0))
                };
                draw(out_start, n[3], n[5], fill);
            }
        } else {
            painter.circle_stroke(
                mark(r, x(n[0]), y(n[2])),
                3.5,
                Stroke::new(1.0, Color32::LIGHT_RED),
            );
        }
    }
    if show_playhead {
        let x = now_beat.clamp(0.0, 4.0) / 4.0;
        painter.line_segment(
            [mark(r, x, 0.0), mark(r, x, 1.0)],
            Stroke::new(1.0, accent.gamma_multiply(0.75)),
        );
    }
    lock_bar
}

/// How the dice fall, and the notes at the ends of their range.
pub(super) fn dice(ui: &mut Ui, panel: &Panel<'_>) {
    let bins = ndms_midi_effects::dice_histogram(panel.i(6), panel.i(10).max(0));
    let (well, painter) = plot(ui, 34.0, Sense::hover());
    let r = well.rect.shrink2(vec2(3.0, 2.0));
    let width = (r.width() - (bins.len() - 1) as f32) / bins.len() as f32;
    let ink = ui.visuals().strong_text_color();
    for (index, bin) in bins.into_iter().enumerate() {
        let left = r.left() + index as f32 * (width + 1.0);
        let height = (bin * r.height()).max(2.0);
        let bar = Rect::from_min_max(
            pos2(left, r.bottom() - height),
            pos2(left + width.max(1.0), r.bottom()),
        );
        let ink = if index == bins.len() / 2 {
            ink
        } else {
            ink.gamma_multiply(0.63)
        };
        painter.rect_filled(bar, 1.0, ink);
    }
    let range = panel.i(1);
    well.on_hover_text("The shape of the roll: how often each step comes up");
    let (axis, painter) =
        ui.allocate_painter(vec2(ui.available_width().max(1.0), 12.0), Sense::hover());
    let font = egui::FontId::proportional(10.0);
    let color = ui.visuals().weak_text_color();
    for (align, at, text) in [
        (
            Align2::LEFT_CENTER,
            axis.rect.left_center(),
            format!("−{range} st"),
        ),
        (Align2::CENTER_CENTER, axis.rect.center(), "0".to_owned()),
        (
            Align2::RIGHT_CENTER,
            axis.rect.right_center(),
            format!("+{range} st"),
        ),
    ] {
        painter.text(at, align, text, font.clone(), color);
    }
    axis.widget_info(|| {
        egui::WidgetInfo::labeled(
            egui::WidgetType::Label,
            true,
            format!("Dice range −{range} to +{range} semitones"),
        )
    });
}

#[derive(Clone)]
struct RandomPreview {
    params: Vec<f32>,
    bpm: f32,
    bar: i32,
    notes: Vec<[f32; 8]>,
}

fn random_preview(ui: &Ui, panel: &Panel<'_>, bpm: f32, bar: i32) -> Vec<[f32; 8]> {
    use ndms_midi::{MidiEvent, MidiEventKind};
    use ndms_midi_effects::{MIDI_SCOPE_CAPACITY, MidiChain};
    use ndms_transport::TempoMap;

    const RATE: u32 = 48_000;
    // RandomOutputViz.cs:29 at Nota ea4778c2: 8 eighth notes, velocity 96.
    const PREVIEW_PITCHES: [u8; 8] = [60, 64, 67, 72, 71, 67, 64, 62];
    let id = ui.id().with("random-preview");
    if let Some(preview) = ui.data(|data| data.get_temp::<RandomPreview>(id))
        && preview.params == panel.values
        && preview.bpm == bpm
        && preview.bar == bar
    {
        return preview.notes;
    }
    let Ok(tempo) = TempoMap::constant(f64::from(bpm)) else {
        return Vec::new();
    };
    let track = serde_json::json!({"midiEffects": [{"kind": 5, "params": panel.values}]});
    let Ok(mut chain) = MidiChain::prepare(&track, RATE, &tempo) else {
        return Vec::new();
    };
    let Some(observer) = chain.observe(0) else {
        return Vec::new();
    };
    let bar_start_frame = tempo.beat_to_frame(f64::from(bar.max(0)) * 4.0, RATE);
    let events: Vec<_> = PREVIEW_PITCHES
        .into_iter()
        .enumerate()
        .map(|(index, pitch)| MidiEvent {
            frame_offset: tempo.beat_to_frame(index as f64 * 0.5, RATE) as u32,
            track: 0,
            role: 0,
            channel: 0,
            kind: MidiEventKind::NoteOn {
                note_id: index as u64 + 1,
                pitch,
                velocity: 96.0 / 127.0,
            },
        })
        .collect();
    chain.process_with_note_lengths(
        bar_start_frame,
        tempo.beat_to_frame(4.0, RATE) as u32,
        &events,
        |_| Some(0.4),
        |_| {},
    );
    let mut scope = [0.0; MIDI_SCOPE_CAPACITY];
    let count = observer.scope(&mut scope);
    let notes: Vec<_> = scope
        .get(13..count)
        .unwrap_or_default()
        .chunks_exact(8)
        .map(|note| <[f32; 8]>::try_from(note).expect("MIDI note tuple"))
        .collect();
    ui.data_mut(|data| {
        data.insert_temp(
            id,
            RandomPreview {
                params: panel.values.clone(),
                bpm,
                bar,
                notes: notes.clone(),
            },
        )
    });
    notes
}

/// Milliseconds since the chord was last edited, or infinity.
fn since_edit(ui: &Ui, panel: &Panel<'_>) -> f32 {
    // The card size is not part of the sound.
    let values = &panel.values[..24];
    let now = ui.input(|input| input.time);
    let edited = ui.data_mut(|data| {
        let (known, edited) = data.get_temp_mut_or_insert_with(ui.id().with("chord-edit"), || {
            (values.to_vec(), f64::NEG_INFINITY)
        });
        if known != values {
            *known = values.to_vec();
            *edited = now;
        }
        *edited
    });
    ((now - edited) * 1000.0) as f32
}

pub(super) fn chord(ui: &mut Ui, panel: &Panel<'_>, bpm: f32) {
    let last_root = panel.scope.len() >= 4 && panel.scope[0] >= 0.0;
    let root = if last_root { panel.scope[0] as i32 } else { 48 };
    let bypassed = panel.card.value["bypassed"] == true;
    let live = last_root && panel.scope[1] > 0.0 && !bypassed;
    let since_edit = since_edit(ui, panel);
    let mut notes = Vec::new();
    if live {
        let n = ((panel.scope.len() - 4) / 2).min(panel.scope[3] as usize);
        let sounding = panel.scope[2] as usize;
        notes.extend((0..n).map(|i| (panel.scope[4 + i] as i32, i < sounding)));
    } else {
        if panel.on(7) {
            notes.push((root, true));
        }
        let spread = ((panel.p(8) / 100.0 * 3.0).floor() as usize).min(2);
        let fold = if panel.on(23) { 1453 } else { 2741 };
        for (i, slot) in (0..6).filter(|slot| panel.on(16 + slot)).enumerate() {
            let mut pitch = root + panel.i(slot).clamp(-24, 24);
            if panel.on(9) && fold & (1 << (pitch - panel.i(22)).rem_euclid(12)) == 0 {
                pitch -= 1;
            }
            if i % 2 < spread {
                pitch += 12;
            }
            if (0..128).contains(&pitch) && notes.iter().all(|&(p, _)| p != pitch) {
                notes.push((pitch, false));
            }
        }
        notes.sort_by_key(|&(pitch, _)| pitch);
        // The strum plays once after an edit, then once per 4/4 bar of playback.
        let strum = panel.p(6).round().clamp(0.0, 200.0);
        let elapsed = if strum == 0.0 || bypassed {
            None
        } else if since_edit < strum * notes.len() as f32 + 250.0 {
            Some(since_edit)
        } else {
            let id = egui::Id::new(crate::workspace_ui::PLAYING_BEAT_ID);
            ui.data(|data| data.get_temp::<f64>(id))
                .map(|beat| beat.rem_euclid(4.0) as f32 * 60_000.0 / bpm)
        };
        for (i, (_, lit)) in notes.iter_mut().enumerate() {
            *lit = elapsed.is_none_or(|elapsed| elapsed >= i as f32 * strum);
        }
        if elapsed.is_some() {
            ui.ctx()
                .request_repaint_after(std::time::Duration::from_millis(33));
        }
    }
    let caption = notes
        .iter()
        .map(|&(p, _)| pitch(p))
        .collect::<Vec<_>>()
        .join(" ");
    ui.label(format!(
        "Result {} · {}  {}",
        if live { "held" } else { "preview" },
        pitch(root),
        caption
    ));
    let start = ((notes.first().map_or(root, |n| n.0).min(root) / 12) * 12).clamp(0, 92);
    let accent = panel.accent(ui);
    let added = accent.gamma_multiply(0.5);
    let keep_root = panel.on(7);
    if !panel.mini {
        ui.horizontal_wrapped(|ui| {
            for (color, meaning) in [(accent, "played"), (added, "added")] {
                ui.label(egui::RichText::new("■").color(color).size(9.0));
                ui.label(theme::secondary(meaning));
            }
            ui.label(egui::RichText::new("□").color(accent).size(9.0));
            ui.label(theme::secondary("root off"));
            ui.label(theme::secondary(format!(
                "{}–{}",
                pitch(start),
                pitch(start + 35)
            )));
        });
    }
    let (well, painter) = plot(ui, if panel.mini { 38.0 } else { 65.0 }, Sense::hover());
    let r = well.rect.shrink(3.0);
    for pass in [false, true] {
        for i in 0..36 {
            let p = start + i;
            let black = matches!(p.rem_euclid(12), 1 | 3 | 6 | 8 | 10);
            if black != pass {
                continue;
            }
            const WHITE: [f32; 12] = [
                0.0, 0.67, 1.0, 1.67, 2.0, 3.0, 3.67, 4.0, 4.67, 5.0, 5.67, 6.0,
            ];
            let x = (i / 12 * 7) as f32 + WHITE[i as usize % 12];
            let width = if black { 0.65 } else { 0.97 };
            let key = Rect::from_two_pos(
                mark(r, x / 21.0, 1.0),
                mark(r, (x + width) / 21.0, if black { 0.34 } else { 0.0 }),
            );
            let fill = match notes.contains(&(p, true)) {
                true if keep_root && p == root => accent,
                true => added,
                _ if black => ui.visuals().extreme_bg_color,
                _ => ui.visuals().widgets.inactive.bg_fill,
            };
            painter.rect_filled(key, 1.0, fill);
            if p == root && !keep_root {
                painter.rect_stroke(key, 1.0, Stroke::new(1.0, accent), StrokeKind::Inside);
            }
            if !panel.mini && p % 12 == 0 {
                painter.text(
                    key.center_bottom() - vec2(0.0, 2.0),
                    egui::Align2::CENTER_BOTTOM,
                    note(p),
                    egui::FontId::proportional(9.0),
                    ui.visuals().text_color(),
                );
            }
        }
    }
}
