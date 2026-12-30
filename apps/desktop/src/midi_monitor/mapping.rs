// SPDX-License-Identifier: AGPL-3.0-only
// MIDI Learn dispatch behavior adapted from Nota DAW Team and contributors.

use std::collections::BTreeMap;

use eframe::egui::Context;
use ndms_io::{MidiEvent, MidiPortInfo};
use ndms_session::{
    AutomationTarget, Command, DeviceId, LaunchSource, ProjectSession, Stamp, TrackId,
};
use serde::{Deserialize, Serialize};
use serde_json::Value;

use super::card_learn::OnScreen;
use super::cue_learn::Transport;
use super::{gamepad::PadControl, hosted, minilab, profiles, tool_learn};
use crate::devices_editor::RackChild;

pub(super) mod device;

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
pub(super) struct Port {
    pub id: i32,
    pub name: String,
}

impl From<&MidiPortInfo> for Port {
    fn from(port: &MidiPortInfo) -> Self {
        Self {
            id: port.id,
            name: port.name.clone(),
        }
    }
}

#[derive(Clone, Copy, Debug, Deserialize, Eq, Ord, PartialEq, PartialOrd, Serialize)]
pub(super) enum Kind {
    Cc,
    Note,
    PitchBend,
    HuiSwitch,
}

#[derive(Clone, Copy, Debug, Deserialize, Eq, Ord, PartialEq, PartialOrd, Serialize)]
pub(super) struct Control {
    pub kind: Kind,
    pub channel: u8,
    pub number: u8,
}

impl Control {
    pub fn auto_parameter(self) -> Option<Parameter> {
        match (self.kind, self.channel, self.number) {
            (Kind::Cc, 0, 7) => Some(Parameter::Gain),
            (Kind::Cc, 0, 10) => Some(Parameter::Pan),
            _ => None,
        }
    }

    fn is_valid(self) -> bool {
        self.channel < 16
            && self.number
                < match self.kind {
                    Kind::Cc => 120,
                    Kind::Note => 128,
                    Kind::PitchBend => 1,
                    Kind::HuiSwitch => 16,
                }
    }

    pub fn from_launch(source: LaunchSource) -> Option<Self> {
        let (kind, channel, number) = match source {
            LaunchSource::Cc { channel, number } => (Kind::Cc, channel, number),
            LaunchSource::Note { channel, number } => (Kind::Note, channel, number),
            LaunchSource::Gamepad(_) | LaunchSource::Phone { .. } => return None,
        };
        Some(Self {
            kind,
            channel,
            number,
        })
    }

    pub fn launch_source(self) -> Option<LaunchSource> {
        let Self {
            kind,
            channel,
            number,
        } = self;
        match kind {
            Kind::Cc => Some(LaunchSource::Cc { channel, number }),
            Kind::Note => Some(LaunchSource::Note { channel, number }),
            Kind::PitchBend | Kind::HuiSwitch => None,
        }
    }

    pub fn label(self) -> String {
        let kind = match self.kind {
            Kind::Cc => "CC",
            Kind::Note => "Note",
            Kind::PitchBend => return format!("Fader {}", self.channel + 1),
            Kind::HuiSwitch => return format!("HUI zone {} switch {}", self.channel, self.number),
        };
        format!("{kind} {} · Ch {}", self.number, self.channel + 1)
    }

    pub fn word(self, value: u8) -> Option<u32> {
        let status = match self.kind {
            Kind::Cc => 0xB0,
            Kind::Note => 0x90,
            Kind::PitchBend | Kind::HuiSwitch => return None,
        };
        Some(u32::from_be_bytes([
            0x20,
            status | self.channel,
            self.number,
            value,
        ]))
    }
}

#[derive(Clone, Copy, Debug)]
pub(super) struct Signal {
    pub control: Control,
    pub value: f64,
}

impl Signal {
    pub fn decode(event: MidiEvent) -> Option<Self> {
        let words = event.words();
        let [header, status, number, data] = words[0].to_be_bytes();
        let category = status & 0xF0;
        let kind = match category {
            0x80 | 0x90 => Kind::Note,
            0xB0 => Kind::Cc,
            _ => return None,
        };
        let control = Control {
            kind,
            channel: status & 0x0F,
            number,
        };
        if !control.is_valid() {
            return None;
        }
        let value = match (header >> 4, category) {
            (2, 0x80 | 0x90 | 0xB0) if data >= 128 => return None,
            (2 | 4, 0x80) => 0.0,
            (2, _) => f64::from(data) / 127.0,
            (4, 0x90) => f64::from(words[1] >> 16) / f64::from(u16::MAX),
            (4, _) => f64::from(words[1]) / f64::from(u32::MAX),
            _ => return None,
        };
        Some(Self { control, value })
    }

    pub fn feedback_value(self) -> u8 {
        (self.value * 127.0).round() as u8
    }

    pub fn learnable(self) -> bool {
        matches!(self.control.kind, Kind::Cc | Kind::PitchBend) || self.value > 0.0
    }

    pub fn pressed(self) -> bool {
        if matches!(self.control.kind, Kind::Note | Kind::HuiSwitch) {
            self.value > 0.0
        } else {
            self.value >= 0.5
        }
    }
}

#[derive(Clone, Copy, Debug, Default, Deserialize, Eq, Ord, PartialEq, PartialOrd, Serialize)]
pub(super) enum Parameter {
    #[default]
    Gain,
    Pan,
    Mute,
    Solo,
    Device,
    Cue,
    CueLevel,
    Tool,
    Transport,
}

impl Transport {
    pub(super) fn action(self) -> profiles::ProfileAction {
        match self {
            Self::Play => profiles::ProfileAction::Play,
            Self::Stop => profiles::ProfileAction::Stop,
            Self::Record => profiles::ProfileAction::Record,
        }
    }
}

impl Parameter {
    pub const ALL: [Self; 4] = [Self::Gain, Self::Pan, Self::Mute, Self::Solo];

    pub fn label(self) -> &'static str {
        match self {
            Self::Gain => "Gain",
            Self::Pan => "Pan",
            Self::Mute => "Mute",
            Self::Solo => "Solo",
            Self::Device => "Device parameter",
            Self::Cue => "Cue",
            Self::CueLevel => "Cue level",
            Self::Tool => "Run tool",
            Self::Transport => "Transport",
        }
    }

    fn is_button(self) -> bool {
        matches!(self, Self::Mute | Self::Solo | Self::Cue)
    }

    fn value(self, track: &Value) -> Option<f64> {
        let value = match self {
            Self::Gain => track["volume"].as_f64().unwrap_or(1.0) / 1.5,
            Self::Pan => (track["pan"].as_f64().unwrap_or(0.0) + 1.0) / 2.0,
            Self::Mute => u8::from(track["mute"].as_bool().unwrap_or(false)).into(),
            Self::Solo => u8::from(track["solo"].as_bool().unwrap_or(false)).into(),
            Self::Cue => u8::from(track["cue"] == true).into(),
            Self::Device | Self::CueLevel | Self::Tool | Self::Transport => return None,
        };
        Some(value.clamp(0.0, 1.0))
    }

    fn command(self, track: TrackId, value: f64) -> Option<Command> {
        Some(match self {
            Self::Gain => Command::SetVolume {
                track,
                value: value * 1.5,
            },
            Self::Pan => Command::SetPan {
                track,
                value: value * 2.0 - 1.0,
            },
            Self::Mute => Command::SetMute {
                track,
                value: value >= 0.5,
            },
            Self::Solo => Command::SetSolo {
                track,
                value: value >= 0.5,
            },
            Self::Cue => Command::SetCue {
                track,
                value: value >= 0.5,
            },
            Self::Device | Self::CueLevel | Self::Tool | Self::Transport => return None,
        })
    }
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub(super) enum LearnTarget {
    Master,
    Selected(Parameter),
    Fixed(TrackId, Parameter),
    Device(device::Target),
    Hosted(device::Target, String),
    CueLevel,
    Transport(Transport),
    Session(super::session_launch::Learn),
    Tool(tool_learn::Pick),
    Rack(super::rack_learn::Pick),
}

