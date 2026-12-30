// SPDX-License-Identifier: AGPL-3.0-only
// ArrangementView.Automation and SegmentBend at ea4778c2.
// Copyright (c) 2026 Nota DAW Team and contributors.

#[cfg(test)]
mod eligibility_tests;
mod hosted;
mod rack;
mod rack_midi;

pub(crate) use hosted::LearnTarget;
use rack_midi::{LaneKey, LaneKey::Flat as Address};

use super::*;
use crate::{
    arrangement::Scale,
    control_automation::{self, Request},
    custom_devices::{self, Device, Review, Target},
    devices_editor::HostedFocus,
    edit_grid::EditGrid,
    editor::{AutomationChange, AutomationPreview},
    song::Track,
};
use eframe::egui::{self, Key, PointerButton};
use ndms_session::{
    AutomationBreakpoint as Breakpoint, AutomationLaneKey, DeviceKind, ProjectSession, TrackId,
};
use std::collections::HashMap;

const VOLUME: LaneKey = Address(0, -1, -1);
const PAN: LaneKey = Address(1, -1, -1);
const TEMPO: LaneKey = Address(6, -1, -1);
const BEAT_EPSILON: f64 = 1e-6;

#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum LaneKind {
    Parameter,
    Tempo,
}

#[derive(Default)]
pub(crate) struct ArrangementLanes {
    rows: HashMap<Option<TrackId>, Row>,
    stamp: Option<Stamp>,
    clipboard: RangeClipboard,
    pub(crate) approved: Vec<crate::playback::HostedAutomation>,
    card: Option<hosted::Card>,
    touched: Option<(LearnTarget, u32)>,
}

enum Destination {
    Parameter(AutomationTarget),
    Hosted(hosted::View),
    Rack(rack::Key),
}

#[derive(Default)]
struct Row {
    destination: Option<Destination>,
    racks: std::cell::OnceCell<HashMap<usize, rack::Lane>>,
    warning_until: f64,
    edit: Lanes,
    drag: Option<(Drag, u64)>,
    drag_preview: Option<AutomationPreview>,
    visible: bool,
    selection_target: Option<AutomationTarget>,
    paste_beat: Option<f64>,
    devices: Vec<DeviceControls>,
    learn: Option<LearnTarget>,
}

struct DeviceControls {
    kind: DeviceKind,
    slot: usize,
    choices: Vec<(LaneKey, Control)>,
}

#[derive(Clone)]
struct Control {
    /// Where a rack child sits, shown before its name in the picker only.
    place: String,
    name: String,
    lane: AutomationLane,
}

impl Control {
    fn label(&self) -> String {
        format!("{}{}", self.place, self.name)
    }
}

#[derive(Clone, Copy)]
enum Drag {
    Point(usize),
    Bend(usize),
    /// Added by the second press of a double-click, saved on release.
    New(Point),
}

struct Owner<'a> {
    session: &'a ProjectSession,
    track: Option<&'a Track>,
    node: &'a Value,
    approved: &'a [crate::playback::HostedAutomation],
    card: Option<&'a hosted::Card>,
}

impl<'a> Owner<'a> {
    fn new(session: &'a ProjectSession, track: Option<&'a Track>) -> Self {
        let manifest = session.document().manifest();
        let node = track.map_or(&manifest["master"], |t| &manifest["tracks"][t.number - 1]);
        Self {
            session,
            track,
            node,
            approved: &[],
            card: None,
        }
    }

    fn id(&self) -> Option<TrackId> {
        self.track.map(|t| t.id)
    }

    fn override_index(&self, matches: impl Fn(&Value) -> bool) -> Option<usize> {
        self.session
            .overridden_automation(self.id())
            .find(|&index| {
                array(&self.node["automation"])
                    .get(index)
                    .is_some_and(&matches)
            })
    }

    fn reenable_item(&self, ui: &mut Ui, index: usize) {
        let stamp = self.session.stamp();
        if ui
            .push_id(
                ("reenable-lane", stamp.generation, stamp.revision, index),
                |ui| ui.button(crate::settings::loc("Re-enable automation")),
            )
            .inner
            .clicked()
        {
            control_automation::post(ui.ctx(), stamp, Request::Resume(self.id(), index));
            ui.close();
        }
        ui.separator();
    }

    fn hosted_plugin(&self, slot: i64) -> Option<ndms_session::PluginId> {
        if let Some(card) = self.card_at(slot) {
            return Some(card.plugin);
        }
        self.grant(slot)?;
        let node = if slot == -1 {
            &self.node["instrument"]
        } else {
            self.node["devices"].get(usize::try_from(slot).ok()?)?
        };
        node["pluginId"].as_str()?.parse().ok()
    }

    fn lane_key(&self, lane: &Value) -> Option<LaneKey> {
        if lane["target"] == 2 && !lane["chain"].is_null() {
            return custom_devices::rack_lane(lane).map(LaneKey::from);
        }
        if lane["target"] == custom_devices::RACK_TARGET {
            return None;
        }
        if lane["target"].as_i64() == Some(3) {
            let slot = lane["deviceIndex"].as_i64().unwrap_or(-1);
            if !control_automation::named_slot(lane, slot) {
                return None;
            }
            if let Some(plugin) = self.hosted_plugin(slot) {
                let parameter =
                    plugin.automation_parameter_number(lane["pluginParamId"].as_str()?)?;
                return Some(Address(3, slot, i64::from(parameter)));
            }
            if slot == -1 && self.node["instrument"]["kind"] == 20 {
                let track = self.id()?;
                let stage = DeviceKind::Instrument;
                let id = self.session.device_id(track, stage, 0)?;
                let controls =
                    Review::controller_parameters(self.session, Device { track, stage, id })?;
                return Some(Address(
                    2,
                    -1,
                    controls.instrument_slot(lane["pluginParamId"].as_str()?)? as i64,
                ));
            }
            return AutomationLaneKey::named_control(self.node, lane).map(LaneKey::from);
        }
        LaneKey::from_lane(lane).filter(|key| !matches!(key, Address(2, -1, _)))
    }

    fn points(&self, key: LaneKey) -> Option<&[Value]> {
        if self.track.is_none() && key == VOLUME {
            return Some(array(
                &self.session.document().manifest()["masterVolumeAutomation"],
            ));
        }
        let mut lanes = array(&self.node["automation"])
            .iter()
            .filter(|row| self.lane_key(row) == Some(key));
        let Some(lane) = lanes.next() else {
            return Some(&[]);
        };
        if lanes.next().is_some()
            || if lane["target"] == 3 {
                lane["suppressRead"] == true
            } else {
                AutomationLaneKey::concealed(lane)
            }
            || (!lane["points"].is_null() && !lane["points"].is_array())
        {
            return None;
        }
        Some(array(&lane["points"]))
    }

    fn automated(&self, key: LaneKey) -> bool {
        self.points(key).is_some_and(|points| !points.is_empty())
    }

