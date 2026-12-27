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

pub(super) struct Pending {
    owner: SceneSnapshotOwner,
    id: SessionRequestId,
    stamp: GraphStamp,
    receipt: Option<SessionOutcome>,
    clips: Vec<(usize, usize)>,
}

impl Pending {
    pub(super) fn accept_receipt(&mut self, receipt: SessionReceipt) -> bool {
        if receipt.id != self.id || receipt.stamp != self.stamp {
            return false;
        }
        self.receipt = Some(receipt.outcome);
        true
    }
}

impl Playback {
    pub(crate) fn begin_scene_snapshot(
        &mut self,
        session: &ProjectSession,
        owner: SceneSnapshotOwner,
    ) -> Result<(), ()> {
        if self.scene_snapshot.is_some() {
            return Err(());
        }
        let snapshot = self.slot_recording_clock(session).ok_or(())?;
        let id = self
            .output
            .as_mut()
            .ok_or(())?
            .control()
            .snapshot_active_scene(snapshot.stamp)
            .map_err(|_| ())?;
        self.scene_snapshot = Some(Pending {
            owner,
            id,
            stamp: snapshot.stamp,
            receipt: None,
            clips: Vec::new(),
        });
        Ok(())
    }

    pub(crate) fn accept_scene_snapshot_event(&mut self, event: SessionEvent) {
        if let Some(pending) = &mut self.scene_snapshot
            && event.stamp == pending.stamp
            && let SessionEventKind::SceneClip {
                request,
                track,
                scene,
            } = event.kind
            && request == pending.id
        {
            pending.clips.push((track, scene));
        }
    }

    pub(crate) fn take_scene_snapshot(
        &mut self,
        session: &ProjectSession,
        owner: SceneSnapshotOwner,
    ) -> Option<Result<Vec<(TrackId, usize)>, ()>> {
        if self.scene_snapshot.as_ref()?.owner != owner {
            return Some(Err(()));
        }
        let current = self
            .slot_recording_clock(session)
            .map(|snapshot| snapshot.stamp);
        let pending = self.scene_snapshot.as_ref()?;
        if current != Some(pending.stamp) {
            self.scene_snapshot = None;
            return Some(Err(()));
        }
        let receipt = pending.receipt?;
        let pending = self.scene_snapshot.take().expect("pending snapshot");
        if !matches!(receipt, SessionOutcome::SceneSnapshot { count, .. } if count == pending.clips.len())
        {
            return Some(Err(()));
        }
        Some(
            pending
                .clips
                .into_iter()
                .map(|(index, scene)| {
                    session
                        .track_id(index)
                        .ok_or(())
                        .map(|track| (track, scene))
                })
                .collect(),
        )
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
