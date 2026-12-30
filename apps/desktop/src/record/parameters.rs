// SPDX-License-Identifier: AGPL-3.0-only
// Automation recording follows Nota's EngineAutomationWrite.cpp at ea4778c2.
// Copyright (c) 2026 Nota DAW Team and contributors. See AUTHORS.

use eframe::egui::{self, Context, Id};
use ndms_engine::EffectTouch;
use ndms_remote::Fader;
use ndms_session::{
    AutomationBreakpoint as Point, AutomationTarget, Command, MAX_BUILTIN_AUTOMATION_POINTS,
    ProjectSession, SessionError, Stamp,
};

use super::{Capture, Phase, automation_loop::LoopWrites, capture::ParameterPosition};
use crate::{
    Action, Desktop,
    control_automation::{self, Press},
};

pub(super) type Write = (Command, Vec<Point>);

pub(crate) const AUTOMATION_POINTS_REDUCED: &str =
    "Automation recorded with reduced point density to fit the lane limit.";

#[derive(Default)]
pub(crate) struct ParameterRecording {
    pointer: Vec<Pass>,
    latched: Vec<Pass>,
    cancelled: Vec<AutomationTarget>,
    custom_drag: Option<(Stamp, Command)>,
    held: Vec<(Stamp, Id, Held)>,
    /// A press that writes its lane until it moves or ends.
    pressed: Option<(Stamp, Command)>,
}

/// What a press on an automated control leaves in charge when it ends without an edit.
enum Held {
    Value {
        command: Box<Command>,
        touch: Option<EffectTouch>,
        /// What the curve played when the press took over.
        caught: Box<Command>,
    },
    Hosted(crate::devices_editor::HostedFocus),
}

/// Set the value of a command that a press holds.
fn set_value(command: &mut Command, to: f32) {
    *command = command
        .with_parameter_value(to.into())
        .expect("presses set one parameter");
}

const CAUGHT: &str = "ndms-automation-caught";

/// Remember what a mixer control played at its press, for the edit that this frame saves.
pub(crate) fn caught(ctx: &Context, stamp: Stamp, command: Command) {
    ctx.data_mut(|data| {
        data.get_temp_mut_or_default::<Vec<(Stamp, Command)>>(Id::new(CAUGHT))
            .push((stamp, command));
    });
}

struct Pass {
    stamp: Stamp,
    target: AutomationTarget,
    command: Command,
    samples: Vec<Point>,
    last_beat: f64,
    released: bool,
    simplified: bool,
    hardware_touch: bool,
    playback_loop: Option<Box<LoopWrites<Write>>>,
}

impl Pass {
    fn new(stamp: Stamp, target: AutomationTarget, command: Command, beat: f64) -> Self {
        Self {
            stamp,
            target,
            command,
            samples: Vec::new(),
            last_beat: beat,
            released: false,
            simplified: false,
            hardware_touch: false,
            playback_loop: None,
        }
    }

    fn restart(&mut self, beat: f64) {
        let last = *self.samples.last().unwrap();
        self.samples.clear();
        self.samples.push(Point { beat, ..last });
        self.last_beat = beat;
    }

    fn advance_playback(&mut self, beat: f64) {
        if let Some(laps) = &mut self.playback_loop
            && let Some(start) = laps.advance(beat, &mut self.samples, |samples| {
                (self.command.clone(), samples)
            })
        {
            self.last_beat = start;
        }
    }

    fn append_writes(&self, writes: &mut Vec<Write>, end: f64) -> Result<(), SessionError> {
        if let Some(laps) = &self.playback_loop {
            writes.extend(laps.completed().cloned());
        }
        writes.push(self.finish(end)?);
        Ok(())
    }

    fn sample(&mut self, beat: f64, value: f64, command: Command) -> Result<(), SessionError> {
        if !(0.0..=1e8).contains(&beat) || beat < self.last_beat || !value.is_finite() {
            return Err(SessionError::InvalidEdit(
                "invalid automation write position or value",
            ));
        }
        self.command = command;
        let held_at = std::mem::replace(&mut self.last_beat, beat);
        if let Some(last) = self.samples.last_mut() {
            if beat == last.beat {
                last.value = value;
                return Ok(());
            }
            if last.value == value {
                return Ok(());
            }
            if held_at > last.beat && held_at < beat {
                let value = last.value;
                self.samples.push(Point {
                    beat: held_at,
                    value,
                    curve: 0.0,
                });
            }
        }
        self.samples.push(Point {
            beat,
            value,
            curve: 0.0,
        });
        if self.samples.len() > MAX_BUILTIN_AUTOMATION_POINTS {
            let fits = Point::simplify_recording(&mut self.samples, MAX_BUILTIN_AUTOMATION_POINTS);
            debug_assert!(
                fits,
                "linear capture can always be reduced to the point limit"
            );
            self.simplified = true;
        }
        Ok(())
    }

    fn finish(&self, end: f64) -> Result<Write, SessionError> {
        if !(self.last_beat..=1e8).contains(&end) {
            return Err(SessionError::InvalidEdit(
                "automation write crossed a seek or loop",
            ));
        }
        let mut samples = self.samples.clone();
        let last = *samples.last().unwrap();
        if end > last.beat {
            samples.push(Point { beat: end, ..last });
        }
        Ok((self.command.clone(), samples))
    }
}

const TRIGGER: &str = "ndms-automation-record-trigger";

/// The live action fires separately. Only the return value becomes a saved control.
pub(crate) fn trigger(ctx: &Context, stamp: Stamp, device: ndms_session::DeviceId, index: usize) {
    let command = Command::SetDeviceParameter {
        device,
        index,
        value: 0.,
    };
    ctx.data_mut(|data| data.insert_temp(Id::new(TRIGGER), Some((stamp, command))));
}

fn trigger_return(tempo: &ndms_transport::TempoMap, beat: f64, rate: u32) -> f64 {
    tempo.beat_at_sample(tempo.sample_at(beat, rate) + 1., rate)
}

const TOUCHES: &str = "ndms-automation-record-touches";
const LATCHES: &str = "ndms-automation-record-latches";

const GRAPH_RECORDING: &str = "ndms-automation-record-effect-graph";

pub(crate) fn graph_recording(ctx: &Context, stamp: Stamp) -> bool {
    ctx.data(|data| data.get_temp::<Stamp>(Id::new(GRAPH_RECORDING))) == Some(stamp)
}

pub(crate) fn read_latches(ctx: &Context, stamp: Stamp) -> Vec<(AutomationTarget, f64)> {
    ctx.data(|data| data.get_temp::<(Stamp, Vec<(AutomationTarget, f64)>)>(Id::new(LATCHES)))
        .filter(|(owner, _)| *owner == stamp)
        .map(|(_, values)| values)
        .unwrap_or_default()
}

pub(crate) fn touch(ctx: &Context, stamp: Stamp, command: Command, released: bool) {
    // A recorded gesture is heard through its pass instead.
    if !released && !graph_recording(ctx, stamp) {
        crate::devices_editor::audition(ctx, stamp, command.clone());
    }
    ctx.data_mut(|data| {
        let id = Id::new(TOUCHES);
        let mut touches = data
            .remove_temp::<Vec<(Stamp, Command, bool)>>(id)
            .unwrap_or_default();
        touches.push((stamp, command, released));
        data.insert_temp(id, touches);
    });
}

/// Take back what panels reported for a card that stands in for a rack child.
/// Its parameters have no automation lane of their own.
pub(crate) fn take_touches_of(
    ctx: &Context,
    device: ndms_session::DeviceId,
) -> Vec<(usize, f64, bool)> {
    let mut taken = Vec::new();
    ctx.data_mut(|data| {
        let touches = data.get_temp_mut_or_default::<Vec<(Stamp, Command, bool)>>(Id::new(TOUCHES));
        touches.retain(|(_, command, released)| match *command {
            Command::SetDeviceParameter {
                device: owner,
                index,
                value,
            } if owner == device => {
                taken.push((index, value, *released));
                false
            }
            _ => true,
        });
    });
    taken
}

impl ParameterRecording {
    fn advance_take(&mut self, capture: &mut Capture, position: ParameterPosition) -> bool {
        let mut simplified = false;
        if let Some(mut previous) = capture.parameter_lap {
            if let Some(current) = capture.parameter_position_at(previous.frame) {
                // A tempo edit moves the end of the lap that it plays in.
                previous.next_frame = current.next_frame;
                previous.end_beat = current.end_beat;
            }
            // The writes follow every revision that the take continues through.
            previous.stamp = position.stamp;
            let mut returns = capture.returns(previous.frame, position.frame).into_iter();
            let mut turn = returns.next();
            loop {
                let lap = (previous.index < position.index).then_some(previous.next_frame);
                // Where the playhead went back, what was written up to there stays.
                if let Some((frame, left, landed)) = turn
                    && lap.is_none_or(|end| frame <= end)
                {
                    turn = returns.next();
                    if lap == Some(frame) {
                        continue;
                    }
                    simplified |= self.finish_lap(capture, previous, left);
                    self.restart(landed);
                    continue;
                }
                if lap.is_none() {
                    break;
                }
                simplified |= self.finish_lap(capture, previous, previous.end_beat);
                let Some(next) = capture
                    .parameter_position_at(previous.next_frame)
                    .filter(|next| next.index > previous.index)
                else {
                    break;
                };
                self.restart(next.start_beat);
                previous = next;
            }
        }
        capture.parameter_lap = Some(position);
        simplified
    }

