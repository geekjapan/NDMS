// SPDX-License-Identifier: AGPL-3.0-only
// ArrangementView.Automation and SegmentBend at ea4778c2.
// Copyright (c) 2026 Nota DAW Team and contributors.

#[cfg(test)]
mod eligibility_tests;

use super::*;
use crate::{arrangement::Scale, editor::AutomationPreview, song::Track};
use eframe::egui::{self, Key, PointerButton};
use ndms_session::{AutomationLaneKey as Address, DeviceKind, ProjectSession, TrackId};
use std::collections::HashMap;

const VOLUME: Address = Address(0, -1, -1);
const PAN: Address = Address(1, -1, -1);

#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum LaneKind {
    Parameter,
    Tempo,
}

#[derive(Default)]
pub(crate) struct ArrangementLanes {
    rows: HashMap<Option<TrackId>, Row>,
    stamp: Option<Stamp>,
}

#[derive(Default)]
struct Row {
    key: Option<Address>,
    edit: Lanes,
    drag: Option<Drag>,
    visible: bool,
    devices: Vec<DeviceControls>,
}

struct DeviceControls {
    kind: DeviceKind,
    slot: usize,
    choices: Vec<(Address, Control)>,
}

#[derive(Clone)]
struct Control {
    name: String,
    lane: AutomationLane,
}

#[derive(Clone, Copy)]
enum Drag {
    Point(usize),
    Bend(usize, f32),
}

struct Owner<'a> {
    session: &'a ProjectSession,
    track: Option<&'a Track>,
    node: &'a Value,
}

impl<'a> Owner<'a> {
    fn new(session: &'a ProjectSession, track: Option<&'a Track>) -> Self {
        let manifest = session.document().manifest();
        let node = track.map_or(&manifest["master"], |t| &manifest["tracks"][t.number - 1]);
        Self {
            session,
            track,
            node,
        }
    }

    fn id(&self) -> Option<TrackId> {
        self.track.map(|t| t.id)
    }

    fn points(&self, key: Address) -> Option<&[Value]> {
        if self.track.is_none() && key == VOLUME {
            return Some(array(
                &self.session.document().manifest()["masterVolumeAutomation"],
            ));
        }
        let mut lanes = array(&self.node["automation"])
            .iter()
            .filter(|row| Address::from_lane(row) == Some(key));
        let Some(lane) = lanes.next() else {
            return Some(&[]);
        };
        if lanes.next().is_some()
            || Address::concealed(lane)
            || (!lane["points"].is_null() && !lane["points"].is_array())
        {
            return None;
        }
        Some(array(&lane["points"]))
    }

    fn base(&self, key: Address) -> Option<Control> {
        let (target, name, range, value, levels) = match key {
            VOLUME => (
                self.id().map_or(AutomationTarget::MasterVolume, |track| {
                    AutomationTarget::Volume { track }
                }),
                "Volume".to_owned(),
                [0., 2.],
                self.track.map_or_else(
                    || {
                        self.session.document().manifest()["transport"]["masterVolume"]
                            .as_f64()
                            .unwrap_or(1.)
                    },
                    |t| t.volume,
                ),
                0,
            ),
            PAN => (
                self.id()
                    .map_or(AutomationTarget::MasterPan, |track| AutomationTarget::Pan {
                        track,
                    }),
                "Pan".to_owned(),
                [-1., 1.],
                self.node["pan"].as_f64().unwrap_or(0.),
                0,
            ),
            Address(7, -1, cc) if self.node["type"] == 1 => {
                let cc = u16::try_from(cc).ok().filter(|cc| controller::valid(*cc))?;
                (
                    AutomationTarget::MidiController {
                        track: self.id()?,
                        controller: cc,
                    },
                    controller::label(cc),
                    [if cc == 128 { -1. } else { 0. }, 1.],
                    0.,
                    if controller::gesture::pedal(cc) { 2 } else { 0 },
                )
            }
            _ => return None,
        };
        Some(Control {
            name,
            lane: AutomationLane {
                target,
                range,
                current: value.clamp(range[0], range[1]),
                levels,
            },
        })
    }

