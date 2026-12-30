// SPDX-License-Identifier: AGPL-3.0-only
// Per-song assignments follow Nota ControllerOverrides and ControllerService at ea4778c2.
// Copyright (c) 2026 Nota DAW Team and contributors.

mod menu;
pub(in crate::midi_monitor) use menu::{
    controller_menu, has_knob_menu, knob_menu, target_item, target_menu,
};

use ndms_session::{ControllerOverride as Change, ControllerTarget as Target};

use super::*;
use crate::midi_monitor::cue_learn::Transport;
use crate::midi_monitor::mapping;
use crate::midi_monitor::mapping::MappingRange;
use crate::midi_monitor::profiles::{Address, ProfileInput, Target as Key};
use ndms_session::{
    ChildMidiTarget, DeviceId, DeviceKind, LaunchSource, MidiProgram, SongMidiMapping,
    SongMidiTarget,
};

mod phone;

const TRANSPORT: [(Target, ProfileAction, &str); 6] = [
    (Target::Play, ProfileAction::Play, "Play"),
    (Target::Stop, ProfileAction::Stop, "Stop"),
    (Target::Record, ProfileAction::Record, "Record"),
    (Target::Loop, ProfileAction::Loop, "Loop"),
    (Target::Rewind, ProfileAction::Bar(-1), "Rewind"),
    (Target::Forward, ProfileAction::Bar(1), "Forward"),
];

/// A rack fader (None is the rack itself) or a chain button.
#[derive(Clone, Copy)]
enum RackControl {
    Gain(DeviceId, Option<usize>),
    Switch(rack_learn::Target),
}

fn rack_control(target: Target) -> Option<RackControl> {
    let switch = |rack, chain, solo| RackControl::Switch(rack_learn::Target { rack, chain, solo });
    Some(match target {
        Target::RackGain(rack) => RackControl::Gain(rack, None),
        Target::ChainGain(rack, chain) => RackControl::Gain(rack, Some(chain)),
        Target::ChainMute(rack, chain) => switch(rack, chain, false),
        Target::ChainSolo(rack, chain) => switch(rack, chain, true),
        _ => return None,
    })
}

/// Where a rack fader stands, or 1 for a chain button that is on.
fn rack_position(target: Target, session: &ProjectSession) -> Option<f64> {
    Some(match rack_control(target)? {
        RackControl::Gain(rack, chain) => {
            let state = session.rack_state(rack).ok()?;
            mapping::device::rack_gain_position(match chain {
                Some(chain) => state.chains.get(chain)?.gain,
                None => state.volume,
            })
        }
        RackControl::Switch(rack_learn::Target { rack, chain, solo }) => {
            let state = session.rack_state(rack).ok()?;
            let chain = state.chains.get(chain)?;
            f64::from(u8::from(if solo { chain.solo } else { chain.mute }))
        }
    })
}

fn launch(target: Target) -> Option<LaunchTarget> {
    Some(match target {
        Target::Slot(track, scene) => LaunchTarget::Slot { track, scene },
        Target::Scene(scene) => LaunchTarget::Scene(scene),
        _ => return None,
    })
}

fn track_target(track: TrackId, parameter: Parameter) -> Option<Target> {
    Some(match parameter {
        Parameter::Gain => Target::Gain(track),
        Parameter::Pan => Target::Pan(track),
        Parameter::Mute => Target::Mute(track),
        Parameter::Solo => Target::Solo(track),
        Parameter::Cue => Target::Cue(track),
        _ => return None,
    })
}

fn mixer(target: Target) -> Option<(TrackId, Parameter)> {
    Some(match target {
        Target::Gain(t) => (t, Parameter::Gain),
        Target::Pan(t) => (t, Parameter::Pan),
        Target::Mute(t) => (t, Parameter::Mute),
        Target::Solo(t) => (t, Parameter::Solo),
        Target::Cue(t) => (t, Parameter::Cue),
        _ => return None,
    })
}

