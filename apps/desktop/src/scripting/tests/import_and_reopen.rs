// SPDX-License-Identifier: AGPL-3.0-only

use eframe::egui::accesskit::{Action as AccessAction, ActionRequest, Node, NodeId};

use super::*;
use crate::{Action, Desktop, Transition};

const ORIGINAL: &str = "tool({name:'Copy', can:'read', run(){return 'original-only';}});\r\n";
const EXTERNAL_EDIT: &str =
    "tool({name:'Copy', can:'change', run(){nota.set_tempo({bpm:168}); return 'edited-only';}});\n";
const LEGACY_TOOL: &str = concat!(
    "export default tool({name:'Legacy tempo', can:'change', run(){\r\n",
    "  nota.set_tempo({bpm:154.5}); log('legacy-tempo'); return {bpm:154.5};\r\n",
    "}});\r\n",
);

fn desktop() -> (Desktop, Context) {
    let ctx = Context::default();
    theme::install_offscreen(&ctx, false);
    ctx.enable_accesskit();
    ctx.style_mut(|style| style.animation_time = 0.0);
    let mut app = Desktop::empty(None, Vec::new());
    app.dispatch(Action::OpenScripts, &ctx);
    (app, ctx)
}

fn open(app: &mut Desktop, ctx: &Context, bundle: &std::path::Path) {
    app.dispatch(Action::Transition(Transition::Open(bundle.into())), ctx);
    assert_eq!(session(app).document().root(), bundle);
}

fn session(app: &Desktop) -> &ProjectSession {
    &app.workspace.as_ref().unwrap().session
}

fn dispatch(app: &mut Desktop, ctx: &Context, intent: Intent) {
    let stamp = session(app).stamp();
    app.dispatch(Action::Script(ScriptAction { stamp, intent }), ctx);
}

fn frame(app: &mut Desktop, ctx: &Context, click: Option<NodeId>) -> Vec<(NodeId, Node)> {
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
        |ctx| app.draw(ctx, &mut actions),
    );
    for action in actions {
        if let Action::Script(_) = action {
            app.dispatch(action, ctx);
        }
    }
    output.platform_output.accesskit_update.unwrap().nodes
}

fn press(app: &mut Desktop, ctx: &Context, label: &str) {
    let nodes = frame(app, ctx, None);
    let target = nodes
        .iter()
        .find(|(_, node)| node.label() == Some(label))
        .unwrap_or_else(|| panic!("Scripts panel did not show {label:?}"))
        .0;
    frame(app, ctx, Some(target));
}

fn run_and_wait_for_worker(app: &mut Desktop, ctx: &Context) {
    press(app, ctx, "Run script");
    let deadline = Instant::now() + Duration::from_secs(5);
    while app.scripts.pending.is_some() {
        assert!(Instant::now() < deadline, "script worker did not finish");
        app.poll_panels(ctx);
        std::thread::sleep(Duration::from_millis(1));
    }
}

fn finish(app: &mut Desktop, ctx: &Context) {
    let deadline = Instant::now() + Duration::from_secs(5);
    while app.scripts.busy() {
        assert!(Instant::now() < deadline, "script worker did not finish");
        app.poll_panels(ctx);
        std::thread::sleep(Duration::from_millis(1));
    }
    if let Some(Err(error)) = &app.scripts.feedback {
        panic!("{error}");
    }
}

fn assert_unapproved(app: &mut Desktop, ctx: &Context) {
    let before = session(app).stamp();
    let nodes = frame(app, ctx, None);
    assert!(
        nodes
            .iter()
            .any(|(_, node)| node.label() == Some("Approve these bytes"))
    );
    assert!(
        nodes
            .iter()
            .all(|(_, node)| node.label() != Some("Run script"))
    );
    dispatch(app, ctx, Intent::Run);
    assert!(matches!(
        &app.scripts.feedback, Some(Err(error)) if error == "Approve these bytes first."
    ));
    assert!(!app.scripts.busy());
    assert_eq!(session(app).stamp(), before);
}

