// SPDX-License-Identifier: AGPL-3.0-only
// Controller feedback behavior adapted from Nota DAW Team and contributors.

use std::collections::{BTreeMap, BTreeSet, VecDeque};
use std::time::Duration;

use eframe::egui::{self, Context, RichText, Ui};
use ndms_io::{
    MidiEvent, MidiInputPoll, MidiInventory, MidiOutput, MidiPortInfo, midi_host_delta_frames,
    midi_host_time,
};
use ndms_session::{Command, LaunchMapping, LaunchTarget, ProjectSession, Stamp, TrackId};

use super::mapping::{
    Control, Edits, Kind, LearnTarget, Parameter, Port, Preferences, Signal, device, track_name,
};
use super::profiles::{Catalog, ProfileAction, Runtime};
use super::{GamepadActivity, gamepad, hosted, session_launch, tool_learn};
use crate::midi_inputs::Subscription;
use crate::theme::*;

pub(super) const PACKET_LIMIT: usize = 128;

const STORAGE_KEY: &str = "midi-controller-mappings";

#[derive(Default)]
pub(super) struct Controller {
    pub(super) preferences: Preferences,
    pub(super) profile: Runtime,
    pub(super) profile_action: Option<(ProfileAction, u64)>,
    pub(super) applying_profile_at: Option<u64>,
    pub(super) profile_actions_enabled: bool,
    pub(super) test: Option<TestPort>,
    pub(super) listening_paused: bool,
    pub(super) learn_armed: bool,
    pub(super) activity: BTreeMap<Control, (u8, i32, u64)>,
    input: Option<Subscription>,
    feedback: Option<Feedback>,
    recent_feedback: SentFeedback,
    project_stamp: Option<Stamp>,
    cutoff: u64,
    was_enabled: bool,
    pending: Option<LearnTarget>,
    learn_since: u64,
    gamepads: gamepad::State,
    learn_error: Option<&'static str>,
    picker: LearnPicker,
    follow_selection: bool,
    held: BTreeSet<Control>,
    pub(super) learn_session: bool,
    launch_mappings: Vec<(LaunchTarget, LaunchMapping)>,
    launch_holds: session_launch::Holds<Control>,
    mapping_edit: Option<(Stamp, Command)>,
    received: u64,
    last: Option<MidiEvent>,
    error: Option<String>,
    serial: u8,
    channel: u8,
    last_test: Option<(Control, u8, u64)>,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum LearnPicker {
    Mixer(Parameter),
    Cue,
    CueLevel,
    Device(device::Target),
}

impl Default for LearnPicker {
    fn default() -> Self {
        Self::Mixer(Parameter::default())
    }
}

impl Controller {
    #[cfg(test)]
    pub(super) fn queue_physical_for_test(
        &mut self,
        session: &ProjectSession,
        packets: &[[u8; 3]],
    ) {
        self.sync_project(Some(session));
        let timestamp = midi_host_time();
        self.was_enabled = true;
        self.input = Some(Subscription::queued_for_test(packets.iter().map(
            |packet| {
                let word = u32::from_be_bytes([0x20, packet[0], packet[1], packet[2]]);
                MidiEvent::new(timestamp, &[word]).unwrap()
            },
        )));
    }

    pub(super) fn advance_cutoff(&mut self) {
        self.cutoff = self
            .cutoff
            .max(self.applying_profile_at.unwrap_or_else(midi_host_time));
    }

    pub(super) fn input_connected(&self) -> bool {
        self.input.is_some()
    }

    pub(super) fn rematch_profile(&mut self, catalog: &Catalog) {
        if let Some(source) = self.preferences.source.as_ref()
            && self.profile.rematch(catalog, &source.name)
        {
            self.clear_profile_activity();
        }
    }

    pub(super) fn clear_profile_activity(&mut self) {
        self.held.clear();
        self.cutoff = midi_host_time();
        if let Some(test) = &mut self.test {
            test.queued.clear();
        }
    }

    pub(super) fn arm(&mut self, armed: bool) {
        self.learn_armed = armed;
        if !armed {
            self.pending = None;
            self.learn_error = None;
        }
    }

    pub fn load(storage: Option<&dyn eframe::Storage>) -> Self {
        let mut preferences: Preferences = storage
            .and_then(|storage| eframe::get_value(storage, STORAGE_KEY))
            .unwrap_or_default();
        preferences.validate();
        Self {
            preferences,
            ..Self::default()
        }
    }

    pub fn save(&self, storage: &mut dyn eframe::Storage) {
        let mut preferences = self.preferences.clone();
        preferences.validate();
        preferences.discard_session_only_bindings();
        eframe::set_value(storage, STORAGE_KEY, &preferences);
    }

    pub fn show(
        &mut self,
        ui: &mut Ui,
        devices: &MidiInventory,
        session: Option<&ProjectSession>,
        selected: Option<TrackId>,
    ) {
        self.sync_project(session);
        if self.feedback.is_some() && !available(&self.preferences.destination, &devices.outputs) {
            self.stop_feedback();
            self.error = Some(
                "MIDI feedback output unavailable. Refresh devices before reconnecting.".into(),
            );
        }
        ui.add_space(3.0);
        ui.horizontal(|ui| {
            if port(ui, "Input", &mut self.preferences.source, &devices.inputs) {
                self.disconnect();
                self.error = None;
            }
            let available = available(&self.preferences.source, &devices.inputs);
            if self.input.is_some() {
                if self.listening_paused && ui.button("Resume monitoring").clicked() {
                    self.listening_paused = false;
                }
                if ui.add(quiet_button("Disconnect input")).clicked() {
                    self.disconnect();
                }
            } else if ui
                .add_enabled(available, quiet_button("Connect MIDI input"))
                .clicked()
                && let Some(port) = &self.preferences.source
            {
                match Subscription::open(port.id) {
                    Ok(input) => {
                        self.input = Some(input);
                        self.advance_cutoff();
                        self.error = None;
                    }
                    Err(error) => self.error = Some(error.to_string()),
                }
            }
        });
        if let Some(last) = self.last {
            let words = last
                .words()
                .iter()
                .map(|word| format!("{word:08X}"))
                .collect::<Vec<_>>()
                .join(" ");
            ui.label(digits(
                format!("{} packets  ·  {}", self.received, words),
                11.0,
            ));
            ui.label(secondary(format!("Host time {}", last.host_time)));
        } else if self.input.is_some() {
            ui.label(secondary("Waiting for MIDI input."));
        }
        self.mapping_ui(ui, session, selected);
        self.session_mapping_ui(ui, session);
        ui.horizontal(|ui| {
            if port(
                ui,
                "Output",
                &mut self.preferences.destination,
                &devices.outputs,
            ) {
                self.stop_feedback();
                self.error = None;
            }
            let available = available(&self.preferences.destination, &devices.outputs);
            if self.feedback.is_some() {
                if ui.add(quiet_button("Disable feedback")).clicked() {
                    self.stop_feedback();
                }
            } else if ui
                .add_enabled(
                    available && self.input.is_some(),
                    quiet_button("Enable feedback"),
                )
                .clicked()
                && let Some(port) = &self.preferences.destination
            {
                match MidiOutput::open(port.id) {
                    Ok(output) => {
                        self.feedback = Some(Feedback {
                            output,
                            sent: SentFeedback::default(),
                            launchkey: LaunchkeyMode::default(),
                        });
                        self.error = None;
                    }
                    Err(error) => self.error = Some(error.to_string()),
                }
            }
        });
        if self.feedback.is_some() {
            ui.label(secondary(
                "Feedback sends mapped MIDI values to the selected output.",
            ));
        }
        ui.horizontal(|ui| {
            ui.add(
                egui::DragValue::new(&mut self.channel)
                    .prefix("Ch ")
                    .range(1..=16),
            )
            .on_hover_text("MIDI channel for the test packet");
            if ui
                .add_enabled(
                    self.pending.is_none()
                        && available(&self.preferences.destination, &devices.outputs),
                    quiet_button("Send test CC"),
                )
                .on_hover_text("Send MIDI controller 119 to the selected port")
                .clicked()
                && let Some(id) = self.preferences.destination.as_ref().map(|port| port.id)
            {
                let channel = self.channel.clamp(1, 16);
                let value = self.serial % 127 + 1;
                let control = Control {
                    kind: Kind::Cc,
                    channel: channel - 1,
                    number: 119,
                };
                let result = MidiOutput::open(id).and_then(|mut output| {
                    let now = midi_host_time();
                    output.send(MidiEvent::new(0, &[control.word(value)])?)?;
                    Ok(now)
                });
                match result {
                    Ok(now) => {
                        self.last_test = Some((control, value, now));
                        self.serial = value;
                        self.error = None;
                    }
                    Err(error) => self.error = Some(error.to_string()),
                }
            }
        });
        if self.serial != 0 {
            ui.label(secondary(format!(
                "Last test sent  ·  CC 119  ·  value {}",
                self.serial
            )));
        }
        if let Some(error) = &devices.error {
            ui.label(RichText::new(error).size(12.0).color(DANGER));
        }
        if let Some(error) = &self.error {
            ui.label(RichText::new(error).size(12.0).color(DANGER));
        }
    }

