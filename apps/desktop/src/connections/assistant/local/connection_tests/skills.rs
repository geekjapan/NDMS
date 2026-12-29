// SPDX-License-Identifier: AGPL-3.0-only

//! Skills that go along with a request, as ModelResponder.cs:113-129 attaches them.

use egui::accesskit::Role;

use super::*;

const GARAGE: &str = "Attach skill UK Garage";

fn instructions(request: &Request) -> &str {
    request.body["messages"][0]["content"].as_str().unwrap()
}

/// The skills in the instructions, in order.
fn attached(request: &Request) -> Vec<&str> {
    instructions(request)
        .split("\n<skill id=\"")
        .skip(1)
        .map(|skill| skill.split('"').next().unwrap())
        .collect()
}

impl Fixture {
    fn steps_named(&mut self, subject: &str) -> usize {
        nodes(&self.frame(vec![]))
            .iter()
            .filter(|(_, node)| node.role() != Role::TextRun)
            .filter(|(_, node)| node.label().or(node.value()) == Some(subject))
            .count()
    }

    /// Send a request, answer it and return what went out.
    fn exchange(&mut self, listener: &TcpListener, question: &str, words: &str) -> Request {
        self.ask(question);
        let (stream, request) = accept(listener);
        reply(stream, json!({"content":words}));
        self.wait_for(words);
        self.wait_for_model_idle();
        request
    }
}

#[test]
fn f2032_a_named_skill_goes_along_and_is_named_in_the_preview_and_the_chat() {
    let (mut f, listener) = connected(Mode::Ask);
    f.panel.local.question = "How do I write a UK garage loop?".into();
    assert!(f.shows(GARAGE));
    assert!(f.shows_part("<skill id=\"uk-garage\" title=\"UK Garage\">"));
    assert_eq!(f.steps_named("Get skill"), 0);
    let request = f.exchange(&listener, "How do I write a UK garage loop?", "Swing it.");
    assert_eq!(attached(&request), ["uk-garage"]);
    assert!(instructions(&request).contains("# UK Garage"));
    // The chat names the skill before the answer, once.
    assert_eq!(
        (f.steps_named("Get skill"), f.steps_named("UK Garage")),
        (1, 1)
    );
    let chat = f.panel.history.for_model();
    assert_eq!(chat.len(), 3);
    let step = chat[1]["content"].as_str().unwrap();
    assert!(
        step.starts_with("(called get_skill {\"id\":\"uk-garage\"} → {\"title\":\"UK Garage\"")
    );
    let request = f.exchange(&listener, "And a darker UK garage bass?", "Detune it.");
    assert_eq!(attached(&request), ["uk-garage"]);
    assert_eq!(f.steps_named("UK Garage"), 1);
    let request = f.exchange(&listener, "How do I export audio?", "Use File.");
    assert!(attached(&request).is_empty());
}

#[test]
fn f2032_a_skill_that_was_turned_off_never_goes_along() {
    let root = tempfile::tempdir().unwrap();
    let listener = listen();
    let mut f = open(Some(root.path()), &Arc::default(), Mode::Ask);
    f.panel.local.address = listener.local_addr().unwrap().to_string();
    f.panel.local.name = "small".into();
    f.panel.local.enable();
    f.panel.local.question = "Write a UK garage loop".into();
    f.click(GARAGE);
    assert!(!f.shows_part("<skill id="));
    let request = f.exchange(&listener, "Write a UK garage loop", "Swing it.");
    assert!(attached(&request).is_empty());
    assert_eq!(f.steps_named("UK Garage"), 0);
    drop(f);

    // The choice holds after a restart, and the same box turns the skill on again.
    assert_eq!(saved(root.path())["skillsOff"], json!(["uk-garage"]));
    let mut f = open(Some(root.path()), &Arc::default(), Mode::Ask);
    f.panel.local.question = "Write a UK garage loop".into();
    assert!(f.shows(GARAGE) && !f.shows_part("<skill id="));
    f.click(GARAGE);
    assert!(f.shows_part("<skill id=\"uk-garage\""));
    assert!(saved(root.path()).get("skillsOff").is_none());
}