fn outcome(app: &Desktop) -> &RunResult {
    &app.scripts
        .feedback
        .as_ref()
        .unwrap()
        .as_ref()
        .unwrap()
        .outcome
}

#[test]
#[ignore = "requires sibling ndms-script-host and its native sandbox"]
fn reopening_an_externally_edited_copy_revokes_original_approval_and_pending_run() {
    let (root, original_file, fixture) = fixture(ORIGINAL.as_bytes());
    let original = fixture.document().root();
    let copy = root.path().join("External edit.nota");
    let (mut app, ctx) = desktop();
    open(&mut app, &ctx, original);
    assert!(app.save_to(&ctx, &copy, false));
    open(&mut app, &ctx, original);

    press(&mut app, &ctx, "Review Synthetic");
    press(&mut app, &ctx, "Approve these bytes");
    finish(&mut app, &ctx);
    press(&mut app, &ctx, "Run script");
    finish(&mut app, &ctx);
    assert_eq!(outcome(&app).result, "original-only");

    let review = app.scripts.review.as_ref().unwrap();
    let reference = review.bundle.reference().to_owned();
    let original_fingerprint = review.bundle.fingerprint();
    let original_host = review.approval.clone().unwrap();
    let original_stamp = session(&app).stamp();
    assert!(original_host.is_approved(original_fingerprint));
    press(&mut app, &ctx, "Run script");
    let cancellation = app.scripts.pending.as_ref().unwrap().cancel.clone();

    let copy_file = copy.join(reference);
    assert_eq!(fs::read(&copy_file).unwrap(), ORIGINAL.as_bytes());
    fs::write(&copy_file, EXTERNAL_EDIT).unwrap();
    open(&mut app, &ctx, &copy);
    assert!(cancellation.is_cancelled());
    assert!(!original_host.is_approved(original_fingerprint));
    assert!(!app.scripts.busy());
    assert!(app.scripts.review.is_none());
    assert_eq!(fs::read(&original_file).unwrap(), ORIGINAL.as_bytes());

    app.dispatch(
        Action::Script(ScriptAction {
            stamp: original_stamp,
            intent: Intent::Run,
        }),
        &ctx,
    );
    assert!(matches!(&app.scripts.feedback, Some(Err(error)) if error.contains("project changed")));
    press(&mut app, &ctx, "Review Synthetic");
    let edited = &app.scripts.review.as_ref().unwrap().bundle;
    assert_eq!(edited.source(), EXTERNAL_EDIT);
    assert_ne!(edited.fingerprint(), original_fingerprint);
    assert_unapproved(&mut app, &ctx);
    assert_eq!(app.workspace.as_ref().unwrap().song.base_bpm, 120.);
    assert!(!session(&app).can_undo());

    press(&mut app, &ctx, "Approve these bytes");
    finish(&mut app, &ctx);
    press(&mut app, &ctx, "Run script");
    finish(&mut app, &ctx);
    assert_eq!(outcome(&app).result, "edited-only");
    assert_eq!(app.workspace.as_ref().unwrap().song.base_bpm, 168.);
}

