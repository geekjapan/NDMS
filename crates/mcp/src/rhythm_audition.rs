// SPDX-License-Identifier: AGPL-3.0-only
// Copyright (c) 2026 Nota DAW Team and contributors. See AUTHORS.

use ndms_session::{ProjectSession, TrackId};
use serde_json::{Value, json};

use crate::{HostAction, HostRequest, HostRequestError, protocol, tools};

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct RhythmAudition {
    pub track: TrackId,
    pub voice: u8,
    pub velocity: f32,
}

impl RhythmAudition {
    pub(crate) fn parse(args: &Value) -> Result<Self, String> {
        Ok(Self {
            track: tools::track_id(args)?,
            voice: tools::rhythm::voice_name(
                args["voice"].as_str().ok_or("Specify a Rhythm voice")?,
            )?,
            velocity: args["velocity"].as_f64().unwrap_or(0.8).clamp(0.0, 1.0) as f32,
        })
    }

    pub fn voice_name(&self) -> &'static str {
        tools::rhythm::NAMES
            .get(usize::from(self.voice))
            .copied()
            .unwrap_or("Unknown voice")
    }
}

impl HostRequest {
    pub fn commit_rhythm_audition(
        self,
        session: &ProjectSession,
        queue_audio: impl FnOnce(&RhythmAudition) -> Result<(), HostRequestError>,
    ) -> Result<(), HostRequestError> {
        let stamp = session.stamp();
        let HostAction::RhythmAudition(action) = &self.action else {
            self.finish(Err(HostRequestError::Unavailable), stamp);
            return Err(HostRequestError::Unavailable);
        };
        let published = self.publications.lock().expect("MCP catalog lock");
        let owner_stamp = self.owner_stamp.lock().expect("MCP stamp lock");
        let outcome = if stamp != self.stamp
            || *owner_stamp != Some(stamp)
            || self.reply.is_closed()
            || published.host.version != self.version
            || published.host.rhythm_audition_generation != Some(stamp.generation)
        {
            Err(HostRequestError::Disconnected)
        } else if !session.track_index(action.track).is_some_and(|index| {
            let track = &session.document().manifest()["tracks"][index];
            track["type"] == 1
                && track["instrument"]["kind"] == 12
                && track["instrument"]["bypassed"] != true
                && track["instrument"]["pluginId"]
                    .as_str()
                    .is_none_or(str::is_empty)
        }) {
            Err(HostRequestError::Unavailable)
        } else {
            queue_audio(action)
        };
        let result = outcome
            .map(|()| json!(format!("queued {}", action.voice_name())))
            .map_err(|error| error.message().to_owned());
        let _ = self
            .reply
            .send(protocol::tool_response(self.rpc_id, result, Some(stamp)));
        outcome
    }
}
