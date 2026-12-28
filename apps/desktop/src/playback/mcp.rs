// SPDX-License-Identifier: AGPL-3.0-only

use super::{Playback, SlotState, stamp};
use ndms_mcp::{
    CpuLoad, EngineDiagnosticsView, HostAction, HostOutcome, HostRequest, HostRequestError,
    MeterLevels, MeterView, SessionAction, SessionRuntimeView, SessionSlotState, SessionSlotView,
};
use ndms_realtime::{Control, SessionOutcome, SessionRequestId};
use ndms_session::{ProjectSession, TrackId};
use std::collections::BTreeMap;

impl Playback {
    pub(crate) fn observe_mcp_meters(&mut self, enabled: bool) {
        if self.mcp_meters && !enabled && !self.mixer_visible {
            self.clear_mixer_meters();
        }
        self.mcp_meters = enabled;
    }

    pub(crate) fn mcp_mixer_levels(&self, session: &ProjectSession) -> Option<MeterView> {
        let expected = stamp(session);
        let output = self.output.as_ref()?;
        if output.status().needs_reconnect {
            return None;
        }
        let snapshot = output.snapshot();
        let (measured, master) = self.mixer_master_level?;
        if measured != expected
            || snapshot.stamp != expected
            || snapshot.closed
            || snapshot.faulted
            || snapshot.render_faulted
            || self.mixer_reader.as_ref()?.0 != expected
        {
            return None;
        }
        let levels = |level: ndms_engine::MixerLevel| MeterLevels {
            peak_l: level.peak[0],
            peak_r: level.peak[1],
            rms_l: level.rms[0],
            rms_r: level.rms[1],
        };
        Some(MeterView {
            stamp: session.stamp(),
            master: levels(master),
            tracks: self
                .mixer_levels
                .iter()
                .enumerate()
                .filter_map(|(index, level)| Some((session.track_id(index)?, levels((*level)?))))
                .collect(),
        })
    }

    pub(crate) fn mcp_asio_input_labels(&self, _selected: &str) -> Option<&[String]> {
        #[cfg(all(windows, target_pointer_width = "64"))]
        {
            let active = self.active_asio()?;
            if active.input()?.device_id != _selected {
                return None;
            }
            let config = active.config();
            let count = config
                .active_inputs
                .iter()
                .take_while(|&&active| active)
                .count();
            // The MCP view uses dense one-based indices, so it cannot describe gaps.
            if count == 0 || config.active_inputs[count..].contains(&true) {
                return None;
            }
            config.input_channels.get(..count)
        }
        #[cfg(not(all(windows, target_pointer_width = "64")))]
        None
    }

    pub(crate) fn can_mcp_audition(&self) -> bool {
        !self.preparing
            && self
                .output
                .as_ref()
                .is_some_and(ndms_io::Output::is_available)
    }

    pub(crate) fn play_mcp_audition(
        &mut self,
        sample: std::sync::Arc<crate::analysis::SampleCandidate>,
    ) -> bool {
        let rate = sample.audio.sample_rate;
        self.play_mcp_preview_frames(sample, rate)
    }

    pub(crate) fn play_mcp_preview_frames(
        &mut self,
        frames: std::sync::Arc<dyn AsRef<[[f32; 2]]> + Send + Sync>,
        rate: u32,
    ) -> bool {
        self.output
            .as_mut()
            .is_some_and(|output| output.play_sample_preview(frames, rate))
    }

    pub(crate) fn stop_mcp_audition(&mut self) {
        if let Some(output) = &mut self.output {
            output.stop_sample_preview();
        }
    }

    pub(crate) fn session_view(&self, session: &ProjectSession) -> Option<SessionRuntimeView> {
        let snapshot = if self.output.is_some() {
            if !self.studio_ready(session) {
                return None;
            }
            self.snapshot
        } else {
            None
        };
        let mut active_slots = Vec::new();
        if let Some(snapshot) = snapshot.filter(|s| s.playing) {
            if !snapshot.session_available {
                return None;
            }
            active_slots = slot_views(session, &self.slots)?;
        }
        Some(SessionRuntimeView {
            stamp: session.stamp(),
            position_beats: snapshot
                .filter(|s| s.playing)
                .map_or(self.beat, |s| s.session_beat),
            active_slots,
        })
    }

