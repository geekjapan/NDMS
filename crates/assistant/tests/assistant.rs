// SPDX-License-Identifier: AGPL-3.0-only

use std::{
    io::{BufRead, BufReader, Read, Write},
    net::{SocketAddr, TcpListener, TcpStream},
    sync::mpsc,
    thread,
};

use ndms_assistant::{
    AssistantError, Cancellation, ChatModel, Decision, Mode, ModelAddress, ModelInfo,
    ModelProtocol, ModelServer, act_prompt, preview_model_act, propose_act, search_manual,
};
use ndms_project::ProjectDocument;
use ndms_session::{Command, ProjectSession, SessionError};
use serde_json::{Value, json};

fn fixture() -> ProjectSession {
    let project = ProjectDocument::new()
        .with_manifest(json!({
            "formatVersion": 39, "app": "Nota", "transport": {"bpm": 120},
            "tracks": [{"type": 0, "name": "Impulse", "volume": 0.5, "pan": 0}]
        }))
        .unwrap();
    ProjectSession::new(project)
}

#[test]
fn offline_manual_returns_grounded_references_and_enforces_limits() {
    let cancel = Cancellation::default();
    for (question, expected) in [
        ("How do I export the mix to FLAC?", "Export the mix"),
        ("サイドチェインを設定する", "Sidechain routing"),
        ("ワープの設定", "Warp and time-stretch"),
        ("dither", "Dither"),
    ] {
        let hits = search_manual(question, 1, &cancel).unwrap();
        assert_eq!(hits.len(), 1, "{question}");
        assert_eq!(hits[0].title, expected, "{question}");
        assert!(
            hits[0]
                .source
                .contains("ea4778c2d0b1048340542d955fdaec28642636e7/FEATURES.md#L")
        );
        assert!(hits[0].excerpt.starts_with("- **"));
    }
    assert!(
        search_manual("qxzwunbound_982124", 4, &cancel)
            .unwrap()
            .is_empty()
    );
    let built_manual = search_manual("arpeggiator", 6, &cancel).unwrap();
    assert!(
        built_manual
            .iter()
            .any(|hit| hit.source.contains("/nota-docs/devices/midi-effects/arp/"))
    );
    assert!(matches!(
        search_manual(&"a".repeat(513), 3, &cancel),
        Err(AssistantError::Limit(_))
    ));
    assert!(matches!(
        search_manual("warp", 13, &cancel),
        Err(AssistantError::Limit(_))
    ));
    cancel.cancel();
    assert!(matches!(
        search_manual("warp", 3, &cancel),
        Err(AssistantError::Cancelled)
    ));
}

#[test]
fn ask_and_cancel_never_change_project_and_confirm_undoes_as_one() {
    let cancel = Cancellation::default();
    let mut session = fixture();
    let stamp = session.stamp();
    let track = session.track_id(0).unwrap();
    let commands = [
        Command::SetTempo { bpm: 126.0 },
        Command::SetVolume { track, value: 0.7 },
    ];
    let original = session.document().manifest().clone();
    assert!(matches!(
        propose_act(Mode::Ask, &session, stamp, &commands, &cancel),
        Err(AssistantError::ReadOnly)
    ));
    let pending = propose_act(Mode::Act, &session, stamp, &commands, &cancel).unwrap();
    assert_eq!(pending.commands(), &commands);
    assert_eq!(pending.stamp(), stamp);
    assert_eq!(
        pending
            .resolve(&mut session, Decision::Cancel, &cancel)
            .unwrap(),
        None
    );
    assert_eq!(session.stamp(), stamp);
    assert_eq!(session.document().manifest(), &original);
    assert!(!session.can_undo());

    let pending = propose_act(Mode::Act, &session, stamp, &commands, &cancel).unwrap();
    let applied = pending
        .resolve(&mut session, Decision::Confirm, &cancel)
        .unwrap()
        .unwrap();
    assert_eq!(applied.revision, stamp.revision + 1);
    assert_eq!(session.document().manifest()["transport"]["bpm"], 126.0);
    assert_eq!(session.document().manifest()["tracks"][0]["volume"], 0.7);
    session.undo(applied).unwrap();
    assert!(!session.can_undo());
    assert_eq!(session.document().manifest(), &original);
}

