// SPDX-License-Identifier: AGPL-3.0-only

//! Choosing a server, keeping its key in a fake password store and chatting with loopback servers.

mod long_chats;
mod proxies;
mod skills;

use std::{
    collections::HashMap,
    io::{BufRead, BufReader, Read, Write},
    net::{TcpListener, TcpStream},
    path::Path,
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, AtomicUsize, Ordering::SeqCst},
    },
};

use egui::accesskit::Action;
use ndms_project::ProjectDocument;
use serde_json::{Value, json};

use super::super::{AssistantAction, AssistantPanel};
use super::link::Vaults;
use super::retry_tests::{accept_request, activate, assert_no_request, control, nodes};
use super::tool_tests::{Fixture, reply, suggest};
use super::*;
use crate::settings::connections::{Error, Token, Vault};

const KEY: &str = "synthetic-key-0001";

#[derive(Default)]
struct Store {
    keys: Mutex<HashMap<String, String>>,
    reads: AtomicUsize,
    refuses: AtomicBool,
}

struct Slot(Arc<Store>, String);

impl Vault for Slot {
    fn load(&self) -> Result<Option<Token>, Error> {
        self.0.reads.fetch_add(1, SeqCst);
        let key = self.0.keys.lock().unwrap().get(&self.1).cloned();
        key.map(Token::parse).transpose()
    }

    fn save(&self, token: &Token) -> bool {
        let accepts = !self.0.refuses.load(SeqCst);
        if accepts {
            let mut keys = self.0.keys.lock().unwrap();
            keys.insert(self.1.clone(), token.text().to_owned());
        }
        accepts
    }

    fn forget(&self) -> bool {
        let accepts = !self.0.refuses.load(SeqCst);
        if accepts {
            self.0.keys.lock().unwrap().remove(&self.1);
        }
        accepts
    }
}

impl Store {
    fn vaults(self: &Arc<Self>) -> Vaults {
        let store = self.clone();
        Arc::new(move |server| Some(Arc::new(Slot(store.clone(), server.to_owned()))))
    }
}

struct Request {
    line: String,
    key: Option<String>,
    body: Value,
}

fn listen() -> TcpListener {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    listener.set_nonblocking(true).unwrap();
    listener
}

fn accept(listener: &TcpListener) -> (TcpStream, Request) {
    read(accept_request(listener))
}