    fn controls(
        &self,
        kind: DeviceKind,
        slot: usize,
    ) -> impl Iterator<Item = (Address, Control)> + '_ {
        let (node, target, index) = match kind {
            DeviceKind::Instrument => (&self.node["instrument"], 2, -1),
            DeviceKind::Audio => (&self.node["devices"][slot], 2, slot as i64),
            DeviceKind::Midi => (&self.node["midiEffects"][slot], 4, slot as i64),
        };
        crate::devices_editor::automation_parameters(kind, node).filter_map(
            move |(param, name, current, levels)| {
                let key = Address(target, index, param as i64);
                let (low, high) = key.owner_range(self.node, self.track.is_none()).ok()?;
                let target = if let Some(id) = self.id() {
                    let device = self.session.device_id(id, kind, slot)?;
                    AutomationTarget::Device { device, param }
                } else {
                    AutomationTarget::MasterDevice { index: slot, param }
                };
                Some((
                    key,
                    Control {
                        name,
                        lane: AutomationLane {
                            target,
                            range: [low, high],
                            current: current.clamp(low, high),
                            levels,
                        },
                    },
                ))
            },
        )
    }

    fn choose(&self, ui: &mut Ui, row: &mut Row, key: Option<Address>) -> Option<Address> {
        let mut picked = None;
        let mut option = |ui: &mut Ui, id: Address, label: String| {
            let Some(points) = self.points(id) else {
                return;
            };
            let label = if points.is_empty() {
                label
            } else {
                format!("• {label}")
            };
            if ui.selectable_label(key == Some(id), label).clicked() {
                picked = Some(id);
                ui.close();
            }
        };
        option(ui, VOLUME, "Volume".into());
        option(ui, PAN, "Pan".into());
        if self.node["type"] == 1 && self.id().is_some() {
            ui.menu_button("MIDI controllers", |ui| {
                egui::ScrollArea::vertical()
                    .max_height(260.)
                    .show(ui, |ui| {
                        for cc in controller::COMMON.into_iter().chain((0..128).filter(|cc| {
                            controller::valid(*cc) && !controller::COMMON.contains(cc)
                        })) {
                            option(ui, Address(7, -1, i64::from(cc)), controller::label(cc));
                        }
                    });
            });
        }
        for (kind, name, count) in [
            (
                DeviceKind::Midi,
                "MIDI FX",
                array(&self.node["midiEffects"]).len(),
            ),
            (
                DeviceKind::Instrument,
                "Instrument",
                usize::from(self.node["type"] == 1 && self.id().is_some()),
            ),
            (
                DeviceKind::Audio,
                "Audio FX",
                array(&self.node["devices"]).len(),
            ),
        ] {
            for index in 0..count {
                let title = if kind == DeviceKind::Instrument {
                    name.into()
                } else {
                    format!("{name} {}", index + 1)
                };
                ui.menu_button(title, |ui| {
                    egui::ScrollArea::vertical()
                        .max_height(260.)
                        .show(ui, |ui| {
                            let controls = row.controls(self, kind, index);
                            if controls.is_empty() {
                                ui.weak("No editable parameters");
                            }
                            for (id, control) in controls {
                                option(ui, *id, control.name.clone());
                            }
                        });
                });
            }
        }
        picked
    }
}

impl Row {
    fn parameter(&mut self, owner: &Owner<'_>) -> Address {
        if let Some(key) = self.key {
            return key;
        }
        if owner.id().is_none() && owner.points(VOLUME).is_some_and(|curve| !curve.is_empty()) {
            return VOLUME;
        }
        self.key = array(&owner.node["automation"])
            .iter()
            .filter(|lane| !array(&lane["points"]).is_empty())
            .filter_map(Address::from_lane)
            .find(|&id| owner.points(id).is_some() && self.resolve(owner, id).is_some());
        self.key.unwrap_or(VOLUME)
    }