#[test]
fn act_rejects_disallowed_unbounded_cancelled_and_stale_proposals() {
    let cancel = Cancellation::default();
    let mut session = fixture();
    let stamp = session.stamp();
    let track = session.track_id(0).unwrap();
    let checked = |commands: &[Command]| propose_act(Mode::Act, &session, stamp, commands, &cancel);
    assert!(matches!(
        checked(&[Command::DeleteTrack { track }]),
        Err(AssistantError::DisallowedEdit)
    ));
    assert!(matches!(
        checked(&[Command::RenameTrack {
            track,
            name: "large".repeat(100)
        }]),
        Err(AssistantError::Limit(_))
    ));
    assert!(matches!(
        checked(&vec![Command::SetTempo { bpm: 125.0 }; 17]),
        Err(AssistantError::Limit(_))
    ));
    assert!(matches!(
        checked(&[Command::SetTempo { bpm: f64::NAN }]),
        Err(AssistantError::Session(_))
    ));
    let pending = checked(&[Command::SetTempo { bpm: 130.0 }]).unwrap();
    let another = checked(&[Command::SetTempo { bpm: 131.0 }]).unwrap();
    let wrong_generation = checked(&[Command::SetTempo { bpm: 132.0 }]).unwrap();
    let stale = checked(&[Command::SetTempo { bpm: 133.0 }]).unwrap();
    let mut second = fixture();
    assert!(matches!(
        wrong_generation.resolve(&mut second, Decision::Confirm, &cancel),
        Err(AssistantError::Session(SessionError::Stale { .. }))
    ));
    assert!(!second.can_undo());
    cancel.cancel();
    assert!(matches!(
        pending.resolve(&mut session, Decision::Confirm, &cancel),
        Err(AssistantError::Cancelled)
    ));
    assert_eq!(session.stamp(), stamp);
    let fresh = Cancellation::default();
    another
        .resolve(&mut session, Decision::Confirm, &fresh)
        .unwrap();
    assert!(matches!(
        stale.resolve(&mut session, Decision::Confirm, &fresh),
        Err(AssistantError::Session(SessionError::Stale { .. }))
    ));
    assert_eq!(session.document().manifest()["transport"]["bpm"], 131.0);
    let private = "synthetic-private-sample-path";
    let error = AssistantError::from(SessionError::Project(
        ndms_project::ProjectError::MissingSample(private.into()),
    ));
    assert!(matches!(error, AssistantError::ProjectValidation));
    assert!(!format!("{error:?}: {error}").contains(private));
}

fn server(protocol: ModelProtocol, address: SocketAddr) -> Result<ModelServer, AssistantError> {
    let address = ModelAddress::parse(&address.to_string(), protocol)?;
    ModelServer::new(protocol, address, None, false)
}

fn model(protocol: ModelProtocol, address: SocketAddr) -> ChatModel {
    server(protocol, address).unwrap().model("fixture").unwrap()
}

fn names(
    protocol: ModelProtocol,
    address: SocketAddr,
    cancel: &Cancellation,
) -> Result<Vec<String>, AssistantError> {
    let models = server(protocol, address)?.discover(cancel)?;
    Ok(models.into_iter().map(|model| model.name).collect())
}

fn describe(
    protocol: ModelProtocol,
    address: SocketAddr,
    name: &str,
    cancel: &Cancellation,
) -> Result<ModelInfo, AssistantError> {
    server(protocol, address)?.describe(name, cancel)
}

fn read_request(stream: &mut TcpStream) -> Value {
    read_request_at(stream, "/api/chat")
}

fn read_request_at(stream: &mut TcpStream, path: &str) -> Value {
    let mut reader = BufReader::new(stream);
    let mut line = String::new();
    reader.read_line(&mut line).unwrap();
    assert_eq!(line.trim(), format!("POST {path} HTTP/1.1"));
    let mut length = 0;
    loop {
        line.clear();
        assert!(reader.read_line(&mut line).unwrap() > 0);
        if line.trim().is_empty() {
            break;
        }
        let (name, value) = line.split_once(':').unwrap();
        assert!(!name.eq_ignore_ascii_case("authorization"));
        if name.eq_ignore_ascii_case("content-length") {
            length = value.trim().parse().unwrap();
        }
    }
    let mut bytes = vec![0; length];
    reader.read_exact(&mut bytes).unwrap();
    serde_json::from_slice(&bytes).unwrap()
}