#[test]
#[ignore = "requires sibling ndms-script-host and its native sandbox"]
fn imported_nota_v1_javascript_matches_the_embedded_tool_only_after_fresh_approval() {
    let (root, _, fixture) = fixture(LEGACY_TOOL.as_bytes());
    let original = fixture.document().root();
    let id = entries(fixture.document())[0]["id"].as_str().unwrap();
    let input = root.path().join("Legacy tempo.notatool");
    fs::write(
        &input,
        json!({
            "format": "nota.tool",
            "formatVersion": 1,
            "id": id,
            "kind": "script",
            "name": "Synthetic",
            "author": "Synthetic author",
            "version": 4,
            "description": "Sets a fixed tempo",
            "source": LEGACY_TOOL,
        })
        .to_string(),
    )
    .unwrap();
    let (mut app, ctx) = desktop();
    open(&mut app, &ctx, original);
    assert!(
        frame(&mut app, &ctx, None)
            .iter()
            .any(|(_, node)| node.label() == Some("Import .notatool…"))
    );

    press(&mut app, &ctx, "Review Synthetic");
    press(&mut app, &ctx, "Approve these bytes");
    finish(&mut app, &ctx);
    press(&mut app, &ctx, "Run script");
    finish(&mut app, &ctx);
    let embedded_result = outcome(&app).result.clone();
    let embedded_log = outcome(&app).log.clone();
    assert_eq!(embedded_result, json!({"bpm": 154.5}));
    assert_eq!(embedded_log, ["legacy-tempo"]);
    let before_import = app.workspace.as_ref().unwrap().song.base_bpm;
    assert_eq!(before_import, 154.5);
    app.dispatch(Action::Undo, &ctx);
    let before = session(&app).stamp();
    let review = app.scripts.review.as_ref().unwrap();
    assert!(
        review
            .approval
            .as_ref()
            .unwrap()
            .is_approved(review.bundle.fingerprint())
    );

    dispatch(&mut app, &ctx, Intent::Import(input));
    assert_eq!(session(&app).stamp(), before);
    assert!(!app.scripts.busy());
    press(&mut app, &ctx, "Save to project");
    let items = entries(session(&app).document());
    assert_eq!(items.len(), 2);
    assert_eq!(items[0]["id"], id);
    assert_ne!(items[1]["id"], id);
    assert_eq!(items[1]["name"], "Synthetic 2");
    assert_eq!(items[1]["kind"], "script");
    assert_eq!(items[1]["version"], 4);
    assert_eq!(items[1]["author"], "Synthetic author");
    assert_eq!(items[1]["description"], "Sets a fixed tempo");
    let imported_file = items[1]["file"].as_str().unwrap().to_owned();
    dispatch(&mut app, &ctx, Intent::Review(1));
    assert_eq!(
        app.scripts.review.as_ref().unwrap().bundle.source(),
        LEGACY_TOOL
    );
    assert_unapproved(&mut app, &ctx);
    assert_eq!(app.workspace.as_ref().unwrap().song.base_bpm, 120.);

    press(&mut app, &ctx, "Approve these bytes");
    finish(&mut app, &ctx);
    press(&mut app, &ctx, "Run script");
    finish(&mut app, &ctx);
    assert_eq!(outcome(&app).result, embedded_result);
    assert_eq!(outcome(&app).log, embedded_log);
    let nodes = frame(&mut app, &ctx, None);
    assert!(
        nodes
            .iter()
            .any(|(_, node)| node.value() == Some("Edits applied. Undo reverts the entire run."))
    );
    assert!(nodes.iter().any(|(_, node)| {
        node.label() == Some("Tempo in BPM") && node.numeric_value() == Some(before_import)
    }));
    let workspace = app.workspace.as_ref().unwrap();
    assert_eq!(workspace.song.base_bpm, before_import);
    assert_eq!(workspace.song.tempo.bpm_at(0.), before_import);
    assert_eq!(
        workspace.session.document().manifest()["transport"]["bpm"],
        before_import
    );

    let destination = root.path().join("Imported.nota");
    assert!(app.save_to(&ctx, &destination, false));
    let saved = ProjectDocument::open(&destination).unwrap();
    assert_eq!(saved.manifest()["transport"]["bpm"], 154.5);
    assert_eq!(
        fs::read(destination.join(imported_file)).unwrap(),
        LEGACY_TOOL.as_bytes()
    );
}

