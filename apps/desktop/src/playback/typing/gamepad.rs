// SPDX-License-Identifier: AGPL-3.0-only
// Built-in layout follows Nota DAW. Copyright (c) 2026 Nota DAW Team and contributors.

use std::{
    collections::BTreeMap,
    path::{Path, PathBuf},
    time::{Duration, Instant},
};

use eframe::egui::{Context, Grid, Ui};
use ndms_io::gamepad::{self, ButtonEdge, Device, Event, Gamepad, PadId, Poll};
use ndms_midi::MidiEventKind;
use ndms_realtime::{Control, GraphStamp, LiveMidiSubmitError};

use super::Typing;
use crate::{midi_monitor::GamepadActivity, settings::Language};

const NOTE_PITCHES: [i16; 8] = [60, 62, 64, 65, 67, 69, 71, 72];

#[derive(Clone, Copy)]
enum Action {
    Note(u8),
    Octave(i8),
    Velocity(i8),
}

impl Action {
    fn for_button(button: i32, octave: i8) -> Option<Self> {
        Some(match button {
            gamepad::DPAD_UP => Self::Octave(1),
            gamepad::DPAD_DOWN => Self::Octave(-1),
            gamepad::DPAD_LEFT => Self::Velocity(-10),
            gamepad::DPAD_RIGHT => Self::Velocity(10),
            _ => {
                let index = usize::try_from(button.checked_sub(1)?).ok()?;
                let base = NOTE_PITCHES.get(index)?;
                Self::Note((base + i16::from(octave.clamp(-4, 4)) * 12) as u8)
            }
        })
    }

    fn label(self, language: Language) -> String {
        match self {
            Self::Note(pitch) => crate::editor::note_name(pitch),
            Self::Octave(delta) => language
                .text(if delta > 0 {
                    "Octave up"
                } else {
                    "Octave down"
                })
                .to_owned(),
            Self::Velocity(delta) => language
                .text(if delta > 0 {
                    "Velocity up"
                } else {
                    "Velocity down"
                })
                .to_owned(),
        }
    }
}

enum Activity {
    Default(Action),
    Mapped(String),
}

impl Activity {
    fn label(&self, language: Language) -> String {
        match self {
            Self::Default(action) => action.label(language),
            Self::Mapped(target) => format!("→ {target}"),
        }
    }
}

pub(super) struct Route {
    pub project: GraphStamp,
    pub live: Option<GraphStamp>,
    pub tracks: Vec<usize>,
    pub take: Option<(PathBuf, u64)>,
}

impl Route {
    fn accepts(&self, other: &Self) -> bool {
        self.project.generation == other.project.generation
            && self.tracks == other.tracks
            && self.take == other.take
            && (self.take.is_some()
                || (self.project == other.project && self.live.is_some() == other.live.is_some()))
    }
}

#[derive(Default)]
pub(super) struct Gamepads {
    input: Gamepad,
    enabled: bool,
    monitoring: bool,
    devices: Vec<Device>,
    activity: BTreeMap<PadId, (Activity, Instant)>,
    pub(super) held: BTreeMap<(PadId, i32), u8>,
    route: Option<Route>,
    seen_take_start: Option<u64>,
}

pub(super) fn host_time() -> u64 {
    #[cfg(any(target_os = "macos", target_os = "windows", target_os = "linux"))]
    return ndms_io::midi_host_time();
    #[cfg(not(any(target_os = "macos", target_os = "windows", target_os = "linux")))]
    0
}

impl Gamepads {
    pub(super) fn advance_fold(&mut self, previous: GraphStamp, next: GraphStamp) {
        self.continue_route(previous, next);
        if let Some(route) = &mut self.route
            && route.live == Some(previous)
        {
            route.live = Some(next);
        }
    }

    pub(super) fn continue_route(&mut self, previous: GraphStamp, next: GraphStamp) {
        if let Some(route) = &mut self.route
            && route.project == previous
        {
            route.project = next;
        }
    }

