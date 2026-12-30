// SPDX-License-Identifier: AGPL-3.0-only

use crate::settings::loc;
use ndms_mcp::ApprovedHostedAutomation;
use ndms_session::{DeviceId, PluginId, ProjectSession, TrackId};

use super::Playback;

#[cfg(any(
    unix,
    all(windows, any(target_arch = "x86_64", target_arch = "aarch64"))
))]
use super::{HostedBinding, HostedEffect, HostedOwner, PluginInfo, resolve_consent, same_binary};

#[derive(Clone)]
pub(crate) enum HostedAutomation {
    Effect(ApprovedHostedAutomation),
    Instrument {
        device: DeviceId,
        plugin: PluginId,
        name: String,
        sample_rate: u32,
        sample_offsets: bool,
        parameters: std::sync::Arc<[(u32, String)]>,
    },
}

impl HostedAutomation {
    pub(crate) fn matches(
        &self,
        session: &ProjectSession,
        owner: Option<TrackId>,
        slot: i64,
    ) -> bool {
        match self {
            Self::Effect(effect) => {
                usize::try_from(slot).is_ok_and(|slot| effect.matches(session, owner, slot))
            }
            Self::Instrument { device, plugin, .. } => {
                slot == -1
                    && owner
                        .and_then(|track| session.hosted_device(track, *device, *plugin))
                        .is_some_and(|(index, node)| index.is_none() && node["bypassed"] != true)
            }
        }
    }

    pub(crate) fn name(&self) -> &str {
        match self {
            Self::Effect(effect) => effect.name(),
            Self::Instrument { name, .. } => name,
        }
    }

    pub(crate) fn parameters(&self) -> &[(u32, String)] {
        match self {
            Self::Effect(effect) => effect.parameters(),
            Self::Instrument { parameters, .. } => parameters,
        }
    }

    pub(crate) fn accepts(
        &self,
        preview: &ndms_session::EditPreview,
        track: Option<usize>,
        slot: i64,
    ) -> bool {
        match self {
            Self::Effect(effect) => usize::try_from(slot)
                .is_ok_and(|slot| effect.validate(preview, track, slot).is_ok()),
            Self::Instrument {
                plugin,
                sample_rate,
                sample_offsets,
                parameters,
                ..
            } => ndms_session::validate_hosted_automation(
                preview.document(),
                track,
                None,
                *plugin,
                *sample_rate,
                *sample_offsets,
                |id| parameters.iter().any(|p| p.0 == id),
            )
            .is_ok(),
        }
    }
}

impl Playback {
    pub(crate) fn apply_effect_parameter_previews(
        &mut self,
        session: &ProjectSession,
        touches: &[ndms_engine::EffectTouch],
    ) {
        if let Some(output) = &mut self.output {
            let control = output.control();
            // A committed gesture can keep sounding on the old graph until its edit arrives.
            if !control.preview_effect_parameters(super::stamp(session), touches)
                && self.pending.is_none()
            {
                control.clear_effect_parameter_previews();
            }
        }
    }

    pub(crate) fn mcp_hosted_automation(
        &self,
        session: &ProjectSession,
    ) -> Vec<ApprovedHostedAutomation> {
        self.hosted_automation(session)
            .into_iter()
            .filter_map(|item| match item {
                HostedAutomation::Effect(effect) => Some(effect),
                HostedAutomation::Instrument {
                    device,
                    plugin,
                    name,
                    sample_rate,
                    sample_offsets,
                    parameters,
                } => ApprovedHostedAutomation::new_instrument(
                    device,
                    plugin,
                    name,
                    sample_rate,
                    sample_offsets,
                    parameters.to_vec(),
                ),
            })
            .collect()
    }

