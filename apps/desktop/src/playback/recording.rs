// SPDX-License-Identifier: AGPL-3.0-only

use std::borrow::Cow;

use ndms_project::ProjectDocument;
use serde_json::Value;

use super::Playback;

impl Playback {
    pub(crate) fn live_recording_document(
        session: &ndms_session::ProjectSession,
    ) -> Result<Cow<'_, ProjectDocument>, String> {
        let document = session
            .playback_document()
            .map_err(|error| error.to_string())?;
        let capture_monitor = |track: &Value| {
            let source = &track["recordInput"];
            track["monitor"] == true
                && track["type"].as_i64().unwrap_or_default() == 0
                && (source.is_null() || matches!(source.as_i64(), Some(0 | -1)))
        };
        let Some(tracks) = document.manifest()["tracks"].as_array() else {
            return Ok(document);
        };
        if !tracks.iter().any(capture_monitor) {
            return Ok(document);
        }
        // Physical monitoring is mixed by the output device. Master cannot monitor itself.
        let mut manifest = document.manifest().clone();
        if let Some(tracks) = manifest["tracks"].as_array_mut() {
            for track in tracks.iter_mut().filter(|track| capture_monitor(track)) {
                track["monitor"] = Value::Bool(false);
            }
        }
        document
            .with_manifest(manifest)
            .map(Cow::Owned)
            .map_err(|error| error.to_string())
    }

    pub(crate) fn prepare_arrangement_bus(
        &mut self,
        session: &ndms_session::ProjectSession,
        node: ndms_engine::NodeId,
    ) -> Result<(u32, ndms_realtime::BusCapture), String> {
        let stamp = super::stamp(session);
        if self.preparing || self.graph_target != Some(stamp) {
            return Err(
                "Connect the audio output and wait for the current project to load.".into(),
            );
        }
        let output = self
            .output
            .as_mut()
            .filter(|output| !output.status().needs_reconnect)
            .ok_or("Connect the audio output before recording an internal bus.")?;
        let control = output.control();
        let current = control.snapshot();
        if current.stamp != stamp || current.closed || current.faulted || current.render_faulted {
            return Err("The current project is not ready on the audio output.".into());
        }
        if current.playing {
            return Err("Wait for playback to stop before recording an internal bus.".into());
        }
        let capture = control
            .start_bus_capture(stamp, node, 32_768)
            .map_err(|error| error.to_string())?;
        Ok((current.sample_rate, capture))
    }

    pub(crate) fn start_arrangement_bus(&mut self, frame: u64, beat: f64) {
        let output = self
            .output
            .as_mut()
            .expect("the prepared bus has an output");
        output.control().seek(frame);
        output.control().play();
        self.external_midi.playing(true);
        self.arrangement_bus_recording = true;
        self.playing = true;
        self.beat = beat;
        self.error = None;
    }

    pub(crate) fn arrangement_callback_playing(&mut self) -> bool {
        self.output.as_mut().is_some_and(|output| {
            let snapshot = output.control().snapshot();
            snapshot.playing
                && !snapshot.closed
                && !snapshot.faulted
                && !snapshot.render_faulted
                && !output.status().needs_reconnect
        })
    }

    pub(crate) fn stop_arrangement_bus(&mut self, frame: u64, beat: f64) {
        self.arrangement_bus_recording = false;
        self.external_midi.playing(false);
        if let Some(output) = &mut self.output {
            output.control().stop_at(frame);
        }
        self.playing = false;
        self.beat = beat;
        self.peak = [0.0; 2];
    }
}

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
