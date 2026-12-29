// SPDX-License-Identifier: AGPL-3.0-only
// Controller focus adapted from Nota DAW. Copyright (c) 2026 Nota DAW Team and contributors.

use ndms_remote::{ControllerFocus, KnobTarget};
use ndms_session::{ProjectSession, TrackId};

use super::{Monitor, profiles::Mode};
use crate::devices_editor::DeviceEditor;

impl Monitor {
    pub(crate) fn remote_focus(
        &self,
        session: &ProjectSession,
        track: Option<TrackId>,
        editor: &DeviceEditor,
    ) -> Option<ControllerFocus> {
        let active = [&self.controller, &self.companion]
            .into_iter()
            .filter(|c| c.input_connected() && !c.listening_paused && c.profile.active.is_some());
        let runtime = &active.clone().find(|c| c.profile.has_knobs())?.profile;
        let controller = match active.count() {
            1 => runtime.active.as_ref()?.name.clone(),
            count => format!("{count} controllers"),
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
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::midi_monitor::{hardware_for_test, poll_hardware_for_test};
    use ndms_session::DeviceKind;
    use serde_json::json;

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
}
