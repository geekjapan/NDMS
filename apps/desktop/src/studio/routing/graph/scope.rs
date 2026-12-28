// SPDX-License-Identifier: AGPL-3.0-only
// Scope display follows Nota ModularView.Scope.cs at ea4778c2.
// Copyright (c) 2026 Nota DAW Team and contributors.

use std::{
    collections::BTreeMap,
    sync::{Arc, Weak},
    time::Duration,
};

use eframe::egui::{self, Align2, Rect, Sense, Stroke, Ui};
use ndms_engine::{SCOPE_CAPACITY, ScopeSample, scope_trace};
use serde_json::Value;

use super::{Jack, Language, Node, NodeId};
use crate::{playback::cv_monitors::CvReadback, theme};

const BEATS: [f64; 8] = [0.25, 0.5, 1.0, 2.0, 4.0, 8.0, 16.0, 32.0];
const ZOOMS: [u32; 4] = [1, 2, 4, 8];

#[derive(Clone, Copy)]
pub(super) struct Config {
    milliseconds: f64,
    beat_step: usize,
    sync: bool,
    zoom: usize,
    trigger: bool,
}

impl Config {
    pub(super) fn read(row: &Value) -> Self {
        let field = |name, default| row[name].as_f64().unwrap_or(default);
        let flag = |name| {
            row[name]
                .as_bool()
                .unwrap_or_else(|| field(name, 0.0) > 0.5)
        };
        let beat = field("scopeWindowBeats", 4.0);
        let zoom = field("scopeZoom", 1.0);
        Self {
            milliseconds: field("scopeWindowMs", 1000.0).clamp(50.0, 8000.0),
            beat_step: BEATS
                .iter()
                .enumerate()
                .min_by(|(_, a), (_, b)| (*a - beat).abs().total_cmp(&(*b - beat).abs()))
                .map_or(4, |(index, _)| index),
            sync: flag("scopeSync"),
            zoom: [1.5, 3.0, 6.0]
                .into_iter()
                .filter(|&threshold| zoom >= threshold)
                .count(),
            trigger: flag("scopeTrigger"),
        }
    }

    pub(super) fn seconds(self, bpm: f64) -> f64 {
        if self.sync {
            BEATS[self.beat_step] * 60.0 / bpm.max(1.0)
        } else {
            self.milliseconds / 1000.0
        }
    }
}

struct State {
    config: Config,
    held: Option<Vec<ScopeSample>>,
}

#[derive(Default)]
pub(super) struct Editor {
    nodes: BTreeMap<NodeId, State>,
    stream: Weak<()>,
    history: Vec<ScopeSample>,
    x: Vec<f64>,
    y: Vec<f32>,
}

impl Editor {
    pub(super) fn set_stream(&mut self, cv: Option<CvReadback<'_>>) {
        let stream = cv.map_or_else(Weak::new, |cv| Arc::downgrade(cv.stream()));
        if !self.stream.ptr_eq(&stream) {
            for scope in self.nodes.values_mut() {
                scope.held = None;
            }
            self.stream = stream;
        }
    }

    pub(super) fn retain(&mut self, nodes: &[Node]) {
        self.nodes
            .retain(|id, _| nodes.iter().any(|node| node.id == *id));
    }