    pub(crate) fn hosted_automation(&self, session: &ProjectSession) -> Vec<HostedAutomation> {
        #[cfg(any(
            unix,
            all(windows, any(target_arch = "x86_64", target_arch = "aarch64"))
        ))]
        // A different insert can still be loading or have failed into bypass.
        if !self.installed_hosted_workers_ready(session) {
            return Vec::new();
        }
        #[cfg(any(
            unix,
            all(windows, any(target_arch = "x86_64", target_arch = "aarch64"))
        ))]
        return self
            .hosted_workers
            .iter()
            .filter(|worker| self.plays_saved_state(session, &worker.binding))
            .filter_map(|worker| worker.automation.clone())
            .collect();
        #[cfg(not(any(
            unix,
            all(windows, any(target_arch = "x86_64", target_arch = "aarch64"))
        )))]
        {
            let _ = session;
            Vec::new()
        }
    }
}

#[cfg(any(
    unix,
    all(windows, any(target_arch = "x86_64", target_arch = "aarch64"))
))]
impl Playback {
    /// Whether the device is still approved, enabled and playing the state in the project.
    pub(super) fn plays_saved_state(
        &self,
        session: &ProjectSession,
        binding: &HostedBinding,
    ) -> bool {
        self.hosted_permissions
            .iter()
            .find(|consent| {
                consent.owner == binding.owner
                    && consent.id == binding.id
                    && same_binary(consent.binary.as_ref(), binding.binary.as_ref())
            })
            .and_then(|consent| resolve_consent(session, consent))
            .is_some_and(|target| match target {
                super::HostedTarget::Insert { effect, .. } => {
                    effect["bypassed"] != true
                        && effect["state"].as_str() == binding.state.as_deref()
                }
                super::HostedTarget::Rack(leaf) => {
                    !leaf.bypassed
                        && (binding.rack.as_ref())
                            .is_some_and(|playing| playing.state == leaf.state)
                }
            })
    }
}

#[cfg(any(
    unix,
    all(windows, any(target_arch = "x86_64", target_arch = "aarch64"))
))]
pub(super) fn approved_parameters(
    binding: &HostedBinding,
    info: &PluginInfo,
) -> Option<HostedAutomation> {
    if info.instrument != binding.slot.is_none()
        || info.descriptor.id != binding.id
        || info.sample_rate.fract() != 0.0
    {
        return None;
    }
    let name = info.descriptor.name.clone();
    let sample_rate = info.sample_rate as u32;
    let sample_offsets = info.parameter_timing == ndms_plugins::ParameterTiming::SampleOffset;
    let parameters: Vec<_> = info
        .parameters
        .iter()
        .filter(|p| p.min.is_finite() && p.min < p.max && p.max.is_finite())
        .map(|p| (p.id, p.name.clone()))
        .collect();
    let effect = match binding.owner {
        HostedOwner::Track { device, .. } if info.instrument => {
            let mut seen = std::collections::HashSet::new();
            if sample_rate == 0
                || parameters.is_empty()
                || !info.parameters.iter().all(|p| seen.insert(p.id))
            {
                return None;
            }
            return Some(HostedAutomation::Instrument {
                device,
                plugin: binding.id,
                name,
                sample_rate,
                sample_offsets,
                parameters: parameters.into(),
            });
        }
        HostedOwner::Track { device, .. } => HostedEffect::Track(device),
        HostedOwner::Master(_) => HostedEffect::Master(binding.slot?),
        HostedOwner::Rack { .. } => return None,
    };
    ApprovedHostedAutomation::new(
        effect,
        binding.id,
        name,
        sample_rate,
        sample_offsets,
        parameters,
    )
    .map(HostedAutomation::Effect)
}

