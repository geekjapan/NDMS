// SPDX-License-Identifier: AGPL-3.0-only
// Automation menus and markers follow Nota at ea4778c2.
// Copyright (c) 2026 Nota DAW Team and contributors.

use eframe::egui::{self, Context, Id, Popup, Response, SetOpenCommand, Stroke, Ui, vec2};
use ndms_engine::{EffectTarget, EffectTouch};
use ndms_session::{
    AutomationLaneKey, AutomationTarget, BuiltinAutomationEdit, Command, ProjectSession, Stamp,
    TrackId,
};
use serde_json::Value;

use crate::{
    devices_editor::HostedFocus,
    theme::{AMBER, DANGER, MUTED, color as themed},
};

const REQUEST: &str = "control-automation-request";
const PRESS: &str = "control-automation-press";
const MOVED: &str = "control-automation-moved";

#[derive(Clone)]
pub(crate) enum Request {
    Show(Option<TrackId>, AutomationTarget),
    ShowHosted(HostedFocus),
    Follow(AutomationTarget),
    Resume(Option<TrackId>, usize),
    Reset(Command),
    Delete(Command),
}

/// An automated control under a primary press. Nota takes over on the press itself, moved or not
/// (EffectCardEditing.cs:42-46, InstrumentCardEditing.cs:62, PluginCard.cs:446).
#[derive(Clone)]
pub(crate) enum Press {
    /// Sets the parameter. Its value is replaced by the curve's at the press, which the playing
    /// effect then holds.
    Value(Box<Command>, Option<(EffectTarget, u32)>),
    Hosted(HostedFocus),
}

/// Remember a press that has not become an edit yet, with the control it landed on.
pub(crate) fn press(ui: &Ui, response: &Response, stamp: Stamp, press: Press) {
    if response.enabled()
        && response.sense.senses_drag()
        && response.is_pointer_button_down_on()
        && ui.input(|input| input.pointer.primary_pressed() && !input.modifiers.alt)
    {
        ui.data_mut(|data| data.insert_temp(Id::new(PRESS), Some((stamp, response.id, press))));
    }
}

pub(crate) fn take_press(ctx: &Context) -> Option<(Stamp, Id, Press)> {
    ctx.data_mut(|data| data.remove_temp::<Option<_>>(Id::new(PRESS)).flatten())
}

/// Remember where a drag holds an effect control, even back at the saved value.
pub(crate) fn moved(ctx: &Context, stamp: Stamp, touch: EffectTouch) {
    ctx.data_mut(|data| data.insert_temp(Id::new(MOVED), Some((stamp, touch))));
}

pub(crate) fn take_moved(ctx: &Context) -> Option<(Stamp, EffectTouch)> {
    ctx.data_mut(|data| data.remove_temp::<Option<_>>(Id::new(MOVED)).flatten())
}

pub(crate) fn post(ctx: &Context, stamp: Stamp, request: Request) {
    ctx.data_mut(|data| data.insert_temp(Id::new(REQUEST), Some((stamp, request))));
}

pub(crate) fn take(ctx: &Context) -> Option<(Stamp, Request)> {
    ctx.data_mut(|data| data.remove_temp::<Option<_>>(Id::new(REQUEST)).flatten())
}

pub(crate) struct Control<'a> {
    pub session: &'a ProjectSession,
    pub track: Option<TrackId>,
    pub key: AutomationLaneKey,
    pub target: AutomationTarget,
    pub reset: Command,
}

enum ValueEntry<'a> {
    Field(Id),
    Graph(&'a mut dyn FnMut(&mut Ui)),
}

