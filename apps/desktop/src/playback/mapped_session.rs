// SPDX-License-Identifier: AGPL-3.0-only

use super::*;
use crate::studio::StudioPlayback::*;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Source {
    /// This window or a paired remote, which may start playback themselves.
    Screen,
    Midi,
    Gamepad(ndms_io::gamepad::PadId),
}

pub(super) enum ApprovedOutput {
    Device(OutputRoute),
    #[cfg(any(
        target_os = "linux",
        target_os = "macos",
        all(windows, target_pointer_width = "64")
    ))]
    Software,
}

impl ApprovedOutput {
    pub(super) fn from_connection(
        output: &Output,
        route: &OutputRoute,
        selected: bool,
    ) -> Option<Self> {
        if route.mode.is_exclusive() || asio_id(&route.settings).is_some() {
            return None;
        }
        #[cfg(any(
            target_os = "linux",
            target_os = "macos",
            all(windows, target_pointer_width = "64")
        ))]
        if output.config().is_silent() && (selected || route.settings.device_id.is_none()) {
            return Some(Self::Software);
        }
        if !selected {
            return None;
        }
        let mut route = route.clone();
        route.settings.device_id = Some(output.config().device_id.clone());
        Some(Self::Device(route))
    }

    fn negotiate(&self, playback: &Playback) -> Result<(OutputRoute, OutputNegotiation), String> {
        match self {
            Self::Device(route) => {
                let (restored, negotiated) =
                    playback.negotiate_profiled_native_route(route.clone())?;
                if route.settings.device_id.as_deref()
                    != Some(negotiated.config().device_id.as_str())
                {
                    return Err("The selected audio output changed. Connect it again.".into());
                }
                Ok((restored, negotiated))
            }
            #[cfg(any(
                target_os = "linux",
                target_os = "macos",
                all(windows, target_pointer_width = "64")
            ))]
            Self::Software => Ok((OutputRoute::default(), Output::negotiate_silent())),
        }
    }
}

pub(super) struct Pending {
    graph: GraphStamp,
    requests: Vec<(Source, StudioPlayback)>,
}

impl Pending {
    fn push(&mut self, source: Source, action: StudioPlayback) -> Result<(), String> {
        if self.requests.len() >= 128 {
            return Err("Too many mapped launches while the audio graph is loading.".into());
        }
        self.requests.push((source, action));
        Ok(())
    }
}

fn launches(action: StudioPlayback) -> bool {
    matches!(
        action,
        LaunchScene(_) | LaunchSlot { .. } | LaunchSlotWithVelocity { .. } | ToggleSlot { .. }
    )
}

fn launched_slot(action: StudioPlayback) -> Option<(ndms_session::TrackId, usize)> {
    match action {
        LaunchSlot { track, scene }
        | LaunchSlotWithVelocity { track, scene, .. }
        | ToggleSlot { track, scene } => Some((track, scene)),
        _ => None,
    }
}

impl Playback {
    /// Launch a Session clip, opening the audio output first when it is not running. The
    /// original starts the Session clock from the launch alone (EngineSession.cpp:191-201).
    pub(crate) fn launch_session(
        &mut self,
        ctx: &Context,
        session: &ProjectSession,
        action: StudioPlayback,
        ready: bool,
    ) -> Result<(), String> {
        let graph = stamp(session);
        if self
            .mapped_session
            .as_ref()
            .is_some_and(|pending| pending.graph != graph)
        {
            self.cancel_mapped_session();
        }
        if let ReleaseSlot { track, scene } = action
            && self.withdraw_mapped_slot(Source::Screen, track, scene)
        {
            return Ok(());
        }
        let connected = self
            .output
            .as_ref()
            .is_some_and(|output| !output.status().needs_reconnect);
        if !launches(action) || connected && self.mapped_session.is_none() {
            return self.studio_action(session, action);
        }
        if let Some(pending) = &mut self.mapped_session {
            return pending.push(Source::Screen, action).map(|()| {
                self.transport_changed();
            });
        }
        if !ready {
            return Err("The project is not ready to play.".into());
        }
        if !self.connecting_output() {
            if self.route.mode.is_exclusive() {
                return Err("Reconnect WASAPI exclusive output in Audio and MIDI devices.".into());
            }
            if asio_id(&self.route.settings).is_some() {
                return Err("Connect the ASIO driver again in Audio and MIDI devices.".into());
            }
            self.open_shared_output(ctx, session, self.route.clone(), None)?;
        }
        self.mapped_session = Some(Pending {
            graph,
            requests: vec![(Source::Screen, action)],
        });
        Ok(())
    }

