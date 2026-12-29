// SPDX-License-Identifier: AGPL-3.0-only

use super::*;
use crate::settings::plugin_visibility::Visibility;

/// The top row of the unfiltered Audio Effects tab.
const FIRST_EFFECT: &str = "Auto Filter";

/// The browser fed with made-up scan results. No plug-in binary is involved.
pub(super) struct Rail {
    pub(super) context: Context,
    pub(super) browser: BrowserState,
    pub(super) session: ProjectSession,
    plugins: Vec<PluginDescriptor>,
    visibility: Visibility,
    pub(super) track: Option<TrackId>,
    blocked: bool,
    pub(super) width: f32,
    pub(super) height: f32,
}

impl Rail {
    pub(super) fn new(plugins: Vec<PluginDescriptor>) -> Self {
        Self {
            context: context(),
            browser: BrowserState {
                tab: Tab::AudioEffects,
                ..Default::default()
            },
            session: ProjectSession::new(ProjectDocument::new()),
            plugins,
            visibility: Visibility::default(),
            track: None,
            blocked: false,
            width: 430.0,
            height: 650.0,
        }
    }

    pub(super) fn track(&mut self, kind: TrackKind) {
        let create = Command::CreateTrack {
            kind,
            name: "Fixture".into(),
        };
        let stamp = self.session.stamp();
        self.session.apply(stamp, &[create]).unwrap();
        self.track = self.session.track_id(0);
    }

    pub(super) fn frame(&mut self, events: Vec<Event>) -> egui::FullOutput {
        let mut input = input(events, self.width);
        input.screen_rect = Some(Rect::from_min_size(
            Pos2::ZERO,
            vec2(self.width, self.height),
        ));
        self.context.run(input, |ctx| {
            egui::CentralPanel::default().show(ctx, |ui| {
                let commands = self.browser.show_with_target(
                    ui,
                    BrowserTarget {
                        session: &self.session,
                        selected_track: self.track,
                        plugins: &self.plugins,
                        plugin_visibility: &self.visibility,
                        master_selected: false,
                        blocked: self.blocked,
                    },
                    0.0,
                );
                assert!(commands.is_empty());
            });
        })
    }

    pub(super) fn press(&mut self, label: &str) {
        let output = self.frame(Vec::new());
        self.frame(vec![click(&output, label)]);
    }

    fn shows(&mut self, label: &str) -> bool {
        let output = self.frame(Vec::new());
        text_position(&output, label).is_some()
    }

    pub(super) fn position(&mut self, label: &str) -> Pos2 {
        let output = self.frame(Vec::new());
        text_position(&output, label).unwrap_or_else(|| panic!("missing {label}"))
    }

    fn double_click(&mut self, label: &str) {
        let center = self.position(label);
        for pressed in [true, false, true, false] {
            self.frame(pointer(center, egui::PointerButton::Primary, pressed));
        }
    }

    fn disable(&mut self, ids: &[PluginId]) {
        let ids: Vec<_> = ids.iter().map(ToString::to_string).collect();
        self.visibility = serde_json::from_value(json!({ "disabled": ids })).unwrap();
    }
}

pub(super) fn plugin(
    id: PluginId,
    name: &str,
    instrument: bool,
    category: Option<&str>,
) -> PluginDescriptor {
    PluginDescriptor {
        id,
        name: name.into(),
        instrument,
        vendor: Some("Studio Fixture".into()),
        category: category.map(str::to_owned),
        version: 1,
        sidechain: None,
    }
}

#[test]
fn f1748_other_is_offered_only_while_an_enabled_plugin_lands_there() {
    let unknown = PluginId::Vst3([1; 16]);
    let mut rail = Rail::new(vec![
        plugin(unknown, "Mystery Box", false, Some("Fx|Network")),
        plugin(PluginId::Vst2(2), "Hall Fixture", false, Some("Reverb")),
    ]);
    rail.disable(&[unknown]);
    assert!(!rail.shows("Other"));
    assert!(rail.shows(FIRST_EFFECT));

    rail.disable(&[]);
    rail.press("Other");
    assert!(rail.shows("Mystery Box"));
    assert!(!rail.shows("Hall Fixture"));
    assert!(!rail.shows(FIRST_EFFECT));

    rail.disable(&[unknown]);
    assert!(!rail.shows("Other"));
    assert!(rail.shows(FIRST_EFFECT));
}

