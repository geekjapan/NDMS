// SPDX-License-Identifier: AGPL-3.0-only
// Nota's window and card move the plug-in that plays: PluginCard.cs 446-448 and
// RecordingMidiFold.cpp 57-83 at ea4778c2. Copyright (c) 2026 Nota DAW Team and contributors.

//! Keeps an open editor, the playing plug-in and the project at the same settings.
//!
//! The editor has a plug-in process of its own. Each of its changes becomes a live move, which the
//! playing plug-in follows at once. When a movement ends, the editor's settings go to the project.

use ndms_plugins::EditorMoves;

use super::*;

/// What an open editor and the project still have to tell each other.
#[derive(Default)]
pub(super) struct Follow {
    /// Counts loaded settings. Moves from before the last load are out of date.
    epoch: u64,
    /// Settings from the project that the editor has to load. `None` inside is the default sound.
    restore: Option<Option<PluginState>>,
    /// Parameters that the hand holds now.
    held: BTreeSet<u32>,
    /// Values that automation recorded, so the saved settings never had them as moves.
    recorded: BTreeMap<u32, f32>,
    unload: Unload,
}

/// The end of an editor session, once the project has every change.
#[derive(Clone, Copy, Default, PartialEq)]
enum Unload {
    #[default]
    No,
    Asked,
    /// The project looks at the editor's settings one last time.
    Checking,
}

/// One change of a parameter in an open editor.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) struct Turn {
    pub(super) parameter: u32,
    pub(super) value: f32,
    /// The plug-in marked a gesture, or the knob is on the card. Only these reach automation.
    pub(super) by_hand: bool,
    pub(super) released: bool,
}

/// The settings of an open editor, read without closing its window.
pub(super) struct Captured {
    pub(super) snapshot: Snapshot,
    /// The project does not have these settings yet.
    pub(super) changed: bool,
}

pub(super) type CapturedReply = Result<Captured, String>;

impl ActiveEditor {
    fn settled(&self) -> bool {
        self.preparation.is_none()
            && self.capture.is_none()
            && matches!(
                self.phase,
                Phase::EditorOpen
                    | Phase::EditorClosed
                    | Phase::ParametersOpen
                    | Phase::ParametersClosed
            )
    }

    /// The project may change the settings of this device now, and the editor follows.
    pub(super) fn takes_settings(&self) -> bool {
        self.settled() && !self.held() && !self.unloading()
    }

    /// The hand still holds a parameter.
    pub(super) fn held(&self) -> bool {
        !self.follow.held.is_empty()
    }

    pub(super) fn unloading(&self) -> bool {
        self.follow.unload != Unload::No
    }

    /// End the session once the project has every change.
    pub(super) fn unload(&mut self) {
        self.follow.unload = Unload::Asked;
    }

    pub(super) fn recorded(&self) -> &BTreeMap<u32, f32> {
        &self.follow.recorded
    }

    /// Automation recorded this value, and the editor takes it too.
    pub(super) fn record(&mut self, (parameter, value): (u32, f32)) {
        self.follow.recorded.insert(parameter, value);
    }

    /// Send what waits for the plug-in. The project's settings go before any newer value.
    pub(super) fn flush(&mut self) -> bool {
        if let Some(state) = self.follow.restore.take() {
            let command = HostCommand::Restore(self.follow.epoch, state);
            match self.request.try_send(command) {
                Ok(()) => {}
                Err(
                    TrySendError::Full(HostCommand::Restore(_, state))
                    | TrySendError::Disconnected(HostCommand::Restore(_, state)),
                ) => {
                    self.follow.restore = Some(state);
                    return false;
                }
                Err(_) => unreachable!("sent only the project's settings"),
            }
        }
        self.parameters.flush_midi(&self.request)
    }

    /// Ask for the settings. The answer is newer than every move sent or reported so far.
    pub(super) fn capture_settings(&mut self) -> Option<Receiver<CapturedReply>> {
        if !self.settled() || !self.flush() {
            return None;
        }
        let (reply, captured) = mpsc::sync_channel(1);
        self.request
            .try_send(HostCommand::Capture(self.snapshot.clone(), reply))
            .ok()?;
        Some(captured)
    }

    /// The project has these settings now.
    pub(super) fn kept(
        &mut self,
        saved: SavedState,
        snapshot: Option<Snapshot>,
        values: &BTreeMap<u32, f32>,
    ) {
        self.target.saved = saved;
        if snapshot.is_some() {
            self.snapshot = snapshot;
        }
        (self.follow.recorded).retain(|parameter, value| values.get(parameter) != Some(value));
    }

    /// Undo, a preset or another tool changed the project's settings of this device. Load them,
    /// and keep the window. False when the editor cannot follow.
    pub(super) fn follow_project(&mut self, session: &ProjectSession) -> bool {
        if !self.settled() && self.phase != Phase::ClosingWindow {
            return false;
        }
        let Some(saved) = self.target.current_state(session) else {
            return false;
        };
        let previous = std::mem::replace(&mut self.target.saved, saved);
        let Ok(state) = self.target.initial_state(session.document()) else {
            self.target.saved = previous;
            return false;
        };
        self.reload(state);
        true
    }

