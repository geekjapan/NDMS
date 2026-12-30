// SPDX-License-Identifier: AGPL-3.0-only

use std::collections::BTreeMap;
use std::io;
use std::sync::Arc;
use std::time::Duration;

use eframe::egui::{self, Align2, Pos2, Rect, Sense, Stroke, Ui, Vec2};
use ndms_session::{Command, DeviceKind, ProjectSession, Stamp, TrackId};

use super::{Strip, StudioInput};
use crate::settings::{Language, loc};
use crate::{devices_editor::ModularCardSize, theme};

pub(crate) mod activity;
mod cables;
mod cv;
mod keys;
mod layout;
mod midi;
mod model;
pub(crate) mod modulate;
mod modulators;
mod scope;
mod shortcuts;
mod status;
#[cfg(test)]
mod tests;
mod zoom;

use cables::{Cable, curve};
use layout::{COORDINATE_LIMIT, Layout, Placement};
use model::{Graph, Jack, Node, NodeId, Port, Signals};

const HEADER: f32 = 26.0;
const JACK_RADIUS: f32 = 8.0;

#[derive(Clone, Copy, Default, PartialEq)]
pub(super) enum View {
    #[default]
    Routes,
    Global,
    Track,
}

#[derive(Default)]
pub(in crate::studio) struct Editor {
    pub(super) view: View,
    pub(super) detached: bool,
    pub(in crate::studio) focus_detached: bool,
    layout: Option<Layout>,
    scope: Option<TrackId>,
    projection: Option<(Stamp, Graph)>,
    approval_revision: u64,
    patch: Option<(Stamp, Port)>,
    refusal: Option<status::Refusal>,
    cables: cables::Selection,
    cv: cv::Editor,
    cv_scopes: scope::Editor,
    front: Option<NodeId>,
    focused: Option<NodeId>,
    reveal: Option<NodeId>,
    search: String,
    no_match: bool,
    signals: Signals,
    selected_paths: bool,
    fit: bool,
    zoom: zoom::Zoom,
    panning: bool,
    canvas_transform: egui::emath::TSTransform,
    summaries: bool,
    viewport: Option<(Stamp, View, Option<TrackId>, Rect, Pos2)>,
    palette_node: Option<(NodeId, Option<Pos2>)>,
}

fn select(node: &Node, input: &mut StudioInput) {
    match node.track() {
        Some(TrackId::MASTER) => input.select_master = true,
        track => input.select_track = track,
    }
}

// Nota ModularView.IslandNode counts one source and one output per track.
fn track_summary(strip: &Strip<'_>, language: Language) -> String {
    use crate::song::array;
    let data = strip.data;
    let instrument = data["type"] == 1;
    let midi = if instrument {
        array(&data["midiEffects"]).len()
    } else {
        0
    };
    let devices = array(&data["devices"]).len();
    let mods = array(&data["modulators"]).len();
    let cv = array(&data["cvLinks"]).len();
    let nodes = 2 + midi + devices + mods;
    let source = if instrument {
        super::label(&data["instrument"]["name"]).unwrap_or(language.text("Instrument"))
    } else {
        language.text("Audio in")
    };
    let name = &strip.name;
    match language {
        Language::English => {
            let mod_unit = if mods == 1 { "modulator" } else { "modulators" };
            let unit = if devices == 1 { "device" } else { "devices" };
            format!(
                "{name} · {nodes} nodes · {midi} MIDI FX · {source} → {devices} {unit} → Out · {mods} {mod_unit} · {cv} CV"
            )
        }
        Language::Japanese => format!(
            "{name} · {nodes} ノード · MIDI FX {midi} · {source} → デバイス {devices} → 出力 · モジュレーター {mods} · CV {cv}"
        ),
    }
}

impl Editor {
    pub(in crate::studio) fn shows_track_headers(&self) -> bool {
        self.view == View::Track && !self.detached
    }

    pub(super) fn toggle(&mut self, view: View) {
        self.view = if self.view == view {
            View::Routes
        } else {
            view
        };
        self.patch = None;
        self.cv = cv::Editor::default();
        self.reveal = None;
    }

    pub(in crate::studio) fn show_track_diagram(&mut self) {
        if self.view != View::Track {
            self.toggle(View::Track);
        }
    }

    pub(in crate::studio) fn palette_position(
        &self,
        pointer: Option<Pos2>,
        stamp: Stamp,
        track: Option<TrackId>,
    ) -> Option<Pos2> {
        let (drawn, view, scope, bounds, origin) = self.viewport?;
        if drawn != stamp || view != self.view || (view == View::Track && scope != track) {
            return None;
        }
        let point = pointer
            .map(|pos| self.canvas_transform.inverse() * pos)
            .filter(|point| bounds.contains(*point));
        Some((point.unwrap_or_else(|| bounds.center()) - origin).to_pos2())
    }

    pub(in crate::studio) fn reveal_palette_modulator(
        &mut self,
        track: TrackId,
        id: i32,
        position: Option<Pos2>,
    ) {
        if self.view == View::Routes {
            self.toggle(View::Track);
        }
        self.summaries = false;
        self.signals.cv = true;
        self.selected_paths = false;
        let node = NodeId::Modulator((track != TrackId::MASTER).then_some(track), id);
        self.palette_node = Some((node, position));
        self.front = Some(node);
    }

    pub(in crate::studio) fn layout_changed(&self) -> bool {
        self.layout.as_ref().is_some_and(|layout| layout.changed)
    }

    pub(in crate::studio) fn load_layout(&mut self, session: &ProjectSession) {
        let layout = Layout::load(session.document().root(), || {
            Graph::read(session, &super::strips(session), None)
        });
        self.zoom.global = layout.scale;
        self.layout = Some(layout);
    }

