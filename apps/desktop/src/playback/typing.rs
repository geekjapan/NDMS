// SPDX-License-Identifier: AGPL-3.0-only

use eframe::egui::{Context, Event, Id, Key, KeyboardShortcut, Modifiers, ViewportId};
use ndms_engine::{LiveMidiEvent, TrackMap};
use ndms_midi::{MidiEvent, MidiEventKind};
use ndms_realtime::{Control, GraphStamp, LiveMidiSubmitError};

use super::held_keys::Live;
use super::{array, stamp};
use crate::held_input::{Input, Press};
use crate::settings::keys::is_pressed;
use crate::{Desktop, devices_editor::VoltBendPreview, focused_text};

mod gamepad;

const CONTROL: u8 = 255;
const PIANO_ACTIONS: usize = 17;
const PIANO_KEYS: usize = 2 * PIANO_ACTIONS;
const LOCAL: usize = 0;
const EDITOR: usize = 1;
const DETACHED: usize = 2;

/// The held notes of one kind of input, with the time each was pressed.
type Presses = std::collections::BTreeMap<u8, (u64, MidiEventKind)>;

#[derive(Clone, Default)]
pub(crate) struct TypingInput {
    viewport: ViewportId,
    keys: Vec<(Key, Modifiers, bool)>,
}

impl TypingInput {
    pub(crate) fn collect_detached(ctx: &Context) {
        if let Some(input) = Self::read(ctx) {
            ctx.data_mut(|data| data.insert_temp(Id::new("ndms.detached-typing"), input));
        }
    }

    fn take_detached(ctx: &Context) -> Option<Self> {
        ctx.data_mut(|data| data.remove_temp(Id::new("ndms.detached-typing")))
    }

    pub(crate) fn read(ctx: &Context) -> Option<Self> {
        if focused_text(ctx).is_some() || eframe::egui::Popup::is_any_open(ctx) {
            return None;
        }
        let viewport = ctx.viewport_id();
        ctx.input(|input| {
            if !input.focused
                || input
                    .events
                    .iter()
                    .any(|event| matches!(event, Event::WindowFocused(false) | Event::Ime(_)))
            {
                return None;
            }
            Some(Self {
                viewport,
                keys: input
                    .events
                    .iter()
                    .filter_map(|event| {
                        let Event::Key {
                            key,
                            pressed,
                            repeat: false,
                            modifiers,
                            ..
                        } = event
                        else {
                            return None;
                        };
                        Some((*key, *modifiers, *pressed))
                    })
                    .collect(),
            })
        })
    }
}

fn presses(input: Input, presses: &Presses) -> impl Iterator<Item = Press> + '_ {
    presses.values().map(move |&(at, kind)| Press {
        at,
        track: None,
        input,
        kind,
    })
}

/// The clock that stamps live input.
pub(super) fn host_time() -> u64 {
    #[cfg(any(target_os = "macos", target_os = "windows", target_os = "linux"))]
    return crate::record::host_time();
    #[cfg(not(any(target_os = "macos", target_os = "windows", target_os = "linux")))]
    0
}

pub(super) struct Typing {
    stamp: Option<GraphStamp>,
    armed: Vec<usize>,
    /// Record armed a track for the keys that are already down.
    armed_by_record: bool,
    audition: Option<(usize, u8)>,
    volt_bend: VoltBendPreview,
    keys: Option<[Option<KeyboardShortcut>; PIANO_KEYS]>,
    holds: [[Option<u8>; PIANO_KEYS]; 3],
    key_events: Vec<MidiEventKind>,
    presses: Presses,
    detached_viewport: Option<ViewportId>,
    octave: i8,
    velocity: u8,
    gamepads: gamepad::Gamepads,
}

impl Default for Typing {
    fn default() -> Self {
        Self {
            stamp: None,
            armed: Vec::new(),
            armed_by_record: false,
            audition: None,
            volt_bend: VoltBendPreview::default(),
            keys: None,
            holds: [[None; PIANO_KEYS]; 3],
            key_events: Vec::new(),
            presses: Default::default(),
            detached_viewport: None,
            octave: 0,
            velocity: 100,
            gamepads: gamepad::Gamepads::default(),
        }
    }
}

impl Typing {
    /// Keep the held keys on a graph that plays on from the old one.
    pub(super) fn follow(&mut self, old: GraphStamp, next: GraphStamp, tracks: Option<&TrackMap>) {
        if self.stamp == Some(old) {
            self.stamp = Some(next);
            if let Some(tracks) = tracks {
                self.armed = (self.armed.iter())
                    .filter_map(|&track| tracks.next(track))
                    .collect();
                self.audition =
                    (self.audition).and_then(|(track, pitch)| Some((tracks.next(track)?, pitch)));
            }
        }
        self.gamepads.follow(old, next, tracks);
    }