fn read(mut stream: TcpStream) -> (TcpStream, Request) {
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

fn answer(mut stream: TcpStream, status: &str, body: &str) {
    write!(
        stream,
        "HTTP/1.1 {status}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
        body.len()
    )
    .unwrap();
}

fn song() -> ProjectDocument {
    ProjectDocument::new()
        .with_manifest(json!({
            "formatVersion":39, "transport":{"bpm":120}, "tracks":[{"type":0,"name":"Target"}]
        }))
        .unwrap()
}

fn open(state: Option<&Path>, store: &Arc<Store>, mode: Mode) -> Fixture {
    let mut f = Fixture::new(song());
    f.panel = AssistantPanel {
        mode,
        ..AssistantPanel::new(state)
    };
    f.panel.manual_language = "en";
    f.panel.local.use_vaults(store.vaults());
    // Opening a song at the start resets the panel before its first frame.
    f.panel.reset();
    f.click("Assistant model");
    f
}

impl Fixture {
    fn type_into(&mut self, field: &str, text: &str) {
        let view = self.frame(vec![]);
        // The field that had the focus still gets this frame's text.
        self.frame(vec![activate(&view, field, Action::Focus)]);
        self.frame(vec![egui::Event::Text(text.into())]);
    }

    pub(super) fn shows(&mut self, text: &str) -> bool {
        control(&self.frame(vec![]), text).is_some()
    }

    fn shows_part(&mut self, text: &str) -> bool {
        nodes(&self.frame(vec![])).iter().any(|(_, node)| {
            node.label()
                .or(node.value())
                .is_some_and(|label| label.contains(text))
        })
    }

    fn ask(&mut self, question: &str) {
        self.panel.local.question = question.into();
        self.click("Send request");
    }
}

fn saved(state: &Path) -> Value {
    let text = std::fs::read_to_string(state.join("assistant/connection.json")).unwrap();
    assert!(!text.contains(KEY));
    serde_json::from_str(&text).unwrap()
}

#[test]
fn a_saved_connection_reopens_with_its_key_and_contacts_nothing_until_asked() {
    let root = tempfile::tempdir().unwrap();
    let store = Arc::new(Store::default());
    let listener = listen();
    let server = listener.local_addr().unwrap().to_string();

    let mut f = open(Some(root.path()), &store, Mode::Ask);
    f.panel.local.protocol = ModelProtocol::OpenAi;
    f.type_into("127.0.0.1:1234", &server);
    f.type_into("API key, if the server needs one", KEY);
    f.click("Save API key");
    f.wait_for("API key ••••0001 · In the system's password store");
    assert!(!f.shows_part(KEY));
    f.click("List models");
    let (stream, list) = accept(&listener);
    assert_eq!(list.line, "GET /v1/models HTTP/1.1");
    assert_eq!(list.key.as_deref(), Some("Bearer synthetic-key-0001"));
    answer(
        stream,
        "200 OK",
        r#"{"data":[{"id":"small","max_context_length":32768},{"id":"other"}]}"#,
    );
    f.wait_for("small");
    f.click("small");
    f.click("Connect");
    assert!(f.shows("Disconnect"));
    assert_no_request(&listener);

    let file = saved(root.path());
    assert_eq!(file["openAi"]["model"], "small");
    assert_eq!(file["openAi"]["contextTokens"], 32768);
    assert_eq!(file["connected"], true);
    assert_eq!(file["keys"], json!([server]));

    let mut f = open(Some(root.path()), &store, Mode::Ask);
    f.wait_for("Disconnect");
    assert_no_request(&listener);
    f.ask("How do I change the tempo?");
    let (stream, request) = accept(&listener);
    assert_eq!(request.line, "POST /v1/chat/completions HTTP/1.1");
    assert_eq!(request.key.as_deref(), Some("Bearer synthetic-key-0001"));
    assert_eq!(request.body["model"], "small");
    reply(stream, json!({"content":"Use the transport."}));
    f.wait_for("Use the transport.");

    // A save or another song keeps the connection. Disconnecting ends it for the next start.
    f.panel.reset();
    assert!(f.shows("Disconnect"));
    f.click("Disconnect");
    f.click("Forget API key");
    let deadline = Instant::now() + Duration::from_secs(5);
    while saved(root.path())["keys"] != json!([]) {
        f.frame(vec![]);
        assert!(Instant::now() < deadline);
        std::thread::sleep(Duration::from_millis(2));
    }
    assert!(store.keys.lock().unwrap().is_empty());
    assert!(f.shows("Save API key"));
    let reads = store.reads.load(SeqCst);
    let mut f = open(Some(root.path()), &store, Mode::Ask);
    assert!(f.shows("Connect") && !f.shows("Disconnect"));
    assert_eq!(f.panel.local.name, "small");
    assert_eq!(store.reads.load(SeqCst), reads);
    assert_no_request(&listener);
}

// Unix routes 0.0.0.0 to this computer, which stands in for a server on another one.
#[cfg(unix)]
#[test]
fn another_computer_is_contacted_only_after_permission() {
    let root = tempfile::tempdir().unwrap();
    let store = Arc::new(Store::default());
    let listener = listen();
    let server = format!("0.0.0.0:{}", listener.local_addr().unwrap().port());
    store
        .keys
        .lock()
        .unwrap()
        .insert(server.clone(), KEY.into());
    std::fs::create_dir(root.path().join("assistant")).unwrap();
    std::fs::write(
        root.path().join("assistant/connection.json"),
        json!({"version":1, "openAi":{"address":server,"model":"small"}, "keys":[server]})
            .to_string(),
    )
    .unwrap();
    let allow = format!("Allow http://{server}?");

    let mut f = open(Some(root.path()), &store, Mode::Ask);
    assert!(f.shows_part("HTTP without encryption"));
    for button in ["List models", "Get model details", "Connect"] {
        f.click(button);
        assert!(f.shows(&allow), "{button}");
        assert!(!f.panel.local.enabled());
        f.click("Do not allow");
        assert!(!f.shows(&allow), "{button}");
    }
    assert_eq!(store.reads.load(SeqCst), 0);
    assert_no_request(&listener);

    f.click("List models");
    f.click("Allow this server");
    let deadline = Instant::now() + Duration::from_secs(5);
    while f.panel.local.discovery.is_none() {
        f.frame(vec![]);
        assert!(Instant::now() < deadline);
        std::thread::sleep(Duration::from_millis(2));
    }
    let (stream, list) = accept(&listener);
    assert_eq!(list.key.as_deref(), Some("Bearer synthetic-key-0001"));
    answer(stream, "200 OK", r#"{"data":[{"id":"small"}]}"#);
    f.wait_for("List models");
    assert_eq!(
        saved(root.path())["allowed"],
        json!([format!("http://{server}")])
    );

    let mut f = open(Some(root.path()), &store, Mode::Ask);
    f.click("Connect");
    f.wait_for("Disconnect");
    assert!(f.shows("On another computer"));
    f.panel.local.question = "How do I change the tempo?".into();
    assert!(f.shows_part(&format!("Send shares this message with http://{server}")));
    assert_no_request(&listener);
    f.click("Disconnect");
    f.click("Stop allowing this server");
    f.click("Connect");
    assert!(f.shows(&allow));
    assert!(!f.panel.local.enabled());
    assert_no_request(&listener);
}

#[test]
fn a_refused_password_store_keeps_the_key_for_this_session_only() {
    let root = tempfile::tempdir().unwrap();
    let store = Arc::new(Store::default());
    store.refuses.store(true, SeqCst);
    let listener = listen();
    let mut f = open(Some(root.path()), &store, Mode::Ask);
    f.type_into(
        "127.0.0.1:1234",
        &listener.local_addr().unwrap().to_string(),
    );
    f.panel.local.name = "small".into();
    f.type_into("API key, if the server needs one", KEY);
    // A key left in the field goes along with Connect.
    f.click("Connect");
    f.wait_for("Disconnect");
    f.ask("Where is the mixer?");
    let (stream, request) = accept(&listener);
    assert_eq!(request.key.as_deref(), Some("Bearer synthetic-key-0001"));
    reply(stream, json!({"content":"At the bottom."}));
    f.wait_for("At the bottom.");
    f.click("Disconnect");
    assert!(f.shows("API key ••••0001 · Until NDMS closes"));
    assert_eq!(saved(root.path())["keys"], json!([]));
    let mut f = open(Some(root.path()), &store, Mode::Ask);
    assert!(f.shows("Save API key"));
}

#[test]
fn an_unreadable_connection_file_is_left_alone() {
    for text in ["{", r#"{"version":2,"future":true}"#] {
        let root = tempfile::tempdir().unwrap();
        let path = root.path().join("assistant/connection.json");
        std::fs::create_dir(root.path().join("assistant")).unwrap();
        std::fs::write(&path, text).unwrap();
        let mut f = open(Some(root.path()), &Arc::default(), Mode::Ask);
        assert!(f.shows(
            "The saved model connection could not be read. Changes last until NDMS closes."
        ));
        f.panel.local.address = "127.0.0.1:1".into();
        f.panel.local.name = "small".into();
        f.click("Connect");
        assert!(f.shows("Disconnect"));
        assert_eq!(std::fs::read_to_string(&path).unwrap(), text);
    }
}

fn connected(mode: Mode) -> (Fixture, TcpListener) {
    let listener = listen();
    let mut f = open(None, &Arc::default(), mode);
    f.panel.draft.track = f.session.track_id(0);
    f.panel.local.address = listener.local_addr().unwrap().to_string();
    f.panel.local.name = "small".into();
    f.panel.local.enable();
    (f, listener)
}

fn piece(stream: &mut TcpStream, text: &str) {
    let event = json!({"choices":[{"delta":{"content":text}}]});
    let line = format!("data: {event}\n\n");
    write!(stream, "{:x}\r\n{line}\r\n", line.len()).unwrap();
    stream.flush().unwrap();
}

#[test]
fn a_reply_appears_as_it_arrives_and_stopping_keeps_the_text() {
    let (mut f, listener) = connected(Mode::Ask);
    f.ask("Where is the mixer?");
    let (mut stream, _) = accept(&listener);
    assert!(f.shows("Cancel request"));
    write!(
        stream,
        "HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\n\r\n"
    )
    .unwrap();
    piece(&mut stream, "The mixer ");
    f.wait_for("The mixer");
    piece(&mut stream, "is below.");
    f.wait_for("The mixer is below.");
    f.click("Stop writing");
    assert!(f.shows("Stopped. The text so far stays in this chat."));
    f.wait_for_model_idle();
    let copied = f.click("Copy reply").platform_output.commands;
    assert_eq!(
        copied,
        [egui::OutputCommand::CopyText("The mixer is below.".into())]
    );
    assert_no_request(&listener);
}

#[test]
fn cited_numbers_open_the_manual_section_they_stand_for() {
    let (mut f, listener) = connected(Mode::Ask);
    let question = "How do I change the tempo?";
    f.ask(question);
    let (stream, request) = accept(&listener);
    let hits = search_manual_in_language(question, "en", 4, &Cancellation::default()).unwrap();
    let instructions = request.body["messages"][0]["content"].as_str().unwrap();
    assert!(instructions.contains(&format!("[1] {}", hits[0].title)));
    reply(
        stream,
        json!({"content":"Drag the tempo [1]. See [here](https://example.org) [9]."}),
    );
    f.wait_for("(1)");
    assert!(f.shows(hits[0].title));
    assert!(f.shows_part("See here [9]."));
    assert!(!f.shows("here"));
    let opened = f.click("(1)").platform_output.commands;
    assert!(
        matches!(&opened[..], [egui::OutputCommand::OpenUrl(link)] if link.url == hits[0].source),
        "{opened:?}"
    );
}

/// The guided sections an answer offers, by title.
fn offered(f: &mut Fixture) -> Vec<String> {
    let mut titles: Vec<_> = nodes(&f.frame(vec![]))
        .iter()
        .filter(|(_, node)| node.role() == egui::accesskit::Role::Button)
        .filter_map(|(_, node)| Some(node.label()?.strip_prefix("Show me: ")?.to_owned()))
        .collect();
    titles.sort();
    titles
}

// GroundedPrompt.cs:166-180.
#[test]
fn f2032_an_answer_offers_the_steps_of_the_sections_it_uses() {
    let question = "How do I record audio?";
    let hits = search_manual_in_language(question, "en", 4, &Cancellation::default()).unwrap();
    let guided = |hit: &&ndms_assistant::ManualHit| {
        ndms_assistant::manual_topic(hit.source).is_some_and(|topic| !topic.steps.is_empty())
    };
    let mut all: Vec<_> = hits
        .iter()
        .filter(guided)
        .map(|hit| hit.title.to_owned())
        .collect();
    all.sort();
    assert!(all.len() > 1, "{all:?}");
    let first = hits.iter().position(|hit| guided(&hit)).unwrap();
    let title = hits[first].title;

    // Cited, only that section. The chat's text stays as the model gets it.
    let (mut f, listener) = connected(Mode::Ask);
    f.ask(question);
    let (stream, _) = accept(&listener);
    reply(
        stream,
        json!({"content":format!("Use File [{}].", first + 1)}),
    );
    f.wait_for(&format!("Show me: {title}"));
    assert_eq!(offered(&mut f), [title]);
    assert!(
        !f.panel.history.for_model()[1]
            .to_string()
            .contains("Show me")
    );
    assert_eq!(f.panel.manual_anchor(), None);
    let view = f.frame(vec![]);
    let show = activate(&view, &format!("Show me: {title}"), Action::Click);
    let topic = ndms_assistant::manual_topic(hits[first].source).unwrap();
    let anchor = topic.steps[0].anchor.as_str();
    assert!(matches!(
        f.frame_action(vec![show]),
        Some(AssistantAction::Guide(shown)) if shown == anchor
    ));
    assert_eq!(f.panel.manual_anchor(), Some(anchor));
    assert_no_request(&listener);

    // Nothing cited, every section with steps.
    let (mut f, listener) = connected(Mode::Ask);
    f.ask(question);
    let (stream, _) = accept(&listener);
    reply(stream, json!({"content":"Use the File menu."}));
    f.wait_for("Use the File menu.");
    assert_eq!(offered(&mut f), all);

    // An answer about the project offers none unless it cites one.
    let (mut f, listener) = connected(Mode::Ask);
    f.click("Offer tools");
    f.ask(question);
    let (stream, _) = accept(&listener);
    suggest(stream, "read", "get_transport", json!({}));
    f.wait_for("Continue with result");
    f.click("Continue with result");
    let (stream, _) = accept(&listener);
    reply(stream, json!({"content":"The tempo is 120."}));
    f.wait_for("The tempo is 120.");
    assert_eq!(offered(&mut f), Vec::<String>::new());
}

#[test]
fn a_failed_question_searches_the_manual_in_its_place() {
    let (mut f, listener) = connected(Mode::Ask);
    f.panel.local.question = "How do I change the tempo?".into();
    let view = f.frame(vec![]);
    f.frame(vec![activate(&view, "Send request", Action::Click)]);
    let (stream, _) = accept(&listener);
    answer(stream, "404 Not Found", "{}");
    let deadline = Instant::now() + Duration::from_secs(5);
    while f.panel.local.pending.is_some() {
        f.frame_for_search();
        assert!(Instant::now() < deadline);
        std::thread::sleep(Duration::from_millis(2));
    }
    assert_eq!(f.panel.search, "How do I change the tempo?");
    assert!(!f.panel.search_results.as_ref().unwrap().is_empty());
    assert!(f.shows("The server does not have this model. Disconnect and choose another."));
    assert_no_request(&listener);
}

impl Fixture {
    /// Like `frame`, for a frame that may ask for something outside the panel.
    fn frame_action(&mut self, events: Vec<egui::Event>) -> Option<AssistantAction> {
        let mut action = None;
        let input = egui::RawInput {
            events,
            ..Default::default()
        };
        let _ = self.ctx().run(input, |ctx| {
            egui::CentralPanel::default().show(ctx, |ui| {
                action = self.panel.show(ui, Some(&self.session), false, None);
            });
        });
        action
    }

    fn frame_for_search(&mut self) {
        if let Some(action) = self.frame_action(vec![]) {
            assert!(!self.panel.dispatch(action, Some(&mut self.session), false));
        }
    }
}

#[test]
fn a_model_without_tools_is_remembered_and_never_gets_them_again() {
    let (mut f, listener) = connected(Mode::Act);
    f.click("Offer tools");
    f.ask("Add a bass track");
    let (stream, request) = accept(&listener);
    assert!(request.body["tools"].is_array());
    answer(
        stream,
        "400 Bad Request",
        r#"{"error":{"message":"small does not support tools"}}"#,
    );
    f.wait_for("This model cannot use tools. Send the request again without them.");
    f.wait_for_model_idle();
    assert!(f.shows("This model cannot use tools. Choose another model to work with the project."));
    assert!(!f.shows("Offer tools"));
    assert_no_request(&listener);
    f.click("Send request");
    let (_, request) = accept(&listener);
    assert!(request.body.get("tools").is_none());
}

#[test]
fn a_long_model_list_can_be_filtered() {
    let listener = listen();
    let mut f = open(None, &Arc::default(), Mode::Ask);
    f.panel.local.address = listener.local_addr().unwrap().to_string();
    f.click("List models");
    let (stream, _) = accept(&listener);
    let models = (0..40)
        .map(|i| json!({"id": format!("vendor/{}-{i}b", if i % 2 == 0 {"Chat"} else {"code"})}))
        .collect::<Vec<_>>();
    answer(stream, "200 OK", &json!({"data": models}).to_string());
    f.wait_for("vendor/Chat-0b");
    assert!(f.shows("vendor/code-39b"));
    f.type_into("Filter models", "chat 38");
    assert!(f.shows("vendor/Chat-38b"));
    assert!(!f.shows("vendor/Chat-0b") && !f.shows("vendor/code-39b"));
    f.type_into("chat 38", "x");
    assert!(f.shows("No model matches this filter."));
}

#[test]
fn earlier_messages_go_along_only_when_chosen() {
    let (mut f, listener) = connected(Mode::Ask);
    f.ask("Where is the mixer?");
    let (stream, _) = accept(&listener);
    reply(stream, json!({"content":"At the bottom."}));
    f.wait_for("At the bottom.");
    f.wait_for_model_idle();
    f.ask("And the browser?");
    let (stream, request) = accept(&listener);
    assert_eq!(request.body["messages"].as_array().unwrap().len(), 2);
    reply(stream, json!({"content":"On the left."}));
    f.wait_for("On the left.");
    f.wait_for_model_idle();
    f.panel.local.question = "Thanks".into();
    f.click("Include earlier messages");
    assert!(f.shows("Assistant: At the bottom."));
    f.click("Send request");
    let (_, request) = accept(&listener);
    let messages = request.body["messages"].as_array().unwrap();
    let texts = messages[1..]
        .iter()
        .map(|message| message["content"].as_str().unwrap())
        .collect::<Vec<_>>();
    assert_eq!(
        texts,
        [
            "Where is the mixer?",
            "At the bottom.",
            "And the browser?",
            "On the left.",
            "Thanks"
        ]
    );
}

#[test]
fn a_new_track_with_notes_takes_one_undo_and_each_result_goes_out_only_as_approved() {
    let (mut f, listener) = connected(Mode::Act);
    f.panel.draft.track = None;
    let original = f.session.document().manifest().clone();
    f.click("Offer tools");
    f.ask("Add an instrument track with a clip and a C major chord");
    let (stream, request) = accept(&listener);
    let offered = request.body["tools"].to_string();
    for name in ["add_instrument_track", "add_midi_clip", "add_notes"] {
        assert!(offered.contains(name), "{name}");
    }
    suggest(stream, "track", "add_instrument_track", json!({"kind":1}));
    f.wait_for("Apply and send result");
    assert_eq!(f.session.document().manifest(), &original);
    assert_no_request(&listener);
    f.click("Apply and send result");
    let sent = |f: &mut Fixture| {
        f.settle();
        f.frame(vec![]);
        let (stream, request) = accept(&listener);
        let last = request.body["messages"].as_array().unwrap().last().unwrap();
        let result: Value = serde_json::from_str(last["content"].as_str().unwrap()).unwrap();
        (stream, result)
    };
    let (stream, result) = sent(&mut f);
    let track = f.session.track_id(1).unwrap();
    assert_eq!(result, json!({"changed":true,"trackId":track}));

    // The request may work on the track it made, but not on one that was there before.
    let other = f.session.track_id(0).unwrap();
    suggest(
        stream,
        "wrong",
        "add_midi_clip",
        json!({"trackId":other,"startBeat":0,"lengthBeats":4}),
    );
    f.wait_for("Continue with result");
    assert_eq!(
        f.session.document().manifest()["tracks"][0],
        original["tracks"][0]
    );
    assert_no_request(&listener);
    f.click("Continue with result");
    let (stream, _) = accept(&listener);
    suggest(
        stream,
        "clip",
        "add_midi_clip",
        json!({"trackId":track,"startBeat":4,"lengthBeats":4}),
    );
    f.wait_for("Apply and send result");
    assert!(f.shows_part("new MIDI clip · beats 4 to 8"));
    f.click("Apply and send result");
    let (stream, result) = sent(&mut f);
    assert_eq!(result, json!({"changed":true,"clipIndex":0}));
    let notes =
        [60, 64, 67].map(|pitch| json!({"pitch":pitch,"start":0,"length":2,"velocity":0.8}));
    suggest(
        stream,
        "notes",
        "add_notes",
        json!({"trackId":track,"clipIndex":0,"notes":notes}),
    );
    f.wait_for("Apply as one edit");
    assert!(f.shows_part("MIDI clip at beat 4 · 0 → 3 notes"));
    f.click("Apply as one edit");
    f.settle();
    // Applying alone still waits for a second word before anything is sent.
    f.frame(vec![]);
    assert!(f.shows("Continue with result"));
    assert_no_request(&listener);

    let made = f.session.document().manifest().clone();
    let clip = &made["tracks"][1]["midiClips"][0];
    assert_eq!(clip["notes"].as_array().unwrap().len(), 3);
    f.session.undo(f.session.stamp()).unwrap();
    assert_eq!(f.session.document().manifest(), &original);
    assert!(!f.session.can_undo());
    f.session.redo(f.session.stamp()).unwrap();
    assert_eq!(f.session.document().manifest(), &made);
    f.session.undo(f.session.stamp()).unwrap();
    assert!(!f.shows("Continue with result"));
    assert_no_request(&listener);
}
