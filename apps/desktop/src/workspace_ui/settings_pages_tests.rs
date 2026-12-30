// SPDX-License-Identifier: AGPL-3.0-only

use eframe::egui::{Event, FullOutput, RawInput, accesskit};

use super::*;
use crate::settings::{ConnectionPage, Page};

struct Pages {
    app: Desktop,
    ctx: Context,
    root: tempfile::TempDir,
}

impl Pages {
    fn new(prepare: impl FnOnce(&std::path::Path)) -> Self {
        let root = tempfile::tempdir().unwrap();
        prepare(root.path());
        let ctx = Context::default();
        ctx.enable_accesskit();
        install_offscreen(&ctx, false);
        let state = Some(root.path().to_path_buf());
        let mut app = Desktop::initialize(&ctx, vec![], None, state, Default::default());
        app.settings.current.language = Language::English;
        Self { app, ctx, root }
    }

    fn frame(&mut self, events: Vec<Event>) -> FullOutput {
        let app = &mut self.app;
        self.ctx.run(
            RawInput {
                screen_rect: Some(Rect::from_min_size(egui::Pos2::ZERO, vec2(1200.0, 1000.0))),
                events,
                ..Default::default()
            },
            |ctx| app.settings_window(ctx, true, &mut Vec::new()),
        )
    }

    fn open(&mut self, page: Page) {
        self.app.settings.open_page(page);
        self.frame(vec![]);
    }

    fn shows(&mut self, text: &str) -> bool {
        let output = self.frame(vec![]);
        let tree = output.platform_output.accesskit_update.unwrap();
        tree.nodes
            .iter()
            .any(|(_, node)| node.label() == Some(text) || node.value() == Some(text))
    }

    fn click(&mut self, label: &str) {
        let output = self.frame(vec![]);
        let tree = output.platform_output.accesskit_update.unwrap();
        let (target, _) = tree
            .nodes
            .iter()
            .find(|(_, node)| {
                node.label() == Some(label) && node.supports_action(accesskit::Action::Click)
            })
            .unwrap_or_else(|| panic!("no {label}"));
        self.frame(vec![Event::AccessKitActionRequest(
            accesskit::ActionRequest {
                action: accesskit::Action::Click,
                target: *target,
                data: None,
            },
        )]);
    }
}

/// PreferencesWindow.cs 86 and PreferencesWindow.Assistant.cs 32-320.
#[test]
fn f1984_the_assistant_page_sets_the_model_and_still_asks_before_another_computer() {
    let mut pages = Pages::new(|root| {
        std::fs::create_dir(root.join("assistant")).unwrap();
        // TEST-NET-1 is never routed, and nothing is sent before the server is allowed.
        let saved = serde_json::json!({
            "version": 1,
            "openAi": {"address": "192.0.2.1:1234", "model": "small"},
        });
        std::fs::write(root.join("assistant/connection.json"), saved.to_string()).unwrap();
    });
    pages.open(Page::Connection(ConnectionPage::Assistant));
    assert!(pages.shows("Server address"));
    assert!(pages.shows("On another computer"));
    let question = "Allow http://192.0.2.1:1234?";
    assert!(!pages.shows(question), "opening the page connects nothing");
    pages.click("Connect");
    assert!(pages.shows(question));
    pages.click("Do not allow");
    assert!(!pages.shows(question));
    assert!(!pages.shows("Disconnect"));
    let saved = std::fs::read(pages.root.path().join("assistant/connection.json")).unwrap();
    let saved: serde_json::Value = serde_json::from_slice(&saved).unwrap();
    assert!(
        saved["allowed"]
            .as_array()
            .is_none_or(|allowed| allowed.is_empty())
    );
}

/// PreferencesWindow.cs 880-890: the folders come first, then the version history.
#[test]
fn f2085_the_library_page_lists_the_folders_on_the_start_screen() {
    let mut pages = Pages::new(|_| {});
    assert!(pages.app.show_welcome);
    pages.open(Page::Library);
    let output = pages.frame(vec![]);
    let tree = output.platform_output.accesskit_update.unwrap();
    let mut places = tree
        .nodes
        .iter()
        .filter_map(|(_, node)| {
            let text = node.label().or(node.value())?;
            [
                "Sample folders",
                "Content folders",
                "Record a version on save",
            ]
            .contains(&text)
            .then(|| (node.bounds().unwrap().y0, text.to_owned()))
        })
        .collect::<Vec<_>>();
    places.sort_by(|a, b| a.0.total_cmp(&b.0));
    let mut order: Vec<_> = places.iter().map(|(_, text)| text.as_str()).collect();
    // A heading and the region under it carry the same name.
    order.dedup();
    assert_eq!(
        order,
        [
            "Sample folders",
            "Content folders",
            "Record a version on save"
        ]
    );
}

/// PreferencesWindow.cs 732 and PreferencesWindow.Controllers.cs 24-141.
#[test]
fn f1984_the_midi_page_offers_the_controller_and_connects_it_only_when_asked() {
    let mut pages = Pages::new(|_| {});
    let port = |id, name: &str| ndms_io::MidiPortInfo {
        id,
        name: name.into(),
    };
    pages.app.midi_monitor = crate::midi_monitor::Monitor::load(None, Some(pages.root.path()));
    pages
        .app
        .settings
        .set_midi_inventory(Ok(ndms_io::MidiInventory {
            backend: None,
            inputs: vec![port(7, "Synthetic surface")],
            outputs: vec![port(8, "Synthetic lights")],
            error: None,
        }));
    pages.open(Page::Midi);
    let output = pages.frame(vec![]);
    let tree = output.platform_output.accesskit_update.unwrap();
    let place = |text: &str| {
        tree.nodes
            .iter()
            .find(|(_, node)| node.label() == Some(text) || node.value() == Some(text))
            .unwrap_or_else(|| panic!("no {text}"))
            .1
            .bounds()
            .unwrap()
            .y0
    };
    let order = [
        "Performance MIDI inputs",
        "Controllers",
        "Connect MIDI input",
        "Enable feedback",
        "Reload profiles",
        "Open profiles folder",
        "Enable MPE input",
    ]
    .map(place);
    assert!(order.windows(2).all(|pair| pair[0] <= pair[1]), "{order:?}");
    for _ in 0..3 {
        pages.frame(vec![]);
    }
    assert!(!pages.shows("Disconnect input"));
    assert!(!pages.shows("Disable feedback"));
    assert!(
        !pages.shows("Send test CC"),
        "the test tools stay in the device window"
    );
}