    fn restart(&mut self, beat: f64) {
        for pass in self.pointer.iter_mut().chain(&mut self.latched) {
            pass.restart(beat);
            pass.simplified = false;
        }
    }

    fn finish_lap(&self, capture: &mut Capture, position: ParameterPosition, end: f64) -> bool {
        let mut simplified = false;
        let writes = self
            .pointer
            .iter()
            .chain(&self.latched)
            .filter(|pass| pass.stamp == position.stamp)
            .filter_map(|pass| {
                simplified |= pass.simplified;
                pass.finish(end.clamp(pass.last_beat, 1e8)).ok()
            })
            .collect();
        capture.write_parameters(position.index, writes);
        simplified
    }

    pub(crate) fn cancel(&mut self) {
        self.cancel_pointer();
        self.latched.clear();
    }

    pub(crate) fn pending(&self, stamp: Stamp) -> bool {
        self.pointer
            .iter()
            .chain(&self.latched)
            .any(|pass| pass.stamp.generation == stamp.generation)
    }

    pub(crate) fn owns(&self, stamp: Stamp, target: AutomationTarget) -> bool {
        self.pointer
            .iter()
            .chain(&self.latched)
            .any(|pass| pass.stamp.generation == stamp.generation && pass.target == target)
    }

    /// A new lane starts from the value the plug-in had, which it reports after the first move.
    pub(crate) fn fill_hosted_origins(
        &mut self,
        origin: impl Fn(ndms_session::DeviceId, u32) -> Option<f64>,
    ) {
        for pass in &mut self.latched {
            if let Command::RecordHostedParameter {
                device,
                parameter,
                before: before @ None,
                ..
            } = &mut pass.command
            {
                *before = origin(*device, *parameter);
            }
        }
    }

    pub(crate) fn follow_revision(&mut self, session: &ProjectSession) -> bool {
        let stamp = session.stamp();
        let mut keep = |pass: &mut Pass| {
            let compatible = pass.stamp.generation == stamp.generation
                && match pass.target {
                    AutomationTarget::Volume { track } | AutomationTarget::Pan { track } => {
                        session.track_index(track).is_some()
                    }
                    _ => session
                        .recordable_parameter(&pass.command)
                        .is_some_and(|(target, _)| target == pass.target),
                };
            if compatible {
                pass.stamp = stamp;
            }
            compatible
        };
        let len = self.pointer.len() + self.latched.len();
        self.pointer.retain_mut(|pass| {
            if keep(pass) {
                true
            } else {
                self.cancelled.push(pass.target);
                false
            }
        });
        self.latched.retain_mut(&mut keep);
        len != self.pointer.len() + self.latched.len()
    }

    pub(crate) fn finish(
        &mut self,
        session: &mut ProjectSession,
        end: f64,
    ) -> Result<(Stamp, bool), SessionError> {
        let stamp = session.stamp();
        self.follow_revision(session);
        let mut simplified = false;
        let mut writes = Vec::new();
        for pass in self.pointer.iter_mut().chain(&mut self.latched) {
            pass.advance_playback(end);
            simplified |= pass.simplified;
            pass.append_writes(&mut writes, end.max(pass.last_beat))?;
        }
        if writes.is_empty() {
            return Ok((stamp, false));
        }
        let (after, reduced_at_splice) = session.apply_recorded_parameters(stamp, &writes)?;
        self.cancel();
        Ok((after, simplified || reduced_at_splice))
    }

    fn cancel_pointer(&mut self) {
        self.cancelled
            .extend(self.pointer.drain(..).map(|pass| pass.target));
    }

    pub(crate) fn mix_previews(&self, stamp: Stamp, out: &mut Vec<(Fader, f64)>) -> Option<f32> {
        let mut master_pan = None;
        for pass in self
            .latched
            .iter()
            .chain(&self.pointer)
            .filter(|pass| pass.stamp == stamp)
        {
            let value = pass.samples.last().unwrap().value;
            let fader = match pass.target {
                AutomationTarget::Volume { track } => Fader::Volume(track),
                AutomationTarget::Pan { track } => Fader::Pan(track),
                AutomationTarget::MasterVolume => Fader::MasterVolume,
                AutomationTarget::MasterPan => {
                    master_pan = Some(value as f32);
                    continue;
                }
                _ => continue,
            };
            out.push((fader, value));
        }
        master_pan
    }
}

impl ParameterRecording {
    pub(crate) fn effect_previews(
        &self,
        session: &ndms_session::ProjectSession,
    ) -> Vec<ndms_engine::EffectTouch> {
        let stamp = session.stamp();
        self.latched
            .iter()
            .chain(&self.pointer)
            .filter(|pass| pass.stamp == stamp)
            .filter_map(|pass| {
                let (target, index) = crate::devices_editor::lane_target(session, pass.target)?;
                Some((target, index, pass.samples.last()?.value as f32))
            })
            .collect()
    }
}

impl Desktop {
    pub(crate) fn parameter_write_available(&self) -> bool {
        self.modal.is_none()
            && self.pending_project_save.is_none()
            && !self.settings.is_open()
            && self.parameter_write_position().is_some()
    }

    fn parameter_write_position(&self) -> Option<f64> {
        if self.freeze.is_some() || self.script_scene_capture.is_some() {
            return None;
        }
        let session = &self.workspace.as_ref()?.session;
        if let Some((stamp, beat)) = self.recording.arrangement_parameter_position() {
            return (stamp == session.stamp()).then_some(beat);
        }
        (self.tempo_recording.write_armed()
            && self.playback.playing
            && !self.recording.busy()
            && self.playback.parameter_write_available(session))
        .then_some(self.playback.beat)
    }

    fn advance_parameter_lap(&mut self) -> Option<f64> {
        let Phase::Capturing(capture) = &mut self.recording.phase else {
            if let Some(beat) = self.parameter_write_position() {
                let recording = &mut self.parameter_recording;
                for pass in recording.pointer.iter_mut().chain(&mut recording.latched) {
                    pass.advance_playback(beat);
                }
            }
            return None;
        };
        let position = capture.parameter_position()?;
        if self.parameter_recording.advance_take(capture, position) {
            self.status(AUTOMATION_POINTS_REDUCED);
        }
        Some(position.beat)
    }

    pub(crate) fn arrangement_parameter_action(&self, action: &Action) -> bool {
        if !self.recording.arrangement_captures_parameters() || !self.parameter_write_available() {
            return false;
        }
        let session = &self.workspace.as_ref().unwrap().session;
        let recordable = |command: &Command| session.recordable_parameter(command).is_some();
        match action {
            Action::ControllerCommands(_) => true,
            Action::PanelCommands(stamp, commands) => {
                *stamp == session.stamp()
                    && !commands.is_empty()
                    && (commands.iter().all(recordable)
                        || (commands.iter().any(recordable)
                            && commands.iter().all(|command| {
                                matches!(command, Command::SetDeviceParameter { .. })
                            })))
            }
            Action::ControlAutomation(
                stamp,
                crate::control_automation::Request::Reset(command),
            ) => *stamp == session.stamp() && recordable(command),
            _ => false,
        }
    }

    pub(crate) fn publish_graph_recording(&self, ctx: &Context) {
        self.playback.publish_custom_readbacks(ctx);
        let stamp = self
            .workspace
            .as_ref()
            .filter(|_| self.parameter_write_available())
            .map(|workspace| workspace.session.stamp());
        ctx.data_mut(|data| {
            let id = Id::new(GRAPH_RECORDING);
            if let Some(stamp) = stamp {
                data.insert_temp(id, stamp);
            } else {
                data.remove::<Stamp>(id);
            }
        });
    }

    fn sample_parameter(&mut self, stamp: Stamp, command: Command, latched: bool, immediate: bool) {
        let take_beat = self.advance_parameter_lap();
        let Some(session) = self.workspace.as_ref().map(|workspace| &workspace.session) else {
            return;
        };
        if stamp != session.stamp() {
            return;
        }
        let Some((target, value)) = session.recordable_parameter(&command) else {
            return;
        };
        let Some(beat) = take_beat.or_else(|| self.parameter_write_position()) else {
            return;
        };
        let recording = &mut self.parameter_recording;
        let (passes, other) = if latched {
            (&mut recording.latched, &recording.pointer)
        } else {
            (&mut recording.pointer, &recording.latched)
        };
        // The source that starts writing owns the lane until its pass ends.
        if other.iter().any(|pass| pass.target == target) {
            return;
        }
        let result = if let Some(pass) = passes
            .iter_mut()
            .find(|pass| pass.target == target && pass.stamp == stamp)
        {
            pass.sample(beat, value, command)
        } else {
            session
                .check_parameter_recording_start(target, beat, immediate)
                .and_then(|()| {
                    let mut pass = Pass::new(stamp, target, command.clone(), beat);
                    if take_beat.is_none() {
                        pass.playback_loop = LoopWrites::new(session, beat);
                    }
                    pass.sample(beat, value, command)?;
                    passes.retain(|pass| pass.target != target);
                    passes.push(pass);
                    Ok(())
                })
        };
        match result {
            Ok(()) => self.guard_take_automation(),
            Err(error) => self.error("Could not record automation", error),
        }
    }

