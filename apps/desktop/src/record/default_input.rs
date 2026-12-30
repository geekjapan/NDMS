// SPDX-License-Identifier: AGPL-3.0-only

//! The system default input, for a take whose player chose no device. Nota resolves it each time it
//! opens an input (recording/EngineRecordingInputs.cpp:265-266). Here a press of Record or of the
//! monitoring switch looks it up, so a launch touches no input. A take that an MCP client or a
//! script asks for still needs a chosen device.

use ndms_io::AudioDeviceInfo;

use super::{RecordingAction, RecordingState, capture};
use crate::playback::AsioInput;

#[derive(Default)]
pub(super) enum DefaultInput {
    #[default]
    Unknown,
    Missing,
    System(AudioDeviceInfo),
    /// The running ASIO driver, which is input and output in one.
    Asio(String),
}

impl DefaultInput {
    fn id(&self) -> Option<&str> {
        match self {
            Self::Unknown | Self::Missing => None,
            Self::System(device) => Some(&device.id),
            Self::Asio(id) => Some(id),
        }
    }

    /// A driver that stopped is no default any more.
    pub(super) fn keep_running_driver(&mut self, active: Option<AsioInput<'_>>) {
        if let Self::Asio(id) = self
            && active.is_none_or(|input| input.config.device_id != *id)
        {
            *self = Self::Unknown;
        }
    }

    /// Take the system default from an already-fetched inventory without probing hardware again.
    pub(super) fn observe_inventory(&mut self, listed: &[AudioDeviceInfo]) {
        if matches!(self, Self::Asio(_)) {
            return;
        }
        let found = listed
            .iter()
            .find(|device| device.is_default_input && device.input_channels.is_some_and(|c| c != 0))
            .cloned();
        *self = found.map_or(Self::Missing, Self::System);
    }

    pub(super) fn name(&self) -> Option<&str> {
        match self {
            Self::System(device) => Some(&device.name),
            _ => None,
        }
    }

    /// The listed devices and the default, which may be found before anyone asks for the list.
    pub(super) fn with_listed<'a>(
        &'a self,
        listed: Option<&'a [AudioDeviceInfo]>,
    ) -> impl Iterator<Item = &'a AudioDeviceInfo> + Clone {
        let listed = listed.unwrap_or_default();
        let found = match self {
            Self::System(device) => Some(device),
            _ => None,
        };
        let unlisted = found.filter(|found| listed.iter().all(|device| device.id != found.id));
        listed.iter().chain(unlisted)
    }
}

/// Tests script the default in their list of devices.
#[cfg(test)]
fn system_default(listed: Option<&[AudioDeviceInfo]>) -> Option<AudioDeviceInfo> {
    let mut listed = listed.unwrap_or_default().iter();
    listed.find(|device| device.is_default_input).cloned()
}

#[cfg(not(test))]
fn system_default(_: Option<&[AudioDeviceInfo]>) -> Option<AudioDeviceInfo> {
    // Automated runs of the desktop set this. They open a device only when one is chosen.
    if std::env::var_os("NDMS_NO_AUDIO_DEVICE").is_some_and(|value| value == "1") {
        return None;
    }
    let device = ndms_io::InputDevice::select_default().ok()?;
    let config = device.config();
    Some(AudioDeviceInfo {
        id: config.device_id.clone(),
        name: config.device_name.clone(),
        is_default_output: false,
        is_default_input: true,
        input_channels: Some(config.channels),
        output_channels: None,
        sample_rate: Some(config.sample_rate),
        buffer_frames: config.buffer_frames,
    })
}

impl RecordingState {
    /// The chosen input, or else the system default once it was looked up.
    pub(super) fn audio_device(&self) -> Option<&str> {
        let chosen = self.settings.audio_device.as_deref();
        chosen.or_else(|| self.default_input.id())
    }

    /// False once a search found nothing to record from.
    pub(super) fn may_have_input(&self) -> bool {
        self.settings.audio_device.is_some() || !matches!(self.default_input, DefaultInput::Missing)
    }

    /// No one asked for an input yet, so its channels are not known.
    pub(super) fn default_input_unknown(&self) -> bool {
        self.settings.audio_device.is_none() && matches!(self.default_input, DefaultInput::Unknown)
    }

    /// Look the default up again, as it may have changed. An input in use stays.
    pub(super) fn find_default_input(&mut self, asio: Option<AsioInput<'_>>) {
        if self.settings.audio_device.is_some()
            || self.default_input.id().is_some() && (self.busy() || self.monitor.enabled())
        {
            return;
        }
        self.default_input = match asio {
            Some(input) => DefaultInput::Asio(input.config.device_id.clone()),
            None => system_default(self.devices.as_deref())
                .map_or(DefaultInput::Missing, DefaultInput::System),
        };
    }
}

impl crate::Desktop {
    /// A client may record from an input that someone picked, or one that already records.
    pub(super) fn needs_a_chosen_input(&self, track: ndms_session::TrackId) -> bool {
        let records_hardware = self.workspace.as_ref().is_some_and(|workspace| {
            let session = &workspace.session;
            let tracks = crate::song::array(&session.document().manifest()["tracks"]);
            session
                .track_index(track)
                .is_some_and(|index| capture::records_hardware(&tracks[index]))
        });
        records_hardware
            && self.recording.settings.audio_device.is_none()
            && !self.recording.records_an_audio_slot()
    }

