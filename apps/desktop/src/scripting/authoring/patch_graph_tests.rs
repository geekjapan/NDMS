// SPDX-License-Identifier: AGPL-3.0-only

use eframe::egui::accesskit::{Action, ActionRequest, NodeId};
use eframe::egui::{self, Context, Shape};
use ndms_project::ProjectDocument;
use ndms_scripts::ScriptHost;
use serde_json::json;

use super::super::ScriptTransport;
use super::*;

const PATCH: &str = r#"{
  "format": "nota.patch", "formatVersion": 1, "kind": "tool",
  "meta": {"name":"Original"},
  "blocks": [
    {"id":"start","type":"event.run"},
    {"id":"tempo","type":"op.set_tempo","futureFlag":true},
    {"id":"number","type":"value.number","params":{"value":112}}
  ],
  "wires": [],
  "layout": {"tempo":[40,80]},
  "futureData": {"preserve":true}
}"#;

fn mouse_click_events(node: &egui::accesskit::Node) -> ([egui::Event; 2], [egui::Event; 1]) {
    let rect = node.bounds().unwrap();
    let pos = egui::pos2(
        ((rect.x0 + rect.x1) / 2.0) as f32,
        ((rect.y0 + rect.y1) / 2.0) as f32,
    );
    let button = |pressed| egui::Event::PointerButton {
        pos,
        pressed,
        button: egui::PointerButton::Primary,
        modifiers: egui::Modifiers::NONE,
    };
    (
        [egui::Event::PointerMoved(pos), button(true)],
        [button(false)],
    )
}

struct Headless {
    ctx: Context,
    panel: ScriptPanel,
    analysis: crate::analysis::AnalysisPanel,
    session: ProjectSession,
}

impl Headless {
    fn new() -> Self {
        let app = Self {
            ctx: Context::default(),
            panel: ScriptPanel::default(),
            analysis: crate::analysis::AnalysisPanel::default(),
            session: ProjectSession::new(ProjectDocument::new()),
        };
        theme::install_offscreen(&app.ctx, false);
        app.ctx.enable_accesskit();
        app.ctx.style_mut(|style| style.animation_time = 0.0);
        app
    }

    fn frame(&mut self, events: Vec<egui::Event>) -> egui::FullOutput {
        let session = &mut self.session;
        let mut action = None;
        let frame = self.ctx.run(
            egui::RawInput {
                screen_rect: Some(egui::Rect::from_min_size(
                    egui::Pos2::ZERO,
                    egui::vec2(1000.0, 1250.0),
                )),
                events,
                ..Default::default()
            },
            |ctx| {
                let shortcut = self.panel.source_shortcut(ctx, session);
                egui::CentralPanel::default().show(ctx, |ui| {
                    action = self
                        .panel
                        .show(ui, session, false, None, &self.analysis, None)
                        .or(shortcut);
                });
            },
        );
        if let Some(action) = action {
            self.panel
                .dispatch(action, session, &self.ctx, ScriptTransport::default());
        }
        frame
    }

    fn control(&mut self, label: &str) -> (NodeId, egui::accesskit::Node) {
        self.frame(Vec::new())
            .platform_output
            .accesskit_update
            .unwrap()
            .nodes
            .into_iter()
            .find(|(_, node)| node.label() == Some(label))
            .unwrap_or_else(|| panic!("missing control {label:?}"))
    }

    fn click(&mut self, label: &str) {
        let target = self.control(label).0;
        self.frame(vec![egui::Event::AccessKitActionRequest(ActionRequest {
            action: Action::Click,
            target,
            data: None,
        })]);
    }

    fn mouse_click(&mut self, label: &str) {
        let (down, up) = mouse_click_events(&self.control(label).1);
        self.frame(down.to_vec());
        self.frame(up.to_vec());
    }

    fn sees(&mut self, text: &str) -> bool {
        self.frame(Vec::new()).shapes.iter().any(|shape| {
            matches!(&shape.shape, Shape::Text(label) if label.galley.text().contains(text))
        })
    }
}

#[test]
fn patch_review_renders_diff_rejects_bad_wires_and_generates_without_running() {
    let mut app = Headless::new();
    let session = &mut app.session;
    let id = app
        .panel
        .stage_mcp_patch(session, None, PATCH, "Create a tempo patch")
        .unwrap();
    app.click("Review tool patch");
    app.click("Save to project");
    let session = &mut app.session;
    assert_eq!(review_session_script(session, 0).unwrap().source(), PATCH);
    let before = session.stamp();
    let bpm = session.playback_tempo().unwrap().bpm_at(0.0);
    let replacement = PATCH.replace("Original", "Proposed");
    app.panel
        .stage_mcp_patch(session, Some(&id), &replacement, "Update tempo patch")
        .unwrap();

    app.click("Review tool patch");
    assert!(app.sees("-    3"));
    assert!(app.sees("+    3"));
    assert!(app.sees("Original"));
    assert!(app.sees("Proposed"));
    app.click("start\nevent.run");
    app.click("Output fired");
    app.click("tempo\nop.set_tempo");
    app.click("Input bpm");
    assert!(app.sees("Connect an event output to an event input"));
    app.click("Input run");
    app.click("Show as script");
    assert!(app.sees("missing operation input"));
    app.click("Save to project");

    let session = &app.session;
    assert_eq!(session.stamp(), before);
    assert_eq!(review_session_script(session, 0).unwrap().source(), PATCH);

    app.click("number\nvalue.number");
    app.click("Output out");
    app.click("tempo\nop.set_tempo");
    app.click("Input bpm");
    app.click("Show as script");
    assert!(app.sees("nota.set_tempo({\"bpm\":112})"));
    let session = &app.session;
    assert_eq!(session.stamp(), before);
    assert_eq!(review_session_script(session, 0).unwrap().source(), PATCH);

    app.click("Save to project");
    let session = &app.session;
    assert_ne!(session.stamp(), before);
    let bundle = review_session_script(session, 0).unwrap();
    let saved: Value = serde_json::from_str(bundle.source()).unwrap();
    assert_eq!(
        saved["wires"],
        json!([
            {"from":"start.fired","to":"tempo.run"},
            {"from":"number.out","to":"tempo.bpm"}
        ])
    );
    assert_eq!(saved["futureData"], json!({"preserve":true}));
    assert_eq!(saved["blocks"][1]["futureFlag"], true);
    assert_eq!(saved["layout"]["tempo"], json!([40, 80]));
    assert_eq!(session.playback_tempo().unwrap().bpm_at(0.0), bpm);
    assert!(app.panel.review.is_none());
}