    fn address(&self, target: AutomationTarget) -> Option<LaneKey> {
        match target {
            AutomationTarget::Volume { track } if self.id() == Some(track) => Some(VOLUME),
            AutomationTarget::Pan { track } if self.id() == Some(track) => Some(PAN),
            AutomationTarget::MasterVolume if self.id().is_none() => Some(VOLUME),
            AutomationTarget::MasterPan if self.id().is_none() => Some(PAN),
            AutomationTarget::HostedDevice {
                device,
                plugin,
                parameter,
            } => {
                let (owner, slot, _) = self.session.hosted_automation_device(device, plugin)?;
                (owner == self.id()).then_some(Address(
                    3,
                    slot.map_or(-1, |i| i as i64),
                    i64::from(parameter),
                ))
            }
            AutomationTarget::MidiController { track, controller } if self.id() == Some(track) => {
                Some(Address(7, -1, i64::from(controller)))
            }
            AutomationTarget::MasterDevice { index, param } if self.id().is_none() => {
                Some(Address(2, index as i64, param as i64))
            }
            AutomationTarget::RackMidi {
                rack,
                chain,
                slot,
                param,
            } => Some(LaneKey::RackMidi {
                host: self.rack_host(rack)?,
                chain,
                slot,
                param,
            }),
            AutomationTarget::RackCustom { rack, control } => {
                let host = if let Some(track) = self.id()
                    && self.session.device_id(track, DeviceKind::Instrument, 0) == Some(rack)
                {
                    -1
                } else {
                    array(&self.node["devices"])
                        .iter()
                        .enumerate()
                        .position(|(slot, _)| {
                            (match self.id() {
                                Some(track) => {
                                    self.session.device_id(track, DeviceKind::Audio, slot)
                                }
                                None => self.session.master_audio_device_id(slot),
                            }) == Some(rack)
                        })? as i64
                };
                Some(custom_devices::rack_key(host, control).into())
            }
            AutomationTarget::Device { device, param } => {
                let track = self.id()?;
                for (kind, slots) in [
                    (DeviceKind::Instrument, 1),
                    (DeviceKind::Audio, array(&self.node["devices"]).len()),
                    (DeviceKind::Midi, array(&self.node["midiEffects"]).len()),
                ] {
                    if let Some(slot) = (0..slots)
                        .find(|&slot| self.session.device_id(track, kind, slot) == Some(device))
                    {
                        let (kind, slot) = match kind {
                            DeviceKind::Instrument => (2, -1),
                            DeviceKind::Audio => (2, slot as i64),
                            DeviceKind::Midi => (4, slot as i64),
                        };
                        return Some(Address(kind, slot, param as i64));
                    }
                }
                None
            }
            _ => None,
        }
    }