    fn bind(
        &mut self,
        mut live: Option<&mut Live<'_>>,
        graph: Option<(GraphStamp, Vec<usize>)>,
        keys: [Option<KeyboardShortcut>; PIANO_KEYS],
        keep_held: bool,
    ) -> bool {
        let (target, armed) =
            graph.map_or((None, Vec::new()), |(graph, armed)| (Some(graph), armed));
        if target != self.stamp || self.keys != Some(keys) {
            let continuing = keep_held && self.keys == Some(keys);
            if !continuing {
                for hand in [LOCAL, EDITOR, DETACHED] {
                    self.release(live.as_deref_mut(), hand);
                }
            }
            let _ = self.audition(live.map(|live| &mut *live.control), None);
            self.keys = Some(keys);
            self.stamp = target;
            self.armed = armed;
            return continuing && target.is_some();
        }
        false
    }

    /// Follow the armed tracks and return the new ones.
    fn change_arms(&mut self, live: Option<&mut Live<'_>>, next: Vec<usize>) -> Vec<usize> {
        if next == self.armed {
            return Vec::new();
        }
        if let Some(live) = live {
            let _ = live.let_go(|track, input| input == Input::KEYBOARD && !next.contains(&track));
        }
        let last = std::mem::replace(&mut self.armed, next);
        let joined = self.armed.iter().filter(|track| !last.contains(track));
        joined.copied().collect()
    }

    /// Play one track for an editor. Its note is apart from the keys that players hold.
    fn send_audition(
        &self,
        control: Option<&mut Control>,
        (track, pitch): (usize, u8),
        velocity: Option<f32>,
    ) -> Result<(), LiveMidiSubmitError> {
        let (Some(control), Some(graph)) = (control, self.stamp) else {
            return Ok(());
        };
        let note_id = 0xc000_0000_0000_0080 | u64::from(pitch);
        let kind = match velocity {
            Some(velocity) => MidiEventKind::NoteOn {
                note_id,
                pitch,
                velocity,
            },
            None => MidiEventKind::NoteOff {
                note_id,
                pitch,
                velocity: 0,
            },
        };
        let event = LiveMidiEvent::new(MidiEvent {
            frame_offset: 0,
            track,
            role: 0,
            channel: 0,
            kind,
        });
        let result = control.enqueue_live_midi(graph, &[event]);
        if velocity.is_none() && result == Err(LiveMidiSubmitError::Full) {
            control.release_live_voices();
        }
        result
    }

    fn press(&self, input: Input, pitch: u8) -> MidiEventKind {
        input.press(pitch, ndms_midi::normalized_velocity(self.velocity))
    }

    fn pitch_held(&self, pitch: u8) -> bool {
        self.holds.iter().flatten().any(|&p| p == Some(pitch))
    }

    fn continued_press(&self, pitch: u8) -> bool {
        self.pitch_held(pitch)
            && !self.key_events.iter().any(|kind| {
                matches!(kind, MidiEventKind::NoteOff { pitch: released, .. } if *released == pitch)
            })
    }

    fn shift_velocity(&mut self, delta: i8) {
        self.velocity = (i16::from(self.velocity) + i16::from(delta)).clamp(1, 127) as u8;
    }

    fn audition(
        &mut self,
        mut control: Option<&mut Control>,
        pressed: Option<(usize, u8, f32)>,
    ) -> Result<(), LiveMidiSubmitError> {
        if self.audition == pressed.map(|(track, pitch, _)| (track, pitch)) {
            return Ok(());
        }
        if let Some((track, pitch)) = self.audition.take() {
            self.send_audition(control.as_deref_mut(), (track, pitch), None)?;
        }
        if let Some((track, pitch, velocity)) = pressed {
            self.send_audition(control, (track, pitch), Some(velocity))?;
            self.audition = Some((track, pitch));
        }
        Ok(())
    }

    fn key(
        &mut self,
        live: Option<&mut Live<'_>>,
        hand: usize,
        step: usize,
        down: bool,
    ) -> Result<(), LiveMidiSubmitError> {
        if !down {
            if let Some(pitch) = self.holds[hand][step].take()
                && pitch != CONTROL
                && !self.pitch_held(pitch)
            {
                self.key_events.push(Input::KEYBOARD.lift(pitch, 0));
                if let Some(live) = live {
                    live.lift(Input::KEYBOARD, pitch)?;
                }
            }
            return Ok(());
        }
        if self.holds[hand][step].is_some() {
            return Ok(());
        }
        let pitch = match step % PIANO_ACTIONS {
            13 => {
                self.octave = (self.octave - 1).max(-4);
                CONTROL
            }
            14 => {
                self.octave = (self.octave + 1).min(4);
                CONTROL
            }
            15 => {
                self.shift_velocity(-10);
                CONTROL
            }
            16 => {
                self.shift_velocity(10);
                CONTROL
            }
            note => {
                let pitch = (60 + self.octave * 12 + note as i8) as u8;
                if !self.pitch_held(pitch) {
                    let press = self.press(Input::KEYBOARD, pitch);
                    self.key_events.push(press);
                    self.holds[hand][step] = Some(pitch);
                    let (Some(live), Some(graph)) = (live, self.stamp) else {
                        return Ok(());
                    };
                    let armed = self.armed.iter().copied();
                    return live.play(graph, armed, Input::KEYBOARD, &[press]);
                }
                pitch
            }
        };
        self.holds[hand][step] = Some(pitch);
        Ok(())
    }