    /// Undo and Redo may not go back past what the take has just written.
    fn guard_take_automation(&mut self) {
        if let (Phase::Capturing(capture), Some(workspace)) =
            (&mut self.recording.phase, &self.workspace)
        {
            capture.wrote_parameters(workspace.session.history_depth());
        }
    }

    // Once stopped, finish_take_parameters closes active gestures at the take's final frame.
    fn draining_take_parameters(&self) -> bool {
        matches!(&self.recording.phase, Phase::Capturing(capture)
            if capture.takes_parameters() && capture.stopping())
    }

    pub(crate) fn record_parameter_drags(&mut self, ctx: &Context) {
        let trigger = ctx.data_mut(|data| {
            data.remove_temp::<Option<(Stamp, Command)>>(Id::new(TRIGGER))
                .flatten()
        });
        let mut touches = ctx
            .data_mut(|data| data.remove_temp::<Vec<(Stamp, Command, bool)>>(Id::new(TOUCHES)))
            .unwrap_or_default();
        if self.draining_take_parameters() {
            return;
        }
        let cancelled = ctx.input(|input| {
            !input.focused
                || input.key_pressed(egui::Key::Escape)
                || input.pointer.button_pressed(egui::PointerButton::Secondary)
                || input.pointer.secondary_clicked()
        });
        if cancelled {
            self.parameter_recording.cancel_pointer();
        }
        self.hold_pressed_control(ctx, cancelled);
        self.follow_pressed_control(ctx, &mut touches);
        let take_beat = self.advance_parameter_lap();
        let beat = take_beat.or_else(|| self.parameter_write_position());
        let clock_available = beat.is_some();
        let can_touch = self.parameter_write_available() && !cancelled;
        self.parameter_recording.custom_drag = touches
            .iter()
            .filter(|_| self.playback.playing && !clock_available && !cancelled)
            .find(|(_, command, released)| {
                !released
                    && (matches!(command, Command::SetCustomDeviceParameter { .. })
                        || command.custom_rack_parameter().is_some())
            })
            .map(|(stamp, command, _)| (*stamp, command.clone()));
        if !cancelled && clock_available && !can_touch {
            self.parameter_recording.cancel_pointer();
        }
        let recording = &self.parameter_recording;
        if !clock_available
            || take_beat.is_none()
                && recording
                    .pointer
                    .iter()
                    .chain(&recording.latched)
                    .any(|pass| beat.is_some_and(|beat| beat < pass.last_beat))
        {
            self.finish_parameter_recording(ctx);
        } else if can_touch {
            let current = self.workspace.as_ref().unwrap().session.stamp();
            let recording = &mut self.parameter_recording;
            recording.pointer.retain(|pass| {
                if pass.stamp != current {
                    recording.cancelled.push(pass.target);
                }
                pass.stamp == current
            });
            for (stamp, command, released) in touches {
                let session = &self.workspace.as_ref().unwrap().session;
                let Some((target, _)) = session.recordable_parameter(&command) else {
                    continue;
                };
                if self.parameter_recording.cancelled.contains(&target)
                    || released
                        && !self
                            .parameter_recording
                            .pointer
                            .iter()
                            .any(|pass| pass.target == target)
                {
                    continue;
                }
                self.sample_parameter(stamp, command, false, released);
                if released
                    && let Some(pass) = self
                        .parameter_recording
                        .pointer
                        .iter_mut()
                        .find(|pass| pass.target == target)
                {
                    pass.released = true;
                }
            }
            if let Some((stamp, command)) = trigger
                && stamp == current
                && let Some(beat) = beat
            {
                self.record_trigger(ctx, stamp, command, beat);
            }
        }
    }

    /// What the playing effects hold instead of their saved values and curves.
    pub(crate) fn effect_touches(
        &self,
        ctx: &Context,
        session: &ProjectSession,
    ) -> Vec<EffectTouch> {
        // The last touch of a control counts, so a drag replaces the value its press caught.
        let mut touches: Vec<_> = self
            .parameter_recording
            .held
            .iter()
            .filter(|(stamp, ..)| stamp.generation == session.stamp().generation)
            .filter_map(|(.., held)| match held {
                Held::Value { command, touch, .. } if session.playing_lane(command).is_some() => {
                    *touch
                }
                _ => None,
            })
            .collect();
        touches.extend(crate::devices_editor::take_effect_previews(ctx, session));
        if self.device_editing_blocked() {
            touches.clear();
        }
        touches
    }

    fn hold_pressed_control(&mut self, ctx: &Context, cancelled: bool) {
        let press = control_automation::take_press(ctx);
        if cancelled {
            self.parameter_recording.held.clear();
            self.parameter_recording.pressed = None;
            return;
        }
        let recorded = self
            .parameter_write_available()
            .then(|| self.parameter_write_position())
            .flatten();
        let Some((stamp, id, press)) = press else {
            return;
        };
        let Some(session) = self
            .workspace
            .as_ref()
            .map(|workspace| &workspace.session)
            .filter(|session| session.stamp() == stamp)
        else {
            return;
        };
        let heard = |command: &Command| {
            let lane = session.playing_lane(command)?;
            ndms_engine::automation_value_at(lane, recorded.unwrap_or(self.playback.beat))
        };
        let hosted_command =
            |focus: &crate::devices_editor::HostedFocus| Command::RecordHostedParameter {
                device: focus.device,
                plugin: focus.plugin,
                parameter: focus.parameter,
                value: focus.normalized,
                before: None,
            };
        // An armed take writes the lane instead of leaving it.
        if recorded.is_some() {
            match press {
                Press::Value(mut command, _) => {
                    if let Some(value) =
                        heard(&command).or_else(|| Some(session.saved_parameter(&command)? as f32))
                    {
                        set_value(&mut command, value);
                        self.parameter_recording.pressed = Some((stamp, *command));
                    }
                }
                Press::Hosted(focus) => {
                    let mut command = hosted_command(&focus);
                    if let Some(value) = heard(&command) {
                        set_value(&mut command, value);
                    }
                    if session.recordable_parameter(&command).is_some() {
                        self.parameter_recording.pressed = Some((stamp, command));
                    }
                }
            }
            return;
        }
        let held = match press {
            Press::Hosted(focus) => session
                .playing_lane(&hosted_command(&focus))
                .is_some()
                .then_some(Held::Hosted(focus)),
            Press::Value(mut command, target) => heard(&command).map(|heard| {
                set_value(&mut command, heard);
                let touch = target.map(|(target, index)| (target, index, heard));
                Held::Value {
                    caught: command.clone(),
                    command,
                    touch,
                }
            }),
        };
        self.parameter_recording
            .held
            .extend(held.map(|held| (stamp, id, held)));
    }

    /// A press that became a drag leaves what the drag set, not what the press caught.
    /// Until then it is a touch of its own in a recording.
    fn follow_pressed_control(&mut self, ctx: &Context, touches: &mut Vec<(Stamp, Command, bool)>) {
        let moved = control_automation::take_moved(ctx);
        let Some(workspace) = &self.workspace else {
            return;
        };
        let target = |command: &Command| {
            let parameter = workspace.session.recordable_parameter(command);
            parameter.map(|(target, _)| target)
        };
        for (stamp, _, held) in &mut self.parameter_recording.held {
            let Held::Value { command, touch, .. } = held else {
                continue;
            };
            if let Some((owner, moved)) = moved
                && owner.generation == stamp.generation
                && let Some(touch) = touch
                && (moved.0, moved.1) == (touch.0, touch.1)
            {
                *touch = moved;
                set_value(command, moved.2);
            }
            for (owner, touched, _) in &*touches {
                if owner.generation == stamp.generation
                    && let Some(held) = target(command)
                    && let Some((target, value)) = workspace.session.recordable_parameter(touched)
                    && held == target
                {
                    if let Some(touch) = touch {
                        touch.2 = value as f32;
                    }
                    **command = touched.clone();
                }
            }
        }
        if let Some((stamp, command)) = &self.parameter_recording.pressed {
            let pressed = target(command);
            if touches
                .iter()
                .any(|(owner, touched, _)| owner == stamp && target(touched) == pressed)
            {
                self.parameter_recording.pressed = None;
            } else {
                touches.push((*stamp, command.clone(), false));
                if ctx.input(|input| input.pointer.primary_released()) {
                    touches.push((*stamp, command.clone(), true));
                }
            }
        }
    }

