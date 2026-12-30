// SPDX-License-Identifier: AGPL-3.0-only
// Gamepad learning adapted from Nota DAW. Copyright (c) 2026 Nota DAW Team and contributors.

use std::collections::{BTreeMap, BTreeSet};

use ndms_io::gamepad::{
    AXES, BUTTON_IDS, ButtonEdge, DPAD_DOWN, DPAD_LEFT, DPAD_RIGHT, DPAD_UP, Event, PadId, Poll,
    STICK_AXES,
};
use ndms_session::{LaunchMapping, LaunchSource, ProjectSession, TrackId};
use serde::{Deserialize, Serialize};

use crate::playback::MappedSource;

use super::{
    GamepadActivity,
    controller::song::Song,
    hosted,
    mapping::{Binding, Edits, LearnTarget, MappingRange, Preferences, Source, ValueChange},
    rack_learn, session_launch,
};

const AXIS_LEARN_THRESHOLD: i32 = 24;

#[derive(Clone, Copy, Debug, Deserialize, Eq, Ord, PartialEq, PartialOrd, Serialize)]
pub(super) enum PadControl {
    Button(i32),
    Axis(u8),
}

impl PadControl {
    pub fn launch_source(self) -> LaunchSource {
        LaunchSource::Gamepad(match self {
            Self::Button(id) => id,
            Self::Axis(index) => -2000 - i32::from(index),
        })
    }

    pub fn is_valid(self) -> bool {
        match self {
            Self::Button(button) => BUTTON_IDS.contains(&button),
            Self::Axis(axis) => usize::from(axis) < AXES,
        }
    }

    pub fn label(self) -> String {
        match self {
            Self::Button(DPAD_UP) => "D-pad ↑".into(),
            Self::Button(DPAD_DOWN) => "D-pad ↓".into(),
            Self::Button(DPAD_LEFT) => "D-pad ←".into(),
            Self::Button(DPAD_RIGHT) => "D-pad →".into(),
            Self::Button(button) => format!("Button {button}"),
            Self::Axis(axis) => [
                "Left stick X",
                "Left stick Y",
                "Right stick X",
                "Right stick Y",
                "Left trigger travel",
                "Right trigger travel",
            ]
            .get(usize::from(axis))
            .unwrap_or(&"Unknown axis")
            .to_string(),
        }
    }
}

struct AxisMove {
    pad: PadId,
    control: PadControl,
    from_rest: bool,
    deliberate: bool,
    change: ValueChange,
}

impl AxisMove {
    fn new(pad: PadId, axis: usize, before: i32, value: i32) -> Self {
        let stick = axis < STICK_AXES;
        let rest = if stick { 64 } else { 0 };
        let pressed = |value| value >= if stick { 65 } else { 64 };
        let control = PadControl::Axis(axis as u8);
        Self {
            pad,
            control,
            from_rest: before == rest,
            deliberate: (value - rest).abs() >= AXIS_LEARN_THRESHOLD,
            change: ValueChange {
                normalized: f64::from(value) / 127.0,
                source: Some(control.launch_source()),
                edges: Some((pressed(before), pressed(value))),
                write_continuous: true,
            },
        }
    }
}

pub(super) fn source_label(source: LaunchSource) -> String {
    match source {
        LaunchSource::Phone { number, .. } => match number {
            20 => "Remote · XY X".into(),
            21 => "Remote · XY Y".into(),
            30 => "Remote · Tilt X".into(),
            31 => "Remote · Tilt Y".into(),
            _ => format!("Remote · Macro {number}"),
        },
        LaunchSource::Gamepad(id @ -2005..=-2000) => {
            format!("Gamepad · {}", PadControl::Axis((-2000 - id) as u8).label())
        }
        LaunchSource::Gamepad(id) => format!("Gamepad · {}", PadControl::Button(id).label()),
        LaunchSource::Note { channel, number } => format!("Note {number} · Ch {}", channel + 1),
        LaunchSource::Cc { channel, number } => format!("CC {number} · Ch {}", channel + 1),
    }
}

struct Hold {
    control: PadControl,
    pads: BTreeSet<PadId>,
    bindings: Vec<Binding>,
    song: Vec<(LearnTarget, MappingRange)>,
    selected: Option<TrackId>,
}

#[derive(Default)]
pub(super) struct State {
    axes: BTreeMap<PadId, [i32; AXES]>,
    holds: BTreeMap<PadControl, Hold>,
    generation: Option<u64>,
    receiving: bool,
    transport_receiving: bool,
    launch_receiving: bool,
    launch_holds: session_launch::Holds<(PadId, PadControl)>,
}

impl State {
    pub fn connected(&self) -> bool {
        !self.axes.is_empty()
    }

    pub fn has_input_state(&self) -> bool {
        self.connected() || !self.holds.is_empty()
    }

