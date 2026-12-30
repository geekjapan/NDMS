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
struct ScaleFlash {
    hits: [f32; 24],
    until: [f64; 24],
}

pub(super) fn scale_flash(ui: &Ui, scope: &[f32]) -> (u16, u16) {
    let id = ui.id().with("scale-flash");
    let Some(hits) = scope.get(8..32) else {
        ui.data_mut(|data| data.remove::<ScaleFlash>(id));
        return (0, 0);
    };
    let now = ui.input(|input| input.time);
    ui.data_mut(|data| {
        let flash = data.get_temp_mut_or_insert_with(id, || ScaleFlash {
            hits: hits.try_into().expect("scale counter layout"),
            until: [0.0; 24],
        });
        for (i, hit) in hits.iter().copied().enumerate() {
            if flash.hits[i] != hit {
                flash.until[i] = if hit > 0.0 { now + 0.28 } else { 0.0 };
                flash.hits[i] = hit;
            }
        }
        let bits = |start: usize| {
            (0..12).fold(0, |bits, pc| {
                bits | (u16::from(flash.until[start + pc] > now) << pc)
            })
        };
        (bits(0), bits(12))
    })
}

fn velocity_transfer(panel: &Panel<'_>, input: f32) -> (f32, f32, f32) {
    let a = panel.p(2).clamp(1.0 / 127.0, 1.0);
    let b = panel.p(5).clamp(1.0 / 127.0, 1.0);
    let (lo, hi) = (a.min(b), a.max(b));
    let exp = 1.0 / panel.p(0).clamp(0.05, 4.0);
    let shaped = match panel.i(4) {
        2 => panel.p(1),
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
    )
}

pub(super) fn velocity(ui: &mut Ui, panel: &Panel<'_>) {
    let line = ui.visuals().widgets.noninteractive.bg_stroke.color;
    let accent = panel.accent(ui);
    let count = panel.scope.get(24).copied().unwrap_or_default() as usize;
    let count = count.min(12);
    let samples: Vec<_> = if count > 0 {
        panel.scope[(12 - count) * 2..24]
            .chunks_exact(2)
            .map(|xy| (xy[0], xy[1]))
            .collect()
    } else {
        Vec::new()
    };
    ui.label("Transfer · input → output velocity");
    let (well, painter) = plot(ui, if panel.mini { 78.0 } else { 128.0 }, Sense::hover());
    let r = well.rect.shrink(4.0);
    grid(&painter, r, 4, 4, line);
    let mut curve = Vec::with_capacity(65);
    for i in 0..=64 {
        let x = i as f32 / 64.0;
        let (value, lo, hi) = velocity_transfer(panel, x);
        curve.push(mark(r, x, value));
        painter.line_segment(
            [mark(r, x, lo), mark(r, x, hi)],
            Stroke::new(2.0, accent.gamma_multiply(0.25)),
        );
    }
    painter.add(egui::Shape::line(curve, Stroke::new(1.5, accent)));
    for &(x, y) in &samples {
        painter.circle_filled(mark(r, x, y), 2.5, accent);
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
        painter.rect_filled(bar(y, 0.042), 0.0, accent);
    }
}