    pub(super) fn mapping_ui(
        &mut self,
        ui: &mut Ui,
        session: Option<&ProjectSession>,
        selected: Option<TrackId>,
    ) {
        ui.label(strong(
            if self.learn_armed {
                "MIDI Learn armed"
            } else {
                "MIDI Learn"
            },
            14.0,
        ));
        ui.horizontal_wrapped(|ui| {
            ui.add_enabled(
                self.profile.choice.is_none() && self.profile.active.is_none(),
                egui::Checkbox::new(&mut self.preferences.auto_mixer, "Auto-map gain and pan"),
            )
            .on_hover_text("MIDI channel 1 · CC 7 gain and CC 10 pan on the selected track");
        });
        ui.horizontal_wrapped(|ui| {
            let devices = session
                .zip(selected)
                .map(|(session, track)| device::choices(session, track))
                .unwrap_or_default();
            let label = match self.picker {
                LearnPicker::Mixer(parameter) => parameter.label(),
                LearnPicker::Cue => Parameter::Cue.label(),
                LearnPicker::CueLevel => Parameter::CueLevel.label(),
                LearnPicker::Device(target) => devices
                    .iter()
                    .find(|(device, _)| *device == target)
                    .map_or("Choose parameter", |(_, label)| label),
            };
            egui::ComboBox::from_id_salt("midi-learn-parameter")
                .selected_text(label)
                .show_ui(ui, |ui| {
                    for parameter in Parameter::ALL {
                        ui.selectable_value(
                            &mut self.picker,
                            LearnPicker::Mixer(parameter),
                            parameter.label(),
                        );
                    }
                    ui.selectable_value(&mut self.picker, LearnPicker::Cue, Parameter::Cue.label());
                    ui.selectable_value(
                        &mut self.picker,
                        LearnPicker::CueLevel,
                        Parameter::CueLevel.label(),
                    );
                    if !devices.is_empty() {
                        ui.separator();
                    }
                    for (target, label) in &devices {
                        ui.selectable_value(&mut self.picker, LearnPicker::Device(*target), label);
                    }
                });
            let target = match self.picker {
                LearnPicker::Mixer(parameter) => {
                    ui.checkbox(&mut self.follow_selection, "Follow track selection");
                    session
                        .zip(selected)
                        .and_then(|(session, track)| Some((track, track_name(session, track)?)))
                        .map(|(track, name)| {
                            if self.follow_selection {
                                (LearnTarget::Selected(parameter), "Selected track")
                            } else {
                                (LearnTarget::Fixed(track, parameter), name)
                            }
                        })
                }
                LearnPicker::Cue => session.zip(selected).and_then(|(session, track)| {
                    Some((
                        LearnTarget::Fixed(track, Parameter::Cue),
                        track_name(session, track)?,
                    ))
                }),
                LearnPicker::CueLevel => session.map(|_| (LearnTarget::CueLevel, "Cue mix")),
                LearnPicker::Device(target) => devices
                    .iter()
                    .any(|(device, _)| *device == target)
                    .then_some((LearnTarget::Device(target), "Fixed device")),
            };
            if let Some((_, label)) = target {
                ui.label(secondary(label));
            }
            if self.pending.is_some() {
                if ui.add(quiet_button("Cancel learning")).clicked() {
                    self.pending = None;
                }
                ui.label(secondary("Move a control or press a button."));
            } else if ui
                .add_enabled(
                    self.learn_input_available() && target.is_some(),
                    quiet_button("Learn"),
                )
                .clicked()
                && let Some((target, _)) = target
            {
                self.learn_target(target);
            }
        });
        if let Some(error) = self.learn_error {
            ui.label(RichText::new(error).size(12.0).color(DANGER));
        }
        {
            let source = self.preferences.source.as_ref();
            let mut remove = None;
            egui::ScrollArea::vertical()
                .id_salt("midi-learn-bindings")
                .max_height(120.0)
                .show(ui, |ui| {
                    for (index, binding) in self.preferences.bindings.iter_mut().enumerate() {
                        if binding.visible(source, session)
                            && let Some(input) = binding.source_label()
                        {
                            ui.push_id(index, |ui| {
                                ui.horizontal_wrapped(|ui| {
                                    let label = binding.label(session);
                                    ui.label(secondary(format!("{input} → {label}")));
                                    ui.add(
                                        egui::DragValue::new(&mut binding.range.min)
                                            .range(0.0..=1.0)
                                            .speed(0.01)
                                            .prefix("Min "),
                                    );
                                    ui.add(
                                        egui::DragValue::new(&mut binding.range.max)
                                            .range(0.0..=1.0)
                                            .speed(0.01)
                                            .prefix("Max "),
                                    );
                                    ui.checkbox(&mut binding.range.invert, "Invert");
                                    if ui
                                        .add(quiet_button("Remove"))
                                        .on_hover_text(format!("Remove mapping to {label}"))
                                        .clicked()
                                    {
                                        remove = Some(index);
                                    }
                                });
                            });
                        }
                    }
                });
            if let Some(index) = remove {
                self.preferences.bindings.remove(index);
            }
        }
    }

