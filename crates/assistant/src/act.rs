// SPDX-License-Identifier: AGPL-3.0-only

use ndms_session::{Command, EditPreview, ProjectSession, Stamp, TrackId};

use crate::{AssistantError, Cancellation};

const MAX_COMMANDS: usize = 16;
const MAX_TRACK_NAME_BYTES: usize = 96;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Mode {
    #[default]
    Ask,
    Act,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Decision {
    Confirm,
    Cancel,
}

/// A validated candidate bound to one committed project revision.
#[must_use = "show the commands for confirmation before resolving the proposal"]
pub struct ActProposal {
    commands: Vec<Command>,
    preview: EditPreview,
}

impl ActProposal {
    pub fn commands(&self) -> &[Command] {
        &self.commands
    }

    pub fn stamp(&self) -> Stamp {
        self.preview.stamp()
    }

    pub fn preview_manifest(&self) -> &serde_json::Value {
        self.preview.document().manifest()
    }

    /// The id a proposed track will have once the user confirms.
    pub fn track_id(&self, index: usize) -> Option<TrackId> {
        self.preview.track_id(index)
    }

    /// Resolve once. Cancellation drops the candidate without touching the session or history.
    pub fn resolve(
        self,
        session: &mut ProjectSession,
        decision: Decision,
        cancel: &Cancellation,
    ) -> Result<Option<Stamp>, AssistantError> {
        if decision == Decision::Cancel {
            return Ok(None);
        }
        cancel.check()?;
        Ok(Some(session.commit_preview(self.preview)?))
    }
}

/// Validate and preview a bounded batch without mutating the session.
pub fn propose_act(
    mode: Mode,
    session: &ProjectSession,
    expected: Stamp,
    commands: &[Command],
    cancel: &Cancellation,
) -> Result<ActProposal, AssistantError> {
    cancel.check()?;
    if mode == Mode::Ask {
        return Err(AssistantError::ReadOnly);
    }
    if commands.is_empty() {
        return Err(AssistantError::Empty);
    }
    if commands.len() > MAX_COMMANDS {
        return Err(AssistantError::Limit("too many commands"));
    }
    for command in commands {
        match command {
            Command::RenameTrack { name, .. } | Command::CreateTrack { name, .. } => {
                if name.len() > MAX_TRACK_NAME_BYTES || name.chars().any(char::is_control) {
                    return Err(AssistantError::Limit("invalid track name"));
                }
            }
            Command::SetVolume { .. }
            | Command::SetPan { .. }
            | Command::SetSend { .. }
            | Command::SetMute { .. }
            | Command::SetSolo { .. }
            | Command::SetTempo { .. }
            | Command::CreateInstrumentTrack { .. }
            | Command::CreateMidiClip { .. }
            | Command::AppendMidiNotes { .. }
            | Command::MoveClip { .. }
            | Command::MoveArrangementClip { .. }
            | Command::CreateNote { .. }
            | Command::MoveNote { .. }
            | Command::SetNotePitch { .. }
            | Command::SetNoteVelocity { .. }
            | Command::SetNoteLength { .. }
            | Command::SetArrangementClipPlacement { .. }
            | Command::InsertDevice { .. }
            | Command::SetDeviceBypass { .. }
            | Command::SetTrackColor { .. }
            | Command::SetTimeSignature { .. }
            | Command::SetLoop { .. }
            | Command::SetProjectKey { .. }
            | Command::SetClipGain { .. }
            | Command::SetClipReversed { .. }
            | Command::SetClipActive { .. } => (),
            _ => return Err(AssistantError::DisallowedEdit),
        }
    }
    let preview = session.preview(expected, commands)?;
    cancel.check()?;
    Ok(ActProposal {
        commands: commands.to_vec(),
        preview,
    })
}
