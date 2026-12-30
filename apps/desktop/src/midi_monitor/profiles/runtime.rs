// SPDX-License-Identifier: AGPL-3.0-only
// Mixer and pickup behavior adapted from Nota DAW. Copyright (c) 2026 Nota DAW Team and contributors.

use crate::settings::loc;
use std::collections::BTreeMap;
use std::sync::Arc;

use ndms_io::MidiIdentity;
use ndms_session::{AutomationTarget, DeviceId, ProjectSession, TrackId};

use crate::devices_editor::RackChild;
use crate::midi_monitor::hosted;

use super::high_resolution::{Address, Decoder, Value};
use super::{
    Catalog, Declaration, Encoder, LAUNCHKEY_ID, MIXER_ID, Mode, Profile, ProfileAction, Role,
};
use crate::midi_monitor::mapping::{Control, Edits, Parameter, Port, Signal, current, tracks};
use crate::midi_monitor::surface::Protocol;

#[derive(Clone, Copy, Debug, PartialEq)]
pub(in crate::midi_monitor) enum Target {
    Track(TrackId, Parameter),
    Send(TrackId, u8),
    /// The volume of a rack, or the gain of one of its chains.
    RackGain(DeviceId, Option<usize>),
    Master,
    Device {
        id: DeviceId,
        index: usize,
    },
    Macro {
        rack: DeviceId,
        index: usize,
    },
    Child {
        child: RackChild,
        index: usize,
    },
    Hosted(hosted::Address),
}

impl Target {
    pub fn automation(self) -> Option<AutomationTarget> {
        match self {
            Self::Master => Some(AutomationTarget::MasterVolume),
            Self::Track(track, Parameter::Gain) => Some(AutomationTarget::Volume { track }),
            Self::Device { id, index } => Some(AutomationTarget::Device {
                device: id,
                param: index,
            }),
            _ => None,
        }
    }
}

#[derive(Default)]
pub(in crate::midi_monitor) struct Pickup {
    target: Option<Target>,
    previous: Option<f64>,
    written: Option<f64>,
}

impl Pickup {
    pub fn accepts(&mut self, target: Target, value: f64, current: f64) -> bool {
        if self.target != Some(target) {
            *self = Self {
                target: Some(target),
                ..Self::default()
            };
        }
        let caught = self
            .written
            .is_some_and(|written| (written - current).abs() <= 1e-3);
        let crossed = self
            .previous
            .is_some_and(|previous| (previous - current) * (value - current) <= 0.0);
        self.previous = Some(value);
        let accept = caught || crossed || (value - current).abs() <= 2.0 / 127.0;
        self.written = accept.then_some(value);
        accept
    }

    /// The target and the hardware position while the control has not picked up.
    pub fn waiting(&self) -> Option<(Target, f64)> {
        self.target
            .zip(self.previous.filter(|_| self.written.is_none()))
    }
}

#[derive(Clone, Copy)]
pub(in crate::midi_monitor) struct ProfileInput {
    pub address: Address,
    declaration: Declaration,
    value: f64,
    steps: Option<i16>,
    pub pressed: bool,
}

impl ProfileInput {
    pub fn position(self, current: f64) -> f64 {
        self.steps.map_or(self.value, |steps| {
            (current + f64::from(steps) / 128.0).clamp(0.0, 1.0)
        })
    }

    pub fn action(self) -> Option<ProfileAction> {
        match self.declaration.role {
            Role::Pair(pair) => {
                let steps = self.steps?.clamp(-8, 8) as i8;
                let action = pair.action(steps)?;
                Some(if steps.abs() == 1 {
                    action
                } else {
                    ProfileAction::Steps(pair, steps)
                })
            }
            Role::Action(ProfileAction::Jog(_)) => self.steps.map(ProfileAction::Jog),
            Role::Action(action) if self.pressed => Some(action),
            _ => None,
        }
    }
}

