// SPDX-License-Identifier: AGPL-3.0-only

use super::*;
use crate::settings::loc;
use crate::settings::{ConnectionPage, Language};
use serde::{Deserialize, Serialize};

const OUTPUT_KEY: &str = "audio_output_device";
pub(super) const SAMPLE_RATES: [Option<u32>; 5] =
    [None, Some(44_100), Some(48_000), Some(88_200), Some(96_000)];

/// The user's connection request survives a temporary shared or silent fallback.
/// Live stream handles, routing approvals and project data are never restored here.
#[derive(Clone, Default, Debug, Deserialize, Serialize, PartialEq, Eq)]
#[serde(default)]
pub(super) struct Preference {
    pub(super) device_id: Option<String>,
    pub(super) sample_rate: Option<u32>,
    pub(super) buffer_frames: Option<u32>,
    pub(super) exclusive: bool,
    /// The device that opened in exclusive mode, also when the request is the system default.
    pub(super) exclusive_device: Option<String>,
    pub(super) asio: Option<Driver>,
}

#[derive(Clone, Debug, Deserialize, Serialize, PartialEq, Eq)]
pub(super) struct Driver {
    pub(super) id: String,
    /// Registration name. It finds the driver after an update changes its class ID.
    #[serde(default)]
    pub(super) name: String,
    pub(super) input_pair: u16,
    pub(super) output_pair: u16,
}

#[cfg(any(all(windows, target_pointer_width = "64"), test))]
impl Driver {
    pub(super) fn device_id(&self) -> String {
        format!("asio:{}", self.id)
    }

    pub(super) fn label(&self) -> &str {
        if self.name.is_empty() {
            &self.id
        } else {
            &self.name
        }
    }

    pub(super) fn main(&self) -> ChannelPair {
        ChannelPair {
            left: self.output_pair,
            right: self.output_pair + 1,
        }
    }
}

impl Preference {
    pub(super) fn native(route: &OutputRoute) -> Self {
        Self {
            device_id: route.settings.device_id.clone(),
            sample_rate: route.settings.sample_rate,
            buffer_frames: route.settings.buffer_frames,
            exclusive: route.mode.is_exclusive(),
            exclusive_device: None,
            asio: None,
        }
    }

    pub(super) fn load(storage: Option<&dyn eframe::Storage>) -> Self {
        let mut saved: Self = storage
            .and_then(|storage| eframe::get_value(storage, OUTPUT_KEY))
            .unwrap_or_default();
        if !SAMPLE_RATES.contains(&saved.sample_rate) {
            saved.sample_rate = None;
        }
        if !status_audio::BUFFER_SIZES.contains(&saved.buffer_frames) {
            saved.buffer_frames = None;
        }
        // An empty ID would open whichever driver is listed first.
        saved.asio = saved.asio.filter(|driver| !driver.id.is_empty());
        if let Some(driver) = &mut saved.asio {
            driver.input_pair = driver.input_pair.min(1023);
            driver.output_pair = driver.output_pair.min(1023);
        }
        saved
    }

    fn native_route(&self) -> OutputRoute {
        let settings = OutputSettings {
            device_id: self.device_id.clone(),
            sample_rate: self.sample_rate,
            buffer_frames: self.buffer_frames,
            ..Default::default()
        };
        #[cfg(any(test, all(windows, target_pointer_width = "64")))]
        if self.exclusive {
            return OutputRoute {
                settings,
                mode: OutputMode::WasapiExclusive,
                attempt: None,
            };
        }
        settings.into()
    }
}

impl Playback {
    pub(crate) fn load_audio_settings(
        &mut self,
        storage: Option<&dyn eframe::Storage>,
        devices: &mut Devices,
    ) {
        self.load_output_pairs(storage);
        self.preferred = Preference::load(storage);
        devices.drafts[0] = self.preferred.native_route();
        self.route = devices.drafts[0].clone();
        #[cfg(any(test, all(windows, target_pointer_width = "64")))]
        if let Some(driver) = &self.preferred.asio {
            let id = format!("asio:{}", driver.id);
            let first = self
                .output_pairs
                .get(&id)
                .map_or(driver.output_pair, |pairs| pairs.main.left.min(1023));
            self.route = OutputSettings {
                device_id: Some(id),
                sample_rate: self.preferred.sample_rate,
                pair: ChannelPair {
                    left: first,
                    right: first + 1,
                },
                ..Default::default()
            }
            .into();
            #[cfg(all(windows, target_pointer_width = "64"))]
            devices.asio.restore(driver, first);
        }
    }