#[test]
fn invalid_import_leaves_the_current_project_and_open_draft_intact() {
    let (root, _, fixture) = fixture(ORIGINAL.as_bytes());
    let input = root.path().join("invalid.notatool");
    fs::write(&input, r#"{"format":"nota.device"}"#).unwrap();
    let (mut app, ctx) = desktop();
    open(&mut app, &ctx, fixture.document().root());
    let stamp = session(&app).stamp();
    dispatch(&mut app, &ctx, Intent::Import(input.clone()));
    assert!(matches!(&app.scripts.feedback, Some(Err(_))));
    assert!(app.scripts.draft.is_none());
    assert!(!app.scripts.busy());
    assert_eq!(session(&app).stamp(), stamp);

    dispatch(&mut app, &ctx, Intent::New);
    dispatch(&mut app, &ctx, Intent::Import(input));
    assert!(
        matches!(&app.scripts.feedback, Some(Err(error)) if error.contains("Close the active editor"))
    );
    assert!(app.scripts.draft.is_some());
    assert_eq!(session(&app).stamp(), stamp);
}

#[test]
fn a_sidecar_created_after_import_cannot_be_overwritten_by_saving_the_draft() {
    let (root, _, fixture) = fixture(ORIGINAL.as_bytes());
    let original = fixture.document().root();
    let id = "ff3ed727-6ba5-4455-8c06-de82b85ec726";
    let sidecar = original.join(format!("scripting/{id}.js"));
    let input = root.path().join("separate.notatool");
    fs::write(
        &input,
        json!({
            "format": "nota.tool", "formatVersion": 1,
            "id": id, "kind": "script", "name": "Separate", "source": LEGACY_TOOL,
        })
        .to_string(),
    )
    .unwrap();
    let (mut app, ctx) = desktop();
    open(&mut app, &ctx, original);
    dispatch(&mut app, &ctx, Intent::Import(input.clone()));
    let before = session(&app).stamp();
    fs::write(&sidecar, ORIGINAL).unwrap();

    dispatch(&mut app, &ctx, Intent::SaveDraft);
    assert!(matches!(&app.scripts.feedback, Some(Err(error)) if error.contains("already in use")));
    assert_eq!(session(&app).stamp(), before);
    assert_eq!(entries(session(&app).document()).len(), 1);
    assert_eq!(fs::read(&sidecar).unwrap(), ORIGINAL.as_bytes());

    dispatch(&mut app, &ctx, Intent::DiscardDraft);
    dispatch(&mut app, &ctx, Intent::Import(input));
    dispatch(&mut app, &ctx, Intent::SaveDraft);
    let added = &entries(session(&app).document())[1];
    assert_ne!(added["id"], id);
    assert_eq!(added["version"], 1);
    assert_eq!(fs::read(&sidecar).unwrap(), ORIGINAL.as_bytes());
}

#[cfg(any(target_os = "macos", target_os = "linux"))]
#[test]
#[ignore = "requires sibling ndms-script-host and its native sandbox"]
fn f2315_script_panel_grants_one_virtual_operation_and_shows_the_owner_receipt() {
    let (_root, _, project) = fixture(
        br#"tool({can:'change',run(){
        const uid=nota.controller_inject({portName:'Demo',bytes:'B0 07 7F'});
        if(typeof nota.controller_sent === 'undefined') return uid;
        const feedback=nota.controller_sent({portName:uid.slice(5)});
        return "confirmed " + uid + " " + typeof feedback;
    }});"#,
    );
    let (mut app, ctx) = desktop();
    open(&mut app, &ctx, project.document().root());
    press(&mut app, &ctx, "Review Synthetic");
    press(&mut app, &ctx, "Approve these bytes");
    finish(&mut app, &ctx);
    app.mcp.server = Some(McpServer::start(0).unwrap());
    app.tick_mcp(&ctx);
    let header = "Local host permissions";
    assert!(
        !frame(&mut app, &ctx, None)
            .iter()
            .any(|(_, node)| node.label() == Some(header))
    );
    app.mcp
        .host
        .controllers
        .allow_script_simulation_for_test(true);
    app.tick_mcp(&ctx);
    press(&mut app, &ctx, header);
    press(&mut app, &ctx, "Send MIDI to a virtual test port");
    run_and_wait_for_worker(&mut app, &ctx);
    assert!(!app.midi_monitor.has_test_port("test:Demo"));
    press(&mut app, &ctx, "Send to test port");
    assert!(app.midi_monitor.has_test_port("test:Demo"));
    finish(&mut app, &ctx);
    assert_eq!(outcome(&app).result, "test:Demo");
    assert!(
        frame(&mut app, &ctx, None)
            .iter()
            .any(|(_, node)| { node.value().is_some_and(|text| text.contains("test:Demo")) })
    );
    press(&mut app, &ctx, "Read and clear virtual test port feedback");
    run_and_wait_for_worker(&mut app, &ctx);
    press(&mut app, &ctx, "Send to test port");
    let deadline = Instant::now() + Duration::from_secs(5);
    while app.scripts.host_job.is_some() {
        assert!(Instant::now() < deadline);
        app.tick_mcp(&ctx);
        app.poll_panels(&ctx);
        std::thread::sleep(Duration::from_millis(1));
    }
    assert!(app.scripts.feedback.is_none());
    assert!(
        frame(&mut app, &ctx, None)
            .iter()
            .any(|(_, node)| node.value() == Some("Host request 2"))
    );
    press(&mut app, &ctx, "Read feedback");
    finish(&mut app, &ctx);
    assert_eq!(outcome(&app).result, "confirmed test:Demo string");
    app.scripts.suspend_interaction();
    run_and_wait_for_worker(&mut app, &ctx);
    assert!(app.scripts.confirmation.is_none());
    assert!(app.scripts.feedback.as_ref().unwrap().is_err());
}