    fn base(&self, key: LaneKey) -> Option<Control> {
        let (target, name, range, value, levels) = match key {
            Address(3, slot, number) => {
                let grant = self.grant(slot)?;
                let parameter = u32::try_from(number).ok()?;
                let (_, name) = grant
                    .parameters()
                    .iter()
                    .find(|(param, _)| *param == parameter)?;
                let (kind, index) = if slot == -1 {
                    (DeviceKind::Instrument, 0)
                } else {
                    (DeviceKind::Audio, usize::try_from(slot).ok()?)
                };
                let device =
                    self.session
                        .device_id(self.id().unwrap_or(TrackId::MASTER), kind, index)?;
                let plugin = self.hosted_plugin(slot)?;
                (
                    AutomationTarget::HostedDevice {
                        device,
                        plugin,
                        parameter,
                    },
                    name.clone(),
                    [0., 1.],
                    0.,
                    0,
                )
            }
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
            place: String::new(),
            name,
            lane: AutomationLane {
                target,
                device_lane: None,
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
    ) -> impl Iterator<Item = (LaneKey, Control)> + '_ {
        let (node, target, index) = match kind {
            DeviceKind::Instrument => (&self.node["instrument"], 2, -1),
            DeviceKind::Audio => (&self.node["devices"][slot], 2, slot as i64),
            DeviceKind::Midi => (&self.node["midiEffects"][slot], 4, slot as i64),
        };
        let custom = custom_devices::kind(kind, node).is_some();
        let parameters = if custom {
            let target = match self.id() {
                Some(track) => self.session.device_id(track, kind, slot).map(|id| {
                    Target::Track(Device {
                        track,
                        id,
                        stage: kind,
                    })
                }),
                None => Some(Target::Master(slot)),
            };
            target
                .and_then(|target| Review::controller_parameters(self.session, target))
                .map(|controls| {
                    controls
                        .parameters
                        .iter()
                        .map(|p| (usize::from(p.slot), p.name.clone(), p.current, p.levels))
                        .collect::<Vec<_>>()
                })
                .unwrap_or_default()
        } else {
            crate::devices_editor::automation_parameters(self.session.document(), kind, node)
                .collect()
        };
        parameters
            .into_iter()
            .filter_map(move |(param, name, current, levels)| {
                let key = AutomationLaneKey(target, index, param as i64);
                let (low, high) = if custom {
                    (0., 1.)
                } else {
                    key.owner_range(self.node, self.track.is_none()).ok()?
                };
                let target = if let Some(id) = self.id() {
                    let device = self.session.device_id(id, kind, slot)?;
                    AutomationTarget::Device { device, param }
                } else {
                    AutomationTarget::MasterDevice { index: slot, param }
                };
                Some((
                    key.into(),
                    Control {
                        place: String::new(),
                        name,
                        lane: AutomationLane {
                            target,
                            device_lane: None,
                            range: [low, high],
                            current: current.clamp(low, high),
                            levels,
                        },
                    },
                ))
            })
            .chain(self.macros(kind, slot, node))
            .chain(self.rack_controls(kind, slot, node, index))
    }

    fn rack_controls(
        &self,
        kind: DeviceKind,
        slot: usize,
        node: &Value,
        host: i64,
    ) -> Vec<(LaneKey, Control)> {
        use custom_devices::RackOwner;
        let mut choices = Vec::new();
        let (owner, rack) = match self.id() {
            Some(track) => {
                let Some(id) = self.session.device_id(track, kind, slot) else {
                    return choices;
                };
                (
                    RackOwner::Track(Device {
                        track,
                        id,
                        stage: kind,
                    }),
                    id,
                )
            }
            None => {
                let Some(id) = self.session.master_audio_device_id(slot) else {
                    return choices;
                };
                (RackOwner::Master(slot), id)
            }
        };
        for (effect, controls) in custom_devices::rack_controls(self.session, owner, node, slot) {
            let Target::Rack {
                outer_chain,
                chain,
                slot,
                ..
            } = effect.location
            else {
                continue;
            };
            for parameter in &controls.parameters {
                let control = ndms_session::RackCustomParameter {
                    outer_chain,
                    chain,
                    slot,
                    parameter: parameter.slot,
                };
                choices.push((
                    custom_devices::rack_key(host, control).into(),
                    Control {
                        place: String::new(),
                        name: format!("{} · {}", effect.label, parameter.name),
                        lane: AutomationLane {
                            target: AutomationTarget::RackCustom { rack, control },
                            device_lane: None,
                            range: [0., 1.],
                            current: parameter.current,
                            levels: parameter.levels,
                        },
                    },
                ));
            }
        }
        choices
    }

    fn choose(
        &self,
        ui: &mut Ui,
        row: &mut Row,
        key: Option<LaneKey>,
        include_tempo: bool,
    ) -> Option<LaneKind> {
        let mut picked = None;
        let mut picked_rack = None;
        let mut learn = None;
        let mut option = |ui: &mut Ui, id: LaneKey, label: String, quick_access: bool| {
            let Some(points) = self.points(id) else {
                return;
            };
            let automated = !points.is_empty();
            let text = if automated {
                format!("• {label}")
            } else {
                label.clone()
            };
            let response = ui
                .push_id((quick_access, id), |ui| {
                    ui.selectable_label(key == Some(id), text)
                })
                .inner;
            if automated {
                ui.ctx().accesskit_node_builder(response.id, |node| {
                    node.set_label(format!("{label}, automated"));
                });
            }
            if response.clicked() {
                picked = Some(id);
                ui.close();
            }
        };
        let mut pinned = false;
        if self.id().is_none() && self.automated(VOLUME) {
            option(ui, VOLUME, "Volume".into(), true);
            pinned = true;
        }
        for (index, lane) in array(&self.node["automation"]).iter().enumerate() {
            if let Some(entry) = row.rack_lanes(self).get(&index) {
                let selected = matches!(row.destination, Some(Destination::Rack(key)) if key == entry.key)
                    || key.is_some() && self.lane_key(lane) == key;
                let response = ui
                    .push_id(("rack", index), |ui| {
                        ui.selectable_label(selected, format!("• {}", entry.title))
                    })
                    .inner;
                ui.ctx().accesskit_node_builder(response.id, |node| {
                    node.set_label(format!("{}, automated", entry.title));
                });
                if response.clicked() {
                    picked_rack = Some(entry.key);
                    ui.close();
                }
                pinned = true;
                continue;
            }
            let Some(id) = self.lane_key(lane) else {
                continue;
            };
            if (self.id().is_none() && id == VOLUME) || !self.automated(id) {
                continue;
            }
            let label = if id == TEMPO && include_tempo {
                Some("Tempo".into())
            } else if let Address(3, slot, parameter) = id {
                self.base(id).map(|control| {
                    if slot == -1 {
                        format!("Instrument · {} · {parameter}", control.name)
                    } else {
                        format!("Audio FX {} · {} · {parameter}", slot + 1, control.name)
                    }
                })
            } else {
                row.resolve(self, id).map(|control| {
                    id.device().map_or_else(
                        || control.label(),
                        |(kind, index, _)| {
                            format!("{} · {}", device_title(kind, index), control.label())
                        },
                    )
                })
            };
            if let Some(label) = label {
                pinned = true;
                option(ui, id, label, true);
            }
        }
        if pinned {
            ui.separator();
        }
        option(ui, VOLUME, "Volume".into(), false);
        if include_tempo {
            option(ui, TEMPO, "Tempo".into(), false);
        }
        option(ui, PAN, "Pan".into(), false);
        if self.node["type"] == 1 && self.id().is_some() {
            ui.menu_button(crate::settings::loc("MIDI controllers"), |ui| {
                egui::ScrollArea::vertical()
                    .max_height(260.)
                    .show(ui, |ui| {
                        let mut controllers: Vec<_> = controller::COMMON
                            .into_iter()
                            .chain((0..128).filter(|cc| {
                                controller::valid(*cc) && !controller::COMMON.contains(cc)
                            }))
                            .collect();
                        controllers
                            .sort_by_key(|&cc| !self.automated(Address(7, -1, i64::from(cc))));
                        for cc in controllers {
                            option(
                                ui,
                                Address(7, -1, i64::from(cc)),
                                controller::label(cc),
                                false,
                            );
                        }
                    });
            });
        }
        for (kind, count) in [
            (DeviceKind::Midi, array(&self.node["midiEffects"]).len()),
            (
                DeviceKind::Instrument,
                usize::from(self.node["type"] == 1 && self.id().is_some()),
            ),
            (DeviceKind::Audio, array(&self.node["devices"]).len()),
        ] {
            for index in 0..count {
                let slot = if kind == DeviceKind::Instrument {
                    -1
                } else {
                    index as i64
                };
                if kind != DeviceKind::Midi
                    && let Some(grant) = self.grant(slot)
                {
                    let title = format!("{} · {}", device_title(kind, index), grant.name());
                    let parameters = grant
                        .parameters()
                        .iter()
                        .map(|(id, name)| (*id, name.as_str()));
                    if hosted::menu(ui, title, parameters, |ui, id, label| {
                        option(ui, Address(3, slot, i64::from(id)), label, false)
                    }) {
                        learn = self.learn_target(slot);
                    }
                    continue;
                }
                if kind != DeviceKind::Midi
                    && let Some(card) = self.card_at(slot)
                {
                    let title = format!("{} · {}", device_title(kind, index), card.title);
                    let parameters = card
                        .readings
                        .iter()
                        .map(|focus| (focus.parameter, focus.name.as_str()));
                    ui.push_id(("card", card.device), |ui| {
                        if hosted::menu(ui, title, parameters, |ui, id, label| {
                            option(ui, Address(3, slot, i64::from(id)), label, false)
                        }) {
                            learn = self.learn_target(slot);
                        }
                    });
                    continue;
                }
                ui.menu_button(device_title(kind, index), |ui| {
                    egui::ScrollArea::vertical()
                        .max_height(260.)
                        .show(ui, |ui| {
                            let controls = row.controls(self, kind, index);
                            if controls.is_empty() {
                                ui.weak(crate::settings::loc("No editable parameters"));
                            }
                            for (id, control) in controls {
                                option(ui, *id, control.label(), false);
                            }
                        });
                });
            }
        }
        if learn.is_some() {
            row.learn = learn;
        }
        if let Some(key) = picked_rack {
            row.clear_drag();
            row.edit.automation_range = None;
            row.show_rack(self, key);
            return Some(LaneKind::Parameter);
        }
        let id = picked?;
        if id == TEMPO {
            row.clear_drag();
            row.edit.automation_range = None;
            Some(LaneKind::Tempo)
        } else {
            row.select(self, id);
            Some(LaneKind::Parameter)
        }
    }
}

fn matches_hosted(lane: &Value, focus: &HostedFocus, slot: i64) -> bool {
    control_automation::named_slot(lane, slot)
        && lane["pluginParamId"]
            .as_str()
            .and_then(|id| focus.plugin.automation_parameter_number(id))
            == Some(focus.parameter)
}

fn device_title(kind: DeviceKind, index: usize) -> String {
    match kind {
        DeviceKind::Instrument => "Instrument".into(),
        DeviceKind::Audio => format!("Audio FX {}", index + 1),
        DeviceKind::Midi => format!("MIDI FX {}", index + 1),
    }
}

struct ReadOnly<'a> {
    name: &'a str,
    hint: &'static str,
    points: std::borrow::Cow<'a, [Point]>,
    range: [f64; 2],
    current: f64,
    overridden: Option<usize>,
}

