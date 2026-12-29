// SPDX-License-Identifier: AGPL-3.0-only

use super::*;
use egui::accesskit::{self, Node, NodeId, TreeUpdate};
use egui::{Event, Modifiers};
use ndms_project::ProjectDocument;
use serde_json::{Value, json};

const EXPAND: &str = "Clip editor fills the window";
const RESTORE: &str = "Restore split view";
const SPLIT_CONTROLS: [&str; 4] = [
    "Arrangement",
    "Reset browser width",
    "Reset mixer height",
    "Reset clip editor height",
];

fn manifest(clip: &str) -> Value {
    json!({
        "formatVersion": 39, "tracks": [{"type": 1, "name": "Keys",
            "midiClips": [{"name": clip, "startBeat": 0, "lengthBeats": 4,
                "notes": [{"pitch": 60, "startBeat": 0, "lengthBeats": 0.25}]}]}]
    })
}

struct Harness {
    ctx: Context,
    app: Desktop,
    size: egui::Vec2,
}

impl Harness {
    fn new() -> Self {
        let ctx = Context::default();
        ctx.enable_accesskit();
        ctx.set_embed_viewports(true);
        install_offscreen(&ctx, false);
        let mut app = Desktop::empty(None, vec![]);
        app.settings.current.show_menu_bar = true;
        app.replace(
            ProjectDocument::new()
                .with_manifest(manifest("First"))
                .unwrap(),
            &ctx,
        );
        app.workspace
            .as_mut()
            .unwrap()
            .arrangement
            .selection
            .as_mut()
            .unwrap()
            .clip = Some(0);
        app.dispatch(Action::OpenClipEditor, &ctx);
        app.settings.current.language = Language::English;
        app.settings.current.dock_placement.detail = dock::DetailPlacement::Bottom;
        app.settings.current.dock_sizes.browser = Some(335.0);
        app.settings.current.dock_sizes.clip = Some(250.0);
        app.settings.current.dock_sizes.mixer = Some(165.0);
        app.browser_visible = true;
        Self {
            ctx,
            app,
            size: vec2(1280.0, 800.0),
        }
    }

    fn frame(&mut self, events: Vec<Event>) -> TreeUpdate {
        self.ctx
            .run(
                egui::RawInput {
                    events,
                    screen_rect: Some(Rect::from_min_size(egui::Pos2::ZERO, self.size)),
                    ..Default::default()
                },
                |ctx| {
                    let mut deferred = Vec::new();
                    let mut drawn = Vec::new();
                    self.app.shortcuts(ctx, &mut deferred);
                    self.app.draw(ctx, &mut drawn);
                    for action in drawn.into_iter().chain(deferred) {
                        self.app.dispatch(action, ctx);
                    }
                },
            )
            .platform_output
            .accesskit_update
            .unwrap()
    }

    fn click(&mut self, tree: &TreeUpdate, label: &str) -> TreeUpdate {
        let target = node(tree, label)
            .unwrap_or_else(|| panic!("missing {label}"))
            .0;
        self.frame(vec![Event::AccessKitActionRequest(
            accesskit::ActionRequest {
                action: accesskit::Action::Click,
                target,
                data: None,
            },
        )]);
        self.frame(vec![])
    }

    fn shortcut(&mut self) -> TreeUpdate {
        self.frame(vec![maximize_key(true), maximize_key(false)]);
        self.frame(vec![])
    }

    fn view_menu(&mut self, tree: &TreeUpdate) -> TreeUpdate {
        self.click(tree, "View")
    }
}

fn maximize_key(pressed: bool) -> Event {
    Event::Key {
        key: Key::F,
        physical_key: Some(Key::F),
        pressed,
        repeat: false,
        modifiers: Modifiers::COMMAND | Modifiers::SHIFT,
    }
}

fn node<'a>(tree: &'a TreeUpdate, label: &str) -> Option<(NodeId, &'a Node)> {
    tree.nodes.iter().find_map(|(id, node)| {
        (node.label().or(node.value()) == Some(label)).then_some((*id, node))
    })
}

fn bounds(tree: &TreeUpdate, label: &str) -> Rect {
    let bounds = node(tree, label)
        .unwrap_or_else(|| panic!("missing {label}"))
        .1
        .bounds()
        .unwrap();
    Rect::from_min_max(
        pos2(bounds.x0 as f32, bounds.y0 as f32),
        pos2(bounds.x1 as f32, bounds.y1 as f32),
    )
}

