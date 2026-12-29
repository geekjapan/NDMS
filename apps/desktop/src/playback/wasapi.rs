// SPDX-License-Identifier: AGPL-3.0-only

use super::{OutputMode, OutputPairs, OutputRoute, host};
use crate::theme::role;
use eframe::egui::{RichText, Ui};
use ndms_io::{IoError, OutputSettings};

const EXCLUSIVE_IMPACT: &str = "WASAPI exclusive mode may prevent other applications from playing audio on this device. NDMS opens this device again at launch and on Play.";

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
    if crate::settings::settings_switch(ui, &mut exclusive, "Use WASAPI exclusive mode").changed() {
        *mode = if exclusive {
            OutputMode::WasapiExclusive
        } else {
            OutputMode::Default
        };
    }
    if exclusive {
        // PreferencesWindow.cs:402,1552
        ui.label(RichText::new(EXCLUSIVE_IMPACT).color(role("TextTertiary")));
    }
}

impl OutputRoute {
    pub(super) fn wasapi_fallback(&self, error: &IoError) -> Option<Self> {
        (self.mode.is_exclusive()
            && matches!(
                error,
                IoError::AudioBackend { .. }
                    | IoError::AudioDeviceUnavailable(_)
                    | IoError::NoDefaultOutput
                    | IoError::UnsupportedOutputConfig
                    | IoError::UnknownSetting(_)
            ))
        .then(|| self.shared_after(error))
    }

    fn shared_after(&self, reason: impl std::fmt::Display) -> Self {
        Self {
            settings: self.settings.clone(),
            mode: OutputMode::WasapiSharedFallback(format!(
                "WASAPI exclusive output failed. {reason}"
            )),
        }
    }
}

fn negotiate_exclusive_profile<T>(
    settings: &OutputSettings,
    saved: Option<OutputPairs>,
    mut negotiate: impl FnMut(&OutputSettings) -> Result<T, IoError>,
) -> Result<T, IoError> {
    let Some(saved) = saved else {
        return negotiate(settings);
    };
    let mut settings = settings.clone();
    saved.write(&mut settings);
    match negotiate(&settings) {
        Err(IoError::UnsupportedOutputConfig | IoError::AudioBackend { .. })
            if saved != OutputPairs::default() =>
        {
            OutputPairs::default().write(&mut settings);
            negotiate(&settings)
        }
        result => result,
    }
}

impl super::Playback {
    /// Reopen the exclusive output the user connected in Settings, for a launch, a new project
    /// or Play. An exclusive stream silences other applications, so unlike Nota it does not
    /// follow the system default to another device.
    pub(super) fn resume_wasapi_exclusive(
        &mut self,
        ctx: &eframe::egui::Context,
        session: &ndms_session::ProjectSession,
        start_at: Option<f64>,
    ) -> Result<(), String> {
        if !self.preferred.exclusive {
            return Err("Reconnect WASAPI exclusive output in Audio and MIDI devices.".into());
        }
        let route = self.route.clone();
        let default_changed = route.settings.device_id.is_none()
            && self.preferred.exclusive_device.as_ref().is_some_and(|id| {
                !host::devices().is_ok_and(|devices| {
                    devices
                        .iter()
                        .any(|device| device.is_default_output && device.id == *id)
                })
            });
        self.release_output_to_reopen();
        if default_changed {
            let route = route.shared_after("The system default output changed");
            self.open_wasapi_shared_fallback(ctx, session, route, start_at)
        } else {
            self.connect_wasapi_exclusive(ctx, session, route, start_at)
        }
        .inspect_err(|_| self.retire_unconnected_loads())
    }

    pub(super) fn connect_wasapi_exclusive(
        &mut self,
        ctx: &eframe::egui::Context,
        session: &ndms_session::ProjectSession,
        mut route: OutputRoute,
        start_at: Option<f64>,
    ) -> Result<(), String> {
        let pairs_device = self.restore_output_pairs(&mut route);
        let saved = pairs_device
            .as_deref()
            .and_then(|id| self.output_pairs.get(id).copied());
        let mut negotiation =
            match negotiate_exclusive_profile(&route.settings, saved, host::exclusive) {
                Ok(negotiation) => negotiation,
                Err(error) => {
                    return match route.wasapi_fallback(&error) {
                        Some(fallback) => {
                            self.open_wasapi_shared_fallback(ctx, session, fallback, start_at)
                        }
                        None => Err(error.to_string()),
                    };
                }
            };
        Self::verify_pairs_device(pairs_device.as_deref(), &negotiation)?;
        if let Some(saved) = saved {
            let available = saved.available(negotiation.config().channels);
            host::set_exclusive_pairs(&mut negotiation, available)
                .map_err(|error| error.to_string())?;
            available.write(&mut route.settings);
        }
        let plan = self.hosted_plan(session)?;
        self.prepare_open(ctx, session, plan, negotiation, route, start_at)
    }

