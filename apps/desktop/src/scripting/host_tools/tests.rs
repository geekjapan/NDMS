// SPDX-License-Identifier: AGPL-3.0-only

use super::*;
use crate::{Action, Desktop, Workspace};
use serde_json::json;
use std::time::{Duration, Instant};

fn dispatch(app: &mut Desktop, ctx: &Context, intent: Intent) {
    let stamp = app.workspace.as_ref().unwrap().session.stamp();
    app.dispatch(Action::Script(ScriptAction { stamp, intent }), ctx);
}

fn setup(ctx: &Context, doc: ProjectDocument) -> Desktop {
    let mut app = Desktop::empty(None, vec![]);
    app.workspace = Some(Workspace::new(doc, ctx, false));
    app.show_welcome = false;
    app.scripts_visible = true;
    app.mcp.server = Some(McpServer::start(0).unwrap());
    app.tick_mcp(ctx);
    dispatch(&mut app, ctx, Intent::Review(0));
    dispatch(&mut app, ctx, Intent::Approve);
    super::super::tests::wait_for_approval(
        &mut app.scripts,
        &mut app.workspace.as_mut().unwrap().session,
        ctx,
    );
    app
}

fn grant(app: &mut Desktop, name: &'static str) {
    let stamp = app.workspace.as_ref().unwrap().session.stamp();
    let (version, names) = app.mcp.server.as_ref().unwrap().script_host_tools(stamp);
    assert!(names.contains(&name), "{names:?}");
    app.scripts
        .review
        .as_mut()
        .unwrap()
        .host_tools
        .set(version, name, true);
}

fn run(app: &mut Desktop, ctx: &Context, arguments: Value) -> Option<u64> {
    app.scripts.review.as_mut().unwrap().arguments = arguments.to_string();
    run_intent(app, ctx, Intent::Run)
}

fn run_intent(app: &mut Desktop, ctx: &Context, intent: Intent) -> Option<u64> {
    dispatch(app, ctx, intent);
    let deadline = Instant::now() + Duration::from_secs(5);
    while app.scripts.pending.is_some() {
        assert!(Instant::now() < deadline);
        app.scripts
            .poll(&mut app.workspace.as_mut().unwrap().session, ctx);
        std::thread::sleep(Duration::from_millis(1));
    }
    app.scripts
        .confirmation
        .as_ref()
        .map(|confirmation| confirmation.id)
}

fn result(app: &Desktop) -> &Value {
    &app.scripts
        .feedback
        .as_ref()
        .unwrap()
        .as_ref()
        .unwrap()
        .outcome
        .result
}

