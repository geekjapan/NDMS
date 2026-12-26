// SPDX-License-Identifier: AGPL-3.0-only

use std::time::{Duration, Instant};

use eframe::egui::{
    self, Context, Event, Key, Modifiers, RawInput, Rect,
    accesskit::{Action as AccessAction, ActionRequest, NodeId, TreeUpdate},
};
use ndms_project::ProjectDocument;
use ndms_session::{Command, DeviceId, DeviceKind, ProjectSession, RackEdit, TrackId};
use serde_json::json;

use crate::{Action, Desktop, Inspector, Modal, Transition, settings::Language};

const POP_OUT: &str = "Audio Effect Rack: このデバイスを別ウィンドウで開く";
const DOCK: &str = "デバイスエディターをドックに戻す";
const ADD_CHAIN: &str = "Add chain";

struct DesktopTest {
    ctx: Context,
    app: Desktop,
    track: TrackId,
    other_track: TrackId,
    rack: DeviceId,
    other_rack: DeviceId,
}

impl DesktopTest {
    fn new() -> Self {
        let ctx = Context::default();
        ctx.set_embed_viewports(true);
        ctx.enable_accesskit();
        let mut app = Desktop::initialize(&ctx, vec![], None, None, Default::default());
        ctx.style_mut(|style| style.animation_time = 0.0);
        app.settings.current.language = Language::Japanese;
        app.replace(project(), &ctx);
        app.inspector = Inspector::Devices;
        app.show_mixer = false;
        let session = &app.workspace.as_ref().unwrap().session;
        let track = session.track_id(0).unwrap();
        let other_track = session.track_id(1).unwrap();
        let rack = session.device_id(track, DeviceKind::Audio, 0).unwrap();
        let other_rack = session
            .device_id(other_track, DeviceKind::Audio, 0)
            .unwrap();
        app.dispatch(Action::SelectTrack(track), &ctx);
        Self {
            ctx,
            app,
            track,
            other_track,
            rack,
            other_rack,
        }
    }

    fn frame(&mut self, events: Vec<Event>) -> (TreeUpdate, Vec<Action>) {
        let mut actions = Vec::new();
        let output = self.ctx.run(
            RawInput {
                screen_rect: Some(Rect::from_min_size(
                    egui::Pos2::ZERO,
                    egui::vec2(1280.0, 850.0),
                )),
                events,
                ..Default::default()
            },
            |ctx| self.app.draw(ctx, &mut actions),
        );
        assert!(
            output
                .viewport_output
                .keys()
                .all(|id| *id == egui::ViewportId::ROOT)
        );
        (output.platform_output.accesskit_update.unwrap(), actions)
    }

    fn press(&mut self, id: NodeId) -> Vec<Action> {
        self.frame(vec![Event::AccessKitActionRequest(ActionRequest {
            action: AccessAction::Click,
            target: id,
            data: None,
        })])
        .1
    }

    fn until_visible(&mut self, label: &str) -> (TreeUpdate, NodeId) {
        let deadline = Instant::now() + Duration::from_secs(3);
        loop {
            let (tree, actions) = self.frame(vec![]);
            assert!(actions.is_empty());
            if let Some(id) = control(&tree, label) {
                return (tree, id);
            }
            assert!(Instant::now() < deadline, "Missing control {label:?}");
            std::thread::sleep(Duration::from_millis(5));
        }
    }

    fn dispatch(&mut self, actions: Vec<Action>) {
        for action in actions {
            self.app.dispatch(action, &self.ctx);
        }
    }

    fn session(&self) -> &ProjectSession {
        &self.app.workspace.as_ref().unwrap().session
    }

    fn detach(&mut self) -> NodeId {
        let (tree, origin) = self.until_visible(POP_OUT);
        assert!(control(&tree, ADD_CHAIN).is_none(), "Rack starts collapsed");
        assert!(self.press(origin).is_empty());
        let (tree, dock) = self.until_visible(DOCK);
        assert_eq!(tree.focus, dock);
        origin
    }
}

fn control(tree: &TreeUpdate, label: &str) -> Option<NodeId> {
    tree.nodes.iter().find_map(|(id, node)| {
        (node.label().or(node.value()).map(str::trim_end) == Some(label)).then_some(*id)
    })
}

fn project() -> ProjectDocument {
    let doc = ProjectDocument::new();
    let mut manifest = doc.manifest().clone();
    manifest["tracks"] = json!([
        { "type": 0, "name": "First", "devices": [{"builtinKind": 5}, {"builtinKind": 4}] },
        { "type": 0, "name": "Second", "devices": [{"builtinKind": 5}] },
    ]);
    doc.with_manifest(manifest).unwrap()
}