    /// A press that ended without an edit of its own leaves the value it caught.
    fn release_pressed_controls(&mut self, ctx: &Context) {
        self.parameter_recording.pressed = None;
        let still_playing = |session: &ndms_session::ProjectSession, held: &Held| match held {
            Held::Value { command, .. } => session.playing_lane(command).is_some(),
            Held::Hosted(focus) => session
                .playing_lane(&Command::RecordHostedParameter {
                    device: focus.device,
                    plugin: focus.plugin,
                    parameter: focus.parameter,
                    value: focus.normalized,
                    before: None,
                })
                .is_some(),
        };
        if let Some(session) = self.workspace.as_ref().map(|w| &w.session) {
            let generation = session.stamp().generation;
            self.parameter_recording.held.retain(|(stamp, _, held)| {
                stamp.generation == generation && still_playing(session, held)
            });
        } else {
            self.parameter_recording.held.clear();
        }
        // A click on a number opens it for typing, so that press ends with the entry.
        let typing = |id: Id| {
            ctx.memory(|memory| memory.has_focus(id))
                && egui::text_edit::TextEditState::load(ctx, id).is_some()
        };
        let (open, ended) = std::mem::take(&mut self.parameter_recording.held)
            .into_iter()
            .partition::<Vec<_>, _>(|(_, id, _)| typing(*id));
        self.parameter_recording.held = open;
        for (_, _, held) in ended {
            self.edit(ctx, |session| {
                let stamp = session.stamp();
                if !still_playing(session, &held) {
                    return Ok(stamp);
                }
                match held {
                    Held::Value {
                        command, caught, ..
                    } => session.apply_manual_from(stamp, &[*caught], &[*command]),
                    Held::Hosted(focus) => session.touch_hosted_parameter(
                        stamp,
                        focus.device,
                        focus.plugin,
                        focus.parameter,
                    ),
                }
            });
        }
    }

    /// What the curves of these controls played when the hand took over: at the press if there
    /// was one, and otherwise now.
    pub(crate) fn caught_curves(
        &self,
        ctx: &Context,
        stamp: Stamp,
        commands: &[Command],
    ) -> Vec<Command> {
        let mixer = ctx
            .data_mut(|data| data.remove_temp::<Vec<(Stamp, Command)>>(Id::new(CAUGHT)))
            .unwrap_or_default();
        let Some(session) = self
            .workspace
            .as_ref()
            .map(|workspace| &workspace.session)
            .filter(|session| session.stamp() == stamp)
        else {
            return Vec::new();
        };
        let pressed: Vec<_> = self
            .parameter_recording
            .held
            .iter()
            .filter(|(owner, ..)| owner.generation == stamp.generation)
            .filter_map(|(_, _, held)| match held {
                Held::Value { caught, .. } => Some(&**caught),
                Held::Hosted(_) => None,
            })
            .chain(
                mixer
                    .iter()
                    .filter(|(owner, _)| *owner == stamp)
                    .map(|(_, command)| command),
            )
            .collect();
        session.catch_curves(commands, |command, lane| {
            let pressed = pressed
                .iter()
                .find(|pressed| session.same_parameter(pressed, command));
            match pressed {
                Some(pressed) => session.recordable_parameter(pressed).map(|(_, v)| v),
                None => ndms_engine::automation_value_at(lane, self.playback.beat).map(f64::from),
            }
        })
    }

    fn record_trigger(&mut self, ctx: &Context, stamp: Stamp, command: Command, beat: f64) {
        let workspace = self.workspace.as_ref().unwrap();
        let session = &workspace.session;
        let Some((target, _)) = session.recordable_parameter(&command) else {
            return;
        };
        if self.parameter_recording.cancelled.contains(&target)
            || self.parameter_recording.owns(stamp, target)
        {
            return;
        }
        if let Err(error) = session.check_parameter_recording_start(target, beat, false) {
            self.error("Could not record automation", error);
            return;
        }
        let position = match &self.recording.phase {
            Phase::Capturing(capture) => capture.parameter_lap,
            _ => None,
        };
        let next = if let Some(position) = position {
            // The exclusive end belongs to this take, even at the last frame of a loop.
            position.next_beat.min(position.end_beat)
        } else {
            let tempo = &workspace.song.tempo;
            let rate = self
                .playback
                .active_render_sample_rate()
                .unwrap_or(crate::song::EXPORT_RATE);
            trigger_return(tempo, beat, rate)
        };
        let samples = vec![
            Point {
                beat,
                value: 1.,
                curve: 0.,
            },
            Point {
                beat: next,
                value: 0.,
                curve: 0.,
            },
        ];
        self.commit_parameter_writes(stamp, position, vec![(command, samples)], false, ctx);
    }

    pub(crate) fn record_parameter_release(
        &mut self,
        stamp: Option<Stamp>,
        commands: &[Command],
        ctx: &Context,
    ) -> Option<bool> {
        let workspace = self.workspace.as_ref()?;
        let session = &workspace.session;
        let stamp = stamp.unwrap_or(session.stamp());
        if commands.is_empty() || stamp != session.stamp() {
            return None;
        }
        let (recordable, unrecordable): (Vec<_>, Vec<_>) = commands
            .iter()
            .cloned()
            .partition(|command| session.recordable_parameter(command).is_some());
        if recordable.is_empty()
            || (!unrecordable.is_empty()
                && !unrecordable
                    .iter()
                    .all(|command| matches!(command, Command::SetDeviceParameter { .. })))
        {
            return None;
        }
        if recordable.iter().any(|command| {
            session
                .recordable_parameter(command)
                .is_some_and(|(target, _)| self.parameter_recording.cancelled.contains(&target))
        }) {
            return Some(false);
        }
        if !self.parameter_write_available() {
            return Some(false)
                .filter(|_| unrecordable.is_empty() && self.parameter_recording.pending(stamp));
        }
        let mut stamp = stamp;
        if !unrecordable.is_empty() && !self.recording.capturing() {
            if !self.edit_device_commands(ctx, Some(stamp), &unrecordable, true) {
                return Some(false);
            }
            stamp = self.workspace.as_ref()?.session.stamp();
        }
        let mut released = Vec::new();
        for command in &recordable {
            let target = self
                .workspace
                .as_ref()
                .unwrap()
                .session
                .recordable_parameter(command)
                .unwrap()
                .0;
            self.sample_parameter(stamp, command.clone(), false, true);
            if let Some(index) = self
                .parameter_recording
                .pointer
                .iter()
                .position(|pass| pass.target == target)
            {
                released.push(self.parameter_recording.pointer.remove(index));
            }
        }
        Some(self.commit_parameter_passes(stamp, released, ctx))
    }

    pub(crate) fn finish_parameter_pointer(&mut self, ctx: &Context) {
        if !self.draining_take_parameters() && !ctx.input(|input| input.pointer.primary_down()) {
            self.release_pressed_controls(ctx);
            let passes = std::mem::take(&mut self.parameter_recording.pointer);
            self.parameter_recording.cancelled.clear();
            if let Some(workspace) = &self.workspace {
                self.commit_parameter_passes(
                    workspace.session.stamp(),
                    passes.into_iter().filter(|pass| pass.released).collect(),
                    ctx,
                );
            }
        }
    }

    /// Send mapped plug-in moves to their lanes while automation records.
    pub(crate) fn follow_hosted_recording(&mut self) {
        let writing = self.parameter_write_available();
        self.device_editor.follow_automation_recording(writing);
    }

    pub(crate) fn record_hosted_moves(&mut self, ctx: &Context) {
        let commands = self.device_editor.take_recorded_moves();
        if !commands.is_empty() {
            self.controller_parameter_commands(commands);
        }
        for (command, released) in self.device_editor.take_touched_moves() {
            self.record_hosted_touch(ctx, &command, released);
        }
    }

    /// Write a knob of a plug-in's card or window until the hand lets go, as a mouse gesture in
    /// `AutomationOps::beginAutomationWrite` does (EngineAutomationWrite.cpp 178-229).
    fn record_hosted_touch(&mut self, ctx: &Context, command: &Command, released: bool) {
        let Some(session) = self.workspace.as_ref().map(|workspace| &workspace.session) else {
            return;
        };
        let stamp = session.stamp();
        let Some((target, _)) = session.recordable_parameter(command) else {
            return;
        };
        let touched = (self.parameter_recording.latched.iter())
            .any(|pass| pass.target == target && pass.hardware_touch);
        if released && !touched {
            // A click ends before the first sample, and writes a step.
            self.record_parameter_release(Some(stamp), std::slice::from_ref(command), ctx);
            return;
        }
        self.sample_hardware_fader(stamp, command);
        if released {
            self.release_hardware_fader(target, ctx);
        }
    }

    pub(crate) fn controller_parameter_commands(&mut self, commands: Vec<Command>) -> Vec<Command> {
        let writing = self.parameter_write_available();
        let taking = self.recording.arrangement_captures_parameters();
        if !taking && !writing && !self.parameter_recording_pending() {
            return commands;
        }
        let stamp = self.workspace.as_ref().unwrap().session.stamp();
        commands
            .into_iter()
            .filter_map(|command| {
                let session = &self.workspace.as_ref().unwrap().session;
                let Some((target, _)) = session.recordable_parameter(&command) else {
                    return (!taking).then_some(command);
                };
                if writing {
                    if !self
                        .parameter_recording
                        .latched
                        .iter()
                        .any(|pass| pass.target == target && pass.hardware_touch)
                    {
                        self.sample_parameter(stamp, command, true, false);
                    }
                    return None;
                }
                (!taking
                    && !self
                        .parameter_recording
                        .latched
                        .iter()
                        .any(|pass| pass.target == target))
                .then_some(command)
            })
            .collect()
    }

