// SPDX-License-Identifier: AGPL-3.0-only

use std::fs;
use std::time::{Duration, Instant};

use ndms_session::Command;
use serde_json::json;

use super::*;

#[cfg(any(target_os = "macos", target_os = "linux"))]
mod watch;

pub(super) fn fixture(source: &[u8]) -> (tempfile::TempDir, PathBuf, ProjectSession) {
    let directory = tempfile::tempdir().unwrap();
    let bundle = directory.path().join("synthetic.nota");
    fs::create_dir_all(bundle.join("scripting")).unwrap();
    let id = "2ccb2eb5-0561-4051-a9ec-45b007cdb9d9";
    let file = format!("scripting/{id}.js");
    let path = bundle.join(&file);
    fs::write(&path, source).unwrap();
    // History hashes normalized text, while review needs the original bytes.
    let fingerprint = if let Ok(text) = std::str::from_utf8(source) {
        let normalized = text
            .strip_prefix('\u{feff}')
            .unwrap_or(text)
            .replace("\r\n", "\n")
            .replace('\r', "\n");
        ndms_catalog::sha256(normalized.as_bytes())
    } else {
        ndms_catalog::sha256(source)
    };
    fs::write(
        bundle.join("project.json"),
        json!({
            "formatVersion": 38,
            "scripting": { "items": [{ "id": id, "file": file, "kind": "script", "name": "Synthetic",
                "fingerprint": fingerprint }] }
        })
        .to_string(),
    )
    .unwrap();
    let session = ProjectSession::new(ProjectDocument::open(&bundle).unwrap());
    (directory, path, session)
}

#[test]
#[ignore = "requires sibling ndms-script-host and its native sandbox"]
fn local_version_access_is_scoped_to_the_reviewed_script() {
    let (root, _, original) = fixture(
        br#"
tool({ name: "Versions", can: "read", run() {
  return typeof nota.list_versions === "function" ? nota.list_versions({}) : "hidden";
}});
"#,
    );
    let saved = ndms_history::save_version(
        original.document(),
        &root.path().join("saved.nota"),
        Some("private note"),
    )
    .unwrap();
    let id = ndms_history::read_history(saved.root())
        .unwrap()
        .head
        .unwrap();
    let mut session = ProjectSession::new(saved);
    let ctx = Context::default();
    let mut panel = ScriptPanel::default();
    panel.sync_project(&session);
    for intent in [Intent::Review(0), Intent::Approve] {
        panel
            .handle(intent, &mut session, &ctx, ScriptTransport::default())
            .unwrap();
    }
    wait_for_approval(&mut panel, &mut session, &ctx);
    let mut run = |panel: &mut ScriptPanel| {
        panel
            .handle(Intent::Run, &mut session, &ctx, ScriptTransport::default())
            .unwrap();
        let deadline = Instant::now() + Duration::from_secs(4);
        while panel.pending.is_some() {
            assert!(Instant::now() < deadline);
            panel.poll(&mut session, &ctx);
            std::thread::sleep(Duration::from_millis(1));
        }
        panel
            .feedback
            .as_ref()
            .unwrap()
            .as_ref()
            .unwrap()
            .outcome
            .result
            .clone()
    };
    assert_eq!(run(&mut panel), "hidden");
    panel.review.as_mut().unwrap().share_versions = Some(Arc::new(()));
    let result = run(&mut panel);
    assert_eq!(result["versions"].as_array().unwrap().len(), 1);
    let entry = &result["versions"][0];
    assert_eq!(entry["id"], id);
    assert_eq!(entry["current"], true);
    assert_eq!(entry["canOpen"], true);
    assert!(result["projectPath"].is_null() && entry["label"].is_null() && entry["note"].is_null());
    assert!(!result.to_string().contains("private note"));
    panel.review.as_mut().unwrap().share_versions = None;
    assert_eq!(run(&mut panel), "hidden");
    let review = panel.review.as_mut().unwrap();
    review.share_versions = Some(Arc::new(()));
    review.revoke();
    assert!(review.share_versions.is_none());
    assert!(!session.can_undo());
}

#[test]
fn review_preserves_bytes_and_rejects_change_and_links_outside_scripting() {
    let (_directory, path, session) = fixture(b"// synthetic\r\n\treturnValue = 1;\n");
    let review = Review::load(&session, 0, &[]).unwrap();
    assert_eq!(review.bundle.source().as_bytes(), fs::read(&path).unwrap());
    assert_eq!(
        display_source(review.bundle.source()),
        "// synthetic\\r\\n\n\\treturnValue = 1;\\n\n"
    );
    assert!(review.approval.is_none());
    assert!(review.verify(&session).is_ok());

    fs::write(&path, b"// changed").unwrap();
    assert!(review.verify(&session).is_err());

    #[cfg(unix)]
    {
        fs::remove_file(&path).unwrap();
        let elsewhere = _directory.path().join("outside.js");
        fs::write(&elsewhere, review.bundle.source().as_bytes()).unwrap();
        std::os::unix::fs::symlink(elsewhere, &path).unwrap();
        assert!(Review::load(&session, 0, &[]).is_err());
    }
}

#[test]
fn refuses_sources_that_cannot_be_reviewed_in_full() {
    let (_directory, path, session) = fixture(&[0xff]);
    assert!(Review::load(&session, 0, &[]).is_err());
    fs::write(&path, [0]).unwrap();
    assert!(Review::load(&session, 0, &[]).is_err());
    fs::write(&path, vec![b'x'; 256 * 1024 + 1]).unwrap();
    assert!(Review::load(&session, 0, &[]).is_err());
}

#[test]
fn stale_intent_and_project_replacement_cannot_keep_a_review() {
    let (_directory, _, mut session) = fixture(b"// synthetic");
    let mut panel = ScriptPanel::default();
    let ctx = Context::default();
    let stamp = session.stamp();
    session
        .apply(stamp, &[Command::SetTempo { bpm: 140.0 }])
        .unwrap();
    panel.dispatch(
        ScriptAction {
            stamp,
            intent: Intent::Review(0),
        },
        &mut session,
        &ctx,
        ScriptTransport::default(),
    );
    assert!(panel.review.is_none());

    panel.dispatch(
        ScriptAction {
            stamp: session.stamp(),
            intent: Intent::Review(0),
        },
        &mut session,
        &ctx,
        ScriptTransport::default(),
    );
    assert!(panel.review.is_some());
    assert!(panel.pending.is_none());
    let document = session.document().clone();
    session.replace(document);
    assert!(!panel.poll(&mut session, &ctx));
    assert!(panel.review.is_none());
}

pub(super) fn wait_for_approval(
    panel: &mut ScriptPanel,
    session: &mut ProjectSession,
    ctx: &Context,
) {
    let limit = Instant::now() + Duration::from_secs(5);
    while panel.pending_approval.is_some() {
        assert!(
            Instant::now() < limit,
            "sandbox verification did not finish"
        );
        assert!(!panel.poll(session, ctx));
        std::thread::sleep(Duration::from_millis(1));
    }
}

pub(crate) fn assert_recovered_script_requires_approval(
    app: &mut crate::Desktop,
    ctx: &Context,
    source: &str,
) {
    use crate::Action;

    let stamp = app.workspace.as_ref().unwrap().session.stamp();
    app.dispatch(
        Action::Script(ScriptAction {
            stamp,
            intent: Intent::Review(0),
        }),
        ctx,
    );
    let bundle = &app.scripts.review.as_ref().unwrap().bundle;
    assert_eq!(bundle.source(), source);
    let fingerprint = bundle.fingerprint();
    for intent in [Intent::Run, Intent::StartWatch] {
        app.dispatch(Action::Script(ScriptAction { stamp, intent }), ctx);
        assert!(matches!(
            &app.scripts.feedback,
            Some(Err(error)) if error == "Approve these bytes first."
        ));
        assert!(!app.scripts.busy());
        assert_eq!(app.workspace.as_ref().unwrap().session.stamp(), stamp);
    }

    let session = &mut app.workspace.as_mut().unwrap().session;
    let host = ScriptHost::new(&session.document().root().join("project.json")).unwrap();
    let verified = host.clone();
    assert!(!host.is_approved(fingerprint));
    app.scripts
        .begin_approval(session, ctx, move || Ok(verified))
        .unwrap();
    wait_for_approval(&mut app.scripts, session, ctx);
    assert!(host.is_approved(fingerprint));
}

#[test]
fn approval_waits_for_successful_verification_without_executing_the_script() {
    let (_directory, path, mut session) = fixture(b"// synthetic");
    let mut panel = ScriptPanel::default();
    let ctx = Context::default();
    panel.sync_project(&session);
    panel
        .handle(
            Intent::Review(0),
            &mut session,
            &ctx,
            ScriptTransport::default(),
        )
        .unwrap();
    let fingerprint = panel.review.as_ref().unwrap().bundle.fingerprint();
    let stamp = session.stamp();
    let manifest = session.document().manifest().clone();
    let host = ScriptHost::new(&path).unwrap();
    let unapproved_host = host.clone();
    let (release, verify) = mpsc::channel();
    panel
        .begin_approval(&session, &ctx, move || {
            verify.recv_timeout(Duration::from_secs(5)).unwrap()
        })
        .unwrap();

    assert!(!panel.poll(&mut session, &ctx));
    assert!(panel.review.as_ref().unwrap().approval.is_none());
    assert!(!unapproved_host.is_approved(fingerprint));
    assert!(
        panel
            .handle(Intent::Run, &mut session, &ctx, ScriptTransport::default())
            .is_err()
    );
    assert!(
        panel
            .begin_approval(&session, &ctx, || unreachable!())
            .is_err()
    );

    release.send(Ok(host)).unwrap();
    wait_for_approval(&mut panel, &mut session, &ctx);
    let review = panel.review.as_ref().unwrap();
    assert!(review.approval.as_ref().unwrap().is_approved(fingerprint));
    assert!(review.inspection.is_none());
    assert!(panel.mcp_publications().next().is_none());
    assert!(panel.feedback.is_none());
    assert_eq!(session.stamp(), stamp);
    assert_eq!(session.document().manifest(), &manifest);
    assert!(!session.can_undo());
}

#[test]
fn failed_sandbox_verification_leaves_the_source_unapproved() {
    let (_directory, _, mut session) = fixture(b"// synthetic");
    let mut panel = ScriptPanel::default();
    let ctx = Context::default();
    panel.sync_project(&session);
    panel
        .handle(
            Intent::Review(0),
            &mut session,
            &ctx,
            ScriptTransport::default(),
        )
        .unwrap();
    panel
        .begin_approval(&session, &ctx, || Err("sandbox unavailable".into()))
        .unwrap();
    wait_for_approval(&mut panel, &mut session, &ctx);

    assert!(panel.review.as_ref().unwrap().approval.is_none());
    assert!(matches!(&panel.feedback, Some(Err(error)) if error == "sandbox unavailable"));
    assert!(
        panel
            .handle(Intent::Run, &mut session, &ctx, ScriptTransport::default())
            .is_err()
    );
}

#[test]
fn stale_results_cannot_approve_a_review() {
    for change in [
        "source",
        "selection",
        "reload",
        "project edit",
        "project replacement",
        "revocation",
    ] {
        let (_directory, path, mut session) = fixture(b"// synthetic");
        if change == "selection" {
            fs::write(path.with_file_name("other.js"), b"// other synthetic").unwrap();
            let mut manifest = session.document().manifest().clone();
            manifest["scripting"]["items"]
                .as_array_mut()
                .unwrap()
                .push(json!({
                    "file": "scripting/other.js"
                }));
            session.replace(session.document().with_manifest(manifest).unwrap());
        }
        let mut panel = ScriptPanel::default();
        let ctx = Context::default();
        panel.sync_project(&session);
        panel
            .handle(
                Intent::Review(0),
                &mut session,
                &ctx,
                ScriptTransport::default(),
            )
            .unwrap();
        let fingerprint = panel.review.as_ref().unwrap().bundle.fingerprint();
        let host = ScriptHost::new(&path).unwrap();
        let unapproved_host = host.clone();
        let (release, verify) = mpsc::channel();
        panel
            .begin_approval(&session, &ctx, move || {
                verify.recv_timeout(Duration::from_secs(5)).unwrap()
            })
            .unwrap();

        match change {
            "source" => fs::write(&path, b"// changed").unwrap(),
            "selection" => {
                panel
                    .handle(
                        Intent::Review(1),
                        &mut session,
                        &ctx,
                        ScriptTransport::default(),
                    )
                    .unwrap();
                assert_eq!(
                    panel.review.as_ref().unwrap().bundle.project_index(),
                    Some(1)
                );
            }
            "reload" => panel
                .handle(
                    Intent::Review(0),
                    &mut session,
                    &ctx,
                    ScriptTransport::default(),
                )
                .unwrap(),
            "project edit" => {
                session
                    .apply(session.stamp(), &[Command::SetTempo { bpm: 140.0 }])
                    .unwrap();
            }
            "project replacement" => session.replace(session.document().clone()),
            "revocation" => panel
                .handle(
                    Intent::Revoke,
                    &mut session,
                    &ctx,
                    ScriptTransport::default(),
                )
                .unwrap(),
            _ => unreachable!(),
        }
        release.send(Ok(host)).unwrap();
        wait_for_approval(&mut panel, &mut session, &ctx);

        assert!(!unapproved_host.is_approved(fingerprint), "{change}");
        assert!(
            panel
                .review
                .as_ref()
                .is_none_or(|review| review.approval.is_none()),
            "{change}"
        );
    }
}

#[test]
fn patch_review_keeps_original_json_and_shows_validation_errors() {
    let (_directory, path, session) = fixture(b"// synthetic");
    let patch_path = path.with_file_name("example.patch.json");
    let bundle = session.document();
    let mut manifest = bundle.manifest().clone();
    manifest["scripting"]["items"][0] = json!({
        "kind": "toolPatch", "file": "scripting/example.patch.json", "name": "Synthetic patch"
    });
    let session = ProjectSession::new(bundle.with_manifest(manifest).unwrap());

    let patch = json!({
        "format": "nota.patch", "formatVersion": 1, "kind": "tool",
        "blocks": [{"id": "start", "type": "event.run"}], "wires": []
    })
    .to_string();
    fs::write(&patch_path, &patch).unwrap();
    let review = Review::load(&session, 0, &[]).unwrap();
    assert_eq!(review.bundle.source(), patch);
    assert!(review.validation_error.is_none());
    assert!(review.approval.is_none());

    fs::write(&patch_path, b"{}").unwrap();
    assert!(review.verify(&session).is_err());
    let invalid = Review::load(&session, 0, &[]).unwrap();
    assert!(invalid.validation_error.is_some());
    assert!(invalid.approval.is_none());
}

#[cfg(any(target_os = "macos", target_os = "linux"))]
mod cancellation;
#[cfg(any(target_os = "macos", target_os = "linux"))]
mod midi_controller;

#[test]
fn project_edit_requests_cancellation_and_waits_for_worker_completion() {
    let (_directory, _, mut session) = fixture(b"// synthetic");
    let mut panel = ScriptPanel::default();
    let ctx = Context::default();
    panel.sync_project(&session);
    let cancel = Cancellation::default();
    let (sender, result) = mpsc::channel();
    panel.pending = Some(Pending {
        started: std::time::Instant::now(),
        take: None,
        recorder: None,
        stamp: session.stamp(),
        cancel: cancel.clone(),
        purpose: Purpose::Run,
        result,
        #[cfg(any(target_os = "macos", target_os = "linux", target_os = "windows"))]
        controller: None,
        mosaic_label: None,
        multisample: None,
        sample: None,
    });

    let edited = session
        .apply(session.stamp(), &[Command::SetTempo { bpm: 140.0 }])
        .unwrap();
    assert!(!panel.poll(&mut session, &ctx));
    assert!(cancel.is_cancelled());
    assert!(
        panel.pending.is_some(),
        "the worker has not finished stopping"
    );
    assert!(
        panel
            .handle(Intent::Run, &mut session, &ctx, ScriptTransport::default())
            .is_err()
    );

    sender.send(Err(ScriptError::Cancelled)).unwrap();
    assert!(!panel.poll(&mut session, &ctx));
    assert!(panel.pending.is_none());
    assert_eq!(session.stamp(), edited);
    assert!(
        panel
            .feedback
            .as_ref()
            .unwrap()
            .as_ref()
            .err()
            .unwrap()
            .contains("project changed")
    );
}

#[cfg(any(target_os = "macos", target_os = "linux"))]
#[test]
#[ignore = "requires sibling ndms-script-host and its native sandbox"]
fn desktop_run_reads_transport_at_dispatch() {
    use crate::{Action, Desktop, Workspace};

    let (_directory, _, mut session) = fixture(
        br#"tool({can:"read", run() {
            const {tracks, ...overview} = nota.get_overview();
            return {overview, transport: nota.get_transport(), selection: nota.get_session_selection()};
        }});"#,
    );
    let mut manifest = session.document().manifest().clone();
    manifest["tracks"] = json!([{"type":1,"name":"Local synth","instrument":{"kind":1}}]);
    session.replace(session.document().with_manifest(manifest).unwrap());
    let ctx = Context::default();
    let mut desktop = Desktop::empty(None, Vec::new());
    desktop.workspace = Some(Workspace::new(session.document().clone(), &ctx, false));
    let session = &desktop.workspace.as_ref().unwrap().session;
    let stamp = session.stamp();
    let track = session.track_id(0).unwrap();
    let dispatch = |desktop: &mut Desktop, intent| {
        desktop.dispatch(Action::Script(ScriptAction { stamp, intent }), &ctx);
    };
    dispatch(&mut desktop, Intent::Review(0));
    dispatch(&mut desktop, Intent::Approve);
    wait_for_approval(
        &mut desktop.scripts,
        &mut desktop.workspace.as_mut().unwrap().session,
        &ctx,
    );

    desktop.playback.playing = true;
    desktop.playback.beat = 12.75;
    desktop.recording.set_loop_record_mode(true).unwrap();
    desktop.view = crate::View::Session;
    desktop.studio.select_slot_for_test(stamp, track, 2);
    dispatch(&mut desktop, Intent::Run);
    desktop.view = crate::View::Arrangement;
    desktop.playback.playing = false;
    desktop.playback.beat = 16.0;
    desktop.recording.set_loop_record_mode(false).unwrap();

    let deadline = Instant::now() + Duration::from_secs(3);
    while desktop.scripts.pending.is_some() {
        assert!(Instant::now() < deadline);
        desktop.poll_panels(&ctx);
        std::thread::sleep(Duration::from_millis(1));
    }
    let outcome = &desktop
        .scripts
        .feedback
        .as_ref()
        .unwrap()
        .as_ref()
        .unwrap()
        .outcome;
    assert_eq!(
        outcome.result,
        json!({
            "overview": {
                "bpm":120, "playing":true, "positionBeats":12.75,
                "masterTrackId":0, "tempoAutomated":false
            },
            "transport": {
                "bpm":120, "playing":true, "positionBeats":12.75,
                "loopEnabled":false, "loopStart":0, "loopEnd":0, "loopRecordReplace":true
            },
            "selection": {"kind":"slot","track":track,"scene":2}
        })
    );
    assert_eq!(outcome.stamp, stamp);
}