    fn select(&mut self, key: Address) {
        self.clear_drag();
        self.edit.automation_range = None;
        self.key = Some(key);
    }

    fn resolve(&mut self, owner: &Owner<'_>, key: Address) -> Option<Control> {
        if let Some(control) = owner.base(key) {
            return Some(control);
        }
        let (kind, slot, _) = key.device()?;
        self.controls(owner, kind, slot)
            .iter()
            .find_map(|(id, control)| (*id == key).then(|| control.clone()))
    }

    fn controls(
        &mut self,
        owner: &Owner<'_>,
        kind: DeviceKind,
        slot: usize,
    ) -> &[(Address, Control)] {
        if let Some(index) = self
            .devices
            .iter()
            .position(|device| device.kind == kind && device.slot == slot)
        {
            return &self.devices[index].choices;
        }
        &self
            .devices
            .push_mut(DeviceControls {
                kind,
                slot,
                choices: owner.controls(kind, slot).collect(),
            })
            .choices
    }

    fn clear_drag(&mut self) {
        self.drag = None;
        self.edit.cancel_range_gesture();
    }
}

impl ArrangementLanes {
    pub(crate) fn begin(&mut self, session: &ProjectSession) {
        let stamp = session.stamp();
        if self
            .stamp
            .is_some_and(|prior| prior.generation != stamp.generation)
        {
            self.rows.clear();
        }
        if self.stamp != Some(stamp) {
            self.rows
                .retain(|id, _| id.is_none_or(|id| session.track_index(id).is_some()));
            for row in self.rows.values_mut() {
                row.clear_drag();
                row.devices.clear();
            }
            self.stamp = Some(stamp);
        }
        for row in self.rows.values_mut() {
            row.visible = false;
        }
    }

    pub(crate) fn cancel(&mut self) {
        for row in self.rows.values_mut() {
            row.clear_drag()
        }
    }

    pub(crate) fn end(&mut self) {
        for row in self.rows.values_mut().filter(|row| !row.visible) {
            row.clear_drag()
        }
    }

    pub(crate) fn preview(&self, stamp: Stamp) -> Option<&AutomationPreview> {
        self.rows
            .values()
            .find_map(|row| row.edit.automation_preview(stamp))
    }

    pub(crate) fn picker(
        &mut self,
        ui: &mut Ui,
        session: &ProjectSession,
        track: Option<&Track>,
        width: f32,
        active: LaneKind,
    ) -> Option<LaneKind> {
        let owner = Owner::new(session, track);
        let row = self.rows.entry(owner.id()).or_default();
        let key = row.parameter(&owner);
        let name = match active {
            LaneKind::Tempo => "Tempo".to_owned(),
            LaneKind::Parameter => row
                .resolve(&owner, key)
                .map_or_else(|| "Unavailable".into(), |c| c.name),
        };
        let mut selected = None;
        egui::ComboBox::from_id_salt(("automation-target", owner.id()))
            .width(width)
            .truncate()
            .selected_text(&name)
            .show_ui(ui, |ui| {
                let value = (active == LaneKind::Parameter).then_some(key);
                if let Some(id) = owner.choose(ui, row, value) {
                    row.select(id);
                    selected = Some(LaneKind::Parameter);
                }
                if track.is_none()
                    && ui
                        .selectable_label(active == LaneKind::Tempo, "Tempo")
                        .clicked()
                {
                    row.clear_drag();
                    selected = Some(LaneKind::Tempo);
                    ui.close();
                }
            })
            .response
            .on_hover_text(name);
        selected
    }

