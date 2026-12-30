// SPDX-License-Identifier: AGPL-3.0-only
// Copyright (c) 2026 Nota DAW Team and contributors. See AUTHORS.

use std::collections::VecDeque;
use std::time::Duration;

use eframe::egui::{self, Key, Modifiers, Sense, Stroke, WidgetInfo, WidgetType, pos2, vec2};
use ndms_engine::{HybridStatistics, StreamingStats};

use super::*;
use crate::settings::Language;

mod system;

const SAMPLE_INTERVAL: Duration = Duration::from_millis(200);
const HISTORY_RANGES: [u32; 3] = [10, 30, 60];

#[derive(Clone, Copy)]
struct Reading {
    load: f32,
    rate: u32,
    frames: Option<u32>,
    xruns: u64,
    callback_cpu_seconds: Option<f64>,
    hosted: Option<(u64, u64)>,
    disk: Option<StreamingStats>,
    lookahead: Option<HybridStatistics>,
}

#[derive(Clone, Copy)]
struct Point {
    time: f64,
    reading: Option<Reading>,
    starts_stream: bool,
    xruns: u64,
    callback_cpu: Option<f64>,
}

struct Frozen {
    points: VecDeque<Point>,
    system: system::Reading,
}

pub(super) struct Monitor {
    open: bool,
    breakdown: bool,
    range: u32,
    live: VecDeque<Point>,
    paused: Option<Frozen>,
    system: system::Sampler,
    previous: Option<Point>,
    sampled_at: Option<f64>,
    last_xruns: Option<u64>,
}

impl Default for Monitor {
    fn default() -> Self {
        Self {
            open: false,
            breakdown: false,
            range: 30,
            live: VecDeque::new(),
            paused: None,
            system: system::Sampler::default(),
            previous: None,
            sampled_at: None,
            last_xruns: None,
        }
    }
}

impl Playback {
    fn dsp_output(&self) -> Option<(&Output, ndms_io::OutputStatus)> {
        let output = self.output.as_ref()?;
        let status = output.status();
        (!output.config().is_silent() && !status.needs_reconnect && status.callback_count != 0)
            .then_some((output, status))
    }

    fn dsp_reading(&self) -> Option<Reading> {
        let (output, status) = self.dsp_output()?;
        let snapshot = self
            .snapshot
            .filter(|snapshot| Some(snapshot.stamp) == self.graph_target);
        Some(Reading {
            load: output.cpu_load(),
            rate: output.sample_rate(),
            frames: status.callback_frames.or(output.config().buffer_frames),
            xruns: output.xrun_count(),
            callback_cpu_seconds: output.audio_thread_cpu_seconds(),
            hosted: snapshot
                .filter(|snapshot| snapshot.hosted_insert_count > 0)
                .map(|snapshot| (snapshot.hosted_underruns, snapshot.hosted_late_blocks)),
            disk: snapshot
                .and(self.disk_observer.as_ref())
                .map(|observer| observer.stats())
                .filter(|stats| stats.active_streams > 0),
            lookahead: snapshot.and_then(|snapshot| {
                let (stamp, observer) = self.hybrid_observer.as_ref()?;
                (*stamp == snapshot.stamp).then(|| observer.stats(snapshot.playing))
            }),
        })
    }