#[derive(Default)]
pub(in crate::midi_monitor) struct Runtime {
    pub choice: Option<String>,
    pub active: Option<Arc<Profile>>,
    /// What the device behind the port answered.
    pub identity: Option<MidiIdentity>,
    pub pickup_choice: Option<bool>,
    bank: usize,
    mode: Mode,
    pub surface_page: usize,
    pickup: BTreeMap<Address, Pickup>,
    decoder: Decoder,
}

impl Mode {
    pub(in crate::midi_monitor) fn label(self) -> &'static str {
        match self {
            Mode::Device => "Device",
            Mode::Volume => "Volume",
            Mode::Pan => "Pan",
            Mode::Send(bus) => ["Send A", "Send B", "Send C", "Send D"][usize::from(bus)],
        }
    }
}

/// What a control of the active profile does before the song changes it.
pub struct Assignment {
    pub address: Address,
    pub target: Option<Target>,
    pub knob: Option<usize>,
    pub action: Option<ProfileAction>,
    pub pinnable: bool,
}

impl Runtime {
    #[cfg(test)]
    pub fn rematch(&mut self, catalog: &Catalog, name: &str, local: bool) -> bool {
        self.rematch_input(catalog, name, local, None)
    }

    pub fn rematch_input(
        &mut self,
        catalog: &Catalog,
        name: &str,
        local: bool,
        verified_port: Option<&Port>,
    ) -> bool {
        let matched = match self.choice.as_deref() {
            None => catalog
                .identified(name, self.identity.as_ref())
                .or_else(|| catalog.learned(verified_port?)),
            Some(id) => catalog.explicit(id),
        }
        .filter(|profile| {
            (local || profile.protocol.is_none()) && profile.available_on(verified_port)
        });
        match (&self.active, matched) {
            (None, None) => return false,
            (Some(active), Some(matched)) if Arc::ptr_eq(active, matched) => return false,
            _ => {}
        }
        self.active = matched.cloned();
        self.reset();
        true
    }

    pub fn is_minilab(&self) -> bool {
        self.active
            .as_ref()
            .is_some_and(|profile| profile.id == super::MINILAB_MAIN)
    }

    pub fn device_knob(&self, input: ProfileInput) -> Option<usize> {
        if self.mode != Mode::Device {
            return None;
        }
        match input.declaration.role {
            Role::Knob(index) => Some(index),
            _ => None,
        }
    }

    pub fn knob_position(
        &mut self,
        input: ProfileInput,
        target: Target,
        current: f64,
    ) -> Option<f64> {
        (input.steps.is_some() || self.accepts_value(input.address, input.value, target, current))
            .then(|| input.position(current))
    }

    fn accepts_value(
        &mut self,
        address: Address,
        value: f64,
        target: Target,
        current: f64,
    ) -> bool {
        !self.pickup_enabled()
            || self
                .active
                .as_ref()
                .is_some_and(|profile| profile.hardware.motorised.contains(&address))
            || self.pickup.entry(address).or_default().accepts(
                target,
                value,
                current.clamp(0.0, 1.0),
            )
    }

    pub fn clear_decoder(&mut self) {
        self.decoder = Decoder::default();
    }

    pub fn discard_extended_packet(&mut self, control: Control) {
        self.pickup
            .retain(|address, _| *address != Address::Plain(control) && !address.carries(control));
        if let Some(profile) = &self.active {
            self.decoder
                .discard(control, profile.extended.keys().copied());
        }
    }

    pub fn pickup_readback(&mut self, input: ProfileInput, normalized: f64) {
        if let Some(pickup) = self.pickup.get_mut(&input.address) {
            pickup.written = Some(normalized);
        }
    }

    pub fn launchkey_mode(&self, source: &str, destination: &str) -> bool {
        let source = source.to_ascii_lowercase();
        let destination = destination.to_ascii_lowercase();
        let daw_port = |name: &str| {
            name.strip_suffix(" in")
                .or_else(|| name.strip_suffix(" out"))
                .unwrap_or(name)
                .ends_with(" daw")
        };
        self.active.as_ref().is_some_and(|profile| {
            !profile.user
                && profile.id == LAUNCHKEY_ID
                && profile.matches(&source)
                && profile.matches(&destination)
                && daw_port(&source)
                && daw_port(&destination)
                && (source == destination
                    || source.strip_suffix(" out") == destination.strip_suffix(" in")
                        && source.ends_with(" out"))
        })
    }