    pub(crate) fn save_audio_settings(&self, storage: &mut dyn eframe::Storage) {
        self.save_output_pairs(storage);
        eframe::set_value(storage, OUTPUT_KEY, &self.preferred);
    }
}

fn format_settings(
    ui: &mut Ui,
    draft: &mut OutputSettings,
    device_rate: Option<u32>,
    language: Language,
) {
    let rate_label = |value: Option<u32>| {
        value.map_or_else(|| language.text("Device default").to_owned(), sample_rate)
    };
    ui.horizontal_wrapped(|ui| {
        let label = ui.label(language.text("Sample rate"));
        egui::ComboBox::from_id_salt("output-rate")
            .selected_text(rate_label(draft.sample_rate))
            .show_ui(ui, |ui| {
                for rate in SAMPLE_RATES {
                    ui.selectable_value(&mut draft.sample_rate, rate, rate_label(rate));
                }
            })
            .response
            .labelled_by(label.id);
        let label = ui.label(language.text("Buffer size"));
        let buffer_label = |frames| {
            status_audio::buffer_label(language, draft.sample_rate.or(device_rate), frames)
        };
        egui::ComboBox::from_id_salt("output-buffer")
            .selected_text(buffer_label(draft.buffer_frames))
            .show_ui(ui, |ui| {
                for frames in status_audio::BUFFER_SIZES {
                    ui.selectable_value(&mut draft.buffer_frames, frames, buffer_label(frames));
                }
            })
            .response
            .labelled_by(label.id);
    });
}

impl Devices {
    fn refresh_audio(&mut self) {
        self.editing_device = None;
        self.settings_audio = Some(ndms_io::enumerate_audio().map_err(|error| error.to_string()));
        #[cfg(all(windows, target_pointer_width = "64"))]
        self.asio.refresh();
    }

    #[cfg(all(windows, target_pointer_width = "64"))]
    pub(crate) fn sync_asio_rate(&mut self, playback: &Playback) {
        self.drafts[self.active_draft].settings.sample_rate = playback.preferred.sample_rate;
    }

    pub(crate) fn sync_buffer(&mut self, playback: &Playback) {
        let draft = &mut self.drafts[self.active_draft];
        if draft.settings.device_id == playback.preferred.device_id {
            draft.settings.buffer_frames = playback.preferred.buffer_frames;
        }
    }