#[test]
fn callable_run_parameter_is_separate_from_its_event_input() {
    let mut app = Headless::new();
    app.session
        .apply(
            app.session.stamp(),
            &[Command::PutScript {
                asset: ScriptAsset {
                    id: "00000000-0000-4000-8000-000000000020".into(),
                    kind: ScriptAssetKind::Tool,
                    name: "Measure".into(),
                    source: "tool({name:'Measure',params:{run:number()},run(){}});".into(),
                    version: 1,
                    enabled: true,
                    author: None,
                    description: None,
                },
            }],
        )
        .unwrap();
    let bundle = review_session_script(&app.session, 0).unwrap();
    let host = ScriptHost::new(&std::env::current_exe().unwrap()).unwrap();
    host.approve(bundle.fingerprint());
    let declaration = serde_json::from_value(json!({
        "name":"Measure", "params":{"run":{"type":"number"}}
    }))
    .unwrap();
    let tool = host
        .callable_tool(&app.session, &bundle, &declaration)
        .unwrap();
    let mut patch = json!({
        "format":"nota.patch","formatVersion":1,"kind":"tool",
        "meta":{"name":"Measure patch"},
        "blocks":[
            {"id":"start","type":"event.run"},
            {"id":"measure","type":"user.measure","params":{"run":1}},
            {"id":"amount","type":"value.number","params":{"value":7}}
        ],
        "wires":[{"from":"start.fired","to":"measure.run"}],
    });
    let event_only = patch.to_string();
    patch["wires"]
        .as_array_mut()
        .unwrap()
        .push(json!({"from":"amount.out","to":"measure.run"}));
    let proposal = patch.to_string();
    app.panel
        .stage_mcp_patch(&app.session, None, &proposal, "")
        .unwrap();
    app.click("Review tool patch");
    let draft = app.panel.draft.as_ref().unwrap();
    assert_eq!(draft.asset.source, proposal);
    assert!(draft.command(&app.session, false, None).is_ok());
    app.click("Cancel");

    app.panel
        .stage_mcp_patch(&app.session, None, &event_only, "")
        .unwrap();
    app.panel
        .kept
        .push(std::sync::Arc::new(super::super::ScriptPublication {
            host,
            bundle,
            declaration,
        }));
    app.panel.script_calls.push(tool);
    app.click("Review tool patch");
    app.click("measure\nuser.measure");
    assert!(!app.control("Set run").1.is_disabled());
    app.click("amount\nvalue.number");
    app.click("Output out");
    app.click("measure\nuser.measure");
    app.click("Input run (event)");
    assert!(app.sees("Connect an event output to an event input"));
    app.click("Input run (value)");
    assert!(app.control("Set run").1.is_disabled());
    app.click("Show as script");
    assert!(app.sees("nota.user_measure({[\"run\"]:7})"));
    app.mouse_click("Undo patch edit");
    app.click("measure\nuser.measure");
    assert!(!app.control("Set run").1.is_disabled());
    app.click("Show as script");
    assert!(app.sees("nota.user_measure({[\"run\"]:1})"));
    app.mouse_click("Redo patch edit");
    app.click("measure\nuser.measure");
    assert!(app.control("Set run").1.is_disabled());
    app.click("Connections");
    app.click("Remove connection");
    let draft = &app.panel.draft.as_ref().unwrap().asset;
    let disconnected: Value = serde_json::from_str(&draft.source).unwrap();
    let remaining = disconnected["wires"].as_array().unwrap();
    assert_eq!(remaining.len(), 1);
    let value_wired = remaining[0]["from"] == "amount.out";
    assert_eq!(app.control("Set run").1.is_disabled(), value_wired);
    app.mouse_click("Undo patch edit");
    app.click("measure\nuser.measure");
    assert!(app.control("Set run").1.is_disabled());
    app.click("Save to project");
    let saved = review_session_script(&app.session, 1).unwrap();
    assert_eq!(
        serde_json::from_str::<Value>(saved.source()).unwrap(),
        patch
    );
}

#[test]
fn f2331_selecting_a_proposed_patch_opens_an_inert_editable_diff() {
    let mut app = Headless::new();
    let id = app
        .panel
        .stage_mcp_patch(&app.session, None, PATCH, "")
        .unwrap();
    app.click("Review tool patch");
    app.click("Save to project");
    let before = app.session.stamp();
    let replacement = PATCH.replace("Original", "AI proposal");
    app.panel
        .stage_mcp_patch(&app.session, Some(&id), &replacement, "")
        .unwrap();
    assert!(!app.sees("+    3"));
    assert!(app.panel.assistant_script_context(&app.session).is_none());

    app.click("Review Original");
    assert!(app.sees("-    3"));
    assert!(app.sees("+    3"));
    assert!(app.sees("AI proposal"));
    let context = app.panel.assistant_script_context(&app.session).unwrap();
    assert!(context.contains(&id));
    assert!(context.contains("pending proposal"));
    assert!(!context.contains("AI proposal"));

    app.click("Show mine");
    assert!(app.sees("Original"));
    assert!(!app.sees("AI proposal"));
    assert!(
        app.panel
            .author(Intent::SaveDraft, &mut app.session)
            .is_err()
    );
    app.click("Show draft");
    app.click("number\nvalue.number");
    app.click("Remove block");
    app.click("Undo patch edit");
    assert!(app.sees("number\nvalue.number"));
    app.click("Redo patch edit");
    assert!(!app.sees("number\nvalue.number"));
    assert_eq!(app.session.stamp(), before);
    assert_eq!(
        review_session_script(&app.session, 0).unwrap().source(),
        PATCH
    );
    assert!(app.panel.mcp_publications().next().is_none());
    app.click("Save to project");
    let saved = review_session_script(&app.session, 0).unwrap();
    let data: Value = serde_json::from_str(saved.source()).unwrap();
    assert_eq!(data["blocks"].as_array().unwrap().len(), 2);
    assert_eq!(data["meta"]["name"], "AI proposal");
    assert_eq!(data["futureData"]["preserve"], true);
    assert!(!app.panel.has_mcp_draft(&id));
    app.session.undo(app.session.stamp()).unwrap();
    assert_eq!(
        review_session_script(&app.session, 0).unwrap().source(),
        PATCH
    );
    app.session.redo(app.session.stamp()).unwrap();
    assert_eq!(
        review_session_script(&app.session, 0).unwrap().source(),
        saved.source()
    );
    let root = tempfile::tempdir().unwrap();
    let path = root.path().join("Draft.nota");
    ndms_storage::save_as(app.session.document(), &path).unwrap();
    let reopened = ProjectSession::new(ProjectDocument::open(&path).unwrap());
    assert_eq!(
        review_session_script(&reopened, 0).unwrap().source(),
        saved.source()
    );
}

#[test]
fn f2331_incoming_patch_leaves_unsaved_source_and_metadata_alone() {
    let mut app = Headless::new();
    let id = app
        .panel
        .stage_mcp_patch(&app.session, None, PATCH, "")
        .unwrap();
    app.click("Review tool patch");
    app.click("Save to project");
    let before = app.session.stamp();
    let replacement = PATCH.replace("Original", "AI proposal");
    app.click("Review Original");
    app.click("Edit");
    let asset = &mut app.panel.draft.as_mut().unwrap().asset;
    asset.name = "Manual title".into();
    app.panel
        .stage_mcp_patch(&app.session, Some(&id), &replacement, "")
        .unwrap();
    assert!(app.control("Review tool patch").1.is_disabled());
    assert_eq!(app.panel.draft.as_ref().unwrap().asset.name, "Manual title");
    let asset = &mut app.panel.draft.as_mut().unwrap().asset;
    asset.name = "Original".into();
    asset.source = PATCH.replace("Original", "Manual work");
    assert!(app.sees("AI proposal"));
    assert!(app.control("Review tool patch").1.is_disabled());
    app.click("Discard MCP draft");
    assert!(!app.sees("AI proposal"));
    assert_eq!(
        app.panel.draft.as_ref().unwrap().asset.source,
        PATCH.replace("Original", "Manual work")
    );
    assert_eq!(app.session.stamp(), before);
    assert_eq!(
        review_session_script(&app.session, 0).unwrap().source(),
        PATCH
    );
}