    pub fn launch_active(&self, id: PadId) -> bool {
        self.launch_receiving && self.axes.contains_key(&id)
    }

    pub fn frame(
        &mut self,
        poll: &Poll,
        routing: Routing<'_>,
        launch: Option<session_launch::Routing<'_>>,
        mut learner: Learner<'_>,
        activity: &mut GamepadActivity,
    ) -> Edits {
        let generation = routing.session.map(|session| session.stamp().generation);
        if self.generation != generation {
            self.holds.clear();
            self.launch_holds.clear();
            self.launch_receiving = false;
            self.axes.clear();
            self.receiving = false;
            self.transport_receiving = false;
            self.generation = generation;
        }
        let mapping = routing.editing || routing.writing_parameters;
        let receiving = routing.receiving && mapping && !poll.overrun;
        let was_receiving = std::mem::replace(&mut self.receiving, receiving);
        let receiving = receiving && was_receiving;
        // A take refuses edits, but Stop and Record still act on it.
        let listening = routing.receiving && !poll.overrun;
        let transport_receiving =
            std::mem::replace(&mut self.transport_receiving, listening) && listening;
        let launch_enabled = routing.receiving
            && !poll.overrun
            && launch.is_some_and(|launch| launch.editing || !launch.recording.is_empty());
        let launch_receiving =
            std::mem::replace(&mut self.launch_receiving, launch_enabled) && launch_enabled;
        let attached = |id| poll.devices.iter().any(|pad| pad.id == id);
        if poll.overrun {
            self.axes.clear();
        }
        self.axes.retain(|pad, _| attached(*pad));
        let mut axes = Vec::new();
        for pad in &poll.devices {
            let latest = self.axes.entry(pad.id).or_insert(pad.axes);
            if poll.sampled_at.is_some() {
                let previous = std::mem::replace(latest, pad.axes);
                for (axis, (before, value)) in previous.into_iter().zip(pad.axes).enumerate() {
                    if before != value {
                        axes.push(AxisMove::new(pad.id, axis, before, value));
                    }
                }
            }
        }

        let mut edits = Edits::default();
        let Some(session) = routing.session else {
            return edits;
        };
        if let Some(launch) = launch {
            self.launch_holds.release(
                launch,
                |(pad, _), _| !launch_receiving || !attached(pad),
                &mut edits.launches,
            );
        }
        for hold in self.holds.values_mut() {
            hold.pads.retain(|&id| attached(id) && receiving);
        }
        if mapping {
            self.holds.retain(|_, hold| {
                if hold.pads.is_empty() {
                    routing.write_button(hold, false, false, &mut edits);
                    false
                } else {
                    true
                }
            });
        }

        for event in &poll.events {
            let Event::Button(edge) = *event else {
                continue;
            };
            let control = PadControl::Button(edge.button);
            let source = MappedSource::Gamepad(edge.pad);
            if !edge.pressed {
                if transport_receiving && attached(edge.pad) {
                    learner.press_transport(control, (true, false), session, &mut edits);
                }
                if receiving && mapping && attached(edge.pad) {
                    rack_learn::apply(
                        learner.rack_mappings,
                        control.launch_source(),
                        (true, false),
                        &mut edits,
                    );
                }
                if launch_receiving
                    && attached(edge.pad)
                    && let Some(launch) = launch
                {
                    self.launch_holds.edge(
                        launch,
                        ((edge.pad, control), source, control.launch_source()),
                        (true, false),
                        u16::MAX,
                        false,
                        &mut edits.launches,
                    );
                }
                if receiving
                    && let Some(hold) = self.holds.get_mut(&control)
                    && hold.pads.remove(&edge.pad)
                    && hold.pads.is_empty()
                {
                    routing.write_button(hold, false, true, &mut edits);
                    self.holds.remove(&control);
                }
                continue;
            }

            let initial = poll
                .devices
                .iter()
                .find(|pad| pad.id == edge.pad)
                .is_none_or(|pad| pad.connected_at == edge.host_time);
            let live = receiving && !initial;
            let captured = live
                && routing.editing
                && edge.host_time >= learner.since
                && learner.bind(control, session, routing.surface, &mut edits);
            if let Some(launch) = launch.filter(|_| launch_receiving && !initial)
                && self.launch_holds.edge(
                    launch,
                    ((edge.pad, control), source, control.launch_source()),
                    (false, true),
                    u16::MAX,
                    captured,
                    &mut edits.launches,
                )
                && let Some((target, _)) = launch
                    .mappings
                    .iter()
                    .find(|(_, mapping)| mapping.source == control.launch_source())
            {
                activity.buttons.insert(
                    (edge.pad, edge.button),
                    session_launch::label(session, *target),
                );
            }
            if live && mapping && !captured {
                rack_learn::apply(
                    learner.rack_mappings,
                    control.launch_source(),
                    (false, true),
                    &mut edits,
                );
            }
            if let Some(label) = rack_label(session, learner.rack_mappings, control) {
                activity.buttons.insert((edge.pad, edge.button), label);
            }
            if captured && let Some(label) = learned_rack_label(session, edits.song_mappings.last())
            {
                activity.buttons.insert((edge.pad, edge.button), label);
            }
            if transport_receiving && !initial && !captured {
                learner.press_transport(control, (false, true), session, &mut edits);
            }
            let (song, bindings) = learner.assigned(control, &routing, session);
            let label = song
                .first()
                .map(|(target, _)| target.song_label(session))
                .or_else(|| Some(bindings.first()?.label(Some(session))));
            if let Some(label) = label {
                activity.buttons.insert((edge.pad, edge.button), label);
                if live && !captured {
                    self.press(edge, control, (song, bindings), &routing, &mut edits);
                }
            } else if captured {
                activity
                    .buttons
                    .entry((edge.pad, edge.button))
                    .or_insert_with(|| control.label());
            }
        }

        let learned_axis = poll
            .sampled_at
            .filter(|&time| receiving && routing.editing && time >= learner.since)
            .and_then(|_| axes.iter().find(|axis| axis.deliberate))
            .filter(|axis| learner.bind(axis.control, session, routing.surface, &mut edits));
        for axis in &axes {
            let captured = learned_axis
                .is_some_and(|learned| learned.pad == axis.pad && learned.control == axis.control);
            if let Some(launch) = launch.filter(|_| launch_receiving)
                && let Some(edges) = axis.change.edges
                && self.launch_holds.edge(
                    launch,
                    (
                        (axis.pad, axis.control),
                        MappedSource::Gamepad(axis.pad),
                        axis.control.launch_source(),
                    ),
                    edges,
                    u16::MAX,
                    captured,
                    &mut edits.launches,
                )
                && (captured || axis.from_rest)
                && let Some((target, _)) = launch
                    .mappings
                    .iter()
                    .find(|(_, mapping)| mapping.source == axis.control.launch_source())
            {
                activity
                    .axes
                    .insert(axis.pad, session_launch::label(session, *target));
            }
            if captured
                && let Some(ndms_session::Command::SetSessionLaunchMapping { target, .. }) =
                    edits.launch_mappings.last()
            {
                activity
                    .axes
                    .insert(axis.pad, session_launch::label(session, *target));
            }
            if receiving
                && mapping
                && !captured
                && let Some(edges) = axis.change.edges
            {
                rack_learn::apply(
                    learner.rack_mappings,
                    axis.control.launch_source(),
                    edges,
                    &mut edits,
                );
            }
            if (captured || axis.from_rest)
                && let Some(label) = rack_label(session, learner.rack_mappings, axis.control)
            {
                activity.axes.insert(axis.pad, label);
            }
            if captured && let Some(label) = learned_rack_label(session, edits.song_mappings.last())
            {
                activity.axes.insert(axis.pad, label);
            }
            if transport_receiving
                && !captured
                && let Some(edges) = axis.change.edges
            {
                learner.press_transport(axis.control, edges, session, &mut edits);
            }
            if captured {
                activity
                    .axes
                    .entry(axis.pad)
                    .or_insert_with(|| axis.control.label());
            }
            let (song, bindings) = learner.assigned(axis.control, &routing, session);
            for (target, range) in song {
                if receiving && !captured {
                    target.apply(range, session, routing.surface, axis.change, &mut edits);
                }
                if captured || axis.from_rest {
                    activity.axes.insert(axis.pad, target.song_label(session));
                }
            }
            for binding in bindings {
                if receiving && !captured {
                    binding.apply(
                        session,
                        routing.selected,
                        routing.surface,
                        axis.change,
                        &mut edits,
                    );
                }
                if captured || axis.from_rest {
                    activity.axes.insert(axis.pad, binding.label(Some(session)));
                }
            }
        }
        edits
    }

