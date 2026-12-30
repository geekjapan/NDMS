// SPDX-License-Identifier: AGPL-3.0-only
// Controller focus adapted from Nota DAW. Copyright (c) 2026 Nota DAW Team and contributors.

use ndms_remote::{ControllerFocus, KnobTarget};
use ndms_session::{ProjectSession, TrackId};

use serde_json::{Value, json};

use super::{Controller, DeviceKnob, Monitor, profiles::Mode};
use crate::devices_editor::DeviceEditor;

impl Controller {
    pub(super) fn is_active(&self) -> bool {
        (self.input_connected() || self.test.is_some())
            && !self.listening_paused
            && self.profile.active.is_some()
    }
}

impl Monitor {
    /// Every controller that runs its profile, the one that leads first.
    pub(super) fn active(&self) -> impl Iterator<Item = &Controller> + Clone {
        [&self.controller, &self.companion]
            .into_iter()
            .chain(self.simulated.values())
            .filter(|controller| controller.is_active())
    }

    pub(super) fn active_mut(&mut self) -> impl Iterator<Item = &mut Controller> {
        [&mut self.controller, &mut self.companion]
            .into_iter()
            .chain(self.simulated.values_mut())
            .filter(|controller| controller.is_active())
    }

    pub(crate) fn follow_remote_track(&mut self, workspace: &crate::Workspace, track: TrackId) {
        let Some(lead) = [&mut self.controller, &mut self.companion]
            .into_iter()
            .find(|c| c.is_active() && c.profile.has_knobs())
        else {
            return;
        };
        let index = if lead.profile.protocol().is_some() {
            crate::arrangement::Arrangement::hardware_surface_track_order(
                &workspace.session,
                &workspace.song,
            )
            .iter()
            .position(|&id| id == track)
        } else {
            workspace.session.track_index(track)
        };
        if let Some(index) = index {
            lead.profile.follow_track(index);
        }
    }

    pub(crate) fn set_remote_page(
        &mut self,
        remote: &crate::connections::RemotePanel,
        track: TrackId,
        device: Option<ndms_session::DeviceId>,
        page: usize,
    ) {
        let layout = device.and_then(|device| {
            Some(std::sync::Arc::new(super::controller::RemotePages {
                device,
                pages: remote.parameter_pages(track, device)?,
            }))
        });
        for controller in [&mut self.controller, &mut self.companion] {
            if controller.is_active()
                && controller.profile.has_knobs()
                && controller.profile.knob_mode() == Mode::Device
            {
                controller.remote_pages = layout.clone();
                controller.profile.surface_page = page;
                controller.profile.reset_pickup();
                controller.surface.reset_pickup();
            }
        }
    }

    pub(crate) fn remote_focus(
        &self,
        session: &ProjectSession,
        track: Option<TrackId>,
        editor: &DeviceEditor,
    ) -> Option<ControllerFocus> {
        let runtime = &self.active().find(|c| c.profile.has_knobs())?.profile;
        let controller = match self.active().count() {
            1 => runtime.active.as_ref()?.name.clone(),
            count => crate::settings::loc_count("{0} controllers", "{0} controller", count),
        };
        let origin = runtime.bank_origin(session);
        let target = match runtime.knob_mode() {
            Mode::Device => KnobTarget::Device {
                track,
                device: track.and_then(|id| editor.hardware_focus_name(session, id)),
                page: runtime.surface_page,
            },
            Mode::Volume => KnobTarget::Volume { origin },
            Mode::Pan => KnobTarget::Pan { origin },
            Mode::Send(bus) => KnobTarget::Send { origin, bus },
        };
        Some(ControllerFocus { controller, target })
    }

