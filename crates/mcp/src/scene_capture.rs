// SPDX-License-Identifier: AGPL-3.0-only

use ndms_session::{Command, ProjectSession, Stamp, TrackId};
use serde_json::json;

use crate::{HostAction, HostRequest, HostRequestError, RecorderAction, protocol, tools};

impl HostRequest {
    /// Commit one callback snapshot to the same project for which the owner approved capture.
    pub fn commit_scene_capture(
        self,
        session: &mut ProjectSession,
        active: Vec<(TrackId, usize)>,
    ) -> Result<Stamp, HostRequestError> {
        let stamp = session.stamp();
        let HostAction::Recorder(RecorderAction::CaptureScene { at }) = self.action else {
            self.finish(Err(HostRequestError::Unavailable), stamp);
            return Err(HostRequestError::Unavailable);
        };
        let published = self.publications.lock().expect("MCP catalog lock");
        let mut owner_stamp = self.owner_stamp.lock().expect("MCP stamp lock");
        if stamp != self.stamp
            || *owner_stamp != Some(stamp)
            || self.reply.is_closed()
            || published.host.version != self.version
            || !published.host.enabled(self.tool)
        {
            let _ = self.reply.send(protocol::tool_response(
                self.rpc_id,
                Err("The request is no longer active".into()),
                Some(stamp),
            ));
            return Err(HostRequestError::Disconnected);
        }
        let result = session.apply(stamp, &[Command::CaptureSessionScene { at, active }]);
        let new_stamp = session.stamp();
        *owner_stamp = Some(new_stamp);
        let succeeded = result.is_ok();
        let outcome = result.map(|_| json!(at)).map_err(tools::session_error);
        let _ = self.reply.send(protocol::tool_response(
            self.rpc_id,
            outcome,
            Some(new_stamp),
        ));
        succeeded
            .then_some(new_stamp)
            .ok_or(HostRequestError::Failed)
    }
}
