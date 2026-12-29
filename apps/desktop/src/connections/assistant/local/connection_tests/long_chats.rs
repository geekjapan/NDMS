// SPDX-License-Identifier: AGPL-3.0-only

//! A chat too long for the model, as ModelResponder.cs:376-433 fits it.

use super::*;

const INCLUDE: &str = "Include earlier messages";
const TOO_LONG: &str =
    "This chat is too long to send whole. The model first summarizes these messages";
const TWICE: &str =
    "Send makes two requests there: a summary of the oldest messages, then this one.";
const FAILED: &str = "The earlier messages could not be summarized. The oldest were left out.";

/// Ten answered questions of about 860 tokens each. A context of 8192 does not hold them.
fn fill(f: &mut Fixture) {
    for n in 0..10 {
        let answer = format!("Answer {n} {}", "x".repeat(3000));
        assert!(
            f.panel
                .history
                .record(Turn::message(format!("Question {n}"), answer))
                .is_ok()
        );
    }
}

fn long_chat(mode: Mode) -> (Fixture, TcpListener) {
    let (mut f, listener) = connected(mode);
    fill(&mut f);
    f.panel.local.question = "What next?".into();
    if mode == Mode::Act {
        f.click("Offer tools");
    }
    f.click(INCLUDE);
    (f, listener)
}

fn contents(messages: &Value) -> Vec<String> {
    let texts = messages.as_array().unwrap().iter();
    texts
        .map(|message| message["content"].as_str().unwrap().to_owned())
        .collect()
}

/// The questions a request carries, by number.
fn questions(messages: &Value) -> Vec<usize> {
    contents(messages)
        .iter()
        .filter_map(|text| text.strip_prefix("Question ")?.parse().ok())
        .collect()
}

#[test]
fn f2032_one_approved_send_summarizes_the_oldest_messages_and_then_asks() {
    let (mut f, listener) = long_chat(Mode::Ask);
    // The preview names both requests before anything goes out.
    assert!(f.shows(TOO_LONG) && f.shows(TWICE));
    let kept = 10
        - (0..10)
            .filter(|n| !f.shows(&format!("You: Question {n}")))
            .count();
    assert_eq!(kept, 10);
    assert!(f.shows_part("Summarise this conversation so far for yourself"));
    assert_no_request(&listener);

    f.click("Send request");
    let (stream, first) = accept(&listener);
    assert!(first.body.get("tools").is_none());
    let covered = questions(&first.body["messages"]);
    assert!(covered.len() >= 5 && covered[0] == 0, "{covered:?}");
    assert!(f.shows_part("small is summarizing the earlier messages"));
    assert_no_request(&listener);
    reply(
        stream,
        json!({"content":" They mix a techno track named Pulse. "}),
    );

    let (stream, second) = accept(&listener);
    let messages = &second.body["messages"];
    let texts = contents(messages);
    assert_eq!(messages[1]["role"], "system");
    assert_eq!(
        texts[1],
        "Summary of the earlier conversation:\nThey mix a techno track named Pulse."
    );
    // Every message went into exactly one of the two requests.
    let newest = questions(messages);
    assert_eq!(
        [covered.clone(), newest.clone()].concat(),
        Vec::from_iter(0..10)
    );
    assert_eq!(texts.last().unwrap(), "What next?");
    f.wait_for("Earlier messages summarized for the model");
    reply(stream, json!({"content":"Export it."}));
    f.wait_for("Export it.");
    f.wait_for_model_idle();

    // The old messages stay on screen, and the next request starts from the summary.
    assert!(f.shows("Question 0") && f.shows("Question 9"));
    f.panel.local.question = "Which format?".into();
    assert!(!f.shows(TOO_LONG) && !f.shows(TWICE));
    f.click("Send request");
    let (_stream, third) = accept(&listener);
    let messages = &third.body["messages"];
    assert_eq!(contents(messages)[1], texts[1]);
    assert_eq!(questions(messages), newest);
    assert_eq!(
        contents(messages)[texts.len() - 1..],
        ["What next?", "Export it.", "Which format?"]
    );
}

#[test]
fn f2032_a_summary_is_saved_with_the_chat_and_used_after_reopening() {
    let root = tempfile::tempdir().unwrap();
    let dir = root.path().join("Synthetic.nota");
    std::fs::create_dir(&dir).unwrap();
    let manifest = json!({"formatVersion":39, "tracks":[{"type":0,"name":"Target"}]});
    std::fs::write(dir.join("project.json"), manifest.to_string()).unwrap();
    let doc = ProjectDocument::open(&dir).unwrap();
    let listener = listen();
    let start = || {
        let mut f = open(Some(root.path()), &Arc::default(), Mode::Ask);
        f.session = ProjectSession::new(doc.clone());
        f.panel.project_opened(&doc);
        f
    };
    let mut f = start();
    f.panel.local.address = listener.local_addr().unwrap().to_string();
    f.panel.local.name = "small".into();
    f.panel.local.enable();
    fill(&mut f);
    f.panel.local.question = "How do I record audio?".into();
    f.click(INCLUDE);
    f.click("Send request");
    let (stream, _) = accept(&listener);
    reply(stream, json!({"content":"They mix a techno track."}));
    let (stream, second) = accept(&listener);
    reply(stream, json!({"content":"Export it."}));
    f.wait_for("Export it.");
    f.wait_for_model_idle();
    let before = f.panel.history.for_model();
    let guides = offered(&mut f);
    assert!(!guides.is_empty());
    f.click("Save chat");
    drop(f);

    let mut f = start();
    assert_eq!(f.panel.history.for_model(), before);
    assert_eq!(offered(&mut f), guides);
    assert!(f.shows("Earlier messages summarized for the model"));
    assert!(f.shows("Question 0"));
    f.panel.local.question = "Which format?".into();
    f.click(INCLUDE);
    f.click("Send request");
    let (_stream, next) = accept(&listener);
    let (old, new) = (&second.body["messages"], &next.body["messages"]);
    assert_eq!(new[1], old[1]);
    assert_eq!(questions(new), questions(old));
}

