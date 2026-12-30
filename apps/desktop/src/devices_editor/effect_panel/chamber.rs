// SPDX-License-Identifier: AGPL-3.0-only
// Adapted from Nota's Chamber graphs at ea4778c2.
// Copyright (c) 2026 Nota DAW Team and contributors. See AUTHORS.

use super::{
    Panel,
    compact::{Controls, PERCENT, Scale},
    fraction, frequency, tabs,
};
use crate::settings::loc;
use crate::{
    browser::{BrowserAudio, ClipSample},
    devices_editor::parameters::cv_control_region,
    theme::role,
};
use eframe::egui::{
    self, Align2, Button, Color32, FontId, Pos2, Rect, Sense, Shape, Stroke, StrokeKind, Ui,
};
use ndms_effects::ChamberIrPreview;
use ndms_session::{PreparedSampleTarget, Stamp};
use std::sync::{Arc, OnceLock};

const IR: usize = 6;
const START: usize = 7;
const END: usize = 8;
const ATTACK: usize = 9;
const SIZE: usize = 10;
const REVERSE: usize = 13;
const TRUE_STEREO: usize = 14;
const DAMPING: usize = 19;
const FREEZE: usize = 24;
const EQ_POSITION: usize = 36;
const EQ_POSITIONS: [&str; 3] = ["Input", "Tail", "Output"];
const USER: usize = 16;

mod panel;

struct IrSlot<'a> {
    target: Option<PreparedSampleTarget>,
    stored: Option<&'a ChamberIrPreview>,
}

impl IrSlot<'_> {
    fn track(panel: &Panel<'_>) -> Self {
        let device = panel.card.id;
        Self {
            target: panel
                .owner()
                .map(|_| PreparedSampleTarget::Chamber { device }),
            stored: None,
        }
    }

    fn selected(&self, panel: &Panel<'_>) -> Option<&ChamberIrPreview> {
        self.stored
            .filter(|_| choice(panel.value(IR), USER) == USER)
    }
}

pub(super) fn show(ui: &mut Ui, panel: &mut Panel<'_>) {
    panel::large(ui, panel, IrSlot::track(panel));
}

pub(super) fn small(ui: &mut Ui, panel: &mut Panel<'_>, c: &Controls) {
    panel::mini(ui, panel, IrSlot::track(panel), c);
}

pub(super) fn rack(
    ui: &mut Ui,
    panel: &mut Panel<'_>,
    destination: PreparedSampleTarget,
    stored: Option<&ChamberIrPreview>,
    small: bool,
) {
    let slot = IrSlot {
        target: Some(destination),
        stored,
    };
    if small {
        panel::mini(ui, panel, slot, &Controls::new(panel));
    } else {
        panel::large(ui, panel, slot);
    }
}

fn choice(value: f64, last: usize) -> usize {
    (value * last as f64).round() as usize
}

fn exp(value: f64, lo: f64, hi: f64) -> f64 {
    lo * (hi / lo).powf(value)
}

fn norm(value: f64, lo: f64, hi: f64) -> f64 {
    (value / lo).ln() / (hi / lo).ln()
}

fn x_at(rect: Rect, value: f64) -> f32 {
    rect.left() + value.clamp(0.0, 1.0) as f32 * rect.width()
}

fn x_fraction(rect: Rect, x: f32) -> f64 {
    f64::from(((x - rect.left()) / rect.width()).clamp(0.0, 1.0))
}

fn y_at(rect: Rect, value: f64) -> f32 {
    rect.bottom() - value.clamp(0.0, 1.0) as f32 * rect.height()
}

fn y_fraction(rect: Rect, y: f32) -> f64 {
    f64::from(((rect.bottom() - y) / rect.height()).clamp(0.0, 1.0))
}

fn scope(panel: &Panel<'_>, index: usize) -> Option<f64> {
    panel
        .scope
        .get(index)
        .copied()
        .filter(|value| value.is_finite())
        .map(f64::from)
}

fn curve(ui: &Ui, rect: Rect, ink: Color32, y: impl Fn(f64) -> f32) {
    ui.painter().with_clip_rect(rect).add(Shape::line(
        (0..=128)
            .map(|i| {
                let x = f64::from(i) / 128.0;
                egui::pos2(x_at(rect, x), y(x))
            })
            .collect(),
        Stroke::new(1.5, ink),
    ));
}