#[cfg(any(target_os = "macos", target_os = "linux"))]
#[test]
#[ignore = "requires sibling ndms-script-host and its native sandbox"]
fn approved_event_watch_restores_on_transport_stop_and_disarms_on_close() {
    use std::time::{Duration, Instant};

    let (_directory, _, mut session) = fixture(
        br#"
        on('transportStart', ({beat}) => {
            const {id: trackId} = nota.get_overview().tracks[0];
            nota.set_track_volume({trackId, volume: 0.25});
            nota.set_track_pan({trackId, pan: -0.5});
            nota.set_tempo({bpm: 150 + beat});
            const {playing, positionBeats, bpm, loopRecordReplace} = nota.get_transport();
            log([beat, playing, positionBeats, bpm, loopRecordReplace]);
        });
        on('transportStop', ({beat}) => {
            const {playing, positionBeats, bpm} = nota.get_overview();
            log([beat, playing, positionBeats, bpm]);
            nota.set_tempo({bpm: 200});
        });
        "#,
    );
    session
        .apply(
            session.stamp(),
            &[Command::CreateTrack {
                kind: ndms_session::TrackKind::Audio,
                name: "Listen".into(),
            }],
        )
        .unwrap();
    session.replace(session.document().clone());
    let track = session.track_id(0).unwrap();
    let mut panel = ScriptPanel::default();
    let ctx = Context::default();
    let dispatch = |panel: &mut ScriptPanel, session: &mut ProjectSession, intent| {
        panel.dispatch(
            ScriptAction {
                stamp: session.stamp(),
                intent,
            },
            session,
            &ctx,
            ScriptTransport::default(),
        );
    };
    let transport = |playing, position_beats| ScriptTransport {
        playing,
        position_beats,
        loop_record_replace: true,
        ..Default::default()
    };
    let wait = |panel: &mut ScriptPanel, session: &mut ProjectSession, playing| {
        let deadline = Instant::now() + Duration::from_secs(3);
        while panel.handlers_busy() {
            assert!(Instant::now() < deadline, "event worker did not stop");
            panel.poll_with_transport(
                session,
                &ctx,
                transport(playing, 0.0),
                None,
                None,
                &mut Default::default(),
            );
            std::thread::sleep(Duration::from_millis(1));
        }
        if let Some(Err(error)) = &panel.feedback {
            panic!("{error}");
        }
    };
    let preview = |panel: &ScriptPanel, session: &ProjectSession| {
        panel.listener_preview(session)?.manifest()["transport"]["bpm"].as_f64()
    };
    let manifest = session.document().manifest().clone();

    dispatch(&mut panel, &mut session, Intent::Review(0));
    dispatch(&mut panel, &mut session, Intent::StartWatch);
    assert!(!panel.listens());
    dispatch(&mut panel, &mut session, Intent::Approve);
    wait_for_approval(&mut panel, &mut session, &ctx);
    dispatch(&mut panel, &mut session, Intent::Inspect);
    wait(&mut panel, &mut session, false);
    dispatch(&mut panel, &mut session, Intent::StartWatch);
    assert!(panel.listens());
    panel.poll_with_transport(
        &mut session,
        &ctx,
        transport(false, 0.0),
        None,
        None,
        &mut Default::default(),
    );
    assert!(!panel.handlers_busy());

    panel.poll_with_transport(
        &mut session,
        &ctx,
        transport(true, 2.0),
        None,
        None,
        &mut Default::default(),
    );
    assert!(panel.handlers_busy());
    wait(&mut panel, &mut session, true);
    assert_eq!(preview(&panel, &session), Some(152.0));
    assert!(matches!(
        panel.event_feedback(),
        Some(Ok(result)) if result.outcome.log == ["[2,true,2,152,true]"]
    ));
    assert_eq!(
        panel.mix_previews(&session),
        &[
            (ndms_remote::Fader::Volume(track), 0.25),
            (ndms_remote::Fader::Pan(track), -0.5)
        ]
    );
    assert_eq!(session.document().manifest(), &manifest);

    panel.poll_with_transport(
        &mut session,
        &ctx,
        transport(false, 4.0),
        None,
        None,
        &mut Default::default(),
    );
    assert!(panel.mix_previews(&session).is_empty());
    wait(&mut panel, &mut session, false);
    assert!(matches!(
        panel.event_feedback(),
        Some(Ok(result)) if result.outcome.log == ["[4,false,4,120]"]
    ));
    // The stop puts the start handler's edits back before its own handler sets the tempo:
    // Nota.Scripting/Runtime/ScriptHost.Listeners.cs 176-191.
    assert_eq!(preview(&panel, &session), Some(200.0));

    panel.poll_with_transport(
        &mut session,
        &ctx,
        transport(true, 1.0),
        None,
        None,
        &mut Default::default(),
    );
    wait(&mut panel, &mut session, true);
    assert_eq!(preview(&panel, &session), Some(151.0));
    // The next start keeps what the stop handler set: ScriptHost.Listeners.cs 189.
    assert_eq!(session.document().manifest()["transport"]["bpm"], 200.0);
    dispatch(&mut panel, &mut session, Intent::StopWatch);
    assert!(!panel.listens());
    panel.poll_with_transport(
        &mut session,
        &ctx,
        transport(false, 0.0),
        None,
        None,
        &mut Default::default(),
    );
    assert!(!panel.handlers_busy());

    dispatch(&mut panel, &mut session, Intent::StartWatch);
    panel.poll_with_transport(
        &mut session,
        &ctx,
        transport(false, 0.0),
        None,
        None,
        &mut Default::default(),
    );
    panel.poll_with_transport(
        &mut session,
        &ctx,
        transport(true, 0.0),
        None,
        None,
        &mut Default::default(),
    );
    assert!(panel.handlers_busy());
    // Same call as closing the Scripts panel in the Desktop. Nota.App/MainWindow.Scripts.cs
    // 74-84 leaves the listeners on.
    panel.suspend_interaction();
    wait(&mut panel, &mut session, true);
    assert!(panel.listens());
    assert_eq!(preview(&panel, &session), Some(150.0));

    panel.poll_with_transport(
        &mut session,
        &ctx,
        transport(false, 0.0),
        None,
        None,
        &mut Default::default(),
    );
    wait(&mut panel, &mut session, false);
    panel.poll_with_transport(
        &mut session,
        &ctx,
        transport(true, 7.0),
        None,
        None,
        &mut Default::default(),
    );
    assert!(panel.handlers_busy());
    panel.poll_with_transport(
        &mut session,
        &ctx,
        transport(false, 8.0),
        None,
        None,
        &mut Default::default(),
    );
    panel.poll_with_transport(
        &mut session,
        &ctx,
        transport(true, 9.0),
        None,
        None,
        &mut Default::default(),
    );
    wait(&mut panel, &mut session, true);
    assert_eq!(preview(&panel, &session), Some(159.0));
    assert!(matches!(
        panel.event_feedback(),
        Some(Ok(result)) if result.outcome.log == ["[9,true,0,159,true]"]
    ));

    panel.poll_with_transport(
        &mut session,
        &ctx,
        transport(false, 10.0),
        None,
        None,
        &mut Default::default(),
    );
    assert!(panel.handlers_busy());
    dispatch(&mut panel, &mut session, Intent::Revoke);
    wait(&mut panel, &mut session, false);
    assert!(!panel.listens());
    assert!(panel.review.as_ref().unwrap().approval.is_none());
    dispatch(&mut panel, &mut session, Intent::StartWatch);
    assert!(!panel.listens());

    let mut kept = manifest;
    kept["transport"]["bpm"] = json!(200.0);
    assert_eq!(session.document().manifest(), &kept);
    assert!(!session.can_undo());
}

#[cfg(any(target_os = "macos", target_os = "linux"))]
#[test]
#[ignore = "requires sibling ndms-script-host and its native sandbox"]
fn closing_scripts_dock_keeps_the_watch_on() {
    use std::time::{Duration, Instant};

    use crate::{Action, Desktop, Workspace};
    use egui::accesskit::{Action as AccessAction, ActionRequest, NodeId};

    let (_directory, _, session) = fixture(b"on('transportStart', () => log('started'));");
    let ctx = Context::default();
    theme::install_offscreen(&ctx, false);
    ctx.enable_accesskit();
    ctx.style_mut(|style| style.animation_time = 0.0);
    let mut desktop = Desktop::empty(None, Vec::new());
    desktop.workspace = Some(Workspace::new(session.document().clone(), &ctx, false));
    desktop.scripts_visible = true;

    let frame = |desktop: &mut Desktop, click: Option<NodeId>| {
        let mut actions = Vec::new();
        let output = ctx.run(
            egui::RawInput {
                screen_rect: Some(egui::Rect::from_min_size(
                    egui::Pos2::ZERO,
                    egui::vec2(1280.0, 900.0),
                )),
                events: click
                    .map(|target| {
                        egui::Event::AccessKitActionRequest(ActionRequest {
                            action: AccessAction::Click,
                            target,
                            data: None,
                        })
                    })
                    .into_iter()
                    .collect(),
                ..Default::default()
            },
            |ctx| desktop.draw(ctx, &mut actions),
        );
        for action in actions {
            if let Action::Script(_) = action {
                desktop.dispatch(action, &ctx);
            }
        }
        output.platform_output.accesskit_update.unwrap().nodes
    };
    frame(&mut desktop, None);

    let session = &mut desktop.workspace.as_mut().unwrap().session;
    for intent in [Intent::Review(0), Intent::Approve, Intent::Inspect] {
        if matches!(intent, Intent::Inspect) {
            wait_for_approval(&mut desktop.scripts, session, &ctx);
        }
        desktop.scripts.dispatch(
            ScriptAction {
                stamp: session.stamp(),
                intent,
            },
            session,
            &ctx,
            ScriptTransport::default(),
        );
    }
    let deadline = Instant::now() + Duration::from_secs(3);
    while desktop.scripts.pending.is_some() {
        assert!(Instant::now() < deadline);
        desktop.scripts.poll(session, &ctx);
        std::thread::sleep(Duration::from_millis(1));
    }
    desktop.scripts.dispatch(
        ScriptAction {
            stamp: session.stamp(),
            intent: Intent::StartWatch,
        },
        session,
        &ctx,
        ScriptTransport::default(),
    );
    assert!(desktop.scripts.listens());

    frame(&mut desktop, None);
    let close = frame(&mut desktop, None)
        .into_iter()
        .find_map(|(id, node)| (node.label() == Some("Close Scripts")).then_some(id))
        .expect("Scripts dock close control");
    frame(&mut desktop, Some(close));
    assert!(!desktop.scripts_visible);
    // Nota.App/MainWindow.Scripts.cs 74-84 only saves and hides.
    assert!(desktop.scripts.listens());

    desktop.dispatch(Action::OpenScripts, &ctx);
    let reopened = frame(&mut desktop, None);
    assert!(
        reopened
            .iter()
            .any(|(_, node)| node.label() == Some("Stop event watch"))
    );
    assert!(desktop.scripts.listens());
}

#[cfg(any(target_os = "macos", target_os = "linux"))]
mod destroy_confirmation;
mod filled_editor;

#[test]
#[ignore = "requires sibling ndms-script-host and its native sandbox"]
fn midi_route_batch_rechecks_playback_at_poll_and_confirmation() {
    for (access, extra_edit) in [
        ("change", "nota.set_tempo({bpm:145});"),
        ("destroy", "nota.remove_track({trackId:tracks[1].id});"),
    ] {
        let source = format!(
            "tool({{can:{access:?},run() {{
                const tracks = nota.get_overview().tracks;
                nota.set_external_midi_role({{trackId:tracks[0].id,role:'Spare'}});
                {extra_edit}
            }}}});"
        );
        let (_directory, _, mut session) = fixture(source.as_bytes());
        let mut manifest = session.document().manifest().clone();
        manifest["tracks"] = json!([
            {"type":1,"name":"External","instrument":{"kind":19}},
            {"type":0,"name":"Audio"}
        ]);
        manifest["midiOutputRoles"] = json!([{"id":"spare","name":"Spare","outputUid":""}]);
        session.replace(session.document().with_manifest(manifest.clone()).unwrap());

        let mut panel = ScriptPanel::default();
        let ctx = Context::default();
        let stopped = ScriptTransport::default();
        let playing = ScriptTransport {
            playing: true,
            ..stopped
        };
        let dispatch = |panel: &mut ScriptPanel, session: &mut ProjectSession, intent, live| {
            panel.dispatch(
                ScriptAction {
                    stamp: session.stamp(),
                    intent,
                },
                session,
                &ctx,
                live,
            )
        };
        for intent in [Intent::Review(0), Intent::Approve] {
            assert!(!dispatch(&mut panel, &mut session, intent, stopped));
        }
        wait_for_approval(&mut panel, &mut session, &ctx);
        let stamp = session.stamp();
        assert!(!dispatch(&mut panel, &mut session, Intent::Run, stopped));
        assert!(panel.pending.is_some());
        let destructive = access == "destroy";
        let deadline = Instant::now() + Duration::from_secs(5);
        while panel.pending.is_some() {
            assert!(Instant::now() < deadline, "script did not finish");
            panel.poll_with_transport(
                &mut session,
                &ctx,
                if destructive { stopped } else { playing },
                None,
                None,
                &mut Default::default(),
            );
            std::thread::sleep(Duration::from_millis(1));
        }
        if destructive {
            let id = panel.confirmation.as_ref().unwrap().id;
            assert!(!dispatch(
                &mut panel,
                &mut session,
                Intent::ResolveEdits { id, confirm: true },
                playing
            ));
        }
        assert!(panel.confirmation.is_none());
        assert!(
            matches!(&panel.feedback, Some(Err(reason)) if reason.contains("current stopped transport state")),
            "{access}"
        );
        assert_eq!(session.stamp(), stamp);
        assert_eq!(session.document().manifest(), &manifest);
        assert!(!session.can_undo());
    }
}

mod import_and_reopen;
mod library_workflow;

#[cfg(any(target_os = "macos", target_os = "linux"))]
#[test]
#[ignore = "requires sibling ndms-script-host and its native sandbox"]
fn desktop_stopped_capture_inserts_one_empty_scene() {
    use crate::{Action, Desktop, Workspace};

    let (_directory, _, session) = fixture(
        br#"tool({can:"change", run() {
            const row = nota.capture_scene({at:1});
            return {row, filled:nota.get_session().filledSlots.length};
        }});"#,
    );
    let ctx = Context::default();
    let mut desktop = Desktop::empty(None, Vec::new());
    desktop.scripts_visible = true;
    desktop.workspace = Some(Workspace::new(session.document().clone(), &ctx, false));
    let stamp = desktop.workspace.as_ref().unwrap().session.stamp();
    let dispatch = |desktop: &mut Desktop, intent| {
        desktop.dispatch(Action::Script(ScriptAction { stamp, intent }), &ctx);
    };
    dispatch(&mut desktop, Intent::Review(0));
    dispatch(&mut desktop, Intent::Approve);
    wait_for_approval(
        &mut desktop.scripts,
        &mut desktop.workspace.as_mut().unwrap().session,
        &ctx,
    );
    dispatch(&mut desktop, Intent::Run);
    let deadline = Instant::now() + Duration::from_secs(3);
    while desktop.scripts.pending.is_some() {
        assert!(Instant::now() < deadline);
        desktop.poll_panels(&ctx);
        std::thread::sleep(Duration::from_millis(1));
    }
    let result = desktop.scripts.feedback.as_ref().unwrap().as_ref().unwrap();
    assert_eq!(result.outcome.result, json!({"row":1,"filled":0}));
    let session = &mut desktop.workspace.as_mut().unwrap().session;
    assert_eq!(session.document().manifest()["sceneCount"], 9);
    session.undo(session.stamp()).unwrap();
    assert!(!session.can_undo());
}

#[test]
fn palette_refuses_run_without_current_review_approval_and_inspection() {
    let (_directory, source, mut session) = fixture(b"// synthetic");
    let ctx = Context::default();
    let mut panel = ScriptPanel::default();
    let tool = PaletteTool::synthetic_form(
        &session,
        serde_json::from_value(json!({
            "name":"Synthetic", "can":"destroy"
        }))
        .unwrap(),
    );
    panel.sync_project(&session);
    panel
        .handle(
            Intent::Review(0),
            &mut session,
            &ctx,
            ScriptTransport::default(),
        )
        .unwrap();
    assert!(panel.palette_tool(&session).is_none());

    let review = panel.review.as_mut().unwrap();
    let inert = ScriptHost::new(&source).unwrap();
    inert.approve(review.bundle.fingerprint());
    review.approval = Some(inert);
    assert!(
        panel.palette_tool(&session).is_none(),
        "approval alone cannot substitute for inspection"
    );

    let stamp = session.stamp();
    panel.dispatch(
        tool.run(serde_json::Map::new()),
        &mut session,
        &ctx,
        ScriptTransport::default(),
    );
    assert!(panel.pending.is_none());
    assert!(panel.confirmation.is_none());
    assert_eq!(session.stamp(), stamp);
    assert!(!session.can_undo());
}