    pub(crate) fn active_render_sample_rate(&self) -> Option<u32> {
        self.output
            .as_ref()
            .filter(|output| output.is_available())
            .map(ndms_io::Output::sample_rate)
    }

    pub(crate) fn diagnostics(&self, session: &ProjectSession) -> Option<EngineDiagnosticsView> {
        if !self.studio_ready(session) {
            return None;
        }
        let output = self.output.as_ref()?;
        let cpu_load = std::thread::available_parallelism()
            .ok()
            .map(|cpus| CpuLoad {
                dsp_load: f64::from(output.cpu_load()),
                process_cpu: None,
                logical_cpus: cpus.get() as u32,
            });
        Some(EngineDiagnosticsView {
            stamp: session.stamp(),
            sample_rate: output.sample_rate(),
            xruns: output.xrun_count(),
            cpu_load,
        })
    }

    pub(crate) fn submit_session(&mut self, session: &ProjectSession, request: HostRequest) {
        let current = session.stamp();
        if request.expected_stamp() != current || request.is_cancelled() {
            request.finish(Err(HostRequestError::Disconnected), current);
            return;
        }
        let HostAction::Session(action) = *request.action() else {
            request.finish(Err(HostRequestError::Denied), current);
            return;
        };
        let result = self
            .output
            .as_mut()
            .filter(|_| self.playing)
            .ok_or(HostRequestError::Unavailable)
            .and_then(|output| enqueue(output.control(), session, action));
        match result {
            Ok(id) => {
                self.studio_requests
                    .insert(id, Some(super::StudioRequest::Mcp(Box::new(request))));
            }
            Err(error) => request.finish(Err(error), current),
        }
    }

    pub(crate) fn withdraw_session_requests(&mut self) {
        self.studio_requests
            .retain(|_, request| !matches!(request, Some(super::StudioRequest::Mcp(_))));
    }
}

fn slot_views(
    session: &ProjectSession,
    slots: &BTreeMap<usize, SlotState>,
) -> Option<Vec<SessionSlotView>> {
    let mut views = Vec::new();
    for (&index, slot) in slots {
        let track = session.track_id(index)?;
        if let Some(scene) = slot.active {
            views.push(SessionSlotView {
                track,
                scene,
                state: SessionSlotState::Playing,
                position_beats: slot.position_millibeats? as f64 / 1000.0,
            });
        }
        if let Some(scene) = slot.pending
            && Some(scene) != slot.active
        {
            views.push(SessionSlotView {
                track,
                scene,
                state: SessionSlotState::Queued,
                position_beats: 0.0,
            });
        }
    }
    Some(views)
}

fn enqueue(
    control: &mut Control,
    session: &ProjectSession,
    action: SessionAction,
) -> Result<SessionRequestId, HostRequestError> {
    let target = stamp(session);
    let current = control.snapshot();
    if !current.playing
        || !current.session_available
        || current.stamp != target
        || current.closed
        || current.render_faulted
        || current.faulted
    {
        return Err(HostRequestError::Unavailable);
    }
    let index = |track: TrackId| {
        session
            .track_index(track)
            .ok_or(HostRequestError::Disconnected)
    };
    match action {
        SessionAction::LaunchScene { scene } => control.queue_scene(target, scene),
        SessionAction::LaunchSlot {
            track,
            scene,
            velocity,
        } => control.queue_slot_with_velocity(target, index(track)?, scene, velocity),
        SessionAction::ReleaseSlot { track, scene } => {
            control.release_slot(target, index(track)?, scene)
        }
        SessionAction::StopSlot { track } => control.stop_slot(target, index(track)?),
        SessionAction::StopScene { scene } => control.stop_scene(target, scene),
        SessionAction::StopAll => control.stop_all_session(target),
        SessionAction::CancelScene { scene } => control.cancel_scene_if_pending(target, scene),
        SessionAction::CancelSlot { track, scene } => {
            control.cancel_slot_if_pending(target, index(track)?, scene)
        }
        SessionAction::BackToArrangement { track: Some(track) } => {
            control.return_track_to_arrangement(target, index(track)?)
        }
        SessionAction::BackToArrangement { track: None } => control.return_to_arrangement(target),
    }
    .map_err(|_| HostRequestError::Unavailable)
}

