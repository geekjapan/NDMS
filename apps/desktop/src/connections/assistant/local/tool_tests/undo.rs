// SPDX-License-Identifier: AGPL-3.0-only

use super::*;
use ndms_session::Command;

fn song() -> Fixture {
    Fixture::new(
        ProjectDocument::new()
            .with_manifest(json!({
                "formatVersion":39, "transport":{"bpm":120},
                "tracks":[{"type":0, "name":"Input", "devices":[
                    {"builtinKind":4,"params":[-6.]},{"builtinKind":4,"params":[-2.]}
                ]}]
            }))
            .unwrap(),
    )
}

impl Fixture {
    fn preview_tempo(&mut self, stream: TcpStream, bpm: u32) {
        suggest(
            stream,
            &format!("tempo_{bpm}"),
            "apply_edits",
            json!({
                "edits":[{"name":"set_tempo","arguments":{"bpm":bpm}}]
            }),
        );
        self.wait_for("Preview tool edit");
        self.click("Preview tool edit");
        self.wait_for("Apply as one edit");
    }

    fn approve(&mut self) {
        self.click("Apply as one edit");
        self.settle();
    }

    fn tempo(&self) -> f64 {
        self.session.document().manifest()["transport"]["bpm"]
            .as_f64()
            .unwrap()
    }
}

#[test]
fn one_request_groups_reviewed_mix_and_device_edits_across_a_read() {
    let mut f = song();
    let track = f.session.track_id(0).unwrap();
    f.session
        .apply_manual(
            f.session.stamp(),
            &[Command::RenameTrack {
                track,
                name: "Manual".into(),
            }],
        )
        .unwrap();
    let before = f.session.document().manifest().clone();
    f.click("Target device");
    f.click("Audio 2 · Utility");
    let (listener, stream, _) = f.start("Set tempo, check transport, change gain");
    f.preview_tempo(stream, 141);
    assert_eq!(f.session.document().manifest(), &before);
    f.approve();
    assert_eq!(f.tempo(), 141.);
    f.click("Continue with result");
    let (stream, _) = read_model_request(&listener);
    suggest(stream, "read", "get_transport", json!({}));
    f.wait_for("Run tool");
    f.click("Run tool");
    f.settle();
    f.click("Continue with result");
    let (stream, read) = read_model_request(&listener);
    let transport: Value =
        serde_json::from_str(read["messages"][5]["content"].as_str().unwrap()).unwrap();
    assert_eq!(transport["bpm"], 141.);
    suggest(
        stream,
        "gain",
        "set_device_params",
        json!({
            "device":{"track":track,"chain":"audio","index":1}, "raw":[{"index":0,"value":4}]
        }),
    );
    f.wait_for("Preview tool edit");
    f.click("Preview tool edit");
    f.wait_for("Apply as one edit");
    assert_eq!(f.session.document().manifest()["tracks"], before["tracks"]);
    assert!(
        control(
            &f.frame(vec![]),
            "Undo will also revert earlier changes in this request."
        )
        .is_some()
    );
    assert_no_request(&listener);
    f.approve();
    f.click("Continue with result");
    let (stream, _) = read_model_request(&listener);
    f.preview_tempo(stream, 142);
    assert_eq!(f.tempo(), 141.);
    f.approve();
    f.click("Stop here");
    let after = f.session.document().manifest().clone();
    assert_eq!(after["transport"]["bpm"], 142.);
    assert_eq!(after["tracks"][0]["devices"][1]["params"][0], 4.);
    assert_eq!(
        after["tracks"][0]["devices"][0],
        before["tracks"][0]["devices"][0]
    );
    f.session.undo(f.session.stamp()).unwrap();
    assert_eq!(f.session.document().manifest(), &before);
    f.session.undo(f.session.stamp()).unwrap();
    assert!(!f.session.is_dirty());
    f.session.redo(f.session.stamp()).unwrap();
    f.session.redo(f.session.stamp()).unwrap();
    assert_eq!(f.session.document().manifest(), &after);
    assert_no_request(&listener);
    let root = tempfile::tempdir().unwrap();
    let destination = root.path().join("Reviewed.nota");
    let saved = ndms_storage::save_as(f.session.document(), &destination).unwrap();
    f.session.mark_saved_as(saved).unwrap();
    let reopened = ProjectDocument::open(&destination).unwrap();
    assert_eq!(reopened.manifest()["tracks"], after["tracks"]);
    assert_eq!(reopened.manifest()["transport"]["bpm"], 142.);
    f.session.undo(f.session.stamp()).unwrap();
    assert_eq!(f.tempo(), 120.);
    assert!(f.session.is_dirty());
    f.session.redo(f.session.stamp()).unwrap();
    assert!(f.session.is_saved_revision());
}

