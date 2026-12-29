// SPDX-License-Identifier: AGPL-3.0-only

//! Nota keeps the Scripts column outside the body that a filled clip editor covers
//! (MainWindow.axaml `WorkGrid`, BodyLayout.cs `Maximize`), so its confirmations stay on screen.

use crate::{Action, Desktop, Workspace};
use egui::accesskit::{Action as AccessAction, ActionRequest, Node, NodeId};

use super::*;

const REMOVE: &[u8] = br#"
tool({can: 'destroy', run() {
    nota.remove_device({trackId: nota.get_overview().tracks[1].id, deviceIndex: 0});
}});
"#;
const CONFIRM: &str = "Confirm destructive edits";
const CANCEL: &str = "Cancel destructive run";
const RESTORE: &str = "Restore split view";

struct Filled {
    _directory: tempfile::TempDir,
    ctx: Context,
    app: Desktop,
}

impl Filled {
    fn new() -> Self {
        let (directory, _, session) = fixture(REMOVE);
        let mut manifest = session.document().manifest().clone();
        manifest["tracks"] = json!([
            {"type": 1, "name": "Keys", "midiClips": [
                {"name": "Opening", "startBeat": 0, "lengthBeats": 4, "notes": []}
            ]},
            {"type": 0, "name": "Synthetic", "devices": [{"builtinKind": 4}]}
        ]);
        let ctx = Context::default();
        theme::install_offscreen(&ctx, false);
        ctx.enable_accesskit();
        ctx.set_embed_viewports(true);
        ctx.style_mut(|style| style.animation_time = 0.0);
        let mut app = Desktop::empty(None, Vec::new());
        app.show_welcome = false;
        app.workspace = Some(Workspace::new(
            session.document().with_manifest(manifest).unwrap(),
            &ctx,
            false,
        ));
        app.workspace
            .as_mut()
            .unwrap()
            .arrangement
            .selection
            .as_mut()
            .unwrap()
            .clip = Some(0);
        app.dispatch(Action::OpenClipEditor, &ctx);
        app.scripts_visible = true;
        Self {
            _directory: directory,
            ctx,
            app,
        }
    }

    fn session(&mut self) -> &mut ProjectSession {
        &mut self.app.workspace.as_mut().unwrap().session
    }

    fn devices(&mut self) -> usize {
        self.session().document().manifest()["tracks"][1]["devices"]
            .as_array()
            .unwrap()
            .len()
    }

    fn frame(&mut self, click: Option<NodeId>) -> Vec<(NodeId, Node)> {
        let mut actions = Vec::new();
        let output = self.ctx.run(
            egui::RawInput {
                screen_rect: Some(egui::Rect::from_min_size(
                    egui::Pos2::ZERO,
                    egui::vec2(1400.0, 1000.0),
                )),
                events: click
                    .map(|target| {
                        egui::Event::AccessKitActionRequest(ActionRequest {
                            action: AccessAction::Click,
                            target,
                            data: None,
                        })
                    })
                    .into_iter()
                    .collect(),
                ..Default::default()
            },
            |ctx| self.app.draw(ctx, &mut actions),
        );
        for action in actions {
            self.app.dispatch(action, &self.ctx);
        }
        output.platform_output.accesskit_update.unwrap().nodes
    }

    fn click(&mut self, label: &str) {
        let id = button(&self.frame(None), label).unwrap_or_else(|| panic!("Missing {label}"));
        self.frame(Some(id));
    }

    fn wait_for(&mut self, label: &str) -> Vec<(NodeId, Node)> {
        let deadline = Instant::now() + Duration::from_secs(5);
        loop {
            self.app.poll_panels(&self.ctx);
            let nodes = self.frame(None);
            if button(&nodes, label).is_some() {
                return nodes;
            }
            assert!(
                Instant::now() < deadline,
                "Missing {label}; script error: {:?}",
                self.app
                    .scripts
                    .feedback
                    .as_ref()
                    .and_then(|result| result.as_ref().err())
            );
            std::thread::sleep(Duration::from_millis(2));
        }
    }
}

fn button(nodes: &[(NodeId, Node)], label: &str) -> Option<NodeId> {
    nodes.iter().find_map(|(id, node)| {
        (node.role() == egui::accesskit::Role::Button
            && node.label() == Some(label)
            && !node.is_disabled())
        .then_some(*id)
    })
}

