// SPDX-License-Identifier: AGPL-3.0-only

//! The bottom panel follows the selection by the rules of `DetailDecision.cs` 20-31,
//! `DetailHost.cs` 40-89 and `MainWindow.Menu.cs` 245-257.

use super::*;
use crate::settings::Shortcut;

const HINT: &str = "Select a clip in the arrangement.";

fn project(tracks: Value) -> Harness {
    let mut ui = Harness::new(48.);
    // Tall enough for three tracks above the open panel.
    ui.screen.max.y = 1400.;
    ui.app.browser_visible = false;
    ui.app.show_inspector = false;
    ui.app.show_mixer = false;
    let doc = ProjectDocument::new();
    let mut manifest = doc.manifest().clone();
    manifest["tracks"] = tracks;
    ui.app.workspace = Some(Workspace::new(
        doc.with_manifest(manifest).unwrap(),
        &ui.ctx,
        false,
    ));
    ui
}

fn song() -> Harness {
    project(json!([
        {"type":1, "name":"Lead", "midiClips":[
            {"name":"Phrase", "startBeat":1, "lengthBeats":4,
             "notes":[{"pitch":60, "start":0.5, "length":1}]}
        ]},
        {"type":0, "name":"Bus"},
        {"type":1, "name":"Other", "midiClips":[
            {"name":"Later", "startBeat":9, "lengthBeats":4, "notes":[]},
            {"name":"Alternate", "startBeat":1, "lengthBeats":4, "notes":[]}
        ]}
    ]))
}

impl Harness {
    fn press_at(&mut self, pos: Pos2) {
        self.frame(vec![Event::PointerMoved(pos), pointer(pos, true)]);
        self.frame(vec![pointer(pos, false)]);
    }

    fn click_on(&mut self, label: &str) {
        let frame = self.frame(vec![]);
        self.press_at(bounds(control(&frame, label).1).center());
    }

    fn double_click(&mut self, label: &str) {
        self.click_on(label);
        self.click_on(label);
    }

    /// Clicks the name of a track heading in the arrangement or in Modular.
    fn heading(&mut self, track: &str) {
        let frame = self.frame(vec![]);
        let row = bounds(control(&frame, track).1);
        // Click the track number, left of the name box that double-click renames.
        self.press_at(pos2(row.left() + 12., row.top() + 23.));
    }

    fn shows(&mut self, text: &str) -> bool {
        let screen = self.screen;
        paints_text(&self.frame(vec![]), text, screen)
    }

    /// The track and the clip in the editor.
    fn open_clip(&mut self) -> Option<String> {
        let frame = self.frame(vec![]);
        let update = frame.platform_output.accesskit_update.unwrap();
        let picker = |node: &egui::accesskit::Node| node.label() == Some("Open clips");
        let (_, node) = update.nodes.iter().find(|(_, node)| picker(node))?;
        node.value().map(str::to_owned)
    }

    /// The tab on screen: none when the panel is closed.
    fn tab(&self) -> Option<&'static str> {
        if self.app.devices_detail_visible {
            Some("Devices")
        } else if !self.app.editor_visible {
            None
        } else if self.workspace().editor.pattern_is_active() {
            Some("Pattern")
        } else {
            Some("Clip")
        }
    }

    fn toggle_detail(&mut self) {
        let ctx = self.ctx.clone();
        self.app
            .dispatch(Action::WindowCommand(Shortcut::ToggleDetail), &ctx);
        self.frame(vec![]);
    }

    fn selected_clip(&self) -> Option<usize> {
        self.workspace().arrangement.selection?.clip
    }
}

#[test]
fn f1992_a_selected_clip_opens_a_closed_panel_on_its_devices() {
    let mut ui = song();
    ui.click_on("Phrase");
    assert_eq!(ui.tab(), None, "the setting is off");
    ui.app.settings.current.open_detail_on_select = true;
    ui.click_on("Alternate");
    assert_eq!(ui.tab(), Some("Devices"));
    ui.click_on("Phrase");
    assert_eq!(ui.tab(), Some("Devices"), "Devices stay on Devices");

    let mut ui = song();
    ui.double_click("Phrase");
    assert_eq!(ui.tab(), Some("Clip"));
    assert_eq!(ui.open_clip().as_deref(), Some("Lead / Phrase"));
    ui.click_on("Alternate");
    assert_eq!(ui.tab(), Some("Clip"));
    assert_eq!(ui.open_clip().as_deref(), Some("Other / Alternate"));
}

#[test]
fn f1992_master_opens_its_devices_like_a_track() {
    let mut ui = song();
    let stamp = ui.workspace().session.stamp();
    ui.click_on("Master");
    assert!(ui.workspace().arrangement.master_selected);
    assert_eq!(ui.tab(), None);
    ui.click_on("Master");
    assert_eq!(ui.tab(), Some("Devices"), "a double-click opens the panel");
    assert!(ui.workspace().arrangement.master_selected);

    let mut ui = song();
    ui.app.settings.current.open_detail_on_select = true;
    ui.click_on("Master");
    assert_eq!(ui.tab(), Some("Devices"));

    // The Master strip of the Mixer and the Master heading of Session send this action.
    let mut ui = song();
    ui.app.settings.current.open_detail_on_select = true;
    let ctx = ui.ctx.clone();
    ui.app
        .dispatch(Action::SelectMixerMaster(stamp.generation), &ctx);
    assert_eq!(ui.tab(), None, "an action for another song is ignored");
    let generation = ui.workspace().session.stamp().generation;
    ui.app.dispatch(Action::SelectMixerMaster(generation), &ctx);
    assert_eq!(ui.tab(), Some("Devices"));
}