fn position(target: Target, session: &ProjectSession) -> Option<(Key, f64)> {
    match target {
        Target::Master => Some((Key::Master, surface::master(session))),
        Target::Send(track, bus) => Some((
            Key::Send(track, bus),
            surface::send_level(session, track, bus)?,
        )),
        _ => {
            let (track, param) = mixer(target)?;
            Some((
                Key::Track(track, param),
                mapping::current(session, track, param)?,
            ))
        }
    }
}

fn label(target: Target, session: &ProjectSession) -> String {
    if let Some(target) = launch(target) {
        return session_launch::label(session, target);
    }
    if let Some(control) = rack_control(target) {
        let owner = |rack| session.song_midi_device(rack).map(|(track, ..)| track);
        return match control {
            RackControl::Gain(rack, chain) => owner(rack).map(|track| match chain {
                Some(chain) => rack_learn::chain_label(session, track, rack, chain, "Volume"),
                None => format!(
                    "{} · Rack volume",
                    track_name(session, track).unwrap_or("Unnamed track")
                ),
            }),
            RackControl::Switch(switch) => {
                owner(switch.rack).map(|track| switch.label(session, track))
            }
        }
        .unwrap_or_else(|| "Missing rack".into());
    }
    let strip = match target {
        Target::Arm(t) => Some((t, "Arm".into())),
        Target::Select(t) => Some((t, "Select".into())),
        Target::Send(t, bus) => Some((t, format!("Send {}", char::from(b'A' + bus)))),
        _ => mixer(target).map(|(track, param)| (track, param.label().to_string())),
    };
    if let Some((track, name)) = strip {
        return format!(
            "{} · {} · {name}",
            session.track_index(track).unwrap_or_default() + 1,
            track_name(session, track).unwrap_or_default()
        );
    }
    match target {
        Target::Master => "Master volume",
        Target::CueLevel => "Cue level",
        _ => TRANSPORT
            .iter()
            .find(|t| t.0 == target)
            .map_or("Transport", |t| t.2),
    }
    .into()
}

const DEFAULTS_KEY: &str = "midi-controller-track-free-defaults";

fn track_free(target: Target) -> bool {
    matches!(target, Target::Master | Target::CueLevel | Target::Scene(_))
        || TRANSPORT.iter().any(|entry| entry.0 == target)
}

fn same_pin(a: &Change, b: &Change) -> bool {
    match (a, b) {
        (
            Change::Pin {
                profile: a,
                control: x,
                ..
            },
            Change::Pin {
                profile: b,
                control: y,
                ..
            },
        ) => a == b && x == y,
        _ => false,
    }
}

#[derive(Default)]
pub(in crate::midi_monitor) struct Song {
    changes: Vec<(Target, Change)>,
    defaults: Vec<(Target, Change)>,
    inherited: Vec<(Target, Change)>,
    /// The pinned rack controls. Reading a rack takes a while, so once per revision.
    racks: Vec<(Target, f64)>,
    using_defaults: bool,
    submitted: Option<(Target, Change)>,
    pub(super) learn: bool,
    pub(super) phone_connected: bool,
    learned: Vec<SongMidiMapping>,
    pub(in crate::midi_monitor) routes: mapping::SongRoutes,
    picker: Option<Target>,
    allow_transport: bool,
    /// Transport buttons this user learned into the open song. Others wait for consent.
    own_transport: BTreeSet<(LaunchSource, Transport)>,
    allow_arm: bool,
}

impl Song {
    pub(super) fn load_defaults(&mut self, storage: Option<&dyn eframe::Storage>) {
        let entries: Vec<(Target, Change)> = storage
            .and_then(|s| eframe::get_value(s, DEFAULTS_KEY))
            .unwrap_or_default();
        for (target, change) in entries {
            if track_free(target) {
                self.remember(target, change);
            }
        }
    }

    pub(super) fn save_defaults(&self, storage: &mut dyn eframe::Storage) {
        eframe::set_value(storage, DEFAULTS_KEY, &self.defaults);
    }