#[test]
#[ignore = "requires sibling ndms-script-host and its native sandbox"]
fn f2315_virtual_ports_require_permission_review_and_drain_only_on_confirmation() {
    let (_root, _, project) = super::super::tests::fixture(
        br#"tool({can:'change', params:{send:yesNo(false)}, run({send}){
        if (send) {
            const uid=nota.controller_inject({portName:'Synthetic',bytes:'B0 07 7F'});
            return uid.split(':')[1];
        }
        return nota.controller_sent({portName:'Synthetic'}).includes('B0 07 7F');
    }});"#,
    );
    let ctx = Context::default();
    let mut manifest = project.document().manifest().clone();
    manifest["tracks"] = json!([{"type":1,"volume":0.5,"instrument":{"kind":0}}]);
    let mut app = setup(
        &ctx,
        project.document().clone().with_manifest(manifest).unwrap(),
    );
    let send = json!({"send":true});
    let receive = json!({"send":false});
    let has_port = |app: &Desktop| app.midi_monitor.has_test_port("test:Synthetic");
    assert!(run(&mut app, &ctx, send.clone()).is_none());
    assert!(!has_port(&app));
    app.mcp
        .host
        .controllers
        .allow_script_simulation_for_test(true);
    app.tick_mcp(&ctx);
    assert!(run(&mut app, &ctx, send.clone()).is_none());
    grant(&mut app, "controller_inject");
    let id = run(&mut app, &ctx, send.clone()).unwrap();
    assert!(!has_port(&app));
    dispatch(&mut app, &ctx, Intent::ResolveEdits { id, confirm: false });
    assert!(!has_port(&app));
    let id = run(&mut app, &ctx, send.clone()).unwrap();
    app.mcp
        .host
        .controllers
        .allow_script_simulation_for_test(false);
    dispatch(&mut app, &ctx, Intent::ResolveEdits { id, confirm: true });
    assert!(app.scripts.feedback.as_ref().unwrap().is_err());
    assert!(!has_port(&app));
    app.mcp
        .host
        .controllers
        .allow_script_simulation_for_test(true);
    app.tick_mcp(&ctx);
    grant(&mut app, "controller_inject");
    let id = run(&mut app, &ctx, send).unwrap();
    dispatch(&mut app, &ctx, Intent::ResolveEdits { id, confirm: true });
    assert!(has_port(&app));
    app.poll_midi_controller(&ctx);
    app.poll_midi_controller(&ctx);
    finish_review(&mut app, &ctx);
    assert_eq!(result(&app), "Synthetic");
    let session = &mut app.workspace.as_mut().unwrap().session;
    let volume =
        |session: &ProjectSession| session.document().manifest()["tracks"][0]["volume"].clone();
    assert_eq!(volume(session), 1.5);
    session.undo(session.stamp()).unwrap();
    assert_eq!(volume(session), 0.5);
    session.redo(session.stamp()).unwrap();
    assert_eq!(volume(session), 1.5);
    app.tick_mcp(&ctx);
    assert!(run(&mut app, &ctx, receive.clone()).is_none());
    grant(&mut app, "controller_sent");
    for confirm in [false, true] {
        let id = run(&mut app, &ctx, receive.clone()).unwrap();
        dispatch(&mut app, &ctx, Intent::ResolveEdits { id, confirm });
    }
    finish_review(&mut app, &ctx);
    assert_eq!(result(&app), true);
    let id = run(&mut app, &ctx, receive).unwrap();
    dispatch(&mut app, &ctx, Intent::ResolveEdits { id, confirm: true });
    finish_review(&mut app, &ctx);
    assert_eq!(result(&app), false);
}

fn audio_project(source: &[u8]) -> (tempfile::TempDir, Context, Desktop) {
    let mut frames = vec![[0.0; 2]; 12_000];
    frames[257] = [0.25, -0.5];
    project_with_frames(source, frames)
}

fn project_with_frames(
    source: &[u8],
    frames: Vec<[f32; 2]>,
) -> (tempfile::TempDir, Context, Desktop) {
    let (root, _, project) = super::super::tests::fixture(source);
    let bundle = project.document().root();
    ndms_media::Audio {
        sample_rate: 48_000,
        frames,
    }
    .write_wav(&bundle.join("pulse.wav"))
    .unwrap();
    let mut manifest = project.document().manifest().clone();
    manifest["tracks"] = json!([
        {"type":0,"name":"Pulse","volume":1.0,"audioClips":[{"sample":"pulse.wav","startBeat":0.25,"active":true}]},
        {"type":0,"name":"Silent","volume":1.0}
    ]);
    manifest["transport"] = json!({"bpm":120});
    std::fs::write(bundle.join("project.json"), manifest.to_string()).unwrap();
    let ctx = Context::default();
    theme::install_offscreen(&ctx, false);
    ctx.enable_accesskit();
    ctx.style_mut(|style| style.animation_time = 0.0);
    let app = setup(&ctx, ProjectDocument::open(bundle).unwrap());
    (root, ctx, app)
}

fn host_button(app: &mut Desktop, ctx: &Context, label: &str) {
    host_control(app, ctx, label, egui::accesskit::Role::Button);
}

fn host_control(app: &mut Desktop, ctx: &Context, label: &str, role: egui::accesskit::Role) {
    click_control(ctx, label, role, |ctx| app.mcp_reviews(ctx));
}

fn click_control(
    ctx: &Context,
    label: &str,
    role: egui::accesskit::Role,
    mut paint: impl FnMut(&Context),
) {
    use egui::accesskit::{ActionRequest, NodeId};
    let mut frame = |click: Option<NodeId>| {
        ctx.run(
            egui::RawInput {
                screen_rect: Some(egui::Rect::from_min_size(
                    egui::Pos2::ZERO,
                    egui::vec2(1200., 800.),
                )),
                events: click
                    .map(|target| {
                        egui::Event::AccessKitActionRequest(ActionRequest {
                            action: egui::accesskit::Action::Click,
                            target,
                            data: None,
                        })
                    })
                    .into_iter()
                    .collect(),
                ..Default::default()
            },
            &mut paint,
        )
    };
    frame(None);
    let nodes = frame(None).platform_output.accesskit_update.unwrap().nodes;
    let target = nodes
        .iter()
        .find(|(_, node)| node.role() == role && node.label() == Some(label))
        .unwrap_or_else(|| panic!("Missing host button {label}"))
        .0;
    frame(Some(target));
}

