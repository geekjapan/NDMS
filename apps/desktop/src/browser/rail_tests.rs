// SPDX-License-Identifier: AGPL-3.0-only

use eframe::egui::{self, Context, Event, Key, Modifiers, accesskit, vec2};
use ndms_project::ProjectDocument;
use serde_json::json;

use crate::{Action, Desktop, View, Workspace, theme};

struct Rail {
    app: Desktop,
    ctx: Context,
    nodes: Vec<(accesskit::NodeId, accesskit::Node)>,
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
        let mut app = Desktop::empty(None, Vec::new());
        app.workspace = Some(Workspace::new(document, &ctx, false));
        app.show_welcome = false;
        app.browser_visible = true;
        Self {
            app,
            ctx,
            nodes: Vec::new(),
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