    pub(super) fn session_mapping_ui(&mut self, ui: &mut Ui, session: Option<&ProjectSession>) {
        let Some(session) = session else { return };
        ui.add_enabled(
            self.learn_input_available(),
            egui::Checkbox::new(&mut self.learn_session, "Learn Session launch buttons"),
        );
        if !self.learn_session && matches!(self.pending, Some(LearnTarget::Session(_))) {
            self.pending = None;
        }
        if self.learn_session {
            ui.label(if matches!(self.pending, Some(LearnTarget::Session(_))) {
                "Move a controller or press a button."
            } else {
                "Select a launch button in the Session grid."
            });
        }
        for &(target, mut mapping) in &self.launch_mappings {
            let label = session_launch::label(session, target);
            ui.horizontal_wrapped(|ui| {
                ui.label(secondary(format!(
                    "{} → {label}",
                    gamepad::source_label(mapping.source)
                )));
                let min = ui.add(
                    egui::DragValue::new(&mut mapping.min)
                        .range(0.0..=1.0)
                        .prefix("Min "),
                );
                let max = ui.add(
                    egui::DragValue::new(&mut mapping.max)
                        .range(0.0..=1.0)
                        .prefix("Max "),
                );
                let invert = ui.checkbox(&mut mapping.invert, "Invert");
                let remove = ui
                    .add(quiet_button("Remove"))
                    .on_hover_text(format!("Remove mapping to {label}"))
                    .clicked();
                if remove || min.changed() || max.changed() || invert.changed() {
                    self.mapping_edit = Some((
                        session.stamp(),
                        Command::SetSessionLaunchMapping {
                            target,
                            mapping: (!remove).then_some(mapping),
                        },
                    ));
                }
            });
        }
    }

    pub(super) fn learn_target(&mut self, target: LearnTarget) {
        self.pending = Some(target);
        self.learn_error = None;
        if let Some(test) = &mut self.test {
            test.queued.clear();
        }
        self.cutoff = midi_host_time();
        self.learn_since = self.cutoff;
        self.gamepads.start_learning();
    }

    pub(super) fn learn_input_available(&self) -> bool {
        self.gamepads.connected()
            || (self.input.is_some() || self.test.is_some()) && !self.listening_paused
    }

    pub(super) fn has_gamepad_state(&self) -> bool {
        self.gamepads.has_input_state()
    }

    pub(super) fn gamepad_launch_active(&self, id: ndms_io::gamepad::PadId) -> bool {
        self.gamepads.launch_active(id)
    }

    pub(super) fn gamepad_frame(
        &mut self,
        poll: &ndms_io::gamepad::Poll,
        routing: gamepad::Routing<'_>,
        recording: &[LaunchTarget],
    ) -> (GamepadActivity, Edits) {
        self.sync_project(routing.session);
        let mut activity = GamepadActivity::default();
        let edits = self.gamepads.frame(
            poll,
            routing,
            routing.session.map(|session| session_launch::Routing {
                mappings: &self.launch_mappings,
                stamp: session.stamp(),
                editing: routing.editing,
                recording,
            }),
            gamepad::Learner {
                preferences: &mut self.preferences,
                pending: &mut self.pending,
                error: &mut self.learn_error,
                since: self.learn_since,
            },
            &mut activity,
        );
        (activity, edits)
    }

    pub(super) fn drop_stale_tool_learn(&mut self, ctx: &Context) {
        if let Some(LearnTarget::Tool(pick)) = &self.pending
            && tool_learn::active(ctx).as_ref() != Some(pick)
        {
            self.pending = None;
        }
    }

    fn disconnect(&mut self) {
        self.input = None;
        self.profile = Runtime::default();
        self.stop_feedback();
        self.recent_feedback = SentFeedback::default();
        self.arm(false);
        self.listening_paused = false;
        self.activity.clear();
        self.held.clear();
        self.received = 0;
        self.last = None;
    }

    fn stop_feedback(&mut self) {
        if let Some(mut feedback) = self.feedback.take() {
            self.recent_feedback = std::mem::take(&mut feedback.sent);
        }
    }

    fn sync_launchkey_mode(&mut self) {
        let source = self
            .preferences
            .source
            .as_ref()
            .map(|port| port.name.as_str());
        let active = |destination| {
            !self.listening_paused
                && source.is_some_and(|source| self.profile.launchkey_mode(source, destination))
        };
        if let Some(test) = &mut self.test {
            let result = test.launchkey.sync(source.is_some_and(active), |bytes| {
                append_reply(&mut test.reply, bytes);
                Ok::<(), std::convert::Infallible>(())
            });
            match result {
                Ok(()) => {}
                Err(error) => match error {},
            }
        }
        if let Some(feedback) = &mut self.feedback {
            let mode = self.input.is_some()
                && self
                    .preferences
                    .destination
                    .as_ref()
                    .is_some_and(|port| active(&port.name));
            if let Err(error) = feedback
                .launchkey
                .sync(mode, |bytes| send_packet(&mut feedback.output, bytes))
            {
                self.stop_feedback();
                self.error = Some(format!("MIDI feedback stopped: {error}"));
            }
        }
    }

    pub(super) fn project_saved(&mut self, session: &ProjectSession) {
        if self.project_stamp == Some(session.stamp()) {
            self.preferences.sync(Some(session), false);
        } else {
            self.sync_project(Some(session));
        }
    }

    pub(super) fn sync_project(&mut self, session: Option<&ProjectSession>) {
        let stamp = session.map(ProjectSession::stamp);
        if stamp == self.project_stamp {
            return;
        }
        let generation = |stamp: Stamp| stamp.generation;
        let changed_project = stamp.map(generation) != self.project_stamp.map(generation);
        if changed_project {
            self.arm(false);
            self.learn_session = false;
            self.mapping_edit = None;
            self.launch_holds.clear();
            self.profile.reset();
            self.activity.clear();
            self.clear_profile_activity();
        }
        self.project_stamp = stamp;
        self.preferences.sync(session, changed_project);
        self.launch_mappings = session
            .map(|session| session.launch_mappings().collect())
            .unwrap_or_default();
    }

    #[cfg(test)]
    pub fn poll(
        &mut self,
        ctx: &Context,
        session: Option<&ProjectSession>,
        selected: Option<TrackId>,
        enabled: bool,
        incoming: &mut impl FnMut(bool, u8, u8, u8),
    ) -> Vec<Command> {
        self.poll_with_hosted(
            ctx,
            (session, selected),
            (enabled, false),
            (None, None),
            incoming,
            None,
        )
        .0
    }

