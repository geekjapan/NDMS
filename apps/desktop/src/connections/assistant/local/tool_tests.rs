// SPDX-License-Identifier: AGPL-3.0-only

use egui::accesskit::{Action, ActionRequest};
use ndms_project::ProjectDocument;
use serde_json::{Value, json};
use std::time::{Duration, Instant};

use super::super::{AssistantAction, AssistantPanel};
use super::*;
use crate::scripting::{ScriptPanel, assistant_fixture::publish};

struct Fixture {
    panel: AssistantPanel,
    session: ProjectSession,
    scripts: ScriptPanel,
    ctx: egui::Context,
}

impl Fixture {
    fn new(doc: ProjectDocument) -> Self {
        let ctx = egui::Context::default();
        crate::theme::install_offscreen(&ctx, false);
        ctx.enable_accesskit();
        ctx.style_mut(|style| style.animation_time = 0.);
        let mut panel = AssistantPanel {
            mode: Mode::Act,
            ..Default::default()
        };
        panel.local.enabled = true;
        let session = ProjectSession::new(doc);
        panel.draft.track = session.track_id(0);
        Self {
            ctx,
            panel,
            session,
            scripts: Default::default(),
        }
    }

    fn offer(&self, query: &str) -> Offer {
        let track = (self.panel.mode == Mode::Act).then_some(self.panel.draft.track.unwrap());
        Offer::new(
            &self.session,
            Some(&self.scripts),
            track,
            query,
            None,
            &self.panel.local.pinned,
        )
    }

    fn propose(&mut self, query: &str, name: &str, arguments: Value) {
        self.panel.tool = Some(Box::new(
            self.offer(query).proposal(name, arguments).unwrap(),
        ));
    }

    fn frame(&mut self, events: Vec<egui::Event>) -> egui::FullOutput {
        self.ctx.run(
            egui::RawInput {
                events,
                ..Default::default()
            },
            |ctx| {
                egui::CentralPanel::default().show(ctx, |ui| {
                    if let Some(action) = self.panel.show(
                        ui,
                        Some(&self.session),
                        false,
                        Some((&self.scripts, false)),
                    ) {
                        assert!(matches!(action, AssistantAction::PollTool));
                        self.panel.poll_tool(
                            &mut self.session,
                            &self.scripts,
                            false,
                            Default::default(),
                        );
                    }
                });
            },
        )
    }

    fn click(&mut self, text: &str) -> egui::FullOutput {
        let frame = self.frame(vec![]);
        let nodes = &frame
            .platform_output
            .accesskit_update
            .as_ref()
            .unwrap()
            .nodes;
        let target = nodes
            .iter()
            .find(|(_, n)| n.label() == Some(text))
            .unwrap_or_else(|| panic!("Missing {text}"))
            .0;
        self.frame(vec![egui::Event::AccessKitActionRequest(ActionRequest {
            action: Action::Click,
            target,
            data: None,
        })])
    }

    fn settle(&mut self) {
        let deadline = Instant::now() + Duration::from_secs(5);
        while self.panel.tool.is_some() {
            self.frame(vec![]);
            assert!(Instant::now() < deadline);
            std::thread::sleep(Duration::from_millis(2));
        }
    }
}

#[test]
fn tool_selection_rechecks_target_preview_and_history_before_applying() {
    let doc = ProjectDocument::new()
        .with_manifest(
            json!({"formatVersion":39,"tracks":[{"type":0,"name":"A"},{"type":0,"name":"B"}]}),
        )
        .unwrap();
    let mut fixture = Fixture::new(doc);
    let original = fixture.session.document().manifest().clone();
    let rename = |fixture: &mut Fixture, index| {
        fixture.propose(
            "rename",
            "rename_track",
            json!({"trackId":fixture.session.track_id(index),"name":"New"}),
        )
    };
    rename(&mut fixture, 1);
    fixture.click("Preview tool edit");
    fixture.settle();
    assert!(!fixture.session.can_undo());
    rename(&mut fixture, 0);
    fixture.click("Preview tool edit");
    fixture.frame(vec![]);
    fixture.click("Decline tool");
    assert_eq!(fixture.session.document().manifest(), &original);
    rename(&mut fixture, 0);
    fixture.click("Preview tool edit");
    fixture.frame(vec![]);
    assert!(!fixture.session.can_undo());
    fixture.click("Apply as one edit");
    fixture.settle();
    assert_eq!(
        fixture.session.document().manifest()["tracks"][0]["name"],
        "New"
    );
    fixture.session.undo(fixture.session.stamp()).unwrap();
    assert_eq!(fixture.session.document().manifest(), &original);
    fixture.session.redo(fixture.session.stamp()).unwrap();
    assert_eq!(
        fixture.session.document().manifest()["tracks"][0]["name"],
        "New"
    );
    fixture.propose("tempo", "set_tempo", json!({"bpm":156}));
    fixture.click("Preview tool edit");
    fixture.frame(vec![]);
    fixture.session.undo(fixture.session.stamp()).unwrap();
    fixture.frame(vec![]);
    assert!(fixture.panel.tool.is_none());
    assert_eq!(fixture.session.document().manifest(), &original);
    fixture.propose("tempo", "set_tempo", json!({"bpm":159}));
    fixture.click("Preview tool edit");
    fixture.panel.sync_manual_search(true);
    assert!(fixture.panel.tool.is_none());
    assert_eq!(fixture.session.document().manifest(), &original);
}