    fn remember(&mut self, target: Target, change: Change) {
        self.defaults
            .retain(|(t, c)| *t != target && !same_pin(c, &change));
        if track_free(target) && change != Change::Reset {
            self.defaults.push((target, change));
        }
    }

    pub(super) fn stage(&mut self, command: Command, edits: &mut Edits) {
        if let Command::SetControllerOverride { target, change } = &command {
            if self.using_defaults {
                edits.song_mappings.extend(
                    self.changes
                        .iter()
                        .filter(|(t, _)| track_free(*t))
                        .map(|(t, c)| Command::SetControllerOverride {
                            target: *t,
                            change: c.clone(),
                        }),
                );
            }
            self.submitted = Some((*target, change.clone()));
        }
        edits.song_mappings.push(command);
    }

    pub(super) fn sync(&mut self, session: Option<&ProjectSession>, changed_project: bool) -> bool {
        self.learned = session
            .into_iter()
            .flat_map(ProjectSession::song_midi_mappings)
            .collect();
        let previous = std::mem::take(&mut self.routes);
        if let Some(session) = session {
            let mut racks = device::SongRacks::default();
            for row in &self.learned {
                let m = row.mapping;
                if matches!(m.source, LaunchSource::Phone { .. }) {
                    continue;
                }
                let routes = self.routes.entry(m.source).or_default();
                let Some(target) = resolve(row, session, &mut racks) else {
                    continue;
                };
                if routes.iter().any(|(t, _)| *t == target) {
                    continue;
                }
                let mut range = MappingRange {
                    min: m.min,
                    max: m.max,
                    invert: m.invert,
                };
                if matches!(
                    target,
                    LearnTarget::Fixed(_, Parameter::Mute | Parameter::Solo | Parameter::Cue)
                ) {
                    range.min = 0.;
                    range.max = 1.;
                }
                routes.push((target, range));
            }
        }
        if changed_project {
            self.own_transport.clear();
        }
        self.using_defaults = session.is_some_and(|s| {
            s.document()
                .controller_overrides()
                .is_none_or(|file| file["global"] != true)
        });
        let mut changes = session
            .map(ProjectSession::controller_overrides)
            .unwrap_or_default();
        if changed_project {
            self.picker = None;
            self.learn = false;
            self.submitted = None;
            self.inherited.clone_from(&self.defaults);
        } else if let Some((target, change)) = self.submitted.take()
            && !self.using_defaults
            && changes
                .iter()
                .find(|(t, _)| *t == target)
                .map_or(&Change::Reset, |(_, c)| c)
                == &change
        {
            self.remember(target, change);
        }
        if self.using_defaults {
            for (target, change) in &self.inherited {
                if !changes.iter().any(|(_, c)| same_pin(c, change)) {
                    changes.push((*target, change.clone()));
                }
            }
        }
        self.racks = session.map_or_else(Vec::new, |session| {
            changes
                .iter()
                .filter(|(_, change)| matches!(change, Change::Pin { .. }))
                .filter_map(|&(target, _)| Some((target, rack_position(target, session)?)))
                .collect()
        });
        if changed_project || self.changes != changes {
            self.changes = changes;
            self.revoke();
            return true;
        }
        previous != self.routes
    }

    pub(super) fn revoke(&mut self) {
        self.allow_transport = false;
        self.allow_arm = false;
    }

    fn unbound(&self, target: Target) -> bool {
        self.changes.contains(&(target, Change::Unbind))
    }

    pub(super) fn track_unbound(&self, track: TrackId, parameter: Parameter) -> bool {
        track_target(track, parameter).is_some_and(|t| self.unbound(t))
    }

    pub(super) fn blocks_role(
        &self,
        target: Key,
        learned: impl FnOnce(TrackId, Parameter) -> bool,
    ) -> bool {
        match target {
            Key::Track(track, param) => self.track_unbound(track, param) || learned(track, param),
            Key::Send(track, bus) => self.unbound(Target::Send(track, bus)),
            Key::Master => self.master_unbound(),
            _ => false,
        }
    }

