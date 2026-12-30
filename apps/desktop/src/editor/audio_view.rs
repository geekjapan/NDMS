// SPDX-License-Identifier: AGPL-3.0-only
// Waveform painting and ADSR gestures follow Nota WaveformPainter.cs and ClipAdsrKit.cs.
// Copyright (c) 2026 Nota DAW Team and contributors.

use eframe::egui::{
    Color32, Context, CursorIcon, Event, FontId, Id, Key, Mesh, Modifiers, Painter, PointerButton,
    Pos2, Rect, Response, Shape, Stroke, Vec2, ViewportId, pos2, vec2,
};
use ndms_session::{ClipAdsr, ClipId, Stamp};
use serde_json::Value;

use super::adsr_panel::{curve_text, level_text, time_text};
use crate::song::{Channels, Waveform};
use crate::theme::{AMBER, WaveformStyle, color, role};

pub(crate) fn waveform(
    painter: &Painter,
    area: Rect,
    wave: &Waveform,
    style: WaveformStyle,
    ink: Color32,
    source_at: impl Fn(f32) -> f64,
    level_at: impl Fn(f32) -> f32,
) {
    let wave = (wave, Channels::Both);
    channel_waveform(painter, area, wave, (style, ink), source_at, level_at);
}

fn channel_waveform(
    painter: &Painter,
    area: Rect,
    (wave, channels): (&Waveform, Channels),
    (style, ink): (WaveformStyle, Color32),
    source_at: impl Fn(f32) -> f64,
    level_at: impl Fn(f32) -> f32,
) {
    waveform_columns(painter, area, style, ink, |left, right| {
        let x = (left + right) * 0.5;
        let a = source_at(left);
        let b = source_at(right);
        let (start, end) = (a.min(b), a.max(b));
        let gain = level_at(x).max(0.0);
        if style == WaveformStyle::Smooth {
            wave.smooth_channel_statistics(channels, start, end)
        } else {
            let first = start.floor() as usize;
            let end = (end.ceil() as usize).max(first.saturating_add(1));
            wave.channel_statistics(channels, first, end)
        }
        .map(|value| value * gain)
    });
}

pub(crate) fn waveform_columns(
    painter: &Painter,
    area: Rect,
    style: WaveformStyle,
    ink: Color32,
    levels: impl Fn(f32, f32) -> [f32; 3],
) {
    let painter = painter.with_clip_rect(area);
    let visible = painter.clip_rect();
    if !visible.is_positive() {
        return;
    }
    let pitch = match style {
        WaveformStyle::Smooth => 1.0 / painter.ctx().pixels_per_point(),
        WaveformStyle::Solid => 1.0,
        WaveformStyle::Bars => 3.0,
    };
    let mid = area.center().y;
    let amp = (area.height() / 2.0 - 1.0).max(0.0);
    if amp <= 0.0 {
        return;
    }

    let mut peak_mesh = Mesh::default();
    let mut rms_mesh = Mesh::default();
    let columns = (visible.width() / pitch).ceil() as usize + 2;
    peak_mesh.vertices.reserve(columns * 4);
    let peak_ink = ink.gamma_multiply(140.0 / 255.0);
    if style == WaveformStyle::Smooth {
        peak_mesh.indices.reserve(columns * 18);
        rms_mesh.vertices.reserve(columns * 4);
        rms_mesh.indices.reserve(columns * 18);
    } else {
        peak_mesh.indices.reserve(columns * 6);
    }
    let mut column = visible.left() - (visible.left() - area.left()).rem_euclid(pitch);
    let mut edge = None;
    while column < visible.right() {
        let left = column.max(area.left());
        let right = (column + pitch).min(area.right());
        column += pitch;
        if right <= left {
            continue;
        }
        let x = (left + right) * 0.5;
        let [lo, hi, rms] = levels(left, right);
        let lo = lo.clamp(-1.0, 1.0);
        let hi = hi.clamp(-1.0, 1.0);
        let y = |v| mid - amp * v;
        let top = y(hi);
        let bottom = y(lo);
        match style {
            WaveformStyle::Smooth => {
                let thickness = (pitch - (bottom - top)).max(0.0) * 0.5;
                let peak = [top - thickness, bottom + thickness];
                let body = [y(rms.clamp(lo, hi)), y((-rms).clamp(lo, hi))];
                if edge.is_none() {
                    append_strip(&mut peak_mesh, left, peak, peak_ink, pitch);
                    append_strip(&mut rms_mesh, left, body, ink, pitch);
                }
                append_strip(&mut peak_mesh, x, peak, peak_ink, pitch);
                append_strip(&mut rms_mesh, x, body, ink, pitch);
                edge = Some((right, peak, body));
            }
            WaveformStyle::Solid => {
                peak_mesh.add_colored_rect(
                    Rect::from_min_max(pos2(left, top), pos2(right, bottom.max(top + 1.0))),
                    ink,
                );
            }
            WaveformStyle::Bars => {
                let excursion = (amp * hi.abs().max(lo.abs())).max(0.5);
                peak_mesh.add_colored_rect(
                    Rect::from_min_max(
                        pos2(x - 0.5, mid - excursion),
                        pos2(x + 0.5, mid + excursion),
                    ),
                    ink,
                );
            }
        }
    }
    if let Some((right, peak, body)) = edge {
        append_strip(&mut peak_mesh, right, peak, peak_ink, pitch);
        append_strip(&mut rms_mesh, right, body, ink, pitch);
    }
    if !peak_mesh.is_empty() {
        painter.add(peak_mesh);
    }
    if !rms_mesh.is_empty() {
        painter.add(rms_mesh);
    }
}

