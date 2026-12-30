// SPDX-License-Identifier: AGPL-3.0-only
// Tempo gestures follow Nota ArrangementView.AutoEditor.cs and SegmentBend.cs at ea4778c2.
// Copyright (c) 2026 Nota DAW Team and contributors.

use crate::settings::loc;
use ndms_session::{AutomationBreakpoint as Point, AutomationLaneKey, BuiltinAutomationEdit};

use super::*;
use crate::mixer::compact;

const TEMPO: AutomationLaneKey = AutomationLaneKey(6, -1, -1);
const EPSILON: f64 = 1e-6;

#[derive(Default)]
pub(super) struct TempoLane {
    target: Option<LaneKind>,
    pub(super) range: Option<[f64; 2]>,
    /// The press on the selected range, without its move once that is cancelled.
    moving: Option<(Stamp, Option<TempoRange>)>,
    drag: Option<(Stamp, Gesture)>,
    selection: Option<[f64; 2]>,
    /// The current press already acted as the second of a double-click.
    pressed_twice: bool,
}

use crate::editor::{LaneKind, TempoRange};

#[derive(Clone, Copy)]
enum Gesture {
    Move(usize),
    Bend(usize),
    Select(f64),
    /// Added by the second press of a double-click, saved on release.
    Add(Point, Pos2),
}

#[derive(Clone, Copy)]
struct Lane<'a> {
    canvas: Rect,
    scale: Scale<'a>,
    range: [f64; 2],
}

impl Lane<'_> {
    fn position(self, point: Point) -> Pos2 {
        pos2(self.scale.x(point.beat), self.y(point.value))
    }

    fn y(self, bpm: f64) -> f32 {
        let fraction = ((bpm - self.range[0]) / (self.range[1] - self.range[0])).clamp(0.0, 1.0);
        egui::lerp(
            self.canvas.bottom() - 8.0..=self.canvas.top() + 8.0,
            fraction as f32,
        )
    }

    fn bpm(self, y: f32) -> f64 {
        let fraction =
            ((self.canvas.bottom() - 8.0 - y) / (self.canvas.height() - 16.0)).clamp(0.0, 1.0);
        egui::lerp(self.range[0]..=self.range[1], f64::from(fraction))
    }

    fn point_at(self, points: &[Point], pointer: Pos2) -> Option<usize> {
        points
            .iter()
            .enumerate()
            .map(|(index, point)| (index, self.position(*point).distance_sq(pointer)))
            .filter(|(_, distance)| *distance <= 49.0)
            .min_by(|a, b| a.1.total_cmp(&b.1))
            .map(|(index, _)| index)
    }

    fn segment_at(self, points: &[Point], pointer: Pos2) -> Option<usize> {
        let beat = self.scale.beat(pointer.x);
        points.windows(2).position(|pair| {
            let (a, b) = (pair[0], pair[1]);
            if beat < a.beat
                || beat > b.beat
                || b.beat == a.beat
                || (b.value - a.value).abs() < 1e-4
            {
                return false;
            }
            let t = (beat - a.beat) / (b.beat - a.beat);
            (self.y(segment_value(a, b, t)) - pointer.y).abs() <= 6.0
        })
    }

    fn paint(
        self,
        ui: &Ui,
        points: &[Point],
        bpm: f64,
        selected: Option<[f64; 2]>,
        overridden: bool,
    ) {
        let mut painter = ui.painter().with_clip_rect(self.canvas);
        if overridden {
            painter.multiply_opacity(0.4);
        }
        if let Some([start, end]) = selected {
            painter.rect_filled(
                Rect::from_min_max(
                    pos2(self.scale.x(start), self.canvas.top()),
                    pos2(self.scale.x(end), self.canvas.bottom()),
                ),
                0.0,
                themed(AMBER).gamma_multiply(0.17),
            );
        }
        let stroke = Stroke::new(1.5, themed(AMBER));
        let (Some(first), Some(last)) = (points.first(), points.last()) else {
            painter.hline(
                self.canvas.x_range(),
                self.y(bpm),
                Stroke::new(1.0, themed(MUTED)),
            );
            return;
        };
        let from = self.position(*first);
        let to = self.position(*last);
        painter.line_segment([pos2(self.canvas.left(), from.y), from], stroke);
        painter.line_segment([to, pos2(self.canvas.right(), to.y)], stroke);
        for pair in points.windows(2) {
            let (a, b) = (pair[0], pair[1]);
            let (from, to) = (self.position(a), self.position(b));
            if to.x < self.canvas.left() || from.x > self.canvas.right() {
                continue;
            }
            if from.x == to.x || (a.curve == 0.0 && self.scale.time.is_none()) {
                painter.line_segment([from, to], stroke);
            } else {
                let beats = b.beat - a.beat;
                let start =
                    ((self.scale.beat(self.canvas.left()) - a.beat) / beats).clamp(0.0, 1.0);
                let end = ((self.scale.beat(self.canvas.right()) - a.beat) / beats).clamp(0.0, 1.0);
                let pixels = to.x.min(self.canvas.right()) - from.x.max(self.canvas.left());
                let steps = ((pixels / 3.0).ceil() as usize).clamp(8, 256);
                let path = (0..=steps)
                    .map(|step| {
                        let t = egui::lerp(start..=end, step as f64 / steps as f64);
                        pos2(
                            self.scale.x(a.beat + beats * t),
                            self.y(segment_value(a, b, t)),
                        )
                    })
                    .collect();
                painter.add(Shape::line(path, stroke));
            }
        }
        for &point in points {
            let center = self.position(point);
            if self.canvas.expand(5.0).contains(center) {
                painter.circle_filled(center, 3.5, themed(AMBER));
            }
        }
    }
}