    pub(crate) fn dsp_meter_button(&self) -> egui::Button<'static> {
        dsp_button(self.dsp_load())
    }

    fn dsp_load(&self) -> Option<f64> {
        self.dsp_output()
            .map(|(output, _)| f64::from(output.cpu_load()))
    }

    pub(crate) fn dsp_meter(&mut self, ui: &mut Ui, language: Language) {
        let reading = self.dsp_load();
        let button = ui.add(dsp_button(reading)).on_hover_ui(|ui| {
            self.dsp_monitor.system.update(ui.ctx());
            ui.set_max_width(ui.spacing().tooltip_width);
            ui.label(format!(
                "{} · {}",
                language.text("DSP load"),
                percent(reading)
            ));
            ui.label(format!(
                "{} · {}",
                language.text("Process CPU (one logical CPU)"),
                percent(self.dsp_monitor.system.reading.process_cpu)
            ));
        });
        button.widget_info(|| {
            WidgetInfo::labeled(
                WidgetType::Button,
                button.enabled(),
                format!(
                    "{} · DSP {}",
                    language.text("DSP monitor"),
                    percent(reading)
                ),
            )
        });
        if button.clicked() && !self.dsp_monitor.open {
            self.dsp_monitor.open = true;
            ui.ctx().request_repaint();
        }
    }

    pub(crate) fn show_dsp_monitor(&mut self, ctx: &Context, language: Language) -> bool {
        if !self.dsp_monitor.open {
            return false;
        }
        self.dsp_monitor.system.update(ctx);
        let now = ctx.input(|input| input.time);
        if self.dsp_monitor.sample_due(now) {
            let reading = self.dsp_reading();
            self.dsp_monitor.sample(now, reading);
        }
        let xruns = self.output.as_ref().map(Output::xrun_count);
        self.dsp_monitor.show(ctx, language, xruns)
    }
}

impl Monitor {
    pub(super) fn stream_changed(&mut self) {
        self.previous = None;
        self.sampled_at = None;
        self.last_xruns = self.open.then_some(0);
    }

    fn sample_due(&self, now: f64) -> bool {
        self.sampled_at
            .is_none_or(|last| now >= last + SAMPLE_INTERVAL.as_secs_f64())
    }

    fn sample(&mut self, now: f64, reading: Option<Reading>) {
        let previous = self
            .previous
            .and_then(|point| point.reading.map(|r| (point.time, r)));
        let continued = previous.zip(reading);
        let mut point = Point {
            time: now,
            reading,
            starts_stream: continued.is_none(),
            xruns: 0,
            callback_cpu: None,
        };
        if let Some(((then, old), new)) = continued {
            point.callback_cpu = old
                .callback_cpu_seconds
                .zip(new.callback_cpu_seconds)
                .filter(|(start, end)| end >= start && now > then)
                .map(|(start, end)| ((end - start) / (now - then)).min(1.0));
        }
        if let Some(reading) = reading {
            point.xruns = self
                .last_xruns
                .map_or(0, |previous| reading.xruns.saturating_sub(previous));
            self.last_xruns = Some(reading.xruns);
        }
        self.sampled_at = Some(now);
        self.previous = Some(point);
        self.live.push_back(point);
        while self
            .live
            .front()
            .is_some_and(|first| now - first.time >= 60.0)
        {
            self.live.pop_front();
        }
    }

    fn reset(&mut self, xruns: Option<u64>) {
        self.live.clear();
        if let Some(paused) = &mut self.paused {
            paused.points.clear();
        }
        self.last_xruns = xruns;
    }

    fn show(&mut self, ctx: &Context, language: Language, xruns: Option<u64>) -> bool {
        let tr = |key| language.text(key);
        let mut open = self.open;
        let mut settings = false;
        egui::Window::new(tr("DSP monitor"))
            .id(egui::Id::new("dsp-monitor"))
            .open(&mut open)
            .default_width(430.0)
            .vscroll(true)
            .show(ctx, |ui| {
                ui.horizontal(|ui| {
                    ui.selectable_value(&mut self.breakdown, false, tr("Overview"));
                    ui.selectable_value(&mut self.breakdown, true, tr("Processing breakdown"));
                });
                ui.horizontal(|ui| {
                    let paused = self.paused.is_some();
                    ui.label(tr(if paused { "Paused" } else { "Live" }));
                    if ui
                        .button(tr(if paused { "Resume" } else { "Pause" }))
                        .clicked()
                    {
                        self.paused = (!paused).then(|| Frozen {
                            points: self.live.clone(),
                            system: self.system.reading.clone(),
                        });
                    }
                    if ui.button(tr("Reset history")).clicked() {
                        self.reset(xruns);
                    }
                });
                ui.separator();
                let (points, system) = self
                    .paused
                    .as_ref()
                    .map_or((&self.live, &self.system.reading), |frozen| {
                        (&frozen.points, &frozen.system)
                    });
                if self.breakdown {
                    breakdown(ui, language, points.back().copied());
                    system.breakdown(ui, language);
                } else {
                    ui.horizontal(|ui| {
                        ui.label(tr("History range"));
                        egui::ComboBox::from_id_salt("dsp-history-range")
                            .selected_text(format!("{} s", self.range))
                            .show_ui(ui, |ui| {
                                for range in HISTORY_RANGES {
                                    ui.selectable_value(
                                        &mut self.range,
                                        range,
                                        format!("{range} s"),
                                    );
                                }
                            });
                    });
                    overview(ui, language, points, self.range);
                    system.overview(ui, language);
                    settings = ui.button(tr("Audio settings…")).clicked();
                }
            });
        if open {
            ctx.request_repaint_after(SAMPLE_INTERVAL);
        } else {
            *self = Self {
                system: std::mem::take(&mut self.system),
                ..Self::default()
            };
        }
        settings
    }
}

