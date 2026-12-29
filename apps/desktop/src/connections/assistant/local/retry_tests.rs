// SPDX-License-Identifier: AGPL-3.0-only

use std::{
    io::{BufRead, BufReader, Read, Write},
    net::{TcpListener, TcpStream},
    thread,
    time::{Duration, Instant},
};

use egui::accesskit::{Action, ActionRequest, Node, NodeId};
use ndms_project::ProjectDocument;
use serde_json::json;

use super::super::{AssistantAction, AssistantPanel};
use super::*;

const QUESTION: &str = "How do I change the tempo?";
const FAILURE: &str = "The model could not answer. Retry or search the manual in Ask.";
const REPLY: &str = r#"{"bpm":170}"#;
const DEADLINE: Duration = Duration::from_secs(5);

#[test]
fn explicit_model_discovery_lists_metadata_and_discards_stale_responses() {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    listener.set_nonblocking(true).unwrap();
    let address = listener.local_addr().unwrap().to_string();
    let mut panel = LocalPanel {
        address: address.clone(),
        ..Default::default()
    };
    let ctx = egui::Context::default();
    crate::theme::install_offscreen(&ctx, false);
    ctx.enable_accesskit();
    ctx.style_mut(|style| style.animation_time = 0.0);
    let frame = |panel: &mut LocalPanel, events| {
        ctx.run(
            egui::RawInput {
                events,
                screen_rect: Some(egui::Rect::from_min_size(
                    egui::Pos2::ZERO,
                    egui::vec2(360.0, 640.0),
                )),
                ..Default::default()
            },
            |ctx| {
                egui::CentralPanel::default().show(ctx, |ui| {
                    assert!(
                        panel
                            .show(ui, Mode::Ask, None, false, Access::default())
                            .is_none()
                    );
                });
            },
        )
    };
    let initial = frame(&mut panel, vec![]);
    let settings = frame(
        &mut panel,
        vec![activate(&initial, "Assistant model", Action::Click)],
    );
    assert_no_request(&listener);
    frame(
        &mut panel,
        vec![activate(&settings, "List models", Action::Click)],
    );
    reply_to_list_request(&listener, r#"{"data":[]}"#);
    let empty = wait_for(
        &mut |events| frame(&mut panel, events),
        "No models found. Load a model in your server, then list models again.",
    );
    frame(
        &mut panel,
        vec![activate(&empty, "List models", Action::Click)],
    );
    let metadata = "Size 4.0 GiB · Quantization Q4_K_M · Context 32768 tokens";
    let unknown = "Size unknown · Quantization unknown · Context unknown";
    reply_to_list_request(
        &listener,
        r#"{"data":[{"id":"fixture","size_bytes":4294967296,"quantization":"Q4_K_M",
                     "max_context_length":32768},
                    {"id":"named-only","quantization":"/synthetic/private/path"}]}"#,
    );
    let listed = wait_for(&mut |events| frame(&mut panel, events), "fixture");
    assert!(control(&listed, "named-only").is_some());
    assert!(control(&listed, metadata).is_some());
    assert!(control(&listed, unknown).is_some());
    assert!(!nodes(&listed).iter().any(|(_, node)| {
        node.label()
            .or(node.value())
            .is_some_and(|text| text.contains("/synthetic/private/path"))
    }));
    let chosen = frame(
        &mut panel,
        vec![activate(&listed, "fixture", Action::Click)],
    );
    assert_eq!(panel.name, "fixture");
    assert!(!panel.enabled());
    assert_no_request(&listener);

    frame(
        &mut panel,
        vec![activate(&chosen, "Get model details", Action::Click)],
    );
    let mut unsupported = accept_request(&listener);
    read_list_headers(&mut unsupported, "/api/v0/models");
    write!(
        unsupported,
        "HTTP/1.1 404 Not Found\r\nContent-Length: 23\r\nConnection: close\r\n\r\n/synthetic/private/path"
    )
    .unwrap();
    drop(unsupported);
    let unavailable = wait_for(
        &mut |events| frame(&mut panel, events),
        "Additional model details are unavailable.",
    );
    assert!(control(&unavailable, metadata).is_some());
    assert!(control(&unavailable, unknown).is_some());
    assert_no_request(&listener);

    frame(
        &mut panel,
        vec![activate(&unavailable, "Get model details", Action::Click)],
    );
    let mut rich = accept_request(&listener);
    read_list_headers(&mut rich, "/api/v0/models");
    write_list_response(
        &mut rich,
        r#"{"data":[{"id":"fixture","type":"embeddings","quantization":"NO"},
                  {"id":"fixture","type":"llm","max_context_length":131072,
                   "path":"/synthetic/private/path"},
                  {"id":"named-only","type":"llm","quantization":"F16"}]}"#,
    );
    let updated_metadata = "Size 4.0 GiB · Quantization Q4_K_M · Context 131072 tokens";
    let updated = wait_for(&mut |events| frame(&mut panel, events), updated_metadata);
    assert!(control(&updated, unknown).is_some());
    assert_no_request(&listener);

    let previous_name = panel.name.clone();
    frame(
        &mut panel,
        vec![activate(&updated, "Get model details", Action::Click)],
    );
    let mut stale = accept_request(&listener);
    read_list_headers(&mut stale, "/api/v0/models");
    let pending = frame(&mut panel, vec![]);
    frame(
        &mut panel,
        vec![activate(&pending, "named-only", Action::Click)],
    );
    assert_eq!(panel.name, "named-only");
    write_list_response(
        &mut stale,
        r#"{"data":[{"id":"fixture","type":"llm","max_context_length":1234}]}"#,
    );
    let after_details = wait_for(&mut |events| frame(&mut panel, events), "Get model details");
    assert!(control(&after_details, updated_metadata).is_some());
    assert!(control(&after_details, unknown).is_some());
    assert_no_request(&listener);
    let chosen = frame(
        &mut panel,
        vec![activate(&after_details, &previous_name, Action::Click)],
    );

    let waiting = frame(
        &mut panel,
        vec![activate(&chosen, "List models", Action::Click)],
    );
    let mut in_flight = accept_request(&listener);
    read_list_headers(&mut in_flight, "/v1/models");
    let edited = frame(
        &mut panel,
        vec![
            activate(&waiting, "127.0.0.1:1234", Action::Focus),
            egui::Event::Text("0".into()),
        ],
    );
    assert_ne!(panel.address, address);
    assert!(control(&edited, "Cancel model discovery").is_none());
    write_list_response(
        &mut in_flight,
        r#"{"data":[{"id":"obsolete","quantization":"F16"}]}"#,
    );
    let after = wait_for(&mut |events| frame(&mut panel, events), "List models");
    assert!(control(&after, "obsolete").is_none());
    assert!(control(&after, metadata).is_none());
    assert!(control(&after, "Size unknown · Quantization F16 · Context unknown").is_none());
    assert_eq!(panel.name, "fixture");
    assert!(!panel.enabled());
    assert_no_request(&listener);
}

