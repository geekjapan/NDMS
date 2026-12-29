// SPDX-License-Identifier: AGPL-3.0-only

//! The model client against scripted servers on loopback.

use std::io::{BufRead, BufReader, Read, Write};
use std::net::{SocketAddr, TcpListener, TcpStream};
use std::sync::mpsc;
use std::thread;
use std::time::{Duration, Instant};

use ndms_assistant::{
    ApiKey, AssistantError, Cancellation, ChatModel, Conversation, ModelAddress, ModelProtocol,
    ModelReply, ModelServer, Patience, ToolDescriptor, ToolSupport,
};
use serde_json::{Value, json};

const KEY: &str = "synthetic-key-0001";
const DEADLINE: Duration = Duration::from_secs(5);

struct Request {
    line: String,
    key: Option<String>,
    body: Value,
}

fn accept(listener: &TcpListener) -> (TcpStream, Request) {
    let (mut stream, _) = listener.accept().unwrap();
    stream.set_read_timeout(Some(DEADLINE)).unwrap();
    let mut reader = BufReader::new(&mut stream);
    let mut line = String::new();
    reader.read_line(&mut line).unwrap();
    let (mut key, mut length) = (None, 0);
    loop {
        let mut header = String::new();
        assert!(reader.read_line(&mut header).unwrap() > 0);
        let Some((name, value)) = header.trim().split_once(": ") else {
            break;
        };
        if name.eq_ignore_ascii_case("authorization") {
            key = Some(value.to_owned());
        } else if name.eq_ignore_ascii_case("content-length") {
            length = value.parse().unwrap();
        }
    }
    let mut body = vec![0; length];
    reader.read_exact(&mut body).unwrap();
    let body = serde_json::from_slice(&body).unwrap_or(Value::Null);
    let line = line.trim().to_owned();
    (stream, Request { line, key, body })
}

fn answer(stream: &mut TcpStream, status: &str, body: &str) {
    write!(
        stream,
        "HTTP/1.1 {status}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
        body.len()
    )
    .unwrap();
}

/// Start a chunked reply. Each later write is one piece the client can read at once.
fn stream_reply(stream: &mut TcpStream) {
    write!(
        stream,
        "HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\nConnection: close\r\n\r\n"
    )
    .unwrap();
}

fn piece(stream: &mut TcpStream, text: &str) {
    write!(stream, "{:x}\r\n{text}\r\n", text.len()).unwrap();
    stream.flush().unwrap();
}

/// The client may already have closed the connection after the reply's own end marker.
fn end(stream: &mut TcpStream) {
    let _ = write!(stream, "0\r\n\r\n");
}

fn server(protocol: ModelProtocol, address: SocketAddr, key: Option<&str>) -> ModelServer {
    ModelServer::new(
        protocol,
        ModelAddress::parse(&address.to_string(), protocol).unwrap(),
        key.map(|key| ApiKey::parse(key).unwrap()),
        false,
    )
    .unwrap()
}

fn listen(protocol: ModelProtocol) -> (TcpListener, ChatModel) {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let model = server(protocol, listener.local_addr().unwrap(), None)
        .model("fixture")
        .unwrap();
    (listener, model)
}

fn ask(model: &ChatModel) -> Conversation {
    model
        .conversation("Rules", vec![], "Question", None)
        .unwrap()
}

fn tool() -> ToolDescriptor {
    ToolDescriptor {
        name: "get_transport".into(),
        group: "Project".into(),
        description: "Read the tempo".into(),
        schema: json!({"type":"object"}),
        read_only: true,
    }
}

fn text(content: &str) -> String {
    format!(
        "data: {}\n\n",
        json!({"choices":[{"delta":{"content":content},"finish_reason":null}]})
    )
}

#[test]
fn another_computer_is_contacted_only_with_permission() {
    let protocol = ModelProtocol::Ollama;
    for text in [
        "studio.lan:11434",
        "192.0.2.7:11434",
        "https://models.example",
    ] {
        let address = ModelAddress::parse(text, protocol).unwrap();
        assert!(matches!(
            ModelServer::new(protocol, address.clone(), None, false),
            Err(AssistantError::NotAllowed)
        ));
        assert!(ModelServer::new(protocol, address, None, true).is_ok());
    }
}