#[cfg(any(target_os = "macos", target_os = "linux"))]
#[test]
#[ignore = "requires sibling ndms-script-host and its native sandbox"]
fn source_share_requires_explicit_scripts_panel_run() {
    let source = br#"tool({ name: "Source probe", can: "read", run() {
        return nota.read_user_tool?.() ?? "hidden";
    }});"#;
    let (_directory, _, mut session) = fixture(source);
    let ctx = Context::default();
    let mut panel = ScriptPanel::default();
    panel.sync_project(&session);
    for intent in [Intent::Review(0), Intent::Approve] {
        panel
            .handle(intent, &mut session, &ctx, ScriptTransport::default())
            .unwrap();
    }
    wait_for_approval(&mut panel, &mut session, &ctx);
    let mut run = |intent| {
        panel
            .handle(intent, &mut session, &ctx, ScriptTransport::default())
            .unwrap();
        let deadline = Instant::now() + Duration::from_secs(4);
        while panel.pending.is_some() {
            assert!(Instant::now() < deadline);
            panel.poll(&mut session, &ctx);
            std::thread::sleep(Duration::from_millis(1));
        }
        panel.feedback.take()
    };
    run(Intent::Inspect);
    assert_eq!(run(Intent::Run).unwrap().unwrap().outcome.result, "hidden");
    let shared = run(Intent::RunWithSources(None))
        .unwrap()
        .unwrap()
        .outcome
        .result;
    assert_eq!(shared["source"], std::str::from_utf8(source).unwrap());
    assert_eq!(shared["name"], "Synthetic");
    assert!(shared["draftSource"].is_null() && shared["draftRequest"].is_null());
    assert_eq!(run(Intent::Run).unwrap().unwrap().outcome.result, "hidden");
}

#[cfg(any(target_os = "macos", target_os = "linux"))]
#[test]
#[ignore = "requires sibling ndms-script-host and its native sandbox"]
fn plain_script_reads_only_its_own_source_in_an_explicit_reviewed_run() {
    let source = r#"
        if (typeof nota.list_user_tools === "function" && typeof nota.read_user_tool === "function") {
            let denied = false;
            try { nota.read_user_tool({id: "61be3228-b042-48c9-9238-e539a2f34e13"}); }
            catch (_) { denied = true; }
            const list = nota.list_user_tools();
            log(JSON.stringify({list, defaultRead: nota.read_user_tool(),
                byId: nota.read_user_tool({id: list[0].id}), denied}));
        } else {
            log("hidden");
        }
    "#;
    let (_directory, path, mut session) = fixture(source.as_bytes());
    let other_id = "61be3228-b042-48c9-9238-e539a2f34e13";
    let other_file = format!("scripting/{other_id}.js");
    fs::write(
        session.document().root().join(&other_file),
        "// unreviewed sibling",
    )
    .unwrap();
    let mut manifest = session.document().manifest().clone();
    manifest["scripting"]["items"]
        .as_array_mut()
        .unwrap()
        .push(json!({
            "id": other_id, "file": other_file, "kind": "script", "name": "Unreviewed sibling",
        }));
    session.replace(session.document().with_manifest(manifest).unwrap());

    let ctx = Context::default();
    let mut panel = ScriptPanel::default();
    let transport = ScriptTransport::default();
    panel.sync_project(&session);
    for intent in [Intent::Review(0), Intent::Approve] {
        panel.handle(intent, &mut session, &ctx, transport).unwrap();
    }
    wait_for_approval(&mut panel, &mut session, &ctx);

    let own_id = "2ccb2eb5-0561-4051-a9ec-45b007cdb9d9";
    let draft = ScriptHost::new(&installed_worker().unwrap())
        .unwrap()
        .check_javascript("// draft text".into(), &Cancellation::default())
        .unwrap();
    panel
        .stage_mcp_javascript(&session, Some(own_id), draft, "draft request")
        .unwrap();
    let sibling = ScriptHost::new(&installed_worker().unwrap())
        .unwrap()
        .check_javascript("// sibling draft".into(), &Cancellation::default())
        .unwrap();
    panel
        .stage_mcp_javascript(&session, Some(other_id), sibling, "sibling request")
        .unwrap();

    let run = |panel: &mut ScriptPanel, session: &mut ProjectSession, intent| {
        panel.handle(intent, session, &ctx, transport)?;
        let deadline = Instant::now() + Duration::from_secs(4);
        while panel.pending.is_some() {
            assert!(Instant::now() < deadline);
            panel.poll(session, &ctx);
            std::thread::sleep(Duration::from_millis(1));
        }
        panel.feedback.take().transpose()
    };
    assert!(run(&mut panel, &mut session, Intent::RunWithSources(None)).is_err());
    run(&mut panel, &mut session, Intent::Inspect).unwrap();
    let stamp = session.stamp();

    assert_eq!(
        run(&mut panel, &mut session, Intent::Run)
            .unwrap()
            .unwrap()
            .outcome
            .log,
        ["hidden"]
    );
    let outcome = run(&mut panel, &mut session, Intent::RunWithSources(None))
        .unwrap()
        .unwrap()
        .outcome;
    assert_eq!(outcome.log.len(), 1);
    let read = json!({
        "id": own_id, "name": "Synthetic", "source": source,
        "draftSource": "// draft text", "draftRequest": "draft request",
        "declarationJson": null,
    });
    assert_eq!(
        serde_json::from_str::<Value>(&outcome.log[0]).unwrap(),
        json!({
            "list": [{
                "id": own_id, "name": "Synthetic", "slug": null, "kind": "script",
                "can": null, "enabled": true, "trust": "allowed", "hasDraft": true,
            }],
            "defaultRead": read, "byId": read, "denied": true,
        })
    );
    assert_eq!(
        run(&mut panel, &mut session, Intent::Run)
            .unwrap()
            .unwrap()
            .outcome
            .log,
        ["hidden"]
    );
    assert!(panel.mcp_source_share(&session).is_none());
    assert!(panel.palette_tool(&session).is_none());
    assert_eq!(session.stamp(), stamp);
    assert!(!session.can_undo());

    fs::write(path, "// changed after review").unwrap();
    assert!(run(&mut panel, &mut session, Intent::RunWithSources(None)).is_err());
}

#[cfg(any(target_os = "macos", target_os = "linux"))]
#[test]
#[ignore = "requires sibling ndms-script-host and its native sandbox"]
fn f2327_midi_runs_use_defaults_declaration_order_and_one_undo_per_movement() {
    use crate::midi_monitor::tool_learn::Trigger;
    use ndms_session::LaunchSource;

    let (_directory, _, mut session) = fixture(
        br#"
        // ScriptingService.cs 318-330: "Set tempo" clashes with built-in set_tempo.
        tool({ name: "Change tempo", params: {
            enabled: yesNo(true), z_first: int(80, 160, 111), a_later: number(80, 160, 99)
        }, run({enabled, z_first, a_later}) {
            if (!enabled || a_later !== 99) throw Error("changed the wrong parameter");
            if (nota.list_midi_outputs()[0].uid !== "midi-output-29") throw Error("missing shared output");
            nota.set_tempo({bpm: z_first});
        }});
    "#,
    );
    let mut panel = ScriptPanel::default();
    let ctx = Context::default();
    let transport = ScriptTransport::default();
    panel.sync_project(&session);
    for intent in [Intent::Review(0), Intent::Approve] {
        panel.handle(intent, &mut session, &ctx, transport).unwrap();
    }
    wait_for_approval(&mut panel, &mut session, &ctx);
    let mut server = ndms_mcp::McpServer::start(0).unwrap();
    server.set_midi_route_view_and_scripts(
        Some(ndms_mcp::MidiRouteView {
            generation: session.stamp().generation,
            selected_outputs: vec![ndms_mcp::SelectedMidiOutput {
                handle: 29,
                project_uid: "synthetic-id".into(),
                name: String::new(),
                allow_edit: false,
            }],
            selected_inputs: Vec::new(),
            allow_input_edit: false,
            allow_role_edit: false,
            allow_role_delete: false,
        }),
        ndms_mcp::ScriptMidiAccess::List,
    );
    let wait = |panel: &mut ScriptPanel, session: &mut ProjectSession| {
        let deadline = Instant::now() + Duration::from_secs(6);
        loop {
            panel.poll_with_transport(
                session,
                &ctx,
                transport,
                None,
                Some(&server),
                &mut Default::default(),
            );
            if panel.pending.is_none() {
                break;
            }
            assert!(Instant::now() < deadline, "controller run did not finish");
            std::thread::sleep(Duration::from_millis(2));
        }
        if let Some(Err(error)) = &panel.feedback {
            panic!("{error}");
        }
    };
    panel
        .handle(Intent::Inspect, &mut session, &ctx, transport)
        .unwrap();
    wait(&mut panel, &mut session);

    let id = panel.midi_learn_target(&session).unwrap().id;
    let queue = |panel: &mut ScriptPanel, session: &ProjectSession, values: &[Option<f64>]| {
        panel.queue_midi_tools(
            session,
            &ctx,
            values
                .iter()
                .map(|&value| Trigger {
                    stamp: session.stamp(),
                    id: id.clone(),
                    source: if value.is_some() {
                        LaunchSource::Cc {
                            channel: 0,
                            number: 12,
                        }
                    } else {
                        LaunchSource::Note {
                            channel: 0,
                            number: 60,
                        }
                    },
                    value,
                })
                .collect(),
        );
    };
    let tempo =
        |session: &ProjectSession| session.document().manifest()["transport"]["bpm"].as_f64();
    let initial = tempo(&session);
    queue(&mut panel, &session, &[None]);
    wait(&mut panel, &mut session);
    assert_eq!(tempo(&session), Some(111.0));
    session.undo(session.stamp()).unwrap();
    assert_eq!(tempo(&session), initial);

    queue(&mut panel, &session, &[Some(0.0), Some(0.5)]);
    wait(&mut panel, &mut session);
    assert_eq!(tempo(&session), Some(120.0));
    queue(&mut panel, &session, &[Some(1.0)]);
    wait(&mut panel, &mut session);
    assert_eq!(tempo(&session), Some(160.0));
    session.undo(session.stamp()).unwrap();
    assert_eq!(tempo(&session), initial);
    session.redo(session.stamp()).unwrap();
    assert_eq!(tempo(&session), Some(160.0));

    queue(&mut panel, &session, &[Some(0.25)]);
    wait(&mut panel, &mut session);
    assert_eq!(tempo(&session), Some(100.0));
    session
        .apply(session.stamp(), &[Command::SetMasterVolume { volume: 0.5 }])
        .unwrap();
    queue(&mut panel, &session, &[Some(0.75)]);
    wait(&mut panel, &mut session);
    assert_eq!(tempo(&session), Some(140.0));
    session.undo(session.stamp()).unwrap();
    assert_eq!(tempo(&session), Some(100.0));
    assert_eq!(
        session.document().manifest()["transport"]["masterVolume"],
        0.5
    );

    queue(&mut panel, &session, &[Some(0.125)]);
    wait(&mut panel, &mut session);
    assert_eq!(tempo(&session), Some(90.0));
    queue(&mut panel, &session, &[Some(1.0)]);
    let review = panel.review.as_ref().unwrap();
    let host = review.approval.as_ref().unwrap();
    host.revoke(review.bundle.fingerprint());
    host.approve(review.bundle.fingerprint());
    wait(&mut panel, &mut session);
    assert_eq!(tempo(&session), Some(90.0));
    queue(&mut panel, &session, &[Some(0.875)]);
    wait(&mut panel, &mut session);
    assert_eq!(tempo(&session), Some(150.0));
    session.undo(session.stamp()).unwrap();
    assert_eq!(tempo(&session), Some(90.0));
}

#[cfg(any(target_os = "macos", target_os = "linux"))]
#[test]
#[ignore = "requires sibling ndms-script-host and its native sandbox"]
fn script_live_reads_require_current_desktop_grants_through_commit() {
    use ndms_mcp::{AudioInputView, CpuLoad, EngineDiagnosticsView, MeterLevels, MeterView};

    let (_dir, _, mut session) = fixture(
        br#"
        tool({can:"change", run() {
            const trackId = nota.get_overview().tracks[0].id;
            if (!nota.get_master_meter) return nota.list_plugins || nota.get_midi_activity ? "unexpected" : "hidden";
            let rejected = false;
            try { nota.get_track_meter({trackId: 0}); } catch { rejected = true; }
            const portUid = nota.list_midi_devices()[0].uid;
            const outputUid = nota.list_midi_outputs()[0].uid;
            nota.set_external_midi({trackId:nota.get_overview().tracks[1].id,outputUid});
            let blocked = false;
            try { nota.get_controller_focus({portUid:"test:unshared"}); } catch { blocked = true; }
            const controller = [nota.get_midi_activity()[0].number, nota.get_midi_mappings()[0].channel,
                nota.get_controller_focus({portUid}).section, nota.list_controllers()[0].profileId,
                nota.list_controller_profiles().profiles[0].id, blocked, typeof nota.clear_midi_activity];
            const plugin = nota.list_plugins()[0];
            const index = nota.find_plugin({identifier:plugin.id});
            const downloads = nota.list_downloads({source:"packs",filter:"kit"});
            nota.set_tempo({bpm:151});
            return {controller, rejected, track: nota.get_track_meter({trackId}).rmsL,
                master: nota.get_master_meter().peakR, inputs: nota.list_audio_inputs(),
                fonts: nota.list_system_fonts(), preset: nota.list_user_presets()[0].displayName,
                plugin: index === plugin.index && plugin.id, kit: downloads.items[0].id,
                rate: nota.get_engine_info().sampleRate, load: nota.get_cpu_load().dspLoad};
        }});
    "#,
    );
    let mut manifest = session.document().manifest().clone();
    manifest["tracks"] = json!([{"type":0,"name":"Local"},
        {"type":1,"name":"Keys","instrument":{"kind":19,"externalMidi":{}}}]);
    session.replace(session.document().with_manifest(manifest).unwrap());
    let ctx = Context::default();
    let mut panel = ScriptPanel::default();
    panel.sync_project(&session);
    for intent in [Intent::Review(0), Intent::Approve] {
        panel
            .handle(intent, &mut session, &ctx, ScriptTransport::default())
            .unwrap();
    }
    wait_for_approval(&mut panel, &mut session, &ctx);
    let stamp = session.stamp();
    let mut server = McpServer::start(0).unwrap();
    server
        .set_system_fonts(Some(vec!["Fixture Family".into()].into()))
        .unwrap();
    let params: Vec<_> = ndms_effects::builtin_parameters(4)
        .unwrap()
        .iter()
        .map(|parameter| f64::from(parameter.default))
        .collect();
    let preset = ndms_mcp::UserPreset::new(
        "Fixture Utility".into(),
        ndms_session::DeviceKind::Audio,
        4,
        &params,
    )
    .unwrap();
    server.set_user_presets(Some(&[preset]));
    let plugin = ndms_mcp::ApprovedPlugin::new(
        ndms_session::PluginId::Vst2(11),
        "Fixture Delay".into(),
        false,
        1,
    )
    .unwrap();
    server.set_plugin_catalog(stamp.generation, Some(vec![plugin]), Default::default());
    server.set_download_catalog(Some(
        ndms_mcp::DownloadCatalog::new(
            vec![ndms_mcp::DownloadEntry {
                source: ndms_mcp::DownloadSource::Packs,
                id: "kit".into(),
                name: "Fixture Kit".into(),
                version: "1".into(),
                installed_version: None,
                available: true,
            }],
            false,
        )
        .unwrap(),
    ));
    let run = |panel: &mut ScriptPanel, session: &mut ProjectSession, server: &McpServer| {
        panel.dispatch_local(
            ScriptAction {
                stamp,
                intent: Intent::Run,
            },
            session,
            &ctx,
            ScriptTransport::default(),
            None,
            |session| {
                let readings = ndms_mcp::ControllerReadSnapshot {
                    devices: json!([{"uid":"test:keys"}]),
                    controllers: json!([{"profileId":"fixture"}]),
                    profiles: json!({"profiles":[{"id":"fixture"}],"warnings":[]}),
                    mappings: json!([{"channel":4}]),
                    activity: json!([{"number":68}]),
                    focus: json!({"section":"audio"}),
                };
                (
                    server.script_appearance_publication(),
                    server.script_live_with_controllers(session, Some(readings)),
                    None,
                    None,
                )
            },
        );
        // Hold the delivered worker result until the test drives the normal desktop poll.
        let pending = panel.pending.as_mut().expect("started");
        let staged = pending
            .result
            .recv_timeout(Duration::from_secs(6))
            .unwrap()
            .unwrap();
        let (tx, rx) = mpsc::channel();
        pending.result = rx;
        assert!(tx.send(Ok(staged)).is_ok());
    };
    run(&mut panel, &mut session, &server);
    assert!(!panel.poll(&mut session, &ctx));
    assert_eq!(
        panel
            .feedback
            .as_ref()
            .unwrap()
            .as_ref()
            .unwrap()
            .outcome
            .result,
        "hidden"
    );
    let meter = MeterLevels {
        peak_l: 0.75,
        peak_r: 0.5,
        rms_l: 0.25,
        rms_r: 0.125,
    };
    let levels = MeterView {
        stamp,
        tracks: [(session.track_id(0).unwrap(), meter)].into(),
        master: meter,
    };
    server
        .set_audio_input_view(Some(AudioInputView {
            stamp,
            channels: vec![Some("L".into())],
        }))
        .unwrap();
    server
        .set_engine_diagnostics(Some(EngineDiagnosticsView {
            stamp,
            sample_rate: 48000,
            xruns: 0,
            cpu_load: Some(CpuLoad {
                dsp_load: 0.125,
                process_cpu: None,
                logical_cpus: 4,
            }),
        }))
        .unwrap();
    server.set_controller_grants(ndms_mcp::ControllerGrants {
        share: true,
        ..Default::default()
    });
    server.share_controllers_with_scripts(Some(stamp.generation));
    server.share_catalogs_with_scripts(Some(stamp.generation));
    server.set_meter_view(Some(levels.clone())).unwrap();
    let share = |server: &mut McpServer, access| {
        server.set_midi_route_view_and_scripts(
            Some(ndms_mcp::MidiRouteView {
                generation: stamp.generation,
                selected_inputs: Vec::new(),
                selected_outputs: vec![ndms_mcp::SelectedMidiOutput {
                    handle: 37,
                    project_uid: "synthetic-output".into(),
                    name: String::new(),
                    allow_edit: true,
                }],
                allow_input_edit: false,
                allow_role_edit: false,
                allow_role_delete: false,
            }),
            access,
        )
    };
    let share_output = |server: &mut McpServer| share(server, ndms_mcp::ScriptMidiAccess::Edit);
    share_output(&mut server);
    run(&mut panel, &mut session, &server);
    share(&mut server, ndms_mcp::ScriptMidiAccess::Suspended);
    share_output(&mut server);
    assert!(!panel.poll(&mut session, &ctx));
    assert_eq!(session.stamp(), stamp);
    assert!(!session.can_undo());
    run(&mut panel, &mut session, &server);
    server.set_midi_route_view(None);
    share_output(&mut server);
    assert!(!panel.poll(&mut session, &ctx));
    assert_eq!(session.stamp(), stamp);
    assert!(!session.can_undo());
    run(&mut panel, &mut session, &server);
    server.share_controllers_with_scripts(None);
    server.share_controllers_with_scripts(Some(stamp.generation));
    assert!(!panel.poll(&mut session, &ctx));
    assert_eq!(session.stamp(), stamp);
    assert!(!session.can_undo());
    run(&mut panel, &mut session, &server);
    server.share_catalogs_with_scripts(None);
    server.share_catalogs_with_scripts(Some(stamp.generation));
    assert!(!panel.poll(&mut session, &ctx));
    assert_eq!(session.stamp(), stamp);
    assert!(!session.can_undo());
    run(&mut panel, &mut session, &server);
    server.set_meter_view(None).unwrap();
    server.set_meter_view(Some(levels)).unwrap();
    assert!(!panel.poll(&mut session, &ctx));
    assert!(
        panel
            .feedback
            .as_ref()
            .unwrap()
            .as_ref()
            .err()
            .unwrap()
            .contains("no longer shared")
    );
    assert_eq!(session.stamp(), stamp);
    assert!(!session.can_undo());

    run(&mut panel, &mut session, &server);
    assert!(panel.poll(&mut session, &ctx));
    assert_eq!(
        panel
            .feedback
            .as_ref()
            .unwrap()
            .as_ref()
            .unwrap()
            .outcome
            .result,
        json!({
            "rejected":true,"track":0.25,"master":0.5,"inputs":[{"index":1,"name":"L"}],
            "rate":48000,"load":0.125,"fonts":["Fixture Family"],"preset":"Fixture Utility",
            "controller":[68,4,"audio","fixture","fixture",true,"undefined"],
            "plugin":"vst2:0000000b","kit":"kit"
        })
    );
    assert_eq!(
        session.document().manifest()["transport"]["bpm"].as_f64(),
        Some(151.)
    );
    let saved = &session.document().manifest()["tracks"][1]["instrument"]["externalMidi"];
    assert_eq!(saved["outputUid"], "synthetic-output");
    assert_eq!(saved["channel"], 1);
    session.undo(session.stamp()).unwrap();
    assert!(!session.can_undo());
    assert_eq!(
        session.document().manifest()["tracks"][1]["instrument"]["externalMidi"],
        json!({})
    );
    server.set_midi_route_view(None);
    server.share_catalogs_with_scripts(None);
    assert!(server.script_live_publication(&session).is_none());
}

