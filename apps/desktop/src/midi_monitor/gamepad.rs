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
use ndms_session::{ProjectSession, TrackId};
use serde::{Deserialize, Serialize};

use super::{
    GamepadActivity, hosted,
    mapping::{Binding, Edits, LearnTarget, Preferences, ValueChange},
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

struct Hold {
    pads: BTreeSet<PadId>,
    binding: Binding,
    selected: Option<TrackId>,
}

#[derive(Default)]
pub(super) struct State {
    axes: BTreeMap<PadId, [AxisState; AXES]>,
    holds: BTreeMap<PadControl, Hold>,
    generation: Option<u64>,
    receiving: bool,
}

impl State {
    pub fn connected(&self) -> bool {
        !self.axes.is_empty()
    }

    pub fn has_input_state(&self) -> bool {
        self.connected() || !self.holds.is_empty()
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
        mut learner: Learner<'_>,
        activity: &mut GamepadActivity,
    ) -> Edits {
        let generation = routing.session.map(|session| session.stamp().generation);
        if self.generation != generation {
            self.holds.clear();
            self.axes.clear();
            self.receiving = false;
            self.generation = generation;
        }
        let receiving = routing.receiving && routing.editing && !poll.overrun;
        let was_receiving = std::mem::replace(&mut self.receiving, receiving);
        let receiving = receiving && was_receiving;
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
        for hold in self.holds.values_mut() {
            hold.pads.retain(|&id| attached(id) && receiving);
        }
        if routing.editing {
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
            if !edge.pressed {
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
                && edge.host_time >= learner.since
                && learner.bind(control, session, routing.surface);
            if let Some(binding) = learner.preferences.gamepad_binding(control, session) {
                activity
                    .buttons
                    .insert((edge.pad, edge.button), binding.label(Some(session)));
                if live && !captured {
                    self.press(edge, control, binding, &routing, &mut edits);
                }
            } else if captured {
                activity
                    .buttons
                    .insert((edge.pad, edge.button), control.label());
            }
        }

        let learned_axis = poll
            .sampled_at
            .filter(|&time| receiving && time >= learner.since)
            .and_then(|_| {
                axes.iter()
                    .filter(|axis| axis.deliberate)
                    .max_by_key(|axis| axis.distance)
            })
            .filter(|axis| learner.bind(axis.control, session, routing.surface));
        for axis in &axes {
            if let Some(binding) = learner.preferences.gamepad_binding(axis.control, session) {
                let captured = learned_axis.is_some_and(|learned| {
                    learned.pad == axis.pad && learned.control == axis.control
                });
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
        binding: &Binding,
        routing: &Routing<'_>,
        edits: &mut Edits,
    ) {
        if let Some(hold) = self.holds.get_mut(&control) {
            hold.pads.insert(edge.pad);
        } else {
            let hold = Hold {
                pads: BTreeSet::from([edge.pad]),
                binding: binding.clone(),
                selected: routing.selected,
            };
            if routing.write_button(&hold, true, true, edits) {
                self.holds.insert(control, hold);
            }
        }
    }
}

pub(super) struct Routing<'a> {
    pub session: Option<&'a ProjectSession>,
    pub selected: Option<TrackId>,
    pub surface: Option<&'a hosted::Surface<'a>>,
    pub editing: bool,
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
            hold.binding.apply(
                session,
                hold.selected,
                self.surface,
                ValueChange {
                    normalized: if pressed { 1.0 } else { 0.0 },
                    edges: physical_edge.then_some((!pressed, pressed)),
                    write_continuous: true,
                },
                edits,
            )
        })
    }
}

pub(super) struct Learner<'a> {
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
    ) -> bool {
        let Some(target) = self.pending.take() else {
            return false;
        };
        *self.error = self
            .preferences
            .bind_gamepad(control, target, session, surface)
            .err();
        true
    }
}
