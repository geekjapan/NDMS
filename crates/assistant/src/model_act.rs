// SPDX-License-Identifier: AGPL-3.0-only

use ndms_session::{Command, ProjectSession, Stamp, TrackId};
use serde::Deserialize;

use crate::{ActProposal, AssistantError, Cancellation, Mode, propose_act};

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Draft {
    bpm: Option<f64>,
    name: Option<String>,
    volume: Option<f64>,
}

/// Prepare the exact text the user may consent to send to the selected local model.
pub fn act_prompt(request: &str, bpm: f64, name: &str, volume: f64) -> String {
    let metadata = serde_json::json!({"bpm": bpm, "name": name, "volume": volume});
    format!(
        "Propose changes to one selected track. Return one valid JSON object only, with whichever \
         keys need to change: bpm (number), name (string), volume (0 to 1). No markdown, tools, \
         code, or explanation. Current metadata: {metadata}\nUser request: {request}"
    )
}

/// Turn untrusted model text into a preview for the originally selected track and revision.
pub fn preview_model_act(
    session: &ProjectSession,
    expected: Stamp,
    track: TrackId,
    reply: &str,
    cancel: &Cancellation,
) -> Result<ActProposal, AssistantError> {
    cancel.check()?;
    if reply.len() > 16 * 1024 {
        return Err(AssistantError::Limit("model edit reply bytes"));
    }
    let reply = reply.trim();
    let reply = reply
        .strip_prefix("```json\n")
        .and_then(|text| text.strip_suffix("\n```"))
        .unwrap_or(reply);
    let draft: Draft =
        serde_json::from_str(reply).map_err(|_| AssistantError::InvalidModelResponse)?;
    let mut commands = Vec::new();
    if let Some(bpm) = draft.bpm {
        commands.push(Command::SetTempo { bpm });
    }
    if let Some(name) = draft.name {
        commands.push(Command::RenameTrack { track, name });
    }
    if let Some(value) = draft.volume {
        commands.push(Command::SetVolume { track, value });
    }
    propose_act(Mode::Act, session, expected, &commands, cancel)
}
