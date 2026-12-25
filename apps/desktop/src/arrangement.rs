// SPDX-License-Identifier: AGPL-3.0-only

use eframe::egui::{
    self, Align2, Button, Color32, Painter, Pos2, Rect, Sense, Shape, Stroke, StrokeKind, Ui,
    WidgetInfo, WidgetType, pos2, vec2,
};
use ndms_session::{Command, TrackId};

use crate::song::{Assets, Clip, ClipContent, Song, Track};
use crate::theme::*;

const HEADER: f32 = 204.0;
const OVERVIEW: f32 = 31.0;
const RULER: f32 = 28.0;
const ROW: f32 = 72.0;
const MIN_ZOOM: f64 = 6.0;
const MAX_ZOOM: f64 = 4800.0;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Selection {
    pub track: TrackId,
    pub clip: Option<usize>,
}

pub struct Arrangement {
    pub first_beat: f64,
    pub pixels_per_beat: f64,
    pub follow: bool,
    pub selection: Option<Selection>,
    initial_view: bool,
}

impl Default for Arrangement {
    fn default() -> Self {
        Self {
            first_beat: 0.0,
            pixels_per_beat: 28.0,
            follow: false,
            selection: None,
            initial_view: true,
        }
    }
}

#[derive(Default)]
pub struct ArrangementInput {
    pub seek: Option<f64>,
    pub commands: Vec<Command>,
}

impl Arrangement {
    pub fn select(&mut self, track: TrackId) {
        self.selection = Some(Selection { track, clip: None });
    }

    pub fn zoom_at(&mut self, factor: f64, screen_x: f64) {
        self.initial_view = false;
        let beat = self.first_beat + screen_x / self.pixels_per_beat;
        self.pixels_per_beat = (self.pixels_per_beat * factor).clamp(MIN_ZOOM, MAX_ZOOM);
        self.first_beat = (beat - screen_x / self.pixels_per_beat).max(0.0);
    }

    pub fn fit(&mut self, end_beat: f64, width: f32) {
        self.initial_view = false;
        let end = if end_beat > 0.0 {
            (end_beat * 1.08).max(0.125)
        } else {
            32.0
        };
        self.pixels_per_beat =
            (f64::from((width - 32.0).max(32.0)) / end).clamp(MIN_ZOOM, MAX_ZOOM);
        self.first_beat = 0.0;
    }