#[derive(Clone, Debug, Deserialize, Serialize)]
struct TrackLocation {
    project: String,
    index: usize,
    name: String,
    kind: u64,
}

fn project_path(session: &ProjectSession) -> Option<&str> {
    session
        .document()
        .root()
        .to_str()
        .filter(|path| !path.is_empty())
}

pub(super) fn tracks(session: &ProjectSession) -> &[Value] {
    crate::song::array(&session.document().manifest()["tracks"])
}

impl TrackLocation {
    fn capture(session: &ProjectSession, track: TrackId) -> Option<Self> {
        let location = Self::describe(session, track)?;
        (location.resolve(session) == Some(track)).then_some(location)
    }

    fn describe(session: &ProjectSession, track: TrackId) -> Option<Self> {
        if track == TrackId::MASTER {
            // MidiLearnService.LoadMappings drops Master targets, so this position never resolves.
            return Some(Self {
                project: project_path(session).unwrap_or_default().to_owned(),
                index: usize::MAX,
                name: "Master".into(),
                kind: u64::MAX,
            });
        }
        let index = session.track_index(track)?;
        let node = tracks(session).get(index)?;
        Some(Self {
            project: project_path(session).unwrap_or_default().to_owned(),
            index,
            name: node["name"].as_str().unwrap_or_default().to_owned(),
            kind: node["type"].as_u64().unwrap_or_default(),
        })
    }

    fn resolve(&self, session: &ProjectSession) -> Option<TrackId> {
        if project_path(session) != Some(&self.project) {
            return None;
        }
        self.resolve_track(session)
    }

    fn resolve_track(&self, session: &ProjectSession) -> Option<TrackId> {
        let mut matches = tracks(session).iter().enumerate().filter(|(_, track)| {
            track["type"].as_u64().unwrap_or_default() == self.kind
                && track["name"].as_str().unwrap_or_default() == self.name
        });
        let (index, _) = matches.next()?;
        // Session IDs are process-local. Refuse to guess after an external track change.
        if index != self.index || matches.next().is_some() {
            return None;
        }
        session.track_id(index)
    }
}

#[derive(Clone, Debug, Deserialize, Serialize)]
enum Scope {
    Selected,
    Transport(Transport),
    CueLevel {
        project: Option<String>,
        #[serde(skip)]
        generation: Option<u64>,
    },
    Tool {
        id: String,
        project: Option<String>,
        #[serde(skip)]
        generation: Option<u64>,
    },
    Fixed {
        location: Option<TrackLocation>,
        #[serde(skip)]
        id: Option<TrackId>,
    },
    Device {
        location: Box<device::Location>,
        #[serde(skip)]
        target: Option<device::Target>,
        #[serde(skip)]
        persistence: DevicePersistence,
        #[serde(skip)]
        hosted_missing: bool,
    },
}

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
enum DevicePersistence {
    #[default]
    Saved,
    NeedsSave,
    Unresolved,
}

impl DevicePersistence {
    fn for_device(
        session: &ProjectSession,
        location: &device::Location,
        target: device::Target,
    ) -> Self {
        if session.is_saved_revision() {
            if location.resolve(session) == Some(target) {
                Self::Saved
            } else {
                Self::Unresolved
            }
        } else if location.resolve_target(session) == Some(target) {
            Self::NeedsSave
        } else {
            Self::Unresolved
        }
    }

    fn label(self) -> Option<&'static str> {
        match self {
            Self::Saved => None,
            Self::NeedsSave => Some("Temporary until project is saved"),
            Self::Unresolved => Some("Session only: target cannot be uniquely restored"),
        }
    }
}

#[derive(Clone, Debug, Deserialize, Serialize)]
pub(super) struct Binding {
    #[serde(
        default,
        with = "bare_optional",
        skip_serializing_if = "Option::is_none"
    )]
    port: Option<Port>,
    #[serde(
        default,
        with = "bare_optional",
        skip_serializing_if = "Option::is_none"
    )]
    control: Option<Control>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    gamepad: Option<PadControl>,
    parameter: Parameter,
    scope: Scope,
    #[serde(default)]
    pub range: MappingRange,
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum Source<'a> {
    Midi(&'a Port, Control),
    Gamepad(PadControl),
}

// Keep the original bare RON port and control fields for existing MIDI bindings.
mod bare_optional {
    use serde::{Deserialize, Deserializer, Serialize, Serializer, ser};

    pub(super) fn serialize<T: Serialize, S: Serializer>(
        value: &Option<T>,
        serializer: S,
    ) -> Result<S::Ok, S::Error> {
        value
            .as_ref()
            .ok_or_else(|| ser::Error::custom("missing MIDI binding field"))?
            .serialize(serializer)
    }

    pub(super) fn deserialize<'de, T: Deserialize<'de>, D: Deserializer<'de>>(
        deserializer: D,
    ) -> Result<Option<T>, D::Error> {
        T::deserialize(deserializer).map(Some)
    }
}

#[derive(Clone, Copy, Debug, Deserialize, PartialEq, Serialize)]
pub(super) struct MappingRange {
    pub min: f64,
    pub max: f64,
    pub invert: bool,
}

impl Default for MappingRange {
    fn default() -> Self {
        Self {
            min: 0.0,
            max: 1.0,
            invert: false,
        }
    }
}

impl MappingRange {
    pub fn apply(self, value: f64) -> f64 {
        let value = if self.invert { 1.0 - value } else { value };
        self.min + value * (self.max - self.min)
    }

    /// Whether a move from one button state to the next presses the target.
    pub(super) fn presses(self, (before, after): (bool, bool)) -> bool {
        let active = |pressed| self.apply(if pressed { 1.0 } else { 0.0 }) >= 0.5;
        active(after) && !active(before)
    }

    fn unapply(self, value: f64) -> f64 {
        let span = self.max - self.min;
        if span == 0.0 {
            return 0.0;
        }
        let value = ((value - self.min) / span).clamp(0.0, 1.0);
        if self.invert { 1.0 - value } else { value }
    }
}