    pub(super) fn card_controls(&self, session: Option<&ProjectSession>) -> hosted::CardControls {
        let pending = match self.pending.as_ref() {
            Some(LearnTarget::Hosted(target, _)) => {
                session.and_then(|session| target.hosted(session))
            }
            _ => None,
        };
        hosted::CardControls {
            available: self.gamepads.connected()
                || self.preferences.source.is_some() && self.learn_input_available(),
            pending,
            error: self.learn_error,
        }
    }

    pub(super) fn poll_with_hosted(
        &mut self,
        ctx: &Context,
        (session, selected): (Option<&ProjectSession>, Option<TrackId>),
        (enabled, writing_parameters): (bool, bool),
        (surface, intent): (Option<&hosted::Surface<'_>>, Option<hosted::Intent>),
        incoming: &mut impl FnMut(bool, u8, u8, u8),
        live: Option<(&[LaunchTarget], &mut usize)>,
    ) -> (
        Vec<Command>,
        Vec<hosted::Edit>,
        Vec<session_launch::Edge>,
        Vec<tool_learn::Trigger>,
    ) {
        let mut default_budget = PACKET_LIMIT;
        let (launch_input, budget) = live
            .map_or((None, &mut default_budget), |(recording, budget)| {
                (Some(recording), budget)
            });
        self.sync_project(session);
        let tool_pick = launch_input.and_then(|_| tool_learn::take_pick(ctx));
        self.drop_stale_tool_learn(ctx);
        let launch_pick = launch_input.and_then(|_| session_launch::take_pick(ctx));
        let cue_pick = super::cue_learn::take_pick(ctx);
        let learn_enabled = enabled && (!self.listening_paused || self.gamepads.connected());
        if !learn_enabled {
            self.pending = None;
        } else if let Some(session) = session {
            if self.learn_input_available()
                && let Some(pick) = tool_pick
                && pick.stamp == session.stamp()
                && tool_learn::active(ctx).as_ref() == Some(&pick)
            {
                self.learn_target(LearnTarget::Tool(pick));
            }
            if let Some(surface) = surface {
                self.preferences.observe_hosted(session, surface);
            }
            if let Some(LearnTarget::Hosted(target, name)) = self.pending.as_ref()
                && target
                    .hosted(session)
                    .and_then(|address| surface?.mapped_parameter(address, name))
                    .is_none()
            {
                self.pending = None;
                self.learn_error =
                    Some("The plug-in parameter is no longer available for MIDI Learn.");
            }
            if self.learn_input_available()
                && let Some(pick) = cue_pick
                && pick.stamp == session.stamp()
            {
                self.learn_target(pick.track.map_or(LearnTarget::CueLevel, |track| {
                    LearnTarget::Fixed(track, Parameter::Cue)
                }));
            }
            if self.learn_session
                && self.learn_input_available()
                && let Some(pick) = launch_pick
                && pick.stamp == session.stamp()
            {
                self.learn_target(LearnTarget::Session(pick));
            }
            match intent {
                Some(hosted::Intent::Learn(address, name))
                    if self.card_controls(Some(session)).available =>
                {
                    if let Some(target) = device::Target::for_hosted(session, address)
                        && let Some(parameter) =
                            surface.and_then(|surface| surface.mapped_parameter(address, &name))
                    {
                        self.learn_target(LearnTarget::Hosted(target, parameter.name.clone()));
                    }
                }
                Some(hosted::Intent::Cancel(address))
                    if self.card_controls(Some(session)).pending == Some(address) =>
                {
                    self.pending = None;
                }
                _ => {}
            }
        }
        self.sync_launchkey_mode();
        let enabled = enabled && !self.listening_paused;
        let mapping = enabled || (writing_parameters && !self.listening_paused);
        let launch_routing =
            session
                .zip(launch_input)
                .map(|(session, recording)| session_launch::Routing {
                    mappings: &self.launch_mappings,
                    stamp: session.stamp(),
                    editing: enabled,
                    recording: if self.listening_paused {
                        &[]
                    } else {
                        recording
                    },
                });
        let profile_actions =
            self.profile_actions_enabled && self.test.is_none() && !self.listening_paused;
        let session = session.filter(|_| {
            mapping
                || profile_actions
                || launch_routing.is_some_and(|route| !route.recording.is_empty())
        });
        let input_available = self.input.is_some() || self.test.is_some();
        let listening = session.is_some() && !self.listening_paused && input_available;
        if !listening || !self.was_enabled {
            self.cutoff = midi_host_time();
        }
        self.was_enabled = listening;
        let auto_mixer = self.profile.auto_mixer(self.preferences.auto_mixer);
        let mut edits = Edits::default();
        edits.read_latches(ctx, session);
        if let Some(routing) = launch_routing {
            if let Some((stamp, command)) = self.mapping_edit.take()
                && enabled
                && stamp == routing.stamp
            {
                edits.launch_mappings.push(command);
            }
            if !listening {
                self.launch_holds
                    .release(routing, |_, _| true, &mut edits.launches);
            }
        }
        let mut disconnected = false;
        let source = self.preferences.source.clone();
        while *budget > 0 {
            *budget -= 1;
            let polled = if let Some(test) = &mut self.test {
                test.queued
                    .pop_front()
                    .map(|packet| {
                        let word = u32::from_be_bytes([0x20, packet[0], packet[1], packet[2]]);
                        let timestamp = midi_host_time();
                        #[cfg(test)]
                        let timestamp = test.timestamp.unwrap_or(timestamp);
                        MidiInputPoll::Event(
                            MidiEvent::new(timestamp, &[word]).expect("one validated MIDI word"),
                        )
                    })
                    .unwrap_or(MidiInputPoll::Empty)
            } else if let Some(input) = &mut self.input {
                input.poll()
            } else {
                break;
            };
            match polled {
                MidiInputPoll::Event(packet) => {
                    self.last = Some(packet);
                    self.received = self.received.saturating_add(1);
                    let Some(signal) = Signal::decode(packet) else {
                        continue;
                    };
                    if self.last_test.is_some_and(|(control, value, sent)| {
                        signal.control == control
                            && signal.feedback_value() == value
                            && in_echo_window(sent, packet.host_time)
                    }) {
                        continue;
                    }
                    if self
                        .feedback
                        .as_ref()
                        .is_some_and(|feedback| feedback.sent.is_echo(signal, packet.host_time))
                        || self.recent_feedback.is_echo(signal, packet.host_time)
                    {
                        if signal.control.kind == Kind::Note && !signal.pressed() {
                            self.held.remove(&signal.control);
                        }
                        continue;
                    }
                    let was_pressed = if signal.pressed() {
                        !self.held.insert(signal.control)
                    } else {
                        self.held.remove(&signal.control)
                    };
                    if packet.host_time < self.cutoff {
                        if let Some(routing) = launch_routing {
                            self.launch_holds.release(
                                routing,
                                |key, invert| key == signal.control && signal.pressed() == invert,
                                &mut edits.launches,
                            );
                        }
                        continue;
                    }
                    if enabled {
                        incoming(
                            signal.control.kind == Kind::Note,
                            signal.control.channel,
                            signal.control.number,
                            signal.feedback_value(),
                        );
                        let seen = self.activity.entry(signal.control).or_default();
                        *seen = (
                            signal.feedback_value(),
                            seen.1.saturating_add(1),
                            packet.host_time,
                        );
                        if self.activity.len() > 256 {
                            self.activity.clear();
                        }
                    }
                    if let (Some(session), Some(port)) = (session, &source) {
                        let captured = enabled && signal.learnable() && self.pending.is_some();
                        if captured && let Some(target) = self.pending.take() {
                            let result = match target {
                                LearnTarget::Session(learn) if launch_input.is_some() => {
                                    session_launch::learn_command(
                                        learn,
                                        LaunchMapping::new(signal.control.launch_source()),
                                        session,
                                    )
                                    .map(|command| edits.launch_mappings.push(command))
                                }
                                _ => self.preferences.bind(
                                    port.clone(),
                                    signal.control,
                                    target,
                                    session,
                                    surface,
                                ),
                            };
                            self.learn_error = result.err();
                        }
                        let matched = launch_routing.is_some_and(|routing| {
                            let velocity = if signal.control.kind == Kind::Note {
                                (signal.value * f64::from(u16::MAX)).round() as u16
                            } else {
                                u16::MAX
                            };
                            self.launch_holds.edge(
                                routing,
                                (
                                    signal.control,
                                    crate::playback::MappedSource::Midi,
                                    signal.control.launch_source(),
                                ),
                                (was_pressed, signal.pressed()),
                                velocity,
                                captured,
                                &mut edits.launches,
                            )
                        });
                        if (mapping || profile_actions) && !captured {
                            let explicit = self
                                .preferences
                                .binding(port, signal.control, session)
                                .is_some();
                            if matched && !explicit {
                                continue;
                            }
                            if self.profile.active.is_some() && !explicit {
                                if profile_actions
                                    && let Some(action) = self.profile.action(signal, was_pressed)
                                    && (enabled
                                        || matches!(
                                            action,
                                            ProfileAction::Stop
                                                | ProfileAction::Record
                                                | ProfileAction::ToggleSlot
                                        ))
                                {
                                    self.profile_action = Some((action, packet.host_time));
                                    break;
                                }
                                if mapping {
                                    self.profile.apply(
                                        signal,
                                        session,
                                        was_pressed,
                                        &mut edits,
                                        |track, parameter| {
                                            self.preferences.has_target(
                                                port, session, selected, track, parameter,
                                            )
                                        },
                                    );
                                }
                            } else if mapping {
                                self.preferences.apply(
                                    port,
                                    signal,
                                    session,
                                    selected,
                                    was_pressed,
                                    auto_mixer,
                                    surface,
                                    &mut edits,
                                );
                            }
                        }
                    }
                }
                MidiInputPoll::Empty => break,
                MidiInputPoll::Disconnected => {
                    disconnected = true;
                    self.error = Some(
                        "MIDI input disconnected. Refresh devices before reconnecting.".into(),
                    );
                    break;
                }
                MidiInputPoll::Overrun => {
                    if let Some(routing) = launch_routing {
                        self.launch_holds
                            .release(routing, |_, _| true, &mut edits.launches);
                    }
                    self.held.clear();
                    self.last = None;
                    self.pending = None;
                    self.error = Some("MIDI input fell behind. Some packets were dropped.".into());
                    break;
                }
            }
        }
        if disconnected && let Some(routing) = launch_routing {
            self.launch_holds
                .release(routing, |_, _| true, &mut edits.launches);
        }
        let hosted: Vec<_> = std::mem::take(&mut edits.hosted).into_values().collect();
        let launches = std::mem::take(&mut edits.launches);
        let tools = std::mem::take(&mut edits.tools);
        let commands = edits.commands_for(session);
        let idle = !disconnected
            && self.profile_action.is_none()
            && commands.is_empty()
            && hosted.is_empty()
            && launches.is_empty()
            && tools.is_empty();
        if idle
            && enabled
            && let (Some(feedback), Some(source)) = (&mut self.feedback, &self.preferences.source)
        {
            let values = session.map_or_else(BTreeMap::new, |session| {
                let mut values = self
                    .preferences
                    .feedback(source, session, selected, auto_mixer, surface);
                if let Some(routing) = launch_routing {
                    values.retain(|control, _| {
                        !routing
                            .mappings
                            .iter()
                            .any(|(_, mapping)| mapping.source == control.launch_source())
                    });
                }
                values
            });
            if let Err(error) = feedback
                .sent
                .send(values, |packet| feedback.output.send(packet))
            {
                self.stop_feedback();
                self.error = Some(format!("MIDI feedback stopped: {error}"));
            }
        }
        if idle
            && let (Some(test), Some(source), Some(session)) =
                (&mut self.test, &self.preferences.source, session)
        {
            let values = self
                .preferences
                .feedback(source, session, selected, auto_mixer, surface);
            let _ = test.sent.send(values, |packet| {
                let [_, status, control, value] = packet.words()[0].to_be_bytes();
                append_reply(&mut test.reply, [status, control, value]);
                Ok(())
            });
        }
        if disconnected {
            self.disconnect();
        }
        if self.input.is_some() {
            ctx.request_repaint_after(Duration::from_millis(40));
        }
        (commands, hosted, launches, tools)
    }
}

#[derive(Default)]
pub(super) struct TestPort {
    pub queued: VecDeque<[u8; 3]>,
    #[cfg(test)]
    pub timestamp: Option<u64>,
    pub reply: Vec<u8>,
    sent: SentFeedback,
    launchkey: LaunchkeyMode,
}

fn append_reply(reply: &mut Vec<u8>, bytes: [u8; 3]) {
    if reply.len() >= 3 * 256 {
        reply.drain(..3);
    }
    reply.extend(bytes);
}

struct Feedback {
    output: MidiOutput,
    sent: SentFeedback,
    launchkey: LaunchkeyMode,
}

impl Drop for Feedback {
    fn drop(&mut self) {
        let _ = self
            .launchkey
            .sync(false, |bytes| send_packet(&mut self.output, bytes));
    }
}

fn send_packet(
    output: &mut MidiOutput,
    [status, data, value]: [u8; 3],
) -> Result<(), ndms_io::IoError> {
    output.send(MidiEvent::new(
        0,
        &[u32::from_be_bytes([0x20, status, data, value])],
    )?)
}

#[derive(Default)]
struct LaunchkeyMode(bool);

impl LaunchkeyMode {
    fn sync<E>(
        &mut self,
        active: bool,
        mut send: impl FnMut([u8; 3]) -> Result<(), E>,
    ) -> Result<(), E> {
        if self.0 != active {
            // DAW enter/exit and Device pot mode are fixed by the Launchkey MK3 profile.
            send([0x9f, 0x0c, if active { 0x7f } else { 0 }])?;
            self.0 = active;
            if active {
                send([0xbf, 0x09, 0x02])?;
            }
        }
        Ok(())
    }
}

#[derive(Default)]
struct SentFeedback(BTreeMap<Control, (u8, u64)>);

fn in_echo_window(sent: u64, received: u64) -> bool {
    received >= sent && midi_host_delta_frames(sent, received, 1_000).is_ok_and(|ms| ms <= 100)
}

impl SentFeedback {
    fn is_echo(&self, signal: Signal, received: u64) -> bool {
        self.0.get(&signal.control).is_some_and(|(value, sent)| {
            *value == signal.feedback_value() && in_echo_window(*sent, received)
        })
    }