    pub(super) fn blocks_action(&self, action: ProfileAction) -> bool {
        match action {
            ProfileAction::ArmStrip(t) => return self.unbound(Target::Arm(t)),
            ProfileAction::SelectStrip(t) => return self.unbound(Target::Select(t)),
            _ => {}
        }
        TRANSPORT
            .iter()
            .any(|&(target, role, _)| action == role && self.unbound(target))
    }

    pub(super) fn master_unbound(&self) -> bool {
        self.unbound(Target::Master)
    }

    pub(super) fn pin(&self, runtime: &Runtime, address: Address) -> Option<Target> {
        if self.changes.is_empty() {
            return None;
        }
        let active = runtime.active.as_ref()?;
        let message = address.key();
        self.changes
            .iter()
            .find_map(|(target, change)| match change {
                Change::Pin {
                    profile, control, ..
                } if *profile == active.id && *control == message => Some(*target),
                _ => None,
            })
    }

    pub(super) fn apply_pin(
        &self,
        target: Target,
        input: ProfileInput,
        profile: &mut Runtime,
        (session, edits): (&ProjectSession, &mut Edits),
        enabled: bool,
        launches: Option<session_launch::Routing<'_>>,
    ) -> Option<ProfileAction> {
        if let Some(&(_, action, _)) = TRANSPORT.iter().find(|row| row.0 == target) {
            return (self.allow_transport && input.pressed).then_some(action);
        }
        match target {
            Target::Arm(track) => {
                let node = &mapping::tracks(session)[session.track_index(track)?];
                return (self.allow_arm
                    && input.pressed
                    && matches!(node["type"].as_u64().unwrap_or(0), 0 | 1))
                .then_some(ProfileAction::ArmStrip(track));
            }
            Target::Select(track) => {
                return input.pressed.then_some(ProfileAction::SelectStrip(track));
            }
            _ => {}
        }
        if let Some(target) = launch(target) {
            let routing = launches?;
            if input.pressed && (routing.editing || routing.recording.contains(&target)) {
                edits
                    .launches
                    .push(session_launch::Edge::pinned(routing.stamp, target));
            }
            return None;
        }
        if !enabled
            || matches!(input.address, Address::Plain(Control {kind: Kind::Note, ..}) if !input.pressed)
        {
            return None;
        }
        if let Some(control) = rack_control(target) {
            let current = self.rack_position(target)?;
            match control {
                RackControl::Gain(rack, chain) => {
                    let level = edits
                        .rack_gains
                        .entry((rack, chain))
                        .or_insert((current, current));
                    let key = Key::RackGain(rack, chain);
                    level.1 = profile.knob_position(input, key, level.1)?;
                }
                RackControl::Switch(switch) if input.pressed => {
                    let on = current > 0.5;
                    let (_, value) = edits.rack_mix.entry(switch).or_insert((on, on));
                    *value = !*value;
                }
                RackControl::Switch(_) => {}
            }
            return None;
        }
        let value = match target {
            Target::CueLevel => input.position(
                edits
                    .cue_level
                    .map_or_else(|| mapping::cue_level(session), |v| v.1),
            ),
            Target::Mute(_) | Target::Solo(_) | Target::Cue(_) => 0.0,
            _ => {
                let (key, current) = position(target, session)?;
                let pending = match key {
                    Key::Send(track, bus) => {
                        let level = edits
                            .sends
                            .entry((track, bus))
                            .or_insert((current, current));
                        level.1 = profile.knob_position(input, key, level.1)?;
                        return None;
                    }
                    Key::Track(track, param) => edits.tracks.get(&(track, param)).copied(),
                    Key::Master => edits.master,
                    _ => return None,
                };
                profile.knob_position(input, key, pending.map_or(current, |p| p.1))?
            }
        };
        mapping::apply_pin(mixer_target(target)?, value, input.pressed, session, edits);
        None
    }