impl Binding {
    pub(super) fn card_parameter(&self) -> Option<(DeviceId, usize)> {
        match &self.scope {
            Scope::Device {
                target: Some(target),
                ..
            } => target.card_parameter(),
            _ => None,
        }
    }

    fn source(&self) -> Option<Source<'_>> {
        match (&self.port, self.control, self.gamepad) {
            (Some(port), Some(control), None) if control.is_valid() => {
                Some(Source::Midi(port, control))
            }
            (None, None, Some(control)) if control.is_valid() => Some(Source::Gamepad(control)),
            _ => None,
        }
    }

    pub fn midi_control(&self) -> Option<Control> {
        match self.source()? {
            Source::Midi(_, control) => Some(control),
            Source::Gamepad(_) => None,
        }
    }

    pub fn gamepad_control(&self, session: Option<&ProjectSession>) -> Option<PadControl> {
        match self.source()? {
            Source::Gamepad(control) if self.in_project(session) => Some(control),
            _ => None,
        }
    }

    /// The control on screen that this mapping moves.
    pub(super) fn control(&self, session: &ProjectSession) -> Option<OnScreen> {
        match &self.scope {
            Scope::Fixed { id: Some(id), .. } => Some(OnScreen::Known(profiles::Target::Track(
                *id,
                self.parameter,
            ))),
            Scope::Device {
                target: Some(target),
                ..
            } => target.control(session).map(OnScreen::Known),
            Scope::CueLevel { .. } => Some(OnScreen::CueLevel),
            Scope::Transport(button) => Some(OnScreen::Transport(*button)),
            _ => None,
        }
    }

    pub fn source_label(&self) -> Option<String> {
        match self.source()? {
            Source::Midi(_, control) => Some(control.label()),
            Source::Gamepad(control) => Some(format!("Gamepad · {}", control.label())),
        }
    }

    pub fn visible(&self, port: Option<&Port>, session: Option<&ProjectSession>) -> bool {
        let has_input = match self.source() {
            Some(Source::Midi(source, _)) => port == Some(source),
            Some(Source::Gamepad(_)) => true,
            None => false,
        };
        has_input && self.in_project(session)
    }

    pub fn belongs_to(&self, port: &Port, session: Option<&ProjectSession>) -> bool {
        self.midi_control().is_some() && self.visible(Some(port), session)
    }

    fn in_project(&self, session: Option<&ProjectSession>) -> bool {
        match &self.scope {
            Scope::Selected | Scope::Transport(_) => true,
            Scope::CueLevel {
                project,
                generation,
            }
            | Scope::Tool {
                project,
                generation,
                ..
            } => session.is_some_and(|session| {
                *generation == Some(session.stamp().generation)
                    || project_path(session).is_some_and(|path| project.as_deref() == Some(path))
            }),
            Scope::Fixed { id, location } => {
                id.is_some()
                    || location.as_ref().is_some_and(|location| {
                        session.and_then(project_path) == Some(&location.project)
                    })
            }
            Scope::Device {
                location, target, ..
            } => target.is_some() || session.is_some_and(|session| location.belongs_to(session)),
        }
    }

    fn session_only(&self) -> bool {
        matches!(
            self.scope,
            Scope::Device {
                persistence: DevicePersistence::NeedsSave | DevicePersistence::Unresolved,
                ..
            } | Scope::CueLevel { project: None, .. }
                | Scope::Tool { project: None, .. }
        )
    }

    fn track(&self, selected: Option<TrackId>) -> Option<TrackId> {
        match self.scope {
            Scope::Selected => selected,
            Scope::Fixed { id, .. } => id,
            Scope::Device { .. }
            | Scope::CueLevel { .. }
            | Scope::Tool { .. }
            | Scope::Transport(_) => None,
        }
    }

    pub fn label(&self, session: Option<&ProjectSession>) -> String {
        let track = match &self.scope {
            Scope::Selected => "Selected track".into(),
            Scope::CueLevel { .. } => return self.parameter.label().into(),
            Scope::Transport(button) => return button.label().into(),
            Scope::Tool { id, .. } => {
                return session
                    .and_then(|session| crate::scripting::midi_tool_label(session, id))
                    .map_or_else(|| "Missing tool".into(), |name| format!("Run {name}"));
            }
            Scope::Fixed { id, location } => id
                .and_then(|id| session.and_then(|session| track_name(session, id)))
                .map(str::to_owned)
                .unwrap_or_else(|| {
                    location.as_ref().map_or_else(
                        || "Missing track".into(),
                        |location| format!("Missing track ({})", location.name),
                    )
                }),
            Scope::Device {
                location,
                target,
                persistence,
                hosted_missing,
            } => {
                let mut label = location.label();
                if *hosted_missing
                    || !session.zip(*target).is_some_and(|(session, target)| {
                        if target.is_hosted() {
                            target.hosted(session).is_some()
                        } else {
                            target.parameter(session).is_some()
                        }
                    })
                {
                    label = format!("Missing target ({label})");
                }
                if let Some(status) = persistence.label() {
                    label = format!("{label} · {status}");
                }
                return label;
            }
        };
        format!("{track} · {}", self.parameter.label())
    }
}

pub(super) fn track_name(session: &ProjectSession, track: TrackId) -> Option<&str> {
    let index = session.track_index(track)?;
    let node = tracks(session).get(index)?;
    Some(node["name"].as_str().unwrap_or("Unnamed track"))
}

#[derive(Clone, Default, Deserialize, Serialize)]
#[serde(from = "StoredPreferences", into = "StoredPreferences")]
pub(super) struct Preferences {
    pub source: Option<Port>,
    pub destination: Option<Port>,
    pub auto_mixer: bool,
    pub bindings: Vec<Binding>,
}

#[derive(Default, Deserialize, Serialize)]
#[serde(default)]
struct StoredPreferences {
    source: Option<Port>,
    destination: Option<Port>,
    auto_mixer: bool,
    bindings: Vec<Binding>,
    // Older builds can still read and save their MIDI-only table.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    gamepad_bindings: Vec<Binding>,
}

impl From<StoredPreferences> for Preferences {
    fn from(stored: StoredPreferences) -> Self {
        Self {
            source: stored.source,
            destination: stored.destination,
            auto_mixer: stored.auto_mixer,
            bindings: stored
                .bindings
                .into_iter()
                .filter(|binding| binding.midi_control().is_some())
                .chain(
                    stored
                        .gamepad_bindings
                        .into_iter()
                        .filter(|binding| matches!(binding.source(), Some(Source::Gamepad(_)))),
                )
                .collect(),
        }
    }
}

impl From<Preferences> for StoredPreferences {
    fn from(preferences: Preferences) -> Self {
        let (bindings, gamepad_bindings) = preferences
            .bindings
            .into_iter()
            .partition(|binding| binding.midi_control().is_some());
        Self {
            source: preferences.source,
            destination: preferences.destination,
            auto_mixer: preferences.auto_mixer,
            bindings,
            gamepad_bindings,
        }
    }
}