impl Row {
    fn read_only<'a>(&'a self, owner: &'a Owner<'_>) -> Option<ReadOnly<'a>> {
        if let Some(entry) = self.rack(owner) {
            return Some(ReadOnly {
                name: &entry.name,
                hint: "Rack automation is read-only here",
                points: std::borrow::Cow::Borrowed(&entry.points),
                range: entry.range,
                current: entry.points.first()?.value,
                overridden: owner
                    .session
                    .overridden_automation(owner.id())
                    .find(|&i| i == entry.key.index),
            });
        }
        let (focus, slot) = self.hosted(owner)?;
        let matches = |lane: &Value| matches_hosted(lane, focus, slot);
        let mut matching = array(&owner.node["automation"])
            .iter()
            .filter(|lane| matches(lane));
        let points = matching
            .next()
            .filter(|lane| matching.next().is_none() && lane["suppressRead"] != true)
            .and_then(|lane| read_points(array(&lane["points"])))
            .filter(|points| {
                points
                    .iter()
                    .all(|point| (0.0..=1.0).contains(&point.value))
            })
            .unwrap_or_default();
        Some(ReadOnly {
            name: &focus.name,
            hint: "Plug-in automation is read-only here",
            points: std::borrow::Cow::Owned(points),
            range: [0., 1.],
            current: focus.normalized,
            overridden: owner.override_index(matches),
        })
    }

    fn parameter(&mut self, owner: &Owner<'_>) -> Option<LaneKey> {
        match self.destination {
            Some(Destination::Hosted(_)) => {
                let (focus, slot) = self.hosted(owner)?;
                let key = Address(3, slot, i64::from(focus.parameter));
                return (owner.base(key)?.name == focus.name).then_some(key);
            }
            Some(Destination::Rack(_)) => {
                if self.rack(owner).is_some() {
                    return None;
                }
                self.select(owner, VOLUME);
                return Some(VOLUME);
            }
            Some(Destination::Parameter(target)) => {
                return match target {
                    AutomationTarget::HostedDevice { .. } => owner.address(target),
                    _ => Some(owner.address(target).unwrap_or(VOLUME)),
                };
            }
            None => {}
        }
        if owner.id().is_none() && owner.automated(VOLUME) {
            return Some(VOLUME);
        }
        for (index, lane) in array(&owner.node["automation"]).iter().enumerate() {
            if array(&lane["points"]).is_empty() {
                continue;
            }
            if let Some(key) = self.rack_lanes(owner).get(&index).map(|entry| entry.key) {
                return self.show_rack(owner, key);
            }
            if let Some(key) = owner.lane_key(lane)
                && owner.points(key).is_some()
                && let Some(control) = self.resolve(owner, key)
            {
                self.destination = Some(Destination::Parameter(control.lane.target));
                return Some(key);
            }
        }
        Some(VOLUME)
    }

    fn select(&mut self, owner: &Owner<'_>, key: LaneKey) {
        self.clear_drag();
        self.edit.automation_range = None;
        self.destination = self
            .resolve(owner, key)
            .map(|control| Destination::Parameter(control.lane.target));
        if let Address(3, slot, id) = key
            && self.destination.is_none()
            && let Some(card) = owner.card_at(slot)
            && let Some(focus) = card
                .readings
                .iter()
                .find(|focus| i64::from(focus.parameter) == id)
        {
            self.destination = Some(Destination::Hosted(hosted::View::Picked(focus.clone())));
        }
    }

    fn target_name(&mut self, owner: &Owner<'_>) -> String {
        let key = self.parameter(owner);
        if let Some(entry) = self.rack(owner) {
            entry.name.clone()
        } else if let Some((focus, _)) = self.hosted(owner) {
            focus.name.clone()
        } else {
            key.and_then(|key| self.resolve(owner, key))
                .map_or_else(|| "Unavailable".into(), |control| control.name)
        }
    }

    fn hosted<'a>(&'a self, owner: &'a Owner<'_>) -> Option<(&'a HostedFocus, i64)> {
        let Destination::Hosted(view) = self.destination.as_ref()? else {
            return None;
        };
        let focus = view.resolve(owner)?;
        let (slot, _) = crate::devices_editor::parameter_device(
            owner.session,
            owner.id().unwrap_or(TrackId::MASTER),
            focus.device,
            focus.plugin,
        )?;
        Some((focus, slot.map_or(-1, |slot| slot as i64)))
    }

    fn resolve(&mut self, owner: &Owner<'_>, key: LaneKey) -> Option<Control> {
        if let Some(control) = owner.base(key) {
            return Some(control);
        }
        let (kind, slot) = if let Address(custom_devices::RACK_TARGET, host, _) = key {
            if host < 0 {
                (DeviceKind::Instrument, 0)
            } else {
                (DeviceKind::Audio, host as usize)
            }
        } else {
            let (kind, slot, _) = key.device()?;
            (kind, slot)
        };
        self.controls(owner, kind, slot)
            .iter()
            .find_map(|(id, control)| (*id == key).then(|| control.clone()))
    }

    fn controls(
        &mut self,
        owner: &Owner<'_>,
        kind: DeviceKind,
        slot: usize,
    ) -> &[(LaneKey, Control)] {
        if let Some(index) = self
            .devices
            .iter()
            .position(|device| device.kind == kind && device.slot == slot)
        {
            return &self.devices[index].choices;
        }
        let mut choices: Vec<_> = owner.controls(kind, slot).collect();
        owner.rack_midi_controls(kind, slot, &mut choices);
        choices.sort_by_cached_key(|(key, _)| !owner.automated(*key));
        &self
            .devices
            .push_mut(DeviceControls {
                kind,
                slot,
                choices,
            })
            .choices
    }

    fn clear_drag(&mut self) {
        self.drag = None;
        self.drag_preview = None;
        self.edit.cancel_range_gesture();
    }
}

impl ArrangementLanes {
    pub(crate) fn begin(&mut self, session: &ProjectSession) {
        self.sync(session);
        for row in self.rows.values_mut() {
            row.visible = false;
        }
    }

    fn sync(&mut self, session: &ProjectSession) {
        let stamp = session.stamp();
        if self
            .stamp
            .is_some_and(|prior| prior.generation != stamp.generation)
        {
            self.rows.clear();
            self.touched = None;
            self.clipboard = RangeClipboard::default();
        }
        if self.stamp != Some(stamp) {
            self.rows
                .retain(|id, _| id.is_none_or(|id| session.track_index(id).is_some()));
            for row in self.rows.values_mut() {
                row.clear_drag();
                row.devices.clear();
                row.racks.take();
            }
            self.stamp = Some(stamp);
        }
    }

    pub(crate) fn follow(
        &mut self,
        session: &ProjectSession,
        track: Option<&Track>,
        target: AutomationTarget,
    ) -> bool {
        let owner = Owner::new(session, track);
        let Some(key) = owner
            .address(target)
            .filter(|&key| owner.points(key).is_some())
        else {
            return false;
        };
        self.sync(session);
        let row = self.rows.entry(owner.id()).or_default();
        if !row
            .resolve(&owner, key)
            .is_some_and(|control| control.lane.target == target)
        {
            return false;
        }
        if row.parameter(&owner) != Some(key) {
            row.select(&owner, key);
        }
        true
    }

    pub(crate) fn follow_hosted(&mut self, session: &ProjectSession, focus: HostedFocus) -> bool {
        if session.stamp() != focus.stamp
            || crate::devices_editor::parameter_device(
                session,
                focus.track,
                focus.device,
                focus.plugin,
            )
            .is_none()
        {
            return false;
        }
        self.sync(session);
        let row = self.rows.entry(focus.owner()).or_default();
        let same = match &row.destination {
            Some(Destination::Hosted(hosted::View::Follow(old) | hosted::View::Picked(old))) => {
                old.device == focus.device
                    && old.plugin == focus.plugin
                    && old.parameter == focus.parameter
            }
            Some(Destination::Parameter(AutomationTarget::HostedDevice {
                device,
                plugin,
                parameter,
            })) => {
                *device == focus.device && *plugin == focus.plugin && *parameter == focus.parameter
            }
            _ => false,
        };
        if !same {
            row.clear_drag();
            row.edit.automation_range = None;
        }
        row.destination = Some(Destination::Hosted(hosted::View::Follow(focus)));
        true
    }