fn two_applied_steps() -> (Fixture, TcpListener) {
    let mut f = song();
    let (listener, stream, _) = f.start("Set tempo");
    f.preview_tempo(stream, 131);
    f.approve();
    f.click("Continue with result");
    let (stream, _) = read_model_request(&listener);
    f.preview_tempo(stream, 132);
    assert_eq!(f.tempo(), 131.);
    f.approve();
    assert_eq!(f.tempo(), 132.);
    (f, listener)
}

#[test]
fn stopping_does_not_roll_back_approved_steps_or_join_the_next_request() {
    for event in [
        "decline",
        "cancel",
        "expiry",
        "recording",
        "stop",
        "interrupt",
    ] {
        let (mut f, listener) = two_applied_steps();
        if event == "expiry" {
            f.panel.local.continuation.as_mut().unwrap().offer.expires = Instant::now();
            f.frame(vec![]);
        } else if event == "stop" {
            f.click("Stop here");
        } else {
            f.click("Continue with result");
            let (stream, _) = read_model_request(&listener);
            if event == "cancel" {
                f.click("Cancel request");
                suggest(stream, "late", "set_tempo", json!({"bpm":180}));
                f.wait_for_model_idle();
            } else {
                f.preview_tempo(stream, 180);
                match event {
                    "decline" => {
                        f.click("Decline tool");
                    }
                    "recording" => {
                        f.click("Apply as one edit");
                        assert!(!f.poll_tool(true));
                    }
                    "interrupt" => f.panel.cancel_turn(),
                    _ => unreachable!(),
                }
            }
        }
        let view = f.frame(vec![]);
        assert!(control(&view, "Continue with result").is_none(), "{event}");
        assert!(control(&view, "Apply as one edit").is_none(), "{event}");
        assert_eq!(f.tempo(), 132., "{event}");
        assert_no_request(&listener);
        if !f.panel.local.offer_tools {
            f.click("Offer tools");
        }
        f.click("Send request");
        let (stream, next) = read_model_request(&listener);
        assert_eq!(next["messages"].as_array().unwrap().len(), 2);
        f.preview_tempo(stream, 145);
        f.approve();
        for bpm in [132., 120.] {
            f.session.undo(f.session.stamp()).unwrap();
            assert_eq!(f.tempo(), bpm, "{event}");
        }
        assert!(!f.session.can_undo());
        f.session.redo(f.session.stamp()).unwrap();
        assert_eq!(f.tempo(), 132.);
        f.session.redo(f.session.stamp()).unwrap();
        assert_eq!(f.tempo(), 145.);
    }
}

#[test]
fn intervening_edits_and_song_changes_retire_approved_but_uncommitted_work() {
    for event in ["manual", "undo", "replace"] {
        let (mut f, listener) = two_applied_steps();
        f.click("Continue with result");
        let (stream, _) = read_model_request(&listener);
        f.preview_tempo(stream, 180);
        f.click("Apply as one edit");
        match event {
            "manual" => {
                f.session
                    .apply_manual(f.session.stamp(), &[Command::SetTempo { bpm: 145. }])
                    .unwrap();
            }
            "undo" => {
                f.session.undo(f.session.stamp()).unwrap();
            }
            "replace" => f.session.replace(song().session.document().clone()),
            _ => unreachable!(),
        }
        assert!(!f.poll_tool(false));
        let view = f.frame(vec![]);
        assert!(control(&view, "Continue with result").is_none());
        assert_no_request(&listener);
        if event == "manual" {
            assert_eq!(f.tempo(), 145.);
            f.session.undo(f.session.stamp()).unwrap();
            assert_eq!(f.tempo(), 132.);
            f.session.undo(f.session.stamp()).unwrap();
        }
        assert_eq!(f.tempo(), 120.);
        assert!(!f.session.can_undo());
        assert_eq!(f.session.can_redo(), event != "replace");
    }
}

