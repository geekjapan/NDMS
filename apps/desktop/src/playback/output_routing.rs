// SPDX-License-Identifier: AGPL-3.0-only

use super::*;

use ndms_engine::ClickDestination;

const STORAGE_KEY: &str = "audio_output_pairs";
const CLICK_STORAGE_KEY: &str = "audio_output_click";

pub(super) fn device_output_channels(
    device_id: Option<&str>,
    reported: Option<u16>,
    live: Option<&ndms_io::OutputConfig>,
) -> u16 {
    live.filter(|output| !output.is_silent() && Some(output.device_id.as_str()) == device_id)
        .map_or(reported.unwrap_or(0), |output| output.channels)
}

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq, serde::Deserialize, serde::Serialize)]
pub(crate) struct ClickOutput {
    destination: ClickDestination,
    db: i8,
}

impl ClickOutput {
    pub(super) fn picker(&mut self, ui: &mut Ui, has_cue: bool) {
        let text = |destination| match destination {
            ClickDestination::Main => "Main",
            ClickDestination::Cue => "Cue",
            ClickDestination::Both => "Both",
        };
        ui.horizontal_wrapped(|ui| {
            let click = ui.label(secondary("Click"));
            egui::ComboBox::from_id_salt("output-click")
                .selected_text(text(self.destination))
                .show_ui(ui, |ui| {
                    ui.selectable_value(&mut self.destination, ClickDestination::Main, "Main");
                    ui.add_enabled_ui(has_cue, |ui| {
                        ui.selectable_value(&mut self.destination, ClickDestination::Cue, "Cue");
                        ui.selectable_value(&mut self.destination, ClickDestination::Both, "Both");
                    });
                })
                .response
                .labelled_by(click.id);
            let level = ui.label(secondary("Click level"));
            let db_label = |db| {
                if db <= -60 {
                    "Off".into()
                } else {
                    format!("{db} dB")
                }
            };
            egui::ComboBox::from_id_salt("output-click-level")
                .selected_text(db_label(self.db))
                .show_ui(ui, |ui| {
                    for db in [-60, -18, -12, -9, -6, -3, 0, 3, 6] {
                        ui.selectable_value(&mut self.db, db, db_label(db));
                    }
                })
                .response
                .labelled_by(level.id);
        });
    }

    fn apply(self, output: &mut Output, cue_configured: bool) {
        let gain = if self.db <= -60 {
            0.0
        } else {
            10.0_f32.powf(f32::from(self.db.min(6)) / 20.0)
        };
        let destination = if cue_configured {
            self.destination
        } else {
            ClickDestination::Main
        };
        output.control().set_click_output(destination, gain);
    }
}

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq, serde::Deserialize, serde::Serialize)]
pub(crate) struct OutputPairs {
    pub(super) main: ChannelPair,
    pub(super) cue: Option<ChannelPair>,
}

impl OutputPairs {
    pub(super) fn from(settings: &OutputSettings) -> Self {
        Self {
            main: settings.pair,
            cue: settings.cue_pair,
        }
    }

    pub(super) fn write(self, settings: &mut OutputSettings) {
        settings.pair = self.main;
        settings.cue_pair = self.cue;
    }

    pub(super) fn available(self, channels: u16) -> Self {
        let fits = |pair: ChannelPair| {
            pair.left != pair.right && pair.left < channels && pair.right < channels
        };
        let main = if fits(self.main) {
            self.main
        } else {
            ChannelPair::default()
        };
        let cue = self.cue.filter(|cue| {
            fits(*cue)
                && ![main.left, main.right].contains(&cue.left)
                && ![main.left, main.right].contains(&cue.right)
        });
        Self { main, cue }
    }
}

impl Playback {
    pub(crate) fn load_output_pairs(&mut self, storage: Option<&dyn eframe::Storage>) {
        self.output_pairs = storage
            .and_then(|storage| eframe::get_value(storage, STORAGE_KEY))
            .unwrap_or_default();
        self.output_click = storage
            .and_then(|storage| eframe::get_value(storage, CLICK_STORAGE_KEY))
            .unwrap_or_default();
    }

    pub(crate) fn save_output_pairs(&self, storage: &mut dyn eframe::Storage) {
        eframe::set_value(storage, STORAGE_KEY, &self.output_pairs);
        eframe::set_value(storage, CLICK_STORAGE_KEY, &self.output_click);
    }

