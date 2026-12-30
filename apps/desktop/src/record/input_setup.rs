// SPDX-License-Identifier: AGPL-3.0-only

use std::sync::Arc;

use eframe::egui::{self, Ui};
use ndms_io::AudioDeviceInfo;

use super::{RecordingAction, RecordingState};
use crate::Action;
use crate::playback::AsioInput;
use crate::settings::input_setup::{InputSetup, channels_enabled};
use crate::settings::{Language, Preferences, Translation, settings_switch};
use crate::theme::{quiet_button, secondary};

#[derive(Clone, Copy, PartialEq)]
pub(crate) struct InputLayout<'a> {
    pub(super) channels: u16,
    pub(super) active: Option<&'a [bool]>,
    pub(super) names: &'a [String],
    pub(super) setup: Option<&'a InputSetup>,
}

impl<'a> InputLayout<'a> {
    pub(super) fn device_allows(self, first: u16, width: u8) -> bool {
        let start = usize::from(first);
        let end = start + usize::from(width);
        end <= usize::from(self.channels)
            && self.active.is_none_or(|active| {
                active
                    .get(start..end)
                    .is_some_and(|channels| channels.iter().all(|available| *available))
            })
    }

    pub(super) fn enabled(self, first: u16, width: u8) -> bool {
        self.setup
            .is_none_or(|setup| channels_enabled(&setup.disabled, first, width))
    }

    pub(super) fn allows(self, first: u16, width: u8) -> bool {
        self.device_allows(first, width) && self.enabled(first, width)
    }

    fn channel_name(self, first: u16) -> Option<&'a str> {
        self.names
            .get(usize::from(first))
            .map(|name| name.trim())
            .filter(|name| !name.is_empty())
    }

    pub(crate) fn label(self, first: u16, width: u8) -> String {
        let fallback = physical_label(first, width);
        let name = self
            .setup
            .and_then(|setup| setup.name(first, width))
            .or_else(|| (width == 1).then(|| self.channel_name(first)).flatten());
        match name {
            Some(name) => format!("{name} ({fallback})"),
            None => fallback,
        }
    }

    pub(crate) fn track_caption(self, first: u16, width: u8, lang: Language) -> String {
        let label = self.label(first, width);
        let status = if !self.device_allows(first, width) {
            Some("Unavailable on this device")
        } else if !self.enabled(first, width) {
            Some("Switched off")
        } else {
            None
        };
        match status {
            Some(status) => format!("{label} · {}", lang.text(status)),
            None => label,
        }
    }

    pub(crate) fn is_standard_choice(self, first: u16, width: u8) -> bool {
        (width == 1 || first.is_multiple_of(2)) && self.allows(first, width)
    }

    /// Each input alone, then the pairs that start on an odd one.
    fn inputs(self) -> impl Iterator<Item = (u16, u8)> {
        (0..self.channels).map(|first| (first, 1)).chain(
            (0..self.channels.saturating_sub(1))
                .step_by(2)
                .map(|first| (first, 2)),
        )
    }

    pub(crate) fn choices(self) -> impl Iterator<Item = (u16, u8)> {
        self.inputs()
            .filter(move |&(first, width)| self.allows(first, width))
    }

    /// The choices and the track's own input, which a picker lists even where it is off or
    /// missing (InputPickList.cs:32-51).
    pub(crate) fn choices_with(self, own: Option<(u16, u8)>) -> Vec<(u16, u8)> {
        let mut choices: Vec<_> = self
            .inputs()
            .filter(|&input| Some(input) == own || self.allows(input.0, input.1))
            .collect();
        choices.extend(own.filter(|own| !choices.contains(own)));
        choices
    }

    /// The user's name, else "In 3" or "In 3/4" (InputPickList.cs:83-86).
    pub(crate) fn short_label(self, first: u16, width: u8, words: &Translation) -> String {
        if let Some(name) = self.setup.and_then(|setup| setup.name(first, width)) {
            return name.to_owned();
        }
        let number = |offset: u32| (u32::from(first) + offset).to_string();
        if width == 2 {
            words.format("In {0}/{1}", &[&number(1), &number(2)])
        } else {
            words.format("In {0}", &[&number(1)])
        }
    }
}

