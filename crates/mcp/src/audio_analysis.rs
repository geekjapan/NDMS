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
    /// Later edits of the same project no longer end the request.
    pub fn begin_audio_analysis(&self) -> bool {
        let started = matches!(self.action, HostAction::Analysis(_))
            && !self.is_cancelled()
            && self.analysis.approve();
        if started {
            self.begin_landing();
        }
        started
    }

    /// Publish the reviewed analysis edit and its receipt. The owner may have edited the project
    /// while the model ran (ClipAi.cs:154-162, AiTools.cs:91-93).
    pub fn commit_audio_analysis(
        self,
        session: &mut ProjectSession,
        edit: AudioAnalysisEdit,
    ) -> Result<(), HostRequestError> {
        // After a save this may compare two files, so do it before anyone waits for the locks.
        let source = edit.source();
        let edit = edit.rebase(session);
        let published = self.publications.lock().expect("MCP catalog lock");
        let mut owner_stamp = self.owner_stamp.lock().expect("MCP stamp lock");
        let result = match &self.action {
            HostAction::Analysis(action)
                if session.stamp().generation == self.stamp.generation
                    && self.active(&published.host, *owner_stamp)
                    && published.host.analysis_generation == Some(self.stamp.generation)
                    && source == (action.track, action.clip_index) =>
            {
                edit.map_err(|_| HostRequestError::AnalysisSourceChanged)
                    .and_then(|edit| {
                        let value = match (action.kind, edit.receipt()) {
                            (
                                AnalysisKind::Stems,
                                AudioAnalysisReceipt::Stems { group, tracks },
                            ) => Ok(json!({"groupTrackId": group, "stemTrackIds": tracks})),
                            (
                                AnalysisKind::Harmony | AnalysisKind::Melody,
                                AudioAnalysisReceipt::Midi { track, notes },
                            ) => Ok(json!({"trackId": track, "clipIndex": 0, "notes": notes})),
                            _ => Err(HostRequestError::Failed),
                        };
                        let value = value?;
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