    pub fn follow_track(&mut self, index: usize) {
        let bank = self.bank.clamp(index.saturating_sub(7), index);
        if bank != self.bank {
            self.bank = bank;
            self.reset_pickup();
        }
    }

    pub fn reset(&mut self) {
        self.bank = 0;
        self.surface_page = 0;
        self.mode = if self.has_learned_profile() {
            Mode::Volume
        } else {
            Mode::Device
        };
        self.pickup.clear();
        self.clear_decoder();
    }

    pub fn reset_pickup(&mut self) {
        self.pickup.clear();
    }

    pub fn waiting(&self) -> impl Iterator<Item = (Target, f64)> + '_ {
        self.pickup
            .values()
            .filter(|_| self.pickup_enabled())
            .filter_map(Pickup::waiting)
    }

    pub fn pickup_enabled(&self) -> bool {
        self.active
            .as_ref()
            .is_some_and(|profile| self.pickup_choice.unwrap_or(profile.pickup))
    }

    pub fn auto_mixer(&self, legacy: bool) -> bool {
        self.active.is_none()
            && match self.choice.as_deref() {
                None => legacy,
                Some(MIXER_ID) => true,
                Some(_) => false,
            }
    }

    pub fn bank_origin(&self, session: &ProjectSession) -> usize {
        self.bank.min(tracks(session).len().saturating_sub(1))
    }

    pub fn claims_port(&self) -> bool {
        self.active
            .as_ref()
            .is_some_and(|profile| profile.protocol.is_some() || profile.claims_port)
    }

    pub fn protocol(&self) -> Option<Protocol> {
        self.active.as_ref()?.protocol
    }

    pub fn knob_mode(&self) -> Mode {
        self.mode
    }

    pub fn step_surface_bank(&mut self, session: &ProjectSession, step: isize) -> bool {
        let old = self.bank_origin(session);
        let limit = tracks(session)
            .len()
            .saturating_sub(if step.unsigned_abs() >= 8 { 8 } else { 1 });
        let next = old.saturating_add_signed(step).min(limit);
        self.bank = if step > 0 { old.max(next) } else { next };
        old != self.bank
    }

    pub fn mode_label(&self, auto_mixer: bool) -> &'static str {
        if self.mode == Mode::Device && auto_mixer {
            Mode::Volume.label()
        } else {
            self.mode.label()
        }
    }

    fn has_learned_profile(&self) -> bool {
        self.active
            .as_ref()
            .is_some_and(|profile| profile.learned_port.is_some())
    }

    pub fn has_knobs(&self) -> bool {
        self.has_role(|role| matches!(role, Role::Knob(_)))
    }

    pub fn has_faders(&self) -> bool {
        self.has_role(|role| matches!(role, Role::Fader(_)))
    }

    fn has_role(&self, is: impl Fn(Role) -> bool) -> bool {
        self.active.as_ref().is_some_and(|profile| {
            let mut controls = profile.controls.values().chain(profile.extended.values());
            profile.protocol.is_some() || controls.any(|decl| is(decl.role))
        })
    }

    pub fn show_knob_mode(&mut self, ui: &mut eframe::egui::Ui) {
        if !self.has_knobs() {
            return;
        }
        eframe::egui::ComboBox::from_id_salt("controller-profile-knob-mode")
            .selected_text(self.mode_label(false))
            .show_ui(ui, |ui| {
                for mode in [
                    Mode::Device,
                    Mode::Volume,
                    Mode::Pan,
                    Mode::Send(0),
                    Mode::Send(1),
                    Mode::Send(2),
                    Mode::Send(3),
                ] {
                    if ui
                        .selectable_label(mode == self.mode, mode.label())
                        .clicked()
                    {
                        self.set_mode(mode);
                    }
                }
            })
            .response
            .on_hover_text(loc(
                "Map knobs to device parameters, volume, pan or a send with a return track.",
            ));
    }

    pub fn set_mode(&mut self, mode: Mode) {
        if self.mode != mode {
            self.mode = mode;
            self.reset_pickup();
        }
    }

    pub fn decode(
        &mut self,
        signal: Signal,
        was_pressed: bool,
        claimed: impl Fn(Control) -> bool,
    ) -> Option<ProfileInput> {
        let profile = self.active.as_ref()?;
        let (address, decl, value, steps, pressed) = if let Some(&decl) =
            profile.controls.get(&signal.control)
        {
            let steps = decl.encoder.steps(signal.feedback_value());
            (
                signal.control.into(),
                decl,
                signal.value,
                steps,
                steps.is_some() || (signal.pressed() && !was_pressed),
            )
        } else {
            let addresses = profile.extended.keys().copied();
            if addresses
                .clone()
                .find(|address| address.carries(signal.control))
                .is_some_and(|address| address.has_claimed_component(claimed))
            {
                self.discard_extended_packet(signal.control);
                return None;
            }
            let (address, movement) = self.decoder.decode(
                    signal,
                    |address| profile.extended.contains_key(&address),
                    |channel| profile.extended.keys().any(|address| {
                        matches!(address, Address::Nrpn { channel: selected, .. } if channel == *selected)
                    }),
                )?;
            let decl = profile.extended[&address];
            let (value, steps, pressed) = match movement {
                Value::Absolute(value) => {
                    (value, None, self.decoder.rising_edge(address, value >= 0.5))
                }
                Value::Relative(steps) => (0.0, Some(steps), true),
            };
            (address, decl, value, steps, pressed)
        };
        let steps = if matches!(decl.role, Role::Pair(_)) {
            Some(steps.unwrap_or_else(|| self.decoder.movement(address, value)))
        } else {
            steps
        };
        if steps == Some(0) {
            return None;
        }
        Some(ProfileInput {
            address,
            declaration: decl,
            value,
            steps,
            pressed,
        })
    }

    fn role_target(&self, session: &ProjectSession, bank: usize, role: Role) -> Option<Target> {
        Some(match role {
            Role::MasterFader => Target::Master,
            Role::Fader(index) => {
                let track = session.track_id(bank + index)?;
                Target::Track(track, Parameter::Gain)
            }
            Role::Knob(index) => {
                let track = session.track_id(bank + index)?;
                match self.mode {
                    Mode::Volume => Target::Track(track, Parameter::Gain),
                    Mode::Pan => Target::Track(track, Parameter::Pan),
                    Mode::Send(bus) => Target::Send(track, bus),
                    Mode::Device => return None,
                }
            }
            _ => return None,
        })
    }

    pub fn controller_assignments<'a>(
        &'a self,
        session: &'a ProjectSession,
        claimed: impl Fn(Control) -> bool + 'a,
    ) -> impl Iterator<Item = Assignment> + 'a {
        let bank = self.bank_origin(session);
        self.active
            .iter()
            .flat_map(|p| p.assignments())
            .filter(move |(address, _)| !match address {
                Address::Plain(control) => claimed(*control),
                address => address.has_claimed_component(&claimed),
            })
            .map(move |(address, declaration)| Assignment {
                address,
                target: self.role_target(session, bank, declaration.role),
                knob: match declaration.role {
                    Role::Knob(index) => Some(index),
                    _ => None,
                },
                action: match declaration.role {
                    Role::Action(action) => Some(action),
                    _ => None,
                },
                pinnable: declaration.pinnable(address),
            })
    }

    pub fn apply(
        &mut self,
        input: ProfileInput,
        session: &ProjectSession,
        edits: &mut Edits,
        blocked: impl Fn(Target) -> bool,
    ) -> Option<Target> {
        let ProfileInput {
            address,
            declaration,
            value,
            steps,
            pressed,
        } = input;
        let bank = self.bank_origin(session);
        self.bank = bank;
        let target = match declaration.role {
            Role::Bank(_) | Role::Pair(super::functions::Pair::Banks)
                if pressed || steps.is_some() =>
            {
                let step = match declaration.role {
                    Role::Bank(step) => step,
                    _ => isize::from(steps?.clamp(-8, 8)) * 8,
                };
                let limit = tracks(session).len().saturating_sub(8);
                let next = bank.saturating_add_signed(step).min(limit);
                let next = if step > 0 { bank.max(next) } else { next };
                if bank != next {
                    self.bank = next;
                    self.reset_pickup();
                }
                return None;
            }
            Role::CycleSends if pressed => {
                let bus = match self.mode {
                    Mode::Send(bus) => bus + 1,
                    _ => 0,
                };
                let exists = bus < 4
                    && tracks(session)
                        .iter()
                        .filter(|node| node["type"] == 2)
                        .nth(usize::from(bus))
                        .is_some();
                self.set_mode(if exists {
                    Mode::Send(bus)
                } else {
                    Mode::Device
                });
                return None;
            }
            Role::Mode(Mode::Device) if self.has_learned_profile() => return None,
            Role::Mode(mode) if pressed => {
                self.set_mode(mode);
                return None;
            }
            role => self.role_target(session, bank, role)?,
        };
        if blocked(target) {
            return None;
        }
        let position = match target {
            Target::Track(track, parameter) => {
                let current = current(session, track, parameter)?;
                let held = match parameter {
                    Parameter::Gain => edits
                        .latched_value(AutomationTarget::Volume { track })
                        .map(|value| value / 1.5),
                    Parameter::Pan => edits
                        .latched_value(AutomationTarget::Pan { track })
                        .map(|value| (value + 1.0) / 2.0),
                    _ => None,
                };
                edits
                    .tracks
                    .entry((track, parameter))
                    .or_insert((current, held.unwrap_or(current)))
            }
            Target::Send(track, bus) => {
                let current = crate::midi_monitor::surface::send_level(session, track, bus)?;
                let position = edits
                    .sends
                    .entry((track, bus))
                    .or_insert((current, current));
                position.1 = self.knob_position(input, target, position.1 / 2.0)? * 2.0;
                return Some(target);
            }
            Target::RackGain(..)
            | Target::Device { .. }
            | Target::Macro { .. }
            | Target::Child { .. }
            | Target::Hosted(_) => return None,
            Target::Master => {
                let held = edits
                    .latched_value(AutomationTarget::MasterVolume)
                    .map(|value| value / 1.5);
                edits.master.get_or_insert_with(|| {
                    let current = session.document().manifest()["transport"]["masterVolume"]
                        .as_f64()
                        .unwrap_or(1.0)
                        / 1.5;
                    (current, held.unwrap_or(current))
                })
            }
        };
        if let Some(steps) = steps {
            position.1 = (position.1 + f64::from(steps) / 128.0).clamp(0.0, 1.0);
        } else if self.accepts_value(address, value, target, position.1) {
            position.1 = value;
        }
        Some(target)
    }
}