impl Playback {
    pub(crate) fn show_master_hosted(
        &self,
        ui: &mut eframe::egui::Ui,
        editor: &crate::devices_editor::DeviceEditor,
        session: &ProjectSession,
        actions: &mut Vec<crate::Action>,
    ) {
        #[cfg(any(
            target_os = "macos",
            all(
                any(windows, target_os = "linux"),
                any(target_arch = "x86_64", target_arch = "aarch64")
            )
        ))]
        {
            let entries: Vec<_> =
                crate::song::array(&session.document().manifest()["master"]["devices"])
                    .iter()
                    .enumerate()
                    .filter_map(|(slot, node)| {
                        let plugin = node["pluginId"].as_str()?.parse().ok()?;
                        session.hosted_effect(HostedEffect::Master(slot), plugin)?;
                        Some((slot, plugin))
                    })
                    .collect();
            if entries.is_empty() {
                return;
            }
            ui.menu_button(loc("Master plug-ins"), |ui| {
                for (slot, plugin) in entries {
                    let active = self.hosted_permissions.iter().any(|consent| {
                        Some(consent.owner)
                            == session
                                .master_audio_device_id(slot)
                                .map(HostedOwner::Master)
                            && consent.id == plugin
                            && resolve_consent(session, consent).is_some()
                    });
                    if let Some(status) = self.hosted_loads.master_status(session, slot, plugin) {
                        ui.label(format!("{}. {plugin}", slot + 1));
                        if let Some(action) = status.show(ui, false) {
                            actions.push(crate::Action::MasterHostedLoad {
                                stamp: session.stamp(),
                                slot,
                                plugin,
                                action,
                            });
                            ui.close();
                        }
                    }
                    let approved = editor.master_effect_approval(plugin).is_some();
                    let verb = if active { "Revoke" } else { "Allow" };
                    let response = ui.add_enabled(
                        active || approved,
                        eframe::egui::Button::new(format!(
                            "{verb} processing for {}. {plugin}",
                            slot + 1
                        )),
                    );
                    if response.clicked() {
                        actions.push(crate::Action::MasterHostedApproval {
                            stamp: session.stamp(),
                            slot,
                            plugin,
                            enabled: !active,
                        });
                        ui.close();
                    }
                }
            });
        }
        #[cfg(not(any(
            target_os = "macos",
            all(
                any(windows, target_os = "linux"),
                any(target_arch = "x86_64", target_arch = "aarch64")
            )
        )))]
        let _ = (ui, editor, session, actions);
    }
}

#[cfg(any(
    target_os = "macos",
    all(
        any(windows, target_os = "linux"),
        any(target_arch = "x86_64", target_arch = "aarch64")
    )
))]
impl Playback {
    pub(crate) fn set_master_hosted(
        &mut self,
        session: &ProjectSession,
        stamp: ndms_session::Stamp,
        slot: usize,
        plugin: ndms_session::PluginId,
        binary: Option<Option<ndms_plugins::ApprovedBinary>>,
        enabled: bool,
    ) -> Result<bool, String> {
        if session.stamp() != stamp
            || session
                .hosted_effect(HostedEffect::Master(slot), plugin)
                .is_none()
        {
            return Err("The master effect changed before approval.".into());
        }
        let device = session
            .master_audio_device_id(slot)
            .ok_or("The master effect changed before approval.")?;
        let owner = HostedOwner::Master(device);
        if !enabled {
            return Ok(self.revoke_hosted_owner(session, owner));
        }
        let binary = binary.ok_or("This master effect needs approval for its exact binary.")?;
        if plugin.binary_format() != binary.as_ref().map(ndms_plugins::ApprovedBinary::format) {
            return Err(
                "This master effect needs approval for an exact binary of its format.".into(),
            );
        }
        self.install_hosted_consent(
            session,
            super::Consent {
                owner,
                id: plugin,
                generation: stamp.generation,
                binary,
            },
        )
        .map(|()| false)
    }

    pub(crate) fn revoke_track_hosted(
        &mut self,
        session: &ProjectSession,
        approval: &crate::devices_editor::HostedApproval,
    ) -> bool {
        let owner = HostedOwner::Track {
            track: approval.track,
            device: approval.device,
        };
        session.stamp() == approval.stamp
            && self.hosted_permissions.iter().any(|consent| {
                consent.owner == owner
                    && consent.id == approval.plugin_id
                    && same_binary(consent.binary.as_ref(), approval.binary.as_ref())
            })
            && self.revoke_hosted_owner(session, owner)
    }

