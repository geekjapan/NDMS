// SPDX-License-Identifier: AGPL-3.0-only
// Surface mapping and feedback adapted from Nota DAW. Copyright (c) 2026 Nota DAW Team and contributors.

mod codec;

use std::collections::{BTreeMap, VecDeque};
use std::time::{Duration, Instant};

use ndms_io::{MidiEvent, MidiOutput, midi_host_delta_frames, midi_host_time};
use ndms_session::{AutomationTarget, DeviceId, ProjectSession, Stamp, TrackId};

pub(super) use self::codec::Input;
use self::codec::{Button, Decoder, StripButton};
use super::hosted;
use super::mapping::{Edits, FaderGesture, Parameter, Signal, current, track_name, tracks};
use super::profiles::{Mode, Pickup, ProfileAction, Runtime, Target};
use crate::devices_editor::RackChild;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(super) enum Protocol {
    Mcu,
    Hui,
}

impl Input {
    pub(super) fn master_motion(self) -> bool {
        matches!(
            self,
            Self::Fader(8, _) | Self::Button(Button::Strip(8, StripButton::Touch), true)
        )
    }
}

impl Protocol {
    pub(super) fn id(self) -> &'static str {
        match self {
            Self::Mcu => "mcu",
            Self::Hui => "hui",
        }
    }
}

#[derive(Clone, Copy)]
pub(super) struct Touch {
    id: u64,
    target: Target,
    pub previous: Option<Stamp>,
}

#[derive(Default)]
pub(super) struct Surface {
    decoder: Decoder,
    touches: [Option<Touch>; 9],
    next_touch: u64,
    pickup: [Pickup; 9],
    held: Vec<Button>,
    hosted_pending: BTreeMap<(DeviceId, u32), PendingKnob>,
}

impl Surface {
    pub(super) fn clear_gestures(&mut self) {
        *self = Self {
            next_touch: self.next_touch,
            ..Self::default()
        };
    }

    pub(super) fn cancel_touches(&mut self) {
        self.touches.fill(None);
        self.held
            .retain(|button| !matches!(button, Button::Strip(_, StripButton::Touch)));
        self.reset_pickup();
    }

    pub(super) fn active_touch(&self, target: AutomationTarget) -> bool {
        self.touches
            .iter()
            .flatten()
            .any(|touch| touch.target.automation() == Some(target))
    }

    pub(super) fn holds_movement(&self, target: AutomationTarget, stamp: Stamp) -> bool {
        self.touches
            .iter()
            .flatten()
            .any(|touch| touch.target.automation() == Some(target) && touch.previous == Some(stamp))
    }

    fn motor_held(&self, strip: usize) -> bool {
        self.touches[strip].is_some()
            || self
                .held
                .contains(&Button::Strip(strip, StripButton::Touch))
    }

    pub(super) fn reject_touch(&mut self, strip: usize) {
        self.touches[strip] = None;
    }

    pub(super) fn committed(&mut self, gesture: FaderGesture, stamp: Stamp) {
        if let Some(touch) = &mut self.touches[gesture.strip]
            && touch.id == gesture.touch
        {
            touch.previous = Some(stamp);
        }
    }