    fn send(
        &mut self,
        mut values: BTreeMap<Control, u8>,
        mut send: impl FnMut(MidiEvent) -> Result<(), ndms_io::IoError>,
    ) -> Result<(), ndms_io::IoError> {
        for (control, (value, _)) in &self.0 {
            if control.kind == Kind::Note && *value != 0 {
                values.entry(*control).or_insert(0);
            }
        }
        for (control, &value) in &values {
            if self.0.get(control).is_some_and(|(old, _)| value == *old) {
                continue;
            }
            let now = midi_host_time();
            send(MidiEvent::new(0, &[control.word(value)])?)?;
            self.0.insert(*control, (value, now));
        }
        let now = midi_host_time();
        self.0.retain(|control, (_, sent)| {
            values.contains_key(control) || in_echo_window(*sent, now)
        });
        Ok(())
    }
}

fn available(selected: &Option<Port>, devices: &[MidiPortInfo]) -> bool {
    devices.iter().any(|port| {
        selected
            .as_ref()
            .is_some_and(|selected| selected.id == port.id && selected.name == port.name)
    })
}

fn port(ui: &mut Ui, label: &str, selection: &mut Option<Port>, devices: &[MidiPortInfo]) -> bool {
    ui.label(secondary(label));
    let prior = selection.clone();
    let name = match selection.as_ref() {
        Some(port) if available(selection, devices) => port.name.clone(),
        Some(port) => format!("{} (unavailable)", port.name),
        None => "Select port".into(),
    };
    egui::ComboBox::from_id_salt(("midi-port", label))
        .selected_text(name)
        .width(174.0)
        .show_ui(ui, |ui| {
            ui.selectable_value(selection, None, "No port");
            for port in devices {
                ui.selectable_value(selection, Some(Port::from(port)), &port.name);
            }
        });
    *selection != prior
}

#[cfg(test)]
mod tests {
    use super::*;