    pub(super) fn poll(&mut self, ctx: &Context, enabled: bool, inspect_devices: bool) -> Poll {
        let monitoring = enabled || inspect_devices;
        let was_monitoring = std::mem::replace(&mut self.monitoring, monitoring);
        let was_enabled = std::mem::replace(&mut self.enabled, enabled);
        if monitoring != was_monitoring {
            if monitoring {
                #[cfg(not(test))]
                self.input.start();
            } else {
                self.input.stop();
            }
        }
        if !enabled {
            self.activity.clear();
        }
        if !monitoring {
            return Poll::default();
        }
        ctx.request_repaint_after(Duration::from_millis(if enabled { 16 } else { 100 }));
        let mut poll = self.input.poll();
        // Drop gestures queued during discovery, including the frame that applies opt-in.
        if !enabled || (was_monitoring && !was_enabled) {
            poll.events.clear();
            poll.overrun = false;
        }
        if !enabled {
            poll.sampled_at = None;
        }
        poll
    }

    fn show(&self, ui: &mut Ui, language: Language) {
        let text = |label| language.text(label);
        if !self.enabled {
            ui.label(text("Gamepad input is off."));
        }
        let column_width = (ui.available_width() - ui.spacing().item_spacing.x) / 2.0;
        if self.devices.is_empty() {
            ui.colored_label(
                crate::theme::role("TextMuted"),
                text("No gamepad connected."),
            );
        } else {
            Grid::new("gamepad-devices")
                .max_col_width(column_width)
                .show(ui, |ui| {
                    ui.strong(text("Controller"));
                    ui.strong(text("Last input"));
                    ui.end_row();
                    for pad in &self.devices {
                        ui.label(pad.name.to_string_lossy());
                        if let Some((action, at)) = self.activity.get(&pad.id) {
                            let label = action.label(language);
                            if at.elapsed() < Duration::from_millis(450) {
                                ui.colored_label(crate::theme::role("Accent"), label);
                            } else {
                                // PreferencesWindow.cs:836
                                ui.colored_label(crate::theme::role("TextSecondary"), label);
                            }
                        } else {
                            ui.colored_label(crate::theme::role("TextTertiary"), "—");
                        }
                        ui.end_row();
                    }
                });
        }
        ui.separator();
        Grid::new("gamepad-layout")
            .max_col_width(column_width)
            .show(ui, |ui| {
                for (label, action) in [
                    ("Face buttons", "C4  D4  E4  F4"),
                    ("Bumpers and triggers", "G4  A4  B4  C5"),
                    ("D-pad ↑ / ↓", "Octave ±1"),
                    ("D-pad ← / →", "Velocity ±10"),
                ] {
                    ui.label(text(label));
                    ui.label(text(action));
                    ui.end_row();
                }
            });
        ui.small(text("Notes play on armed instrument tracks."));
        ui.small(text("Use MIDI Learn to map buttons, sticks, or trigger travel. A mapped button drives its assigned control."));
    }

    fn held_pitches(&self) -> impl Iterator<Item = u8> {
        let held = self
            .held
            .values()
            .fold(0u128, |mask, pitch| mask | (1 << pitch));
        (0..128).filter(move |pitch| held & (1 << pitch) != 0)
    }

    fn route_records(&self, take: Option<(&Path, u64)>) -> bool {
        take.is_some()
            && self
                .route
                .as_ref()
                .and_then(|route| route.take.as_ref())
                .map(|(path, start)| (path.as_path(), *start))
                == take
    }
}

pub(super) struct Output<'a> {
    pub control: Option<&'a mut Control>,
    pub take: Option<(&'a Path, u64)>,
    pub notes: Vec<(u64, MidiEventKind)>,
    pub error: Option<LiveMidiSubmitError>,
}

