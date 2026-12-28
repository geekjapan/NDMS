// SPDX-License-Identifier: AGPL-3.0-only

use super::{OutputMode, OutputRoute};
use crate::theme::WARNING;
use eframe::egui::{RichText, Ui};
use ndms_io::IoError;

const EXCLUSIVE_IMPACT: &str =
    "WASAPI exclusive mode may prevent other applications from playing audio on this device.";

impl OutputMode {
    pub(super) fn wasapi_label(&self) -> &'static str {
        match self {
            Self::Default => "WASAPI shared",
            Self::WasapiExclusive => "WASAPI exclusive",
            Self::WasapiSharedFallback(_) => "WASAPI shared (fallback)",
        }
    }
}

pub(super) fn select_mode(ui: &mut Ui, mode: &mut OutputMode) {
    let mut exclusive = mode.is_exclusive();
    if ui
        .checkbox(&mut exclusive, "Use WASAPI exclusive mode")
        .changed()
    {
        *mode = if exclusive {
            OutputMode::WasapiExclusive
        } else {
            OutputMode::Default
        };
    }
    if exclusive {
        ui.label(RichText::new(EXCLUSIVE_IMPACT).color(WARNING));
    }
}

impl OutputRoute {
    pub(super) fn wasapi_fallback(&self, error: &IoError) -> Option<Self> {
        (self.mode.is_exclusive()
            && matches!(
                error,
                IoError::AudioBackend { .. }
                    | IoError::UnsupportedOutputConfig
                    | IoError::UnknownSetting(_)
            ))
        .then(|| Self {
            settings: self.settings.clone(),
            mode: OutputMode::WasapiSharedFallback(format!(
                "WASAPI exclusive output failed. {error}"
            )),
        })
    }
}

#[cfg(all(windows, target_pointer_width = "64"))]
impl super::Playback {
    pub(super) fn connect_wasapi_exclusive(
        &mut self,
        ctx: &eframe::egui::Context,
        session: &ndms_session::ProjectSession,
        mut route: OutputRoute,
    ) -> Result<(), String> {
        let pairs_device = self.restore_output_pairs(&mut route);
        let negotiation = match ndms_io::Output::negotiate_wasapi_exclusive(&route.settings) {
            Ok(negotiation) => negotiation,
            Err(error) => {
                return match route.wasapi_fallback(&error) {
                    Some(fallback) => self.open_wasapi_shared_fallback(ctx, session, fallback),
                    None => Err(error.to_string()),
                };
            }
        };
        Self::verify_pairs_device(pairs_device.as_deref(), &negotiation)?;
        let plan = self.hosted_plan(session)?;
        self.prepare_open(ctx, session, plan, negotiation, route, None)
    }

    pub(super) fn open_wasapi_shared_fallback(
        &mut self,
        ctx: &eframe::egui::Context,
        session: &ndms_session::ProjectSession,
        route: OutputRoute,
    ) -> Result<(), String> {
        let negotiation = ndms_io::Output::negotiate(&route.settings)
            .map_err(|error| route.mode.open_error(error))?;
        let plan = self.hosted_plan(session)?;
        self.prepare_open(ctx, session, plan, negotiation, route, None)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        Action,
        midi_monitor::Monitor,
        playback::{Devices, Playback},
    };
    use eframe::egui::{
        self,
        accesskit::{Action as AccessAction, ActionRequest},
    };
    use ndms_io::{AudioDeviceInfo, ChannelPair, DeviceInventory, MidiInventory, OutputSettings};
    use ndms_project::ProjectDocument;
    use ndms_session::ProjectSession;