    mod cue_learn;
    mod device_learn;
    mod gamepad_learn;
    mod hosted_learn;
    mod tool_learn;

    #[test]
    fn f1055_partial_launchkey_init_releases_entered_mode() {
        let mut mode = LaunchkeyMode::default();
        let mut packets = Vec::new();
        assert_eq!(
            mode.sync(true, |bytes| {
                packets.push(bytes);
                if bytes[0] == 0xbf {
                    Err("mode select failed")
                } else {
                    Ok(())
                }
            }),
            Err("mode select failed")
        );
        mode.sync(false, |bytes| {
            packets.push(bytes);
            Ok::<(), ()>(())
        })
        .unwrap();
        assert_eq!(
            packets,
            [[0x9f, 0x0c, 0x7f], [0xbf, 0x09, 0x02], [0x9f, 0x0c, 0]]
        );
    }

    #[derive(Default)]
    struct Storage(BTreeMap<String, String>);

    impl eframe::Storage for Storage {
        fn get_string(&self, key: &str) -> Option<String> {
            self.0.get(key).cloned()
        }

        fn set_string(&mut self, key: &str, value: String) {
            self.0.insert(key.into(), value);
        }

        fn flush(&mut self) {}
    }

    fn source() -> Port {
        Port {
            id: 1,
            name: "Synthetic controller".into(),
        }
    }

    fn session(path: &std::path::Path, name: &str) -> ProjectSession {
        std::fs::create_dir_all(path).unwrap();
        std::fs::write(
            path.join("project.json"),
            serde_json::json!({
                "formatVersion": 39,
                "tracks": [{ "type": 0, "name": name }],
                "transport": {"bpm": 120},
            })
            .to_string(),
        )
        .unwrap();
        ProjectSession::new(ndms_project::ProjectDocument::open(path).unwrap())
    }

    fn decode(words: &[u32]) -> Signal {
        Signal::decode(MidiEvent::new(1, words).unwrap()).unwrap()
    }

    #[test]
    fn test_packet_encodes_the_selected_channel_and_cc() {
        let test = |channel| Control {
            kind: Kind::Cc,
            channel,
            number: 119,
        };
        assert_eq!(test(0).word(1), 0x20B0_7701);
        assert_eq!(test(15).word(127), 0x20BF_777F);
    }

    #[test]
    fn learned_control_takes_priority_over_automatic_mixer_assignment() {
        let temp = tempfile::tempdir().unwrap();
        let mut session = session(temp.path(), "Audio");
        let track = session.track_id(0).unwrap();
        let control = decode(&[0x20B0_077F]);
        let mut preferences = Preferences {
            auto_mixer: true,
            ..Preferences::default()
        };
        let port = source();
        let mut edits = Edits::default();
        preferences.apply(
            &port,
            control,
            &session,
            Some(track),
            false,
            preferences.auto_mixer,
            None,
            &mut edits,
        );
        assert_eq!(edits.commands(), [Command::SetVolume { track, value: 1.5 }]);

        preferences
            .bind(
                port.clone(),
                control.control,
                LearnTarget::Selected(Parameter::Pan),
                &session,
                None,
            )
            .unwrap();
        let mut edits = Edits::default();
        preferences.apply(
            &port,
            control,
            &session,
            Some(track),
            false,
            preferences.auto_mixer,
            None,
            &mut edits,
        );
        let commands = edits.commands();
        assert_eq!(commands, [Command::SetPan { track, value: 1.0 }]);
        session.apply(session.stamp(), &commands).unwrap();
        assert_eq!(
            preferences.feedback(&port, &session, Some(track), true, None),
            BTreeMap::from([(control.control, 127)]),
        );
        session.undo(session.stamp()).unwrap();
        assert_eq!(
            preferences.feedback(&port, &session, Some(track), true, None)[&control.control],
            64
        );
    }

    #[test]
    fn note_release_and_repeat_do_not_toggle_the_mapped_button() {
        let temp = tempfile::tempdir().unwrap();
        let session = session(temp.path(), "Audio");
        let track = session.track_id(0).unwrap();
        let press = decode(&[0x4090_3400, 0xFFFF_0000]);
        let release = decode(&[0x2090_3400]);
        assert!(press.pressed());
        assert!(!release.learnable());
        assert_eq!(press.control, release.control);
        assert_eq!(decode(&[0x40B0_0700, 0x8000_0000]).feedback_value(), 64);
        assert!(Signal::decode(MidiEvent::new(1, &[0x20B0_0780]).unwrap()).is_none());
        assert!(Signal::decode(MidiEvent::new(1, &[0x20B0_787F]).unwrap()).is_none());
        let port = source();
        let mut preferences = Preferences::default();
        preferences
            .bind(
                port.clone(),
                press.control,
                LearnTarget::Fixed(track, Parameter::Mute),
                &session,
                None,
            )
            .unwrap();

        let mut edits = Edits::default();
        preferences.apply(
            &port,
            press,
            &session,
            None,
            false,
            preferences.auto_mixer,
            None,
            &mut edits,
        );
        preferences.apply(
            &port,
            press,
            &session,
            None,
            true,
            preferences.auto_mixer,
            None,
            &mut edits,
        );
        preferences.apply(
            &port,
            release,
            &session,
            None,
            true,
            preferences.auto_mixer,
            None,
            &mut edits,
        );
        assert_eq!(edits.commands(), [Command::SetMute { track, value: true }]);
    }