impl Preferences {
    pub fn validate(&mut self) {
        self.bindings.retain_mut(|binding| {
            let normalized = 0.0..=1.0;
            if !normalized.contains(&binding.range.min) || !normalized.contains(&binding.range.max)
            {
                binding.range = MappingRange::default();
            }
            binding.source().is_some()
                && !matches!(binding.scope, Scope::Fixed { location: None, .. })
                && match binding.parameter {
                    Parameter::Device => matches!(binding.scope, Scope::Device { .. }),
                    Parameter::CueLevel => matches!(binding.scope, Scope::CueLevel { .. }),
                    Parameter::Tool => matches!(&binding.scope, Scope::Tool { id, .. } if crate::scripting::valid_midi_tool_id(id)),
                    Parameter::Cue => matches!(binding.scope, Scope::Fixed { .. }),
                    Parameter::Transport => matches!(binding.scope, Scope::Transport(_)),
                    _ => matches!(binding.scope, Scope::Selected | Scope::Fixed { .. }),
                }
        });
    }

    pub fn invalidate_device_locations(&mut self, session: &ProjectSession) {
        for binding in &mut self.bindings {
            if let Scope::Device { location, .. } = &mut binding.scope
                && location.belongs_to(session)
            {
                location.invalidate(session);
            }
        }
    }

    pub fn discard_session_only_bindings(&mut self) {
        self.bindings.retain(|binding| !binding.session_only());
    }

    pub fn sync(&mut self, session: Option<&ProjectSession>, changed_project: bool) {
        if changed_project {
            self.discard_session_only_bindings();
            self.validate();
        }
        let saved = session.filter(|session| session.is_saved_revision());
        for binding in &mut self.bindings {
            match &mut binding.scope {
                Scope::Selected | Scope::Transport(_) => {}
                Scope::CueLevel {
                    project,
                    generation,
                }
                | Scope::Tool {
                    project,
                    generation,
                    ..
                } => {
                    if changed_project {
                        *generation = session
                            .filter(|session| {
                                project_path(session)
                                    .is_some_and(|path| project.as_deref() == Some(path))
                            })
                            .map(|session| session.stamp().generation);
                    } else if let Some(session) = session
                        && *generation == Some(session.stamp().generation)
                        && let Some(path) = project_path(session)
                    {
                        *project = Some(path.to_owned());
                    }
                }
                Scope::Fixed { id, location } => {
                    if changed_project {
                        *id = session.and_then(|session| location.as_ref()?.resolve(session));
                    }
                    if let (Some(session), Some(id)) = (session, *id) {
                        *location = TrackLocation::capture(session, id);
                    }
                }
                Scope::Device {
                    location,
                    target,
                    persistence,
                    hosted_missing,
                } => {
                    if changed_project {
                        *hosted_missing = false;
                        *target = saved.and_then(|session| location.resolve(session));
                        if target.is_none()
                            && let Some(session) =
                                saved.filter(|session| location.belongs_to(session))
                        {
                            location.invalidate(session);
                        }
                    }
                    if let (Some(session), Some(target)) = (session, *target)
                        && (saved.is_some() || *persistence != DevicePersistence::Saved)
                    {
                        if let Some(current) = device::Location::capture(
                            session,
                            target,
                            Some(location.parameter_name()),
                        ) {
                            *persistence = DevicePersistence::for_device(session, &current, target);
                            **location = current;
                        } else {
                            if saved.is_some() {
                                location.invalidate(session);
                            }
                            if *persistence != DevicePersistence::Saved {
                                *persistence = DevicePersistence::Unresolved;
                            }
                        }
                    }
                }
            }
        }
    }

    pub fn observe_hosted(&mut self, session: &ProjectSession, surface: &hosted::Surface<'_>) {
        for binding in &mut self.bindings {
            if let Scope::Device {
                location,
                target: Some(target),
                hosted_missing,
                ..
            } = &mut binding.scope
                && let Some(address) = target.hosted(session)
                && address.device == surface.device
            {
                *hosted_missing = surface
                    .mapped_parameter(address, location.parameter_name())
                    .is_none();
            }
        }
    }