fn submit(app: &mut Desktop, ctx: &Context, args: Value) {
    let id = run(app, ctx, args).unwrap_or_else(|| {
        panic!(
            "Missing confirmation: {:?}",
            app.scripts.feedback.as_ref().and_then(|r| r.as_ref().err())
        )
    });
    dispatch(app, ctx, Intent::ResolveEdits { id, confirm: true });
    assert!(
        app.scripts.host_job.is_some(),
        "{:?}",
        app.scripts.feedback.as_ref().and_then(|r| r.as_ref().err())
    );
    assert!(app.scripts.feedback.is_none());
}

fn finish_export(app: &mut Desktop, ctx: &Context) {
    let deadline = Instant::now() + Duration::from_secs(10);
    while app.export.is_some() {
        assert!(Instant::now() < deadline);
        app.tick_export(ctx);
        std::thread::sleep(Duration::from_millis(1));
    }
    finish_review(app, ctx);
}

const EXPORT: &[u8] =
    br#"tool({can:'destroy',params:{stems:yesNo(false),long:yesNo(false)},run({stems,long}){
    const totalBeats=long ? 2048 : 0.25;
    if(stems) return nota.export_stems({folder:'Hint',totalBeats,startBeat:0.25}) + 10;
    return nota.export_master({path:'Hint.wav',totalBeats,startBeat:0.25}).toUpperCase();
}});"#;

#[test]
#[ignore = "requires sibling ndms-script-host and its native sandbox"]
fn f2315_export_uses_owner_destinations_and_only_reports_written_audio() {
    let (root, ctx, mut app) = audio_project(EXPORT);
    let stamp = app.workspace.as_ref().unwrap().session.stamp();
    app.mcp.host.allow_script_export_for_test();
    app.tick_mcp(&ctx);
    grant(&mut app, "export_master");
    grant(&mut app, "export_stems");
    let mix = root.path().join("chosen.wav");
    let stems = root.path().join("chosen-folder");
    for (is_stems, destination) in [(false, &mix), (true, &stems)] {
        let args = json!({"stems":is_stems});
        submit(&mut app, &ctx, args.clone());
        assert!(!destination.exists());
        host_button(&mut app, &ctx, "Decline");
        finish_export(&mut app, &ctx);
        assert!(app.scripts.feedback.as_ref().unwrap().is_err());
        assert!(!destination.exists());
        submit(&mut app, &ctx, args);
        app.playback.playing = true;
        crate::files::TEST_DESTINATION.set(Some(destination.clone()));
        host_button(&mut app, &ctx, "Choose destination…");
        assert!(app.export.is_some());
        assert!(!app.playback.playing);
        assert!(app.scripts.feedback.is_none());
        finish_export(&mut app, &ctx);
        if is_stems {
            assert_eq!(result(&app), 12);
        } else {
            assert_eq!(result(&app), "EXPORT-1");
        }
    }
    let audio = ndms_media::Audio::read(&mix).unwrap();
    assert_eq!(audio.frames.len(), 6000);
    assert!(audio.frames[257][0] > 0.0 && audio.frames[257][1] < 0.0);
    let files = std::fs::read_dir(&stems)
        .unwrap()
        .map(|e| ndms_media::Audio::read(&e.unwrap().path()).unwrap())
        .collect::<Vec<_>>();
    assert_eq!(files.len(), 2);
    assert!(files.iter().any(|file| file.frames == audio.frames));
    assert!(files.iter().any(|file| file.frames == vec![[0.0; 2]; 6000]));
    assert_eq!(app.workspace.as_ref().unwrap().session.stamp(), stamp);
    assert!(!root.path().join("Hint.wav").exists());
}