    pub(super) fn find_default_input_for(&mut self, action: &RecordingAction) {
        let Some(workspace) = &self.workspace else {
            return;
        };
        let session = &workspace.session;
        let tracks = crate::song::array(&session.document().manifest()["tracks"]);
        let needed = match *action {
            RecordingAction::Refresh | RecordingAction::SetMonitoring(true) => true,
            RecordingAction::RecordSlot { track, .. } => session
                .track_index(track)
                .is_some_and(|index| capture::records_hardware(&tracks[index])),
            RecordingAction::Start | RecordingAction::Toggle => {
                let armed = tracks.iter().any(|track| track["armed"] == true);
                tracks.iter().any(|track| {
                    capture::records_hardware(track) && (track["armed"] == true || !armed)
                })
            }
            _ => false,
        };
        if needed {
            self.recording
                .find_default_input(self.playback.asio_input());
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::Desktop;
    use eframe::egui::{self, Context, Event, FullOutput, RawInput, Rect, accesskit, pos2};
    use ndms_project::ProjectDocument;
    use serde_json::json;

    fn audio_device(id: &str, name: &str, default_input: bool) -> AudioDeviceInfo {
        AudioDeviceInfo {
            id: id.into(),
            name: name.into(),
            is_default_output: false,
            is_default_input: default_input,
            input_channels: Some(2),
            output_channels: None,
            sample_rate: Some(48_000),
            buffer_frames: Some(256),
        }
    }

    fn armed_audio_app(ctx: &Context) -> Desktop {
        let mut app = Desktop::empty(None, Vec::new());
        let document = ProjectDocument::new()
            .with_manifest(json!({
                "formatVersion": 39,
                "transport": { "bpm": 120.0 },
                "tracks": [{ "type": 0, "name": "Audio 1", "armed": true }]
            }))
            .unwrap();
        app.workspace = Some(crate::Workspace::new(document, ctx, false));
        app.show_welcome = false;
        app
    }

    /// EngineRecordingInputs.cpp:265-266 resolves the system default only when opening an input.
    #[test]
    fn f0859_f2068_launch_does_not_open_input_and_record_uses_system_default() {
        let ctx = Context::default();
        let mut app = armed_audio_app(&ctx);
        // At launch, no device is selected and the system default has not been probed yet.
        assert!(app.recording.settings.audio_device.is_none());
        assert!(app.recording.default_input_unknown());
        assert!(app.recording.audio_device().is_none());
        assert!(app.recording.may_have_input());

        // Populate synthetic inventory directly without calling set_audio_inventory so the
        // default remains Unknown until the player presses Record.
        app.recording.devices = Some(vec![
            audio_device("test:other", "USB Mic", false),
            audio_device("test:default", "Built-in Mic", true),
        ]);
        assert!(app.recording.default_input_unknown());
        assert!(app.recording.audio_device().is_none());

        // Starting a take looks up the system default and resolves it for input_settings.
        app.find_default_input_for(&RecordingAction::Start);
        assert!(!app.recording.default_input_unknown());
        assert_eq!(app.recording.audio_device(), Some("test:default"));
        let settings = app.recording.input_settings(&app.settings.current);
        assert_eq!(settings.audio_device.as_deref(), Some("test:default"));
    }

    #[test]
    fn f0859_monitoring_switch_resolves_system_default_and_builds_scope() {
        let ctx = Context::default();
        let mut app = armed_audio_app(&ctx);
        app.recording.devices = Some(vec![audio_device("test:default", "Built-in Mic", true)]);
        let _clock = app
            .playback
            .connect_stepped_test_clock(&app.workspace.as_ref().unwrap().session);
        let (_, source) = ndms_io::input_port(
            ndms_io::InputConfig {
                device_id: "test:default".into(),
                device_name: "Built-in Mic".into(),
                channels: 2,
                sample_rate: 48_000,
                buffer_frames: Some(256),
                latency_frames: None,
            },
            &[true, true],
        )
        .unwrap();
        app.recording.settings.test_device = Some(source);

        // Before enabling monitoring, no default has been queried.
        assert!(app.recording.default_input_unknown());
        app.find_default_input_for(&RecordingAction::SetMonitoring(true));
        assert_eq!(app.recording.audio_device(), Some("test:default"));
        let gen_id = app.workspace.as_ref().unwrap().session.stamp().generation;
        let scope = app
            .recording
            .monitor_scope(gen_id, &app.playback, &app.settings.current)
            .expect("system default should build a monitor scope");
        assert_eq!(scope.device, "test:default");
    }

    #[test]
    fn f2068_missing_saved_device_falls_back_to_system_default_and_picker_offers_system_default() {
        #[derive(Default)]
        struct Store(String);
        impl eframe::Storage for Store {
            fn get_string(&self, _key: &str) -> Option<String> {
                (!self.0.is_empty()).then(|| self.0.clone())
            }
            fn set_string(&mut self, _key: &str, value: String) {
                self.0 = value;
            }
            fn flush(&mut self) {}
        }

        let mut original = RecordingState::default();
        original.set_test_audio_inputs(Some("test:gone"), &[("test:gone", 2)]);
        let mut store = Store::default();
        original.save_input_device(&mut store);

        let mut recording = RecordingState::default();
        recording.load_input_device(Some(&store));
        recording.set_audio_inventory(Some(vec![audio_device(
            "test:default",
            "Built-in Mic",
            true,
        )]));
        // Saved device is missing, so audio_device falls back to the system default.
        assert!(recording.settings.audio_device.is_none());
        assert_eq!(recording.pending_input.as_deref(), Some("test:gone"));
        assert_eq!(recording.audio_device(), Some("test:default"));

        // PreferencesWindow.cs:1586 shows "System default" as the first option.
        let ctx = Context::default();
        ctx.enable_accesskit();
        crate::theme::install_offscreen(&ctx, false);
        let mut prefs = crate::settings::Preferences::default();
        prefs.language = crate::settings::Language::English;
        let mut run = |recording: &mut RecordingState, events| -> FullOutput {
            ctx.run(
                RawInput {
                    screen_rect: Some(Rect::from_min_max(pos2(0., 0.), pos2(600., 600.))),
                    events,
                    ..Default::default()
                },
                |ctx| {
                    egui::CentralPanel::default().show(ctx, |ui| {
                        let mut actions = Vec::new();
                        recording.show_input_setup(ui, None, &mut prefs, &mut actions);
                    });
                },
            )
        };
        let out = run(&mut recording, vec![]);
        let nodes = &out.platform_output.accesskit_update.as_ref().unwrap().nodes;
        assert!(
            nodes.iter().any(|(_, n)| {
                n.label() == Some("Selected device unavailable")
                    || n.value() == Some("Selected device unavailable")
            }),
            "missing saved device should keep its unavailable note"
        );
        let combo = nodes
            .iter()
            .find_map(|(id, n)| {
                (n.value() == Some("System default (Built-in Mic)")
                    && n.supports_action(accesskit::Action::Click))
                .then_some(*id)
            })
            .expect("combo box should show System default (Built-in Mic)");
        let opened = run(
            &mut recording,
            vec![Event::AccessKitActionRequest(accesskit::ActionRequest {
                target: combo,
                action: accesskit::Action::Click,
                data: None,
            })],
        );
        let default_item = opened
            .platform_output
            .accesskit_update
            .as_ref()
            .unwrap()
            .nodes
            .iter()
            .find_map(|(id, n)| {
                (n.label() == Some("System default") && n.supports_action(accesskit::Action::Click))
                    .then_some(*id)
            })
            .expect("popup should list System default");
        run(
            &mut recording,
            vec![Event::AccessKitActionRequest(accesskit::ActionRequest {
                target: default_item,
                action: accesskit::Action::Click,
                data: None,
            })],
        );
        assert!(recording.settings.audio_device.is_none());
        assert!(recording.pending_input.is_none());
        assert_eq!(recording.audio_device(), Some("test:default"));
    }

    #[test]
    fn f0859_mcp_still_requires_an_explicit_device_and_missing_default_reports_clear_error() {
        let ctx = Context::default();
        let mut app = armed_audio_app(&ctx);
        let track = app.workspace.as_ref().unwrap().session.track_id(0).unwrap();
        app.recording
            .set_audio_inventory(Some(vec![audio_device("test:default", "Mic", true)]));
        // Even with a system default available, MCP still needs an explicitly chosen input.
        assert_eq!(app.recording.audio_device(), Some("test:default"));
        assert!(app.needs_a_chosen_input(track));

        // When no system default exists, starting a take reports the clear error.
        app.recording.set_audio_inventory(Some(vec![]));
        assert!(!app.recording.may_have_input());
        assert!(app.recording.audio_device().is_none());
        let err = match app
            .recording
            .input_settings(&app.settings.current)
            .input_device()
        {
            Ok(_) => panic!("missing default input should error"),
            Err(err) => err,
        };
        assert_eq!(
            err,
            "No audio input was found. Connect one or select it in Recording."
        );
    }

    #[test]
    fn f2068_active_asio_output_is_used_as_default_input_until_stopped() {
        let mut recording = RecordingState::default();
        let config = ndms_io::InputConfig {
            device_id: "asio:Demo".into(),
            device_name: "Demo ASIO".into(),
            sample_rate: 48_000,
            channels: 2,
            buffer_frames: Some(256),
            latency_frames: None,
        };
        let active = [true, true];
        let names = [String::from("In 1"), String::from("In 2")];
        let asio = Some(AsioInput {
            config: &config,
            active_channels: &active,
            names: &names,
        });
        recording.find_default_input(asio);
        assert_eq!(recording.audio_device(), Some("asio:Demo"));
        recording.sync_asio_input(asio);
        assert_eq!(recording.audio_device(), Some("asio:Demo"));
        recording.sync_asio_input(None);
        assert!(recording.audio_device().is_none());
        assert!(recording.default_input_unknown());
    }
}