    fn release(&mut self, mut live: Option<&mut Live<'_>>, hand: usize) {
        for step in 0..self.holds[hand].len() {
            let _ = self.key(live.as_deref_mut(), hand, step, false);
        }
    }
}

impl super::Playback {
    /// The next frame sounds the held keys on the track that Record has just armed.
    pub(crate) fn record_armed_a_track(&mut self) {
        self.typing.armed_by_record = true;
    }

    pub(crate) fn keyboard_pitches(&self) -> u128 {
        self.typing
            .holds
            .iter()
            .flatten()
            .filter_map(|&pitch| pitch)
            .filter(|&pitch| pitch != CONTROL)
            .chain(self.typing.gamepads.playing())
            .fold(0, |mask, pitch| mask | (1 << pitch))
    }

    /// The keys that are down on gamepads and Remote.
    pub(crate) fn held_presses(&self) -> Vec<Press> {
        let gamepads = &self.typing.gamepads.presses;
        presses(Input::GAMEPAD, gamepads)
            .chain(self.remote_input.presses())
            .collect()
    }

    /// Note when the running transport started, as the players' keys see it.
    fn follow_transport(&mut self, now: u64) {
        self.rolling_since = self.playing.then(|| self.rolling_since.unwrap_or(now));
    }

    pub(crate) fn keyboard_status(&self) -> Option<String> {
        let keys = self.typing.keys?;
        (!self.typing.armed.is_empty()).then(|| {
            format!(
                "Keyboard {}–{}  ·  Octave {:+}  ·  Velocity {}",
                keys[0]
                    .or(keys[PIANO_ACTIONS])
                    .map_or("—", |key| key.logical_key.name()),
                keys[12]
                    .or(keys[PIANO_ACTIONS + 12])
                    .map_or("—", |key| key.logical_key.name()),
                self.typing.octave,
                self.typing.velocity
            )
        })
    }
}