// Unix routes 0.0.0.0 to this computer, which stands in for an allowed remote address.
#[cfg(unix)]
#[test]
fn an_allowed_address_gets_the_key_and_the_messages() {
    let protocol = ModelProtocol::OpenAi;
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let port = listener.local_addr().unwrap().port();
    let address = ModelAddress::parse(&format!("0.0.0.0:{port}/v1"), protocol).unwrap();
    assert!(address.unencrypted_remote());
    let key = Some(ApiKey::parse(KEY).unwrap());
    assert!(ModelServer::new(protocol, address.clone(), key.clone(), false).is_err());
    let server = ModelServer::new(protocol, address, key, true).unwrap();
    let fixture = thread::spawn(move || {
        let (mut stream, list) = accept(&listener);
        answer(&mut stream, "200 OK", r#"{"data":[{"id":"org/a@q4_k_m"}]}"#);
        let (mut stream, chat) = accept(&listener);
        stream_reply(&mut stream);
        piece(&mut stream, &text("Hello"));
        piece(&mut stream, "data: [DONE]\n\n");
        end(&mut stream);
        (list, chat)
    });
    let cancel = Cancellation::default();
    let models = server.discover(&cancel).unwrap();
    assert_eq!(models[0].name, "org/a@q4_k_m");
    let model = server.model(&models[0].name).unwrap();
    assert!(matches!(
        ask(&model).reply(&[], &cancel, &mut |_| ()).unwrap(),
        ModelReply::Text(text) if text == "Hello"
    ));
    let (list, chat) = fixture.join().unwrap();
    assert_eq!(list.line, "GET /v1/models HTTP/1.1");
    assert_eq!(chat.line, "POST /v1/chat/completions HTTP/1.1");
    for request in [&list, &chat] {
        assert_eq!(request.key.as_deref(), Some(&*format!("Bearer {KEY}")));
    }
    assert_eq!(
        chat.body,
        json!({
            "model": "org/a@q4_k_m", "stream": true, "temperature": 0.2,
            "messages": [
                {"role": "system", "content": "Rules"},
                {"role": "user", "content": "Question"}
            ]
        })
    );
}

#[test]
fn refusals_have_reasons_and_never_repeat_the_key_or_the_servers_text() {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let server = server(
        ModelProtocol::OpenAi,
        listener.local_addr().unwrap(),
        Some(KEY),
    );
    let statuses = [
        "401 Unauthorized",
        "403 Forbidden",
        "404 Not Found",
        "400 Bad Request",
        "422 Unprocessable Content",
        "500 Internal Server Error",
        "302 Found",
    ];
    let fixture = thread::spawn(move || {
        for status in statuses {
            let (mut stream, request) = accept(&listener);
            assert_eq!(request.key.as_deref(), Some(&*format!("Bearer {KEY}")));
            let body = format!("fixture does not support tools /private/path {KEY}");
            answer(&mut stream, status, &body);
        }
        let (mut stream, _) = accept(&listener);
        answer(&mut stream, "400 Bad Request", "does not support tools");
    });
    let chat = ask(&server.model("fixture").unwrap());
    let send = |tools: &[ToolDescriptor]| {
        chat.reply(tools, &Cancellation::default(), &mut |_| ())
            .err()
            .unwrap()
    };
    let errors = statuses.map(|_| send(&[tool()]));
    assert!(matches!(
        errors,
        [
            AssistantError::ModelUnauthorized,
            AssistantError::ModelUnauthorized,
            AssistantError::ModelNotFound,
            AssistantError::ToolsUnsupported,
            AssistantError::ToolsUnsupported,
            AssistantError::ModelUnavailable,
            AssistantError::ModelUnavailable,
        ]
    ));
    // Without tools in the request the same words mean something else.
    assert!(matches!(send(&[]), AssistantError::ModelUnavailable));
    fixture.join().unwrap();
    for error in errors {
        let shown = format!("{error} {error:?}");
        assert!(!shown.contains(KEY) && !shown.contains("/private/path"));
    }
    assert!(!format!("{server:?}").contains(KEY));
    let key = ApiKey::parse(&format!(" {KEY}\n")).unwrap();
    assert_eq!(key.hint(), "••••0001");
    assert_eq!(ApiKey::parse("short").unwrap().hint(), "••••");
    for invalid in ["", "two words", "鍵", &"k".repeat(1025)] {
        assert!(matches!(
            ApiKey::parse(invalid),
            Err(AssistantError::InvalidKey)
        ));
    }
}

#[test]
fn text_arrives_before_the_server_finishes_in_both_protocols() {
    for protocol in [ModelProtocol::OpenAi, ModelProtocol::Ollama] {
        let (listener, model) = listen(protocol);
        let (shown, seen) = mpsc::channel::<()>();
        let fixture = thread::spawn(move || {
            let (mut stream, request) = accept(&listener);
            stream_reply(&mut stream);
            match protocol {
                ModelProtocol::OpenAi => {
                    piece(&mut stream, ": keep-alive\n\n");
                    piece(
                        &mut stream,
                        "data: {\"choices\":[{\"delta\":{\"role\":\"assistant\",\"reasoning_content\":\"hm\"}}]}\n\n",
                    );
                    // One event may arrive in two parts.
                    let event = text("Tempo ");
                    piece(&mut stream, &event[..20]);
                    piece(&mut stream, &event[20..]);
                    seen.recv_timeout(DEADLINE).unwrap();
                    piece(&mut stream, &text("テンポ"));
                    piece(
                        &mut stream,
                        "data: {\"choices\":[{\"delta\":{},\"finish_reason\":\"stop\"}]}\n\n",
                    );
                }
                ModelProtocol::Ollama => {
                    piece(
                        &mut stream,
                        "{\"message\":{\"thinking\":\"hm\",\"content\":\"\"},\"done\":false}\n",
                    );
                    piece(
                        &mut stream,
                        "{\"message\":{\"content\":\"Tempo \"},\"done\":false}\n",
                    );
                    seen.recv_timeout(DEADLINE).unwrap();
                    piece(
                        &mut stream,
                        "{\"message\":{\"content\":\"テンポ\"},\"done\":false}\n",
                    );
                    piece(
                        &mut stream,
                        "{\"message\":{\"content\":\"\"},\"done\":true}\n",
                    );
                }
            }
            end(&mut stream);
            request
        });
        let mut pieces = Vec::new();
        let reply = ask(&model)
            .reply(&[], &Cancellation::default(), &mut |text| {
                pieces.push(text.to_owned());
                let _ = shown.send(());
            })
            .unwrap();
        assert!(matches!(reply, ModelReply::Text(text) if text == "Tempo テンポ"));
        assert_eq!(pieces, ["Tempo ", "テンポ"]);
        let request = fixture.join().unwrap();
        assert!(request.key.is_none());
        if protocol == ModelProtocol::Ollama {
            assert_eq!(
                request.body["options"],
                json!({"num_ctx": 8192, "temperature": 0.2})
            );
        }
    }
}

#[test]
fn a_tool_call_is_assembled_from_its_pieces() {
    let (listener, model) = listen(ModelProtocol::OpenAi);
    let fixture = thread::spawn(move || {
        let (mut stream, _) = accept(&listener);
        stream_reply(&mut stream);
        for delta in [
            json!({"content":"Checking."}),
            json!({"tool_calls":[{"index":0,"id":"a1","type":"function","function":{"name":"get_transport","arguments":""}}]}),
            json!({"tool_calls":[{"index":0,"function":{"arguments":"{\"now\""}}]}),
            json!({"tool_calls":[{"index":1,"id":"a2","function":{"name":"undo","arguments":"{}"}}]}),
            json!({"tool_calls":[{"index":0,"function":{"arguments":":true}"}}]}),
        ] {
            piece(
                &mut stream,
                &format!("data: {}\n\n", json!({"choices":[{"delta":delta}]})),
            );
        }
        piece(&mut stream, "data: [DONE]\n\n");
        end(&mut stream);
        // Ollama and some servers leave out the arguments of a tool without parameters.
        let (mut stream, _) = accept(&listener);
        answer(
            &mut stream,
            "200 OK",
            r#"{"choices":[{"message":{"tool_calls":[{"function":{"name":"get_transport"}}]}}]}"#,
        );
    });
    let chat = ask(&model);
    let send = || {
        chat.reply(&[tool()], &Cancellation::default(), &mut |_| ())
            .unwrap()
    };
    let ModelReply::ToolCall {
        id,
        name,
        arguments,
    } = send()
    else {
        panic!("expected a tool call");
    };
    assert_eq!(id.as_deref(), Some("a1"));
    assert_eq!(
        (name.as_str(), arguments),
        ("get_transport", json!({"now":true}))
    );
    assert!(matches!(send(), ModelReply::ToolCall { arguments, .. } if arguments == json!({})));
    fixture.join().unwrap();
}

#[test]
fn stop_closes_the_connection_and_frees_the_model() {
    let (listener, model) = listen(ModelProtocol::OpenAi);
    let fixture = thread::spawn(move || {
        let (mut stream, _) = accept(&listener);
        stream_reply(&mut stream);
        piece(&mut stream, &text("Half an answer"));
        // The client hangs up instead of waiting for the rest.
        let mut rest = Vec::new();
        let closed = stream.read_to_end(&mut rest);
        assert!(
            closed.is_ok() || closed.unwrap_err().kind() == std::io::ErrorKind::ConnectionReset
        );
    });
    let cancel = Cancellation::default();
    let stop = cancel.clone();
    let mut partial = String::new();
    let result = ask(&model).reply(&[], &cancel, &mut |text| {
        partial.push_str(text);
        stop.cancel();
    });
    assert!(matches!(result, Err(AssistantError::Cancelled)));
    assert_eq!(partial, "Half an answer");
    fixture.join().unwrap();
    let deadline = Instant::now() + DEADLINE;
    while model.is_busy() {
        assert!(Instant::now() < deadline, "the request kept its connection");
        thread::yield_now();
    }
}

#[test]
fn a_silent_server_times_out_and_a_dropped_reply_is_not_an_answer() {
    let (listener, mut model) = listen(ModelProtocol::Ollama);
    let fixture = thread::spawn(move || {
        let (_held, _) = accept(&listener);
        let (mut slow, _) = accept(&listener);
        stream_reply(&mut slow);
        piece(&mut slow, "{\"message\":{\"content\":\"Half\"}}\n");
        let (mut dropped, _) = accept(&listener);
        stream_reply(&mut dropped);
        piece(&mut dropped, "{\"message\":{\"content\":\"Half\"}}\n");
        end(&mut dropped);
        let (mut failed, _) = accept(&listener);
        stream_reply(&mut failed);
        piece(&mut failed, "{\"error\":\"/private/path\"}\n");
        end(&mut failed);
        let (mut empty, _) = accept(&listener);
        answer(
            &mut empty,
            "200 OK",
            "{\"message\":{\"content\":\" \"},\"done\":true}\n",
        );
    });
    let send = |model: &ChatModel| {
        let mut partial = String::new();
        let error = ask(model)
            .reply(&[], &Cancellation::default(), &mut |text| {
                partial.push_str(text)
            })
            .err()
            .unwrap();
        (error, partial)
    };
    let settle = |model: &ChatModel| {
        let deadline = Instant::now() + DEADLINE;
        while model.is_busy() {
            assert!(Instant::now() < deadline);
            thread::yield_now();
        }
    };
    let short = Duration::from_millis(200);
    model.set_patience(Patience {
        first: short,
        silence: DEADLINE,
    });
    assert!(matches!(send(&model), (AssistantError::ModelTimeout, partial) if partial.is_empty()));
    settle(&model);
    model.set_patience(Patience {
        first: DEADLINE,
        silence: short,
    });
    assert!(matches!(send(&model), (AssistantError::ModelTimeout, partial) if partial == "Half"));
    settle(&model);
    model.set_patience(Patience::COLD);
    assert!(
        matches!(send(&model), (AssistantError::ModelUnavailable, partial) if partial == "Half")
    );
    assert!(matches!(
        send(&model).0,
        AssistantError::InvalidModelResponse
    ));
    assert!(matches!(send(&model).0, AssistantError::EmptyReply));
    fixture.join().unwrap();
}

#[test]
fn an_endless_reply_is_cut_at_the_limit() {
    let (listener, model) = listen(ModelProtocol::OpenAi);
    let fixture = thread::spawn(move || {
        let (mut stream, _) = accept(&listener);
        stream_reply(&mut stream);
        let event = text(&"音".repeat(1000));
        while write!(stream, "{:x}\r\n{event}\r\n", event.len()).is_ok() {}
    });
    let reply = ask(&model)
        .reply(&[], &Cancellation::default(), &mut |_| ())
        .unwrap();
    let ModelReply::Text(text) = reply else {
        panic!("expected text");
    };
    assert!(text.len() <= 16 * 1024 && text.len() > 16 * 1024 - 16);
    assert!(text.ends_with("音… (cut)"));
    fixture.join().unwrap();
}

#[test]
fn servers_say_which_models_call_tools() {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let address = listener.local_addr().unwrap();
    let fixture = thread::spawn(move || {
        for body in [
            json!({"capabilities":["completion","tools"],"model_info":{"llama.context_length":32768}}),
            json!({"capabilities":["completion"]}),
            json!({"details":{}}),
            json!({"data":[
                {"id":"fixture","type":"llm","capabilities":["tool_use"]},
                {"id":"other","type":"llm"},
                {"id":"vectors","type":"embeddings"}
            ]}),
        ] {
            let (mut stream, _) = accept(&listener);
            answer(&mut stream, "200 OK", &body.to_string());
        }
    });
    let cancel = Cancellation::default();
    let ollama = server(ModelProtocol::Ollama, address, None);
    let info = ollama.describe("fixture", &cancel).unwrap();
    assert_eq!(
        (info.tools, info.context_tokens),
        (ToolSupport::Yes, Some(32768))
    );
    for expected in [ToolSupport::No, ToolSupport::Unknown] {
        assert_eq!(ollama.describe("fixture", &cancel).unwrap().tools, expected);
    }
    let models = server(ModelProtocol::OpenAi, address, None)
        .discover(&cancel)
        .unwrap();
    assert_eq!(
        models
            .iter()
            .map(|model| (model.name.as_str(), model.tools))
            .collect::<Vec<_>>(),
        [
            ("fixture", ToolSupport::Yes),
            ("other", ToolSupport::Unknown)
        ]
    );
    fixture.join().unwrap();
}

#[test]
fn a_long_chat_is_trimmed_before_the_preview() {
    let (_listener, model) = listen(ModelProtocol::Ollama);
    let earlier = |n: usize| json!({"role":"user","content":format!("{n} {}", "x".repeat(3000))});
    let mut chat = model
        .conversation(
            "Rules",
            (0..6).map(earlier).collect(),
            "Question",
            Some(4096),
        )
        .unwrap();
    assert_eq!(chat.messages().len(), 8);
    chat.fit(&[tool()]);
    let kept = chat.messages();
    // 4096 tokens less the reserve hold three earlier messages of about 860 tokens.
    assert_eq!(kept.len(), 5);
    assert_eq!(kept[0]["content"], "Rules");
    assert!(kept[1]["content"].as_str().unwrap().starts_with("3 "));
    assert_eq!(kept[4]["content"], "Question");

    for _ in 0..3 {
        chat.push_result(None, "get_transport", &json!({}), &json!("y".repeat(4000)))
            .unwrap();
        chat.fit(&[tool()]);
    }
    let kept = chat.messages();
    assert_eq!(kept[0]["content"], "Rules");
    assert_eq!(kept[1]["content"], "Question");
    let results: Vec<_> = kept.iter().filter(|m| m["role"] == "tool").collect();
    assert_eq!(results.len(), 3);
    assert_eq!(
        results[0]["content"],
        "(result left out to fit the context)"
    );
    assert!(results[2]["content"].as_str().unwrap().contains("yyy"));

    // Nothing is left to drop, so the request itself still goes out.
    let mut tight = model
        .conversation("Rules", vec![earlier(0)], "Question", Some(512))
        .unwrap();
    tight.fit(&[]);
    assert_eq!(tight.messages().len(), 2);
}