#[test]
#[ignore = "requires sibling ndms-script-host and its native sandbox"]
fn bulk_note_and_curve_edits_wait_for_review_and_survive_reopen() {
    let (root, _, project) = fixture(
        br#"
        tool({can:"destroy",run(){
            const trackId = nota.add_instrument_track({kind:6});
            const clipIndex = nota.add_midi_clip({trackId,startBeat:0,lengthBeats:256});
            const notes = Array.from({length:1024},(_,i)=>({
                pitch:60,start:i/8,length:0.125,velocity:0.5
            }));
            nota.set_clip_notes({trackId,clipIndex,notes});
            const points = notes.map(({start:beat},i)=>({beat,value:(i%4)/4}));
            nota.set_clip_controller({trackId,clipIndex,ctl:'mod',points});
            return [nota.get_clip_notes({trackId,clipIndex}).length,
                nota.get_clip_controllers({trackId,clipIndex})[0].points.length];
        }});
    "#,
    );
    let (mut app, ctx) = desktop();
    open(&mut app, &ctx, project.document().root());
    let initial = session(&app).document().manifest().clone();
    press(&mut app, &ctx, "Review Synthetic");
    press(&mut app, &ctx, "Approve these bytes");
    finish(&mut app, &ctx);
    for confirm in [false, true] {
        run_and_wait_for_worker(&mut app, &ctx);
        assert_eq!(session(&app).document().manifest(), &initial);
        assert_eq!(
            app.scripts
                .confirmation
                .as_ref()
                .unwrap()
                .staged
                .destructive_operations(),
            ["set_clip_notes"]
        );
        if confirm {
            press(&mut app, &ctx, "Confirm destructive edits");
        } else {
            press(&mut app, &ctx, "Cancel destructive run");
            assert_eq!(session(&app).document().manifest(), &initial);
            assert!(!session(&app).can_undo());
        }
    }
    assert_eq!(outcome(&app).result, json!([1024, 1024]));
    let after = session(&app).document().manifest().clone();
    let edit = &mut app.workspace.as_mut().unwrap().session;
    edit.undo(edit.stamp()).unwrap();
    assert!(!edit.can_undo());
    assert_eq!(edit.document().manifest(), &initial);
    edit.redo(edit.stamp()).unwrap();
    assert_eq!(edit.document().manifest(), &after);
    let copy = root.path().join("Bulk.nota");
    assert!(app.save_to(&ctx, &copy, false));
    let (mut reopened, ctx) = desktop();
    open(&mut reopened, &ctx, &copy);
    let clip = &session(&reopened).document().manifest()["tracks"][0]["midiClips"][0];
    assert_eq!(clip["notes"].as_array().unwrap().len(), 1024);
    assert_eq!(clip["notes"][1023]["start"], 127.875);
    assert_eq!(clip["controllers"][0]["beats"][1023], 127.875);
    assert_eq!(clip["controllers"][0]["values"][1023], 0.75);
}