#[test]
#[ignore = "requires sibling ndms-script-host and its native sandbox"]
fn f2315_export_protects_existing_data_and_cancels_active_writes() {
    for stems in [false, true] {
        let (root, ctx, mut app) = audio_project(EXPORT);
        app.mcp.host.allow_script_export_for_test();
        app.tick_mcp(&ctx);
        grant(
            &mut app,
            if stems {
                "export_stems"
            } else {
                "export_master"
            },
        );
        let path = root.path().join("cancelled.wav");
        submit(&mut app, &ctx, json!({"stems":stems,"long":true}));
        crate::files::TEST_DESTINATION.set(Some(path.clone()));
        host_button(&mut app, &ctx, "Choose destination…");
        assert!(app.export.is_some());
        dispatch(&mut app, &ctx, Intent::Cancel);
        app.sync_mcp_grants().unwrap();
        finish_export(&mut app, &ctx);
        assert!(!path.exists());
        assert!(app.scripts.feedback.as_ref().unwrap().is_err());
        assert_eq!(std::fs::read_dir(root.path()).unwrap().count(), 1);
        let target = root.path().join("existing.wav");
        let sentinel = if stems {
            std::fs::create_dir(&target).unwrap();
            target.join("keep")
        } else {
            target.clone()
        };
        std::fs::write(&sentinel, b"owner data").unwrap();
        submit(&mut app, &ctx, json!({"stems":stems}));
        crate::files::TEST_DESTINATION.set(Some(target));
        host_button(&mut app, &ctx, "Choose destination…");
        finish_export(&mut app, &ctx);
        assert!(app.scripts.feedback.as_ref().unwrap().is_err());
        assert_eq!(std::fs::read(&sentinel).unwrap(), b"owner data");
    }
}

const ANALYZE: &[u8] = br#"tool({can:'change',params:{operation:{type:'text'}},run({operation}){
    const trackId=nota.get_overview().tracks[0].id, clipIndex=0;
    const result=operation==='stems' ? nota.separate_stems({trackId,clipIndex})
        : nota.convert_audio_to_midi({trackId,clipIndex,mode:operation});
    log(operation, result.stemTrackIds?.length ?? result.notes);
    return result;
}});"#;

fn share_models(app: &mut Desktop, ctx: &Context) {
    app.analysis
        .share_script_fixture_models(app.mcp.server.as_mut().unwrap());
    app.tick_mcp(ctx);
    grant(app, "separate_stems");
    grant(app, "convert_audio_to_midi");
}

fn finish_analysis(app: &mut Desktop, ctx: &Context) {
    let deadline = Instant::now() + Duration::from_secs(10);
    while app.scripts.host_job.is_some() || app.analysis.converting() {
        assert!(Instant::now() < deadline);
        app.tick_mcp(ctx);
        std::thread::sleep(Duration::from_millis(1));
    }
    app.tick_mcp(ctx);
}

