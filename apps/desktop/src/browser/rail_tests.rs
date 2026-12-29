// SPDX-License-Identifier: AGPL-3.0-only

use eframe::egui::{self, Context, Event, Key, Modifiers, accesskit, vec2};
use ndms_project::ProjectDocument;
use serde_json::json;

use crate::{Action, Desktop, View, Workspace, theme};

struct Rail {
    app: Desktop,
    ctx: Context,
    nodes: Vec<(accesskit::NodeId, accesskit::Node)>,
    shapes: Vec<egui::epaint::ClippedShape>,
}

fn key(key: Key) -> Event {
    Event::Key {
        key,
        physical_key: Some(key),
        pressed: true,
        repeat: false,
        modifiers: Modifiers::NONE,
    }
}

fn project() -> ProjectDocument {
    ProjectDocument::new()
        .with_manifest(json!({
            "formatVersion": 39,
            "tracks": [{"type": 1, "name": "Synthetic keys"}]
        }))
        .unwrap()
}

impl Rail {
    fn new(document: ProjectDocument) -> Self {
        let ctx = Context::default();
        ctx.enable_accesskit();
        theme::install_offscreen(&ctx, false);
        ctx.style_mut(|style| style.animation_time = 0.0);
        let mut app = Desktop::empty(None, Vec::new());
        app.workspace = Some(Workspace::new(document, &ctx, false));
        app.show_welcome = false;
        app.browser_visible = true;
        Self {
            app,
            ctx,
            nodes: Vec::new(),
            shapes: Vec::new(),
        }
    }

    fn draw(&mut self, events: Vec<Event>) -> Vec<Action> {
        let mut actions = Vec::new();
        let output = self.ctx.run(
            egui::RawInput {
                events,
                screen_rect: Some(egui::Rect::from_min_size(
                    egui::Pos2::ZERO,
                    vec2(1040.0, 720.0),
                )),
                ..Default::default()
            },
            |ctx| {
                self.app.shortcuts(ctx, &mut actions);
                self.app.draw(ctx, &mut actions);
            },
        );
        self.nodes = output.platform_output.accesskit_update.unwrap().nodes;
        self.shapes = output.shapes;
        actions
    }

    fn node(&self, label: &str) -> Option<&(accesskit::NodeId, accesskit::Node)> {
        self.nodes.iter().find(|(_, node)| {
            node.label().or(node.value()) == Some(label)
                || self.nodes.iter().any(|(id, name)| {
                    node.labelled_by().contains(id) && name.value() == Some(label)
                })
        })
    }

    fn activate(&mut self, label: &str, action: accesskit::Action) -> Vec<Action> {
        let target = self
            .nodes
            .iter()
            .find_map(|(id, node)| {
                (node.supports_action(action)
                    && (node.label() == Some(label)
                        || self.nodes.iter().any(|(other, name)| {
                            node.labelled_by().contains(other) && name.value() == Some(label)
                        })))
                .then_some(*id)
            })
            .unwrap_or_else(|| panic!("missing {label:?} {action:?}"));
        self.activate_id(target, action)
    }

    fn activate_id(&mut self, target: accesskit::NodeId, action: accesskit::Action) -> Vec<Action> {
        self.draw(vec![Event::AccessKitActionRequest(
            accesskit::ActionRequest {
                target,
                action,
                data: None,
            },
        )])
    }

    fn click(&mut self, label: &str) -> Vec<Action> {
        self.activate(label, accesskit::Action::Click)
    }

    fn tab(&mut self, label: &str) {
        let id = self
            .nodes
            .iter()
            .find_map(|(id, node)| {
                (node.label() == Some(label) && node.toggled().is_some()).then_some(*id)
            })
            .unwrap_or_else(|| panic!("Missing tab {label}"));
        self.activate_id(id, accesskit::Action::Click);
    }

    fn clear_search(&mut self, label: &str) {
        self.activate(label, accesskit::Action::Focus);
        let mut all = key(Key::A);
        if let Event::Key { modifiers, .. } = &mut all {
            *modifiers = Modifiers::COMMAND;
        }
        self.draw(vec![all, key(Key::Backspace)]);
    }

    fn modulators(&self) -> &serde_json::Value {
        &self
            .app
            .workspace
            .as_ref()
            .unwrap()
            .session
            .document()
            .manifest()["tracks"][0]["modulators"]
    }
}