    pub(crate) fn revoke_changed_hosted(
        &mut self,
        session: &ProjectSession,
        editor: &crate::devices_editor::DeviceEditor,
    ) -> Option<bool> {
        let changed: Vec<_> = self
            .hosted_permissions
            .iter()
            .filter_map(|consent| {
                let binary = consent.binary.as_ref()?;
                let instrument = match resolve_consent(session, consent)? {
                    super::HostedTarget::Insert { slot, .. } => slot.is_none(),
                    super::HostedTarget::Rack(leaf) => leaf.address.slot.is_none(),
                };
                let current = editor
                    .rack_plugin_approval(consent.id, instrument)
                    .flatten();
                (!same_binary(Some(binary), current.as_ref())).then_some(consent.owner)
            })
            .collect();
        if changed.is_empty() {
            return None;
        }
        let mut released = false;
        for owner in changed {
            released |= self.revoke_hosted_owner(session, owner);
        }
        Some(released)
    }

    pub(super) fn revoke_hosted_owner(
        &mut self,
        session: &ProjectSession,
        owner: HostedOwner,
    ) -> bool {
        let Some(index) = self
            .hosted_permissions
            .iter()
            .position(|consent| consent.owner == owner)
        else {
            return false;
        };
        self.hosted_permissions.remove(index);
        self.hosted_loads.revoke(owner);
        if self.output.is_none() && self.pending.is_none() {
            return false;
        }

        // An unchanged project stamp cannot supersede a live graph or an already queued attach.
        let route = match (&self.output, &self.pending) {
            (
                None,
                Some(super::GraphRequest {
                    destination: super::GraphDestination::Open { route, .. },
                    ..
                }),
            ) => route.clone(),
            _ => self.route.clone(),
        };
        if let Ok(tempo) = session.playback_tempo() {
            self.pause(&tempo);
        }
        let mapped_output = self.mapped_output.take();
        self.release_output();
        self.mapped_output = mapped_output;
        self.route = route;
        self.hosted_loads.refresh = !self.hosted_permissions.is_empty();
        true
    }
}

#[cfg(test)]
mod tests {
    #[cfg(target_os = "macos")]
    use super::{HostedOwner, Playback, ProjectSession};
    use crate::{Action, Desktop, Workspace};
    use ndms_project::ProjectDocument;
    use ndms_session::Command;
    use serde_json::json;

    #[test]
    fn desktop_automation_controls_drive_the_prepared_graph() {
        let document = ProjectDocument::new()
            .with_manifest(json!({
                "formatVersion":39,"transport":{"bpm":120},
                "tracks":[{"type":1,"instrument":{"kind":0},"volume":0.5,
                    "automation":[{"target":0,"points":[{"beat":0.0,"value":0.0}]}],
                    "midiClips":[{"startBeat":0,"lengthBeats":1,"notes":[
                        {"pitch":60,"start":0,"length":1,"velocity":0.75}
                    ]}]
                }]
            }))
            .unwrap();
        let ctx = eframe::egui::Context::default();
        let mut desktop = Desktop::initialize(&ctx, vec![], None, None, Default::default());
        desktop.workspace = Some(Workspace::new(document, &ctx, false));
        let track = desktop
            .workspace
            .as_ref()
            .unwrap()
            .session
            .track_id(0)
            .unwrap();
        let render = |desktop: &Desktop| {
            let session = &desktop.workspace.as_ref().unwrap().session;
            let job = super::super::prepare_graph(
                &ctx,
                session,
                desktop.playback.hosted_plan(session).unwrap(),
                48_000,
                None,
                Vec::new(),
                super::super::GraphDestination::Publish {
                    beat: 0.0,
                    change: crate::playback::GraphChange::Edit,
                },
            )
            .unwrap();
            let (_, result) = job
                .result
                .recv_timeout(std::time::Duration::from_secs(3))
                .unwrap();
            let (mut graph, _) = result.unwrap();
            let mut frames = [[0.0; 2]; 512];
            graph.renderer.process(&mut frames);
            frames
                .iter()
                .flatten()
                .map(|sample| sample.abs())
                .fold(0.0_f32, f32::max)
        };
        assert_eq!(render(&desktop), 0.0);
        desktop.dispatch(
            Action::Commands(vec![Command::SetVolume { track, value: 1.0 }]),
            &ctx,
        );
        assert!(render(&desktop) > 0.01);
        assert!(
            desktop
                .workspace
                .as_ref()
                .unwrap()
                .session
                .has_automation_overrides()
        );
        desktop.dispatch(Action::ReenableAutomation, &ctx);
        assert_eq!(render(&desktop), 0.0);
        assert!(
            !desktop
                .workspace
                .as_ref()
                .unwrap()
                .session
                .has_automation_overrides()
        );
    }