fn reply_to_list_request(listener: &TcpListener, body: &str) {
    let mut stream = accept_request(listener);
    read_list_headers(&mut stream, "/v1/models");
    write_list_response(&mut stream, body);
}

fn read_list_headers(stream: &mut TcpStream, path: &str) {
    let mut reader = BufReader::new(stream);
    let mut line = String::new();
    reader.read_line(&mut line).unwrap();
    assert_eq!(line.trim_end(), format!("GET {path} HTTP/1.1"));
    loop {
        line.clear();
        assert!(reader.read_line(&mut line).unwrap() > 0);
        if line.trim_end().is_empty() {
            return;
        }
        let (name, _) = line.split_once(':').unwrap();
        assert!(!name.eq_ignore_ascii_case("authorization"));
        assert!(!name.eq_ignore_ascii_case("content-length"));
    }
}

fn write_list_response(stream: &mut TcpStream, body: &str) {
    write!(
        stream,
        "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
        body.len(),
    )
    .unwrap();
}

#[test]
fn a_ready_act_reply_is_discarded_after_the_project_revision_changes() {
    let mut session = ProjectSession::new(
        ProjectDocument::new()
            .with_manifest(json!({
                "formatVersion": 39,
                "transport": {"bpm": 120},
                "tracks": [{"type": 0, "name": "Synthetic", "volume": 0.5}],
            }))
            .unwrap(),
    );
    let track = session.track_id(0).unwrap();
    let stamp = session.stamp();
    let mut panel = LocalPanel {
        enabled: true,
        ..Default::default()
    };
    let request = panel.stage_reply(Some(Target { stamp, track }), None, Ok(REPLY.into()));
    let changed = session
        .apply(stamp, &[ndms_session::Command::SetTempo { bpm: 130.0 }])
        .unwrap();
    let ctx = egui::Context::default();
    let _ = ctx.run(egui::RawInput::default(), |ctx| {
        egui::CentralPanel::default().show(ctx, |ui| {
            let context = Context {
                target: Target {
                    stamp: changed,
                    track,
                },
                session: &session,
            };
            assert!(
                panel
                    .show(ui, Mode::Act, Some(context), false, Access::default())
                    .is_none()
            );
        });
    });
    assert!(request.is_cancelled());
    assert_eq!(session.stamp(), changed);
    assert_eq!(session.document().manifest()["transport"]["bpm"], 130.0);
}