    pub(crate) fn cancel(&mut self) {
        for row in self.rows.values_mut() {
            row.clear_drag()
        }
    }

    pub(crate) fn end(&mut self) {
        self.approved.clear();
        self.card = None;
        for row in self.rows.values_mut().filter(|row| !row.visible) {
            row.clear_drag()
        }
    }

    pub(crate) fn preview(&self, stamp: Stamp) -> Option<&AutomationPreview> {
        if self.stamp != Some(stamp) {
            return None;
        }
        self.rows.values().find_map(|row| {
            row.drag_preview
                .as_ref()
                .or_else(|| row.edit.automation_preview(stamp))
        })
    }

    /// The target of an open lane, at its top left and as wide as its name. A click opens the
    /// choices (ArrangementView.AutoEditor.cs:87-96, 125 and 590-597).
    pub(crate) fn target_label(
        &mut self,
        ui: &mut Ui,
        session: &ProjectSession,
        track: Option<&Track>,
        lane: Rect,
        active: LaneKind,
    ) -> Option<LaneKind> {
        const HEIGHT: f32 = 16.;
        const PADDING: f32 = 6.;
        let owner = Owner {
            approved: &self.approved,
            card: self.card.as_ref(),
            ..Owner::new(session, track)
        };
        let row = self.rows.entry(owner.id()).or_default();
        let name = match active {
            LaneKind::Tempo => "Tempo".to_owned(),
            LaneKind::Parameter => row.target_name(&owner),
        };
        let font = crate::theme::readable(9.);
        let name = ui.painter().layout_no_wrap(name, font.clone(), color(INK));
        let width = (name.size().x.ceil() + 2. * PADDING).clamp(34., 180.);
        let label = Rect::from_min_size(lane.min + vec2(4., 3.), vec2(width, HEIGHT));
        let mut ui = ui.new_child(
            egui::UiBuilder::new()
                .id_salt(("lane-parameter", track.map(|track| track.id)))
                .max_rect(label)
                .layout(egui::Layout::top_down(egui::Align::Min)),
        );
        ui.shrink_clip_rect(lane);
        let style = ui.style_mut();
        style.text_styles.insert(egui::TextStyle::Button, font);
        style.visuals.widgets.inactive.weak_bg_fill = color(CONTROL);
        style.spacing.interact_size.y = HEIGHT;
        style.spacing.button_padding = vec2(PADDING, 0.);
        (style.spacing.icon_width, style.spacing.icon_spacing) = (0., 0.);
        self.picker(&mut ui, session, track, width, active)
    }

    pub(crate) fn picker(
        &mut self,
        ui: &mut Ui,
        session: &ProjectSession,
        track: Option<&Track>,
        width: f32,
        active: LaneKind,
    ) -> Option<LaneKind> {
        let owner = Owner {
            approved: &self.approved,
            card: self.card.as_ref(),
            ..Owner::new(session, track)
        };
        let row = self.rows.entry(owner.id()).or_default();
        let key = row.parameter(&owner);
        let name = match active {
            LaneKind::Tempo => "Tempo".to_owned(),
            LaneKind::Parameter => row.target_name(&owner),
        };
        let value = match active {
            LaneKind::Tempo => Some(TEMPO),
            LaneKind::Parameter => key,
        };
        let hosted = row.hosted(&owner);
        let selected_key = value.filter(|_| hosted.is_none());
        let override_index =
            if let Some(entry) = row.rack(&owner).filter(|_| active == LaneKind::Parameter) {
                session
                    .overridden_automation(owner.id())
                    .find(|&index| index == entry.key.index)
            } else {
                owner.override_index(|lane| {
                    hosted.map_or_else(
                        || value.is_some() && owner.lane_key(lane) == value,
                        |(focus, slot)| matches_hosted(lane, focus, slot),
                    )
                })
            };
        let mut selected = None;
        let response = egui::ComboBox::from_id_salt((
            "automation-target",
            session.stamp().generation,
            owner.id(),
        ))
        .width(width)
        .truncate()
        .selected_text(&name)
        .show_ui(ui, |ui| {
            if let Some(index) = override_index {
                owner.reenable_item(ui, index);
            }
            selected = owner.choose(ui, row, selected_key, track.is_none());
        })
        .response
        .on_hover_text(name);
        ui.ctx().accesskit_node_builder(response.id, |node| {
            let title = track.map_or("Master", |track| track.title.as_str());
            node.set_label(format!("{title} automation destination"));
        });
        selected
    }

    pub(crate) fn set_paste_ruler(&mut self, id: egui::Id) {
        self.clipboard.ruler = Some(id);
    }

    pub(crate) fn keyboard_range_edit(
        &mut self,
        ui: &Ui,
        response: &egui::Response,
        points: &mut Vec<Breakpoint>,
        selection: &mut Option<[f64; 2]>,
        paste_at: f64,
    ) -> bool {
        self.clipboard
            .shortcut(ui, response)
            .is_some_and(|action| self.clipboard.edit(points, selection, action, paste_at))
    }