    pub(crate) fn audio_panel(
        &mut self,
        ui: &mut Ui,
        playback: &Playback,
        has_project: bool,
        capture_active: bool,
        page: Option<ConnectionPage>,
        language: Language,
    ) -> Option<crate::Action> {
        if !cfg!(test) && page.is_some() && self.settings_audio.is_none() {
            self.refresh_audio();
        }
        let mut refresh = false;
        let mut action = None;
        ui.label(strong(loc("Audio output"), 16.0));
        ui.horizontal(|ui| {
            ui.label(secondary(loc("Device")));
            if ui.add(quiet_button(loc("Refresh devices"))).clicked() {
                refresh = true;
            }
        });
        ui.horizontal(|ui| {
            ui.selectable_value(&mut self.active_draft, 0, loc("Primary route"));
            ui.selectable_value(&mut self.active_draft, 1, loc("Backup route"));
        });
        let route = &mut self.drafts[self.active_draft];
        let draft = &mut route.settings;
        let choice = |settings: &OutputSettings| {
            (
                settings.device_id.clone(),
                settings.sample_rate,
                settings.buffer_frames,
            )
        };
        let chosen = choice(draft);
        let idle = !playback.preparing && !capture_active;
        let active_id = draft.device_id.as_deref();
        let inventory = if page.is_some() {
            self.settings_audio.as_ref().map(|v| v.as_deref())
        } else {
            self.inventory
                .as_ref()
                .map(|v| v.as_ref().map(|i| i.audio.as_slice()))
        };
        let audio = inventory.and_then(Result::ok).unwrap_or_default();
        let device = select_device(audio, active_id);
        let label = match (device, active_id) {
            (Some(device), None) => format!("System default ({})", device.name),
            (Some(device), Some(_)) => device.name.clone(),
            (None, None) => "System default".into(),
            (None, Some(_)) => "Selected device unavailable".into(),
        };
        ui.add_enabled_ui(idle, |ui| {
            egui::ComboBox::from_id_salt("output-device")
                .selected_text(label)
                .width(370.0)
                .show_ui(ui, |ui| {
                    ui.selectable_value(&mut draft.device_id, None, loc("System default"));
                    for device in audio
                        .iter()
                        .filter(|device| device.output_channels.is_some_and(|count| count > 0))
                    {
                        ui.selectable_value(
                            &mut draft.device_id,
                            Some(device.id.clone()),
                            &device.name,
                        );
                    }
                });
        });
        let device = select_device(audio, draft.device_id.as_deref());
        let device_id = device
            .map(|device| device.id.clone())
            .or_else(|| draft.device_id.clone());
        let editing_device = device_id.clone().map(|id| (self.active_draft, id));
        let saved = device_id
            .as_deref()
            .and_then(|id| playback.output_pairs.get(id).copied())
            .unwrap_or_default();
        if self.editing_device != editing_device {
            #[cfg(target_os = "macos")]
            {
                self.output_names = device
                    .map(AudioDeviceInfo::output_channel_names)
                    .unwrap_or_default();
            }
            saved.write(draft);
            self.editing_device = editing_device;
        }
        if page != Some(ConnectionPage::Outputs) {
            #[cfg(any(all(windows, target_pointer_width = "64"), test))]
            ui.vertical(|ui| wasapi::select_mode(ui, &mut route.mode));
            ui.add_enabled_ui(idle, |ui| {
                format_settings(
                    ui,
                    draft,
                    device.and_then(|device| device.sample_rate),
                    language,
                );
            });
        }
        let live = playback
            .output
            .as_ref()
            .filter(|output| {
                output.is_available()
                    && playback.route.mode.is_exclusive() == route.mode.is_exclusive()
            })
            .map(Output::config);
        let channels = output_routing::device_output_channels(
            device_id.as_deref(),
            device.and_then(|device| device.output_channels),
            live,
        );
        let before = OutputPairs::from(draft);
        let routes_live = device_id
            .as_deref()
            .is_some_and(|id| playback.routes_live(id));
        let editable = !playback.preparing && channels > 0 && (!capture_active || routes_live);
        if page != Some(ConnectionPage::Audio) {
            ui.add_enabled_ui(editable, |ui| {
                output_routing::pair_picker(
                    ui,
                    "Main",
                    &mut draft.pair,
                    draft.cue_pair,
                    channels,
                    &self.output_names,
                );
                cue_channels(ui, draft, channels, &self.output_names);
                if channels > 1 {
                    ui.collapsing(loc("Individual channels"), |ui| {
                        ui.horizontal(|ui| {
                            channel(ui, "Left", &mut draft.pair.left, channels);
                            channel(ui, "Right", &mut draft.pair.right, channels);
                        });
                        if let Some(cue) = &mut draft.cue_pair
                            && !output_routing::too_narrow_for_cue(channels)
                        {
                            ui.horizontal(|ui| {
                                channel(ui, "Cue left", &mut cue.left, channels);
                                channel(ui, "Cue right", &mut cue.right, channels);
                            });
                        }
                    });
                }
            });
        }
        let after = OutputPairs::from(draft);
        let edited = after != before
            && draft.validate_channels(u16::MAX).is_ok()
            && (after.main == saved.main || after.main.available(channels) == Some(after.main))
            && (after.cue == saved.cue
                || after
                    .cue
                    .is_none_or(|cue| cue.available(channels) == Some(cue)));
        if page != Some(ConnectionPage::Audio)
            && let Some(id) = device_id
        {
            let saved = playback.output_click.get(&id).copied().unwrap_or_default();
            let mut click = saved;
            ui.add_enabled_ui(editable, |ui| {
                click.picker(ui, draft.cue_pair.is_some());
            });
            if edited {
                action = Some(crate::Action::SetOutputPairs(id, after));
            } else if click != saved {
                action = Some(crate::Action::SetClickOutput(id, click));
            }
        }
        let mut candidate = route.clone();
        if after == saved || edited {
            let available = after.available(channels);
            if after != available && channels > 0 {
                let main = output_routing::pair_label(available.main, &[]);
                let cue = available.cue.map_or_else(
                    || "Off".into(),
                    |pair| output_routing::pair_label(pair, &[]),
                );
                ui.label(secondary(format!(
                    "Some saved channels are unavailable. Main · {main}    Cue · {cue}"
                )));
            }
            available.write(&mut candidate.settings);
        }
        let routing = candidate.settings.validate_channels(channels);
        let changed = candidate != playback.route;
        let label = if playback.output.is_none() {
            "Connect output"
        } else if changed {
            "Apply output"
        } else {
            "Reconnect output"
        };
        let ready = has_project && idle && routing.is_ok();
        // A device, a rate and a buffer size apply as soon as they are picked
        // (PreferencesWindow.cs 367 and 372, PreferencesWindow.AudioIo.cs 43). Exclusive output
        // silences other applications, so it keeps its button, as do ASIO and the backup route.
        let picked = chosen != choice(&candidate.settings)
            && self.active_draft == 0
            && !candidate.mode.is_exclusive()
            && asio_id(&playback.route.settings).is_none();
        let pressed = ui.add_enabled(ready, primary_button(label)).clicked();
        if ready && (pressed || picked) {
            action = Some(crate::Action::Connect(candidate));
        }
        if !has_project {
            ui.label(secondary(loc(
                "Open or create a project to connect an output.",
            )));
        } else if channels > 0
            && let Err(error) = routing
        {
            ui.label(secondary(error.to_string()));
        }
        if let Some(Err(error)) = inventory {
            ui.label(RichText::new(error).color(crate::theme::role("Danger")));
        }
        if let Some(error) = &playback.error {
            ui.label(RichText::new(error).color(crate::theme::role("Danger")));
        }
        #[cfg(all(windows, target_pointer_width = "64"))]
        if let Some(GraphRequest {
            destination: GraphDestination::Open { route, .. },
            ..
        }) = &playback.pending
            && let OutputMode::WasapiSharedFallback(reason) = &route.mode
        {
            ui.label(RichText::new(reason).color(crate::theme::role("Warning")));
            ui.label(secondary(loc("Connecting WASAPI shared output.")));
        }
        #[cfg(all(windows, target_pointer_width = "64"))]
        {
            ui.separator();
            if let Some(next) = self.asio.show(
                ui,
                playback,
                has_project,
                capture_active,
                route.settings.sample_rate,
            ) {
                action = Some(next);
            }
        }
        ui.separator();
        playback.device_details(ui);

        if refresh {
            if page.is_some() {
                self.refresh_audio();
            } else {
                self.refresh();
            }
        }
        action
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::playback::asio::startup_tests::host::script;

    #[derive(Default)]
    struct Memory(BTreeMap<String, String>);
    impl eframe::Storage for Memory {
        fn get_string(&self, key: &str) -> Option<String> {
            self.0.get(key).cloned()
        }
        fn set_string(&mut self, key: &str, value: String) {
            self.0.insert(key.to_owned(), value);
        }
        fn flush(&mut self) {}
    }

    #[test]
    fn f2056_device_request_survives_fallback_and_play_reopens_it() {
        let mut store = Memory::default();
        let request = OutputRoute {
            settings: OutputSettings {
                device_id: Some("wasapi:synthetic".into()),
                sample_rate: Some(88_200),
                buffer_frames: Some(256),
                ..Default::default()
            },
            mode: OutputMode::WasapiExclusive,
            attempt: None,
        };
        let mut original = Playback {
            preferred: Preference::native(&request),
            route: request
                .wasapi_fallback(&ndms_io::IoError::UnsupportedOutputConfig)
                .unwrap(),
            ..Default::default()
        };
        original.save_audio_settings(&mut store);
        let mut devices = Devices::default();
        let mut reopened = Playback::default();
        reopened.load_audio_settings(Some(&store), &mut devices);
        assert!(devices.drafts[0] == request);
        assert!(reopened.route == request);
        assert!(reopened.output.is_none() && reopened.mapped_output.is_none());
        let session = ProjectSession::new(ProjectDocument::new());
        let tempo = session.playback_tempo().unwrap();
        // This test once expected Play to refuse until the user connects again. Nota opens its
        // saved request itself (AudioSessionManager.cpp lines 66 to 111, MiniaudioDriver.cpp
        // lines 100 to 107), so Play now opens the exclusive device and, below, the driver.
        script(|script| *script = Default::default());
        reopened
            .play(&Context::default(), &session, &tempo, 0.0)
            .unwrap();
        script(|script| assert_eq!(script.exclusive_opened, [request.settings]));
        assert!(reopened.connecting_output() && reopened.mapped_output.is_none());
        reopened.disconnect_output();

        original.preferred.asio = Some(Driver {
            id: "mock".into(),
            name: "Mock".into(),
            input_pair: 4,
            output_pair: 2,
        });
        original.route = OutputRoute::default();
        original.output_pairs.insert(
            "asio:mock".into(),
            OutputPairs {
                main: ChannelPair { left: 6, right: 7 },
                cue: Some(ChannelPair::default()),
            },
        );
        original.save_audio_settings(&mut store);
        reopened.load_audio_settings(Some(&store), &mut devices);
        assert_eq!(reopened.preferred, original.preferred);
        assert_eq!(
            reopened.route.settings.device_id.as_deref(),
            Some("asio:mock")
        );
        assert_eq!(
            reopened.route.settings.pair,
            ChannelPair { left: 6, right: 7 }
        );
        assert_eq!(reopened.route.settings.sample_rate, Some(88_200));
        assert!(reopened.output.is_none() && reopened.mapped_output.is_none());

        script(|script| {
            *script = Default::default();
            script.installed = vec![ndms_io::AsioDriver {
                id: "mock".into(),
                key: "Mock".into(),
                name: "Mock ASIO".into(),
            }];
        });
        let request = OutputSettings {
            sample_rate: Some(88_200),
            cue_pair: Some(ChannelPair::default()),
            ..reopened.route.settings.clone()
        };
        reopened
            .play(&Context::default(), &session, &tempo, 0.0)
            .unwrap();
        script(|script| assert_eq!(script.opened, [("mock".to_owned(), 4, request)]));
        assert!(reopened.connecting_output() && reopened.mapped_output.is_none());
    }

    #[test]
    fn f2056_legacy_and_invalid_settings_do_not_apply_unknown_formats() {
        let mut store = Memory::default();
        assert_eq!(Preference::load(Some(&store)), Preference::default());
        eframe::set_value(
            &mut store,
            OUTPUT_KEY,
            &Preference {
                sample_rate: Some(1),
                buffer_frames: Some(0),
                ..Default::default()
            },
        );
        assert_eq!(Preference::load(Some(&store)), Preference::default());
    }
}

#[cfg(test)]
pub(super) fn click_label(output: &egui::FullOutput, label: &str) -> Vec<egui::Event> {
    let nodes = &output
        .platform_output
        .accesskit_update
        .as_ref()
        .unwrap()
        .nodes;
    let target = nodes
        .iter()
        .find(|(_, node)| node.label() == Some(label) || node.value() == Some(label))
        .unwrap_or_else(|| {
            panic!(
                "Missing {label} in {:?}",
                nodes
                    .iter()
                    .filter_map(|(_, n)| n.label().or(n.value()))
                    .collect::<Vec<_>>()
            )
        })
        .0;
    vec![egui::Event::AccessKitActionRequest(
        egui::accesskit::ActionRequest {
            action: egui::accesskit::Action::Click,
            target,
            data: None,
        },
    )]
}

#[test]
fn f1984_settings_dispatch_the_requested_format_and_live_mono_cue() {
    use crate::Action;
    let ctx = Context::default();
    crate::theme::install_offscreen(&ctx, false);
    ctx.enable_accesskit();
    let playback = Playback::default();
    let mut devices = Devices {
        settings_audio: Some(Ok(vec![AudioDeviceInfo {
            id: "test:three".into(),
            name: "Synthetic".into(),
            is_default_output: true,
            is_default_input: false,
            input_channels: None,
            output_channels: Some(3),
            sample_rate: Some(48_000),
            buffer_frames: Some(128),
        }])),
        ..Default::default()
    };
    devices.drafts[0].settings.sample_rate = Some(48_000);
    devices.drafts[0].settings.buffer_frames = Some(128);
    let mut settings = crate::settings::Settings::default();
    settings.open_audio();
    let mut frame = |events, capture| {
        let mut action = None;
        let output = ctx.run(
            egui::RawInput {
                screen_rect: Some(egui::Rect::from_min_size(
                    egui::Pos2::ZERO,
                    egui::vec2(1200.0, 1000.0),
                )),
                events,
                ..Default::default()
            },
            |ctx| {
                settings.show(ctx, true, &[], &[], None, |page, ui, draft| {
                    action = devices.audio_panel(
                        ui,
                        &playback,
                        true,
                        capture,
                        Some(page),
                        draft.ui_language(),
                    );
                })
            },
        );
        (output, action)
    };
    // PreferencesWindow.cs 367 and 372 apply each choice at once.
    for (current, choice, buffer) in [
        ("48 kHz", "44.1 kHz", Some(128)),
        ("128    2.9 ms", "256    5.8 ms", Some(256)),
    ] {
        let (view, _) = frame(vec![], false);
        let (menu, action) = frame(click_label(&view, current), false);
        assert!(action.is_none());
        let (_, Some(Action::Connect(route))) = frame(click_label(&menu, choice), false) else {
            panic!("{choice} was not applied")
        };
        assert_eq!(route.settings.sample_rate, Some(44_100));
        assert_eq!(route.settings.buffer_frames, buffer);
        egui::Popup::close_all(&ctx);
        assert!(frame(vec![], false).1.is_none(), "one request per choice");
    }
    let (locked, _) = frame(vec![], true);
    assert!(
        frame(click_label(&locked, "Connect output"), true)
            .1
            .is_none()
    );
    let (view, _) = frame(vec![], false);
    let (view, Some(Action::Connect(route))) = frame(click_label(&view, "Connect output"), false)
    else {
        panic!("expected a connection request")
    };
    assert_eq!(route.settings.sample_rate, Some(44_100));
    assert_eq!(route.settings.buffer_frames, Some(256));
    frame(click_label(&view, "Outputs"), false);
    let (view, _) = frame(vec![], false);
    let (_, Some(Action::SetOutputPairs(id, pairs))) =
        frame(click_label(&view, "Separate Cue output"), false)
    else {
        panic!("expected a live route change")
    };
    assert_eq!(id, "test:three");
    assert_eq!(pairs.cue, Some(ChannelPair { left: 2, right: 2 }));
    assert!(playback.output.is_none());
}

/// PreferencesWindow.AudioIo.cs 43 and AudioDeviceChoice.cs 14-21.
#[test]
fn f2062_picking_an_output_switches_to_it_with_its_own_pairs() {
    use crate::Action;
    let ctx = Context::default();
    crate::theme::install_offscreen(&ctx, false);
    ctx.enable_accesskit();
    let device = |id: &str, name: &str, default, channels| AudioDeviceInfo {
        id: id.into(),
        name: name.into(),
        is_default_output: default,
        is_default_input: false,
        input_channels: None,
        output_channels: Some(channels),
        sample_rate: Some(48_000),
        buffer_frames: Some(128),
    };
    let mut playback = Playback::default();
    let second = ChannelPair { left: 2, right: 3 };
    playback.output_pairs.insert(
        "test:wide".into(),
        OutputPairs {
            main: second,
            cue: None,
        },
    );
    let mut devices = Devices {
        settings_audio: Some(Ok(vec![
            device("test:plain", "Plain", true, 2),
            device("test:wide", "Wide", false, 4),
        ])),
        ..Default::default()
    };
    let mut frame = |devices: &mut Devices, events, capture| {
        let mut action = None;
        let output = ctx.run(
            egui::RawInput {
                screen_rect: Some(egui::Rect::from_min_size(
                    egui::Pos2::ZERO,
                    egui::vec2(1200.0, 1000.0),
                )),
                events,
                ..Default::default()
            },
            |ctx| {
                egui::CentralPanel::default().show(ctx, |ui| {
                    action = devices.audio_panel(
                        ui,
                        &playback,
                        true,
                        capture,
                        Some(ConnectionPage::Audio),
                        Language::English,
                    );
                });
            },
        );
        (output, action)
    };
    let current = "System default (Plain)";
    let (view, _) = frame(&mut devices, vec![], true);
    let (locked, _) = frame(&mut devices, click_label(&view, current), true);
    assert!(
        !format!("{:?}", locked.platform_output.accesskit_update).contains("\"Wide\""),
        "a take keeps its device"
    );
    type FrameFn<'a> = &'a mut dyn FnMut(
        &mut Devices,
        Vec<egui::Event>,
        bool,
    ) -> (egui::FullOutput, Option<Action>);
    let pick = |frame: FrameFn<'_>, devices: &mut Devices, from: &str, to: &str| {
        let (view, _) = frame(devices, vec![], false);
        let (menu, _) = frame(devices, click_label(&view, from), false);
        let action = frame(devices, click_label(&menu, to), false).1;
        egui::Popup::close_all(&ctx);
        action
    };
    let Some(Action::Connect(route)) = pick(&mut frame, &mut devices, current, "Wide") else {
        panic!("the device was not opened")
    };
    assert_eq!(route.settings.device_id.as_deref(), Some("test:wide"));
    assert_eq!(route.settings.pair, second);
    assert!(pick(&mut frame, &mut devices, "Wide", "Plain").is_some());