fn segment_value(a: Point, b: Point, t: f64) -> f64 {
    let k = -8.0 * a.curve;
    let shaped = if k.abs() < EPSILON {
        t
    } else {
        (k * t).exp_m1() / k.exp_m1()
    };
    egui::lerp(a.value..=b.value, shaped)
}

pub(crate) fn bend(a: f64, b: f64, bpm: f64) -> f64 {
    let fraction = ((bpm - a) / (b - a)).clamp(0.01, 0.99);
    (-0.25 * (1.0 / fraction - 1.0).ln()).clamp(-1.0, 1.0)
}

pub(super) fn lane_index(manifest: &Value) -> Option<usize> {
    crate::song::array(&manifest["master"]["automation"])
        .iter()
        .position(|lane| AutomationLaneKey::from_lane(lane) == Some(TEMPO))
}

fn read_points(manifest: &Value, index: Option<usize>) -> Vec<Point> {
    let Some(index) = index else {
        return Vec::new();
    };
    let automation = &manifest["master"]["automation"][index]["points"];
    let mut points: Vec<_> = crate::song::array(automation)
        .iter()
        .filter_map(|row| {
            Some(Point {
                beat: row["beat"].as_f64().unwrap_or(0.0).max(0.0),
                value: row["value"].as_f64()?,
                curve: row["curve"].as_f64().unwrap_or(0.0),
            })
        })
        .collect();
    points.sort_by(|a, b| a.beat.total_cmp(&b.beat));
    points
}

fn initial_range(bpm: f64, points: &[Point]) -> [f64; 2] {
    let low = points.iter().fold(bpm - 40.0, |lo, p| lo.min(p.value));
    let high = points.iter().fold(bpm + 40.0, |hi, p| hi.max(p.value));
    let min = low.floor().clamp(20.0, 299.0);
    [min, high.ceil().clamp(min + 1.0, 300.0)]
}

fn edit_lane(
    manifest: &Value,
    index: Option<usize>,
    points: Vec<Point>,
    commands: &mut Vec<Command>,
) {
    let index = index.unwrap_or_else(|| {
        commands.push(Command::EditBuiltinAutomation {
            track: None,
            expected: TEMPO,
            action: BuiltinAutomationEdit::Add { key: TEMPO },
        });
        crate::song::array(&manifest["master"]["automation"]).len()
    });
    commands.push(Command::EditBuiltinAutomation {
        track: None,
        expected: TEMPO,
        action: BuiltinAutomationEdit::Replace { index, points },
    });
}

