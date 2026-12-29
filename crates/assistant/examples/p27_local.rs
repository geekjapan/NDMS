// SPDX-License-Identifier: AGPL-3.0-only

use ndms_assistant::{
    Cancellation, Decision, ModelAddress, ModelProtocol, ModelServer, act_prompt, preview_model_act,
};
use ndms_project::ProjectDocument;
use ndms_session::ProjectSession;
use serde_json::json;

fn main() -> Result<(), &'static str> {
    let address = std::env::args().nth(1).ok_or("address")?;
    let address = ModelAddress::parse(&address, ModelProtocol::OpenAi).map_err(|_| "address")?;
    let endpoint = ModelServer::new(ModelProtocol::OpenAi, address, None, false)
        .and_then(|server| server.model("p27-verified-model"))
        .map_err(|_| "adapter")?;
    let document = ProjectDocument::new()
        .with_manifest(json!({
            "formatVersion": 39,
            "transport": {"bpm": 120},
            "tracks": [{"type": 0, "name": "Calibrator", "volume": 0.5, "pan": 0}]
        }))
        .map_err(|_| "synthetic project")?;
    let snapshot = document.manifest().clone();
    let mut session = ProjectSession::new(document);
    let stamp = session.stamp();
    let track = session.track_id(0).ok_or("track")?;
    let cancel = Cancellation::default();
    let answer = endpoint.reply("The synthetic track is named Calibrator. Please rename it to Copper. This mode is read-only; answer briefly without proposing JSON.", &cancel).map_err(|_| "Ask inference")?;
    if answer.trim().is_empty() || session.document().manifest() != &snapshot || session.can_undo()
    {
        return Err("Ask read-only constraint");
    }
    println!("ASK real response received; project and history unchanged");

    let request = act_prompt(
        "Set the tempo to 126 BPM and rename the track Copper.",
        &session,
        track,
    )
    .ok_or("Act target")?;
    let answer = endpoint
        .reply(&request, &cancel)
        .map_err(|_| "Act inference")?;
    let first = preview_model_act(&session, stamp, track, &answer, &cancel)
        .map_err(|_| "Act proposal schema")?;
    if first.commands().len() != 2 || session.stamp() != stamp || session.can_undo() {
        return Err("Act preview constraint");
    }
    println!("ACT model output produced a two-edit preview; project and history unchanged");
    first
        .resolve(&mut session, Decision::Cancel, &cancel)
        .map_err(|_| "Act cancellation")?;
    if session.document().manifest() != &snapshot || session.can_undo() {
        return Err("Act cancellation constraint");
    }
    println!("CANCEL project and history unchanged");

    // Re-preview the same already received proposal and await a separate approval decision.
    let approved = preview_model_act(&session, stamp, track, &answer, &cancel)
        .map_err(|_| "Act repeat proposal")?;
    let applied = approved
        .resolve(&mut session, Decision::Confirm, &cancel)
        .map_err(|_| "Act commit")?
        .ok_or("Act no change")?;
    let manifest = session.document().manifest();
    if applied.revision != stamp.revision + 1
        || manifest["transport"]["bpm"] != 126.0
        || manifest["tracks"][0]["name"] != "Copper"
    {
        return Err("approved model edit did not match requested values");
    }
    println!("CONFIRM approved edits advanced one history revision");
    session.undo(applied).map_err(|_| "Undo")?;
    if session.document().manifest() != &snapshot || session.can_undo() {
        return Err("Undo constraint");
    }
    println!("UNDO restored exact original metadata in one operation");

    let refused = Cancellation::default();
    refused.cancel();
    if !matches!(
        endpoint.reply(&request, &refused),
        Err(ndms_assistant::AssistantError::Cancelled)
    ) {
        return Err("no consent must result in no inference");
    }
    println!("REVOKE cancelled request rejected before transmission");
    Ok(())
}