    pub(super) fn draw(
        &mut self,
        ui: &mut Ui,
        node: &Node,
        rect: Rect,
        wired: bool,
        cv: Option<CvReadback<'_>>,
        language: Language,
    ) {
        let NodeId::Modulator(track, modulator) = node.id else {
            return;
        };
        let observer = cv.and_then(|cv| cv.node(track, modulator));
        let value = observer
            .map(|observer| observer.value.get())
            .filter(|value| value.is_finite());
        let Some(config) = node.scope else {
            if let Some(value) = value {
                let top = rect.top() + if node.inputs.len() > 1 { 74.0 } else { 52.0 };
                let body = Rect::from_min_max(
                    egui::pos2(rect.left() + 8.0, top),
                    rect.right_bottom() - egui::vec2(18.0, 4.0),
                );
                ui.put(
                    body,
                    egui::Label::new(theme::secondary(format!("CV {value:+.3}"))),
                );
            }
            return;
        };
        let state = self
            .nodes
            .entry(node.id)
            .or_insert(State { config, held: None });
        if !wired {
            state.held = None;
        }
        let [
            settings,
            patch,
            unavailable,
            waiting,
            freeze,
            live,
            rising,
            window,
            zoom,
        ] = match language {
            Language::English => [
                "Scope settings",
                "Patch CV A to read a trace",
                "Waiting for audio graph",
                "Waiting for CV samples",
                "Freeze",
                "Resume",
                "Rising trigger",
                "Window",
                "Vertical zoom",
            ],
            Language::Japanese => [
                "スコープ設定",
                "CV A に入力を接続",
                "オーディオグラフを待機",
                "CV サンプルを待機",
                "固定",
                "再開",
                "立ち上がりトリガー",
                "時間幅",
                "縦方向の拡大",
            ],
        };
        let rect = Rect::from_min_max(
            egui::pos2(rect.left() + 8.0, rect.top() + 54.0),
            rect.right_bottom() - egui::vec2(18.0, 8.0),
        );
        let scope = observer
            .and_then(|observer| observer.scope.as_ref())
            .filter(|_| wired);
        if scope.is_some() && state.held.is_none() && cv.is_some_and(|cv| cv.running) {
            ui.ctx().request_repaint_after(Duration::from_millis(33));
        }

        let painter = ui.painter_at(rect);
        painter.rect_filled(rect, 3.0, theme::WELL);
        let response = ui
            .interact(rect, ui.id().with((node.id, "scope")), Sense::click())
            .on_hover_text(settings);
        response.widget_info(|| {
            egui::WidgetInfo::labeled(
                egui::WidgetType::Button,
                true,
                format!("{} · {settings}", node.title),
            )
        });
        if let Some(scope) = scope
            && state.held.is_none()
        {
            self.history.resize(SCOPE_CAPACITY, ScopeSample::default());
            let len = scope.read(&mut self.history);
            self.history.truncate(len);
        } else {
            self.history.clear();
        }
        let samples = state.held.as_deref().unwrap_or(&self.history);
        if samples.len() >= 2 {
            let plot = Rect::from_min_max(
                rect.min + egui::vec2(4.0, 4.0),
                rect.max - egui::vec2(4.0, 20.0),
            );
            let mid = plot.center().y;
            for quarter in [0.25, 0.5, 0.75] {
                let x = plot.left() + plot.width() * quarter;
                painter.line_segment(
                    [egui::pos2(x, plot.top()), egui::pos2(x, plot.bottom())],
                    Stroke::new(1.0, theme::LINE),
                );
            }
            painter.line_segment(
                [egui::pos2(plot.left(), mid), egui::pos2(plot.right(), mid)],
                Stroke::new(1.0, theme::LINE),
            );
            self.x.resize(samples.len(), 0.0);
            self.y.resize(samples.len(), 0.0);
            let config = state.config;
            let trace = scope_trace(
                samples,
                config.seconds(cv.map_or(120.0, |cv| cv.bpm)),
                config.trigger,
                &mut self.x,
                &mut self.y,
            );
            if trace.triggered {
                painter.line_segment(
                    [
                        egui::pos2(plot.left(), mid - 4.0),
                        egui::pos2(plot.left(), mid + 4.0),
                    ],
                    Stroke::new(2.0, Jack::Cv.color()),
                );
            }
            let scale = ZOOMS[config.zoom] as f32 / 1.15;
            let points = self.x[..trace.count]
                .iter()
                .zip(&self.y)
                .filter(|(_, y)| y.is_finite())
                .map(|(&x, &y)| {
                    egui::pos2(
                        plot.left() + x as f32 * plot.width(),
                        mid - (y * scale).clamp(-1.0, 1.0) * plot.height() * 0.5,
                    )
                })
                .collect::<Vec<_>>();
            painter
                .with_clip_rect(plot.intersect(painter.clip_rect()))
                .add(egui::Shape::line(
                    points,
                    Stroke::new(1.4, Jack::Cv.color()),
                ));
            let caption = if config.sync {
                format!("{} beats", BEATS[config.beat_step])
            } else {
                format!("{:.0} ms", config.milliseconds)
            };
            let caption = value.map_or_else(
                || caption.clone(),
                |value| format!("{caption} · {value:+.3}"),
            );
            painter.text(
                rect.center_bottom() - egui::vec2(0.0, 9.0),
                Align2::CENTER_CENTER,
                caption,
                theme::readable(10.0),
                theme::MUTED,
            );
        } else {
            let hint = if !wired {
                patch
            } else if scope.is_none() {
                unavailable
            } else {
                waiting
            };
            ui.put(
                rect.shrink(4.0),
                egui::Label::new(theme::secondary(hint))
                    .selectable(false)
                    .wrap(),
            );
        }

        egui::Popup::menu(&response)
            .close_behavior(egui::PopupCloseBehavior::CloseOnClickOutside)
            .show(|ui| {
                ui.horizontal(|ui| {
                    ui.selectable_value(&mut state.config.sync, false, "ms");
                    ui.selectable_value(&mut state.config.sync, true, "beats");
                });
                if state.config.sync {
                    ui.add(
                        egui::Slider::new(&mut state.config.beat_step, 0..=BEATS.len() - 1)
                            .text(window)
                            .custom_formatter(|index, _| {
                                format!("{} beats", BEATS[index as usize])
                            }),
                    );
                } else {
                    ui.add(
                        egui::Slider::new(&mut state.config.milliseconds, 50.0..=8000.0)
                            .text(window)
                            .suffix(" ms")
                            .logarithmic(true)
                            .max_decimals(0),
                    );
                }
                ui.add(
                    egui::Slider::new(&mut state.config.zoom, 0..=ZOOMS.len() - 1)
                        .text(zoom)
                        .custom_formatter(|index, _| format!("{}×", ZOOMS[index as usize])),
                );
                ui.checkbox(&mut state.config.trigger, rising);
                if state.held.is_some() {
                    if ui.button(live).clicked() {
                        state.held = None;
                    }
                } else if ui
                    .add_enabled(self.history.len() >= 2, egui::Button::new(freeze))
                    .clicked()
                {
                    state.held = Some(self.history.clone());
                }
            });
    }
}