    pub(crate) fn show(
        &mut self,
        ui: &mut Ui,
        session: &ProjectSession,
        track: Option<&Track>,
        rect: Rect,
        scale: Scale<'_>,
        out: &mut Vec<Command>,
    ) {
        let owner = Owner::new(session, track);
        let row = self.rows.entry(owner.id()).or_default();
        row.visible = true;
        let key = row.parameter(&owner);
        let name = row
            .resolve(&owner, key)
            .map_or_else(|| "Unavailable".into(), |control| control.name);
        let id = ui.id().with(("automation-row", owner.id()));
        let response = ui.interact(rect, id, Sense::click_and_drag());
        response.widget_info(|| {
            WidgetInfo::labeled(
                WidgetType::Other,
                true,
                format!(
                    "{} automation · {name}",
                    track.map_or("Master", |t| t.title.as_str())
                ),
            )
        });
        response.context_menu(|ui| {
            if let Some(selected) = owner.choose(ui, row, Some(key)) {
                row.select(selected);
            }
        });
        let Some((control, raw)) = row.resolve(&owner, key).zip(owner.points(key)) else {
            return;
        };
        let Some(points) = raw
            .iter()
            .map(|p| {
                let value = p["value"].as_f64().filter(|v| (*v as f32).is_finite())?;
                let curve = p.get("curve").map_or(Some(0.), Value::as_f64)?;
                if !(-1.0..=1.0).contains(&curve) {
                    return None;
                }
                point(p["beat"].as_f64()?, value, curve)
            })
            .collect::<Option<Vec<_>>>()
        else {
            return;
        };
        if points.windows(2).any(|w| w[0].time > w[1].time) {
            return;
        }
        row.graph(
            ui,
            response,
            session.stamp(),
            control.lane,
            scale,
            &points,
            out,
        );
    }
}