#[test]
fn f1734_rail_icons_show_keyboard_tooltips_and_activate_tabs() {
    let mut rail = Rail::new(project());
    rail.draw(vec![]);
    let (_, node) = rail.node("Presets").expect("accessible icon label");
    let bounds = node.bounds().unwrap();
    let rect = egui::Rect::from_min_max(
        egui::pos2(bounds.x0 as f32, bounds.y0 as f32),
        egui::pos2(bounds.x1 as f32, bounds.y1 as f32),
    );
    assert!(rail.shapes.iter().any(|paint| {
        matches!(&paint.shape, egui::Shape::Path(path)
            if path.points.iter().all(|&point| rect.contains(point)))
    }));
    let tooltip = |rail: &Rail| {
        rail.shapes.iter().any(|paint| {
            matches!(&paint.shape, egui::Shape::Text(text) if text.galley.text() == "Presets")
        })
    };
    assert!(!tooltip(&rail));
    rail.activate("Presets", accesskit::Action::Focus);
    rail.draw(vec![]);
    assert!(tooltip(&rail));
    assert!(rail.draw(vec![key(Key::Enter)]).is_empty());
    assert!(rail.node("Search presets").is_some());
    rail.draw(vec![]);
    assert_eq!(
        rail.node("Presets").unwrap().1.toggled(),
        Some(accesskit::Toggled::True)
    );
    rail.draw(vec![key(Key::Tab)]);
    rail.draw(vec![key(Key::Space)]);
    rail.draw(vec![]);
    assert!(rail.nodes.iter().any(|(_, node)| {
        node.label() == Some("Projects") && node.toggled() == Some(accesskit::Toggled::True)
    }));
}

#[test]
fn f1767_search_follows_list_tabs_and_clearing_on_another_tab_restores_rows() {
    let mut rail = Rail::new(project());
    rail.app.browser.preferences.presets = serde_json::from_value(json!([
        {"name":"Aurora dusk","family":"Instrument","kind":5,"params":[]},
        {"name":"Morning","family":"Audio","kind":4,"params":[]},
    ]))
    .unwrap();
    rail.draw(vec![]);
    rail.tab("Instruments");
    rail.activate("Search devices", accesskit::Action::Focus);
    rail.draw(vec![Event::Text("Aurora".into())]);
    rail.click("Presets");
    assert!(rail.node("Aurora dusk").is_some());
    assert!(rail.node("Morning").is_none());
    assert!(rail.node("3 presets").is_some());
    for (tab, field) in [
        ("Audio Effects", "Search devices"),
        ("MIDI Effects", "Search devices"),
        ("Files", "Search files and tags"),
        ("Projects", "Search projects"),
    ] {
        rail.tab(tab);
        assert_eq!(rail.node(field).unwrap().1.value(), Some("Aurora"), "{tab}");
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
        while rail.node("Reading projects…").is_some() {
            assert!(std::time::Instant::now() < deadline);
            rail.draw(vec![]);
        }
        assert!(rail.node("No matches").is_some(), "{tab}");
    }
    rail.click("History");
    rail.app.view = View::Modular;
    rail.draw(vec![]);
    assert!(rail.node("0 nodes").is_some());
    rail.clear_search("Search nodes");
    assert!(rail.node("7 nodes").is_some());
    rail.app.view = View::Session;
    rail.draw(vec![]);
    rail.click("Presets");
    assert!(rail.node("Morning").is_some());
    assert!(rail.node("6 presets").is_some());
    rail.tab("Instruments");
    assert!(rail.node("Consort").is_some());
    assert!(rail.node("Aurora").is_some());
    assert!(!rail.app.workspace.as_ref().unwrap().session.can_undo());
}

#[test]
fn f1767_presets_count_only_visible_branches_and_restore_expansion_after_search() {
    let mut rail = Rail::new(project());
    rail.app.browser.preferences.presets = serde_json::from_value(json!([
        {"name":"Shared instrument","family":"Instrument","kind":0,"params":[]},
        {"name":"Shared","family":"Audio","kind":4,"params":[]},
        {"name":"Another","family":"Audio","kind":4,"params":[]},
    ]))
    .unwrap();
    let check = |rail: &Rail, n: usize| {
        assert!(
            rail.nodes.iter().any(|(_, node)| {
                node.value() == Some(n.to_string().as_str())
                    && node.description() == Some("Matching presets")
            }),
            "Expected {n} visible preset rows"
        );
        assert!(rail.node(&format!("{n} presets")).is_some());
    };
    rail.draw(vec![]);
    rail.click("Presets");
    check(&rail, 7);
    rail.click("Utility");
    check(&rail, 5);
    let category = rail
        .nodes
        .iter()
        .find(|(_, node)| node.label() == Some("Audio Effects") && node.toggled().is_none())
        .unwrap()
        .0;
    rail.activate_id(category, accesskit::Action::Click);
    check(&rail, 4);
    rail.activate("Search presets", accesskit::Action::Focus);
    rail.draw(vec![Event::Text("Shared".into())]);
    check(&rail, 6);
    assert!(rail.node("Another").is_none());
    rail.click("History");
    rail.click("Presets");
    check(&rail, 6);
    rail.clear_search("Search presets");
    check(&rail, 4);
    assert!(rail.node("Utility").is_none());
    rail.activate_id(category, accesskit::Action::Click);
    check(&rail, 5);
    assert!(rail.node("Shared").is_none());
    rail.click("Utility");
    check(&rail, 7);
}