#[test]
#[ignore = "requires sibling ndms-script-host and its native sandbox"]
fn f2315_analyze_local_clip_reviews_receipts_undo_redo_and_reopen() {
    for (operation, button) in [
        ("melody", "Transcribe melody"),
        ("harmony", "Transcribe harmony"),
        ("stems", "Separate stems"),
    ] {
        let (root, ctx, mut app) = audio_project(ANALYZE);
        let session = &app.workspace.as_ref().unwrap().session;
        let original = session.document().manifest().clone();
        let input = session.document().resolve_sample("pulse.wav").unwrap();
        let before = std::fs::read(&input).unwrap();
        let args = json!({"operation":operation});
        assert!(run(&mut app, &ctx, args.clone()).is_none());
        assert!(app.scripts.feedback.as_ref().unwrap().is_err());
        share_models(&mut app, &ctx);
        submit(&mut app, &ctx, args.clone());
        host_button(&mut app, &ctx, "Decline");
        finish_analysis(&mut app, &ctx);
        assert!(app.scripts.feedback.as_ref().unwrap().is_err());
        assert_eq!(
            app.workspace
                .as_ref()
                .unwrap()
                .session
                .document()
                .manifest(),
            &original
        );
        submit(&mut app, &ctx, args);
        host_button(&mut app, &ctx, button);
        assert!(app.analysis.converting());
        assert!(app.scripts.feedback.is_none());
        finish_analysis(&mut app, &ctx);
        let receipt = result(&app).clone();
        let count = match operation {
            "stems" => 4,
            "melody" => 1,
            _ => 2,
        };
        let completion = app.scripts.feedback.as_ref().unwrap().as_ref().unwrap();
        assert_eq!(completion.outcome.log, [format!("{operation} {count}")]);
        assert!(matches!(completion.effect, CompletionEffect::ProjectEdit));
        let session = &mut app.workspace.as_mut().unwrap().session;
        let changed = session.document().manifest().clone();
        let tracks = &changed["tracks"];
        if operation == "stems" {
            assert_eq!(tracks[0]["audioClips"][0]["active"], false);
            assert_eq!(receipt["groupTrackId"], json!(session.track_id(1).unwrap()));
            for (n, name) in ["Drums", "Bass", "Other", "Vocals"].iter().enumerate() {
                assert_eq!(
                    receipt["stemTrackIds"][n],
                    json!(session.track_id(n + 2).unwrap())
                );
                assert_eq!(tracks[n + 2]["name"], *name);
                assert_eq!(tracks[n + 2]["audioClips"][0]["startBeat"], 0.25);
            }
        } else {
            let clip = &tracks[2]["midiClips"][0];
            let expected = if operation == "melody" { 1 } else { 2 };
            assert_eq!(
                receipt,
                json!({"trackId":session.track_id(2).unwrap(),"clipIndex":0,"notes":expected})
            );
            assert_eq!(tracks[2]["instrument"]["kind"], 6);
            assert_eq!(clip["startBeat"], 0.25);
            assert_eq!(clip["notes"].as_array().unwrap().len(), expected);
            assert_eq!(clip["notes"][0]["pitch"], 69);
            assert_eq!(tracks[0]["audioClips"][0]["active"], true);
        }
        session.undo(session.stamp()).unwrap();
        assert!(!session.can_undo());
        assert_eq!(session.document().manifest(), &original);
        session.redo(session.stamp()).unwrap();
        assert_eq!(session.document().manifest(), &changed);
        let path = root.path().join("saved.nota");
        ndms_storage::save_as(session.document(), &path).unwrap();
        let reopened = ProjectDocument::open(&path).unwrap();
        if operation == "stems" {
            for n in 2..6 {
                let sample = reopened.manifest()["tracks"][n]["audioClips"][0]["sample"]
                    .as_str()
                    .unwrap();
                let file = reopened.resolve_sample(sample).unwrap();
                assert!(file.starts_with(path.canonicalize().unwrap()));
                let stem = ndms_media::Audio::read(&file).unwrap();
                assert_eq!(stem.frames.len(), 12000);
                assert!(stem.frames.iter().any(|frame| frame[0] != 0.0));
            }
        } else {
            assert_eq!(
                reopened.manifest()["tracks"][2]["midiClips"],
                tracks[2]["midiClips"]
            );
        }
        assert_eq!(std::fs::read(&input).unwrap(), before);
    }
}

#[test]
#[ignore = "requires sibling ndms-script-host and its native sandbox"]
fn f2315_analyze_cancel_and_revoke_cannot_commit_late_results() {
    for (operation, button) in [
        ("harmony", "Transcribe harmony"),
        ("stems", "Separate stems"),
    ] {
        for cancel in [Some(Intent::Cancel), Some(Intent::Revoke), None] {
            let (root, ctx, mut app) = audio_project(ANALYZE);
            let session = &app.workspace.as_ref().unwrap().session;
            let stamp = session.stamp();
            let original = session.document().manifest().clone();
            share_models(&mut app, &ctx);
            submit(&mut app, &ctx, json!({"operation":operation}));
            host_button(&mut app, &ctx, button);
            assert!(app.analysis.converting());
            if let Some(cancel) = cancel {
                dispatch(&mut app, &ctx, cancel);
            } else {
                let access = &mut app.scripts.review.as_mut().unwrap().host_tools;
                let name = if operation == "stems" {
                    "separate_stems"
                } else {
                    "convert_audio_to_midi"
                };
                access.set(access.version, name, false);
            }
            finish_analysis(&mut app, &ctx);
            assert!(!matches!(app.scripts.feedback, Some(Ok(_))));
            let session = &app.workspace.as_ref().unwrap().session;
            assert_eq!(session.stamp(), stamp);
            assert!(!session.can_undo());
            assert_eq!(session.document().manifest(), &original);
            assert_eq!(std::fs::read_dir(root.path()).unwrap().count(), 1);
            assert_eq!(
                std::fs::read_dir(session.document().root())
                    .unwrap()
                    .count(),
                3
            );
        }
    }
}