#[test]
fn dropped_approved_connection_preserves_input_for_manual_search_and_explicit_retry() {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    listener.set_nonblocking(true).unwrap();
    let mut panel = AssistantPanel::default();
    panel.local.address = listener.local_addr().unwrap().to_string();
    panel.local.name = "fixture".into();
    let mut session = ProjectSession::new(ProjectDocument::new());
    let stamp = session.stamp();
    let original = session.document().manifest().clone();

    let ctx = egui::Context::default();
    crate::theme::install_offscreen(&ctx, false);
    ctx.enable_accesskit();
    ctx.style_mut(|style| style.animation_time = 0.0);
    let mut frame = |events| {
        ctx.run(
            egui::RawInput {
                events,
                screen_rect: Some(egui::Rect::from_min_size(
                    egui::Pos2::ZERO,
                    egui::vec2(1000.0, 800.0),
                )),
                ..Default::default()
            },
            |ctx| {
                egui::CentralPanel::default().show(ctx, |ui| {
                    if let Some(action) = panel.show(ui, Some(&session), false, None) {
                        assert!(matches!(action, AssistantAction::Search));
                        assert!(!panel.dispatch(action, Some(&mut session), false));
                    }
                });
            },
        )
    };
    let initial = frame(vec![]);
    let open = frame(vec![activate(&initial, "Assistant model", Action::Click)]);
    frame(vec![activate(&open, "Connect", Action::Click)]);
    let enabled = frame(vec![]);
    let typed = frame(vec![
        activate(&enabled, "Your request", Action::Focus),
        egui::Event::Text(QUESTION.into()),
    ]);
    assert_no_request(&listener);
    frame(vec![activate(&typed, "Send request", Action::Click)]);
    drop(read_ask_request(&listener));

    let failed = wait_for(&mut frame, FAILURE);
    assert!(control(&failed, "Your request").unwrap().1.value() == Some(QUESTION));
    assert!(!control(&failed, "Send request").unwrap().1.is_disabled());
    let manual = frame(vec![activate(
        &failed,
        "Search manual with this request",
        Action::Click,
    )]);
    assert!(control(&manual, "Your request").unwrap().1.value() == Some(QUESTION));
    let results = frame(vec![]);
    assert!(control(&results, "Search manual").unwrap().1.value() == Some(QUESTION));
    assert!(
        nodes(&results)
            .iter()
            .any(|(_, node)| { node.value().is_some_and(|value| value.contains("Tempo")) })
    );
    assert_no_request(&listener);

    frame(vec![activate(&results, "Send request", Action::Click)]);
    let mut stream = read_ask_request(&listener);
    let body = json!({"choices": [{"message": {"content": REPLY}}]}).to_string();
    write!(
        stream,
        "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
        body.len(),
        body
    )
    .unwrap();
    let recovered = wait_for(&mut frame, REPLY);
    assert!(control(&recovered, "Your request").unwrap().1.value() == Some(QUESTION));
    assert_no_request(&listener);
    assert_eq!(session.stamp(), stamp);
    assert_eq!(session.document().manifest(), &original);
    assert!(!session.can_undo());
}

