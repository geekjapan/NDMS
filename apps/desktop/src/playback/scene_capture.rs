// SPDX-License-Identifier: AGPL-3.0-only

use ndms_realtime::{
    GraphStamp, SessionEvent, SessionEventKind, SessionOutcome, SessionReceipt, SessionRequestId,
};
use ndms_session::{ProjectSession, TrackId};

use super::Playback;

pub(super) struct Pending {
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
    pub(crate) fn begin_scene_snapshot(&mut self, session: &ProjectSession) -> Result<(), ()> {
        let snapshot = self.slot_recording_clock(session).ok_or(())?;
        let id = self
            .output
            .as_mut()
            .ok_or(())?
            .control()
            .snapshot_active_scene(snapshot.stamp)
            .map_err(|_| ())?;
        self.scene_snapshot = Some(Pending {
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
    ) -> Option<Result<Vec<(TrackId, usize)>, ()>> {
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

    pub(crate) fn discard_scene_snapshot(&mut self) {
        self.scene_snapshot = None;
    }
}