    pub fn bind(
        &mut self,
        source: Port,
        control: Control,
        target: LearnTarget,
        session: &ProjectSession,
        hosted: Option<&hosted::Surfaces<'_>>,
    ) -> Result<(), &'static str> {
        self.bind_source(Source::Midi(&source, control), target, session, hosted)
    }

    pub fn bind_gamepad(
        &mut self,
        control: PadControl,
        target: LearnTarget,
        session: &ProjectSession,
        hosted: Option<&hosted::Surfaces<'_>>,
    ) -> Result<(), &'static str> {
        self.bind_source(Source::Gamepad(control), target, session, hosted)
    }

    fn bind_source(
        &mut self,
        source: Source<'_>,
        target: LearnTarget,
        session: &ProjectSession,
        hosted: Option<&hosted::Surfaces<'_>>,
    ) -> Result<(), &'static str> {
        let (parameter, scope) = match target {
            LearnTarget::Rack(_) => return Err("Select a mute or solo button in the rack."),
            LearnTarget::Session(_) => return Err("Select a launch button in the Session grid."),
            LearnTarget::Master => {
                return Err("Use a MIDI CC or note and save in song to learn Master volume.");
            }
            LearnTarget::Selected(parameter) => (parameter, Scope::Selected),
            LearnTarget::Transport(button) => (Parameter::Transport, Scope::Transport(button)),
            LearnTarget::Tool(pick) => {
                if pick.stamp != session.stamp()
                    || crate::scripting::midi_tool_label(session, &pick.id).is_none()
                {
                    return Err("The tool is no longer available for MIDI Learn.");
                }
                (
                    Parameter::Tool,
                    Scope::Tool {
                        id: pick.id,
                        project: project_path(session).map(str::to_owned),
                        generation: Some(session.stamp().generation),
                    },
                )
            }
            LearnTarget::CueLevel => (
                Parameter::CueLevel,
                Scope::CueLevel {
                    project: project_path(session).map(str::to_owned),
                    generation: Some(session.stamp().generation),
                },
            ),
            LearnTarget::Fixed(id, parameter) => {
                if session.track_index(id).is_none() {
                    return Err("The track is no longer available for MIDI Learn.");
                }
                (
                    parameter,
                    Scope::Fixed {
                        id: Some(id),
                        location: TrackLocation::capture(session, id),
                    },
                )
            }
            LearnTarget::Device(device) | LearnTarget::Hosted(device, _) => {
                let hosted_name = if let LearnTarget::Hosted(_, name) = &target {
                    let parameter = device
                        .hosted(session)
                        .and_then(|address| hosted?.mapped_parameter(address, name))
                        .ok_or("The plug-in parameter is no longer available for MIDI Learn.")?;
                    Some(parameter.name.as_str())
                } else {
                    None
                };
                let location = device::Location::capture(session, device, hosted_name)
                    .ok_or("The device parameter is no longer available for MIDI Learn.")?;
                let persistence = DevicePersistence::for_device(session, &location, device);
                (
                    Parameter::Device,
                    Scope::Device {
                        location: Box::new(location),
                        target: Some(device),
                        persistence,
                        hosted_missing: false,
                    },
                )
            }
        };
        let conflicts = |binding: &Binding| {
            binding.in_project(Some(session))
                && binding.source().is_some_and(|old| match (old, source) {
                    (Source::Midi(old, _), Source::Midi(new, _)) => old == new,
                    (Source::Gamepad(_), Source::Gamepad(_)) => true,
                    _ => false,
                })
                && binding.parameter == parameter
                && match (&binding.scope, &scope) {
                    (Scope::Selected, Scope::Selected)
                    | (Scope::CueLevel { .. }, Scope::CueLevel { .. }) => true,
                    (Scope::Transport(a), Scope::Transport(b)) => a == b,
                    (Scope::Fixed { id: a, .. }, Scope::Fixed { id: b, .. }) => a == b,
                    (Scope::Tool { id: a, .. }, Scope::Tool { id: b, .. }) => a == b,
                    (Scope::Device { target: a, .. }, Scope::Device { target: b, .. }) => a == b,
                    _ => false,
                }
        };
        if let Scope::Device { persistence, .. } = scope
            && persistence != DevicePersistence::Saved
            && self
                .bindings
                .iter()
                .any(|binding| !binding.session_only() && conflicts(binding))
        {
            return Err(match persistence {
                DevicePersistence::NeedsSave => {
                    "Save the project before replacing a saved mapping."
                }
                DevicePersistence::Unresolved => {
                    "MIDI Learn could not replace the saved mapping because the target cannot be uniquely restored."
                }
                DevicePersistence::Saved => unreachable!(),
            });
        }
        self.bindings.retain(|binding| !conflicts(binding));
        let (port, control, gamepad) = match source {
            Source::Midi(port, control) => (Some(port.clone()), Some(control), None),
            Source::Gamepad(control) => (None, None, Some(control)),
        };
        self.bindings.push(Binding {
            port,
            control,
            gamepad,
            parameter,
            scope,
            range: MappingRange::default(),
        });
        Ok(())
    }

    pub fn binding(
        &self,
        port: &Port,
        control: Control,
        session: &ProjectSession,
    ) -> Option<&Binding> {
        self.matching(Source::Midi(port, control), session).next()
    }

    pub fn gamepad_bindings(
        &self,
        control: PadControl,
        selected: Option<TrackId>,
        session: &ProjectSession,
        hosted: Option<&hosted::Surfaces<'_>>,
        song: &SongRoutes,
    ) -> impl Iterator<Item = &Binding> {
        self.active_bindings(Source::Gamepad(control), session, selected)
            .filter(move |binding| {
                binding
                    .destination(session, selected, hosted)
                    .is_none_or(|target| {
                        !binding.overridden(target, Some(control.launch_source()), song)
                    })
            })
    }

    /// The transport button that this computer's own mappings press.
    pub fn transport(
        &self,
        source: Source<'_>,
        edges: (bool, bool),
        session: &ProjectSession,
    ) -> Option<profiles::ProfileAction> {
        self.matching(source, session)
            .find_map(|binding| match binding.scope {
                Scope::Transport(button) if binding.range.presses(edges) => Some(button.action()),
                _ => None,
            })
    }

    fn matching(
        &self,
        source: Source<'_>,
        session: &ProjectSession,
    ) -> impl Iterator<Item = &Binding> {
        self.bindings.iter().filter(move |binding| {
            binding.source() == Some(source) && binding.in_project(Some(session))
        })
    }

    fn active_bindings(
        &self,
        source: Source<'_>,
        session: &ProjectSession,
        selected: Option<TrackId>,
    ) -> impl Iterator<Item = &Binding> {
        self.matching(source, session).filter(move |binding| {
            !matches!(binding.scope, Scope::Selected)
                || !self.matching(source, session).any(|other| {
                    matches!(other.scope, Scope::Fixed { id: Some(id), .. } if Some(id) == selected)
                        && binding.parameter == other.parameter
                })
        })
    }

    pub fn has_target(
        &self,
        port: &Port,
        session: &ProjectSession,
        selected: Option<TrackId>,
        track: TrackId,
        parameter: Parameter,
    ) -> bool {
        self.bindings.iter().any(|binding| {
            binding.belongs_to(port, Some(session))
                && binding.parameter == parameter
                && binding.track(selected) == Some(track)
        })
    }

    #[allow(clippy::too_many_arguments)]
    fn routes<'a>(
        &'a self,
        port: &Port,
        control: Control,
        session: &ProjectSession,
        selected: Option<TrackId>,
        auto_mixer: bool,
        hosted: Option<&hosted::Surfaces<'a>>,
        song: Option<&SongRoutes>,
    ) -> impl Iterator<Item = (Destination<'a>, MappingRange)> {
        let mut bindings = self
            .active_bindings(Source::Midi(port, control), session, selected)
            .peekable();
        let source = control.launch_source();
        let learned = song.and_then(|routes| routes.get(&source?));
        let automatic = selected
            .zip(control.auto_parameter())
            .filter(|&(track, parameter)| {
                auto_mixer
                    && learned.is_none()
                    && bindings.peek().is_none()
                    && !self.has_target(port, session, selected, track, parameter)
            })
            .map(|(track, parameter)| {
                (
                    Destination::Track(track, parameter),
                    MappingRange::default(),
                )
            });
        let local = bindings.filter_map(move |binding| {
            let target = binding.destination(session, selected, hosted)?;
            let overridden = song.is_some_and(|song| binding.overridden(target, source, song));
            (!overridden).then_some((target, binding.range))
        });
        learned
            .into_iter()
            .flatten()
            .filter_map(move |(target, range)| {
                Some((target.song_destination(session, hosted)?, *range))
            })
            .chain(local)
            .chain(automatic)
    }

    pub fn feedback(
        &self,
        port: &Port,
        session: &ProjectSession,
        selected: Option<TrackId>,
        auto_mixer: bool,
        hosted: Option<&hosted::Surfaces<'_>>,
        song: Option<&SongRoutes>,
    ) -> BTreeMap<Control, u16> {
        let mapped = self.bindings.iter().filter_map(|binding| {
            binding
                .belongs_to(port, Some(session))
                .then(|| binding.midi_control())
                .flatten()
        });
        let auto = [7, 10].map(|number| Control {
            kind: Kind::Cc,
            channel: 0,
            number,
        });
        mapped
            .chain(auto)
            .chain(
                song.into_iter()
                    .flat_map(|routes| routes.keys().copied().filter_map(Control::from_launch)),
            )
            .collect::<std::collections::BTreeSet<_>>()
            .into_iter()
            .filter_map(|control| {
                let (target, range) = self
                    .routes(port, control, session, selected, auto_mixer, hosted, song)
                    .next()?;
                let normalized = match target {
                    Destination::Track(track, parameter) => current(session, track, parameter)?,
                    Destination::Master => super::surface::master(session),
                    Destination::CueLevel => cue_level(session),
                    Destination::Hosted(address, parameter) => {
                        hosted?.normalized(address, parameter)?
                    }
                    Destination::Device(target) => target.parameter(session)?.normalized(),
                    Destination::Tool(_) => return None,
                };
                let value = range.unapply(normalized);
                Some((
                    control,
                    u16::from(Signal { control, value }.feedback_value()),
                ))
            })
            .collect()
    }

    #[allow(clippy::too_many_arguments)]
    pub fn apply(
        &self,
        port: &Port,
        signal: Signal,
        session: &ProjectSession,
        selected: Option<TrackId>,
        was_pressed: bool,
        auto_mixer: bool,
        hosted: Option<&hosted::Surfaces<'_>>,
        song: Option<&SongRoutes>,
        edits: &mut Edits,
    ) -> Option<minilab::Movement> {
        let change = ValueChange {
            normalized: signal.value,
            source: signal.control.launch_source(),
            edges: Some((was_pressed, signal.pressed())),
            write_continuous: signal.learnable(),
        };
        let mut display = None;
        for (target, range) in self.routes(
            port,
            signal.control,
            session,
            selected,
            auto_mixer,
            hosted,
            song,
        ) {
            if !apply(target, range, session, change, edits) || !signal.learnable() {
                continue;
            }
            display = Some(match target {
                Destination::Master => minilab::Movement::Mixer(profiles::Target::Master),
                Destination::Track(track, parameter) => {
                    minilab::Movement::Mixer(profiles::Target::Track(track, parameter))
                }
                Destination::CueLevel => minilab::Movement::CueLevel,
                Destination::Device(target) => minilab::Movement::Device(target),
                Destination::Hosted(address, parameter) => minilab::Movement::Hosted {
                    address,
                    name: parameter.name.clone(),
                    before: hosted.and_then(|surface| surface.normalized(address, parameter)),
                    requested: edits
                        .hosted
                        .get(&(address.device.id, address.parameter))
                        .map(|edit| edit.normalized),
                },
                Destination::Tool(_) => continue,
            });
        }
        display
    }

    /// Trigger only learned user-tool mappings while regular controller mapping is paused
    /// (for example while Settings is open, F2327-4).
    pub fn apply_tools(
        &self,
        port: &Port,
        signal: Signal,
        session: &ProjectSession,
        was_pressed: bool,
        edits: &mut Edits,
    ) {
        let change = ValueChange {
            normalized: signal.value,
            source: signal.control.launch_source(),
            edges: Some((was_pressed, signal.pressed())),
            write_continuous: signal.learnable(),
        };
        for (target, range) in self.routes(port, signal.control, session, None, false, None, None) {
            if matches!(target, Destination::Tool(_)) {
                apply(target, range, session, change, edits);
            }
        }
    }
}