pub(super) fn acknowledge(request: HostRequest, session: &ProjectSession, outcome: SessionOutcome) {
    let result = match outcome {
        SessionOutcome::SlotCanceled { was_pending, .. }
        | SessionOutcome::Canceled { was_pending } => {
            Ok(HostOutcome::SessionCancelled(was_pending))
        }
        SessionOutcome::Queued { .. }
        | SessionOutcome::SlotQueued { .. }
        | SessionOutcome::SlotReleased { .. }
        | SessionOutcome::SlotStopped { .. }
        | SessionOutcome::TrackReturned { .. }
        | SessionOutcome::ReturnedToArrangement
        | SessionOutcome::SceneStopped { .. }
        | SessionOutcome::SessionStopped { .. } => Ok(HostOutcome::SessionDone),
        SessionOutcome::Superseded | SessionOutcome::Closed | SessionOutcome::Stale => {
            Err(HostRequestError::Disconnected)
        }
        _ => Err(HostRequestError::Failed),
    };
    request.finish(result, session.stamp());
}

#[cfg(test)]
mod tests {
    use super::*;
    use ndms_engine::Renderer;
    use ndms_project::ProjectDocument;
    use ndms_session::Command;

    #[test]
    fn stopping_before_strata_record_reaches_the_callback_cancels_only_that_request() {
        use super::super::{StudioRequest, poll_studio};
        use ndms_engine::{BuiltinDeviceAction, DeviceAction, EffectId, NodeId};

        let mut session = ProjectSession::new(
            ProjectDocument::new()
                .with_manifest(serde_json::json!({
                    "formatVersion": 39,
                    "tracks":[{"type":1,"instrument":{"kind":0},"devices":[{"builtinKind":15}]}]
                }))
                .unwrap(),
        );
        let (mut control, mut audio) = ndms_realtime::connect(
            Renderer::prepare(session.document(), 48000).unwrap(),
            stamp(&session),
        );
        control.play();
        audio.process(&mut [[0.; 2]; 128]);
        let request = control
            .submit_device_action(
                stamp(&session),
                BuiltinDeviceAction::Audio {
                    effect: EffectId {
                        node: NodeId::Track(0),
                        slot: Some(0),
                    },
                    kind: 15,
                    action: DeviceAction {
                        id: 0,
                        index: 0,
                        value: 0.0,
                    },
                },
            )
            .unwrap();
        control.stop();
        audio.process(&mut [[0.; 2]; 128]);
        let mut requests =
            std::collections::HashMap::from([(request, Some(StudioRequest::Strata))]);
        let mut error = None;
        let (_, _, superseded) = poll_studio(
            &mut control,
            &mut session,
            &mut requests,
            &mut None,
            &mut None,
            &mut BTreeMap::new(),
            &mut error,
        );
        assert_eq!(superseded, Some(request));
        assert_eq!(error, None);
        assert!(requests.is_empty());
    }

    #[test]
    fn listener_receives_only_confirmed_local_session_launches() {
        use super::super::{StudioPlayback, StudioRequest, poll_studio};
        let doc=ProjectDocument::new().with_manifest(serde_json::json!({
            "formatVersion":39,"sceneCount":1,"transport":{"bpm":120},
            "tracks":[{"type":1,"instrument":{"kind":0},"sessionSlots":[{"scene":0,"lengthBeats":1,"notes":[]}]}]
        })).unwrap();
        let mut session = ProjectSession::new(doc);
        let track = session.track_id(0).unwrap();
        let renderer = Renderer::prepare(session.document(), 48000).unwrap();
        let target = stamp(&session);
        let (mut control, mut audio) = ndms_realtime::connect(renderer, target);
        let action = StudioPlayback::LaunchSlot { track, scene: 0 };
        let mut requests = std::collections::HashMap::new();
        let mut error = None;
        let mut poll = |control: &mut Control,
                        session: &mut ProjectSession,
                        requests: &mut std::collections::HashMap<_, _>| {
            poll_studio(
                control,
                session,
                requests,
                &mut None,
                &mut None,
                &mut BTreeMap::new(),
                &mut error,
            )
            .1
        };
        let first = control.queue_slot(target, 0, 0).unwrap();
        requests.insert(first, Some(StudioRequest::Local(action)));
        assert!(poll(&mut control, &mut session, &mut requests).is_empty());
        let rejected = control.queue_scene(target, 99).unwrap();
        requests.insert(
            rejected,
            Some(StudioRequest::Local(StudioPlayback::LaunchScene(99))),
        );
        audio.process(&mut [[0.; 2]; 128]);
        assert_eq!(poll(&mut control, &mut session, &mut requests), [action]);
        assert!(requests.is_empty());
        let stale = control.queue_slot(target, 0, 0).unwrap();
        requests.insert(stale, Some(StudioRequest::Local(action)));
        audio.process(&mut [[0.; 2]; 128]);
        session
            .apply(
                session.stamp(),
                &[Command::SetVolume { track, value: 0.25 }],
            )
            .unwrap();
        assert!(poll(&mut control, &mut session, &mut requests).is_empty());
        assert!(requests.is_empty());
        assert!(error.is_some());
    }

