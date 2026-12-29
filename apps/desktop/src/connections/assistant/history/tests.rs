// SPDX-License-Identifier: AGPL-3.0-only

use egui::accesskit::{Action, ActionRequest};
use ndms_project::ProjectDocument;
use ndms_session::ProjectSession;
use serde_json::json;

use super::super::{AssistantPanel, Mode, local::Target};
use super::*;

const UID: &str = "650aee91-3a90-4bc0-9149-cb291b616686";
const QUESTION: &str = "How do I change the tempo?";
const ANSWER: &str = "Use the transport controls.";
const SECOND_QUESTION: &str = "Where is the mixer?";
const SECOND_ANSWER: &str = "Open the Mixer view.";

fn project(path: &Path, name: &str) -> ProjectDocument {
    let project = path.join(format!("{name}.nota"));
    fs::create_dir(&project).unwrap();
    fs::write(
        project.join("project.json"),
        json!({
            "formatVersion": 39,
            "uid": UID,
            "transport": {"bpm": 120},
            "tracks": [{"type": 0, "name": "Test track", "volume": 0.5}]
        })
        .to_string(),
    )
    .unwrap();
    ProjectDocument::open(&project).unwrap()
}

struct View {
    ctx: egui::Context,
    output: Option<egui::FullOutput>,
}

impl View {
    fn new() -> Self {
        let ctx = egui::Context::default();
        crate::theme::install_offscreen(&ctx, false);
        ctx.enable_accesskit();
        ctx.style_mut(|style| style.animation_time = 0.0);
        Self { ctx, output: None }
    }

    fn events(
        &mut self,
        panel: &mut AssistantPanel,
        project: &ProjectSession,
        events: Vec<egui::Event>,
    ) {
        self.output = Some(self.ctx.run(
            egui::RawInput {
                events,
                screen_rect: Some(egui::Rect::from_min_size(
                    egui::Pos2::ZERO,
                    egui::vec2(330.0, 790.0),
                )),
                ..Default::default()
            },
            |ctx| {
                egui::CentralPanel::default().show(ctx, |ui| {
                    assert!(panel.show(ui, Some(project), false, None).is_none());
                });
            },
        ));
    }

    fn frame(&mut self, panel: &mut AssistantPanel, project: &ProjectSession) {
        self.events(panel, project, Vec::new());
    }

    fn node(&self, text: &str) -> Option<egui::accesskit::NodeId> {
        self.output
            .as_ref()
            .unwrap()
            .platform_output
            .accesskit_update
            .as_ref()
            .unwrap()
            .nodes
            .iter()
            .find(|(_, node)| node.label() == Some(text) || node.value() == Some(text))
            .map(|(id, _)| *id)
    }

    fn click(&mut self, panel: &mut AssistantPanel, project: &ProjectSession, label: &str) {
        let target = self
            .node(label)
            .unwrap_or_else(|| panic!("missing {label}"));
        self.events(
            panel,
            project,
            vec![egui::Event::AccessKitActionRequest(ActionRequest {
                target,
                action: Action::Click,
                data: None,
            })],
        );
        self.frame(panel, project);
    }
}

#[test]
fn ask_renders_reply_tables_and_copies_the_original_markdown_after_reopening() {
    let scratch = tempfile::tempdir().unwrap();
    let doc = project(scratch.path(), "Markdown");
    let project = ProjectSession::new(doc.clone());
    let mut panel = AssistantPanel::new(Some(scratch.path()));
    panel.project_opened(&doc);
    let mut view = View::new();
    let question = "**Keep my question literal**";
    let reply = "| **Action** | Key |\n| --- | --- |\n| Create | `Ctrl N` |\n| ~~Old~~ | https://example.org |\n\n> [!TIP]\n> Save early.";
    panel
        .local
        .stage_reply(None, Some(question), Ok(reply.into()));
    view.frame(&mut panel, &project);
    view.frame(&mut panel, &project);
    assert!(view.node(question).is_some());
    assert!(view.node("Action").is_some());
    assert!(view.node("Ctrl N").is_some());
    assert!(view.node("Tip").is_some());
    assert!(view.node(reply).is_none());
    view.click(&mut panel, &project, "Save chat");

    let mut reopened = AssistantPanel::new(Some(scratch.path()));
    reopened.project_opened(&doc);
    view.frame(&mut reopened, &project);
    assert!(view.node("Create").is_some());
    assert!(view.node("Old").is_some());
    assert!(view.node("https://example.org").is_some());
    let target = view.node("Copy reply").unwrap();
    view.events(
        &mut reopened,
        &project,
        vec![egui::Event::AccessKitActionRequest(ActionRequest {
            target,
            action: Action::Click,
            data: None,
        })],
    );
    assert_eq!(
        view.output.unwrap().platform_output.commands,
        vec![egui::OutputCommand::CopyText(
            reply.replace("https://example.org", "`https://example.org`")
        )]
    );
}