#[derive(Clone, Copy)]
pub(super) struct ValueChange {
    pub normalized: f64,
    pub source: Option<LaunchSource>,
    pub edges: Option<(bool, bool)>,
    pub write_continuous: bool,
}

impl Binding {
    pub fn apply(
        &self,
        session: &ProjectSession,
        selected: Option<TrackId>,
        hosted: Option<&hosted::Surfaces<'_>>,
        change: ValueChange,
        edits: &mut Edits,
    ) -> bool {
        self.destination(session, selected, hosted)
            .is_some_and(|target| apply(target, self.range, session, change, edits))
    }

    /// A song mapping to the same control takes the place of this one.
    fn overridden(
        &self,
        target: Destination<'_>,
        source: Option<LaunchSource>,
        song: &SongRoutes,
    ) -> bool {
        song.iter().any(|(input, assignments)| {
            (Some(*input) == source || !matches!(self.scope, Scope::Selected))
                && assignments.iter().any(|(t, _)| target.matches(t))
        })
    }

    fn destination<'a>(
        &'a self,
        session: &ProjectSession,
        selected: Option<TrackId>,
        hosted: Option<&hosted::Surfaces<'a>>,
    ) -> Option<Destination<'a>> {
        match &self.scope {
            Scope::Device {
                target, location, ..
            } => {
                let target = (*target)?;
                if target.is_hosted() {
                    let name = location.parameter_name();
                    let (address, parameter) = target.hosted_parameter(session, hosted?, name)?;
                    Some(Destination::Hosted(address, parameter))
                } else {
                    Some(Destination::Device(target))
                }
            }
            Scope::CueLevel { .. } => Some(Destination::CueLevel),
            Scope::Tool { id, .. } => Some(Destination::Tool(id)),
            // A transport button changes no value in the song.
            Scope::Transport(_) => None,
            _ => Some(Destination::Track(self.track(selected)?, self.parameter)),
        }
    }
}

pub(super) type SongRoutes = BTreeMap<LaunchSource, Vec<(LearnTarget, MappingRange)>>;

impl LearnTarget {
    // A phone sends absolute positions, including returns to the original value
    // while a recording is latched and the song itself has not changed yet.
    pub(super) fn phone_command(&self, session: &ProjectSession, value: f64) -> Option<Command> {
        Some(match *self {
            Self::Fixed(track, param) => param.command(track, value)?,
            Self::Master => Command::SetMasterVolume {
                volume: value * 1.5,
            },
            Self::CueLevel => Command::SetCueVolume {
                value: value * MIDI_CUE_LEVEL_MAX,
            },
            Self::Device(target) => {
                let param = target.parameter(session)?;
                let value = param.value(value);
                target
                    .child_edit(session, value)
                    .unwrap_or(Command::SetDeviceParameter {
                        device: param.id,
                        index: param.index,
                        value,
                    })
            }
            _ => return None,
        })
    }

    /// The control on screen that this target is.
    pub(super) fn control(&self, session: &ProjectSession) -> Option<OnScreen> {
        Some(OnScreen::Known(match self {
            Self::Fixed(track, parameter) => profiles::Target::Track(*track, *parameter),
            Self::Master => profiles::Target::Master,
            Self::Device(target) | Self::Hosted(target, _) => target.control(session)?,
            Self::CueLevel => return Some(OnScreen::CueLevel),
            Self::Transport(button) => return Some(OnScreen::Transport(*button)),
            _ => return None,
        }))
    }

    pub(super) fn from_control(control: OnScreen, session: &ProjectSession) -> Option<Self> {
        let target = match control {
            OnScreen::Known(target) => target,
            OnScreen::CueLevel => return Some(Self::CueLevel),
            OnScreen::Transport(button) => return Some(Self::Transport(button)),
        };
        match target {
            profiles::Target::Track(track, parameter) => Some(Self::Fixed(track, parameter)),
            profiles::Target::Master => Some(Self::Master),
            profiles::Target::Device { id, index } => {
                device::Target::for_control(session, id, index).map(Self::Device)
            }
            profiles::Target::Macro { rack, index } => {
                device::Target::for_macro(session, rack, index).map(Self::Device)
            }
            // The card names the parameter of a plug-in itself. A device in a rack is picked in
            // the list.
            profiles::Target::Send(..)
            | profiles::Target::RackGain(..)
            | profiles::Target::Hosted(_)
            | profiles::Target::Child { .. } => None,
        }
    }