    /// Return to the project's settings after a change that could not be kept.
    pub(super) fn discard_changes(&mut self, session: &ProjectSession) {
        if let Ok(state) = self.target.initial_state(session.document()) {
            self.reload(state);
        }
    }

    fn reload(&mut self, state: Option<PluginState>) {
        self.snapshot = None;
        self.parameters.forget_changes();
        self.follow = Follow {
            epoch: self.follow.epoch + 1,
            restore: Some(state),
            unload: self.follow.unload,
            ..Follow::default()
        };
    }

    /// Turn a report from the window into changes.
    fn window_turns(&mut self, moves: &EditorMoves) -> Vec<Turn> {
        let mut hands = self.follow.held.clone();
        let mut held = hands.clone();
        for &(parameter, taken) in &moves.gestures {
            hands.insert(parameter);
            if taken {
                held.insert(parameter);
            } else {
                held.remove(&parameter);
            }
        }
        moves
            .values
            .iter()
            .map(|&(parameter, value)| {
                self.parameters.read(parameter, value);
                Turn {
                    parameter,
                    value,
                    by_hand: hands.contains(&parameter),
                    released: !held.contains(&parameter),
                }
            })
            .collect()
    }
}

impl PluginInspector {
    /// The window reported changes. A report from before the last load no longer counts.
    pub(super) fn window_moved(
        &mut self,
        session: &ProjectSession,
        epoch: u64,
        moves: &EditorMoves,
    ) {
        let Some(editor) = (self.editor.as_mut()).filter(|editor| editor.follow.epoch == epoch)
        else {
            return;
        };
        let turns = editor.window_turns(moves);
        self.follow_turns(session, turns);
        if moves.state_changed
            && let Some(editor) = &self.editor
        {
            self.live.settings_changed(&editor.target, true);
        }
    }

    /// Play changes from the open editor and keep them for the project or its automation.
    pub(super) fn follow_turns(&mut self, session: &ProjectSession, turns: Vec<Turn>) {
        let Some(editor) = &mut self.editor else {
            return;
        };
        let now = Instant::now();
        for turn in turns {
            if turn.by_hand {
                self.touched = Some(editor.target.device);
                if turn.released {
                    editor.follow.held.remove(&turn.parameter);
                } else {
                    editor.follow.held.insert(turn.parameter);
                }
                if self.live.record_turn(session, &editor.target, &turn) {
                    editor.record((turn.parameter, turn.value));
                    continue;
                }
            }
            self.live.keep_move(
                session,
                &editor.target,
                (turn.parameter, turn.value),
                turn.by_hand,
                now,
            );
        }
    }

    /// Take the next step towards the end of an unloading session.
    pub(super) fn poll_unload(&mut self) {
        let Some(editor) = (self.editor.as_mut()).filter(|editor| editor.unloading()) else {
            return;
        };
        if !editor.settled() || !editor.flush() {
            return;
        }
        let (command, next) = match (editor.phase, editor.follow.unload) {
            (Phase::EditorOpen, _) => (HostCommand::CloseWindow, Phase::ClosingWindow),
            (_, Unload::Asked) => {
                self.live.settings_changed(&editor.target, false);
                editor.follow.unload = Unload::Checking;
                return;
            }
            _ if self.live.follows(editor.target.device) => return,
            _ => (HostCommand::Close, Phase::Closing),
        };
        if editor.request.try_send(command).is_ok() {
            editor.phase = next;
        }
    }

    /// The project cannot take a change from this device, so its editor returns to the project.
    pub(super) fn discard_editor_changes(&mut self, session: &ProjectSession, device: DeviceId) {
        if let Some(editor) = self.editor_of(device) {
            editor.discard_changes(session);
        }
    }

    pub(super) fn editor_of(&mut self, device: DeviceId) -> Option<&mut ActiveEditor> {
        editors::find(&mut self.editor, &mut self.behind, device)
            .filter(|editor| editor.phase != Phase::CaptureFailed)
    }
}

/// How the editor's settings relate to the playing plug-in.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) enum Heard {
    /// The moved values lead to the same settings, so the playing plug-in has them already.
    Yes,
    /// Something else changed. The playing plug-in has to load the settings.
    No,
    /// This plug-in writes its settings differently each time, so they cannot be compared.
    Unknown,
}

/// Compare the editor's settings with the saved ones plus the moved values.
pub(super) fn heard(
    host: &mut PluginHost,
    initial: Option<&PluginState>,
    values: &BTreeMap<u32, f32>,
    settings: &PluginState,
) -> Result<Heard, PluginError> {
    if let Some(state) = initial {
        host.restore_state(state)?;
    }
    for (&parameter, &value) in values {
        host.set_parameter(parameter, value)?;
    }
    if host.save_state()?.as_bytes() == settings.as_bytes() {
        return Ok(Heard::Yes);
    }
    host.restore_state(settings)?;
    Ok(if host.save_state()?.as_bytes() == settings.as_bytes() {
        Heard::No
    } else {
        Heard::Unknown
    })
}

#[cfg(test)]
mod tests;
