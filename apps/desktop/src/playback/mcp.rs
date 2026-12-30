// SPDX-License-Identifier: AGPL-3.0-only

use super::{DeviceMeters, Playback, SlotState, stamp};
use ndms_mcp::{
    CpuLoad, EngineDiagnosticsView, HostAction, HostOutcome, HostRequest, HostRequestError,
    MeterLevels, MeterView, SessionAction, SessionRuntimeView, SessionSlotState, SessionSlotView,
};
use ndms_realtime::{Control, SessionOutcome, SessionRequestId};
use ndms_session::{ProjectSession, TrackId};
use std::{collections::BTreeMap, sync::mpsc};

impl Playback {
    pub(crate) fn sync_mcp_effects(
        &self,
        server: &mut ndms_mcp::McpServer,
        session: &ProjectSession,
        published: &mut Option<DeviceMeters>,
    ) {
        let current = self.output.as_ref().and_then(|output| {
            let snapshot = output.snapshot();
            // The meters keep their last reading while the song is stopped.
            (snapshot.stamp == stamp(session)
                && !snapshot.closed
                && !snapshot.faulted
                && !snapshot.render_faulted
                && !output.status().needs_reconnect)
                .then_some(self.device_meters.as_ref()?)
                .filter(|meters| meters.graph == snapshot.stamp)
        });
        match (published.as_ref(), current) {
            (None, None) => return,
            (Some(old), Some(new)) if old.graph == new.graph && old.same_processors(new) => return,
            _ => {}
        }
        let observers = current.into_iter().flat_map(|meters| {
            meters.effects.iter().filter_map(move |(id, observer)| {
                let device = match id.node {
                    ndms_engine::NodeId::Track(track) => session.device_id_at_track_index(
                        track,
                        ndms_session::DeviceKind::Audio,
                        id.slot?,
                    ),
                    ndms_engine::NodeId::Master => session.master_audio_device_id(id.slot?),
                }?;
                Some((device, meters.rate, observer.clone()))
            })
        });
        server.set_effect_observers(session.stamp(), observers);
        *published = current.cloned();
    }

    /// False while a Play or Stop is still on its way to the audio callback.
    pub(crate) fn transport_applied(&self) -> bool {
        self.output
            .as_ref()
            .is_some_and(|output| output.snapshot().playing == self.playing)
    }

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
        // A song that has nothing to launch prepares no Session clock, so no slot can play.
        if snapshot.is_some_and(|s| s.playing && s.session_available) {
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

    pub(crate) fn diagnostics(
        &self,
        session: &ProjectSession,
        process_cpu: Option<f64>,
    ) -> Option<EngineDiagnosticsView> {
        if !self.studio_ready(session) && self.continuing_meters(session).is_none() {
            return None;
        }
        let output = self.output.as_ref()?;
        let cpu_load = std::thread::available_parallelism()
            .ok()
            .map(|cpus| CpuLoad {
                dsp_load: f64::from(output.cpu_load()),
                process_cpu,
                logical_cpus: cpus.get() as u32,
            });
        Some(EngineDiagnosticsView {
            stamp: session.stamp(),
            sample_rate: output.sample_rate(),
            xruns: output.xrun_count(),
            cpu_load,
        })
    }

    pub(crate) fn submit_session(
        &mut self,
        session: &ProjectSession,
        request: HostRequest,
    ) -> bool {
        let current = session.stamp();
        if request.expected_stamp() != current || request.is_cancelled() {
            request.finish(Err(HostRequestError::Disconnected), current);
            return false;
        }
        let HostAction::Session(action) = *request.action() else {
            request.finish(Err(HostRequestError::Denied), current);
            return false;
        };
        let result = self
            .output
            .as_mut()
            .filter(|output| !self.external_midi.graph_dirty && output.is_available())
            .ok_or(HostRequestError::Unavailable)
            .and_then(|output| enqueue(output.control(), session, action));
        match result {
            Ok(id) => {
                self.transport_changed();
                self.studio_requests
                    .insert(id, Some(super::StudioRequest::Mcp(Box::new(request))));
                true
            }
            Err(error) => {
                request.finish(Err(error), current);
                false
            }
        }
    }

    pub(crate) fn script_session_action(
        &mut self,
        session: &ProjectSession,
        action: SessionAction,
        queue_revision: Option<u64>,
    ) -> Result<mpsc::Receiver<Result<(), String>>, String> {
        let output = self
            .output
            .as_mut()
            .filter(|output| !output.status().needs_reconnect)
            .ok_or("Connect audio before sending a Session request.")?;
        let control = output.control();
        let current = control.snapshot();
        if self.external_midi.graph_dirty
            || self.playing != current.playing
            || self.snapshot.is_none_or(|last| {
                last.active_scene != current.active_scene
                    || (matches!(action, SessionAction::CancelScene { .. })
                        && (last.pending_scene != current.pending_scene
                            || last.pending_scene_frame != current.pending_scene_frame))
                    || last.session_event_loss != current.session_event_loss
            })
        {
            return Err("Session playback changed. Review the request again.".into());
        }
        let id = enqueue_current(control, session, action, current, true, queue_revision)
            .map_err(|_| "Session playback changed or is unavailable. Review the request again.")?;
        let (result, reply) = mpsc::sync_channel(1);
        self.studio_requests
            .insert(id, Some(super::StudioRequest::Script(result)));
        self.transport_changed();
        self.error = None;
        Ok(reply)
    }

    /// True until the audio callback acknowledges a Session request from an MCP client.
    pub(crate) fn pending_mcp_session_request(&self) -> bool {
        self.studio_requests.values().flatten().any(|origin| {
            matches!(origin, super::StudioRequest::Mcp(request)
                if matches!(request.action(), HostAction::Session(_)) && !request.is_cancelled())
        })
    }

    pub(crate) fn withdraw_session_requests(&mut self) {
        use super::StudioRequest;
        let mut launching = false;
        self.studio_requests.retain(|_, pending| {
            let Some(StudioRequest::Mcp(request)) =
                pending.take_if(|request| matches!(request, StudioRequest::Mcp(_)))
            else {
                return true;
            };
            launching |= matches!(
                request.action(),
                HostAction::Session(
                    SessionAction::LaunchSlot { .. } | SessionAction::LaunchScene { .. }
                )
            );
            let stamp = request.expected_stamp();
            request.finish(Err(HostRequestError::Disconnected), stamp);
            false
        });
        // A receipt can still be in flight after the caller loses its grant.
        // Supersede only a stopped start with no other owner waiting to launch.
        if launching
            && !self.playing
            && self.studio_requests.values().all(Option::is_none)
            && let Some(output) = &mut self.output
            && !output.control().count_in_pending()
        {
            output.control().stop_at_beat(self.beat);
        }
    }
}

#[cfg(all(
    test,
    any(
        target_os = "macos",
        target_os = "linux",
        all(windows, target_pointer_width = "64")
    )
))]
impl Playback {
    pub(crate) fn pending_mosaic(&self) -> &crate::song::MosaicPreparation {
        &self.pending.as_ref().unwrap().mosaic
    }