fn frequency_grid(ui: &Ui, rect: Rect) {
    let [grid, ink] = ["VizGrid", "TextAxis"].map(role);
    for (hz, label) in [(100.0, "100"), (1000.0, "1k"), (10_000.0, "10k")] {
        let x = x_at(rect, fraction(hz));
        ui.painter()
            .vline(x, rect.y_range(), Stroke::new(1.0, grid));
        if rect.width() >= 105.0 {
            ui.painter().text(
                egui::pos2(x, rect.bottom() + 2.0),
                Align2::CENTER_TOP,
                label,
                FontId::monospace(9.0),
                ink,
            );
        }
    }
}

const BINS: usize = ChamberIrPreview::COLUMNS;
#[derive(Clone)]
struct ObservedIr {
    stamp: Stamp,
    generation: Option<f64>,
    seconds: f64,
    kernel_seconds: f64,
    source: [f32; BINS],
    shaped: Option<[f32; BINS]>,
}

fn last_observed(ui: &Ui) -> Option<ObservedIr> {
    ui.data(|data| data.get_temp(ui.id().with("observed-ir")))
}

fn observed_ir(ui: &Ui, panel: &Panel<'_>) -> Option<ObservedIr> {
    let observer = panel.observer?;
    let seconds = scope(panel, 9).filter(|seconds| *seconds > 0.0)?;
    let kernel_seconds = scope(panel, 12).unwrap_or_default();
    let generation = scope(panel, 21);
    if let Some(saved) = last_observed(ui)
        && saved.generation == generation
        && (saved.stamp, saved.seconds, saved.kernel_seconds)
            == (panel.stamp, seconds, kernel_seconds)
    {
        return Some(saved);
    }

    let mut source = [0.0f32; BINS];
    let mut right = [0.0f32; BINS];
    let n = observer.read_layer_wave(0, &mut source);
    let m = observer.read_layer_wave(1, &mut right);
    if n == 0 && m == 0 {
        return None;
    }
    for (left, right) in source.iter_mut().zip(right) {
        *left = left.max(right);
    }
    let mut shaped = [0.0; BINS];
    let shaped = (observer.read_layer_wave(2, &mut shaped) > 0).then_some(shaped);
    let observed = ObservedIr {
        stamp: panel.stamp,
        generation,
        seconds,
        kernel_seconds,
        source,
        shaped,
    };
    ui.data_mut(|data| data.insert_temp(ui.id().with("observed-ir"), observed.clone()));
    Some(observed)
}

/// The IR of a device that no running graph observes: bypassed, or waiting for its next graph.
#[derive(Clone, PartialEq)]
enum IrSource {
    Factory(usize),
    Saved(String),
}

type PreparedIr = Arc<OnceLock<Option<ChamberIrPreview>>>;

fn prepared_ir(ui: &Ui, panel: &Panel<'_>, ir: usize) -> Option<PreparedIr> {
    let source = if ir < USER {
        IrSource::Factory(ir)
    } else {
        IrSource::Saved(panel.card.value["state"].as_str()?.to_owned())
    };
    let key = ui.id().with("prepared-ir");
    if let Some((_, read)) = ui
        .data(|data| data.get_temp::<(IrSource, PreparedIr)>(key))
        .filter(|(prepared, _)| *prepared == source)
    {
        return Some(read);
    }
    let read = PreparedIr::default();
    ui.data_mut(|data| data.insert_temp(key, (source.clone(), Arc::clone(&read))));
    let ctx = ui.ctx().clone();
    let doc = panel.session.document().clone();
    let ready = Arc::clone(&read);
    let started = std::thread::Builder::new()
        .name("ndms-chamber-ir".into())
        .spawn(move || {
            let _ = ready.set(match source {
                IrSource::Factory(index) => ChamberIrPreview::from_builtin(index),
                IrSource::Saved(reference) => saved_ir(&doc, &reference),
            });
            ctx.request_repaint();
        });
    if started.is_err() {
        let _ = read.set(None);
    }
    Some(read)
}

fn saved_ir(doc: &ndms_project::ProjectDocument, reference: &str) -> Option<ChamberIrPreview> {
    if !reference.replace('\\', "/").starts_with("plugin-states/") {
        return None;
    }
    let file;
    let bytes = if let Some(bytes) = doc.staged_plugin_bytes(reference) {
        bytes
    } else {
        use std::io::Read;
        let limit = ndms_project::MAX_STATE_BYTES as u64;
        let mut bytes = Vec::new();
        std::fs::File::open(doc.resolve_bundle_file(reference).ok()?)
            .ok()?
            .take(limit + 1)
            .read_to_end(&mut bytes)
            .ok()?;
        if bytes.len() as u64 > limit {
            return None;
        }
        file = bytes;
        &file
    };
    let readable = ndms_effects::recover_state(20, bytes);
    ChamberIrPreview::from_state(readable.as_deref().unwrap_or(bytes))
        .ok()
        .flatten()
}