    pub(super) fn feedback(
        &self,
        runtime: &Runtime,
        address: Address,
        session: &ProjectSession,
    ) -> Option<Option<f64>> {
        let target = self.pin(runtime, address)?;
        Some(if target == Target::CueLevel {
            Some(mapping::cue_level(session))
        } else if rack_control(target).is_some() {
            self.rack_position(target)
        } else {
            position(target, session).map(|(_, v)| v)
        })
    }

    fn rack_position(&self, target: Target) -> Option<f64> {
        let (_, value) = self.racks.iter().find(|(pinned, _)| *pinned == target)?;
        Some(*value)
    }

    pub(super) fn claims(&self, control: Control) -> bool {
        control
            .launch_source()
            .is_some_and(|source| self.routes.contains_key(&source))
    }

    pub(in crate::midi_monitor) fn assigned(
        &self,
        source: LaunchSource,
    ) -> &[(LearnTarget, MappingRange)] {
        self.routes.get(&source).map_or(&[], Vec::as_slice)
    }

    /// The transport button that this movement presses. A song file cannot press one before
    /// the user has learned it here or allowed the song's transport buttons.
    pub(in crate::midi_monitor) fn transport(
        &self,
        source: LaunchSource,
        edges: (bool, bool),
    ) -> Option<ProfileAction> {
        self.assigned(source)
            .iter()
            .find_map(|(target, range)| match *target {
                LearnTarget::Transport(button)
                    if range.presses(edges)
                        && (self.allow_transport
                            || self.own_transport.contains(&(source, button))) =>
                {
                    Some(button.action())
                }
                _ => None,
            })
    }

    /// Save a control moved by the user into the song.
    pub(in crate::midi_monitor) fn learn(
        &mut self,
        session: &ProjectSession,
        source: LaunchSource,
        target: LearnTarget,
        surface: Option<&hosted::Surfaces<'_>>,
    ) -> Result<Command, &'static str> {
        let button = match target {
            LearnTarget::Transport(button) => Some(button),
            _ => None,
        };
        let command = bind(session, source, target, surface)?;
        self.own_transport
            .extend(button.map(|button| (source, button)));
        Ok(command)
    }

    /// Everything that a mapping of the song moves.
    pub(super) fn targets(&self) -> impl Iterator<Item = &LearnTarget> {
        self.routes.values().flatten().map(|(target, _)| target)
    }

    fn has_transport(&self) -> bool {
        self.changes.iter().any(|(t, c)| {
            matches!(c, Change::Pin { .. }) && TRANSPORT.iter().any(|entry| entry.0 == *t)
        }) || self
            .routes
            .values()
            .flatten()
            .any(|(target, _)| matches!(target, LearnTarget::Transport(_)))
    }
}

fn mixer_target(target: Target) -> Option<LearnTarget> {
    Some(match target {
        Target::Master => LearnTarget::Master,
        Target::CueLevel => LearnTarget::CueLevel,
        Target::Play => LearnTarget::Transport(Transport::Play),
        Target::Stop => LearnTarget::Transport(Transport::Stop),
        Target::Record => LearnTarget::Transport(Transport::Record),
        t => {
            let (track, param) = mixer(t)?;
            LearnTarget::Fixed(track, param)
        }
    })
}

fn resolve(
    row: &SongMidiMapping,
    session: &ProjectSession,
    racks: &mut device::SongRacks,
) -> Option<LearnTarget> {
    match row.target {
        SongMidiTarget::Mixer(t) => mixer_target(t),
        SongMidiTarget::Device {
            device,
            parameter,
            custom,
        } => Some(LearnTarget::Device(device::Target::from_song(
            session,
            device,
            parameter,
            custom,
            row.parameter_id.as_deref(),
        )?)),
        SongMidiTarget::Child { device, target } => Some(LearnTarget::Device(
            device::Target::from_song_child(session, device, target, racks)?,
        )),
        SongMidiTarget::ChildProgram {
            device,
            target,
            program: MidiProgram::Custom(saved),
        } => Some(LearnTarget::Device(device::Target::from_song_custom(
            session, device, target, saved,
        )?)),
        SongMidiTarget::ChildProgram {
            device,
            target,
            program: MidiProgram::Plugin(plugin),
        } => {
            let (ChildMidiTarget::Effect { parameter, .. }
            | ChildMidiTarget::Instrument { parameter, .. }) = target
            else {
                return None;
            };
            let target = Some(target);
            let target =
                device::Target::from_song_plugin(session, device, target, parameter, plugin)?;
            Some(LearnTarget::Hosted(target, row.name.clone()))
        }
        SongMidiTarget::Plugin {
            device,
            parameter,
            plugin,
        } => {
            let target =
                device::Target::from_song_plugin(session, device, None, parameter, plugin)?;
            Some(LearnTarget::Hosted(target, row.name.clone()))
        }
    }
}