    pub(crate) fn live_test_note(&mut self, track: usize, pitch: u8, down: bool) {
        use ndms_midi::{MidiEvent, MidiEventKind};
        let kind = if down {
            MidiEventKind::NoteOn {
                note_id: 1,
                pitch,
                velocity: 0.8,
            }
        } else {
            MidiEventKind::NoteOff {
                note_id: 1,
                pitch,
                velocity: 0,
            }
        };
        let control = self.output.as_mut().unwrap().control();
        let event = ndms_engine::LiveMidiEvent::new(MidiEvent {
            frame_offset: 0,
            track,
            role: 0,
            channel: 0,
            kind,
        });
        control
            .enqueue_live_midi(control.requested_stamp(), &[event])
            .unwrap();
    }
}

fn slot_views(
    session: &ProjectSession,
    slots: &BTreeMap<usize, SlotState>,
) -> Option<Vec<SessionSlotView>> {
    let mut views = Vec::new();
    for (&index, slot) in slots.iter().filter(|(_, slot)| slot.current) {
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
    let current = control.snapshot();
    enqueue_current(control, session, action, current, false, None)
}

fn enqueue_current(
    control: &mut Control,
    session: &ProjectSession,
    action: SessionAction,
    current: ndms_realtime::Snapshot,
    reviewed: bool,
    revision: Option<u64>,
) -> Result<SessionRequestId, HostRequestError> {
    let target = stamp(session);
    if !current.session_available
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
    use ndms_realtime::SessionPlayback as Live;
    let playback = match action {
        SessionAction::LaunchScene { scene } => {
            if reviewed && current.scene_readiness.is_err() {
                return Err(HostRequestError::Unavailable);
            }
            Live::QueueScene(scene)
        }
        SessionAction::LaunchSlot {
            track,
            scene,
            velocity,
        } => Live::QueueSlotWithVelocity {
            track: index(track)?,
            scene,
            velocity,
        },
        SessionAction::ReleaseSlot { track, scene } => Live::ReleaseSlot {
            track: index(track)?,
            scene,
        },
        SessionAction::StopSlot { track } => Live::StopSlot(index(track)?),
        SessionAction::StopScene { scene } => Live::StopScene(scene),
        SessionAction::StopAll => Live::StopAllSession,
        SessionAction::BackToArrangement { track: Some(track) } => {
            Live::ReturnTrackToArrangement(index(track)?)
        }
        SessionAction::BackToArrangement { track: None } => Live::ReturnToArrangement,
        SessionAction::CancelScene { scene } => Live::CancelSceneIfPending { scene, revision },
        SessionAction::CancelSlot { track, scene } => Live::CancelSlotIfPending {
            revision,
            track: index(track)?,
            scene,
        },
    };
    control
        .request_session_playback(
            target,
            playback,
            reviewed.then_some(current.session_event_loss),
        )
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
mod launch;

#[cfg(test)]
mod tests {
    use super::*;
    use ndms_engine::Renderer;
    use ndms_project::ProjectDocument;
    use ndms_session::Command;

    #[test]
    fn stopping_before_strata_record_reaches_the_callback_still_starts_the_take() {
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
        let (_, superseded) = poll_studio(
            &mut control,
            &mut session,
            &mut requests,
            &mut Vec::new(),
            &mut None,
            &mut None,
            &mut BTreeMap::new(),
            &mut error,
        );
        // Strata.cpp:82 keeps the command pending and RenderBlockLoop.cpp runs inserts while stopped.
        assert_eq!(superseded, None);
        assert_eq!(error, None);
        assert!(requests.is_empty());
    }

    #[test]
    fn reviewed_slot_can_play_in_an_arrangement_loop_and_reports_its_own_rejection() {
        use super::super::{StudioRequest, poll_studio};
        let doc=ProjectDocument::new().with_manifest(serde_json::json!({
            "formatVersion":39,"sceneCount":1,
            "transport":{"bpm":120,"loopOn":true,"loopStart":1,"loopEnd":2},
            // Only a scene that sets a tempo is refused while the song loops.
            "session":{"scenes":[{"index":0,"tempo":90}]},
            "tracks":[{"type":1,"instrument":{"kind":0},"sessionSlots":[{"scene":0,"lengthBeats":1,"notes":[]}]}]
        })).unwrap();
        let mut session = ProjectSession::new(doc);
        let track = session.track_id(0).unwrap();
        let (mut control, mut audio) = ndms_realtime::connect(
            Renderer::prepare(session.document(), 48000).unwrap(),
            stamp(&session),
        );
        audio.process(&mut []);
        let current = control.snapshot();
        assert!(
            enqueue_current(
                &mut control,
                &session,
                SessionAction::LaunchScene { scene: 0 },
                current,
                true,
                None
            )
            .is_err()
        );
        let mut requests = std::collections::HashMap::new();
        let mut replies = Vec::new();
        for scene in [0, 99] {
            let action = SessionAction::LaunchSlot {
                track,
                scene,
                velocity: 1.0,
            };
            let id = enqueue_current(&mut control, &session, action, current, true, None).unwrap();
            let (sender, reply) = mpsc::sync_channel(1);
            requests.insert(id, Some(StudioRequest::Script(sender)));
            replies.push(reply);
        }
        audio.process(&mut []);
        let mut error = None;
        let (launches, _) = poll_studio(
            &mut control,
            &mut session,
            &mut requests,
            &mut Vec::new(),
            &mut None,
            &mut None,
            &mut Default::default(),
            &mut error,
        );
        assert!(control.play_after_group_launch(stamp(&session)) && launches.is_empty());
        assert_eq!(replies[0].try_recv().unwrap(), Ok(()));
        assert!(replies[1].try_recv().unwrap().is_err());
        assert!(requests.is_empty());
    }

    #[test]
    fn output_failure_finishes_script_receipts_before_or_after_callback_without_starting() {
        use super::super::{StudioRequest, disconnect_script_requests, poll_studio};
        let doc=ProjectDocument::new().with_manifest(serde_json::json!({
            "formatVersion":39,"sceneCount":1,"transport":{"bpm":120},
            "tracks":[{"type":1,"instrument":{"kind":0},"sessionSlots":[{"scene":0,"lengthBeats":1,"notes":[]}]}]
        })).unwrap();
        let mut session = ProjectSession::new(doc);
        for replied in [false, true] {
            let target = stamp(&session);
            let (mut control, mut audio) = ndms_realtime::connect(
                Renderer::prepare(session.document(), 48000).unwrap(),
                target,
            );
            let action = ndms_realtime::SessionPlayback::QueueScene(0);
            let id = control
                .request_session_playback(target, action, Some(0))
                .unwrap();
            let (reply, result) = mpsc::sync_channel(1);
            let mut requests =
                std::collections::HashMap::from([(id, Some(StudioRequest::Script(reply)))]);
            if replied {
                audio.process(&mut []);
            }
            disconnect_script_requests(&mut control, &mut requests);
            assert_eq!(result.try_recv(), Err(mpsc::TryRecvError::Disconnected));
            assert!(requests.is_empty());
            audio.process(&mut []);
            let (launches, _) = poll_studio(
                &mut control,
                &mut session,
                &mut requests,
                &mut Vec::new(),
                &mut None,
                &mut None,
                &mut Default::default(),
                &mut None,
            );
            assert!(launches.is_empty());
            assert!(!control.play_after_group_launch(target));
            assert!(!control.snapshot().playing);
        }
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
                &mut Vec::new(),
                &mut None,
                &mut None,
                &mut BTreeMap::new(),
                &mut error,
            )
            .0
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
    fn reviewed_session_cancellations_report_the_actual_callback_outcome() {
        use super::super::{StudioRequest, poll_studio};
        let doc = ProjectDocument::new()
            .with_manifest(serde_json::json!({
                "formatVersion":39, "transport":{"bpm":120}, "sceneCount":2,
                "session":{"launchQuant":1.0},
                "tracks":[{"type":1,"groupId":1,"instrument":{"kind":0},"sessionSlots":[
                    {"scene":0,"lengthBeats":1,"notes":[]},{"scene":1,"lengthBeats":1,"notes":[]}
                ]},{"type":3}]
            }))
            .unwrap();
        let mut session = ProjectSession::new(doc);
        let target = stamp(&session);
        let group = session.track_id(1).unwrap();
        let (mut control, mut audio) = ndms_realtime::connect(
            Renderer::prepare(session.document(), 48000).unwrap(),
            target,
        );
        control.play();
        audio.process(&mut [[0.; 2]; 1]);
        for cancel in [
            SessionAction::CancelScene { scene: 1 },
            SessionAction::CancelSlot {
                track: group,
                scene: 1,
            },
        ] {
            let launch = match cancel {
                SessionAction::CancelScene { .. } => control.queue_scene(target, 1).unwrap(),
                _ => control.queue_slot(target, 0, 1).unwrap(),
            };
            audio.process(&mut []);
            let receipt = control.poll_session_receipt().unwrap();
            assert_eq!(receipt.id, launch);
            assert!(matches!(
                receipt.outcome,
                SessionOutcome::Queued { .. } | SessionOutcome::SlotQueued { .. }
            ));
            for queued in [true, false] {
                control.snapshot_session_launches(target).unwrap();
                audio.process(&mut []);
                let SessionOutcome::LaunchSnapshot { revision, .. } =
                    control.poll_session_receipt().unwrap().outcome
                else {
                    panic!("expected queue snapshot")
                };
                while control.poll_session_event().is_some() {}
                let snapshot = control.snapshot();
                let id = enqueue_current(
                    &mut control,
                    &session,
                    cancel,
                    snapshot,
                    true,
                    Some(revision),
                )
                .unwrap();
                let (reply, result) = mpsc::sync_channel(1);
                let mut requests =
                    std::collections::HashMap::from([(id, Some(StudioRequest::Script(reply)))]);
                audio.process(&mut []);
                let (launches, _) = poll_studio(
                    &mut control,
                    &mut session,
                    &mut requests,
                    &mut Vec::new(),
                    &mut None,
                    &mut None,
                    &mut Default::default(),
                    &mut None,
                );
                assert!(requests.is_empty() && launches.is_empty());
                let result = result.try_recv().unwrap();
                if queued {
                    assert_eq!(result, Ok(()));
                } else {
                    assert!(result.unwrap_err().contains("no longer queued"));
                }
                assert_eq!(control.snapshot().pending_scene, None);
            }
        }
    }

    #[test]
    fn session_commands_read_the_confirmed_slot_and_reject_an_outdated_graph() {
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
            &mut Vec::new(),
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
        // Frames of the interface that pass while the callback is late leave room for requests.
        let mut cursor = 0;
        for _ in 0..100 {
            let snapshot = control.snapshot();
            super::super::request_slot_state(
                &mut control,
                &session,
                snapshot,
                &std::collections::BTreeMap::new(),
                &mut cursor,
            );
        }
        let requested = enqueue(&mut control, &session, launch).unwrap();
        audio.process(&mut []);
        let receipts: Vec<_> = std::iter::from_fn(|| control.poll_session_receipt()).collect();
        assert!(
            receipts
                .iter()
                .any(|r| matches!(r.outcome, SessionOutcome::SlotState { track: 0, .. }))
        );
        assert_eq!(receipts.last().unwrap().id, requested);
        session
            .apply(session.stamp(), &[Command::SetVolume { track, value: 0.4 }])
            .unwrap();
        assert_eq!(
            enqueue(&mut control, &session, launch),
            Err(HostRequestError::Unavailable)
        );
    }
}