#[test]
fn detached_collapsed_rack_edits_original_device_and_docks_with_keyboard_focus() {
    let mut test = DesktopTest::new();
    let origin = test.detach();
    test.dispatch(vec![Action::PanelCommands(
        test.session().stamp(),
        vec![Command::MoveDevice {
            device: test.rack,
            index: 1,
        }],
    )]);
    assert_eq!(
        test.session().device_id(test.track, DeviceKind::Audio, 1),
        Some(test.rack)
    );
    test.dispatch(vec![Action::SelectTrack(test.other_track)]);
    let (_, add) = test.until_visible(ADD_CHAIN);
    let before = test.session().stamp();
    let edit = test.press(add);
    assert!(
        matches!(edit.as_slice(), [Action::PanelCommands(stamp, commands)]
        if *stamp == before && matches!(commands.as_slice(), [Command::EditRack { rack, edit: RackEdit::AddChain { .. } }] if *rack == test.rack))
    );
    test.dispatch(edit);
    assert_eq!(test.session().stamp().revision, before.revision + 1);
    assert_eq!(
        test.session().rack_state(test.rack).unwrap().chains.len(),
        1
    );
    assert!(
        test.session()
            .rack_state(test.other_rack)
            .unwrap()
            .chains
            .is_empty()
    );
    assert_eq!(
        test.app.workspace.as_ref().unwrap().selected_track(),
        Some(test.other_track)
    );
    let (_, chain) = test.until_visible("Chain 1");
    assert!(test.press(chain).is_empty());
    test.until_visible("Chain settings");

    test.dispatch(vec![Action::SelectTrack(test.track)]);
    let (_, dock) = test.until_visible(DOCK);
    test.frame(vec![Event::AccessKitActionRequest(ActionRequest {
        action: AccessAction::Focus,
        target: dock,
        data: None,
    })]);
    let (_, edits) = test.frame(vec![Event::Key {
        key: Key::Enter,
        physical_key: None,
        pressed: true,
        repeat: false,
        modifiers: Modifiers::NONE,
    }]);
    assert!(edits.is_empty());
    let (tree, _) = test.until_visible("Chain settings");
    assert_eq!(tree.focus, origin);
    assert!(control(&tree, DOCK).is_none());
    test.dispatch(vec![Action::Undo]);
    assert!(
        test.session()
            .rack_state(test.rack)
            .unwrap()
            .chains
            .is_empty()
    );
}

#[test]
fn detach_close_discards_stale_edits_on_removal_replacement_and_quit() {
    let mut test = DesktopTest::new();
    let origin = test.detach();
    let (_, close) = test.until_visible("Close window");
    assert!(test.press(close).is_empty());
    let (tree, _) = test.until_visible(ADD_CHAIN);
    assert_eq!(tree.focus, origin);
    assert!(control(&tree, DOCK).is_none());

    assert!(test.press(origin).is_empty());
    let (_, add) = test.until_visible(ADD_CHAIN);
    test.dispatch(vec![Action::Rename]);
    assert!(matches!(test.app.modal, Some(Modal::Rename { .. })));
    let (blocked, edits) = test.frame(vec![]);
    assert!(edits.is_empty());
    assert!(control(&blocked, ADD_CHAIN).is_none());
    assert!(test.press(add).is_empty());
    assert!(test.app.modal.take().is_some());

    let (_, add) = test.until_visible(ADD_CHAIN);
    let late = test.press(add);
    assert_eq!(late.len(), 1);
    test.dispatch(vec![Action::PanelCommands(
        test.session().stamp(),
        vec![Command::RemoveDevice { device: test.rack }],
    )]);
    let (tree, edits) = test.frame(vec![]);
    assert!(edits.is_empty());
    assert!(control(&tree, DOCK).is_none());
    test.dispatch(late);
    assert!(test.app.notice.take().unwrap().error);
    test.dispatch(vec![Action::SelectTrack(test.other_track), Action::Undo]);
    assert_eq!(
        test.app.workspace.as_ref().unwrap().selected_track(),
        Some(test.other_track)
    );
    assert!(
        test.session()
            .rack_state(test.rack)
            .unwrap()
            .chains
            .is_empty()
    );
    assert!(
        test.session()
            .rack_state(test.other_rack)
            .unwrap()
            .chains
            .is_empty()
    );

    let (_, pop_out) = test.until_visible(POP_OUT);
    assert!(test.press(pop_out).is_empty());
    let (_, add) = test.until_visible(ADD_CHAIN);
    let late = test.press(add);
    assert_eq!(late.len(), 1);
    test.app.replace(project(), &test.ctx);
    let (tree, _) = test.frame(vec![]);
    assert!(control(&tree, DOCK).is_none());
    let stamp = test.session().stamp();
    test.dispatch(late);
    assert_eq!(test.session().stamp(), stamp);
    assert!(test.app.notice.take().unwrap().error);

    test.track = test.session().track_id(0).unwrap();
    test.app.inspector = Inspector::Devices;
    test.dispatch(vec![Action::SelectTrack(test.track)]);
    test.detach();
    test.dispatch(vec![Action::Transition(Transition::Quit)]);
    assert!(test.app.exit_approved);
    let (tree, edits) = test.frame(vec![]);
    assert!(edits.is_empty());
    assert!(control(&tree, DOCK).is_none());
}
