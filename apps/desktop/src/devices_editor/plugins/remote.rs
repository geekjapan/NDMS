// SPDX-License-Identifier: AGPL-3.0-only
//! A phone reads and turns the loaded plug-in through the same approved editor as the
//! hardware knobs. It never loads or approves one.

use std::collections::HashMap;

use eframe::egui::Context;
use ndms_remote::{ControlBinding, PhoneMove};
use ndms_session::{DeviceId, ProjectSession};

use super::hosted;
use crate::{
    connections::{LoadedParameter, LoadedPlugin},
    devices_editor::DeviceEditor,
};

impl DeviceEditor {
    pub(crate) fn remote_plugin(&self, session: &ProjectSession) -> Option<LoadedPlugin> {
        let surface = self.hosted_midi_surface(session)?;
        if surface.info.descriptor.id != surface.device.plugin {
            return None;
        }
        let parameters = &surface.info.parameters;
        let mut uses = HashMap::<u32, usize>::with_capacity(parameters.len());
        for parameter in parameters {
            *uses.entry(parameter.id).or_default() += 1;
        }
        Some(LoadedPlugin {
            device: surface.device.id,
            parameters: parameters
                .iter()
                .filter(|parameter| hosted::writable(parameter) && uses[&parameter.id] == 1)
                .map(|parameter| LoadedParameter {
                    id: parameter.id,
                    name: parameter.name.clone(),
                    reading: surface.normalized(parameter).map(|value| {
                        let reading = surface.readings.get(&parameter.id);
                        let text = reading.and_then(|reading| reading.as_ref()?.text.clone());
                        (value, text)
                    }),
                })
                .collect(),
        })
    }

    /// Keep these values fresh while their page is open on a phone.
    pub(crate) fn watch_remote_plugin(
        &mut self,
        session: &ProjectSession,
        watched: &[(DeviceId, u32)],
    ) {
        let Some(device) = self
            .hosted_midi_surface(session)
            .map(|surface| surface.device.id)
        else {
            return;
        };
        let ids: Vec<_> = watched
            .iter()
            .filter(|(id, _)| *id == device)
            .map(|(_, parameter)| *parameter)
            .collect();
        if let Some(editor) = &mut self.plugins.editor {
            editor.parameters.read_for_phone(ids, &editor.request);
        }
    }

    pub(crate) fn turn_remote_plugin(
        &mut self,
        ctx: &Context,
        session: &ProjectSession,
        moves: &[PhoneMove],
    ) {
        let Some(open) = self
            .hosted_midi_surface(session)
            .map(|surface| surface.device)
        else {
            return;
        };
        let edits: Vec<_> = moves
            .iter()
            .filter_map(|step| match step.default {
                Some(ControlBinding::HostedParameter { device, parameter })
                    if device == open.id =>
                {
                    Some(hosted::Edit {
                        address: hosted::Address {
                            device: open,
                            parameter,
                        },
                        normalized: step.value,
                    })
                }
                _ => None,
            })
            .collect();
        if !edits.is_empty() {
            self.stage_hosted_midi(ctx, session, edits);
        }
    }
}

#[cfg(test)]
mod tests {
    use std::sync::mpsc::{self, Receiver, SyncSender};

    use ndms_plugins::{ParameterInfo, ParameterTiming, PluginDescriptor, PluginInfo};
    use ndms_session::{Command, DeviceKind, LaunchSource};

    use super::super::{
        APPROVED, ActiveEditor, HostCommand, HostEvent, POLL, ParameterCard, ParameterReading,
        Phase, SavedState, Target,
    };
    use super::*;

    /// A track with two plug-ins. Only the first has its approved editor loaded.
    struct Rig {
        ctx: Context,
        session: ProjectSession,
        editor: DeviceEditor,
        device: DeviceId,
        requests: Receiver<HostCommand>,
        events: SyncSender<HostEvent>,
    }

    fn rig() -> Rig {
        let mut session = ProjectSession::new(crate::project_template::new());
        let track = session.track_id(1).unwrap();
        let insert = |index| Command::InsertHostedPlugin {
            track,
            index,
            plugin_id: APPROVED,
        };
        session
            .apply(session.stamp(), &[insert(0), insert(1)])
            .unwrap();
        let device = session.device_id(track, DeviceKind::Audio, 0).unwrap();
        let (request, requests) = mpsc::sync_channel(1);
        let (events, receiver) = mpsc::sync_channel(16);
        let mut editor = DeviceEditor::default();
        editor.plugins.editor = Some(ActiveEditor {
            target: Target {
                track,
                device,
                generation: session.stamp().generation,
                saved: SavedState::Insert(None),
                plugin: APPROVED,
                binary: None,
            },
            request,
            events: receiver,
            phase: Phase::EditorOpen,
            preparation: None,
            capture: None,
            snapshot: None,
            mcp: None,
            parameters: ParameterCard::default(),
            claims: Vec::new(),
            claim_version: 0,
            keys: Vec::new(),
            follow: Default::default(),
        });
        Rig {
            ctx: Context::default(),
            session,
            editor,
            device,
            requests,
            events,
        }
    }