#[test]
fn f1748_a_pick_whose_chip_went_away_on_another_tab_does_not_come_back() {
    let unknown = PluginId::Vst3([1; 16]);
    for tab in ["Instruments", "Files"] {
        let mut rail = Rail::new(vec![
            plugin(unknown, "Mystery Box", false, Some("Fx|Network")),
            plugin(PluginId::Vst2(2), "Hall Fixture", false, Some("Reverb")),
        ]);
        rail.press("Other");
        assert!(!rail.shows(FIRST_EFFECT));

        rail.press(tab);
        rail.disable(&[unknown]);
        rail.frame(Vec::new());
        rail.disable(&[]);
        rail.press("Audio Effects");
        assert!(rail.shows("Other"));
        assert!(rail.shows(FIRST_EFFECT), "left on {tab}");
    }
}

#[test]
fn f1748_a_vst2_instrument_that_names_no_category_is_a_synth() {
    let mut rail = Rail::new(vec![
        plugin(PluginId::Vst2(1), "Plain Synth", true, None),
        plugin(PluginId::Vst3([2; 16]), "Bare Class", true, None),
    ]);
    rail.press("Instruments");
    rail.press("Synths");
    assert!(rail.shows("Plain Synth"));
    assert!(!rail.shows("Bare Class"));
    rail.press("Other");
    assert!(!rail.shows("Plain Synth"));
    assert!(rail.shows("Bare Class"));
}

#[test]
fn f1748_an_unreviewed_plugin_is_filed_but_only_asks_for_a_review() {
    let hall = PluginId::Vst3([1; 16]);
    let synth = PluginId::Vst2(2);
    let mut rail = Rail::new(Vec::new());
    rail.track(TrackKind::Audio);
    rail.browser.devices.unreviewed = vec![
        plugin(hall, "Hall Fixture", false, Some("Reverb")),
        plugin(synth, "Synth Fixture", true, Some("Synth")),
    ];
    assert!(!rail.shows("Other"));
    rail.press("Dynamics");
    assert!(!rail.shows("Hall Fixture"));
    rail.press("Reverb & delay");
    assert!(rail.shows("VST3 · Studio Fixture · Review required"));

    let center = rail.position("Hall Fixture");
    rail.frame(pointer(center, egui::PointerButton::Primary, true));
    rail.frame(vec![Event::PointerMoved(center + vec2(60.0, 40.0))]);
    assert!(!egui::DragAndDrop::has_any_payload(&rail.context));
    rail.frame(vec![Event::PointerButton {
        pos: center + vec2(60.0, 40.0),
        button: egui::PointerButton::Primary,
        pressed: false,
        modifiers: egui::Modifiers::NONE,
    }]);
    assert_eq!(rail.browser.take_plugin_review(), None);

    rail.blocked = true;
    rail.double_click("Hall Fixture");
    assert_eq!(rail.browser.take_plugin_review(), None);
    rail.blocked = false;
    rail.double_click("Hall Fixture");
    assert_eq!(rail.browser.take_plugin_review(), Some(hall));

    rail.press("Instruments");
    rail.press("Synths");
    rail.press("Synth Fixture");
    assert_eq!(rail.browser.take_plugin_review(), Some(synth));
    assert!(device_drop::Request::take(&rail.context).is_none());

    rail.disable(&[hall, synth]);
    assert!(!rail.shows("Synth Fixture"));
}

#[test]
fn f1748_a_format_that_needs_a_review_does_not_hide_the_approved_one() {
    let approved = PluginId::Vst2(1);
    let mut rail = Rail::new(vec![plugin(approved, "Gain Fixture", false, Some("EQ"))]);
    let preferred = plugin(
        PluginId::Vst3([2; 16]),
        "Gain Fixture",
        false,
        Some("Filter"),
    );
    rail.browser.devices.unreviewed = vec![preferred.clone()];
    rail.press("EQ & filter");
    assert!(rail.shows("VST2 · Studio Fixture"));
    assert!(rail.shows("VST3 · Studio Fixture · Review required"));
    rail.press("Plug-in view");
    rail.press("Show alternate formats");
    rail.press("Plug-in view");
    assert!(rail.shows("VST2 · Studio Fixture"));
    assert!(!rail.shows("VST3 · Studio Fixture · Review required"));

    rail.browser.devices.unreviewed.clear();
    rail.plugins.push(preferred);
    assert!(rail.shows("VST3 · Studio Fixture"));
    assert!(!rail.shows("VST2 · Studio Fixture"));
}