    /// Play in shared mode on the requested device, then on the system default in its own
    /// format, then on the silent clock.
    pub(super) fn open_wasapi_shared_fallback(
        &mut self,
        ctx: &eframe::egui::Context,
        session: &ndms_session::ProjectSession,
        route: OutputRoute,
        start_at: Option<f64>,
    ) -> Result<(), String> {
        // Only a new launch or connection tries exclusive mode again.
        self.route = route.clone();
        let devices = (!self.output_pairs.is_empty())
            .then(host::devices)
            .and_then(Result::ok)
            .unwrap_or_default();
        let mode = route.mode.clone();
        let default = OutputRoute {
            mode: mode.clone(),
            ..Default::default()
        };
        let mut opened = None;
        for (mut route, status) in [
            (route, "Using WASAPI shared output."),
            (default.clone(), "Using the WASAPI default output."),
        ] {
            let pairs_device = self.apply_saved_device_pairs(&mut route.settings, &devices);
            if let Ok(negotiation) = host::shared(&route.settings) {
                Self::verify_pairs_device(pairs_device, &negotiation)?;
                opened = Some((route, negotiation, status));
                break;
            }
        }
        let (route, negotiation, status) = opened.unwrap_or_else(|| {
            (
                default,
                ndms_io::Output::negotiate_silent(),
                "Playback is silent. Connect an audio output to hear it.",
            )
        });
        if let OutputMode::WasapiSharedFallback(reason) = mode {
            self.exclusive_notice = Some(format!("{}. {status}", reason.trim_end_matches('.')));
        }
        let plan = self.hosted_plan(session)?;
        self.prepare_open(ctx, session, plan, negotiation, route, start_at)
    }
}

#[cfg(test)]
mod startup_tests;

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
    use ndms_io::{AudioDeviceInfo, ChannelPair, DeviceInventory, MidiInventory};
    use ndms_project::ProjectDocument;
    use ndms_session::ProjectSession;

    #[test]
    fn exclusive_profile_tries_the_saved_pairs_before_relaxing_them() {
        let saved = OutputPairs {
            main: ChannelPair::default(),
            cue: Some(ChannelPair { left: 6, right: 7 }),
        };
        let settings = OutputSettings {
            sample_rate: Some(44_100),
            ..Default::default()
        };
        let mut tried = Vec::new();
        let selected_rate = negotiate_exclusive_profile(&settings, Some(saved), |settings| {
            tried.push(OutputPairs::from(settings));
            Ok(if settings.cue_pair.is_some() {
                48_000
            } else {
                44_100
            })
        })
        .unwrap();
        assert_eq!(selected_rate, 48_000);
        assert_eq!(tried, [saved]);

        tried.clear();
        let selected_rate = negotiate_exclusive_profile(&settings, Some(saved), |settings| {
            tried.push(OutputPairs::from(settings));
            if settings.cue_pair.is_some() {
                return Err(IoError::UnsupportedOutputConfig);
            }
            Ok(44_100)
        })
        .unwrap();
        assert_eq!(selected_rate, 44_100);
        assert_eq!(tried, [saved, OutputPairs::default()]);
    }

    #[test]
    fn shared_fallback_uses_the_saved_profile_at_the_shared_width() {
        let mut playback = Playback::default();
        let saved = OutputPairs {
            main: ChannelPair { left: 4, right: 5 },
            cue: Some(ChannelPair { left: 6, right: 7 }),
        };
        let id = "wasapi:test".to_string();
        assert!(playback.set_output_pairs(id.clone(), saved));
        let shared = [AudioDeviceInfo {
            id: id.clone(),
            name: "Test output".into(),
            is_default_output: true,
            is_default_input: false,
            input_channels: None,
            output_channels: Some(2),
            sample_rate: Some(48_000),
            buffer_frames: None,
        }];
        let mut fallback = OutputSettings::default();
        saved.write(&mut fallback);
        assert_eq!(
            playback.apply_saved_device_pairs(&mut fallback, &shared),
            Some(id.as_str())
        );
        assert_eq!(OutputPairs::from(&fallback), OutputPairs::default());
        assert_eq!(playback.output_pairs.get(&id), Some(&saved));

        let mut explicit = OutputSettings {
            device_id: Some("wasapi:other".into()),
            ..Default::default()
        };
        saved.write(&mut explicit);
        assert_eq!(
            playback.apply_saved_device_pairs(&mut explicit, &shared),
            None
        );
        assert_eq!(OutputPairs::from(&explicit), saved);
    }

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
        let (switch, _) = nodes
            .iter()
            .find(|(_, node)| {
                node.label() == Some("Use WASAPI exclusive mode")
                    && node.role() == egui::accesskit::Role::Switch
            })
            .unwrap();
        let (connect, _) = nodes
            .iter()
            .find(|(_, node)| node.label() == Some("Connect output"))
            .unwrap();

        let (action, _) = frame(click(*connect));
        assert!(matches!(action, Some(Action::Connect(route)) if !route.mode.is_exclusive()));
        let (action, nodes) = frame(click(*switch));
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