#[test]
fn f2331_new_proposal_follows_a_clean_editor_and_withdrawal_preserves_user_edits() {
    for edited in [false, true] {
        let mut app = Headless::new();
        let id = app
            .panel
            .stage_mcp_patch(&app.session, None, PATCH, "")
            .unwrap();
        app.click("Review tool patch");
        app.click("Save to project");
        app.click("Review Original");
        app.click("Edit");
        let before = app.session.stamp();
        let replacement = PATCH.replace("Original", "Incoming");
        app.panel
            .stage_mcp_patch(&app.session, Some(&id), &replacement, "Review this")
            .unwrap();
        assert!(app.sees("Show mine"));
        assert_eq!(app.panel.draft.as_ref().unwrap().asset.source, replacement);
        if edited {
            app.click("number\nvalue.number");
            app.click("Remove block");
        }
        let work = app.panel.draft.as_ref().unwrap().asset.clone();
        app.panel.revoke_mcp_draft();
        assert!(!app.panel.has_mcp_draft(&id));
        if edited {
            assert_eq!(app.panel.draft.as_ref().unwrap().asset, work);
            assert!(
                app.panel
                    .author(Intent::SaveDraft, &mut app.session)
                    .is_err()
            );
        }
        assert_eq!(app.session.stamp(), before);
        assert_eq!(
            review_session_script(&app.session, 0).unwrap().source(),
            PATCH
        );
    }
}

#[test]
fn opened_patch_proposal_cannot_remove_or_save_after_session_changes() {
    let mut session = ProjectSession::new(ProjectDocument::new());
    let mut panel = ScriptPanel::default();
    let id = panel.stage_mcp_patch(&session, None, PATCH, "").unwrap();
    panel
        .author(Intent::ReviewMcpDraft(panel.first_draft()), &mut session)
        .unwrap();
    panel.author(Intent::SaveDraft, &mut session).unwrap();
    panel
        .stage_mcp_patch(&session, Some(&id), &PATCH.replace("Original", "New"), "")
        .unwrap();
    panel
        .author(Intent::ReviewMcpDraft(panel.first_draft()), &mut session)
        .unwrap();
    assert!(panel.has_mcp_draft(&id));
    assert!(panel.author(Intent::RemoveDraft, &mut session).is_err());
    let mut asset = Draft::open(&session, 0).unwrap().asset;
    asset.description = Some("Other edit".into());
    session
        .apply(session.stamp(), &[Command::PutScript { asset }])
        .unwrap();
    assert!(panel.author(Intent::SaveDraft, &mut session).is_err());
    assert_eq!(review_session_script(&session, 0).unwrap().source(), PATCH);
    assert_eq!(entries(session.document())[0]["description"], "Other edit");
}

#[test]
fn graph_history_restores_wires_and_blocks_without_saving_or_crossing_drafts() {
    let mut app = Headless::new();
    let before = app.session.stamp();
    app.panel
        .stage_mcp_patch(&app.session, None, PATCH, "Create patch")
        .unwrap();
    app.click("Review tool patch");
    app.click("start\nevent.run");
    app.click("Output fired");
    app.click("tempo\nop.set_tempo");
    app.click("Input run");
    app.click("number\nvalue.number");
    app.click("Output out");
    app.click("tempo\nop.set_tempo");
    app.click("Input bpm");
    app.click("Show as script");
    assert!(app.sees("nota.set_tempo({\"bpm\":112})"));

    app.mouse_click("Undo patch edit");
    assert!(!app.sees("nota.set_tempo({\"bpm\":112})"));
    app.click("Show as script");
    assert!(app.sees("missing operation input"));
    app.click("number\nvalue.number");
    app.click("Set value");
    app.click("Apply value");
    assert!(!app.control("Redo patch edit").1.is_disabled());
    app.click("start\nevent.run");
    app.click("Output fired");
    app.click("tempo\nop.set_tempo");
    app.click("Input bpm");
    assert!(app.sees("Connect an event output to an event input"));
    app.mouse_click("Redo patch edit");
    assert!(!app.sees("missing operation input"));
    assert!(!app.sees("Connect start.fired"));
    app.click("Show as script");
    assert!(app.sees("nota.set_tempo({\"bpm\":112})"));

    app.click("tempo\nop.set_tempo");
    app.click("Remove block");
    assert!(!app.sees("op.set_tempo"));
    app.click("Undo patch edit");
    app.click("Show as script");
    assert!(app.sees("nota.set_tempo({\"bpm\":112})"));
    app.click("Redo patch edit");
    assert!(!app.sees("op.set_tempo"));
    app.click("Undo patch edit");
    assert_eq!(app.session.stamp(), before);

    app.click("Cancel");
    let replacement = PATCH.replace("Original", "Replacement");
    app.panel
        .stage_mcp_patch(&app.session, None, &replacement, "Replace discarded draft")
        .unwrap();
    app.click("Review tool patch");
    assert!(app.control("Undo patch edit").1.is_disabled());
    assert!(app.control("Redo patch edit").1.is_disabled());
    assert_eq!(app.session.stamp(), before);
    app.click("Save to project");
    assert_eq!(
        review_session_script(&app.session, 0).unwrap().source(),
        replacement
    );
}

#[test]
fn graph_history_keeps_every_edit_and_discards_redo_on_a_new_edit() {
    let mut app = Headless::new();
    let patch = r#"{"format":"nota.patch","formatVersion":1,"kind":"tool","meta":{"name":"History"},"blocks":[{"id":"start","type":"event.transportStart"}],"wires":[]}"#;
    app.panel
        .stage_mcp_patch(&app.session, None, patch, "Create patch")
        .unwrap();
    app.click("Review tool patch");
    for _ in 0..16 {
        app.click("Add block");
        app.click("Remove block");
    }
    app.click("Add block");
    for _ in 0..32 {
        app.click("Undo patch edit");
    }
    app.control("block1\nevent.run");
    // Nota.App/Scripting/PatchEditor.cs 196-205 keeps every edit.
    assert!(!app.control("Undo patch edit").1.is_disabled());
    assert!(!app.control("Redo patch edit").1.is_disabled());

    app.click("Add block");
    assert!(app.sees("A patch can have only one On run block"));
    assert!(!app.control("Redo patch edit").1.is_disabled());
    app.click("block1\nevent.run");
    app.click("Remove block");
    assert!(app.control("Redo patch edit").1.is_disabled());
    app.click("Undo patch edit");
    app.control("block1\nevent.run");
}