    /// The launches waiting for the audio output, which the Session grid shows as queued.
    pub(super) fn opening_session(&self, session: &ProjectSession) -> Option<StudioLaunch> {
        let pending = self
            .mapped_session
            .as_ref()
            .filter(|pending| pending.graph == stamp(session))?;
        let mut slots = StudioSlots::default();
        let mut pending_scene = None;
        for &(_, request) in &pending.requests {
            match request {
                LaunchScene(scene) => pending_scene = Some(scene),
                LaunchSlot { track, scene }
                | LaunchSlotWithVelocity { track, scene, .. }
                | ToggleSlot { track, scene } => {
                    slots.pending.retain(|&(id, _)| id != track);
                    slots.pending.push((track, scene));
                }
                _ => {}
            }
        }
        let transport = &session.document().manifest()["transport"];
        Some(StudioLaunch {
            pending_scene,
            slots: Some(slots),
            audio_slots: true,
            bpm: transport["bpm"].as_f64().unwrap_or(120.),
            ..Default::default()
        })
    }

    /// Only a person at this window may start playback that also plays external MIDI outputs.
    pub(super) fn keep_screen_session_launches(&mut self) {
        if let Some(pending) = &mut self.mapped_session {
            pending
                .requests
                .retain(|(source, _)| *source == Source::Screen);
            if pending.requests.is_empty() {
                self.cancel_mapped_session();
            }
        }
    }

    pub(crate) fn mapped_session_action(
        &mut self,
        ctx: &Context,
        session: &ProjectSession,
        source: Source,
        action: StudioPlayback,
        allow_preparation: bool,
    ) -> Result<(), String> {
        let graph = stamp(session);
        if self
            .mapped_session
            .as_ref()
            .is_some_and(|pending| pending.graph != graph)
        {
            self.cancel_mapped_session();
        }
        if let ReleaseSlot { track, scene } = action
            && (self.withdraw_mapped_slot(source, track, scene) || self.output.is_none())
        {
            return Ok(());
        }

        if !matches!(
            action,
            LaunchScene(_) | LaunchSlotWithVelocity { .. } | ToggleSlot { .. }
        ) {
            return self.studio_action(session, action);
        }
        if let Some(pending) = &mut self.mapped_session {
            return pending.push(source, action).map(|()| {
                self.transport_changed();
            });
        }
        if self.output.is_some() {
            return self.studio_action(session, action);
        }
        if !allow_preparation || self.preparing || self.external_midi.enabled() {
            return Err("Start playback to launch a Session clip.".into());
        }
        let (route, negotiation) = self
            .mapped_output
            .as_ref()
            .ok_or("Connect an audio output before launching Session clips from a controller.")?
            .negotiate(self)?;
        self.prepare_open(
            ctx,
            session,
            self.hosted_plan(session)?,
            negotiation,
            route,
            None,
        )?;
        self.mapped_session = Some(Pending {
            graph,
            requests: vec![(source, action)],
        });
        Ok(())
    }

    pub(crate) fn cancel_mapped_session(&mut self) -> bool {
        if self.mapped_session.take().is_none() {
            return false;
        }
        // Opening the output for the Play button outlives the launches queued behind it.
        if self.output.is_none()
            && self.pending.as_ref().is_some_and(|job| {
                matches!(
                    job.destination,
                    GraphDestination::Open { start_at: None, .. }
                )
            })
        {
            self.pending = None;
            self.preparing = false;
            self.graph_target = None;
        }
        true
    }

    pub(crate) fn withdraw_mapped_slot(
        &mut self,
        source: Source,
        track: ndms_session::TrackId,
        scene: usize,
    ) -> bool {
        let Some(pending) = &mut self.mapped_session else {
            return false;
        };
        let before = pending.requests.len();
        pending.requests.retain(|&(owner, request)| {
            owner != source
                || matches!(request, ToggleSlot { .. })
                || launched_slot(request) != Some((track, scene))
        });
        let removed = pending.requests.len() != before;
        if pending.requests.is_empty() {
            self.cancel_mapped_session();
        }
        removed
    }

    pub(crate) fn retain_mapped_session_sources(&mut self, mut active: impl FnMut(Source) -> bool) {
        if let Some(pending) = &mut self.mapped_session {
            pending
                .requests
                .retain(|(source, _)| *source == Source::Screen || active(*source));
            if pending.requests.is_empty() {
                self.cancel_mapped_session();
            } else if self.external_midi.enabled() {
                self.keep_screen_session_launches();
            }
        }
    }

