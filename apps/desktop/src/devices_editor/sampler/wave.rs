// SPDX-License-Identifier: AGPL-3.0-only
// Copyright (c) 2026 Nota DAW Team and contributors. See AUTHORS and LICENSES/.

use crate::settings::loc;
use eframe::egui::{self, Align2, FontId, PointerButton, Rect, Sense, Stroke, Ui};
use ndms_session::{DeviceId, Stamp};

use super::{graph_entry, source::Sample};
use crate::{
    editor::note_name,
    mixer::parse_parameter_quantity,
    theme::{self, role},
};

pub(super) const HEIGHT: f32 = 116.0;
pub(super) const MARKERS: [(&str, usize); 4] =
    [("Start", 4), ("End", 5), ("Loop start", 8), ("Loop end", 9)];

#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) struct Bounds(pub(super) [usize; 4]);

impl Bounds {
    pub(super) fn new(fractions: [f64; 4], frames: usize) -> Self {
        let [a, b, c, d] = fractions.map(|v| (v * frames as f64).round() as usize);
        let a = a.min(frames - 1);
        let b = b.clamp(a + 1, frames);
        let c = c.clamp(a, b - 1);
        let d = d.clamp(c + 1, b);
        Self([a, b, c, d])
    }

    pub(super) fn limits(self, marker: usize, frames: usize) -> std::ops::RangeInclusive<usize> {
        let [a, b, c, d] = self.0;
        match marker {
            0 => 0..=b - 1,
            1 => a + 1..=frames,
            2 => a..=d - 1,
            _ => c + 1..=b,
        }
    }

    pub(super) fn at(self, marker: usize, frame: usize, frames: usize) -> Self {
        let mut values = self.0;
        let limits = self.limits(marker, frames);
        values[marker] = frame.clamp(*limits.start(), *limits.end());
        self.with_range(values[0], values[1])
            .with_loop(values[2], values[3])
    }

    pub(super) fn with_range(self, a: usize, b: usize) -> Self {
        let c = self.0[2].clamp(a, b - 1);
        let d = self.0[3].clamp(c + 1, b);
        Self([a, b, c, d])
    }

    fn with_loop(self, c: usize, d: usize) -> Self {
        let [a, b, _, _] = self.0;
        let c = c.clamp(a, b - 1);
        Self([a, b, c, d.clamp(c + 1, b)])
    }
}

#[derive(Clone, Copy)]
struct View {
    start: f64,
    span: f64,
}

impl Default for View {
    fn default() -> Self {
        Self {
            start: 0.0,
            span: 1.0,
        }
    }
}

impl View {
    /// Closes in on a played range that leaves much of the file out (SamplerViews.cs:69-81).
    fn focus(range: [usize; 2], frames: usize) -> Self {
        let [start, end] = range.map(|frame| frame as f64 / frames as f64);
        let played = end - start;
        if played <= 1e-4 || played >= 0.86 {
            return Self::default();
        }
        let span = (played / 0.86).clamp(1.0 / 128.0, 1.0);
        Self {
            start: (start - (span - played) * 0.5).clamp(0.0, 1.0 - span),
            span,
        }
    }

    fn zoom(&mut self, factor: f64, pivot: f64) {
        let span = (self.span * factor).clamp(1.0 / 128.0, 1.0);
        self.start = (self.start + (self.span - span) * pivot).clamp(0.0, 1.0 - span);
        self.span = span;
    }

    fn thumb(self, track: Rect) -> Rect {
        let width = (track.width() * self.span as f32).max(20.);
        let fraction = if self.span < 1. {
            self.start / (1. - self.span)
        } else {
            0.
        };
        let x = track.left() + fraction as f32 * (track.width() - width);
        Rect::from_min_size(
            egui::pos2(x, track.top()),
            egui::vec2(width, track.height()),
        )
    }

    fn jump(&mut self, track: Rect, x: f32) {
        let thumb = self.thumb(track);
        if x < thumb.left() - 3. || x > thumb.right() + 3. {
            let travel = (track.width() - thumb.width()).max(1.);
            let fraction = (x - track.left() - thumb.width() * 0.5) / travel;
            self.start = f64::from(fraction.clamp(0., 1.)) * (1. - self.span);
        }
    }
}