    pub(super) fn waiting(&self) -> impl Iterator<Item = (Target, f64)> + '_ {
        self.pickup.iter().filter_map(Pickup::waiting)
    }

    pub(super) fn reset_pickup(&mut self) {
        self.pickup = Default::default();
    }

    pub(super) fn observe_knobs(&mut self, knobs: &[DeviceKnob]) {
        let now = Instant::now();
        self.hosted_pending.retain(|_, pending| {
            knobs.iter().any(|knob| {
                matches!(
                    knob,
                    DeviceKnob::Hosted { address, name, value }
                        if pending.observe(*address, name, *value, now)
                )
            })
        });
    }

    pub(super) fn echoed_fader(
        &self,
        input: Option<Input>,
        feedback: Option<&Feedback>,
        at: u64,
    ) -> bool {
        match input {
            Some(Input::Fader(strip, value)) if self.touches[strip].is_none() => {
                feedback.is_some_and(|feedback| feedback.echo(strip, value, at))
            }
            _ => false,
        }
    }

    pub(super) fn decode(
        &mut self,
        protocol: Protocol,
        packet: MidiEvent,
    ) -> (Option<Input>, Option<Signal>) {
        let input = self.decoder.decode(protocol, packet);
        (input, self.decoder.mapped_signal(protocol, packet, input))
    }

    pub(super) fn discard_coarse(&mut self, control: u8) {
        self.decoder.discard_coarse(control);
    }

    pub(super) fn release_stale(&mut self, input: Option<Input>) {
        self.decoder.discard_faders();
        self.release_overridden_button(input);
    }

    pub(super) fn release_overridden_button(&mut self, input: Option<Input>) {
        if let Some(Input::Button(button, false)) = input {
            self.held.retain(|candidate| *candidate != button);
            if let Button::Strip(strip, StripButton::Touch) = button {
                self.touches[strip] = None;
                self.pickup[strip] = Pickup::default();
            }
        }
    }

    #[allow(clippy::too_many_arguments)]
    pub(super) fn apply(
        &mut self,
        input: Input,
        host_time: u64,
        runtime: &mut Runtime,
        (session, selected, order): (&ProjectSession, Option<TrackId>, &[TrackId]),
        (edit, write): (bool, bool),
        feedback: Option<&mut Feedback>,
        knobs: &[DeviceKnob],
        suppress_mirrored_faders: bool,
        edits: &mut Edits,
        blocked: impl Fn(Target) -> bool,
    ) -> Option<ProfileAction> {
        let learned = |track, param| blocked(Target::Track(track, param));
        let protocol = runtime.protocol()?;
        if suppress_mirrored_faders && matches!(input, Input::Fader(0..=3, _)) {
            return None;
        }
        match input {
            Input::Alive => {
                if let Some(feedback) = feedback {
                    feedback.alive(protocol, Instant::now());
                }
                return None;
            }
            Input::Button(button, down) => {
                let held = self.held.contains(&button);
                if !down {
                    self.held.retain(|candidate| *candidate != button);
                    if let Button::Strip(strip, StripButton::Touch) = button {
                        self.pickup[strip] = Pickup::default();
                        if let Some(target) = self.touches[strip]
                            .take()
                            .and_then(|touch| touch.target.automation())
                        {
                            return Some(ProfileAction::ReleaseFader(target));
                        }
                    }
                    return None;
                }
                if held {
                    return None;
                }
                self.held.push(button);
            }
            _ => {}
        }

        let origin = runtime.bank_origin(session);
        let track = |strip| order.get(origin + strip).copied();
        let fader_target = |strip| {
            if strip == 8 {
                Some(Target::Master)
            } else {
                Some(Target::Track(track(strip)?, Parameter::Gain))
            }
        };
        match input {
            Input::Fader(strip, value) if write => {
                let touched = self.touches[strip];
                if touched.is_none()
                    && (self
                        .held
                        .contains(&Button::Strip(strip, StripButton::Touch))
                        || feedback.is_some_and(|feedback| feedback.echo(strip, value, host_time)))
                {
                    return None;
                }
                let target = touched
                    .map(|touch| touch.target)
                    .or_else(|| fader_target(strip))?;
                let (track, base) = match target {
                    Target::Master => (None, master(session)),
                    Target::Track(track, Parameter::Gain) if !learned(track, Parameter::Gain) => {
                        (Some(track), current(session, track, Parameter::Gain)?)
                    }
                    _ => return None,
                };
                let gesture = touched.map(|touch| FaderGesture {
                    strip,
                    touch: touch.id,
                    previous: touch.previous,
                });
                let position = edits.surface_volume(track, gesture, base);
                let value = f64::from(value) / 16383.0;
                if touched.is_some()
                    || !runtime.pickup_enabled()
                    || self.pickup[strip].accepts(target, value, *position)
                {
                    *position = value;
                }
            }
            Input::Button(Button::Strip(strip, StripButton::Touch), true) if write => {
                let target = fader_target(strip)?;
                if let Target::Track(track, parameter) = target
                    && (learned(track, parameter) || (suppress_mirrored_faders && strip < 4))
                {
                    return None;
                }
                let automation = target.automation()?;
                if self.active_touch(automation) {
                    return None;
                }
                let id = self.next_touch;
                self.next_touch = self.next_touch.wrapping_add(1);
                self.touches[strip] = Some(Touch {
                    id,
                    target,
                    previous: None,
                });
                return Some(ProfileAction::TouchFader(automation, strip));
            }
            Input::Knob(strip, steps) if write && steps != 0 => {
                let amount = f64::from(steps) / 128.0;
                match runtime.knob_mode() {
                    Mode::Send(bus) => {
                        let track = track(strip)?;
                        if blocked(Target::Send(track, bus)) {
                            return None;
                        }
                        let value = send_level(session, track, bus)?;
                        let position = edits.sends.entry((track, bus)).or_insert((value, value));
                        position.1 = (position.1 + amount * 2.0).clamp(0.0, 2.0);
                    }
                    Mode::Device => {
                        knobs
                            .get(strip)?
                            .nudge(steps, edits, &mut self.hosted_pending);
                    }
                    Mode::Volume => {
                        let track = track(strip)?;
                        if !learned(track, Parameter::Gain) {
                            let position = edits.surface_volume(
                                Some(track),
                                None,
                                current(session, track, Parameter::Gain)?,
                            );
                            *position = (*position + amount).clamp(0.0, 1.0);
                        }
                    }
                    mode => {
                        let target = Target::Track(track(strip)?, knob_parameter(mode)?);
                        let position = position(session, edits, target, &learned)?;
                        position.1 = (position.1 + amount).clamp(0.0, 1.0);
                    }
                }
            }
            Input::Button(Button::Strip(strip, StripButton::Center), true)
                if write && runtime.knob_mode() == Mode::Pan =>
            {
                position(
                    session,
                    edits,
                    Target::Track(track(strip)?, Parameter::Pan),
                    &learned,
                )?
                .1 = 0.5;
            }
            Input::Button(Button::Strip(strip, button), true) if edit => {
                let track = track(strip)?;
                match button {
                    StripButton::Arm => {
                        let node = tracks(session).get(session.track_index(track)?)?;
                        if matches!(node["type"].as_u64().unwrap_or(0), 0 | 1) {
                            return Some(ProfileAction::ArmStrip(track));
                        }
                    }
                    StripButton::Solo if !learned(track, Parameter::Solo) => {
                        return Some(ProfileAction::SoloStrip(track));
                    }
                    StripButton::Mute if !learned(track, Parameter::Mute) => {
                        return Some(ProfileAction::MuteStrip(track));
                    }
                    StripButton::Select if Some(track) != selected => {
                        return Some(ProfileAction::SelectStrip(track));
                    }
                    _ => {}
                }
            }
            Input::Button(Button::Bank(step), true) if edit => {
                runtime.step_surface_bank(session, step);
                self.reset_pickup();
            }
            Input::Button(Button::Channel(direction), true) if edit => {
                runtime.step_surface_bank(session, isize::from(direction));
                self.reset_pickup();
                return Some(ProfileAction::SurfaceChannel(direction));
            }
            Input::Button(Button::Transport(action), true)
                if edit || matches!(action, ProfileAction::Stop | ProfileAction::Record) =>
            {
                return Some(action);
            }
            Input::Jog(steps) if edit && steps != 0 => return Some(ProfileAction::Jog(steps)),
            _ => {}
        }
        None
    }
}