/// Tokens and chips from DeviceCategories.cs, category names from Vst2ScanBackend.cpp and
/// PlugType strings from the VST3 SDK.
#[test]
fn f1748_every_category_nota_knows_reaches_its_chip() {
    const EFFECTS: &[(&str, &str)] = &[
        ("EQ", "EQ & filter"),
        ("Filter", "EQ & filter"),
        ("Dynamics", "Dynamics"),
        ("Mastering", "Dynamics"),
        ("Reverb", "Reverb & delay"),
        ("Delay", "Reverb & delay"),
        ("Modulation", "Modulation"),
        ("Distortion", "Distortion"),
        ("Pitch Shift", "Pitch & time"),
        ("Analyzer", "Utility"),
        ("Tools", "Utility"),
        ("Spatial", "Utility"),
        ("Surround", "Utility"),
        ("Restoration", "Utility"),
        ("Up-Downmix", "Utility"),
        ("Fx", "Other"),
        ("Fx|EQ", "EQ & filter"),
        ("Fx/Dynamics/Reverb", "Dynamics"),
        ("Fx|Instrument|Delay", "Reverb & delay"),
        (" fx | REVERB ", "Reverb & delay"),
        ("Fx|Instrument", "Other"),
        ("Fx|Network", "Other"),
        ("Fx|Generator", "Other"),
        ("Effect", "Other"),
        ("RoomFx", "Other"),
        ("Spacializer", "Other"),
        ("SurroundFx", "Other"),
        ("Analysis", "Other"),
        ("OfflineProcess", "Other"),
        ("Shell", "Other"),
        ("Synth", "Other"),
        ("", "Other"),
    ];
    const INSTRUMENTS: &[(&str, &str)] = &[
        ("Synth", "Synths"),
        ("Piano", "Keys & physical"),
        ("Drum", "Drums"),
        ("Sampler", "Samplers"),
        ("Instrument", "Other"),
        ("Instrument|Synth", "Synths"),
        ("Instrument|Drum|Sampler", "Drums"),
        ("Instrument|Synth|Sampler", "Synths"),
        ("Instrument/Piano", "Keys & physical"),
        ("Instrument|External", "Other"),
        ("Generator", "Other"),
        ("Reverb", "Other"),
        ("", "Other"),
    ];
    for (tab, instrument, table) in [
        ("Audio Effects", false, EFFECTS),
        ("Instruments", true, INSTRUMENTS),
    ] {
        let fixtures = table.iter().enumerate().map(|(index, (reported, _))| {
            let id = match index % 2 {
                0 => PluginId::Vst3([index as u8 + 1; 16]),
                _ => PluginId::Vst2(index as u32 + 1),
            };
            plugin(
                id,
                &format!("Fixture {index:02}"),
                instrument,
                Some(reported),
            )
        });
        let mut rail = Rail::new(fixtures.collect());
        rail.height = 2600.0;
        rail.press(tab);
        let mut chips: Vec<_> = table.iter().map(|(_, chip)| *chip).collect();
        chips.sort_unstable();
        chips.dedup();
        for chip in chips {
            rail.press(chip);
            let output = rail.frame(Vec::new());
            for (index, (reported, expected)) in table.iter().enumerate() {
                assert_eq!(
                    text_position(&output, &format!("Fixture {index:02}")).is_some(),
                    *expected == chip,
                    "{reported:?} under {chip}"
                );
            }
            rail.press(chip);
        }
    }
}

#[test]
fn f1748_a_saved_device_is_listed_under_other() {
    let folder = tempfile::tempdir().unwrap();
    let root = folder.path().canonicalize().unwrap();
    let path = root.join("Fixture.notadevice");
    let device = json!({
        "format": "nota.device", "formatVersion": 1, "kind": "audioEffect",
        "id": "cb188481-6179-457a-a53b-cd1c824961c0", "name": "Saved Fixture",
        "source": "export default device({name:'Saved Fixture',process(l,r){return [l,r];}});",
    });
    std::fs::write(&path, device.to_string()).unwrap();
    let unknown = PluginId::Vst3([1; 16]);
    let mut rail = Rail::new(vec![plugin(unknown, "Mystery Box", false, Some("Fx"))]);
    rail.height = 3000.0;
    rail.browser.saved_devices.configure(Some(&root)).unwrap();
    rail.browser.saved_devices.import(&path).unwrap();
    assert!(rail.shows("Patch (1)"));
    rail.press("Other");
    assert!(rail.shows("Mystery Box"));
    assert!(rail.shows("Patch (1)"));
    rail.press("Custom");
    assert!(!rail.shows("Patch (1)"));
    assert!(rail.shows("Custom audio effect"));

    // As in the original, only a plug-in brings up the Other chip.
    rail.press("Custom");
    rail.disable(&[unknown]);
    assert!(rail.shows("Patch (1)"));
    assert!(!rail.shows("Other"));
}
