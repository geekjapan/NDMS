// SPDX-License-Identifier: AGPL-3.0-only

use eframe::egui::accesskit::{Action, ActionRequest, NodeId};
use eframe::egui::{self, Context, Shape};
use ndms_project::ProjectDocument;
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

    fn frame(&mut self, click: Option<NodeId>) -> egui::FullOutput {
        let session = &mut self.session;
        let mut action = None;
        let frame = self.ctx.run(
            egui::RawInput {
                screen_rect: Some(egui::Rect::from_min_size(
                    egui::Pos2::ZERO,
                    egui::vec2(1000.0, 1250.0),
                )),
                events: click
                    .map(|target| {
                        egui::Event::AccessKitActionRequest(ActionRequest {
                            action: Action::Click,
                            target,
                            data: None,
                        })
                    })
                    .into_iter()
                    .collect(),
                ..Default::default()
            },
            |ctx| {
                egui::CentralPanel::default().show(ctx, |ui| {
                    action = self.panel.show(ui, session, false, None, &self.analysis);
                });
            },
        );
        if let Some(action) = action {
            self.panel
                .dispatch(action, session, &self.ctx, ScriptTransport::default());
        }
        frame
    }

    fn click(&mut self, label: &str) {
        let frame = self.frame(None);
        let node = frame
            .platform_output
            .accesskit_update
            .unwrap()
            .nodes
            .into_iter()
            .find(|(_, node)| node.label() == Some(label))
            .unwrap_or_else(|| panic!("missing control {label:?}"));
        self.frame(Some(node.0));
    }

    fn sees(&mut self, text: &str) -> bool {
        self.frame(None).shapes.iter().any(|shape| {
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
fn opened_patch_proposal_cannot_remove_or_save_after_session_changes() {
    let mut session = ProjectSession::new(ProjectDocument::new());
    let mut panel = ScriptPanel::default();
    let id = panel.stage_mcp_patch(&session, None, PATCH, "").unwrap();
    panel.author(Intent::ReviewMcpDraft, &mut session).unwrap();
    panel.author(Intent::SaveDraft, &mut session).unwrap();
    panel
        .stage_mcp_patch(&session, Some(&id), &PATCH.replace("Original", "New"), "")
        .unwrap();
    panel.author(Intent::ReviewMcpDraft, &mut session).unwrap();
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