#[test]
fn discovers_bounded_local_models_without_chat_data() {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let address = listener.local_addr().unwrap();
    let cancelled = Cancellation::default();
    cancelled.cancel();
    assert!(matches!(
        names(ModelProtocol::Ollama, address, &cancelled),
        Err(AssistantError::Cancelled)
    ));
    assert!(matches!(
        names(
            ModelProtocol::OpenAi,
            "192.0.2.1:1".parse().unwrap(),
            &Cancellation::default()
        ),
        Err(AssistantError::NotAllowed)
    ));
    listener.set_nonblocking(true).unwrap();
    assert_eq!(
        listener.accept().unwrap_err().kind(),
        std::io::ErrorKind::WouldBlock
    );
    listener.set_nonblocking(false).unwrap();

    let mut entries = vec![
        json!({"id": "demo"}),
        json!({"id": "demo"}),
        json!({"id": "bad name"}),
    ];
    entries.extend((0..1100).map(|n| json!({"id": format!("model-{n}")})));
    let mock = thread::spawn(move || {
        for (path, body) in [
            ("/v1/models", json!({"data": entries}).to_string()),
            (
                "/api/tags",
                json!({"models": [{"name": "demo:4b"}, {"model": "other"}]}).to_string(),
            ),
            ("/api/tags", json!({"models": []}).to_string()),
            ("/v1/models", " ".repeat(2 * 1024 * 1024 + 1)),
        ] {
            let (mut stream, _) = listener.accept().unwrap();
            read_discovery_request(&mut stream, path);
            write_model_reply(&mut stream, &body);
        }
    });
    let cancel = Cancellation::default();
    let listed = names(ModelProtocol::OpenAi, address, &cancel).unwrap();
    assert_eq!(listed.len(), 1024);
    assert_eq!(listed[0], "demo");
    assert_eq!(listed[1023], "model-1022");
    assert_eq!(
        names(ModelProtocol::Ollama, address, &cancel).unwrap(),
        ["demo:4b", "other"]
    );
    assert!(
        names(ModelProtocol::Ollama, address, &cancel)
            .unwrap()
            .is_empty()
    );
    assert!(matches!(
        names(ModelProtocol::OpenAi, address, &cancel),
        Err(AssistantError::Limit(_))
    ));
    mock.join().unwrap();
}

#[test]
fn explicit_ollama_details_send_only_the_model_name_and_bound_the_response() {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let address = listener.local_addr().unwrap();
    let protocol = ModelProtocol::Ollama;
    let cancelled = Cancellation::default();
    cancelled.cancel();
    assert!(matches!(
        describe(protocol, address, "org/demo:4b", &cancelled),
        Err(AssistantError::Cancelled)
    ));
    let cancel = Cancellation::default();
    assert!(matches!(
        describe(
            protocol,
            "192.0.2.1:1".parse().unwrap(),
            "org/demo:4b",
            &cancel
        ),
        Err(AssistantError::NotAllowed)
    ));
    assert!(matches!(
        describe(
            protocol,
            SocketAddr::from(([127, 0, 0, 1], 0)),
            "org/demo:4b",
            &cancel
        ),
        Err(AssistantError::InvalidAddress)
    ));
    assert!(matches!(
        describe(protocol, address, "invalid model", &cancel),
        Err(AssistantError::InvalidModel)
    ));
    listener.set_nonblocking(true).unwrap();
    assert_eq!(
        listener.accept().unwrap_err().kind(),
        std::io::ErrorKind::WouldBlock
    );
    listener.set_nonblocking(false).unwrap();

    let fixture = thread::spawn(move || {
        for body in [
            json!({
                "details": {"quantization_level": "Q4_K_M"},
                "model_info": {"first.context_length": -1, "llama.context_length": 131072},
                "modelfile": "/synthetic/private/server/model",
                "template": "SYNTHETIC_MODEL_TEMPLATE"
            })
            .to_string(),
            " ".repeat(2 * 1024 * 1024 + 1),
        ] {
            let (mut stream, _) = listener.accept().unwrap();
            stream
                .set_read_timeout(Some(std::time::Duration::from_secs(3)))
                .unwrap();
            assert_eq!(
                read_request_at(&mut stream, "/api/show"),
                json!({"model": "org/demo:4b"})
            );
            write_model_reply(&mut stream, &body);
        }
        listener.set_nonblocking(true).unwrap();
        assert_eq!(
            listener.accept().unwrap_err().kind(),
            std::io::ErrorKind::WouldBlock
        );
    });
    let info = describe(protocol, address, "org/demo:4b", &cancel).unwrap();
    assert_eq!(info.name, "org/demo:4b");
    assert_eq!(info.context_tokens, Some(131_072));
    assert_eq!(info.quantization.as_deref(), Some("Q4_K_M"));
    assert!(info.size_bytes.is_none());
    assert!(matches!(
        describe(protocol, address, "org/demo:4b", &cancel),
        Err(AssistantError::Limit(_))
    ));
    fixture.join().unwrap();
}