    pub(crate) fn set_output_pairs(&mut self, device: String, pairs: OutputPairs) -> bool {
        self.output_pairs.insert(device.clone(), pairs);
        if pairs.cue.is_none()
            && let Some(click) = self.output_click.get_mut(&device)
        {
            click.destination = ClickDestination::Main;
        }
        let Some(output) = self
            .output
            .as_mut()
            .filter(|output| output.config().device_id == device)
        else {
            return true;
        };
        if !output.set_output_pairs(pairs.main, pairs.cue) {
            return false;
        }
        self.output_click
            .get(&device)
            .copied()
            .unwrap_or_default()
            .apply(output, pairs.cue.is_some());
        pairs.write(&mut self.route.settings);
        if let Some(mapped_session::ApprovedOutput::Device(route)) = &mut self.mapped_output
            && route.settings.device_id.as_deref() == Some(&device)
        {
            pairs.write(&mut route.settings);
        }
        true
    }

    pub(crate) fn set_click_output(&mut self, device: String, settings: ClickOutput) {
        self.output_click.insert(device.clone(), settings);
        if self
            .output
            .as_ref()
            .is_some_and(|output| output.config().device_id == device)
        {
            self.restore_click_output();
        }
    }

    pub(super) fn restore_click_output(&mut self) {
        if let Some(output) = &mut self.output
            && let Some(settings) = self.output_click.get(&output.config().device_id)
        {
            let cue_configured = self
                .output_pairs
                .get(&output.config().device_id)
                .map_or(output.config().cue_pair.is_some(), |pairs| {
                    pairs.cue.is_some()
                });
            settings.apply(output, cue_configured);
        }
    }

    fn restore_device_pairs<'a>(
        &self,
        settings: &mut OutputSettings,
        devices: &'a [AudioDeviceInfo],
    ) -> Option<&'a str> {
        let restored = self.apply_saved_device_pairs(settings, devices);
        if restored.is_none() && settings.device_id.is_none() && !self.output_pairs.is_empty() {
            OutputPairs::default().write(settings);
        }
        restored
    }

    pub(super) fn apply_saved_device_pairs<'a>(
        &self,
        settings: &mut OutputSettings,
        devices: &'a [AudioDeviceInfo],
    ) -> Option<&'a str> {
        let device = select_device(devices, settings.device_id.as_deref())?;
        let pairs = self.output_pairs.get(&device.id)?;
        pairs.available(device.output_channels?).write(settings);
        Some(&device.id)
    }

    pub(super) fn restore_output_pairs(&self, route: &mut OutputRoute) -> Option<String> {
        if self.output_pairs.is_empty() {
            return None;
        }
        let devices = ndms_io::enumerate_audio().ok()?;
        self.restore_device_pairs(&mut route.settings, &devices)
            .map(str::to_owned)
    }

    pub(super) fn negotiate_profiled_native_route(
        &self,
        mut route: OutputRoute,
    ) -> Result<(OutputRoute, OutputNegotiation), String> {
        let pairs_device = self.restore_output_pairs(&mut route);
        let negotiated = Output::negotiate(&route.settings).map_err(|error| error.to_string())?;
        Self::verify_pairs_device(pairs_device.as_deref(), &negotiated)?;
        Ok((route, negotiated))
    }

    pub(super) fn verify_pairs_device(
        expected: Option<&str>,
        negotiation: &OutputNegotiation,
    ) -> Result<(), String> {
        if expected.is_some_and(|id| {
            !negotiation.config().is_silent() && negotiation.config().device_id != id
        }) {
            return Err("The default audio output changed. Reconnect it in Audio settings.".into());
        }
        Ok(())
    }
}

#[cfg(any(test, all(windows, target_pointer_width = "64")))]
pub(super) fn asio_pair_fields(
    ui: &mut Ui,
    connected: Option<ChannelPair>,
    input_pair: &mut u16,
    output_pair: &mut u16,
) -> bool {
    let live = connected.is_some_and(|pair| pair.left != pair.right);
    let pair = |ui: &mut Ui, label, zero_based: &mut u16| {
        let caption = ui.label(secondary(label));
        let mut one_based = *zero_based + 1;
        if ui
            .add(egui::DragValue::new(&mut one_based).range(1..=1024))
            .labelled_by(caption.id)
            .changed()
        {
            *zero_based = one_based - 1;
        }
    };
    ui.horizontal_wrapped(|ui| {
        pair(ui, "First input channel", input_pair);
        if !live {
            pair(ui, "First output channel", output_pair);
        }
    });
    live
}

