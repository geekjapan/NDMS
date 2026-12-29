// SPDX-License-Identifier: AGPL-3.0-only
// Gamepad learning adapted from Nota DAW. Copyright (c) 2026 Nota DAW Team and contributors.

use std::collections::{BTreeMap, BTreeSet};

use ndms_io::{
    gamepad::{
        AXES, BUTTON_IDS, ButtonEdge, DPAD_DOWN, DPAD_LEFT, DPAD_RIGHT, DPAD_UP, Event, PadId,
        Poll, STICK_AXES,
    },
    midi_host_delta_frames,
};
use ndms_session::{LaunchMapping, LaunchSource, ProjectSession, TrackId};
use serde::{Deserialize, Serialize};

use crate::playback::MappedSource;

use super::{
    GamepadActivity, hosted,
    mapping::{Binding, Edits, LearnTarget, Preferences, ValueChange},
    rack_learn, session_launch,
};

const AXIS_LEARN_THRESHOLD: i32 = 24;
const AXIS_REST_TOLERANCE: i32 = 4;
const AXIS_SETTLE_MS: i64 = 40;

#[derive(Clone, Copy, Debug, Deserialize, Eq, Ord, PartialEq, PartialOrd, Serialize)]
pub(super) enum PadControl {
    Button(i32),
    Axis(u8),
}

impl PadControl {
    fn launch_source(self) -> LaunchSource {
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

#[derive(Clone, Copy)]
enum Settle {
    Moving,
    Settling(u64),
    Ready,
}

struct AxisState {
    value: i32,
    settle: Settle,
}

impl AxisState {
    fn new(value: i32) -> Self {
        Self {
            value,
            settle: Settle::Moving,
        }
    }

    fn rest(axis: usize) -> i32 {
        if axis < STICK_AXES { 64 } else { 0 }
    }

    fn observe(&mut self, pad: PadId, axis: usize, value: i32, time: u64) -> Option<AxisMove> {
        let rest = Self::rest(axis);
        let distance = (value - rest).abs();
        let deliberate = distance >= AXIS_LEARN_THRESHOLD && matches!(self.settle, Settle::Ready);
        self.settle = match self.settle {
            _ if distance >= AXIS_LEARN_THRESHOLD => Settle::Moving,
            Settle::Moving if distance <= AXIS_REST_TOLERANCE => Settle::Settling(time),
            Settle::Settling(_) if distance > AXIS_REST_TOLERANCE => Settle::Moving,
            Settle::Settling(since)
                if midi_host_delta_frames(since, time, 1_000)
                    .is_ok_and(|elapsed| elapsed >= AXIS_SETTLE_MS) =>
            {
                Settle::Ready
            }
            phase => phase,
        };
        let before = std::mem::replace(&mut self.value, value);
        // A centred stick rounds up to 64; that is its released position.
        let pressed = |value| value >= if axis < STICK_AXES { 65 } else { 64 };
        (before != value).then_some(AxisMove {
            pad,
            control: PadControl::Axis(axis as u8),
            from_rest: (before - rest).abs() <= AXIS_REST_TOLERANCE
                && distance > AXIS_REST_TOLERANCE,
            distance,
            deliberate,
            change: ValueChange {
                normalized: f64::from(value) / 127.0,
                source: Some(PadControl::Axis(axis as u8).launch_source()),
                edges: Some((pressed(before), pressed(value))),
                write_continuous: true,
            },
        })
    }
}

struct AxisMove {
    pad: PadId,
    control: PadControl,
    from_rest: bool,
    distance: i32,
    deliberate: bool,
    change: ValueChange,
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
    selected: Option<TrackId>,
}

#[derive(Default)]
pub(super) struct State {
    axes: BTreeMap<PadId, [AxisState; AXES]>,
    holds: BTreeMap<PadControl, Hold>,
    generation: Option<u64>,
    receiving: bool,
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

    pub fn start_learning(&mut self) {
        for axes in self.axes.values_mut() {
            for (axis, state) in axes.iter_mut().enumerate() {
                if (state.value - AxisState::rest(axis)).abs() > AXIS_REST_TOLERANCE {
                    state.settle = Settle::Moving;
                }
            }
        }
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
            self.generation = generation;
        }
        let mapping = routing.editing || routing.writing_parameters;
        let receiving = routing.receiving && mapping && !poll.overrun;
        let was_receiving = std::mem::replace(&mut self.receiving, receiving);
        let receiving = receiving && was_receiving;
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
            let latest = self
                .axes
                .entry(pad.id)
                .or_insert_with(|| pad.axes.map(AxisState::new));
            if let Some(time) = poll.sampled_at {
                axes.extend(
                    latest.iter_mut().zip(pad.axes).enumerate().filter_map(
                        |(axis, (state, value))| state.observe(pad.id, axis, value, time),
                    ),
                );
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
            let mut bindings = learner
                .preferences
                .gamepad_bindings(control, routing.selected, session)
                .peekable();
            if let Some(binding) = bindings.peek() {
                activity
                    .buttons
                    .insert((edge.pad, edge.button), binding.label(Some(session)));
                if live && !captured {
                    self.press(edge, control, bindings, &routing, &mut edits);
                }
            } else if captured {
                activity
                    .buttons
                    .insert((edge.pad, edge.button), control.label());
            }
        }

        let learned_axis = poll
            .sampled_at
            .filter(|&time| receiving && routing.editing && time >= learner.since)
            .and_then(|_| {
                axes.iter()
                    .filter(|axis| axis.deliberate)
                    .max_by_key(|axis| axis.distance)
            })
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
            for binding in
                learner
                    .preferences
                    .gamepad_bindings(axis.control, routing.selected, session)
            {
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

    fn press<'a>(
        &mut self,
        edge: ButtonEdge,
        control: PadControl,
        bindings: impl Iterator<Item = &'a Binding>,
        routing: &Routing<'_>,
        edits: &mut Edits,
    ) {
        if let Some(hold) = self.holds.get_mut(&control) {
            hold.pads.insert(edge.pad);
        } else {
            let hold = Hold {
                pads: BTreeSet::from([edge.pad]),
                bindings: bindings.cloned().collect(),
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
    pub surface: Option<&'a hosted::Surface<'a>>,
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
            let mut applied = false;
            for binding in &hold.bindings {
                applied |= binding.apply(
                    session,
                    hold.selected,
                    self.surface,
                    ValueChange {
                        normalized: if pressed { 1.0 } else { 0.0 },
                        source: Some(hold.control.launch_source()),
                        edges: physical_edge.then_some((!pressed, pressed)),
                        write_continuous: true,
                    },
                    edits,
                );
            }
            applied
        })
    }
}

pub(super) struct Learner<'a> {
    pub rack_mappings: &'a rack_learn::Mappings,
    pub preferences: &'a mut Preferences,
    pub pending: &'a mut Option<LearnTarget>,
    pub error: &'a mut Option<&'static str>,
    pub since: u64,
}

impl Learner<'_> {
    fn bind(
        &mut self,
        control: PadControl,
        session: &ProjectSession,
        surface: Option<&hosted::Surface<'_>>,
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
            _ => self
                .preferences
                .bind_gamepad(control, target, session, surface),
        };
        *self.error = result.err();
        true
    }
}