impl Arrangement {
    #[allow(clippy::too_many_arguments)]
    pub(super) fn show_master_lane(
        &mut self,
        ui: &mut Ui,
        session: &ProjectSession,
        song: &Song,
        scale: Scale<'_>,
        canonical_scale: Scale<'_>,
        row: Rect,
        columns: super::Columns,
        tempo_response: Option<&egui::Response>,
        mapping: &super::tempo_mapping::MappingState,
        playing: bool,
        mixer: compact::Readout<'_>,
        language: crate::settings::Language,
        output: &mut ArrangementInput,
    ) {
        let manifest = session.document().manifest();
        let index = lane_index(manifest);
        let points = read_points(manifest, index);
        let (header, canvas) = columns.split(row);
        ui.painter()
            .hline(row.x_range(), row.top(), Stroke::new(1.0, themed(LINE)));
        let target = self.master_card(ui, session, song, header, mixer, playing, language, output);
        if !self.master_lane_visible(session) && !mapping.active() {
            self.tempo_lane.drag = None;
            self.tempo_lane.moving = None;
            return;
        }
        if target == LaneKind::Tempo {
            let range = *self
                .tempo_lane
                .range
                .get_or_insert_with(|| initial_range(song.tempo.bpm_at(0.0), &points));
            let lane = Lane {
                canvas,
                scale,
                range,
            };
            if mapping.active() {
                let points = mapping.points().map_or(points, |points| {
                    points
                        .iter()
                        .map(|p| Point {
                            beat: p.beat,
                            value: p.bpm,
                            curve: p.curve,
                        })
                        .collect()
                });
                lane.paint(
                    ui,
                    &points,
                    song.tempo.bpm_at(self.playhead),
                    self.tempo_lane.selection,
                    false,
                );
            } else if let Some(response) = tempo_response {
                self.edit_tempo_lane(
                    ui, response, session, song, lane, index, points, playing, output,
                );
            } else {
                lane.paint(
                    ui,
                    &points,
                    song.tempo.bpm_at(self.playhead),
                    self.tempo_lane.selection,
                    session.tempo_overridden(),
                );
            }
        } else {
            let grid = self.edit_grid(song);
            let pressed = self.lanes.show(
                ui,
                session,
                None,
                canvas,
                scale,
                &grid,
                self.playhead,
                &mut output.commands,
            );
            if !playing && pressed.is_some() {
                output.seek = pressed;
            }
        }
        if let Some(error) = &mapping.error {
            ui.scope_builder(egui::UiBuilder::new().max_rect(canvas.shrink(8.0)), |ui| {
                ui.label(egui::RichText::new(error).size(11.0).color(themed(WARNING)));
            });
        }
        let x = canonical_scale.x(self.playhead);
        if canvas.x_range().contains(x) {
            ui.painter().with_clip_rect(canvas).vline(
                x,
                canvas.y_range(),
                Stroke::new(1.0, themed(AMBER)),
            );
        }
        if target == LaneKind::Tempo
            && let Some(range) = &mut self.tempo_lane.range
        {
            self.sizing.changed |= tempo_range_labels(ui, canvas, range);
        }
        if let Some(choice) = self.lanes.target_label(ui, session, None, canvas, target) {
            self.tempo_lane.target = Some(choice);
            self.tempo_lane.drag = None;
            self.tempo_lane.moving = None;
            self.tempo_lane.selection = None;
        }
    }