#[test]
fn header_menu_and_shortcut_keep_the_pattern_selection_and_restore_the_split() {
    let mut harness = Harness::new();
    let split = harness.frame(vec![]);
    let pattern = harness.click(&split, "Pattern");
    let maximized = harness.click(&pattern, EXPAND);
    assert_eq!(
        node(&maximized, "Open clips").unwrap().1.value(),
        Some("Keys / First")
    );
    assert!(node(&maximized, "Play").is_some());
    assert!(node(&maximized, "Compact").is_some());
    assert!(node(&maximized, "Clip").is_some());
    assert_eq!(
        node(&maximized, "Pattern").unwrap().1.toggled(),
        Some(accesskit::Toggled::True)
    );
    assert_eq!(maximized.focus, node(&maximized, RESTORE).unwrap().0);
    assert!(bounds(&maximized, "Clip editor").top() < bounds(&split, "Clip editor").top());
    for label in SPLIT_CONTROLS {
        assert!(node(&split, label).is_some(), "{label}");
        assert!(node(&maximized, label).is_none(), "{label}");
    }

    let menu = harness.view_menu(&maximized);
    assert_eq!(
        node(&menu, EXPAND).unwrap().1.toggled(),
        Some(accesskit::Toggled::True)
    );
    let restored = harness.click(&menu, EXPAND);
    assert_eq!(
        node(&restored, "Open clips").unwrap().1.value(),
        Some("Keys / First")
    );
    assert!(node(&restored, "Compact").is_some());
    for label in &SPLIT_CONTROLS[1..] {
        assert_eq!(bounds(&split, label), bounds(&restored, label));
    }

    harness.frame(vec![maximize_key(true)]);
    assert!(node(&harness.frame(vec![]), RESTORE).is_some());
    harness.frame(vec![maximize_key(true), maximize_key(false)]);
    assert!(node(&harness.frame(vec![]), RESTORE).is_some());
    let restored = harness.shortcut();
    assert!(node(&restored, "Arrangement").is_some());
    assert!(node(&restored, EXPAND).is_some());
}

#[test]
fn tiny_window_keeps_restore_and_reopening_a_session_starts_split() {
    let mut harness = Harness::new();
    harness.size = vec2(450.0, 320.0);
    harness.frame(vec![]);
    let maximized = harness.shortcut();
    assert!(
        Rect::from_min_size(egui::Pos2::ZERO, harness.size)
            .contains_rect(bounds(&maximized, RESTORE))
    );
    let restored = harness.click(&maximized, RESTORE);
    assert!(node(&restored, "Arrangement").is_some());
    let session_view = harness.click(&restored, "Session");
    assert!(node(&session_view, RESTORE).is_none());
    let arrangement = harness.click(&session_view, "Arrangement");
    assert!(node(&arrangement, EXPAND).is_some());
    assert!(node(&harness.shortcut(), RESTORE).is_some());

    let root = tempfile::tempdir().unwrap();
    let source = root.path().join("Reopened.nota");
    std::fs::create_dir(&source).unwrap();
    std::fs::write(
        source.join("project.json"),
        manifest("Reopened").to_string(),
    )
    .unwrap();
    harness.app.dispatch(
        Action::Transition(Transition::Open(source.clone())),
        &harness.ctx,
    );
    assert_eq!(
        harness.app.path().unwrap().canonicalize().unwrap(),
        source.canonicalize().unwrap()
    );
    let reopened = harness.frame(vec![]);
    assert!(node(&reopened, "Arrangement").is_some());
    assert!(node(&reopened, RESTORE).is_none());
    assert!(node(&reopened, EXPAND).is_none());
}

#[test]
fn maximized_view_keeps_modal_and_floating_mixer_and_refuses_floating_clip() {
    let mut harness = Harness::new();
    harness.app.detached = true;
    harness.frame(vec![]);
    let maximized = harness.shortcut();
    assert!(node(&maximized, "Dock mixer").is_some());
    harness.app.modal = Some(Modal::Changes(Transition::New));
    let modal = harness.shortcut();
    assert!(node(&modal, "Save your changes?").is_some());
    assert_eq!(modal.focus, node(&modal, "Cancel").unwrap().0);
    let maximized = harness.click(&modal, "Cancel");
    assert!(node(&maximized, RESTORE).is_some());
    let floated = harness.click(&maximized, "Float");
    assert!(node(&floated, "Dock clip editor").is_some());
    assert!(node(&floated, "Arrangement").is_some());
    let rejected = harness.shortcut();
    assert!(node(&rejected, "Dock clip editor").is_some());
    assert!(node(&rejected, "Arrangement").is_some());
    assert!(node(&rejected, RESTORE).is_none());
}