#[test]
fn local_ask_previews_focused_script_metadata_before_send() {
    let focus =
        "The user has a JavaScript script open (item ID 00000000-0000-4000-8000-000000000001).";
    let mut panel = LocalPanel {
        address: "127.0.0.1:1".into(),
        name: "fixture".into(),
        question: QUESTION.into(),
        ..Default::default()
    };
    panel.enable();
    let ctx = egui::Context::default();
    crate::theme::install_offscreen(&ctx, false);
    ctx.enable_accesskit();
    ctx.style_mut(|style| style.animation_time = 0.0);
    let mut frame = |events, script_context| {
        ctx.run(
            egui::RawInput {
                events,
                screen_rect: Some(egui::Rect::from_min_size(
                    egui::Pos2::ZERO,
                    egui::vec2(1000.0, 800.0),
                )),
                ..Default::default()
            },
            |ctx| {
                egui::CentralPanel::default().show(ctx, |ui| {
                    assert!(
                        panel
                            .show(
                                ui,
                                Mode::Ask,
                                None,
                                false,
                                Access {
                                    script_context,
                                    ..Default::default()
                                }
                            )
                            .is_none()
                    );
                });
            },
        )
    };
    let initial = frame(vec![], None);
    frame(
        vec![activate(&initial, "Assistant model", Action::Click)],
        Some(focus),
    );
    let shows_focus = |frame: egui::FullOutput| {
        frame.shapes.iter().any(|shape| {
            matches!(&shape.shape, egui::Shape::Text(text) if text.galley.text().contains(focus))
        })
    };
    assert!(shows_focus(frame(vec![], Some(focus))));
    assert!(!shows_focus(frame(vec![], None)));
    assert!(panel.pending.is_none());
    assert_eq!(panel.question, QUESTION);
}