    /// Show a row's lane. Returns the beat of a press that edits nothing: a stopped
    /// playhead goes there, as in an empty arrangement lane.
    #[allow(clippy::too_many_arguments)]
    pub(crate) fn show(
        &mut self,
        ui: &mut Ui,
        session: &ProjectSession,
        track: Option<&Track>,
        rect: Rect,
        scale: Scale<'_>,
        grid: &EditGrid<'_>,
        playhead: f64,
        out: &mut Vec<Command>,
    ) -> Option<f64> {
        let owner = Owner {
            approved: &self.approved,
            card: self.card.as_ref(),
            ..Owner::new(session, track)
        };
        let row = self.rows.entry(owner.id()).or_default();
        row.visible = true;
        let key = row.parameter(&owner);
        if key.is_none() {
            row.clear_drag();
        }
        if key.is_none()
            && let Some(view) = row.read_only(&owner)
        {
            let overridden = view.overridden;
            let response = ui
                .interact(
                    rect,
                    ui.id().with(("automation-row", owner.id())),
                    Sense::click(),
                )
                .on_hover_text(view.hint);
            response.widget_info(|| {
                WidgetInfo::labeled(
                    WidgetType::Other,
                    true,
                    format!(
                        "{} automation · {}",
                        track.map_or("Master", |t| t.title.as_str()),
                        view.name
                    ),
                )
            });
            let graph = rect.shrink2(vec2(0., 4.));
            let mut painter = ui.painter().with_clip_rect(rect);
            if overridden.is_some() {
                painter.multiply_opacity(0.4);
            }
            draw_curve(
                &painter,
                &view.points,
                |point| {
                    let [low, high] = view.range;
                    pos2(
                        scale.x(point.time),
                        graph.bottom()
                            - graph.height() * ((point.value - low) / (high - low)) as f32,
                    )
                },
                [scale.beat(graph.left()), scale.beat(graph.right())],
                Some(view.current),
                CurveStyle::default(),
                role("VizInk"),
            );
            response.context_menu(|ui| {
                if let Some(index) = overridden {
                    owner.reenable_item(ui, index);
                }
                owner.choose(ui, row, None, false);
            });
            return response
                .interact_pointer_pos()
                .filter(|_| response.clicked())
                .map(|at| scale.beat(at.x).max(0.));
        }
        let control = key.and_then(|key| row.resolve(&owner, key));
        let name = control
            .as_ref()
            .map_or("Unavailable", |control| &control.name);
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
        if response.drag_started_by(PointerButton::Primary) || response.clicked() {
            response.request_focus();
        }
        let data = control.zip(key.and_then(|key| owner.points(key)).and_then(read_points));
        let target = data.as_ref().map(|(control, _)| control.lane.target);
        if row.selection_target != target {
            row.clear_drag();
            row.warning_until = 0.;
            row.edit.automation_range = None;
            row.selection_target = target;
        }
        let overridden = owner.override_index(|lane| key.is_some() && owner.lane_key(lane) == key);
        let before = out.len();
        let mut context_action = None;
        let handled = response.secondary_clicked()
            && response
                .interact_pointer_pos()
                .zip(data.as_ref())
                .is_some_and(|(pointer, (control, points))| {
                    segment::Plot {
                        scale,
                        rect: rect.shrink2(vec2(0., 4.)),
                        lane: control.lane,
                    }
                    .secondary_click(points, pointer, out)
                });
        if !handled {
            if response.secondary_clicked() {
                row.paste_beat = response
                    .interact_pointer_pos()
                    .map(|pos| grid.snap(scale.beat(pos.x)));
            }
            response.context_menu(|ui| {
                if let Some(index) = overridden {
                    owner.reenable_item(ui, index);
                }
                if data.is_some() {
                    let selected = row.edit.automation_range.is_some();
                    for (action, label, enabled) in [
                        (RangeAction::Copy, "Copy automation", selected),
                        (RangeAction::Cut, "Cut automation", selected),
                        (
                            RangeAction::Paste,
                            "Paste automation",
                            self.clipboard.contents.is_some(),
                        ),
                        (RangeAction::Delete, "Delete automation selection", selected),
                    ] {
                        if ui.add_enabled(enabled, egui::Button::new(label)).clicked() {
                            context_action = Some(action);
                            response.request_focus();
                            ui.close();
                        }
                    }
                    ui.separator();
                }
                owner.choose(ui, row, key, false);
            });
        }
        let Some((mut control, mut points)) = data else {
            return response
                .interact_pointer_pos()
                .filter(|_| response.clicked())
                .map(|at| scale.beat(at.x).max(0.));
        };
        if overridden.is_none()
            && !points.is_empty()
            && matches!(
                control.lane.target,
                AutomationTarget::Device { .. }
                    | AutomationTarget::MasterDevice { .. }
                    | AutomationTarget::RackCustom { .. }
                    | AutomationTarget::RackMidi { .. }
                    | AutomationTarget::HostedDevice { .. }
            )
        {
            let node = owner.track.map_or(ndms_engine::NodeId::Master, |track| {
                ndms_engine::NodeId::Track(track.number - 1)
            });
            control.lane.device_lane = array(&owner.node["automation"])
                .iter()
                .position(|lane| owner.lane_key(lane) == key)
                .map(|index| (node, index));
        }
        if row.drag.is_none() && row.edit.range_gesture.is_none() {
            let action = context_action
                .map(|action| {
                    (
                        action,
                        row.paste_beat.unwrap_or_else(|| grid.snap(playhead)),
                    )
                })
                .or_else(|| {
                    self.clipboard
                        .shortcut(ui, &response)
                        .map(|action| (action, grid.snap(playhead)))
                });
            if let Some((action, paste_at)) = action {
                let mut edited = points
                    .iter()
                    .map(|point| Breakpoint {
                        beat: point.time,
                        value: point.value,
                        curve: point.curve,
                    })
                    .collect();
                let mut selection = row.edit.automation_range;
                if self
                    .clipboard
                    .edit(&mut edited, &mut selection, action, paste_at)
                {
                    let next: Vec<_> = edited
                        .into_iter()
                        .map(|point| Point {
                            time: point.beat,
                            value: point.value,
                            curve: point.curve,
                        })
                        .collect();
                    let [min, max] = control.lane.range;
                    if next
                        .iter()
                        .all(|p| (min..=max).contains(&p.value) || points.contains(p))
                        && append_changes(control.lane.target, &points, &next, out)
                    {
                        points = next;
                        row.edit.automation_range = selection;
                    }
                }
            }
        }
        let current = match key {
            Some(Address(3, slot, param)) => owner.card_at(slot).and_then(|card| {
                card.readings
                    .iter()
                    .find(|entry| i64::from(entry.parameter) == param && entry.name == control.name)
                    .map(|entry| entry.normalized)
            }),
            _ => Some(control.lane.current),
        };
        let plot = segment::Plot {
            lane: control.lane,
            scale,
            rect: rect.shrink2(vec2(0., 4.)),
        };
        let free_press = row.free_press(ui, &response, plot, &points);
        if let Some(Address(2, -1, param)) = key {
            level_names(ui, plot, |level| {
                crate::devices_editor::instrument_level_name(
                    &owner.node["instrument"],
                    usize::try_from(param).ok()?,
                    level,
                )
            });
        }
        row.graph(
            ui,
            response,
            session.stamp(),
            plot,
            grid,
            &points,
            current,
            overridden.is_some(),
            out,
        );
        if let Some(Address(3, slot, _)) = key {
            let pending = row
                .drag_preview
                .as_ref()
                .or_else(|| row.edit.automation_preview(session.stamp()));
            let commands = if before != out.len() {
                &out[before..]
            } else {
                pending.map_or(&[][..], |preview| preview.commands.as_slice())
            };
            let now = ui.input(|input| input.time);
            if !commands.is_empty() && !owner.accepts(slot, commands) {
                out.truncate(before);
                row.clear_drag();
                row.warning_until = now + 2.;
                ui.ctx()
                    .request_repaint_after(std::time::Duration::from_secs(2));
            }
            if now < row.warning_until {
                ui.painter().text(
                    rect.center(),
                    Align2::CENTER_CENTER,
                    "Plug-in cannot play this automation",
                    readable(11.),
                    color(INK),
                );
            }
        }
        free_press
    }
}

/// Name a stepped control's levels at the right edge while the row has room for them
/// (Nota ArrangementView.AutoEditor.cs:467-484).
fn level_names(ui: &Ui, plot: segment::Plot<'_>, name: impl Fn(u16) -> Option<String>) {
    let segment::Plot { rect, lane, .. } = plot;
    let gap = rect.height() / f32::from(lane.levels.saturating_sub(1).max(1));
    if lane.levels < 2 || gap < 9. {
        return;
    }
    for level in 0..lane.levels {
        if let Some(name) = name(level) {
            ui.painter().with_clip_rect(rect.expand(4.)).text(
                pos2(rect.right() - 6., rect.bottom() - gap * f32::from(level)),
                Align2::RIGHT_CENTER,
                name,
                readable(9.),
                role("TextTertiary"),
            );
        }
    }
}

fn read_points(raw: &[Value]) -> Option<Vec<Point>> {
    let points: Vec<_> = raw
        .iter()
        .map(|p| {
            let value = p["value"].as_f64().filter(|v| (*v as f32).is_finite())?;
            let curve = p.get("curve").map_or(Some(0.), Value::as_f64)?;
            if !(-1.0..=1.0).contains(&curve) {
                return None;
            }
            point(p["beat"].as_f64()?, value, curve)
        })
        .collect::<Option<_>>()?;
    points
        .windows(2)
        .all(|w| w[0].time <= w[1].time)
        .then_some(points)
}