/// Where a rack control sits, counted from one as on the rack.
fn place(target: ChildMidiTarget) -> String {
    let chain = |outer: Option<usize>, chain: usize| match outer {
        Some(outer) => format!("Chain {} · Pad {}", outer + 1, chain + 1),
        None => format!("Chain {}", chain + 1),
    };
    match target {
        ChildMidiTarget::RackVolume | ChildMidiTarget::Macro { .. } => "Rack".into(),
        ChildMidiTarget::ChainGain { chain: index } => format!("Rack · {}", chain(None, index)),
        ChildMidiTarget::Effect {
            outer,
            chain: index,
            slot,
            ..
        } => format!("Rack · {} · Effect {}", chain(outer, index), slot + 1),
        ChildMidiTarget::Instrument {
            outer,
            chain: index,
            ..
        } => format!("Rack · {} · Instrument", chain(outer, index)),
        ChildMidiTarget::VoiceEffect { voice, slot, .. } => {
            format!("Rhythm · Voice {} · Effect {}", voice + 1, slot + 1)
        }
    }
}

pub(super) fn bind(
    session: &ProjectSession,
    source: LaunchSource,
    target: LearnTarget,
    surface: Option<&hosted::Surfaces<'_>>,
) -> Result<Command, &'static str> {
    let (target, name) = song_target(session, target, surface)?;
    Ok(Command::SetSongMidiMapping {
        target,
        mapping: Some(LaunchMapping::new(source)),
        name,
    })
}

fn song_target(
    session: &ProjectSession,
    target: LearnTarget,
    surfaces: Option<&hosted::Surfaces<'_>>,
) -> Result<(SongMidiTarget, String), &'static str> {
    Ok(match target {
        LearnTarget::Fixed(track, param) if session.track_index(track).is_some() => (
            SongMidiTarget::Mixer(track_target(track, param).ok_or("Select a mixer control.")?),
            param.label().to_owned(),
        ),
        LearnTarget::Master => (
            SongMidiTarget::Mixer(Target::Master),
            "Master volume".to_owned(),
        ),
        LearnTarget::CueLevel => (
            SongMidiTarget::Mixer(Target::CueLevel),
            "Cue level".to_owned(),
        ),
        LearnTarget::Transport(button) => (
            SongMidiTarget::Mixer(match button {
                Transport::Play => Target::Play,
                Transport::Stop => Target::Stop,
                Transport::Record => Target::Record,
            }),
            button.label().to_owned(),
        ),
        LearnTarget::Device(d) => d
            .song_target(session)
            .ok_or("Select an available built-in or Custom device parameter. Use a rack macro for a MIDI effect in an Instrument Rack.")?,
        LearnTarget::Hosted(target, name) => {
            let saved = surfaces.and_then(|surfaces| {
                let (address, parameter) = target.hosted_parameter(session, surfaces, &name)?;
                let surface = surfaces.iter().find(|s| s.device == address.device)?;
                let mut listed = surface.info.parameters.iter();
                let position = listed.position(|p| p.id == address.parameter)?;
                let target = target.song_plugin(session, position)?;
                Some((target, parameter.name.clone()))
            });
            saved.ok_or("The plug-in parameter is no longer available for MIDI Learn.")?
        }
        _ => return Err("Select a fixed track, Cue level, transport button or device parameter."),
    })
}