#[test]
fn f2032_two_skills_go_along_genres_first_and_the_next_takes_a_free_place() {
    let (mut f, listener) = connected(Mode::Ask);
    let question = "Put a compressor and a limiter on a techno track";
    let request = f.exchange(&listener, question, "Done.");
    assert_eq!(attached(&request), ["techno", "nota-compressor"]);
    f.panel.local.question = question.into();
    assert!(!f.shows("Attach skill Ceiling"));
    f.click("Attach skill Techno");
    let request = f.exchange(&listener, question, "Done again.");
    assert_eq!(attached(&request), ["nota-compressor", "nota-ceiling"]);
}

#[test]
fn f2032_a_follow_up_keeps_the_skill_only_with_the_messages_it_follows() {
    let (mut f, listener) = connected(Mode::Ask);
    f.exchange(&listener, "Write a UK garage loop", "Swing it.");
    let request = f.exchange(&listener, "Make it faster", "Raise the tempo.");
    assert!(attached(&request).is_empty());
    f.click("Include earlier messages");
    let request = f.exchange(&listener, "Now the bass", "Go lower.");
    assert_eq!(attached(&request), ["uk-garage"]);
    f.exchange(&listener, "And the lead", "Go higher.");
    // Three requests back is as far as a follow-up looks (ModelResponder.cs:40).
    f.panel.local.question = "And the pads".into();
    assert!(!f.shows(GARAGE));
    // A later request that names a skill of its own takes over, even one that is turned off.
    f.panel.local.question = "Now as techno".into();
    f.click("Attach skill Techno");
    assert!(!f.shows(GARAGE) && !f.shows_part("<skill id="));
}

#[test]
fn f2032_act_attaches_skills_to_requests_with_tools_only() {
    let (mut f, listener) = connected(Mode::Act);
    f.panel.local.question = "Make a UK garage loop".into();
    assert!(!f.shows(GARAGE));
    f.click("Offer tools");
    assert!(f.shows(GARAGE));
    f.click("Send request");
    let (stream, request) = accept(&listener);
    assert_eq!(attached(&request), ["uk-garage"]);
    assert!(!instructions(&request).contains("call search_skills"));
    suggest(stream, "read", "get_transport", json!({}));
    f.wait_for("Continue with result");
    assert_eq!(f.steps_named("UK Garage"), 1);
    f.click("Continue with result");
    let (_stream, next) = accept(&listener);
    assert_eq!(next.body["messages"][0], request.body["messages"][0]);
}

#[test]
fn f2032_ask_goes_on_without_tools_as_the_preview_said_when_the_server_refuses_them() {
    let (mut f, listener) = connected(Mode::Ask);
    f.click("Offer tools");
    f.panel.local.question = "How do I write a UK garage loop?".into();
    assert!(f.shows(
        "If the server refuses the tools, the request goes out without them and with these instructions"
    ));
    let view = f.frame(vec![]);
    f.click("Send request");
    let (stream, first) = accept(&listener);
    assert!(first.body["tools"].is_array());
    answer(
        stream,
        "400 Bad Request",
        r#"{"error":{"message":"small does not support tools"}}"#,
    );
    let (stream, second) = accept(&listener);
    assert!(second.body.get("tools").is_none());
    assert_eq!(attached(&second), ["uk-garage"]);
    let shown = instructions(&second);
    assert!(
        nodes(&view)
            .iter()
            .any(|(_, node)| node.label().or(node.value()) == Some(shown))
    );
    let request = |sent: &Request| sent.body["messages"].as_array().unwrap()[1..].to_vec();
    assert_eq!(request(&first), request(&second));
    f.wait_for("This model cannot use tools, so the request went out without them.");
    reply(stream, json!({"content":"Swing it [1]."}));
    f.wait_for_model_idle();
    assert!(!f.shows("Offer tools"));
    assert_eq!(f.panel.history.for_model().len(), 3);
    assert_no_request(&listener);
}