    pub(super) fn cancel_mapped_session_action(&mut self, action: StudioPlayback) -> bool {
        if matches!(action, StopAll | ReturnToArrangement) {
            return self.cancel_mapped_session();
        }
        let Some(pending) = &mut self.mapped_session else {
            return false;
        };
        let before = pending.requests.len();
        pending
            .requests
            .retain(|(_, request)| !match (action, *request) {
                (CancelScene(scene), LaunchScene(queued)) => scene == queued,
                (CancelSlot { track, scene }, request) => {
                    launched_slot(request) == Some((track, scene))
                }
                (StopSlot(track) | ReturnTrack(track), request) => {
                    launched_slot(request).is_some_and(|(queued, _)| queued == track)
                }
                _ => false,
            });
        let removed = pending.requests.len() != before;
        if pending.requests.is_empty() {
            self.cancel_mapped_session();
        }
        removed
    }

    pub(crate) fn flush_mapped_session(&mut self, session: &ProjectSession) -> Result<(), String> {
        if self.external_midi.enabled() {
            self.keep_screen_session_launches();
        }
        let Some(pending) = &self.mapped_session else {
            return Ok(());
        };
        if pending.graph != stamp(session) {
            self.cancel_mapped_session();
        } else if self.connecting_output() {
            return Ok(());
        } else if self
            .output
            .as_ref()
            .is_some_and(|output| output.status().needs_reconnect || !output.is_available())
        {
            self.cancel_mapped_session();
            return Err("The selected audio output is no longer available.".into());
        } else if self.studio_ready(session) {
            let pending = self
                .mapped_session
                .take()
                .expect("ready mapped Session launches");
            let mut result = Ok(());
            for (_, action) in pending.requests {
                if let Err(error) = self.studio_action(session, action) {
                    result = Err(error);
                }
            }
            return result;
        }
        Ok(())
    }
}

#[cfg(all(
    test,
    any(
        target_os = "linux",
        target_os = "macos",
        all(windows, target_pointer_width = "64")
    )
))]
mod tests {
    use super::*;
    use serde_json::json;
    use std::time::Instant;

    fn gamepad() -> Source {
        let mut input = ndms_io::gamepad::Gamepad::default();
        input.sample(
            &[ndms_io::gamepad::Sample {
                token: 1,
                name: c"Virtual",
                buttons: [false; 12],
                axes: [0.0; ndms_io::gamepad::AXES],
            }],
            1,
        );
        Source::Gamepad(input.poll().devices[0].id)
    }

    fn session() -> ProjectSession {
        let document = ProjectDocument::new();
        let mut manifest = document.manifest().clone();
        manifest["sceneCount"] = json!(2);
        manifest["session"] = json!({"launchQuant": 0.0});
        manifest["tracks"] = json!([{
            "name": "Test",
            "type": 1,
            "instrument": {"kind": 0},
            "sessionSlots": [
                {"scene": 0, "lengthBeats": 4.0, "launchMode": 1, "notes": []},
                {"scene": 1, "lengthBeats": 4.0, "launchMode": 3, "notes": []}
            ]
        }]);
        ProjectSession::new(document.with_manifest(manifest).unwrap())
    }

    fn until(
        playback: &mut Playback,
        ctx: &Context,
        session: &mut ProjectSession,
        mut condition: impl FnMut(&Playback, &[StudioPlayback]) -> bool,
    ) {
        let tempo = TempoMap::from_manifest(session.document().manifest()).unwrap();
        let end = Instant::now() + Duration::from_secs(3);
        let mut launches = Vec::new();
        loop {
            playback.tick(ctx, session, &tempo, 64.0, Default::default(), |action| {
                launches.push(action)
            });
            if condition(playback, &launches) {
                return;
            }
            assert!(
                Instant::now() < end,
                "software graph did not advance: {:?}",
                playback.error
            );
            std::thread::sleep(Duration::from_millis(1));
        }
    }

    fn reopen_with_software(ctx: &Context) -> (Playback, ProjectSession) {
        let mut first = session();
        let mut playback = Playback::default();
        playback.prepare_test_output(ctx, &first, None).unwrap();
        let graph = stamp(&first);
        until(&mut playback, ctx, &mut first, |state, _| {
            state
                .snapshot
                .is_some_and(|snapshot| snapshot.stamp == graph)
        });
        playback.replace_project();
        let reopened = ProjectSession::new(first.document().clone());
        assert!(!playback.has_graph());
        (playback, reopened)
    }