impl Output<'_> {
    fn note(
        &mut self,
        typing: &Typing,
        pitch: u8,
        down: bool,
        live: bool,
        record: bool,
        host_time: u64,
    ) -> bool {
        if record {
            self.notes
                .push((host_time, typing.note_kind(None, pitch, down)));
        }
        if live
            && let Some(control) = self.control.as_deref_mut()
            && let Some(route) = &typing.gamepads.route
            && let Some(graph) = route.live
            && let Err(error) = Typing::send_note(
                control,
                graph,
                &route.tracks,
                typing.note_kind(None, pitch, down),
            )
        {
            if down && graph != route.project && error == LiveMidiSubmitError::Stale {
                return true;
            }
            self.error = Some(error);
            return record;
        }
        true
    }
}

impl Typing {
    pub(super) fn gamepad_bind(
        &mut self,
        output: &mut Output<'_>,
        route: Option<Route>,
        rebind_keys: bool,
        poll: &Poll,
        host_time: u64,
    ) -> Option<u64> {
        let start = output.take.map(|(_, start)| start);
        let new_take = self.gamepads.seen_take_start != start;
        self.gamepads.seen_take_start = start;
        let since = route.as_ref().map(|_| start.unwrap_or(0));
        let same_route = match (&self.gamepads.route, &route) {
            (None, None) => true,
            (Some(before), Some(after)) => before.accepts(after),
            _ => false,
        };
        if same_route && !rebind_keys && !poll.overrun {
            if let (Some(before), Some(after)) = (&self.gamepads.route, &route)
                && before.live != after.live
            {
                if let Some(graph) = after.live {
                    self.restore_gamepad_notes(output, graph, &after.tracks);
                } else {
                    // The held buttons still belong to the recording while its monitor is unavailable.
                    for pitch in self.gamepads.held_pitches() {
                        if !self.keyboard_pitch_held(pitch) {
                            output.note(self, pitch, false, true, false, host_time);
                        }
                    }
                }
            }
            self.gamepads.route = route;
            return since;
        }
        if !poll.overrun {
            for &event in &poll.events {
                self.gamepad_release_event(output, event);
            }
        }
        self.release_gamepad(output, host_time, |_| true);
        self.gamepads.route = route;
        since.filter(|_| new_take && start.is_some() && !poll.overrun)
    }

    fn restore_gamepad_notes(&self, output: &mut Output<'_>, graph: GraphStamp, tracks: &[usize]) {
        let Some(control) = output.control.as_deref_mut() else {
            return;
        };
        // A graph can install before a queued press reaches the old renderer.
        if self.gamepads.held.is_empty() {
            return;
        }
        let pressed: Vec<_> = tracks
            .iter()
            .map(|&track| (track, control.pressed_pitches(graph, track)))
            .collect();
        for pitch in self.gamepads.held_pitches() {
            let missing: Vec<_> = pressed
                .iter()
                .filter_map(|&(track, pressed)| (pressed & (1 << pitch) == 0).then_some(track))
                .collect();
            if !missing.is_empty()
                && let Err(error) =
                    Typing::send_note(control, graph, &missing, self.note_kind(None, pitch, true))
            {
                output.error = Some(error);
            }
        }
    }

    pub(super) fn gamepad_events(
        &mut self,
        output: &mut Output<'_>,
        accepting_since: Option<u64>,
        octave: &mut i8,
        poll: Poll,
        mapped: GamepadActivity,
        now: u64,
    ) {
        self.gamepads.devices = poll.devices;
        let attached = |devices: &[Device], id| devices.iter().any(|pad| pad.id == id);
        self.gamepads
            .activity
            .retain(|&id, _| attached(&self.gamepads.devices, id));

        for event in poll.events {
            match event {
                Event::Button(edge) if edge.pressed => {
                    if let Some(target) = mapped.buttons.get(&(edge.pad, edge.button)) {
                        if attached(&self.gamepads.devices, edge.pad) {
                            self.gamepads.activity.insert(
                                edge.pad,
                                (Activity::Mapped(target.clone()), Instant::now()),
                            );
                        }
                    } else if let Some(action) = Action::for_button(edge.button, *octave) {
                        if attached(&self.gamepads.devices, edge.pad) {
                            self.gamepads
                                .activity
                                .insert(edge.pad, (Activity::Default(action), Instant::now()));
                        }
                        if accepting_since.is_some_and(|start| edge.host_time >= start) {
                            self.gamepad_action(output, octave, edge, action);
                        }
                    }
                }
                event => self.gamepad_release_event(output, event),
            }
        }
        for (pad, target) in mapped.axes {
            self.gamepads
                .activity
                .insert(pad, (Activity::Mapped(target), Instant::now()));
        }
        // The worker can stop without delivering its final disconnect events.
        let missing = self
            .gamepads
            .held
            .keys()
            .any(|&(id, _)| !self.gamepads.devices.iter().any(|pad| pad.id == id));
        if missing {
            let attached: Vec<_> = self.gamepads.devices.iter().map(|pad| pad.id).collect();
            self.release_gamepad(output, now, |(id, _)| !attached.contains(&id));
        }
    }