    /// Add the knob mode, the page and its parameters to the device that MCP reports.
    /// Without a port this is the first active controller with knobs.
    pub(crate) fn describe_focus(
        &self,
        port: Option<&str>,
        physical_shared: bool,
        session: &ProjectSession,
        knobs: &[DeviceKnob],
        focus: &mut Value,
    ) {
        if focus.is_null() {
            return;
        }
        let test = port.and_then(|port| port.strip_prefix("test:"));
        let physical = [&self.controller, &self.companion]
            .into_iter()
            .filter(|_| physical_shared && test.is_none());
        let simulated = self
            .simulated
            .iter()
            .filter(|(name, _)| port.is_none() || test == Some(name.as_str()))
            .map(|(_, controller)| controller);
        let controller = physical
            .chain(simulated)
            .filter(|controller| controller.is_active())
            .find(|controller| port.is_some() || controller.profile.has_knobs());
        let page = controller
            .unwrap_or(&Controller::default())
            .page_at(session, knobs);
        focus["knobMode"] = controller
            .map_or(Mode::Device.label(), |controller| {
                controller.profile.mode_label(false)
            })
            .into();
        focus["page"] = page.index.into();
        focus["pageCount"] = page.count.into();
        focus["pageName"] = page.name.into();
        if !page.type_key.is_empty() {
            focus["typeKey"] = page.type_key.into();
        }
        let knob = |index: usize| {
            let knob = page.knobs.get(index);
            let knob = knob.filter(|knob| !matches!(knob, DeviceKnob::Empty));
            json!({
                "knob": index + 1,
                "name": knob.map(DeviceKnob::name),
                "value": knob.and_then(DeviceKnob::normalized),
            })
        };
        focus["params"] = (0..8).map(knob).collect();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::midi_monitor::{hardware_for_test, poll_hardware_for_test};
    use ndms_session::DeviceKind;
    use serde_json::json;

    /// FocusedDevice.cs:255-263 names a plug-in as its card does and keys its pages by its id.
    #[test]
    fn f1055_mcp_names_a_plugin_that_the_knobs_are_on() {
        let plugin = ndms_plugins::PluginId::Vst3([42; 16]).to_string();
        let manifest = json!({"formatVersion":39, "tracks":[
            {"type":0, "devices":[{"pluginId":plugin, "pluginName":"Glue", "builtinKind":-1}]},
            {"type":0, "devices":[{"pluginId":plugin, "builtinKind":-1}]},
        ]});
        let document = ndms_project::ProjectDocument::new();
        let session = ProjectSession::new(document.with_manifest(manifest).unwrap());
        for (index, name) in ["Glue", &plugin].into_iter().enumerate() {
            let track = session.track_id(index);
            let mut editor = DeviceEditor::default();
            let mut focus = editor.controller_focus(&session, track, None);
            assert_eq!(focus["device"], name);
            Monitor::default().describe_focus(None, false, &session, &[], &mut focus);
            assert_eq!(focus["typeKey"], format!("plugin:{plugin}"));
        }
    }

    #[test]
    fn f1055_mcp_reports_the_mode_page_and_parameters_under_the_knobs() {
        let manifest = json!({"formatVersion":39, "tracks":[
            {"type":1, "name":"One", "instrument":{"kind":0}, "devices":[{"builtinKind":1}]}
        ]});
        let document = ndms_project::ProjectDocument::new();
        let session = ProjectSession::new(document.with_manifest(manifest).unwrap());
        let track = session.track_id(0).unwrap();
        let mut editor = DeviceEditor::default();
        let mut monitor = Monitor::default();
        let port = "X-Touch Mini";
        let inject = |monitor: &mut Monitor, packet| {
            let port = port.into();
            let packets = vec![packet];
            let action = ndms_mcp::ControllerAction::Inject { port, packets };
            monitor.mcp(&action, &session, None).unwrap();
        };
        inject(&mut monitor, [0xba, 1, 0]);
        let read = |monitor: &Monitor, editor: &mut DeviceEditor, step, port| {
            let mut focus = editor.controller_focus(&session, Some(track), step);
            let knobs = editor.hardware_knobs(&session, track, None);
            monitor.describe_focus(port, false, &session, &knobs, &mut focus);
            focus
        };
        let uid = Some("test:X-Touch Mini");
        let first = read(&monitor, &mut editor, None, uid);
        assert_eq!(first["typeKey"], "builtin:inst:synth");
        assert_eq!(first["knobMode"], "Device");
        assert_eq!(
            (&first["page"], &first["pageCount"]),
            (&json!(0), &json!(2))
        );
        assert_eq!(first["pageName"], "Main");

        let knobs = editor.hardware_knobs(&session, track, None);
        let controller = monitor.simulated.get_mut(port).unwrap();
        controller.set_device_knobs(knobs);
        controller.poll_edits(
            &eframe::egui::Context::default(),
            (Some(&session), Some(track)),
            (true, false),
            (None, None),
            &mut |_, _, _, _| {},
            None,
        );
        controller.step_knob_page(1);
        let second = read(&monitor, &mut editor, None, None);
        assert_eq!(
            (&second["page"], &second["pageName"]),
            (&json!(1), &json!("Osc"))
        );
        assert_ne!(first["params"], second["params"]);
        assert!(second["params"][0]["value"].is_f64());

        // The next device starts on its first page before the controller has polled again.
        let next = read(&monitor, &mut editor, Some(1), uid);
        assert_eq!(
            (&next["section"], &next["page"]),
            (&json!("audio"), &json!(0))
        );
        assert_eq!(next["typeKey"], "builtin:fx:compressor");
        assert_eq!(next["params"][0]["name"], "Thresh");

        let controller = monitor.simulated.get_mut(port).unwrap();
        controller.profile.set_mode(Mode::Send(1));
        assert_eq!(read(&monitor, &mut editor, None, uid)["knobMode"], "Send B");
        assert_eq!(
            read(&monitor, &mut editor, None, Some("test:Other"))["knobMode"],
            "Device"
        );
    }

    // Nota names a plug-in from the device (FocusedDevice.cs:264 at ea4778c2).
    #[test]
    fn f1055_the_reported_focus_names_a_plugin() {
        let mut manifest = ndms_project::ProjectDocument::new().manifest().clone();
        manifest["tracks"] = json!([{"type":0,"devices":[
            {"builtinKind":-1,"pluginId":"VST3:synthetic","pluginName":"Saved Gain"}]}]);
        let document = ndms_project::ProjectDocument::new()
            .with_manifest(manifest)
            .unwrap();
        let session = ProjectSession::new(document);
        let focus = DeviceEditor::default().controller_focus(&session, session.track_id(0), None);
        assert_eq!(focus["device"], "Saved Gain");
    }

    #[test]
    fn remote_focus_requires_an_active_knob_input_and_falls_back_to_the_companion() {
        let session = ProjectSession::new(ndms_project::ProjectDocument::new());
        let editor = DeviceEditor::default();
        let mut monitor = Monitor::default();
        let focus = |monitor: &Monitor| monitor.remote_focus(&session, None, &editor);
        assert_eq!(focus(&monitor), None);
        monitor.controller.preferences.auto_mixer = true;
        monitor.controller.queue_timed_for_test(&session, [], true);
        assert_eq!(focus(&monitor), None);
        monitor
            .controller
            .profile
            .rematch(&monitor.profiles, "Synthetic MCU", true);
        let lead = focus(&monitor).unwrap();
        assert_eq!(lead.controller, "Mackie Control");
        assert_eq!(
            lead.target,
            KnobTarget::Device {
                track: None,
                device: None,
                page: 0
            }
        );

        monitor.companion.queue_timed_for_test(&session, [], true);
        monitor
            .companion
            .profile
            .rematch(&monitor.profiles, "Synthetic HUI", true);
        monitor.companion.profile.set_mode(Mode::Pan);
        let both = focus(&monitor).unwrap();
        assert_eq!(both.controller, "2 controllers");
        assert_eq!(both.target, lead.target);
        monitor.controller.listening_paused = true;
        let companion = focus(&monitor).unwrap();
        assert_eq!(companion.controller, "HUI");
        assert_eq!(companion.target, KnobTarget::Pan { origin: 0 });
        monitor.companion.disconnect();
        assert_eq!(focus(&monitor), None);
    }

    #[test]
    fn remote_focus_tracks_the_selected_card_page_and_hardware_track_selection() {
        let (mut app, ctx) = hardware_for_test(json!({
            "formatVersion":39,
            "tracks":[
                {"type":0,"name":"Synthetic A","devices":[{"builtinKind":4},{"builtinKind":7}]},
                {"type":0,"name":"Synthetic B"}
            ],
        }));
        poll_hardware_for_test(&mut app, &ctx, &[[0x90, 24, 127]], false);
        let workspace = app.workspace.as_ref().unwrap();
        let session = &workspace.session;
        let track = workspace.selected_track();
        assert_eq!(track, session.track_id(0));
        let first = session
            .device_id(track.unwrap(), DeviceKind::Audio, 0)
            .unwrap();
        let second = session
            .device_id(track.unwrap(), DeviceKind::Audio, 1)
            .unwrap();
        let selected = |app: &crate::Desktop| {
            let workspace = app.workspace.as_ref().unwrap();
            app.midi_monitor
                .remote_focus(
                    &workspace.session,
                    workspace.selected_track(),
                    &app.device_editor,
                )
                .unwrap()
                .target
        };
        assert!(matches!(selected(&app),
            KnobTarget::Device { device: Some((id, _)), page: 0, .. } if id == first));
        app.device_editor.controller_focus(session, track, Some(1));
        app.midi_monitor.controller.profile.surface_page = 1;
        assert!(matches!(selected(&app),
            KnobTarget::Device { device: Some((id, _)), page: 1, .. } if id == second));
        let other = session.track_id(1);
        poll_hardware_for_test(&mut app, &ctx, &[[0x90, 25, 127]], false);
        assert!(matches!(selected(&app),
            KnobTarget::Device { track, device: None, .. } if track == other));
    }

    #[test]
    fn remote_focus_uses_the_surface_bank_and_selected_send() {
        let tracks = vec![json!({"type":0}); 16];
        let (mut app, ctx) = hardware_for_test(json!({"formatVersion":39, "tracks":tracks}));
        poll_hardware_for_test(&mut app, &ctx, &[[0x90, 47, 127]], false);
        let session = &app.workspace.as_ref().unwrap().session;
        for (mode, expected) in [
            (Mode::Volume, KnobTarget::Volume { origin: 8 }),
            (Mode::Pan, KnobTarget::Pan { origin: 8 }),
            (Mode::Send(2), KnobTarget::Send { origin: 8, bus: 2 }),
        ] {
            app.midi_monitor.controller.profile.set_mode(mode);
            let focus = app
                .midi_monitor
                .remote_focus(session, None, &app.device_editor)
                .unwrap();
            assert_eq!(focus.target, expected);
        }
    }

    #[test]
    fn remote_navigation_keeps_the_session_row_and_moves_only_the_lead_bank() {
        use crate::studio::SessionSelection;
        use ndms_remote::HostAction;

        let mut tracks = vec![json!({"type":0}); 12];
        tracks[0] = json!({"type":2});
        tracks[10]["devices"] = json!([{"builtinKind":4},{"builtinKind":7}]);
        let (mut app, ctx) =
            hardware_for_test(json!({"formatVersion":39,"sceneCount":4,"tracks":tracks}));
        poll_hardware_for_test(&mut app, &ctx, &[[0x90, 24, 127]], false);
        let session = &app.workspace.as_ref().unwrap().session;
        let target = session.track_id(10).unwrap();
        let other = session.track_id(2).unwrap();
        let first = session.device_id(target, DeviceKind::Audio, 0).unwrap();
        let second = session.device_id(target, DeviceKind::Audio, 1).unwrap();
        let stamp = session.stamp();
        app.view = crate::View::Session;
        app.studio.set_session_selection(
            session,
            SessionSelection::Slot {
                track: other,
                scene: 2,
            },
        );
        let monitor = &mut app.midi_monitor;
        monitor.companion.queue_timed_for_test(session, [], true);
        monitor
            .companion
            .profile
            .rematch(&monitor.profiles, "Synthetic HUI", true);
        app.remote_event(&ctx, 1, HostAction::SelectTrack { track: target });
        let workspace = app.workspace.as_ref().unwrap();
        let session = &workspace.session;
        assert_eq!(workspace.selected_track(), Some(target));
        assert_eq!(
            app.studio.session_selection(session),
            Some(SessionSelection::Slot {
                track: target,
                scene: 2
            })
        );
        assert_eq!(app.midi_monitor.controller.profile.bank_origin(session), 2);
        assert_eq!(app.midi_monitor.companion.profile.bank_origin(session), 0);
        app.remote_event(
            &ctx,
            1,
            HostAction::FocusDevice {
                track: target,
                device: second,
            },
        );
        let page = |device, page| HostAction::SetDevicePage {
            track: target,
            device,
            page,
        };
        app.remote_event(&ctx, 1, page(second, 1));
        assert_eq!(app.midi_monitor.controller.profile.surface_page, 1);
        assert_eq!(app.midi_monitor.companion.profile.surface_page, 1);
        app.remote_event(&ctx, 1, HostAction::SelectTrack { track: target });
        app.remote_event(&ctx, 1, page(first, 0));
        app.remote_event(
            &ctx,
            1,
            HostAction::FocusDevice {
                track: other,
                device: second,
            },
        );
        let workspace = app.workspace.as_ref().unwrap();
        assert_eq!(workspace.selected_track(), Some(target));
        assert_eq!(
            app.device_editor.palette_anchor(&workspace.session, target),
            Some(second)
        );
        assert_eq!(app.midi_monitor.controller.profile.surface_page, 1);
        app.midi_monitor.companion.profile.set_mode(Mode::Pan);
        app.remote_event(
            &ctx,
            1,
            HostAction::FocusDevice {
                track: target,
                device: first,
            },
        );
        assert_eq!(app.midi_monitor.controller.profile.surface_page, 0);
        assert_eq!(app.midi_monitor.companion.profile.surface_page, 1);
        app.midi_monitor.controller.disconnect();
        app.remote_event(&ctx, 1, page(first, 1));
        assert_eq!(app.midi_monitor.controller.profile.surface_page, 0);
        app.remote_event(&ctx, 1, HostAction::SelectTrack { track: target });
        let session = &app.workspace.as_ref().unwrap().session;
        assert_eq!(app.midi_monitor.companion.profile.bank_origin(session), 2);
        assert_eq!(session.stamp(), stamp);
        assert!(!session.can_undo());
    }

    #[test]
    fn the_first_mcu_knob_on_auto_filter_mod_edits_env_attack_and_undo_restores_it() {
        use ndms_remote::HostAction;
        let (mut app, ctx) = hardware_for_test(json!({"formatVersion":39,"tracks":[
            {"type":0,"name":"Synthetic","devices":[{"builtinKind":7,"params":[0.3,0.4,0,0,0,0.5,0.15,0.45,0]}]}
        ]}));
        poll_hardware_for_test(&mut app, &ctx, &[[0x90, 24, 127]], false);
        let workspace = app.workspace.as_ref().unwrap();
        let track = workspace.selected_track().unwrap();
        let device = workspace
            .session
            .device_id(track, DeviceKind::Audio, 0)
            .unwrap();
        let before = workspace.session.document().manifest().clone();
        app.remote.present(
            workspace,
            &app.playback,
            &app.settings,
            &ctx,
            None,
            crate::connections::RemoteSessionPresentation {
                selection: None,
                orientation: app.settings.current.session_grid,
                take: None,
                plugin: None,
                pages: Default::default(),
            },
        );
        app.remote_event(
            &ctx,
            1,
            HostAction::SetDevicePage {
                track,
                device,
                page: 1,
            },
        );
        app.midi_monitor.controller.profile.set_mode(Mode::Pan);
        poll_hardware_for_test(&mut app, &ctx, &[], false);
        app.midi_monitor.controller.profile.set_mode(Mode::Device);
        poll_hardware_for_test(&mut app, &ctx, &[], false);
        assert_eq!(app.midi_monitor.controller.profile.surface_page, 1);
        poll_hardware_for_test(&mut app, &ctx, &[[0xb0, 16, 4]], false);
        let session = &mut app.workspace.as_mut().unwrap().session;
        let after = session.document().manifest().clone();
        let params = &after["tracks"][0]["devices"][0]["params"];
        assert!(
            params[6].as_f64().unwrap() > 0.15,
            "Mod knob 1 must move Env Attack: {params}"
        );
        assert_eq!(params[8].as_f64(), Some(0.0));
        session.undo(session.stamp()).unwrap();
        assert_eq!(session.document().manifest(), &before);
        session.redo(session.stamp()).unwrap();
        assert_eq!(session.document().manifest(), &after);
    }
}
