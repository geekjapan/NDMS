// SPDX-License-Identifier: AGPL-3.0-only

use crate::{Action, Desktop, Workspace};
use egui::accesskit::{Action as AccessAction, ActionRequest, Node, NodeId};

use super::*;

const DESTROY: &[u8] = br#"
tool({can: 'destroy', run() {
    const trackId = nota.get_overview().tracks[0].id;
    nota.remove_device({trackId, deviceIndex: 0});
    nota.remove_device({trackId, deviceIndex: 0});
}});
"#;
const CONFIRM: &str = "Confirm destructive edits";
const CANCEL: &str = "Cancel destructive run";

struct Offscreen {
    _directory: tempfile::TempDir,
    source: PathBuf,
    context: Context,
    desktop: Desktop,
}

impl Offscreen {
    fn reviewed(source: &[u8]) -> Self {
        let (directory, source, session) = fixture(source);
        let mut manifest = session.document().manifest().clone();
        manifest["tracks"] = json!([
            {"type": 0, "name": "Synthetic", "devices": [{"builtinKind": 4}, {"builtinKind": 5}]}
        ]);
        let context = Context::default();
        theme::install_offscreen(&context, false);
        context.enable_accesskit();
        context.style_mut(|style| style.animation_time = 0.0);
        let mut desktop = Desktop::empty(None, Vec::new());
        desktop.workspace = Some(Workspace::new(
            session.document().with_manifest(manifest).unwrap(),
            &context,
            false,
        ));
        desktop.scripts_visible = true;
        let mut app = Self {
            _directory: directory,
            source,
            context,
            desktop,
        };
        app.wait_for("Review Synthetic");
        app.click("Review Synthetic");
        app.click("Approve these bytes");
        app.wait_for("Run script");
        app
    }

    fn session(&mut self) -> &mut ProjectSession {
        &mut self.desktop.workspace.as_mut().unwrap().session
    }

    fn frame(&mut self, click: Option<NodeId>) -> Vec<(NodeId, Node)> {
        let mut actions = Vec::new();
        let output = self.context.run(
            egui::RawInput {
                screen_rect: Some(egui::Rect::from_min_size(
                    egui::Pos2::ZERO,
                    egui::vec2(1280.0, 900.0),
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
            |ctx| self.desktop.draw(ctx, &mut actions),
        );
        for action in actions {
            if let Action::Script(_) = action {
                self.desktop.dispatch(action, &self.context);
            }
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
            self.desktop.poll_panels(&self.context);
            let nodes = self.frame(None);
            if button(&nodes, label).is_some() {
                return nodes;
            }
            assert!(
                Instant::now() < deadline,
                "Missing {label}; button labels: {:?}; script error: {:?}",
                nodes
                    .iter()
                    .filter_map(|(_, node)| node.label())
                    .collect::<Vec<_>>(),
                self.desktop
                    .scripts
                    .feedback
                    .as_ref()
                    .and_then(|result| result.as_ref().err())
            );
            std::thread::sleep(Duration::from_millis(2));
        }
    }

    fn reopen(&mut self) {
        assert!(!self.desktop.scripts_visible);
        self.desktop.dispatch(Action::OpenScripts, &self.context);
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

#[test]
#[ignore = "requires sibling ndms-script-host and its native sandbox"]
fn destructive_run_requires_a_fresh_confirmation_and_undoes_as_one_batch() {
    let mut app = Offscreen::reviewed(DESTROY);
    let before = app.session().document().manifest().clone();
    let stamp = app.session().stamp();
    app.click("Run script");
    let nodes = app.wait_for(CONFIRM);
    assert!(nodes.iter().any(|(_, node)| {
        node.label() == Some("remove_device × 2") || node.value() == Some("remove_device × 2")
    }));
    let obsolete_confirmation = button(&nodes, CONFIRM).unwrap();
    assert_eq!(app.session().stamp(), stamp);
    assert_eq!(app.session().document().manifest(), &before);
    assert!(!app.session().can_undo());

    app.click(CANCEL);
    assert_eq!(app.session().stamp(), stamp);
    assert_eq!(app.session().document().manifest(), &before);
    assert!(!app.session().can_undo());

    app.click("Run script");
    let nodes = app.wait_for(CONFIRM);
    assert_ne!(button(&nodes, CONFIRM), Some(obsolete_confirmation));
    app.frame(Some(obsolete_confirmation));
    assert_eq!(app.session().stamp(), stamp);

    app.click(CONFIRM);
    let changed = app.session().stamp();
    assert_ne!(changed, stamp);
    assert_eq!(
        app.session().document().manifest()["tracks"][0]["devices"],
        json!([])
    );
    app.session().undo(changed).unwrap();
    assert_eq!(app.session().document().manifest(), &before);
    assert!(!app.session().can_undo());
}

#[test]
#[ignore = "requires sibling ndms-script-host and its native sandbox"]
fn destructive_confirmation_disappears_after_stale_source_or_session_or_revocation() {
    for invalidation in [
        "source",
        "project edit",
        "project replacement",
        "revocation",
    ] {
        let mut app = Offscreen::reviewed(DESTROY);
        app.click("Run script");
        let confirmation = button(&app.wait_for(CONFIRM), CONFIRM).unwrap();
        match invalidation {
            "source" => fs::write(&app.source, b"// changed").unwrap(),
            "project edit" => {
                let session = app.session();
                session
                    .apply(session.stamp(), &[Command::SetTempo { bpm: 140.0 }])
                    .unwrap();
            }
            "project replacement" => {
                let session = app.session();
                session.replace(session.document().clone());
            }
            "revocation" => app.click("Revoke approval"),
            _ => unreachable!(),
        }
        let before = app.session().document().manifest().clone();
        let stamp = app.session().stamp();
        app.frame(Some(confirmation));
        app.desktop.poll_panels(&app.context);
        assert!(
            button(&app.frame(None), CONFIRM).is_none(),
            "{invalidation}"
        );
        assert_eq!(app.session().stamp(), stamp, "{invalidation}");
        assert_eq!(
            app.session().document().manifest(),
            &before,
            "{invalidation}"
        );
    }
}

#[test]
#[ignore = "requires sibling ndms-script-host and its native sandbox"]
fn closing_scripts_discards_destructive_batches_but_preserves_ordinary_runs() {
    for staged in [false, true] {
        let mut app = Offscreen::reviewed(DESTROY);
        let before = app.session().document().manifest().clone();
        let stamp = app.session().stamp();
        app.click("Run script");
        if staged {
            app.wait_for(CONFIRM);
        }
        app.click("Close Scripts");
        app.reopen();
        let nodes = app.wait_for("Run script");
        assert!(button(&nodes, CONFIRM).is_none());
        assert_eq!(app.session().stamp(), stamp);
        assert_eq!(app.session().document().manifest(), &before);
        assert!(!app.session().can_undo());
    }

    let mut app = Offscreen::reviewed(
        br#"tool({can: 'change', run() {
        nota.set_tempo({bpm: 145});
    }});"#,
    );
    app.click("Run script");
    app.click("Close Scripts");
    app.reopen();
    app.wait_for("Run script");
    assert_eq!(
        app.session().document().manifest()["transport"]["bpm"],
        145.0
    );
    assert!(app.session().can_undo());
}