#[test]
#[ignore = "requires sibling ndms-script-host and its native sandbox"]
fn f2315_analyze_long_clips_undo_once_and_reject_silent_midi_or_overlong_stems() {
    const RATE: usize = 44_100;
    for (frames, button, operation, accepted) in [
        (12_000, "Transcribe melody", "melody", false),
        (31 * RATE, "Transcribe harmony", "harmony", true),
        (31 * RATE, "Separate stems", "stems", true),
        (600 * RATE + 1, "Separate stems", "stems", false),
    ] {
        let mut data = vec![[0.0; 2]; 12_000];
        if frames > data.len() {
            data[257] = [0.25, -0.5];
        }
        let (_root, ctx, mut app) = project_with_frames(ANALYZE, data);
        let session = &app.workspace.as_ref().unwrap().session;
        let original = session.document().manifest().clone();
        let stamp = session.stamp();
        let input = session.document().resolve_sample("pulse.wav").unwrap();
        {
            let mut file = std::fs::OpenOptions::new()
                .write(true)
                .open(&input)
                .unwrap();
            ndms_media::Audio::write_wav_header(&mut file, RATE as u32, frames, 2).unwrap();
            file.set_len(44 + 8 * frames as u64).unwrap();
        }
        share_models(&mut app, &ctx);
        submit(&mut app, &ctx, json!({"operation":operation}));
        host_button(&mut app, &ctx, button);
        finish_analysis(&mut app, &ctx);
        if accepted {
            let receipt = result(&app);
            if operation == "stems" {
                assert_eq!(receipt["stemTrackIds"].as_array().unwrap().len(), 4);
            } else {
                assert_eq!(receipt["notes"], 2);
            }
            let session = &mut app.workspace.as_mut().unwrap().session;
            assert_ne!(session.document().manifest(), &original);
            session.undo(session.stamp()).unwrap();
        } else {
            assert!(app.scripts.feedback.as_ref().unwrap().is_err());
            assert_eq!(app.workspace.as_ref().unwrap().session.stamp(), stamp);
        }
        let session = &app.workspace.as_ref().unwrap().session;
        assert!(!session.can_undo());
        assert_eq!(session.document().manifest(), &original);
    }
}

fn finish_review(app: &mut Desktop, ctx: &Context) {
    let deadline = Instant::now() + Duration::from_secs(5);
    while app.scripts.host_job.is_some() {
        assert!(Instant::now() < deadline);
        app.scripts
            .poll_host(&app.workspace.as_ref().unwrap().session, ctx);
        if app.scripts.host_job.is_some() {
            app.tick_mcp(ctx);
            let _ = ctx.run(egui::RawInput::default(), |ctx| {
                egui::CentralPanel::default().show(ctx, |ui| {
                    app.scripts.review.as_mut().unwrap().host_tools.controls(
                        ui,
                        app.mcp.server.as_ref(),
                        app.workspace.as_ref().unwrap().session.stamp(),
                        app.scripts.host_job.as_ref(),
                    );
                });
                app.mcp_reviews(ctx);
            });
            std::thread::sleep(Duration::from_millis(2));
        }
    }
}