    #[test]
    fn cold_mapped_session_launch_waits_for_graph_then_submits_the_original_velocity() {
        let ctx = Context::default();
        let (mut playback, mut session) = reopen_with_software(&ctx);
        let track = session.track_id(0).unwrap();
        let launch = LaunchSlotWithVelocity {
            track,
            scene: 0,
            velocity: 19_271,
        };
        playback
            .mapped_session_action(&ctx, &session, Source::Midi, launch, true)
            .unwrap();
        assert!(playback.preparing);
        assert!(!playback.playing);

        playback
            .mapped_session_action(
                &ctx,
                &session,
                gamepad(),
                ReleaseSlot { track, scene: 0 },
                true,
            )
            .unwrap();
        let graph = stamp(&session);
        until(&mut playback, &ctx, &mut session, |state, receipts| {
            assert!(!state.playing);
            assert!(receipts.is_empty());
            state
                .snapshot
                .is_some_and(|snapshot| snapshot.stamp == graph)
        });

        playback.flush_mapped_session(&session).unwrap();
        until(&mut playback, &ctx, &mut session, |_, receipts| {
            receipts == [launch]
        });
        assert!(playback.playing);
        playback
            .mapped_session_action(
                &ctx,
                &session,
                Source::Midi,
                ReleaseSlot { track, scene: 0 },
                false,
            )
            .unwrap();
        until(&mut playback, &ctx, &mut session, |state, _| {
            state
                .slots
                .get(&0)
                .is_some_and(|slot| slot.active.is_none() && slot.pending.is_none())
        });
    }

    #[test]
    fn queued_cold_mapped_session_launches_withdraw_on_release_stop_route_loss_and_revision_change()
    {
        let ctx = Context::default();
        let (mut playback, mut session) = reopen_with_software(&ctx);
        let track = session.track_id(0).unwrap();
        let launch = LaunchSlotWithVelocity {
            track,
            scene: 1,
            velocity: u16::MAX,
        };
        let schedule = |playback: &mut Playback, session: &ProjectSession| {
            playback
                .mapped_session_action(&ctx, session, gamepad(), launch, true)
                .unwrap();
            assert!(playback.connecting_output());
        };

        schedule(&mut playback, &session);
        playback
            .mapped_session_action(
                &ctx,
                &session,
                gamepad(),
                ReleaseSlot { track, scene: 1 },
                true,
            )
            .unwrap();
        assert!(!playback.connecting_output());
        assert!(!playback.has_graph());

        schedule(&mut playback, &session);
        playback.studio_action(&session, StopAll).unwrap();
        assert!(!playback.connecting_output());

        schedule(&mut playback, &session);
        playback.retain_mapped_session_sources(|source| source == Source::Midi);
        assert!(!playback.connecting_output());

        schedule(&mut playback, &session);
        let graph = stamp(&session);
        until(&mut playback, &ctx, &mut session, |state, launches| {
            assert!(launches.is_empty());
            state
                .snapshot
                .is_some_and(|snapshot| snapshot.stamp == graph)
        });
        playback
            .mapped_session_action(
                &ctx,
                &session,
                gamepad(),
                ReleaseSlot { track, scene: 1 },
                false,
            )
            .unwrap();
        playback.flush_mapped_session(&session).unwrap();
        assert!(!playback.playing);
        playback.replace_project();

        schedule(&mut playback, &session);
        session
            .apply_manual(
                session.stamp(),
                &[ndms_session::Command::SetVolume { track, value: 0.75 }],
            )
            .unwrap();
        playback.update_graph(&ctx, &session);
        assert!(!playback.connecting_output());

        playback
            .mapped_session_action(&ctx, &session, gamepad(), LaunchScene(1), true)
            .unwrap();
        let graph = stamp(&session);
        until(&mut playback, &ctx, &mut session, |state, _| {
            state
                .snapshot
                .is_some_and(|snapshot| snapshot.stamp == graph)
        });
        playback.flush_mapped_session(&session).unwrap();
        until(&mut playback, &ctx, &mut session, |_, receipts| {
            receipts == [LaunchScene(1)]
        });
    }

    #[test]
    fn cold_mapped_session_never_chooses_an_unapproved_output_or_uses_a_denied_route() {
        let ctx = Context::default();
        let mut playback = Playback::default();
        let session = session();
        assert!(
            playback
                .mapped_session_action(&ctx, &session, Source::Midi, LaunchScene(0), true)
                .is_err()
        );
        assert!(!playback.connecting_output());

        let (mut playback, session) = reopen_with_software(&ctx);
        assert!(
            playback
                .mapped_session_action(&ctx, &session, Source::Midi, LaunchScene(0), false)
                .is_err()
        );
        assert!(!playback.connecting_output());
        playback.allow_external_midi(Some((session.stamp().generation, 99)));
        assert!(
            playback
                .mapped_session_action(&ctx, &session, Source::Midi, LaunchScene(0), true)
                .is_err()
        );
        assert!(!playback.connecting_output());
        assert!(!playback.has_graph());
    }
}