fn overview(ui: &mut Ui, language: Language, points: &VecDeque<Point>, range: u32) {
    let tr = |key| language.text(key);
    let last = points.back().copied();
    let current = last.and_then(|point| point.reading);
    ui.label(strong(
        format!(
            "{} · {}",
            tr("DSP load"),
            percent(current.map(|r| f64::from(r.load)))
        ),
        18.0,
    ));
    let start = last.map_or(0.0, |p| p.time - f64::from(range));
    let visible = || points.iter().filter(|p| p.time > start);
    chart(ui, language, visible(), start, range);
    let (sum, peak, count) = visible()
        .filter_map(|point| point.reading)
        .map(|reading| f64::from(reading.load))
        .fold((0.0, 0.0_f64, 0), |(sum, peak, count), load| {
            (sum + load, peak.max(load), count + 1)
        });
    let xruns = visible().fold(0_u64, |count, point| count.saturating_add(point.xruns));
    ui.horizontal_wrapped(|ui| {
        ui.label(format!(
            "{} · {}",
            tr("Average DSP load"),
            percent((count > 0).then(|| sum / f64::from(count)))
        ));
        ui.label(format!(
            "{} · {}",
            tr("Peak DSP load"),
            percent((count > 0).then_some(peak))
        ));
        ui.label(
            digits(format!("{} · {xruns}", tr("Audio dropouts")), 12.0).color(if xruns > 0 {
                role("Danger")
            } else {
                role("TextHeading") // DspMonitor.cs:183
            }),
        );
    });
    if let Some(reading) = current {
        ui.label(format!(
            "{} · {}",
            tr("Sample rate"),
            sample_rate(reading.rate)
        ));
        if let Some(frames) = reading.frames {
            let budget = f64::from(frames) * 1000.0 / f64::from(reading.rate);
            ui.label(format!("{} · {frames}", tr("Buffer size")));
            ui.label(format!(
                "{} · {:.2} / {budget:.2} ms",
                tr("Estimated processing / buffer budget"),
                f64::from(reading.load) * budget
            ));
        }
    } else {
        ui.label(tr("Unavailable"));
    }
}

fn breakdown(ui: &mut Ui, language: Language, point: Option<Point>) {
    let tr = |key| language.text(key);
    ui.label(format!(
        "{} · {}",
        tr("Audio callback CPU (one logical CPU)"),
        percent(point.and_then(|point| point.callback_cpu)),
    ));
    if let Some(reading) = point.and_then(|point| point.reading) {
        if let Some((underruns, late)) = reading.hosted {
            ui.label(format!(
                "{} · {underruns} / {late}",
                tr("Hosted plug-ins: underruns / late blocks")
            ));
        }
        if let Some(disk) = reading.disk {
            ui.label(format!(
                "{} · {} / {}",
                tr("Disk streaming: underruns / read errors"),
                disk.rt_underruns,
                disk.read_errors
            ));
        }
        if let Some(lookahead) = reading.lookahead {
            ui.label(format!(
                "{} · {} / {}",
                tr("Lookahead cache: hits / misses"),
                lookahead.cache_hits,
                lookahead.cache_misses
            ));
        }
    }
}