/// The chosen device's inputs, for menus and headers drawn away from the recording state.
#[derive(Clone)]
pub(crate) struct SharedInputs {
    channels: u16,
    active: Option<Vec<bool>>,
    names: Vec<String>,
    setup: Option<InputSetup>,
    known: bool,
}

const SHARED: &str = "record-inputs";
const SETUP: &str = "record-inputs-setup";

impl SharedInputs {
    fn of(layout: InputLayout<'_>, known: bool) -> Self {
        Self {
            channels: layout.channels,
            active: layout.active.map(Into::into),
            names: layout.names.into(),
            setup: layout.setup.cloned(),
            known,
        }
    }

    pub(crate) fn layout(&self) -> InputLayout<'_> {
        InputLayout {
            channels: self.channels,
            active: self.active.as_deref(),
            names: &self.names,
            setup: self.setup.as_ref(),
        }
    }

    /// Keeps the device's inputs for this window's menus. True when a menu asked for the setup.
    pub(crate) fn share(ctx: &egui::Context, layout: Option<InputLayout<'_>>) -> bool {
        let known = layout.is_some();
        // Nota offers inputs 1, 2 and 1/2 while it does not know the device.
        let layout = layout.unwrap_or(InputLayout {
            channels: 2,
            active: None,
            names: &[],
            setup: None,
        });
        ctx.data_mut(|data| {
            let id = egui::Id::new(SHARED);
            let kept = data.get_temp::<Arc<Self>>(id);
            if kept.is_none_or(|kept| kept.known != known || kept.layout() != layout) {
                data.insert_temp(id, Arc::new(Self::of(layout, known)));
            }
            data.remove_temp::<bool>(egui::Id::new(SETUP)).is_some()
        })
    }

    pub(crate) fn get(ctx: &egui::Context) -> Option<Arc<Self>> {
        ctx.data(|data| data.get_temp(egui::Id::new(SHARED)))
    }

    pub(crate) fn open_setup(ctx: &egui::Context) {
        ctx.data_mut(|data| data.insert_temp(egui::Id::new(SETUP), true));
        ctx.request_repaint();
    }

    /// The track's own input, marked when this device cannot give it.
    pub(crate) fn caption(&self, first: u16, width: u8, language: Language) -> String {
        if self.known {
            self.layout().track_caption(first, width, language)
        } else {
            self.layout().label(first, width)
        }
    }
}

pub(crate) fn physical_label(first: u16, width: u8) -> String {
    let first = u32::from(first) + 1;
    if width == 2 {
        format!("Stereo {first} + {}", first + 1)
    } else {
        format!("Input {first}")
    }
}

#[derive(Clone, Copy)]
pub(super) struct Device<'a> {
    pub(super) id: &'a str,
    name: &'a str,
    pub(super) layout: InputLayout<'a>,
    pub(super) rate: Option<u32>,
}

impl Device<'_> {
    fn label(self) -> String {
        if self.layout.active.is_some() {
            format!("ASIO · {}", self.name)
        } else {
            self.name.to_owned()
        }
    }
}

fn devices<'a>(
    inventory: impl Iterator<Item = &'a AudioDeviceInfo> + Clone,
    asio: Option<AsioInput<'a>>,
) -> impl Iterator<Item = Device<'a>> + Clone {
    inventory
        .filter_map(|device| {
            let channels = device.input_channels.filter(|&channels| channels != 0)?;
            Some(Device {
                id: &device.id,
                name: &device.name,
                layout: InputLayout {
                    channels,
                    active: None,
                    names: &[],
                    setup: None,
                },
                rate: device.sample_rate,
            })
        })
        .chain(asio.map(|input| Device {
            id: &input.config.device_id,
            name: &input.config.device_name,
            layout: InputLayout {
                channels: input.config.channels,
                active: Some(input.active_channels),
                names: input.names,
                setup: None,
            },
            rate: Some(input.config.sample_rate),
        }))
}

