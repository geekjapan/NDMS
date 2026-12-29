// SPDX-License-Identifier: AGPL-3.0-only

//! Replies with several tool calls, as ModelResponder.cs:189-207 runs them.

use super::*;

const LIMIT: &str = "Tool step limit reached. Start a new request.";

fn song() -> Fixture {
    Fixture::new(
        ProjectDocument::new()
            .with_manifest(json!({
                "formatVersion":39, "transport":{"bpm":120},
                "tracks":[{"type":0,"name":"Input"},{"type":0,"name":"Other"}]
            }))
            .unwrap(),
    )
}

fn suggest_all(stream: TcpStream, words: &str, calls: &[(&str, Value)]) {
    let calls = calls
        .iter()
        .enumerate()
        .map(|(index, (name, args))| {
            json!({"id":format!("c{index}"),"type":"function",
                "function":{"name":name,"arguments":args.to_string()}})
        })
        .collect::<Vec<_>>();
    reply(stream, json!({"content":words,"tool_calls":calls}));
}

fn tempo(bpm: u32) -> (&'static str, Value) {
    (
        "apply_edits",
        json!({"edits":[{"name":"set_tempo","arguments":{"bpm":bpm}}]}),
    )
}

fn read() -> (&'static str, Value) {
    ("get_transport", json!({}))
}

impl Fixture {
    fn bpm(&self) -> f64 {
        self.session.document().manifest()["transport"]["bpm"]
            .as_f64()
            .unwrap()
    }
}

#[test]
fn f2032_calls_of_one_reply_run_in_order_and_change_the_project_one_by_one() {
    let mut f = song();
    let before = f.session.document().manifest().clone();
    let (listener, stream, _) = f.start("Set tempo twice and check transport");
    suggest_all(
        stream,
        "Checking the tempo first.",
        &[read(), tempo(130), read(), tempo(140), read()],
    );
    f.wait_for("Apply as one edit");
    // The first read ran, the first edit waits, and nothing after it has started.
    assert_eq!(f.bpm(), 120.);
    assert!(f.shows("Checking the tempo first."));
    assert!(
        f.shows("The model asked for 3 more calls after this one. Declining ends the request.")
    );
    // The read's result has not been reviewed, so the edit cannot send it along.
    assert!(!f.shows("Apply and send result"));
    f.click("Apply as one edit");
    f.wait_for("Apply as one edit");
    assert_eq!(f.bpm(), 130.);
    assert!(!f.shows("Continue with result"));
    assert_no_request(&listener);
    f.click("Apply as one edit");
    f.wait_for("Continue with result");
    assert_eq!(f.bpm(), 140.);
    assert_no_request(&listener);
    let destination = f.panel.local.destination();
    assert!(f.shows(&format!(
        "Review the results before sending them to {destination}."
    )));
    f.click("Continue with result");
    let (stream, next) = read_model_request(&listener);
    let messages = next["messages"].as_array().unwrap();
    assert_eq!(messages.len(), 8);
    assert_eq!(messages[2]["content"], "Checking the tempo first.");
    assert_eq!(messages[2]["tool_calls"].as_array().unwrap().len(), 5);
    let heard = |at: usize| -> Value {
        assert_eq!(messages[3 + at]["tool_call_id"], format!("c{at}"));
        serde_json::from_str(messages[3 + at]["content"].as_str().unwrap()).unwrap()
    };
    assert_eq!(heard(0)["bpm"], 120.);
    assert_eq!(heard(1)["changed"], true);
    assert_eq!(heard(2)["bpm"], 130.);
    assert_eq!(heard(3)["changed"], true);
    assert_eq!(heard(4)["bpm"], 140.);
    reply(stream, json!({"content":"Both changes are in."}));
    f.wait_for("Both changes are in.");
    // One request is one Undo.
    f.session.undo(f.session.stamp()).unwrap();
    assert_eq!(f.session.document().manifest(), &before);
    assert!(!f.session.can_undo());
    // A later request reads the same chat: one question, the words, five steps, the answer.
    let chat = f.panel.history.for_model();
    let roles = chat.iter().filter(|m| m["role"] == "user").count();
    assert_eq!((roles, chat.len()), (1, 1 + 1 + 5 + 1));
}