#[derive(Clone, Copy)]
pub(crate) struct WaveLook {
    pub style: WaveformStyle,
    pub ink: Color32,
    /// A pale wave shows the sample before its envelopes.
    pub shaped: bool,
    /// The left channel is drawn above the right one.
    pub split: bool,
}

const CHANNEL_GAP: f32 = 2.0;

/// The areas that show a wave. Split channels need more than 8 px (ClipStereoWave.cs).
pub(crate) fn channel_areas(
    area: Rect,
    split: bool,
) -> impl Iterator<Item = (Rect, Channels)> + Clone {
    let half = (area.height() - CHANNEL_GAP) * 0.5;
    let rows = if split && area.height() > 8.0 {
        let left = Rect::from_min_size(area.min, vec2(area.width(), half));
        let right = Rect::from_min_max(pos2(area.left(), area.bottom() - half), area.max);
        [Some((left, Channels::Left)), Some((right, Channels::Right))]
    } else {
        [Some((area, Channels::Both)), None]
    };
    rows.into_iter().flatten()
}

/// The line above the right channel.
pub(crate) fn channel_divider(painter: &Painter, area: Rect, channels: Channels, ink: Color32) {
    if channels == Channels::Right {
        let y = area.top() - CHANNEL_GAP * 0.5;
        let ink = ink.gamma_multiply(56.0 / 255.0);
        painter.hline(area.x_range(), y, Stroke::new(1.0, ink));
    }
}

pub(crate) fn waveform_with_envelope(
    painter: &Painter,
    area: Rect,
    wave: &Waveform,
    look: WaveLook,
    source_at: impl Fn(f32) -> f64,
    level_at: impl Fn(f32) -> f32,
) {
    let WaveLook { style, ink, .. } = look;
    let rows = channel_areas(area, look.split);
    if look.shaped {
        let ink = ink.linear_multiply(0.22);
        for (area, channels) in rows.clone() {
            channel_waveform(
                painter,
                area,
                (wave, channels),
                (style, ink),
                &source_at,
                |_| 1.0,
            );
        }
    }
    for (area, channels) in rows {
        channel_divider(painter, area, channels, ink);
        channel_waveform(
            painter,
            area,
            (wave, channels),
            (style, ink),
            &source_at,
            &level_at,
        );
    }
}