    fn press(
        &mut self,
        edge: ButtonEdge,
        control: PadControl,
        (song, bindings): (Vec<(LearnTarget, MappingRange)>, Vec<Binding>),
        routing: &Routing<'_>,
        edits: &mut Edits,
    ) {
        if let Some(hold) = self.holds.get_mut(&control) {
            hold.pads.insert(edge.pad);
        } else {
            let hold = Hold {
                pads: BTreeSet::from([edge.pad]),
                bindings,
                song,
                control,
                selected: routing.selected,
            };
            if routing.write_button(&hold, true, true, edits) {
                self.holds.insert(control, hold);
            }
        }
    }
}

#[derive(Clone, Copy)]
pub(super) struct Routing<'a> {
    pub session: Option<&'a ProjectSession>,
    pub selected: Option<TrackId>,
    pub surface: Option<&'a hosted::Surfaces<'a>>,
    pub editing: bool,
    pub writing_parameters: bool,
    pub receiving: bool,
}

impl Routing<'_> {
    fn write_button(
        &self,
        hold: &Hold,
        pressed: bool,
        physical_edge: bool,
        edits: &mut Edits,
    ) -> bool {
        self.session.is_some_and(|session| {
            let change = ValueChange {
                normalized: if pressed { 1.0 } else { 0.0 },
                source: Some(hold.control.launch_source()),
                edges: physical_edge.then_some((!pressed, pressed)),
                write_continuous: true,
            };
            let mut applied = false;
            for (target, range) in &hold.song {
                applied |= target.apply(*range, session, self.surface, change, edits);
            }
            for binding in &hold.bindings {
                applied |= binding.apply(session, hold.selected, self.surface, change, edits);
            }
            applied
        })
    }
}