#[test]
fn f1992_modular_headings_open_the_devices() {
    for select in [false, true] {
        let mut ui = song();
        ui.app.settings.current.open_detail_on_select = select;
        ui.click_on("Modular");
        ui.click_on("Track diagram");
        ui.frame(vec![]);
        let stamp = ui.workspace().session.stamp();
        ui.heading("Lead");
        assert_eq!(ui.tab(), select.then_some("Devices"));
        ui.heading("Lead");
        assert_eq!(ui.tab(), Some("Devices"));
        assert!(ui.app.view == crate::View::Modular);
        assert_eq!(ui.workspace().session.stamp(), stamp);
    }
}

#[test]
fn f1992_the_panel_reopens_on_the_tab_it_was_closed_on() {
    let mut ui = song();
    ui.double_click("Phrase");
    ui.click_on("Pattern");
    for tab in ["Pattern", "Clip"] {
        ui.click_on(tab);
        assert_eq!(ui.tab(), Some(tab));
        ui.toggle_detail();
        assert_eq!(ui.tab(), None);
        ui.toggle_detail();
        assert_eq!(ui.tab(), Some(tab));
        assert_eq!(ui.open_clip().as_deref(), Some("Lead / Phrase"));
    }
    ui.click_on("Devices");
    ui.toggle_detail();
    ui.toggle_detail();
    assert_eq!(ui.tab(), Some("Devices"), "the clip is still selected");

    // A closed panel follows the selection, so it comes back on the Devices of that track.
    ui.click_on("Clip");
    ui.toggle_detail();
    ui.click_on("Alternate");
    assert_eq!(ui.tab(), None);
    ui.toggle_detail();
    assert_eq!(ui.tab(), Some("Devices"));

    // Without a selected clip the Clip tab has nothing to show.
    let mut ui = song();
    ui.double_click("Phrase");
    ui.heading("Lead");
    ui.toggle_detail();
    ui.toggle_detail();
    assert_eq!(ui.tab(), Some("Devices"));
}

#[test]
fn f1992_the_heading_of_the_same_track_keeps_its_editor() {
    let mut ui = song();
    ui.double_click("Phrase");
    ui.heading("Lead");
    assert_eq!(ui.selected_clip(), None);
    assert_eq!(ui.open_clip().as_deref(), Some("Lead / Phrase"));
    assert_eq!(ui.tab(), Some("Clip"));
    ui.click_on("Phrase");
    ui.click_on("Pattern");
    ui.heading("Lead");
    assert_eq!(ui.selected_clip(), None);
    assert_eq!(ui.tab(), Some("Pattern"));
    assert!(!ui.shows(HINT));

    // Another track clears the editor, and its first track does not bring it back.
    ui.heading("Other");
    assert!(ui.shows(HINT));
    assert_eq!(ui.tab(), Some("Clip"), "the empty tab is Clip");
    ui.heading("Lead");
    assert!(ui.shows(HINT));

    let mut ui = song();
    ui.double_click("Phrase");
    ui.click_on("Master");
    assert!(ui.shows(HINT));
}

#[test]
fn f1992_the_heading_of_an_audio_track_keeps_its_clip() {
    let mut ui = project(json!([
        {"type":0, "name":"Drums", "audioClips":[
            {"name":"Take", "startBeat":1, "lengthFrames":96000}
        ]},
        {"type":0, "name":"Bus"}
    ]));
    ui.double_click("Take");
    assert_eq!(ui.tab(), Some("Clip"));
    assert!(!ui.shows(HINT));
    ui.heading("Drums");
    assert_eq!(ui.selected_clip(), None);
    assert!(!ui.shows(HINT));
    ui.heading("Bus");
    assert!(ui.shows(HINT));
}

#[test]
fn f1992_track_mode_opens_the_first_midi_clip_of_another_track() {
    for pattern in [false, true] {
        let mut ui = song();
        ui.app.settings.current.clip_panel.track_mode = true;
        ui.double_click("Phrase");
        if pattern {
            ui.click_on("Pattern");
        }
        ui.heading("Lead");
        assert_eq!(ui.tab(), Some(if pattern { "Pattern" } else { "Clip" }));
        assert!(!ui.shows(HINT));
        ui.heading("Other");
        assert_eq!(ui.selected_clip(), None);
        assert_eq!(
            ui.open_clip().as_deref(),
            Some("Other / Later"),
            "the first clip by index"
        );
        assert_eq!(ui.tab(), Some("Clip"));
        ui.heading("Bus");
        assert!(ui.shows(HINT));
        ui.heading("Lead");
        assert_eq!(ui.open_clip().as_deref(), Some("Lead / Phrase"));
        ui.click_on("Master");
        assert!(ui.shows(HINT));
    }
}