fn dsp_button(reading: Option<f64>) -> egui::Button<'static> {
    quiet_button(format!("DSP {}", percent(reading))).min_size(vec2(65.0, 29.0))
}

fn percent(ratio: Option<f64>) -> String {
    ratio.map_or_else(|| "—".into(), |ratio| format!("{:.0}%", ratio * 100.0))
}

fn chart<'a>(
    ui: &mut Ui,
    language: Language,
    points: impl Iterator<Item = &'a Point>,
    start: f64,
    range: u32,
) {
    let (rect, response) =
        ui.allocate_exact_size(vec2(ui.available_width().max(220.0), 100.0), Sense::click());
    response.widget_info(|| {
        WidgetInfo::labeled(WidgetType::Other, true, language.text("DSP load history"))
    });
    let plot = ui.painter_at(rect);
    for percent in [0.0, 0.5, 1.0] {
        let y = egui::lerp(rect.y_range(), 1.0 - percent);
        plot.hline(rect.x_range(), y, Stroke::new(1.0, role("Rule")));
    }
    let points: Vec<_> = points.collect();
    let x = |time| egui::lerp(rect.x_range(), ((time - start) / f64::from(range)) as f32);
    let hover = response.hover_pos().and_then(|pointer| {
        points
            .iter()
            .enumerate()
            .min_by(|(_, a), (_, b)| {
                (x(a.time) - pointer.x)
                    .abs()
                    .total_cmp(&(x(b.time) - pointer.x).abs())
            })
            .map(|(i, _)| i)
    });
    if response.clicked() {
        response.request_focus();
    }
    let mut selected = ui
        .data(|data| data.get_temp(response.id))
        .unwrap_or(points.len().saturating_sub(1));
    if response.has_focus() && !points.is_empty() {
        if ui.input_mut(|input| input.consume_key(Modifiers::NONE, Key::ArrowLeft)) {
            selected = selected.saturating_sub(1);
        }
        if ui.input_mut(|input| input.consume_key(Modifiers::NONE, Key::ArrowRight)) {
            selected += 1;
        }
        selected = hover.unwrap_or(selected).min(points.len() - 1);
        ui.data_mut(|data| data.insert_temp(response.id, selected));
    }
    let inspected = hover.or_else(|| response.has_focus().then_some(selected));
    // DspGraph.cs:80-97
    let [load, dropout, cursor] = ["Warning", "Danger", "TextPrimary"].map(role);
    let mut previous = None;
    for (index, point) in points.iter().enumerate() {
        let left = x(point.time);
        let current = point
            .reading
            .map(|r| pos2(left, egui::lerp(rect.y_range(), 1.0 - r.load)));
        if !point.starts_stream
            && let (Some(from), Some(to)) = (previous, current)
        {
            plot.line_segment([from, to], Stroke::new(1.5, load));
        }
        previous = current;
        if point.xruns > 0 {
            plot.vline(left, rect.y_range(), Stroke::new(1.5, dropout));
        } else if inspected == Some(index) {
            plot.vline(left, rect.y_range(), Stroke::new(1.0, cursor));
        }
        if let Some(at) = current
            && (inspected == Some(index) || index + 1 == points.len())
        {
            let ink = if point.xruns > 0 {
                dropout
            } else if inspected == Some(index) {
                cursor
            } else {
                load
            };
            plot.circle_filled(at, 2.5, ink);
        }
    }
    ui.horizontal(|ui| {
        ui.label(format!("−{range} s"));
        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
            ui.label("0 s");
            if let Some(point) = inspected.and_then(|i| points.get(i)) {
                let elapsed = points.last().unwrap().time - point.time;
                ui.label(format!(
                    "−{elapsed:.1} s · {} · {} {}",
                    percent(point.reading.map(|r| f64::from(r.load))),
                    language.text("Audio dropouts"),
                    point.xruns
                ));
            }
        });
    });
}

#[cfg(test)]
mod tests;