fn append_strip(mesh: &mut Mesh, x: f32, [top, bottom]: [f32; 2], ink: Color32, pitch: f32) {
    let half_pixel = pitch * 0.5;
    let middle = top.midpoint(bottom);
    let ink = ink.linear_multiply(((bottom - top) / pitch).clamp(0.0, 1.0));
    let i = mesh.vertices.len() as u32;
    mesh.colored_vertex(pos2(x, top - half_pixel), Color32::TRANSPARENT);
    mesh.colored_vertex(pos2(x, (top + half_pixel).min(middle)), ink);
    mesh.colored_vertex(pos2(x, (bottom - half_pixel).max(middle)), ink);
    mesh.colored_vertex(pos2(x, bottom + half_pixel), Color32::TRANSPARENT);
    if i >= 4 {
        for row in i..i + 3 {
            mesh.indices
                .extend([row - 4, row - 3, row, row - 3, row + 1, row]);
        }
    }
}

pub(crate) fn read_adsr(data: &Value) -> ClipAdsr {
    let data = &data["adsr"];
    let number = |key: &str, default: f64| data[key].as_f64().unwrap_or(default);
    ClipAdsr {
        attack: number("attack", 0.0).max(0.0),
        decay: number("decay", 0.0).max(0.0),
        sustain: number("sustain", 1.0).clamp(0.0, 1.0),
        release: number("release", 0.0).max(0.0),
        attack_curve: number("attackCurve", 0.0).clamp(-1.0, 1.0),
        decay_curve: number("decayCurve", 0.0).clamp(-1.0, 1.0),
        release_curve: number("releaseCurve", 0.0).clamp(-1.0, 1.0),
    }
}

fn shaped(fraction: f64, curve: f64) -> f64 {
    let fraction = fraction.clamp(0.0, 1.0);
    let exponent = -8.0 * curve;
    if exponent.abs() < 1e-6 {
        fraction
    } else {
        (exponent * fraction).exp_m1() / exponent.exp_m1()
    }
}

pub(crate) fn gain_at(adsr: ClipAdsr, beat: f64, length: f64) -> f32 {
    (held_gain(adsr, beat) * release_gain(adsr, beat, length)) as f32
}

fn held_gain(adsr: ClipAdsr, beat: f64) -> f64 {
    if beat < adsr.attack && adsr.attack > 0.0 {
        attack_level(adsr) * shaped(beat / adsr.attack, adsr.attack_curve)
    } else if adsr.decay > 0.0 && beat < adsr.attack + adsr.decay {
        1.0 - (1.0 - adsr.sustain) * shaped((beat - adsr.attack) / adsr.decay, adsr.decay_curve)
    } else {
        adsr.sustain
    }
}

fn release_gain(adsr: ClipAdsr, beat: f64, length: f64) -> f64 {
    if adsr.release > 0.0 && beat > length - adsr.release {
        1.0 - shaped(
            (beat - (length - adsr.release)) / adsr.release,
            adsr.release_curve,
        )
    } else {
        1.0
    }
}

fn attack_level(adsr: ClipAdsr) -> f64 {
    if adsr.decay > 0.0 { 1.0 } else { adsr.sustain }
}

/// Stages that overlap give way in the order Nota reads them (ClipAdsrEditing.cs:152-163).
pub(super) fn fit(mut a: ClipAdsr, length: f64) -> ClipAdsr {
    a.attack = a.attack.min(length);
    a.decay = a.decay.min(length - a.attack);
    a.release = a.release.min(length);
    a
}