    /// Master's header, which Modular shows too (ArrangementView.HeadersOnly.cs). Returns what the
    /// lane beside it shows.
    #[allow(clippy::too_many_arguments)]
    pub(super) fn master_card(
        &mut self,
        ui: &mut Ui,
        session: &ProjectSession,
        song: &Song,
        header: Rect,
        mixer: compact::Readout<'_>,
        playing: bool,
        language: crate::settings::Language,
        output: &mut ArrangementInput,
    ) -> LaneKind {
        let manifest = session.document().manifest();
        let index = lane_index(manifest);
        let points = read_points(manifest, index);
        let target = self.tempo_lane.target.unwrap_or(if index.is_some() {
            LaneKind::Tempo
        } else {
            LaneKind::Parameter
        });
        ui.painter()
            .rect_filled(header.shrink2(vec2(0.0, 1.0)), 0.0, themed(PANEL));

        let ranges = if target == LaneKind::Tempo {
            Some(
                *self
                    .tempo_lane
                    .range
                    .get_or_insert_with(|| initial_range(song.tempo.bpm_at(0.0), &points)),
            )
        } else {
            None
        };
        let (selected, line, bounds) = ui
            .scope_builder(
                egui::UiBuilder::new().max_rect(header.shrink2(vec2(10.0, 4.0))),
                |ui| {
                    ui.set_clip_rect(ui.clip_rect().intersect(header));
                    let max_height = ui.max_rect().height();
                    let control = &mut ui.spacing_mut().interact_size.y;
                    *control = control.min(max_height.max(0.0));
                    let egui::InnerResponse {
                        inner: selected,
                        response: line,
                    } = ui.horizontal(|ui| {
                        let kind = language.text("Master");
                        let name = crate::devices_editor::master_name(&manifest["master"]);
                        let title = name.unwrap_or_else(|| loc("Master"));
                        let label = egui::Button::selectable(self.master_selected, title);
                        let master = ui.add(label.truncate());
                        master.context_menu(|ui| {
                            let stored = manifest["master"]["colorIndex"].as_i64();
                            let stored = stored.unwrap_or(-1);
                            let chip = track_color(stored.max(0) as usize);
                            menu::header(ui, name.unwrap_or(kind), Some(chip), kind);
                            let picked = track_palette::pick(ui, language, Some(stored));
                            if let Some(color_index) = picked {
                                output.commands.push(Command::SetTrackColor {
                                    track: TrackId::MASTER,
                                    color_index,
                                });
                                ui.close();
                            }
                            self.track_height_presets(ui, None, language);
                            ui.separator();
                            let rename = language.text("Rename track…");
                            if menu::item(ui, menu::Glyph::Edit, rename, true, "") {
                                let rename = add_track::TrackNavigation::Rename;
                                output.track_navigation = Some((TrackId::MASTER, rename));
                            }
                        });
                        let selected = master.clicked();
                        let (_, toggle) = ui.allocate_space(vec2(21., 20.));
                        self.lane_switch(ui, None, toggle, session, "Master");
                        selected
                    });
                    let bounds =
                        ranges
                            .filter(|_| header.height() >= 54.0)
                            .map(|[mut low, mut high]| {
                                ui.horizontal(|ui| {
                                    let low_edit = ui
                                        .add(tempo_bound(&mut low, 20.0..=(high - 1.0)))
                                        .on_hover_text(loc("Tempo lane minimum BPM"));
                                    let high_edit = ui
                                        .add(tempo_bound(&mut high, (low + 1.0)..=300.0))
                                        .on_hover_text(loc("Tempo lane maximum BPM"));
                                    ui.label(loc("BPM"));
                                    if low_edit.changed() || high_edit.changed() {
                                        self.tempo_lane.range = Some([low, high]);
                                        self.sizing.changed = true;
                                    }
                                })
                                .response
                                .rect
                            });
                    (selected, line.rect, bounds)
                },
            )
            .inner;
        self.master_levels(ui, header, (line, bounds), session, mixer, playing, output);
        if selected {
            self.select_master();
            output.selection_detail = Some(SelectionDetail::Follow);
        }
        target
    }