fn peak(wave: &[f32; BINS], x: f64) -> f32 {
    wave[(x.clamp(0.0, 1.0) * (BINS - 1) as f64).round() as usize]
        .clamp(0.0, 1.0)
        .sqrt()
}

fn wave(ui: &Ui, rect: Rect, ink: Color32, height: impl Fn(f64) -> f32) {
    let painter = ui.painter().with_clip_rect(rect);
    for col in 0..BINS {
        let x = col as f64 / (BINS - 1) as f64;
        let amplitude = height(x) * (rect.height() * 0.5 - 2.0);
        if amplitude > 0.0 {
            painter.vline(
                x_at(rect, x),
                rect.center().y - amplitude..=rect.center().y + amplitude,
                Stroke::new(1.15, ink),
            );
        }
    }
}

fn convolution(ui: &mut Ui, panel: &mut Panel<'_>, slot: &IrSlot<'_>, c: &Controls) {
    let ir = choice(panel.value(IR), USER);
    let target = &slot.target;
    let stored = slot.selected(panel);
    let user = slot
        .stored
        .map(|ir| ir.name.as_str())
        .filter(|s| !s.is_empty())
        .unwrap_or("User IR");
    let has_user = scope(panel, 16).map_or_else(
        || panel.card.value["state"].is_string() || slot.stored.is_some(),
        |v| v >= 0.5,
    );
    ui.horizontal_wrapped(|ui| {
        let last = if has_user { USER } else { USER - 1 };
        let step = |ui: &mut Ui, panel: &mut Panel<'_>, name, tip: &str, index: usize| {
            let response = ui.small_button(name).on_hover_text(tip);
            c.automation(ui, panel, IR, &response, None);
            if response.clicked() {
                panel.set(IR, index.min(last) as f64 / USER as f64);
            }
        };
        step(ui, panel, "‹", "Previous IR", ir.saturating_sub(1));
        let picker = egui::ComboBox::from_id_salt("chamber-ir-preset")
            .width((ui.max_rect().width() - 72.).clamp(48., 156.))
            .truncate()
            .selected_text(ChamberIrPreview::builtin(ir).map_or(user, |entry| entry.0))
            .show_ui(ui, |ui| {
                let mut group = "";
                for i in 0..USER {
                    let Some((name, category, length)) = ChamberIrPreview::builtin(i) else {
                        continue;
                    };
                    if group != category {
                        ui.weak(category);
                        group = category;
                    }
                    if ui
                        .selectable_label(i == ir, format!("{name}   {length:.1} s"))
                        .clicked()
                    {
                        panel.set(IR, i as f64 / USER as f64);
                    }
                }
                ui.separator();
                if ui
                    .add_enabled(has_user, Button::selectable(ir == USER, user))
                    .clicked()
                {
                    panel.set(IR, 1.0);
                }
                if target.is_some() && ui.button(loc("Load impulse response…")).clicked() {
                    panel.load_ir(None);
                }
            });
        c.automation(ui, panel, IR, &picker.response, None);
        step(ui, panel, "›", "Next IR", ir + 1);
        if target.is_some() && ui.button(loc("Load IR…")).clicked() {
            panel.load_ir(None);
        }
    });

    let Some(plot) = panel.plot(
        ui,
        96.0,
        "Impulse response · Drag to trim · Double-click to reset",
    ) else {
        return;
    };
    let rect = plot.rect;
    let gesture = plot
        .drag(ui)
        .filter(|_| !egui::DragAndDrop::has_any_payload(ui.ctx()));
    if let Some(target) = target {
        ClipSample::drop_on(ui, rect, target.clone());
        if let Some((
            crate::browser::AudioDrop::File(path) | crate::browser::AudioDrop::Library(path),
            _,
        )) = crate::browser::take_audio_drop(ui, rect)
        {
            panel.load_ir(Some(path));
        }
        let response = ui.interact(rect, ui.id().with("chamber-ir-drop"), Sense::hover());
        if response.dnd_hover_payload::<BrowserAudio>().is_some() {
            let frame = role("AccentBright");
            ui.painter()
                .rect_stroke(rect, 3, Stroke::new(2.0, frame), StrokeKind::Inside);
        }
    }

    let missing_user_ir = ir == USER && !has_user;
    if missing_user_ir {
        ui.painter().with_clip_rect(rect).text(
            rect.center(),
            Align2::CENTER_CENTER,
            if target.is_some() {
                "Drop an audio file here"
            } else {
                "User IR unavailable"
            },
            FontId::proportional(11.0),
            role("TextTertiary"),
        );
        return;
    }

    let source_rect = rect.shrink2(egui::vec2(6.0, 8.0));
    let mut start = panel.value(START);
    let mut end = panel.value(END);
    // ChamberViews.cs:126,273
    let hot = gesture
        .map(|g| g.start)
        .or_else(|| plot.response.hover_pos())
        .map(|at| {
            let x = x_fraction(source_rect, at.x);
            (x - start).abs() > (x - end).abs()
        });
    if let Some(g) = gesture {
        let initial = x_fraction(source_rect, g.start.x);
        let next = x_fraction(source_rect, g.at.x);
        if g.reset {
            start = panel.edit(g, START, 0.0);
            end = panel.edit(g, END, 1.0);
        } else if (initial - start).abs() <= (initial - end).abs() {
            start = panel.edit(g, START, next.min(0.9_f64.min(end - 0.02)));
        } else {
            end = panel.edit(g, END, next.max(0.05_f64.max(start + 0.02)));
        }
    }

    let reverse = panel.value(REVERSE) >= 0.5;
    let size = exp(panel.value(SIZE), 0.5, 2.0);
    let max_seconds = [3.0, 6.0, 10.0][choice(panel.value(42), 2)];
    let live = observed_ir(ui, panel);
    let prepared = if live.is_none() && stored.is_none() {
        prepared_ir(ui, panel, ir)
    } else {
        None
    };
    let reading = prepared.as_ref().is_some_and(|read| read.get().is_none());
    let stored = stored.or_else(|| prepared.as_ref()?.get()?.as_ref());
    let observed = live.or_else(|| {
        let Some(ir) = stored else {
            // Keep the last waveform on screen until the new source is decoded.
            return reading.then(|| last_observed(ui)).flatten();
        };
        Some(ObservedIr {
            stamp: panel.stamp,
            generation: None,
            seconds: ir.seconds,
            kernel_seconds: ((end - start).max(0.) * ir.seconds * size).min(max_seconds),
            source: ir.peaks,
            shaped: None,
        })
    });
    let painter = ui.painter();
    if let Some(ir) = &observed {
        painter.hline(
            source_rect.x_range(),
            source_rect.center().y,
            Stroke::new(1.0, role("VizGrid")),
        );
        // ChamberViews.cs:238-274
        let faint = role("VizInk").gamma_multiply_u8(0x22);
        wave(ui, source_rect, faint, |x| peak(&ir.source, x));
        let end = end.max(start);
        let selected_seconds = (end - start) * ir.seconds * size;
        let kernel_seconds = if gesture.is_some() {
            selected_seconds.min(max_seconds)
        } else {
            ir.kernel_seconds
        };
        let audible_end = end.min(start + kernel_seconds / (ir.seconds * size));
        let kept = Rect::from_x_y_ranges(
            x_at(source_rect, start)..=x_at(source_rect, audible_end),
            source_rect.y_range(),
        );
        if kept.width() > 0.0 {
            if let Some(shaped) = ir.shaped.as_ref().filter(|_| gesture.is_none()) {
                wave(ui, kept, role("VizInk"), |x| peak(shaped, x));
            } else {
                let attack =
                    (0.5 * panel.value(ATTACK).powi(2)).max(if start > 0.0005 || reverse {
                        0.002
                    } else {
                        0.0
                    });
                let fade_out = if end < 0.999 || kernel_seconds < selected_seconds {
                    (0.3 * kernel_seconds).min(0.35)
                } else {
                    (kernel_seconds / 4.0).min(0.01)
                };
                wave(ui, kept, role("VizInk"), |x| {
                    let source_x = if reverse { 1.0 - x } else { x };
                    let source_peak = peak(&ir.source, start + source_x * (audible_end - start));
                    let elapsed = x * kernel_seconds;
                    let remaining = (1.0 - source_x) * kernel_seconds;
                    let fade_in = if attack > 0.0 {
                        (elapsed / attack).min(1.0).powi(2)
                    } else {
                        1.0
                    };
                    let fade_out =
                        0.5 - 0.5 * (std::f64::consts::PI * (remaining / fade_out).min(1.0)).cos();
                    source_peak * (fade_in * fade_out) as f32
                });
            }
        }
    } else {
        ui.painter().with_clip_rect(rect).text(
            rect.center(),
            Align2::CENTER_CENTER,
            if reading {
                "Reading IR…"
            } else {
                "IR waveform unavailable"
            },
            FontId::proportional(11.0),
            role("TextTertiary"),
        );
    }

    for (value, inward) in [(start, 4.0), (end, -4.0)] {
        let x = x_at(source_rect, value);
        let y = source_rect.top();
        // ChamberViews.cs:274
        let ink = role(if hot == Some(inward < 0.0) {
            "AccentBright"
        } else {
            "VizInk"
        });
        let stroke = Stroke::new(1.5, ink);
        painter.vline(x, source_rect.y_range(), stroke);
        painter.hline(x.min(x + inward)..=x.max(x + inward), y, stroke);
    }
    ui.horizontal_wrapped(|ui| {
        for (label, value) in [("Start", start), ("End", end)] {
            ui.small(if let Some(ir) = &observed {
                format!("{label} {:.3} s", value * ir.seconds)
            } else {
                format!("{label} {:.1}%", value * 100.0)
            });
        }
        if let Some(ir) = &observed {
            ui.small(format!("IR {:.3} s", ir.seconds));
            if let Some(channels) = scope(panel, 11)
                .or_else(|| stored.map(|s| s.channels as f64))
                .filter(|&n| matches!(n, 1.0 | 2.0 | 4.0))
            {
                if let Some(rate) = scope(panel, 10)
                    .or_else(|| stored.map(|s| s.sample_rate))
                    .filter(|rate| *rate > 0.)
                {
                    let source = match channels {
                        4. => "4-ch",
                        2. => "stereo",
                        _ => "mono",
                    };
                    ui.small(format!("{} kHz · {source}", rate / 1000.));
                }
                let routing = if panel.value(TRUE_STEREO) < 0.5 || channels == 1.0 {
                    "stereo"
                } else if channels == 4.0 {
                    "true stereo"
                } else {
                    "mono-in stereo"
                };
                if ir.kernel_seconds > 0.0 {
                    ui.small(format!("{routing} · {:.1} s IR", ir.kernel_seconds));
                } else {
                    ui.small(routing);
                }
            }
        }
        if reverse {
            ui.small(loc("Reversed"));
        }
        if scope(panel, 8).is_some_and(|v| v >= 0.5) {
            ui.small(loc("Building IR…"));
        }
    });
    let edge = |v| egui::pos2(x_at(source_rect, v), source_rect.center().y);
    let hit = plot
        .response
        .interact_pointer_pos()
        .map(|at| usize::from((at.x - edge(end).x).abs() < (at.x - edge(start).x).abs()));
    panel.graph_fields(ui, &plot, [(START, edge(start)), (END, edge(end))], hit);
}