    #[cfg(any(target_os = "macos", target_os = "linux", target_os = "windows"))]
    pub(crate) fn sample_hardware_fader(&mut self, stamp: Stamp, command: &Command) -> bool {
        let Some(session) = self.workspace.as_ref().map(|workspace| &workspace.session) else {
            return false;
        };
        let Some((target, _)) = session.recordable_parameter(command) else {
            return false;
        };
        if !self.parameter_write_available() {
            return self.recording.arrangement_captures_parameters()
                || self.parameter_recording.owns(stamp, target);
        }
        if self
            .parameter_recording
            .latched
            .iter()
            .any(|pass| pass.target == target && !pass.hardware_touch)
        {
            return true;
        }
        self.sample_parameter(stamp, command.clone(), true, false);
        if let Some(pass) = self
            .parameter_recording
            .latched
            .iter_mut()
            .find(|pass| pass.target == target && pass.stamp == stamp)
        {
            pass.hardware_touch = true;
        }
        true
    }

    #[cfg(any(target_os = "macos", target_os = "linux", target_os = "windows"))]
    pub(crate) fn release_hardware_fader(&mut self, target: AutomationTarget, ctx: &Context) {
        if self.draining_take_parameters() {
            return;
        }
        self.advance_parameter_lap();
        let Some(stamp) = self
            .workspace
            .as_ref()
            .map(|workspace| workspace.session.stamp())
        else {
            return;
        };
        if let Some(index) = self
            .parameter_recording
            .latched
            .iter()
            .position(|pass| pass.target == target && pass.hardware_touch)
        {
            let pass = self.parameter_recording.latched.remove(index);
            self.commit_parameter_passes(stamp, vec![pass], ctx);
        }
    }

    #[cfg(any(target_os = "macos", target_os = "linux", target_os = "windows"))]
    pub(crate) fn hardware_fader_targets(&self) -> Vec<AutomationTarget> {
        self.parameter_recording
            .latched
            .iter()
            .filter(|pass| pass.hardware_touch)
            .map(|pass| pass.target)
            .collect()
    }

    pub(crate) fn publish_parameter_latches(&self, ctx: &Context) {
        let values = self
            .workspace
            .as_ref()
            .filter(|_| self.parameter_write_available())
            .map(|workspace| {
                let stamp = workspace.session.stamp();
                let values = self
                    .parameter_recording
                    .latched
                    .iter()
                    .filter(|pass| pass.stamp == stamp)
                    .map(|pass| (pass.target, pass.samples.last().unwrap().value))
                    .collect::<Vec<_>>();
                (stamp, values)
            });
        ctx.data_mut(|data| {
            let id = Id::new(LATCHES);
            if let Some(values) = values {
                data.insert_temp(id, values);
            } else {
                data.remove::<(Stamp, Vec<(AutomationTarget, f64)>)>(id);
            }
        });
    }

    pub(crate) fn hold_parameter_latches(&mut self) {
        let take_beat = self.advance_parameter_lap();
        let phone = self.held_phone_commands();
        if let Some(workspace) = &self.workspace {
            let stamp = workspace.session.stamp();
            let recording = &self.parameter_recording;
            let active = recording
                .latched
                .iter()
                .chain(&recording.pointer)
                .filter(|pass| pass.stamp == stamp)
                .map(|pass| &pass.command);
            let drag = recording
                .custom_drag
                .as_ref()
                .filter(|(start, _)| *start == stamp && self.playback.playing)
                .map(|(_, command)| command);
            self.playback
                .preview_custom_parameters(stamp, active.chain(drag).chain(&phone));
        }
        let Some(beat) = take_beat.or_else(|| self.parameter_write_position()) else {
            return;
        };
        let stamp = self
            .workspace
            .as_ref()
            .map(|workspace| workspace.session.stamp());
        for pass in &mut self.parameter_recording.latched {
            if stamp == Some(pass.stamp) && (pass.last_beat..=1e8).contains(&beat) {
                pass.last_beat = beat;
            }
        }
    }

    pub(crate) fn parameter_recording_pending(&self) -> bool {
        self.tempo_recording.transport_drag_pending()
            || self.workspace.as_ref().is_some_and(|workspace| {
                self.parameter_recording.pending(workspace.session.stamp())
            })
    }

    pub(crate) fn finish_transport_automation(&mut self, ctx: &Context) -> bool {
        let finished = self.finish_parameter_recording(ctx);
        self.tempo_recording.stop_transport();
        ctx.request_repaint();
        finished
    }

    pub(crate) fn finish_parameter_recording(&mut self, ctx: &Context) -> bool {
        if self.recording.arrangement_captures_parameters() {
            return true;
        }
        let Some(workspace) = &mut self.workspace else {
            return true;
        };
        let before = workspace.session.stamp();
        let tempo = self
            .tempo_recording
            .finish_transport_drag(&mut workspace.session, self.playback.beat);
        let result = self
            .parameter_recording
            .finish(&mut workspace.session, self.playback.beat);
        if workspace.session.stamp() != before {
            let change = if matches!(tempo, Ok(true)) {
                self.playback.release_recorded_tempo();
                crate::playback::GraphChange::ListenerTempo
            } else {
                crate::playback::GraphChange::Edit
            };
            self.revision_changed_for_graph(ctx, change);
        }
        match result {
            Ok((after, simplified)) => {
                if self.tempo_recording.write_armed() && (self.playback.playing || after != before)
                {
                    self.midi_monitor.end_automation_pass();
                }
                if let Err(error) = tempo {
                    self.error("Could not record tempo", error);
                    return false;
                }
                if simplified {
                    self.status(AUTOMATION_POINTS_REDUCED);
                }
                true
            }
            Err(error) => {
                self.error("Could not record automation", error);
                false
            }
        }
    }

    pub(super) fn finish_take_parameters(&mut self, capture: &mut Capture, ctx: &Context) {
        let recording = &mut self.parameter_recording;
        if let Some(position) = capture.parameter_end() {
            let reduced = recording.advance_take(capture, position);
            if recording.finish_lap(capture, position, position.beat) || reduced {
                self.status(AUTOMATION_POINTS_REDUCED);
            }
            capture.keep_parameters();
        }
        self.parameter_recording.cancel();
        self.midi_monitor.end_automation_pass();
        ctx.request_repaint();
    }

    fn commit_parameter_passes(&mut self, stamp: Stamp, passes: Vec<Pass>, ctx: &Context) -> bool {
        let position = match &self.recording.phase {
            Phase::Capturing(capture) => capture.parameter_lap,
            _ => None,
        };
        let end = position.map_or(self.playback.beat, |position| position.beat);
        let mut simplified = false;
        let mut writes = Vec::new();
        for pass in passes.into_iter().filter(|pass| pass.stamp == stamp) {
            simplified |= pass.simplified;
            if let Err(error) = pass.append_writes(&mut writes, end) {
                self.error("Could not record automation", error);
                return false;
            }
        }
        self.commit_parameter_writes(stamp, position, writes, simplified, ctx)
    }

    fn commit_parameter_writes(
        &mut self,
        stamp: Stamp,
        position: Option<ParameterPosition>,
        writes: Vec<Write>,
        mut simplified: bool,
        ctx: &Context,
    ) -> bool {
        if writes.is_empty() {
            return false;
        }
        if let Phase::Capturing(capture) = &mut self.recording.phase
            && let Some(position) = position
        {
            capture.write_parameters(position.index, writes);
            self.guard_take_automation();
            if simplified {
                self.status(AUTOMATION_POINTS_REDUCED);
            }
            return true;
        }
        let mut accepted = false;
        self.edit(ctx, |session| {
            let (after, reduced_at_splice) = session.apply_recorded_parameters(stamp, &writes)?;
            simplified |= reduced_at_splice;
            accepted = true;
            Ok(after)
        });
        if accepted && simplified {
            self.status(AUTOMATION_POINTS_REDUCED);
        }
        accepted
    }
}

#[cfg(test)]
mod tests {
    use eframe::egui::{self, Context};
    use ndms_project::ProjectDocument;
    use ndms_session::{Command, DeviceKind, ProjectSession};
    use serde_json::json;

    use crate::{Action, Desktop, Workspace};

    fn arm(ctx: &Context) -> (Desktop, ndms_session::TrackId) {
        let doc = ProjectDocument::new()
            .with_manifest(json!({"formatVersion":39,"tracks":[{"type":0,"volume":1.0}]}))
            .unwrap();
        let mut app = Desktop::empty(None, vec![]);
        app.workspace = Some(Workspace::new(doc, ctx, false));
        let track = session(&app).track_id(0).unwrap();
        app.dispatch(Action::ToggleTempoRecording, ctx);
        app.playback.playing = true;
        app.playback.beat = 2.0;
        (app, track)
    }

    fn session(app: &Desktop) -> &ProjectSession {
        &app.workspace.as_ref().unwrap().session
    }