impl Encoder {
    fn steps(self, value: u8) -> Option<i16> {
        let value = i16::from(value);
        Some(match self {
            Self::Absolute => return None,
            Self::Twos if value < 64 => value,
            Self::Twos => value - 128,
            Self::SignBit if value < 64 => value,
            Self::SignBit => -(value & 0x3f),
            Self::Offset => value - 64,
            Self::OffsetDirection => (value - 64).signum(),
        })
    }
}

#[cfg(test)]
mod tests {
    use eframe::egui::Context;
    use ndms_project::ProjectDocument;
    use serde_json::json;

    use super::*;
    use crate::{Action, Desktop, Workspace, midi_monitor::mapping::Kind};

    #[test]
    fn f1055_reopened_learned_profile_ignores_legacy_device_mode_button() {
        let port = Port {
            id: 401,
            name: "Synthetic knob controller".into(),
        };
        let files =
            super::super::ProfileFiles {
                learned: vec![json!({
                "format": 1,
                "id": "learned.legacy-knob",
                "name": port.name,
                "match": {"portNames": [], "exactPortName": port.name, "portId": port.id},
                "controls": [
                    {"message": "cc", "channel": 1, "number": 11, "role": "knob", "index": 1},
                    {"message": "note", "channel": 1, "number": 44, "role": "mode-device"}
                ]
            }).to_string()],
                ..Default::default()
            };
        let catalog = Catalog::load(&files);
        let session = ProjectSession::new(ProjectDocument::new());
        let mut runtime = Runtime::default();
        assert!(runtime.rematch_input(&catalog, &port.name, true, Some(&port)));
        assert_eq!(runtime.mode_label(false), "Volume");
        let input = runtime
            .decode(
                Signal {
                    control: Control {
                        kind: Kind::Note,
                        channel: 0,
                        number: 44,
                    },
                    value: 1.0,
                },
                false,
                |_| false,
            )
            .unwrap();
        runtime.apply(input, &session, &mut Edits::default(), |_| false);
        assert_eq!(runtime.mode_label(false), "Volume");
    }