impl Control<'_> {
    pub(crate) fn show(self, ui: &Ui, response: &Response) {
        self.show_inner(ui, response, None, None);
    }

    pub(crate) fn named(self, ui: &Ui, response: &Response, name: &str) {
        self.show_inner(ui, response, Some(name), None);
    }

    pub(crate) fn named_graph(
        self,
        ui: &Ui,
        response: &Response,
        name: &str,
        edit: &mut dyn FnMut(&mut Ui),
    ) {
        self.show_inner(ui, response, Some(name), Some(ValueEntry::Graph(edit)));
    }

    pub(crate) fn show_with_entry(self, ui: &Ui, response: &Response, field: Id) {
        self.show_inner(ui, response, None, Some(ValueEntry::Field(field)));
    }

    fn show_inner(
        self,
        ui: &Ui,
        response: &Response,
        name: Option<&str>,
        entry: Option<ValueEntry<'_>>,
    ) {
        let manifest = self.session.document().manifest();
        let (resume, delete) = if self.target == AutomationTarget::MasterVolume {
            (
                None,
                has_points(&manifest["masterVolumeAutomation"])
                    .then_some(Command::ClearMasterVolumeAutomation),
            )
        } else {
            let Some((lane, resume)) = lane_status(self.session, self.track, |lane| {
                if matches!(self.target, AutomationTarget::RackCustom { .. }) {
                    crate::custom_devices::rack_lane(lane) == Some(self.key)
                } else if let Some(name) = name {
                    named_slot(lane, -1) && lane["pluginParamId"] == name
                } else {
                    AutomationLaneKey::from_lane(lane) == Some(self.key)
                        && lane["pluginParamId"].is_null()
                }
            }) else {
                return;
            };
            let held = match self.reset {
                Command::SetDeviceParameter { device, index, .. } => Some(
                    crate::devices_editor::insert_id(self.session, device)
                        .map(|insert| (EffectTarget::Insert(insert), index as u32)),
                ),
                Command::SetCustomDeviceParameter { .. } => Some(None),
                _ => None,
            };
            if let Some(target) = held {
                let held = Press::Value(self.reset.clone().into(), target);
                press(ui, response, self.session.stamp(), held);
            }
            let delete = lane.map(|index| {
                if name.is_some() || matches!(self.target, AutomationTarget::RackCustom { .. }) {
                    Command::RemoveAutomationLane {
                        track: self.track,
                        index,
                    }
                } else {
                    Command::EditBuiltinAutomation {
                        track: self.track,
                        expected: self.key,
                        action: BuiltinAutomationEdit::Remove { index },
                    }
                }
            });
            (resume, delete)
        };
        let stamp = self.session.stamp();
        if touched(ui, response) {
            post(ui.ctx(), stamp, Request::Follow(self.target));
        }
        if let Some(action) = menu_inner(
            ui,
            response,
            Menu {
                stamp,
                control: Some(&self),
                overridden: resume.is_some(),
                automated: delete.is_some(),
                resettable: !matches!(entry, Some(ValueEntry::Graph(_))),
            },
            entry,
        ) {
            let request = match action {
                Choice::Show => Some(Request::Show(self.track, self.target)),
                Choice::Resume => resume.map(|index| Request::Resume(self.track, index)),
                Choice::Reset => Some(Request::Reset(self.reset)),
                Choice::Delete => delete.map(Request::Delete),
            };
            if let Some(request) = request {
                post(ui.ctx(), stamp, request);
            }
        }
    }
}

pub(crate) fn touched(ui: &Ui, response: &Response) -> bool {
    response.enabled()
        && (response.gained_focus()
            || response.contains_pointer() && ui.input(|input| input.pointer.primary_pressed()))
}

pub(crate) fn named_slot(lane: &Value, slot: i64) -> bool {
    lane["target"].as_i64() == Some(3)
        && lane["deviceIndex"].as_i64().unwrap_or(-1) == slot
        && lane["chain"].is_null()
        && (lane["slot"].is_null() || lane["slot"].as_i64() == Some(-1))
}

pub(crate) fn lane_status(
    session: &ProjectSession,
    track: Option<TrackId>,
    matches: impl FnMut(&Value) -> bool,
) -> Option<(Option<usize>, Option<usize>)> {
    let manifest = session.document().manifest();
    let node = match track {
        Some(track) => &manifest["tracks"][session.track_index(track)?],
        None => &manifest["master"],
    };
    let mut matches = matches;
    let mut matching = node["automation"]
        .as_array()
        .into_iter()
        .flatten()
        .enumerate()
        .filter(|(_, lane)| matches(lane));
    let first = matching.next();
    if matching.next().is_some()
        || first.is_some_and(|(_, lane)| {
            lane["suppressRead"] == true
                || (!lane["points"].is_array() && !lane["points"].is_null())
        })
    {
        return None;
    }
    let index = first
        .filter(|(_, lane)| has_points(&lane["points"]))
        .map(|(index, _)| index);
    let overridden = index.filter(|index| {
        session
            .overridden_automation(track)
            .any(|lane| lane == *index)
    });
    Some((index, overridden))
}

