// SPDX-License-Identifier: AGPL-3.0-only

use ndms_session::{Command, ProjectSession, Stamp, TrackId};
use serde::Deserialize;
use serde_json::json;

use crate::{ActProposal, AssistantError, Cancellation, Mode, propose_act};

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Draft {
    bpm: Option<f64>,
    name: Option<String>,
    volume: Option<f64>,
    pan: Option<f64>,
    mute: Option<bool>,
    solo: Option<bool>,
}

/// Prepare the exact text the user may consent to send to the selected local model.
pub fn act_prompt(request: &str, session: &ProjectSession, track: TrackId) -> Option<String> {
    let manifest = session.document().manifest();
    let track = manifest["tracks"].get(session.track_index(track)?)?;
    let metadata = json!({
        "bpm": manifest["transport"]["bpm"].as_f64().unwrap_or(120.0),
        "name": track["name"].as_str().unwrap_or("Untitled"),
        "volume": track["volume"].as_f64().unwrap_or(1.0),
        "pan": track["pan"].as_f64().unwrap_or(0.0),
        "mute": track["mute"].as_bool().unwrap_or(false),
        "solo": track["solo"].as_bool().unwrap_or(false),
    });
    Some(format!(
        "Propose changes to one selected track or the project tempo. Return one JSON object with \
         only the keys that need to change: bpm (20 to 300), name (string), volume (0 to 1), \
         pan (-1 left, 0 center, 1 right), mute (boolean), solo (boolean). Mute and solo cannot \
         both be true. No markdown, tools, code, or explanation. Current metadata: {metadata}\nUser request: {request}"
    ))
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
    session
        .track_index(track)
        .ok_or(ndms_session::SessionError::UnknownTrack(track))?;
    if draft.mute == Some(true) && draft.solo == Some(true) {
        return Err(AssistantError::InvalidModelResponse);
    }
    let mut commands = Vec::new();
    if let Some(bpm) = draft.bpm {
        if !(20.0..=300.0).contains(&bpm) {
            return Err(AssistantError::InvalidModelResponse);
        }
        commands.push(Command::SetTempo { bpm });
    }
    if let Some(name) = draft.name {
        commands.push(Command::RenameTrack { track, name });
    }
    if let Some(value) = draft.volume {
        commands.push(Command::SetVolume { track, value });
    }
    if let Some(value) = draft.pan {
        commands.push(Command::SetPan { track, value });
    }
    // Unsolo restores the previous mute state, so an explicit mute edit must come after it.
    if draft.solo == Some(false) {
        commands.push(Command::SetSolo {
            track,
            value: false,
        });
    }
    if let Some(value) = draft.mute {
        commands.push(Command::SetMute { track, value });
    }
    if draft.solo == Some(true) {
        commands.push(Command::SetSolo { track, value: true });
    }
    propose_act(Mode::Act, session, expected, &commands, cancel)
}