const DECAY: [usize; 3] = [22, 16, 23];
const LOW_EDGE: f64 = 250.0;

fn decay(ui: &mut Ui, panel: &mut Panel<'_>) {
    let Some(plot) = panel.plot(
        ui,
        96.0,
        "Decay time by frequency · Drag a band or the damping line",
    ) else {
        return;
    };
    let rect = plot.rect;
    let graph = rect
        .shrink2(egui::vec2(6.0, 5.0))
        .with_max_y(rect.bottom() - 15.0);
    let mut d = DECAY.map(|i| panel.value(i));
    let mut damping = panel.value(DAMPING);
    let frozen = panel.value(FREEZE) >= 0.5;
    let band_times = |[low, mid, high]: [f64; 3]| {
        let mid = exp(mid, 0.2, 20.0);
        [mid * exp(low, 0.25, 4.0), mid, mid * exp(high, 0.25, 4.0)]
    };
    let y = |seconds| y_at(graph, norm(seconds, 0.05, 80.0));
    let handles = |d, damping| {
        let hz = exp(damping, 500.0, 18_000.0);
        let bands = [
            70.0,
            (LOW_EDGE * hz).sqrt(),
            ((hz * 20_000.0).sqrt() * 1.2).min(14_000.0),
        ];
        let times = band_times(d);
        [
            egui::pos2(x_at(graph, fraction(bands[0])), y(times[0])),
            egui::pos2(x_at(graph, fraction(bands[1])), y(times[1])),
            egui::pos2(x_at(graph, fraction(bands[2])), y(times[2])),
            egui::pos2(x_at(graph, fraction(hz)), graph.bottom() - 4.0),
        ]
    };
    let hot = plot
        .drag(ui)
        .map(|g| g.start)
        .or_else(|| plot.response.hover_pos())
        .filter(|_| !frozen)
        .map(|at| nearest(at, &handles(d, damping)));
    if let Some(g) = plot.drag(ui).filter(|_| !frozen) {
        let points = handles(d, damping);
        let i = nearest(g.start, &points);
        if i == 3 {
            damping = panel.edit(
                g,
                DAMPING,
                norm(frequency(x_fraction(graph, g.at.x)), 500.0, 18_000.0),
            );
        } else {
            let time = exp(y_fraction(graph, g.at.y), 0.05, 80.0);
            let value = if i == 1 {
                norm(time, 0.2, 20.0)
            } else {
                norm(time / band_times(d)[1], 0.25, 4.0)
            };
            d[i] = panel.edit(g, DECAY[i], value);
        }
    }
    let times = band_times(d);
    let hz = exp(damping, 500.0, 18_000.0);
    frequency_grid(ui, graph);
    let grid = role("VizGrid");
    for seconds in [0.1, 1.0, 10.0] {
        ui.painter()
            .hline(graph.x_range(), y(seconds), Stroke::new(1.0, grid));
    }
    // ChamberViews.cs:461-510
    curve(ui, graph, role("AccentBright"), |x| {
        let f = frequency(x);
        let low = 1.0 / (1.0 + (f / LOW_EDGE).powi(4));
        let high = 1.0 / (1.0 + (hz / f).powi(4));
        let mid = (1.0 - low - high).max(0.0);
        let log_time = low * times[0].ln() + mid * times[1].ln() + high * times[2].ln();
        y((log_time / (low + mid + high)).exp())
    });
    let points = handles(d, damping);
    if !frozen {
        cv_control_region(
            ui,
            &plot.response,
            DAMPING,
            Rect::from_center_size(points[3], egui::vec2(14.0, 14.0)),
        );
    }
    ui.painter().add(Shape::dashed_line(
        &[egui::pos2(points[3].x, graph.top()), points[3]],
        Stroke::new(
            1.0,
            if hot == Some(3) {
                role("AccentBright")
            } else {
                role("Accent").gamma_multiply_u8(0x90)
            },
        ),
        3.0,
        3.0,
    ));
    for (i, p) in points.into_iter().enumerate() {
        ui.painter().circle(
            p,
            3.5,
            role(if hot == Some(i) {
                "AccentBright"
            } else {
                "BgSunken"
            }),
            Stroke::new(
                1.5,
                if frozen && i != 3 {
                    role("TextDisabled")
                } else {
                    role("AccentBright")
                },
            ),
        );
    }
    ui.horizontal_wrapped(|ui| {
        for (label, time) in ["Low", "Mid", "High"].into_iter().zip(times) {
            ui.small(format!("{label} {time:.2} s"));
        }
        ui.small(format!("Damping {:.0} Hz", hz));
        if frozen {
            ui.small(loc("Frozen"));
        }
    });
    if !frozen {
        let hit = plot
            .response
            .interact_pointer_pos()
            .map(|at| nearest(at, &points));
        panel.graph_fields(
            ui,
            &plot,
            [
                (DECAY[0], points[0]),
                (DECAY[1], points[1]),
                (DECAY[2], points[2]),
                (DAMPING, points[3]),
            ],
            hit,
        );
    }
}

