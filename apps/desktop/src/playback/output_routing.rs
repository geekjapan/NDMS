// SPDX-License-Identifier: AGPL-3.0-only

use super::*;
use crate::settings::loc;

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
    pub(crate) destination: ClickDestination,
    pub(crate) db: i8,
}

impl ClickOutput {
    pub(super) fn picker(&mut self, ui: &mut Ui, has_cue: bool) {
        let text = |destination| match destination {
            ClickDestination::Main => "Main",
            ClickDestination::Cue => "Cue",
            ClickDestination::Both => "Both",
        };
        ui.horizontal_wrapped(|ui| {
            let click = ui.label(secondary(loc("Click")));
            egui::ComboBox::from_id_salt("output-click")
                .selected_text(text(self.destination))
                .show_ui(ui, |ui| {
                    ui.selectable_value(&mut self.destination, ClickDestination::Main, loc("Main"));
                    ui.add_enabled_ui(has_cue, |ui| {
                        ui.selectable_value(
                            &mut self.destination,
                            ClickDestination::Cue,
                            loc("Cue"),
                        );
                        ui.selectable_value(
                            &mut self.destination,
                            ClickDestination::Both,
                            loc("Both"),
                        );
                    });
                })
                .response
                .labelled_by(click.id);
            let level = ui.label(secondary(loc("Click level")));
            let db_label = |db: i8| match db {
                ..=-60 => "Off".to_owned(),
                0 => "0 dB".to_owned(),
                _ => format!("{db:+} dB"),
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
    pub(crate) main: ChannelPair,
    pub(crate) cue: Option<ChannelPair>,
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
        let main = self
            .main
            .available(channels)
            .or_else(|| ChannelPair::default().available(channels))
            .unwrap_or_default();
        let cue = self
            .cue
            .and_then(|cue| cue.available(channels))
            .filter(|cue| !main.overlaps(*cue));
        Self { main, cue }
    }
}

/// The master strip's output line (Nota MixerView.Cue.cs:39-48).
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub(crate) enum MainOutput {
    #[default]
    First,
    Moved(ChannelPair),
    /// The device lacks the chosen pair, so Main plays on its first one.
    FellBack(ChannelPair),
}

impl MainOutput {
    fn new(chosen: ChannelPair, live: Option<ChannelPair>) -> Self {
        if live.is_some_and(|live| live != chosen) {
            Self::FellBack(chosen)
        } else if chosen == ChannelPair::default() {
            Self::First
        } else {
            Self::Moved(chosen)
        }
    }

    pub(crate) fn label(self) -> String {
        match self {
            Self::First => "Output".into(),
            Self::Moved(pair) => format!("→ {}", pair_label(pair, &[])),
            Self::FellBack(pair) => format!("{} unavailable", channel_label(pair)),
        }
    }
}

#[derive(Clone, Copy, Default)]
pub(crate) struct CueMonitor {
    pub click: bool,
    pub level: Option<MixerLevel>,
    pub playing: bool,
}

impl Playback {
    pub(crate) fn main_output(&self) -> MainOutput {
        let chosen = self
            .output_device_id()
            .and_then(|id| self.output_pairs.get(id))
            .map_or(self.route.settings.pair, |pairs| pairs.main);
        let live = self.output.as_ref().map(Output::config);
        MainOutput::new(
            chosen,
            live.filter(|live| !live.is_silent()).map(|live| live.pair),
        )
    }

    pub(crate) fn cue_monitor(&self, session: &ProjectSession) -> CueMonitor {
        let click = self.configured_cue_pair().is_some()
            && self
                .output_device_id()
                .and_then(|id| self.output_click.get(id))
                .is_some_and(|click| click.destination != ClickDestination::Main);
        let level = self
            .mixer_reader
            .as_ref()
            .filter(|(graph, _)| *graph == stamp(session) && self.studio_ready(session))
            .and_then(|(_, meter)| meter.cue_level());
        CueMonitor {
            click,
            level,
            playing: self.playing,
        }
    }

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

    /// Whether Main, Cue and Click of this device reach the running stream at its next
    /// callback. Nota does the same during a take (AudioSessionManager.cpp lines 438 to 444).
    pub(crate) fn routes_live(&self, device: &str) -> bool {
        self.output
            .as_ref()
            .is_some_and(|output| output.is_available() && output.config().device_id == device)
    }

    pub(crate) fn set_output_pairs(&mut self, device: String, pairs: OutputPairs) -> bool {
        let mut output = self
            .output
            .as_mut()
            .filter(|output| output.config().device_id == device);
        let previous = output.as_mut().and_then(|output| {
            let config = output.config();
            let previous = OutputPairs {
                main: config.pair,
                cue: config.cue_pair,
            };
            let applied = pairs.available(config.channels);
            output
                .set_output_pairs(applied.main, applied.cue)
                .then_some((previous, applied))
        });
        if device.starts_with("asio:") && previous.is_none() {
            return false;
        }
        self.output_pairs.insert(device.clone(), pairs);
        if pairs.cue.is_none()
            && let Some(click) = self.output_click.get_mut(&device)
        {
            click.destination = ClickDestination::Main;
        }
        let Some(output) = output else {
            return true;
        };
        let Some((previous, applied)) = previous else {
            return false;
        };
        self.output_click
            .get(&device)
            .copied()
            .unwrap_or_default()
            .apply(output, pairs.cue.is_some());
        self.accept_live_output_pairs(&device, previous, applied);
        true
    }

    fn accept_live_output_pairs(
        &mut self,
        device: &str,
        previous: OutputPairs,
        pairs: OutputPairs,
    ) {
        pairs.write(self.route.in_use_mut());
        if let Some(mapped_session::ApprovedOutput::Device(route)) = &mut self.mapped_output
            && route.settings.device_id.as_deref() == Some(device)
        {
            pairs.write(&mut route.settings);
        }
        if previous != pairs {
            self.transport_changed();
        }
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
            let config = output.config();
            let cue_configured = self
                .output_pairs
                .get(&config.device_id)
                .map_or(config.cue_pair.is_some(), |pairs| pairs.cue.is_some());
            settings.apply(output, cue_configured);
        }
    }

    pub(super) fn restore_device_pairs<'a>(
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
        self.restore_device_pairs(route.in_use_mut(), &devices)
            .map(str::to_owned)
    }

    pub(super) fn negotiate_profiled_native_route(
        &self,
        mut route: OutputRoute,
    ) -> Result<(OutputRoute, OutputNegotiation), String> {
        #[cfg(test)]
        if self.test_silent_route {
            return Err("Synthetic playback uses only its test output.".into());
        }
        let pairs_device = self.restore_output_pairs(&mut route);
        let negotiated =
            Output::negotiate_saved(&route.settings).map_err(|error| error.to_string())?;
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

pub(super) fn choices(channels: u16) -> impl Iterator<Item = ChannelPair> + Clone {
    (0..channels).step_by(2).map(move |left| ChannelPair {
        left,
        right: (left + 1).min(channels - 1),
    })
}

/// Main uses every channel of a mono or stereo device. Zero means the width is unknown.
pub(super) fn too_narrow_for_cue(channels: u16) -> bool {
    (1..=2).contains(&channels)
}

pub(super) fn narrow_cue_label(ui: &mut Ui, channels: u16) {
    ui.label(secondary(format!(
        "Cue needs at least 3 outputs. This device has {channels}."
    )));
}

pub(super) fn pair_picker(
    ui: &mut Ui,
    bus: &str,
    pair: &mut ChannelPair,
    other: Option<ChannelPair>,
    channels: u16,
    names: &[String],
) {
    // A mono device starts from the stereo default, which nobody picked there.
    let current = match *pair {
        ChannelPair { left: 0, right: 1 } if channels == 1 => ChannelPair::mono(0),
        pair => pair,
    };
    let listed = choices(channels).any(|choice| choice == current);
    let mut selected = pair_label(current, names);
    if !listed {
        // A wider device or a free choice of channels saved it. `available` tells what plays.
        selected.push_str(match current.available(channels) {
            None => " (unavailable)",
            Some(playing) if playing != current => " (partly available)",
            Some(_) => " (custom)",
        });
    }
    ui.horizontal_wrapped(|ui| {
        let caption = ui.label(secondary(bus));
        egui::ComboBox::from_id_salt(("output", bus))
            .width(170.)
            .selected_text(&selected)
            .show_ui(ui, |ui| {
                if !listed {
                    // Nota keeps such a pair as a row of its own that cannot be picked
                    // (PreferencesWindow.Outputs.cs:69-85, 106-113).
                    ui.add_enabled_ui(false, |ui| {
                        let _ = pair_row(ui, true, &selected);
                    });
                }
                for choice in choices(channels) {
                    ui.add_enabled_ui(other.is_none_or(|p| !p.overlaps(choice)), |ui| {
                        let label = pair_label(choice, names);
                        if pair_row(ui, choice == current, &label).clicked() {
                            *pair = choice;
                        }
                    });
                }
            })
            .response
            .labelled_by(caption.id);
    });
}

/// A selectable row that also tells screen readers whether it is the current one.
fn pair_row(ui: &mut Ui, picked: bool, label: &str) -> egui::Response {
    let row = ui.selectable_label(picked, label);
    row.widget_info(|| {
        let kind = egui::WidgetType::SelectableLabel;
        egui::WidgetInfo::selected(kind, ui.is_enabled(), picked, label)
    });
    row
}

pub(crate) fn channel_label(pair: ChannelPair) -> String {
    let first = u32::from(pair.left) + 1;
    if pair.is_mono() {
        format!("{first} (mono)")
    } else {
        format!("{first}/{}", u32::from(pair.right) + 1)
    }
}

pub(super) fn pair_label(pair: ChannelPair, names: &[String]) -> String {
    let group = format!("Output {}", channel_label(pair));
    match names.get(usize::from(pair.left)).map(|name| name.trim()) {
        Some(name) if !name.is_empty() => format!("{group} · {name}"),
        _ => group,
    }
}

/// The same pairs as for other devices (PreferencesWindow.Outputs.cs 41-47).
#[cfg(any(test, all(windows, target_pointer_width = "64")))]
fn asio_choices(
    supported: &[bool],
    other: Option<ChannelPair>,
) -> impl Iterator<Item = ChannelPair> + Clone + '_ {
    let count = u16::try_from(supported.len()).unwrap_or(0);
    let other = other.and_then(|pair| pair.available(count));
    let other_available = other.is_none_or(|pair| pair.supported_by(supported));
    choices(count).filter(move |pair| {
        other_available
            && pair.supported_by(supported)
            && other.is_none_or(|other| {
                ![other.left, other.right].contains(&pair.left)
                    && ![other.left, other.right].contains(&pair.right)
            })
    })
}

#[cfg(any(test, all(windows, target_pointer_width = "64")))]
pub(super) fn asio_pair_fields(
    ui: &mut Ui,
    connected: Option<(&[bool], Option<ChannelPair>)>,
    input_pair: &mut u16,
    output_pair: &mut u16,
) -> bool {
    let live = connected.is_some_and(|(outputs, cue)| {
        asio_choices(outputs, cue).any(|pair| pair.left != pair.right)
    });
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
    let main_choices = asio_choices(supported, setup.cue);
    let has_stereo = main_choices.clone().any(|pair| pair.left != pair.right);
    let count = u16::try_from(supported.len()).unwrap_or(0);
    let narrow = too_narrow_for_cue(count);
    let label = |pair: ChannelPair| {
        let group = pair_label(pair, names);
        if pair.supported_by(supported) {
            group
        } else {
            format!("{group} (unavailable)")
        }
    };
    ui.horizontal_wrapped(|ui| {
        ui.add_enabled_ui(main_choices.clone().next().is_some(), |ui| {
            let main = ui.label(secondary(loc("Main")));
            egui::ComboBox::from_id_salt("asio-main")
                .selected_text(label(setup.main))
                .show_ui(ui, |ui| {
                    for pair in main_choices {
                        ui.selectable_value(&mut setup.main, pair, label(pair));
                    }
                })
                .response
                .labelled_by(main.id);
        });
        // A Cue saved for more outputs can still be turned off.
        if narrow {
            narrow_cue_label(ui, count);
        }
        ui.scope(|ui| {
            if narrow && setup.cue.is_none() {
                return;
            }
            let cue = ui.label(secondary(crate::settings::loc("Cue")));
            egui::ComboBox::from_id_salt("asio-cue")
                .selected_text(setup.cue.map_or_else(|| "No cue output".into(), label))
                .show_ui(ui, |ui| {
                    ui.selectable_value(
                        &mut setup.cue,
                        None,
                        crate::settings::loc("No cue output"),
                    );
                    for pair in asio_choices(supported, Some(setup.main)).filter(|_| !narrow) {
                        ui.selectable_value(&mut setup.cue, Some(pair), label(pair));
                    }
                })
                .response
                .labelled_by(cue.id);
        });
        if !has_stereo {
            let message = if !asio_choices(supported, None).any(|pair| pair.left != pair.right) {
                "No supported stereo output pair."
            } else if setup.cue.is_some_and(|cue| !cue.supported_by(supported)) {
                "The saved Cue pair is unavailable. Reconnect to change Main."
            } else {
                "No supported stereo output pair is free with the saved Cue."
            };
            ui.label(secondary(message));
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;
    use egui::accesskit::{Action, ActionRequest, Node, NodeId, Role};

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
    fn f0383_main_output_names_a_moved_pair_and_one_the_device_lacks() {
        let first = ChannelPair::default();
        let moved = ChannelPair { left: 2, right: 3 };
        for (chosen, live, label) in [
            (first, None, "Output"),
            (first, Some(first), "Output"),
            (moved, None, "→ Output 3/4"),
            (moved, Some(moved), "→ Output 3/4"),
            (moved, Some(first), "3/4 unavailable"),
        ] {
            assert_eq!(MainOutput::new(chosen, live).label(), label);
        }
        let mut playback = Playback::default();
        playback.route.settings.device_id = Some("test:quad".into());
        assert_eq!(playback.main_output(), MainOutput::First);
        let pairs = OutputPairs {
            main: moved,
            cue: None,
        };
        playback.output_pairs.insert("test:quad".into(), pairs);
        assert_eq!(playback.main_output(), MainOutput::Moved(moved));
    }

    #[test]
    fn script_transport_epoch_tracks_only_applied_live_output_pair_changes() {
        let mut playback = Playback::default();
        let device = "test:quad";
        let original = OutputPairs::default();
        let cue = OutputPairs {
            main: original.main,
            cue: Some(ChannelPair { left: 2, right: 3 }),
        };
        let swapped = OutputPairs {
            main: cue.cue.unwrap(),
            cue: Some(original.main),
        };
        let initial_epoch = playback.transport_epoch;
        assert!(playback.set_output_pairs(device.into(), cue));
        assert_eq!(playback.transport_epoch, initial_epoch);

        playback.accept_live_output_pairs(device, original, original);
        assert_eq!(playback.transport_epoch, initial_epoch);
        playback.accept_live_output_pairs(device, original, cue);
        let cue_epoch = playback.transport_epoch;
        assert_ne!(cue_epoch, initial_epoch);
        playback.accept_live_output_pairs(device, cue, swapped);
        let swapped_epoch = playback.transport_epoch;
        assert_ne!(swapped_epoch, cue_epoch);
        playback.accept_live_output_pairs(device, swapped, swapped);
        assert_eq!(playback.transport_epoch, swapped_epoch);
        assert_eq!(OutputPairs::from(&playback.route.settings), swapped);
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

    fn button(nodes: &[(NodeId, Node)], text: &str) -> NodeId {
        nodes
            .iter()
            .find(|(_, n)| n.label() == Some(text) && !n.is_disabled())
            .unwrap_or_else(|| panic!("missing button {text}"))
            .0
    }

    fn combo(nodes: &[(NodeId, Node)], text: &str) -> NodeId {
        nodes
            .iter()
            .find(|(_, n)| {
                n.role() == Role::ComboBox
                    && (n.value() == Some(text) || n.label() == Some(text))
                    && !n.is_disabled()
            })
            .unwrap_or_else(|| panic!("missing picker {text}"))
            .0
    }

    struct DevicePanel {
        ctx: Context,
        device: AudioDeviceInfo,
        devices: Devices,
        midi: crate::midi_monitor::Monitor,
        session: ProjectSession,
        capture_active: bool,
    }

    impl DevicePanel {
        fn new(id: &str, channels: u16) -> Self {
            let ctx = Context::default();
            crate::theme::install_offscreen(&ctx, false);
            ctx.enable_accesskit();
            let device = AudioDeviceInfo {
                id: id.into(),
                name: "Synthetic".into(),
                is_default_output: true,
                is_default_input: false,
                input_channels: None,
                output_channels: Some(channels),
                sample_rate: Some(48_000),
                buffer_frames: Some(128),
            };
            Self {
                ctx,
                devices: Devices {
                    visible: true,
                    inventory: Some(Ok(DeviceInventory {
                        audio: vec![device.clone()],
                        midi: ndms_io::MidiInventory {
                            backend: None,
                            inputs: vec![],
                            outputs: vec![],
                            error: None,
                        },
                    })),
                    ..Default::default()
                },
                device,
                midi: Default::default(),
                session: ProjectSession::new(ProjectDocument::new()),
                capture_active: false,
            }
        }

        /// Click a control, apply the edit and return the pairs of a requested connection.
        fn frame(
            &mut self,
            playback: &mut Playback,
            target: Option<NodeId>,
        ) -> (Vec<(NodeId, Node)>, Option<OutputPairs>) {
            let mut action = None;
            let input = egui::RawInput {
                events: target
                    .into_iter()
                    .map(|target| {
                        egui::Event::AccessKitActionRequest(ActionRequest {
                            action: Action::Click,
                            target,
                            data: None,
                        })
                    })
                    .collect(),
                ..Default::default()
            };
            let output = self.ctx.clone().run(input, |ctx| {
                action = self.devices.show(
                    ctx,
                    playback,
                    Some(&self.session),
                    None,
                    &mut self.midi,
                    self.capture_active,
                );
            });
            let mut connected = None;
            match action {
                Some(crate::Action::SetOutputPairs(id, pairs)) => {
                    assert_eq!(id, self.device.id);
                    assert!(playback.set_output_pairs(id, pairs));
                }
                Some(crate::Action::SetClickOutput(id, click)) => {
                    playback.set_click_output(id, click)
                }
                Some(crate::Action::Connect(route)) => {
                    connected = Some(OutputPairs::from(&route.settings))
                }
                None => {}
                _ => panic!("unexpected device action"),
            }
            (
                output.platform_output.accesskit_update.unwrap().nodes,
                connected,
            )
        }
    }

    #[test]
    fn f0031_select_and_reopen_main_cue_and_click_on_mono_and_odd_devices() {
        let mut storage = Storage::default();
        for channels in [1, 3, 4, 5] {
            let id = format!("test:{channels}");
            let mut panel = DevicePanel::new(&id, channels);
            let device = panel.device.clone();
            let session = ProjectSession::new(ProjectDocument::new());
            let mut playback = Playback::default();
            playback.load_output_pairs(Some(&storage));
            let mut frame = |playback: &mut Playback, target| panel.frame(playback, target);
            frame(&mut playback, None);
            let (initial, _) = frame(&mut playback, None);
            if channels == 1 {
                combo(&initial, "Output 1 (mono)");
                let (_, route) = frame(&mut playback, Some(button(&initial, "Connect output")));
                assert_eq!(
                    route,
                    Some(OutputPairs {
                        main: ChannelPair::mono(0),
                        cue: None
                    })
                );
                continue;
            }
            frame(&mut playback, Some(button(&initial, "Separate Cue output")));
            let (nodes, _) = frame(&mut playback, None);
            let mut expected = OutputPairs {
                main: ChannelPair::default(),
                cue: Some(if channels == 3 {
                    ChannelPair::mono(2)
                } else {
                    ChannelPair { left: 2, right: 3 }
                }),
            };
            assert_eq!(playback.output_pairs.get(&id), Some(&expected));
            if channels == 5 {
                frame(&mut playback, Some(combo(&nodes, "Output 3/4")));
                let (choices, _) = frame(&mut playback, None);
                assert!(
                    !choices
                        .iter()
                        .any(|(_, node)| node.label() == Some("Output 1/2") && !node.is_disabled())
                );
                frame(&mut playback, Some(button(&choices, "Output 5 (mono)")));
                expected.cue = Some(ChannelPair::mono(4));
                assert_eq!(playback.output_pairs.get(&id), Some(&expected));
            }
            let (nodes, _) = frame(&mut playback, None);
            frame(&mut playback, Some(combo(&nodes, "Main")));
            let (choices, _) = frame(&mut playback, None);
            frame(&mut playback, Some(button(&choices, "Both")));
            let (nodes, _) = frame(&mut playback, None);
            let (_, route) = frame(&mut playback, Some(button(&nodes, "Connect output")));
            assert_eq!(route, Some(expected));
            playback.save_output_pairs(&mut storage);
            let mut restored = Playback::default();
            restored.load_output_pairs(Some(&storage));
            let mut settings = OutputSettings::default();
            restored.restore_device_pairs(&mut settings, std::slice::from_ref(&device));
            assert_eq!(OutputPairs::from(&settings), expected);
            let mut expanded = device.clone();
            expanded.output_channels = Some(channels + 1);
            restored.restore_device_pairs(&mut settings, &[expanded]);
            assert_eq!(OutputPairs::from(&settings), expected);
            restored.route.settings = settings;
            restored.route.settings.device_id = Some(id.clone());
            assert!(restored.cue_monitor(&session).click);
            assert_eq!(
                restored.output_click[&id].destination,
                ClickDestination::Both
            );
            let (nodes, _) = frame(&mut restored, None);
            frame(&mut restored, Some(button(&nodes, "Separate Cue output")));
            assert!(!restored.cue_monitor(&session).click);
            assert_eq!(
                restored.output_click[&id].destination,
                ClickDestination::Main
            );
            if channels % 2 == 1 {
                let (nodes, _) = frame(&mut restored, None);
                frame(&mut restored, Some(combo(&nodes, "Output 1/2")));
                let (choices, _) = frame(&mut restored, None);
                let mono = format!("Output {channels} (mono)");
                frame(&mut restored, Some(button(&choices, &mono)));
                let (nodes, _) = frame(&mut restored, None);
                frame(&mut restored, Some(button(&nodes, "Separate Cue output")));
                assert_eq!(
                    restored.output_pairs[&id],
                    OutputPairs {
                        main: ChannelPair::mono(channels - 1),
                        cue: Some(ChannelPair::default()),
                    }
                );
            }
            assert!(!panel.session.can_undo());
        }
    }

    #[cfg(any(
        target_os = "linux",
        target_os = "macos",
        all(windows, target_pointer_width = "64")
    ))]
    #[test]
    fn f0418_playback_hands_the_cue_bus_level_to_the_mixer_only_while_it_is_visible() {
        let ctx = Context::default();
        let mut session = ProjectSession::new(ProjectDocument::new());
        let tempo = session.playback_tempo().unwrap();
        let mut playback = Playback::default();
        playback.prepare_test_output(&ctx, &session, None).unwrap();
        let mut tick = |playback: &mut Playback| {
            let idle = RecordingActivity::default();
            playback.tick(&ctx, &mut session, &tempo, 128.0, idle, |_| {});
            playback.cue_monitor(&session).level
        };
        playback.show_mixer_meters(true);
        let deadline = Instant::now() + Duration::from_secs(4);
        while playback.mixer_reader.is_none() || playback.snapshot.is_none() {
            assert!(Instant::now() < deadline, "silent output did not start");
            assert_eq!(tick(&mut playback), None);
            std::thread::sleep(Duration::from_millis(1));
        }

        // The silent stereo clock has no Cue pair, so feed the same meter from a separate renderer.
        let mut device = ndms_engine::Renderer::prepare(&ProjectDocument::new(), 48_000).unwrap();
        let graph = playback.mixer_reader.take().unwrap().0;
        playback.mixer_reader = Some((graph, device.observe_mixer_levels().unwrap()));
        assert_eq!(tick(&mut playback), None);
        device.observe_device_cue(&[[0.5, -0.25]; 64]);
        let level = tick(&mut playback).unwrap();
        assert_eq!((level.peak, level.rms), ([0.5, 0.25], [0.5, 0.25]));

        playback.show_mixer_meters(false);
        device.observe_device_cue(&[[0.5, -0.25]; 64]);
        assert_eq!(tick(&mut playback), None);
    }

    #[test]
    fn f0031_editing_cue_on_a_narrower_device_keeps_the_saved_wide_main() {
        let id = "test:narrowed";
        let wide = OutputPairs {
            main: ChannelPair { left: 4, right: 5 },
            cue: Some(ChannelPair { left: 2, right: 3 }),
        };
        let mut playback = Playback::default();
        assert!(playback.set_output_pairs(id.into(), wide));
        let mut panel = DevicePanel::new(id, 5);
        panel.frame(&mut playback, None);
        let (nodes, _) = panel.frame(&mut playback, None);
        // The saved pair stays listed as it was saved (PreferencesWindow.Outputs.cs:69-85).
        combo(&nodes, "Output 5/6 (partly available)");
        panel.frame(&mut playback, Some(combo(&nodes, "Output 3/4")));
        let (choices, _) = panel.frame(&mut playback, None);
        panel.frame(&mut playback, Some(button(&choices, "Output 1/2")));
        let cue = Some(ChannelPair::default());
        assert_eq!(playback.output_pairs[id], OutputPairs { cue, ..wide });

        let (nodes, _) = panel.frame(&mut playback, None);
        let (_, route) = panel.frame(&mut playback, Some(button(&nodes, "Connect output")));
        let main = ChannelPair::mono(4);
        assert_eq!(route, Some(OutputPairs { main, cue }));

        for expected in [None, cue] {
            let (nodes, _) = panel.frame(&mut playback, None);
            panel.frame(&mut playback, Some(button(&nodes, "Separate Cue output")));
            assert_eq!(
                playback.output_pairs[id],
                OutputPairs {
                    cue: expected,
                    ..wide
                }
            );
        }
        let mut settings = OutputSettings::default();
        panel.device.output_channels = Some(6);
        playback.restore_device_pairs(&mut settings, std::slice::from_ref(&panel.device));
        assert_eq!(OutputPairs::from(&settings), OutputPairs { cue, ..wide });
    }

    #[test]
    fn f0031_a_saved_pair_outside_the_list_stays_as_a_row_of_its_own() {
        let id = "test:custom";
        let saved = OutputPairs {
            main: ChannelPair::mono(4),
            cue: None,
        };
        let mut playback = Playback::default();
        assert!(playback.set_output_pairs(id.into(), saved));
        let mut panel = DevicePanel::new(id, 6);
        panel.frame(&mut playback, None);
        let (nodes, _) = panel.frame(&mut playback, None);
        let main = combo(&nodes, "Output 5 (mono) (custom)");
        panel.frame(&mut playback, Some(main));
        let (open, _) = panel.frame(&mut playback, None);
        let rows: Vec<_> = open
            .iter()
            .filter(|(_, node)| node.role() == Role::Button)
            .filter_map(|(_, node)| Some((node.label()?, node.is_disabled(), node.toggled())))
            .filter(|(label, ..)| label.starts_with("Output "))
            .collect();
        for (label, disabled, picked) in [
            ("Output 5 (mono) (custom)", true, true),
            ("Output 1/2", false, false),
            ("Output 3/4", false, false),
            ("Output 5/6", false, false),
        ] {
            let found = rows.iter().find(|row| row.0 == label);
            let &(_, off, toggled) = found.unwrap_or_else(|| panic!("{label} in {rows:?}"));
            assert_eq!(off, disabled, "{label} in {rows:?}");
            assert_eq!(
                toggled == Some(egui::accesskit::Toggled::True),
                picked,
                "{label} in {rows:?}"
            );
        }
        assert_eq!(rows.len(), 4, "{rows:?}");
        assert_eq!(playback.output_pairs[id], saved);
        let (_, route) = panel.frame(&mut playback, Some(button(&nodes, "Connect output")));
        assert_eq!(route, Some(saved));
    }

    fn shows(nodes: &[(NodeId, Node)], text: &str) -> bool {
        nodes
            .iter()
            .any(|(_, node)| node.label() == Some(text) || node.value() == Some(text))
    }

    /// The picker that a visible caption names.
    fn captioned_combo(nodes: &[(NodeId, Node)], caption: &str) -> Option<NodeId> {
        nodes
            .iter()
            .find(|(_, node)| {
                node.role() == Role::ComboBox
                    && node.labelled_by().iter().any(|id| {
                        nodes
                            .iter()
                            .any(|(other, label)| other == id && label.value() == Some(caption))
                    })
            })
            .map(|(id, _)| *id)
    }

    #[test]
    fn f0031_cue_cannot_be_chosen_on_a_device_with_two_outputs() {
        let wide = OutputPairs {
            main: ChannelPair { left: 4, right: 5 },
            cue: Some(ChannelPair { left: 2, right: 3 }),
        };
        let reason = "Cue needs at least 3 outputs. This device has 2.";
        for (channels, saved) in [
            (2, None),
            (2, Some(wide)),
            (3, Some(OutputPairs::default())),
        ] {
            let id = "test:two";
            let mut playback = Playback::default();
            if let Some(saved) = saved {
                assert!(playback.set_output_pairs(id.into(), saved));
            }
            let mut panel = DevicePanel::new(id, channels);
            panel.frame(&mut playback, None);
            let (nodes, _) = panel.frame(&mut playback, None);
            assert_eq!(shows(&nodes, reason), channels == 2, "{saved:?}");
            panel.frame(&mut playback, Some(button(&nodes, "Individual channels")));
            let nodes = (0..30)
                .map(|_| panel.frame(&mut playback, None).0)
                .last()
                .unwrap();
            assert!(captioned_combo(&nodes, "Main").is_some());
            assert!(captioned_combo(&nodes, "Left").is_some());
            for caption in ["Cue", "Cue left", "Cue right"] {
                let picker = captioned_combo(&nodes, caption);
                assert!(picker.is_none(), "{caption} {saved:?}");
            }

            // A Cue saved for a wider device can still be turned off here.
            let cue = nodes
                .iter()
                .find(|(_, node)| node.label() == Some("Separate Cue output"))
                .unwrap();
            assert_eq!(cue.1.is_disabled(), channels == 2 && saved.is_none());
            if saved == Some(wide) {
                let target = cue.0;
                panel.frame(&mut playback, Some(target));
                assert_eq!(playback.output_pairs[id], OutputPairs { cue: None, ..wide });
            }
        }
    }

    /// Nota keeps Main, Cue and Click usable at any time and never reopens the device for
    /// them (PreferencesWindow.Outputs.cs lines 84 to 91, 123 to 130 and 142 to 147).
    #[test]
    fn f0031_only_the_connected_devices_outputs_stay_editable_during_a_take() {
        let id = "test:six";
        let mut panel = DevicePanel::new(id, 6);
        panel.capture_active = true;
        let mut playback = Playback::default();
        let disabled = |nodes: &[(NodeId, Node)], labels: &[&str]| {
            nodes
                .iter()
                .find(|(_, node)| node.label().is_some_and(|label| labels.contains(&label)))
                .unwrap_or_else(|| panic!("missing {labels:?}"))
                .1
                .is_disabled()
        };
        let connect = ["Connect output", "Apply output", "Reconnect output"];

        // Another device plays the take. Using this one would need a new stream.
        let _other = playback.connect_stepped_test_device(&panel.session, "test:other", 6);
        panel.frame(&mut playback, None);
        let (nodes, _) = panel.frame(&mut playback, None);
        assert!(disabled(&nodes, &["Separate Cue output"]));
        for caption in ["Main", "Click"] {
            let picker = captioned_combo(&nodes, caption).unwrap();
            let node = nodes.iter().find(|(node, _)| *node == picker).unwrap();
            assert!(node.1.is_disabled(), "{caption}");
        }

        let _clock = playback.connect_stepped_test_device(&panel.session, id, 6);
        let live = |playback: &Playback| {
            let config = playback.output.as_ref().unwrap().config();
            (config.pair, config.cue_pair)
        };
        let pair = |left| ChannelPair {
            left,
            right: left + 1,
        };
        let (nodes, _) = panel.frame(&mut playback, None);
        panel.frame(&mut playback, Some(button(&nodes, "Separate Cue output")));
        assert_eq!(live(&playback), (pair(0), Some(pair(2))));
        for (caption, choice, main, cue) in
            [("Main", "Output 5/6", 4, 2), ("Cue", "Output 1/2", 4, 0)]
        {
            let (nodes, _) = panel.frame(&mut playback, None);
            panel.frame(&mut playback, captioned_combo(&nodes, caption));
            let (choices, _) = panel.frame(&mut playback, None);
            panel.frame(&mut playback, Some(button(&choices, choice)));
            assert_eq!(live(&playback), (pair(main), Some(pair(cue))));
            egui::Popup::close_all(&panel.ctx);
        }
        let (nodes, _) = panel.frame(&mut playback, None);
        panel.frame(&mut playback, captioned_combo(&nodes, "Click"));
        let (choices, _) = panel.frame(&mut playback, None);
        panel.frame(&mut playback, Some(button(&choices, "Both")));
        assert_eq!(
            playback.output_click[id].destination,
            ClickDestination::Both
        );
        let (nodes, _) = panel.frame(&mut playback, None);
        assert!(disabled(&nodes, &connect));
    }

    #[test]
    fn f2062_asio_pairs_start_on_an_odd_output() {
        let labels = |outputs: &[bool], other| {
            asio_choices(outputs, other)
                .map(channel_label)
                .collect::<Vec<_>>()
        };
        assert_eq!(labels(&[true; 4], None), ["1/2", "3/4"]);
        assert_eq!(labels(&[true; 5], None), ["1/2", "3/4", "5 (mono)"]);
        assert_eq!(labels(&[true, false, true, true], None), ["3/4"]);
        let main = Some(ChannelPair::default());
        assert_eq!(labels(&[true; 4], main), ["3/4"]);
        // A pair that was saved before this rule still blocks the pairs it uses.
        let saved = Some(ChannelPair { left: 1, right: 2 });
        assert!(labels(&[true; 4], saved).is_empty());
        assert_eq!(labels(&[true; 6], saved), ["5/6"]);
    }

    #[test]
    fn f0031_asio_cue_picker_needs_three_outputs() {
        let reason = "Cue needs at least 3 outputs. This device has 2.";
        let wide = OutputPairs {
            main: ChannelPair { left: 4, right: 5 },
            cue: Some(ChannelPair { left: 2, right: 3 }),
        };
        for (outputs, saved) in [(2, OutputPairs::default()), (2, wide), (3, wide)] {
            let ctx = Context::default();
            ctx.enable_accesskit();
            let names = vec![String::new(); outputs];
            let mut pairs = saved;
            let mut frame = |target: Option<NodeId>| {
                let events = target.map(|target| {
                    egui::Event::AccessKitActionRequest(ActionRequest {
                        action: Action::Click,
                        target,
                        data: None,
                    })
                });
                let input = egui::RawInput {
                    events: events.into_iter().collect(),
                    ..Default::default()
                };
                let output = ctx.run(input, |ctx| {
                    egui::CentralPanel::default().show(ctx, |ui| {
                        asio_output_pairs(ui, &names, &vec![true; outputs], &mut pairs);
                    });
                });
                output.platform_output.accesskit_update.unwrap().nodes
            };
            let nodes = frame(None);
            assert_eq!(shows(&nodes, reason), outputs == 2);
            let picker = captioned_combo(&nodes, "Cue");
            assert_eq!(picker.is_some(), saved.cue.is_some());
            let Some(picker) = picker else { continue };
            frame(Some(picker));
            let choices = frame(None);
            assert!(shows(&choices, "No cue output"));
            assert_eq!(shows(&choices, "Output 1/2"), outputs == 3);
        }
    }

    #[test]
    fn f0031_restore_narrows_a_saved_pair_without_overwriting_the_profile_or_leaking_cue() {
        let profile = OutputPairs {
            main: ChannelPair { left: 4, right: 5 },
            cue: Some(ChannelPair { left: 2, right: 3 }),
        };
        assert_eq!(
            profile.available(5),
            OutputPairs {
                main: ChannelPair::mono(4),
                ..profile
            }
        );
        assert_eq!(
            profile.available(3),
            OutputPairs {
                main: ChannelPair::default(),
                cue: Some(ChannelPair::mono(2))
            }
        );
        assert_eq!(
            profile.available(1),
            OutputPairs {
                main: ChannelPair::mono(0),
                cue: None
            }
        );
        assert_eq!(profile.available(6), profile);
        let overlap = OutputPairs {
            cue: Some(ChannelPair::default()),
            ..profile
        };
        assert_eq!(overlap.available(3), OutputPairs::default());
    }

    #[test]
    fn f2062_odd_last_output_is_named_and_selectable_for_either_bus() {
        use egui::accesskit::{Action, ActionRequest};
        let ctx = Context::default();
        ctx.enable_accesskit();
        let names = ["Line", "", " Phones "].map(str::to_owned);
        for bus in ["Main", "Cue"] {
            let mut selected = ChannelPair::default();
            let mut frame = |events| {
                ctx.run(
                    egui::RawInput {
                        events,
                        ..Default::default()
                    },
                    |ctx| {
                        egui::CentralPanel::default().show(ctx, |ui| {
                            pair_picker(ui, bus, &mut selected, None, 3, &names);
                        });
                    },
                )
                .platform_output
                .accesskit_update
                .unwrap()
                .nodes
            };
            let target = |nodes: &[(egui::accesskit::NodeId, egui::accesskit::Node)],
                          label: &str| {
                nodes
                    .iter()
                    .find(|(_, node)| node.label() == Some(label) || node.value() == Some(label))
                    .unwrap()
                    .0
            };
            let click = |target| {
                vec![egui::Event::AccessKitActionRequest(ActionRequest {
                    action: Action::Click,
                    target,
                    data: None,
                })]
            };
            let picker = target(&frame(vec![]), "Output 1/2 · Line");
            let last = target(&frame(click(picker)), "Output 3 (mono) · Phones");
            frame(click(last));
            assert_eq!(selected, ChannelPair { left: 2, right: 2 });
        }
        assert_eq!(
            asio_choices(&[true; 3], Some(ChannelPair::default())).collect::<Vec<_>>(),
            [ChannelPair { left: 2, right: 2 }]
        );
    }

    #[test]
    fn f2062_cue_edit_saves_for_the_default_device_without_a_connect_action() {
        for channels in [3, 4] {
            cue_edit(channels);
        }
    }

    fn cue_edit(channels: u16) {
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
                    output_channels: Some(channels),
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
        assert_eq!(
            pairs.cue,
            Some(ChannelPair {
                left: 2,
                right: channels - 1
            })
        );
        assert!(playback.set_output_pairs(id, pairs));
        let (action, _, toggled) = frame(&playback, vec![]);
        assert!(action.is_none());
        assert_eq!(toggled, Some(egui::accesskit::Toggled::True));
    }

    #[test]
    fn f2062_connected_asio_mono_offers_live_pairs_and_keeps_reconnect_when_unavailable() {
        use egui::accesskit::{Action as AccessAction, ActionRequest, Role};
        let ctx = Context::default();
        ctx.enable_accesskit();
        let mut input = 0;
        let mut desired = 4;
        let mut pairs = OutputPairs {
            main: ChannelPair { left: 4, right: 4 },
            cue: None,
        };
        let names = ["Out 1", "Out 2", "Out 3", "Out 4", "Out 5"].map(str::to_owned);
        let mut frame = |supported, events| {
            let nodes = ctx
                .run(
                    egui::RawInput {
                        events,
                        ..Default::default()
                    },
                    |ctx| {
                        egui::CentralPanel::default().show(ctx, |ui| {
                            asio_pair_fields(
                                ui,
                                Some((supported, pairs.cue)),
                                &mut input,
                                &mut desired,
                            );
                            asio_output_pairs(ui, &names, supported, &mut pairs);
                        });
                    },
                )
                .platform_output
                .accesskit_update
                .unwrap()
                .nodes;
            (pairs, nodes)
        };
        let click = |target| {
            vec![egui::Event::AccessKitActionRequest(ActionRequest {
                action: AccessAction::Click,
                target,
                data: None,
            })]
        };
        let (_, nodes) = frame(&[true, false, true, false, true], vec![]);
        assert!(nodes.iter().any(|(_, node)| {
            node.role() == Role::SpinButton && node.numeric_value() == Some(5.0)
        }));
        assert!(
            nodes
                .iter()
                .any(|(_, node)| { node.value() == Some("No supported stereo output pair.") })
        );

        let supported = &[true, true, false, true, true];
        let (_, nodes) = frame(supported, vec![]);
        assert!(nodes.iter().all(|(_, node)| {
            node.role() != Role::SpinButton || node.numeric_value() != Some(5.0)
        }));
        let main = nodes
            .iter()
            .find(|(_, node)| {
                let name = Some("Output 5 (mono) · Out 5");
                node.value() == name || node.label() == name
            })
            .expect("connected mono pair has an accessible label")
            .0;
        let (_, choices) = frame(supported, click(main));
        assert!(
            !choices
                .iter()
                .any(|(_, node)| node.label() == Some("Output 2/3 · Out 2"))
        );
        let target = choices
            .iter()
            .find(|(_, node)| node.label() == Some("Output 1/2 · Out 1"))
            .expect("supported stereo pair is available without reconnecting")
            .0;
        let (pairs, _) = frame(supported, click(target));
        assert_eq!(pairs.main, ChannelPair::default());
        assert_eq!(pairs.cue, None);
    }

    #[test]
    fn f2062_saved_asio_cue_keeps_manual_main_selection_when_every_live_pair_overlaps() {
        use egui::accesskit::{Action as AccessAction, ActionData, ActionRequest, Role};

        let ctx = Context::default();
        ctx.enable_accesskit();
        let device = "asio:synthetic";
        let saved = OutputPairs {
            main: ChannelPair { left: 2, right: 3 },
            cue: Some(ChannelPair::default()),
        };
        let mut playback = Playback::default();
        playback.output_pairs.insert(device.into(), saved);
        let mut storage = Storage::default();
        playback.save_output_pairs(&mut storage);
        let mut reopened = Playback::default();
        reopened.load_output_pairs(Some(&storage));

        let mono = ChannelPair { left: 2, right: 2 };
        let names = ["Out 1", "Out 2", "Out 3"].map(str::to_owned);
        let supported = [true; 3];
        let mut input = 0;
        let mut desired = mono.left;
        let mut pairs = OutputPairs {
            main: mono,
            ..reopened.output_pairs[device]
        };
        let mut frame = |events| {
            ctx.run(
                egui::RawInput {
                    events,
                    ..Default::default()
                },
                |ctx| {
                    egui::CentralPanel::default().show(ctx, |ui| {
                        asio_pair_fields(
                            ui,
                            Some((&supported, pairs.cue)),
                            &mut input,
                            &mut desired,
                        );
                        asio_output_pairs(ui, &names, &supported, &mut pairs);
                    });
                },
            )
            .platform_output
            .accesskit_update
            .unwrap()
            .nodes
        };
        let initial = frame(vec![]);
        assert!(initial.iter().any(|(_, node)| {
            node.value() == Some("No supported stereo output pair is free with the saved Cue.")
        }));
        let manual = initial
            .iter()
            .find(|(_, node)| node.role() == Role::SpinButton && node.numeric_value() == Some(3.0))
            .expect("the first output channel remains editable")
            .0;
        frame(vec![egui::Event::AccessKitActionRequest(ActionRequest {
            action: AccessAction::SetValue,
            target: manual,
            data: Some(ActionData::NumericValue(2.0)),
        })]);
        let edited = frame(vec![]);
        assert!(edited.iter().any(|(_, node)| {
            node.role() == Role::SpinButton && node.numeric_value() == Some(2.0)
        }));
        assert_eq!(pairs.main, mono);
        assert_eq!(pairs.cue, saved.cue);
        assert_eq!(reopened.output_pairs[device], saved);
    }

    #[test]
    fn f2062_rejected_asio_edit_preserves_route_pairs_and_click() {
        let device = "asio:synthetic";
        let pairs = OutputPairs {
            main: ChannelPair { left: 2, right: 3 },
            cue: Some(ChannelPair { left: 4, right: 5 }),
        };
        let click = ClickOutput {
            destination: ClickDestination::Cue,
            db: -6,
        };
        let settings = OutputSettings {
            device_id: Some(device.into()),
            pair: pairs.main,
            cue_pair: pairs.cue,
            ..Default::default()
        };
        let mut playback = Playback {
            route: settings.clone().into(),
            ..Default::default()
        };
        playback.output_pairs.insert(device.into(), pairs);
        playback.set_click_output(device.into(), click);

        assert!(!playback.set_output_pairs(device.into(), OutputPairs::default()));
        assert_eq!(playback.route.settings, settings);
        assert_eq!(playback.output_pairs.get(device), Some(&pairs));
        assert_eq!(playback.output_click.get(device), Some(&click));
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

        assert_eq!(
            resolve(None, &[device("test:A", 5, true)]),
            OutputPairs {
                main: pair(4, 4),
                cue: first.cue
            },
        );
        assert_eq!(
            resolve(None, &[device("test:A", 3, true)]),
            OutputPairs {
                main: pair(0, 1),
                cue: Some(pair(2, 2))
            },
        );
        assert_eq!(
            resolve(None, &[device("test:A", 1, true)]),
            OutputPairs {
                main: pair(0, 0),
                cue: None
            },
        );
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

#[cfg(all(test, target_os = "linux"))]
#[test]
fn f0038_silent_playback_retries_a_virtual_default_on_next_play() {
    use sample_rate_tests::write_config;
    const CHILD: &str = "NDMS_VIRTUAL_OUTPUT_TEST";
    if std::env::var_os(CHILD).is_none() {
        let dir = tempfile::tempdir().unwrap();
        let config = dir.path().join("alsa.conf");
        std::fs::write(&config, "# No default PCM\n").unwrap();
        let result = std::process::Command::new(std::env::current_exe().unwrap())
            .env_clear()
            .env(CHILD, "1")
            .current_dir(dir.path())
            .env("HOME", dir.path())
            .env("XDG_RUNTIME_DIR", dir.path())
            .env("ALSA_CONFIG_PATH", &config)
            .env("PULSE_SERVER", "unix:/nonexistent/ndms-no-pulse")
            .args([
                "--exact",
                std::thread::current().name().unwrap(),
                "--nocapture",
            ])
            .output()
            .unwrap();
        assert!(
            result.status.success(),
            "{}",
            String::from_utf8_lossy(&result.stderr)
        );
        assert!(String::from_utf8_lossy(&result.stdout).contains("1 passed"));
        return;
    }
    let config = std::env::current_dir().unwrap().join("alsa.conf");
    assert_eq!(
        std::env::var_os("ALSA_CONFIG_PATH").unwrap(),
        config.as_os_str()
    );
    assert_eq!(
        std::fs::read_to_string(&config).unwrap(),
        "# No default PCM\n"
    );
    asio::startup_tests::host::use_virtual_devices();
    let ctx = Context::default();
    let mut session = ProjectSession::new(ProjectDocument::new());
    let original = session.document().manifest().clone();
    session
        .apply(
            session.stamp(),
            &[ndms_session::Command::SetMasterVolume { volume: 0.625 }],
        )
        .unwrap();
    let edited = session.document().manifest().clone();
    let tempo = session.playback_tempo().unwrap();
    let mut playback = Playback::default();
    playback.route.settings.sample_rate = Some(44_100);
    playback.route.settings.buffer_frames = Some(256);
    let wait = |playback: &mut Playback| {
        let deadline = Instant::now() + Duration::from_secs(5);
        loop {
            playback.poll_graph(&ctx, &session, &tempo, false);
            if !playback.preparing
                && playback.output.as_ref().is_some_and(|output| {
                    output.snapshot().playing && output.snapshot().position > 0
                })
            {
                break;
            }
            assert!(
                Instant::now() < deadline,
                "{}",
                playback
                    .error
                    .as_deref()
                    .unwrap_or("playback did not start")
            );
            std::thread::sleep(Duration::from_millis(2));
        }
    };
    playback.play(&ctx, &session, &tempo, 0.0).unwrap();
    wait(&mut playback);
    assert!(playback.silent_output_message().is_some());
    assert!(playback.record_monitor_rate().is_none());
    diagnostics::check_virtual_output(&mut playback, true);
    playback.pause(&tempo);
    let beat = playback.beat;
    assert!(beat > 0.0);
    std::fs::write(&config, "pcm.!default { type null }\n").unwrap();
    playback.play(&ctx, &session, &tempo, 0.0).unwrap();
    wait(&mut playback);
    let output = playback.output.as_ref().unwrap();
    assert!(
        playback.silent_output_message().is_none(),
        "{}",
        playback.summary()
    );
    assert!(
        output
            .config()
            .device_id
            .to_lowercase()
            .starts_with("alsa:")
    );
    assert!(output.snapshot().position >= tempo.beat_to_frame(beat, output.sample_rate()));
    assert_eq!(output.sample_rate(), 44_100);
    assert_eq!(output.config().buffer_frames, Some(256));
    diagnostics::check_virtual_output(&mut playback, false);
    playback.stop();
    drop(playback);

    // The default replaces a saved, now unplugged device (MiniaudioDriver.cpp:78, 114-118).
    let selected = "alsa:ndms_virtual".to_owned();
    let mut restored = Playback::default();
    restored.route.settings.device_id = Some(selected.clone());
    restored.preferred = device_settings::Preference::native(&restored.route);
    let default = Output::negotiate_playback(&restored.route.settings).unwrap();
    let default = default.config().device_id.clone();
    assert!(default != selected && default.starts_with("alsa:"));
    restored.play(&ctx, &session, &tempo, 0.0).unwrap();
    wait(&mut restored);
    assert_eq!(restored.silent_output_message(), None);
    assert_eq!(
        restored.output.as_ref().unwrap().config().device_id,
        default
    );
    assert_eq!(restored.preferred.device_id.as_ref(), Some(&selected));

    // Without a default either, playback stays silent until a device returns.
    restored.disconnect_output();
    write_config(&config, "# No default PCM\n", 1);
    restored.play(&ctx, &session, &tempo, 0.0).unwrap();
    wait(&mut restored);
    assert!(restored.silent_output_message().is_some());
    assert_eq!(restored.preferred.device_id.as_ref(), Some(&selected));
    restored.pause(&tempo);
    // CPAL resolves selected IDs through ALSA hints, even for a null PCM.
    write_config(
        &config,
        r#"
        pcm.!default { type null }
        pcm.ndms_virtual { type null hint { show on description "Synthetic device" } }
    "#,
        2,
    );
    restored.play(&ctx, &session, &tempo, 0.0).unwrap();
    wait(&mut restored);
    assert_eq!(
        restored.output.as_ref().unwrap().config().device_id,
        selected
    );
    restored.stop();
    assert_eq!(session.document().manifest(), &edited);
    session.undo(session.stamp()).unwrap();
    assert_eq!(session.document().manifest(), &original);
    session.redo(session.stamp()).unwrap();
    assert_eq!(session.document().manifest(), &edited);
}