#[test]
#[ignore = "requires sibling ndms-script-host and its native sandbox"]
fn f2315_script_preset_save_needs_both_approvals_and_never_replaces_a_preset() {
    let (root, _, project) = super::super::tests::fixture(
        br#"
        tool({can:'destroy',run({slot}){
            const trackId = nota.get_overview().tracks[0].id;
            const ok = nota.save_preset({trackId,deviceIndex:slot,displayName:"Synthetic preset"});
            return ok ? "made" : "skipped";
        }});
    "#,
    );
    let ctx = Context::default();
    ctx.enable_accesskit();
    let mut manifest = project.document().manifest().clone();
    manifest["tracks"] = json!([{"type":0,"name":"Fixture","devices":[{"builtinKind":4}]}]);
    let mut app = setup(
        &ctx,
        project.document().clone().with_manifest(manifest).unwrap(),
    );
    let stamp = app.workspace.as_ref().unwrap().session.stamp();
    app.browser.configure(Some(root.path().to_owned()));
    let path = root.path().join("browser/settings.json");
    let args = json!({"slot":0});
    assert!(run(&mut app, &ctx, args.clone()).is_none());
    app.review_script_preset_saves(true);
    app.tick_mcp(&ctx);
    grant(&mut app, "save_preset");
    let id = run(&mut app, &ctx, args.clone()).unwrap();
    assert!(!path.exists());
    dispatch(&mut app, &ctx, Intent::ResolveEdits { id, confirm: false });
    submit(&mut app, &ctx, args.clone());
    host_button(&mut app, &ctx, "Deny");
    finish_review(&mut app, &ctx);
    assert!(app.scripts.feedback.as_ref().unwrap().is_err());
    assert!(!path.exists());

    submit(&mut app, &ctx, json!({"slot":4}));
    host_button(&mut app, &ctx, "Save preset");
    finish_review(&mut app, &ctx);
    assert_eq!(result(&app), "skipped");
    assert!(!path.exists());
    submit(&mut app, &ctx, args.clone());
    host_button(&mut app, &ctx, "Save preset");
    finish_review(&mut app, &ctx);
    assert_eq!(result(&app), "made");
    let stored = std::fs::read(&path).unwrap();
    let mut reopened = crate::browser::BrowserState::default();
    reopened.configure(Some(root.path().to_owned()));
    assert_eq!(reopened.mcp_user_presets().len(), 1);
    submit(&mut app, &ctx, args);
    host_button(&mut app, &ctx, "Save preset");
    finish_review(&mut app, &ctx);
    assert!(app.scripts.feedback.as_ref().unwrap().is_err());
    assert_eq!(std::fs::read(path).unwrap(), stored);
    assert_eq!(app.workspace.as_ref().unwrap().session.stamp(), stamp);
}

#[test]
#[ignore = "requires sibling ndms-script-host and its native sandbox"]
fn f2315_script_scan_creates_only_missing_presets_after_review() {
    use std::fs;
    let (root, ctx, mut app) = audio_project(
        br#"tool({can:'change',run({again}){
            const n=nota.scan_sample_packs();
            if (again && n===0) nota.set_tempo({bpm:97});
            return {created:n, next:n+1};
        }});"#,
    );
    let root = root.path().canonicalize().unwrap();
    let pack = root.join("Samples/Downloaded/Synthetic");
    let presets = root.join("Mosaic Packs");
    fs::create_dir_all(&pack).unwrap();
    fs::create_dir(&presets).unwrap();
    fs::write(pack.join(".nota-pack"), "synthetic").unwrap();
    fs::write(pack.join("main.sfz"), "<region> sample=Pulse.wav key=60\n").unwrap();
    let wave = pack.join("Pulse.wav");
    ndms_media::Audio {
        sample_rate: 48000,
        frames: vec![[0.2, 0.2]; 2048],
    }
    .write_wav_with_channels(&wave, 1)
    .unwrap();
    let original = fs::read(&wave).unwrap();
    let output = presets.join("Synthetic/Synthetic.notapreset");
    let stamp = app.workspace.as_ref().unwrap().session.stamp();
    app.share_script_pack_folders(&root);
    app.tick_mcp(&ctx);
    grant(&mut app, "scan_sample_packs");
    submit(&mut app, &ctx, json!({}));
    host_button(&mut app, &ctx, "Decline");
    finish_review(&mut app, &ctx);
    assert!(app.scripts.feedback.as_ref().unwrap().is_err());
    assert!(!output.exists());
    submit(&mut app, &ctx, json!({}));
    host_button(&mut app, &ctx, "Allow");
    finish_review(&mut app, &ctx);
    assert_eq!(result(&app), &json!({"created":1,"next":2}));
    let saved = fs::read_to_string(&output).unwrap();
    assert!(saved.contains("samples:Downloaded/Synthetic/Pulse.wav"));
    app.tick_mcp(&ctx);
    grant(&mut app, "scan_sample_packs");
    submit(&mut app, &ctx, json!({}));
    host_button(&mut app, &ctx, "Allow");
    finish_review(&mut app, &ctx);
    assert_eq!(result(&app), &json!({"created":0,"next":1}));
    app.tick_mcp(&ctx);
    grant(&mut app, "scan_sample_packs");
    submit(&mut app, &ctx, json!({"again":true}));
    host_button(&mut app, &ctx, "Allow");
    finish_review(&mut app, &ctx);
    let error = app
        .scripts
        .feedback
        .as_ref()
        .unwrap()
        .as_ref()
        .err()
        .unwrap();
    assert!(error.contains("completed"), "{error}");
    assert_eq!(fs::read_to_string(output).unwrap(), saved);
    assert_eq!(fs::read(wave).unwrap(), original);
    assert_eq!(app.workspace.as_ref().unwrap().session.stamp(), stamp);
}