pub(super) fn length(ui: &mut Ui, panel: &Panel<'_>, bpm: f32) {
    const NOTES: [(f32, f32, f32, f32); 5] = [
        (0.0, 0.6, 60.0, 92.0),
        (0.8, 0.38, 64.0, 60.0),
        (1.38, 0.8, 67.0, 108.0),
        (2.35, 0.58, 62.0, 76.0),
        (3.08, 0.83, 69.0, 100.0),
    ];
    const BAR: f32 = 4.0;
    const WINDOW: f32 = 5.0;
    const MIN_LENGTH: f32 = 1.0 / 256.0;
    let accent = panel.accent(ui);
    let line = ui.visuals().widgets.noninteractive.bg_stroke.color;
    let idle = ui.visuals().widgets.noninteractive.fg_stroke.color;
    let bypassed = panel.card.value["bypassed"].as_bool().unwrap_or(false);
    ui.label("Gate · input / output");
    let (well, painter) = plot(ui, if panel.mini { 70.0 } else { 115.0 }, Sense::hover());
    let r = well
        .rect
        .shrink2(vec2(4.0_f32.min(well.rect.width() * 0.25), 4.0));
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
    for (i, &(start, held, pitch, velocity)) in NOTES.iter().enumerate() {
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
        length *= (1.0 - panel.p(7) * (pitch - 60.0) / 24.0).max(0.05);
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
        let y = 0.9 - i as f32 * 0.18;
        let band = |a: f32, b: f32, top: f32, bottom: f32| {
            Rect::from_two_pos(mark(r, x(a), y - top), mark(r, x(b), y - bottom))
        };
        if hi > lo {
            painter.rect_filled(band(lo, hi, 0.035, 0.065), 0.0, accent.gamma_multiply(0.25));
        }
        let lit = !bypassed && (start_out..out).contains(&phase);
        let fill = if lit {
            accent
        } else {
            idle.gamma_multiply(if bypassed { 0.35 } else { 0.65 })
        };
        painter.rect_filled(band(start_out, out, 0.0, 0.095), 0.0, fill);
        painter.rect_stroke(
            band(start, start + held, 0.0, 0.12),
            0.0,
            Stroke::new(1.0, line),
            StrokeKind::Inside,
        );
    }
    painter.line_segment(
        [mark(r, x(phase), 0.0), mark(r, x(phase), 1.0)],
        Stroke::new(1.0, accent),
    );
    if panel.scope.len() >= 7 && panel.scope[3] >= 0.0 {
        ui.label(format!(
            "{} · {:.2} beats out · {:.0} sounding",
            super::pitch(panel.scope[3] as i32),
            panel.scope[4],
            panel.scope[5]
        ));
    } else {
        ui.label("Gate preview");
    }
}

pub(super) fn random(ui: &mut Ui, panel: &Panel<'_>, bpm: f32) {
    let accent = panel.accent(ui);
    let secondary = ui.visuals().widgets.noninteractive.fg_stroke.color;
    let live = panel.scope.len() >= 13 && panel.scope[10] > 0.0;
    if live {
        ui.label(format!(
            "Bar {:.0} · {:.0} notes · {:.0} changed · {:.0} dropped",
            panel.scope[0] + 1.0,
            panel.scope[10],
            panel.scope[11],
            panel.scope[12]
        ));
    } else {
        ui.label("Random output preview · waiting for MIDI");
    }
    let notes = if live {
        panel.scope[13..]
            .chunks_exact(8)
            .map(|note| <[f32; 8]>::try_from(note).expect("MIDI note tuple"))
            .collect()
    } else {
        random_preview(ui, panel, bpm)
    };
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
            draw(n[0] + n[6], n[3], n[5], accent);
        } else {
            painter.circle_stroke(
                mark(r, x(n[0]), y(n[2])),
                3.5,
                Stroke::new(1.0, Color32::LIGHT_RED),
            );
        }
    }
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
    notes: Vec<[f32; 8]>,
}

fn random_preview(ui: &Ui, panel: &Panel<'_>, bpm: f32) -> Vec<[f32; 8]> {
    use ndms_midi::{MidiEvent, MidiEventKind};
    use ndms_midi_effects::{MIDI_SCOPE_CAPACITY, MidiChain};
    use ndms_transport::TempoMap;

    const RATE: u32 = 48_000;
    let id = ui.id().with("random-preview");
    if let Some(preview) = ui.data(|data| data.get_temp::<RandomPreview>(id))
        && preview.params == panel.values
        && preview.bpm == bpm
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
    let events: Vec<_> = [60, 64, 67, 69, 72]
        .into_iter()
        .enumerate()
        .map(|(index, pitch)| MidiEvent {
            frame_offset: tempo.beat_to_frame(index as f64 * 0.8, RATE) as u32,
            track: 0,
            role: 0,
            channel: 0,
            kind: MidiEventKind::NoteOn {
                note_id: index as u64 + 1,
                pitch,
                velocity: 0.7,
            },
        })
        .collect();
    chain.process_with_note_lengths(
        0,
        tempo.beat_to_frame(4.0, RATE) as u32,
        &events,
        |_| Some(0.38),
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