#[test]
fn f2032_declining_or_stopping_one_call_drops_the_rest() {
    for event in [
        "decline",
        "stop",
        "recording",
        "expiry",
        "manual",
        "switch",
        "mode",
    ] {
        let mut f = song();
        let (listener, stream, _) = f.start("Set tempo twice and check transport");
        suggest_all(stream, "", &[tempo(130), tempo(140), read(), tempo(150)]);
        f.wait_for("Apply as one edit");
        f.click("Apply as one edit");
        f.wait_for("Apply as one edit");
        assert_eq!(f.bpm(), 130., "{event}");
        match event {
            "decline" => {
                f.click("Decline tool");
            }
            "stop" => f.panel.cancel_turn(),
            "recording" => {
                f.click("Apply as one edit");
                assert!(!f.poll_tool(true));
            }
            "expiry" => f.panel.tool.as_mut().unwrap().expire(),
            "manual" => {
                let stamp = f.session.stamp();
                f.session
                    .apply(stamp, &[ndms_session::Command::SetTempo { bpm: 99. }])
                    .unwrap();
            }
            "switch" => f.panel.draft.track = f.session.track_id(1),
            "mode" => {
                f.click("Ask");
            }
            _ => unreachable!(),
        }
        for _ in 0..3 {
            f.frame(vec![]);
        }
        assert!(f.panel.tool.is_none(), "{event}");
        assert!(f.panel.local.continuation.is_none(), "{event}");
        let bpm = if event == "manual" { 99. } else { 130. };
        assert_eq!(f.bpm(), bpm, "{event}");
        // The approved edit and the one that ended the request are the only steps in the chat.
        assert_eq!(f.panel.history.for_model().len(), 1 + 2, "{event}");
        assert_no_request(&listener);
        if event == "manual" {
            f.session.undo(f.session.stamp()).unwrap();
        }
        f.session.undo(f.session.stamp()).unwrap();
        assert_eq!(f.bpm(), 120., "{event}");
        assert!(!f.session.can_undo(), "{event}");
    }
}

#[test]
fn f2032_the_25th_result_still_gets_an_answer_in_words() {
    let mut f = song();
    let (listener, stream, _) = f.start("Watch the transport");
    suggest_all(stream, "", &vec![read(); 24]);
    f.wait_for("Continue with result");
    f.click("Continue with result");
    let (stream, _) = read_model_request(&listener);
    suggest_all(stream, "", &[read()]);
    f.wait_for("Continue with result");
    // The last result waits for the user like every other one.
    assert_no_request(&listener);
    f.click("Continue with result");
    let (stream, request) = read_model_request(&listener);
    assert_eq!(request["messages"].as_array().unwrap().len(), 2 + 25 + 2);
    reply(stream, json!({"content":"The transport never moved."}));
    f.wait_for("The transport never moved.");
    assert!(!f.shows(LIMIT));
    assert_no_request(&listener);
}

#[test]
fn f2032_the_26th_call_of_a_request_does_not_run() {
    let mut f = song();
    let (listener, stream, _) = f.start("Watch the transport");
    let mut calls = vec![read(); 25];
    calls.push(tempo(150));
    suggest_all(stream, "", &calls);
    f.wait_for(LIMIT);
    assert!(f.panel.tool.is_none() && f.panel.local.continuation.is_none());
    assert_eq!(f.bpm(), 120.);
    assert_eq!(f.panel.history.for_model().len(), 1 + 25);
    assert_no_request(&listener);
}

#[test]
fn f2032_three_failures_in_one_reply_drop_the_rest() {
    let mut f = song();
    let (listener, stream, _) = f.start("Set tempo");
    let bad = ("apply_edits", json!({"edits":"none"}));
    suggest_all(
        stream,
        "",
        &[
            bad.clone(),
            read(),
            bad.clone(),
            bad.clone(),
            bad,
            tempo(150),
        ],
    );
    f.wait_for("Stopped after three consecutive tool errors.");
    assert!(f.panel.tool.is_none() && f.panel.local.continuation.is_none());
    assert_eq!(f.panel.history.for_model().len(), 1 + 5);
    assert_eq!(f.bpm(), 120.);
    assert_no_request(&listener);
}

#[test]
fn f2032_a_tool_that_was_not_offered_never_runs_and_the_model_hears_why() {
    for mode in [Mode::Act, Mode::Ask] {
        let mut f = song();
        f.panel.mode = mode;
        let before = f.session.document().manifest().clone();
        let (listener, stream, _) = f.start("Check transport");
        let calls = json!([
            {"id":"a","function":{"name":"delete_everything","arguments":"{}"}},
            {"id":"b","function":{"name":"get_transport","arguments":"not json"}}
        ]);
        reply(stream, json!({"tool_calls":calls}));
        f.wait_for("Continue with result");
        assert!(f.shows("This tool was not offered."));
        assert!(f.shows("The arguments are not a JSON object."));
        assert_no_request(&listener);
        f.click("Continue with result");
        let (stream, next) = read_model_request(&listener);
        let messages = next["messages"].as_array().unwrap();
        for (index, text) in [
            (3, r#"{"error":"This tool was not offered."}"#),
            (4, r#"{"error":"The arguments are not a JSON object."}"#),
        ] {
            assert_eq!(messages[index]["content"], text);
        }
        assert_eq!(messages[2]["tool_calls"][1]["function"]["arguments"], "{}");
        if mode == Mode::Ask {
            // Ask never offers an edit, so a call for one is refused the same way.
            suggest_all(stream, "", &[("set_tempo", json!({"bpm":150}))]);
            f.wait_for("Stopped after three consecutive tool errors.");
        }
        assert_eq!(f.session.document().manifest(), &before);
        assert!(!f.session.can_undo());
    }
}