    pub fn show(
        &mut self,
        ui: &mut Ui,
        song: &Song,
        assets: &Assets,
        position: f64,
        playing: bool,
    ) -> ArrangementInput {
        let mut result = ArrangementInput::default();
        let width = ui.available_width();
        let timeline_width = (width - HEADER).max(1.0);
        if self.initial_view && assets.validation.is_some() {
            self.initial_view = false;
            if song.end_beat > 0.0 && song.end_beat < 2.0 {
                self.fit(1.0_f64.max(song.end_beat), timeline_width);
            }
        }
        let span = f64::from(timeline_width) / self.pixels_per_beat;
        if playing
            && self.follow
            && (position < self.first_beat || position > self.first_beat + span * 0.9)
        {
            self.first_beat = (position - span * 0.12).max(0.0);
        }
        let bounds = ui.available_rect_before_wrap();
        let origin = bounds.left() + HEADER;
        if ui.rect_contains_pointer(bounds) {
            let (pointer, scroll, zoom, shifted) = ui.input(|input| {
                (
                    input.pointer.hover_pos(),
                    input.smooth_scroll_delta,
                    input.zoom_delta(),
                    input.modifiers.shift,
                )
            });
            if let Some(pointer) = pointer.filter(|point| point.x >= origin) {
                if (zoom - 1.0).abs() > f32::EPSILON {
                    self.zoom_at(f64::from(zoom), f64::from(pointer.x - origin));
                } else if shifted {
                    self.first_beat -= f64::from(scroll.x + scroll.y) / self.pixels_per_beat;
                } else {
                    self.first_beat -= f64::from(scroll.x) / self.pixels_per_beat;
                }
            }
        }
        self.first_beat = self.first_beat.clamp(0.0, song.end_beat.max(0.0) + span);
        let span = f64::from(timeline_width) / self.pixels_per_beat;
        ui.spacing_mut().item_spacing.y = 0.0;
        let (overview, _) = ui.allocate_exact_size(vec2(width, OVERVIEW), Sense::hover());
        self.overview(ui, overview, song, span, position);
        let (ruler, _) = ui.allocate_exact_size(vec2(width, RULER), Sense::hover());
        let ruler_canvas = Rect::from_min_max(pos2(origin, ruler.top()), ruler.max);
        let scale = Scale {
            left: origin,
            first: self.first_beat,
            pixels_per_beat: self.pixels_per_beat,
        };
        let grid = Grid::new(song, self.first_beat, span, self.pixels_per_beat);

        ui.painter().rect_filled(ruler, 0.0, PANEL);
        let controls = Rect::from_min_max(
            ruler.min + vec2(12.0, 0.0),
            pos2(ruler_canvas.left() - 12.0, ruler.bottom()),
        );
        ui.scope_builder(egui::UiBuilder::new().max_rect(controls), |ui| {
            ui.horizontal_centered(|ui| {
                ui.label(secondary("Tracks"));
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    ui.label(digits(song.tracks.len().to_string(), 11.0).color(MUTED));
                });
            });
        });
        let seek = ui.interact(
            ruler_canvas,
            ui.id().with("time-ruler"),
            Sense::click_and_drag(),
        );
        seek.widget_info(|| WidgetInfo::labeled(WidgetType::Button, true, "Seek using time ruler"));
        if let Some(pointer) = seek
            .interact_pointer_pos()
            .filter(|_| seek.clicked() || seek.dragged())
        {
            result.seek = Some(scale.beat(pointer.x).max(0.0));
        }
        let ruler_painter = ui.painter().with_clip_rect(ruler_canvas);
        grid.ruler(&ruler_painter, ruler_canvas, scale);
        let playhead_x = scale.x(position);
        if ruler_canvas.x_range().contains(playhead_x) {
            ruler_painter.add(Shape::convex_polygon(
                vec![
                    pos2(playhead_x - 5.0, ruler.top()),
                    pos2(playhead_x + 5.0, ruler.top()),
                    pos2(playhead_x, ruler.top() + 7.0),
                ],
                AMBER,
                Stroke::NONE,
            ));
            ruler_painter.vline(playhead_x, ruler.y_range(), Stroke::new(1.0, AMBER));
        }

        let body = ui.available_rect_before_wrap();
        ui.painter().rect_filled(body, 0.0, CANVAS);
        let body_canvas = Rect::from_min_max(pos2(origin, body.top()), body.max);
        grid.lines(
            &ui.painter().with_clip_rect(body_canvas),
            body_canvas,
            scale,
        );
        ui.painter().rect_filled(
            Rect::from_min_max(body.min, pos2(origin, body.bottom())),
            0.0,
            PANEL,
        );
        let scroll = egui::ScrollArea::vertical()
            .id_salt("arrangement-tracks")
            .auto_shrink([false, false])
            .show_rows(ui, ROW, song.tracks.len(), |ui, range| {
                for index in range {
                    let track = &song.tracks[index];
                    let (row, _) =
                        ui.allocate_exact_size(vec2(ui.available_width(), ROW), Sense::hover());
                    let header = Rect::from_min_max(row.min, pos2(origin, row.bottom()));
                    let lane = Rect::from_min_max(pos2(origin, row.top()), row.max);
                    self.track_header(ui, header, track, &mut result.commands);
                    let painter = ui.painter().with_clip_rect(lane);
                    painter.hline(lane.x_range(), lane.bottom() - 0.5, Stroke::new(1.0, LINE));
                    if index % 2 == 1 {
                        painter.rect_filled(
                            lane.shrink2(vec2(0.0, 1.0)),
                            0.0,
                            Color32::from_white_alpha(3),
                        );
                    }
                    for (clip_index, clip) in track.clips.iter().enumerate() {
                        self.clip(
                            ui, &painter, lane, scale, index, clip_index, track, clip, song, assets,
                        );
                    }
                }
            });
        let clip = body_canvas.intersect(scroll.inner_rect);
        let painter = ui.painter().with_clip_rect(clip);
        if clip.x_range().contains(playhead_x) {
            painter.vline(playhead_x, clip.y_range(), Stroke::new(1.0, AMBER));
        }
        ui.painter().vline(
            origin,
            egui::Rangef::new(overview.top(), body.bottom()),
            Stroke::new(1.0, LINE),
        );
        ui.painter().hline(
            ruler.x_range(),
            ruler.bottom() - 0.5,
            Stroke::new(1.0, LINE),
        );
        result
    }

    fn overview(&mut self, ui: &mut Ui, area: Rect, song: &Song, span: f64, position: f64) {
        let gutter = Rect::from_min_max(area.min, pos2(area.left() + HEADER, area.bottom()));
        ui.painter().rect_filled(area, 0.0, WELL);
        ui.painter().rect_filled(gutter, 0.0, PANEL);
        let rect = Rect::from_min_max(
            pos2(gutter.right() + 8.0, area.top() + 5.0),
            area.right_bottom() - vec2(8.0, 5.0),
        );
        let length = song
            .end_beat
            .max(span * 1.25)
            .max(position + 1.0)
            .max(self.first_beat + span);
        let per_beat = f64::from(rect.width()) / length;
        let x_at = |beat: f64| rect.left() + (beat * per_beat) as f32;
        let response = ui.interact(
            rect,
            ui.id().with("overview-scroll"),
            Sense::click_and_drag(),
        );
        response.widget_info(|| {
            WidgetInfo::labeled(WidgetType::Button, true, "Scroll arrangement overview")
        });
        let response = response.on_hover_text("Drag to scroll the arrangement");
        if let Some(pointer) = response
            .interact_pointer_pos()
            .filter(|_| response.clicked() || response.dragged())
        {
            self.first_beat = ((f64::from(pointer.x - rect.left()) / per_beat) - span / 2.0)
                .clamp(0.0, (length - span).max(0.0));
        }
        let painter = ui.painter().with_clip_rect(rect);
        painter.rect_filled(rect, 3.0, CANVAS);
        let row_height = rect.height() / song.tracks.len().max(5) as f32;
        for (index, track) in song.tracks.iter().enumerate() {
            let y = rect.top() + index as f32 * row_height;
            for clip in &track.clips {
                let left = x_at(clip.start);
                painter.rect_filled(
                    Rect::from_min_max(
                        pos2(left, y),
                        pos2(x_at(clip.end).max(left + 1.0), y + row_height.max(1.0)),
                    ),
                    0.0,
                    track_color(track.color).gamma_multiply(0.58),
                );
            }
        }
        let view = Rect::from_min_max(
            pos2(x_at(self.first_beat), rect.top()),
            pos2(x_at(self.first_beat + span), rect.bottom()),
        );
        painter.rect_filled(view, 3.0, Color32::from_white_alpha(13));
        painter.rect_stroke(view, 3.0, Stroke::new(1.0, SUBTLE), StrokeKind::Inside);
        painter.vline(x_at(position), rect.y_range(), Stroke::new(1.0, AMBER));
        ui.painter().text(
            gutter.left_center() + vec2(12.0, 0.0),
            Align2::LEFT_CENTER,
            "Overview",
            readable(11.0),
            MUTED,
        );
    }

    fn track_header(
        &mut self,
        ui: &mut Ui,
        rect: Rect,
        track: &Track,
        commands: &mut Vec<Command>,
    ) {
        let selected = self
            .selection
            .is_some_and(|selection| selection.track == track.id);
        let target = Rect::from_min_max(rect.min, pos2(rect.right() - 62.0, rect.bottom()));
        let response = ui.interact(
            target,
            ui.id().with(("track-header", track.number)),
            Sense::click(),
        );
        response.widget_info(|| {
            WidgetInfo::selected(WidgetType::SelectableLabel, true, selected, &track.title)
        });
        if response.clicked() {
            self.select(track.id);
        }
        let fill = if selected || response.hovered() {
            SELECTED
        } else {
            PANEL
        };
        let painter = ui.painter().with_clip_rect(rect);
        painter.rect_filled(rect, 0.0, fill);
        if response.has_focus() {
            painter.rect_stroke(
                target.shrink(2.0),
                3.0,
                Stroke::new(1.0, AMBER),
                StrokeKind::Inside,
            );
        }
        painter.rect_filled(
            Rect::from_min_size(rect.min + vec2(0.0, 5.0), vec2(3.0, rect.height() - 10.0)),
            1.0,
            track_color(track.color),
        );
        painter.hline(rect.x_range(), rect.bottom() - 0.5, Stroke::new(1.0, LINE));
        painter.text(
            rect.left_top() + vec2(12.0, 23.0),
            Align2::LEFT_CENTER,
            format!("{:02}", track.number),
            numeric(11.0),
            SUBTLE,
        );
        title(
            painter.with_clip_rect(target.shrink2(vec2(3.0, 0.0))),
            pos2(rect.left() + 38.0, rect.top() + 23.0),
            &track.title,
            target.right() - rect.left() - 43.0,
            13.0,
            INK,
        );
        painter.text(
            rect.left_top() + vec2(38.0, 43.0),
            Align2::LEFT_CENTER,
            track.kind,
            readable(11.0),
            MUTED,
        );
        let mute = Rect::from_min_size(
            pos2(rect.right() - 57.0, rect.center().y - 11.0),
            vec2(22.0, 22.0),
        );
        let solo = mute.translate(vec2(27.0, 0.0));
        if ui
            .put(mute, state_button("M", track.mute, WARNING))
            .on_hover_text("Mute")
            .clicked()
        {
            commands.push(Command::SetMute {
                track: track.id,
                value: !track.mute,
            });
        }
        if ui
            .put(solo, state_button("S", track.solo, SOLO))
            .on_hover_text("Solo")
            .clicked()
        {
            commands.push(Command::SetSolo {
                track: track.id,
                value: !track.solo,
            });
        }
    }

    #[expect(
        clippy::too_many_arguments,
        reason = "The arrangement owns the render geometry and selection"
    )]
    fn clip(
        &mut self,
        ui: &mut Ui,
        painter: &Painter,
        lane: Rect,
        scale: Scale,
        row: usize,
        index: usize,
        track: &Track,
        clip: &Clip,
        song: &Song,
        assets: &Assets,
    ) {
        let left = scale.x(clip.start);
        let right = scale
            .x(clip.end)
            .max(left + if clip.end > clip.start { 6.0 } else { 52.0 });
        let rect = Rect::from_min_max(
            pos2(left, lane.top() + 8.0),
            pos2(right, lane.bottom() - 8.0),
        );
        let shown = rect.intersect(lane);
        if !shown.is_positive() {
            return;
        }
        let selected = self.selection
            == Some(Selection {
                track: track.id,
                clip: Some(index),
            });
        let response = ui.interact(shown, ui.id().with(("clip", row, index)), Sense::click());
        response.widget_info(|| {
            WidgetInfo::selected(WidgetType::SelectableLabel, true, selected, &clip.title)
        });
        if response.clicked() {
            self.selection = Some(Selection {
                track: track.id,
                clip: Some(index),
            });
        }
        let response = response.on_hover_text(&clip.title);
        let mut tone = track_color(track.color);
        if !clip.active || track.mute {
            tone = mix(tone, CANVAS, 0.55);
        }
        let painter = painter.with_clip_rect(shown);
        let outline = if response.has_focus() {
            AMBER
        } else if selected {
            INK
        } else {
            tone.gamma_multiply(0.68)
        };
        painter.rect_filled(
            rect,
            4.0,
            mix(CANVAS, tone, if response.hovered() { 0.30 } else { 0.18 }),
        );
        painter.rect_stroke(
            rect,
            4.0,
            Stroke::new(if selected { 1.5 } else { 1.0 }, outline),
            StrokeKind::Inside,
        );
        let band = Rect::from_min_max(
            rect.min + vec2(1.0, 1.0),
            pos2(rect.right() - 1.0, rect.top() + 17.0),
        );
        painter.rect_filled(
            band,
            egui::CornerRadius {
                nw: 3,
                ne: 3,
                sw: 0,
                se: 0,
            },
            tone,
        );
        let clip_ink = if tone.r() as u16 + tone.g() as u16 + tone.b() as u16 > 365 {
            BASE
        } else {
            INK
        };
        title(
            painter.clone(),
            pos2(band.left() + 5.0, band.center().y),
            &clip.title,
            band.width() - 10.0,
            10.0,
            clip_ink,
        );
        let waveform_area = Rect::from_min_max(
            pos2(rect.left() + 2.0, band.bottom() + 3.0),
            rect.max - vec2(2.0, 3.0),
        );
        let inner = waveform_area.intersect(lane);
        if !inner.is_positive() {
            return;
        }
        match &clip.content {
            ClipContent::Midi(notes) => {
                let low = notes
                    .iter()
                    .map(|note| note.pitch)
                    .fold(f32::INFINITY, f32::min);
                let high = notes
                    .iter()
                    .map(|note| note.pitch)
                    .fold(f32::NEG_INFINITY, f32::max);
                let pitch_span = (high - low).max(6.0);
                for note in notes {
                    let left = scale.x(clip.start + note.start).max(waveform_area.left());
                    let right = scale.x(clip.start + note.end).min(waveform_area.right());
                    if left < right {
                        let y = inner.bottom()
                            - (note.pitch - low + 1.0) / (pitch_span + 2.0) * inner.height();
                        painter
                            .line_segment([pos2(left, y), pos2(right, y)], Stroke::new(2.0, tone));
                    }
                }
            }
            ClipContent::Audio {
                reference,
                source_start,
                gain,
                reverse,
            } => {
                let Some(waveform) = assets.waveforms.get(reference) else {
                    if clip.end <= clip.start {
                        painter.text(
                            inner.center(),
                            Align2::CENTER_CENTER,
                            "Reading",
                            readable(9.0),
                            MUTED,
                        );
                    }
                    return;
                };
                let Ok(waveform) = waveform else {
                    painter.text(
                        inner.center(),
                        Align2::CENTER_CENTER,
                        "Missing",
                        readable(9.0),
                        DANGER,
                    );
                    return;
                };
                if clip.end <= clip.start {
                    return;
                }
                let offset_time = song.tempo.seconds_at(clip.start);
                let duration = song.tempo.seconds_at(clip.end) - offset_time;
                let sample_at = |x| {
                    let seconds =
                        (song.tempo.seconds_at(scale.beat(x)) - offset_time).clamp(0.0, duration);
                    let seconds = if *reverse {
                        duration - seconds
                    } else {
                        seconds
                    };
                    source_start
                        .saturating_add((seconds * f64::from(waveform.sample_rate)) as usize)
                };
                let level = (*gain * track.volume).clamp(0.0, 8.0) as f32;
                let middle = inner.center().y;
                let amplitude = inner.height() * 0.47;
                painter.hline(
                    inner.x_range(),
                    middle,
                    Stroke::new(1.0, tone.gamma_multiply(0.27)),
                );
                let mut x = inner.left();
                while x < inner.right() {
                    let a = sample_at(x);
                    let b = sample_at(x + 2.0);
                    let [minimum, maximum] = waveform.peaks(a.min(b), a.max(b).saturating_add(1));
                    if maximum > minimum && level > 0.0 {
                        let y1 = middle - (maximum * level).min(1.0) * amplitude;
                        let y2 = middle - (minimum * level).max(-1.0) * amplitude;
                        painter.line_segment([pos2(x, y1), pos2(x, y2)], Stroke::new(1.0, tone));
                    }
                    x += 2.0;
                }
            }
        }
    }
}