pub(crate) enum Choice {
    Show,
    Resume,
    Reset,
    Delete,
}

pub(crate) fn menu(
    ui: &Ui,
    response: &Response,
    stamp: Stamp,
    overridden: bool,
    automated: bool,
    resettable: bool,
) -> Option<Choice> {
    menu_inner(
        ui,
        response,
        Menu {
            stamp,
            control: None,
            overridden,
            automated,
            resettable,
        },
        None,
    )
}

struct Menu<'a> {
    stamp: Stamp,
    control: Option<&'a Control<'a>>,
    overridden: bool,
    automated: bool,
    resettable: bool,
}

fn menu_inner(
    ui: &Ui,
    response: &Response,
    Menu {
        stamp,
        control,
        overridden,
        automated,
        resettable,
    }: Menu<'_>,
    entry: Option<ValueEntry<'_>>,
) -> Option<Choice> {
    let marker = response.rect.right_top() + vec2(-3.0, 3.0);
    if overridden {
        ui.painter()
            .circle_stroke(marker, 2.5, Stroke::new(1.0, themed(MUTED)));
        ui.ctx().accesskit_node_builder(response.id, |node| {
            node.set_description("Automation overridden")
        });
    } else if automated {
        ui.painter().circle_filled(marker, 2.5, themed(AMBER));
        ui.ctx()
            .accesskit_node_builder(response.id, |node| node.set_description("Automated"));
    }
    #[cfg(any(target_os = "macos", target_os = "linux", target_os = "windows"))]
    if let Some(control) = control {
        crate::midi_monitor::marks::control(ui, response, control.target);
    }
    if !response.enabled() {
        return None;
    }

    let secondary =
        response.contains_pointer() && ui.input(|input| input.pointer.secondary_clicked());
    let keyboard = response.has_focus()
        && ui.input_mut(|input| input.consume_key(egui::Modifiers::SHIFT, egui::Key::F10));
    let id = response
        .id
        .with(("control-automation", stamp.generation, stamp.revision));
    let mut popup = Popup::menu(response)
        .id(id)
        .open_memory(if secondary || keyboard {
            Some(SetOpenCommand::Bool(true))
        } else if response.clicked() {
            Some(SetOpenCommand::Bool(false))
        } else {
            None
        });
    if secondary || !keyboard && Popup::position_of_id(ui.ctx(), id).is_some() {
        popup = popup.at_pointer_fixed();
    }
    popup
        .show(|ui| {
            let mut selected = None;
            match entry {
                Some(ValueEntry::Field(id)) if ui.button("Type value…").clicked() => {
                    ui.memory_mut(|memory| memory.request_focus(id));
                    ui.close();
                }
                Some(ValueEntry::Graph(edit)) => edit(ui),
                _ => {}
            }
            if ui.button("Show automation").clicked() {
                selected = Some(Choice::Show);
            }
            if overridden && ui.button("Re-enable automation").clicked() {
                selected = Some(Choice::Resume);
            }
            if resettable && ui.button("Reset to default").clicked() {
                selected = Some(Choice::Reset);
            }
            if automated
                && ui
                    .button(egui::RichText::new("Delete automation").color(themed(DANGER)))
                    .clicked()
            {
                selected = Some(Choice::Delete);
            }
            if let Some(control) = control {
                crate::midi_monitor::controller_menu(ui, control);
            }
            if selected.is_some() {
                ui.close();
            }
            selected
        })
        .and_then(|menu| menu.inner)
}

fn has_points(points: &Value) -> bool {
    points.as_array().is_some_and(|points| !points.is_empty())
}

#[cfg(test)]
mod tests;