#[test]
fn local_model_conversations_and_diagnostics_stay_out_of_saved_settings() {
    use std::{fs, path::Path};

    struct Storage<'a>(&'a Path);
    impl eframe::Storage for Storage<'_> {
        fn get_string(&self, key: &str) -> Option<String> {
            fs::read_to_string(self.0.join(key)).ok()
        }

        fn set_string(&mut self, key: &str, value: String) {
            fs::write(self.0.join(key), value).unwrap();
        }

        fn flush(&mut self) {}
    }

    const PROMPT: &str = "ndms_p27_prompt_74291";
    const PRIVATE_PATH: &str = "ndms_p27_private_52179";
    const BEARER: &str = "ndms_p27_dummy_92175";
    const INVALID_EDIT: &str =
        "The model did not return a valid edit. Retry or prepare an edit manually.";

    let scratch = tempfile::tempdir().unwrap();
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    listener.set_nonblocking(true).unwrap();
    let mut app = crate::Desktop::empty(None, vec![]);
    app.assistant.local.address = listener.local_addr().unwrap().to_string();
    app.assistant.local.name = "fixture".into();
    let mut session = ProjectSession::new(
        ProjectDocument::new()
            .with_manifest(json!({
                "formatVersion": 39,
                "transport": {"bpm": 120},
                "tracks": [{"type": 0, "name": "Calibrator", "volume": 0.5}],
            }))
            .unwrap(),
    );
    let stamp = session.stamp();
    app.assistant.draft.track = session.track_id(0);

    let ctx = egui::Context::default();
    crate::theme::install_offscreen(&ctx, false);
    ctx.enable_accesskit();
    ctx.style_mut(|style| style.animation_time = 0.0);
    let mut frame = |app: &mut crate::Desktop, events| {
        ctx.run(
            egui::RawInput {
                events,
                screen_rect: Some(egui::Rect::from_min_size(
                    egui::Pos2::ZERO,
                    egui::vec2(1000.0, 800.0),
                )),
                ..Default::default()
            },
            |ctx| {
                egui::CentralPanel::default().show(ctx, |ui| {
                    if let Some(action) = app.assistant.show(ui, Some(&session), false, None) {
                        app.assistant.dispatch(action, Some(&mut session), false);
                    }
                });
            },
        )
    };
    let save = |app: &mut crate::Desktop, name: &str| {
        let path = scratch.path().join(name);
        fs::create_dir(&path).unwrap();
        let mut storage = Storage(&path);
        // Native eframe saves widget memory before calling App::save.
        ctx.memory(|mem| eframe::set_value(&mut storage, "egui", mem));
        eframe::App::save(app, &mut storage);
        assert!(path.join("preferences").is_file() && path.join("egui").is_file());
        for entry in fs::read_dir(path).unwrap() {
            let value = fs::read_to_string(entry.unwrap().path()).unwrap();
            for (index, marker) in [PROMPT, PRIVATE_PATH, BEARER].into_iter().enumerate() {
                assert!(
                    !value.contains(marker),
                    "privacy marker {index} in settings"
                );
            }
        }
    };

    let initial = frame(&mut app, vec![]);
    let open = frame(
        &mut app,
        vec![activate(&initial, "Assistant model", Action::Click)],
    );
    frame(&mut app, vec![activate(&open, "Connect", Action::Click)]);
    let enabled = frame(&mut app, vec![]);
    let mut view = frame(
        &mut app,
        vec![
            activate(&enabled, "Your request", Action::Focus),
            egui::Event::Text(PROMPT.into()),
        ],
    );
    let diagnostic = format!("/synthetic/{PRIVATE_PATH} Bearer {BEARER}");
    let answer = format!("Model reply: {diagnostic}");
    for (name, status, reply, expected) in [
        (
            "ask-denied",
            "401 Unauthorized",
            diagnostic.as_str(),
            "The server did not accept the API key. Disconnect and check the key.",
        ),
        ("ask-ok", "200 OK", &answer, &answer),
        ("act-rejected", "200 OK", &diagnostic, INVALID_EDIT),
        ("act-preview", "200 OK", REPLY, "Review proposed changes"),
    ] {
        if name == "act-rejected" {
            frame(
                &mut app,
                vec![activate(&view, "Act · Project edits", Action::Click)],
            );
        }
        view = frame(&mut app, vec![]);
        frame(
            &mut app,
            vec![activate(&view, "Send request", Action::Click)],
        );
        let (mut stream, body) = read_model_request(&listener);
        let prompt = body["messages"].as_array().unwrap().last().unwrap();
        let prompt = prompt["content"].as_str().unwrap();
        assert!(
            prompt.contains(PROMPT),
            "fixture prompt did not reach the server"
        );
        assert!(!prompt.contains(BEARER) && !prompt.contains(PRIVATE_PATH));
        let body = json!({"choices": [{"message": {"content": reply}}]}).to_string();
        write!(
            stream,
            "HTTP/1.1 {status}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
            body.len(),
        )
        .unwrap();
        drop(stream);
        view = wait_for(&mut |events| frame(&mut app, events), expected);
        if matches!(name, "ask-denied" | "act-rejected") {
            assert!(nodes(&view).iter().all(|(_, node)| {
                [node.label(), node.value()]
                    .into_iter()
                    .flatten()
                    .all(|text| !text.contains(PRIVATE_PATH) && !text.contains(BEARER))
            }));
        }
        save(&mut app, name);
    }
    frame(
        &mut app,
        vec![activate(&view, "Apply as one edit", Action::Click)],
    );
    save(&mut app, "act-applied");
    assert_ne!(session.stamp(), stamp);
    assert_eq!(session.document().manifest()["transport"]["bpm"], 170.0);
    session.undo(session.stamp()).unwrap();
    assert_eq!(session.document().manifest()["transport"]["bpm"], 120.0);
    assert!(!session.can_undo());
}

