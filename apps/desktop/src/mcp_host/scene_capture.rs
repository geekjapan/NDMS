// SPDX-License-Identifier: AGPL-3.0-only

use eframe::egui::Context;
use ndms_mcp::{HostRequest, HostRequestError};

use crate::{Desktop, playback::SceneSnapshotOwner};

impl Desktop {
    pub(super) fn approve_mcp_scene_capture(&mut self, ctx: &Context, request: HostRequest) {
        let Some(workspace) = &mut self.workspace else {
            return;
        };
        let stamp = workspace.session.stamp();
        if request.is_cancelled() || request.expected_stamp() != stamp {
            request.finish(Err(HostRequestError::Disconnected), stamp);
            return;
        }
        if self.recording.busy() || self.mcp.host.scene_capture.is_some() {
            request.finish(Err(HostRequestError::Unavailable), stamp);
            return;
        }
        if !self.playback.playing || self.playback.has_nothing_to_launch(&workspace.session) {
            if request
                .commit_scene_capture(&mut workspace.session, Vec::new())
                .is_ok()
            {
                self.revision_changed(ctx);
            }
        } else if self
            .playback
            .begin_scene_snapshot(&workspace.session, SceneSnapshotOwner::Mcp)
            .is_ok()
        {
            self.mcp.host.scene_capture = Some(request);
        } else {
            request.finish(Err(HostRequestError::Unavailable), stamp);
        }
    }

    pub(crate) fn tick_mcp_scene_capture(&mut self, ctx: &Context) {
        let Some(request) = self.mcp.host.scene_capture.take() else {
            return;
        };
        let Some(workspace) = &mut self.workspace else {
            self.playback
                .discard_scene_snapshot(SceneSnapshotOwner::Mcp);
            return;
        };
        let session = &mut workspace.session;
        let stamp = session.stamp();
        if self.recording.busy() || request.is_cancelled() || request.expected_stamp() != stamp {
            self.playback
                .discard_scene_snapshot(SceneSnapshotOwner::Mcp);
            request.finish(Err(HostRequestError::Disconnected), stamp);
            return;
        }
        match self
            .playback
            .take_scene_snapshot(session, SceneSnapshotOwner::Mcp)
        {
            Some(Ok(snapshot)) => {
                if request
                    .commit_scene_capture(session, snapshot.active)
                    .is_ok()
                {
                    self.revision_changed(ctx);
                }
            }
            Some(Err(())) => request.finish(Err(HostRequestError::Failed), stamp),
            None => self.mcp.host.scene_capture = Some(request),
        }
    }

    pub(super) fn revoke_mcp_scene_capture(&mut self) {
        if let Some(request) = self.mcp.host.scene_capture.take() {
            let stamp = self
                .workspace
                .as_ref()
                .map_or(request.expected_stamp(), |workspace| {
                    workspace.session.stamp()
                });
            request.finish(Err(HostRequestError::Denied), stamp);
            self.playback
                .discard_scene_snapshot(SceneSnapshotOwner::Mcp);
        }
    }
}