#[test]
fn f2310_source_shortcut_stops_the_midi_run_offered_by_the_button() {
    let (_directory, inert_path, mut session) = fixture(b"// synthetic MIDI run");
    let ctx = Context::default();
    ctx.enable_accesskit();
    theme::install_offscreen(&ctx, false);
    let mut panel = ScriptPanel::default();
    panel.sync_project(&session);
    panel.review = Some(Review::load(&session, 0, &[]).unwrap());
    let host = ScriptHost::new(&inert_path).unwrap();
    panel.begin_approval(&session, &ctx, || Ok(host)).unwrap();
    wait_for_approval(&mut panel, &mut session, &ctx);
    let review = panel.review.as_ref().unwrap();
    let approval = review
        .approval
        .as_ref()
        .unwrap()
        .approval_lease(review.bundle.fingerprint())
        .unwrap();
    let (_sender, result) = mpsc::channel();
    let cancel = Cancellation::default();
    panel.pending = Some(Pending {
        started: std::time::Instant::now(),
        take: None,
        recorder: None,
        stamp: session.stamp(),
        cancel: cancel.clone(),
        purpose: Purpose::Midi(midi_runs::Active {
            id: "synthetic".into(),
            approval,
            movement: None,
        }),
        result,
        #[cfg(any(target_os = "macos", target_os = "linux", target_os = "windows"))]
        controller: None,
        mosaic_label: None,
        multisample: None,
        sample: None,
    });

    let analysis = crate::analysis::AnalysisPanel::default();
    let frame = ctx.run(egui::RawInput::default(), |ctx| {
        egui::CentralPanel::default().show(ctx, |ui| {
            panel.show(ui, &session, false, None, &analysis, None);
        });
    });
    assert!(
        frame
            .platform_output
            .accesskit_update
            .unwrap()
            .nodes
            .iter()
            .any(|(_, node)| { node.label() == Some("Stop script") && !node.is_disabled() })
    );
    let editor = panel.source_editor.expect("the reviewed source is shown");
    ctx.memory_mut(|memory| memory.request_focus(editor));
    let mut action = None;
    let _ = ctx.run(
        egui::RawInput {
            events: vec![egui::Event::Key {
                key: egui::Key::Enter,
                physical_key: Some(egui::Key::Enter),
                pressed: true,
                repeat: false,
                modifiers: egui::Modifiers::CTRL,
            }],
            ..Default::default()
        },
        |ctx| {
            action = panel.source_shortcut(ctx, &session);
        },
    );
    panel.dispatch(
        action.expect("Ctrl+Enter stops the pending MIDI run"),
        &mut session,
        &ctx,
        ScriptTransport::default(),
    );
    assert!(cancel.is_cancelled());
}

#[test]
fn f2310_review_reveals_the_reported_line_and_discards_stale_results() {
    use eframe::egui::{RawInput, Rect, Shape, pos2};

    let source = format!(
        "{}throw Error('synthetic');\n",
        "// synthetic line for paging and scrolling\n".repeat(140)
    );
    let (_directory, _, mut session) = fixture(source.as_bytes());
    let ctx = Context::default();
    theme::install_offscreen(&ctx, false);
    ctx.style_mut(|style| style.animation_time = 0.0);
    let mut panel = ScriptPanel::default();
    panel.sync_project(&session);
    panel.review = Some(Review::load(&session, 0, &[]).unwrap());
    let queued_result = |stamp| {
        let (sender, result) = mpsc::channel();
        sender
            .send(Err(ScriptError::Source(ndms_scripts::SourceDiagnostic {
                line: 141.try_into().unwrap(),
                column: None,
                message: "synthetic".into(),
                log: Vec::new(),
                warnings: Vec::new(),
            })))
            .unwrap();
        Pending {
            started: std::time::Instant::now(),
            take: None,
            recorder: None,
            stamp,
            cancel: Cancellation::default(),
            purpose: Purpose::Run,
            result,
            #[cfg(any(target_os = "macos", target_os = "linux", target_os = "windows"))]
            controller: None,
            mosaic_label: None,
            multisample: None,
            sample: None,
        }
    };

    let before = session.stamp();
    panel.pending = Some(queued_result(before));
    session
        .apply(before, &[Command::SetTempo { bpm: 123.0 }])
        .unwrap();
    assert!(!panel.poll(&mut session, &ctx));
    assert!(panel.review.as_ref().unwrap().source_error.is_none());
    assert_eq!(panel.review.as_ref().unwrap().page, 0);

    panel.pending = Some(queued_result(session.stamp()));
    assert!(!panel.poll(&mut session, &ctx));
    assert_eq!(
        panel
            .review
            .as_ref()
            .unwrap()
            .source_error
            .as_ref()
            .unwrap()
            .line,
        141
    );
    assert_eq!(panel.review.as_ref().unwrap().page, 1);
    let analysis = crate::analysis::AnalysisPanel::default();
    let mut draw = |time| {
        ctx.run(
            RawInput {
                time: Some(time),
                screen_rect: Some(Rect::from_min_max(pos2(0.0, 0.0), pos2(380.0, 820.0))),
                ..RawInput::default()
            },
            |ctx| {
                egui::CentralPanel::default().show(ctx, |ui| {
                    panel.show(ui, &session, false, None, &analysis, None);
                });
            },
        )
    };
    draw(0.0);
    let output = draw(1.0);
    let error_number = output.shapes.iter().find_map(|shape| {
        let Shape::Text(text) = &shape.shape else {
            return None;
        };
        let bounds = text.galley.rect.translate(text.pos.to_vec2());
        (text.galley.text() == "141" && bounds.intersects(shape.clip_rect))
            .then_some((text, bounds))
    });
    let (number, number_bounds) = error_number.expect("error line number should be visible");
    // CodeEditor.cs:39
    assert_eq!(
        number.galley.job.sections[0].format.color,
        theme::role("TextTertiary")
    );
    assert!(output.shapes.iter().any(|shape| {
        let Shape::Rect(mark) = &shape.shape else {
            return false;
        };
        // CodeEditor.cs:151
        mark.fill == theme::role("Danger").gamma_multiply_u8(0x38)
            && mark.rect.intersects(number_bounds)
    }));
    assert!(output.shapes.iter().any(|shape| {
        matches!(&shape.shape, Shape::Text(text) if text.galley.text().contains("Page 2 of 2"))
    }));
}

#[cfg(any(target_os = "macos", target_os = "linux"))]
#[test]
#[ignore = "requires sibling ndms-script-host and its native sandbox"]
fn version_annotation_waits_for_owner_and_rejects_a_stale_history_index() {
    let (root, _, original) = fixture(
        br#"
tool({can:"change", run() {
    if (!nota.annotate_version) return "hidden";
    const {versions: [{id}]} = nota.list_versions();
    return nota.annotate_version({versionId:id, label:"  Approved label  ", note:"", starred:true});
}});
"#,
    );
    let saved = ndms_history::save_version(
        original.document(),
        &root.path().join("saved.nota"),
        Some("fixture note"),
    )
    .unwrap();
    let path = saved.root().to_owned();
    let baseline = ndms_history::read_history(&path).unwrap();
    let id = baseline.head.as_ref().unwrap();
    let mut session = ProjectSession::new(saved);
    let mut panel = ScriptPanel::default();
    let ctx = Context::default();
    panel.sync_project(&session);
    for intent in [Intent::Review(0), Intent::Approve] {
        panel
            .handle(intent, &mut session, &ctx, ScriptTransport::default())
            .unwrap();
    }
    wait_for_approval(&mut panel, &mut session, &ctx);

    let run = |panel: &mut ScriptPanel, session: &mut ProjectSession, intent| {
        panel
            .handle(intent, session, &ctx, ScriptTransport::default())
            .unwrap();
        let deadline = Instant::now() + Duration::from_secs(5);
        while panel.pending.is_some() {
            assert!(
                Instant::now() < deadline,
                "the script worker did not finish"
            );
            panel.poll(session, &ctx);
            std::thread::sleep(Duration::from_millis(1));
        }
    };
    let confirm = |panel: &mut ScriptPanel,
                   session: &mut ProjectSession,
                   confirm,
                   working_copy: Option<&mut ndms_history::WorkingCopy>| {
        let pending = panel.confirmation.as_ref().unwrap_or_else(|| {
            panic!(
                "expected annotation review, received {:?}",
                panel
                    .feedback
                    .as_ref()
                    .and_then(|result| result.as_ref().err())
            );
        });
        let action = ScriptAction {
            stamp: session.stamp(),
            intent: Intent::ResolveVersion {
                id: pending.id,
                confirm,
            },
        };
        panel.resolve_annotation(&action, session, &ctx, true, working_copy)
    };

    run(&mut panel, &mut session, Intent::Run);
    assert_eq!(
        panel
            .feedback
            .as_ref()
            .unwrap()
            .as_ref()
            .unwrap()
            .outcome
            .result,
        "hidden"
    );
    run(&mut panel, &mut session, Intent::RunWithVersionReview);
    assert_eq!(ndms_history::read_history(&path).unwrap(), baseline);
    assert_eq!(confirm(&mut panel, &mut session, false, None), Some(false));
    assert_eq!(ndms_history::read_history(&path).unwrap(), baseline);

    run(&mut panel, &mut session, Intent::RunWithVersionReview);
    let current = ndms_history::annotate_version(
        &path,
        &baseline,
        id,
        &ndms_history::VersionAnnotation {
            starred: Some(true),
            ..Default::default()
        },
    )
    .unwrap();
    assert_eq!(confirm(&mut panel, &mut session, true, None), Some(false));
    assert_eq!(ndms_history::read_history(&path).unwrap(), current);

    run(&mut panel, &mut session, Intent::RunWithVersionReview);
    let edited = session
        .apply(session.stamp(), &[Command::SetTempo { bpm: 142.0 }])
        .unwrap();
    assert_eq!(confirm(&mut panel, &mut session, true, None), Some(false));
    assert_eq!(ndms_history::read_history(&path).unwrap(), current);
    let stamp = session.undo(edited).unwrap();

    run(&mut panel, &mut session, Intent::RunWithVersionReview);
    use crate::{Action, Desktop, Workspace};
    let mut desktop = Desktop::empty(None, Vec::new());
    let mut workspace = Workspace::new(session.document().clone(), &ctx, false);
    workspace.working_copy =
        Some(ndms_history::WorkingCopy::from_saved(session.document()).unwrap());
    workspace.session = session;
    desktop.workspace = Some(workspace);
    desktop.scripts = panel;
    desktop.scripts_visible = true;
    crate::theme::install_offscreen(&ctx, false);
    let label_visible = |app: &mut Desktop, label: &str| {
        let session = &app.workspace.as_ref().unwrap().session;
        let output = ctx.run(Default::default(), |ctx| {
            eframe::egui::CentralPanel::default().show(ctx, |ui| {
                app.browser.history.show(ui, session, Default::default());
            });
        });
        output.shapes.iter().any(|shape| {
            matches!(&shape.shape, eframe::egui::Shape::Text(text) if text.galley.text().contains(label))
        })
    };
    assert!(label_visible(&mut desktop, "fixture note"));
    let action = ScriptAction {
        stamp,
        intent: Intent::ResolveVersion {
            id: desktop.scripts.confirmation.as_ref().unwrap().id,
            confirm: true,
        },
    };
    desktop.dispatch(Action::Script(action), &ctx);
    assert!(label_visible(&mut desktop, "Approved label"));
    let session = &desktop.workspace.as_ref().unwrap().session;
    let stored = ndms_history::read_history(&path).unwrap();
    let expected = crate::mcp_host::history::shared_versions(&stored, &path);
    let receipt = &desktop
        .scripts
        .feedback
        .as_ref()
        .unwrap()
        .as_ref()
        .unwrap()
        .outcome
        .result;
    assert_eq!(receipt, &json!(expected[0]));
    assert_eq!(receipt["id"], *id);
    assert_eq!(receipt["label"], "Approved label");
    assert_eq!(receipt["note"], Value::Null);
    assert_eq!(receipt["starred"], true);
    assert!(receipt["changes"]["first"] == true);
    assert_eq!(session.stamp(), stamp);
    assert!(!session.can_undo());
}

#[cfg(any(target_os = "macos", target_os = "linux"))]
#[test]
#[ignore = "requires sibling ndms-script-host and its native sandbox"]
fn selected_plugin_state_is_only_readable_for_one_approved_local_run() {
    use ndms_mcp::{ApprovedPlugin, PluginPermissions};
    use ndms_session::{DeviceKind, PluginId};
    let (_dir, _, mut session) = fixture(
        br#"
        tool({can:"read", run() {
            const name = 'get_plugin_state';
            if (nota.get_midi_activity?.()[0]?.number !== 68) throw Error('missing controller grant');
            const entry = nota.list().find(t => t.name === name);
            const listed = !!entry;
            if (!nota[name]) return listed ? "leak" : "hidden";
            const trackId = nota.get_overview().tracks[0].id;
            const denied = deviceIndex => {
                try { nota[name]({trackId,deviceIndex}); return false; }
                catch (_) { return true; }
            };
            const slot = nota.describe(name).properties.deviceIndex;
            return {listed, described: entry.description.includes("selected top-level audio insert")
                        && entry.description.includes("this local run") && slot.minimum === 0
                        && slot.description.includes("shared audio insert"),
                    selected: nota[name]({trackId,deviceIndex:0}),
                    denied: denied(1) && denied(-1), setter: typeof nota.set_plugin_state};
        }});
    "#,
    );
    let session_doc = session.document();
    let mut manifest = session_doc.manifest().clone();
    manifest["tracks"] = json!([{"type":0,"name":"Track"}]);
    session.replace(session_doc.with_manifest(manifest).unwrap());
    let track = session.track_id(0).unwrap();
    let plugin_id = PluginId::Vst2(9);
    session
        .apply(
            session.stamp(),
            &[0, 1].map(|index| Command::InsertHostedPlugin {
                track,
                index,
                plugin_id,
            }),
        )
        .unwrap();
    let device = session.device_id(track, DeviceKind::Audio, 0).unwrap();
    session
        .set_plugin_state(session.stamp(), device, b"abc\xff")
        .unwrap();
    let stamp = session.stamp();
    let ctx = Context::default();
    let mut panel = ScriptPanel::default();
    panel.sync_project(&session);
    for intent in [Intent::Review(0), Intent::Approve] {
        panel
            .handle(intent, &mut session, &ctx, ScriptTransport::default())
            .unwrap();
    }
    wait_for_approval(&mut panel, &mut session, &ctx);
    let mut server = McpServer::start(0).unwrap();
    let catalog = || {
        Some(vec![
            ApprovedPlugin::new(plugin_id, "Fixture".into(), false, 1).unwrap(),
        ])
    };
    server.set_plugin_catalog(stamp.generation, catalog(), PluginPermissions::default());
    server.set_controller_grants(ndms_mcp::ControllerGrants {
        share: true,
        ..Default::default()
    });
    server.share_controllers_with_scripts(Some(stamp.generation));
    server.share_catalogs_with_scripts(Some(stamp.generation));
    let run = |panel: &mut ScriptPanel,
               session: &mut ProjectSession,
               server: &mut McpServer,
               intent,
               revoke: bool| {
        panel.dispatch_local(
            ScriptAction { stamp, intent },
            session,
            &ctx,
            ScriptTransport::default(),
            None,
            |session| {
                let readings = ndms_mcp::ControllerReadSnapshot {
                    devices: json!([]),
                    controllers: json!([]),
                    profiles: json!({"profiles": [], "warnings": []}),
                    mappings: json!([]),
                    activity: json!([{"number":68}]),
                    focus: json!({}),
                };
                (
                    None,
                    server.script_live_with_controllers(session, Some(readings)),
                    None,
                    None,
                )
            },
        );
        if revoke {
            server.share_catalogs_with_scripts(None);
        }
        let deadline = Instant::now() + Duration::from_secs(6);
        while panel.pending.is_some() {
            assert!(Instant::now() < deadline);
            panel.poll(session, &ctx);
            std::thread::sleep(Duration::from_millis(1));
        }
        panel.feedback.take().unwrap().map(|v| v.outcome.result)
    };
    let share = || Intent::RunWithPluginState(device);
    assert!(run(&mut panel, &mut session, &mut server, share(), false).is_err());
    server.set_plugin_catalog(
        stamp.generation,
        catalog(),
        PluginPermissions {
            saved_state: true,
            ..Default::default()
        },
    );
    assert_eq!(
        run(&mut panel, &mut session, &mut server, Intent::Run, false).unwrap(),
        "hidden"
    );
    assert_eq!(
        run(&mut panel, &mut session, &mut server, share(), false).unwrap(),
        json!({"listed":true,"described":true,"selected":"YWJj/w==","denied":true,"setter":"undefined"})
    );
    assert_eq!(
        run(&mut panel, &mut session, &mut server, Intent::Run, false).unwrap(),
        "hidden"
    );
    let mut large = catalog().unwrap();
    for i in 1..4096_u128 {
        large.push(
            ApprovedPlugin::new(PluginId::Vst3(i.to_le_bytes()), "X".repeat(128), false, 1)
                .unwrap(),
        );
    }
    server.set_plugin_catalog(
        stamp.generation,
        Some(large),
        PluginPermissions {
            saved_state: true,
            ..Default::default()
        },
    );
    assert!(
        server
            .script_live_publication(&session)
            .unwrap()
            .snapshot()
            .unwrap()
            .len()
            > ndms_scripts::MAX_SHARED_LIVE_SNAPSHOT_BYTES
    );
    let result = run(&mut panel, &mut session, &mut server, share(), false).unwrap();
    assert_eq!(result["selected"], "YWJj/w==");
    assert_eq!(result["setter"], "undefined");
    assert!(run(&mut panel, &mut session, &mut server, share(), true).is_err());
    assert!(run(&mut panel, &mut session, &mut server, share(), false).is_err());
    assert_eq!(stamp, session.stamp());
}

