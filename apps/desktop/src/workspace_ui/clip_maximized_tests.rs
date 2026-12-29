// SPDX-License-Identifier: AGPL-3.0-only

use super::*;
use egui::accesskit::{self, Node, NodeId, TreeUpdate};
use egui::{Event, Modifiers};
use ndms_project::ProjectDocument;
use serde_json::{Value, json};

const EXPAND: &str = "Clip editor fills the window";
const RESTORE: &str = "Restore split view";
const CLIP_TAB: &str = "Clip";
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
        self.output(events)
            .platform_output
            .accesskit_update
            .unwrap()
    }

    fn output(&mut self, events: Vec<Event>) -> egui::FullOutput {
        self.ctx.run(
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
    }

    fn click(&mut self, tree: &TreeUpdate, label: &str) -> TreeUpdate {
        let (target, _) = *tree
            .nodes
            .iter()
            .find(|(_, node)| {
                node.label().or(node.value()) == Some(label)
                    && node.supports_action(accesskit::Action::Click)
            })
            .unwrap_or_else(|| panic!("missing {label}"));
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
    // Each tab has its own least height (MainWindow.Detail.cs 148).
    for label in &SPLIT_CONTROLS[1..] {
        assert_eq!(bounds(&pattern, label), bounds(&restored, label));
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

impl Harness {
    fn session_clip() -> Self {
        let mut h = Self::new();
        let mut data = manifest("Arrangement only");
        data["sceneCount"] = json!(2);
        data["tracks"][0]["sessionSlots"] = json!([{
            "scene":0, "name":"Session only", "lengthBeats":4, "notes":[]
        }]);
        h.app
            .replace(ProjectDocument::new().with_manifest(data).unwrap(), &h.ctx);
        h.app.view = View::Session;
        h.app.editor_visible = true;
        h.app.devices_detail_visible = false;
        let ws = h.app.workspace.as_mut().unwrap();
        let track = ws.session.track_id(0).unwrap();
        ws.arrangement.selection = Some(crate::arrangement::Selection {
            track,
            clip: Some(0),
        });
        h.app
            .studio
            .select_slot_for_test(ws.session.stamp(), track, 0);
        h
    }
}

#[test]
fn f2008_session_clip_and_pattern_restore_the_split_from_menu_header_and_keyboard() {
    let mut h = Harness::session_clip();
    let tree = h.frame(vec![]);
    assert!(node(&tree, "Keys / Session only").is_some());
    let mut menu = h.view_menu(&tree);
    menu.nodes.retain(|(_, n)| n.toggled().is_some());
    let full = h.click(&menu, EXPAND);
    assert!(node(&full, RESTORE).is_some());
    assert!(node(&full, "Reset browser width").is_none());
    let split = h.shortcut();
    assert!(node(&split, "Reset browser width").is_some());
    let pattern = h.click(&split, "Pattern");
    let full = h.shortcut();
    for tree in [&pattern, &full, &h.click(&full, RESTORE)] {
        assert_eq!(
            node(tree, "Pattern").unwrap().1.toggled(),
            Some(accesskit::Toggled::True)
        );
        assert!(node(tree, "Keys / Session only").is_some());
    }
    h.shortcut();
    let ws = h.app.workspace.as_ref().unwrap();
    h.app
        .studio
        .select_slot_for_test(ws.session.stamp(), ws.session.track_id(0).unwrap(), 1);
    let empty = h.frame(vec![]);
    assert!(node(&empty, RESTORE).is_none() && node(&empty, EXPAND).is_none());
    assert!(node(&empty, "Reset browser width").is_some());
}

#[test]
fn f2003_session_detaches_from_devices_without_editing_the_arrangement() {
    let mut h = Harness::session_clip();
    let first = h.frame(vec![]);
    // MainWindow.Detail.cs:859 gives the editor the transport's tempo in either place.
    let playhead = |h: &Harness| h.app.workspace.as_ref().unwrap().editor.playhead;
    h.app.playback.beat = 1.25;
    h.frame(vec![]);
    assert_eq!(playhead(&h), 1.25);
    let devices = h.click(&first, "Devices");
    let floating = h.click(&devices, "Open detail in its own window");
    h.app.playback.beat = 2.5;
    h.frame(vec![]);
    assert_eq!(playhead(&h), 2.5);
    assert!(node(&floating, "Dock clip editor").is_some());
    assert!(node(&floating, "Keys / Session only").is_some());
    assert!(node(&floating, "Open clips").is_none());
    let docked = h.click(&floating, "Dock clip editor");
    assert_eq!(
        node(&docked, "Devices").unwrap().1.toggled(),
        Some(accesskit::Toggled::True)
    );
    assert!(!h.app.workspace.as_ref().unwrap().session.can_undo());
}

#[test]
fn f2003_session_menu_and_alternate_key_round_trip_the_clip() {
    let mut h = Harness::session_clip();
    let mut prefs = serde_json::to_value(&h.app.settings.current).unwrap();
    prefs["alternate_shortcuts"]["view.popOutDetail"] =
        json!(egui::KeyboardShortcut::new(Modifiers::COMMAND, Key::F9));
    h.app.settings.current = serde_json::from_value(prefs).unwrap();
    let clip = h.frame(vec![]);
    let menu = h.view_menu(&clip);
    let label = menu
        .nodes
        .iter()
        .filter_map(|(_, n)| n.label().or(n.value()))
        .find(|label| label.starts_with("Open detail in its own window ") && label.contains("F9"))
        .unwrap();
    let floating = h.click(&menu, label);
    assert!(node(&floating, "Dock clip editor").is_some());
    assert!(node(&floating, "Keys / Session only").is_some());
    h.frame(vec![Event::Key {
        key: Key::F9,
        physical_key: None,
        pressed: true,
        repeat: false,
        modifiers: Modifiers::COMMAND,
    }]);
    let docked = h.frame(vec![]);
    assert!(node(&docked, "Dock clip editor").is_none());
    // The panel docks on Devices; the clip is on its tab (MainWindow.DetailWindow.cs 91-103).
    let docked = h.click(&docked, CLIP_TAB);
    assert!(node(&docked, "Keys / Session only").is_some());
    assert!(!h.app.workspace.as_ref().unwrap().session.can_undo());
}

#[test]
fn f2154_cycle_detail_follows_panel_focus_and_preserves_the_clip() {
    let mut h = Harness::new();
    let first = h.frame(vec![]);
    let pos = bounds(&first, "Devices").center();
    h.frame(vec![Event::PointerMoved(pos)]);
    for pressed in [true, false] {
        h.frame(vec![Event::PointerButton {
            pos,
            button: egui::PointerButton::Primary,
            pressed,
            modifiers: Modifiers::NONE,
        }]);
    }
    assert!(h.app.devices_detail_visible);
    for expected in [false, true] {
        assert!(
            h.app.detail_has_focus(&h.ctx),
            "detail focus before {expected}"
        );
        h.frame(
            [true, false]
                .map(|pressed| Event::Key {
                    key: Key::Tab,
                    physical_key: None,
                    pressed,
                    repeat: false,
                    modifiers: Modifiers::NONE,
                })
                .into(),
        );
        h.frame(vec![]);
        assert_eq!(h.app.devices_detail_visible, expected);
    }
    assert_eq!(
        h.app
            .workspace
            .as_ref()
            .unwrap()
            .arrangement
            .selection
            .as_ref()
            .unwrap()
            .clip,
        Some(0)
    );
}

#[test]
fn f2024_docked_outlines_stay_above_the_panel_contents() {
    let mut h = Harness::new();
    h.size = vec2(1500., 1000.);
    h.app.dispatch(Action::ToggleAssistant, &h.ctx);
    h.frame(vec![]);
    for topic in [
        "nota-manual:en/editing/piano-roll#notes",
        "nota-manual:en/views/mixer#compact-strips",
    ] {
        let action = h.app.assistant.start_manual_topic(topic);
        h.app.dispatch(Action::Assistant(action), &h.ctx);
        h.frame(vec![]);
        h.frame(vec![]);
        let shapes = h.output(vec![]).shapes;
        let (index, outline) = shapes
            .iter()
            .enumerate()
            .find_map(|(index, shape)| {
                crate::connections::assistant_manual::outlines(std::slice::from_ref(shape))
                    .first()
                    .map(|rect| (index, *rect))
            })
            .expect(topic);
        assert!(outline.width() > 600., "{topic}: {outline:?}");
        for edge in [
            outline.center_top(),
            outline.center_bottom(),
            outline.left_center(),
            outline.right_center(),
        ] {
            let cover = shapes[index + 1..].iter().find(|shape| {
                shape.clip_rect.contains(edge)
                    && matches!(&shape.shape, egui::Shape::Rect(rect)
                        if rect.fill.is_opaque() && rect.rect.contains(edge))
            });
            assert!(cover.is_none(), "{topic}: {edge:?} is under {cover:?}");
        }
    }
}

#[test]
fn f2024_step_card_stays_in_view_when_the_editor_shortens_the_assistant() {
    let mut h = Harness::new();
    h.size = vec2(1500., 760.);
    h.app.dispatch(Action::ToggleAssistant, &h.ctx);
    let tree = h.frame(vec![]);
    let search = tree
        .nodes
        .iter()
        .find(|(_, node)| node.placeholder() == Some("Search manual"))
        .unwrap()
        .0;
    h.frame(vec![Event::AccessKitActionRequest(
        accesskit::ActionRequest {
            action: accesskit::Action::Focus,
            target: search,
            data: None,
        },
    )]);
    h.frame(vec![Event::Text("write a few notes".into())]);
    let tree = h.frame(vec![]);
    let tree = h.click(&tree, "Search");
    h.click(&tree, "Show me");
    for step in ["Step 1 of 3", "Step 2 of 3", "Step 3 of 3"] {
        h.frame(vec![]);
        let tree = h.frame(vec![]);
        let pane = Rect::from_min_max(
            bounds(&tree, "Close Assistant").left_bottom(),
            bounds(&tree, "Open clips").right_top(),
        );
        for label in [step, "Done"] {
            let rect = bounds(&tree, label);
            assert!(
                rect.top() >= pane.top() && rect.bottom() <= pane.bottom(),
                "{label} at {rect:?} is outside {pane:?}"
            );
        }
        if step != "Step 3 of 3" {
            h.click(&tree, "Next");
        }
    }
}

#[test]
fn f2008_assistant_stays_beside_the_filled_editor_and_guides_restore_what_they_need() {
    let mut h = Harness::new();
    h.size = vec2(1500., 1000.);
    h.app.scripts_visible = true;
    h.frame(vec![]);
    let before = h.app.workspace.as_ref().unwrap().session.stamp();
    let full = h.shortcut();
    assert!(node(&full, RESTORE).is_some());
    h.app.dispatch(Action::ToggleAssistant, &h.ctx);
    h.frame(vec![]);
    let tree = h.frame(vec![]);
    let close = bounds(&tree, "Close Assistant");
    assert!(close.left() > bounds(&tree, "Open clips").right());
    let scripts = bounds(&tree, "Close Scripts");
    assert!(scripts.left() > bounds(&tree, "Open clips").right());
    assert!(scripts.bottom() <= close.top());
    for label in SPLIT_CONTROLS {
        assert!(node(&tree, label).is_none(), "{label}");
    }

    let guide = |h: &mut Harness, topic: &str| {
        let action = h.app.assistant.start_manual_topic(topic);
        h.app.dispatch(Action::Assistant(action), &h.ctx);
        h.frame(vec![]);
        h.frame(vec![])
    };
    let tree = guide(&mut h, "nota-manual:en/editing/piano-roll#clip-boundaries");
    assert!(h.app.clip_maximized);
    assert!(node(&tree, "Step 1 of 1").is_some() || node(&tree, "Done").is_some());
    let tree = guide(&mut h, "nota-manual:en/views/mixer#compact-strips");
    assert!(!h.app.clip_maximized);
    assert!(node(&tree, "Hide mixer").is_some());
    h.click(&tree, "Done");
    h.shortcut();
    assert!(h.app.clip_maximized);
    let tree = guide(&mut h, "nota-manual:en/ai/separate-stems");
    assert!(!h.app.clip_maximized);
    assert!(node(&tree, "Arrangement").is_some());
    let ws = h.app.workspace.as_ref().unwrap();
    assert_eq!(ws.session.stamp(), before);
    assert_eq!(ws.arrangement.selection.unwrap().clip, Some(0));
}

/// MainWindow.Detail.cs 1616-1617: the editor on screen decides, not the view or the selection.
#[test]
fn f2008_the_editor_fills_the_window_from_modular_and_without_a_selected_clip() {
    let mut h = Harness::new();
    h.app.view = View::Modular;
    h.frame(vec![]);
    let tree = h.frame(vec![]);
    assert_eq!(
        node(&tree, "Open clips").unwrap().1.value(),
        Some("Keys / First")
    );
    let full = h.click(&tree, EXPAND);
    assert!(node(&full, RESTORE).is_some());
    assert!(node(&full, "Reset browser width").is_none());
    let split = h.shortcut();
    assert!(node(&split, "Reset browser width").is_some());
    let full = h.shortcut();
    assert!(node(&full, RESTORE).is_some());
    h.app.view = View::Arrangement;
    let full = h.frame(vec![]);
    assert!(
        node(&full, RESTORE).is_some(),
        "another view keeps the fill"
    );

    for track_mode in [false, true] {
        let mut h = Harness::new();
        h.app.settings.current.clip_panel.track_mode = track_mode;
        h.frame(vec![]);
        h.frame(vec![]);
        let track = h
            .app
            .workspace
            .as_ref()
            .unwrap()
            .session
            .track_id(0)
            .unwrap();
        let ctx = h.ctx.clone();
        h.app.dispatch(Action::SelectTrack(track), &ctx);
        let tree = h.frame(vec![]);
        assert!(node(&tree, EXPAND).is_some(), "track mode: {track_mode}");
        assert!(node(&h.shortcut(), RESTORE).is_some());
        let generation = h.app.workspace.as_ref().unwrap().session.stamp().generation;
        h.app.dispatch(Action::SelectMixerMaster(generation), &ctx);
        h.frame(vec![]);
        let empty = h.frame(vec![]);
        assert!(node(&empty, RESTORE).is_none() && node(&empty, EXPAND).is_none());
    }
}
