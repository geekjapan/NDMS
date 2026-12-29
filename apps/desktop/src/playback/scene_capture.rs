// SPDX-License-Identifier: AGPL-3.0-only

use ndms_realtime::{
    GraphStamp, SessionEvent, SessionEventKind, SessionOutcome, SessionReceipt, SessionRequestId,
};
use ndms_session::{ProjectSession, TrackId};

use super::Playback;

#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum SceneSnapshotOwner {
    Mcp,
    Script,
}

#[derive(Debug, Default, PartialEq)]
pub(crate) struct LaunchSnapshot {
    pub active: Vec<(TrackId, usize)>,
    pub queued: Vec<(TrackId, usize, bool)>,
    pub scene: Option<usize>,
    pub revision: Option<u64>,
}

pub(super) struct Pending {
    owner: SceneSnapshotOwner,
    id: SessionRequestId,
    stamp: GraphStamp,
    receipt: Option<SessionOutcome>,
    clips: Vec<(usize, usize)>,
    queued: Vec<(usize, usize, bool)>,
}

impl Pending {
    fn resolve(
        self,
        session: &ProjectSession,
        receipt: SessionOutcome,
    ) -> Result<LaunchSnapshot, ()> {
        let (count, scene, revision) = match (self.owner, receipt) {
            (
                SceneSnapshotOwner::Script,
                SessionOutcome::LaunchSnapshot {
                    count,
                    scene,
                    revision,
                },
            ) => (count, scene, Some(revision)),
            (_, SessionOutcome::SceneSnapshot { count, .. }) => (count, None, None),
            _ => return Err(()),
        };
        if count != self.clips.len() + self.queued.len() {
            return Err(());
        }
        let track = |index| session.track_id(index).ok_or(());
        Ok(LaunchSnapshot {
            active: self
                .clips
                .into_iter()
                .map(|(index, scene)| Ok((track(index)?, scene)))
                .collect::<Result<_, ()>>()?,
            queued: self
                .queued
                .into_iter()
                .map(|(index, scene, direct)| Ok((track(index)?, scene, direct)))
                .collect::<Result<_, ()>>()?,
            scene,
            revision,
        })
    }

    pub(super) fn accept_receipt(&mut self, receipt: SessionReceipt) -> bool {
        if receipt.id != self.id || receipt.stamp != self.stamp {
            return false;
        }
        self.receipt = Some(receipt.outcome);
        true
    }
}

impl Playback {
    pub(crate) fn has_scene_output(&self) -> bool {
        self.output.is_some()
    }

    /// The current graph prepared no Session clock, so no clip can be playing or queued.
    pub(crate) fn has_nothing_to_launch(&mut self, session: &ProjectSession) -> bool {
        self.output.as_mut().is_some_and(|output| {
            let snapshot = output.control().snapshot();
            snapshot.stamp == super::stamp(session)
                && !snapshot.closed
                && !snapshot.faulted
                && !snapshot.render_faulted
                && !snapshot.session_available
        })
    }

    fn scene_snapshot_stamp(
        &mut self,
        session: &ProjectSession,
        owner: SceneSnapshotOwner,
    ) -> Option<GraphStamp> {
        match owner {
            SceneSnapshotOwner::Mcp => self.slot_recording_clock(session),
            SceneSnapshotOwner::Script => self.slot_start_clock(session),
        }
        .map(|snapshot| snapshot.stamp)
    }

    pub(crate) fn begin_scene_snapshot(
        &mut self,
        session: &ProjectSession,
        owner: SceneSnapshotOwner,
    ) -> Result<(), ()> {
        if self.scene_snapshot.is_some() {
            return Err(());
        }
        let stamp = self.scene_snapshot_stamp(session, owner).ok_or(())?;
        let control = self.output.as_mut().ok_or(())?.control();
        let id = match owner {
            SceneSnapshotOwner::Mcp => control.snapshot_active_scene(stamp),
            SceneSnapshotOwner::Script => control.snapshot_session_launches(stamp),
        }
        .map_err(|_| ())?;
        self.scene_snapshot = Some(Pending {
            owner,
            id,
            stamp,
            receipt: None,
            clips: Vec::new(),
            queued: Vec::new(),
        });
        Ok(())
    }

    pub(crate) fn accept_scene_snapshot_event(&mut self, event: SessionEvent) {
        let Some(pending) = self
            .scene_snapshot
            .as_mut()
            .filter(|p| p.stamp == event.stamp)
        else {
            return;
        };
        match event.kind {
            SessionEventKind::SceneClip {
                request,
                track,
                scene,
            } if request == pending.id => {
                pending.clips.push((track, scene));
            }
            SessionEventKind::QueuedClip {
                request,
                track,
                scene,
                direct,
            } if request == pending.id => {
                pending.queued.push((track, scene, direct));
            }
            _ => {}
        }
    }

    pub(crate) fn take_scene_snapshot(
        &mut self,
        session: &ProjectSession,
        owner: SceneSnapshotOwner,
    ) -> Option<Result<LaunchSnapshot, ()>> {
        if self.scene_snapshot.as_ref()?.owner != owner {
            return Some(Err(()));
        }
        let current = self.scene_snapshot_stamp(session, owner);
        let pending = self.scene_snapshot.as_ref()?;
        if current != Some(pending.stamp) {
            self.scene_snapshot = None;
            return Some(Err(()));
        }
        let receipt = pending.receipt?;
        let pending = self.scene_snapshot.take().expect("pending snapshot");
        Some(pending.resolve(session, receipt))
    }

    pub(crate) fn discard_scene_snapshot(&mut self, owner: SceneSnapshotOwner) {
        self.scene_snapshot
            .take_if(|pending| pending.owner == owner);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use ndms_engine::Renderer;
    use ndms_project::ProjectDocument;

    #[test]
    fn scene_snapshot_can_only_be_discarded_by_its_requester() {
        let document = ProjectDocument::new();
        let session = ProjectSession::new(document.clone());
        let stamp = super::super::stamp(&session);
        let (mut control, _audio) =
            ndms_realtime::connect(Renderer::prepare(&document, 48_000).unwrap(), stamp);
        let mut playback = Playback::default();
        for (owner, other) in [
            (SceneSnapshotOwner::Mcp, SceneSnapshotOwner::Script),
            (SceneSnapshotOwner::Script, SceneSnapshotOwner::Mcp),
        ] {
            let id = control.snapshot_active_scene(stamp).unwrap();
            playback.scene_snapshot = Some(Pending {
                owner,
                id,
                stamp,
                receipt: None,
                clips: vec![],
                queued: vec![],
            });
            assert!(playback.begin_scene_snapshot(&session, other).is_err());
            assert_eq!(playback.take_scene_snapshot(&session, other), Some(Err(())));
            playback.discard_scene_snapshot(other);
            assert_eq!(playback.scene_snapshot.as_ref().unwrap().id, id);
            playback.discard_scene_snapshot(owner);
            assert!(playback.scene_snapshot.is_none());
        }
    }
}