#[test]
fn desktop_routes_patch_shortcuts_by_focus() {
    use crate::{Desktop, Workspace};
    use egui::{Event, Key, Modifiers};

    fn frame(
        ctx: &Context,
        desktop: &mut Desktop,
        events: impl IntoIterator<Item = Event>,
    ) -> egui::FullOutput {
        let events: Vec<_> = events.into_iter().collect();
        let mut deferred = Vec::new();
        let mut actions = Vec::new();
        let output = ctx.run(
            egui::RawInput {
                screen_rect: Some(egui::Rect::from_min_size(
                    egui::Pos2::ZERO,
                    egui::vec2(1440.0, 1200.0),
                )),
                events,
                ..Default::default()
            },
            |ctx| {
                desktop.shortcuts(ctx, &mut deferred);
                desktop.draw(ctx, &mut actions);
            },
        );
        actions.extend(deferred);
        for action in actions {
            desktop.dispatch(action, ctx);
        }
        output
    }

    fn control(
        ctx: &Context,
        desktop: &mut Desktop,
        label: &str,
    ) -> (NodeId, egui::accesskit::Node) {
        frame(ctx, desktop, None)
            .platform_output
            .accesskit_update
            .unwrap()
            .nodes
            .into_iter()
            .find(|(_, node)| {
                node.role() != egui::accesskit::Role::TextRun
                    && node.label().or(node.value()) == Some(label)
            })
            .unwrap_or_else(|| panic!("missing control {label:?}"))
    }

    fn mouse_click(ctx: &Context, desktop: &mut Desktop, label: &str) {
        let (down, up) = mouse_click_events(&control(ctx, desktop, label).1);
        frame(ctx, desktop, down);
        frame(ctx, desktop, up);
    }

    fn press(ctx: &Context, desktop: &mut Desktop, label: &str, action: Action) {
        let target = control(ctx, desktop, label).0;
        frame(
            ctx,
            desktop,
            Some(Event::AccessKitActionRequest(ActionRequest {
                action,
                target,
                data: None,
            })),
        );
    }

    fn shortcut(ctx: &Context, desktop: &mut Desktop, key: Key, modifiers: Modifiers) {
        frame(
            ctx,
            desktop,
            Some(Event::Key {
                key,
                physical_key: None,
                pressed: true,
                repeat: false,
                modifiers,
            }),
        );
    }

    let ctx = Context::default();
    theme::install_offscreen(&ctx, false);
    ctx.enable_accesskit();
    ctx.style_mut(|style| style.animation_time = 0.0);
    let mut desktop = Desktop::empty(None, Vec::new());
    desktop.workspace = Some(Workspace::new(ProjectDocument::new(), &ctx, false));
    desktop.scripts_visible = true;
    let session = &mut desktop.workspace.as_mut().unwrap().session;
    let mut draft = Draft::new();
    draft.asset.kind = ScriptAssetKind::ToolPatch;
    draft.asset.name = "Original".into();
    draft.asset.source = PATCH.into();
    session
        .apply(
            session.stamp(),
            &[Command::PutScript { asset: draft.asset }],
        )
        .unwrap();
    let before = session.stamp();
    let card = "tempo\nop.set_tempo";
    let has_card = |desktop: &mut Desktop| {
        let frame = frame(&ctx, desktop, None).platform_output.accesskit_update;
        let nodes = frame.unwrap().nodes;
        nodes.iter().any(|(_, node)| node.label() == Some(card))
    };

    press(&ctx, &mut desktop, "Edit", Action::Click);
    press(&ctx, &mut desktop, "tempo\nop.set_tempo", Action::Click);
    mouse_click(&ctx, &mut desktop, "Remove block");
    assert!(!has_card(&mut desktop));
    shortcut(&ctx, &mut desktop, Key::Z, Modifiers::COMMAND);
    assert_eq!(desktop.workspace.as_ref().unwrap().session.stamp(), before);
    press(&ctx, &mut desktop, "tempo\nop.set_tempo", Action::Click);
    shortcut(
        &ctx,
        &mut desktop,
        Key::Z,
        Modifiers::COMMAND | Modifiers::SHIFT,
    );
    assert_eq!(desktop.workspace.as_ref().unwrap().session.stamp(), before);
    let graph = frame(&ctx, &mut desktop, None)
        .platform_output
        .accesskit_update
        .unwrap();
    assert!(
        !graph
            .nodes
            .iter()
            .any(|(_, node)| node.label() == Some("tempo\nop.set_tempo"))
    );

    shortcut(&ctx, &mut desktop, Key::Z, Modifiers::CTRL);
    press(&ctx, &mut desktop, "tempo\nop.set_tempo", Action::Click);
    shortcut(&ctx, &mut desktop, Key::Y, Modifiers::CTRL);
    assert_eq!(desktop.workspace.as_ref().unwrap().session.stamp(), before);

    // Delete removes the picked box (Nota.App/Scripting/PatchBoard.cs 407-421), but edits a field.
    shortcut(&ctx, &mut desktop, Key::Z, Modifiers::CTRL);
    for key in [Key::Backspace, Key::Delete] {
        mouse_click(&ctx, &mut desktop, card);
        shortcut(&ctx, &mut desktop, key, Modifiers::NONE);
        assert!(!has_card(&mut desktop));
        shortcut(&ctx, &mut desktop, Key::Z, Modifiers::COMMAND);
        assert!(has_card(&mut desktop));
    }
    mouse_click(&ctx, &mut desktop, card);
    press(&ctx, &mut desktop, "Set bpm", Action::Click);
    let field = frame(&ctx, &mut desktop, None)
        .platform_output
        .accesskit_update
        .unwrap()
        .nodes
        .into_iter()
        .find_map(|(id, node)| (node.placeholder() == Some("Number")).then_some(id))
        .expect("number field");
    let focus = ActionRequest {
        action: Action::Focus,
        target: field,
        data: None,
    };
    frame(
        &ctx,
        &mut desktop,
        Some(Event::AccessKitActionRequest(focus)),
    );
    shortcut(&ctx, &mut desktop, Key::Delete, Modifiers::NONE);
    assert!(has_card(&mut desktop));
    // Undoing the cleared value closes the field, so the buttons below come back into view.
    press(&ctx, &mut desktop, "Clear value", Action::Click);
    mouse_click(&ctx, &mut desktop, card);
    shortcut(&ctx, &mut desktop, Key::Z, Modifiers::COMMAND);
    assert_eq!(desktop.workspace.as_ref().unwrap().session.stamp(), before);

    let (name_id, name_node) = control(&ctx, &mut desktop, "Original");
    assert_eq!(name_node.role(), egui::accesskit::Role::TextInput);
    press(&ctx, &mut desktop, "Original", Action::Focus);
    frame(&ctx, &mut desktop, Some(Event::Text(" edited".into())));
    let field = |desktop: &mut Desktop| {
        frame(&ctx, desktop, None)
            .platform_output
            .accesskit_update
            .unwrap()
            .nodes
            .into_iter()
            .find_map(|(id, node)| {
                (id == name_id && node.role() == egui::accesskit::Role::TextInput)
                    .then(|| node.value().unwrap_or_default().to_owned())
            })
            .expect("patch name editor")
    };
    assert!(field(&mut desktop).contains(" edited"));
    shortcut(&ctx, &mut desktop, Key::Z, Modifiers::COMMAND);
    assert_eq!(field(&mut desktop), "Original");
    assert_eq!(desktop.workspace.as_ref().unwrap().session.stamp(), before);

    mouse_click(&ctx, &mut desktop, "Cancel");
    shortcut(&ctx, &mut desktop, Key::Z, Modifiers::COMMAND);
    assert!(entries(desktop.workspace.as_ref().unwrap().session.document()).is_empty());
}

#[test]
fn patch_choices_and_track_ids_round_trip_through_history_and_project_save() {
    let mut app = Headless::new();
    app.session
        .apply(
            app.session.stamp(),
            &[Command::CreateTrack {
                kind: ndms_session::TrackKind::Audio,
                name: "Signal".into(),
            }],
        )
        .unwrap();
    let id = u64::from(app.session.track_id(0).unwrap());
    let source = json!({
        "format":"nota.patch","formatVersion":1,"kind":"tool",
        "blocks":[
            {"id":"start","type":"event.run"},
            {"id":"beat","type":"event.beat"},
            {"id":"yes","type":"value.yesNo"},
            {"id":"track","type":"value.track"},
            {"id":"calc","type":"logic.math","params":{"a":2,"b":3}},
            {"id":"print","type":"logic.print"}
        ],
        "wires":[{"from":"start.fired","to":"print.run"},{"from":"calc.out","to":"print.value"}]
    })
    .to_string();
    let before = app.session.stamp();
    app.panel
        .stage_mcp_patch(&app.session, None, &source, "Test choices")
        .unwrap();
    app.click("Review tool patch");
    app.click("beat\nevent.beat");
    app.click("Set onStop");
    app.click("keep");
    app.click("yes\nvalue.yesNo");
    app.click("Set value");
    app.click("No");
    app.click("track\nvalue.track");
    app.click("Set value");
    app.click(&format!("{id} · Signal"));
    app.click("calc\nlogic.math");
    app.click("Set op");
    app.click("×");
    app.click("Undo patch edit");
    app.click("Redo patch edit");
    app.click("Show as script");
    assert!(app.sees("((2)*(3))"));
    assert_eq!(app.session.stamp(), before);
    app.click("Save to project");
    let session = &mut app.session;
    let saved = review_session_script(session, 0).unwrap();
    let patch: Value = serde_json::from_str(saved.source()).unwrap();
    assert_eq!(patch["blocks"][1]["params"]["onStop"], "keep");
    assert_eq!(patch["blocks"][2]["params"]["value"], false);
    assert_eq!(patch["blocks"][3]["params"]["value"], id);
    assert_eq!(patch["blocks"][4]["params"]["op"], "×");
    session.undo(session.stamp()).unwrap();
    assert!(entries(session.document()).is_empty());
    session.redo(session.stamp()).unwrap();
    let root = tempfile::tempdir().unwrap();
    let path = root.path().join("choices.nota");
    ndms_history::save_version(session.document(), &path, None).unwrap();
    let reopened = ProjectSession::new(ProjectDocument::open(&path).unwrap());
    assert_eq!(
        review_session_script(&reopened, 0).unwrap().source(),
        saved.source()
    );
}