#[test]
fn model_discovery_does_not_follow_redirects() {
    let receiver = TcpListener::bind("127.0.0.1:0").unwrap();
    receiver.set_nonblocking(true).unwrap();
    let redirected = receiver.local_addr().unwrap();
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let address = listener.local_addr().unwrap();
    let redirect = thread::spawn(move || {
        for path in ["/v1/models", "/api/v0/models"] {
            let (mut stream, _) = listener.accept().unwrap();
            read_discovery_request(&mut stream, path);
            write!(stream, "HTTP/1.1 302 Found\r\nLocation: http://{redirected}{path}\r\nContent-Length: 0\r\nConnection: close\r\n\r\n").unwrap();
        }
    });
    assert!(matches!(
        names(ModelProtocol::OpenAi, address, &Cancellation::default()),
        Err(AssistantError::ModelUnavailable)
    ));

    assert!(matches!(
        describe(
            ModelProtocol::OpenAi,
            address,
            "fixture",
            &Cancellation::default()
        ),
        Err(AssistantError::ModelUnavailable)
    ));
    redirect.join().unwrap();
    assert_eq!(
        receiver.accept().unwrap_err().kind(),
        std::io::ErrorKind::WouldBlock
    );
}

fn read_discovery_request(stream: &mut TcpStream, path: &str) {
    let timeout = std::time::Duration::from_secs(3);
    stream.set_read_timeout(Some(timeout)).unwrap();
    stream.set_write_timeout(Some(timeout)).unwrap();
    let mut reader = BufReader::new(stream);
    let mut line = String::new();
    reader.read_line(&mut line).unwrap();
    assert_eq!(line.trim_end(), format!("GET {path} HTTP/1.1"));
    loop {
        line.clear();
        assert!(reader.read_line(&mut line).unwrap() > 0);
        if line.trim_end().is_empty() {
            break;
        }
        let (name, _) = line.split_once(':').unwrap();
        assert!(!name.eq_ignore_ascii_case("authorization"));
        assert!(!name.eq_ignore_ascii_case("content-length"));
        assert!(!name.eq_ignore_ascii_case("transfer-encoding"));
    }
}

#[test]
fn opt_in_model_sends_only_the_explicit_prompt_to_a_loopback_mock() {
    assert!(matches!(
        server(ModelProtocol::Ollama, "192.0.2.1:11434".parse().unwrap()),
        Err(AssistantError::NotAllowed)
    ));
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let address = listener.local_addr().unwrap();
    let reply =
        r#"{"message":{"content":"Synthetic reply","tool_calls":[{"name":"delete_track"}]}}"#;
    let server = thread::spawn(move || {
        let (mut stream, _) = listener.accept().unwrap();
        let request = read_request(&mut stream);
        assert_eq!(
            request["messages"],
            json!([{"role": "user", "content": "Synthetic input"}])
        );
        assert_eq!(request["model"], "fixture");
        assert!(request.get("tools").is_none());
        write!(
            stream,
            "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
            reply.len(),
            reply
        )
        .unwrap();
    });
    let model = model(ModelProtocol::Ollama, address);
    let cancel = Cancellation::default();
    assert!(matches!(
        model.reply(&"z".repeat(4097), &cancel),
        Err(AssistantError::Limit(_))
    ));
    assert_eq!(
        model.reply("Synthetic input", &cancel).unwrap(),
        "Synthetic reply"
    );
    server.join().unwrap();
    assert!(matches!(
        model.reply("Synthetic input", &cancel),
        Err(AssistantError::ModelUnavailable)
    ));
    assert!(search_manual("warp", 1, &cancel).is_ok());
}