/// The first entry is the system default, as in PreferencesWindow.cs:1586.
fn device_picker<'a>(
    ui: &mut Ui,
    devices: impl Iterator<Item = Device<'a>> + Clone,
    default_name: Option<&str>,
    selected: &mut Option<String>,
    lang: Language,
) -> bool {
    let label = ui.label(lang.text("Audio input"));
    let mut picked = false;
    let default = lang.text("System default");
    egui::ComboBox::from_id_salt("record_audio_device")
        .truncate()
        .selected_text(
            devices
                .clone()
                .find(|device| Some(device.id) == selected.as_deref())
                .map_or_else(
                    || match default_name {
                        Some(name) => format!("{default} ({name})"),
                        None => default.to_owned(),
                    },
                    Device::label,
                ),
        )
        .show_ui(ui, |ui| {
            picked |= ui.selectable_value(selected, None, default).clicked();
            for device in devices {
                picked |= ui
                    .selectable_value(selected, Some(device.id.to_owned()), device.label())
                    .clicked();
            }
        })
        .response
        .labelled_by(label.id);
    picked
}

const INPUT_KEY: &str = "audio_input_device";

impl RecordingState {
    pub(crate) fn load_input_device(&mut self, storage: Option<&dyn eframe::Storage>) {
        self.pending_input = storage
            .and_then(|storage| eframe::get_value(storage, INPUT_KEY))
            .flatten();
    }

    pub(crate) fn restore_input_inventory(
        &mut self,
        enumerate: impl FnOnce() -> Option<Vec<AudioDeviceInfo>>,
    ) {
        if self
            .pending_input
            .as_deref()
            .is_some_and(|id| !id.starts_with("asio:"))
        {
            self.set_audio_inventory(enumerate());
        }
    }

    pub(crate) fn save_input_device(&self, storage: &mut dyn eframe::Storage) {
        let selected = self
            .settings
            .audio_device
            .as_deref()
            .or(self.pending_input.as_deref())
            .map(InputSetup::key);
        eframe::set_value(storage, INPUT_KEY, &selected);
    }

    pub(super) fn set_audio_inventory(&mut self, inventory: Option<Vec<AudioDeviceInfo>>) {
        self.devices = inventory;
        if let Some(list) = self.devices.as_deref()
            && !self.busy()
            && !self.monitor.enabled()
        {
            self.default_input.observe_inventory(list);
        }
        let Some(selected) = self
            .settings
            .audio_device
            .as_ref()
            .or(self.pending_input.as_ref())
        else {
            return;
        };
        if selected.starts_with("asio:") {
            return;
        }
        let available = devices(self.devices.iter().flatten(), None)
            .filter(|item| item.id == selected)
            .count()
            == 1;
        if available {
            if self.settings.audio_device.is_none() {
                self.settings.audio_device = self.pending_input.take();
            }
        } else if self.settings.audio_device.is_some() {
            self.pending_input = self.settings.audio_device.take();
        }
    }