impl Desktop {
    pub(crate) fn typing_input(&mut self, ctx: &Context) {
        #[cfg(any(target_os = "macos", target_os = "linux", target_os = "windows"))]
        self.follow_hosted_recording();
        let previous = self.playback.keyboard_pitches();
        let keys = self.settings.current.piano_keys();
        let detached = TypingInput::take_detached(ctx);
        let audition = self.workspace.as_mut().and_then(|w| {
            let pattern = w.editor.take_pattern_audition();
            let roll = w.editor.take_roll_audition();
            let drum = crate::devices_editor::take_drum_audition(ctx, &w.session);
            let mosaic = crate::devices_editor::take_mosaic_audition(ctx, &w.session);
            mosaic
                .map(|(track, pitch)| (track, pitch, 0.75))
                .or(roll)
                .or_else(|| drum.or(pattern).map(|(track, pitch)| (track, pitch, 1.0)))
        });
        let project_available = self.workspace.is_some()
            && !self.exit_approved
            && !self.show_welcome
            && self.modal.is_none()
            && !self.operation_modal_active()
            && self.pending_project_save.is_none()
            && self.after_export.is_none();
        let available = project_available && !self.settings.is_open();
        // MainWindow.Gamepad.cs:77: Settings is its own window, so gamepad play and mappings
        // stay active while any settings page is open.
        let gamepad_project = project_available;
        let editing = available && !self.recording.busy();
        let taking_keys =
            available && (self.recording.preparing() || self.recording.accepts_live_input());
        let keyboard_available = editing || taking_keys;
        let gamepad_enabled = !self.exit_approved && self.settings.current.gamepad_input_enabled();
        let take = self
            .recording
            .gamepad_take()
            .map(|(path, start)| (path.to_owned(), start));
        let gamepad_mapping_available = gamepad_enabled
            && gamepad_project
            && (detached.is_some()
                || ctx.input(|input| {
                    input.focused && !input.events.contains(&Event::WindowFocused(false))
                }));
        let gamepad_available = gamepad_mapping_available
            && (!self.recording.busy()
                || self.recording.preparing()
                || self.recording.accepts_live_input()
                || take.is_some());
        let live_graph = (self.workspace.as_ref())
            .filter(|_| keyboard_available || gamepad_available)
            .and_then(|w| self.playback.live_graph(&w.session));
        let ready = self.workspace.as_ref().filter(|w| {
            (keyboard_available || gamepad_available) && self.playback.studio_ready(&w.session)
        });
        let piano_preview = ready
            .filter(|_| editing && self.export.is_none())
            .and_then(|w| {
                if self.arrangement_visible()
                    && let Some(preview) = w.arrangement.automation_preview(w.session.stamp())
                {
                    return super::piano_preview::Request::automation(&w.session, preview);
                }
                if !self.editor_visible && !w.editor.is_floating() {
                    return None;
                }
                if let Some(preview) = w.editor.automation_preview(w.session.stamp()) {
                    return super::piano_preview::Request::automation(&w.session, preview);
                }
                if let Some((clip, edit, command)) =
                    w.editor.clip_envelope_preview(w.session.stamp())
                {
                    return super::piano_preview::Request::clip(&w.session, clip, edit, command);
                }
                let (edit, commands) = w.editor.piano_preview(w.session.stamp())?;
                Some(super::piano_preview::Request::piano(
                    &w.session, edit, commands,
                ))
            });
        let inspect_gamepads = !self.exit_approved && self.settings.showing_gamepads();
        let poll = self
            .playback
            .typing
            .gamepads
            .poll(ctx, gamepad_enabled, inspect_gamepads);
        #[cfg(any(target_os = "macos", target_os = "linux", target_os = "windows"))]
        let controller_slots = self.controller_recording_slots();
        #[cfg(any(target_os = "macos", target_os = "linux", target_os = "windows"))]
        let inactive_poll = ndms_io::gamepad::Poll::default();
        #[cfg(any(target_os = "macos", target_os = "linux", target_os = "windows"))]
        let writing_parameters =
            gamepad_project && self.recording.arrangement_parameter_position().is_some();

        #[cfg(any(target_os = "macos", target_os = "linux", target_os = "windows"))]
        let (mapped, commands, launches, tools) = self.midi_monitor.map_gamepads(
            ctx,
            if gamepad_enabled {
                &poll
            } else {
                &inactive_poll
            },
            self.workspace.as_ref().map(|w| &w.session),
            self.workspace
                .as_ref()
                .and_then(crate::Workspace::selected_track),
            (
                gamepad_project && !self.recording.busy(),
                writing_parameters,
                gamepad_mapping_available,
                controller_slots.as_slice(),
            ),
            &mut self.device_editor,
        );
        #[cfg(not(any(target_os = "macos", target_os = "linux", target_os = "windows")))]
        let mapped = crate::midi_monitor::GamepadActivity::default();
        let recorded = self.workspace.as_ref().map_or_else(Vec::new, |workspace| {
            self.recording.slot_tracks(&workspace.session)
        });
        let route = self
            .workspace
            .as_ref()
            .filter(|_| gamepad_available)
            .map(|w| gamepad::Route {
                project: stamp(&w.session),
                live: live_graph.as_ref().map(|graph| graph.stamp),
                tracks: match &live_graph {
                    Some(graph) => graph.rows(live_tracks(&w.session, &recorded)),
                    None => live_tracks(&w.session, &recorded).collect(),
                },
                take: take.clone(),
            });
        let now = host_time();
        self.playback.follow_transport(now);
        let typing = &mut self.playback.typing;
        let mut live = self.playback.output.as_mut().map(|output| Live {
            control: output.control(),
            keys: &mut self.playback.held_keys,
        });
        if let Err(error) = self.playback.piano_preview.update(
            ctx,
            live.as_mut().map(|live| &mut *live.control),
            piano_preview,
        ) {
            self.playback.error = Some(error);
        }
        if let (Some(live), Some(workspace)) = (&mut live, ready) {
            live.follow(&workspace.session);
        }
        let mut output = gamepad::Output {
            live,
            take: take.as_ref().map(|(path, start)| (path.as_path(), *start)),
            notes: Vec::new(),
            error: None,
        };
        let overrun = poll.overrun;
        let sampled_at = poll.sampled_at;
        let receiving = typing.gamepad_bind(&mut output, route, &poll, now);
        let armed_by_record = ready.is_some() && std::mem::take(&mut typing.armed_by_record);
        let restore_keys = typing.bind(
            output.live.as_mut(),
            (live_graph.as_ref().zip(self.workspace.as_ref()))
                .map(|(graph, w)| (graph.stamp, graph.rows(armed_tracks(&w.session)))),
            keys,
            taking_keys,
        );
        let mut joined = Vec::new();
        if let (Some(graph), Some(workspace)) = (&live_graph, &self.workspace)
            // A take that arms a track starts with the graph that has it armed.
            && (ready.is_some() || !self.recording.preparing())
        {
            let pending = self.recording.pending_arms(&workspace.session);
            let tracks = keyboard_tracks(&workspace.session, |index, armed| {
                recorded.contains(&index)
                    || workspace
                        .session
                        .track_id(index)
                        .and_then(|track| pending.as_ref()?.get(&track))
                        .copied()
                        .unwrap_or(armed)
            });
            joined = typing.change_arms(output.live.as_mut(), graph.rows(tracks));
        }
        if let Err(error) = typing.audition(
            output.live.as_mut().map(|live| &mut *live.control),
            (live_graph.as_ref().filter(|_| editing).zip(audition)).and_then(
                |(graph, (track, pitch, velocity))| {
                    Some((*graph.rows([track]).first()?, pitch, velocity))
                },
            ),
        ) {
            self.playback.error = Some(format!("Note audition was dropped. {error}"));
        }
        typing.volt_bend.update(
            ctx,
            output.live.as_mut().map(|live| &mut *live.control),
            self.workspace.as_ref().map(|workspace| &workspace.session),
            editing && ready.is_some(),
        );
        let claims = keys.map(|key| key.and_then(typing_key_token));
        let editor = self.device_editor.editor_input(
            ctx,
            (keyboard_available && !typing.armed.is_empty()).then_some(&claims),
        );
        let local =
            if keyboard_available && detached.is_none() && !self.ime_active && !self.ime_input {
                TypingInput::read(ctx)
            } else {
                None
            };
        let detached = detached.filter(|_| keyboard_available);
        let viewport = detached.as_ref().map(|input| input.viewport);
        if typing.detached_viewport != viewport {
            typing.release(output.live.as_mut(), DETACHED);
            typing.detached_viewport = viewport;
        }
        for (hand, active) in [(LOCAL, local.is_some()), (EDITOR, editor.is_some())] {
            if !active {
                typing.release(output.live.as_mut(), hand);
            }
        }
        let mut submit = |hand, step, down| {
            if let Err(e) = typing.key(output.live.as_mut(), hand, step, down) {
                self.playback.error = Some(format!("Keyboard note was dropped. {e}"));
            }
        };
        for (hand, input) in [(LOCAL, local), (DETACHED, detached)] {
            if let Some(input) = input {
                for (key, modifiers, down) in input.keys {
                    for (step, binding) in keys.iter().enumerate() {
                        // A note ends with its key, whatever else is still held.
                        if binding.is_some_and(|binding| {
                            if down {
                                is_pressed(binding, key, modifiers)
                            } else {
                                binding.logical_key == key
                            }
                        }) {
                            submit(hand, step, down);
                        }
                    }
                }
            }
        }
        if let Some(events) = editor {
            for event in events {
                if let Some(step) = claims.iter().position(|&token| token == Some(event.token)) {
                    submit(EDITOR, step, event.down);
                }
            }
        }
        let silent = if restore_keys {
            typing.armed.clone()
        } else if armed_by_record && taking_keys {
            joined
        } else {
            Vec::new()
        };
        if !silent.is_empty()
            && let (Some(live), Some(graph)) = (&mut output.live, typing.stamp)
        {
            let presses = typing
                .presses
                .iter()
                .filter(|&(&pitch, _)| typing.continued_press(pitch))
                .map(|(_, &(_, kind))| kind);
            if let Err(error) = live.restore(graph, &silent, Input::KEYBOARD, presses) {
                self.playback.error = Some(format!("Keyboard note was dropped. {error}"));
            }
        }
        if self.recording.accepts_live_input() {
            let held: Vec<_> = presses(Input::KEYBOARD, &typing.presses)
                .filter(|press| match press.kind {
                    MidiEventKind::NoteOn { pitch, .. } => typing.continued_press(pitch),
                    _ => false,
                })
                .collect();
            self.recording.hold_keyboard(&held);
        }
        if !typing.key_events.is_empty()
            && self.recording.accepts_live_input()
            && let Some(workspace) = &self.workspace
        {
            for track in live_tracks(&workspace.session, &recorded) {
                for &kind in &typing.key_events {
                    self.recording.record_virtual_midi(
                        now,
                        Input::KEYBOARD,
                        MidiEvent {
                            track,
                            frame_offset: 0,
                            role: 0,
                            channel: 0,
                            kind,
                        },
                    );
                }
            }
        }
        for kind in typing.key_events.drain(..) {
            match kind {
                MidiEventKind::NoteOn { pitch, .. } => {
                    typing.presses.insert(pitch, (now, kind));
                }
                MidiEventKind::NoteOff { pitch, .. } => {
                    typing.presses.remove(&pitch);
                }
                _ => {}
            }
        }
        let mut octave = self.settings.current.gamepad_octave;
        typing.gamepad_events(&mut output, receiving, &mut octave, poll, mapped, now);
        self.settings.set_gamepad_octave(octave);
        self.recording
            .record_gamepad_notes(sampled_at.unwrap_or(now), output.notes, overrun);
        if let Some(error) = output.error {
            self.playback.error = Some(format!("Gamepad note was dropped. {error}"));
        } else if overrun {
            self.playback.error =
                Some("Gamepad input overflowed. Held notes were released.".into());
        }
        #[cfg(any(target_os = "macos", target_os = "linux", target_os = "windows"))]
        self.record_hosted_moves(ctx);
        #[cfg(any(target_os = "macos", target_os = "linux", target_os = "windows"))]
        for launch in launches {
            self.controller_launch(ctx, launch);
        }
        #[cfg(any(target_os = "macos", target_os = "linux", target_os = "windows"))]
        if !commands.is_empty() && writing_parameters {
            self.dispatch(crate::Action::ControllerCommands(commands), ctx);
        } else if !commands.is_empty() && !self.recording.busy() {
            let commands = self.controller_parameter_commands(commands);
            self.edit(ctx, |session| {
                session.apply_manual(session.stamp(), &commands)
            });
        }
        #[cfg(any(target_os = "macos", target_os = "linux", target_os = "windows"))]
        if !writing_parameters && let Some(workspace) = &self.workspace {
            self.scripts
                .queue_midi_tools(&workspace.session, ctx, tools);
        }
        if previous != self.playback.keyboard_pitches() {
            ctx.request_repaint();
        }
    }
}

