// SPDX-License-Identifier: AGPL-3.0-only
// Automation menus and markers follow Nota at ea4778c2.
// Copyright (c) 2026 Nota DAW Team and contributors.

use crate::settings::loc;
use eframe::egui::{self, Context, Id, Popup, Response, SetOpenCommand, Stroke, Ui, vec2};
use ndms_engine::{EffectTarget, EffectTouch};
use ndms_session::{
    AutomationLaneKey, AutomationTarget, BuiltinAutomationEdit, Command, DeviceId, ProjectSession,
    Stamp, TrackId,
};
use serde_json::Value;

use crate::{
    devices_editor::HostedFocus,
    midi_monitor::PageParameter,
    studio::modulate,
    theme::{
        AMBER, MUTED, color as themed,
        menu::{self, Glyph},
    },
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

const TYPED_IN: &str = "value-typed-in";

/// Names the number field that types the value of `control`, which can be the field itself.
/// The menu of the control then offers "Type value…" (Nota's ValueEntry.cs 105-113 and 332-361).
pub(crate) fn typed_in(ui: &Ui, control: Id, field: Id) {
    ui.data_mut(|data| data.insert_temp(control.with(TYPED_IN), field));
}

impl Control<'_> {
    pub(crate) fn show(self, ui: &Ui, response: &Response) {
        self.show_inner(ui, response, None, None, None);
    }

    /// A rack child: its controller page comes from the child's own device type.
    pub(crate) fn show_with_page(
        self,
        ui: &Ui,
        response: &Response,
        field: Option<Id>,
        page: &PageParameter<'_>,
    ) {
        let entry = field.map(ValueEntry::Field);
        self.show_inner(ui, response, None, entry, Some(page));
    }

    pub(crate) fn named(self, ui: &Ui, response: &Response, name: &str) {
        self.show_inner(ui, response, Some(name), None, None);
    }

    pub(crate) fn named_graph(
        self,
        ui: &Ui,
        response: &Response,
        name: &str,
        edit: &mut dyn FnMut(&mut Ui),
    ) {
        self.show_inner(
            ui,
            response,
            Some(name),
            Some(ValueEntry::Graph(edit)),
            None,
        );
    }

    pub(crate) fn show_with_entry(self, ui: &Ui, response: &Response, field: Id) {
        self.show_inner(ui, response, None, Some(ValueEntry::Field(field)), None);
    }

    /// The menu of a card row in the track diagram that has no lane items.
    pub(crate) fn show_modulation(&self, ui: &Ui, response: &Response) {
        if !response.enabled() || !modulate::offers(ui, self.session, self.target) {
            return;
        }
        let stamp = self.session.stamp();
        if let Some(popup) = popup(ui, response, stamp) {
            popup.show(|ui| {
                if ui.button(loc("Reset to default")).clicked() {
                    post(ui.ctx(), stamp, Request::Reset(self.reset.clone()));
                    ui.close();
                }
                modulate::items(ui, self.session, self.target);
            });
        }
    }

    /// Mark a graph that is the control of one parameter.
    pub(crate) fn mark(&self, ui: &Ui, response: &Response) {
        if let Some(lane) = self.lane(None) {
            marks(
                ui,
                response,
                Some(self),
                lane.resume.is_some(),
                lane.delete.is_some(),
            );
        }
    }

    pub(crate) fn follow(&self, ui: &Ui, response: &Response) {
        let held = match self.reset {
            Command::SetDeviceParameter { .. } => Some(crate::devices_editor::lane_target(
                self.session,
                self.target,
            )),
            Command::SetCustomDeviceParameter { .. } => Some(None),
            _ => None,
        };
        if let Some(target) = held {
            let held = Press::Value(self.reset.clone().into(), target);
            press(ui, response, self.session.stamp(), held);
        }
        // Touching a rack child starts no automation write, so the shown lane stays put.
        let child = matches!(
            self.target,
            AutomationTarget::RackAudio { .. } | AutomationTarget::RackMidi { .. }
        );
        if !child && touched(ui, response) {
            post(ui.ctx(), self.session.stamp(), Request::Follow(self.target));
        }
    }

    /// The lane items inside a menu that has its own typed entry and reset.
    pub(crate) fn items(&self, ui: &mut Ui) {
        let Some(lane) = self.lane(None) else {
            return;
        };
        if let Some(choice) = items(
            ui,
            (Some(self), None),
            lane.resume.is_some(),
            lane.delete.is_some(),
            false,
        ) {
            self.request(ui, choice, lane);
            ui.close();
        }
        modulate::items(ui, self.session, self.target);
    }

    fn show_inner(
        self,
        ui: &Ui,
        response: &Response,
        name: Option<&str>,
        entry: Option<ValueEntry<'_>>,
        page: Option<&PageParameter<'_>>,
    ) {
        let entry = entry.or_else(|| {
            let field = ui.data(|data| data.get_temp::<Id>(response.id.with(TYPED_IN)))?;
            Some(ValueEntry::Field(field))
        });
        let Some(lane) = self.lane(name) else {
            return;
        };
        self.follow(ui, response);
        if let Some(choice) = menu_inner(
            ui,
            response,
            Menu {
                stamp: self.session.stamp(),
                control: Some(&self),
                plugin: None,
                page,
                overridden: lane.resume.is_some(),
                automated: lane.delete.is_some(),
                resettable: !matches!(entry, Some(ValueEntry::Graph(_))),
            },
            entry,
        ) {
            self.request(ui, choice, lane);
        }
    }

    fn lane(&self, name: Option<&str>) -> Option<Lane> {
        let manifest = self.session.document().manifest();
        if self.target == AutomationTarget::MasterVolume {
            return Some(Lane {
                resume: None,
                delete: has_points(&manifest["masterVolumeAutomation"])
                    .then_some(Command::ClearMasterVolumeAutomation),
            });
        }
        let (lane, resume) = lane_status(self.session, self.track, |lane| {
            if matches!(
                self.target,
                AutomationTarget::RackCustom { .. } | AutomationTarget::RackAudio { .. }
            ) {
                crate::custom_devices::rack_lane(lane) == Some(self.key)
            } else if let AutomationTarget::RackMidi { chain, slot, .. } = self.target {
                lane["target"] == self.key.0
                    && lane["deviceIndex"] == self.key.1
                    && lane["paramIndex"] == self.key.2
                    && lane["chain"] == chain
                    && lane["slot"] == i64::from(ndms_racks::grouping::MIDI_BASE) - slot as i64
            } else if let Some(name) = name {
                named_slot(lane, self.key.1) && lane["pluginParamId"] == name
            } else {
                AutomationLaneKey::from_lane(lane) == Some(self.key)
                    && lane["pluginParamId"].is_null()
            }
        })?;
        let delete = lane.map(|index| {
            if name.is_some()
                || matches!(
                    self.target,
                    AutomationTarget::RackCustom { .. }
                        | AutomationTarget::RackAudio { .. }
                        | AutomationTarget::RackMidi { .. }
                )
            {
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
        Some(Lane { resume, delete })
    }

    fn request(&self, ui: &Ui, choice: Choice, lane: Lane) {
        let request = match choice {
            Choice::Show => Some(Request::Show(self.track, self.target)),
            Choice::Resume => lane.resume.map(|index| Request::Resume(self.track, index)),
            Choice::Reset => Some(Request::Reset(self.reset.clone())),
            Choice::Delete => lane.delete.map(Request::Delete),
        };
        if let Some(request) = request {
            post(ui.ctx(), self.session.stamp(), request);
        }
    }
}

/// What the lane of a control offers now.
struct Lane {
    resume: Option<usize>,
    delete: Option<Command>,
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

/// The menu of a plug-in's control, which is one of the parameters that the plug-in lists.
pub(crate) fn menu(
    ui: &Ui,
    response: &Response,
    stamp: Stamp,
    plugin: (DeviceId, usize),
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
            plugin: Some(plugin),
            page: None,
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
    plugin: Option<(DeviceId, usize)>,
    page: Option<&'a PageParameter<'a>>,
    overridden: bool,
    automated: bool,
    resettable: bool,
}

fn marks(
    ui: &Ui,
    response: &Response,
    control: Option<&Control<'_>>,
    overridden: bool,
    automated: bool,
) {
    let marker = response.rect.right_top() + vec2(-3.0, 3.0);
    let status = if overridden {
        ui.painter()
            .circle_stroke(marker, 2.5, Stroke::new(1.0, themed(MUTED)));
        Some("Automation overridden")
    } else if automated {
        ui.painter().circle_filled(marker, 2.5, themed(AMBER));
        Some("Automated")
    } else {
        None
    };
    if let Some(status) = status {
        ui.ctx().accesskit_node_builder(response.id, |node| {
            let description = node.description().map(|text| format!("{text} · {status}"));
            node.set_description(description.as_deref().unwrap_or(status));
        });
    }
    #[cfg(any(target_os = "macos", target_os = "linux", target_os = "windows"))]
    if let Some(control) = control {
        crate::midi_monitor::marks::control(ui, response, control.target);
    }
}

fn menu_inner(
    ui: &Ui,
    response: &Response,
    Menu {
        stamp,
        control,
        plugin,
        page,
        overridden,
        automated,
        resettable,
    }: Menu<'_>,
    entry: Option<ValueEntry<'_>>,
) -> Option<Choice> {
    // A graph shows several parameters, so the number of a controller's knob goes to the
    // parameter's own control beside it.
    let numbered = control.filter(|_| !matches!(entry, Some(ValueEntry::Graph(_))));
    marks(ui, response, numbered, overridden, automated);
    popup(ui, response, stamp)?
        .show(|ui| {
            match entry {
                Some(ValueEntry::Field(id)) if ui.button(loc("Type value…")).clicked() => {
                    ui.memory_mut(|memory| memory.request_focus(id));
                    ui.close();
                }
                Some(ValueEntry::Graph(edit)) => edit(ui),
                _ => {}
            }
            let selected = items(ui, (control, page), overridden, automated, resettable);
            if selected.is_some() {
                ui.close();
            }
            if let Some(control) = control {
                modulate::items(ui, control.session, control.target);
            } else if let Some((device, parameter)) = plugin {
                modulate::plugin_items(ui, device, parameter);
            }
            selected
        })
        .and_then(|menu| menu.inner)
}

/// The menu of a control without a lane: only its place on the controller's knobs.
pub(crate) fn show_page(ui: &Ui, response: &Response, page: &PageParameter<'_>) {
    if crate::midi_monitor::has_knob_menu(ui, page)
        && let Some(popup) = popup(ui, response, page.session.stamp())
    {
        popup.show(|ui| crate::midi_monitor::knob_menu(ui, page));
    }
}

fn popup<'a>(ui: &Ui, response: &'a Response, stamp: Stamp) -> Option<Popup<'a>> {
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
    Some(popup)
}

fn items(
    ui: &mut Ui,
    (control, page): (Option<&Control<'_>>, Option<&PageParameter<'_>>),
    overridden: bool,
    automated: bool,
    resettable: bool,
) -> Option<Choice> {
    let mut selected = None;
    if menu::item(ui, Glyph::Automation, loc("Show automation"), true, "") {
        selected = Some(Choice::Show);
    }
    if overridden && menu::item(ui, Glyph::Cycle, loc("Re-enable automation"), true, "") {
        selected = Some(Choice::Resume);
    }
    if resettable && ui.button(loc("Reset to default")).clicked() {
        selected = Some(Choice::Reset);
    }
    if automated && menu::danger(ui, loc("Delete automation"), true) {
        selected = Some(Choice::Delete);
    }
    match (page, control) {
        (Some(page), _) => crate::midi_monitor::knob_menu(ui, page),
        (None, Some(control)) => crate::midi_monitor::controller_menu(ui, control),
        (None, None) => {}
    }
    selected
}

fn has_points(points: &Value) -> bool {
    points.as_array().is_some_and(|points| !points.is_empty())
}

#[cfg(test)]
mod tests;