#[test]
fn local_draft_survives_disabled_mcp_server_stop_and_unrelated_edits() {
    let state = tempfile::tempdir().unwrap();
    let ctx = Context::default();
    crate::theme::install_offscreen(&ctx, false);
    let mut app = crate::Desktop::empty(Some(state.path()), vec![]);
    app.workspace = Some(crate::Workspace::new(
        ndms_project::ProjectDocument::new(),
        &ctx,
        false,
    ));
    app.mcp.port = 0;
    app.mcp.toolsets = "scripting".into();
    app.start_mcp(&ctx);
    assert!(app.mcp.server.is_some());
    let session = &app.workspace.as_ref().unwrap().session;
    app.scripts.sync_project(session);
    let id = ndms_scripts::new_script_id();
    let draft = ndms_scripts::ToolDraft {
        id: id.clone(),
        new: true,
        request: "propose".into(),
        content: ndms_scripts::DraftContent::ToolPatch(
            json!({"format":"nota.patch","formatVersion":1,"kind":"tool","blocks":[{"id":"run","type":"event.run"}],"wires":[]}).to_string()
        ),
    };
    app.scripts.stage_script_draft(session, draft).unwrap();
    app.sync_mcp_grants().unwrap();
    assert!(app.scripts.has_mcp_draft(&id));
    app.stop_mcp();
    assert!(app.scripts.has_mcp_draft(&id));
    let session = &mut app.workspace.as_mut().unwrap().session;
    session
        .apply(session.stamp(), &[Command::SetTempo { bpm: 144.0 }])
        .unwrap();
    app.scripts.sync_project(session);
    assert!(app.scripts.has_mcp_draft(&id));
}

#[cfg(any(target_os = "macos", target_os = "linux"))]
#[test]
#[ignore = "requires sibling ndms-script-host and its native sandbox"]
fn script_proposals_only_enter_review_after_an_approved_standalone_run() {
    let (_dir, _, mut session) = fixture(br#"
        tool({name:"Draft proposal", can:"change", params:{scenario:text("new")}, run({scenario:action}) {
            const patch = '{"format":"nota.patch","formatVersion":1,"kind":"tool","meta":{"name":"History"},"blocks":[{"id":"start","type":"event.transportStart"}],"wires":[]}';
            const source = "throw new Error('never evaluate this draft');";
            const op = 'draft_user_tool';
            const entry = nota.list().find(t => t.name === op);
            if (entry?.safety !== "change" || !entry.description.includes("review")
                || !nota.describe(op).properties.source || !nota.draft_tool_patch) throw Error("catalog");
            if (action === "patch") return nota.draft_tool_patch({patch,request:"test patch"});
            if (action === "broken") return nota.draft_user_tool({source:"let ="});
            if (action === "invalid") return nota.draft_tool_patch({patch:"{}"});
            if (action === "replace") return nota.draft_user_tool({id:"2ccb2eb5-0561-4051-a9ec-45b007cdb9d9",source});
            const id = nota.draft_user_tool({source,request:"test script"});
            if (action === "mix") nota.set_tempo({bpm:144});
            if (action === "twice") nota.draft_tool_patch({patch});
            if (action === "abort") throw Error("abort");
            return id;
        }});
    "#);
    let ctx = Context::default();
    let stamp = session.stamp();
    let mut panel = ScriptPanel::default();
    let transport = ScriptTransport::default();
    panel.sync_project(&session);
    for intent in [Intent::Review(0), Intent::Approve] {
        panel.handle(intent, &mut session, &ctx, transport).unwrap();
    }
    wait_for_approval(&mut panel, &mut session, &ctx);
    let run = |panel: &mut ScriptPanel, session: &mut ProjectSession, scenario: &str, intent| {
        panel.review.as_mut().unwrap().arguments = json!({"scenario": scenario}).to_string();
        panel.handle(intent, session, &ctx, transport).unwrap();
        let deadline = Instant::now() + Duration::from_secs(6);
        while panel.pending.is_some() {
            assert!(Instant::now() < deadline);
            panel.poll(session, &ctx);
            std::thread::sleep(Duration::from_millis(1));
        }
        panel.feedback.take().unwrap().map(|v| v.outcome.result)
    };
    for bad in ["broken", "invalid", "mix", "twice", "abort", "replace"] {
        assert!(
            run(&mut panel, &mut session, bad, Intent::Run).is_err(),
            "{bad}"
        );
        assert!(panel.first_draft().is_empty());
        assert_eq!(session.stamp(), stamp);
    }
    for scenario in ["new", "patch"] {
        let result = run(&mut panel, &mut session, scenario, Intent::Run).unwrap();
        let id = result.as_str().unwrap();
        assert!(authoring::valid_script_id(id) && panel.has_mcp_draft(id));
        let next = run(&mut panel, &mut session, "new", Intent::Run).unwrap();
        let next = next.as_str().unwrap();
        assert_ne!(next, id);
        for id in [id, next] {
            assert!(panel.has_mcp_draft(id));
            panel
                .handle(
                    Intent::DiscardMcpDraft(id.into()),
                    &mut session,
                    &ctx,
                    transport,
                )
                .unwrap();
        }
    }
    assert_eq!(session.stamp(), stamp);
    assert!(!session.can_undo());

    panel
        .handle(Intent::Inspect, &mut session, &ctx, transport)
        .unwrap();
    let deadline = Instant::now() + Duration::from_secs(6);
    while panel.pending.is_some() {
        assert!(Instant::now() < deadline);
        panel.poll(&mut session, &ctx);
        std::thread::sleep(Duration::from_millis(1));
    }
    panel.feedback.take().transpose().unwrap();
    let current = review_session_script(&session, 0).unwrap();
    let fingerprint = current.fingerprint();
    let host = panel.review.as_ref().unwrap().approval.clone().unwrap();
    assert!(host.is_approved(fingerprint));
    let id = run(
        &mut panel,
        &mut session,
        "replace",
        Intent::RunWithSources(None),
    )
    .unwrap();
    assert_eq!(id, "2ccb2eb5-0561-4051-a9ec-45b007cdb9d9");
    assert!(panel.has_mcp_draft(id.as_str().unwrap()));
    panel
        .handle(
            Intent::ReviewMcpDraft(panel.first_draft()),
            &mut session,
            &ctx,
            transport,
        )
        .unwrap();
    assert!(host.is_approved(fingerprint));
    assert_eq!(session.stamp(), stamp);
    assert_eq!(
        review_session_script(&session, 0).unwrap().source(),
        current.source()
    );
    panel
        .handle(Intent::SaveDraft, &mut session, &ctx, transport)
        .unwrap();
    assert_eq!(
        review_session_script(&session, 0).unwrap().source(),
        "throw new Error('never evaluate this draft');"
    );
    assert!(!host.is_approved(fingerprint));
    assert!(!host.is_approved(review_session_script(&session, 0).unwrap().fingerprint()));
    assert!(panel.review.as_ref().is_none_or(|r| r.approval.is_none()));
    session.undo(session.stamp()).unwrap();
    assert_eq!(
        review_session_script(&session, 0).unwrap().source(),
        current.source()
    );
    assert!(!session.can_undo());
    assert!(!host.is_approved(fingerprint));
}

#[cfg(any(target_os = "macos", target_os = "linux"))]
impl crate::Desktop {
    pub(crate) fn run_script_with_selected_effect(&mut self, ctx: &Context, device: DeviceId) {
        let stamp = self.workspace.as_ref().unwrap().session.stamp();
        let action = |intent| crate::Action::Script(ScriptAction { stamp, intent });
        self.dispatch(action(Intent::Review(0)), ctx);
        self.dispatch(action(Intent::Approve), ctx);
        wait_for_approval(
            &mut self.scripts,
            &mut self.workspace.as_mut().unwrap().session,
            ctx,
        );
        self.dispatch(action(Intent::RunWithSources(Some(device))), ctx);
        let limit = Instant::now() + Duration::from_secs(6);
        while self.scripts.pending.is_some() {
            assert!(Instant::now() < limit);
            self.poll_panels(ctx);
            std::thread::sleep(Duration::from_millis(1));
        }
        let result = self
            .scripts
            .feedback
            .take()
            .unwrap()
            .unwrap()
            .outcome
            .result;
        assert!(result.as_str().unwrap().contains("review"));
    }
}

#[test]
#[ignore = "requires sibling ndms-script-host and its native sandbox"]
fn local_script_history_waits_for_an_exact_confirmation() {
    let (_directory, _, mut session) =
        fixture(br#"tool({can:"change",run(){return nota.undo();}});"#);
    let initial = session.document().manifest().clone();
    session
        .apply(session.stamp(), &[Command::SetTempo { bpm: 138.0 }])
        .unwrap();
    let first = session.stamp();
    let ctx = Context::default();
    let mut panel = ScriptPanel::default();
    let dispatch = |panel: &mut ScriptPanel, session: &mut ProjectSession, intent| {
        panel.dispatch(
            ScriptAction {
                stamp: session.stamp(),
                intent,
            },
            session,
            &ctx,
            ScriptTransport::default(),
        )
    };
    for intent in [Intent::Review(0), Intent::Approve] {
        assert!(!dispatch(&mut panel, &mut session, intent));
    }
    wait_for_approval(&mut panel, &mut session, &ctx);
    let request = |panel: &mut ScriptPanel, session: &mut ProjectSession| {
        assert!(!dispatch(panel, session, Intent::Run));
        let deadline = Instant::now() + Duration::from_secs(5);
        while panel.pending.is_some() {
            assert!(Instant::now() < deadline);
            panel.poll(session, &ctx);
            std::thread::sleep(Duration::from_millis(1));
        }
        let pending = panel
            .confirmation
            .as_ref()
            .expect("the owner must review undo");
        assert_eq!(
            pending.staged.history_action(),
            Some((ndms_scripts::HistoryAction::Undo, true))
        );
        pending.id
    };
    let cancelled = request(&mut panel, &mut session);
    assert!(!dispatch(
        &mut panel,
        &mut session,
        Intent::ResolveEdits {
            id: cancelled,
            confirm: false
        }
    ));
    assert_eq!(session.stamp(), first);
    let current = request(&mut panel, &mut session);
    assert_ne!(current, cancelled);
    assert!(!dispatch(
        &mut panel,
        &mut session,
        Intent::ResolveEdits {
            id: cancelled,
            confirm: true
        }
    ));
    assert_eq!(session.stamp(), first);
    let action = ScriptAction {
        stamp: session.stamp(),
        intent: Intent::ResolveEdits {
            id: current,
            confirm: true,
        },
    };
    assert!(panel.confirming_history(&action));
    assert!(panel.dispatch(action, &mut session, &ctx, ScriptTransport::default()));
    assert_eq!(*session.document().manifest(), initial);
    assert!(session.can_redo());
    session.redo(session.stamp()).unwrap();
    let stale = request(&mut panel, &mut session);
    session
        .apply(session.stamp(), &[Command::SetTempo { bpm: 144.0 }])
        .unwrap();
    let changed = session.stamp();
    assert!(!dispatch(
        &mut panel,
        &mut session,
        Intent::ResolveEdits {
            id: stale,
            confirm: true
        }
    ));
    assert_eq!(session.stamp(), changed);
}

#[cfg(any(
    target_os = "linux",
    target_os = "macos",
    all(windows, target_pointer_width = "64")
))]
#[test]
#[ignore = "requires sibling ndms-script-host and its native sandbox"]
fn confirmed_script_undo_keeps_a_playing_session_slot_across_gain_changes() {
    let (_root, _, session) = fixture(br#"tool({can:"change",run(){return nota.undo()}});"#);
    let mut manifest = session.document().manifest().clone();
    manifest["sceneCount"] = json!(1);
    manifest["session"] = json!({"launchQuant":0.0});
    manifest["tracks"] = json!([{"type":1, "volume":1.0, "instrument":{"kind":0},
        "sessionSlots":[{"scene":0,"lengthBeats":4.0,"launchMode":0,"notes":[]}]}]);
    let ctx = Context::default();
    let document = session.document().with_manifest(manifest).unwrap();
    let mut app = crate::Desktop::empty(None, Vec::new());
    app.workspace = Some(crate::Workspace::new(document, &ctx, false));
    app.show_welcome = false;
    app.scripts_visible = true;
    let workspace = app.workspace.as_mut().unwrap();
    let track = workspace.session.track_id(0).unwrap();
    workspace
        .session
        .apply(
            workspace.session.stamp(),
            &[Command::SetVolume { track, value: 0.4 }],
        )
        .unwrap();
    workspace.refresh();
    app.playback
        .prepare_test_output(&ctx, &workspace.session, Some(0.0))
        .unwrap();
    let wait = |app: &mut crate::Desktop, active: bool| {
        let deadline = Instant::now() + Duration::from_secs(5);
        loop {
            let ws = app.workspace.as_mut().unwrap();
            app.playback.tick(
                &ctx,
                &mut ws.session,
                &ws.song.tempo,
                64.0,
                Default::default(),
                |_| {},
            );
            if app.playback.playing
                && app.playback.studio_ready(&ws.session)
                && (!active
                    || app
                        .playback
                        .studio_runtime(&ws.session, false)
                        .launch
                        .ok()
                        .and_then(|launch| launch.slots)
                        .is_some_and(|slots| slots.active == [(track, 0)]))
            {
                return;
            }
            assert!(
                Instant::now() < deadline,
                "expected the current graph and active Session slot"
            );
            std::thread::sleep(Duration::from_millis(2));
        }
    };
    wait(&mut app, false);
    app.playback
        .studio_action(
            &app.workspace.as_ref().unwrap().session,
            crate::studio::StudioPlayback::LaunchSlot { track, scene: 0 },
        )
        .unwrap();
    wait(&mut app, true);
    let dispatch = |app: &mut crate::Desktop, intent| {
        let stamp = app.workspace.as_ref().unwrap().session.stamp();
        app.dispatch(crate::Action::Script(ScriptAction { stamp, intent }), &ctx);
        if let Some(Err(error)) = &app.scripts.feedback {
            panic!("{error}");
        }
    };
    dispatch(&mut app, Intent::Review(0));
    dispatch(&mut app, Intent::Approve);
    wait_for_approval(
        &mut app.scripts,
        &mut app.workspace.as_mut().unwrap().session,
        &ctx,
    );
    dispatch(&mut app, Intent::Run);
    let deadline = Instant::now() + Duration::from_secs(5);
    while app.scripts.pending.is_some() {
        assert!(Instant::now() < deadline);
        app.scripts
            .poll(&mut app.workspace.as_mut().unwrap().session, &ctx);
        std::thread::sleep(Duration::from_millis(1));
    }
    let id = app.scripts.confirmation.as_ref().unwrap().id;
    dispatch(&mut app, Intent::ResolveEdits { id, confirm: true });
    assert_eq!(
        app.workspace
            .as_ref()
            .unwrap()
            .session
            .document()
            .manifest()["tracks"][0]["volume"],
        1.0
    );
    wait(&mut app, true);
}

#[cfg(any(
    target_os = "linux",
    target_os = "macos",
    all(windows, target_pointer_width = "64")
))]
#[test]
#[ignore = "requires sibling ndms-script-host and its native sandbox"]
fn local_transport_waits_for_consent_and_uses_the_current_output() {
    use ndms_session::TransportCommand::{Play, Seek, Stop};
    let (_root, _, session) = fixture(
        br#"tool({can:"change",run(){
        const view = nota.get_transport();
        if (view.playing) return nota.stop();
        if (view.positionBeats === 0) return nota.seek({beat:2});
        return nota.play();
    }});"#,
    );
    let mut manifest = session.document().manifest().clone();
    manifest["tracks"] = json!([{"type":1, "volume":1.0, "instrument":{"kind":0},
        "sessionSlots":[{"scene":0,"lengthBeats":4.0,"launchMode":0,"notes":[]}]}]);
    manifest["sceneCount"] = json!(1);
    let ctx = Context::default();
    let mut app = crate::Desktop::empty(None, Vec::new());
    app.show_welcome = false;
    app.scripts_visible = true;
    let document = session.document().with_manifest(manifest).unwrap();
    let mut ws = crate::Workspace::new(document, &ctx, false);
    ws.assets.validation = Some(Ok(480_000));
    let stamp = ws.session.stamp();
    app.playback
        .prepare_test_output(&ctx, &ws.session, None)
        .unwrap();
    let wait = |app: &mut crate::Desktop, ws: &mut crate::Workspace| {
        let limit = Instant::now() + Duration::from_secs(5);
        while !app.playback.studio_ready(&ws.session) || app.playback.preparing {
            assert!(Instant::now() < limit);
            app.playback.tick(
                &ctx,
                &mut ws.session,
                &ws.song.tempo,
                64.,
                Default::default(),
                |_| {},
            );
            std::thread::sleep(Duration::from_millis(2));
        }
    };
    wait(&mut app, &mut ws);
    app.workspace = Some(ws);
    let dispatch = |app: &mut crate::Desktop, intent| {
        app.dispatch(crate::Action::Script(ScriptAction { stamp, intent }), &ctx);
    };
    dispatch(&mut app, Intent::Review(0));
    dispatch(&mut app, Intent::Approve);
    wait_for_approval(
        &mut app.scripts,
        &mut app.workspace.as_mut().unwrap().session,
        &ctx,
    );
    let request = |app: &mut crate::Desktop, expected| {
        dispatch(app, Intent::Run);
        let limit = Instant::now() + Duration::from_secs(5);
        while app.scripts.pending.is_some() {
            assert!(Instant::now() < limit);
            app.scripts
                .poll(&mut app.workspace.as_mut().unwrap().session, &ctx);
            std::thread::sleep(Duration::from_millis(1));
        }
        if let Some(Err(error)) = &app.scripts.feedback {
            panic!("{error}");
        }
        let confirmation = app.scripts.confirmation.as_ref().unwrap();
        assert_eq!(
            confirmation.staged.transport_action(),
            Some(PlaybackAction::Transport(expected))
        );
        confirmation.id
    };
    let confirm = |app: &mut crate::Desktop, id| {
        dispatch(app, Intent::ResolveEdits { id, confirm: true });
        assert!(app.scripts.confirmation.is_none());
        match &app.scripts.feedback {
            Some(Ok(result)) => assert!(matches!(result.effect, CompletionEffect::Playback)),
            Some(Err(error)) => panic!("{error}"),
            _ => panic!("missing transport receipt"),
        }
    };
    let seek = Seek { beat: 2.0 };
    let id = request(&mut app, seek);
    assert_eq!(app.playback.beat, 0.0);
    dispatch(&mut app, Intent::ResolveEdits { id, confirm: false });
    assert_eq!(app.playback.beat, 0.0);
    let stale = request(&mut app, seek);
    app.playback.seek(1.);
    app.playback.seek(0.);
    dispatch(
        &mut app,
        Intent::ResolveEdits {
            id: stale,
            confirm: true,
        },
    );
    assert!(matches!(app.scripts.feedback, Some(Err(_))));
    assert_eq!(app.playback.beat, 0.);
    let id = request(&mut app, seek);
    confirm(&mut app, id);
    assert_eq!(app.playback.beat, 2.);
    let id = request(&mut app, Play);
    assert!(!app.playback.playing);
    app.tempo_recording.armed = true;
    dispatch(&mut app, Intent::ResolveEdits { id, confirm: true });
    assert!(matches!(app.scripts.feedback, Some(Err(_))));
    assert!(!app.playback.playing);
    app.tempo_recording.armed = false;
    let stale = request(&mut app, Play);
    let mut ws = app.workspace.take().unwrap();
    app.playback
        .prepare_test_output(&ctx, &ws.session, None)
        .unwrap();
    wait(&mut app, &mut ws);
    app.workspace = Some(ws);
    dispatch(
        &mut app,
        Intent::ResolveEdits {
            id: stale,
            confirm: true,
        },
    );
    assert!(
        matches!(app.scripts.feedback, Some(Err(_))),
        "play reached the replacement output"
    );
    assert!(!app.playback.playing);
    let id = request(&mut app, Play);
    confirm(&mut app, id);
    assert!(app.playback.playing);
    let stale = request(&mut app, Stop);
    let session = &app.workspace.as_ref().unwrap().session;
    app.playback
        .studio_action(session, crate::studio::StudioPlayback::LaunchScene(0))
        .unwrap();
    dispatch(
        &mut app,
        Intent::ResolveEdits {
            id: stale,
            confirm: true,
        },
    );
    assert!(
        matches!(app.scripts.feedback, Some(Err(_))),
        "stop reached another scene"
    );
    assert!(app.playback.playing);
    let session = &app.workspace.as_ref().unwrap().session;
    app.playback
        .prepare_test_output(&ctx, session, Some(2.))
        .unwrap();
    let id = request(&mut app, Stop);
    assert!(app.playback.playing && app.playback.connecting_output());
    confirm(&mut app, id);
    assert!(!app.playback.connecting_output());
    assert!(!app.playback.playing);
    assert_eq!(app.playback.beat, 2.);
    assert_eq!(app.workspace.as_ref().unwrap().session.stamp(), stamp);
}