    #[test]
    fn session_commands_require_playback_and_read_the_confirmed_slot() {
        let doc = ProjectDocument::new()
            .with_manifest(serde_json::json!({
                "formatVersion":39, "transport":{"bpm":120}, "sceneCount":2,
                "session":{"launchQuant":0.01},
                "tracks":[{"type":1, "groupId":1, "instrument":{"kind":0}, "sessionSlots":[
                    {"scene":0, "lengthBeats":1, "notes":[{"pitch":60, "length":0.5}]},
                    {"scene":1, "lengthBeats":1, "notes":[{"pitch":66, "length":0.5}]}
                ]}, {"type":3}]
            }))
            .unwrap();
        let mut session = ProjectSession::new(doc);
        let track = session.track_id(0).unwrap();
        let launch = SessionAction::LaunchSlot {
            track,
            scene: 0,
            velocity: 0.5,
        };
        let renderer = Renderer::prepare(session.document(), 48000).unwrap();
        let (mut control, mut audio) = ndms_realtime::connect(renderer, stamp(&session));
        assert_eq!(
            enqueue(&mut control, &session, launch),
            Err(HostRequestError::Unavailable)
        );
        control.play();
        audio.process(&mut [[0.; 2]; 1]);
        let launched = enqueue(&mut control, &session, launch).unwrap();
        let other = enqueue(
            &mut control,
            &session,
            SessionAction::CancelSlot { track, scene: 1 },
        )
        .unwrap();
        audio.process(&mut [[0.; 2]; 479]);
        let receipt = control.poll_session_receipt().unwrap();
        assert_eq!(receipt.id, launched);
        assert!(matches!(
            receipt.outcome,
            SessionOutcome::SlotQueued { scene: 0, .. }
        ));
        let receipt = control.poll_session_receipt().unwrap();
        assert_eq!(receipt.id, other);
        assert_eq!(
            receipt.outcome,
            SessionOutcome::SlotCanceled {
                track: 0,
                was_pending: false
            }
        );
        control.read_slot(stamp(&session), 0).unwrap();
        audio.process(&mut []);
        let mut slots = BTreeMap::new();
        super::super::poll_studio(
            &mut control,
            &mut session,
            &mut Default::default(),
            &mut None,
            &mut None,
            &mut slots,
            &mut None,
        );
        let views = slot_views(&session, &slots).unwrap();
        assert_eq!(views.len(), 1);
        let view = &views[0];
        assert_eq!(
            (view.track, view.scene, view.state),
            (track, 0, SessionSlotState::Playing)
        );
        assert_eq!(view.position_beats, 0.01);
        let group = session.track_id(1).unwrap();
        let group_cancel = SessionAction::CancelSlot {
            track: group,
            scene: 1,
        };
        control.queue_slot(stamp(&session), 0, 1).unwrap();
        let cancelled = enqueue(&mut control, &session, group_cancel).unwrap();
        audio.process(&mut []);
        assert!(control.poll_session_receipt().is_some());
        let receipt = control.poll_session_receipt().unwrap();
        assert_eq!(receipt.id, cancelled);
        assert_eq!(
            receipt.outcome,
            SessionOutcome::SlotCanceled {
                track: 1,
                was_pending: true
            }
        );
        session
            .apply(session.stamp(), &[Command::SetVolume { track, value: 0.4 }])
            .unwrap();
        assert_eq!(
            enqueue(&mut control, &session, launch),
            Err(HostRequestError::Unavailable)
        );
    }
}