    /// Master's volume after its name on a low row and under it on a taller one, with its meter at
    /// the edge (ArrangementView.cs:3452).
    #[allow(clippy::too_many_arguments)]
    fn master_levels(
        &self,
        ui: &mut Ui,
        header: Rect,
        (line, bounds): (Rect, Option<Rect>),
        session: &ProjectSession,
        mixer: compact::Readout<'_>,
        playing: bool,
        output: &mut ArrangementInput,
    ) {
        const LEAST: f32 = 28.;
        let mut ui = ui.new_child(
            egui::UiBuilder::new()
                .id_salt("arrangement-master-levels")
                .max_rect(header),
        );
        ui.set_clip_rect(ui.clip_rect().intersect(header));
        let right = header.right() - header_mix::METER_ROOM;
        let span = |left: f32, y: f32| {
            Rect::from_min_max(
                pos2(left, y - compact::BAR_HEIGHT / 2.),
                pos2(right, y + compact::BAR_HEIGHT / 2.),
            )
        };
        let bar = if header.height() < 50. {
            let mut bar = span(line.right() + 6., line.center().y);
            bar.min.x = bar.left().max(right - 96.);
            bar
        } else {
            let beside = bounds.map(|bounds| span(bounds.right() + 6., bounds.center().y));
            beside
                .filter(|bar| bar.width() >= LEAST)
                .unwrap_or_else(|| {
                    let above = bounds.map_or(line.bottom(), |bounds| bounds.bottom());
                    span(header.left() + 12., above + compact::BAR_HEIGHT / 2. + 3.)
                })
        };
        // Touching the volume turns the lane to it, which takes the tempo bounds away. The bar
        // stays under the pointer until it is let go.
        let place = ui.id().with("volume-place");
        let origin = ui.input(|input| input.pointer.press_origin());
        let bar = ui
            .data(|data| data.get_temp::<Rect>(place))
            .filter(|held| origin.is_some_and(|at| held.contains(at)))
            .unwrap_or(bar);
        ui.data_mut(|data| data.insert_temp(place, bar));
        if bar.width() >= LEAST && bar.bottom() <= header.bottom() {
            let volume = mixer.master_volume.unwrap_or_else(|| {
                session.document().manifest()["transport"]["masterVolume"]
                    .as_f64()
                    .unwrap_or(1.)
            });
            compact::show(
                &mut ui,
                bar,
                session,
                compact::Level::MasterVolume,
                "Arrangement volume Master",
                volume,
                &mut output.commands,
            );
        }
        let inset = ((header.height() - 12.) / 2.).clamp(3., 6.);
        let edge = header.right() - 4.;
        let meter = Rect::from_min_max(
            pos2(edge - compact::METER_WIDTH, header.top() + inset),
            pos2(edge, header.bottom() - inset),
        );
        compact::meter(
            &mut ui,
            meter,
            session,
            None,
            "Arrangement Master",
            mixer.master,
            playing,
        );
    }