fn position<'a>(
    session: &ProjectSession,
    edits: &'a mut Edits,
    target: Target,
    learned: &impl Fn(TrackId, Parameter) -> bool,
) -> Option<&'a mut (f64, f64)> {
    match target {
        Target::Send(..)
        | Target::RackGain(..)
        | Target::Device { .. }
        | Target::Macro { .. }
        | Target::Child { .. }
        | Target::Hosted(_) => None,
        Target::Master => {
            let value = master(session);
            let live = edits
                .latched_value(AutomationTarget::MasterVolume)
                .map(|value| value / 1.5);
            Some(edits.master.get_or_insert((value, live.unwrap_or(value))))
        }
        Target::Track(track, parameter) => {
            if learned(track, parameter) {
                return None;
            }
            let value = current(session, track, parameter)?;
            let live = match parameter {
                Parameter::Gain => edits
                    .latched_value(AutomationTarget::Volume { track })
                    .map(|value| value / 1.5),
                Parameter::Pan => edits
                    .latched_value(AutomationTarget::Pan { track })
                    .map(|value| (value + 1.0) / 2.0),
                _ => None,
            };
            Some(
                edits
                    .tracks
                    .entry((track, parameter))
                    .or_insert((value, live.unwrap_or(value))),
            )
        }
    }
}

pub(super) fn master(session: &ProjectSession) -> f64 {
    session.document().manifest()["transport"]["masterVolume"]
        .as_f64()
        .unwrap_or(1.0)
        / 1.5
}

fn knob_parameter(mode: Mode) -> Option<Parameter> {
    match mode {
        Mode::Volume => Some(Parameter::Gain),
        Mode::Pan => Some(Parameter::Pan),
        _ => None,
    }
}

pub(super) fn send_level(session: &ProjectSession, track: TrackId, bus: u8) -> Option<f64> {
    let index = session.track_index(track)?;
    if tracks(session)[index]["type"] == 2 {
        return None;
    }
    tracks(session)
        .iter()
        .filter(|node| node["type"] == 2)
        .nth(usize::from(bus))?;
    Some(
        tracks(session)[index]["sends"][usize::from(bus)]
            .as_f64()
            .unwrap_or(0.0),
    )
}

#[derive(Clone)]
pub(crate) enum DeviceKnob {
    Empty,
    Local {
        device: DeviceId,
        index: usize,
        name: String,
        value: f64,
        low: f64,
        high: f64,
        levels: u16,
    },
    /// One of a rack's eight macros.
    Macro {
        device: DeviceId,
        index: usize,
        name: String,
        value: f64,
    },
    Child {
        child: RackChild,
        code: i32,
        index: usize,
        name: String,
        value: f64,
        low: f64,
        high: f64,
        levels: u16,
    },
    Hosted {
        address: hosted::Address,
        name: String,
        value: f64,
    },
}

struct PendingKnob {
    address: hosted::Address,
    name: String,
    observed: f64,
    pending: VecDeque<f64>,
    submitted: Instant,
}

impl PendingKnob {
    fn observe(&mut self, address: hosted::Address, name: &str, value: f64, now: Instant) -> bool {
        if self.address != address
            || self.name != name
            || now.duration_since(self.submitted) > Duration::from_secs(1)
        {
            return false;
        }
        if (value - self.observed).abs() <= 1e-6 {
            return true;
        }
        if let Some(index) = self
            .pending
            .iter()
            .rposition(|expected| (expected - value).abs() <= 1e-6)
        {
            self.pending.drain(..=index);
            self.observed = value;
            return !self.pending.is_empty();
        }
        false
    }
}

fn snap(normalized: f64, levels: u16) -> f64 {
    if levels > 1 {
        let steps = f64::from(levels - 1);
        (normalized * steps).round_ties_even() / steps
    } else {
        normalized
    }
}

/// How far an encoder's steps move a control.
fn travel(steps: i16, range: f64, levels: u16) -> f64 {
    let detents = if levels > 1 {
        f64::from(levels - 1)
    } else {
        128.0
    };
    f64::from(steps) * range / detents
}

impl DeviceKnob {
    pub(crate) fn name(&self) -> &str {
        match self {
            Self::Empty => "",
            Self::Local { name, .. }
            | Self::Macro { name, .. }
            | Self::Child { name, .. }
            | Self::Hosted { name, .. } => name,
        }
    }

    /// The device on the track. A device inside a rack belongs to its rack.
    pub(super) fn device(&self) -> Option<DeviceId> {
        match self {
            Self::Empty => None,
            Self::Local { device, .. } | Self::Macro { device, .. } => Some(*device),
            Self::Child { child, .. } => Some(child.rack),
            Self::Hosted { address, .. } => Some(address.device.id),
        }
    }

    pub(super) fn parameter(&self) -> Option<(usize, &str)> {
        match self {
            Self::Local { index, name, .. }
            | Self::Macro { index, name, .. }
            | Self::Child { index, name, .. } => Some((*index, name)),
            Self::Hosted { address, name, .. } => Some((address.parameter as usize, name)),
            Self::Empty => None,
        }
    }

    pub(crate) fn normalized(&self) -> Option<f64> {
        self.normalized_at(None)
    }

    pub(super) fn normalized_at(&self, live: Option<f64>) -> Option<f64> {
        let value = match *self {
            Self::Empty => return None,
            Self::Local {
                value, low, high, ..
            }
            | Self::Child {
                value, low, high, ..
            } => (live.unwrap_or(value) - low) / (high - low),
            Self::Macro { value, .. } | Self::Hosted { value, .. } => value,
        };
        value.is_finite().then_some(value.clamp(0.0, 1.0))
    }

    pub(super) fn key(&self) -> Option<Target> {
        match *self {
            Self::Empty => None,
            Self::Local { device, index, .. } => Some(Target::Device { id: device, index }),
            Self::Macro { device, index, .. } => Some(Target::Macro {
                rack: device,
                index,
            }),
            Self::Child { child, index, .. } => Some(Target::Child { child, index }),
            Self::Hosted { address, .. } => Some(Target::Hosted(address)),
        }
    }

