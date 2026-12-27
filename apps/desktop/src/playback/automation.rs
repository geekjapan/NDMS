// SPDX-License-Identifier: AGPL-3.0-only

use ndms_mcp::ApprovedHostedAutomation;
use ndms_session::ProjectSession;

use super::Playback;

#[cfg(any(
    unix,
    all(windows, any(target_arch = "x86_64", target_arch = "aarch64"))
))]
use super::{HostedBinding, HostedEffect, HostedOwner, PluginInfo, resolve_consent, same_binary};

impl Playback {
    pub(crate) fn mcp_hosted_automation(
        &self,
        session: &ProjectSession,
    ) -> Vec<ApprovedHostedAutomation> {
        #[cfg(any(
            unix,
            all(windows, any(target_arch = "x86_64", target_arch = "aarch64"))
        ))]
        if self.snapshot.is_some_and(|snapshot| {
            snapshot.hosted_unavailable != 0 || snapshot.closed || snapshot.faulted
        }) {
            return Vec::new();
        }
        #[cfg(any(
            unix,
            all(windows, any(target_arch = "x86_64", target_arch = "aarch64"))
        ))]
        return self
            .hosted_workers
            .iter()
            .filter_map(|worker| {
                let binding = &worker.binding;
                let consent = self.hosted_permissions.iter().find(|consent| {
                    consent.owner == binding.owner
                        && consent.id == binding.id
                        && same_binary(consent.binary.as_ref(), binding.binary.as_ref())
                })?;
                let (_, _, device) = resolve_consent(session, consent)?;
                if device["bypassed"] == true
                    || device["state"].as_str() != binding.state.as_deref()
                {
                    return None;
                }
                worker.automation.clone()
            })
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
pub(super) fn approved_parameters(
    binding: &HostedBinding,
    info: &PluginInfo,
) -> Option<ApprovedHostedAutomation> {
    let slot = binding.slot?;
    if info.instrument || info.descriptor.id != binding.id || info.sample_rate.fract() != 0.0 {
        return None;
    }
    let effect = match binding.owner {
        HostedOwner::Track { device, .. } => HostedEffect::Track(device),
        HostedOwner::Master(_) => HostedEffect::Master(slot),
    };
    ApprovedHostedAutomation::new(
        effect,
        binding.id,
        info.descriptor.name.clone(),
        info.sample_rate as u32,
        info.parameter_timing == ndms_plugins::ParameterTiming::SampleOffset,
        info.parameters
            .iter()
            .filter(|parameter| {
                parameter.min.is_finite()
                    && parameter.min < parameter.max
                    && parameter.max.is_finite()
            })
            .map(|parameter| (parameter.id, parameter.name.clone()))
            .collect(),
    )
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
            ui.menu_button("Master plug-ins", |ui| {
                for (slot, plugin) in entries {
                    let active = self.hosted_permissions.iter().any(|consent| {
                        consent.owner == HostedOwner::Master(slot)
                            && consent.id == plugin
                            && resolve_consent(session, consent).is_some()
                    });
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
    ) -> Result<(), String> {
        if session.stamp() != stamp
            || session
                .hosted_effect(HostedEffect::Master(slot), plugin)
                .is_none()
        {
            return Err("The master effect changed before approval.".into());
        }
        let owner = HostedOwner::Master(slot);
        if !enabled {
            self.hosted_permissions
                .retain(|consent| consent.owner != owner);
            return Ok(());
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
                    change: crate::playback::GraphChange::Replace,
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
        assert!(matches!(plan.inserts[0].owner, HostedOwner::Master(0)));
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
}