fn nearest<const N: usize>(at: Pos2, points: &[Pos2; N]) -> usize {
    points
        .iter()
        .enumerate()
        .min_by(|(_, a), (_, b)| a.distance_sq(at).total_cmp(&b.distance_sq(at)))
        .map_or(0, |(i, _)| i)
}

const EQ: [[usize; 2]; 2] = [[32, 33], [35, 34]];
const CUTS: [(f64, f64); 2] = [(20.0, 2000.0), (1000.0, 20_000.0)];

fn tail_eq(ui: &mut Ui, panel: &mut Panel<'_>) {
    let Some(plot) = panel.plot(ui, 96.0, "Tail EQ · Drag a handle to edit cut and shelf") else {
        return;
    };
    let rect = plot.rect;
    let graph = rect
        .shrink2(egui::vec2(6.0, 5.0))
        .with_max_y(rect.bottom() - 15.0);
    let mut bands = EQ.map(|pair| pair.map(|i| panel.value(i)));
    let hz = |band: usize, value| exp(value, CUTS[band].0, CUTS[band].1);
    let y = |db| y_at(graph, (db + 30.0) / 48.0);
    let points = |bands: [[f64; 2]; 2]| -> [Pos2; 2] {
        std::array::from_fn(|i| {
            egui::pos2(
                x_at(graph, fraction(hz(i, bands[i][0]))),
                y((bands[i][1] - 0.5) * 36.0),
            )
        })
    };
    let held = plot.drag(ui).map(|g| nearest(g.start, &points(bands)));
    if let Some(g) = plot.drag(ui) {
        let i = nearest(g.start, &points(bands));
        let (lo, hi) = CUTS[i];
        bands[i][0] = panel.edit(
            g,
            EQ[i][0],
            norm(frequency(x_fraction(graph, g.at.x)), lo, hi),
        );
        bands[i][1] = panel.edit(
            g,
            EQ[i][1],
            0.5 + (y_fraction(graph, g.at.y) * 48.0 - 30.0) / 36.0,
        );
    }
    frequency_grid(ui, graph);
    ui.painter()
        .hline(graph.x_range(), y(0.0), Stroke::new(1.0, role("VizGrid")));
    // FilterGraphBase.cs:129-136
    curve(ui, graph, role("AccentBright"), |x| {
        y(eq_db(bands, panel.rate, frequency(x)))
    });
    for (i, p) in points(bands).into_iter().enumerate() {
        let fill = role(if held == Some(i) {
            "AccentBright"
        } else {
            "BgSunken"
        });
        ui.painter()
            .circle(p, 3.5, fill, Stroke::new(1.5, role("AccentBright")));
    }
    let nodes = points(bands);
    let hit = plot
        .response
        .interact_pointer_pos()
        .map(|at| nearest(at, &nodes) * 2);
    panel.handle_fields(
        ui,
        &plot,
        [
            (EQ[0][0], nodes[0]),
            (EQ[0][1], nodes[0]),
            (EQ[1][0], nodes[1]),
            (EQ[1][1], nodes[1]),
        ],
        hit,
        2,
    );
}