#[test]
fn f2032_without_a_summary_the_oldest_messages_are_left_out_as_before() {
    for failure in ["error", "empty", "silent", "dropped"] {
        let (mut f, listener) = long_chat(Mode::Ask);
        if failure == "silent" {
            f.panel
                .local
                .model
                .as_mut()
                .unwrap()
                .set_patience(Patience {
                    summary: Duration::from_millis(200),
                    ..Patience::COLD
                });
        }
        let chat = f.panel.history.for_model();
        f.click("Send request");
        let (stream, first) = accept(&listener);
        let covered = questions(&first.body["messages"]);
        let mut held = None;
        match failure {
            "error" => answer(stream, "500 Internal Server Error", "{}"),
            "empty" => reply(stream, json!({"content":" "})),
            "dropped" => drop(stream),
            _ => held = Some(stream),
        }
        let (stream, second) = accept(&listener);
        drop(held);
        let messages = &second.body["messages"];
        assert!(
            !contents(messages)
                .iter()
                .any(|text| text.contains("Summary of")),
            "{failure}"
        );
        // More of the newest messages fit than beside a summary, and none that was not shown.
        let newest = questions(messages);
        assert_eq!(newest.last(), Some(&9), "{failure}");
        assert!(
            newest[0] > 0 && newest.len() > 10 - covered.len(),
            "{failure}: {newest:?}"
        );
        f.wait_for(FAILED);
        reply(stream, json!({"content":"Export it."}));
        f.wait_for("Export it.");
        f.wait_for_model_idle();
        assert!(!f.shows("Earlier messages summarized for the model"));
        let after = f.panel.history.for_model();
        assert_eq!(after[..chat.len()], chat, "{failure}");
        assert_no_request(&listener);
    }
}

#[test]
fn f2032_earlier_messages_are_not_summarized_unless_they_are_included() {
    let (mut f, listener) = connected(Mode::Ask);
    fill(&mut f);
    f.panel.local.question = "What next?".into();
    assert!(!f.shows(TOO_LONG) && !f.shows_part("You: Question"));
    f.click("Send request");
    let (stream, request) = accept(&listener);
    assert_eq!(contents(&request.body["messages"]).len(), 2);
    reply(stream, json!({"content":"Export it."}));
    f.wait_for("Export it.");
    f.wait_for_model_idle();
    assert_no_request(&listener);
}

#[test]
fn f2032_stopping_a_summary_sends_nothing_more_and_leaves_the_chat() {
    for event in ["cancel", "recording", "chat"] {
        let (mut f, listener) = long_chat(Mode::Ask);
        let chat = f.panel.history.for_model();
        f.click("Send request");
        let (stream, _) = accept(&listener);
        match event {
            "cancel" => {
                f.click("Cancel request");
            }
            "recording" => f.panel.sync_manual_search(true),
            _ => {
                f.click("New chat");
                f.click("Discard unsaved messages");
            }
        }
        // The server may already have written its answer.
        let mut stream = stream;
        let _ = stream.write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 0\r\n\r\n");
        f.wait_for_model_idle();
        let expected = if event == "chat" { Vec::new() } else { chat };
        assert_eq!(f.panel.history.for_model(), expected, "{event}");
        assert_no_request(&listener);
    }
}

#[test]
fn f2032_results_of_a_summarized_chat_go_out_with_the_same_summary() {
    let (mut f, listener) = long_chat(Mode::Act);
    assert!(f.shows(TOO_LONG));
    f.click("Send request");
    let (stream, first) = accept(&listener);
    assert!(first.body.get("tools").is_none());
    reply(stream, json!({"content":"They mix a techno track."}));
    let (stream, second) = accept(&listener);
    assert!(second.body["tools"].is_array());
    suggest(stream, "read", "get_transport", json!({}));
    f.wait_for("Continue with result");
    f.click("Continue with result");
    let (_stream, third) = accept(&listener);
    let (sent, next) = (&second.body["messages"], &third.body["messages"]);
    assert_eq!(next[1], sent[1]);
    assert_eq!(next[1]["role"], "system");
    let count = sent.as_array().unwrap().len();
    assert_eq!(
        next.as_array().unwrap()[..count],
        sent.as_array().unwrap()[..]
    );
}