#[test]
fn find_tools_pins_matches_for_the_next_request_without_expanding_ask() {
    let mut fixture = Fixture::new(
        ProjectDocument::new()
            .with_manifest(json!({"formatVersion":39,"tracks":[{"type":0}]}))
            .unwrap(),
    );
    fixture.propose(
        "keywords",
        "find_tools",
        json!({"query":"volume","limit":1}),
    );
    fixture.click("Run tool");
    fixture.settle();
    assert!(
        fixture
            .offer("please")
            .tools
            .iter()
            .any(|t| t.name == "set_track_volume")
    );
    fixture.panel.mode = Mode::Ask;
    assert!(fixture.offer("volume").tools.iter().all(|t| t.read_only));
    assert!(!fixture.session.can_undo());
}

#[test]
#[ignore = "requires sibling ndms-script-host and native sandbox"]
fn assistant_uses_only_enabled_current_publications_and_rechecks_running_tools() {
    use std::fs;
    let scratch = tempfile::tempdir().unwrap();
    let dir = scratch.path().join("Tools.nota");
    fs::create_dir_all(dir.join("scripting")).unwrap();
    let mut items = vec![];
    let sources = [
        "tool({name:'Check tempo',can:'read',run(){return nota.get_transport().bpm;}});",
        "tool({name:'Adjust tempo',can:'change',params:{target:number(60,180,120)},run({target}){nota.set_tempo({bpm:target});return {newTempo:target};}});",
        "tool({name:'Hidden tempo',can:'read',run(){return 1;}});",
    ];
    for (index, source) in sources.iter().enumerate() {
        let id = format!("00000000-0000-4000-8000-{index:012}");
        let file = format!("scripting/{id}.js");
        fs::write(dir.join(&file), source).unwrap();
        items.push(json!({"id":id,"file":file,"name":format!("Fixture {index}"),"kind":"tool"}));
    }
    let manifest = json!({
        "formatVersion":39, "transport":{"bpm":120},
        "tracks":[{"type":0}], "scripting":{"items":items}
    });
    fs::write(dir.join("project.json"), manifest.to_string()).unwrap();
    let mut fixture = Fixture::new(ProjectDocument::open(&dir).unwrap());
    let user_names = |f: &Fixture| {
        f.offer("tempo")
            .tools
            .into_iter()
            .filter(|t| t.group == "User")
            .map(|t| t.name)
            .collect::<Vec<_>>()
    };
    assert!(user_names(&fixture).is_empty());
    publish(&mut fixture.scripts, &mut fixture.session, 0, true);
    publish(&mut fixture.scripts, &mut fixture.session, 1, false);
    assert_eq!(
        user_names(&fixture),
        ["user_check_tempo", "user_adjust_tempo"]
    );
    fixture.panel.mode = Mode::Ask;
    assert_eq!(user_names(&fixture), ["user_check_tempo"]);
    fixture.propose("tempo", "user_check_tempo", json!({}));
    fixture.click("Run tool");
    fixture.settle();
    fixture.click("User check tempo");
    let copy = fixture.click("Copy tool call");
    assert!(
        copy.platform_output.commands.iter().any(|c| matches!(
            c, egui::OutputCommand::CopyText(text)
            if text.contains("**Result**") && text.contains("120")
        )),
        "{:?}",
        copy.platform_output.commands
    );
    assert!(!fixture.session.can_undo());
    let disabled = ndms_session::Command::PutScript {
        asset: ndms_session::ScriptAsset {
            id: "00000000-0000-4000-8000-000000000000".into(),
            kind: ndms_session::ScriptAssetKind::Tool,
            name: "Fixture 0".into(),
            source: sources[0].into(),
            version: 1,
            enabled: false,
            author: None,
            description: None,
        },
    };
    fixture
        .session
        .apply(fixture.session.stamp(), &[disabled])
        .unwrap();
    assert!(user_names(&fixture).is_empty());
    assert!(
        fixture
            .scripts
            .verify_publications(&fixture.session)
            .is_err()
    );
    fixture.session.undo(fixture.session.stamp()).unwrap();
    assert!(
        user_names(&fixture).is_empty(),
        "Undo must not reapprove a tool"
    );
    fixture.panel.mode = Mode::Act;
    let edit =
        |f: &mut Fixture, bpm| f.propose("tempo", "user_adjust_tempo", json!({"target":bpm}));
    edit(&mut fixture, 131);
    assert!(!fixture.session.can_undo());
    fixture.click("Run and apply approved tool");
    fixture.settle();
    assert_eq!(
        fixture.session.document().manifest()["transport"]["bpm"],
        131.
    );
    fixture.session.undo(fixture.session.stamp()).unwrap();
    assert_eq!(
        fixture.session.document().manifest()["transport"]["bpm"],
        120
    );
    assert!(!fixture.session.can_undo());
    fixture.session.redo(fixture.session.stamp()).unwrap();
    edit(&mut fixture, 159);
    fixture.click("Run and apply approved tool");
    fixture.frame(vec![]);
    assert!(fixture.panel.tool.is_some());
    fixture.scripts.clear_mcp_publication();
    fixture.settle();
    assert!(user_names(&fixture).is_empty());
    assert_eq!(
        fixture.session.document().manifest()["transport"]["bpm"],
        131.
    );
}