    fn gamepad_release_event(&mut self, output: &mut Output<'_>, event: Event) {
        match event {
            Event::Disconnected { pad, host_time } => {
                self.release_gamepad(output, host_time, |(id, _)| id == pad);
            }
            Event::Button(edge) if !edge.pressed => {
                self.release_gamepad(output, edge.host_time, |key| key == (edge.pad, edge.button));
            }
            Event::Button(_) => {}
        }
    }

    fn gamepad_action(
        &mut self,
        output: &mut Output<'_>,
        octave: &mut i8,
        edge: ButtonEdge,
        action: Action,
    ) {
        match action {
            Action::Note(pitch) => {
                let key = (edge.pad, edge.button);
                if self.gamepads.held.contains_key(&key) {
                    return;
                }
                let live = !self.pitch_held(pitch);
                let record = live && self.gamepads.route_records(output.take);
                if output.note(self, pitch, true, live, record, edge.host_time) {
                    self.gamepads.held.insert(key, pitch);
                }
            }
            Action::Octave(delta) => *octave = (*octave + delta).clamp(-4, 4),
            Action::Velocity(delta) => self.shift_velocity(delta),
        }
    }

    fn release_gamepad(
        &mut self,
        output: &mut Output<'_>,
        host_time: u64,
        release: impl Fn((PadId, i32)) -> bool,
    ) {
        let released = self
            .gamepads
            .held
            .extract_if(.., |key, _| release(*key))
            .fold(0u128, |mask, (_, pitch)| mask | (1 << pitch));
        if released == 0 {
            return;
        }
        let recording = self.gamepads.route_records(output.take);
        for pitch in (0..128).filter(|&pitch| released & (1 << pitch) != 0) {
            let live = !self.pitch_held(pitch);
            let record = recording && live;
            output.note(self, pitch, false, live, record, host_time);
        }
    }
}

impl super::super::Playback {
    pub(super) fn gamepad_graph(
        &self,
        session: &ndms_session::ProjectSession,
    ) -> Option<GraphStamp> {
        let target = super::stamp(session);
        if self.studio_ready(session) {
            Some(target)
        } else if self
            .routing_release
            .as_ref()
            .is_some_and(|release| release.target == target)
        {
            // Compatible routing keeps the old track indexes until the prepared graph arrives.
            self.snapshot
                .filter(|snapshot| {
                    snapshot.stamp.generation == target.generation
                        && !snapshot.closed
                        && !snapshot.faulted
                        && !snapshot.render_faulted
                })
                .map(|snapshot| snapshot.stamp)
        } else {
            None
        }
    }

    pub(super) fn continue_gamepad_route(&mut self, previous: GraphStamp, next: GraphStamp) {
        if self.output.is_none()
            || self
                .routing_release
                .as_ref()
                .is_some_and(|release| release.target == next)
        {
            self.typing.gamepads.continue_route(previous, next);
        }
    }

    pub(crate) fn show_gamepads(&self, ui: &mut Ui, language: Language) {
        self.typing.gamepads.show(ui, language);
    }
}

#[cfg(test)]
impl super::super::Playback {
    pub(crate) fn sample_gamepads(&mut self, samples: &[gamepad::Sample<'_>], host_time: u64) {
        self.typing.gamepads.input.sample(samples, host_time);
    }
}