    impl Rig {
        fn hear(&mut self, event: HostEvent) {
            self.events.send(event).unwrap();
            self.editor.poll_plugin(&self.ctx, Some(&self.session));
        }

        fn turn(&mut self, device: DeviceId, value: f64) {
            let step = PhoneMove {
                source: LaunchSource::Phone {
                    number: 1,
                    scope: None,
                },
                value,
                default: Some(ControlBinding::HostedParameter {
                    device,
                    parameter: 7,
                }),
            };
            self.editor
                .turn_remote_plugin(&self.ctx, &self.session, &[step]);
        }
    }

    fn parameters(ranges: &[(u32, f32, f32)]) -> HostEvent {
        let parameters = ranges
            .iter()
            .map(|&(id, min, max)| ParameterInfo {
                id,
                name: format!("Band {id}"),
                min,
                max,
                default: min,
            })
            .collect();
        HostEvent::Info {
            parameter_only: false,
            info: PluginInfo {
                descriptor: PluginDescriptor {
                    sidechain: None,
                    instrument: false,
                    id: APPROVED,
                    name: "Fixture".into(),
                    vendor: None,
                    category: None,
                    version: 1,
                },
                sample_rate: 48_000.0,
                latency_frames: 0,
                parameter_timing: ParameterTiming::BlockStart,
                supports_offline_info: false,
                instrument: false,
                parameters,
            },
        }
    }

    #[test]
    fn f0808_phone_lists_reads_and_turns_only_the_loaded_plug_in() {
        let mut rig = rig();
        assert!(rig.editor.remote_plugin(&rig.session).is_none());
        // Two controls share an id and one has no range, so neither can be addressed.
        rig.hear(parameters(&[
            (7, -24.0, 24.0),
            (8, 0.0, 1.0),
            (9, 0.0, 1.0),
            (9, 0.0, 1.0),
            (10, 1.0, 1.0),
        ]));
        let plugin = rig.editor.remote_plugin(&rig.session).unwrap();
        assert_eq!(plugin.device, rig.device);
        let listed: Vec<_> = plugin.parameters.iter().map(|p| p.id).collect();
        assert_eq!(listed, [7, 8]);
        assert!(plugin.parameters.iter().all(|p| p.reading.is_none()));

        let device = rig.device;
        let track = rig.session.track_id(1).unwrap();
        let other = rig.session.device_id(track, DeviceKind::Audio, 1);
        let other = other.unwrap();
        rig.editor.watch_remote_plugin(&rig.session, &[]);
        assert!(rig.requests.try_recv().is_err());
        rig.editor
            .watch_remote_plugin(&rig.session, &[(device, 7), (other, 8)]);
        assert!(matches!(
            rig.requests.try_recv(),
            Ok(HostCommand::ReadParameters(ids)) if ids == [7]
        ));
        rig.editor.watch_remote_plugin(&rig.session, &[(device, 7)]);
        assert!(
            rig.requests.try_recv().is_err(),
            "one read per {POLL:?} is enough"
        );
        rig.hear(HostEvent::Parameters(vec![(
            7,
            Some(ParameterReading {
                value: 12.0,
                text: Some("+12.0 dB".into()),
            }),
        )]));
        let plugin = rig.editor.remote_plugin(&rig.session).unwrap();
        assert_eq!(
            plugin.parameters[0].reading,
            Some((0.75, Some("+12.0 dB".into())))
        );

        let before = rig.session.stamp();
        rig.turn(device, 0.25);
        let Ok(HostCommand::SetMidiParameters(values)) = rig.requests.try_recv() else {
            panic!("the plug-in did not hear the phone");
        };
        assert_eq!(values.into_iter().collect::<Vec<_>>(), [(7, -12.0)]);
        rig.turn(other, 0.5);
        assert!(rig.requests.try_recv().is_err(), "another device moved it");
        assert_eq!(rig.session.stamp(), before);

        rig.editor.plugins.editor.as_mut().unwrap().phase = Phase::ClosingWindow;
        assert!(rig.editor.remote_plugin(&rig.session).is_none());
        rig.turn(device, 0.5);
        rig.editor.watch_remote_plugin(&rig.session, &[(device, 8)]);
        assert!(rig.requests.try_recv().is_err(), "the editor is saving");
    }
}