#[test]
fn cancelled_model_call_returns_before_the_loopback_service_replies() {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let model = model(ModelProtocol::Ollama, listener.local_addr().unwrap());
    let cancel = Cancellation::default();
    let (contacted, until_contacted) = mpsc::channel();
    let (release, hold) = mpsc::channel();
    let service = thread::spawn(move || {
        let (mut stream, _) = listener.accept().unwrap();
        read_request(&mut stream);
        contacted.send(()).unwrap();
        hold.recv_timeout(std::time::Duration::from_secs(3))
            .unwrap();
    });
    let cancelled = cancel.clone();
    let caller = thread::spawn(move || model.reply("Synthetic input", &cancelled));
    until_contacted
        .recv_timeout(std::time::Duration::from_secs(3))
        .unwrap();
    cancel.cancel();
    assert!(matches!(
        caller.join().unwrap(),
        Err(AssistantError::Cancelled)
    ));
    release.send(()).unwrap();
    service.join().unwrap();
}

#[test]
fn rejects_redirect_to_another_loopback_listener() {
    let receiver = TcpListener::bind("127.0.0.1:0").unwrap();
    receiver.set_nonblocking(true).unwrap();
    let redirected: SocketAddr = receiver.local_addr().unwrap();
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let model = model(ModelProtocol::Ollama, listener.local_addr().unwrap());
    let service = thread::spawn(move || {
        let (mut stream, _) = listener.accept().unwrap();
        read_request(&mut stream);
        write!(stream, "HTTP/1.1 307 Temporary Redirect\r\nLocation: http://{redirected}/api/chat\r\nContent-Length: 0\r\nConnection: close\r\n\r\n").unwrap();
    });
    assert!(matches!(
        model.reply("Synthetic input", &Cancellation::default()),
        Err(AssistantError::ModelUnavailable)
    ));
    service.join().unwrap();
    assert_eq!(
        receiver.accept().unwrap_err().kind(),
        std::io::ErrorKind::WouldBlock
    );
}