#[cfg(any(test, all(windows, target_pointer_width = "64")))]
pub(super) fn asio_output_pairs(
    ui: &mut Ui,
    names: &[String],
    supported: &[bool],
    setup: &mut OutputPairs,
) {
    let choices = (0..u16::try_from(names.len()).unwrap_or(0).saturating_sub(1))
        .map(|left| ChannelPair {
            left,
            right: left + 1,
        })
        .filter(|pair| pair.supported_by(supported));
    let label = |pair: ChannelPair| {
        let group = format!(
            "Output {}/{}",
            u32::from(pair.left) + 1,
            u32::from(pair.right) + 1
        );
        if !pair.supported_by(supported) {
            return format!("{group} (unavailable)");
        }
        let name = &names[usize::from(pair.left)];
        if name.trim().is_empty() {
            group
        } else {
            format!("{group} · {name}")
        }
    };
    let disjoint = |main: ChannelPair, cue: ChannelPair| {
        ![main.left, main.right].contains(&cue.left)
            && ![main.left, main.right].contains(&cue.right)
    };
    ui.horizontal_wrapped(|ui| {
        let main = ui.label(secondary("Main"));
        egui::ComboBox::from_id_salt("asio-main")
            .selected_text(label(setup.main))
            .show_ui(ui, |ui| {
                for pair in choices
                    .clone()
                    .filter(|pair| setup.cue.is_none_or(|cue| disjoint(*pair, cue)))
                {
                    ui.selectable_value(&mut setup.main, pair, label(pair));
                }
            })
            .response
            .labelled_by(main.id);
        let cue = ui.label(secondary("Cue"));
        egui::ComboBox::from_id_salt("asio-cue")
            .selected_text(setup.cue.map_or_else(|| "No cue output".into(), label))
            .show_ui(ui, |ui| {
                ui.selectable_value(&mut setup.cue, None, "No cue output");
                for pair in choices.filter(|pair| disjoint(setup.main, *pair)) {
                    ui.selectable_value(&mut setup.cue, Some(pair), label(pair));
                }
            })
            .response
            .labelled_by(cue.id);
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[derive(Default)]
    struct Storage(BTreeMap<String, String>);

    impl eframe::Storage for Storage {
        fn get_string(&self, key: &str) -> Option<String> {
            self.0.get(key).cloned()
        }
        fn set_string(&mut self, key: &str, value: String) {
            self.0.insert(key.to_owned(), value);
        }
        fn flush(&mut self) {}
    }

    #[test]
    fn f0031_output_picker_uses_the_connected_devices_negotiated_channels() {
        let output = ndms_io::OutputConfig {
            device_id: "wasapi:synthetic-endpoint".into(),
            device_name: "Synthetic output".into(),
            channels: 8,
            sample_rate: 48_000,
            pair: ChannelPair::default(),
            cue_pair: None,
            buffer_frames: None,
            latency_frames: None,
            sample_format: "f32".into(),
        };
        let id = Some(output.device_id.as_str());
        assert_eq!(device_output_channels(id, Some(2), Some(&output)), 8);
        assert_eq!(device_output_channels(id, Some(12), Some(&output)), 8);
        assert_eq!(device_output_channels(id, None, Some(&output)), 8);
        assert_eq!(
            device_output_channels(Some("wasapi:other"), Some(4), Some(&output)),
            4
        );
    }

    #[test]
    fn f2062_cue_edit_saves_for_the_default_device_without_a_connect_action() {
        use egui::accesskit::{Action as AccessAction, ActionRequest};
        let ctx = Context::default();
        crate::theme::install_offscreen(&ctx, false);
        ctx.enable_accesskit();
        let mut playback = Playback::default();
        let mut midi = crate::midi_monitor::Monitor::default();
        let mut devices = Devices {
            visible: true,
            inventory: Some(Ok(DeviceInventory {
                audio: vec![AudioDeviceInfo {
                    id: "test:quad".into(),
                    name: "Mock quad".into(),
                    is_default_output: true,
                    is_default_input: false,
                    input_channels: None,
                    output_channels: Some(4),
                    sample_rate: Some(48_000),
                    buffer_frames: Some(128),
                }],
                midi: ndms_io::MidiInventory {
                    backend: None,
                    inputs: Vec::new(),
                    outputs: Vec::new(),
                    error: None,
                },
            })),
            ..Default::default()
        };
        let session = ProjectSession::new(ProjectDocument::new());
        let mut frame = |playback: &Playback, events| {
            let mut action = None;
            let output = ctx.run(
                egui::RawInput {
                    events,
                    ..Default::default()
                },
                |ctx| {
                    action = devices.show(ctx, playback, Some(&session), None, &mut midi, false);
                },
            );
            let (id, node) = output
                .platform_output
                .accesskit_update
                .unwrap()
                .nodes
                .into_iter()
                .find(|(_, node)| node.label() == Some("Separate Cue output"))
                .unwrap();
            (action, id, node.toggled())
        };
        let (initial, id, _) = frame(&playback, vec![]);
        assert!(initial.is_none());
        let (action, _, _) = frame(
            &playback,
            vec![egui::Event::AccessKitActionRequest(ActionRequest {
                action: AccessAction::Click,
                target: id,
                data: None,
            })],
        );
        let Some(crate::Action::SetOutputPairs(id, pairs)) = action else {
            panic!("expected a pair edit without reconnect");
        };
        assert_eq!(id, "test:quad");
        assert_eq!(pairs.main, ChannelPair::default());
        assert_eq!(pairs.cue, Some(ChannelPair { left: 2, right: 3 }));
        assert!(playback.set_output_pairs(id, pairs));
        let (action, _, toggled) = frame(&playback, vec![]);
        assert!(action.is_none());
        assert_eq!(toggled, Some(egui::accesskit::Toggled::True));
    }

    #[test]
    fn f2062_connected_asio_mono_keeps_the_manual_output_reconnect_choice() {
        use egui::accesskit::{Action as AccessAction, ActionData, ActionRequest, Role};
        let ctx = Context::default();
        ctx.enable_accesskit();
        let mut input = 0;
        let mut desired = 4;
        let mono = ChannelPair { left: 4, right: 4 };
        let mut frame = |connected, events| {
            let mut live = false;
            let nodes = ctx
                .run(
                    egui::RawInput {
                        events,
                        ..Default::default()
                    },
                    |ctx| {
                        egui::CentralPanel::default().show(ctx, |ui| {
                            live = asio_pair_fields(ui, connected, &mut input, &mut desired);
                        });
                    },
                )
                .platform_output
                .accesskit_update
                .unwrap()
                .nodes;
            (live, nodes)
        };
        let (live, nodes) = frame(Some(mono), vec![]);
        assert!(!live);
        let (id, _) = nodes
            .iter()
            .find(|(_, node)| node.role() == Role::SpinButton && node.numeric_value() == Some(5.0))
            .expect("connected mono exposes the selected first output");
        let event = egui::Event::AccessKitActionRequest(ActionRequest {
            action: AccessAction::SetValue,
            target: *id,
            data: Some(ActionData::NumericValue(4.0)),
        });
        frame(Some(mono), vec![event]);
        let (live, nodes) = frame(Some(mono), vec![]);
        assert!(!live);
        assert!(nodes.iter().any(|(_, node)| {
            node.role() == Role::SpinButton && node.numeric_value() == Some(4.0)
        }));
        let (live, nodes) = frame(Some(ChannelPair { left: 0, right: 1 }), vec![]);
        assert!(live);
        assert!(nodes.iter().all(|(_, node)| {
            node.role() != Role::SpinButton || node.numeric_value() != Some(4.0)
        }));
        assert_eq!(desired, 3);
    }

    #[test]
    fn f2062_asio_cue_picker_offers_only_supported_nonoverlapping_driver_channels() {
        use egui::accesskit::{Action as AccessAction, ActionRequest};
        let ctx = Context::default();
        ctx.enable_accesskit();
        let names = ["Out 1", "Out 2", "Gap", "Out 4", "Phones", "Out 6"].map(str::to_owned);
        let supported = [true, true, false, true, true, true];
        let mut pairs = OutputPairs {
            main: ChannelPair { left: 4, right: 5 },
            cue: None,
        };
        let mut frame = |events| {
            ctx.run(
                egui::RawInput {
                    events,
                    ..Default::default()
                },
                |ctx| {
                    egui::CentralPanel::default().show(ctx, |ui| {
                        asio_output_pairs(ui, &names, &supported, &mut pairs);
                    });
                },
            )
            .platform_output
            .accesskit_update
            .unwrap()
            .nodes
        };
        let click = |target| {
            vec![egui::Event::AccessKitActionRequest(ActionRequest {
                action: AccessAction::Click,
                target,
                data: None,
            })]
        };
        let initial = frame(vec![]);
        let cue = initial
            .iter()
            .find(|(_, node)| {
                node.value() == Some("No cue output") || node.label() == Some("No cue output")
            })
            .unwrap()
            .0;
        let choices = frame(click(cue));
        let shows = |label| choices.iter().any(|(_, node)| node.label() == Some(label));
        assert!(!shows("Output 2/3 · Out 2"));
        assert!(!shows("Output 4/5 · Out 4"));
        let target = choices
            .iter()
            .find(|(_, node)| node.label() == Some("Output 1/2 · Out 1"))
            .unwrap()
            .0;
        frame(click(target));
        assert_eq!(pairs.cue, Some(ChannelPair { left: 0, right: 1 }));
    }

    #[test]
    fn f2062_pairs_survive_device_switch_profile_reload_and_missing_channels() {
        let mut playback = Playback::default();
        let mut storage = Storage::default();
        let pair = |left, right| ChannelPair { left, right };
        let first = OutputPairs {
            main: pair(4, 5),
            cue: Some(pair(2, 3)),
        };
        let second = OutputPairs {
            main: pair(1, 0),
            cue: None,
        };
        assert!(playback.set_output_pairs("test:A".into(), first));
        assert!(playback.set_output_pairs("test:B".into(), second));
        let click = ClickOutput {
            destination: ClickDestination::Both,
            db: -12,
        };
        playback.set_click_output("test:A".into(), click);
        playback.save_output_pairs(&mut storage);
        let mut restarted = Playback::default();
        restarted.load_output_pairs(Some(&storage));
        assert_eq!(restarted.output_click.get("test:A"), Some(&click));
        assert_eq!(restarted.output_click.get("test:B"), None);
        let device = |id: &str, count, default| AudioDeviceInfo {
            id: id.into(),
            name: "Same model".into(),
            is_default_output: default,
            is_default_input: false,
            input_channels: None,
            output_channels: Some(count),
            sample_rate: Some(48_000),
            buffer_frames: Some(128),
        };
        let resolve = |id: Option<&str>, devices: &[AudioDeviceInfo]| {
            let mut settings = OutputSettings {
                device_id: id.map(str::to_owned),
                ..Default::default()
            };
            restarted.restore_device_pairs(&mut settings, devices);
            OutputPairs::from(&settings)
        };
        let both = [device("test:A", 6, true), device("test:B", 2, false)];
        assert_eq!(resolve(None, &both), first);
        assert_eq!(resolve(Some("test:A"), &both), first);
        assert_eq!(resolve(Some("test:B"), &both), second);
        let switched = [device("test:A", 6, false), device("test:B", 2, true)];
        assert_eq!(resolve(None, &switched), second);

        let shrunk = [device("test:A", 4, true)];
        assert_eq!(
            resolve(None, &shrunk),
            OutputPairs {
                main: pair(0, 1),
                cue: Some(pair(2, 3)),
            }
        );
        assert_eq!(
            resolve(None, &[device("test:A", 2, true)]),
            OutputPairs::default()
        );
        assert_eq!(resolve(None, &both), first);

        let mut approved = OutputRoute {
            settings: OutputSettings {
                device_id: Some("test:A".into()),
                ..Default::default()
            },
            ..Default::default()
        };
        first.write(&mut approved.settings);
        restarted.mapped_output = Some(mapped_session::ApprovedOutput::Device(approved));
        let updated = OutputPairs {
            main: pair(2, 3),
            cue: Some(pair(4, 5)),
        };
        assert!(restarted.set_output_pairs("test:A".into(), updated));
        let Some(mapped_session::ApprovedOutput::Device(approved)) = &restarted.mapped_output
        else {
            panic!("device approval should survive a disconnected edit");
        };
        let mut restored = approved.settings.clone();
        assert_eq!(
            restarted.restore_device_pairs(&mut restored, &switched),
            Some("test:A")
        );
        assert_eq!(restored.device_id.as_deref(), Some("test:A"));
        assert_eq!(OutputPairs::from(&restored), updated);

        let mut automatic = OutputSettings::default();
        assert_eq!(
            restarted.restore_device_pairs(&mut automatic, &both),
            Some("test:A")
        );
        assert_eq!(automatic.device_id, None);
        assert_eq!(OutputPairs::from(&automatic), updated);
    }
}