#[cfg(any(
    target_os = "linux",
    target_os = "macos",
    all(windows, target_pointer_width = "64")
))]
#[test]
#[ignore = "requires sibling ndms-script-host and its native sandbox"]
fn f2008_scripts_confirm_beside_a_filled_editor_and_closing_them_discards_the_request() {
    let mut ui = Filled::new();
    ui.frame(None);
    ui.app.dispatch(Action::ToggleClipMaximized, &ui.ctx);
    let filled = ui.frame(None);
    assert!(ui.app.clip_maximized);
    assert!(filled.iter().any(|(_, n)| n.label() == Some(RESTORE)));
    let before = ui.session().document().manifest().clone();
    let stamp = ui.session().stamp();

    // Nothing runs before its source is reviewed and approved beside the editor.
    ui.wait_for("Review Synthetic");
    ui.click("Review Synthetic");
    assert!(button(&ui.frame(None), "Run script").is_none());
    ui.click("Approve these bytes");
    ui.wait_for("Run script");

    ui.click("Run script");
    let nodes = ui.wait_for(CONFIRM);
    assert!(ui.app.clip_maximized, "the editor still fills the body");
    let bounds = |label: &str| {
        nodes
            .iter()
            .find(|(_, n)| n.label() == Some(label))
            .and_then(|(_, n)| n.bounds())
            .unwrap()
    };
    assert!(bounds(CONFIRM).x0 > bounds(RESTORE).x1);
    assert!(bounds(CONFIRM).x1 <= 1400. && bounds(CONFIRM).y1 <= 1000.);
    assert_eq!(ui.session().stamp(), stamp);
    ui.click(CANCEL);
    assert_eq!(ui.session().stamp(), stamp);
    assert_eq!(ui.session().document().manifest(), &before);

    // Resizing the editor keeps the question, because its pane never leaves.
    ui.click("Run script");
    ui.wait_for(CONFIRM);
    for maximized in [false, true] {
        ui.app.dispatch(Action::ToggleClipMaximized, &ui.ctx);
        ui.app.poll_panels(&ui.ctx);
        assert!(button(&ui.frame(None), CONFIRM).is_some());
        assert_eq!(ui.app.clip_maximized, maximized);
    }
    ui.click(CONFIRM);
    assert_eq!(ui.devices(), 0);
    let changed = ui.session().stamp();
    ui.session().undo(changed).unwrap();
    assert_eq!(ui.session().document().manifest(), &before);
    assert!(!ui.session().can_undo());

    // Closing the pane withdraws the question. Its id cannot confirm later.
    ui.click("Run script");
    ui.wait_for(CONFIRM);
    let id = ui.app.scripts.confirmation.as_ref().unwrap().id;
    let stamp = ui.session().stamp();
    ui.click("Close Scripts");
    assert!(ui.app.clip_maximized);
    assert!(ui.app.scripts.confirmation.is_none());
    ui.app.dispatch(
        Action::Script(ScriptAction {
            stamp,
            intent: Intent::ResolveEdits { id, confirm: true },
        }),
        &ui.ctx,
    );
    assert_eq!(ui.session().stamp(), stamp);
    assert_eq!(ui.devices(), 1);
}

#[test]
fn f2008_script_confirmations_need_their_pane_and_a_free_window_beside_a_filled_editor() {
    let mut ui = Filled::new();
    ui.frame(None);
    ui.app.dispatch(Action::ToggleClipMaximized, &ui.ctx);
    assert!(ui.app.clip_maximized);
    let nodes = ui.frame(None);
    assert!(button(&nodes, "Close Scripts").is_some());
    assert!(ui.app.script_confirmation_available());

    ui.app.scripts_visible = false;
    assert!(!ui.app.script_confirmation_available());
    ui.app.scripts_visible = true;
    ui.app.show_welcome = true;
    assert!(!ui.app.script_confirmation_available());
    ui.app.show_welcome = false;
    ui.app.exit_approved = true;
    assert!(!ui.app.script_confirmation_available());
    ui.app.exit_approved = false;
    ui.app.modal = Some(crate::Modal::Changes(crate::Transition::New));
    assert!(!ui.app.script_confirmation_available());
    ui.app.modal = None;
    assert!(ui.app.script_confirmation_available());
}