    pub(super) fn current(&self, edits: &Edits) -> Option<f64> {
        match *self {
            Self::Empty => None,
            Self::Local { device, index, .. } => {
                let live = edits
                    .devices
                    .get(&(device, index))
                    .map(|entry| entry.1)
                    .or_else(|| {
                        edits.latched_value(AutomationTarget::Device {
                            device,
                            param: index,
                        })
                    });
                self.normalized_at(live)
            }
            Self::Child { child, index, .. } => {
                self.normalized_at(edits.child(child, index).map(|entry| entry.1))
            }
            Self::Macro { device, index, .. } => edits
                .macros
                .get(&(device, index))
                .map(|entry| entry.1)
                .or_else(|| self.normalized()),
            Self::Hosted { address, .. } => edits
                .hosted
                .get(&(address.device.id, address.parameter))
                .map(|edit| edit.normalized)
                .or_else(|| self.normalized()),
        }
    }

    pub(super) fn move_absolute(&self, normalized: f64, edits: &mut Edits) -> f64 {
        match *self {
            Self::Empty => normalized,
            Self::Local {
                device,
                index,
                value,
                low,
                high,
                levels,
                ..
            } => {
                let normalized = snap(normalized, levels);
                let previous = edits
                    .latched_value(AutomationTarget::Device {
                        device,
                        param: index,
                    })
                    .unwrap_or(value);
                edits
                    .devices
                    .insert((device, index), (previous, low + normalized * (high - low)));
                normalized
            }
            Self::Child {
                child,
                index,
                value,
                low,
                high,
                levels,
                ..
            } => {
                let normalized = snap(normalized, levels);
                edits.child_mut(child, index, value).1 = low + normalized * (high - low);
                normalized
            }
            Self::Macro {
                device,
                index,
                value,
                ..
            } => {
                edits.macros.insert((device, index), (value, normalized));
                normalized
            }
            Self::Hosted { address, .. } => {
                edits.hosted.insert(
                    (address.device.id, address.parameter),
                    hosted::Edit {
                        address,
                        normalized,
                    },
                );
                normalized
            }
        }
    }

    fn nudge(
        &self,
        steps: i16,
        edits: &mut Edits,
        pending: &mut BTreeMap<(DeviceId, u32), PendingKnob>,
    ) {
        match *self {
            Self::Empty => (),
            Self::Local {
                device,
                index,
                value,
                low,
                high,
                levels,
                ..
            } => {
                let value = edits
                    .latched_value(AutomationTarget::Device {
                        device,
                        param: index,
                    })
                    .unwrap_or(value);
                let entry = edits
                    .devices
                    .entry((device, index))
                    .or_insert((value, value));
                entry.1 = (entry.1 + travel(steps, high - low, levels)).clamp(low, high);
            }
            Self::Child {
                child,
                index,
                value,
                low,
                high,
                levels,
                ..
            } => {
                let entry = edits.child_mut(child, index, value);
                entry.1 = (entry.1 + travel(steps, high - low, levels)).clamp(low, high);
            }
            Self::Macro {
                device,
                index,
                value,
                ..
            } => {
                let entry = edits.macros.entry((device, index));
                let entry = entry.or_insert((value, value));
                entry.1 = (entry.1 + f64::from(steps) / 128.0).clamp(0.0, 1.0);
            }
            Self::Hosted {
                address,
                ref name,
                value,
            } => {
                let key = (address.device.id, address.parameter);
                let now = Instant::now();
                let queued = pending.entry(key).or_insert_with(|| PendingKnob {
                    address,
                    name: name.clone(),
                    observed: value,
                    pending: VecDeque::new(),
                    submitted: now,
                });
                let initial = queued.pending.back().copied().unwrap_or(value);
                let edit = edits.hosted.entry(key).or_insert(hosted::Edit {
                    address,
                    normalized: initial,
                });
                edit.normalized = (edit.normalized + f64::from(steps) / 128.0).clamp(0.0, 1.0);
                if queued
                    .pending
                    .back()
                    .is_none_or(|old| *old != edit.normalized)
                {
                    if queued.pending.len() == 32 {
                        queued.pending.pop_front();
                    }
                    queued.pending.push_back(edit.normalized);
                }
                queued.submitted = now;
            }
        }
    }
}

#[derive(Default)]
struct Strip {
    track: Option<TrackId>,
    fader: u16,
    ring: u8,
    leds: [bool; 4],
    name: String,
    meter: u8,
}

struct State {
    strips: [Strip; 8],
    master: u16,
    lights: [bool; 4],
    time: [u8; 10],
    assignment: [u8; 56],
}

impl Default for State {
    fn default() -> Self {
        Self {
            strips: Default::default(),
            master: 0,
            lights: [false; 4],
            time: [b' '; 10],
            assignment: [b' '; 56],
        }
    }
}

pub(super) struct Readback<'a> {
    pub session: &'a ProjectSession,
    pub selected: Option<TrackId>,
    pub playing: bool,
    pub recording: bool,
    pub looping: bool,
    pub position: (u64, f64),
    pub levels: &'a [Option<ndms_engine::MixerLevel>],
    pub knobs: &'a [DeviceKnob],
    pub master_volume: Option<f64>,
}