#[test]
fn f1734_saved_tree_filters_branches_and_removes_the_selected_device_preset() {
    let mut rail = Rail::new(project());
    let state = tempfile::tempdir().unwrap();
    rail.app
        .browser
        .configure(Some(state.path().canonicalize().unwrap()));
    rail.app.browser.preferences.presets = serde_json::from_value(json!([
        {"name":"Shared instrument","family":"Instrument","kind":0,"params":[]},
        {"name":"Shared","family":"Audio","kind":4,"params":[]},
        {"name":"Second","family":"Audio","kind":4,"params":[]},
    ]))
    .unwrap();
    rail.draw(vec![]);
    rail.click("Presets");
    let utility = rail.node("Utility").expect("Utility device branch").0;
    let category = rail
        .nodes
        .iter()
        .find(|(_, node)| node.label() == Some("Audio Effects") && node.toggled().is_none())
        .expect("Audio Effects category branch")
        .0;
    let bounds = |rail: &Rail, label: &str| rail.node(label).unwrap().1.bounds().unwrap();
    let first = bounds(&rail, "Shared");
    let second = bounds(&rail, "Second");
    assert!(
        first.y0 < second.y0,
        "preserve save order within the device"
    );
    let device = bounds(&rail, "Utility");
    let category_bounds = rail
        .nodes
        .iter()
        .find(|(id, _)| *id == category)
        .unwrap()
        .1
        .bounds()
        .unwrap();
    assert!(device.x0 - category_bounds.x0 > 8.0);
    assert!(first.x0 - device.x0 > 8.0);
    rail.activate_id(utility, accesskit::Action::Click);
    assert!(rail.node("Shared").is_none());
    assert!(rail.node("Shared instrument").is_some());

    let search = rail.node("Search presets").unwrap().0;
    rail.activate_id(search, accesskit::Action::Focus);
    rail.draw(vec![Event::Text("ＵＴＩＬＩＴＹ".into())]);
    assert!(rail.node("Shared").is_some());
    assert!(rail.node("Second").is_some());
    assert!(rail.node("Shared instrument").is_none());
    rail.click("Shared");
    rail.click("Remove preset");
    rail.draw(vec![]);
    assert!(rail.node("Shared").is_some());
    rail.click("Move to Preset Trash");
    let workspace = rail.app.workspace.as_mut().unwrap();
    assert!(
        !rail
            .app
            .browser
            .pump(&rail.ctx, &mut workspace.session, None, 0.)
            .unwrap()
    );
    rail.draw(vec![]);
    assert!(rail.node("Shared").is_none());
    assert!(rail.node("Second").is_some());

    rail.clear_search("Search presets");
    assert!(rail.node("Second").is_none());
    assert!(rail.node("Shared instrument").is_some());
    rail.activate_id(utility, accesskit::Action::Click);
    assert!(rail.node("Second").is_some());
}

#[test]
fn f1734_manual_links_reveal_the_corresponding_browser_tab() {
    let mut browser = super::BrowserState::default();
    for (anchor, tab) in [
        ("ui:browser.tab.history", super::Tab::History),
        ("ui:browser.tab.midi-map", super::Tab::Map),
        ("ui:browser.tab.modular", super::Tab::Modular),
    ] {
        assert!(browser.reveal_manual_tab(anchor));
        assert_eq!(browser.tab, tab);
    }
    browser.set_modular_context(false);
    assert_eq!(browser.tab, super::Tab::Map);
}