pub(super) fn nodes(frame: &egui::FullOutput) -> &[(NodeId, Node)] {
    &frame
        .platform_output
        .accesskit_update
        .as_ref()
        .unwrap()
        .nodes
}

pub(super) fn control<'a>(frame: &'a egui::FullOutput, text: &str) -> Option<&'a (NodeId, Node)> {
    nodes(frame).iter().find(|(_, node)| {
        node.placeholder() == Some(text) || node.label().or(node.value()) == Some(text)
    })
}

pub(super) fn activate(frame: &egui::FullOutput, text: &str, action: Action) -> egui::Event {
    egui::Event::AccessKitActionRequest(ActionRequest {
        target: control(frame, text)
            .unwrap_or_else(|| panic!("missing control {text}"))
            .0,
        action,
        data: None,
    })
}

fn wait_for(
    frame: &mut impl FnMut(Vec<egui::Event>) -> egui::FullOutput,
    text: &str,
) -> egui::FullOutput {
    let deadline = Instant::now() + DEADLINE;
    loop {
        let output = frame(vec![]);
        if control(&output, text).is_some() {
            return output;
        }
        assert!(Instant::now() < deadline, "model result did not appear");
        thread::sleep(Duration::from_millis(5));
    }
}

pub(super) fn assert_no_request(listener: &TcpListener) {
    assert!(
        matches!(listener.accept(), Err(error) if error.kind() == std::io::ErrorKind::WouldBlock)
    );
}

fn read_ask_request(listener: &TcpListener) -> TcpStream {
    let (stream, body) = read_model_request(listener);
    let hits = search_manual_in_language(QUESTION, "en", 4, &Cancellation::default()).unwrap();
    let instructions = Grounding::new(&hits).instructions(None);
    assert!(
        body == json!({
            "model": "fixture",
            "messages": [
                {"role": "system", "content": instructions},
                {"role": "user", "content": QUESTION},
            ],
            "temperature": 0.2,
            "stream": true,
        }),
        "the request included unexpected data"
    );
    stream
}

pub(super) fn accept_request(listener: &TcpListener) -> TcpStream {
    let deadline = Instant::now() + DEADLINE;
    let stream = loop {
        match listener.accept() {
            Ok((stream, _)) => break stream,
            Err(error) if error.kind() == std::io::ErrorKind::WouldBlock => {
                assert!(Instant::now() < deadline, "model request did not arrive");
                thread::sleep(Duration::from_millis(5));
            }
            Err(error) => panic!("synthetic listener failed: {error}"),
        }
    };
    stream.set_nonblocking(false).unwrap();
    stream.set_read_timeout(Some(DEADLINE)).unwrap();
    stream.set_write_timeout(Some(DEADLINE)).unwrap();
    stream
}

pub(super) fn read_model_request(listener: &TcpListener) -> (TcpStream, serde_json::Value) {
    let mut stream = accept_request(listener);
    let mut reader = BufReader::new(&mut stream);
    let mut line = String::new();
    reader.read_line(&mut line).unwrap();
    assert_eq!(line.trim_end(), "POST /v1/chat/completions HTTP/1.1");
    let mut length = None;
    loop {
        line.clear();
        assert!(reader.read_line(&mut line).unwrap() > 0);
        if line.trim_end().is_empty() {
            break;
        }
        let (name, value) = line.split_once(':').unwrap();
        assert!(!name.eq_ignore_ascii_case("authorization"));
        if name.eq_ignore_ascii_case("content-length") {
            length = Some(value.trim().parse::<usize>().unwrap());
        }
    }
    let mut body = vec![0; length.unwrap()];
    reader.read_exact(&mut body).unwrap();
    (stream, serde_json::from_slice(&body).unwrap())
}