    pub(crate) fn input_layout<'a>(
        &'a self,
        asio: Option<AsioInput<'a>>,
        preferences: &'a Preferences,
    ) -> Option<InputLayout<'a>> {
        let device = self.selected_device(asio)?;
        Some(InputLayout {
            setup: preferences
                .audio_input_setups
                .get(InputSetup::key(device.id)),
            ..device.layout
        })
    }

    pub(super) fn selected_device<'a>(&'a self, asio: Option<AsioInput<'a>>) -> Option<Device<'a>> {
        let selected = self.audio_device()?;
        let listed = self.default_input.with_listed(self.devices.as_deref());
        let mut matches = devices(listed, asio).filter(|device| device.id == selected);
        matches.next().filter(|_| matches.next().is_none())
    }

    pub(super) fn show_device_picker(
        &mut self,
        ui: &mut Ui,
        asio: Option<AsioInput<'_>>,
        lang: Language,
    ) {
        let listed = self.default_input.with_listed(self.devices.as_deref());
        let picked = device_picker(
            ui,
            devices(listed, asio),
            self.default_input.name(),
            &mut self.settings.audio_device,
            lang,
        );
        if picked {
            self.pending_input = None;
        } else if self.settings.audio_device.is_none() && self.pending_input.is_some() {
            let tr = |message| lang.text(message);
            ui.label(secondary(tr("Selected device unavailable")));
        }
    }

    pub(crate) fn show_input_setup(
        &mut self,
        ui: &mut Ui,
        asio: Option<AsioInput<'_>>,
        draft: &mut Preferences,
        actions: &mut Vec<Action>,
    ) {
        let lang = draft.ui_language();
        let tr = |message| lang.text(message);
        if self.busy() {
            ui.label(tr("Finish recording before changing input setup."));
            return;
        }
        ui.horizontal_wrapped(|ui| {
            self.show_device_picker(ui, asio, lang);
            if (self.settings.audio_device.is_some() || self.pending_input.is_some())
                && ui.add(quiet_button(tr("Clear input"))).clicked()
            {
                self.settings.audio_device = None;
                self.pending_input = None;
            }
            if ui.add(quiet_button(tr("Refresh input devices"))).clicked() {
                actions.push(Action::Recording(RecordingAction::Refresh));
            }
        });
        let Some(device) = self.selected_device(asio) else {
            ui.label(tr(
                "Select or refresh an audio input device to configure its channels.",
            ));
            return;
        };
        let key = InputSetup::key(device.id);
        let mut setup = draft.audio_input_setups.remove(key).unwrap_or_default();
        ui.push_id(key, |ui| {
            for first in 0..device.layout.channels {
                ui.horizontal_wrapped(|ui| {
                    let mut on = channels_enabled(&setup.disabled, first, 1);
                    if settings_switch(ui, &mut on, &physical_label(first, 1)).changed() {
                        if on {
                            setup.disabled.remove(&first);
                        } else {
                            setup.disabled.insert(first);
                        }
                    }
                    if !device.layout.device_allows(first, 1) {
                        ui.label(secondary(tr("Unavailable on this device")));
                    }
                    input_name(
                        ui,
                        &mut setup,
                        first,
                        1,
                        device.layout.channel_name(first),
                        lang,
                    );
                });
            }
            if device.layout.channels > 1 {
                ui.separator();
                ui.strong(tr("Stereo pairs"));
                for first in 0..device.layout.channels - 1 {
                    if first % 2 != 0 && setup.name(first, 2).is_none() {
                        continue;
                    }
                    ui.horizontal_wrapped(|ui| {
                        let label = physical_label(first, 2);
                        ui.label(label);
                        input_name(ui, &mut setup, first, 2, None, lang);
                    });
                }
            }
        });
        if !setup.is_empty() {
            draft.audio_input_setups.insert(key.to_owned(), setup);
        }
    }
}