impl Row {
    #[allow(clippy::too_many_arguments)]
    fn graph(
        &mut self,
        ui: &mut Ui,
        response: egui::Response,
        stamp: Stamp,
        lane: AutomationLane,
        scale: Scale<'_>,
        points: &[Point],
        out: &mut Vec<Command>,
    ) {
        let area = response.rect;
        let rect = area.shrink2(vec2(0., 4.));
        if !rect.is_positive() {
            return;
        }
        let [lo, hi] = lane.range;
        let y = |value: f64| rect.bottom() - rect.height() * ((value - lo) / (hi - lo)) as f32;
        let pos = |p: Point| pos2(scale.x(p.time), y(p.value));
        let value = |p: Pos2| {
            let mut t = f64::from((rect.bottom() - p.y) / rect.height()).clamp(0., 1.);
            if lane.levels > 1 {
                let steps = f64::from(lane.levels - 1);
                t = (t * steps).round() / steps;
            }
            (lo + t * (hi - lo)).clamp(lo, hi)
        };
        let beat = |p: Pos2| (scale.beat(p.x).max(0.) * 1024.).round() / 1024.;
        let band = |[start, end]: [f64; 2]| {
            Rect::from_min_max(
                pos2(scale.x(start), rect.top()),
                pos2(scale.x(end), rect.bottom()),
            )
        };
        let range = self.edit.automation_range;
        let hot = |p| range.is_some_and(|span| band(span).contains(p));
        let on_jump = |p: Pos2| {
            points.windows(2).any(|pair| {
                if pair[0].time != pair[1].time {
                    return false;
                }
                let [a, b] = [pos(pair[0]), pos(pair[1])];
                Rect::from_two_pos(a, b).expand(7.).contains(p)
            })
        };
        let near = |p: Pos2| {
            points
                .iter()
                .enumerate()
                .filter_map(|(i, point)| {
                    let distance = pos(*point).distance_sq(p);
                    (distance <= 49.).then_some((i, distance))
                })
                .min_by(|a, b| a.1.total_cmp(&b.1))
                .map(|(i, _)| i)
        };

        let painter = ui.painter().with_clip_rect(area);
        if let Some(pointer) = response.hover_pos()
            && (on_jump(pointer)
                || (hot(pointer)
                    && range.is_some_and(|[start, end]| {
                        jump_beats(points).any(|time| (start..=end).contains(&time))
                    })))
        {
            response
                .clone()
                .on_hover_text("Points sharing a beat are read-only.");
        }
        let gesture = self.edit.range_interaction(
            ui,
            &response,
            stamp,
            lane,
            points,
            rect.height(),
            beat,
            hot,
            out,
        );
        let selection = match gesture {
            Interaction::Selecting(span) => Some(span),
            _ => self.edit.automation_range,
        };
        if let Some(span) = selection {
            painter.rect_filled(band(span), 0., AMBER_WELL);
        }
        let mut view = std::borrow::Cow::Borrowed(points);
        let mut label = None;
        if let Interaction::Preview {
            points,
            label: text,
        } = gesture
        {
            view = std::borrow::Cow::Owned(points);
            label = Some(text);
        } else if matches!(gesture, Interaction::Inactive) {
            let primary = PointerButton::Primary;
            let (pointer, origin, alt, cancel, pressed, released) = ui.input(|i| {
                (
                    i.pointer.latest_pos(),
                    i.pointer.press_origin(),
                    i.modifiers.alt,
                    i.key_pressed(Key::Escape) || !i.focused,
                    i.pointer.primary_down(),
                    i.pointer.button_released(primary),
                )
            });
            if cancel || (!pressed && !released) {
                self.drag = None;
            } else if response.double_clicked_by(primary)
                && let Some(p) = response.interact_pointer_pos()
            {
                self.clear_drag();
                self.edit.automation_range = None;
                let index = near(p);
                let time = index.map_or_else(|| beat(p), |i| points[i].time);
                let point = index.is_none().then(|| AutomationPoint {
                    value: value(p),
                    curve: 0.,
                });
                if !on_jump(p)
                    && (index.is_some() || !points.iter().any(|point| point.time == time))
                {
                    out.push(Command::SetAutomationPoint {
                        target: lane.target,
                        beat: time,
                        point,
                    });
                }
            } else if response.drag_started_by(primary)
                && let Some(press) = origin
            {
                self.edit.automation_range = None;
                self.drag = if on_jump(press) {
                    None
                } else if alt && !lane.holds_between_points() {
                    points
                        .windows(2)
                        .enumerate()
                        .find(|(index, pair)| {
                            (*index == 0 || points[*index - 1].time != pair[0].time)
                                && scale.x(pair[0].time) < press.x
                                && press.x < scale.x(pair[1].time)
                                && pair[0].value != pair[1].value
                        })
                        .map(|(i, _)| Drag::Bend(i, press.y))
                } else {
                    near(press).map(Drag::Point)
                };
            } else if response.clicked() && !alt {
                self.drag = None;
                self.edit.automation_range = None;
            }
            if let Some((drag, p)) = self.drag.zip(pointer) {
                let edited = view.to_mut();
                match drag {
                    Drag::Point(index) => {
                        let time = beat(p);
                        if time.is_finite()
                            && !points
                                .iter()
                                .enumerate()
                                .any(|(i, point)| i != index && point.time == time)
                        {
                            edited[index].time = time;
                        }
                        edited[index].value = value(p);
                        edited.sort_by(|a, b| a.time.partial_cmp(&b.time).unwrap());
                    }
                    Drag::Bend(index, press_y) if p.y != press_y => {
                        let a = points[index];
                        let b = points[index + 1];
                        let mid = interpolate(a, b, 0.5);
                        let moved = mid + f64::from((press_y - p.y) / rect.height()) * (hi - lo);
                        edited[index].curve = crate::arrangement::bend(a.value, b.value, moved);
                    }
                    Drag::Bend(..) => {}
                }
                if released {
                    append_changes(lane.target, points, edited, out);
                    self.drag = None;
                }
            }
            if let Some(p) = response.hover_pos()
                && (hot(p) || alt)
            {
                ui.ctx().set_cursor_icon(CursorIcon::ResizeVertical);
            }
        }
        draw_curve(
            &painter,
            &view,
            pos,
            [scale.beat(rect.left()), scale.beat(rect.right())],
            Some(lane.current),
            lane.holds_between_points(),
            color(AMBER),
        );
        if let Some((text, span)) = label.zip(selection) {
            painter.text(
                band(span).center_top(),
                Align2::CENTER_TOP,
                text,
                readable(11.),
                color(INK),
            );
        }
    }
}