    #[cfg(any(
        target_os = "linux",
        target_os = "macos",
        all(windows, target_pointer_width = "64")
    ))]
    #[test]
    fn f1022_controller_utility_gain_is_audible_before_stop_and_clears_on_seek() {
        use std::time::{Duration, Instant};

        let ctx = eframe::egui::Context::default();
        let doc = ProjectDocument::new()
            .with_manifest(json!({
                "formatVersion": 39, "transport": {"bpm": 120},
                "tracks": [{
                    "type": 1, "instrument": {"kind": 0},
                    "devices": [{"builtinKind": 4}],
                    "midiClips": [{"startBeat": 0, "lengthBeats": 24, "notes": [
                        {"pitch": 60, "start": 0, "length": 24, "velocity": 0.75}
                    ]}]
                }]
            }))
            .unwrap();
        let before = doc.manifest().clone();
        let mut app = Desktop::empty(None, vec![]);
        app.workspace = Some(Workspace::new(doc, &ctx, false));
        let session = &app.workspace.as_ref().unwrap().session;
        let device = session
            .device_id_at_track_index(0, ndms_session::DeviceKind::Audio, 0)
            .unwrap();
        app.playback
            .prepare_test_output(&ctx, session, Some(8.0))
            .unwrap();

        use super::super::{stamp, tempo_recording_tests::await_clock};
        await_clock(&mut app, &ctx, |state| state.playing);
        assert!(app.playback.beat >= 8.0);
        let measure = |app: &mut Desktop| {
            let mut capture = app
                .playback
                .capture_test_master(&app.workspace.as_ref().unwrap().session);
            let mut frames = [[0.0; 2]; 8192];
            let deadline = Instant::now() + Duration::from_secs(3);
            while capture.available_frames() < frames.len() {
                assert_eq!(capture.fault(), None);
                assert!(
                    Instant::now() < deadline,
                    "silent graph did not render to the master"
                );
                std::thread::sleep(Duration::from_millis(1));
            }
            capture.seal();
            assert_eq!(capture.read(&mut frames), frames.len());
            frames[6144..]
                .iter()
                .flatten()
                .map(|sample| sample.abs())
                .fold(0.0_f32, f32::max)
        };
        let original = measure(&mut app);
        assert!(original > 1e-3);
        app.dispatch(Action::ToggleTempoRecording, &ctx);
        app.dispatch(
            Action::ControllerCommands(vec![Command::SetDeviceParameter {
                device,
                index: 0,
                value: -24.0,
            }]),
            &ctx,
        );
        let session = &app.workspace.as_ref().unwrap().session;
        assert_eq!(session.document().manifest(), &before);
        assert!(!session.can_undo());
        app.playback.apply_effect_parameter_previews(
            session,
            &app.parameter_recording.effect_previews(session),
        );
        let quiet = measure(&mut app);
        assert!(
            quiet > 0.0 && quiet < original * 0.1,
            "{original} -> {quiet}"
        );

        app.dispatch(Action::Seek(1.0), &ctx);
        let session = &app.workspace.as_ref().unwrap().session;
        assert!(session.can_undo());
        assert_eq!(
            session.document().manifest()["tracks"][0]["automation"][0]["points"][1]["value"],
            -24.0
        );
        let target = stamp(session);
        await_clock(&mut app, &ctx, |state| {
            state.playing && state.stamp == target
        });
        let restored = measure(&mut app);
        assert!(restored > quiet * 10.0, "{quiet} -> {restored}");
        app.dispatch(Action::Undo, &ctx);
        let session = &app.workspace.as_ref().unwrap().session;
        assert_eq!(session.document().manifest(), &before);
        assert!(!session.can_undo());
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn master_revoke_releases_the_same_revision_output_and_pending_graph() {
        use super::super::{
            GraphDestination, GraphRequest, OutputRoute, PreparedGraph,
            tempo_recording_tests::await_clock,
        };
        use std::time::{Duration, Instant};

        let ctx = eframe::egui::Context::default();
        let plugin = ndms_session::PluginId::AppleLowPass;
        let document = ProjectDocument::new()
            .with_manifest(json!({
                "formatVersion":39,"master":{"devices":[{"builtinKind":-1,"pluginId":plugin}]}
            }))
            .unwrap();

        for installed in [false, true] {
            let mut app = Desktop::empty(None, Vec::new());
            app.workspace = Some(Workspace::new(document.clone(), &ctx, false));
            app.dispatch(
                Action::Recording(crate::record::RecordingAction::Toggle),
                &ctx,
            );
            assert!(app.tempo_recording.transport_armed);
            let workspace = app.workspace.as_ref().unwrap();
            let session = &workspace.session;
            let stamp = session.stamp();
            app.playback
                .set_master_hosted(session, stamp, 0, plugin, Some(None), true)
                .unwrap();
            let route = OutputRoute {
                settings: ndms_io::OutputSettings {
                    sample_rate: Some(48_000),
                    ..Default::default()
                },
                ..Default::default()
            };
            let target = super::super::stamp(session);
            let negotiation = ndms_io::Output::negotiate_silent();
            let renderer =
                || ndms_engine::Renderer::prepare(&ProjectDocument::new(), 48_000).unwrap();
            app.playback.graph_target = Some(target);
            if installed {
                app.playback.output = Some(negotiation.open_prepared(renderer(), target).unwrap());
                app.playback.route = route.clone();
                let control = app.playback.output.as_mut().unwrap().control();
                let request = control.request_hosted_attach(target).unwrap();
                control.publish_hosted_attach(request, renderer()).unwrap();
                app.playback.start_playing(&workspace.song.tempo, 2.0);
                await_clock(&mut app, &ctx, |state| {
                    state.playing && state.session_beat >= 2.0
                });
            } else {
                let (sender, result) = std::sync::mpsc::channel();
                sender
                    .send((
                        target,
                        Ok((
                            PreparedGraph {
                                renderer: renderer(),
                                workers: Vec::new(),
                            },
                            None,
                        )),
                    ))
                    .unwrap();
                app.playback.pending = Some(GraphRequest {
                    result,
                    mosaic: Default::default(),
                    target,
                    destination: GraphDestination::Open {
                        negotiation: Box::new(negotiation),
                        route: route.clone(),
                        start_at: Some(2.0),
                    },
                    source: std::sync::Arc::new(super::super::GraphSource::new(
                        session,
                        ProjectDocument::new(),
                    )),
                    hosted_attach: None,
                    _cancel: super::super::CancelPreparation(Default::default()),
                });
                app.playback.preparing = true;
            }

            app.dispatch(
                Action::MasterHostedApproval {
                    stamp,
                    slot: 0,
                    plugin,
                    enabled: false,
                },
                &ctx,
            );

            let session = &app.workspace.as_ref().unwrap().session;
            assert_eq!(session.stamp(), stamp);
            assert_eq!(session.document().manifest(), document.manifest());
            assert!(!app.playback.hosted_plan(session).unwrap().is_active());
            assert!(!app.playback.playing);
            assert!(!app.tempo_recording.write_armed());
            assert!(app.playback.output.is_none());
            assert!(app.playback.pending.is_none());
            assert!(app.playback.route == route);
            if installed {
                assert!(app.playback.beat >= 2.0);
            }
            assert!(app.notice.as_ref().unwrap().message.contains("revoked"));

            app.playback
                .prepare_test_output(&ctx, session, Some(2.0))
                .unwrap();
            let tempo = &app.workspace.as_ref().unwrap().song.tempo;
            let deadline = Instant::now() + Duration::from_secs(3);
            while app.playback.connecting_output() {
                app.playback.poll_graph(&ctx, session, tempo, false);
                assert!(Instant::now() < deadline);
                std::thread::sleep(Duration::from_millis(1));
            }
            assert!(app.playback.output.is_none());
            assert!(
                app.playback
                    .error
                    .as_deref()
                    .unwrap()
                    .contains("hosted effect")
            );
        }
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn desktop_automation_controls_require_an_exact_local_master_approval() {
        let plugin = ndms_session::PluginId::AppleLowPass;
        let mut session = ProjectSession::new(
            ProjectDocument::new()
                .with_manifest(json!({
                    "formatVersion":39,"master":{"devices":[{"builtinKind":-1,"pluginId":plugin}]},
                }))
                .unwrap(),
        );
        let mut playback = Playback::default();
        let stamp = session.stamp();
        assert!(
            playback
                .set_master_hosted(&session, stamp, 0, plugin, None, true)
                .is_err()
        );
        assert!(
            playback
                .set_master_hosted(&session, stamp, 1, plugin, Some(None), true)
                .is_err()
        );
        assert!(!playback.hosted_plan(&session).unwrap().is_active());
        playback
            .set_master_hosted(&session, stamp, 0, plugin, Some(None), true)
            .unwrap();
        let plan = playback.hosted_plan(&session).unwrap();
        assert_eq!(plan.inserts[0].track, None);
        assert_eq!(plan.inserts[0].slot, Some(0));
        assert!(
            matches!(plan.inserts[0].owner, HostedOwner::Master(id) if Some(id) == session.master_audio_device_id(0))
        );
        assert!(playback.mcp_hosted_automation(&session).is_empty());
        playback
            .set_master_hosted(&session, stamp, 0, plugin, None, false)
            .unwrap();
        assert!(!playback.hosted_plan(&session).unwrap().is_active());
        session.replace(ProjectDocument::new());
        assert!(
            playback
                .set_master_hosted(&session, stamp, 0, plugin, Some(None), true)
                .is_err()
        );
    }

    #[cfg(target_os = "linux")]
    #[test]
    #[ignore = "requires self-built VST3 note and gain fixtures and the sibling host"]
    fn f0988_vst3_instrument_curve_and_master_gain_match_in_playback_and_export() {
        use super::{Playback, PluginId, ProjectSession};
        use ndms_plugins::{BinaryFormat, StagedBinary};
        use ndms_session::{AutomationPoint, AutomationTarget, DeviceKind};
        use std::{path::Path, sync::atomic::AtomicBool, time::Duration};

        let approved = |key| {
            let path = std::env::var_os(key).unwrap();
            StagedBinary::stage(BinaryFormat::Vst3, Path::new(&path))
                .unwrap()
                .approve()
        };
        let note = PluginId::Vst3(*b"NDMSTESTNOTEV3T1");
        let gain = PluginId::Vst3(*b"NDMSTESTGAINV3T1");
        let doc = ProjectDocument::new().with_manifest(json!({
            "formatVersion":39, "transport":{"bpm":120},
            "tracks":[{"type":1, "volume":1.0, "pan":0.0, "instrument":{"kind":-1,"pluginId":note},
                "midiClips":[{"startBeat":0,"lengthBeats":1,"notes":[
                    {"pitch":60,"start":0,"length":1,"velocity":1.0}
                ]}]
            }],
            "master":{"devices":[{"builtinKind":-1,"pluginId":gain}]}
        })).unwrap();
        let mut session = ProjectSession::new(doc);
        let track = session.track_id(0).unwrap();
        let device = session.device_id(track, DeviceKind::Instrument, 0).unwrap();
        let master = session.master_audio_device_id(0).unwrap();
        let mut playback = Playback::default();
        playback
            .approve_hosted(
                &session,
                crate::devices_editor::HostedApproval {
                    stamp: session.stamp(),
                    track,
                    device,
                    plugin_id: note,
                    binary: Some(approved("NDMS_TEST_VST3_INSTRUMENT")),
                },
            )
            .unwrap();
        playback
            .set_master_hosted(
                &session,
                session.stamp(),
                0,
                gain,
                Some(Some(approved("NDMS_TEST_VST3_FIXTURE"))),
                true,
            )
            .unwrap();
        let set = |device, plugin, frame, value, curve| Command::SetAutomationPoint {
            target: AutomationTarget::HostedDevice {
                device,
                plugin,
                parameter: 0,
            },
            beat: f64::from(frame) / 24_000.,
            point: Some(AutomationPoint { value, curve }),
        };
        session
            .apply(
                session.stamp(),
                &[
                    set(device, note, 0, 0.25, 0.5),
                    set(device, note, 256, 0.75, 0.),
                    set(master, gain, 0, 1., 0.),
                ],
            )
            .unwrap();
        let cancel = std::sync::Arc::new(AtomicBool::new(false));
        let render = |session: &ProjectSession| {
            let plan = playback.hosted_plan(session).unwrap();
            let mut offline = plan
                .prepare_offline(session.document(), 48_000, &cancel)
                .unwrap();
            let mut main = [[0.; 2]; 512];
            let mut tap = [[0.; 2]; 512];
            offline.process_track_tap(&mut main, 0, &mut tap).unwrap();
            (main, tap)
        };
        let (unity, tap) = render(&session);
        // Nota ea4778c2 AutomationLane::valueAt at 120 BPM and 48 kHz, after one worker block.
        for (frame, value) in [
            (0, 0.25),
            (64, 0.5719571),
            (128, 0.6903985),
            (192, 0.7339707),
            (256, 0.75),
        ] {
            assert!(
                (tap[64 + frame][0] - value).abs() < 1e-6,
                "{frame} {:?}",
                tap[64 + frame]
            );
        }
        assert!(unity[400][0] > 0.);
        session
            .apply(session.stamp(), &[set(master, gain, 0, 0.25, 0.)])
            .unwrap();
        let (main, unchanged) = render(&session);
        assert_eq!(unchanged, tap);
        for (a, b) in unity.iter().zip(main) {
            assert_eq!(b, a.map(|sample| sample * 0.25));
        }
        let plan = playback.hosted_plan(&session).unwrap();
        let mut graph = plan
            .prepare_live(session.document(), 48_000, Some(64), Vec::new(), &cancel)
            .unwrap();
        graph
            .renderer
            .wait_for_hosted_replies(Duration::from_secs(5));
        let mut live = [[0.; 2]; 512];
        for block in live.chunks_mut(64) {
            graph.renderer.process(block);
        }
        assert_eq!(graph.renderer.hosted_telemetry().underruns, 0);
        for (frame, (actual, expected)) in live.iter().zip(main).enumerate() {
            assert_eq!(*actual, expected, "sample {frame}");
        }
    }
}