/// What a double-click or the menu of a handle writes (ClipAdsrKit.cs:140-150).
pub(super) fn reset(handle: Handle, mut a: ClipAdsr) -> ClipAdsr {
    if matches!(handle, Handle::Attack | Handle::Shared) {
        a.attack = 0.0;
        a.attack_curve = 0.0;
    }
    if matches!(handle, Handle::DecaySustain | Handle::Shared) {
        a.decay = 0.0;
        a.decay_curve = 0.0;
        a.sustain = 1.0;
    }
    if handle == Handle::Release {
        a.release = 0.0;
        a.release_curve = 0.0;
    }
    if let Handle::Bend(stage) = handle {
        *stage.curve(&mut a) = 0.0;
    }
    a
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub(super) enum Stage {
    Attack,
    Decay,
    Release,
}

impl Stage {
    fn span(self, a: ClipAdsr, length: f64) -> (f64, f64) {
        match self {
            Self::Attack => (0.0, a.attack),
            Self::Decay => (a.attack, a.attack + a.decay),
            Self::Release => (length - a.release, length),
        }
    }

    fn levels(self, a: ClipAdsr) -> (f64, f64) {
        match self {
            Self::Attack => (0.0, attack_level(a)),
            Self::Decay => (1.0, a.sustain),
            Self::Release => (1.0, 0.0),
        }
    }

    pub(super) fn beats(self, a: &mut ClipAdsr) -> &mut f64 {
        match self {
            Self::Attack => &mut a.attack,
            Self::Decay => &mut a.decay,
            Self::Release => &mut a.release,
        }
    }

    /// The beats the other two stages leave to this one (ClipAdsrKit.cs:120-138).
    pub(super) fn room(self, a: ClipAdsr, length: f64) -> f64 {
        let others = match self {
            Self::Attack => a.decay + a.release,
            Self::Decay => a.attack + a.release,
            Self::Release => a.attack + a.decay,
        };
        (length - others).max(0.0)
    }

    pub(super) fn curve(self, a: &mut ClipAdsr) -> &mut f64 {
        match self {
            Self::Attack => &mut a.attack_curve,
            Self::Decay => &mut a.decay_curve,
            Self::Release => &mut a.release_curve,
        }
    }

    fn grip(self, a: ClipAdsr, length: f64) -> (f64, f64) {
        let (from, to) = self.span(a, length);
        let factor = |f| {
            let beat = from + (to - from) * f;
            if self == Self::Release {
                held_gain(a, beat)
            } else {
                release_gain(a, beat, length)
            }
        };
        let middle = factor(0.5);
        if middle > 0.01 {
            return (0.5, middle);
        }
        (1..16)
            .map(|i| {
                let f = f64::from(i) / 16.0;
                (f, factor(f))
            })
            .max_by(|(a, b), (c, d)| (a * b * (1.0 - a)).total_cmp(&(c * d * (1.0 - c))))
            .unwrap_or((0.5, middle))
    }

    fn bend(self, mut a: ClipAdsr, length: f64, delta: f64) -> ClipAdsr {
        let (at, factor) = self.grip(a, length);
        let (from, to) = self.levels(a);
        if (factor * (to - from)).abs() < 1e-4 {
            return a;
        }
        let curve = self.curve(&mut a);
        let progress = shaped(at, *curve) + delta / (factor * (to - from));
        let (mut lo, mut hi) = (-1.0, 1.0);
        for _ in 0..24 {
            let mid = (lo + hi) * 0.5;
            if shaped(at, mid) < progress {
                lo = mid;
            } else {
                hi = mid;
            }
        }
        *curve = (lo + hi) * 0.5;
        a
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Handle {
    Attack,
    DecaySustain,
    Release,
    Shared,
    Bend(Stage),
}

#[derive(Clone, Copy)]
pub(crate) struct AdsrFrame {
    pub(crate) rect: Rect,
    pub(crate) length: f64,
}

impl AdsrFrame {
    pub(crate) const MIN_WIDTH: f32 = 12.0;

    fn fit(self, a: ClipAdsr) -> ClipAdsr {
        fit(a, self.length)
    }

    /// The square or the dot under the pointer. The curve lines have no typed value.
    pub(super) fn handle_at(self, pos: Pos2, a: ClipAdsr) -> Option<Handle> {
        self.hit(pos, a, false, false)
    }

    pub(super) fn anchor(self, handle: Handle, a: ClipAdsr) -> Pos2 {
        let [attack, decay, release] = self.points(self.fit(a));
        match handle {
            Handle::Release => release,
            Handle::DecaySustain => decay,
            _ => attack,
        }
    }

    fn x(self, beat: f64) -> f32 {
        self.rect.left() + self.rect.width() * (beat / self.length) as f32
    }

    fn y(self, level: f64) -> f32 {
        self.rect.bottom() - self.rect.height() * level as f32
    }

    fn points(self, a: ClipAdsr) -> [Pos2; 3] {
        let attack = pos2(self.x(a.attack), self.y(attack_level(a)));
        let decay = pos2(self.x(a.attack + a.decay), self.y(a.sustain));
        let mut release = pos2(self.x(self.length - a.release), decay.y);
        if release.x == decay.x {
            // A fade at its maximum must still have a separate square to grab.
            let below = self.rect.bottom() - release.y;
            let above = release.y - self.rect.top();
            release.y += if below >= 8.0 || below >= above {
                below.min(8.0)
            } else {
                -above.min(8.0)
            };
        }
        [attack, decay, release]
    }

    pub(super) fn over_handle(self, pos: Pos2, adsr: ClipAdsr, alt: bool) -> bool {
        self.hit(pos, self.fit(adsr), alt, false).is_some()
    }

    fn hit(self, pos: Pos2, mut a: ClipAdsr, alt: bool, double: bool) -> Option<Handle> {
        if self.length <= 0.0 || self.rect.width() < Self::MIN_WIDTH || self.rect.height() <= 0.0 {
            return None;
        }
        let [attack, decay, release] = self.points(a);
        let near = |p: Pos2| (p.x - pos.x).abs() <= 6.0 && (p.y - pos.y).abs() <= 6.0;
        let attack_hit = near(attack);
        let decay_hit = near(decay);
        let release_distance = pos.distance_sq(release);
        if near(release)
            && (!attack_hit || release_distance < pos.distance_sq(attack))
            && (!decay_hit || release_distance < pos.distance_sq(decay))
        {
            return Some(Handle::Release);
        }
        match (attack_hit, decay_hit) {
            (true, true) => return Some(Handle::Shared),
            (_, true) => return Some(Handle::DecaySustain),
            (true, _) => return Some(Handle::Attack),
            _ => {}
        }
        if !alt && !double {
            return None;
        }
        let to_beat = |x| self.length * f64::from((x - self.rect.left()) / self.rect.width());
        let beat = to_beat(pos.x);
        if !(0.0..=self.length).contains(&beat) {
            return None;
        }
        let stage = if beat > self.length - a.release {
            Stage::Release
        } else if beat < a.attack {
            Stage::Attack
        } else if beat < a.attack + a.decay {
            Stage::Decay
        } else {
            return None;
        };
        let (from, to) = stage.span(a, self.length);
        let (low, high) = stage.levels(a);
        if (!alt && *stage.curve(&mut a) == 0.0)
            || (low - high).abs() * stage.grip(a, self.length).1 < 1e-4
        {
            return None;
        }
        let on_curve = |beat| {
            pos2(
                self.x(beat),
                self.y(f64::from(gain_at(a, beat, self.length))),
            )
        };
        if near(on_curve(from)) || near(on_curve(to)) {
            return None;
        }
        // A strongly bent curve can be almost vertical. Measure to the nearby line.
        let mut previous = on_curve(to_beat(pos.x - 6.0).clamp(from, to));
        for dx in -5..=6 {
            let point = on_curve(to_beat(pos.x + dx as f32).clamp(from, to));
            let segment = point - previous;
            let length_sq = segment.length_sq();
            if length_sq > 0.0 {
                let t = ((pos - previous).dot(segment) / length_sq).clamp(0.0, 1.0);
                if pos.distance_sq(previous + segment * t) <= 36.0 {
                    return Some(Handle::Bend(stage));
                }
            }
            previous = point;
        }
        None
    }

    fn move_handle(self, handle: Handle, mut a: ClipAdsr, delta: Vec2) -> ClipAdsr {
        let beat = f64::from(delta.x / self.rect.width()) * self.length;
        let level = -f64::from(delta.y / self.rect.height());
        match handle {
            Handle::Attack => {
                a.attack = (a.attack + beat).clamp(0.0, Stage::Attack.room(a, self.length));
            }
            Handle::DecaySustain => {
                a.decay = (a.decay + beat).clamp(0.0, Stage::Decay.room(a, self.length));
                a.sustain = (a.sustain + level).clamp(0.0, 1.0);
            }
            Handle::Release => {
                a.release = (a.release - beat).clamp(0.0, Stage::Release.room(a, self.length));
            }
            Handle::Bend(stage) => return stage.bend(a, self.length, level),
            Handle::Shared => {}
        }
        clear_empty_curves(a)
    }

    pub(crate) fn paint(
        self,
        painter: &Painter,
        edit: &AdsrInteraction,
        handles: bool,
        ink: Color32,
        bpm: f64,
    ) {
        let a = self.fit(edit.preview);
        if self.length <= 0.0 || self.rect.width() < Self::MIN_WIDTH || self.rect.height() <= 0.0 {
            return;
        }
        if handles || a != ClipAdsr::default() {
            let mut beats = vec![
                0.0,
                a.attack,
                a.attack + a.decay,
                self.length - a.release,
                self.length,
            ];
            for stage in [Stage::Attack, Stage::Decay, Stage::Release] {
                let (from, to) = stage.span(a, self.length);
                if to > from {
                    beats.extend((1..16).map(|i| from + (to - from) * f64::from(i) / 16.0));
                }
            }
            beats.sort_unstable_by(f64::total_cmp);
            let mut points: Vec<_> = beats
                .iter()
                .map(|beat| {
                    pos2(
                        self.x(*beat),
                        self.y(f64::from(gain_at(a, *beat, self.length))),
                    )
                })
                .collect();
            let accent = if let Some(Handle::Bend(stage)) = edit.hot {
                let (from, to) = stage.span(a, self.length);
                let stage_points = beats
                    .iter()
                    .zip(&points)
                    .filter_map(|(beat, point)| (from..=to).contains(beat).then_some(*point))
                    .collect();
                Some(stage_points)
            } else {
                None
            };
            points.push(pos2(self.x(self.length), self.rect.bottom()));
            painter.add(Shape::line(points, Stroke::new(1.2, ink)));
            if let Some(points) = accent {
                painter.add(Shape::line(points, Stroke::new(2.6, color(AMBER))));
            }
        }
        if handles || edit.owns_pointer {
            let [attack, decay, release] = self.points(a);
            let ink_for = |handle| {
                if edit.hot == Some(handle)
                    || (edit.hot == Some(Handle::Shared) && handle != Handle::Release)
                {
                    color(AMBER)
                } else {
                    ink
                }
            };
            painter.rect_filled(
                Rect::from_center_size(release, vec2(7.0, 7.0)),
                0.0,
                ink_for(Handle::Release),
            );
            painter.circle_filled(decay, 4.0, ink_for(Handle::DecaySustain));
            painter.rect_filled(
                Rect::from_center_size(attack, vec2(7.0, 7.0)),
                0.0,
                ink_for(Handle::Attack),
            );
        }
        if let Some(handle) = edit.held {
            let text = handle.readout(a, bpm);
            let clip = painter.clip_rect().intersect(self.rect);
            // WaveChip.cs:20,27
            let hot = role("AccentBright");
            let label = painter.layout_no_wrap(text, FontId::monospace(10.0), hot);
            let size = label.size() + vec2(8.0, 4.0);
            if size.x <= clip.width() && size.y <= clip.height() {
                let origin = pos2(clip.left() + 2.0, clip.top() + 2.0).min(clip.max - size);
                let chip = Rect::from_min_size(origin, size);
                painter.rect_filled(chip, 3.0, role("AccentSubtle"));
                painter.galley(origin + vec2(4.0, 2.0), label, hot);
            }
        }
    }
}

impl Handle {
    fn readout(self, mut adsr: ClipAdsr, bpm: f64) -> String {
        let time = |beats: f64| time_text(beats * 60.0 / bpm.max(1.0));
        match self {
            Self::Attack => format!("Attack {}", time(adsr.attack)),
            Self::DecaySustain => format!(
                "Decay {} · Sustain {}",
                time(adsr.decay),
                level_text(adsr.sustain)
            ),
            Self::Release => format!("Release {}", time(adsr.release)),
            Self::Bend(stage) => {
                format!("{stage:?} curve {}", curve_text(*stage.curve(&mut adsr)))
            }
            Self::Shared => String::new(),
        }
    }
}

pub(crate) fn clear_empty_curves(mut adsr: ClipAdsr) -> ClipAdsr {
    if adsr.attack == 0.0 {
        adsr.attack_curve = 0.0;
    }
    if adsr.decay == 0.0 {
        adsr.decay_curve = 0.0;
    }
    if adsr.release == 0.0 {
        adsr.release_curve = 0.0;
    }
    adsr
}

#[derive(Clone, Copy)]
pub(crate) struct AdsrDrag {
    clip: ClipId,
    stamp: Stamp,
    handle: Handle,
    press: Pos2,
    preview: Option<ClipAdsr>,
}

impl AdsrDrag {
    pub(super) fn draft(self) -> Option<(ClipId, Stamp, ClipAdsr)> {
        Some((self.clip, self.stamp, self.preview?))
    }
}

#[derive(Clone, PartialEq)]
pub(crate) enum EditorShape {
    Adsr(ClipAdsr),
    Volume(std::sync::Arc<[ndms_session::ClipEnvelopePoint]>),
}

#[derive(Clone, PartialEq)]
struct EditorPreview {
    clip: ClipId,
    stamp: Stamp,
    shape: EditorShape,
    viewport: ViewportId,
    press: Pos2,
}

pub(super) fn publish_editor_preview(ctx: &Context, draft: Option<(ClipId, Stamp, EditorShape)>) {
    let id = Id::new("clip-editor-shape-preview");
    let value = draft.and_then(|(clip, stamp, shape)| {
        Some(EditorPreview {
            clip,
            stamp,
            shape,
            viewport: ctx.viewport_id(),
            press: ctx.input(|input| input.pointer.press_origin())?,
        })
    });
    let changed = ctx.data_mut(|data| {
        if data.get_temp::<EditorPreview>(id) == value {
            return false;
        }
        if let Some(value) = value {
            data.insert_temp(id, value);
        } else {
            data.remove::<EditorPreview>(id);
        }
        true
    });
    if changed {
        ctx.request_repaint_of(ViewportId::ROOT);
    }
}

pub(crate) fn editor_preview(ctx: &Context, clip: ClipId, stamp: Stamp) -> Option<EditorShape> {
    let draft =
        ctx.data(|data| data.get_temp::<EditorPreview>(Id::new("clip-editor-shape-preview")))?;
    if (draft.clip, draft.stamp) != (clip, stamp)
        || !ctx.input_for(draft.viewport, |input| {
            input.focused
                && !input.key_pressed(Key::Escape)
                && input.pointer.primary_down()
                && input.pointer.press_origin() == Some(draft.press)
                && !input.pointer.button_pressed(PointerButton::Primary)
        })
    {
        return None;
    }
    Some(draft.shape)
}

pub(crate) struct AdsrInteraction {
    pub(crate) preview: ClipAdsr,
    pub(crate) commit: Option<ClipAdsr>,
    pub(crate) owns_pointer: bool,
    hot: Option<Handle>,
    held: Option<Handle>,
}

impl AdsrInteraction {
    pub(crate) fn cursor(&self) -> Option<CursorIcon> {
        Some(match self.hot? {
            Handle::Bend(_) => CursorIcon::ResizeVertical,
            _ if self.held.is_some() => CursorIcon::Grabbing,
            _ => CursorIcon::Grab,
        })
    }

    pub(crate) fn idle(adsr: ClipAdsr) -> Self {
        Self {
            preview: adsr,
            commit: None,
            owns_pointer: false,
            hot: None,
            held: None,
        }
    }
}

pub(super) fn primary_release(response: &Response) -> Option<(Pos2, Modifiers)> {
    let (pos, modifiers) = response.ctx.input(|input| {
        input.raw.events.iter().find_map(|event| match *event {
            Event::PointerButton {
                pos,
                button: PointerButton::Primary,
                pressed: false,
                modifiers,
            } => Some((pos, modifiers)),
            _ => None,
        })
    })?;
    let local = response.ctx.layer_transform_from_global(response.layer_id);
    Some((local.map_or(pos, |transform| transform * pos), modifiers))
}

pub(crate) fn adsr_interaction(
    response: &Response,
    drag: &mut Option<AdsrDrag>,
    (clip, stamp): (ClipId, Stamp),
    frame: AdsrFrame,
    authored: ClipAdsr,
) -> AdsrInteraction {
    let mut result = AdsrInteraction::idle(authored);
    let a = frame.fit(authored);
    let (alt, escaped, focused, origin) = response.ctx.input(|i| {
        (
            i.modifiers.alt,
            i.key_pressed(Key::Escape),
            i.focused,
            i.pointer.press_origin(),
        )
    });
    if drag.as_ref().is_some_and(|d| d.stamp != stamp) {
        *drag = None;
    }
    let double = response.double_clicked_by(PointerButton::Primary);
    let active = |d: &AdsrDrag| d.clip == clip && d.stamp == stamp;
    if escaped || !focused {
        result.owns_pointer = drag.as_ref().is_some_and(active);
        if result.owns_pointer {
            *drag = None;
        }
        return result;
    }

    let released = response.drag_stopped_by(PointerButton::Primary);
    let pointer = if released || double {
        primary_release(response).map(|(pos, _)| pos)
    } else {
        response.interact_pointer_pos().or(response.hover_pos())
    };
    result.hot = pointer.and_then(|pos| frame.hit(pos, a, alt, double));
    if let Some(hot) = result
        .hot
        .filter(|hot| double && (!alt || matches!(hot, Handle::Bend(_))))
    {
        let next = reset(hot, a);
        result.preview = next;
        result.commit = (next != authored).then_some(next);
        result.owns_pointer = true;
        return result;
    }

    if response.drag_started_by(PointerButton::Primary)
        && let Some(press) = origin
        && let Some(handle) = frame.hit(press, a, alt, false)
    {
        *drag = Some(AdsrDrag {
            clip,
            stamp,
            handle,
            press,
            preview: None,
        });
    }
    if let Some(held) = drag.as_mut().filter(|d| active(d)) {
        result.owns_pointer = true;
        if let Some(pointer) = pointer {
            let delta = pointer - held.press;
            if held.handle == Handle::Shared {
                held.handle = if delta.y.abs() > delta.x.abs() {
                    Handle::DecaySustain
                } else {
                    Handle::Attack
                };
            }
            result.hot = Some(held.handle);
            if !released && held.handle != Handle::Shared {
                result.held = Some(held.handle);
            }
            if delta != Vec2::ZERO && (!matches!(held.handle, Handle::Bend(_)) || delta.y != 0.0) {
                result.preview = frame.move_handle(held.handle, a, delta);
            }
            held.preview = (result.preview != authored).then_some(result.preview);
        }
        if released {
            result.commit = (result.preview != authored).then_some(result.preview);
            *drag = None;
        }
    }
    if let Some(cursor) = result.cursor() {
        if result.held.is_some() {
            response.ctx.set_cursor_icon(cursor);
        } else {
            response.clone().on_hover_cursor(cursor);
        }
        result.owns_pointer |= response.clicked_by(PointerButton::Primary);
    }
    result
}