    #[allow(clippy::too_many_arguments)]
    fn edit_tempo_lane(
        &mut self,
        ui: &mut Ui,
        response: &egui::Response,
        session: &ProjectSession,
        song: &Song,
        lane: Lane<'_>,
        index: Option<usize>,
        points: Vec<Point>,
        playing: bool,
        output: &mut ArrangementInput,
    ) {
        if self.move_tempo_range(
            ui, response, session, song, lane, index, &points, playing, output,
        ) {
            return;
        }
        let (modifiers, origin, pointer, escape) = ui.input(|input| {
            (
                input.modifiers,
                input.pointer.press_origin(),
                input.pointer.latest_pos(),
                input.key_pressed(egui::Key::Escape),
            )
        });
        let snap = |x: f32, bypass: bool| {
            let beat = lane.scale.beat(x).max(0.0);
            if bypass {
                beat
            } else {
                self.snap_beat(song, beat)
            }
        };
        let origin_beat = origin.map(|origin| snap(origin.x, false));
        let press = origin
            .or(pointer)
            .map(|press| (press, snap(press.x, modifiers.alt)));
        let destination = pointer.map(|pointer| snap(pointer.x, modifiers.alt));
        let selection_end = pointer.map(|pointer| snap(pointer.x, false));
        let paste_beat = self.snap_beat(song, self.playhead);
        let stamp = session.stamp();
        let state = &mut self.tempo_lane;
        let mut preview = points.clone();
        let mut commit = false;
        if escape || state.drag.is_some_and(|(before, _)| before != stamp) {
            state.drag = None;
            if escape {
                state.selection = None;
            }
        }
        if !escape
            && !modifiers.ctrl
            && !state.pressed_twice
            && response.drag_started_by(egui::PointerButton::Primary)
            && let (Some(origin), Some(beat)) = (origin, origin_beat)
        {
            let gesture = if modifiers.shift {
                Some(Gesture::Select(beat))
            } else if let Some(index) = lane.point_at(&points, origin) {
                Some(Gesture::Move(index))
            } else if modifiers.alt {
                lane.segment_at(&points, origin).map(Gesture::Bend)
            } else {
                None
            };
            state.drag = gesture.map(|gesture| (stamp, gesture));
            response.request_focus();
        }
        if ui.input(|input| input.pointer.primary_pressed()) {
            state.pressed_twice = false;
            let held = response.is_pointer_button_down_on();
            if (held || response.clicked())
                && let Some((origin, beat)) = press
                && crate::workspace_ui::pointer_double_press(response, origin)
                && held
                && !modifiers.ctrl
                && !modifiers.shift
            {
                state.pressed_twice = true;
                state.selection = None;
                if let Some(index) = lane.point_at(&points, origin) {
                    preview.remove(index);
                    commit = true;
                } else if points
                    .iter()
                    .filter(|point| (point.beat - beat).abs() < EPSILON)
                    .count()
                    < 2
                {
                    let point = Point {
                        beat: if beat < EPSILON { 0.0 } else { beat },
                        value: lane.bpm(origin.y),
                        curve: 0.0,
                    };
                    state.drag = Some((stamp, Gesture::Add(point, origin)));
                }
            }
        }
        if let Some((_, gesture)) = state.drag
            && let (Some(pointer), Some(beat)) = (pointer, destination)
        {
            match gesture {
                Gesture::Select(start) => {
                    state.selection = selection_end
                        .filter(|end| (start - end).abs() > EPSILON)
                        .map(|end| [start.min(end), start.max(end)]);
                }
                Gesture::Move(index) => {
                    let point = points[index];
                    let low = index.checked_sub(1).map_or(0.0, |i| points[i].beat);
                    let high = points.get(index + 1).map_or(f64::INFINITY, |p| p.beat);
                    let candidate = beat.clamp(low, high);
                    let neighbors = points
                        .iter()
                        .enumerate()
                        .filter(|(i, other)| {
                            *i != index && (other.beat - candidate).abs() < EPSILON
                        })
                        .count();
                    // Nota ArrangementView.AutoEditor.cs:370-374: value follows pointer Y directly,
                    // with Shift scaling at quarter sensitivity from the grabbed point value.
                    let full = lane.bpm(pointer.y);
                    let bpm = if modifiers.shift {
                        point.value + (full - point.value) * 0.25
                    } else {
                        full
                    };
                    preview[index].value = bpm.clamp(lane.range[0], lane.range[1]);
                    if neighbors < 2 {
                        preview[index].beat = if candidate > 0.0 && candidate < EPSILON {
                            0.0
                        } else {
                            candidate
                        };
                    }
                }
                Gesture::Add(mut point, origin) => {
                    if pointer != origin {
                        let low = points
                            .iter()
                            .rfind(|other| other.beat <= point.beat)
                            .map_or(0.0, |other| other.beat);
                        let high = points
                            .iter()
                            .find(|other| other.beat > point.beat)
                            .map_or(f64::INFINITY, |other| other.beat);
                        let candidate = beat.clamp(low, high);
                        let neighbors = points
                            .iter()
                            .filter(|other| (other.beat - candidate).abs() < EPSILON)
                            .count();
                        let full = lane.bpm(pointer.y);
                        let bpm = if modifiers.shift {
                            point.value + (full - point.value) * 0.25
                        } else {
                            full
                        };
                        point.value = bpm.clamp(lane.range[0], lane.range[1]);
                        if neighbors < 2 {
                            point.beat = if candidate < EPSILON { 0.0 } else { candidate };
                        }
                    }
                    preview.push(point);
                    preview.sort_by(|a, b| a.beat.total_cmp(&b.beat));
                }
                Gesture::Bend(index) => {
                    preview[index].curve = bend(
                        points[index].value,
                        points[index + 1].value,
                        lane.bpm(pointer.y),
                    );
                }
            }
            if response.drag_stopped_by(egui::PointerButton::Primary)
                || response.clicked() && matches!(gesture, Gesture::Add(..))
            {
                state.drag = None;
                commit = true;
            }
        }
        if response.clicked() {
            response.request_focus();
            state.selection = None;
        }
        if !modifiers.ctrl
            && (response.clicked() && !state.pressed_twice || response.secondary_clicked())
            && let (Some(pointer), Some(beat)) = (pointer, destination)
        {
            let double = crate::workspace_ui::pointer_double_click(response);
            if let Some(index) = lane.point_at(&points, pointer) {
                if double || response.secondary_clicked() {
                    preview.remove(index);
                    commit = true;
                }
            } else if response.secondary_clicked() {
                if let Some(index) = lane.segment_at(&points, pointer) {
                    preview[index].curve = 0.0;
                    commit = true;
                }
            } else if double
                && points
                    .iter()
                    .filter(|point| (point.beat - beat).abs() < EPSILON)
                    .count()
                    < 2
            {
                preview.push(Point {
                    beat: if beat < EPSILON { 0.0 } else { beat },
                    value: lane.bpm(pointer.y),
                    curve: 0.0,
                });
                commit = true;
            } else if !playing && !modifiers.shift {
                output.seek = Some(lane.scale.beat(pointer.x).max(0.0));
            }
        }
        if state.drag.is_none() {
            let mut selection = state.selection;
            let before = preview.clone();
            if self.lanes.keyboard_range_edit(
                ui,
                response,
                &mut preview,
                &mut selection,
                paste_beat,
            ) {
                if TEMPO.sorted_points(&preview, (20., 300.)).is_ok() {
                    state.selection = selection;
                    commit = true;
                } else {
                    preview = before;
                }
            }
        }
        if commit && preview != points {
            preview.sort_by(|a, b| a.beat.total_cmp(&b.beat));
            edit_lane(
                session.document().manifest(),
                index,
                preview.clone(),
                &mut output.commands,
            );
        }
        lane.paint(
            ui,
            &preview,
            song.tempo.bpm_at(self.playhead),
            state.selection,
            session.tempo_overridden(),
        );
    }