    #[test]
    fn f1022_relative_steps_follow_the_latched_value_and_absolute_return_is_written() {
        let document = ProjectDocument::new()
            .with_manifest(json!({
                "formatVersion":39,"transport":{"bpm":120},
                "tracks":[{"type":0,"volume":0.0}]
            }))
            .unwrap();
        let ctx = Context::default();
        let mut app = Desktop::empty(None, vec![]);
        app.workspace = Some(Workspace::new(document, &ctx, false));
        app.dispatch(Action::ToggleTempoRecording, &ctx);
        app.playback.playing = true;

        let encoder = Control {
            kind: Kind::Cc,
            channel: 0,
            number: 1,
        };
        let fader = Control {
            number: 2,
            ..encoder
        };
        let mut runtime = Runtime {
            active: Some(Arc::new(Profile {
                id: "record-test".into(),
                name: "Record test".into(),
                protocol: None,
                source: "synthetic".into(),
                user: false,
                pickup: false,
                identity: None,
                setup: Default::default(),
                claims_port: false,
                patterns: vec![],
                extended: BTreeMap::new(),
                original_controls: None,
                hardware: Default::default(),
                assignment_key: None,
                learned_port: None,
                controls: BTreeMap::from([
                    (
                        encoder,
                        super::super::Declaration {
                            role: Role::Knob(0),
                            encoder: Encoder::Twos,
                            pad: false,
                        },
                    ),
                    (
                        fader,
                        super::super::Declaration {
                            role: Role::Fader(0),
                            encoder: Encoder::Absolute,
                            pad: false,
                        },
                    ),
                ]),
            })),
            mode: Mode::Volume,
            ..Default::default()
        };
        for (beat, control, data) in [(2.0, encoder, 32), (4.0, encoder, 16), (6.0, fader, 0)] {
            app.playback.beat = beat;
            app.publish_parameter_latches(&ctx);
            let session = &app.workspace.as_ref().unwrap().session;
            let mut edits = Edits::default();
            edits.read_latches(&ctx, Some(session));
            let signal =
                Signal::decode(ndms_io::MidiEvent::new(1, &[control.word(data).unwrap()]).unwrap())
                    .unwrap();
            if let Some(input) = runtime.decode(signal, false, |_| false) {
                runtime.apply(input, session, &mut edits, |_| false);
            }
            let commands = edits.commands_for(Some(session));
            assert_eq!(commands.len(), 1, "beat {beat}");
            app.dispatch(Action::ControllerCommands(commands), &ctx);
        }
        app.playback.beat = 8.0;
        app.dispatch(Action::Stop, &ctx);
        let session = &app.workspace.as_ref().unwrap().session;
        let points = session.document().manifest()["tracks"][0]["automation"][0]["points"]
            .as_array()
            .unwrap();
        assert_eq!(
            points
                .iter()
                .map(|point| (
                    point["beat"].as_f64().unwrap(),
                    point["value"].as_f64().unwrap()
                ))
                .collect::<Vec<_>>(),
            [
                (2.0, 0.0),
                (2.0, 0.375),
                (4.0, 0.5625),
                (6.0, 0.0),
                (8.0, 0.0)
            ]
        );
    }
}