pub fn title(painter: Painter, position: Pos2, label: &str, width: f32, size: f32, color: Color32) {
    if width < 8.0 {
        return;
    }
    let mut layout = egui::text::LayoutJob::simple_singleline(label.into(), display(size), color);
    layout.wrap.max_width = width;
    layout.wrap.max_rows = 1;
    layout.wrap.break_anywhere = true;
    let galley = painter.layout_job(layout);
    painter.galley(position - vec2(0.0, galley.size().y / 2.0), galley, color);
}

pub fn state_button(label: &'static str, active: bool, tone: Color32) -> Button<'static> {
    let color = if active { tone } else { MUTED };
    Button::new(digits(label, 11.0).color(color))
        .selected(active)
        .fill(if active {
            mix(WELL, tone, 0.22)
        } else {
            CONTROL
        })
        .stroke(Stroke::new(
            1.0,
            if active {
                tone.gamma_multiply(0.65)
            } else {
                LINE
            },
        ))
}

#[derive(Clone, Copy)]
struct Scale {
    left: f32,
    first: f64,
    pixels_per_beat: f64,
}

impl Scale {
    fn x(self, beat: f64) -> f32 {
        self.left + ((beat - self.first) * self.pixels_per_beat).clamp(-1e7, 1e7) as f32
    }

    fn beat(self, x: f32) -> f64 {
        self.first + f64::from(x - self.left) / self.pixels_per_beat
    }
}

struct Grid {
    bars: Vec<(u32, f64)>,
    subdivisions: Vec<f64>,
}

impl Grid {
    fn new(song: &Song, start: f64, span: f64, pixels_per_beat: f64) -> Self {
        let meter = &song.meter;
        let first = meter.bar_at_beat(start);
        let last = meter.bar_at_beat(start + span);
        let limit = ((span * pixels_per_beat / 13.0) as u32).clamp(1, 256);
        let stride = ((last - first).div_ceil(limit)).max(1);
        let aligned = first - first % stride;
        let mut bars = Vec::new();
        let mut subdivisions = Vec::new();
        for bar in (aligned..=last).step_by(stride as usize) {
            let beat = meter.beat_at_bar(bar);
            bars.push((bar + 1, beat));
            let meter_info = meter.at_bar(bar).marker;
            let count = if meter_info.grid_count == 0 {
                meter_info.numerator
            } else {
                u32::from(meter_info.grid_count)
            };
            let spacing = meter_info.beats_per_bar() / f64::from(count) * pixels_per_beat;
            if spacing >= 10.0 && count <= 128 && stride == 1 {
                subdivisions.extend(
                    meter
                        .grid_lines(bar)
                        .filter(|tick| !tick.downbeat)
                        .map(|tick| tick.beat),
                );
            }
        }
        let division = match pixels_per_beat {
            width if width > 1100.0 => 32.0,
            width if width > 500.0 => 16.0,
            width if width > 240.0 => 8.0,
            width if width > 115.0 => 4.0,
            _ => 0.0,
        };
        if division > 0.0 {
            let first = (start * division).ceil() as u64;
            let last = ((start + span) * division).floor() as u64;
            subdivisions.extend((first..=last).take(256).map(|n| n as f64 / division));
        }
        Self { bars, subdivisions }
    }

    fn ruler(&self, painter: &Painter, rect: Rect, scale: Scale) {
        for beat in &self.subdivisions {
            painter.vline(
                scale.x(*beat),
                egui::Rangef::new(rect.bottom() - 5.0, rect.bottom()),
                Stroke::new(1.0, LINE),
            );
        }
        let mut last_label = f32::NEG_INFINITY;
        for (bar, beat) in &self.bars {
            let x = scale.x(*beat);
            painter.vline(
                x,
                egui::Rangef::new(rect.bottom() - 11.0, rect.bottom()),
                Stroke::new(1.0, SUBTLE),
            );
            if x > last_label + 29.0 && x >= rect.left() {
                painter.text(
                    pos2(x + 5.0, rect.center().y - 2.0),
                    Align2::LEFT_CENTER,
                    bar.to_string(),
                    numeric(11.0),
                    MUTED,
                );
                last_label = x;
            }
        }
    }

    fn lines(&self, painter: &Painter, rect: Rect, scale: Scale) {
        for beat in &self.subdivisions {
            painter.vline(
                scale.x(*beat),
                rect.y_range(),
                Stroke::new(1.0, GRID.gamma_multiply(0.55)),
            );
        }
        for (_, beat) in &self.bars {
            painter.vline(scale.x(*beat), rect.y_range(), Stroke::new(1.0, GRID));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn zoom_keeps_the_beat_under_the_pointer() {
        let mut arrangement = Arrangement {
            first_beat: 16.0,
            ..Arrangement::default()
        };
        let pixel = 280.0;
        let beat = arrangement.first_beat + pixel / arrangement.pixels_per_beat;
        arrangement.zoom_at(2.0, pixel);
        assert_eq!(
            arrangement.first_beat + pixel / arrangement.pixels_per_beat,
            beat
        );
        arrangement.zoom_at(f64::MAX, pixel);
        assert_eq!(arrangement.pixels_per_beat, MAX_ZOOM);
    }
}