    /// Move the selected range up or down. Returns whether the press belongs to the range:
    /// a drag moves it as one step, and a click ends the selection and moves the stopped
    /// playhead (Nota ArrangementView.AutoRangeMove.cs:53-112).
    #[allow(clippy::too_many_arguments)]
    fn move_tempo_range(
        &mut self,
        ui: &Ui,
        response: &egui::Response,
        session: &ProjectSession,
        song: &Song,
        lane: Lane<'_>,
        index: Option<usize>,
        points: &[Point],
        playing: bool,
        output: &mut ArrangementInput,
    ) -> bool {
        let primary = egui::PointerButton::Primary;
        let (press, pointer, modifiers, down, released, cancelled) = ui.input(|input| {
            (
                input.events.iter().find_map(|event| match *event {
                    egui::Event::PointerButton {
                        pos,
                        button,
                        pressed: true,
                        modifiers,
                    } if button == primary => Some((pos, modifiers)),
                    _ => None,
                }),
                input.pointer.latest_pos(),
                input.modifiers,
                input.pointer.primary_down(),
                input.pointer.button_released(primary),
                input.key_pressed(egui::Key::Escape) || !input.focused,
            )
        });
        let bpm = song.tempo.bpm_at(self.playhead);
        let stamp = session.stamp();
        let state = &mut self.tempo_lane;
        let takes = |at: Pos2, keys: egui::Modifiers| {
            state.drag.is_none()
                && !keys.shift
                && !keys.ctrl
                && state
                    .selection
                    .is_some_and(|[start, end]| (start..=end).contains(&lane.scale.beat(at.x)))
                && !(keys.alt && lane.segment_at(points, at).is_some())
        };
        if state.moving.is_none() {
            if response.hover_pos().is_some_and(|at| takes(at, modifiers)) {
                ui.ctx().set_cursor_icon(egui::CursorIcon::ResizeVertical);
            }
            let Some((at, _)) = press.filter(|&(at, keys)| {
                (response.is_pointer_button_down_on() || response.clicked_by(primary))
                    && takes(at, keys)
            }) else {
                return false;
            };
            let range = TempoRange::new(
                points,
                state.selection.unwrap_or_default(),
                [20.0, 300.0],
                bpm,
                at.y,
            );
            state.moving = Some((stamp, Some(range)));
            response.request_focus();
        }
        let Some((before, moving)) = &mut state.moving else {
            return false;
        };
        if *before != stamp || cancelled || !(down || released) {
            *moving = None;
        }
        let mut shown = None;
        if let Some((range, pointer)) = moving.as_mut().zip(pointer) {
            let unit = (lane.range[1] - lane.range[0]) / f64::from(lane.canvas.height() - 16.0);
            range.drag(pointer.y, modifiers.shift, unit);
            shown = range.moved();
            if released && !range.dragged() {
                state.selection = None;
                if !playing {
                    output.seek = Some(lane.scale.beat(pointer.x).max(0.0));
                }
            }
        }
        if !down {
            state.moving = None;
            if let Some((moved, _)) = &shown {
                edit_lane(
                    session.document().manifest(),
                    index,
                    moved.clone(),
                    &mut output.commands,
                );
            }
        }
        let overridden = session.tempo_overridden();
        let (points, label) = shown
            .as_ref()
            .map_or((points, None), |(points, label)| (points, Some(label)));
        lane.paint(ui, points, bpm, state.selection, overridden);
        if let Some((label, [start, end])) = label.zip(state.selection) {
            ui.painter().with_clip_rect(lane.canvas).text(
                pos2(
                    (lane.scale.x(start) + lane.scale.x(end)) / 2.0,
                    lane.canvas.top(),
                ),
                Align2::CENTER_TOP,
                label,
                readable(11.0),
                themed(INK),
            );
        }
        true
    }
}