impl Controller {
    pub(super) fn song_ui(
        &mut self,
        ui: &mut Ui,
        session: &ProjectSession,
        selected: Option<TrackId>,
    ) {
        let learn = ui.add_enabled(
            (self.input_connected() && !self.listening_paused)
                || self.gamepads.connected()
                || self.song.phone_connected,
            egui::Checkbox::new(&mut self.song.learn, "Save MIDI Learn in song"),
        );
        if learn
            .on_hover_text("Save fixed mixer, Cue, transport, rack and device controls with the song. A plug-in follows the control while its editor is open. Use a MIDI CC or note or a gamepad control, or grant a phone Control access in Remote.")
            .changed()
        {
            self.pending = None;
            self.follow_selection = false;
        }
        if !self.song.learned.is_empty() && !self.preferences.bindings.is_empty() {
            ui.label(crate::settings::loc(
                "Song mappings take priority over local mappings to the same fixed control.",
            ));
        }
        for (
            i,
            SongMidiMapping {
                target,
                mapping: binding,
                name,
                ..
            },
        ) in self.song.learned.iter().enumerate()
        {
            ui.push_id(("song-midi", i), |ui| {
                ui.horizontal_wrapped(|ui| {
                    let title = match target {
                        SongMidiTarget::Mixer(t) => label(*t, session),
                        SongMidiTarget::Device {
                            device, parameter, ..
                        } => session
                            .song_midi_device(*device)
                            .map(|(t, stage, _)| {
                                format!(
                                    "{} · {stage:?} · {} · {name}",
                                    track_name(session, t).unwrap_or_default(),
                                    parameter.saturating_add(1)
                                )
                            })
                            .unwrap_or_else(|| name.clone()),
                        SongMidiTarget::Child { device, target }
                        | SongMidiTarget::ChildProgram { device, target, .. } => {
                            let track = session
                                .song_midi_place(*device)
                                .and_then(|(track, _)| track_name(session, track));
                            let place = place(*target);
                            format!("{} · {place} · {name}", track.unwrap_or_default())
                        }
                        SongMidiTarget::Plugin { device, .. } => {
                            let place = session.song_midi_place(*device);
                            let (track, stage) = place.unzip();
                            let track = track.and_then(|track| track_name(session, track));
                            let place = match stage {
                                Some(DeviceKind::Instrument) => "Plug-in instrument",
                                _ => "Plug-in effect",
                            };
                            format!("{} · {place} · {name}", track.unwrap_or_default())
                        }
                    };
                    let mut m = *binding;
                    let mut source = gamepad::source_label(m.source);
                    if let LaunchSource::Phone {
                        scope: Some(track), ..
                    } = m.source
                        && let Some(index) = session.track_index(track)
                    {
                        source.push_str(&format!(" · Track {}", index + 1));
                    }
                    ui.label(format!("Song · {source} → {title}"));
                    ui.add(
                        egui::DragValue::new(&mut m.min)
                            .range(0.0..=1.0)
                            .speed(0.01)
                            .prefix("Min "),
                    );
                    ui.add(
                        egui::DragValue::new(&mut m.max)
                            .range(0.0..=1.0)
                            .speed(0.01)
                            .prefix("Max "),
                    );
                    ui.checkbox(&mut m.invert, crate::settings::loc("Invert"));
                    let remove = ui
                        .add(quiet_button(crate::settings::loc("Remove from song")))
                        .on_hover_text(format!("Remove song mapping to {title}"))
                        .clicked();
                    if m != *binding || remove {
                        self.song_mapping_edit = Some((
                            session.stamp(),
                            Command::SetSongMidiMapping {
                                target: *target,
                                mapping: (!remove).then_some(m),
                                name: name.clone(),
                            },
                        ));
                    }
                })
            });
        }
        let mut edit = None;
        ui.collapsing(crate::settings::loc("Song controller assignments"), |ui| {
            let mut targets = Vec::new();
            if let Some(track) = selected.filter(|t| session.track_index(*t).is_some()) {
                targets.extend([
                    Target::Gain(track),
                    Target::Pan(track),
                    Target::Mute(track),
                    Target::Solo(track),
                    Target::Cue(track),
                    Target::Select(track),
                ]);
                let node = &mapping::tracks(session)[session.track_index(track).unwrap()];
                if matches!(node["type"].as_u64().unwrap_or(0), 0 | 1) {
                    targets.push(Target::Arm(track));
                }
                targets.extend(
                    (0..4)
                        .filter(|&bus| surface::send_level(session, track, bus).is_some())
                        .map(|bus| Target::Send(track, bus)),
                );
            }
            targets.extend([Target::Master, Target::CueLevel]);
            targets.extend(TRANSPORT.map(|t| t.0));
            let mut target = self
                .song
                .picker
                .filter(|t| targets.contains(t))
                .unwrap_or(targets[0]);
            egui::ComboBox::from_id_salt("song-controller-target")
                .selected_text(label(target, session))
                .show_ui(ui, |ui| {
                    for t in targets {
                        ui.selectable_value(&mut target, t, label(t, session));
                    }
                });
            self.song.picker = Some(target);
            if track_free(target) {
                ui.label(crate::settings::loc("Master, cue level and transport changes also set this computer’s defaults for songs without their own assignments."));
            }
            ui.horizontal_wrapped(|ui| {
                if ui
                    .add_enabled(!self.song.unbound(target), quiet_button(crate::settings::loc("Unbind")))
                    .clicked()
                {
                    edit = Some((target, Change::Unbind));
                }
                let active = self.profile.active.as_ref().filter(|p| {
                    p.protocol.is_none() && self.input_connected() && !self.listening_paused
                });
                ui.add_enabled_ui(active.is_some(), |ui| {
                    ui.menu_button(crate::settings::loc("Pin to control"), |ui| {
                        if let Some(profile) = active {
                            ui.label(&profile.name);
                            egui::ScrollArea::vertical()
                                .max_height(225.0)
                                .show(ui, |ui| {
                                    for control in profile.pinnable_controls() {
                                        if ui.button(control.label()).clicked() {
                                            edit = Some((
                                                target,
                                                Change::Pin {
                                                    profile: profile.id.clone(),
                                                    control: control.key(),
                                                    label: control.label(),
                                                },
                                            ));
                                            ui.close();
                                        }
                                    }
                                });
                        }
                    });
                })
                .response
                .on_hover_text(crate::settings::loc("Connect a generic controller profile to pin one of its controls."));
            });
            if self.song.has_transport() {
                ui.checkbox(
                    &mut self.song.allow_transport,
                    crate::settings::loc("Allow this song’s transport buttons this session"),
                );
            }
            if self
                .song
                .changes
                .iter()
                .any(|(t, c)| matches!((t, c), (Target::Arm(_), Change::Pin { .. })))
            {
                ui.checkbox(
                    &mut self.song.allow_arm,
                    crate::settings::loc("Allow pinned arm buttons this session"),
                );
            }
            for (i, (t, change)) in self.song.changes.iter().enumerate() {
                let description = match change {
                    Change::Unbind => "Unbound".to_owned(),
                    Change::Pin {
                        profile,
                        control,
                        label,
                    } => format!("Pinned · {profile} · {label} ({control})"),
                    Change::Reset => continue,
                };
                ui.push_id(i, |ui| {
                    ui.horizontal_wrapped(|ui| {
                        ui.label(format!("{} · {description}", label(*t, session)));
                        if ui.add(quiet_button(crate::settings::loc("Back to default"))).clicked() {
                            edit = Some((*t, Change::Reset));
                        }
                    })
                });
            }
        });
        if let Some((target, change)) = edit {
            self.song_mapping_edit = Some((
                session.stamp(),
                Command::SetControllerOverride { target, change },
            ));
        }
    }
}
