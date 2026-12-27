// SPDX-License-Identifier: AGPL-3.0-only

use super::Playback;

impl Playback {
    pub(crate) fn capture_active_session_slots(
        &mut self,
    ) -> Result<ndms_realtime::SessionPass, String> {
        let stamp = self
            .graph_target
            .ok_or("The playback recording clock is unavailable.")?;
        let output = self
            .output
            .as_mut()
            .ok_or("The playback recording clock is unavailable.")?;
        output
            .control()
            .start_session_pass(stamp)
            .map_err(|error| error.to_string())
    }
}

impl Playback {
    pub(crate) fn slot_recording_clock(
        &mut self,
        session: &ndms_session::ProjectSession,
    ) -> Option<ndms_realtime::Snapshot> {
        self.input_clock()?;
        let snapshot = self.output.as_mut()?.control().snapshot();
        (snapshot.stamp == super::stamp(session) && snapshot.session_available && snapshot.playing)
            .then_some(snapshot)
    }

    pub(crate) fn queue_recording_boundary(
        &mut self,
        session: &ndms_session::ProjectSession,
        plan: ndms_session::SessionTakePlan,
    ) -> Result<bool, String> {
        let Some(snapshot) = self.slot_recording_clock(session) else {
            return Err("Playback changed before the Session recording started.".into());
        };
        if self
            .slots
            .get(&plan.track_index)
            .is_none_or(|slot| slot.active.is_none() && slot.pending.is_none())
        {
            return Ok(false);
        }
        if plan.start_frame > plan.capture_frame && snapshot.position >= plan.start_frame {
            return Err(
                "The Session boundary passed while the input opened. Record the slot again.".into(),
            );
        }
        // An empty slot request schedules a track stop at the Session launch boundary.
        let control = self.output.as_mut().expect("clock has output").control();
        let request = control
            .queue_slot(snapshot.stamp, plan.track_index, plan.scene)
            .map_err(|error| error.to_string())?;
        self.studio_requests.insert(request, None);
        Ok(true)
    }

    pub(crate) fn cancel_recording_boundary(&mut self, plan: ndms_session::SessionTakePlan) {
        if let Some(output) = &mut self.output {
            let control = output.control();
            let snapshot = control.snapshot();
            if snapshot.position < plan.start_frame
                && snapshot.stamp.generation == plan.stamp.generation
                && snapshot.stamp.revision == plan.stamp.revision
                && let Ok(request) = control.cancel_slot(snapshot.stamp, plan.track_index)
            {
                self.studio_requests.insert(request, None);
            }
        }
    }

    pub(crate) fn relaunch_recorded_slot(
        &mut self,
        session: &ndms_session::ProjectSession,
        track: ndms_session::TrackId,
        scene: usize,
    ) -> Result<u64, String> {
        let Some(snapshot) = self.slot_recording_clock(session) else {
            return Err("Current Session playback is unavailable.".into());
        };
        let index = session
            .track_index(track)
            .ok_or("Recording track is unavailable.")?;
        let request = self
            .output
            .as_mut()
            .expect("clock has output")
            .control()
            .queue_slot_immediate(snapshot.stamp, index, scene)
            .map_err(|error| error.to_string())?;
        self.studio_requests.insert(request, None);
        Ok(snapshot.position)
    }

    pub(crate) fn follow_recorded_slot(
        &mut self,
        session: &ndms_session::ProjectSession,
        follow: ndms_session::SessionTakeFollow,
    ) -> Result<(), String> {
        let Some(snapshot) = self.slot_recording_clock(session) else {
            return Err("Current Session playback is unavailable.".into());
        };
        let request = self
            .output
            .as_mut()
            .expect("clock has output")
            .control()
            .queue_landing_scene(snapshot.stamp, follow.scene, follow.quantum)
            .map_err(|error| error.to_string())?;
        self.studio_requests.insert(request, None);
        Ok(())
    }
}
