// SPDX-License-Identifier: AGPL-3.0-only

use super::*;
use crate::settings::plugin_visibility::Visibility;

/// The top row of the unfiltered Audio Effects tab.
const FIRST_EFFECT: &str = "Auto Filter";

/// The browser fed with made-up scan results. No plug-in binary is involved.
struct Rail {
    context: Context,
    browser: BrowserState,
    session: ProjectSession,
    plugins: Vec<PluginDescriptor>,
    visibility: Visibility,
}

impl Rail {
    fn new(plugins: Vec<PluginDescriptor>) -> Self {
        Self {
            context: context(),
            browser: BrowserState {
                tab: Tab::AudioEffects,
                ..Default::default()
            },
            session: ProjectSession::new(ProjectDocument::new()),
            plugins,
            visibility: Visibility::default(),
        }
    }

    fn frame(&mut self, events: Vec<Event>) -> egui::FullOutput {
        self.context.run(input(events, 430.0), |ctx| {
            egui::CentralPanel::default().show(ctx, |ui| {
                let commands = self.browser.show_with_target(
                    ui,
                    BrowserTarget {
                        session: &self.session,
                        selected_track: None,
                        plugins: &self.plugins,
                        plugin_visibility: &self.visibility,
                        master_selected: false,
                        blocked: false,
                    },
                    0.0,
                );
                assert!(commands.is_empty());
            });
        })
    }

    fn press(&mut self, label: &str) {
        let output = self.frame(Vec::new());
        self.frame(vec![click(&output, label)]);
    }

    fn shows(&mut self, label: &str) -> bool {
        let output = self.frame(Vec::new());
        text_position(&output, label).is_some()
    }

    fn disable(&mut self, ids: &[PluginId]) {
        let ids: Vec<_> = ids.iter().map(ToString::to_string).collect();
        self.visibility = serde_json::from_value(json!({ "disabled": ids })).unwrap();
    }
}

fn plugin(id: PluginId, name: &str, instrument: bool, category: Option<&str>) -> PluginDescriptor {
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