impl State {
    fn read(runtime: &Runtime, order: &[TrackId], readback: Readback<'_>) -> Self {
        let Readback {
            session,
            selected,
            playing,
            recording,
            looping,
            position,
            levels,
            knobs,
            master_volume,
        } = readback;
        let mut state = Self {
            master: fader_value(master_volume.map_or_else(|| master(session), |value| value / 1.5)),
            lights: [playing, !playing, recording, looping],
            time: time_text(position),
            ..Self::default()
        };
        let origin = runtime.bank_origin(session);
        for (strip, channel) in state.strips.iter_mut().enumerate() {
            let device = (runtime.knob_mode() == Mode::Device)
                .then(|| knobs.get(strip))
                .flatten();
            if let Some(knob) = device {
                channel.ring = ring(knob.normalized());
                codec::text(knob.name(), &mut state.assignment[strip * 7..strip * 7 + 6]);
            }
            let Some(&track) = order.get(origin + strip) else {
                continue;
            };
            let Some(index) = session.track_index(track) else {
                continue;
            };
            let Some(node) = tracks(session).get(index) else {
                continue;
            };
            *channel = Strip {
                track: Some(track),
                fader: fader_value(current(session, track, Parameter::Gain).unwrap_or(0.0)),
                ring: match runtime.knob_mode() {
                    Mode::Send(bus) => {
                        ring(send_level(session, track, bus).map(|value| value / 2.0))
                    }
                    Mode::Device => channel.ring,
                    mode => ring(
                        knob_parameter(mode)
                            .and_then(|parameter| current(session, track, parameter)),
                    ),
                },
                leds: [
                    node["armed"] == true,
                    node["solo"] == true,
                    node["mute"] == true,
                    Some(track) == selected,
                ],
                name: track_name(session, track).unwrap_or("").to_owned(),
                meter: levels
                    .get(index)
                    .and_then(|level| *level)
                    .map_or(0, |level| {
                        let peak = level.peak[0].max(level.peak[1]);
                        ((20.0 * peak.log10() + 60.0) / 5.0 + 1.0)
                            .floor()
                            .clamp(0.0, 12.0) as u8
                    }),
            };
            if runtime.knob_mode() != Mode::Device {
                codec::text(
                    runtime.mode_label(false),
                    &mut state.assignment[strip * 7..strip * 7 + 6],
                );
            }
        }
        state
    }
}

fn ring(normalized: Option<f64>) -> u8 {
    normalized.map_or(0, |value| {
        (1.0 + 10.0 * value.clamp(0.0, 1.0)).round() as u8
    })
}

fn fader_value(normalized: f64) -> u16 {
    (normalized.clamp(0.0, 1.0) * 16383.0).round() as u16
}

fn time_text((bar, beat_in_bar): (u64, f64)) -> [u8; 10] {
    let beat = beat_in_bar.floor();
    let sixteenths = (beat_in_bar - beat) * 4.0;
    let sixteenth = sixteenths.floor();
    let ticks = ((sixteenths - sixteenth) * 1000.0).floor() as u32;
    let formatted = format!(
        "{:>3}{:>2}{:>2}{:03}",
        (bar + 1) % 1000,
        (beat as u32 + 1) % 100,
        sixteenth as u32 + 1,
        ticks
    );
    let mut result = [b' '; 10];
    codec::text(&formatted, &mut result);
    result
}

// An earlier position can echo after another update, especially on a busy MIDI port.
fn send_motor(
    recent: &mut VecDeque<(u16, u64)>,
    protocol: Protocol,
    index: u8,
    value: u16,
    send: &mut impl FnMut(&[u8]) -> bool,
) {
    let at = midi_host_time();
    let mut delivered = true;
    protocol.fader(index, value, &mut |part| {
        delivered = delivered && send(part)
    });
    if delivered {
        while recent
            .front()
            .is_some_and(|&(_, sent)| !is_recent(sent, at))
        {
            recent.pop_front();
        }
        recent.push_back((value, at));
    }
}

fn is_recent(sent: u64, received: u64) -> bool {
    sent <= received && midi_host_delta_frames(sent, received, 1000).is_ok_and(|ms| ms <= 75)
}

#[derive(Default)]
pub(super) struct Feedback {
    protocol: Option<Protocol>,
    sent: Option<State>,
    motors: [VecDeque<(u16, u64)>; 9],
    last_ping: Option<Instant>,
    last_alive: Option<Instant>,
    last_meter: Option<Instant>,
    retry_at: Option<Instant>,
    mcu_query_pending: bool,
    offline: bool,
}

impl Feedback {
    fn alive(&mut self, protocol: Protocol, now: Instant) {
        if self.protocol == Some(protocol) {
            if self.offline || self.timed_out(now) {
                self.sent = None;
            }
            self.offline = false;
            self.last_alive = Some(now);
        }
    }

    pub(super) fn receive_liveness(&mut self) {
        self.alive(Protocol::Hui, Instant::now());
    }

    fn echo(&self, strip: usize, value: u16, received: u64) -> bool {
        self.motors[strip]
            .iter()
            .rev()
            .any(|&(sent_value, at)| sent_value == value && is_recent(at, received))
    }

    pub(super) fn timed_out(&self, now: Instant) -> bool {
        self.protocol == Some(Protocol::Hui)
            && self
                .last_alive
                .is_some_and(|alive| now.duration_since(alive) > Duration::from_secs(3))
    }

    pub(super) fn retry_after_failure(&mut self, now: Instant) {
        self.retry_at = Some(now + Duration::from_secs(1));
        self.invalidate();
    }

    pub(super) fn invalidate(&mut self) {
        self.sent = None;
    }

    pub(super) fn tick_at(
        &mut self,
        surface: &Surface,
        runtime: &Runtime,
        order: &[TrackId],
        readback: Readback<'_>,
        now: Instant,
        mut send: impl FnMut(&[u8]) -> bool,
    ) {
        let Some(protocol) = runtime.protocol() else {
            return;
        };
        self.begin(protocol, &mut |m| {
            send(m);
        });
        if self.retry_at.is_some_and(|retry| now < retry) {
            return;
        }
        self.retry_at = None;
        if self.mcu_query_pending {
            if !send(&codec::MCU_QUERY) {
                return;
            }
            self.mcu_query_pending = false;
        }
        if protocol == Protocol::Hui {
            if self
                .last_ping
                .is_none_or(|ping| now.duration_since(ping) >= Duration::from_secs(1))
            {
                send(&codec::HUI_PING);
                self.last_ping = Some(now);
            }
            self.last_alive.get_or_insert(now);
            if self.timed_out(now) {
                self.offline = true;
                return;
            }
        }
        let meter_due = self
            .last_meter
            .is_none_or(|last| now.duration_since(last) >= Duration::from_millis(40));
        if meter_due {
            self.last_meter = Some(now);
        }
        self.update(
            protocol,
            State::read(runtime, order, readback),
            &std::array::from_fn(|strip| surface.motor_held(strip)),
            meter_due,
            &mut send,
        );
    }