#[test]
fn opted_in_tool_reply_runs_only_after_review_and_never_sends_the_result() {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    listener.set_nonblocking(true).unwrap();
    let mut panel = AssistantPanel::default();
    panel.local.address = listener.local_addr().unwrap().to_string();
    panel.local.name = "fixture".into();
    let mut session = ProjectSession::new(ProjectDocument::new());
    let stamp = session.stamp();
    let ctx = egui::Context::default();
    crate::theme::install_offscreen(&ctx, false);
    ctx.enable_accesskit();
    ctx.style_mut(|s| s.animation_time = 0.);
    let scripts = crate::scripting::ScriptPanel::default();
    let mut frame = |events| {
        ctx.run(
            egui::RawInput {
                events,
                screen_rect: Some(egui::Rect::from_min_size(
                    egui::Pos2::ZERO,
                    egui::vec2(840., 1200.),
                )),
                ..Default::default()
            },
            |ctx| {
                egui::CentralPanel::default().show(ctx, |ui| {
                    if let Some(action) = panel.show(ui, Some(&session), false, None) {
                        assert!(matches!(action, AssistantAction::PollTool));
                        assert!(!panel.poll_tool(
                            &mut session,
                            (&scripts, false),
                            false,
                            Default::default(),
                            None
                        ));
                    }
                });
            },
        )
    };
    let first = frame(vec![]);
    let open = frame(vec![activate(&first, "Assistant model", Action::Click)]);
    frame(vec![activate(&open, "Connect", Action::Click)]);
    let enabled = frame(vec![]);
    let typed = frame(vec![
        activate(&enabled, "Your request", Action::Focus),
        egui::Event::Text("Search skills for filters".into()),
    ]);
    let preview = frame(vec![activate(&typed, "Offer tools", Action::Click)]);
    assert_no_request(&listener);
    frame(vec![activate(&preview, "Send request", Action::Click)]);
    let (mut stream, request) = read_model_request(&listener);
    let prompt = request["tools"].to_string();
    assert!(
        prompt.contains("search_skills")
            && prompt.contains("get_overview")
            && prompt.contains("find_tools")
    );
    assert!(!prompt.contains("set_tempo"));
    let answer = json!({"type":"function","function":{"name":"search_skills","arguments":json!({"deviceKind":0,"deviceFamily":"audio","limit":1}).to_string()}});
    let body = json!({"choices":[{"message":{"content":null,"tool_calls":[answer]}}]}).to_string();
    write!(
        stream,
        "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
        body.len(),
        body
    )
    .unwrap();
    let review = wait_for(&mut frame, "Run tool");
    assert!(control(&review, "Running").is_none());
    frame(vec![activate(&review, "Run tool", Action::Click)]);
    let running = wait_for(&mut frame, "Running");
    assert!(control(&running, "Search skills").is_some());
    let finished = frame(vec![]);
    assert!(control(&finished, "Running").is_none());
    let details = frame(vec![activate(&finished, "Search skills", Action::Click)]);
    assert!(control(&details, "Result").is_some());
    let copy = frame(vec![activate(&details, "Copy tool call", Action::Click)]);
    assert!(
        copy.platform_output
            .commands
            .iter()
            .any(|c| matches!(c,egui::OutputCommand::CopyText(text) if text.contains("nota-eq-8"))),
        "{:?}",
        copy.platform_output.commands
    );
    assert_no_request(&listener);
    assert_eq!(stamp, session.stamp());
}