#[test]
fn f1734_modular_aliases_match_one_node_and_enter_replays_the_same_kind() {
    let mut rail = Rail::new(project());
    rail.app.view = View::Modular;
    rail.draw(vec![]);
    rail.activate("Search nodes", accesskit::Action::Focus);
    rail.draw(vec![Event::Text(
        "SIDECHAIN pump volume duck modulator".into(),
    )]);
    let label = "Envelope Follower · Modulator";
    assert!(rail.node(label).is_some());
    assert!(rail.node("LFO · Modulator").is_none());
    rail.activate(label, accesskit::Action::Focus);
    for action in rail.draw(vec![key(Key::Enter)]) {
        rail.app.dispatch(action, &rail.ctx);
    }
    let follower = json!([{"id":0, "kind":1}]);
    assert_eq!(rail.modulators(), &follower);
    rail.app.dispatch(Action::Undo, &rail.ctx);
    assert!(rail.modulators().is_null());
    rail.app.dispatch(Action::Redo, &rail.ctx);
    assert_eq!(rail.modulators(), &follower);
}

#[test]
fn f1765_modular_can_hide_type_tags_and_still_search_by_category() {
    let mut rail = Rail::new(project());
    rail.app.view = View::Modular;
    rail.draw(vec![]);
    rail.click("Browser view options");
    rail.draw(vec![]);
    rail.click("Show type tags");
    rail.draw(vec![]);
    assert!(rail.node("LFO · Modulator").is_none());
    assert!(rail.node("LFO").is_some());
    rail.activate("Search nodes", accesskit::Action::Focus);
    rail.draw(vec![Event::Text("converter".into())]);
    assert!(rail.node("MIDI → CV").is_some());
    assert!(rail.node("1 node").is_some());
}

#[test]
fn f1765_view_options_sit_beside_every_search_box_only() {
    for dock in [190.0, 270.0, 480.0] {
        let mut rail = Rail::new(project());
        rail.app.settings.current.dock_sizes =
            serde_json::from_value(json!({"browser": dock})).unwrap();
        rail.app.view = View::Modular;
        rail.draw(vec![]);
        for (tab, search) in [
            ("Modular", "Search nodes"),
            ("Instruments", "Search devices"),
            ("Audio Effects", "Search devices"),
            ("MIDI Effects", "Search devices"),
            ("Files", "Search files and tags"),
            ("Presets", "Search presets"),
            ("Projects", "Search projects"),
        ] {
            rail.tab(tab);
            rail.draw(vec![]);
            let bounds = |label| rail.node(label).unwrap().1.bounds().unwrap();
            let (field, menu) = (bounds(search), bounds("Browser view options"));
            assert!(field.x1 <= menu.x0, "{tab}: {field:?} {menu:?}");
            assert!(menu.y0 < field.y1 && field.y0 < menu.y1, "{tab}: {menu:?}");
            assert!(menu.x1 <= dock, "{tab} {dock}: {menu:?}");
            rail.click("Browser view options");
            rail.draw(vec![]);
            assert!(rail.node("Show type tags").is_some(), "{tab}");
            let imports = rail.node("Warp loops to project tempo").is_some();
            assert_eq!(imports, tab == "Files", "{tab}");
            rail.draw(vec![key(Key::Escape)]);
        }
        for tab in ["Map", "History", "Track inspector"] {
            rail.tab(tab);
            rail.draw(vec![]);
            assert!(rail.node("Browser view options").is_none(), "{tab}");
        }
    }
}

#[test]
fn f1767_modular_counts_follow_search_clear_and_reopen() {
    let mut rail = Rail::new(project());
    rail.app.view = View::Modular;
    rail.draw(vec![]);
    let check = |rail: &Rail, n: &str, status: &str| {
        let search = rail.node("Search nodes").unwrap().1.bounds().unwrap();
        let badge = rail
            .nodes
            .iter()
            .find_map(|(_, node)| {
                (node.value() == Some(n) && node.description() == Some("Matching nodes"))
                    .then(|| node.bounds().unwrap())
            })
            .unwrap_or_else(|| panic!("Missing node count {n}"));
        assert!(badge.x0 > search.x0 && badge.y0 < search.y1 && badge.y1 > search.y0);
        assert!(rail.node(status).unwrap().1.bounds().unwrap().y0 > badge.y0);
    };
    check(&rail, "7", "7 nodes");
    rail.activate("Search nodes", accesskit::Action::Focus);
    rail.draw(vec![Event::Text("modulator".into())]);
    check(&rail, "3", "3 nodes");
    rail.draw(vec![Event::Text(" wobble".into())]);
    check(&rail, "1", "1 node");
    rail.draw(vec![Event::Text(" no-hit".into())]);
    check(&rail, "0", "0 nodes");
    assert!(rail.node("No matches").is_some());
    rail.app.browser_visible = false;
    rail.draw(vec![]);
    rail.app.browser_visible = true;
    rail.draw(vec![]);
    check(&rail, "0", "0 nodes");
    rail.clear_search("Search nodes");
    check(&rail, "7", "7 nodes");
}