fn tempo_bound(value: &mut f64, limits: std::ops::RangeInclusive<f64>) -> egui::DragValue<'_> {
    egui::DragValue::new(value)
        .range(limits)
        .max_decimals(0)
        .update_while_editing(false)
        .custom_parser(|text| {
            let bpm = text.trim().parse::<f64>().ok()?;
            bpm.is_finite().then(|| bpm.round())
        })
}

fn tempo_range_labels(ui: &mut Ui, canvas: Rect, range: &mut [f64; 2]) -> bool {
    if canvas.width() < 76. || canvas.height() < 30. {
        return false;
    }
    let height = (canvas.height() * 0.5 - 3.).min(14.);
    let before = *range;
    for (index, label, top) in [
        (1, "Tempo lane maximum BPM", canvas.top() + 3.),
        (0, "Tempo lane minimum BPM", canvas.bottom() - 3. - height),
    ] {
        let rect = Rect::from_min_size(pos2(canvas.right() - 70., top), vec2(64., height));
        let mut field = ui.new_child(egui::UiBuilder::new().id_salt(label).max_rect(rect));
        field.set_clip_rect(ui.clip_rect().intersect(rect));
        field.spacing_mut().interact_size = rect.size();
        field.spacing_mut().button_padding = vec2(2., 0.);
        field.style_mut().drag_value_text_style = egui::TextStyle::Small;
        field
            .style_mut()
            .text_styles
            .insert(egui::TextStyle::Small, readable(9.));
        let limits = if index == 1 {
            range[0] + 1.0..=300.
        } else {
            20.0..=range[1] - 1.
        };
        let response = field.place(rect, tempo_bound(&mut range[index], limits).suffix(" BPM"));
        ui.ctx()
            .accesskit_node_builder(response.id, |node| node.set_label(label));
    }
    *range != before
}

impl TempoLane {
    pub(super) fn select_parameter(&mut self) {
        if self.target != Some(LaneKind::Parameter) {
            self.target = Some(LaneKind::Parameter);
            self.drag = None;
            self.moving = None;
            self.selection = None;
        }
    }

    pub(super) fn showing_tempo(&self, session: &ProjectSession) -> bool {
        self.target.map_or_else(
            || lane_index(session.document().manifest()).is_some(),
            |target| target == LaneKind::Tempo,
        )
    }
}

#[cfg(test)]
mod tests;