#[cfg(any(
    target_os = "linux",
    target_os = "macos",
    all(windows, target_pointer_width = "64")
))]
#[test]
#[ignore = "requires sibling ndms-script-host and its native sandbox"]
fn confirmed_script_cancels_only_the_matching_pending_launch_on_silent_output() {
    use crate::studio::StudioPlayback;
    use ndms_session::SessionAction::{CancelScene, CancelSlot};

    let (_root, _, original) = fixture(
        br#"tool({can:"change",params:{slot:{type:"bool"}},run({slot}){
            return slot ? nota.cancel_slot_launch({trackId:nota.get_overview().tracks[0].id,scene:1})
                        : nota.cancel_scene_launch({scene:1});
        }});"#,
    );
    let mut manifest = original.document().manifest().clone();
    manifest["sceneCount"] = json!(2);
    manifest["session"] = json!({"launchQuant":16.0});
    manifest["tracks"] = json!([{"type":1,"instrument":{"kind":0},
        "sessionSlots":[{"scene":1,"lengthBeats":8.0,"notes":[]}]}]);
    let ctx = Context::default();
    let mut app = crate::Desktop::empty(None, Vec::new());
    app.show_welcome = false;
    app.scripts_visible = true;
    let document = original.document().with_manifest(manifest).unwrap();
    let mut ws = crate::Workspace::new(document, &ctx, false);
    ws.assets.validation = Some(Ok(0));
    let stamp = ws.session.stamp();
    let track = ws.session.track_id(0).unwrap();
    app.playback
        .prepare_test_output(&ctx, &ws.session, Some(0.5))
        .unwrap();
    app.workspace = Some(ws);
    let dispatch = |app: &mut crate::Desktop, intent| {
        app.dispatch(crate::Action::Script(ScriptAction { stamp, intent }), &ctx);
    };
    let wait = |app: &mut crate::Desktop, pending: Option<bool>| {
        let deadline = Instant::now() + Duration::from_secs(5);
        loop {
            let ws = app.workspace.as_mut().unwrap();
            app.playback.tick(
                &ctx,
                &mut ws.session,
                &ws.song.tempo,
                64.,
                Default::default(),
                |_| {},
            );
            while let Some(event) = app.playback.recording_session_event() {
                app.playback.accept_scene_snapshot_event(event);
            }
            SceneCapture::poll(
                &mut app.script_scene_capture,
                &mut app.playback,
                Some(&ws.session),
                &ctx,
            );
            app.scripts.poll(&mut ws.session, &ctx);
            assert!(app.playback.error.is_none(), "{:?}", app.playback.error);
            if let Some(Err(error)) = &app.scripts.feedback {
                panic!("{error}");
            }
            if app.playback.playing
                && app.scripts.pending.is_none()
                && !matches!(&app.scripts.feedback,Some(Ok(done)) if matches!(done.effect,CompletionEffect::AwaitingPlayback(_)))
                && let Ok(state) = app.playback.studio_runtime(&ws.session, false).launch
                && let Some(slots) = state.slots
                && slots.active.is_empty()
                && state.active_scene.is_none()
                && state.pending_scene == (pending == Some(false)).then_some(1)
                && slots.pending == pending.map(|_| (track, 1)).as_slice()
            {
                break;
            }
            assert!(
                Instant::now() < deadline,
                "waiting for queued slot = {pending:?}, playing={}, script running={}",
                app.playback.playing,
                app.scripts.pending.is_some(),
            );
            std::thread::sleep(Duration::from_millis(2));
        }
    };
    wait(&mut app, None);
    dispatch(&mut app, Intent::Review(0));
    dispatch(&mut app, Intent::Approve);
    wait_for_approval(
        &mut app.scripts,
        &mut app.workspace.as_mut().unwrap().session,
        &ctx,
    );
    // A scene cancellation also covers a direct launch on its row.
    for (launch_slot, cancel_slot) in [(false, false), (true, true), (true, false)] {
        let session = &app.workspace.as_ref().unwrap().session;
        app.playback
            .studio_action(
                session,
                if launch_slot {
                    StudioPlayback::LaunchSlot { track, scene: 1 }
                } else {
                    StudioPlayback::LaunchScene(1)
                },
            )
            .unwrap();
        wait(&mut app, Some(launch_slot));
        for confirm in [false, true] {
            app.scripts.review.as_mut().unwrap().arguments =
                json!({"slot":cancel_slot}).to_string();
            dispatch(&mut app, Intent::Run);
            wait(&mut app, Some(launch_slot));
            let request = app.scripts.confirmation.as_ref().expect("confirmation");
            let action = PlaybackAction::Session(if cancel_slot {
                CancelSlot { track, scene: 1 }
            } else {
                CancelScene { scene: 1 }
            });
            assert_eq!(request.staged.transport_action(), Some(action));
            assert!(
                playback_prompt(&app.workspace.as_ref().unwrap().session, action)
                    .0
                    .contains("scene 2")
            );
            let id = request.id;
            dispatch(&mut app, Intent::ResolveEdits { id, confirm });
            if !confirm {
                assert!(app.scripts.confirmation.is_none());
            }
        }
        wait(&mut app, None);
        assert_eq!(
            app.scripts
                .feedback
                .as_ref()
                .unwrap()
                .as_ref()
                .unwrap()
                .outcome
                .result,
            json!(true)
        );
        dispatch(&mut app, Intent::Run);
        wait(&mut app, None);
        assert!(app.scripts.confirmation.is_none());
        assert_eq!(
            app.scripts
                .feedback
                .as_ref()
                .unwrap()
                .as_ref()
                .unwrap()
                .outcome
                .result,
            json!(false)
        );
    }
    assert_eq!(app.workspace.as_ref().unwrap().session.stamp(), stamp);
}

#[cfg(any(
    target_os = "linux",
    target_os = "macos",
    all(windows, target_pointer_width = "64")
))]
#[test]
#[ignore = "requires sibling ndms-script-host and its native sandbox"]
fn confirmed_script_device_command_waits_for_the_matching_callback() {
    let (_root, _, original) = fixture(
        br#"tool({can:"change",params:{target:int(0,2,0)},run({target}){
        const track = nota.get_overview().tracks[0].id;
        if (target === 1) return nota.run_device_action({device:{track:0,chain:"audio"},id:1});
        if (target === 2) return nota.run_device_action({device:{track,chain:"midi"},action:"restart"});
        return nota.run_device_action({device:{track,chain:"audio"},id:0});
    }});"#,
    );
    let mut manifest = original.document().manifest().clone();
    manifest["tracks"] = json!([{"type":1,"instrument":{"kind":0},"devices":[{"builtinKind":3}],"midiEffects":[{"kind":0}]}]);
    manifest["master"] = json!({"devices":[{"builtinKind":14}]});
    let ctx = Context::default();
    let mut app = crate::Desktop::empty(None, Vec::new());
    app.show_welcome = false;
    app.scripts_visible = true;
    let mut ws = crate::Workspace::new(
        original.document().with_manifest(manifest).unwrap(),
        &ctx,
        false,
    );
    ws.assets.validation = Some(Ok(0));
    let stamp = ws.session.stamp();
    let track = ws.session.track_id(0).unwrap();
    app.workspace = Some(ws);
    let dispatch = |app: &mut crate::Desktop, intent| {
        app.dispatch(crate::Action::Script(ScriptAction { stamp, intent }), &ctx);
    };
    dispatch(&mut app, Intent::Review(0));
    dispatch(&mut app, Intent::Approve);
    wait_for_approval(
        &mut app.scripts,
        &mut app.workspace.as_mut().unwrap().session,
        &ctx,
    );
    let review = |app: &mut crate::Desktop, target: usize, confirm| {
        app.scripts.review.as_mut().unwrap().arguments = json!({"target":target}).to_string();
        dispatch(app, Intent::Run);
        let deadline = Instant::now() + Duration::from_secs(5);
        while app.scripts.pending.is_some() {
            app.scripts
                .poll(&mut app.workspace.as_mut().unwrap().session, &ctx);
            assert!(Instant::now() < deadline);
            std::thread::sleep(Duration::from_millis(2));
        }
        let request = app.scripts.confirmation.as_ref().unwrap();
        let action = request.staged.transport_action().unwrap();
        let prompt = playback_prompt(&app.workspace.as_ref().unwrap().session, action).0;
        assert!(
            prompt.contains(
                [
                    "Clear the delay loop on track 1, audio insert 1",
                    "Reset loudness on master, audio insert 1",
                    "Restart the Arp on track 1, MIDI effect 1",
                ][target]
            ),
            "{prompt}"
        );
        let id = request.id;
        dispatch(app, Intent::ResolveEdits { id, confirm });
        assert!(app.scripts.confirmation.is_none());
    };
    review(&mut app, 0, true);
    assert!(matches!(app.scripts.feedback, Some(Err(_))));
    app.playback
        .prepare_test_output(&ctx, &app.workspace.as_ref().unwrap().session, None)
        .unwrap();
    let wait = |app: &mut crate::Desktop| {
        let deadline = Instant::now() + Duration::from_secs(6);
        loop {
            let ws = app.workspace.as_mut().unwrap();
            app.playback.tick(
                &ctx,
                &mut ws.session,
                &ws.song.tempo,
                64.,
                Default::default(),
                |_| panic!("no launcher event"),
            );
            app.scripts.poll(&mut ws.session, &ctx);
            if !app.playback.preparing
                && app.playback.studio_ready(&ws.session)
                && !matches!(app.scripts.feedback.as_ref(),Some(Ok(done)) if matches!(done.effect,CompletionEffect::AwaitingPlayback(_)))
            {
                break;
            }
            assert!(Instant::now() < deadline);
            std::thread::sleep(Duration::from_millis(2));
        }
    };
    wait(&mut app);
    review(&mut app, 0, false);
    assert!(
        !matches!(app.scripts.feedback.as_ref(), Some(Ok(done)) if matches!(done.effect,CompletionEffect::AwaitingPlayback(_)))
    );
    review(&mut app, 0, true);
    assert!(
        matches!(app.scripts.feedback.as_ref(), Some(Ok(done)) if matches!(done.effect,CompletionEffect::AwaitingPlayback(_)))
    );
    let command = ndms_scripts::ProcessorCommand::Audio {
        kind: 3,
        id: 0,
        int_arg: 0,
        float_arg: 0.0,
    };
    let session = &app.workspace.as_ref().unwrap().session;
    assert!(
        app.playback
            .script_device_action(session, track, 0, command)
            .is_err()
    );
    app.playback.withdraw_mcp_device_action();
    wait(&mut app);
    if let Some(Err(message)) = &app.scripts.feedback {
        panic!("{message}");
    }
    assert!(
        matches!(app.scripts.feedback.as_ref(), Some(Ok(done)) if matches!(done.effect,CompletionEffect::Playback))
    );
    for target in [1, 2] {
        review(&mut app, target, true);
        wait(&mut app);
        assert!(
            matches!(app.scripts.feedback.as_ref(), Some(Ok(done)) if matches!(done.effect,CompletionEffect::Playback))
        );
    }
    review(&mut app, 0, true);
    app.playback.withdraw_device_action();
    wait(&mut app);
    assert!(matches!(app.scripts.feedback, Some(Err(_))));
    // Hold the callback until after the owner revokes approval.
    use ndms_engine::{BuiltinDeviceAction, DeviceAction, EffectId, NodeId, Renderer};
    let graph = ndms_realtime::GraphStamp {
        generation: stamp.generation,
        revision: stamp.revision,
    };
    let (mut control, mut callback) = ndms_realtime::connect(
        Renderer::prepare(app.workspace.as_ref().unwrap().session.document(), 48000).unwrap(),
        graph,
    );
    let id = control
        .submit_device_action(
            graph,
            BuiltinDeviceAction::Audio {
                effect: EffectId {
                    node: NodeId::Track(0),
                    slot: Some(0),
                },
                kind: 3,
                action: DeviceAction {
                    id: 0,
                    index: 0,
                    value: 0.0,
                },
            },
        )
        .unwrap();
    let approval = app.scripts.review.as_mut().unwrap();
    assert!(approval.device_command.is_some());
    approval.device_command = Some(control.device_action_permit(id));
    dispatch(&mut app, Intent::Revoke);
    callback.process(&mut []);
    let receipt = control.poll_session_receipt().unwrap();
    assert_eq!(receipt.id, id);
    assert_eq!(receipt.outcome, ndms_realtime::SessionOutcome::Superseded);
    assert_eq!(app.workspace.as_ref().unwrap().session.stamp(), stamp);
}