#[derive(Clone, Copy)]
enum Marker {
    Edge(usize),
    Cut(usize),
    Warp(usize),
}

#[derive(Clone, Copy)]
struct Drag {
    stamp: Stamp,
    marker: Marker,
    frame: usize,
}

pub(super) struct Wave<'a> {
    pub(super) sample: &'a Sample,
    pub(super) bounds: Bounds,
    pub(super) looping: bool,
    pub(super) crossfade: f64,
    pub(super) slices: Option<&'a super::SamplerProgram>,
    pub(super) warps: Option<&'a [[f64; 2]]>,
    pub(super) playhead: Option<f32>,
    pub(super) device: DeviceId,
    /// What stands beside the zoom buttons, such as the root.
    pub(super) caption: String,
}

pub(super) enum Change {
    /// The pointer still holds these points.
    Held(Bounds),
    Bounds(Bounds),
    Cut {
        index: usize,
        frame: Option<usize>,
    },
    InsertCut(usize),
    Audition(usize),
    Warp {
        index: usize,
        frame: usize,
    },
    InsertWarp(usize),
    RemoveWarp(usize),
}

pub(super) fn show(ui: &mut Ui, stamp: Stamp, wave: Wave<'_>) -> Option<Change> {
    let n = wave.sample.frames();
    let cuts = wave.slices.map_or(&[][..], |program| program.cuts());
    let warps = wave.warps.unwrap_or_default();
    let id = ui.id().with("sampler-wave");
    let (rect, response) = ui.allocate_exact_size(
        egui::vec2(ui.available_width().max(1.0), HEIGHT),
        Sense::click_and_drag(),
    );
    let mut view = ui
        .data(|data| data.get_temp::<View>(id))
        .unwrap_or_else(|| View::focus([wave.bounds.0[0], wave.bounds.0[1]], n));
    let track = Rect::from_x_y_ranges(
        rect.left() + 6.0..=rect.right() - 6.0,
        rect.bottom() - 7.0..=rect.bottom() - 2.0,
    );
    let in_bar =
        |pos: egui::Pos2| view.span < 0.999 && rect.width() > 40. && pos.y >= rect.bottom() - 10.;
    let over_bar = response.hover_pos().is_some_and(in_bar);
    let response = if over_bar {
        response
            .on_hover_cursor(egui::CursorIcon::Grab)
            .on_hover_text("Drag sideways to pan or vertically to zoom. Double-click to fit.")
    } else {
        response.on_hover_text(
            "Drag a handle to move it. Double-click to reset a handle or add or remove a marker. Middle-drag to zoom and pan. Scroll to zoom, Shift-scroll to pan.",
        )
    };
    let bar_key = id.with("scrollbar");
    let mut bar_drag = ui
        .data(|data| data.get_temp::<(Stamp, View, egui::Pos2)>(bar_key))
        .filter(|(at, ..)| *at == stamp && response.dragged_by(PointerButton::Primary));
    if response.drag_started_by(PointerButton::Primary)
        && let Some(origin) = ui.input(|input| input.pointer.press_origin())
        && in_bar(origin)
    {
        view.jump(track, origin.x);
        bar_drag = Some((stamp, view, origin));
    }
    ui.data_mut(|data| {
        if let Some(drag) = bar_drag {
            data.insert_temp(bar_key, drag);
        } else {
            data.remove::<(Stamp, View, egui::Pos2)>(bar_key);
        }
    });
    if let Some((_, initial, origin)) = bar_drag
        && let Some(pos) = response.interact_pointer_pos()
    {
        view.span =
            (initial.span * (f64::from(pos.y - origin.y) * 0.012).exp()).clamp(1. / 128., 1.);
        let travel = (track.width() - view.thumb(track).width()).max(1.);
        let pan = f64::from((pos.x - origin.x) / travel) * (1. - view.span);
        view.start =
            (initial.start + (initial.span - view.span) * 0.5 + pan).clamp(0., 1. - view.span);
    } else if over_bar
        && response.clicked_by(PointerButton::Primary)
        && let Some(pos) = response.interact_pointer_pos()
    {
        if waveform_double_click(ui, bar_key, stamp, pos) {
            view = View::default();
        } else {
            view.jump(track, pos.x);
        }
    } else if response.dragged_by(PointerButton::Middle) {
        let key = id.with("pan");
        if response.drag_started_by(PointerButton::Middle)
            && let Some(origin) = ui.input(|input| input.pointer.press_origin())
        {
            ui.data_mut(|data| data.insert_temp(key, (stamp, view, origin)));
        }
        if let Some((at, initial, origin)) =
            ui.data(|data| data.get_temp::<(Stamp, View, egui::Pos2)>(key))
            && at == stamp
            && let Some(pos) = response.interact_pointer_pos()
        {
            let fraction = |x: f32| f64::from(((x - rect.left()) / rect.width()).clamp(0., 1.));
            let anchor = initial.start + fraction(origin.x) * initial.span;
            let zoom = (f64::from(pos.y - origin.y) * 0.012).exp();
            view.span = (initial.span * zoom).clamp(1. / 128., 1.);
            view.start = (anchor - fraction(pos.x) * view.span).clamp(0., 1. - view.span);
        }
    } else if response.hovered() {
        let (scroll, shift, zoom) = ui.input(|input| {
            (
                input.smooth_scroll_delta,
                input.modifiers.shift,
                input.zoom_delta(),
            )
        });
        let pivot = response.hover_pos().map_or(0.5, |pos| {
            ((pos.x - rect.left()) / rect.width()).clamp(0.0, 1.0) as f64
        });
        let vertical = if shift { 0.0 } else { scroll.y };
        view.zoom(
            (-f64::from(vertical) * 0.009).exp() / f64::from(zoom),
            pivot,
        );
        let pan = scroll.x + if shift { scroll.y } else { 0.0 };
        view.start =
            (view.start - f64::from(pan / rect.width()) * view.span).clamp(0.0, 1.0 - view.span);
        if scroll != egui::Vec2::ZERO {
            ui.input_mut(|input| input.smooth_scroll_delta = egui::Vec2::ZERO);
        }
    }
    let zoom_label = (view.span < 0.999 && rect.width() > 120.).then(|| {
        let x = if wave.slices.is_some() {
            rect.right() - 34.
        } else {
            rect.center().x
        };
        Rect::from_center_size(egui::pos2(x, rect.bottom() - 16.), egui::vec2(66., 12.))
    });
    let over_reset = |pos| zoom_label.is_some_and(|label| label.contains(pos));
    let x = |frame: f64| {
        rect.left() + ((frame / n as f64 - view.start) / view.span) as f32 * rect.width()
    };
    let frame_at = |px: f32| {
        ((view.start + ((px - rect.left()) / rect.width()) as f64 * view.span) * n as f64).round()
            as usize
    };
    let closest_cut = |px: f32| {
        cuts.iter()
            .enumerate()
            .filter_map(|(i, cut)| {
                let frame = cut.unsigned_abs() as usize;
                if frame <= wave.bounds.0[0] || frame >= wave.bounds.0[1] {
                    return None;
                }
                let distance = (x(cut.abs() as f64) - px).abs();
                (distance <= 8.0).then_some((i, distance))
            })
            .min_by(|a, b| a.1.total_cmp(&b.1))
            .map(|(i, _)| i)
    };
    let closest_warp = |px: f32| {
        warps
            .iter()
            .enumerate()
            .map(|(i, m)| (i, (x(m[0]) - px).abs()))
            .filter(|(_, distance)| *distance < 7.)
            .min_by(|a, b| a.1.total_cmp(&b.1))
            .map(|(i, _)| i)
    };
    let marker_at = |pos: egui::Pos2| {
        let warp = closest_warp(pos.x).map(Marker::Warp);
        if pos.y <= rect.top() + 18. && warp.is_some() {
            return warp;
        }
        let markers = if wave.looping && pos.y >= rect.center().y {
            2..4
        } else {
            0..2
        };
        let edge = markers
            .filter_map(|i| {
                let distance = (x(wave.bounds.0[i] as f64) - pos.x).abs();
                (distance <= 10.0).then_some((i, distance))
            })
            .min_by(|a, b| a.1.total_cmp(&b.1));
        if let Some(cut) = closest_cut(pos.x)
            && edge.is_none_or(|(_, distance)| (x(cuts[cut].abs() as f64) - pos.x).abs() < distance)
        {
            return Some(Marker::Cut(cut));
        }
        edge.map(|(i, _)| Marker::Edge(i)).or(warp)
    };
    if let Some(change) = type_marker(
        ui,
        stamp,
        &wave,
        &response,
        |pos| {
            (!over_bar && !over_reset(pos))
                .then(|| marker_at(pos))
                .flatten()
        },
        x,
    ) {
        return Some(change);
    }
    let drag_id = id.with("drag");
    let mut drag = ui
        .data(|data| data.get_temp::<Drag>(drag_id))
        .filter(|drag| drag.stamp == stamp);
    if response.drag_started_by(PointerButton::Primary)
        && bar_drag.is_none()
        && let Some(origin) = ui.input(|input| input.pointer.press_origin())
        && !over_reset(origin)
        && let Some(marker) = marker_at(origin)
    {
        drag = Some(Drag {
            stamp,
            marker,
            frame: frame_at(origin.x).min(n),
        });
    }
    let mut edit = None;
    let mut display = wave.sample.window.draft.unwrap_or(wave.bounds);
    if let Some(mut gesture) = drag
        && !ui.input(|input| {
            input
                .events
                .iter()
                .any(|event| matches!(event, egui::Event::PointerGone))
        })
        && (response.dragged_by(PointerButton::Primary)
            || response.drag_stopped_by(PointerButton::Primary))
    {
        if let Some(pos) = ui.input(|input| input.pointer.latest_pos()) {
            gesture.frame = frame_at(pos.x).min(n);
        }
        if let Marker::Edge(marker) = gesture.marker {
            display = wave.bounds.at(marker, gesture.frame, n);
        }
        if response.drag_stopped_by(PointerButton::Primary) {
            edit = match gesture.marker {
                Marker::Edge(_) => (display != wave.bounds).then_some(Change::Bounds(display)),
                Marker::Cut(index) => Some(Change::Cut {
                    index,
                    frame: Some(gesture.frame),
                }),
                Marker::Warp(index) => Some(Change::Warp {
                    index,
                    frame: gesture.frame,
                }),
            };
            drag = None;
        } else {
            edit = (display != wave.bounds).then_some(Change::Held(display));
            drag = Some(gesture);
        }
    } else {
        drag = None;
    }
    let mut reset_view = false;
    if !over_bar && let Some(pos) = response.interact_pointer_pos() {
        if response.secondary_clicked() {
            edit = closest_cut(pos.x)
                .map(|index| Change::Cut { index, frame: None })
                .or_else(|| closest_warp(pos.x).map(Change::RemoveWarp));
        } else if response.clicked_by(PointerButton::Primary) && over_reset(pos) {
            reset_view = true;
        } else if response.clicked_by(PointerButton::Primary) {
            let double = waveform_double_click(ui, id, stamp, pos);
            let alt = ui.input(|i| i.modifiers.alt);
            let frame = frame_at(pos.x).min(n);
            edit = match marker_at(pos) {
                Some(Marker::Edge(i)) if double => {
                    let value = wave.bounds.at(i, if i % 2 == 0 { 0 } else { n }, n);
                    (value != wave.bounds).then_some(Change::Bounds(value))
                }
                Some(Marker::Cut(index)) if double => Some(Change::Cut { index, frame: None }),
                Some(Marker::Warp(index)) if double || alt => Some(Change::RemoveWarp(index)),
                None if double && wave.slices.is_some() => Some(Change::InsertCut(frame)),
                None if double && wave.warps.is_some() && n > 1 => Some(Change::InsertWarp(frame)),
                None if wave.slices.is_some() => Some(Change::Audition(frame)),
                None if double => {
                    reset_view = true;
                    None
                }
                _ => None,
            };
        }
    }
    ui.data_mut(|data| {
        if let Some(drag) = drag {
            data.insert_temp(drag_id, drag);
        } else {
            data.remove::<Drag>(drag_id);
        }
    });

    let painter = ui.painter().with_clip_rect(rect.intersect(ui.clip_rect()));
    let y = rect.center().y;
    // SamplerViews.cs:215-605 and SamplerSliceWave.cs:340-466.
    painter.rect_filled(rect, 3.0, role("BgSunken"));
    let range = |start: f64, end: f64| {
        Rect::from_x_y_ranges(x(start)..=x(end), rect.y_range()).intersect(rect)
    };
    painter.rect_filled(
        range(display.0[0] as f64, display.0[1] as f64),
        0.0,
        role("VizInk").gamma_multiply_u8(if wave.slices.is_some() { 0x0C } else { 0x14 }),
    );
    if wave.looping {
        painter.rect_filled(
            range(display.0[2] as f64, display.0[3] as f64),
            0.0,
            role("Accent").gamma_multiply_u8(0x1C),
        );
        let fade =
            (wave.crossfade * wave.sample.rate()).min((display.0[3] - display.0[2]) as f64 * 0.5);
        if fade > 0.0 {
            painter.rect_filled(
                range(display.0[3] as f64 - fade, display.0[3] as f64),
                0.0,
                role("Accent").gamma_multiply_u8(0x30),
            );
        }
    }
    painter.hline(rect.x_range(), y, Stroke::new(1.0, role("VizGrid")));
    let ink = role("VizInk");
    let columns = rect.width().ceil().clamp(1.0, 2048.0) as usize;
    for column in 0..columns {
        let left = rect.left() + rect.width() * column as f32 / columns as f32;
        let right = rect.left() + rect.width() * (column + 1) as f32 / columns as f32;
        let start = frame_at(left);
        let [low, high] = wave.sample.peaks(start, frame_at(right));
        let active = (display.0[0]..display.0[1]).contains(&start);
        let height = rect.height() * 0.39;
        painter.vline(
            left,
            y - high.clamp(-1.0, 1.0) * height..=y - low.clamp(-1.0, 1.0) * height,
            Stroke::new(
                1.0,
                ink.gamma_multiply_u8(if active {
                    0xA6
                } else if wave.slices.is_some() {
                    0x38
                } else {
                    0x40
                }),
            ),
        );
    }
    // SamplerViews.cs:585-597 and SamplerSliceWave.cs:388-391.
    let hot_edge = drag.map(|drag| drag.marker).or_else(|| {
        response
            .hover_pos()
            .filter(|&pos| wave.slices.is_some() && !over_bar && !over_reset(pos))
            .and_then(marker_at)
    });
    for (i, &frame) in display
        .0
        .iter()
        .enumerate()
        .take(if wave.looping { 4 } else { 2 })
    {
        let px = x(frame as f64);
        if px < rect.left() || px > rect.right() {
            continue;
        }
        let hot = matches!(hot_edge, Some(Marker::Edge(edge)) if edge == i);
        let color = role(if i < 2 && !hot {
            "TextSecondary"
        } else {
            "AccentBright"
        });
        let line = color.gamma_multiply_u8(if i < 2 { 0xFF } else { 0xB0 });
        painter.vline(px, rect.y_range(), Stroke::new(1.2, line));
        if wave.slices.is_some() {
            continue;
        }
        let (py, align) = if i < 2 {
            (
                rect.top() + 3.0,
                if i == 0 {
                    Align2::LEFT_TOP
                } else {
                    Align2::RIGHT_TOP
                },
            )
        } else {
            (
                rect.bottom() - if view.span < 0.999 { 11.0 } else { 3.0 },
                if i == 2 {
                    Align2::LEFT_BOTTOM
                } else {
                    Align2::RIGHT_BOTTOM
                },
            )
        };
        painter.text(
            egui::pos2(px + if i % 2 == 0 { 4.0 } else { -4.0 }, py),
            align,
            MARKERS[i].0,
            FontId::proportional(10.0),
            color,
        );
    }
    let hover = response
        .hover_pos()
        .filter(|&pos| !over_bar && !over_reset(pos));
    let preview = wave
        .slices
        .filter(|_| display.0[..2] != wave.bounds.0[..2])
        .and_then(|program| super::slicing::preview_grid(ui, wave.sample, program, display));
    let slices = preview.as_ref().or(wave.slices);
    let cuts = slices.map_or(&[][..], |program| program.cuts());
    let hot_cut = hover
        .filter(|_| preview.is_none())
        .and_then(|pos| closest_cut(pos.x));
    for (index, cut) in cuts.iter().enumerate() {
        if cut.unsigned_abs() <= display.0[0] as u64 || cut.unsigned_abs() >= display.0[1] as u64 {
            continue;
        }
        let frame = drag
            .filter(|drag| matches!(drag.marker, Marker::Cut(i) if i == index))
            .map_or(cut.abs() as f64, |drag| drag.frame as f64);
        let px = x(frame);
        let hot = hot_cut == Some(index)
            || drag.is_some_and(|d| matches!(d.marker, Marker::Cut(i) if i == index));
        let color = if hot {
            role("AccentBright")
        } else if *cut > 0 {
            role("TextPrimary")
        } else {
            role("TextTertiary")
        };
        painter.vline(
            px,
            rect.y_range(),
            Stroke::new(if hot { 1.8 } else { 1. }, color),
        );
        painter.rect_filled(
            Rect::from_center_size(egui::pos2(px, rect.top() + 6.), egui::vec2(7., 9.)),
            1.5,
            if hot || *cut > 0 {
                color
            } else {
                role("TextSecondary")
            },
        );
    }
    if let Some(program) = slices {
        let mut info = None;
        let mut count = 0;
        let mut last = 0;
        for (note, region) in program.slice_regions(display.0[0]..display.0[1]) {
            count += 1;
            last = usize::from(note);
            let left = x(region.start as f64).max(rect.left());
            let right = x(region.end as f64).min(rect.right());
            let active = hover.is_some_and(|pos| region.contains(&frame_at(pos.x)));
            let name = note_name(note);
            if active {
                info = Some(format!(
                    "{name} · {:.3}–{:.3} s",
                    region.start as f64 / wave.sample.rate(),
                    region.end as f64 / wave.sample.rate()
                ));
            }
            if right - left >= 22. {
                painter.text(
                    egui::pos2(left + 5., rect.top() + 2.),
                    Align2::LEFT_TOP,
                    name,
                    FontId::monospace(8.),
                    role(if active {
                        "AccentBright"
                    } else {
                        "TextPrimary"
                    }),
                );
            }
        }
        let info = info.unwrap_or_else(|| {
            format!(
                "{count} · {}–{}",
                note_name((last + 1 - count) as u8),
                note_name(last as u8)
            )
        });
        let bottom = if zoom_label.is_some() && rect.width() < 188. {
            24.
        } else if view.span < 0.999 {
            11.
        } else {
            2.
        };
        painter.text(
            rect.left_bottom() + egui::vec2(4., -bottom),
            Align2::LEFT_BOTTOM,
            info,
            FontId::monospace(9.),
            role("TextSecondary"),
        );
    }
    let hot_warp = hover.and_then(|pos| closest_warp(pos.x));
    let teal = role("Teal");
    for (index, &[frame, beat]) in warps.iter().enumerate() {
        let frame = drag
            .filter(|drag| matches!(drag.marker, Marker::Warp(i) if i == index))
            .map_or(frame, |drag| drag.frame as f64);
        let px = x(frame);
        let hot = hot_warp == Some(index)
            || drag.is_some_and(|d| matches!(d.marker, Marker::Warp(i) if i == index));
        painter.vline(
            px,
            rect.top() + 19.0..=rect.bottom(),
            Stroke::new(1.0, teal.gamma_multiply_u8(if hot { 0xFF } else { 0x90 })),
        );
        let pin = if hot { role("AccentBright") } else { teal };
        painter.circle_filled(egui::pos2(px, rect.top() + 16.), 3.0, pin);
        if (rect.left()..=rect.right()).contains(&px) && (index % 2 == 0 || hot) {
            let label = format!("{:.1}", beat + 1.);
            let align = if px > rect.center().x {
                Align2::RIGHT_TOP
            } else {
                Align2::LEFT_TOP
            };
            painter.text(
                egui::pos2(px, rect.top() + 20.),
                align,
                label.trim_end_matches(".0"),
                FontId::monospace(9.),
                if hot { role("TextPrimary") } else { teal },
            );
        }
    }
    if let Some(position) = wave
        .playhead
        .filter(|position| (0.0..=1.0).contains(position))
    {
        let ink = role(if wave.slices.is_some() {
            "Accent"
        } else {
            "TextPrimary"
        });
        painter.vline(
            x(f64::from(position) * n as f64),
            rect.y_range(),
            Stroke::new(1.5, ink),
        );
    }

    if let Some(label) = zoom_label {
        painter.rect_filled(label, 2., role("BgSunken"));
        painter.text(
            label.center(),
            Align2::CENTER_CENTER,
            format!("{:.1}× · Fit", view.span.recip()),
            FontId::monospace(9.),
            role("AccentBright"),
        );
    }
    if view.span < 0.999 && rect.width() > 40. {
        let ink = if over_bar || bar_drag.is_some() {
            role("AccentBright").gamma_multiply_u8(0xCC)
        } else {
            role("TextSecondary").gamma_multiply_u8(0x80)
        };
        painter.rect_filled(track, 2., role("TextTertiary").gamma_multiply_u8(0x20));
        painter.rect_filled(view.thumb(track), 2., ink);
    }
    ui.horizontal_wrapped(|ui| {
        if ui.button(loc("Zoom in")).clicked() {
            view.zoom(0.5, 0.5);
        }
        if ui.button(loc("Zoom out")).clicked() {
            view.zoom(2.0, 0.5);
        }
        if ui.button(loc("Fit")).clicked() || reset_view {
            view = View::default();
        }
        ui.label(theme::secondary(&wave.caption));
    });
    ui.scope(|ui| {
        ui.spacing_mut().slider_width = (ui.available_width() * 0.5).clamp(35.0, 100.0);
        ui.add_enabled(
            view.span < 1.0,
            egui::Slider::new(&mut view.start, 0.0..=1.0 - view.span)
                .text("Pan")
                .show_value(false),
        );
    });
    ui.small(format!(
        "{:.3}–{:.3} s",
        view.start * n as f64 / wave.sample.rate(),
        (view.start + view.span) * n as f64 / wave.sample.rate()
    ));
    ui.data_mut(|data| data.insert_temp(id, view));
    edit
}