#[test]
#[ignore = "requires Python 3 for local fixtures and sibling ndms-script-host"]
fn f2315_script_packages_only_apply_the_selected_managed_items() {
    use egui::accesskit::Role;
    for (source, kind, label, file) in [
        (" PAcKs ", "packs", "First approved pack", "alpha.wav"),
        ("SKILLS", "skills", "First approved skill", "SKILL.md"),
    ] {
        let (root, ctx, mut app) = audio_project(
            br#"
            tool({can:"destroy",run({op,source,ids}){
                const rows=nota[op]({source,ids});
                log(rows[0].outcome);
                return {rows, outcomes:rows.map(row=>row.outcome)};
            }});
        "#,
        );
        let root = root.path().canonicalize().unwrap();
        let store = app.share_script_download_fixture(&root, kind);
        let stamp = app.workspace.as_ref().unwrap().session.stamp();
        let foreign = root.join("keep");
        std::fs::write(&foreign, b"keep").unwrap();
        app.tick_mcp(&ctx);
        let install =
            json!({"op":"install_downloads","source":source,"ids":[" alpha ","bravo","alpha"]});
        let remove = json!({"op":"remove_downloads","source":source,"ids":["alpha"]});
        assert!(run(&mut app, &ctx, install.clone()).is_none());
        grant(&mut app, "install_downloads");
        assert!(run(&mut app, &ctx, remove.clone()).is_none());
        submit(&mut app, &ctx, install.clone());
        host_button(&mut app, &ctx, "Decline");
        finish_review(&mut app, &ctx);
        assert!(app.scripts.feedback.as_ref().unwrap().is_err());
        assert!(store.installed().unwrap().is_empty());
        submit(&mut app, &ctx, install);
        host_control(&mut app, &ctx, label, Role::CheckBox);
        assert!(store.installed().unwrap().is_empty());
        host_button(&mut app, &ctx, "Install selected (1)");
        finish_review(&mut app, &ctx);
        assert_eq!(
            result(&app),
            &json!({"rows":[{"id":"alpha","outcome":"installed"},{"id":"bravo","outcome":"denied"}],"outcomes":["installed","denied"]})
        );
        let items = store.installed().unwrap();
        assert_eq!(items.len(), 1);
        let path = store.data_path(&items[0]).join(file);
        let bytes = std::fs::read(&path).unwrap();
        assert!(!bytes.is_empty());

        app.tick_mcp(&ctx);
        grant(&mut app, "remove_downloads");
        let mut unknown = remove.clone();
        unknown["ids"] = json!(["keep"]);
        let id = run(&mut app, &ctx, unknown).unwrap();
        dispatch(&mut app, &ctx, Intent::ResolveEdits { id, confirm: true });
        assert!(app.scripts.feedback.as_ref().unwrap().is_err());
        submit(&mut app, &ctx, remove.clone());
        host_button(&mut app, &ctx, "Decline");
        finish_review(&mut app, &ctx);
        assert_eq!(std::fs::read(&path).unwrap(), bytes);
        submit(&mut app, &ctx, remove);
        host_control(&mut app, &ctx, label, Role::CheckBox);
        assert!(path.exists());
        host_button(&mut app, &ctx, "Remove selected (1)");
        finish_review(&mut app, &ctx);
        assert_eq!(
            result(&app),
            &json!({"rows":[{"id":"alpha","outcome":"removed"}],"outcomes":["removed"]})
        );
        assert!(!path.exists());
        assert!(store.installed().unwrap().is_empty());
        assert_eq!(std::fs::read(foreign).unwrap(), b"keep");
        assert_eq!(app.workspace.as_ref().unwrap().session.stamp(), stamp);
    }
}

#[cfg(target_os = "linux")]
mod plugins;
mod sequence;
