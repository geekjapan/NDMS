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
        serde_json::from_str(read["messages"][4]["content"].as_str().unwrap()).unwrap();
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
                        assert!(!f.panel.poll_tool(
                            &mut f.session,
                            &f.scripts,
                            true,
                            Default::default()
                        ));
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
        f.click("Send to local model");
        let (stream, next) = read_model_request(&listener);
        assert_eq!(next["messages"].as_array().unwrap().len(), 1);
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
        assert!(
            !f.panel
                .poll_tool(&mut f.session, &f.scripts, false, Default::default())
        );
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