/// Option-click or the menu of a marker types where it sits, in seconds into the file.
fn type_marker(
    ui: &mut Ui,
    stamp: Stamp,
    wave: &Wave<'_>,
    response: &egui::Response,
    marker_at: impl Fn(egui::Pos2) -> Option<Marker>,
    x: impl Fn(f64) -> f32,
) -> Option<Change> {
    let (n, rate) = (wave.sample.frames(), wave.sample.rate());
    let shown = if wave.looping { 4 } else { 2 };
    let fields: Vec<_> = MARKERS[..shown]
        .iter()
        .zip(wave.bounds.0)
        .map(|(&(label, _), frame)| graph_entry::Field {
            label,
            center: egui::pos2(x(frame as f64), response.rect.top() + 14.0),
            initial: format!("{:.3} s", frame as f64 / rate),
        })
        .collect();
    let hit = response
        .interact_pointer_pos()
        .and_then(marker_at)
        .and_then(|marker| match marker {
            Marker::Edge(index) => Some(index),
            _ => None,
        });
    let mut moved = None;
    let owner = (wave.device, stamp);
    let rect = response.rect;
    graph_entry::show(ui, response, owner, rect, &fields, hit, |index, edit| {
        let frame = match edit {
            graph_entry::Edit::Reset => index % 2 * n,
            graph_entry::Edit::Type(text) => match parse_parameter_quantity(text, "s") {
                Some(seconds) => (seconds.max(0.0) * rate).round() as usize,
                None => return false,
            },
        };
        let next = wave.bounds.at(index, frame, n);
        moved = (next != wave.bounds).then_some(Change::Bounds(next));
        moved.is_some()
    });
    moved
}

fn waveform_double_click(ui: &Ui, id: egui::Id, stamp: Stamp, pos: egui::Pos2) -> bool {
    let now = ui.input(|input| input.time);
    let options = ui.ctx().options(|o| o.input_options);
    let key = id.with("last-wave-click");
    ui.data_mut(|data| {
        let previous = data.get_temp::<(Stamp, egui::Pos2, f64)>(key);
        if previous.is_some_and(|(at, origin, time)| {
            at == stamp
                && now - time < options.max_double_click_delay
                && origin.distance(pos) <= options.max_click_dist
        }) {
            data.remove::<(Stamp, egui::Pos2, f64)>(key);
            true
        } else {
            data.insert_temp(key, (stamp, pos, now));
            false
        }
    })
}