#[cfg(any(
    target_os = "linux",
    target_os = "macos",
    all(windows, target_pointer_width = "64")
))]
#[test]
#[ignore = "requires sibling ndms-script-host and its native sandbox"]
fn confirmed_script_launches_and_returns_a_single_session_slot() {
    use ndms_session::SessionAction::{BackToArrangement, LaunchSlot};

    let (_root, _, original) = fixture(
        br#"tool({can:"change",run(){
        const trackId = nota.get_overview().tracks[1].id;
        if (nota.get_transport().playing) return nota.back_to_arrangement({trackId});
        return nota.launch_slot({trackId, scene:1, velocity:0.375});
    }});"#,
    );
    let mut manifest = original.document().manifest().clone();
    manifest["sceneCount"] = json!(2);
    manifest["session"] = json!({"launchQuant":0.0});
    let track = json!({"type":1, "volume":1.0, "instrument":{"kind":0},
        "sessionSlots":[{"scene":1,"lengthBeats":8.0,"launchMode":0,"notes":[]}]});
    manifest["tracks"] = json!([track, track]);
    let ctx = Context::default();
    let mut app = crate::Desktop::empty(None, Vec::new());
    app.show_welcome = false;
    app.scripts_visible = true;
    let document = original.document().with_manifest(manifest).unwrap();
    let mut ws = crate::Workspace::new(document, &ctx, false);
    ws.assets.validation = Some(Ok(0));
    let stamp = ws.session.stamp();
    let track = ws.session.track_id(1).unwrap();
    app.workspace = Some(ws);
    let dispatch = |app: &mut crate::Desktop, intent| {
        app.dispatch(crate::Action::Script(ScriptAction { stamp, intent }), &ctx);
    };
    dispatch(&mut app, Intent::Review(0));
    dispatch(&mut app, Intent::Approve);
    wait_for_approval(
        &mut app.scripts,
        &mut app.workspace.as_mut().unwrap().session,
        &ctx,
    );
    let review = |app: &mut crate::Desktop, expected, confirm| {
        dispatch(app, Intent::Run);
        let limit = Instant::now() + Duration::from_secs(5);
        while app.scripts.pending.is_some() {
            assert!(Instant::now() < limit);
            app.scripts
                .poll(&mut app.workspace.as_mut().unwrap().session, &ctx);
            std::thread::sleep(Duration::from_millis(1));
        }
        if let Some(Err(error)) = &app.scripts.feedback {
            panic!("{error}");
        }
        let request = app.scripts.confirmation.as_ref().unwrap();
        let action = PlaybackAction::Session(expected);
        assert_eq!(request.staged.transport_action(), Some(action));
        let session = &app.workspace.as_ref().unwrap().session;
        assert!(playback_prompt(session, action).0.contains("track 2"));
        let id = request.id;
        dispatch(app, Intent::ResolveEdits { id, confirm });
        assert!(app.scripts.confirmation.is_none());
    };
    let wait = |app: &mut crate::Desktop, active| {
        let ws = app.workspace.as_mut().unwrap();
        let limit = Instant::now() + Duration::from_secs(5);
        loop {
            app.playback.tick(
                &ctx,
                &mut ws.session,
                &ws.song.tempo,
                64.,
                Default::default(),
                |_| panic!("script playback must not retrigger local launch listeners"),
            );
            assert!(app.playback.error.is_none(), "{:?}", app.playback.error);
            if app.playback.studio_ready(&ws.session)
                && !app.playback.preparing
                && let Some(state) = app.playback.session_view(&ws.session)
                && state.active_slots.len() == usize::from(active)
                && state.active_slots.iter().all(|slot| {
                    slot.track == track
                        && slot.scene == 1
                        && slot.state == ndms_mcp::SessionSlotState::Playing
                })
            {
                break;
            }
            assert!(Instant::now() < limit, "waiting for active={active}");
            std::thread::sleep(Duration::from_millis(2));
        }
    };
    let launch = LaunchSlot {
        track,
        scene: 1,
        velocity: 0.375,
    };
    review(&mut app, launch, true);
    assert!(matches!(app.scripts.feedback, Some(Err(_))));
    assert!(!app.playback.playing && !app.playback.connecting_output());
    app.playback
        .prepare_test_output(&ctx, &app.workspace.as_ref().unwrap().session, None)
        .unwrap();
    wait(&mut app, false);
    review(&mut app, launch, false);
    assert!(!app.playback.playing);
    review(&mut app, launch, true);
    assert!(
        matches!(app.scripts.feedback.as_ref(), Some(Ok(done)) if matches!(done.effect, CompletionEffect::AwaitingPlayback(_)))
    );
    wait(&mut app, true);
    app.scripts
        .poll(&mut app.workspace.as_mut().unwrap().session, &ctx);
    assert!(
        matches!(app.scripts.feedback.as_ref(), Some(Ok(done)) if matches!(done.effect, CompletionEffect::Playback))
    );
    // The audio thread activated the slot between owner polls.
    review(&mut app, BackToArrangement { track: Some(track) }, true);
    assert!(
        matches!(app.scripts.feedback, Some(Err(ref error)) if error.contains("Session playback changed"))
    );
    while let Some(event) = app.playback.recording_session_event() {
        app.playback.accept_scene_snapshot_event(event);
    }
    review(&mut app, BackToArrangement { track: Some(track) }, true);
    app.scripts.feedback.as_ref().unwrap().as_ref().unwrap();
    wait(&mut app, false);
    assert!(app.playback.playing);
    assert_eq!(app.workspace.as_ref().unwrap().session.stamp(), stamp);
}

#[cfg(any(
    target_os = "linux",
    target_os = "macos",
    all(windows, target_pointer_width = "64")
))]
#[test]
#[ignore = "requires sibling ndms-script-host and its native sandbox"]
fn confirmed_loop_record_mode_changes_keep_transport_and_project_untouched() {
    let (_root, _, session) = fixture(
        br#"tool({can:'change',run(){
            return nota.set_loop_record_mode({replace:!nota.get_transport().loopRecordReplace});
        }});"#,
    );
    let ctx = Context::default();
    let mut desktop = crate::Desktop::empty(None, Vec::new());
    desktop.scripts_visible = true;
    desktop.show_welcome = false;
    desktop.workspace = Some(crate::Workspace::new(
        session.document().clone(),
        &ctx,
        false,
    ));
    let stamp = desktop.workspace.as_ref().unwrap().session.stamp();
    desktop.playback.beat = 3.0;
    let dispatch = |app: &mut crate::Desktop, intent| {
        app.dispatch(crate::Action::Script(ScriptAction { stamp, intent }), &ctx);
    };
    dispatch(&mut desktop, Intent::Review(0));
    dispatch(&mut desktop, Intent::Approve);
    wait_for_approval(
        &mut desktop.scripts,
        &mut desktop.workspace.as_mut().unwrap().session,
        &ctx,
    );
    let request = |app: &mut crate::Desktop| {
        let old = app.recording.loop_record_replace();
        dispatch(app, Intent::Run);
        let deadline = Instant::now() + Duration::from_secs(10);
        while app.scripts.pending.is_some() {
            assert!(Instant::now() < deadline);
            app.scripts
                .poll(&mut app.workspace.as_mut().unwrap().session, &ctx);
            std::thread::sleep(Duration::from_millis(2));
        }
        if let Some(Err(error)) = &app.scripts.feedback {
            panic!("{error}");
        }
        assert_eq!(app.recording.loop_record_replace(), old);
        let confirmation = app.scripts.confirmation.as_ref().unwrap();
        assert_eq!(
            confirmation.staged.transport_action(),
            Some(PlaybackAction::SetLoopRecordMode { replace: !old })
        );
        confirmation.id
    };
    let before = desktop.recording.loop_record_replace();
    let id = request(&mut desktop);
    dispatch(&mut desktop, Intent::ResolveEdits { id, confirm: false });
    assert_eq!(desktop.recording.loop_record_replace(), before);
    let id = request(&mut desktop);
    desktop.recording.set_loop_record_mode(!before).unwrap();
    dispatch(&mut desktop, Intent::ResolveEdits { id, confirm: true });
    assert!(
        matches!(desktop.scripts.feedback.as_ref(),Some(Err(message)) if message.contains("changed before confirmation"))
    );
    assert_eq!(desktop.recording.loop_record_replace(), !before);
    for expected in [before, !before] {
        let id = request(&mut desktop);
        dispatch(&mut desktop, Intent::ResolveEdits { id, confirm: true });
        assert!(matches!(desktop.scripts.feedback, Some(Ok(_))));
        assert_eq!(desktop.recording.loop_record_replace(), expected);
        assert!(!desktop.playback.playing);
        assert_eq!(desktop.playback.beat, 3.0);
        let session = &desktop.workspace.as_ref().unwrap().session;
        assert_eq!(session.stamp(), stamp);
        assert!(!session.can_undo());
    }
}

#[cfg(any(unix, windows))]
#[test]
#[ignore = "requires sibling ndms-script-host and its native sandbox"]
fn f2315_reviewed_mosaic_import_waits_for_confirmation_and_undoes_the_entire_run() {
    use crate::mcp_host::mosaic_import::tests::synthetic_selection;
    use ndms_mcp::MosaicImportFormat;

    for (format, operation) in [
        (MosaicImportFormat::Sf2, "import_sf2"),
        (MosaicImportFormat::Sfz, "import_sfz"),
    ] {
        let source = format!(
            r#"tool({{can:'change',run(){{
            const trackId = nota.get_overview().tracks[1]?.id ?? nota.add_instrument_track({{kind:17}});
            const report = nota.{operation}({{path:'ndms-mosaic:selection',trackId}});
            nota.set_mosaic_zone({{trackId:report.trackId,zone:0,root:'65'}});
            nota.set_tempo({{bpm:113}});
            return report;
        }}}});"#
        );
        let (_project, _, mut session) = fixture(source.as_bytes());
        let replacing = format == MosaicImportFormat::Sfz;
        if replacing {
            let mut manifest = session.document().manifest().clone();
            manifest["tracks"] = json!([{"type":0,"name":"Audio"},{"type":1,"name":"Reed","instrument":{"kind":17}}]);
            session.replace(session.document().with_manifest(manifest).unwrap());
        }
        let stamp = session.stamp();
        let before = session.document().manifest().clone();
        let ctx = Context::default();
        ctx.enable_accesskit();
        theme::install_offscreen(&ctx, false);
        let mut panel = ScriptPanel::default();
        panel.sync_project(&session);
        for intent in [Intent::Review(0), Intent::Approve] {
            panel
                .handle(intent, &mut session, &ctx, ScriptTransport::default())
                .unwrap();
        }
        wait_for_approval(&mut panel, &mut session, &ctx);
        for confirm in [false, true] {
            let media = tempfile::tempdir().unwrap();
            panel.review.as_mut().unwrap().mosaic_import =
                Some(synthetic_selection(media.path(), format, stamp));
            panel
                .handle(Intent::Run, &mut session, &ctx, ScriptTransport::default())
                .unwrap();
            assert!(panel.review.as_ref().unwrap().mosaic_import.is_none());
            let deadline = Instant::now() + Duration::from_secs(12);
            while panel.pending.is_some() {
                assert!(Instant::now() < deadline);
                panel.poll(&mut session, &ctx);
                std::thread::sleep(Duration::from_millis(2));
            }
            if let Some(Err(error)) = &panel.feedback {
                panic!("{error}")
            }
            let pending = panel.confirmation.as_ref().unwrap();
            let (track, zones) = pending.staged.mosaic_destination().unwrap();
            assert_eq!(zones, 1);
            assert!(
                pending
                    .run
                    .mosaic_label
                    .as_deref()
                    .unwrap()
                    .contains("original.")
            );
            assert_eq!(session.track_index(track), replacing.then_some(1));
            assert_eq!(session.document().manifest(), &before);
            assert!(!session.can_undo());
            drop(media);
            let action = Intent::ResolveEdits {
                id: pending.id,
                confirm,
            };
            let analysis = crate::analysis::AnalysisPanel::default();
            let frame = ctx.run(egui::RawInput::default(), |ctx| {
                egui::CentralPanel::default().show(ctx, |ui| {
                    panel.show(ui, &session, false, None, &analysis, None);
                });
            });
            let expected = if replacing {
                "Replace the Mosaic program on track 2 (Reed)?"
            } else {
                "Import the selected instrument into a new Mosaic track?"
            };
            let update = frame.platform_output.accesskit_update.unwrap();
            for label in [expected, "Confirm import and edits"] {
                assert!(
                    update
                        .nodes
                        .iter()
                        .any(|(_, node)| node.label().or(node.value()) == Some(label)),
                    "missing prompt: {label}"
                );
            }
            let outcome = panel.handle(action, &mut session, &ctx, ScriptTransport::default());
            assert!(panel.confirmation.is_none());
            if !confirm {
                assert!(outcome.is_err());
                assert_eq!(session.stamp(), stamp);
                assert!(!session.can_undo());
                continue;
            }
            outcome.unwrap();
            let report = &panel
                .feedback
                .as_ref()
                .unwrap()
                .as_ref()
                .unwrap()
                .outcome
                .result;
            assert_eq!(report["trackId"], u64::from(track));
            assert_eq!(report["imported"], 1);
            assert!(!report.to_string().contains("Synthetic"));
            assert!(!report.to_string().contains("original"));
            let after = session.document().manifest().clone();
            assert_eq!(after["transport"]["bpm"], 113.);
            assert!(
                session
                    .script_mosaic_snapshot(track, 131072)
                    .unwrap()
                    .contains("root=65")
            );
            let undo = session.undo(session.stamp()).unwrap();
            assert_eq!(session.document().manifest(), &before);
            assert!(!session.can_undo());
            session.redo(undo).unwrap();
            assert_eq!(session.document().manifest(), &after);
        }
    }
}