#[allow(clippy::approx_constant)] // Chamber DSP uses the rounded Butterworth Q.
fn eq_db([[low, low_gain], [high, high_gain]]: [[f64; 2]; 2], rate: f64, hz: f64) -> f64 {
    // The RBJ stages expressed as the magnitude of their bilinear prewarped analog prototypes.
    let warp = |hz: f64| (std::f64::consts::PI * hz / rate).tan();
    let sample = warp(hz.min(rate * 0.49));
    let low_hz = exp(low, 20.0, 2000.0);
    let high_hz = exp(high, 1000.0, 20_000.0);
    let cut = |cutoff: f64, high_pass| {
        let ratio = sample / warp(cutoff.min(rate * 0.45));
        let denom = (1.0 - ratio.powi(2)).powi(2) + (ratio / 0.7071).powi(2);
        let numerator = if high_pass { ratio.powi(4) } else { 1.0 };
        10.0 * (numerator / denom).max(1e-30).log10()
    };
    let shelf = |corner: f64, value: f64, high_shelf: bool| {
        let db = (value - 0.5) * 36.0;
        if db.abs() <= 0.05 {
            return 0.0;
        }
        let gain = 10.0_f64.powf(db / 20.0);
        let corner = warp(corner.min(rate * 0.45));
        let ratio = if high_shelf {
            corner / sample
        } else {
            sample / corner
        };
        10.0 * (gain * (gain + ratio.powi(4)) / (1.0 + gain * ratio.powi(4))).log10()
    };
    let low_cut = if low > 0.001 { cut(low_hz, true) } else { 0.0 };
    let high_cut = if high < 0.999 && high_hz < rate * 0.45 {
        cut(high_hz, false)
    } else {
        0.0
    };
    low_cut
        + shelf((low_hz * 2.0).max(250.0), low_gain, false)
        + shelf((high_hz * 0.5).min(4000.0), high_gain, true)
        + high_cut
}