#[test]
fn f1734_modular_remembers_its_tab_and_keyboard_adds_an_undoable_node() {
    let mut rail = Rail::new(project());
    rail.draw(vec![]);
    let modular_buttons = |rail: &Rail| {
        rail.nodes
            .iter()
            .filter(|(_, node)| {
                node.label() == Some("Modular") && node.supports_action(accesskit::Action::Click)
            })
            .count()
    };
    assert_eq!(modular_buttons(&rail), 1);
    rail.click("Presets");
    rail.app.view = View::Modular;
    rail.draw(vec![]);
    assert_eq!(modular_buttons(&rail), 2);
    assert!(rail.node("Modular nodes").is_some());
    assert!(rail.node("Envelope Follower · Modulator").is_some());
    rail.activate("Search nodes", accesskit::Action::Focus);
    rail.draw(vec![Event::Text("wobble MODULATOR".into())]);
    assert!(rail.node("LFO · Modulator").is_some());
    assert!(rail.node("Envelope Follower · Modulator").is_none());
    rail.activate("LFO · Modulator", accesskit::Action::Focus);
    let actions = rail.draw(vec![key(Key::Enter)]);
    assert!(matches!(
        actions.as_slice(),
        [Action::AddBrowserModulator(_)]
    ));
    for action in actions {
        rail.app.dispatch(action, &rail.ctx);
    }
    assert_eq!(rail.modulators(), &json!([{"id":0, "kind":0}]));
    rail.app.dispatch(Action::Undo, &rail.ctx);
    assert!(rail.modulators().is_null());
    rail.click("History");
    assert!(rail.node("No saved versions.").is_some());
    rail.app.view = View::Session;
    rail.draw(vec![]);
    assert_eq!(
        rail.node("Presets").unwrap().1.toggled(),
        Some(accesskit::Toggled::True)
    );
    rail.app.view = View::Modular;
    rail.draw(vec![]);
    assert_eq!(
        rail.node("History").unwrap().1.toggled(),
        Some(accesskit::Toggled::True)
    );
    assert!(rail.node("No saved versions.").is_some());
}

#[cfg(any(target_os = "macos", target_os = "linux", target_os = "windows"))]
#[test]
fn f1734_map_edits_the_shared_midi_learn_settings_without_an_input_device() {
    let mut rail = Rail::new(project());
    rail.draw(vec![]);
    rail.click("Map");
    let map = "Auto-map gain and pan";
    let before = rail.node(map).unwrap().1.toggled().unwrap();
    rail.activate(map, accesskit::Action::Focus);
    assert!(rail.draw(vec![key(Key::Space)]).is_empty());
    assert_ne!(rail.node(map).unwrap().1.toggled(), Some(before));
    rail.click("Files");
    rail.click("Map");
    assert_ne!(rail.node(map).unwrap().1.toggled(), Some(before));
    assert!(rail.node("Learn").unwrap().1.is_disabled());
}

#[cfg(any(target_os = "macos", target_os = "linux"))]
#[test]
fn f1734_history_edits_the_versions_of_the_open_project() {
    let temp = tempfile::tempdir().unwrap();
    let document =
        ndms_history::save_version(&project(), &temp.path().join("first.nota"), Some("First"))
            .unwrap();
    let path = document.root().to_owned();
    let mut rail = Rail::new(document);
    rail.draw(vec![]);
    rail.click("History");
    rail.click("First  ·  Current version");
    let choice = rail.click("Star version");
    assert!(matches!(choice.as_slice(), [Action::BrowserHistory(_)]));
    for action in choice {
        rail.app.dispatch(action, &rail.ctx);
    }
    assert!(ndms_history::read_history(&path).unwrap().versions[0].starred);
    rail.draw(vec![]);
    assert!(rail.node("First ★  ·  Current version").is_some());

    rail.app.workspace = Some(Workspace::new(project(), &rail.ctx, false));
    rail.draw(vec![]);
    assert!(rail.node("No saved versions.").is_some());
    assert!(rail.node("First ★  ·  Current version").is_none());
}