    pub(in crate::studio) fn save_layout(&mut self, session: &ProjectSession) -> io::Result<()> {
        if let Some(layout) = self.layout.as_mut().filter(|layout| {
            layout.changed
                || !layout.positions.is_empty()
                || !layout.track_positions.is_empty()
                || !layout.card_sizes.is_empty()
                || !layout.scope_configs.is_empty()
        }) {
            layout.save(
                session.document().root(),
                &Graph::read(session, &super::strips(session), None),
            )?;
        }
        Ok(())
    }

    pub(super) fn show(
        &mut self,
        ui: &mut Ui,
        session: &ProjectSession,
        strips: &[Strip<'_>],
        (selected, language, header_target): (Option<TrackId>, Language, Option<(TrackId, Rect)>),
        cards: &mut crate::studio::ModularCards<'_>,
        input: &mut StudioInput,
    ) {
        let stamp = session.stamp();
        let devices = &mut *cards.editor;
        let device_edits = cards.editable;
        let cv_readback = cards.cv_readback;
        let scope = selected.filter(|_| self.view == View::Track);
        let view_changed = self.scope.is_some() != scope.is_some();
        let scope_changed = self.scope != scope;
        if scope_changed {
            self.scope = scope;
            self.patch = None;
            self.refusal = None;
            self.cv = cv::Editor::default();
            self.focused = None;
        }
        let approval_revision = devices.plugin_approval_revision();
        let graph_changed = view_changed
            || self.approval_revision != approval_revision
            || self.projection.as_ref().is_some_and(|(_, graph)| {
                graph.cv_ports.len() != devices.cv_ports.len()
                    || graph.cv_ports.iter().any(|(id, ports)| {
                        devices
                            .cv_ports
                            .get(id)
                            .is_none_or(|now| !Arc::ptr_eq(now, ports))
                    })
            })
            || self
                .projection
                .as_ref()
                .is_none_or(|(old, _)| *old != stamp);
        if graph_changed {
            if self
                .projection
                .as_ref()
                .is_some_and(|(old, _)| old.generation != stamp.generation)
            {
                self.layout = None;
                self.cv = cv::Editor::default();
                self.cv_scopes = scope::Editor::default();
                self.front = None;
                self.focused = None;
                self.reveal = None;
                self.search.clear();
                self.no_match = false;
            }
            self.patch = None;
            self.cv = self.cv.after_edit();
            let graph = Graph::project(session, strips, scope.is_none(), Some(devices));
            self.approval_revision = approval_revision;
            self.cv_scopes.retain(&graph.nodes);
            self.projection = Some((stamp, graph));
        }
        self.cv_scopes.set_stream(cv_readback);
        if self.layout.is_none() {
            self.load_layout(session);
        }
        let (_, graph) = self
            .projection
            .as_ref()
            .expect("current routing projection");
        let [find, audio, midi, cv, paths, no_match] = [
            "Find device or track",
            "Audio",
            "MIDI",
            "CV",
            "Selected paths",
            "No matching nodes",
        ]
        .map(|label| language.text(label));
        let mut scroll_to = self.reveal.take().filter(|id| {
            graph.nodes.iter().any(|node| {
                node.id == *id
                    && scope.is_none_or(|track| node.track() == Some(track))
                    && self.signals.shows_node(node)
            })
        });
        if let Some(id) = scroll_to {
            self.focused = Some(id);
        }
        let mut zoom_step = None;
        ui.horizontal_wrapped(|ui| {
            if self.view == View::Global {
                let caption = language.text("Track summaries");
                if ui.checkbox(&mut self.summaries, caption).changed() {
                    self.patch = None;
                    self.cv = cv::Editor::default();
                    self.viewport = None;
                }
                if self.summaries {
                    return;
                }
            }
            zoom_step = zoom::buttons(ui, self.canvas_transform.scaling, language);
            let fit = language.text("Fit");
            ui.toggle_value(&mut self.fit, fit);
            let label = ui.label(find);
            let search = ui
                .add(egui::TextEdit::singleline(&mut self.search).desired_width(155.0))
                .labelled_by(label.id);
            let filters_changed = [
                ui.checkbox(&mut self.signals.audio, audio).changed(),
                ui.checkbox(&mut self.signals.midi, midi).changed(),
                ui.checkbox(&mut self.signals.cv, cv).changed(),
                ui.checkbox(&mut self.selected_paths, paths).changed(),
            ]
            .into_iter()
            .any(|changed| changed);
            if search.changed() || filters_changed || graph_changed || scope_changed {
                self.patch = None;
                if search.changed() || filters_changed || scope_changed {
                    self.cv = cv::Editor::default();
                }
                let found = graph.search(strips, &self.search, &self.signals, scope);
                self.no_match = !self.search.trim().is_empty() && found.is_none();
                if search.changed()
                    && let Some(node) = found
                {
                    self.focused = Some(node.id);
                    scroll_to = Some(node.id);
                    if self.view == View::Global {
                        // A result must be readable in a small overview
                        // (ModularView.Global.cs:341).
                        self.zoom.set(View::Global, self.zoom.global.max(0.85));
                    }
                    select(node, input);
                }
            }
            if self.no_match {
                ui.label(theme::secondary(no_match));
            }
            self.cv.show_status(ui, language);
        });
        if self.view == View::Global && self.summaries {
            egui::ScrollArea::vertical()
                .id_salt("track-summaries")
                .show(ui, |ui| {
                    for strip in strips {
                        ui.push_id(strip.id, |ui| {
                            let title = track_summary(strip, language);
                            if ui
                                .selectable_label(Some(strip.id) == selected, title)
                                .clicked()
                            {
                                input.select_track = Some(strip.id);
                            }
                        });
                    }
                });
            if input.select_track.is_some() {
                self.show_track_diagram();
            }
            return;
        }
        let focused = self
            .focused
            .filter(|id| graph.nodes.iter().any(|node| node.id == *id));
        let paths = focused
            .filter(|_| self.selected_paths)
            .map(|id| graph.paths(id));
        let layout = self.layout.as_mut().expect("current routing layout");
        if let Some(track) = scope {
            devices.refresh_modular(session, track);
        }
        let palette_node = self
            .palette_node
            .take()
            .filter(|(id, _)| graph.nodes.iter().any(|node| node.id == *id));
        let mut nodes: Vec<_> = if let Some(track) = scope {
            layout.track_nodes(
                graph
                    .nodes
                    .iter()
                    .filter(|node| node.track() == Some(track)),
                graph,
            )
        } else {
            graph
                .nodes
                .iter()
                .map(|node| {
                    let mut placement = layout
                        .positions
                        .get(&node.id)
                        .copied()
                        .unwrap_or_else(|| Placement::default_for(node, node.row));
                    if graph.rack_details.contains_key(&node.id) {
                        let ports = node.inputs.len().max(node.outputs.len());
                        placement.size.y = placement.size.y.max(HEADER + 21. * ports as f32 + 32.);
                    }
                    (node, placement)
                })
                .collect()
        };
        nodes.sort_by_key(|(node, _)| self.front == Some(node.id));

        let (min, max) =
            nodes
                .iter()
                .fold((Vec2::ZERO, Vec2::ZERO), |(min, max), (_, placement)| {
                    let position = placement.position.to_vec2();
                    (
                        min.min(position - Vec2::splat(12.0)),
                        max.max(position + placement.size),
                    )
                });
        let home = min;
        let scale = self.zoom.of(self.view);
        let available = ui.available_size() / scale;
        let current_scroll = scope.map_or(layout.scroll, |track| {
            layout
                .track_scrolls
                .get(&track)
                .copied()
                .unwrap_or_default()
        });
        let scroll_offset = scroll_to
            .and_then(|id| nodes.iter().find(|(node, _)| node.id == id))
            .map_or(current_scroll, |(_, placement)| {
                (placement.position.to_vec2() - min + (placement.size - available) * 0.5)
                    .max(Vec2::ZERO)
            });
        // Measure the full layout before filtering so hidden nodes keep their positions.
        nodes.retain(|(node, _)| {
            self.signals.shows_node(node)
                && paths.as_ref().is_none_or(|paths| paths.contains(&node.id))
        });
        let bounds = nodes.iter().fold(Rect::NOTHING, |r, (_, p)| {
            r.union(Rect::from_min_size(p.position, p.size))
        });
        let layer = ui.layer_id();
        let fitted = self.fit && bounds.is_positive();
        let end = (max - min + Vec2::splat(16.0) - available).max(Vec2::ZERO);
        let outside = current_scroll.min_elem() < 0.0 || (current_scroll - end).max_elem() > 1.0;
        let room = !fitted && (scale != 1.0 || outside);
        let panned = shortcuts::pan(ui, ui.available_rect_before_wrap(), &mut self.panning);
        let mut canvas;
        let mut transform = egui::emath::TSTransform::IDENTITY;
        let mut min = min;
        let mut max = max;
        let mut available = available;
        let mut scroll_offset = scroll_offset;
        let ui = if fitted {
            (canvas, transform) = shortcuts::fitted_canvas(ui, self.view, bounds);
            available = canvas.available_size();
            let half = (available * 0.5).max(bounds.size() * 0.5 + Vec2::splat(8.));
            min = bounds.center().to_vec2() - half;
            max = min + half * 2. - Vec2::splat(16.);
            scroll_offset = (half - available * 0.5).max(Vec2::ZERO);
            &mut canvas
        } else {
            let ui = if scale == 1.0 {
                ui
            } else {
                (canvas, transform) = zoom::canvas(ui, scale);
                &mut canvas
            };
            if room {
                // Room around the nodes lets every point stay under the pointer.
                min -= available;
                max += available;
                scroll_offset += available;
            }
            scroll_offset = (scroll_offset - panned / scale).max(Vec2::ZERO);
            ui
        };
        self.canvas_transform = transform;
        let mut locate: Option<&Node> = None;
        let viewport = egui::ScrollArea::both()
            .id_salt("routing-graph-scroll")
            .auto_shrink([false, false])
            .scroll_source(egui::scroll_area::ScrollSource {
                drag: !self.panning,
                ..egui::scroll_area::ScrollSource::ALL
            })
            .scroll_offset(scroll_offset)
            .show(ui, |ui| {
                let size = (max - min + Vec2::splat(16.0)).max(available);
                let (_, canvas) = ui.allocate_space(size);
                let origin = canvas.min - min;
                let painter = ui.painter();
                painter.rect_filled(canvas, 0.0, theme::role("CanvasBg"));

                let positioned: BTreeMap<_, _> = nodes
                    .iter()
                    .map(|(node, placement)| {
                        (
                            node.id,
                            (
                                *node,
                                Rect::from_min_size(
                                    origin + placement.position.to_vec2(),
                                    placement.size,
                                ),
                            ),
                        )
                    })
                    .collect();
                let anchor = |port: Port, output: bool| {
                    if !self.signals.shows(port.1) {
                        return None;
                    }
                    let (node, rect) = positioned.get(&port.0)?;
                    port_anchor(node, *rect, port.1, output)
                };

                let now = ui.input(|i| i.time);
                if scope.is_none()
                    && let Some(activity) = cards.activity
                {
                    activity.request();
                    ui.ctx().request_repaint_after(Duration::from_millis(33));
                }
                let drawn: Vec<_> = graph
                    .wires
                    .iter()
                    .filter_map(|wire| {
                        let from = anchor(wire.from, true)?;
                        Some(Cable::new(wire, from, anchor(wire.to, false)?))
                    })
                    .collect();
                let cables = self.cables.sense(
                    ui,
                    canvas,
                    transform.scaling,
                    (graph, &drawn),
                    |point| positioned.values().any(|(_, rect)| rect.contains(point)),
                    cards.shortcuts,
                );
                for cable in &drawn {
                    let wire = cable.wire;
                    let color = if wire.from.0.is_missing() {
                        theme::role("Danger")
                    } else {
                        wire.from.1.color() // ModularView.cs:2572
                    };
                    let color = if scope.is_none()
                        && wire.from.1 != Jack::Cv
                        && !wire.from.0.is_missing()
                    {
                        color.gamma_multiply(activity::opacity(
                            cards.activity,
                            session,
                            graph,
                            wire,
                            positioned[&wire.from.0].0.owner,
                            now,
                        ))
                    } else {
                        color
                    };
                    let mut width = 2.0;
                    if let NodeId::Modulator(track, id) = wire.from.0
                        && let Some(readback) = cv_readback.filter(|cv| cv.running)
                        && let Some(observer) = readback.node(track, id)
                    {
                        let value = observer.value.get();
                        if value.is_finite() {
                            width += 1.5 * value.abs().min(1.0);
                        }
                        ui.ctx().request_repaint_after(Duration::from_millis(33));
                    }
                    let stroke = if cables.hot(wire) {
                        Stroke::new(
                            width + 1.0,
                            theme::role(if wire.from.1 == Jack::Cv {
                                "AccentBright"
                            } else {
                                "TextPrimary"
                            }),
                        )
                    } else {
                        Stroke::new(width, color)
                    };
                    cable.draw(painter, stroke);
                }
                cables.popup(|ui, wire| {
                    if wire.cv.is_some() {
                        locate = self.cv.inspect_wire(
                            ui,
                            (graph, strips, wire),
                            scope.is_none(),
                            language,
                            input,
                        );
                    } else if matches!(wire.to.1, Jack::CvA | Jack::CvB) {
                        cv::inspect_input(
                            ui,
                            session,
                            graph,
                            (wire.to, scope.is_none()),
                            language,
                            input,
                        );
                    } else if let Some(track) = graph.midi_target(session, wire) {
                        midi::inspect(ui, session, strips, track, language, input);
                    } else {
                        cables::inspect(ui, session, strips, (graph, wire), language, input);
                    }
                });
                if cables.delete
                    && let Some(wire) = cables.selected()
                {
                    if wire.from.1 == Jack::Cv {
                        cv::remove(session, wire, input);
                    } else {
                        input
                            .commands
                            .extend(graph.command(session, strips, wire.from, wire.to, false));
                    }
                }

                let mut cv_control = None;
                let tracks = crate::song::array(&session.document().manifest()["tracks"]);
                for (node, placement) in &nodes {
                    let rect = positioned[&node.id].1;
                    if !ui.is_rect_visible(rect.expand(JACK_RADIUS)) {
                        continue;
                    }
                    let device = scope.and_then(|track| {
                        let (id, controls) = graph.controls(node.id)?;
                        Some((track, id, controls))
                    });
                    let header = Rect::from_min_size(rect.min, egui::vec2(rect.width(), HEADER));
                    let grip = Rect::from_min_size(rect.max - Vec2::splat(17.0), Vec2::splat(17.0));
                    let title_text = if matches!(node.id, NodeId::MissingKey(..)) {
                        std::borrow::Cow::Borrowed(loc("Missing source"))
                    } else if matches!(node.id, NodeId::MissingMidi(..))
                        && language == Language::Japanese
                    {
                        std::borrow::Cow::Owned(
                            node.title
                                .replace("Missing MIDI source", "不明な MIDI 送信元"),
                        )
                    } else {
                        std::borrow::Cow::Borrowed(node.title.as_str())
                    };
                    let header_response = ui.interact(
                        header,
                        ui.id().with((node.id, "header")),
                        Sense::click_and_drag(),
                    );
                    header_response.widget_info(|| {
                        egui::WidgetInfo::labeled(
                            egui::WidgetType::Button,
                            true,
                            title_text.as_ref(),
                        )
                    });
                    let grip_response = ui
                        .interact(grip, ui.id().with((node.id, "resize")), Sense::drag())
                        .on_hover_cursor(egui::CursorIcon::ResizeNwSe);
                    grip_response.widget_info(|| {
                        egui::WidgetInfo::labeled(
                            egui::WidgetType::Other,
                            true,
                            format!("Resize {}", node.title),
                        )
                    });

                    let painter = ui.painter();
                    let active = focused.map_or_else(
                        || selected.is_some() && node.track() == selected,
                        |id| id == node.id,
                    );
                    // ModularView.cs:1456, 1588, 1621
                    painter.rect_filled(rect, 6.0, theme::role("SurfaceRaised"));
                    let grey = || theme::role("TextTertiary").gamma_multiply_u8(0x1A);
                    // ModularView.cs:1468-1473, ModularView.Global.cs:195
                    let head = if scope.is_none() {
                        node.owner
                            .and_then(|owner| session.track_index(owner))
                            .map_or_else(grey, |track| {
                                let index = crate::song::track_palette_index(tracks, track);
                                theme::track_color(index).gamma_multiply_u8(0x25)
                            })
                    } else if let Some((_, _, controls)) = device {
                        if controls.bypassed {
                            theme::role("SurfaceCard")
                        } else {
                            match controls.stage {
                                DeviceKind::Instrument => theme::ink(0x6D8FB5),
                                DeviceKind::Audio => theme::role("Sage"),
                                DeviceKind::Midi => theme::ink(0x9B7FA6),
                            }
                            .gamma_multiply_u8(0x3D)
                        }
                    } else if matches!(node.id, NodeId::Modulator(..)) {
                        theme::role("Accent").gamma_multiply_u8(0x28)
                    } else {
                        grey()
                    };
                    painter.rect_filled(header, 6.0, head);
                    painter.rect_stroke(
                        rect,
                        6.0,
                        Stroke::new(1.0, theme::role(if active { "Accent" } else { "Seam" })),
                        egui::StrokeKind::Inside,
                    );
                    let mut title = header.shrink2(egui::vec2(8.0, 0.0));
                    if device.is_some() {
                        title.max.x -= 73.0;
                    } else if graph.modulators.contains_key(&node.id) {
                        title.max.x -= 22.0;
                    }
                    let text = painter.with_clip_rect(title);
                    text.text(
                        header.left_center() + egui::vec2(10.0, 0.0),
                        Align2::LEFT_CENTER,
                        title_text.as_ref(),
                        theme::readable(13.0),
                        // ModularView.cs:1488, ModularView.Global.cs:173
                        theme::role(if matches!(node.id, NodeId::MissingMidi(..)) {
                            "TextDisabled"
                        } else if device.is_some_and(|(_, _, controls)| controls.bypassed) {
                            "TextTertiary"
                        } else {
                            "TextPrimary"
                        }),
                    );
                    if let Some(detail) = graph.rack_details.get(&node.id) {
                        header_response
                            .clone()
                            .on_hover_text(format!("{} · {detail}", node.title));
                        painter.with_clip_rect(rect.shrink(5.)).text(
                            rect.left_bottom() + egui::vec2(9., -13.),
                            Align2::LEFT_CENTER,
                            detail,
                            theme::readable(11.0),
                            theme::role("TextTertiary"),
                        );
                    }
                    for step in [5.0, 9.0, 13.0] {
                        painter.line_segment(
                            [
                                rect.right_bottom() - egui::vec2(step, 2.0),
                                rect.right_bottom() - egui::vec2(2.0, step),
                            ],
                            Stroke::new(1.0, theme::role("TextTertiary")),
                        );
                    }

                    if header_response.clicked() && !self.panning {
                        self.focused = Some(node.id);
                        select(node, input);
                    }
                    let [moved, resized] = [&header_response, &grip_response].map(|response| {
                        if self.panning {
                            Vec2::ZERO
                        } else {
                            response.drag_delta()
                        }
                    });
                    if moved != Vec2::ZERO || resized != Vec2::ZERO {
                        let positions = if scope.is_some() {
                            &mut layout.track_positions
                        } else {
                            &mut layout.positions
                        };
                        let position =
                            if scope.is_some() && !layout.canvas_placements.contains(&node.id) {
                                positions
                                    .get(&node.id)
                                    .map_or(Pos2::ZERO, |edit| edit.position)
                            } else {
                                placement.position
                            } + moved;
                        positions.insert(
                            node.id,
                            Placement {
                                position: position.clamp(
                                    egui::pos2(-COORDINATE_LIMIT, -COORDINATE_LIMIT),
                                    egui::pos2(COORDINATE_LIMIT, COORDINATE_LIMIT),
                                ),
                                size: layout::clamp_size(node, placement.size + resized),
                            },
                        );
                        layout.changed = true;
                        self.front = Some(node.id);
                        ui.ctx().request_repaint();
                    }

                    if let Some((track, id, controls)) = device {
                        let size = layout.card_size(node.id, controls.has_small);
                        let chip = Rect::from_min_size(
                            egui::pos2(header.right() - 74.0, header.top() + 2.0),
                            egui::vec2(72.0, HEADER - 2.0),
                        );
                        let mut chip_ui = ui
                            .new_child(egui::UiBuilder::new().id_salt((id, "size")).max_rect(chip));
                        chip_ui.horizontal(|ui| {
                            ui.spacing_mut().item_spacing.x = 2.0;
                            ui.spacing_mut().button_padding.x = 3.0;
                            for (choice, label) in [
                                (ModularCardSize::Xs, "XS"),
                                (ModularCardSize::Small, "S"),
                                (ModularCardSize::Large, "L"),
                            ] {
                                if choice == ModularCardSize::Small && !controls.has_small {
                                    continue;
                                }
                                let button = ui.selectable_label(choice == size, label);
                                button.widget_info(|| {
                                    egui::WidgetInfo::selected(
                                        egui::WidgetType::SelectableLabel,
                                        true,
                                        choice == size,
                                        format!("{} · {label}", node.title),
                                    )
                                });
                                if button.clicked() && choice != size {
                                    layout.card_sizes.insert(node.id, choice);
                                    if let Some(placement) =
                                        layout.track_positions.get_mut(&node.id)
                                    {
                                        placement.size = layout::card_dimensions(choice);
                                    }
                                    layout.changed = true;
                                    ui.ctx().request_repaint();
                                }
                            }
                        });
                        let controls_top = rect.top()
                            + HEADER
                            + 12.0
                            + 21.0 * node.inputs.len().max(node.outputs.len()) as f32;
                        let area = Rect::from_min_max(
                            egui::pos2(rect.left() + 8.0, controls_top),
                            rect.max - egui::vec2(18.0, 5.0),
                        );
                        let mut card = ui.new_child(
                            egui::UiBuilder::new()
                                .id_salt((id, "modular-card"))
                                .max_rect(area),
                        );
                        card.set_clip_rect(area.intersect(ui.clip_rect()));
                        let capture_cv = self.patch.is_some_and(|(_, (source, jack))| {
                            matches!(source, NodeId::Modulator(..))
                                && jack == Jack::Cv
                                && graph.cv_devices.contains_key(&node.id)
                        });
                        // ModularView.Cards.cs:225-247: an instrument keeps the menu of its card.
                        let menu = (controls.stage != DeviceKind::Instrument)
                            .then(|| graph.cv_devices.get(&node.id))
                            .flatten()
                            .map(|&device| modulate::Card {
                                names: graph.names.clone(),
                                track,
                                id,
                                device,
                                ports: graph.cv_ports.get(&device).cloned(),
                                language,
                            });
                        let hit = card.add_enabled_ui(device_edits, |ui| {
                            let remove = controls.show(
                                ui,
                                session,
                                (track, id),
                                (&node.title, language),
                                input,
                            );
                            let body_height = (area.bottom() - ui.cursor().top()).max(0.0);
                            if body_height <= 0.0 {
                                return None;
                            }
                            egui::ScrollArea::both()
                                .id_salt(size as u8)
                                .max_height(body_height)
                                .auto_shrink([false, false])
                                .show(ui, |ui| {
                                    let (hit, choice) = modulate::around(ui, menu, |ui| {
                                        devices.modular_card(
                                            ui,
                                            session,
                                            (track, id, controls.stage, controls.slot),
                                            language,
                                            (size, remove, capture_cv),
                                            &mut input.commands,
                                        )
                                    });
                                    if let Some(choice) = choice {
                                        let song = (graph, session);
                                        self.cv.modulate(ui, song, node, choice, input);
                                    }
                                    hit
                                })
                                .inner
                        });
                        if let Some((parameter, rect)) = hit.inner {
                            cv_control = Some((node.id, parameter, rect));
                        }
                    }

                    let mut readout = rect;
                    if let Some(&kind) = graph.modulators.get(&node.id) {
                        ui.add_enabled_ui(device_edits, |ui| {
                            let keys = cards.shortcuts;
                            modulators::remove(ui, node, &header_response, keys, language, input);
                            if scope.is_some() && node.scope.is_none() {
                                let node = (*node, kind);
                                modulators::show(ui, session, node, rect, language, input);
                            }
                        });
                        if scope.is_some() && node.scope.is_none() {
                            readout = modulators::readout(node, rect);
                        }
                    }

                    if self.signals.cv && matches!(node.id, NodeId::Modulator(..)) {
                        let wired = node.scope.is_some()
                            && graph
                                .wires
                                .iter()
                                .any(|wire| wire.to == (node.id, Jack::CvA));
                        self.cv_scopes.draw(
                            ui,
                            node,
                            readout,
                            wired,
                            cv_readback,
                            (language, layout.scope_configs.get(&node.id).copied()),
                        );
                    }

                    for (outputs, jacks) in [(false, &node.inputs), (true, &node.outputs)] {
                        for &jack in jacks {
                            let port = (node.id, jack);
                            let Some(center) = anchor(port, outputs) else {
                                continue;
                            };
                            let hit =
                                Rect::from_center_size(center, Vec2::splat(2.0 * JACK_RADIUS));
                            let compatible = !outputs
                                && (self.cv.accepts(graph, port)
                                    || self.patch.is_some_and(|(_, from)| {
                                        if from.1 == Jack::Cv {
                                            cv::Editor::accepts_drag(graph, from, port)
                                        } else {
                                            graph
                                                .command(session, strips, from, port, true)
                                                .is_some()
                                        }
                                    }));
                            let painter = ui.painter();
                            painter.circle_filled(
                                center,
                                if compatible { 6.5 } else { 4.5 },
                                jack.color(),
                            );
                            painter.text(
                                center + egui::vec2(if outputs { -10.0 } else { 10.0 }, 0.0),
                                if outputs {
                                    Align2::RIGHT_CENTER
                                } else {
                                    Align2::LEFT_CENTER
                                },
                                loc(jack.name()),
                                theme::readable(11.0),
                                theme::role("TextTertiary"),
                            );

                            let cv_source = jack == Jack::Cv
                                && (graph.can_patch(node, jack)
                                    || graph.cv_devices.contains_key(&node.id));
                            if outputs
                                && (cv_source || scope.is_none() && graph.can_patch(node, jack))
                            {
                                let response = ui
                                    .interact(hit, ui.id().with(port), Sense::click_and_drag())
                                    .on_hover_cursor(egui::CursorIcon::Crosshair);
                                let title = format!("{} · {} out", node.title, jack.name());
                                response.widget_info(|| {
                                    egui::WidgetInfo::labeled(
                                        egui::WidgetType::Button,
                                        true,
                                        &title,
                                    )
                                });
                                let starts_patch =
                                    if cv_source && matches!(node.id, NodeId::Modulator(..)) {
                                        // The first motion can arrive together with the release.
                                        response.is_pointer_button_down_on()
                                            && ui.input(|i| i.pointer.primary_pressed())
                                    } else {
                                        response.drag_started_by(egui::PointerButton::Primary)
                                    };
                                if starts_patch && !self.panning {
                                    self.cv = cv::Editor::default();
                                    self.patch = Some((stamp, port));
                                }
                                let hint = status::hint(jack, language);
                                if self.patch == Some((stamp, port)) {
                                    egui::Tooltip::for_widget(&response).show(|ui| {
                                        ui.label(hint);
                                    });
                                } else {
                                    response.clone().on_hover_text(hint);
                                }
                                if cv_source {
                                    if response.clicked() && !self.panning {
                                        self.patch = None;
                                        self.cv.start(graph, node, port);
                                    }
                                    continue;
                                }
                                response.context_menu(|ui| {
                                    let mut connected = false;
                                    for wire in graph
                                        .wires
                                        .iter()
                                        .filter(|wire| wire.editable && wire.from == port)
                                    {
                                        let Some((to, _)) = positioned.get(&wire.to.0) else {
                                            continue;
                                        };
                                        connected = true;
                                        if ui.button(format!("Disconnect {}", to.title)).clicked() {
                                            input
                                                .commands
                                                .extend(graph.command(
                                                    session, strips, port, wire.to, false,
                                                ));
                                            ui.close();
                                        }
                                    }
                                    if !connected {
                                        ui.label(crate::settings::loc("No connection"));
                                    }
                                });
                            } else if !outputs
                                && jack == Jack::Midi
                                && scope.is_none()
                                && let Some(track) = node.owner
                                && Graph::is_instrument(session, node.id, track)
                            {
                                let response = ui
                                    .interact(
                                        hit,
                                        ui.id().with((
                                            port,
                                            "midi-in",
                                            stamp.generation,
                                            stamp.revision,
                                        )),
                                        Sense::click(),
                                    )
                                    .on_hover_text(language.text("Inspect MIDI sources"));
                                response.widget_info(|| {
                                    egui::WidgetInfo::labeled(
                                        egui::WidgetType::Button,
                                        true,
                                        format!("{} · MIDI in", node.title),
                                    )
                                });
                                egui::Popup::menu(&response)
                                    .close_behavior(egui::PopupCloseBehavior::CloseOnClickOutside)
                                    .show(|ui| {
                                        midi::inspect(ui, session, strips, track, language, input)
                                    });
                            } else if !outputs && matches!(jack, Jack::Cv | Jack::CvA | Jack::CvB) {
                                let connected = graph.wires.iter().any(|wire| wire.to == port);
                                let name = if jack == Jack::Cv && !connected {
                                    "CV parameter input".to_owned()
                                } else {
                                    format!("{} in", jack.name())
                                };
                                let response = ui
                                    .interact(
                                        hit,
                                        ui.id().with((port, "cv-inspector", stamp.revision)),
                                        Sense::click(),
                                    )
                                    .on_hover_text(language.text("Inspect CV routes"));
                                response.widget_info(|| {
                                    egui::WidgetInfo::labeled(
                                        egui::WidgetType::Button,
                                        true,
                                        format!("{} · {name}", node.title),
                                    )
                                });
                                if response.clicked()
                                    && let Some(patch) =
                                        self.cv.patch.filter(|patch| patch.accepts(graph, port))
                                {
                                    self.cv.drop(graph, session, patch, port, input);
                                    continue;
                                }
                                egui::Popup::menu(&response)
                                    .close_behavior(egui::PopupCloseBehavior::CloseOnClickOutside)
                                    .show(|ui| {
                                        if !connected {
                                            ui.label(
                                                language.text("Drag a compatible CV output here"),
                                            );
                                        }
                                        if jack != Jack::Cv {
                                            cv::inspect_input(
                                                ui,
                                                session,
                                                graph,
                                                (port, scope.is_none()),
                                                language,
                                                input,
                                            );
                                        }
                                        for wire in
                                            graph.wires.iter().filter(|wire| wire.to == port)
                                        {
                                            let found = self.cv.inspect_wire(
                                                ui,
                                                (graph, strips, wire),
                                                scope.is_none(),
                                                language,
                                                input,
                                            );
                                            locate = found.or(locate);
                                        }
                                    });
                            } else {
                                let direction = if outputs { "out" } else { "in" };
                                let title = format!("{} · {} {direction}", node.title, jack.name());
                                ui.interact(hit, ui.id().with((port, direction)), Sense::hover())
                                    .widget_info(|| {
                                        egui::WidgetInfo::labeled(
                                            egui::WidgetType::Other,
                                            true,
                                            &title,
                                        )
                                    });
                            }
                        }
                    }
                }

                if self
                    .patch
                    .is_some_and(|(_, from)| anchor(from, true).is_none())
                {
                    self.patch = None;
                }
                if let Some((_, from)) = self.patch {
                    let (position, released, held) = ui.input(|i| {
                        (
                            i.pointer
                                .interact_pos()
                                .map(|pos| transform.inverse() * pos),
                            i.pointer.button_released(egui::PointerButton::Primary),
                            i.pointer.primary_down(),
                        )
                    });
                    let cancelled = ui.input_mut(|i| {
                        !i.focused || i.consume_key(egui::Modifiers::NONE, egui::Key::Escape)
                    });
                    let mut refusal = Some(status::Refusal::Cancelled);
                    if let Some(pointer) = position {
                        if let Some(start) = anchor(from, true) {
                            ui.painter().add(curve(
                                start,
                                pointer,
                                Stroke::new(2.0, from.1.color()),
                            ));
                        }
                        if !cancelled
                            && let Some((id, rect)) = header_target
                            && let (NodeId::Modulator(Some(source), _), Jack::Cv) = from
                            && id != source
                            && let Some(strip) = strips.iter().find(|s| s.id == id)
                        {
                            // The headers sit outside the fitted layer. Its own painter
                            // clips at the layer origin, so pass the header as the clip.
                            let rect = transform.inverse() * rect;
                            let overlay = egui::Painter::new(ui.ctx().clone(), ui.layer_id(), rect);
                            if let Some(start) = anchor(from, true) {
                                let stroke = Stroke::new(2., Jack::Cv.color());
                                overlay.add(curve(start, pointer, stroke));
                            }
                            overlay.rect_stroke(
                                rect,
                                2.,
                                Stroke::new(2., Jack::Cv.color()),
                                egui::StrokeKind::Inside,
                            );
                            if released {
                                self.cv.drop_track(graph, from, strip);
                                refusal = None;
                            }
                        } else if !cancelled
                            && (released || cv_control.is_some())
                            && ui.clip_rect().contains(pointer)
                            && let Some(to) = nodes.iter().rev().find_map(|(node, _)| {
                                node.inputs
                                    .iter()
                                    .find_map(|&jack| {
                                        let port = (node.id, jack);
                                        let center = anchor(port, false)?;
                                        (center.distance(pointer) <= JACK_RADIUS).then_some(port)
                                    })
                                    .or_else(|| {
                                        (from.1 == Jack::Cv
                                            && positioned[&node.id].1.contains(pointer))
                                        .then_some((node.id, Jack::Cv))
                                    })
                            })
                        {
                            let direct = cv_control.filter(|(node, _, _)| *node == to.0).and_then(
                                |(node, parameter, rect)| {
                                    let command = cv::direct_parameter(
                                        graph, session, from, node, parameter,
                                    )?;
                                    ui.painter().rect_stroke(
                                        rect,
                                        3.0,
                                        Stroke::new(1.5, Jack::Cv.color()),
                                        egui::StrokeKind::Inside,
                                    );
                                    Some(command)
                                },
                            );
                            if released && let Some(command) = direct {
                                input.commands.push(command);
                                refusal = None;
                            } else if released {
                                let accepted = if from.1 == Jack::Cv {
                                    self.cv.drop_drag(graph, session, from, to, input);
                                    cv::Editor::accepts_drag(graph, from, to)
                                } else {
                                    let command = graph.command(session, strips, from, to, true);
                                    let accepted = command.is_some();
                                    input.commands.extend(command);
                                    accepted
                                };
                                refusal = (!accepted)
                                    .then(|| status::Refusal::of(graph, session, strips, from, to))
                                    .flatten();
                            }
                        }
                    }
                    if released || !held || cancelled {
                        self.patch = None;
                        self.refusal = refusal;
                    }
                }
                origin
            });
        if let Some(source) = locate {
            if scope.is_some() && source.track().is_none() {
                self.view = View::Global;
            }
            select(source, input);
            self.reveal = Some(source.id);
            self.patch = None;
            ui.ctx().request_repaint();
        }
        self.viewport = Some((stamp, self.view, scope, viewport.inner_rect, viewport.inner));
        // The pointer belongs to the panel. The scaled canvas is only a part of it.
        let hovered = ui
            .ctx()
            .rect_contains_pointer(layer, transform * viewport.inner_rect);
        if ui.input(|i| i.pointer.primary_pressed()) {
            self.refusal = None;
        }
        if let Some(refusal) = self.refusal {
            refusal.show(ui, transform * viewport.inner_rect, language);
        }
        if device_edits
            && let Some(track) = scope
            && let Some(insert) =
                egui::DragAndDrop::payload::<crate::browser::ModularInsert>(ui.ctx())
            && insert.stamp == stamp
            && insert.track == track
            && hovered
        {
            ui.painter().rect_stroke(
                viewport.inner_rect,
                3.,
                Stroke::new(2., theme::role("Accent")),
                egui::StrokeKind::Inside,
            );
            if ui.input(|i| i.focused && i.pointer.primary_released()) {
                egui::DragAndDrop::clear_payload(ui.ctx());
                input
                    .window_actions
                    .push(crate::Action::AddBrowserModulator(*insert));
            }
        }
        if let Some((id, position)) = palette_node
            && let Some((node, current)) = nodes.iter().find(|(node, _)| node.id == id)
        {
            let center = position
                .unwrap_or_else(|| (viewport.inner_rect.center() - viewport.inner).to_pos2());
            // The pointer holds the node at its header and ports, not at its settings.
            let mut half = current.size * 0.5;
            if node.scope.is_none() {
                half.y = half.y.min(60.0);
            }
            let top_left = center - half;
            let positions = if scope.is_some() {
                layout.canvas_placements.insert(id);
                &mut layout.track_positions
            } else {
                &mut layout.positions
            };
            positions.insert(
                id,
                Placement {
                    position: top_left,
                    size: current.size,
                },
            );
            layout.changed = true;
            ui.ctx().request_repaint();
        }
        let shown = Rect::from_min_size(
            (min + viewport.state.offset).to_pos2(),
            viewport.inner_rect.size(),
        );
        zoom::map(ui, transform, viewport.inner_rect, &nodes, shown);
        let mut scroll =
            (!fitted).then(|| viewport.state.offset - if room { available } else { Vec2::ZERO });
        let wheel = hovered
            .then(|| zoom::wheel(ui))
            .flatten()
            .zip(ui.input(|input| input.pointer.latest_pos()))
            .map(|(factor, at)| (factor, transform.inverse() * at));
        if let Some((factor, at)) =
            wheel.or_else(|| Some((zoom_step?, viewport.inner_rect.center())))
        {
            let next = zoom::limit(self.view, transform.scaling * factor);
            let at = at - viewport.inner_rect.min;
            let point = shown.min.to_vec2() + at;
            scroll = Some(point - at * (transform.scaling / next) - home);
            self.zoom.set(self.view, next);
            self.fit = false;
            if self.view == View::Global {
                layout.scale = next;
                layout.changed = true;
            }
            ui.ctx().request_repaint();
        }
        if let Some(scroll) = scroll.filter(|scroll| *scroll != current_scroll) {
            if let Some(track) = scope {
                layout.track_scrolls.insert(track, scroll);
            } else {
                layout.scroll = scroll;
                layout.changed = true;
            }
        }
        self.cv.show(ui, graph, session, language, input);
        self.cv
            .show_link(ui, graph, (device_edits, language), input);
    }

    pub(super) fn show_scope_windows(
        &mut self,
        ctx: &egui::Context,
        stamp: Stamp,
        cv: Option<crate::playback::cv_monitors::CvReadback<'_>>,
        language: Language,
        keys: &mut super::detached_keys::ModularKeys<'_>,
    ) -> bool {
        if let Some((current, graph)) = &self.projection
            && *current == stamp
            && let Some(layout) = &mut self.layout
        {
            self.cv_scopes.set_stream(cv);
            let palette =
                self.cv_scopes
                    .show_windows(ctx, graph, cv, language, stamp.generation, keys);
            if !self.cv_scopes.changed_configs.is_empty() {
                layout
                    .scope_configs
                    .append(&mut self.cv_scopes.changed_configs);
                layout.changed = true;
            }
            palette
        } else {
            false
        }
    }
}

fn port_anchor(node: &Node, rect: Rect, jack: Jack, output: bool) -> Option<Pos2> {
    let jacks = if output { &node.outputs } else { &node.inputs };
    let row = jacks.iter().position(|item| *item == jack)?;
    Some(egui::pos2(
        if output { rect.right() } else { rect.left() },
        rect.top() + HEADER + 15.0 + 21.0 * row as f32,
    ))
}