fn armed_tracks(session: &ndms_session::ProjectSession) -> impl Iterator<Item = usize> + '_ {
    keyboard_tracks(session, |_, armed| armed)
}

fn live_tracks<'a>(
    session: &'a ndms_session::ProjectSession,
    recorded: &'a [usize],
) -> impl Iterator<Item = usize> + 'a {
    keyboard_tracks(session, |index, armed| armed || recorded.contains(&index))
}

fn keyboard_tracks<'a>(
    session: &'a ndms_session::ProjectSession,
    enabled: impl Fn(usize, bool) -> bool + 'a,
) -> impl Iterator<Item = usize> + 'a {
    array(&session.document().manifest()["tracks"])
        .iter()
        .enumerate()
        .filter_map(move |(index, track)| {
            // MidiInputFilter.h:33: in All-Inputs mode, non-hardware inputs pass on any channel mask.
            (track["type"] == 1
                && enabled(index, track["armed"] == true)
                && ndms_session::MidiInputRouting::from_track(track).channels_for(None) != 0)
                .then_some(index)
        })
}

/// A plug-in's window passes on single letters only.
fn typing_key_token(binding: KeyboardShortcut) -> Option<i32> {
    match binding.logical_key.name().as_bytes() {
        &[letter] if letter.is_ascii_alphabetic() && binding.modifiers == Modifiers::NONE => {
            Some(letter.into())
        }
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::super::held_keys::HeldKeys;
    use super::*;
    use crate::settings::Preferences;
    use ndms_engine::{LIVE_MIDI_CAPACITY, Renderer};
    use ndms_project::ProjectDocument;
    use ndms_realtime::{AudioEndpoint, connect};
    use ndms_session::ProjectSession;
    use serde_json::json;

    fn bound(session: &ProjectSession) -> (GraphStamp, Vec<usize>) {
        (stamp(session), armed_tracks(session).collect())
    }

    pub(super) fn setup() -> (Typing, ProjectSession, Control, AudioEndpoint) {
        let session = ProjectSession::new(
            ProjectDocument::new()
                .with_manifest(json!({
                    "formatVersion":39, "tracks":[
                        {"type":1,"instrument":{"kind":0}},
                        {"type":1,"armed":true,"instrument":{"kind":0}},
                        {"type":0,"armed":true}
                    ]
                }))
                .unwrap(),
        );
        let (mut control, audio) = connect(
            Renderer::prepare(session.document(), 48_000).unwrap(),
            stamp(&session),
        );
        let mut held = HeldKeys::default();
        let mut typing = Typing::default();
        typing.bind(
            Some(&mut held.on(&mut control)),
            Some(bound(&session)),
            Preferences::default().piano_keys(),
            false,
        );
        (typing, session, control, audio)
    }

    fn peak(audio: &mut AudioEndpoint, blocks: usize) -> f32 {
        let mut frames = [[0.; 2]; 128];
        for _ in 0..blocks {
            audio.process(&mut frames);
        }
        frames.iter().flatten().map(|x| x.abs()).fold(0., f32::max)
    }

    #[test]
    fn quick_typing_tap_reaches_the_armed_track_then_releases() {
        let (mut typing, session, mut control, mut audio) = setup();
        let mut held = HeldKeys::default();
        let graph = stamp(&session);
        typing
            .key(Some(&mut held.on(&mut control)), LOCAL, 0, true)
            .unwrap();
        typing
            .key(Some(&mut held.on(&mut control)), LOCAL, 0, false)
            .unwrap();
        assert!(peak(&mut audio, 1) > 1e-4);
        assert_eq!(control.pressed_pitches(graph, 1), 1 << 60);
        peak(&mut audio, 1);
        assert_eq!(control.pressed_pitches(graph, 1), 0);
        assert!(peak(&mut audio, 1300) < 1e-6);
        assert_eq!(control.snapshot().position, 0);
    }

    #[test]
    fn piano_roll_mouse_drives_the_unarmed_instrument_and_releases_without_transport() {
        use crate::arrangement::Selection;
        use crate::song::{Assets, Song};
        use eframe::egui;
        let session=ProjectSession::new(ProjectDocument::new().with_manifest(json!({
            "formatVersion":39, "tracks":[{"type":1,"instrument":{"kind":0},"midiClips":[
                {"startBeat":0,"lengthBeats":4,"notes":[{"pitch":60,"start":1,"length":1,"velocity":0.65}]}
            ]}]})).unwrap());
        let ctx = Context::default();
        let assets = Assets::load(session.document(), &ctx);
        let song = Song::read(&session, &assets);
        let selection = Selection {
            track: session.track_id(0).unwrap(),
            clip: Some(0),
        };
        let mut editor = crate::editor::Editor::default();
        let mut frame = |events| {
            let output = ctx.run(
                egui::RawInput {
                    events,
                    screen_rect: Some(egui::Rect::from_min_size(
                        egui::Pos2::ZERO,
                        egui::vec2(940., 360.),
                    )),
                    ..Default::default()
                },
                |ctx| {
                    egui::CentralPanel::default().show(ctx, |ui| {
                        assert!(
                            editor
                                .show(ui, &session, &song, &assets, Some(selection), 0.)
                                .is_empty()
                        );
                    });
                },
            );
            (output, editor.take_roll_audition())
        };
        let tone = crate::theme::track_color(song.tracks[0].color).gamma_multiply(0.8);
        let point = frame(vec![])
            .0
            .shapes
            .iter()
            .find_map(|s| match &s.shape {
                egui::Shape::Rect(r) if r.fill == tone => Some(r.rect.center()),
                _ => None,
            })
            .unwrap();
        let mut held = HeldKeys::default();
        let mut typing = Typing::default();
        let (mut control, mut audio) = connect(
            Renderer::prepare(session.document(), 48000).unwrap(),
            stamp(&session),
        );
        typing.bind(
            Some(&mut held.on(&mut control)),
            Some(bound(&session)),
            Preferences::default().piano_keys(),
            false,
        );
        for down in [true, false] {
            let (_, sound) = frame(vec![
                Event::PointerMoved(point),
                Event::PointerButton {
                    pos: point,
                    button: egui::PointerButton::Primary,
                    pressed: down,
                    modifiers: Modifiers::NONE,
                },
            ]);
            assert_eq!(sound, down.then_some((0, 60, 0.65)));
            typing.audition(Some(&mut control), sound).unwrap();
            if down {
                assert!(peak(&mut audio, 5) > 1e-4)
            } else {
                assert!(peak(&mut audio, 1300) < 1e-6)
            }
            assert_eq!(
                control.pressed_pitches(stamp(&session), 0),
                if down { 1 << 60 } else { 0 }
            );
            assert_eq!(control.snapshot().position, 0);
        }
        assert!(!session.can_undo());
    }

    #[test]
    fn pattern_auditions_one_unarmed_track_and_releases_independently() {
        let (mut typing, session, mut control, mut audio) = setup();
        let mut held = HeldKeys::default();
        let graph = stamp(&session);
        typing
            .audition(Some(&mut control), Some((0, 60, 1.0)))
            .unwrap();
        assert!(peak(&mut audio, 5) > 1e-3);
        assert_eq!(control.pressed_pitches(graph, 0), 1 << 60);
        assert_eq!(control.pressed_pitches(graph, 1), 0);
        typing
            .key(Some(&mut held.on(&mut control)), LOCAL, 0, true)
            .unwrap();
        typing
            .audition(Some(&mut control), Some((1, 60, 1.0)))
            .unwrap();
        peak(&mut audio, 5);
        assert_eq!(control.pressed_pitches(graph, 0), 0);
        // The audition's note-off ends the key's voice too (PatternView.cs:432,
        // Synth.cpp:153-154). The key stays down.
        typing.audition(Some(&mut control), None).unwrap();
        assert!(peak(&mut audio, 1300) < 1e-6);
        assert_eq!(control.pressed_pitches(graph, 1), 1 << 60);
        typing.release(Some(&mut held.on(&mut control)), LOCAL);
        typing
            .audition(Some(&mut control), Some((0, 72, 1.0)))
            .unwrap();
        let keys = typing.keys.unwrap();
        typing.bind(Some(&mut held.on(&mut control)), None, keys, false);
        assert!(peak(&mut audio, 1300) < 1e-6);
        assert!(!control.snapshot().playing);
        assert_eq!(control.snapshot().position, 0);
    }

    #[test]
    fn local_and_editor_holds_share_pitch_and_do_not_move_the_playhead() {
        let (mut typing, _session, mut control, mut audio) = setup();
        let mut held = HeldKeys::default();
        assert_eq!(typing.armed, [1]);
        typing
            .key(Some(&mut held.on(&mut control)), LOCAL, 0, true)
            .unwrap();
        typing
            .key(Some(&mut held.on(&mut control)), EDITOR, 0, true)
            .unwrap();
        assert!(peak(&mut audio, 4) > 1e-3);
        typing
            .key(Some(&mut held.on(&mut control)), LOCAL, 14, true)
            .unwrap();
        typing
            .key(Some(&mut held.on(&mut control)), LOCAL, 14, true)
            .unwrap();
        assert_eq!(typing.octave, 1);
        assert_eq!(typing.holds[LOCAL][0], Some(60));
        typing.release(Some(&mut held.on(&mut control)), LOCAL);
        assert!(peak(&mut audio, 1300) > 1e-3);
        typing.release(Some(&mut held.on(&mut control)), EDITOR);
        assert!(peak(&mut audio, 1300) < 1e-6);
        assert!(!control.snapshot().playing);
        assert_eq!(control.snapshot().position, 0);
    }

    #[test]
    fn rebind_focus_loss_and_full_release_queue_cannot_strand_notes() {
        let (mut typing, session, mut control, mut audio) = setup();
        let mut held = HeldKeys::default();
        let mut keys = typing.keys.unwrap();
        let ctx = Context::default();
        let frame = |focused, event| {
            let mut keys = None;
            let _ = ctx.run(
                eframe::egui::RawInput {
                    focused,
                    events: vec![event],
                    ..Default::default()
                },
                |ctx| keys = TypingInput::read(ctx),
            );
            keys
        };
        let input = frame(
            true,
            Event::Key {
                key: keys[0].unwrap().logical_key,
                physical_key: None,
                pressed: true,
                repeat: false,
                modifiers: Modifiers::NONE,
            },
        )
        .unwrap();
        assert_eq!(
            input.keys,
            [(keys[0].unwrap().logical_key, Modifiers::NONE, true)]
        );
        typing
            .key(Some(&mut held.on(&mut control)), LOCAL, 0, true)
            .unwrap();
        peak(&mut audio, 1);
        assert_eq!(control.pressed_pitches(stamp(&session), 0), 0);
        assert_eq!(control.pressed_pitches(stamp(&session), 1), 1 << 60);
        assert!(frame(false, Event::WindowFocused(false)).is_none());
        typing.release(Some(&mut held.on(&mut control)), LOCAL);
        peak(&mut audio, 1);
        assert_eq!(control.pressed_pitches(stamp(&session), 1), 0);
        typing
            .key(Some(&mut held.on(&mut control)), EDITOR, 12, true)
            .unwrap();
        assert!(peak(&mut audio, 4) > 1e-3);
        keys[12] = Some(KeyboardShortcut::new(Modifiers::NONE, Key::R));
        typing.bind(
            Some(&mut held.on(&mut control)),
            Some(bound(&session)),
            keys,
            false,
        );
        assert!(peak(&mut audio, 1300) < 1e-6);
        for _ in 0..20 {
            for step in [13, 15] {
                typing
                    .key(Some(&mut held.on(&mut control)), LOCAL, step, true)
                    .unwrap();
                typing
                    .key(Some(&mut held.on(&mut control)), LOCAL, step, false)
                    .unwrap();
            }
        }
        assert_eq!((typing.octave, typing.velocity), (-4, 1));
        for _ in 0..20 {
            for step in [14, 16] {
                typing
                    .key(Some(&mut held.on(&mut control)), LOCAL, step, true)
                    .unwrap();
                typing
                    .key(Some(&mut held.on(&mut control)), LOCAL, step, false)
                    .unwrap();
            }
        }
        assert_eq!((typing.octave, typing.velocity), (4, 127));
        typing
            .key(Some(&mut held.on(&mut control)), LOCAL, 3, true)
            .unwrap();
        assert!(peak(&mut audio, 4) > 1e-3);
        let filler = LiveMidiEvent::new(MidiEvent {
            frame_offset: 0,
            track: 1,
            role: 0,
            channel: 0,
            kind: MidiEventKind::ControlChange {
                controller: 17,
                value: 0,
            },
        });
        control
            .enqueue_live_midi(stamp(&session), &vec![filler; LIVE_MIDI_CAPACITY])
            .unwrap();
        typing.bind(Some(&mut held.on(&mut control)), None, keys, false);
        assert!(typing.armed.is_empty());
        assert_eq!(peak(&mut audio, 1), 0.);
        assert_eq!(control.pressed_pitches(stamp(&session), 1), 0);
        assert_eq!(control.live_midi_stats().stale_batches, 1);
        assert_eq!(control.live_midi_stats().rejected, 1);
    }
}

#[cfg(test)]
mod gamepad_tests;