    // The backup route and exclusive output wait for their button.
    devices.drafts[0].mode = super::OutputMode::WasapiExclusive;
    assert!(pick(&mut frame, &mut devices, "Plain", "Wide").is_none());
    devices.active_draft = 1;
    assert!(pick(&mut frame, &mut devices, current, "Wide").is_none());
}

#[cfg(any(test, all(windows, target_pointer_width = "64")))]
pub(super) fn asio_input_picker(
    ui: &mut Ui,
    names: &[String],
    supported: &[bool],
    current: &mut u16,
) {
    let label = |index: usize| {
        let first = names.get(index).map(String::as_str).unwrap_or_default();
        if let Some(next) = names.get(index + 1) {
            format!("{} / {} · {first} + {next}", index + 1, index + 2)
        } else {
            format!("{} · {first}", index + 1)
        }
    };
    ui.horizontal_wrapped(|ui| {
        let caption = ui.label(loc("ASIO input pair"));
        let index = usize::from(*current);
        let selected = if index < names.len() {
            label(index)
        } else {
            format!("{} (unavailable)", index + 1)
        };
        egui::ComboBox::from_id_salt("asio-input-pair")
            .selected_text(selected)
            .show_ui(ui, |ui| {
                for first in (0..names.len()).step_by(2) {
                    let available = supported
                        .get(first..(first + 2).min(names.len()))
                        .is_some_and(|lanes| lanes.iter().all(|lane| *lane));
                    ui.add_enabled_ui(available, |ui| {
                        ui.selectable_value(current, first as u16, label(first));
                    });
                }
            })
            .response
            .labelled_by(caption.id);
    });
}

#[test]
fn f2068_named_asio_inputs_include_last_mono_and_skip_unsupported_lanes() {
    let ctx = Context::default();
    ctx.enable_accesskit();
    let names = ["Mic L", "Mic R", "Aux L", "Aux R", "Talkback"].map(String::from);
    let frame = |current: &mut u16, events| {
        ctx.run(
            egui::RawInput {
                events,
                ..Default::default()
            },
            |ctx| {
                egui::CentralPanel::default().show(ctx, |ui| {
                    asio_input_picker(ui, &names, &[true, true, true, false, true], current)
                });
            },
        )
    };
    let mut current = 0;
    for (choice, expected) in [("3 / 4 · Aux L + Aux R", 0), ("5 · Talkback", 4)] {
        let start = frame(&mut current, vec![]);
        let menu = frame(&mut current, click_label(&start, "1 / 2 · Mic L + Mic R"));
        frame(&mut current, click_label(&menu, choice));
        assert_eq!(current, expected);
        egui::Popup::close_all(&ctx);
    }
}