impl Row {
    /// The beat of a plain press that edits nothing: off the points, and in a selected
    /// range a click, since a drag there moves the range (Nota
    /// ArrangementView.AutoEditor.cs:191-198, AutoRangeMove.cs:92-109).
    fn free_press(
        &self,
        ui: &Ui,
        response: &egui::Response,
        plot: segment::Plot<'_>,
        points: &[Point],
    ) -> Option<f64> {
        let primary = PointerButton::Primary;
        let (keys, origin) = ui.input(|input| (input.modifiers, input.pointer.press_origin()));
        let clicked = response.clicked_by(primary) && !response.double_clicked_by(primary);
        let at = if clicked {
            response.interact_pointer_pos()?
        } else {
            origin.filter(|_| response.drag_started_by(primary))?
        };
        let beat = plot.scale.beat(at.x).max(0.);
        let bends = keys.alt && plot.hit(points, at).is_some();
        if keys.shift || bends {
            return None;
        }
        let selected = self
            .edit
            .automation_range
            .is_some_and(|[start, end]| (start..=end).contains(&beat));
        (if selected {
            clicked
        } else {
            plot.point_at(points, at).is_none()
        })
        .then_some(beat)
    }

    #[allow(clippy::too_many_arguments)]
    fn graph(
        &mut self,
        ui: &mut Ui,
        response: egui::Response,
        stamp: Stamp,
        plot: segment::Plot<'_>,
        grid: &EditGrid<'_>,
        points: &[Point],
        current: Option<f64>,
        overridden: bool,
        out: &mut Vec<Command>,
    ) {
        self.drag_preview = None;
        let area = response.rect;
        let segment::Plot {
            mut lane,
            rect,
            scale,
        } = plot;
        if let Some(value) = current {
            lane.current = value;
        }
        if !rect.is_positive() {
            return;
        }
        let [lo, hi] = lane.range;
        let pos = |p: Point| plot.pos(p);
        let value = |p: Pos2, fine_from: Option<f64>| {
            let mut t = f64::from((rect.bottom() - p.y) / rect.height()).clamp(0., 1.);
            if let Some(start) = fine_from {
                let base = (start - lo) / (hi - lo);
                t = base + (t - base) * 0.25;
            }
            if lane.levels > 1 {
                let steps = f64::from(lane.levels - 1);
                t = (t * steps).round() / steps;
            }
            (lo + t * (hi - lo)).clamp(lo, hi)
        };
        let bypass = ui.input(|i| i.modifiers.alt);
        let beat = |p: Pos2| {
            let beat = scale.beat(p.x).max(0.);
            // Pedal switches retain their event timing, including sub-grid taps.
            if lane.holds_between_points() {
                (beat * 1024.).round() / 1024.
            } else if bypass {
                beat
            } else {
                grid.snap(beat)
            }
        };
        let band = |[start, end]: [f64; 2]| {
            Rect::from_min_max(
                pos2(scale.x(start), rect.top()),
                pos2(scale.x(end), rect.bottom()),
            )
        };
        let range = self.edit.automation_range;
        let hot = |p| {
            (!points.is_empty() || current.is_some())
                && range.is_some_and(|span| band(span).contains(p))
        };
        let near = |p| plot.point_at(points, p);

        let mut painter = ui.painter().with_clip_rect(area);
        if overridden {
            painter.multiply_opacity(0.4);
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
            // ArrangementView.AutoRangeMove.cs:30-31
            let lit = matches!(gesture, Interaction::Preview { .. })
                || response.hover_pos().is_some_and(hot) && !ui.input(|i| i.modifiers.shift);
            let wash = ink(0x4CC2B0).gamma_multiply_u8(if lit { 0x45 } else { 0x30 });
            painter.rect_filled(band(span), 0., wash);
        }
        let mut view = std::borrow::Cow::Borrowed(points);
        let mut label = None;
        let mut highlighted = None;
        if let Interaction::Preview {
            points,
            label: text,
        } = gesture
        {
            view = std::borrow::Cow::Owned(points);
            label = Some(text);
        } else if matches!(gesture, Interaction::Inactive) {
            let primary = PointerButton::Primary;
            let (pointer, press, alt, cancel, pressed, released) = ui.input(|i| {
                (
                    i.pointer.latest_pos(),
                    i.events.iter().find_map(|event| match event {
                        egui::Event::PointerButton {
                            pos,
                            button: PointerButton::Primary,
                            pressed: true,
                            modifiers,
                        } => Some((*pos, modifiers.alt)),
                        _ => None,
                    }),
                    i.modifiers.alt,
                    i.key_pressed(Key::Escape) || !i.focused || !i.pointer.has_pointer(),
                    i.pointer.primary_down(),
                    i.pointer.button_released(primary),
                )
            });
            let double = press.is_some_and(|(at, _)| {
                (response.is_pointer_button_down_on() || response.clicked_by(primary))
                    && crate::workspace_ui::pointer_double_press(&response, at)
            });
            if cancel || (!pressed && !released) {
                self.drag = None;
            } else if response.double_clicked_by(primary)
                && press.is_some()
                && let Some(p) = response.interact_pointer_pos()
            {
                // Both ends of the click arrived in one frame.
                self.clear_drag();
                self.edit.automation_range = None;
                if let Some(index) = near(p) {
                    out.push(change_point(lane.target, points, index, None));
                } else {
                    let time = beat(p);
                    let count = beat_group(points, time).len();
                    let point = Point {
                        time,
                        value: value(p, None),
                        curve: 0.,
                    };
                    out.push(point_command(
                        lane.target,
                        time,
                        (count > 0).then_some(count),
                        Some(point),
                    ));
                }
            } else if response.is_pointer_button_down_on()
                && let Some((press, bend)) = press
            {
                self.edit.automation_range = None;
                let drag = if let Some(index) = near(press) {
                    if double {
                        out.push(change_point(lane.target, points, index, None));
                        None
                    } else {
                        Some(Drag::Point(index))
                    }
                } else if bend {
                    plot.hit(points, press).map(Drag::Bend)
                } else {
                    double.then(|| {
                        Drag::New(Point {
                            time: beat(press),
                            value: value(press, None),
                            curve: 0.,
                        })
                    })
                };
                self.drag = drag.map(|drag| (drag, ui.ctx().cumulative_frame_nr()));
            } else if response.clicked() && !alt && !matches!(self.drag, Some((Drag::New(_), _))) {
                self.drag = None;
                self.edit.automation_range = None;
            }
            let dragged = response.dragged_by(primary) || response.drag_stopped_by(primary);
            let preview = |started, change, command| AutomationPreview {
                gesture: (response.id, started),
                change,
                target: lane.target,
                device_lane: lane.device_lane,
                commands: vec![command],
            };
            if let Some(((Drag::New(mut point), started), p)) = self.drag.zip(pointer) {
                if dragged {
                    let index = points.partition_point(|other| other.time <= point.time);
                    let from = index.checked_sub(1).map_or(0., |i| points[i].time);
                    let to = points.get(index).map_or(f64::MAX, |next| next.time);
                    point.time = beat(p).clamp(from, to);
                    point.value = value(p, ui.input(|i| i.modifiers.shift).then_some(point.value));
                }
                let group = beat_group(points, point.time);
                let command = point_command(
                    lane.target,
                    point.time,
                    (!group.is_empty()).then_some(group.len()),
                    Some(point),
                );
                view.to_mut().insert(group.end, point);
                if released {
                    out.push(command);
                } else if dragged {
                    let change = AutomationChange::Point {
                        beat: point.time,
                        value: point.value,
                    };
                    self.drag_preview = Some(preview(started, change, command));
                }
            } else if let Some(((drag, started), p)) = self.drag.zip(pointer)
                && dragged
            {
                let edited = view.to_mut();
                let (index, change) = match drag {
                    Drag::Point(index) => {
                        let group = beat_group(points, points[index].time);
                        let from = if group.len() > 1 {
                            points[index].time
                        } else {
                            index.checked_sub(1).map_or(0., |i| points[i].time)
                        };
                        let to = points.get(group.end).map_or(f64::MAX, |pt| pt.time);
                        if from <= to {
                            edited[index].time = beat(p).clamp(from, to);
                        }
                        let fine = ui
                            .input(|i| i.modifiers.shift)
                            .then_some(points[index].value);
                        edited[index].value = value(p, fine);
                        (
                            index,
                            AutomationChange::Point {
                                beat: edited[index].time,
                                value: edited[index].value,
                            },
                        )
                    }
                    Drag::Bend(index) => {
                        let a = points[index];
                        let b = points[index + 1];
                        let moved =
                            lo + f64::from((rect.bottom() - p.y) / rect.height()) * (hi - lo);
                        edited[index].curve = crate::arrangement::bend(a.value, b.value, moved);
                        highlighted = Some(index);
                        (index, AutomationChange::Bend(edited[index].curve))
                    }
                    Drag::New(_) => unreachable!("handled above"),
                };
                if points[index] != edited[index] {
                    let command = change_point(lane.target, points, index, Some(edited[index]));
                    if released {
                        out.push(command);
                    } else {
                        self.drag_preview = Some(preview(started, change, command));
                    }
                }
                if points[index].time != edited[index].time {
                    edited.sort_by(|a, b| a.time.total_cmp(&b.time));
                }
            }
            if released {
                self.drag = None;
            }
            if let Some(p) = response.hover_pos() {
                if !hot(p) && near(p).is_none() {
                    highlighted = highlighted.or_else(|| plot.hit(points, p));
                }
                if hot(p) || alt && highlighted.is_some() {
                    ui.ctx().set_cursor_icon(CursorIcon::ResizeVertical);
                }
            }
        }
        if lane.levels >= 2 {
            let gap = rect.height() / f32::from(lane.levels - 1);
            if gap >= 1. {
                // ArrangementView.AutoEditor.cs:466,517
                let level = role("TextTertiary").gamma_multiply_u8(0x33);
                for index in 0..lane.levels {
                    let y = rect.bottom() - gap * f32::from(index);
                    painter.hline(rect.x_range(), y, Stroke::new(1., level));
                }
            }
        }
        draw_curve(
            &painter,
            &view,
            pos,
            [scale.beat(rect.left()), scale.beat(rect.right())],
            current,
            CurveStyle {
                lane: Some(lane),
                highlighted,
            },
            role("VizInk"),
        );
        if lane.holds_between_points() && area.height() >= 25. {
            for (text, at, align) in [
                ("On", area.right_top() - vec2(6., -1.), Align2::RIGHT_TOP),
                (
                    "Off",
                    area.right_bottom() - vec2(6., 1.),
                    Align2::RIGHT_BOTTOM,
                ),
            ] {
                painter.text(at, align, text, readable(9.), role("TextTertiary"));
            }
        }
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

#[derive(Clone, Copy, PartialEq, Eq)]
enum RangeAction {
    Copy,
    Cut,
    Paste,
    Duplicate,
    Delete,
}

impl RangeAction {
    fn shortcut(ui: &Ui) -> Option<Self> {
        use crate::settings::Shortcut::{EditCopy, EditCut, EditDelete, EditDuplicate, EditPaste};
        let keys = [EditCopy, EditCut, EditPaste, EditDuplicate, EditDelete];
        Some(match crate::settings::pressed(ui.ctx(), &keys)? {
            EditCopy => Self::Copy,
            EditCut => Self::Cut,
            EditPaste => Self::Paste,
            EditDuplicate => Self::Duplicate,
            _ => Self::Delete,
        })
    }
}

#[derive(Default)]
struct RangeClipboard {
    contents: Option<(f64, Vec<Breakpoint>)>,
    ruler: Option<egui::Id>,
    last_lane: Option<egui::Id>,
}

impl RangeClipboard {
    fn shortcut(&mut self, ui: &Ui, response: &egui::Response) -> Option<RangeAction> {
        if !ui.input(|input| input.focused)
            || egui::Popup::is_any_open(ui.ctx())
            || !ui.memory(|memory| memory.is_above_modal_layer(response.layer_id))
        {
            return None;
        }
        if response.has_focus() {
            self.last_lane = Some(response.id);
            return RangeAction::shortcut(ui);
        }
        if self.contents.is_some()
            && self
                .ruler
                .is_some_and(|id| ui.memory(|memory| memory.has_focus(id)))
            && self
                .last_lane
                .is_none_or(|id| id == response.id || ui.ctx().read_response(id).is_none())
            && crate::settings::pressed(ui.ctx(), &[crate::settings::Shortcut::EditPaste]).is_some()
        {
            return Some(RangeAction::Paste);
        }
        None
    }

    fn edit(
        &mut self,
        points: &mut Vec<Breakpoint>,
        selection: &mut Option<[f64; 2]>,
        action: RangeAction,
        paste_at: f64,
    ) -> bool {
        let duplicate;
        let (at, contents) = if action == RangeAction::Paste {
            (paste_at, self.contents.as_ref())
        } else {
            let Some([start, end]) = *selection else {
                return false;
            };
            let length = end - start;
            if !length.is_finite() || length <= BEAT_EPSILON {
                return false;
            }
            let includes =
                |p: &Breakpoint| (start - BEAT_EPSILON..=end + BEAT_EPSILON).contains(&p.beat);
            let contents = || {
                let source: Vec<_> = points
                    .iter()
                    .filter(|p| includes(p))
                    .map(|p| Breakpoint {
                        beat: (p.beat - start).clamp(0.0, length),
                        ..*p
                    })
                    .collect();
                (!source.is_empty()).then_some((length, source))
            };
            match action {
                RangeAction::Duplicate => {
                    duplicate = contents();
                    (end, duplicate.as_ref())
                }
                RangeAction::Copy | RangeAction::Cut | RangeAction::Delete => {
                    if action != RangeAction::Delete {
                        self.contents = contents();
                    }
                    if action == RangeAction::Copy {
                        return false;
                    }
                    points.retain(|p| !includes(p));
                    return true;
                }
                RangeAction::Paste => unreachable!(),
            }
        };
        let Some((length, source)) = contents else {
            return false;
        };
        let end = at + length;
        if !at.is_finite() || at < 0.0 || !end.is_finite() || end <= at {
            return false;
        }
        // Keep an existing point at the seam, including both sides of a tempo step.
        let boundary = points.iter().any(|p| (p.beat - at).abs() <= BEAT_EPSILON);
        points.retain(|p| p.beat <= at + BEAT_EPSILON || p.beat > end + BEAT_EPSILON);
        points.extend(
            source
                .iter()
                .filter(|p| !boundary || p.beat > BEAT_EPSILON)
                .map(|p| Breakpoint {
                    beat: at + p.beat,
                    ..*p
                }),
        );
        points.sort_by(|a, b| a.beat.total_cmp(&b.beat));
        *selection = Some([at, end]);
        true
    }
}