#[test]
fn saving_before_approval_keeps_the_saved_revision_reachable() {
    let (mut f, listener) = two_applied_steps();
    f.click("Continue with result");
    let (stream, _) = read_model_request(&listener);
    f.preview_tempo(stream, 146);
    f.session.mark_saved();
    assert!(
        control(
            &f.frame(vec![]),
            "Undo will also revert earlier changes in this request."
        )
        .is_none()
    );
    f.approve();
    assert_eq!(f.tempo(), 146.);
    f.session.undo(f.session.stamp()).unwrap();
    assert!(f.session.is_saved_revision());
    assert_eq!(f.tempo(), 132.);
    f.session.undo(f.session.stamp()).unwrap();
    assert_eq!(f.tempo(), 120.);
    f.session.redo(f.session.stamp()).unwrap();
    assert!(!f.session.is_dirty());
    f.session.redo(f.session.stamp()).unwrap();
    assert_eq!(f.tempo(), 146.);
}

#[test]
#[ignore = "requires sibling ndms-script-host and native sandbox"]
fn approved_user_tool_joins_the_request_and_reports_an_empty_success_as_ok() {
    let scratch = tempfile::tempdir().unwrap();
    let dir = scratch.path().join("Tools.nota");
    std::fs::create_dir_all(dir.join("scripting")).unwrap();
    let id = "00000000-0000-4000-8000-000000000025";
    let file = format!("scripting/{id}.js");
    std::fs::write(
        dir.join(&file),
        r#"tool({
        name: "Raise tempo", description: "One BPM.", can: "change",
        run(){nota.set_tempo({bpm:nota.get_transport().bpm + 1});}
    });"#,
    )
    .unwrap();
    let mut manifest = song().session.document().manifest().clone();
    manifest["scripting"] =
        json!({"items":[{"id":id, "file":file, "kind":"tool", "name":"Raise tempo"}]});
    std::fs::write(dir.join("project.json"), manifest.to_string()).unwrap();
    let mut f = Fixture::new(ProjectDocument::open(&dir).unwrap());
    publish(&mut f.scripts, &mut f.session, 0, false);
    f.scripts_visible = true;
    f.click("Target device");
    f.click("Audio 1 · Utility");
    let listener = f.prepare_connection("Set tempo, then raise it again");
    f.click("Offer user_raise_tempo");
    f.click("Send request");
    let (stream, first) = read_model_request(&listener);
    let prompt = first["messages"][1]["content"].as_str().unwrap();
    let address = json!({"track":f.session.track_id(0),"chain":"audio","index":0});
    assert!(prompt.contains(id) && prompt.contains(&address.to_string()));
    assert!(!first.to_string().contains("nota.set_tempo"));
    assert!(first["tools"].as_array().unwrap().iter().any(|t| {
        t["function"]["name"] == "user_raise_tempo"
            && t["function"]["description"] == "One BPM. (User tool)"
    }));
    f.preview_tempo(stream, 138);
    f.approve();
    f.click("Continue with result");
    let (stream, next) = read_model_request(&listener);
    assert_eq!(next["messages"][0], first["messages"][0]);
    assert_eq!(next["messages"][1], first["messages"][1]);
    suggest(stream, "raise", "user_raise_tempo", json!({}));
    f.wait_for("Run and apply approved tool");
    assert_eq!(f.tempo(), 138.);
    f.click("Run and apply approved tool");
    f.settle();
    assert_eq!(f.tempo(), 139.);
    assert_no_request(&listener);
    f.click("Continue with result");
    let (stream, last) = read_model_request(&listener);
    assert_eq!(last["messages"][5]["tool_call_id"], "raise");
    assert_eq!(last["messages"][5]["content"], r#""ok""#);
    reply(stream, json!({"content":"Approved both changes"}));
    f.wait_for("Approved both changes");
    f.session.undo(f.session.stamp()).unwrap();
    assert_eq!(f.tempo(), 120.);
    assert!(!f.session.can_undo());
    f.session.redo(f.session.stamp()).unwrap();
    assert_eq!(f.tempo(), 139.);
}