#[test]
fn saved_ask_chats_restore_select_and_remove_without_replaying_act() {
    let scratch = tempfile::tempdir().unwrap();
    let doc = project(scratch.path(), "Original");
    let session = ProjectSession::new(doc.clone());
    let stamp = session.stamp();
    let mut panel = AssistantPanel::new(Some(scratch.path()));
    panel.project_opened(&doc);
    let mut view = View::new();

    panel
        .local
        .stage_reply(None, Some(QUESTION), Ok(ANSWER.into()));
    view.frame(&mut panel, &session);
    view.frame(&mut panel, &session);
    assert!(view.node(ANSWER).is_some());
    let file = panel.history.file_for(&doc).unwrap();
    assert!(!file.exists(), "a reply was saved without opt-in");
    view.click(&mut panel, &session, "Save chat");
    assert!(file.exists());

    view.click(&mut panel, &session, "New chat");
    assert!(view.node(ANSWER).is_none());
    panel
        .local
        .stage_reply(None, Some(SECOND_QUESTION), Ok(SECOND_ANSWER.into()));
    view.frame(&mut panel, &session);
    view.frame(&mut panel, &session);
    view.click(&mut panel, &session, "Save chat");

    let mut restarted = AssistantPanel::new(Some(scratch.path()));
    restarted.project_opened(&doc);
    view.frame(&mut restarted, &session);
    assert!(view.node(SECOND_ANSWER).is_some());
    assert!(view.node(ANSWER).is_none());
    view.click(&mut restarted, &session, "Chat history");
    view.click(&mut restarted, &session, QUESTION);
    assert!(view.node(ANSWER).is_some());
    assert!(view.node(SECOND_ANSWER).is_none());

    // A session switch drops even a ready edit before it reaches the proposal path.
    restarted.mode = Mode::Act;
    restarted.draft.track = session.track_id(0);
    let cancellation = restarted.local.stage_reply(
        Some(Target {
            stamp,
            track: session.track_id(0).unwrap(),
        }),
        None,
        Ok(r#"{"bpm":170,"secret":"raw-model-action"}"#.into()),
    );
    let target = view.node("New chat").unwrap();
    view.events(
        &mut restarted,
        &session,
        vec![egui::Event::AccessKitActionRequest(ActionRequest {
            target,
            action: Action::Click,
            data: None,
        })],
    );
    assert!(cancellation.is_cancelled());
    assert!(restarted.proposal.is_none());
    assert!(restarted.mode == Mode::Ask);
    assert_eq!(session.stamp(), stamp);
    assert!(!session.can_undo());
    let bytes = fs::read_to_string(&file).unwrap();
    assert!(!bytes.contains("raw-model-action"));

    restarted.project_opened(&doc);
    view.frame(&mut restarted, &session);
    view.click(&mut restarted, &session, "Remove chat");
    view.click(&mut restarted, &session, "Cancel removal");
    assert!(view.node(SECOND_ANSWER).is_some());
    view.click(&mut restarted, &session, "Remove chat");
    view.click(&mut restarted, &session, "Remove saved chat");
    assert!(view.node(ANSWER).is_some());
    let mut latest = AssistantPanel::new(Some(scratch.path()));
    latest.project_opened(&doc);
    view.frame(&mut latest, &session);
    assert!(view.node(ANSWER).is_some());
    assert!(!fs::read_to_string(&file).unwrap().contains(SECOND_ANSWER));
}

#[test]
fn first_save_keeps_opted_in_chat_but_save_as_and_same_uid_copy_are_isolated() {
    let scratch = tempfile::tempdir().unwrap();
    let draft = ProjectDocument::new();
    let original = project(scratch.path(), "Original");
    let copy = project(scratch.path(), "Copy");
    let mut history = History::new(Some(scratch.path()));
    history.open_project(&draft);
    history
        .record(Turn::message(QUESTION.into(), ANSWER.into()))
        .unwrap();
    history.save_chat();
    let file = history.file_for(&original).unwrap();
    assert!(!file.exists());

    history.project_saved(&draft, &original);
    assert!(file.exists());
    assert_eq!(history.draft.turns[0].answer, ANSWER);
    history.project_saved(&original, &copy);
    assert!(history.draft.turns.is_empty());
    let mut fresh = History::new(Some(scratch.path()));
    fresh.open_project(&copy);
    assert!(fresh.draft.turns.is_empty());
    fresh.open_project(&original);
    assert_eq!(fresh.draft.turns[0].answer, ANSWER);
}

#[test]
fn untrusted_and_stale_chat_snapshots_cannot_replace_saved_history() {
    let scratch = tempfile::tempdir().unwrap();
    let doc = project(scratch.path(), "Original");
    let mut writer = History::new(Some(scratch.path()));
    writer.open_project(&doc);
    let file = writer.file_for(&doc).unwrap();
    let mut stale = History::new(Some(scratch.path()));
    stale.open_project(&doc);

    writer
        .record(Turn::message(QUESTION.into(), ANSWER.into()))
        .unwrap();
    writer.save_chat();
    let original = fs::read(&file).unwrap();
    stale
        .record(Turn::message(SECOND_QUESTION.into(), SECOND_ANSWER.into()))
        .unwrap();
    stale.save_chat();
    assert_eq!(fs::read(&file).unwrap(), original);

    for contents in [
        br#"{"version":2,"chats":[]}"#.to_vec(),
        br#"{"version":1,"chats":[{"turns":[{"question":"Hi","answer":"Hello","command":"apply"}]}]}"#.to_vec(),
        vec![b' '; MAX_BYTES + 1],
    ] {
        fs::write(&file, &contents).unwrap();
        writer.open_project(&doc);
        assert!(writer.draft.turns.is_empty());
        assert!(writer.unavailable);
        writer.record(Turn::message(QUESTION.into(),ANSWER.into() )).unwrap();
        writer.save_chat();
        assert_eq!(fs::read(&file).unwrap(), contents);
    }
}

fn key(key: egui::Key) -> egui::Event {
    egui::Event::Key {
        key,
        physical_key: None,
        pressed: true,
        repeat: false,
        modifiers: egui::Modifiers::NONE,
    }
}

#[test]
fn keyboard_rename_preserves_unsaved_turn_and_cancelled_switch() {
    let scratch = tempfile::tempdir().unwrap();
    let doc = project(scratch.path(), "Named");
    let session = ProjectSession::new(doc.clone());
    let mut panel = AssistantPanel::new(Some(scratch.path()));
    panel.project_opened(&doc);
    panel
        .local
        .stage_reply(None, Some(QUESTION), Ok(ANSWER.into()));
    let mut view = View::new();
    view.frame(&mut panel, &session);
    view.frame(&mut panel, &session);
    view.click(&mut panel, &session, "Save chat");

    panel
        .local
        .stage_reply(None, Some(SECOND_QUESTION), Ok(SECOND_ANSWER.into()));
    view.frame(&mut panel, &session);
    view.frame(&mut panel, &session);
    view.click(&mut panel, &session, "Rename chat");
    view.events(
        &mut panel,
        &session,
        vec![
            egui::Event::Text("  Tempo   notes  ".into()),
            key(egui::Key::Enter),
        ],
    );
    view.frame(&mut panel, &session);
    assert!(view.node("Tempo notes").is_some());
    assert!(view.node(SECOND_ANSWER).is_some());

    let mut latest = AssistantPanel::new(Some(scratch.path()));
    latest.project_opened(&doc);
    view.frame(&mut latest, &session);
    assert!(view.node("Tempo notes").is_some());
    assert!(view.node(ANSWER).is_some());
    assert!(view.node(SECOND_ANSWER).is_none());

    view.frame(&mut panel, &session);
    view.click(&mut panel, &session, "Rename chat");
    view.events(
        &mut panel,
        &session,
        vec![
            egui::Event::Text("Dropped title".into()),
            key(egui::Key::Escape),
        ],
    );
    view.frame(&mut panel, &session);
    assert!(view.node("Tempo notes").is_some());
    assert!(view.node(SECOND_ANSWER).is_some());
    view.click(&mut panel, &session, "New chat");
    view.click(&mut panel, &session, "Keep editing");
    assert!(view.node(SECOND_ANSWER).is_some());
    view.click(&mut panel, &session, "New chat");
    view.click(&mut panel, &session, "Discard unsaved messages");
    assert!(view.node(ANSWER).is_none());
    assert!(view.node(SECOND_ANSWER).is_none());
    view.click(&mut panel, &session, "Chat history");
    view.click(&mut panel, &session, "Tempo notes");
    assert!(view.node(ANSWER).is_some());
    assert!(view.node(SECOND_ANSWER).is_none());
}

#[test]
fn desktop_first_save_and_legacy_uid_upgrade_keep_only_the_opted_in_snapshot() {
    let scratch = tempfile::tempdir().unwrap();
    let state = scratch.path().join("state");
    let root = scratch.path().join("First.nota");
    let ctx = egui::Context::default();
    crate::theme::install_offscreen(&ctx, false);
    let mut app = crate::Desktop::empty(Some(&state), vec![]);
    app.replace(crate::project_template::new(), &ctx);
    app.assistant
        .history
        .record(Turn::message(QUESTION.into(), ANSWER.into()))
        .unwrap();
    app.assistant.history.save_chat();
    app.assistant
        .history
        .record(Turn::message(SECOND_QUESTION.into(), SECOND_ANSWER.into()))
        .unwrap();
    assert!(app.save_to(&ctx, &root, false));
    let first = ProjectDocument::open(&root).unwrap();
    assert!(first.manifest()["uid"].is_string());
    assert_eq!(app.assistant.history.draft.turns.len(), 2);
    let mut readback = History::new(Some(&state));
    readback.open_project(&first);
    assert_eq!(readback.draft.turns.len(), 1);
    assert_eq!(readback.draft.turns[0].answer, ANSWER);

    let legacy_path = scratch.path().join("Legacy.nota");
    fs::create_dir(&legacy_path).unwrap();
    fs::write(
        legacy_path.join("project.json"),
        br#"{"formatVersion":39,"transport":{"bpm":120},"tracks":[]}"#,
    )
    .unwrap();
    let legacy = ProjectDocument::open(&legacy_path).unwrap();
    app.replace(legacy.clone(), &ctx);
    app.assistant
        .history
        .record(Turn::message(QUESTION.into(), ANSWER.into()))
        .unwrap();
    app.assistant.history.save_chat();
    let old_file = app.assistant.history.file_for(&legacy).unwrap();
    assert!(old_file.exists());

    let mut manifest = legacy.manifest().clone();
    manifest["uid"] = json!(UID);
    fs::write(legacy_path.join("project.json"), manifest.to_string()).unwrap();
    let modern = ProjectDocument::open(&legacy_path).unwrap();
    let new_file = app.assistant.history.file_for(&modern).unwrap();
    assert_ne!(old_file, new_file);
    app.assistant.project_saved(&legacy, &modern);
    assert!(!old_file.exists());
    readback.open_project(&modern);
    assert_eq!(readback.draft.turns[0].answer, ANSWER);
}

#[cfg(unix)]
#[test]
fn redirected_chat_directory_is_rejected_before_loading_or_saving() {
    use std::os::unix::fs::symlink;
    for redirect_parent in [true, false] {
        let scratch = tempfile::tempdir().unwrap();
        let state = scratch.path().join("state");
        let away = scratch.path().join("away");
        fs::create_dir(&state).unwrap();
        fs::create_dir(&away).unwrap();
        let doc = project(scratch.path(), "Redirected");
        let mut reader = History::new(Some(&state));
        reader.open_project(&doc);
        reader
            .record(Turn::message(QUESTION.into(), ANSWER.into()))
            .unwrap();
        let assistant = state.join("assistant");
        let leaf = if redirect_parent {
            symlink(&away, &assistant).unwrap();
            &away
        } else {
            fs::create_dir(&assistant).unwrap();
            symlink(&away, assistant.join("chats")).unwrap();
            &away
        };
        reader.save_chat();
        assert_eq!(fs::read_dir(leaf).unwrap().count(), 0);
        assert_eq!(reader.draft.turns[0].answer, ANSWER);

        let chat_file = reader.file_for(&doc).unwrap();
        if redirect_parent {
            fs::create_dir(away.join("chats")).unwrap();
        }
        fs::write(
            &chat_file,
            r#"{"version":1,"chats":[{"turns":[{"question":"Hi","answer":"Hello"}]}]}"#,
        )
        .unwrap();
        reader.open_project(&doc);
        assert!(reader.unavailable);
        assert!(reader.draft.turns.is_empty());
    }
}

#[test]
fn oversized_saved_transcript_and_stale_title_do_not_replace_disk_state() {
    let scratch = tempfile::tempdir().unwrap();
    let doc = project(scratch.path(), "Bounds");
    let mut writer = History::new(Some(scratch.path()));
    writer.open_project(&doc);
    writer
        .record(Turn::message(QUESTION.into(), ANSWER.into()))
        .unwrap();
    writer.save_chat();

    let mut stale = History::new(Some(scratch.path()));
    stale.open_project(&doc);
    let long = "日".repeat(TITLE_LENGTH + 20);
    assert!(writer.rename_chat(&long));
    assert_eq!(
        writer.draft.title(),
        format!("{}…", "日".repeat(TITLE_LENGTH - 1))
    );
    assert!(!stale.rename_chat("stale title replacement"));

    let file = writer.file_for(&doc).unwrap();
    let bytes = fs::read(&file).unwrap();
    let mut oversized = Saved::default();
    oversized.chats.resize(
        MAX_CHATS,
        Chat {
            title: None,
            turns: vec![Turn::message(QUESTION.into(), "x".repeat(MAX_ANSWER)); 8],
        },
    );
    assert!(oversized.valid());
    assert!(!writer.change(oversized));
    assert_eq!(fs::read(&file).unwrap(), bytes);
}

#[test]
fn tool_history_keeps_details_open_across_completion_and_reopens_inert() {
    let scratch = tempfile::tempdir().unwrap();
    let doc = project(scratch.path(), "Calls");
    let session = ProjectSession::new(doc.clone());
    let mut panel = AssistantPanel::new(Some(scratch.path()));
    panel.project_opened(&doc);
    let mut view = View::new();
    let mut turn = Turn::tool(
        QUESTION.into(),
        "search_skills".into(),
        json!({"query":"tempo"}),
        true,
    );
    assert!(panel.history.record(turn.clone()).is_err());
    let frame = |view: &mut View, turn: &Turn, events| {
        view.output = Some(view.ctx.run(
            egui::RawInput {
                events,
                ..Default::default()
            },
            |ctx| {
                egui::CentralPanel::default()
                    .show(ctx, |ui| panel.history.show_transcript(ui, Some(turn)));
            },
        ));
    };
    frame(&mut view, &turn, vec![]);
    assert!(view.node("Running").is_some());
    assert!(view.node("Arguments").is_none());
    let target = view.node("Search skills").unwrap();
    frame(
        &mut view,
        &turn,
        vec![egui::Event::AccessKitActionRequest(ActionRequest {
            target,
            action: Action::Click,
            data: None,
        })],
    );
    frame(&mut view, &turn, vec![]);
    assert!(view.node("Arguments").is_some());
    turn.finish_tool(Ok(json!({"count":2})), 42);
    panel.history.record(turn).unwrap();
    view.frame(&mut panel, &session);
    assert!(view.node("Running").is_none());
    assert!(view.node("42 ms").is_some());
    assert!(view.node("Result").is_some());
    let target = view.node("Copy tool call").unwrap();
    view.events(
        &mut panel,
        &session,
        vec![egui::Event::AccessKitActionRequest(ActionRequest {
            target,
            action: Action::Click,
            data: None,
        })],
    );
    assert!(view.output.as_ref().unwrap().platform_output.commands.iter().any(|command|
        matches!(command,egui::OutputCommand::CopyText(text) if text.contains("search_skills") && text.contains("\"count\": 2") && text.contains("\"query\": \"tempo\""))));
    view.click(&mut panel, &session, "Search skills");
    assert!(view.node("Result").is_none());
    let mut failed = Turn::tool(
        "Rename".into(),
        "rename_track".into(),
        json!({"name":"A"}),
        false,
    );
    failed.finish_tool(Err("Project changed".into()), 11);
    panel.history.record(failed).unwrap();
    panel.history.save_chat();
    panel.project_opened(&doc);
    view.frame(&mut panel, &session);
    assert!(view.node("Project changed").is_some());
    view.click(&mut panel, &session, "Rename track");
    assert!(view.node("Error").is_some());
    assert!(view.node("Result").is_none());
    assert!(!session.can_undo());
}

#[test]
fn tool_transcript_fades_in_rotates_and_stops_after_completion() {
    let ctx = egui::Context::default();
    crate::theme::install_offscreen(&ctx, false);
    let mut history = History::default();
    let mut turn = Turn::tool(
        "Find EQ".into(),
        "search_skills".into(),
        json!({"query":"eq"}),
        true,
    );
    let draw = |history: &History, running: Option<&Turn>, time| {
        ctx.run(
            egui::RawInput {
                time: Some(time),
                ..Default::default()
            },
            |ctx| {
                egui::CentralPanel::default().show(ctx, |ui| history.show_transcript(ui, running));
            },
        )
    };
    let title = |frame: &egui::FullOutput| {
        frame
            .shapes
            .iter()
            .find_map(|shape| match &shape.shape {
                egui::Shape::Text(t) if t.galley.text() == "Search skills" => {
                    Some((t.pos.y, t.fallback_color.a()))
                }
                _ => None,
            })
            .expect("tool title")
    };
    let spinner = |frame: &egui::FullOutput| {
        frame.shapes.iter().find_map(|shape| match &shape.shape {
            egui::Shape::Path(path) if !path.closed && path.points.len() > 2 => {
                Some(path.points.clone())
            }
            _ => None,
        })
    };
    draw(&history, Some(&turn), 1.0);
    let entering = title(&draw(&history, Some(&turn), 1.04));
    let shown = draw(&history, Some(&turn), 1.25);
    let visible = title(&shown);
    assert!(
        entering.0 > visible.0 && entering.1 < visible.1,
        "{entering:?} {visible:?}"
    );
    let arc = spinner(&shown).expect("running step draws a spinner");
    let later = draw(&history, Some(&turn), 1.40);
    assert_ne!(arc, spinner(&later).unwrap());
    turn.finish_tool(Ok(json!({})), 400);
    history.record(turn).unwrap();
    let done = draw(&history, None, 1.45);
    assert!(spinner(&done).is_none());
    let settled = draw(&history, None, 1.8);
    assert!(settled.shapes.iter().any(|shape| matches!(
        &shape.shape, egui::Shape::Text(text) if text.galley.text() == "400 ms"
    )));
}

#[test]
fn f2024_search_history_keeps_three_citations_per_question_and_saves_only_on_request() {
    let scratch = tempfile::tempdir().unwrap();
    let doc = project(scratch.path(), "Search");
    let session = ProjectSession::new(doc.clone());
    let mut panel = AssistantPanel::new(Some(scratch.path()));
    panel.project_opened(&doc);
    let mut view = View::new();
    view.frame(&mut panel, &session);
    for query in ["tempo metronome", "write a few notes"] {
        panel.search = query.into();
        assert!(!panel.dispatch(super::super::AssistantAction::Search, None, false));
        let hits = panel.search_results.as_ref().unwrap();
        assert!(!hits.is_empty());
        let turn = panel.history.draft.turns.last().unwrap();
        assert_eq!(turn.question, query);
        for hit in hits.iter().take(3) {
            assert!(turn.answer.contains(hit.title));
        }
    }
    assert_eq!(panel.history.draft.turns.len(), 2);
    assert!(!panel.history.file_for(&doc).unwrap().exists());
    view.click(&mut panel, &session, "Save chat");
    view.click(&mut panel, &session, "New chat");
    assert!(panel.search_results.is_none() && panel.search.is_empty());
    let mut reopened = AssistantPanel::new(Some(scratch.path()));
    reopened.project_opened(&doc);
    assert_eq!(reopened.history.draft.turns.len(), 2);
    assert_eq!(reopened.history.draft.turns[0].question, "tempo metronome");
    assert!(!session.can_undo());
}

#[cfg(unix)]
#[test]
fn a_finished_chat_save_releases_the_folder_while_another_process_inherits_it() {
    let scratch = tempfile::tempdir().unwrap();
    let lock = lock_for(scratch.path()).unwrap();
    let _inherited = lock.try_clone().unwrap();
    assert!(lock_for(scratch.path()).is_err());
    drop(lock);
    lock_for(scratch.path()).unwrap();
}