    fn begin(&mut self, protocol: Protocol, send: &mut impl FnMut(&[u8])) {
        if self.protocol != Some(protocol) {
            self.release(&mut *send);
            self.protocol = Some(protocol);
            self.mcu_query_pending = protocol == Protocol::Mcu;
        }
    }

    fn update(
        &mut self,
        protocol: Protocol,
        mut wanted: State,
        touches: &[bool; 9],
        meter_due: bool,
        write: &mut impl FnMut(&[u8]) -> bool,
    ) {
        let previous = self.sent.as_ref();
        for (index, (strip, held)) in wanted.strips.iter_mut().zip(touches).enumerate() {
            let old = previous.map(|state| &state.strips[index]);
            let changed =
                |matches: bool| old.is_none_or(|old| old.track != strip.track) || !matches;
            let n = index as u8;
            if *held {
                // Force the motor to catch up after release, including after a bank change.
                strip.fader = u16::MAX;
            } else if changed(old.is_some_and(|old| old.fader == strip.fader)) {
                send_motor(&mut self.motors[index], protocol, n, strip.fader, write);
            }
            let send = &mut |m: &[u8]| {
                write(m);
            };
            if changed(old.is_some_and(|old| old.ring == strip.ring)) {
                protocol.ring(n, strip.ring, send);
            }
            for (led, on) in strip.leds.into_iter().enumerate() {
                if changed(old.is_some_and(|old| old.leds[led] == on)) {
                    protocol.strip_led(n, led, on, send);
                }
            }
            if changed(old.is_some_and(|old| old.name == strip.name)) {
                protocol.name(n, &strip.name, send);
            }
            // Device meters decay even when the incoming audio level stays steady.
            if changed(old.is_some_and(|old| old.meter == strip.meter))
                || meter_due && strip.meter > 0
            {
                protocol.meter(n, strip.meter, send);
            }
        }
        if protocol == Protocol::Mcu {
            if touches[8] {
                wanted.master = u16::MAX;
            } else if previous.is_none_or(|state| state.master != wanted.master) {
                send_motor(&mut self.motors[8], protocol, 8, wanted.master, write);
            }
            if previous.is_none_or(|state| state.assignment != wanted.assignment) {
                codec::scribble(56, &wanted.assignment, &mut |m| {
                    write(m);
                });
            }
            for (index, digit) in wanted.time.into_iter().rev().enumerate() {
                if previous.is_none_or(|state| state.time[9 - index] != digit) {
                    write(&[0xb0, 0x40 + index as u8, digit]);
                }
            }
        }
        for (led, on) in wanted.lights.into_iter().enumerate() {
            if previous.is_none_or(|state| state.lights[led] != on) {
                protocol.transport_led(led, on, &mut |m| {
                    write(m);
                });
            }
        }
        self.sent = Some(wanted);
    }

    pub(super) fn release(&mut self, mut send: impl FnMut(&[u8])) {
        if let Some(protocol) = self.protocol {
            self.sent = None;
            self.update(protocol, State::default(), &[false; 9], false, &mut |m| {
                send(m);
                true
            });
        }
        *self = Self::default();
    }
}

pub(super) fn virtual_port_reply(bytes: &[u8]) -> bool {
    bytes == codec::MCU_QUERY || matches!(bytes, [0x90 | 0xe0..=0xe8, _, _] | [0xb0, 0..=0x37, _])
}

pub(super) fn send(output: &mut MidiOutput, bytes: &[u8]) -> Result<(), ndms_io::IoError> {
    match bytes {
        [0xf0, .., 0xf7] => output.send_sysex(bytes),
        [status, data, value] => send_short(output, *status, *data, *value),
        [status, data] => send_short(output, *status, *data, 0),
        [status] => send_short(output, *status, 0, 0),
        _ => Err(ndms_io::IoError::InvalidMidiEvent),
    }
}