#[test]
fn a_changed_patch_or_device_at_dispatch_retires_the_approved_call() {
    const PATCH: &str = r#"{"format":"nota.patch","formatVersion":1,"kind":"tool",
        "meta":{"name":"Private original"},"blocks":[{"id":"run","type":"event.run"}],"wires":[]}"#;
    for event in ["proposal", "close", "device"] {
        let mut f = song();
        let id =
            crate::scripting::assistant_fixture::open_patch(&mut f.scripts, &mut f.session, PATCH);
        f.scripts_visible = true;
        f.click("Target device");
        f.click("Audio 1 · Utility");
        let (listener, stream, first) = f.start("Set tempo");
        let prompt = first["messages"][1]["content"].as_str().unwrap();
        assert!(prompt.contains("JSON tool patch") && prompt.contains(&id));
        assert!(!first.to_string().contains("Private original"));
        f.preview_tempo(stream, 141);
        f.click("Apply as one edit");
        let before = f.session.stamp();
        match event {
            "proposal" => {
                let patch = PATCH.replace("Private original", "Private draft");
                f.scripts
                    .stage_mcp_patch(&f.session, Some(&id), &patch, "")
                    .unwrap();
                assert!(f.scripts.has_mcp_draft(&id));
            }
            "close" => f.scripts_visible = false,
            "device" => f.panel.draft.device = None,
            _ => unreachable!(),
        }
        assert!(!f.poll_tool(false), "{event}");
        assert_eq!(f.session.stamp(), before);
        assert_eq!(f.tempo(), 120.);
        let view = f.frame(vec![]);
        assert!(control(&view, "Continue with result").is_none());
        assert_no_request(&listener);
    }
}

#[test]
fn f2331_plain_act_previews_only_visible_script_metadata_and_retires_a_stale_reply() {
    const PATCH: &str = r#"{"format":"nota.patch","formatVersion":1,"kind":"tool",
        "meta":{"name":"Private original"},"blocks":[{"id":"run","type":"event.run"}],"wires":[]}"#;
    let mut f = song();
    let id = crate::scripting::assistant_fixture::open_patch(&mut f.scripts, &mut f.session, PATCH);
    let stamp = f.session.stamp();
    let listener = f.prepare_connection("Set tempo");
    f.click("Offer tools");
    let preview = |view: egui::FullOutput| {
        view.shapes
            .into_iter()
            .find_map(|shape| match shape.shape {
                egui::Shape::Text(t) if t.galley.text().contains("Current metadata:") => {
                    Some(t.galley.text().to_owned())
                }
                _ => None,
            })
            .expect("message preview")
    };
    assert!(!preview(f.frame(vec![])).contains(&id));
    f.scripts_visible = true;
    let message = preview(f.frame(vec![]));
    assert!(message.contains(&id) && message.contains("JSON tool patch"));
    assert!(!message.contains("Private original"));
    assert_no_request(&listener);
    f.click("Send request");
    let (stream, request) = read_model_request(&listener);
    assert_eq!(request["messages"][0]["content"], message);
    assert!(request.get("tools").is_none());
    let patch = PATCH.replace("Private original", "Private proposal");
    f.scripts
        .stage_mcp_patch(&f.session, Some(&id), &patch, "Private request")
        .unwrap();
    let message = preview(f.frame(vec![]));
    assert!(message.contains("pending proposal"));
    assert!(!message.contains("Private"));
    reply(stream, json!({"content":r#"{"bpm":146}"#}));
    f.wait_for_model_idle();
    assert!(f.panel.proposal.is_none());
    assert_eq!(f.session.stamp(), stamp);
    assert_no_request(&listener);
}