fn mix(ui: &mut Ui, panel: &mut Panel<'_>) {
    let serial = panel.value(5) >= 0.5;
    let position = choice(panel.value(EQ_POSITION), 2);
    let (_, outer) = ui.allocate_space(egui::vec2(ui.available_width(), 84.0));
    if !ui.is_rect_visible(outer) || outer.width() < 90.0 {
        return;
    }
    let area = outer.shrink2(egui::vec2(6.0, 5.0));
    let at = |x, y| egui::pos2(x_at(area, x), area.top() + area.height() * y);
    let input = at(0.03, 0.36);
    let output = at(0.97, 0.36);
    let conv = at(0.34, 0.16);
    let algo = at(0.34, 0.56);
    let blend = at(0.60, 0.36);
    let mix = at(0.83, 0.36);
    let eq = [at(0.13, 0.36), at(0.70, 0.36), at(0.92, 0.36)][position];
    // ChamberViews.cs:703-704, 749, 792
    let wire = |a, b, on| {
        let ink = role("TextTertiary");
        let ink = if on { ink } else { ink.gamma_multiply_u8(0x60) };
        ui.painter().line_segment([a, b], Stroke::new(1.0, ink))
    };
    let conv_on = panel.value(2) >= 0.5;
    let algo_on = panel.value(3) >= 0.5;
    let split = at(0.13, 0.36);
    wire(input, split, true);
    wire(split, conv, conv_on);
    wire(
        if serial { conv } else { split },
        algo,
        algo_on && (!serial || conv_on),
    );
    wire(conv, blend, conv_on);
    wire(algo, blend, algo_on);
    wire(blend, mix, true);
    wire(mix, output, true);
    let dry = panel.value(43) < 0.5;
    let dry_y = at(0.0, 0.92).y;
    if dry {
        let dry_in = egui::pos2(input.x, dry_y);
        let dry_out = egui::pos2(mix.x, dry_y);
        wire(input, dry_in, true);
        wire(dry_in, dry_out, true);
        wire(dry_out, mix, true);
    }
    for (p, label) in [(input, "In"), (mix, "Mix"), (output, "Out")] {
        ui.painter().circle_filled(p, 2.5, role("TextTertiary"));
        let label_y = if p == mix { 11.0 } else { -10.0 };
        ui.painter().text(
            p + egui::vec2(0.0, label_y),
            Align2::CENTER_CENTER,
            label,
            FontId::proportional(9.0),
            role("TextSecondary"),
        );
    }

    let block = |at, width| Rect::from_center_size(at, egui::vec2(width, 21.0));
    let width = (area.width() * 0.26).clamp(26.0, 82.0);
    let wide = width >= 66.0;
    // ChamberViews.cs:749-752
    let engine = |label: &'static str, on: bool| {
        let [fill, edge, ink] = if on {
            ["SurfaceCard", "BorderDefault", "TextPrimary"]
        } else {
            ["BgSunken", "TextDisabled", "TextDisabled"]
        }
        .map(role);
        move |ui: &mut Ui| {
            let widgets = &mut ui.visuals_mut().widgets;
            widgets.inactive.bg_stroke.color = edge;
            widgets.hovered.bg_stroke.color = role("AccentBright");
            ui.add(Button::new(egui::RichText::new(label).color(ink)).fill(fill))
        }
    };
    for (index, at, label, on) in [
        (2, conv, if wide { "Convolution" } else { "Conv" }, conv_on),
        (3, algo, if wide { "Algorithm" } else { "Algo" }, algo_on),
    ] {
        if ui.put(block(at, width), engine(label, on)).clicked() {
            panel.set(index, f64::from(u8::from(!on)));
        }
    }
    if ui
        .put(block(eq, 24.0), engine("EQ", true))
        .on_hover_text(format!("EQ at {} · Click to move", EQ_POSITIONS[position]))
        .clicked()
    {
        panel.set(EQ_POSITION, ((position + 1) % 3) as f64 / 2.0);
    }

    let blend = panel.value(0) * 100.0;
    ui.horizontal_wrapped(|ui| {
        ui.small(format!("Conv : Algo  {:.0}:{blend:.0}", 100.0 - blend));
        ui.small(format!("Width {:.0}%", panel.value(40) * 200.0));
        let bass_mono = panel.value(41);
        if bass_mono > 0.001 {
            ui.small(format!("Mono below {:.0} Hz", exp(bass_mono, 30.0, 500.0)));
        }
        if let Some(ducking) = scope(panel, 4).filter(|db| *db > 0.05) {
            ui.small(format!("Ducking −{ducking:.1} dB"));
        }
    });
}

#[cfg(test)]
mod tests;