    #[test]
    fn f1022_long_controller_pass_keeps_the_sweep_and_final_hold_in_one_undo() {
        let ctx = Context::default();
        let (mut app, track) = arm(&ctx);
        let previous = session(&app).document().manifest().clone();
        let gain = |value| Command::SetVolume { track, value };
        for i in 0..=512 {
            app.playback.beat = 2.0 + f64::from(i) / 32.0;
            app.dispatch(
                Action::ControllerCommands(vec![gain(f64::from(i) / 512.0)]),
                &ctx,
            );
        }
        app.dispatch(Action::ControllerCommands(vec![gain(f64::NAN)]), &ctx);
        let stamp = session(&app).stamp();
        assert!(app.parameter_recording.owns(
            ndms_session::Stamp {
                revision: stamp.revision + 1,
                ..stamp
            },
            ndms_session::AutomationTarget::Volume { track },
        ));
        app.playback.beat = 19.0;
        app.dispatch(Action::Stop, &ctx);

        let row = &session(&app).document().manifest()["tracks"][0];
        let points = row["automation"][0]["points"].as_array().unwrap();
        assert!(points.len() <= ndms_session::MAX_BUILTIN_AUTOMATION_POINTS);
        assert_eq!(points[0], json!({"beat":2.0,"value":1.0}));
        assert_eq!(points[1], json!({"beat":2.0,"value":0.0}));
        assert_eq!(points[points.len() - 2], json!({"beat":18.0,"value":1.0}));
        assert_eq!(points.last().unwrap(), &json!({"beat":19.0,"value":1.0}));
        assert!(
            points[1..].windows(2).all(|pair| {
                pair[0]["beat"].as_f64().unwrap() < pair[1]["beat"].as_f64().unwrap()
            })
        );
        for point in &points[1..points.len() - 1] {
            assert_eq!(
                point["value"].as_f64().unwrap(),
                (point["beat"].as_f64().unwrap() - 2.0) / 16.0
            );
        }
        assert_eq!(row["volume"], 1.0);
        assert!(app.notice.as_ref().unwrap().message.contains("reduced"));
        app.dispatch(Action::Undo, &ctx);
        assert_eq!(session(&app).document().manifest(), &previous);
        assert!(!session(&app).can_undo());
    }

    #[test]
    fn f1022_dense_lane_budgets_a_pointer_sweep_without_discarding_outside_points() {
        let ctx = Context::default();
        let old = (0..248)
            .map(|i| json!({"beat":i,"value":0.5,"curve":0.25}))
            .chain([json!({"beat":280,"value":0.75,"curve":-0.5})])
            .collect::<Vec<_>>();
        let manifest = json!({"formatVersion":39,"tracks":[{"type":0,"volume":1.0,
            "automation":[{"target":0,"points":old}]}]});
        let mut app = Desktop::empty(None, vec![]);
        let doc = ProjectDocument::new().with_manifest(manifest).unwrap();
        app.workspace = Some(Workspace::new(doc, &ctx, false));
        let previous = session(&app).document().manifest().clone();
        let track = session(&app).track_id(0).unwrap();
        app.dispatch(Action::ToggleTempoRecording, &ctx);
        app.playback.playing = true;
        let stamp = session(&app).stamp();
        let gain = |value| Command::SetVolume { track, value };
        for i in 0..=384 {
            app.playback.beat = 250.0 + f64::from(i) / 32.0;
            let value = if i <= 192 {
                f64::from(i)
            } else {
                f64::from(384 - i)
            } / 192.0;
            let _ = ctx.run(Default::default(), |ctx| {
                super::touch(ctx, stamp, gain(value), false);
                app.record_parameter_drags(ctx);
            });
        }
        app.playback.beat = 263.0;
        assert_eq!(
            app.record_parameter_release(Some(stamp), &[gain(0.0)], &ctx),
            Some(true)
        );
        assert!(!app.parameter_recording_pending());
        let row = &session(&app).document().manifest()["tracks"][0];
        let points = row["automation"][0]["points"].as_array().unwrap();
        assert!(points.len() <= ndms_session::MAX_BUILTIN_AUTOMATION_POINTS);
        assert_eq!(&points[..247], &old[..247]);
        assert_eq!(points.last().unwrap(), old.last().unwrap());
        assert_eq!(points[247]["beat"], old[247]["beat"]);
        assert_eq!(points[247]["value"], old[247]["value"]);
        assert_eq!(points[248]["beat"], 250.0);
        assert_eq!(points[249], json!({"beat":250.0,"value":0.0}));
        assert!(points.contains(&json!({"beat":256.0,"value":1.0})));
        assert_eq!(points[points.len() - 3], json!({"beat":262.0,"value":0.0}));
        assert_eq!(points[points.len() - 2]["beat"], 263.0);
        assert_eq!(points[points.len() - 2]["value"], 0.0);
        assert!(app.notice.as_ref().unwrap().message.contains("reduced"));
        app.dispatch(Action::Undo, &ctx);
        assert!(session(&app).document().manifest() == &previous);
        assert!(!session(&app).can_undo());
    }

    #[test]
    fn f1022_saturated_lane_reports_the_rejection_before_starting_a_pass() {
        let ctx = Context::default();
        let points = (0..ndms_session::MAX_BUILTIN_AUTOMATION_POINTS)
            .map(|beat| json!({"beat":beat,"value":0.5}))
            .collect::<Vec<_>>();
        let manifest = json!({"formatVersion":39,"tracks":[{"type":0,"volume":1.0,
            "automation":[{"target":0,"points":points}]}]});
        let doc = ProjectDocument::new().with_manifest(manifest).unwrap();
        let mut app = Desktop::empty(None, vec![]);
        app.workspace = Some(Workspace::new(doc, &ctx, false));
        let previous = session(&app).document().manifest().clone();
        let track = session(&app).track_id(0).unwrap();
        app.dispatch(Action::ToggleTempoRecording, &ctx);
        app.playback.playing = true;
        app.playback.beat = 260.0;
        app.dispatch(
            Action::ControllerCommands(vec![Command::SetVolume { track, value: 0.25 }]),
            &ctx,
        );
        assert!(!app.parameter_recording_pending());
        let notice = app.notice.as_ref().unwrap();
        assert!(
            notice.error
                && notice
                    .message
                    .contains("insufficient space to start recording")
        );
        app.dispatch(Action::Stop, &ctx);
        assert!(session(&app).document().manifest() == &previous);
        assert!(!session(&app).can_undo());
    }

    #[test]
    fn recorded_effect_values_are_heard_on_tracks_and_the_master() {
        use ndms_engine::{EffectId, EffectTarget, NodeId};
        let ctx = Context::default();
        let device = json!({"builtinKind":4});
        let document = ProjectDocument::new()
            .with_manifest(
                json!({"formatVersion":39,"tracks":[{"type":0,"devices":[device]}],
                "master":{"devices":[{"builtinKind":1},device]}}),
            )
            .unwrap();
        let mut app = Desktop::empty(None, vec![]);
        app.workspace = Some(Workspace::new(document, &ctx, false));
        app.dispatch(Action::ToggleTempoRecording, &ctx);
        app.playback.playing = true;
        app.playback.beat = 2.0;
        let track = session(&app).track_id(0).unwrap();
        let track = session(&app).device_id(track, DeviceKind::Audio, 0);
        let master = session(&app).master_audio_device_id(1);
        for (device, node, slot, value) in [
            (track, NodeId::Track(0), 0, -3.),
            (master, NodeId::Master, 1, -9.),
        ] {
            app.dispatch(
                Action::ControllerCommands(vec![Command::SetDeviceParameter {
                    device: device.unwrap(),
                    index: 0,
                    value,
                }]),
                &ctx,
            );
            let slot = Some(slot);
            let target = EffectTarget::Insert(EffectId { node, slot });
            let heard = app.parameter_recording.effect_previews(session(&app));
            assert!(heard.contains(&(target, 0, value as f32)), "{heard:?}");
        }
    }

    #[test]
    fn f1022_controller_pass_survives_mute_pointer_commit_and_graph_preparation() {
        let ctx = Context::default();
        let (mut app, track) = arm(&ctx);
        let gain = |value| Command::SetVolume { track, value };
        app.dispatch(
            Action::ControllerCommands(vec![gain(0.25), Command::SetMute { track, value: true }]),
            &ctx,
        );
        assert_eq!(
            session(&app).document().manifest()["tracks"][0]["mute"],
            true
        );

        // A pointer click elsewhere can commit while the controller is latched.
        app.playback.beat = 3.0;
        app.dispatch(
            Action::PanelCommands(
                session(&app).stamp(),
                vec![Command::SetPan { track, value: 0.5 }],
            ),
            &ctx,
        );
        app.playback.preparing = true;
        app.playback.beat = 4.0;
        app.dispatch(Action::ControllerCommands(vec![gain(0.75)]), &ctx);
        let _ = ctx.run(Default::default(), |ctx| app.record_parameter_drags(ctx));

        app.modal = Some(crate::Modal::Rename {
            track,
            value: "New name".into(),
            initial_focus: false,
        });
        app.playback.beat = 5.0;
        let _ = ctx.run(Default::default(), |ctx| app.record_parameter_drags(ctx));
        app.dispatch(Action::ControllerCommands(vec![gain(0.9)]), &ctx);
        assert_eq!(
            session(&app).document().manifest()["tracks"][0]["volume"],
            1.0
        );
        app.modal = None;
        app.playback.beat = 6.0;
        app.dispatch(Action::Stop, &ctx);

        let saved = &session(&app).document().manifest()["tracks"][0];
        assert_eq!(saved["volume"], 0.75);
        assert_eq!(saved["pan"], 0.5);
        assert_eq!(
            saved["automation"][1]["points"],
            json!([
                {"beat":2.0,"value":1.0},{"beat":2.0,"value":0.25},
                {"beat":4.0,"value":0.75},{"beat":6.0,"value":0.75}
            ])
        );
        app.dispatch(Action::Undo, &ctx);
        let track_row = &session(&app).document().manifest()["tracks"][0];
        assert_eq!(track_row["volume"], 1.0);
        assert_eq!(track_row["pan"], 0.5);
        assert_eq!(track_row["mute"], true);
    }