    #[test]
    fn f1022_controller_packet_precedes_stop_and_stale_packets_cannot_override_the_take() {
        use crate::{Action, Desktop, Workspace};

        let root = tempfile::tempdir().unwrap();
        let doc = session(&root.path().join("input.nota"), "Test")
            .document()
            .clone();
        let ctx = Context::default();
        let mut app = Desktop::empty(None, vec![]);
        app.workspace = Some(Workspace::new(doc, &ctx, false));
        app.show_welcome = false;
        let session = &app.workspace.as_ref().unwrap().session;
        let track = session.track_id(0).unwrap();
        let controller = &mut app.midi_monitor.controller;
        controller.sync_project(Some(session));
        controller.test = Some(TestPort::default());
        controller.preferences.source = Some(source());
        controller
            .preferences
            .bind(
                source(),
                decode(&[0x20B2_097F]).control,
                LearnTarget::Fixed(track, Parameter::Gain),
                session,
                None,
            )
            .unwrap();
        app.dispatch(Action::ToggleTempoRecording, &ctx);
        app.playback.playing = true;
        app.playback.beat = 2.0;
        app.poll_midi_controller(&ctx);
        let stamp = app.workspace.as_ref().unwrap().session.stamp();
        let delayed = app.midi_monitor.controller.cutoff;
        app.midi_monitor
            .controller
            .test
            .as_mut()
            .unwrap()
            .queued
            .push_back([0xb2, 9, 127]);
        let _ = ctx.run(Default::default(), |ctx| {
            app.finish_frame_input(ctx, false);
            assert!(app.parameter_recording_pending());
            app.dispatch(Action::Stop, ctx);
        });
        let session = &app.workspace.as_ref().unwrap().session;
        assert_eq!(session.stamp().revision, stamp.revision + 1);
        assert_eq!(
            session.document().manifest()["tracks"][0]["automation"][0]["points"][1],
            serde_json::json!({"beat":2.0,"value":1.5})
        );
        let port = app.midi_monitor.controller.test.as_mut().unwrap();
        port.timestamp = Some(delayed);
        port.queued.push_back([0xb2, 9, 0]);
        app.poll_midi_controller(&ctx);
        let session = &app.workspace.as_ref().unwrap().session;
        assert_eq!(session.stamp().revision, stamp.revision + 1);
        assert!(!session.has_automation_overrides());
        app.dispatch(Action::Undo, &ctx);
        assert!(!app.workspace.as_ref().unwrap().session.can_undo());
    }

    #[test]
    fn f1055_ordered_keylab_record_keeps_later_packets_and_drops_stale_controls() {
        use crate::record::{RecordingState, parameters::read_latches};
        use ndms_session::AutomationTarget;

        let (mut app, ctx) = crate::midi_monitor::keylab_for_test(serde_json::json!({
            "formatVersion": 39, "transport": {"bpm": 120},
            "tracks": [
                {"type": 0, "volume": 0.0},
                {"type": 0, "volume": 0.0, "armed": true, "recordInput": -1}
            ]
        }));
        let directory = tempfile::tempdir().unwrap();
        app.recording = RecordingState::with_recovery_root(Some(directory.path()));
        let session = &app.workspace.as_ref().unwrap().session;
        let first = session.track_id(0).unwrap();
        let before = session.stamp();
        app.playback.connect_recording_test_clock(session);
        let controller = &mut app.midi_monitor.controller;
        controller.queue_physical_for_test(session, &[]);
        let timestamp = midi_host_time();
        controller.input = Some(Subscription::queued_for_test([
            MidiEvent::new(timestamp + 1, &[0x20b0_167f]).unwrap(),
            MidiEvent::new(timestamp, &[0x20b0_6a7f]).unwrap(),
            MidiEvent::new(timestamp + 2, &[0x20b0_697f]).unwrap(),
        ]));
        app.poll_midi_controller(&ctx);

        assert!(app.recording.arrangement_captures_parameters());
        assert!(app.parameter_recording_pending());
        app.publish_parameter_latches(&ctx);
        assert_eq!(
            read_latches(&ctx, before),
            [(AutomationTarget::Volume { track: first }, 1.5)]
        );
        let session = &app.workspace.as_ref().unwrap().session;
        assert_eq!(session.stamp(), before);
        assert_eq!(session.document().manifest()["tracks"][0]["volume"], 0.0);
        assert_eq!(session.document().manifest()["tracks"][1]["volume"], 0.0);
        drop(app);
    }