    #[test]
    fn exclusive_mode_requires_an_explicit_connection_action() {
        let ctx = egui::Context::default();
        crate::theme::install_offscreen(&ctx, false);
        ctx.enable_accesskit();
        let playback = Playback::default();
        let session = ProjectSession::new(ProjectDocument::new());
        let mut midi = Monitor::default();
        let mut devices = Devices {
            visible: true,
            inventory: Some(Ok(DeviceInventory {
                audio: vec![AudioDeviceInfo {
                    id: "wasapi:synthetic-output".into(),
                    name: "Synthetic output".into(),
                    is_default_output: true,
                    is_default_input: false,
                    input_channels: None,
                    output_channels: Some(4),
                    sample_rate: Some(48_000),
                    buffer_frames: None,
                }],
                midi: MidiInventory {
                    backend: None,
                    inputs: vec![],
                    outputs: vec![],
                    error: None,
                },
            })),
            ..Default::default()
        };
        let mut frame = |events| {
            let mut action = None;
            let nodes = ctx
                .run(
                    egui::RawInput {
                        events,
                        ..Default::default()
                    },
                    |ctx| {
                        action =
                            devices.show(ctx, &playback, Some(&session), None, &mut midi, false);
                    },
                )
                .platform_output
                .accesskit_update
                .unwrap()
                .nodes;
            (action, nodes)
        };
        let click = |target| {
            vec![egui::Event::AccessKitActionRequest(ActionRequest {
                action: AccessAction::Click,
                target,
                data: None,
            })]
        };
        let (action, nodes) = frame(vec![]);
        assert!(action.is_none());
        let (checkbox, _) = nodes
            .iter()
            .find(|(_, node)| node.label() == Some("Use WASAPI exclusive mode"))
            .unwrap();
        let (connect, _) = nodes
            .iter()
            .find(|(_, node)| node.label() == Some("Connect output"))
            .unwrap();

        let (action, _) = frame(click(*connect));
        assert!(matches!(action, Some(Action::Connect(route)) if !route.mode.is_exclusive()));
        let (action, nodes) = frame(click(*checkbox));
        assert!(action.is_none());
        assert!(
            nodes
                .iter()
                .any(|(_, node)| node.value() == Some(EXCLUSIVE_IMPACT))
        );
        let (action, _) = frame(click(*connect));
        assert!(matches!(action, Some(Action::Connect(route)) if route.mode.is_exclusive()));
    }

    #[test]
    fn shared_fallback_preserves_device_and_main_cue_route() {
        let route = OutputRoute {
            settings: OutputSettings {
                device_id: Some("wasapi:synthetic-endpoint".into()),
                pair: ChannelPair { left: 1, right: 0 },
                cue_pair: Some(ChannelPair { left: 2, right: 3 }),
                ..Default::default()
            },
            mode: OutputMode::WasapiExclusive,
        };
        let fallback = route
            .wasapi_fallback(&IoError::UnsupportedOutputConfig)
            .expect("unsupported exclusive format can use shared mode");
        assert_eq!(fallback.settings, route.settings);
        assert_eq!(fallback.mode.wasapi_label(), "WASAPI shared (fallback)");
        assert!(
            fallback
                .mode
                .open_error("endpoint unavailable")
                .contains("WASAPI shared output also failed. endpoint unavailable")
        );
        assert!(
            fallback
                .wasapi_fallback(&IoError::UnsupportedOutputConfig)
                .is_none()
        );
        assert!(route.wasapi_fallback(&IoError::OverlappingCue).is_none());
    }

    #[test]
    fn play_requires_explicit_reconnect_of_lost_exclusive_output() {
        let session = ProjectSession::new(ProjectDocument::new());
        let mut playback = Playback {
            route: OutputRoute {
                mode: OutputMode::WasapiExclusive,
                ..Default::default()
            },
            ..Default::default()
        };
        assert_eq!(
            playback
                .play(
                    &egui::Context::default(),
                    &session,
                    &session.playback_tempo().unwrap(),
                    0.0
                )
                .unwrap_err(),
            "Reconnect WASAPI exclusive output in Audio and MIDI devices."
        );
        assert_eq!(playback.summary(), "Audio disconnected");
        assert!(!playback.connecting_output());
    }
}