    #[test]
    fn f1022_pointer_cancel_leaves_the_latch_and_undo_preserves_the_previous_edit() {
        let ctx = Context::default();
        let (mut app, track) = arm(&ctx);
        let gain = |value| Command::SetVolume { track, value };
        let pan = Command::SetPan { track, value: 0.5 };
        app.dispatch(
            Action::Commands(vec![Command::RenameTrack {
                track,
                name: "Before latch".into(),
            }]),
            &ctx,
        );
        let previous = session(&app).document().manifest().clone();
        let stamp = session(&app).stamp();
        app.dispatch(Action::ControllerCommands(vec![gain(0.25)]), &ctx);

        app.playback.beat = 3.0;
        let _ = ctx.run(Default::default(), |ctx| {
            super::touch(ctx, stamp, gain(0.9), false);
            super::touch(ctx, stamp, pan.clone(), false);
            app.record_parameter_drags(ctx);
        });
        let _ = ctx.run(
            egui::RawInput {
                focused: false,
                ..Default::default()
            },
            |ctx| {
                app.record_parameter_drags(ctx);
                app.dispatch(
                    Action::PanelCommands(stamp, vec![pan.clone(), gain(0.9)]),
                    ctx,
                );
            },
        );
        assert_eq!(session(&app).document().manifest(), &previous);
        assert!(app.dirty());

        app.playback.beat = 4.0;
        app.dispatch(Action::Undo, &ctx);
        assert_eq!(session(&app).document().manifest(), &previous);
        assert!(session(&app).can_undo());
        app.dispatch(Action::Redo, &ctx);
        let row = &session(&app).document().manifest()["tracks"][0];
        assert_eq!(row["volume"], 0.25);
        assert!(row.get("pan").is_none());
        assert_eq!(
            row["automation"][0]["points"][2],
            json!({"beat":4.0,"value":0.25})
        );
    }

    #[test]
    fn f1022_seek_finishes_the_active_pointer_before_the_playhead_jumps() {
        let ctx = Context::default();
        let (mut app, track) = arm(&ctx);
        let stamp = session(&app).stamp();
        let gain = |value| Command::SetVolume { track, value };
        let _ = ctx.run(Default::default(), |ctx| {
            super::touch(ctx, stamp, gain(0.25), false);
            app.record_parameter_drags(ctx);
        });
        app.playback.beat = 4.0;
        app.dispatch(Action::ControllerCommands(vec![gain(0.75)]), &ctx);
        app.dispatch(Action::Seek(1.0), &ctx);

        let saved = &session(&app).document().manifest()["tracks"][0];
        assert_eq!(saved["volume"], 0.25);
        assert_eq!(
            saved["automation"][0]["points"],
            json!([
                {"beat":2.0,"value":1.0},{"beat":2.0,"value":0.25},
                {"beat":4.0,"value":0.25}
            ])
        );
        assert_eq!(app.playback.beat, 1.0);
        assert!(app.playback.playing);
    }

    #[test]
    fn f1022_project_transition_reviews_the_pending_write_and_uses_its_own_generation() {
        let ctx = Context::default();
        let (mut app, track) = arm(&ctx);
        let stamp = session(&app).stamp();
        app.dispatch(
            Action::ControllerCommands(vec![Command::SetVolume { track, value: 0.25 }]),
            &ctx,
        );
        assert!(app.dirty());
        assert!(!session(&app).is_dirty());
        app.playback.beat = 5.0;
        app.dispatch(Action::Transition(crate::Transition::New), &ctx);
        assert!(matches!(
            app.modal,
            Some(crate::Modal::Changes(crate::Transition::New))
        ));
        assert_eq!(session(&app).stamp().generation, stamp.generation);
        assert_eq!(
            session(&app).document().manifest()["tracks"][0]["automation"][0]["points"][2],
            json!({"beat":5.0,"value":0.25})
        );

        app.perform(crate::Transition::New, &ctx);
        assert_ne!(session(&app).stamp().generation, stamp.generation);
        app.dispatch(Action::Stop, &ctx);
        assert!(!app.dirty());
        assert!(!session(&app).can_undo());
    }

    #[test]
    fn f1022_rhythm_bank_click_writes_a_step_at_the_playhead() {
        let doc = ProjectDocument::new()
            .with_manifest(json!({
                "formatVersion":39,
                "tracks":[{"type":1,"instrument":{"kind":12}}]
            }))
            .unwrap();
        let ctx = Context::default();
        let mut app = Desktop::empty(None, vec![]);
        app.workspace = Some(Workspace::new(doc, &ctx, false));
        let session = &app.workspace.as_ref().unwrap().session;
        let manifest = session.document().manifest().clone();
        let stamp = session.stamp();
        let track = session.track_id(0).unwrap();
        app.dispatch(Action::ToggleTempoRecording, &ctx);
        app.playback.playing = true;
        app.playback.beat = 4.0;
        app.dispatch(
            Action::PanelCommands(
                stamp,
                vec![Command::EditRhythm {
                    track,
                    edit: ndms_session::RhythmEdit::SelectBank { bank: 3 },
                }],
            ),
            &ctx,
        );
        let session = &app.workspace.as_ref().unwrap().session;
        assert_eq!(session.rhythm_state(track).unwrap().current_bank, 3);
        let lane = &session.document().manifest()["tracks"][0]["automation"][0];
        assert_eq!(lane["pluginParamId"], "bank");
        assert_eq!(
            lane["points"],
            json!([
                {"beat":4.0,"value":0.0},
                {"beat":4.0,"value":1.0}
            ])
        );
        app.dispatch(Action::Undo, &ctx);
        let session = &app.workspace.as_ref().unwrap().session;
        assert_eq!(session.document().manifest(), &manifest);
        assert!(!session.can_undo());
    }

    #[test]
    fn f1022_controller_parameters_latch_through_stop_and_share_one_undo() {
        let manifest = json!({
            "formatVersion":39,"transport":{"bpm":120,"masterVolume":1.0,"timeSigDenominator":4,"timeSigNumerator":4},
            "tracks":[{"type":0,"name":"Track","volume":1.0,
                "devices":[{"builtinKind":4}],
                "automation":[{"target":0,"points":[
                    {"beat":0,"value":1.0},{"beat":3,"value":0.6},{"beat":10,"value":1.2}
                ]}]}]
        });
        let doc = ProjectDocument::new()
            .with_manifest(manifest.clone())
            .unwrap();
        let ctx = Context::default();
        let mut app = Desktop::empty(None, vec![]);
        app.workspace = Some(Workspace::new(doc, &ctx, false));
        let track = session(&app).track_id(0).unwrap();
        let device = session(&app)
            .device_id(track, DeviceKind::Audio, 0)
            .unwrap();
        let gain = |value| Command::SetVolume { track, value };

        app.dispatch(Action::ToggleTempoRecording, &ctx);
        app.playback.playing = true;
        app.playback.beat = 2.0;
        app.dispatch(
            Action::ControllerCommands(vec![
                gain(0.25),
                Command::SetDeviceParameter {
                    device,
                    index: 0,
                    value: -3.0,
                },
            ]),
            &ctx,
        );
        app.playback.beat = 4.0;
        app.hold_parameter_latches();
        app.playback.beat = 5.0;
        app.dispatch(Action::ControllerCommands(vec![gain(0.75)]), &ctx);
        assert_eq!(session(&app).document().manifest(), &manifest);
        assert!(!session(&app).can_undo());
        app.playback.beat = 8.0;
        app.dispatch(Action::Stop, &ctx);

        let saved = session(&app).document().manifest();
        let volume = &saved["tracks"][0]["automation"][0]["points"];
        assert_eq!(volume.as_array().unwrap().len(), 7);
        assert_eq!(volume[2]["beat"], 2.0);
        assert_eq!(volume[2]["value"], 0.25);
        assert_eq!(volume[3]["beat"], 4.0);
        assert_eq!(volume[3]["value"], 0.25);
        assert_eq!(volume[4]["beat"], 5.0);
        assert_eq!(volume[4]["value"], 0.75);
        assert_eq!(volume[5]["beat"], 8.0);
        assert_eq!(volume[5]["value"], 0.75);
        assert_eq!(
            volume[6],
            manifest["tracks"][0]["automation"][0]["points"][2]
        );
        let device_lane = &saved["tracks"][0]["automation"][1];
        assert_eq!(device_lane["target"], 2);
        assert_eq!(device_lane["points"][2]["beat"], 8.0);
        assert_eq!(device_lane["points"][2]["value"], -3.0);
        assert_eq!(saved["tracks"][0]["devices"][0]["params"][0], -3.0);
        let mut renderer =
            ndms_engine::Renderer::prepare(session(&app).document(), 48_000).unwrap();
        let effect = ndms_engine::EffectId {
            node: ndms_engine::NodeId::Track(0),
            slot: Some(0),
        };
        for (beat, expected) in [(1, 0.0), (7, -3.0)] {
            renderer.seek(beat * 24_000);
            renderer.render(64, 64).unwrap();
            assert_eq!(
                renderer.automated_effect_parameter(effect, 0),
                Some(expected)
            );
        }
        app.dispatch(Action::Undo, &ctx);
        assert_eq!(session(&app).document().manifest(), &manifest);
        assert!(!session(&app).can_undo());

        app.dispatch(Action::ControllerCommands(vec![gain(0.5)]), &ctx);
        let stopped = session(&app).document().manifest();
        assert_eq!(stopped["tracks"][0]["volume"], 0.5);
        assert_eq!(
            stopped["tracks"][0]["automation"],
            manifest["tracks"][0]["automation"]
        );
    }