    pub(super) fn song_label(&self, session: &ProjectSession) -> String {
        match self {
            Self::Fixed(track, parameter) => format!(
                "{} · {}",
                track_name(session, *track).unwrap_or("Missing track"),
                parameter.label()
            ),
            Self::Device(target) => device::Location::capture(session, *target, None)
                .map_or_else(|| "Missing target".into(), |location| location.label()),
            Self::Hosted(target, name) => device::Location::capture(session, *target, Some(name))
                .map_or_else(|| "Missing target".into(), |location| location.label()),
            Self::Master => "Master volume".into(),
            Self::CueLevel => Parameter::CueLevel.label().into(),
            Self::Transport(button) => button.label().into(),
            _ => String::new(),
        }
    }

    pub(super) fn apply(
        &self,
        range: MappingRange,
        session: &ProjectSession,
        hosted: Option<&hosted::Surfaces<'_>>,
        change: ValueChange,
        edits: &mut Edits,
    ) -> bool {
        self.song_destination(session, hosted)
            .is_some_and(|target| apply(target, range, session, change, edits))
    }

    fn song_destination<'a>(
        &self,
        session: &ProjectSession,
        hosted: Option<&hosted::Surfaces<'a>>,
    ) -> Option<Destination<'a>> {
        Some(match *self {
            Self::Fixed(t, p) => Destination::Track(t, p),
            Self::Device(d) => Destination::Device(d),
            Self::Hosted(target, ref name) => {
                let (address, parameter) = target.hosted_parameter(session, hosted?, name)?;
                Destination::Hosted(address, parameter)
            }
            Self::CueLevel => Destination::CueLevel,
            Self::Master => Destination::Master,
            _ => return None,
        })
    }
}

impl Destination<'_> {
    fn matches(self, target: &LearnTarget) -> bool {
        match self {
            Self::Track(t, p) => target == &LearnTarget::Fixed(t, p),
            Self::Device(d) => target == &LearnTarget::Device(d),
            Self::CueLevel => target == &LearnTarget::CueLevel,
            Self::Master => target == &LearnTarget::Master,
            Self::Hosted(address, _) => {
                matches!(target, LearnTarget::Hosted(target, _) if target.is_hosted_at(address))
            }
            Self::Tool(_) => false,
        }
    }
}

pub(super) fn apply_pin(
    target: LearnTarget,
    normalized: f64,
    pressed: bool,
    session: &ProjectSession,
    edits: &mut Edits,
) {
    let Some(target) = target.song_destination(session, None) else {
        return;
    };
    apply(
        target,
        MappingRange::default(),
        session,
        ValueChange {
            normalized,
            source: None,
            edges: Some((false, pressed)),
            write_continuous: true,
        },
        edits,
    );
}

fn apply(
    target: Destination<'_>,
    range: MappingRange,
    session: &ProjectSession,
    change: ValueChange,
    edits: &mut Edits,
) -> bool {
    let value = range.apply(change.normalized);
    match target {
        Destination::Master => {
            if change.write_continuous {
                edits.master = Some((super::surface::master(session), value));
            }
        }
        Destination::Hosted(address, _) => {
            if change.write_continuous {
                edits.hosted.insert(
                    (address.device.id, address.parameter),
                    hosted::Edit {
                        address,
                        normalized: value,
                    },
                );
            }
        }
        Destination::Device(target) => {
            let Some(parameter) = target.parameter(session) else {
                return false;
            };
            if change.write_continuous {
                let next = parameter.value(value);
                if let Some(command) = target.child_edit(session, next) {
                    let entry = edits
                        .rack_parameters
                        .iter_mut()
                        .find(|(old, _)| *old == target);
                    let edit = (parameter.current != next).then_some(command);
                    if let Some((_, existing)) = entry {
                        *existing = edit;
                    } else {
                        edits.rack_parameters.push((target, edit));
                    }
                } else {
                    edits
                        .devices
                        .insert((parameter.id, parameter.index), (parameter.current, next));
                }
            }
        }
        Destination::Tool(id) => {
            let Some(source) = change.source else {
                return false;
            };
            let button = match source {
                LaunchSource::Note { .. } => true,
                LaunchSource::Gamepad(id) => ndms_io::gamepad::BUTTON_IDS.contains(&id),
                _ => false,
            };
            if (button && change.edges == Some((false, true)))
                || (!button && change.write_continuous)
            {
                edits.tools.push(tool_learn::Trigger {
                    stamp: session.stamp(),
                    id: id.to_owned(),
                    source,
                    value: (!button).then_some(value),
                });
            }
        }
        Destination::CueLevel => {
            if change.write_continuous {
                edits.cue_level = Some((cue_level(session), value));
            }
        }
        Destination::Track(track, parameter) => {
            let Some(current) = current(session, track, parameter) else {
                return false;
            };
            if parameter.is_button() {
                if change.edges.is_some_and(|edges| range.presses(edges)) {
                    let position = edits
                        .tracks
                        .entry((track, parameter))
                        .or_insert((current, current));
                    position.1 = 1.0 - position.1;
                }
            } else if change.write_continuous {
                edits.tracks.insert((track, parameter), (current, value));
            }
        }
    }
    true
}