#[test]
fn patch_operation_uses_the_published_boolean_type_without_running_the_tool() {
    let mut app = Headless::new();
    let patch = json!({"format":"nota.patch","formatVersion":1,"kind":"tool",
        "blocks":[{"id":"start","type":"event.run"},
            {"id":"mute","type":"op.set_track_mute","params":{"trackId":1,"mute":false}}],
        "wires":[{"from":"start.fired","to":"mute.run"}]});
    let before = app.session.stamp();
    app.panel
        .stage_mcp_patch(&app.session, None, &patch.to_string(), "Mute")
        .unwrap();
    app.click("Review tool patch");
    app.click("mute\nop.set_track_mute");
    app.click("Set mute");
    app.click("Yes");
    app.click("Show as script");
    assert!(app.sees(r#"nota.set_track_mute({"trackId":1,"mute":true})"#));
    assert_eq!(app.session.stamp(), before);
}

#[test]
fn f2331_keystroke_arriving_with_a_proposal_belongs_to_the_original_editor() {
    let mut app = Headless::new();
    let id = app
        .panel
        .stage_mcp_patch(&app.session, None, PATCH, "")
        .unwrap();
    app.click("Review tool patch");
    app.click("Save to project");
    app.click("Review Original");
    app.click("Edit");
    app.click("JSON source");
    let target = app
        .frame(vec![])
        .platform_output
        .accesskit_update
        .unwrap()
        .nodes
        .into_iter()
        .find(|(_, n)| n.placeholder() == Some("Tool patch JSON"))
        .unwrap()
        .0;
    app.frame(vec![egui::Event::AccessKitActionRequest(ActionRequest {
        action: Action::Focus,
        target,
        data: None,
    })]);
    let replacement = PATCH.replace("Original", "Incoming");
    app.panel
        .stage_mcp_patch(&app.session, Some(&id), &replacement, "")
        .unwrap();
    app.frame(vec![egui::Event::Text("Owner typing".into())]);
    assert!(app.control("Review tool patch").1.is_disabled());
    let edited = &app.panel.draft.as_ref().unwrap().asset.source;
    assert!(edited.contains("Owner typing"));
    assert_eq!(edited.replace("Owner typing", ""), PATCH);
    assert_eq!(
        review_session_script(&app.session, 0).unwrap().source(),
        PATCH
    );
}

impl Headless {
    fn center(&mut self, label: &str) -> egui::Pos2 {
        let b = self.control(label).1.bounds().unwrap();
        egui::pos2((b.x0 + b.x1) as f32 / 2., (b.y0 + b.y1) as f32 / 2.)
    }

    fn drag(&mut self, from: egui::Pos2, to: egui::Pos2) {
        let button = |pos, pressed| egui::Event::PointerButton {
            pos,
            pressed,
            button: egui::PointerButton::Primary,
            modifiers: egui::Modifiers::NONE,
        };
        self.frame(vec![egui::Event::PointerMoved(from), button(from, true)]);
        self.frame(vec![egui::Event::PointerMoved(from.lerp(to, 0.5))]);
        self.frame(vec![egui::Event::PointerMoved(to)]);
        self.frame(vec![button(to, false)]);
    }

    fn type_into(&mut self, hint: &str, value: &str) {
        let target = self
            .frame(vec![])
            .platform_output
            .accesskit_update
            .unwrap()
            .nodes
            .into_iter()
            .find(|(_, node)| node.placeholder() == Some(hint))
            .unwrap_or_else(|| panic!("missing {hint}"))
            .0;
        self.frame(vec![egui::Event::AccessKitActionRequest(ActionRequest {
            action: Action::Focus,
            target,
            data: None,
        })]);
        self.frame(vec![egui::Event::Text(value.into())]);
    }

    fn patch(&self) -> Value {
        serde_json::from_str(&self.panel.draft.as_ref().unwrap().asset.source).unwrap()
    }
}

#[test]
fn f2344_drag_changes_only_layout_once_at_zoom_and_survives_project_history() {
    let mut app = Headless::new();
    let source = PATCH.replace(
        r#""tempo":[40,80]"#,
        r#""tempo":[40,80,7],"start":[-170,80],"number":[250,80]"#,
    );
    app.panel
        .stage_mcp_patch(&app.session, None, &source, "")
        .unwrap();
    app.click("Review tool patch");
    app.click("Save to project");
    app.click("Edit");
    let before = app.session.stamp();
    let card = "tempo\nop.set_tempo";
    let position = app.center(card);
    app.drag(position, position + egui::vec2(20., -30.));
    let mut expected: Value = serde_json::from_str(&source).unwrap();
    expected["layout"]["tempo"] = json!([60, 50, 7]);
    assert_eq!(app.patch(), expected);
    app.click("Undo patch edit");
    assert_eq!(app.panel.draft.as_ref().unwrap().asset.source, source);
    assert!(app.control("Undo patch edit").1.is_disabled());
    app.click("Redo patch edit");
    app.click("Zoom in");
    let pos = app.center(card);
    let offset = pos - app.center("start\nevent.run");
    assert!(offset.x > 230.);
    app.drag(pos, pos + offset * 0.2);
    expected["layout"]["tempo"] = json!([106, 44, 7]);
    assert_eq!(app.patch(), expected);
    app.click("Fit all");
    assert_eq!(app.session.stamp(), before);
    app.click("Save to project");
    app.session.undo(app.session.stamp()).unwrap();
    assert_eq!(
        review_session_script(&app.session, 0).unwrap().source(),
        source
    );
    app.session.redo(app.session.stamp()).unwrap();
    let root = tempfile::tempdir().unwrap();
    let path = root.path().join("Layout.nota");
    ndms_storage::save_as(app.session.document(), &path).unwrap();
    app.session = ProjectSession::new(ProjectDocument::open(&path).unwrap());
    app.click("Edit");
    assert_eq!(app.patch(), expected);
    let delta = app.center(card) - app.center("start\nevent.run");
    assert!((delta.x - 276.).abs() < 1. && (delta.y + 36.).abs() < 1.);
}

#[test]
fn f2344_block_search_places_and_removes_a_box_with_its_coordinates() {
    let mut app = Headless::new();
    app.panel
        .stage_mcp_patch(&app.session, None, PATCH, "")
        .unwrap();
    app.click("Review tool patch");
    app.type_into("Find a block", "Set Tempo");
    app.click("Add block");
    let data = app.patch();
    assert_eq!(data["blocks"][3]["type"], "op.set_tempo");
    assert!(data["layout"]["block1"].is_array());
    assert_ne!(data["layout"]["block1"], data["layout"]["tempo"]);
    app.click("Remove block");
    assert!(app.patch()["layout"].get("block1").is_none());
    app.click("Undo patch edit");
    assert_eq!(app.patch(), data);
}

#[test]
fn f2344_typed_fields_and_wires_reject_known_mismatches_before_running() {
    let mut app = Headless::new();
    let mut patch: Value = serde_json::from_str(PATCH).unwrap();
    patch["blocks"].as_array_mut().unwrap().extend([
        json!({"id":"text","type":"value.text"}),
        json!({"id":"math","type":"logic.math"}),
        json!({"id":"len","type":"list.length"}),
        json!({"id":"toggle","type":"logic.not"}),
        json!({"id":"range","type":"list.range"}),
    ]);
    let before = app.session.stamp();
    app.panel
        .stage_mcp_patch(&app.session, None, &patch.to_string(), "")
        .unwrap();
    app.click("Review tool patch");
    app.click("text\nvalue.text");
    app.click("Set value");
    app.type_into("Text", "音量 \"2\"");
    app.click("Apply value");
    assert_eq!(app.patch()["blocks"][3]["params"]["value"], "音量 \"2\"");
    app.click("Output out");
    for (card, input, why) in [
        ("tempo\nop.set_tempo", "Input bpm", "needs a number"),
        ("math\nlogic.math", "Input a", "needs a number"),
        ("len\nlist.length", "Input list", "needs a list"),
        ("toggle\nlogic.not", "Input a", "needs a Yes/No"),
    ] {
        app.click(card);
        app.click(input);
        assert!(app.sees(why), "{card}");
        assert!(app.patch()["wires"].as_array().unwrap().is_empty());
    }
    app.click("Cancel connection");
    app.click("tempo\nop.set_tempo");
    app.click("Set bpm");
    app.type_into("Number", "133.75");
    app.click("Apply value");
    assert_eq!(app.patch()["blocks"][1]["params"]["bpm"], 133.75);
    app.click("range\nlist.range");
    app.click("Set count");
    app.type_into("Integer", "4.7");
    app.click("Apply value");
    assert_eq!(app.patch()["blocks"][7]["params"]["count"], 5);
    app.click("Output out");
    app.click("len\nlist.length");
    app.click("Input list");
    assert_eq!(app.patch()["wires"][0]["from"], "range.out");
    assert!(app.control("Set list").1.is_disabled());
    app.click("Undo patch edit");
    app.click("Redo patch edit");
    app.click("start\nevent.run");
    app.click("Output fired");
    app.click("tempo\nop.set_tempo");
    app.click("Input run");
    app.click("Show as script");
    assert!(app.sees("nota.set_tempo({\"bpm\":133.75})"));
    assert_eq!(app.session.stamp(), before);
}

#[test]
fn f2344_drag_wires_respects_types_and_one_step_undo() {
    let mut app = Headless::new();
    app.panel
        .stage_mcp_patch(&app.session, None, PATCH, "")
        .unwrap();
    app.click("Review tool patch");
    let start = app.center("start.fired output");
    let bpm = app.center("tempo.bpm input");
    app.drag(start, bpm);
    assert!(app.sees("Connect an event output"));
    assert!(app.patch()["wires"].as_array().unwrap().is_empty());
    let run = app.center("tempo.run input");
    app.drag(start, run);
    assert_eq!(
        app.patch()["wires"][0],
        json!({"from":"start.fired","to":"tempo.run"})
    );
    let number = app.center("number.out output");
    app.drag(number, bpm);
    assert_eq!(
        app.patch()["wires"][1],
        json!({"from":"number.out","to":"tempo.bpm"})
    );
    app.click("Undo patch edit");
    assert_eq!(app.patch()["wires"].as_array().unwrap().len(), 1);
    app.click("Redo patch edit");
    app.click("Show as script");
    assert!(app.sees("nota.set_tempo({\"bpm\":112})"));
    let before = app.patch();
    app.drag(start - egui::vec2(30., 65.), start - egui::vec2(10., 55.));
    let moved = app.center("start.fired output");
    assert!((moved - start - egui::vec2(20., 10.)).length() < 1.);
    assert_eq!(app.patch(), before);
}

#[test]
fn f2310_picker_filters_library_and_project_names_without_changing_edit_targets() {
    let mut app = Headless::new();
    let root = tempfile::tempdir().unwrap();
    app.panel = ScriptPanel::with_state_root(Some(root.path()));
    for (name, enabled) in [("Unrelated", true), ("Alpha 例", false), ("Another", true)] {
        app.click("New script or tool");
        let asset = &mut app.panel.draft.as_mut().unwrap().asset;
        asset.name = name.into();
        asset.source = format!("// {name}");
        asset.enabled = enabled;
        if !enabled {
            app.click("Save to library");
        }
        app.click("Save to project");
    }
    let before = app.session.stamp();
    app.click("Open script library");
    app.type_into("Find scripts", "  ALpHa  ");
    assert!(app.sees("Disabled"));
    assert!(!app.sees("Unrelated"));
    assert!(!app.sees("Another"));
    app.click("Review Alpha 例");
    assert_eq!(
        app.panel.review.as_ref().unwrap().bundle.project_index(),
        Some(1)
    );
    assert!(app.control("Approve these bytes").1.is_disabled());
    app.click("Edit");
    assert_eq!(
        app.panel.draft.as_ref().unwrap().asset.source,
        "// Alpha 例"
    );
    app.click("Cancel");
    app.click("Review library tool");
    assert!(
        app.panel
            .review
            .as_ref()
            .unwrap()
            .bundle
            .project_index()
            .is_none()
    );
    assert!(app.control("Approve these bytes").1.is_disabled());
    app.type_into("Find scripts", "nothing");
    assert!(app.sees("No matching project scripts"));
    assert!(app.sees("No matching library scripts"));
    app.click("Clear search");
    assert!(app.sees("Unrelated"));
    app.click("New tool patch");
    assert!(app.sees("Patch graph"));
    assert_eq!(app.session.stamp(), before);
}

#[test]
fn f2310_one_menu_opens_project_and_library_scripts_and_saves_the_text_it_leaves() {
    let mut app = Headless::new();
    let root = tempfile::tempdir().unwrap();
    app.panel = ScriptPanel::with_state_root(Some(root.path()));
    for name in ["First", "Second", "Shared"] {
        app.click("New script or tool");
        let asset = &mut app.panel.draft.as_mut().unwrap().asset;
        asset.name = name.into();
        asset.source = format!("// {name}");
        if name == "Shared" {
            app.click("Save to library");
            app.click("Cancel");
        } else {
            app.click("Save to project");
        }
    }
    let source = |app: &Headless, index| {
        let bundle = review_session_script(&app.session, index).unwrap();
        bundle.source().to_owned()
    };
    app.click("Open a script");
    // The library is listed without opening it first.
    assert!(app.sees("In this project") && app.sees("Library") && app.sees("Shared"));
    app.click("First · Not approved");
    let review = app.panel.review.as_ref().unwrap();
    assert_eq!(review.bundle.project_index(), Some(0));

    app.panel.author(Intent::Edit(0), &mut app.session).unwrap();
    app.panel.draft.as_mut().unwrap().asset.source = "// typed".into();
    app.click("Script: First");
    app.click("Second · Not approved");
    assert_eq!(app.panel.draft.as_ref().unwrap().asset.name, "Second");
    assert_eq!(source(&app, 0), "// typed");
    app.session.undo(app.session.stamp()).unwrap();
    assert_eq!(source(&app, 0), "// First");

    app.click("Script: Second");
    app.click("Shared");
    assert!(app.panel.draft.is_none());
    let review = app.panel.review.as_ref().unwrap();
    assert_eq!(review.bundle.source(), "// Shared");
    assert!(review.bundle.project_index().is_none() && review.approval.is_none());

    // Text that the project cannot take stays in its editor.
    app.click("New tool patch");
    app.panel.draft.as_mut().unwrap().asset.source = "{".into();
    app.click("Script: Untitled patch");
    app.click("Second · Not approved");
    assert_eq!(app.panel.draft.as_ref().unwrap().asset.source, "{");
    assert!(matches!(app.panel.feedback, Some(Err(_))));
}

impl Headless {
    fn wait_for(&mut self, text: &str) {
        let limit = std::time::Instant::now() + std::time::Duration::from_secs(8);
        loop {
            self.panel.poll(&mut self.session, &self.ctx);
            if self.panel.pending.is_none() && self.sees(text) {
                return;
            }
            assert!(
                std::time::Instant::now() < limit,
                "missing {text}: {:?}",
                self.panel.feedback.as_ref().and_then(|r| r.as_ref().err())
            );
            std::thread::sleep(std::time::Duration::from_millis(5));
        }
    }
}

#[test]
#[ignore = "requires sibling ndms-script-host"]
fn f2310_check_save_continue_and_run_keep_the_exact_owner_review() {
    let mut app = Headless::new();
    let empty = app.session.stamp();
    app.click("New script or tool");
    let asset = &mut app.panel.draft.as_mut().unwrap().asset;
    asset.name = "Owner".into();
    asset.source = "// title\r\nconst = 2;".into();
    app.click("Check syntax");
    app.wait_for("line 2");
    assert_eq!(app.panel.draft.as_ref().unwrap().error_line, Some(2));
    let source = "// title\r\nlog('requested');\r\nnota.set_tempo({bpm:142});";
    app.panel.draft.as_mut().unwrap().asset.source = source.into();
    app.click("Check syntax");
    app.wait_for("Syntax checked");
    assert_eq!(app.session.stamp(), empty);
    assert!(app.panel.review.is_none());
    app.click("Save and continue");
    assert!(app.sees("JavaScript source"));
    let first = app.session.stamp();
    assert_eq!(
        review_session_script(&app.session, 0).unwrap().source(),
        source
    );
    app.click("Save and continue");
    assert_eq!(app.session.stamp(), first);
    assert!(app.panel.pending.is_none());
    assert!(app.panel.review.as_ref().unwrap().approval.is_none());
    app.click("Approve these bytes");
    app.wait_for("Run script");
    assert_eq!(app.session.stamp(), first);
    app.click("Run script");
    app.wait_for("requested");
    assert_eq!(app.session.playback_tempo().unwrap().bpm_at(0.), 142.);
    let approved = app.panel.review.as_ref().unwrap();
    let fingerprint = approved.bundle.fingerprint();
    let host = approved.approval.clone().unwrap();
    assert!(host.is_approved(fingerprint));
    app.type_into("JavaScript source", "// changed\n");
    assert!(!app.sees("Run script"));
    assert!(!host.is_approved(fingerprint));
    app.click("Save and continue");
    let saved = review_session_script(&app.session, 0).unwrap();
    assert_ne!(saved.source(), source);
    assert!(app.panel.review.as_ref().unwrap().approval.is_none());
    app.click("Cancel");
    app.session.undo(app.session.stamp()).unwrap();
    assert_eq!(
        review_session_script(&app.session, 0).unwrap().source(),
        source
    );
    app.session.undo(app.session.stamp()).unwrap();
    assert_eq!(app.session.playback_tempo().unwrap().bpm_at(0.), 120.);
    app.session.redo(app.session.stamp()).unwrap();
    app.session.redo(app.session.stamp()).unwrap();
    assert_eq!(
        review_session_script(&app.session, 0).unwrap().source(),
        saved.source()
    );
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("Owner.nota");
    ndms_storage::save_as(app.session.document(), &path).unwrap();
    let restored = ProjectSession::new(ProjectDocument::open(&path).unwrap());
    assert_eq!(
        review_session_script(&restored, 0).unwrap().source(),
        saved.source()
    );
    assert_eq!(restored.playback_tempo().unwrap().bpm_at(0.), 142.);
}

#[test]
#[ignore = "requires sibling ndms-script-host"]
fn f2310_editor_shortcuts_keep_failed_run_logs_and_clear_console() {
    let mut app = Headless::new();
    app.click("New script or tool");
    app.panel.draft.as_mut().unwrap().asset.name = "Console".into();
    let source = "log('stage '+11);\r\nnota.set_tempo({bpm:167});\r\nthrow Error('end '+22);";
    app.type_into("JavaScript source", source);
    let key = |key| {
        [true, false]
            .into_iter()
            .map(|pressed| egui::Event::Key {
                key,
                physical_key: None,
                pressed,
                repeat: false,
                modifiers: egui::Modifiers::COMMAND,
            })
            .collect()
    };
    app.frame(key(egui::Key::S));
    assert_eq!(
        review_session_script(&app.session, 0).unwrap().source(),
        source
    );
    let before = app.session.stamp();
    app.frame(key(egui::Key::Enter));
    assert!(app.panel.pending.is_none());
    assert!(app.panel.review.as_ref().unwrap().approval.is_none());
    app.click("Approve these bytes");
    app.wait_for("Run script");
    for count in 1..=2 {
        app.type_into("JavaScript source", "");
        app.frame(key(egui::Key::Enter));
        assert!(app.panel.pending.is_some());
        app.wait_for("stage 11");
        assert!(app.sees("end 22"));
        assert_eq!(app.panel.draft.as_ref().unwrap().error_line, Some(3));
        let rows = app
            .frame(vec![])
            .platform_output
            .accesskit_update
            .unwrap()
            .nodes;
        assert_eq!(
            rows.iter()
                .filter(|(_, node)| node.role() == egui::accesskit::Role::Label
                    && node
                        .value()
                        .is_some_and(|value| value.contains("  stage 11")))
                .count(),
            count
        );
        assert_eq!(app.session.stamp(), before);
        assert_eq!(app.session.playback_tempo().unwrap().bpm_at(0.), 120.);
    }
    app.click("Clear console");
    assert!(!app.sees("stage 11"));
}

#[test]
#[ignore = "requires sibling ndms-script-host"]
fn f2344_failed_run_reveals_the_box_and_preserves_the_json() {
    let mut app = Headless::new();
    app.click("New tool patch");
    let patch = json!({
        "format":"nota.patch","kind":"tool","formatVersion":1,
        "meta":{"name":"Mapped"},
        "blocks":[
            {"id":"start","type":"event.run"},
            {"id":"trace","type":"logic.print","params":{"value":"printed"}},
            {"id":"bad-id","type":"op.set_tempo","params":{"bpm":"invalid"}}
        ],
        "wires":[{"from":"start.fired","to":"trace.run"},{"from":"trace.done","to":"bad-id.run"}],
        "layout":{"bad-id":[-101,800]}
    })
    .to_string();
    let asset = &mut app.panel.draft.as_mut().unwrap().asset;
    asset.name = "Mapped".into();
    asset.source = patch.clone();
    app.click("Save and continue");
    app.click("Approve these bytes");
    app.wait_for("Run script");
    let before = app.session.stamp();
    app.click("Run script");
    app.wait_for("Failed block bad-id");
    let draft = app.panel.draft.as_ref().unwrap();
    assert_eq!(draft.patch_graph.failed.as_deref(), Some("bad-id"));
    assert_eq!(draft.error_line, None);
    assert_eq!(draft.asset.source, patch);
    assert_eq!(app.session.stamp(), before);
    assert_eq!(
        review_session_script(&app.session, 0).unwrap().source(),
        patch
    );
    app.click("JSON source");
    app.type_into("Tool patch JSON", " ");
    assert!(
        app.panel
            .draft
            .as_ref()
            .unwrap()
            .patch_graph
            .failed
            .is_none()
    );
    assert!(app.panel.review.is_none());
}

#[test]
#[ignore = "requires sibling ndms-script-host"]
fn f2344_continue_saves_each_visual_change_and_history_without_approving_it() {
    let mut app = Headless::new();
    app.click("New tool patch");
    app.click("Add block");
    assert!(entries(app.session.document()).is_empty());
    app.click("Save and continue");
    app.click("Approve these bytes");
    app.wait_for("Run script");
    let original = review_session_script(&app.session, 0).unwrap();
    let host = app.panel.review.as_ref().unwrap().approval.clone().unwrap();
    assert!(host.is_approved(original.fingerprint()));
    let card = "block1\nevent.run";
    let p = app.center(card);
    app.drag(p, p + egui::vec2(21., 7.));
    assert_eq!(app.patch()["layout"]["block1"], json!([21, 7]));
    let edited = review_session_script(&app.session, 0).unwrap();
    assert_eq!(
        edited.source(),
        app.panel.draft.as_ref().unwrap().asset.source
    );
    assert!(!host.is_approved(original.fingerprint()));
    assert!(!app.sees("Run script"));
    app.click("Undo patch edit");
    assert_eq!(
        review_session_script(&app.session, 0).unwrap().source(),
        original.source()
    );
    app.click("Redo patch edit");
    assert_eq!(
        review_session_script(&app.session, 0).unwrap().source(),
        edited.source()
    );
    let before = app.session.stamp();
    app.click("Zoom out");
    app.click("Fit all");
    app.click("Show as script");
    assert!(app.sees("run(args)"));
    assert_eq!(app.session.stamp(), before);
    app.click("Save each graph edit");
    app.click("Undo patch edit");
    assert_eq!(app.session.stamp(), before);
    assert_eq!(
        app.panel.draft.as_ref().unwrap().asset.source,
        original.source()
    );
    app.click("Cancel");
    assert_eq!(
        review_session_script(&app.session, 0).unwrap().source(),
        edited.source()
    );
    app.session.undo(app.session.stamp()).unwrap();
    assert_eq!(
        review_session_script(&app.session, 0).unwrap().source(),
        original.source()
    );
    app.session.redo(app.session.stamp()).unwrap();
    assert_eq!(
        review_session_script(&app.session, 0).unwrap().source(),
        edited.source()
    );
}

#[test]
fn f2344_overview_navigation_is_transient_and_input_click_edits_the_box() {
    let mut app = Headless::new();
    app.panel
        .stage_mcp_patch(&app.session, None, PATCH, "")
        .unwrap();
    app.click("Review tool patch");
    let before = app.session.stamp();
    app.click("Overview");
    let start = app.center("start\nevent.run");
    let map = app.center("Patch overview");
    app.drag(map, map + egui::vec2(12., 0.));
    let moved = app.center("start\nevent.run");
    assert!(moved.x < start.x - 40.);
    assert_eq!(app.panel.draft.as_ref().unwrap().asset.source, PATCH);
    assert!(app.control("Undo patch edit").1.is_disabled());
    app.click("Fit all");
    app.click("start.fired output");
    app.click("tempo.run input");
    assert!(app.sees("missing operation input"));
    app.click("tempo.bpm input");
    app.type_into("Number", "143.25");
    app.click("Apply value");
    assert_eq!(app.patch()["blocks"][1]["params"]["bpm"], json!(143.25));
    assert!(!app.sees("missing operation input"));
    app.click("Show as script");
    assert!(app.sees("nota.set_tempo({\"bpm\":143.25})"));
    assert_eq!(app.session.stamp(), before);
    app.click("Undo patch edit");
    assert!(app.sees("missing operation input"));
}

#[test]
fn f2344_searches_nota_titles_and_keeps_existing_get_field_paths() {
    let mut app = Headless::new();
    app.click("New tool patch");
    app.click("Add block");
    app.type_into("Find a block", "Get field");
    app.click("Add block");
    assert_eq!(app.patch()["blocks"][1]["type"], "value.get");
    let nodes = app
        .frame(vec![])
        .platform_output
        .accesskit_update
        .unwrap()
        .nodes;
    assert!(
        !nodes
            .iter()
            .any(|(_, n)| matches!(n.label(), Some("Input path" | "block2.path input")))
    );
    app.click("Set path");
    app.type_into("Text", "tracks.0.id");
    app.click("Apply value");
    assert_eq!(app.patch()["blocks"][1]["params"]["path"], "tracks.0.id");
    let mut old = app.patch();
    old["blocks"]
        .as_array_mut()
        .unwrap()
        .push(json!({"id":"key","type":"value.text","params":{"value":"name"}}));
    old["wires"] = json!([{"from":"key.out","to":"block2.path"}]);
    app.click("Cancel");
    let source = old.to_string();
    app.panel
        .stage_mcp_patch(&app.session, None, &source, "")
        .unwrap();
    app.click("Review tool patch");
    app.click("block2.path input");
    assert!(app.control("Set path").1.is_disabled());
    app.click("Show as script");
    assert!(app.sees("run(args)"));
    app.click("Save to project");
    assert_eq!(
        review_session_script(&app.session, 0).unwrap().source(),
        source
    );
}

// F2344-6, F2344-8, F2344-9, F2344-11: Run button, separate patch window with grouped browser,
// selecting a wire and deleting it with Delete, and red borders on every broken box.
#[test]
fn f2344_patch_window_wire_delete_run_button_and_multi_box_errors() {
    let mut app = Headless::new();
    let two_errors = json!({
        "format": "nota.patch", "formatVersion": 1, "kind": "tool",
        "meta": {"name": "Broken"},
        "blocks": [
            {"id": "run", "type": "event.run", "params": {}},
            {"id": "a", "type": "op.set_tempo", "params": {}},
            {"id": "b", "type": "op.rename_track", "params": {}}
        ],
        "wires": [
            {"from": "run.fired", "to": "a.run"},
            {"from": "a.done", "to": "b.run"}
        ],
        "layout": {"run": [0, 0], "a": [220, 0], "b": [440, 0]}
    })
    .to_string();
    app.click("New tool patch");
    {
        let draft = app.panel.draft.as_mut().unwrap();
        draft.asset.name = "Broken".into();
        draft.asset.source = two_errors;
        draft.patch_graph.source_changed();
    }
    app.frame(vec![]);

    // F2344-11: both broken boxes ("a" and "b") are recorded in block_errors.
    let draft = app.panel.draft.as_ref().unwrap();
    assert!(draft.patch_graph.block_errors.contains_key("a"));
    assert!(draft.patch_graph.block_errors.contains_key("b"));
    assert!(!draft.patch_graph.block_errors.contains_key("run"));
    // F2344-6: Run button exists and is disabled when unapproved / broken.
    assert!(app.control("Run").1.is_disabled());

    // F2344-9: selecting a wire and pressing Delete removes only that wire, and Undo restores it.
    let draft = app.panel.draft.as_mut().unwrap();
    draft.patch_graph.selected_wire = Some(("a".into(), "done".into(), "b".into(), "run".into()));
    assert!(
        draft
            .patch_graph
            .remove_selected(&mut draft.asset.source, &draft.asset.name)
    );
    assert_eq!(app.patch()["wires"].as_array().unwrap().len(), 1);
    app.click("Undo patch edit");
    assert_eq!(app.patch()["wires"].as_array().unwrap().len(), 2);

    // F2344-8: opening the separate patch window shows the grouped foldable browser and adds blocks on click.
    app.click("Open patch window");
    assert!(app.panel.draft.as_ref().unwrap().patch_graph.window_open);
    app.frame(vec![]);
    assert!(app.sees("▾ Events ("));
    app.click("▾ Events (14)");
    assert!(app.sees("▸ Events (14)"));
    assert!(app.sees("▾ Logic ("));
    assert!(app.sees("▾ Values ("));
    let before_blocks = app.patch()["blocks"].as_array().unwrap().len();
    app.click("Yes or no");
    assert_eq!(
        app.patch()["blocks"].as_array().unwrap().len(),
        before_blocks + 1
    );
}