    #[test]
    fn pendulum_reset_returns_inside_its_own_take_at_loop_and_stop_boundaries() {
        use crate::record::{Capture, Phase, RecordingAction, live_midi::tests::event};
        use ndms_recording::RecordingSpan;

        let ctx = Context::default();
        let temp = tempfile::tempdir().unwrap();
        let doc = ProjectDocument::new()
            .with_manifest(json!({
                "formatVersion":39, "transport":{"bpm":120},
                "tracks":[{"type":1, "armed":true, "instrument":{"kind":8}}]
            }))
            .unwrap();
        let mut app = Desktop::empty(None, vec![]);
        app.workspace = Some(Workspace::new(doc, &ctx, false));
        let song = session(&app);
        let stamp = song.stamp();
        let device = song
            .device_id_at_track_index(0, DeviceKind::Instrument, 0)
            .unwrap();
        let (capture, mut input) = Capture::synthetic_midi_preview(
            temp.path(),
            song,
            RecordingSpan {
                start: 0,
                punch_in: None,
                punch_out: None,
                loop_frames: Some(24000),
                project_loop: None,
            },
            &[0],
            true,
        );
        app.recording.phase = Phase::Capturing(Box::new(capture));
        for frame in [0, 24000] {
            assert_eq!(
                input.push(stamp.generation, frame + 1, &[event(0, false)]),
                1
            );
            assert_eq!(
                input.push(stamp.generation, frame + 6000, &[event(0, true)]),
                1
            );
        }
        for frame in [23999, 24000, 35999, 36000] {
            let Phase::Capturing(capture) = &mut app.recording.phase else {
                panic!("missing take");
            };
            capture.preview_test_clock(frame);
            let _ = ctx.run(Default::default(), |ctx| {
                if matches!(frame, 23999 | 35999) {
                    super::trigger(ctx, stamp, device, 25);
                }
                app.record_parameter_drags(ctx);
            });
        }
        app.dispatch(Action::Recording(RecordingAction::Stop), &ctx);
        app.finish_take(&ctx);
        for (take, end) in [(1, 0.5), (0, 1.)] {
            app.recording_action(RecordingAction::SelectTake(take), &ctx);
            let Phase::Review(review) = &app.recording.phase else {
                panic!("missing review");
            };
            let (doc, _) = review
                .save_to(&temp.path().join(format!("take{take}.nota")), false)
                .unwrap();
            let lane = &doc.manifest()["tracks"][0]["automation"][0];
            assert_eq!(lane["pluginParamId"], "reset");
            let points = lane["points"].as_array().unwrap();
            assert_eq!(points.len(), 3);
            assert_eq!(points[0]["value"], 0.);
            assert_eq!(points[1]["value"], 1.);
            assert!((points[1]["beat"].as_f64().unwrap() - end + 1. / 24000.).abs() < 1e-12);
            assert_eq!(points[2]["beat"], end);
            assert_eq!(points[2]["value"], 0.);
            assert_eq!(
                session(&app).document().manifest()["tracks"][0]["automation"][0],
                *lane
            );
        }
        app.dispatch(Action::Undo, &ctx);
        assert!(!session(&app).can_undo());
        assert!(session(&app).document().manifest()["tracks"][0]["automation"].is_null());
    }

    #[test]
    fn pendulum_reset_spans_one_frame_at_the_render_rate() {
        use ndms_transport::{TempoMap, TempoPoint};

        let tempo = TempoMap::from_points(&[
            TempoPoint {
                beat: 0.,
                bpm: 72.,
                curve: 0.2,
            },
            TempoPoint {
                beat: 4.,
                bpm: 172.,
                curve: 0.,
            },
        ])
        .unwrap();
        for rate in [44_100, 48_000, 96_000] {
            for beat in [0., 1.456, 3.9999999, 8.] {
                let end = super::trigger_return(&tempo, beat, rate);
                let span = tempo.sample_at(end, rate) - tempo.sample_at(beat, rate);
                assert!(
                    (span - 1.).abs() < 1e-6,
                    "{beat} at {rate} Hz, {span} frames"
                );
            }
        }
    }

    #[test]
    fn pendulum_trigger_ignores_stale_panels_and_preserves_other_numeric_controls() {
        let ctx = Context::default();
        let doc = ProjectDocument::new()
            .with_manifest(json!({
                "formatVersion":39, "tracks":[
                    {"type":1,"instrument":{"kind":8}},
                    {"type":1,"instrument":{"kind":15}}
                ]
            }))
            .unwrap();
        let mut app = Desktop::empty(None, vec![]);
        app.workspace = Some(Workspace::new(doc, &ctx, false));
        app.dispatch(Action::ToggleTempoRecording, &ctx);
        app.playback.playing = true;
        app.playback.beat = 1.;
        let stamp = session(&app).stamp();
        let device = |i| {
            session(&app)
                .device_id_at_track_index(i, DeviceKind::Instrument, 0)
                .unwrap()
        };
        let pendulum = device(0);
        let consort = device(1);
        super::trigger(&ctx, stamp, pendulum, 25);
        app.dispatch(
            Action::PanelCommands(
                stamp,
                vec![Command::SetDeviceParameter {
                    device: consort,
                    index: 25,
                    value: 0.625,
                }],
            ),
            &ctx,
        );
        assert_ne!(session(&app).stamp(), stamp);
        let before = session(&app).document().manifest().clone();
        app.record_parameter_drags(&ctx);
        assert_eq!(session(&app).document().manifest(), &before);
        assert!(before["tracks"][0]["automation"].is_null());
        let lane = &before["tracks"][1]["automation"][0];
        assert_ne!(lane["pluginParamId"], "reset");
        let points = lane["points"].as_array().unwrap();
        assert_eq!(points.last().unwrap()["value"], 0.625);
        assert!(points.iter().all(|p| p["beat"] == 1.));
        app.playback.playing = false;
        super::trigger(&ctx, session(&app).stamp(), pendulum, 25);
        app.record_parameter_drags(&ctx);
        assert_eq!(session(&app).document().manifest(), &before);
    }

    #[test]
    fn f1586_recording_random_lock_writes_lock_automation_when_lock_bar_also_changes() {
        let ctx = Context::default();
        let doc = ProjectDocument::new()
            .with_manifest(json!({
                "formatVersion": 39,
                "tracks": [{
                    "type": 1,
                    "instrument": {"kind": 0},
                    "midiEffects": [{"kind": 5}]
                }]
            }))
            .unwrap();
        let mut app = Desktop::empty(None, vec![]);
        app.workspace = Some(Workspace::new(doc, &ctx, false));
        app.dispatch(Action::ToggleTempoRecording, &ctx);
        app.playback.playing = true;
        app.playback.beat = 12.5;
        let stamp = session(&app).stamp();
        let random = session(&app)
            .device_id_at_track_index(0, DeviceKind::Midi, 0)
            .unwrap();
        app.dispatch(
            Action::PanelCommands(
                stamp,
                vec![
                    Command::SetDeviceParameter {
                        device: random,
                        index: 9,
                        value: 1.0,
                    },
                    Command::SetDeviceParameter {
                        device: random,
                        index: 12,
                        value: 3.0,
                    },
                ],
            ),
            &ctx,
        );
        let manifest = session(&app).document().manifest();
        // Lock Bar (index 12) is updated on the device, and Locked (index 9) is recorded to automation.
        assert_eq!(manifest["tracks"][0]["midiEffects"][0]["params"][12], 3.0);
        let lanes = manifest["tracks"][0]["automation"]
            .as_array()
            .expect("Lock automation lane created");
        assert!(
            lanes.iter().any(|lane| lane["target"] == 4
                && lane["deviceIndex"] == 0
                && lane["paramIndex"] == 9
                && lane["points"]
                    .as_array()
                    .is_some_and(|points| points.iter().any(|p| p["value"] == 1.0))),
            "{lanes:?}"
        );
    }
}
