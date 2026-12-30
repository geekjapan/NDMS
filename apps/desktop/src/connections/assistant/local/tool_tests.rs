// SPDX-License-Identifier: AGPL-3.0-only

mod replies;
mod undo;

use egui::accesskit::{Action, ActionRequest};
use ndms_project::ProjectDocument;
use serde_json::{Value, json};
use std::time::{Duration, Instant};

use super::super::{AssistantAction, AssistantPanel};
use super::*;
use crate::connections::assistant::tools::runs_on_arrival;
use crate::scripting::{ScriptPanel, assistant_fixture::publish};
use ndms_assistant::ToolCall;

fn model(address: &str) -> ChatModel {
    let protocol = ModelProtocol::OpenAi;
    let address = ModelAddress::parse(address, protocol).unwrap();
    ModelServer::new(protocol, address, None, false)
        .unwrap()
        .model("fixture")
        .unwrap()
}

pub(super) struct Fixture {
    pub panel: AssistantPanel,
    pub session: ProjectSession,
    scripts: ScriptPanel,
    scripts_visible: bool,
    meters: Option<crate::playback::DeviceMeters>,
    ctx: egui::Context,
}

impl Fixture {
    pub(super) fn new(doc: ProjectDocument) -> Self {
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
            scripts_visible: false,
            meters: None,
        }
    }

    fn offer(&self, query: &str) -> Offer {
        let track = (self.panel.mode == Mode::Act).then_some(self.panel.draft.track.unwrap());
        Offer::new(
            &self.session,
            Published::collect(Some(&self.scripts), &self.session)
                .shared(&self.panel.local.sharing),
            self.panel.mode,
            track,
            self.panel.draft.device,
            query,
            None,
            &self.panel.local.pinned,
        )
    }

    fn propose(&mut self, query: &str, name: &str, arguments: Value) {
        self.panel.local.continuation = None;
        let chat = model("127.0.0.1:1")
            .conversation("", Vec::new(), query, None)
            .unwrap();
        let mut run = Run::new(self.offer(query), chat, Grounding::default());
        let call = ToolCall {
            id: None,
            name: name.into(),
            arguments: Some(arguments),
        };
        run.take(String::new(), vec![call]);
        self.panel.tool = Some(Box::new(run.next_call().ok().unwrap()));
    }

    fn poll_tool(&mut self, recording: bool) -> bool {
        self.panel.poll_tool(
            &mut self.session,
            (&self.scripts, self.scripts_visible),
            recording,
            Default::default(),
            self.meters.as_ref(),
        )
    }

    pub(super) fn ctx(&self) -> egui::Context {
        self.ctx.clone()
    }

    pub(super) fn frame(&mut self, events: Vec<egui::Event>) -> egui::FullOutput {
        self.ctx.clone().run(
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
                        Some((&self.scripts, self.scripts_visible)),
                    ) {
                        assert!(matches!(action, AssistantAction::PollTool));
                        self.poll_tool(false);
                    }
                });
            },
        )
    }

    pub(super) fn click(&mut self, text: &str) -> egui::FullOutput {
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

    pub(super) fn settle(&mut self) {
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
    fixture.settle();
    assert!(!fixture.session.can_undo());
    rename(&mut fixture, 0);
    fixture.frame(vec![]);
    fixture.click("Decline tool");
    assert_eq!(fixture.session.document().manifest(), &original);
    rename(&mut fixture, 0);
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
    fixture.frame(vec![]);
    fixture.session.undo(fixture.session.stamp()).unwrap();
    fixture.frame(vec![]);
    assert!(fixture.panel.tool.is_none());
    assert_eq!(fixture.session.document().manifest(), &original);
    fixture.propose("tempo", "set_tempo", json!({"bpm":159}));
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
    assert!(
        user_names(&fixture).is_empty(),
        "MCP publication alone does not opt in to model access"
    );
    fixture.scripts_visible = true;
    let (listener, stream, first) = fixture.start("Check tempo");
    let prompt = first["messages"][1]["content"].as_str().unwrap();
    assert!(prompt.contains("00000000-0000-4000-8000-000000000001"));
    assert!(!first.to_string().contains("nota.set_tempo"));
    assert!(!first["tools"].to_string().contains("user_check_tempo"));
    suggest(stream, "search", "find_tools", json!({"query":"tempo"}));
    fixture.wait_for("Continue with result");
    fixture.click("Continue with result");
    let (stream, search) = read_model_request(&listener);
    assert!(!search.to_string().contains("user_check_tempo"));
    reply(stream, json!({"content":"Ready to check"}));
    fixture.wait_for("Ready to check");
    fixture.click("Offer user_check_tempo");
    assert_eq!(user_names(&fixture), ["user_check_tempo"]);
    fixture.click("Send request");
    let (stream, shared) = read_model_request(&listener);
    assert!(shared["tools"].to_string().contains("user_check_tempo"));
    assert!(!shared.to_string().contains("user_adjust_tempo"));
    suggest(stream, "check", "user_check_tempo", json!({}));
    fixture.wait_for("Run tool");
    let waiting = fixture.frame(vec![]);
    assert!(control(&waiting, "Run tool").is_some());
    assert!(control(&waiting, "Running").is_none());
    fixture.click("Run tool");
    fixture.settle();
    fixture.wait_for("Continue with result");
    fixture.scripts_visible = false;
    assert!(control(&fixture.frame(vec![]), "Continue with result").is_none());
    assert_no_request(&listener);
    fixture.click("Offer tools");
    fixture.click("Offer user_check_tempo");
    fixture.click("Offer user_adjust_tempo");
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
    let waiting = fixture.frame(vec![]);
    assert!(control(&waiting, "Running").is_none());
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

use super::retry_tests::{assert_no_request, control, read_model_request};
use std::{
    io::Write,
    net::{TcpListener, TcpStream},
};

pub(super) fn reply(stream: TcpStream, message: Value) {
    try_reply(stream, message).unwrap();
}

fn try_reply(mut stream: TcpStream, message: Value) -> std::io::Result<()> {
    let body = json!({"choices":[{"message":message}]}).to_string();
    write!(
        stream,
        "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
        body.len(),
        body
    )
}

fn suggestion(id: &str, name: &str, args: Value) -> Value {
    json!({"tool_calls":[{"id":id,"type":"function","function":{"name":name,"arguments":args.to_string()}}]})
}

pub(super) fn suggest(stream: TcpStream, id: &str, name: &str, args: Value) {
    reply(stream, suggestion(id, name, args));
}

/// Answer a request that has ended. The panel can hang up before the model answers.
pub(super) fn reply_late(stream: TcpStream, message: Value) {
    use std::io::ErrorKind::{BrokenPipe, ConnectionReset};

    if let Err(error) = try_reply(stream, message) {
        assert!(
            matches!(error.kind(), BrokenPipe | ConnectionReset),
            "{error}"
        );
    }
}

/// Answer a tool-call request that has ended. The panel can hang up before the model answers.
pub(super) fn suggest_late(stream: TcpStream, bpm: u32) {
    reply_late(stream, suggestion("late", "set_tempo", json!({"bpm":bpm})));
}

impl Fixture {
    pub(super) fn prepare_connection(&mut self, question: &str) -> TcpListener {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        listener.set_nonblocking(true).unwrap();
        self.panel.local.address = listener.local_addr().unwrap().to_string();
        self.panel.local.name = "fixture".into();
        self.panel.local.enable();
        self.panel.local.question = question.into();
        self.click("Assistant model");
        self.click("Offer tools");
        listener
    }

    pub(super) fn start(&mut self, question: &str) -> (TcpListener, TcpStream, Value) {
        let listener = self.prepare_connection(question);
        self.click("Send request");
        let (stream, request) = read_model_request(&listener);
        (listener, stream, request)
    }

    pub(super) fn wait_for_model_idle(&mut self) {
        let deadline = Instant::now() + Duration::from_secs(5);
        while self.panel.local.model.as_ref().unwrap().is_busy()
            || self.panel.local.pending.is_some()
        {
            self.frame(vec![]);
            assert!(Instant::now() < deadline);
            std::thread::sleep(Duration::from_millis(2));
        }
    }

    pub(super) fn wait_for(&mut self, name: &str) {
        let deadline = Instant::now() + Duration::from_secs(5);
        while control(&self.frame(vec![]), name).is_none() {
            assert!(Instant::now() < deadline, "Missing {name}");
            std::thread::sleep(Duration::from_millis(3));
        }
    }
}

#[test]
fn reviewed_act_steps_continue_only_on_click_and_reopen_in_one_inert_chat() {
    let root = tempfile::tempdir().unwrap();
    let dir = root.path().join("Synthetic.nota");
    std::fs::create_dir(&dir).unwrap();
    std::fs::write(
        dir.join("project.json"),
        json!({
            "formatVersion":39, "transport":{"bpm":120}, "tracks":[{"type":0,"name":"Target"}]
        })
        .to_string(),
    )
    .unwrap();
    let doc = ProjectDocument::open(&dir).unwrap();
    let mut f = Fixture::new(doc.clone());
    f.panel.history = super::super::history::History::new(Some(root.path()));
    f.panel.history.open_project(&doc);
    let (listener, stream, first) = f.start("Check overview and set tempo");
    suggest(stream, "first", "get_overview", json!({}));
    f.wait_for("Continue with result");
    assert!(!f.session.can_undo());
    assert_no_request(&listener);
    f.click("Continue with result");
    let (stream, next) = read_model_request(&listener);
    assert_eq!(next["messages"][0], first["messages"][0]);
    assert_eq!(next["messages"][1], first["messages"][1]);
    assert_eq!(next["messages"][3]["tool_call_id"], "first");
    assert!(
        next["messages"][3]["content"]
            .as_str()
            .unwrap()
            .contains("Target")
    );
    suggest(stream, "second", "set_tempo", json!({"bpm":142}));
    f.wait_for("Apply as one edit");
    assert!(!f.session.can_undo());
    assert_no_request(&listener);
    f.click("Apply as one edit");
    f.settle();
    assert_eq!(f.session.document().manifest()["transport"]["bpm"], 142.);
    assert_no_request(&listener);
    f.click("Continue with result");
    let (stream, last) = read_model_request(&listener);
    assert_eq!(last["messages"][5]["tool_call_id"], "second");
    assert_eq!(last["messages"].as_array().unwrap().len(), 6);
    reply(stream, json!({"content":"Tempo confirmed"}));
    f.wait_for("Tempo confirmed");
    assert!(control(&f.frame(vec![]), "Continue with result").is_none());
    f.click("Save chat");
    f.session.undo(f.session.stamp()).unwrap();
    assert_eq!(f.session.document().manifest()["transport"]["bpm"], 120);
    f.session.redo(f.session.stamp()).unwrap();
    assert_eq!(f.session.document().manifest()["transport"]["bpm"], 142.);
    let mut reopened = Fixture::new(doc.clone());
    reopened.panel = AssistantPanel::new(Some(root.path()));
    reopened.panel.project_opened(&doc);
    let view = reopened.frame(vec![]);
    for text in ["Get overview", "Set tempo", "Tempo confirmed"] {
        assert!(control(&view, text).is_some(), "Missing {text}");
    }
    assert!(control(&view, "Continue with result").is_none());
    assert_no_request(&listener);
    assert!(!reopened.session.can_undo());
}

fn start_overview() -> (Fixture, TcpListener) {
    let doc = ProjectDocument::new()
        .with_manifest(json!({
            "formatVersion":39, "transport":{"bpm":120}, "tracks":[{"type":0},{"type":0}]
        }))
        .unwrap();
    let mut f = Fixture::new(doc);
    let (listener, stream, _) = f.start("Check overview and set tempo");
    suggest(stream, "overview", "get_overview", json!({}));
    f.wait_for("Continue with result");
    (f, listener)
}

#[test]
fn stop_expiry_recording_and_target_changes_retire_the_result_without_sending() {
    for event in ["stop", "expiry", "recording", "switch", "disconnect"] {
        let (mut f, listener) = start_overview();
        match event {
            "stop" => {
                f.click("Stop here");
            }
            "expiry" => f.panel.local.continuation.as_mut().unwrap().offer.expires = Instant::now(),
            "recording" => f.panel.sync_manual_search(true),
            "switch" => f.panel.draft.track = f.session.track_id(1),
            "disconnect" => {
                f.click("Disconnect");
            }
            _ => unreachable!(),
        }
        let view = f.frame(vec![]);
        assert!(control(&view, "Continue with result").is_none(), "{event}");
        assert!(control(&view, "Get overview").is_some());
        assert!(!f.session.can_undo());
        assert_no_request(&listener);
    }
}

#[test]
fn delayed_tool_reply_cannot_cross_cancel_edit_or_expiry() {
    for event in ["cancel", "edit", "expiry"] {
        let (mut f, listener) = start_overview();
        f.click("Continue with result");
        let (stream, _) = read_model_request(&listener);
        match event {
            "cancel" => {
                f.click("Cancel request");
            }
            "edit" => {
                f.session
                    .apply(
                        f.session.stamp(),
                        &[ndms_session::Command::SetTempo { bpm: 130. }],
                    )
                    .unwrap();
            }
            "expiry" => {
                f.panel
                    .local
                    .pending
                    .as_mut()
                    .unwrap()
                    .run
                    .as_mut()
                    .unwrap()
                    .offer
                    .expires = Instant::now()
            }
            _ => unreachable!(),
        }
        let stamp = f.session.stamp();
        suggest_late(stream, 175);
        f.wait_for_model_idle();
        let view = f.frame(vec![]);
        for text in ["Review tool call", "Apply as one edit", "Set tempo"] {
            assert!(control(&view, text).is_none(), "{event}: {text}");
        }
        assert!(control(&view, "Continue with result").is_none());
        assert_eq!(stamp, f.session.stamp());
        assert_no_request(&listener);
    }
}

#[test]
fn mixed_batch_and_send_use_the_track_preview_and_separate_undo_steps() {
    let doc = ProjectDocument::new()
        .with_manifest(json!({
            "formatVersion":39, "transport":{"bpm":120},
            "tracks":[{"type":0,"name":"Input"},{"type":2,"returnIndex":0,"name":"Return"}]
        }))
        .unwrap();
    let mut f = Fixture::new(doc);
    let track = f.session.track_id(0).unwrap();
    let original = f.session.document().manifest().clone();
    f.propose(
        "set tempo and volume",
        "apply_edits",
        json!({"edits":[
            {"name":"set_tempo","arguments":{"bpm":141}},
            {"name":"set_track_volume","arguments":{"trackId":track,"volume":0.75}}
        ]}),
    );
    f.wait_for("Apply as one edit");
    assert!(!f.session.can_undo());
    f.click("Apply as one edit");
    f.settle();
    let mixed = f.session.document().manifest().clone();
    assert_eq!(mixed["transport"]["bpm"], 141.);
    assert_eq!(mixed["tracks"][0]["volume"], 0.75);
    f.propose(
        "send level",
        "set_send",
        json!({"trackId":track,"returnBus":0,"level":0.4}),
    );
    f.wait_for("Apply as one edit");
    assert_eq!(f.session.document().manifest(), &mixed);
    f.click("Apply as one edit");
    f.settle();
    assert_eq!(
        f.session.document().manifest()["tracks"][0]["sends"][0],
        0.4
    );
    f.session.undo(f.session.stamp()).unwrap();
    assert_eq!(f.session.document().manifest(), &mixed);
    f.session.undo(f.session.stamp()).unwrap();
    assert_eq!(f.session.document().manifest(), &original);
    f.session.redo(f.session.stamp()).unwrap();
    assert_eq!(f.session.document().manifest(), &mixed);
}

#[test]
fn f2032_the_preview_names_each_clip_insert_and_song_change() {
    let doc = ProjectDocument::new()
        .with_manifest(json!({
            "formatVersion":39, "transport":{"bpm":120},
            "tracks":[{"type":1,"name":"Keys","instrument":{"kind":6},
                "devices":[{"builtinKind":4},{"builtinKind":4}],
                "midiClips":[{"startBeat":0,"lengthBeats":4,"notes":[]}]},
                {"type":0,"name":"Voice"}]
        }))
        .unwrap();
    let mut f = Fixture::new(doc);
    let track = f.session.track_id(0).unwrap();
    let original = f.session.document().manifest().clone();
    let lines = |frame: egui::FullOutput| {
        frame
            .shapes
            .iter()
            .filter_map(|s| match &s.shape {
                egui::Shape::Text(t) => Some(t.galley.text().to_owned()),
                _ => None,
            })
            .collect::<Vec<_>>()
    };
    for (query, name, args, expected) in [
        (
            "move the clip to beat 8",
            "move_clip",
            json!({"trackId":track,"clipIndex":0,"newStartBeat":8}),
            "Track 1 (\"Keys\") MIDI clip 1 · beats 0 to 4 → beats 8 to 12",
        ),
        (
            "add an audio effect device",
            "add_device",
            json!({"trackId":track,"kind":4}),
            "Track 1 (\"Keys\") new audio effect · Utility",
        ),
        (
            "set the track color",
            "set_track_color",
            json!({"trackId":track,"colorIndex":3}),
            "Track 1 (\"Keys\") color · none → 3",
        ),
        (
            "set the time signature to 3/4",
            "set_time_signature",
            json!({"numerator":3,"denominator":4}),
            "Time signature · 4/4 → 3/4",
        ),
        (
            "set the project key to Am",
            "set_project_key",
            json!({"key":"Am"}),
            "Project key · none → Am",
        ),
    ] {
        assert!(
            f.offer(query).tools.iter().any(|tool| tool.name == name),
            "{name}"
        );
        f.propose(query, name, args);
        f.wait_for("Apply as one edit");
        let shown = lines(f.frame(vec![]));
        assert!(
            shown.iter().any(|line| line.contains(expected)),
            "{name}: {shown:?}"
        );
        assert!(
            !shown.iter().any(|line| line.contains("also change")),
            "{name}: {shown:?}"
        );
        assert_eq!(f.session.document().manifest(), &original, "{name}");
        f.click("Apply as one edit");
        f.settle();
        assert_ne!(f.session.document().manifest(), &original, "{name}");
        f.session.undo(f.session.stamp()).unwrap();
        assert_eq!(f.session.document().manifest(), &original, "{name}");
    }

    // An insert can be switched only while it is the target device.
    let bypass = json!({"trackId":track,"deviceIndex":1,"bypassed":true});
    let offered = |f: &Fixture| {
        f.offer("bypass the device effect")
            .tools
            .iter()
            .any(|tool| tool.name == "set_device_bypass")
    };
    assert!(!offered(&f));
    f.click("Target device");
    f.click("Audio 2 · Utility");
    assert!(offered(&f));
    f.propose("bypass the device effect", "set_device_bypass", bypass);
    f.wait_for("Apply as one edit");
    let shown = lines(f.frame(vec![]));
    let expected = "Track 1 (\"Keys\") audio effect 2 (Utility) · on → bypassed";
    assert!(
        shown.iter().any(|line| line.contains(expected)),
        "{shown:?}"
    );
    f.click("Apply as one edit");
    f.settle();
    let devices = &f.session.document().manifest()["tracks"][0]["devices"];
    assert_eq!(devices[1]["bypassed"], true);
    assert_ne!(devices[0]["bypassed"], true);
}

#[test]
fn f2032_the_preview_names_changes_outside_the_target() {
    let before = json!({"transport":{"bpm":120},"sceneCount":1,"tracks":[
        {"name":"A","volume":1.0,"devices":[{"builtinKind":4,"params":[0.0]}],
         "audioClips":[{"startBeat":0,"lengthBeats":4,"gain":1.0}]},
        {"name":"B","volume":1.0,"midiClips":[{"startBeat":0,"lengthBeats":4}]}
    ]});
    let mut after = before.clone();
    after["sceneCount"] = json!(2);
    after["transport"]["metronome"] = json!(true);
    after["tracks"][0]["armed"] = json!(true);
    after["tracks"][0]["devices"][0]["params"] = json!([1.0]);
    after["tracks"][0]["audioClips"][0]["gain"] = json!(0.5);
    after["tracks"][1]["midiClips"] = json!([]);
    assert_eq!(
        super::super::model_summary(&before, &after, Some(0), &[]),
        [
            "Track 1 (\"A\") audio effect 1 (Utility) · settings change",
            "Track 1 (\"A\") audio clip 1 · content changes",
            "Project also changes · metronome, sceneCount",
            "Track 1 (\"A\") also changes · armed",
            "Track 2 (\"B\") also changes · midiClips",
        ]
    );
    assert!(super::super::model_summary(&before, &before, Some(0), &[]).is_empty());
}

#[test]
fn chosen_insert_is_previewed_and_read_back_after_approval_without_changing_its_neighbor() {
    let doc = ProjectDocument::new()
        .with_manifest(json!({
            "formatVersion":39,"tracks":[{"type":0,"devices":[
                {"builtinKind":4,"params":[-6.]},{"builtinKind":4,"params":[-2.]}
            ]}]
        }))
        .unwrap();
    let mut f = Fixture::new(doc);
    let track = f.session.track_id(0).unwrap();
    let original = f.session.document().manifest().clone();
    assert!(
        !f.offer("set device params")
            .tools
            .iter()
            .any(|t| t.name == "set_device_params")
    );
    f.click("Target device");
    f.click("Audio 1 · Utility");
    let (listener, stream, request) = f.start("Read device and set gain");
    let device = json!({"track":track,"chain":"audio","index":0});
    let prompt = request["messages"][1]["content"].as_str().unwrap();
    assert!(prompt.contains(&device.to_string()));
    for name in ["get_device_state", "describe_device", "set_device_params"] {
        assert!(
            request["tools"]
                .as_array()
                .unwrap()
                .iter()
                .any(|t| t["function"]["name"] == name)
        );
    }
    suggest(
        stream,
        "read",
        "get_device_state",
        json!({"device":device,"raw":true}),
    );
    f.wait_for("Continue with result");
    assert_no_request(&listener);
    f.click("Continue with result");
    let (stream, next) = read_model_request(&listener);
    let before: Value =
        serde_json::from_str(next["messages"][3]["content"].as_str().unwrap()).unwrap();
    assert_eq!(before["parameters"][0]["value"], -6.);
    suggest(
        stream,
        "edit",
        "set_device_params",
        json!({"device":device,"raw":[{"index":0,"value":3}]}),
    );
    f.wait_for("Apply as one edit");
    let preview = f.frame(vec![]);
    assert!(preview.shapes.iter().any(
        |s| matches!(&s.shape,egui::Shape::Text(t) if t.galley.text().contains("-6.0 → 3.0"))
    ));
    assert_eq!(f.session.document().manifest(), &original);
    assert_no_request(&listener);
    f.click("Apply as one edit");
    f.settle();
    let changed = f.session.document().manifest().clone();
    assert_eq!(changed["tracks"][0]["devices"][0]["params"][0], 3.);
    assert_eq!(
        changed["tracks"][0]["devices"][1],
        original["tracks"][0]["devices"][1]
    );
    f.click("Continue with result");
    let (stream, last) = read_model_request(&listener);
    let after: Value =
        serde_json::from_str(last["messages"][5]["content"].as_str().unwrap()).unwrap();
    assert_eq!(after["parameters"][0]["value"], 3.);
    reply(stream, json!({"content":"Updated the first insert"}));
    f.wait_for("Updated the first insert");
    f.session.undo(f.session.stamp()).unwrap();
    assert_eq!(f.session.document().manifest(), &original);
    f.session.redo(f.session.stamp()).unwrap();
    assert_eq!(f.session.document().manifest(), &changed);
}

#[test]
fn rejected_arguments_can_be_reviewed_but_three_failures_stop_the_request() {
    let doc = ProjectDocument::new()
        .with_manifest(json!({
            "formatVersion":39,"tracks":[{"type":0}]
        }))
        .unwrap();
    let mut f = Fixture::new(doc);
    let (listener, stream, _) = f.start("Set tempo");
    let mut pending = Some(stream);
    for step in 1..=3 {
        let id = format!("call_{step}");
        suggest(
            pending.take().unwrap(),
            &id,
            "set_tempo",
            json!({"bpm":"invalid"}),
        );
        f.wait_for(if step < 3 {
            "Continue with result"
        } else {
            "Stopped after three consecutive tool errors."
        });
        assert!(!f.session.can_undo());
        assert_no_request(&listener);
        if step < 3 {
            f.click("Continue with result");
            let (stream, request) = read_model_request(&listener);
            let output = request["messages"].as_array().unwrap().last().unwrap();
            assert_eq!(output["tool_call_id"], id);
            let error: Value = serde_json::from_str(output["content"].as_str().unwrap()).unwrap();
            assert!(error["error"].is_string());
            pending = Some(stream);
        }
    }
    let view = f.frame(vec![]);
    assert!(control(&view, "Continue with result").is_none());
    assert!(control(&view, "Stopped after three consecutive tool errors.").is_some());
    assert_no_request(&listener);
}

#[test]
fn f2032_only_built_in_reads_and_previews_run_on_arrival() {
    let mut tools = ndms_mcp::Toolsets::default().assistant_tools();
    let names = |read_only| {
        let mut names = tools
            .iter()
            .filter(|tool| tool.read_only == read_only)
            .map(|tool| tool.name.as_str())
            .collect::<Vec<_>>();
        names.sort_unstable();
        names
    };
    // A read that joins this list runs without a click. Leave out what needs its own consent:
    // the user's files, whether the project is saved, diagnostics.
    assert_eq!(
        names(true),
        [
            "describe_device",
            "get_automation_points",
            "get_device_state",
            "get_group_link",
            "get_overview",
            "get_piano_fold",
            "get_project_key",
            "get_send",
            "get_skill",
            "get_track_monitor",
            "get_transport",
            "list_automation",
            "list_device_kinds",
            "list_devices",
            "list_drum_kits",
            "list_factory_presets",
            "list_instrument_kinds",
            "list_midi_fx",
            "list_midi_fx_kinds",
            "list_returns",
            "list_sections",
            "list_skills",
            "search_manual",
            "search_skills",
        ]
    );
    assert!(!names(false).is_empty());
    assert!(tools.iter().all(runs_on_arrival));
    for tool in &mut tools {
        tool.group = "User".into();
    }
    assert!(!tools.iter().any(runs_on_arrival));
    tools[0].group = "Elsewhere".into();
    tools[0].name = "remote_read".into();
    assert!(!runs_on_arrival(&tools[0]));
}

#[test]
fn f2032_one_request_runs_25_reads_and_sends_none_of_them_alone() {
    let doc = ProjectDocument::new()
        .with_manifest(json!({"formatVersion":39,"transport":{"bpm":120},"tracks":[{"type":0}]}))
        .unwrap();
    let mut f = Fixture::new(doc);
    let stamp = f.session.stamp();
    let (listener, mut stream, _) = f.start("Watch the transport");
    for step in 1..25 {
        suggest(stream, &format!("read_{step}"), "get_transport", json!({}));
        f.wait_for("Continue with result");
        assert_no_request(&listener);
        f.click("Continue with result");
        let request;
        (stream, request) = read_model_request(&listener);
        let last = request["messages"].as_array().unwrap().last().unwrap();
        assert_eq!(last["tool_call_id"], format!("read_{step}"));
    }
    // Nota stops at the 26th call, not after the 25th (ModelResponder.cs:184, 196).
    suggest(stream, "read_25", "get_transport", json!({}));
    f.wait_for("Continue with result");
    assert_no_request(&listener);
    f.click("Continue with result");
    let (stream, request) = read_model_request(&listener);
    let last = request["messages"].as_array().unwrap().last().unwrap();
    assert_eq!(last["tool_call_id"], "read_25");
    suggest(stream, "read_26", "get_transport", json!({}));
    f.wait_for("Tool step limit reached. Start a new request.");
    let view = f.frame(vec![]);
    assert!(control(&view, "Continue with result").is_none());
    assert!(f.panel.tool.is_none() && f.panel.local.continuation.is_none());
    assert_eq!(f.session.stamp(), stamp);
    assert_no_request(&listener);
}

#[test]
fn f2204_approved_pendulum_restart_reaches_the_playing_instrument() {
    let doc = ProjectDocument::new()
        .with_manifest(json!({"formatVersion":39,"tracks":[{"type":1,"instrument":{"kind":8}}]}))
        .unwrap();
    let mut f = Fixture::new(doc);
    let stamp = f.session.stamp();
    let track = f.session.track_id(0).unwrap();
    let mut renderer = ndms_engine::Renderer::prepare(f.session.document(), 48_000).unwrap();
    let graph = ndms_realtime::GraphStamp {
        generation: stamp.generation,
        revision: stamp.revision,
    };
    f.meters = crate::playback::DeviceMeters::observe(&mut renderer, graph).unwrap();
    let phase = |f: &Fixture| {
        let (snapshot, _) = f.meters.as_ref().unwrap().pendulum(&f.session, track);
        snapshot.unwrap().balls[0].phase
    };
    renderer.process(&mut [[0.; 2]; 128]);
    let first = phase(&f);
    renderer.process(&mut [[0.; 2]; 1024]);
    assert!(phase(&f) > first);
    f.click("Target device");
    f.click("Instrument · pendulum");
    f.propose(
        "Restart the balls",
        "set_device_params",
        json!({"device":{"track":track,"chain":"instrument"},"values":{"restart":true}}),
    );
    f.wait_for("Apply as one edit");
    f.click("Apply as one edit");
    f.settle();
    assert_eq!(f.session.stamp(), stamp);
    renderer.process(&mut [[0.; 2]; 128]);
    assert_eq!(phase(&f), first);
}

#[test]
fn f1273_assistant_has_no_external_preset_file_loader() {
    let tools = ndms_mcp::Toolsets::default().assistant_tools();
    for forbidden in ["import_preset", "apply_user_preset", "load_mosaic_preset"] {
        assert!(
            !tools.iter().any(|tool| tool.name == forbidden),
            "assistant should not expose {forbidden}"
        );
    }
}