fn send_short(
    output: &mut MidiOutput,
    status: u8,
    data: u8,
    value: u8,
) -> Result<(), ndms_io::IoError> {
    let kind = if status < 0xf0 { 0x20 } else { 0x10 };
    let word = u32::from_be_bytes([kind, status, data, value]);
    output.send(MidiEvent::new(0, &[word])?)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::midi_monitor::profiles::Catalog;
    use ndms_project::ProjectDocument;
    use ndms_session::Command;
    use serde_json::json;

    fn session() -> ProjectSession {
        ProjectSession::new(ProjectDocument::new().with_manifest(json!({
            "formatVersion": 39,
            "transport": {},
            "tracks": (0..12).map(|index| json!({"type":0,"name":format!("Track {index}"),"volume":0.75})).collect::<Vec<_>>(),
        })).unwrap())
    }

    fn order(session: &ProjectSession) -> Vec<TrackId> {
        (0..tracks(session).len())
            .filter_map(|index| session.track_id(index))
            .collect()
    }

    fn packet(bytes: [u8; 3]) -> MidiEvent {
        MidiEvent::new(
            midi_host_time(),
            &[u32::from_be_bytes([0x20, bytes[0], bytes[1], bytes[2]])],
        )
        .unwrap()
    }

    fn configured(protocol: Protocol) -> Runtime {
        let mut runtime = Runtime::default();
        runtime.choice = Some(protocol.id().into());
        assert!(runtime.rematch(&Catalog::default(), "Owner-selected MIDI Port", true));
        assert_eq!(runtime.protocol(), Some(protocol));
        runtime
    }

    #[test]
    fn f1055_mcu_banks_touch_targets_buttons_master_and_jog() {
        let session = session();
        let order = order(&session);
        let mut surface = Surface::default();
        let mut runtime = configured(Protocol::Mcu);
        let mut edits = Edits::default();
        let mut input = |bytes| {
            let packet = packet(bytes);
            let input = surface.decode(runtime.protocol()?, packet).0?;
            surface.apply(
                input,
                packet.host_time,
                &mut runtime,
                (&session, None, &order),
                (true, true),
                None,
                &[],
                false,
                &mut edits,
                |_| false,
            )
        };
        input([0x90, 104, 127]); // Touch track 0.
        input([0x90, 47, 127]); // Shift to the last full bank (track 4).
        input([0xe0, 3, 64]); // Still modifies track 0 at full 14-bit resolution.
        input([0x80, 104, 1]);
        input([0xe0, 73, 32]); // Now modifies track 4.
        input([0xe8, 127, 127]);
        assert_eq!(
            input([0x90, 16, 127]),
            Some(ProfileAction::MuteStrip(session.track_id(4).unwrap()))
        );
        assert_eq!(input([0x90, 16, 127]), None);
        assert_eq!(
            input([0x90, 24, 127]),
            Some(ProfileAction::SelectStrip(session.track_id(4).unwrap()))
        );
        assert_eq!(input([0xb0, 60, 0x42]), Some(ProfileAction::Jog(-2)));
        assert_eq!(input([0x90, 94, 127]), Some(ProfileAction::Play));
        assert_eq!(input([0x90, 94, 0]), None);
        let commands = edits.commands_for(Some(&session));
        assert!(commands.contains(&Command::SetVolume {
            track: session.track_id(0).unwrap(),
            value: 8195.0 / 16383.0 * 1.5,
        }));
        assert!(commands.contains(&Command::SetVolume {
            track: session.track_id(4).unwrap(),
            value: 4169.0 / 16383.0 * 1.5,
        }));
        assert!(commands.contains(&Command::SetMasterVolume { volume: 1.5 }));
    }

    #[test]
    fn f1055_hui_pairs_cc_faders_and_zone_switches_with_pickup() {
        let session = session();
        let order = order(&session);
        let mut surface = Surface::default();
        let mut runtime = configured(Protocol::Hui);
        runtime.set_mode(Mode::Pan);
        runtime.pickup_choice = Some(true);
        let mut edits = Edits::default();
        let track = session.track_id(0).unwrap();
        {
            let mut input = |bytes| {
                let packet = packet(bytes);
                let input = surface.decode(runtime.protocol()?, packet).0?;
                surface.apply(
                    input,
                    packet.host_time,
                    &mut runtime,
                    (&session, None, &order),
                    (true, true),
                    None,
                    &[],
                    false,
                    &mut edits,
                    |_| false,
                )
            };
            input([0xb0, 0x20, 50]); // Discard orphan LSB.
            input([0xb0, 0, 15]); // Fader starts far below the project value.
            input([0xb0, 0x20, 0]);
        }
        assert!(edits.commands_for(Some(&session)).is_empty());
        let mut edits = Edits::default();
        let mut input = |bytes| {
            let packet = packet(bytes);
            let input = surface.decode(runtime.protocol()?, packet).0?;
            surface.apply(
                input,
                packet.host_time,
                &mut runtime,
                (&session, None, &order),
                (true, true),
                None,
                &[],
                false,
                &mut edits,
                |_| false,
            )
        };
        input([0xb0, 0, 96]); // Cross the project value.
        input([0xb0, 0x20, 26]);
        input([0xb0, 0x40, 2]); // Counter-clockwise.
        input([0xb0, 0x0f, 0x0e]);
        assert_eq!(input([0xb0, 0x2f, 0x44]), Some(ProfileAction::Play));
        assert_eq!(input([0xb0, 0x2f, 0x44]), None);
        assert_eq!(input([0xb0, 0x2f, 0x04]), None);
        assert_eq!(input([0xb0, 0x2f, 0x44]), Some(ProfileAction::Play));
        let commands = edits.commands_for(Some(&session));
        assert!(commands.contains(&Command::SetVolume {
            track,
            value: 12314.0 / 16383.0 * 1.5
        }));
        assert!(commands.contains(&Command::SetPan {
            track,
            value: -4.0 / 128.0
        }));
    }

    #[test]
    fn f1055_hui_timeout_keeps_ping_and_next_reply_refreshes_the_surface() {
        let session = session();
        let order = order(&session);
        let runtime = configured(Protocol::Hui);
        let mut feedback = Feedback::default();
        let surface = Surface::default();
        let start = Instant::now();
        let readback = || Readback {
            session: &session,
            selected: None,
            playing: false,
            recording: false,
            looping: false,
            position: (0, 0.0),
            levels: &[],
            knobs: &[],
            master_volume: None,
        };
        let mut messages = Vec::new();
        feedback.tick_at(&surface, &runtime, &order, readback(), start, |m| {
            messages.push(m.to_vec());
            true
        });
        assert!(messages.len() > 1);
        messages.clear();
        let expired = start + Duration::from_secs(4);
        feedback.tick_at(&surface, &runtime, &order, readback(), expired, |m| {
            messages.push(m.to_vec());
            true
        });
        assert!(feedback.timed_out(expired));
        assert_eq!(messages, vec![vec![0x90, 0, 0]]);
        messages.clear();
        feedback.alive(Protocol::Hui, expired);
        assert!(!feedback.timed_out(expired));
        feedback.tick_at(&surface, &runtime, &order, readback(), expired, |m| {
            messages.push(m.to_vec());
            true
        });
        assert!(messages.iter().any(|bytes| bytes == &[0xb0, 0, 64]));
    }

    #[test]
    fn f1055_hui_retry_keeps_protocol_and_refreshes_after_one_second() {
        let session = session();
        let order = order(&session);
        let runtime = configured(Protocol::Hui);
        let mut feedback = Feedback::default();
        let surface = Surface::default();
        let start = Instant::now();
        let readback = || Readback {
            session: &session,
            selected: None,
            playing: false,
            recording: false,
            looping: false,
            position: (0, 0.0),
            levels: &[],
            knobs: &[],
            master_volume: None,
        };
        feedback.tick_at(&surface, &runtime, &order, readback(), start, |_| true);
        feedback.retry_after_failure(start);
        let mut messages = Vec::new();
        feedback.tick_at(
            &surface,
            &runtime,
            &order,
            readback(),
            start + Duration::from_millis(999),
            |message| {
                messages.push(message.to_vec());
                true
            },
        );
        assert!(messages.is_empty());
        feedback.tick_at(
            &surface,
            &runtime,
            &order,
            readback(),
            start + Duration::from_secs(1),
            |message| {
                messages.push(message.to_vec());
                true
            },
        );
        assert_eq!(messages[0], [0x90, 0, 0]);
        assert!(messages.iter().any(|bytes| bytes == &[0xb0, 0, 64]));
    }

    #[test]
    fn f1055_both_recent_motor_positions_are_echoes_but_touched_values_are_input() {
        for protocol in [Protocol::Mcu, Protocol::Hui] {
            let mut feedback = Feedback::default();
            let mut surface = Surface::default();
            for value in [8192, 16383] {
                let mut state = State::default();
                state.strips[0].fader = value;
                state.master = value;
                feedback.update(protocol, state, &[false; 9], false, &mut |_| true);
            }
            let received = feedback.motors[0]
                .back()
                .unwrap()
                .1
                .max(feedback.motors[8].back().map_or(0, |v| v.1));
            for value in [8192, 16383] {
                let event = Some(Input::Fader(0, value));
                assert!(surface.echoed_fader(event, Some(&feedback), received));
                assert_eq!(feedback.echo(8, value, received), protocol == Protocol::Mcu);
            }
            assert!(!feedback.echo(0, 8191, received));
            assert!(!feedback.echo(0, 8192, u64::MAX));
            let mut incoming = State::default();
            incoming.strips[0].fader = 7400;
            feedback.update(protocol, incoming, &[false; 9], false, &mut |bytes| {
                bytes == [0xb0, 0, 57]
            });
            assert!(!feedback.echo(0, 7400, midi_host_time()));
            assert!(!feedback.echo(1, 8192, received));
            surface.touches[0] = Some(Touch {
                id: 1,
                target: Target::Track(session().track_id(0).unwrap(), Parameter::Gain),
                previous: None,
            });
            assert!(!surface.echoed_fader(Some(Input::Fader(0, 8192)), Some(&feedback), received));
        }
    }

    #[test]
    fn f1055_surface_feedback_diff_holds_motors_and_clears_the_device() {
        let session = session();
        let order = order(&session);
        let now = Instant::now();
        for protocol in [Protocol::Mcu, Protocol::Hui] {
            let runtime = configured(protocol);
            let mut feedback = Feedback::default();
            let mut surface = Surface::default();
            surface.touches[0] = Some(Touch {
                id: 0,
                target: Target::Track(session.track_id(0).unwrap(), Parameter::Gain),
                previous: None,
            });
            let levels = [Some(ndms_engine::MixerLevel {
                peak: [0.0, 1.0],
                ..Default::default()
            })];
            let readback = || Readback {
                session: &session,
                selected: session.track_id(0),
                playing: true,
                recording: false,
                looping: true,
                position: (0, 0.0),
                levels: &levels,
                knobs: &[],
                master_volume: None,
            };
            let mut messages = Vec::new();
            feedback.tick_at(&surface, &runtime, &order, readback(), now, |m| {
                messages.push(m.to_vec());
                true
            });
            let (init, fader, name, meter) = match protocol {
                Protocol::Mcu => (
                    codec::MCU_QUERY.as_slice(),
                    &[0xe0, 0, 64][..],
                    &[
                        0xf0, 0, 0, 0x66, 0x14, 0x12, 0, b'T', b'r', b'a', b'c', b'k', b' ', b' ',
                        0xf7,
                    ][..],
                    &[0xd0, 12][..],
                ),
                Protocol::Hui => (
                    codec::HUI_PING.as_slice(),
                    &[0xb0, 0, 64][..],
                    &[
                        0xf0, 0, 0, 0x66, 0x05, 0, 0x10, 0, b'T', b'r', b'a', b'c', 0xf7,
                    ][..],
                    &[0xa0, 0, 12][..],
                ),
            };
            assert_eq!(messages[0], init);
            assert!(messages.iter().any(|message| message == name));
            assert!(messages.iter().any(|message| message == meter));
            assert!(!messages.iter().any(|message| message == fader));
            messages.clear();
            feedback.tick_at(&surface, &runtime, &order, readback(), now, |m| {
                messages.push(m.to_vec());
                true
            });
            assert!(messages.is_empty());
            surface.held.push(Button::Strip(0, StripButton::Touch));
            surface.reject_touch(0);
            feedback.tick_at(&surface, &runtime, &order, readback(), now, |m| {
                messages.push(m.to_vec());
                true
            });
            assert!(messages.is_empty());
            surface.held.clear();
            feedback.tick_at(&surface, &runtime, &order, readback(), now, |m| {
                messages.push(m.to_vec());
                true
            });
            assert_eq!(messages[0], fader);
            assert_eq!(
                messages.len(),
                if protocol == Protocol::Mcu { 1 } else { 2 }
            );
            messages.clear();
            feedback.release(|m| messages.push(m.to_vec()));
            let dark = if protocol == Protocol::Mcu {
                [0x90, 94, 0]
            } else {
                [0xb0, 0x2c, 4]
            };
            assert!(messages.iter().any(|message| message == &dark));
        }
    }
}
