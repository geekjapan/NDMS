// SPDX-License-Identifier: AGPL-3.0-only

use ndms_session::{AudioAnalysisEdit, AudioAnalysisReceipt, ProjectSession, TrackId};
use serde_json::{Value, json};

use crate::{HostAction, HostRequest, HostRequestError, protocol};

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum AnalysisKind {
    Harmony,
    Melody,
    Stems,
}

impl AnalysisKind {
    pub(crate) fn tool(name: &str) -> Option<Self> {
        match name {
            "convert_audio_to_midi" => Some(Self::Harmony),
            "separate_stems" => Some(Self::Stems),
            _ => None,
        }
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct AnalysisAction {
    pub track: TrackId,
    pub clip_index: usize,
    pub kind: AnalysisKind,
}

impl AnalysisAction {
    pub(crate) fn parse(kind: AnalysisKind, args: &Value) -> Result<Self, String> {
        let track = serde_json::from_value(args["trackId"].clone())
            .map_err(|_| "Invalid audio track id")?;
        let clip_index = args["clipIndex"]
            .as_u64()
            .and_then(|index| i32::try_from(index).ok())
            .ok_or("Invalid audio clip index")? as usize;
        let kind = match (kind, args["mode"].as_str()) {
            (AnalysisKind::Harmony, Some(mode)) if mode.eq_ignore_ascii_case("melody") => {
                AnalysisKind::Melody
            }
            (AnalysisKind::Harmony, Some(mode)) if !mode.eq_ignore_ascii_case("harmony") => {
                return Err("mode must be 'melody' or 'harmony'".into());
            }
            _ => kind,
        };
        Ok(Self {
            track,
            clip_index,
            kind,
        })
    }
}

impl HostRequest {
    /// Call once when the owner has approved this analysis and its worker is ready to start.
    pub fn begin_audio_analysis(&self) -> bool {
        matches!(self.action, HostAction::Analysis(_))
            && !self.is_cancelled()
            && self.analysis.approve()
    }

    /// Publish the reviewed analysis edit and its receipt against the same owner revision.
    pub fn commit_audio_analysis(
        self,
        session: &mut ProjectSession,
        edit: AudioAnalysisEdit,
    ) -> Result<(), HostRequestError> {
        let published = self.publications.lock().expect("MCP catalog lock");
        let mut owner_stamp = self.owner_stamp.lock().expect("MCP stamp lock");
        let result = match (&self.action, edit.receipt()) {
            (HostAction::Analysis(action), receipt)
                if session.stamp() == self.stamp
                    && *owner_stamp == Some(self.stamp)
                    && !self.reply.is_closed()
                    && published.host.version == self.version
                    && published.host.analysis_generation == Some(self.stamp.generation)
                    && published.host.enabled(self.tool)
                    && edit.source() == (action.track, action.clip_index) =>
            {
                let value = match (action.kind, receipt) {
                    (AnalysisKind::Stems, AudioAnalysisReceipt::Stems { group, tracks }) => {
                        Ok(json!({"groupTrackId": group, "stemTrackIds": tracks}))
                    }
                    (
                        AnalysisKind::Harmony | AnalysisKind::Melody,
                        AudioAnalysisReceipt::Midi { track, notes },
                    ) => Ok(json!({"trackId": track, "clipIndex": 0, "notes": notes})),
                    _ => Err(HostRequestError::Failed),
                };
                value.and_then(|value| {
                    edit.commit(session).map_err(|_| HostRequestError::Failed)?;
                    Ok(value)
                })
            }
            _ => Err(HostRequestError::Disconnected),
        };
        *owner_stamp = Some(session.stamp());
        let status = result.as_ref().map(|_| ()).map_err(|error| *error);
        let _ = self.reply.send(protocol::tool_response(
            self.rpc_id,
            result.map_err(|error| error.message().into()),
            Some(session.stamp()),
        ));
        status
    }
}