#[cfg(any(
    target_os = "macos",
    all(target_os = "linux", target_pointer_width = "64")
))]
#[test]
#[ignore = "requires sibling ndms-script-host and its native sandbox"]
fn script_recorder_confirms_and_dispatches_silent_session_takes() {
    let (root, _, session) = fixture(
        br#"
        tool({can:'change',params:{op:text('record_session_scene')},run({op}){
            if (op === 'try_edit') return nota.set_tempo({bpm:199});
            const trackId=nota.get_overview().tracks[0].id;
            const args=op==='record_session_slot'?{trackId,scene:1}
                :op==='record_session_scene'?{scene:0}
                :op==='stop_session_record_slot'?{trackId}:{};
            return nota[op](args);
        }});
    "#,
    );
    let mut manifest = session.document().manifest().clone();
    manifest["tracks"] = json!([
        {"type":1,"armed":true,"instrument":{"kind":0}},
        {"type":1,"armed":true,"instrument":{"kind":0}}
    ]);
    manifest["sceneCount"] = json!(2);
    manifest["session"] = json!({"launchQuant":0});
    let document = session.document().clone().with_manifest(manifest).unwrap();
    let ctx = Context::default();
    let mut app = crate::Desktop::empty(None, Vec::new());
    app.scripts_visible = true;
    app.show_welcome = false;
    app.workspace = Some(crate::Workspace::new(document, &ctx, false));
    app.recording.use_test_recording_input(root.path());
    let session = &app.workspace.as_ref().unwrap().session;
    let track = session.track_id(0).unwrap();
    let dispatch = |app: &mut crate::Desktop, intent| {
        let stamp = app.workspace.as_ref().unwrap().session.stamp();
        app.dispatch(crate::Action::Script(ScriptAction { stamp, intent }), &ctx);
    };
    dispatch(&mut app, Intent::Review(0));
    dispatch(&mut app, Intent::Approve);
    wait_for_approval(
        &mut app.scripts,
        &mut app.workspace.as_mut().unwrap().session,
        &ctx,
    );
    let request = |app: &mut crate::Desktop, op| {
        app.scripts.review.as_mut().unwrap().arguments = json!({"op":op}).to_string();
        dispatch(app, Intent::Run);
        let deadline = Instant::now() + Duration::from_secs(10);
        while app.scripts.pending.is_some() {
            assert!(Instant::now() < deadline);
            app.poll_panels(&ctx);
            std::thread::sleep(Duration::from_millis(2));
        }
        app.scripts
            .confirmation
            .as_ref()
            .unwrap_or_else(|| {
                panic!(
                    "recording confirmation missing: {:?}",
                    app.scripts.feedback.as_ref().and_then(|r| r.as_ref().err())
                )
            })
            .id
    };
    let tick = |app: &mut crate::Desktop| {
        let ws = app.workspace.as_mut().unwrap();
        let end = ws.end_beat();
        app.playback.tick(
            &ctx,
            &mut ws.session,
            &ws.song.tempo,
            end,
            crate::playback::RecordingActivity {
                transport: app.recording.holds_transport(),
                strata: false,
            },
            |_| {},
        );
        app.recording_tick(&ctx);
        app.poll_panels(&ctx);
    };
    let receipt = |app: &crate::Desktop| {
        let result = app.scripts.feedback.as_ref().unwrap().as_ref().unwrap();
        assert!(matches!(result.effect, CompletionEffect::Recorder));
        result.outcome.result.clone()
    };
    let stamp = app.workspace.as_ref().unwrap().session.stamp();
    let obsolete = app.recording.test_pending_slot(stamp, track, 0);
    let stale = request(&mut app, "stop_session_record_slot");
    let pending = app.recording.test_pending_slot(stamp, track, 0);
    dispatch(
        &mut app,
        Intent::ResolveEdits {
            id: stale,
            confirm: true,
        },
    );
    assert!(
        matches!(app.scripts.feedback.as_ref(), Some(Err(error)) if error.contains("recorder changed"))
    );
    assert!(app.recording.capturing());
    assert!(obsolete.send(Ok(())).is_err());
    let id = request(&mut app, "stop_session_record_slot");
    dispatch(&mut app, Intent::ResolveEdits { id, confirm: true });
    assert_eq!(receipt(&app), serde_json::Value::Null);
    assert!(pending.send(Ok(())).is_err());
    assert!(!app.recording.capturing());

    dispatch(&mut app, Intent::Inspect);
    assert!(app.scripts.pending.is_some());
    let pending = app.recording.test_pending_slot(stamp, track, 0);
    app.poll_panels(&ctx);
    assert!(app.scripts.pending.is_none());
    let id = request(&mut app, "retry_take");
    dispatch(&mut app, Intent::ResolveEdits { id, confirm: true });
    assert_eq!(receipt(&app), json!({"result":"none"}));

    app.scripts.review.as_mut().unwrap().arguments = json!({"op":"retry_take"}).to_string();
    dispatch(&mut app, Intent::Run);
    assert!(app.scripts.pending.is_some());
    app.recording_action(crate::record::RecordingAction::Stop, &ctx);
    app.poll_panels(&ctx);
    assert!(app.scripts.pending.is_none() && app.scripts.confirmation.is_none());
    assert!(pending.send(Ok(())).is_err());

    let id = request(&mut app, "retry_take");
    dispatch(&mut app, Intent::ResolveEdits { id, confirm: true });
    assert_eq!(receipt(&app), json!({"result":"none"}));
    let id = request(&mut app, "record_session_scene");
    dispatch(&mut app, Intent::ResolveEdits { id, confirm: false });
    assert!(!app.recording.busy());
    let id = request(&mut app, "record_session_scene");
    dispatch(&mut app, Intent::ResolveEdits { id, confirm: true });
    assert!(matches!(app.scripts.feedback, Some(Err(_))));
    assert!(!app.recording.busy() && !app.playback.connecting_output());

    let session = &app.workspace.as_ref().unwrap().session;
    app.playback.connect_recording_test_clock(session);
    app.playback.play_recording_test_clock();
    let limit = Instant::now() + Duration::from_secs(5);
    while !app
        .playback
        .slot_start_clock(&app.workspace.as_ref().unwrap().session)
        .is_some_and(|clock| clock.playing)
    {
        assert!(Instant::now() < limit);
        tick(&mut app);
        std::thread::sleep(Duration::from_millis(2));
    }
    let id = request(&mut app, "record_session_scene");
    let replace = app.recording.loop_record_replace();
    app.recording.set_loop_record_mode(!replace).unwrap();
    dispatch(&mut app, Intent::ResolveEdits { id, confirm: true });
    assert!(matches!(app.scripts.feedback, Some(Err(_))));
    assert!(!app.recording.busy());

    let id = request(&mut app, "record_session_scene");
    assert!(!app.recording.busy());
    dispatch(&mut app, Intent::ResolveEdits { id, confirm: true });
    assert_eq!(receipt(&app), json!(track));
    app.revoke_mcp_recording();
    assert_eq!(
        app.recording
            .slot_indicator()
            .map(|(track, scene, _)| (track, scene)),
        Some((track, 0))
    );

    app.scripts.review.as_mut().unwrap().arguments = json!({"op":"retry_take"}).to_string();
    dispatch(&mut app, Intent::Run);
    assert!(app.scripts.pending.is_some());
    app.scripts_visible = false;
    app.poll_panels(&ctx);
    assert!(app.scripts.pending.is_none() && app.scripts.confirmation.is_none());
    app.scripts_visible = true;
    app.poll_panels(&ctx);
    assert!(app.scripts.confirmation.is_none());
    assert!(app.recording.slot_indicator().is_some());

    let before_edit = app.workspace.as_ref().unwrap().session.stamp();
    app.scripts.review.as_mut().unwrap().arguments = json!({"op":"try_edit"}).to_string();
    dispatch(&mut app, Intent::Run);
    let limit = Instant::now() + Duration::from_secs(5);
    while app.scripts.pending.is_some() {
        assert!(Instant::now() < limit);
        app.poll_panels(&ctx);
        std::thread::sleep(Duration::from_millis(2));
    }
    assert!(matches!(app.scripts.feedback, Some(Err(_))));
    assert!(app.scripts.confirmation.is_none());
    assert_eq!(app.workspace.as_ref().unwrap().session.stamp(), before_edit);

    // A different take on the same track and scene needs its own confirmation.
    let previous = app.recording.active_take_journal().unwrap().to_owned();
    let stale = request(&mut app, "stop_session_record_slot");
    app.recording_action(crate::record::RecordingAction::StopSlot(track), &ctx);
    let limit = Instant::now() + Duration::from_secs(5);
    while app.recording.busy() {
        assert!(Instant::now() < limit);
        tick(&mut app);
        std::thread::sleep(Duration::from_millis(2));
    }
    assert!(app.scripts.confirmation.is_none());
    assert!(
        matches!(app.scripts.feedback.as_ref(), Some(Err(error)) if error.contains("recorder changed"))
    );
    app.recording_action(
        crate::record::RecordingAction::RecordSlot { track, scene: 0 },
        &ctx,
    );
    let replacement = app.recording.active_take_journal().unwrap().to_owned();
    assert_ne!(replacement, previous);
    dispatch(
        &mut app,
        Intent::ResolveEdits {
            id: stale,
            confirm: true,
        },
    );
    assert!(matches!(app.scripts.feedback, Some(Err(_))));
    assert_eq!(
        app.recording.active_take_journal(),
        Some(replacement.as_path())
    );

    let id = request(&mut app, "retry_take");
    dispatch(&mut app, Intent::ResolveEdits { id, confirm: true });
    assert!(app.scripts.awaiting_recorder());
    let limit = Instant::now() + Duration::from_secs(5);
    while app.scripts.awaiting_recorder() {
        assert!(Instant::now() < limit);
        tick(&mut app);
        std::thread::sleep(Duration::from_millis(2));
    }
    assert_eq!(receipt(&app), json!({"result":"session"}));

    for (op, scene) in [("stop_session_record_slot", 0), ("stop_session_record", 1)] {
        if scene == 1 {
            let id = request(&mut app, "record_session_slot");
            dispatch(&mut app, Intent::ResolveEdits { id, confirm: true });
            assert_eq!(receipt(&app), serde_json::Value::Null);
        }
        assert_eq!(
            app.recording
                .slot_indicator()
                .map(|(track, scene, _)| (track, scene)),
            Some((track, scene))
        );
        let joining = (scene == 1).then(|| {
            let session = &app.workspace.as_ref().unwrap().session;
            app.recording
                .test_pending_join(session.stamp(), session.track_id(1).unwrap(), 0)
        });
        let id = request(&mut app, op);
        dispatch(&mut app, Intent::ResolveEdits { id, confirm: true });
        assert_eq!(receipt(&app), serde_json::Value::Null);
        assert!(joining.is_none_or(|pending| pending.send(Ok(())).is_err()));
        assert!(app.recording.slot_indicator().is_none());
        let limit = Instant::now() + Duration::from_secs(5);
        while app.recording.busy() {
            assert!(Instant::now() < limit);
            tick(&mut app);
            std::thread::sleep(Duration::from_millis(2));
        }
    }

    for op in ["stop_session_record_slot", "stop_session_record"] {
        let id = request(&mut app, op);
        dispatch(&mut app, Intent::ResolveEdits { id, confirm: true });
        assert_eq!(receipt(&app), serde_json::Value::Null);
    }

    let id = request(&mut app, "record_session_slot");
    dispatch(&mut app, Intent::ResolveEdits { id, confirm: true });
    assert_eq!(receipt(&app), serde_json::Value::Null);
    let id = request(&mut app, "retry_take");
    dispatch(&mut app, Intent::ResolveEdits { id, confirm: true });
    assert!(app.scripts.awaiting_recorder());
    dispatch(&mut app, Intent::Cancel);
    assert!(!app.scripts.awaiting_recorder());
    let limit = Instant::now() + Duration::from_secs(5);
    while app.recording.busy() {
        assert!(Instant::now() < limit);
        tick(&mut app);
        std::thread::sleep(Duration::from_millis(2));
    }
    assert!(app.recording.slot_indicator().is_none());

    app.playback.stop();
    let limit = Instant::now() + Duration::from_secs(5);
    while app
        .playback
        .slot_start_clock(&app.workspace.as_ref().unwrap().session)
        .is_none_or(|clock| clock.playing)
    {
        assert!(Instant::now() < limit);
        tick(&mut app);
        std::thread::sleep(Duration::from_millis(2));
    }
    app.recording.set_test_count_in(2);
    let id = request(&mut app, "record_session_slot");
    dispatch(&mut app, Intent::ResolveEdits { id, confirm: true });
    assert_eq!(receipt(&app), serde_json::Value::Null);
    assert!(app.playback.slot_count_pending());
    let id = request(&mut app, "retry_take");
    dispatch(&mut app, Intent::ResolveEdits { id, confirm: true });
    assert!(app.scripts.awaiting_recorder());
    app.playback.seek(2.0);
    let limit = Instant::now() + Duration::from_secs(5);
    while app.scripts.awaiting_recorder() {
        assert!(Instant::now() < limit);
        tick(&mut app);
        std::thread::sleep(Duration::from_millis(2));
    }
    assert_eq!(receipt(&app), json!({"result":"failed"}));
    assert!(!app.recording.busy());
    assert!(app.recording.slot_indicator().is_none());

    app.recording.set_test_count_in(0);
    app.recording_action(crate::record::RecordingAction::Start, &ctx);
    let limit = Instant::now() + Duration::from_secs(5);
    while !app.recording.can_retry_take() {
        assert!(Instant::now() < limit);
        tick(&mut app);
        std::thread::sleep(Duration::from_millis(2));
    }
    assert!(app.recording.slot_indicator().is_none());
    let id = request(&mut app, "retry_take");
    dispatch(&mut app, Intent::ResolveEdits { id, confirm: true });
    assert!(app.scripts.awaiting_recorder());
    let limit = Instant::now() + Duration::from_secs(5);
    while app.scripts.awaiting_recorder() {
        assert!(Instant::now() < limit);
        tick(&mut app);
        std::thread::sleep(Duration::from_millis(2));
    }
    assert_eq!(receipt(&app), json!({"result":"arrangement"}));

    let id = request(&mut app, "retry_take");
    dispatch(&mut app, Intent::ResolveEdits { id, confirm: true });
    assert!(app.scripts.awaiting_recorder());
    app.playback.seek(6.0);
    let limit = Instant::now() + Duration::from_secs(5);
    while app.scripts.awaiting_recorder() {
        assert!(Instant::now() < limit);
        tick(&mut app);
        std::thread::sleep(Duration::from_millis(2));
    }
    assert_eq!(receipt(&app), json!({"result":"failed"}));
    assert!(
        app.playback.beat >= 6.0,
        "old take rewound the newer transport"
    );

    let stamp = app.workspace.as_ref().unwrap().session.stamp();
    let pending = app.recording.test_pending_slot(stamp, track, 0);
    app.scripts.review.as_mut().unwrap().arguments =
        json!({"op":"stop_session_record_slot"}).to_string();
    dispatch(&mut app, Intent::Run);
    assert!(app.scripts.pending.is_some());
    dispatch(&mut app, Intent::Revoke);
    app.poll_panels(&ctx);
    assert!(app.scripts.review.as_ref().unwrap().approval.is_none());
    assert!(app.scripts.pending.is_none() && app.scripts.confirmation.is_none());
    assert!(app.recording.capturing());
    app.recording_action(crate::record::RecordingAction::Stop, &ctx);
    assert!(pending.send(Ok(())).is_err());
}

#[cfg(any(target_os = "macos", target_os = "linux"))]
#[test]
#[ignore = "requires sibling ndms-script-host and its native sandbox"]
fn f2315_reviewed_version_copies_keep_the_original_and_require_a_fresh_destination() {
    use crate::{Desktop, Workspace};
    let (root, _, original) = fixture(
        br#"
tool({name:"Versions",can:"destroy",params:{mode:{type:"text"}},run({mode}) {
    if (mode === "save") {
        if (!nota.list_versions().historyEnabled) throw new Error("version recording flag lost");
        return nota.save_version({note:"Piano take"});
    }
    const id = nota.list_versions().versions.find(v=>!v.current).id;
    return nota.switch_version({versionId:id,discardUnsavedChanges:true});
}});
"#,
    );
    let root = root.path().canonicalize().unwrap();
    let saved = ndms_history::save_version(
        original.document(),
        &root.join("original.nota"),
        Some("First"),
    )
    .unwrap();
    let baseline = ndms_history::read_history(saved.root()).unwrap();
    let saved_path = saved.root().to_owned();
    let ctx = Context::default();
    crate::theme::install_offscreen(&ctx, false);
    let mut desktop = Desktop::empty(None, Vec::new());
    desktop.workspace = Some(Workspace::new(saved, &ctx, false));
    desktop.scripts_visible = true;
    desktop.settings.current.record_version_history = true;
    desktop.scripts.record_version_history = true;
    let run = |desktop: &mut Desktop, mode: &str, confirm| {
        let session = &mut desktop.workspace.as_mut().unwrap().session;
        let panel = &mut desktop.scripts;
        panel.sync_project(session);
        if panel.review.is_none() || panel.review.as_ref().unwrap().approval.is_none() {
            for intent in [Intent::Review(0), Intent::Approve] {
                panel
                    .handle(intent, session, &ctx, ScriptTransport::default())
                    .unwrap();
            }
            wait_for_approval(panel, session, &ctx);
        }
        panel.review.as_mut().unwrap().arguments = json!({"mode":mode}).to_string();
        panel
            .handle(
                Intent::RunWithVersionReview,
                session,
                &ctx,
                ScriptTransport::default(),
            )
            .unwrap();
        let deadline = Instant::now() + Duration::from_secs(12);
        while panel.pending.is_some() {
            assert!(Instant::now() < deadline);
            panel.poll(session, &ctx);
            std::thread::sleep(Duration::from_millis(2));
        }
        let pending = panel.confirmation.as_ref().unwrap_or_else(|| {
            panic!(
                "review not shown: {:?}",
                panel
                    .feedback
                    .as_ref()
                    .and_then(|result| result.as_ref().err())
            )
        });
        ScriptAction {
            stamp: session.stamp(),
            intent: Intent::ResolveVersion {
                id: pending.id,
                confirm,
            },
        }
    };
    let edit = |desktop: &mut Desktop, bpm| {
        let session = &mut desktop.workspace.as_mut().unwrap().session;
        session
            .apply(session.stamp(), &[Command::SetTempo { bpm }])
            .unwrap();
    };
    edit(&mut desktop, 134.0);
    let cancelled = run(&mut desktop, "save", false);
    assert!(
        desktop.resolve_script_version_copy(&cancelled, &ctx, true, |_, _, _, _| panic!(
            "cancelled chooser"
        ))
    );
    let stale = run(&mut desktop, "save", true);
    edit(&mut desktop, 135.0);
    assert!(
        desktop
            .resolve_script_version_copy(&stale, &ctx, true, |_, _, _, _| panic!("stale chooser"))
    );
    let save = run(&mut desktop, "save", true);
    let new_path = root.join("second.nota");
    assert!(
        desktop.resolve_script_version_copy(&save, &ctx, true, |_, _, ext, parent| {
            assert_eq!(ext, "nota");
            assert_eq!(parent, Some(root.as_path()));
            Some(new_path.clone())
        })
    );
    assert_eq!(desktop.path(), Some(new_path.as_path()));
    assert_eq!(ndms_history::read_history(&saved_path).unwrap(), baseline);
    let history = ndms_history::read_history(&new_path).unwrap();
    assert_eq!(history.versions.len(), 2);
    assert!(
        history
            .versions
            .iter()
            .any(|v| v.note.as_deref() == Some("Piano take"))
    );
    assert!(!desktop.workspace.as_ref().unwrap().session.is_dirty());
    edit(&mut desktop, 162.0);
    let switch = run(&mut desktop, "switch", true);
    let restored = root.join("restored.nota");
    assert!(
        desktop
            .resolve_script_version_copy(&switch, &ctx, true, |_, _, _, _| Some(restored.clone()))
    );
    assert_eq!(
        desktop.path(),
        Some(restored.as_path()),
        "version copy request: {:?}",
        desktop
            .scripts
            .feedback
            .as_ref()
            .and_then(|result| result.as_ref().err())
    );
    assert_eq!(
        ndms_history::read_history(&restored).unwrap().head,
        baseline.head
    );
    assert_eq!(ndms_history::read_history(&new_path).unwrap(), history);
    assert!(!desktop.workspace.as_ref().unwrap().session.is_dirty());
}

#[test]
fn shutdown_waits_for_script_execution_and_verification_without_applying_results() {
    use eframe::egui::{ViewportCommand, ViewportId};
    for (checking, save) in [(true, false), (false, false), (true, true), (false, true)] {
        let ctx = Context::default();
        let mut app = crate::Desktop::empty(None, vec![]);
        app.replace(ndms_project::ProjectDocument::new(), &ctx);
        let stamp = app.workspace.as_ref().unwrap().session.stamp();
        let (approval, approval_result) = mpsc::channel();
        let (run, run_result) = mpsc::channel();
        let cancel = Cancellation::default();
        if checking {
            app.scripts.pending_approval = Some(PendingApproval {
                remember: false,
                stamp,
                result: approval_result,
                cancelled: false,
            });
        } else {
            app.scripts.pending = Some(Pending {
                started: std::time::Instant::now(),
                take: None,
                recorder: None,
                multisample: None,
                mosaic_label: None,
                sample: None,
                stamp,
                cancel: cancel.clone(),
                purpose: Purpose::Run,
                result: run_result,
                #[cfg(any(target_os = "macos", target_os = "linux", target_os = "windows"))]
                controller: None,
            });
        }
        let root = tempfile::tempdir().unwrap();
        if save {
            let path = root.path().join("saved.nota");
            assert!(app.save_as_destination(
                &ctx,
                Some(path.clone()),
                false,
                Some(crate::Transition::Quit)
            ));
            assert!(ndms_project::ProjectDocument::open(&path).is_ok());
        } else {
            app.request_transition(crate::Transition::Quit, &ctx);
        }
        let saved_stamp = app.workspace.as_ref().unwrap().session.stamp();
        let mut closed = || {
            ctx.run(Default::default(), |ctx| app.poll_shutdown(ctx))
                .viewport_output[&ViewportId::ROOT]
                .commands
                .contains(&ViewportCommand::Close)
        };
        assert!(!closed());
        if checking {
            approval.send(Err("synthetic failure".into())).ok().unwrap();
        } else {
            assert!(cancel.is_cancelled());
            run.send(Err(ScriptError::Cancelled)).ok().unwrap();
        }
        assert!(closed());
        assert_eq!(app.workspace.as_ref().unwrap().session.stamp(), saved_stamp);
        assert!(!app.scripts.busy());
    }
}