#[derive(Clone, Copy)]
enum Destination<'a> {
    Master,
    Track(TrackId, Parameter),
    CueLevel,
    Device(device::Target),
    Hosted(hosted::Address, &'a ndms_plugins::ParameterInfo),
    Tool(&'a str),
}

pub(super) fn current(
    session: &ProjectSession,
    track: TrackId,
    parameter: Parameter,
) -> Option<f64> {
    parameter.value(tracks(session).get(session.track_index(track)?)?)
}

// Nota's MIDI Cue level shares the track/master scaling, while the Cue fader travels to 2.0.
const MIDI_CUE_LEVEL_MAX: f64 = 1.5;

pub(super) fn cue_level(session: &ProjectSession) -> f64 {
    session.document().manifest()["mixer"]["cueVolume"]
        .as_f64()
        .unwrap_or(1.0)
        / MIDI_CUE_LEVEL_MAX
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct FaderGesture {
    pub strip: usize,
    pub touch: u64,
    pub previous: Option<Stamp>,
}

pub(crate) struct ControlEdit {
    pub(super) command: Command,
    pub(super) gesture: Option<FaderGesture>,
    pub(super) companion: bool,
}

struct SurfaceVolume {
    track: Option<TrackId>,
    gesture: Option<FaderGesture>,
    before: f64,
    value: f64,
}

#[derive(Default)]
pub(super) struct Edits {
    latched: Vec<(AutomationTarget, f64)>,
    surface_volume: Vec<SurfaceVolume>,
    pub tracks: BTreeMap<(TrackId, Parameter), (f64, f64)>,
    pub master: Option<(f64, f64)>,
    pub cue_level: Option<(f64, f64)>,
    pub devices: BTreeMap<(DeviceId, usize), (f64, f64)>,
    pub macros: BTreeMap<(DeviceId, usize), (f64, f64)>,
    children: Vec<(RackChild, usize, (f64, f64))>,
    pub sends: BTreeMap<(TrackId, u8), (f64, f64)>,
    pub hosted: BTreeMap<(DeviceId, u32), hosted::Edit>,
    pub launches: Vec<super::session_launch::Edge>,
    pub tools: Vec<tool_learn::Trigger>,
    pub launch_mappings: Vec<Command>,
    pub rack_mix: BTreeMap<super::rack_learn::Target, (bool, bool)>,
    /// Rack volume and chain gain on the fader's travel, 0 to 1.
    pub rack_gains: BTreeMap<(DeviceId, Option<usize>), (f64, f64)>,
    pub song_mappings: Vec<Command>,
    /// A learned transport button that a gamepad pressed.
    pub transport: Option<profiles::ProfileAction>,
    rack_parameters: Vec<(device::Target, Option<Command>)>,
}

impl Edits {
    pub fn read_latches(&mut self, ctx: &Context, session: Option<&ProjectSession>) {
        self.latched = session.map_or_else(Vec::new, |session| {
            crate::record::parameters::read_latches(ctx, session.stamp())
        });
    }

    pub fn latched_value(&self, target: AutomationTarget) -> Option<f64> {
        self.latched
            .iter()
            .find_map(|&(held, value)| (held == target).then_some(value))
    }

    pub(super) fn child(&self, child: RackChild, index: usize) -> Option<(f64, f64)> {
        let mut edits = self.children.iter();
        edits.find_map(|&(known, i, values)| (known == child && i == index).then_some(values))
    }

    /// The value before and after this poll for a device inside a rack.
    pub(super) fn child_mut(
        &mut self,
        child: RackChild,
        index: usize,
        value: f64,
    ) -> &mut (f64, f64) {
        let mut edits = self.children.iter();
        let at = edits.position(|&(known, i, _)| known == child && i == index);
        let at = at.unwrap_or_else(|| {
            self.children.push((child, index, (value, value)));
            self.children.len() - 1
        });
        &mut self.children[at].2
    }

    pub(super) fn surface_volume(
        &mut self,
        track: Option<TrackId>,
        gesture: Option<FaderGesture>,
        base: f64,
    ) -> &mut f64 {
        let target = track.map_or(AutomationTarget::MasterVolume, |track| {
            AutomationTarget::Volume { track }
        });
        let last = self
            .surface_volume
            .iter()
            .rposition(|edit| edit.track == track);
        if let Some(index) = last
            && self.surface_volume[index].gesture == gesture
        {
            return &mut self.surface_volume[index].value;
        }
        let latched = self.latched_value(target).map(|value| value / 1.5);
        let before = if let (Some(gesture), Some(latched)) = (gesture, latched) {
            // A knob can't advance the last physical sample of a held automation writer.
            self.surface_volume
                .iter()
                .rev()
                .find_map(|edit| {
                    (edit.track == track && edit.gesture == Some(gesture)).then_some(edit.value)
                })
                .unwrap_or(latched)
        } else {
            last.map_or(latched.unwrap_or(base), |index| {
                self.surface_volume[index].value
            })
        };
        let index = self.surface_volume.len();
        self.surface_volume.push(SurfaceVolume {
            track,
            gesture,
            before,
            value: before,
        });
        &mut self.surface_volume[index].value
    }

    #[cfg(test)]
    pub fn commands(self) -> Vec<Command> {
        self.commands_for(None)
    }

    pub fn commands_for(self, session: Option<&ProjectSession>) -> Vec<Command> {
        self.control_edits(session, false)
            .into_iter()
            .map(|edit| edit.command)
            .collect()
    }

    pub(super) fn control_edits(
        self,
        session: Option<&ProjectSession>,
        companion: bool,
    ) -> Vec<ControlEdit> {
        let latched = &self.latched;
        let should_send = |command: &Command, old: f64, new: f64| {
            if !latched.is_empty()
                && let Some((target, value)) =
                    session.and_then(|session| session.recordable_parameter(command))
                && let Some((_, previous)) = latched.iter().find(|(held, _)| *held == target)
            {
                return (previous - value).abs() > f64::EPSILON;
            }
            (old - new).abs() > f64::EPSILON
        };
        self.tracks
            .into_iter()
            .filter_map(|((track, parameter), (old, new))| {
                let command = parameter.command(track, new)?;
                should_send(&command, old, new).then_some(command)
            })
            .chain(
                self.devices
                    .into_iter()
                    .filter_map(|((device, index), (old, value))| {
                        let command = Command::SetDeviceParameter {
                            device,
                            index,
                            value,
                        };
                        should_send(&command, old, value).then_some(command)
                    }),
            )
            .chain(
                self.macros
                    .into_iter()
                    .filter(|(_, (old, new))| (old - new).abs() > f64::EPSILON)
                    .map(|((rack, index), (_, value))| Command::EditRack {
                        rack,
                        edit: ndms_session::RackEdit::SetMacro {
                            index,
                            value: Some(value),
                            name: None,
                        },
                    }),
            )
            .chain(
                self.children
                    .into_iter()
                    .filter(|(_, _, (old, new))| (old - new).abs() > f64::EPSILON)
                    .map(|(child, index, (_, value))| Command::EditRack {
                        rack: child.rack,
                        edit: ndms_session::RackEdit::SetDeviceParameter {
                            chain: child.chain,
                            kind: child.stage,
                            slot: child.slot,
                            index,
                            value,
                        },
                    }),
            )
            .chain(
                self.sends
                    .into_iter()
                    .filter_map(|((track, bus), (old, value))| {
                        (old != value).then_some(Command::SetSend { track, bus, value })
                    }),
            )
            .chain(self.launch_mappings)
            .chain(self.song_mappings)
            .chain(
                self.rack_parameters
                    .into_iter()
                    .filter_map(|(_, edit)| edit),
            )
            .chain(
                self.rack_mix
                    .into_iter()
                    .filter(|(_, (old, new))| old != new)
                    .map(|(target, (_, new))| target.mix(new)),
            )
            .chain(
                self.rack_gains
                    .into_iter()
                    .filter(|(_, (old, new))| (old - new).abs() > f64::EPSILON)
                    .map(|((rack, chain), (_, new))| device::rack_gain(rack, chain, new)),
            )
            .chain(
                self.cue_level
                    .filter(|(old, new)| (old - new).abs() > f64::EPSILON)
                    .map(|(_, new)| Command::SetCueVolume {
                        value: new * MIDI_CUE_LEVEL_MAX,
                    }),
            )
            .chain(self.master.and_then(|(old, new)| {
                let command = Command::SetMasterVolume { volume: new * 1.5 };
                should_send(&command, old, new).then_some(command)
            }))
            .map(|command| ControlEdit {
                command,
                gesture: None,
                companion,
            })
            .chain(self.surface_volume.into_iter().filter_map(|edit| {
                let value = edit.value * 1.5;
                let command = edit
                    .track
                    .map_or(Command::SetMasterVolume { volume: value }, |track| {
                        Command::SetVolume { track, value }
                    });
                ((edit.value - edit.before).abs() > f64::EPSILON).then_some(ControlEdit {
                    command,
                    gesture: edit.gesture,
                    companion,
                })
            }))
            .collect()
    }
}