pub(super) struct Learner<'a> {
    pub rack_mappings: &'a rack_learn::Mappings,
    pub preferences: &'a mut Preferences,
    pub song: &'a mut Song,
    pub learn_in_song: bool,
    pub pending: &'a mut Option<LearnTarget>,
    pub error: &'a mut Option<&'static str>,
    pub since: u64,
}

impl Learner<'_> {
    /// The song's targets for a control, then this computer's mappings the song leaves alone.
    fn assigned(
        &self,
        control: PadControl,
        routing: &Routing<'_>,
        session: &ProjectSession,
    ) -> (Vec<(LearnTarget, MappingRange)>, Vec<Binding>) {
        let bindings = self.preferences.gamepad_bindings(
            control,
            routing.selected,
            session,
            routing.surface,
            &self.song.routes,
        );
        (
            self.song.assigned(control.launch_source()).to_vec(),
            bindings.cloned().collect(),
        )
    }

    fn press_transport(
        &self,
        control: PadControl,
        edges: (bool, bool),
        session: &ProjectSession,
        edits: &mut Edits,
    ) {
        let pressed = self
            .song
            .transport(control.launch_source(), edges)
            .or_else(|| {
                self.preferences
                    .transport(Source::Gamepad(control), edges, session)
            });
        edits.transport = pressed.or(edits.transport);
    }

    fn bind(
        &mut self,
        control: PadControl,
        session: &ProjectSession,
        surface: Option<&hosted::Surfaces<'_>>,
        edits: &mut Edits,
    ) -> bool {
        let Some(target) = self.pending.take() else {
            return false;
        };
        let result = match target {
            LearnTarget::Rack(pick) => pick
                .bind(session, control.launch_source())
                .map(|command| edits.song_mappings.push(command)),
            LearnTarget::Session(learn) => session_launch::learn_command(
                learn,
                LaunchMapping::new(control.launch_source()),
                session,
            )
            .map(|command| edits.launch_mappings.push(command)),
            LearnTarget::Fixed(..)
            | LearnTarget::Device(_)
            | LearnTarget::Hosted(..)
            | LearnTarget::Master
            | LearnTarget::CueLevel
            | LearnTarget::Transport(_)
                if self.learn_in_song =>
            {
                self.song
                    .learn(session, control.launch_source(), target, surface)
                    .map(|command| edits.song_mappings.push(command))
            }
            _ => self
                .preferences
                .bind_gamepad(control, target, session, surface),
        };
        *self.error = result.err();
        true
    }
}

fn rack_label(
    session: &ProjectSession,
    mappings: &[rack_learn::Mapping],
    control: PadControl,
) -> Option<String> {
    mappings
        .iter()
        .find(|entry| entry.binding.source == control.launch_source())
        .map(|entry| entry.target.label(session, entry.track))
}

fn learned_rack_label(
    session: &ProjectSession,
    command: Option<&ndms_session::Command>,
) -> Option<String> {
    let ndms_session::Command::EditRack {
        rack,
        edit:
            ndms_session::RackEdit::SetChainMidiMapping {
                chain,
                solo,
                mapping: Some(_),
            },
    } = command?
    else {
        return None;
    };
    let tracks = super::mapping::tracks(session).len();
    let track = (0..tracks).find_map(|index| {
        let track = session.track_id(index)?;
        [
            ndms_session::DeviceKind::Instrument,
            ndms_session::DeviceKind::Audio,
            ndms_session::DeviceKind::Midi,
        ]
        .into_iter()
        .any(|kind| {
            (0..)
                .map_while(|slot| session.device_id(track, kind, slot))
                .any(|id| id == *rack)
        })
        .then_some(track)
    })?;
    Some(
        rack_learn::Target {
            rack: *rack,
            chain: *chain,
            solo: *solo,
        }
        .label(session, track),
    )
}