#[test]
fn model_edits_are_bounded_to_the_selected_track_and_require_confirmation() {
    let mut session = fixture();
    let original = session.document().manifest().clone();
    let first = session.stamp();
    let track = session.track_id(0).unwrap();
    let cancel = Cancellation::default();
    for invalid in [
        r#"{"name":"Replaced","track":44}"#,
        r#"{"code":"return false;"}"#,
        r#"{"path":"/do/not/read"}"#,
        r#"{"name":"one","name":"another"}"#,
        r#"{"name":"unterminated}"#,
        r#"{"mute":"false"}"#,
        r#"{"solo":1}"#,
        r#"{"pan":0,"pan":1}"#,
        r#"{"mute":true,"solo":true}"#,
    ] {
        assert!(matches!(
            preview_model_act(&session, first, track, invalid, &cancel),
            Err(AssistantError::InvalidModelResponse)
        ));
    }
    assert!(matches!(
        preview_model_act(&session, first, track, r#"{"pan":1.01}"#, &cancel),
        Err(AssistantError::Session(SessionError::InvalidEdit(_)))
    ));
    assert!(!session.can_undo());
    let output = "```json\n{\"name\":\"Copper\",\"bpm\":126}\n```";
    let preview = preview_model_act(&session, first, track, output, &cancel).unwrap();
    assert_eq!(preview.commands().len(), 2);
    assert_eq!(
        preview
            .resolve(&mut session, Decision::Cancel, &cancel)
            .unwrap(),
        None
    );
    assert_eq!(session.document().manifest(), &original);
    assert_eq!(session.stamp(), first);
    assert!(!session.can_undo());
    let preview = preview_model_act(&session, first, track, output, &cancel).unwrap();
    let after = preview
        .resolve(&mut session, Decision::Confirm, &cancel)
        .unwrap()
        .unwrap();
    assert_eq!(after.revision, first.revision + 1);
    assert_eq!(session.document().manifest()["tracks"][0]["name"], "Copper");
    session.undo(after).unwrap();
    assert_eq!(session.document().manifest(), &original);
    assert!(!session.can_undo());
}

#[test]
fn model_mix_request_discloses_only_selected_metadata_and_applies_as_one_edit() {
    let project = ProjectDocument::new()
        .with_manifest(json!({
            "formatVersion": 39, "transport": {"bpm": 132},
            "tracks": [
                {"type": 0, "name": "Other fixture track"},
                {"type": 0, "name": "Selected fixture track", "volume": 0.5,
                 "pan": 0.25, "mute": false, "solo": true, "muteBeforeSolo": true}
            ]
        }))
        .unwrap();
    let mut session = ProjectSession::new(project);
    let original = session.document().manifest().clone();
    let stamp = session.stamp();
    let track = session.track_id(1).unwrap();
    let request = "Unsolo and unmute the selected track. Pan it halfway left.";
    let prompt = act_prompt(request, &session, track).unwrap();
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let model = model(ModelProtocol::OpenAi, listener.local_addr().unwrap());

    let disclosed = prompt.clone();
    let server = thread::spawn(move || {
        for reply in ["not a draft", r#"{"solo":false,"mute":false,"pan":-0.5}"#] {
            let (mut stream, _) = listener.accept().unwrap();
            let sent = read_request_at(&mut stream, "/v1/chat/completions");
            assert_eq!(
                sent,
                json!({
                    "model": "fixture", "temperature": 0, "max_tokens": 48, "stream": false,
                    "messages": [{"role": "user", "content": disclosed}]
                })
            );
            let sent_prompt = sent["messages"][0]["content"].as_str().unwrap();
            let (instructions, payload) = sent_prompt.split_once("Current metadata: ").unwrap();
            let (metadata, user_request) = payload.split_once("\nUser request: ").unwrap();
            assert_eq!(
                serde_json::from_str::<Value>(metadata).unwrap(),
                json!({
                    "bpm": 132.0, "name": "Selected fixture track", "volume": 0.5,
                    "pan": 0.25, "mute": false, "solo": true
                })
            );
            assert_eq!(user_request, request);
            assert!(!instructions.contains("Other fixture track"));
            write_model_reply(
                &mut stream,
                &json!({"choices": [{"message": {"content": reply}}]}).to_string(),
            );
        }
    });
    let cancel = Cancellation::default();
    let reply = model.reply(&prompt, &cancel).unwrap();
    assert!(matches!(
        preview_model_act(&session, stamp, track, &reply, &cancel),
        Err(AssistantError::InvalidModelResponse)
    ));
    assert_eq!(session.document().manifest(), &original);
    assert!(!session.can_undo());

    let reply = model.reply(&prompt, &cancel).unwrap();
    server.join().unwrap();
    let preview = preview_model_act(&session, stamp, track, &reply, &cancel).unwrap();
    let after_track = &preview.preview_manifest()["tracks"][1];
    assert_eq!(after_track["pan"], -0.5);
    assert_eq!(after_track["mute"], false);
    assert_eq!(after_track["solo"], false);
    assert_eq!(
        preview.preview_manifest()["tracks"][0],
        original["tracks"][0]
    );
    assert_eq!(session.document().manifest(), &original);
    assert!(!session.can_undo());
    let after = preview
        .resolve(&mut session, Decision::Confirm, &cancel)
        .unwrap()
        .unwrap();
    assert_eq!(after.revision, stamp.revision + 1);
    assert_eq!(session.document().manifest()["tracks"][1]["pan"], -0.5);
    assert_eq!(session.document().manifest()["tracks"][1]["mute"], false);
    assert_eq!(session.document().manifest()["tracks"][1]["solo"], false);
    session.undo(after).unwrap();
    assert_eq!(session.document().manifest(), &original);
    assert!(!session.can_undo());
}

#[test]
fn openai_compatible_only_sends_text_to_the_approved_loopback_address() {
    assert!(matches!(
        server(ModelProtocol::OpenAi, "192.0.2.1:1".parse().unwrap()),
        Err(AssistantError::NotAllowed)
    ));
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let address = listener.local_addr().unwrap();
    let route = model(ModelProtocol::OpenAi, address);
    let cancelled = Cancellation::default();
    cancelled.cancel();
    assert!(matches!(
        route.reply("Synthetic text", &cancelled),
        Err(AssistantError::Cancelled)
    ));
    let oversized = "あ".repeat(1_367);
    assert!(matches!(
        ChatModel::validate_prompt(&oversized),
        Err(AssistantError::Limit(_))
    ));
    assert!(matches!(
        route.reply(&oversized, &Cancellation::default()),
        Err(AssistantError::Limit(_))
    ));
    listener.set_nonblocking(true).unwrap();
    assert_eq!(
        listener.accept().unwrap_err().kind(),
        std::io::ErrorKind::WouldBlock
    );
    listener.set_nonblocking(false).unwrap();

    let server = thread::spawn(move || {
        let (mut stream, _) = listener.accept().unwrap();
        let request = read_request_at(&mut stream, "/v1/chat/completions");
        assert_eq!(
            request,
            json!({
                "model":"fixture","messages":[{"role":"user","content":"Synthetic text"}],
                "max_tokens":48,"temperature":0,"stream":false
            })
        );
        write_model_reply(
            &mut stream,
            r#"{"choices":[{"message":{"content":"Synthetic reply"}}]}"#,
        );
        for reply in [
            r#"{"choices":[{"message":{"content":"Synthetic reply","tool_calls":[{"name":"delete_track"}]}}]}"#,
            r#"{"choices":[{"message":{"content":"Synthetic reply","function_call":{"name":"delete_track"}}}]}"#,
        ] {
            let (mut stream, _) = listener.accept().unwrap();
            read_request_at(&mut stream, "/v1/chat/completions");
            write_model_reply(&mut stream, reply);
        }
    });
    assert_eq!(
        route
            .reply("Synthetic text", &Cancellation::default())
            .unwrap(),
        "Synthetic reply"
    );
    for _ in 0..2 {
        assert!(matches!(
            route.reply("Synthetic text", &Cancellation::default()),
            Err(AssistantError::InvalidModelResponse)
        ));
    }
    server.join().unwrap();
}

fn write_model_reply(stream: &mut TcpStream, reply: &str) {
    write!(
        stream,
        "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
        reply.len(),
        reply
    )
    .unwrap();
}

#[test]
fn explicit_tool_requests_return_every_call_as_the_model_wrote_it() {
    use ndms_assistant::{ModelReply, ToolCall, ToolDescriptor};
    let tool = ToolDescriptor {
        name: "search_skills".into(),
        group: "Skills".into(),
        description: "Search the local registry".into(),
        schema: json!({"type":"object","properties":{"query":{"type":"string"}}}),
        read_only: true,
    };
    for protocol in [ModelProtocol::OpenAi, ModelProtocol::Ollama] {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let model = model(protocol, listener.local_addr().unwrap());
        let expected = tool.function();
        let server = thread::spawn(move || {
            let openai = protocol == ModelProtocol::OpenAi;
            let args = json!({"query":"filter"});
            let call = json!({"type":"function","function":{"name":"search_skills","arguments":if openai {json!(args.to_string())} else {args}}});
            for calls in [
                json!([call]),
                json!([call, call]),
                json!([{"function":{"name":"undo","arguments":{}}}]),
                json!([{"function":{"name":"search_skills","arguments":"[]"}}]),
            ] {
                let (mut stream, _) = listener.accept().unwrap();
                let request = read_request_at(
                    &mut stream,
                    if openai {
                        "/v1/chat/completions"
                    } else {
                        "/api/chat"
                    },
                );
                assert_eq!(request["tools"], json!([expected]));
                assert_eq!(
                    request["messages"],
                    json!([
                        {"role":"system","content":"Rules"},
                        {"role":"user","content":"Find a filter"}
                    ])
                );
                let message = json!({"content":null,"tool_calls":calls});
                let response = if openai {
                    json!({"choices":[{"message":message}]})
                } else {
                    json!({"message":message,"done":true})
                };
                write_model_reply(&mut stream, &response.to_string());
            }
        });
        let send = || {
            model
                .conversation("Rules", vec![], "Find a filter", None)
                .unwrap()
                .reply(
                    std::slice::from_ref(&tool),
                    &Cancellation::default(),
                    &mut |_| (),
                )
        };
        let call = |name: &str, arguments| ToolCall {
            id: None,
            name: name.into(),
            arguments,
        };
        let search = call("search_skills", Some(json!({"query":"filter"})));
        // Nota passes on every call (ModelResponder.cs:192). Whoever runs them refuses a tool
        // that was not offered and arguments that are not an object (ToolExecutor.cs:112, 122).
        for calls in [
            vec![search.clone()],
            vec![search.clone(), search],
            vec![call("undo", Some(json!({})))],
            vec![call("search_skills", None)],
        ] {
            let text = String::new();
            assert_eq!(send().unwrap(), ModelReply::Tools { text, calls });
        }
        server.join().unwrap();
    }
}

#[test]
fn local_conversation_sends_reviewed_pairs_in_the_selected_protocol_only() {
    use ndms_assistant::{ModelReply, ToolDescriptor};

    let tool = ToolDescriptor {
        name: "get_transport".into(),
        group: "Project".into(),
        description: "Read the tempo".into(),
        schema: json!({"type":"object"}),
        read_only: true,
    };
    for protocol in [ModelProtocol::OpenAi, ModelProtocol::Ollama] {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let model = model(protocol, listener.local_addr().unwrap());
        let mut chat = model
            .conversation("Rules", vec![], "Check tempo", None)
            .unwrap();
        let server = thread::spawn(move || {
            let openai = protocol == ModelProtocol::OpenAi;
            let mut requests = vec![];
            for message in [
                json!({"tool_calls":[{"id":"call_xyz","type":"function","function":{"name":"get_transport","arguments":{}}}]}),
                json!({"content":"Tempo confirmed"}),
                json!({"content":"Fresh reply"}),
            ] {
                let (mut stream, _) = listener.accept().unwrap();
                requests.push(read_request_at(
                    &mut stream,
                    if openai {
                        "/v1/chat/completions"
                    } else {
                        "/api/chat"
                    },
                ));
                let reply = if openai {
                    json!({"choices":[{"message":message}]})
                } else {
                    json!({"message":message,"done":true})
                };
                write_model_reply(&mut stream, &reply.to_string());
            }
            requests
        });
        let cancel = Cancellation::default();
        let tools = std::slice::from_ref(&tool);
        let ModelReply::Tools { text, mut calls } =
            chat.reply(tools, &cancel, &mut |_| ()).unwrap()
        else {
            panic!()
        };
        chat.push_results(&text, &[(calls.remove(0), json!({"bpm":123}))])
            .unwrap();
        let cancelled = Cancellation::default();
        cancelled.cancel();
        assert!(matches!(
            chat.reply(tools, &cancelled, &mut |_| ()),
            Err(AssistantError::Cancelled)
        ));
        assert!(
            matches!(chat.reply(tools, &cancel, &mut |_| ()).unwrap(), ModelReply::Text(t) if t == "Tempo confirmed")
        );
        assert_eq!(
            model.reply("Fresh request", &cancel).unwrap(),
            "Fresh reply"
        );
        let requests = server.join().unwrap();
        assert_eq!(
            requests[0]["messages"],
            json!([
                {"role":"system","content":"Rules"},
                {"role":"user","content":"Check tempo"}
            ])
        );
        assert_eq!(
            requests[2]["messages"],
            json!([{"role":"user","content":"Fresh request"}])
        );
        let sent = &requests[1]["messages"];
        assert_eq!(sent, &json!(chat.messages()));
        assert_eq!(sent[0], requests[0]["messages"][0]);
        assert_eq!(sent[1], requests[0]["messages"][1]);
        assert_eq!(sent[2]["role"], "assistant");
        let call = &sent[2]["tool_calls"][0];
        assert_eq!(call["function"]["name"], "get_transport");
        assert_eq!(sent[3]["role"], "tool");
        assert_eq!(sent[3]["content"], r#"{"bpm":123}"#);
        if protocol == ModelProtocol::OpenAi {
            assert_eq!(call["function"]["arguments"], "{}");
            assert_eq!(call["id"], "call_xyz");
            assert_eq!(sent[3]["tool_call_id"], "call_xyz");
        } else {
            assert_eq!(call["function"]["arguments"], json!({}));
            assert_eq!(sent[3]["tool_name"], "get_transport");
        }
    }
}

#[test]
fn bounded_conversation_keeps_whole_pairs_and_never_resets_the_step_limit() {
    let model = model(ModelProtocol::OpenAi, "127.0.0.1:1".parse().unwrap());
    let mut chat = model
        .conversation("Rules", vec![], "Read state", None)
        .unwrap();
    let call = |name: &str, arguments| ndms_assistant::ToolCall {
        id: None,
        name: name.into(),
        arguments: Some(arguments),
    };
    for index in 0..25 {
        chat.push_results(
            "",
            &[(
                call("get_device_state", json!({"index":index})),
                json!("合".repeat(8000)),
            )],
        )
        .unwrap();
    }
    assert_eq!(chat.steps(), 25);
    assert!(matches!(
        chat.push_results("", &[(call("get_transport", json!({})), json!(1))]),
        Err(AssistantError::Limit(_))
    ));
    assert!(serde_json::to_vec(chat.messages()).unwrap().len() <= 64 * 1024);
    assert_eq!(chat.messages()[0]["content"], "Rules");
    assert_eq!(chat.messages()[1]["content"], "Read state");
    let last = chat.messages().last().unwrap();
    assert_eq!(last["tool_call_id"], "call_25");
    assert!(last["content"].as_str().unwrap().ends_with("… (cut)"));
    for pair in chat.messages()[2..].chunks(2) {
        assert_eq!(pair[0]["tool_calls"][0]["id"], pair[1]["tool_call_id"]);
    }
}