fn input_name(
    ui: &mut Ui,
    setup: &mut InputSetup,
    first: u16,
    width: u8,
    driver_name: Option<&str>,
    lang: Language,
) {
    let mut name = setup.edit_name(first, width).to_owned();
    let label = lang.text(if width == 2 {
        "Stereo pair name"
    } else {
        "Input name"
    });
    let id = ui.make_persistent_id(("input name", first, width));
    let response = ui.add(
        egui::TextEdit::singleline(&mut name)
            .id(id)
            .desired_width(125.0)
            .char_limit(40)
            .hint_text(driver_name.unwrap_or(label)),
    );
    ui.ctx().accesskit_node_builder(response.id, |node| {
        node.set_label(format!("{label} · {}", physical_label(first, width)));
    });
    if response.changed() {
        setup.set_name(first, width, &name);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::record::{capture, draw_channels};
    use crate::{Workspace, settings::Settings};
    use egui::accesskit::{Action as AccessAction, ActionRequest};
    use egui::{Context, Event, FullOutput, RawInput, Rect, pos2};
    use ndms_project::ProjectDocument;
    use serde_json::json;

    #[derive(Default)]
    struct Store(String);

    impl eframe::Storage for Store {
        fn get_string(&self, _: &str) -> Option<String> {
            Some(self.0.clone())
        }
        fn set_string(&mut self, _: &str, value: String) {
            self.0 = value;
        }
        fn flush(&mut self) {}
    }

    fn control(output: &FullOutput, label: &str, action: AccessAction) -> Event {
        let target = output
            .platform_output
            .accesskit_update
            .as_ref()
            .unwrap()
            .nodes
            .iter()
            .find_map(|(id, node)| {
                ((node.label() == Some(label) || node.value() == Some(label))
                    && node.supports_action(action))
                .then_some(*id)
            })
            .unwrap_or_else(|| panic!("missing {label}"));
        Event::AccessKitActionRequest(ActionRequest {
            target,
            action,
            data: None,
        })
    }

    fn listed(output: &FullOutput, label: &str) -> bool {
        output
            .platform_output
            .accesskit_update
            .as_ref()
            .unwrap()
            .nodes
            .iter()
            .any(|(_, node)| node.label() == Some(label) || node.value() == Some(label))
    }

    #[test]
    fn f2068_input_returns_only_with_the_same_unambiguous_device() {
        let mut original = RecordingState::default();
        original.set_test_audio_inputs(Some("test:A"), &[("test:A", 4)]);
        let mut store = Store::default();
        original.save_input_device(&mut store);
        let mut reopened = RecordingState::default();
        reopened.load_input_device(Some(&store));
        assert!(reopened.settings.audio_device.is_none());
        let mut source = RecordingState::default();
        source.set_test_audio_inputs(None, &[("test:B", 4)]);
        reopened.set_audio_inventory(source.devices.take());
        assert!(reopened.settings.audio_device.is_none());
        source.set_test_audio_inputs(None, &[("test:A", 2), ("test:A", 4)]);
        reopened.set_audio_inventory(source.devices.take());
        assert!(reopened.settings.audio_device.is_none());
        reopened.save_input_device(&mut store);
        reopened.load_input_device(Some(&store));
        reopened.restore_input_inventory(|| original.devices.take());
        assert_eq!(reopened.settings.audio_device.as_deref(), Some("test:A"));
        reopened.set_audio_inventory(Some(vec![]));
        assert!(reopened.settings.audio_device.is_none());
        assert!(!reopened.busy());
    }

    #[test]
    fn f2068_settings_edit_persist_and_route_the_original_physical_indices() {
        let ctx = Context::default();
        ctx.enable_accesskit();
        let mut storage = Store("(classic:true)".into());
        let mut settings = Settings::default();
        settings.current = Preferences::load(Some(&storage));
        assert!(settings.current.audio_input_setups.is_empty());
        crate::theme::install_offscreen(&ctx, settings.current.classic);
        let mut recording = RecordingState::default();
        recording.set_test_audio_inputs(Some("native:A"), &[("native:A", 4), ("native:B", 4)]);

        let raw = |events| RawInput {
            screen_rect: Some(Rect::from_min_max(pos2(0., 0.), pos2(400., 900.))),
            events,
            ..Default::default()
        };
        let frame = |settings: &mut Settings, recording: &mut RecordingState, events| {
            ctx.run(raw(events), |ctx| {
                let mut actions = Vec::new();
                settings.show(ctx, true, &[], &[], None, |page, ui, draft| {
                    if page == crate::settings::ConnectionPage::Inputs {
                        recording.show_input_setup(ui, None, draft, &mut actions);
                    }
                });
                assert!(actions.is_empty());
            })
        };
        settings.open();
        let first = frame(&mut settings, &mut recording, vec![]);
        let inputs = frame(
            &mut settings,
            &mut recording,
            vec![control(&first, "Inputs", AccessAction::Click)],
        );
        // Each input has a switch (PreferencesWindow.AudioIo.cs 142).
        let switches = |output: &egui::FullOutput| {
            let tree = output.platform_output.accesskit_update.as_ref().unwrap();
            tree.nodes
                .iter()
                .filter(|(_, node)| node.role() == egui::accesskit::Role::Switch)
                .filter_map(|(_, node)| Some((node.label()?.to_owned(), node.toggled()?)))
                .collect::<Vec<_>>()
        };
        let on = egui::accesskit::Toggled::True;
        let listed_switches = switches(&inputs);
        assert!(listed_switches.contains(&("Input 1".into(), on)));
        assert!(listed_switches.contains(&("Input 2".into(), on)));
        let toggled = frame(
            &mut settings,
            &mut recording,
            vec![control(&inputs, "Input 2", AccessAction::Click)],
        );
        let focused = frame(
            &mut settings,
            &mut recording,
            vec![control(
                &toggled,
                "Input name · Input 3",
                AccessAction::Focus,
            )],
        );
        assert!(listed(&focused, "Input name · Input 3"));
        frame(
            &mut settings,
            &mut recording,
            vec![Event::Text("Vocal".into())],
        );
        frame(&mut settings, &mut recording, vec![Event::Text(" ".into())]);
        let mono = frame(
            &mut settings,
            &mut recording,
            vec![Event::Text("mic".into())],
        );
        let _ = frame(
            &mut settings,
            &mut recording,
            vec![control(
                &mono,
                "Stereo pair name · Stereo 3 + 4",
                AccessAction::Focus,
            )],
        );
        let stereo = frame(
            &mut settings,
            &mut recording,
            vec![Event::Text("Room pair".into())],
        );
        assert!(settings.current.audio_input_setups.is_empty());
        frame(
            &mut settings,
            &mut recording,
            vec![control(&stereo, "Apply", AccessAction::Click)],
        );
        eframe::set_value(&mut storage, "preferences", &settings.current);
        let reopened = Preferences::load(Some(&storage));
        assert!(reopened.classic);
        let layout = recording.input_layout(None, &reopened).unwrap();
        assert!(layout.allows(0, 1));
        assert!(!layout.allows(0, 2));
        assert!(!layout.allows(1, 1));
        assert!(!layout.allows(1, 2));
        assert_eq!(layout.label(2, 1), "Vocal mic (Input 3)");
        assert_eq!(layout.label(2, 2), "Room pair (Stereo 3 + 4)");

        let document = ProjectDocument::new().with_manifest(json!({
            "formatVersion": 39,
            "tracks": [{"type": 0, "name": "Take", "armed": true, "inputFirst": 1, "inputWidth": 2}]
        })).unwrap();
        let mut workspace = Workspace::new(document, &ctx, false);
        let track = workspace.session.track_id(0).unwrap();
        let mut actions = Vec::new();
        let mut picker = |events| {
            ctx.run(raw(events), |ctx| {
                egui::CentralPanel::default().show(ctx, |ui| {
                    let node = &workspace.session.document().manifest()["tracks"][0];
                    draw_channels(
                        ui,
                        (track, 0),
                        node,
                        &workspace,
                        Some(layout),
                        Language::English,
                        &mut actions,
                    );
                });
            })
        };
        let output = picker(vec![]);
        let output = picker(vec![control(
            &output,
            "Stereo 1 + 2 · Switched off",
            AccessAction::Click,
        )]);
        assert!(!listed(&output, "Input 2"));
        assert!(listed(&output, "Room pair (Stereo 3 + 4)"));
        picker(vec![control(
            &output,
            "Room pair (Stereo 3 + 4)",
            AccessAction::Click,
        )]);
        let [Action::Commands(commands)] = actions.as_slice() else {
            panic!("expected a physical input routing command");
        };
        workspace
            .session
            .apply(workspace.session.stamp(), commands)
            .unwrap();
        let node = &workspace.session.document().manifest()["tracks"][0];
        assert_eq!(capture::hardware_channels(node), Ok((2, 2)));

        recording.set_test_audio_inputs(Some("native:B"), &[("native:A", 4), ("native:B", 4)]);
        let other = recording.input_layout(None, &reopened).unwrap();
        assert!(other.allows(1, 2));
        assert_eq!(other.label(2, 1), "Input 3");
        recording.set_test_audio_inputs(Some("native:A"), &[("native:A", 4)]);
        let (_, channels) = recording
            .mcp_audio_inputs(&crate::playback::Playback::default(), &reopened)
            .unwrap();
        assert_eq!(
            channels,
            vec![
                Some(String::new()),
                None,
                Some("Vocal mic".into()),
                Some(String::new())
            ]
        );
    }

    #[test]
    fn f0874_device_lists_mono_and_odd_start_stereo_but_keeps_legacy_input_usable() {
        let mut setup = InputSetup::default();
        setup.set_name(1, 2, "Previously configured");
        let layout = InputLayout {
            channels: 5,
            active: None,
            names: &[],
            setup: Some(&setup),
        };
        assert_eq!(
            layout.choices().collect::<Vec<_>>(),
            [(0, 1), (1, 1), (2, 1), (3, 1), (4, 1), (0, 2), (2, 2)]
        );
        assert!(layout.allows(1, 2));
        assert_eq!(
            layout.track_caption(1, 2, Language::English),
            "Previously configured (Stereo 2 + 3)"
        );
    }

    #[test]
    fn f2068_asio_names_and_switches_follow_the_driver_across_leases_and_gaps() {
        let mut preferences = Preferences::default();
        let mut setup = InputSetup::default();
        setup.set_name(2, 1, "Vox");
        setup.disabled.insert(3);
        preferences
            .audio_input_setups
            .insert("asio:driver".into(), setup);
        let mut recording = RecordingState::default();
        let mut config = ndms_io::InputConfig {
            device_id: "asio:driver:1".into(),
            device_name: "Synthetic".into(),
            sample_rate: 48_000,
            channels: 5,
            buffer_frames: None,
            latency_frames: None,
        };
        let names = ["Mic 1", "Mic 2", "Mic 3", "Mic 4", "Mic 5"].map(str::to_owned);
        let lanes = [false, false, true, true, true];
        let mut store = Store::default();
        recording.set_test_audio_inputs(Some(&config.device_id), &[]);
        recording.save_input_device(&mut store);
        let mut check = |config: &ndms_io::InputConfig| {
            recording = RecordingState::default();
            recording.load_input_device(Some(&store));
            recording.restore_input_inventory(|| {
                panic!("ASIO must wait for an explicit driver connection")
            });
            let mut other = config.clone();
            other.device_id = "asio:other:1".into();
            for device in [&other, config] {
                recording.sync_asio_input(Some(AsioInput {
                    config: device,
                    active_channels: &lanes,
                    names: &names,
                }));
                assert_eq!(
                    recording.settings.audio_device.is_some(),
                    device.device_id == config.device_id
                );
            }
            assert_eq!(
                recording.settings.audio_device.as_ref(),
                Some(&config.device_id)
            );
            let layout = recording
                .input_layout(
                    Some(AsioInput {
                        config,
                        active_channels: &lanes,
                        names: &names,
                    }),
                    &preferences,
                )
                .unwrap();
            assert_eq!(layout.choices().collect::<Vec<_>>(), [(2, 1), (4, 1)]);
            assert_eq!(layout.label(2, 1), "Vox (Input 3)");
            assert_eq!(layout.label(4, 1), "Mic 5 (Input 5)");
        };
        check(&config);
        config.device_id = "asio:driver:2".into();
        check(&config);
        assert!(recording.input_layout(None, &preferences).is_none());
    }
}