    #[test]
    fn f1022_arrangement_record_reads_mapped_midi_knobs_but_blocks_mute() {
        check_recorded_controls(false);
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn f1022_arrangement_record_reads_mapped_gamepad_pan_with_midi_gain() {
        check_recorded_controls(true);
    }

    fn check_recorded_controls(use_gamepad: bool) {
        use crate::{
            Action, Desktop, Workspace,
            record::{RecordingAction, RecordingState},
        };
        use ndms_io::gamepad::{AXES, STICK_AXES, Sample};
        use std::time::{Duration, Instant};

        let temp = tempfile::tempdir().unwrap();
        let ctx = Context::default();
        let doc = ndms_project::ProjectDocument::new()
            .with_manifest(serde_json::json!({
                "formatVersion":39, "transport":{"bpm":120}, "tracks":[
                    {"type":0, "volume":1.0},
                    {"type":0, "armed":true, "recordInput":-1}
                ]
            }))
            .unwrap();
        let mut app = Desktop::empty(None, vec![]);
        app.workspace = Some(Workspace::new(doc, &ctx, false));
        app.recording = RecordingState::with_recovery_root(Some(temp.path()));
        app.show_welcome = false;
        app.settings.current.gamepad_enabled = use_gamepad;
        let session = &app.workspace.as_ref().unwrap().session;
        let track = session.track_id(0).unwrap();
        let before = session.stamp();
        let controller = &mut app.midi_monitor.controller;
        controller.sync_project(Some(session));
        controller.test = Some(TestPort::default());
        controller.preferences.source = Some(source());
        for (word, parameter) in [
            (0x20B2_097F, Parameter::Gain),
            (0x2092_0A7F, Parameter::Mute),
        ] {
            controller
                .preferences
                .bind(
                    source(),
                    decode(&[word]).control,
                    LearnTarget::Fixed(track, parameter),
                    session,
                    None,
                )
                .unwrap();
        }
        if use_gamepad {
            controller
                .preferences
                .bind_gamepad(
                    gamepad::PadControl::Axis(STICK_AXES as u8),
                    LearnTarget::Fixed(track, Parameter::Pan),
                    session,
                    None,
                )
                .unwrap();
        } else {
            controller
                .preferences
                .bind(
                    source(),
                    decode(&[0x20B2_0A7F]).control,
                    LearnTarget::Fixed(track, Parameter::Pan),
                    session,
                    None,
                )
                .unwrap();
        }
        app.playback.connect_recording_test_clock(session);
        app.poll_midi_controller(&ctx);
        app.dispatch(Action::Recording(RecordingAction::Start), &ctx);
        let deadline = Instant::now() + Duration::from_secs(2);
        while app.recording.arrangement_parameter_position().is_none() {
            app.recording_tick(&ctx);
            assert!(Instant::now() < deadline);
            std::thread::yield_now();
        }
        let journal = app.recording.active_take_journal().unwrap().to_owned();
        app.midi_monitor
            .controller
            .test
            .as_mut()
            .unwrap()
            .queued
            .push_back([0x92, 10, 127]);
        app.poll_midi_controller(&ctx);
        assert!(!app.parameter_recording_pending());
        app.midi_monitor
            .controller
            .test
            .as_mut()
            .unwrap()
            .queued
            .push_back([0xb2, 9, 127]);
        app.poll_midi_controller(&ctx);
        assert!(app.parameter_recording_pending());
        assert_eq!(app.workspace.as_ref().unwrap().session.stamp(), before);
        if use_gamepad {
            for (frame, value) in [(0, 0.0), (1, 1.0)] {
                let mut axes = [0.0; AXES];
                axes[STICK_AXES] = value;
                app.playback.sample_gamepads(
                    &[Sample {
                        token: 1,
                        name: c"Synthetic controller",
                        buttons: [false; 12],
                        axes,
                    }],
                    midi_host_time() + frame,
                );
                let _ = ctx.run(Default::default(), |ctx| app.typing_input(ctx));
            }
        } else {
            app.midi_monitor
                .controller
                .test
                .as_mut()
                .unwrap()
                .queued
                .push_back([0xb2, 10, 127]);
            app.poll_midi_controller(&ctx);
        }
        while app.recording.arrangement_parameter_position().unwrap().1 < 0.04 {
            app.recording_tick(&ctx);
            assert!(Instant::now() < deadline);
            std::thread::yield_now();
        }
        app.dispatch(Action::Recording(RecordingAction::Stop), &ctx);
        while app.recording.capturing() {
            app.recording_tick(&ctx);
            assert!(Instant::now() < deadline);
            std::thread::yield_now();
        }
        let session = &app.workspace.as_ref().unwrap().session;
        let recording = ndms_recording::recover(&journal).unwrap();
        let (candidate, _) = recording.prepare_for_adoption(session, before).unwrap();
        let row = &candidate.manifest()["tracks"][0];
        assert_eq!(row["volume"], 1.5);
        assert_eq!(
            row["automation"][0]["points"]
                .as_array()
                .unwrap()
                .last()
                .unwrap()["value"],
            1.5
        );
        assert_eq!(row["pan"], 1.0);
        assert_eq!(row["automation"].as_array().unwrap().len(), 2);
        assert!(row.get("mute").is_none());
        assert_eq!(
            candidate.manifest()["tracks"][1]["audioClips"]
                .as_array()
                .unwrap()
                .len(),
            1
        );
    }

    #[test]
    fn fixed_bindings_reopen_with_new_track_ids_and_skip_missing_tracks() {
        let temp = tempfile::tempdir().unwrap();
        let path = temp.path().join("one.nota");
        let original = session(&path, "Audio");
        let old_track = original.track_id(0).unwrap();
        let signal = decode(&[0x20B2_097F]);
        let port = source();
        let mut controller = Controller::default();
        controller.preferences.source = Some(port.clone());
        controller
            .preferences
            .bind(
                port.clone(),
                signal.control,
                LearnTarget::Fixed(old_track, Parameter::Gain),
                &original,
                None,
            )
            .unwrap();
        let mut storage = Storage::default();
        controller.save(&mut storage);

        let mut reopened = session(&path, "Audio");
        let new_track = reopened.track_id(0).unwrap();
        assert_ne!(old_track, new_track);
        let mut loaded = Controller::load(Some(&storage));
        assert!(loaded.input.is_none() && loaded.feedback.is_none());
        let commands = |controller: &mut Controller, session: &ProjectSession| {
            controller.sync_project(Some(session));
            let mut edits = Edits::default();
            controller.preferences.apply(
                &port,
                signal,
                session,
                None,
                false,
                controller.preferences.auto_mixer,
                None,
                &mut edits,
            );
            edits.commands()
        };
        assert!(
            commands(
                &mut loaded,
                &session(&temp.path().join("two.nota"), "Audio")
            )
            .is_empty()
        );
        assert_eq!(
            commands(&mut loaded, &reopened),
            [Command::SetVolume {
                track: new_track,
                value: 1.5
            }]
        );
        reopened
            .apply(
                reopened.stamp(),
                &[Command::DeleteTrack { track: new_track }],
            )
            .unwrap();
        assert!(commands(&mut loaded, &reopened).is_empty());
        reopened.undo(reopened.stamp()).unwrap();
        assert_eq!(
            commands(&mut loaded, &reopened),
            [Command::SetVolume {
                track: new_track,
                value: 1.5
            }]
        );
        assert!(commands(&mut loaded, &session(&path, "Different track")).is_empty());

        storage.0.insert(STORAGE_KEY.into(), "invalid RON".into());
        assert!(
            Controller::load(Some(&storage))
                .preferences
                .bindings
                .is_empty()
        );
    }

    #[test]
    fn feedback_retries_failed_values_sends_changes_once_and_clears_removed_leds() {
        let note = decode(&[0x2091_347F]).control;
        let desired = || BTreeMap::from([(note, 127)]);
        let mut sent = SentFeedback::default();
        assert!(
            sent.send(desired(), |_| Err(ndms_io::IoError::InvalidMidiEvent))
                .is_err()
        );
        assert!(sent.0.is_empty());
        let mut packets = Vec::new();
        let mut record = |packet: MidiEvent| {
            packets.push(packet);
            Ok(())
        };
        sent.send(desired(), &mut record).unwrap();
        sent.send(desired(), &mut record).unwrap();
        let signal = decode(&[0x2091_347F]);
        assert!(sent.is_echo(signal, sent.0[&note].1));
        assert!(!sent.is_echo(signal, sent.0[&note].1 - 1));
        sent.send(BTreeMap::new(), &mut record).unwrap();
        sent.send(BTreeMap::new(), &mut record).unwrap();
        assert_eq!(
            packets
                .iter()
                .map(|packet| packet.words()[0])
                .collect::<Vec<_>>(),
            [0x2091_347F, 0x2091_3400],
        );
    }
}
