// SPDX-License-Identifier: AGPL-3.0-only

use std::fs;
use std::time::{Duration, Instant};

use egui::accesskit::Node;
use serde_json::{Map, json};

use super::*;
use crate::{Action, Desktop, Workspace};

const READ: &str = "Read synthetic tempo";
const EDIT: &str = "Rename and retime";
const DESTROY: &str = "Remove synthetic track";

struct PaletteFixture {
    _directory: tempfile::TempDir,
    paths: Vec<PathBuf>,
    desktop: Desktop,
    ctx: Context,
}

impl PaletteFixture {
    fn new() -> Self {
        let directory = tempfile::tempdir().unwrap();
        let bundle = directory.path().join("synthetic.nota");
        fs::create_dir_all(bundle.join("scripting")).unwrap();
        let mut paths = Vec::new();
        let mut items = Vec::new();
        for (index, (title, source)) in [
            (
                READ,
                "tool({name:'ReadTempo',can:'read',run(){return nota.get_transport().bpm;}});",
            ),
            (
                EDIT,
                r#"tool({name:'RenameRetime',can:'change',
                params:{bpm:{type:'int',default:146},title:{type:'text',default:'Renamed'}},
                run({bpm,title}){
                    const trackId = nota.get_overview().tracks[0].id;
                    nota.rename_track({trackId,name:title});
                    nota.set_tempo({bpm});
                    return {versions:typeof nota.list_versions};
                }
            });"#,
            ),
            (
                DESTROY,
                r#"tool({name:'RemoveTrack',can:'destroy',run(){
                nota.remove_track({trackId:nota.get_overview().tracks[0].id});
            }});"#,
            ),
        ]
        .into_iter()
        .enumerate()
        {
            let id = format!("00000000-0000-4000-8000-{index:012}");
            let file = format!("scripting/{id}.js");
            let path = bundle.join(&file);
            fs::write(&path, source).unwrap();
            paths.push(path);
            items.push(json!({"id":id,"file":file,"name":title,"kind":"tool"}));
        }
        fs::write(
            bundle.join("project.json"),
            json!({
                "formatVersion":38,
                "tracks":[{"type":1,"name":"Synthetic keys"}],
                "scripting":{"items":items}
            })
            .to_string(),
        )
        .unwrap();
        let ctx = Context::default();
        theme::install_offscreen(&ctx, false);
        ctx.enable_accesskit();
        ctx.style_mut(|style| style.animation_time = 0.0);
        let mut desktop = Desktop::empty(None, Vec::new());
        desktop.workspace = Some(Workspace::new(
            ProjectDocument::open(&bundle).unwrap(),
            &ctx,
            false,
        ));
        desktop.show_welcome = false;
        Self {
            _directory: directory,
            paths,
            desktop,
            ctx,
        }
    }

    fn session(&mut self) -> &mut ProjectSession {
        &mut self.desktop.workspace.as_mut().unwrap().session
    }

    fn intent(&mut self, intent: Intent) {
        let stamp = self.session().stamp();
        self.desktop
            .dispatch(Action::Script(ScriptAction { stamp, intent }), &self.ctx);
        self.assert_no_error();
    }

    fn assert_no_error(&self) {
        if let Some(Err(error)) = &self.desktop.scripts.feedback {
            panic!("{error}");
        }
    }

    fn settle(&mut self) {
        let deadline = Instant::now() + Duration::from_secs(6);
        while self.desktop.scripts.pending.is_some()
            || self.desktop.scripts.pending_approval.is_some()
            || self.desktop.scripts.project_trust.is_verifying()
        {
            assert!(Instant::now() < deadline, "script operation did not finish");
            self.desktop.poll_panels(&self.ctx);
            std::thread::sleep(Duration::from_millis(1));
        }
    }

    fn inspect(&mut self, index: usize) {
        self.intent(Intent::Review(index));
        self.intent(Intent::Approve);
        self.settle();
        self.assert_no_error();
        self.intent(Intent::Inspect);
        self.settle();
        self.assert_no_error();
    }

    fn retain(&mut self, index: usize) {
        self.inspect(index);
        self.intent(Intent::Publish);
        self.intent(Intent::KeepPublished);
    }

    fn frame(&mut self, events: Vec<egui::Event>) -> (Vec<Node>, Vec<Action>) {
        let mut actions = Vec::new();
        let output = self.ctx.run(
            egui::RawInput {
                screen_rect: Some(egui::Rect::from_min_size(
                    egui::Pos2::ZERO,
                    egui::vec2(1280.0, 900.0),
                )),
                events,
                ..Default::default()
            },
            |ctx| self.desktop.show_palette(ctx, &mut actions),
        );
        (
            output
                .platform_output
                .accesskit_update
                .unwrap()
                .nodes
                .into_iter()
                .map(|(_, node)| node)
                .collect(),
            actions,
        )
    }

    fn search(&mut self, query: &str) -> Vec<Node> {
        self.desktop.dispatch(Action::TogglePalette, &self.ctx);
        self.frame(vec![]);
        self.frame(vec![egui::Event::Text(query.into())]).0
    }

    fn enter(&mut self) -> Vec<Action> {
        self.frame(
            [true, false]
                .into_iter()
                .map(|pressed| egui::Event::Key {
                    key: egui::Key::Enter,
                    physical_key: Some(egui::Key::Enter),
                    pressed,
                    repeat: false,
                    modifiers: egui::Modifiers::NONE,
                })
                .collect(),
        )
        .1
    }

    fn palette_action(&self, title: &str, arguments: Map<String, Value>) -> Action {
        let session = &self.desktop.workspace.as_ref().unwrap().session;
        let tool = self
            .desktop
            .scripts
            .palette_tools(session)
            .into_iter()
            .find(|tool| tool.title == title)
            .unwrap();
        Action::RunPaletteTool(tool.run(arguments))
    }

    fn apply(&mut self, actions: Vec<Action>) {
        assert!(matches!(actions.as_slice(), [Action::RunPaletteTool(_)]));
        for action in actions {
            self.desktop.dispatch(action, &self.ctx);
        }
        self.settle();
        self.assert_no_error();
    }

    fn result(&self) -> &Value {
        &self
            .desktop
            .scripts
            .feedback
            .as_ref()
            .unwrap()
            .as_ref()
            .unwrap()
            .outcome
            .result
    }
}

#[test]
#[ignore = "requires sibling ndms-script-host and its native sandbox"]
fn assistant_opens_approved_tools_locally_and_rechecks_the_form_before_running() {
    use egui::accesskit::{Action as AccessAction, ActionRequest};
    let mut app = PaletteFixture::new();
    app.desktop.set_assistant_visible(&app.ctx, true);
    let frame = |app: &mut PaletteFixture, events| {
        let mut actions = Vec::new();
        let output = app.ctx.run(
            egui::RawInput {
                screen_rect: Some(egui::Rect::from_min_size(
                    egui::Pos2::ZERO,
                    egui::vec2(1280., 900.),
                )),
                events,
                ..Default::default()
            },
            |ctx| app.desktop.draw(ctx, &mut actions),
        );
        assert!(actions.is_empty());
        output.platform_output.accesskit_update.unwrap().nodes
    };
    let click = |app: &mut PaletteFixture, label: &str| {
        let (target, _) = frame(app, vec![])
            .into_iter()
            .find(|(_, n)| n.label() == Some(label))
            .unwrap_or_else(|| panic!("Missing {label}"));
        frame(
            app,
            vec![egui::Event::AccessKitActionRequest(ActionRequest {
                action: AccessAction::Click,
                target,
                data: None,
            })],
        );
    };
    app.retain(0);
    app.retain(1);
    app.desktop.scripts_visible = false;
    let before = app.session().document().manifest().clone();
    click(&mut app, "Project tools");
    let nodes = frame(&mut app, vec![]);
    assert!(nodes.iter().any(|(_, n)| n.label() == Some(READ)));
    assert!(!nodes.iter().any(|(_, n)| n.label() == Some(DESTROY)));
    click(&mut app, EDIT);
    assert_eq!(app.session().document().manifest(), &before);
    app.frame(vec![]);
    let actions = app.enter();
    app.apply(actions);
    let session = app.session();
    assert_eq!(
        session.document().manifest()["tracks"][0]["name"],
        "Renamed"
    );
    assert_eq!(session.playback_tempo().unwrap().bpm_at(0.0), 146.);
    session.undo(session.stamp()).unwrap();
    assert_eq!(session.document().manifest(), &before);
    session.redo(session.stamp()).unwrap();
    assert_eq!(
        session.document().manifest()["tracks"][0]["name"],
        "Renamed"
    );
    app.desktop.scripts_visible = false;
    click(&mut app, EDIT);
    fs::write(&app.paths[1], "// replaced").unwrap();
    app.frame(vec![]);
    assert!(app.enter().is_empty());
    assert!(app.desktop.mcp.server.is_none());
}

fn has(nodes: &[Node], title: &str) -> bool {
    let label = format!("{title}   ·   Your tools · Script");
    nodes.iter().any(|node| node.label() == Some(&label))
}

#[test]
#[ignore = "requires sibling ndms-script-host and its native sandbox"]
fn finds_and_runs_multiple_kept_tools_with_arguments_in_one_undo_step() {
    let mut app = PaletteFixture::new();
    app.retain(0);
    app.retain(1);
    assert!(app.desktop.mcp.server.is_none());
    assert!(app.desktop.scripts.review.is_none());
    let before = app.session().document().manifest().clone();
    let nodes = app.search("your tools");
    assert!(has(&nodes, READ) && has(&nodes, EDIT));
    assert!(!has(&nodes, DESTROY));
    let actions = app.enter();
    app.apply(actions);
    assert_eq!(app.result().as_f64(), Some(120.0));
    assert!(!app.session().can_undo());

    let invalid = app.palette_action(EDIT, Map::from_iter([("bpm".into(), json!("invalid"))]));
    app.desktop.dispatch(invalid, &app.ctx);
    assert!(
        matches!(&app.desktop.scripts.feedback, Some(Err(error)) if error.contains("invalid value"))
    );
    assert_eq!(app.session().document().manifest(), &before);

    let nodes = app.search("user_renameretime");
    assert!(has(&nodes, EDIT));
    assert!(app.enter().is_empty());
    let (nodes, _) = app.frame(vec![]);
    assert!(
        nodes
            .iter()
            .any(|node| node.label() == Some("Run") && !node.is_disabled())
    );
    let actions = app.enter();
    app.apply(actions);
    assert_eq!(*app.result(), json!({"versions":"undefined"}));
    let session = app.session();
    assert_eq!(session.playback_tempo().unwrap().bpm_at(0.0), 146.0);
    assert_eq!(
        session.document().manifest()["tracks"][0]["name"],
        "Renamed"
    );
    session.undo(session.stamp()).unwrap();
    assert_eq!(session.document().manifest(), &before);
    assert!(!session.can_undo());
}

#[test]
#[ignore = "requires sibling ndms-script-host and its native sandbox"]
fn stale_forms_and_withdrawn_kept_actions_cannot_edit() {
    let mut app = PaletteFixture::new();
    app.retain(0);
    app.retain(1);
    let old_stamp = app.palette_action(EDIT, Map::new());
    let session = app.session();
    session
        .apply(
            session.stamp(),
            &[ndms_session::Command::SetTempo { bpm: 140.0 }],
        )
        .unwrap();
    app.desktop.dispatch(old_stamp, &app.ctx);
    assert!(
        matches!(&app.desktop.scripts.feedback, Some(Err(error)) if error.contains("project changed"))
    );
    let session = app.session();
    session.undo(session.stamp()).unwrap();
    let before = session.document().manifest().clone();

    let nodes = app.search("your tools");
    assert!(has(&nodes, READ) && has(&nodes, EDIT));
    let source = fs::read(&app.paths[0]).unwrap();
    fs::write(&app.paths[0], b"// Changed before Enter").unwrap();
    assert!(app.enter().is_empty());
    let (nodes, _) = app.frame(vec![]);
    assert!(has(&nodes, EDIT) && !has(&nodes, READ));
    fs::write(&app.paths[0], source).unwrap();
    app.desktop.dispatch(Action::TogglePalette, &app.ctx);

    let nodes = app.search(EDIT);
    assert!(has(&nodes, EDIT));
    assert!(app.enter().is_empty());
    let source = fs::read(&app.paths[1]).unwrap();
    fs::write(&app.paths[1], b"// Changed after review").unwrap();
    let (nodes, _) = app.frame(vec![]);
    assert!(
        nodes
            .iter()
            .any(|node| node.label() == Some("Run") && node.is_disabled())
    );
    assert!(app.enter().is_empty());
    app.desktop.dispatch(Action::TogglePalette, &app.ctx);
    fs::write(&app.paths[1], source).unwrap();
    let old_action = app.palette_action(EDIT, Map::new());
    let publication = app.desktop.scripts.kept[1].clone();

    app.desktop
        .dispatch(app.palette_action(EDIT, Map::new()), &app.ctx);
    assert!(app.desktop.scripts.pending.is_some());
    app.intent(Intent::WithdrawKept(publication));
    app.settle();
    assert!(matches!(app.desktop.scripts.feedback, Some(Err(_))));
    assert_eq!(app.session().document().manifest(), &before);
    let nodes = app.search("your tools");
    assert!(has(&nodes, READ));
    assert!(!has(&nodes, EDIT));
    app.desktop.dispatch(Action::TogglePalette, &app.ctx);

    app.retain(1);
    app.desktop.dispatch(old_action, &app.ctx);
    assert!(
        matches!(&app.desktop.scripts.feedback, Some(Err(error)) if error.contains("approval ended"))
    );
    assert_eq!(app.session().document().manifest(), &before);
    assert!(!app.session().can_undo());
}

#[test]
#[ignore = "requires sibling ndms-script-host and its native sandbox"]
fn reviewed_destructive_palette_tool_still_requires_confirmation() {
    let mut app = PaletteFixture::new();
    app.retain(0);
    app.inspect(2);
    let stamp = app.session().stamp();
    let nodes = app.search("your tools");
    assert!(has(&nodes, DESTROY) && has(&nodes, READ));
    let actions = app.enter();
    app.apply(actions);
    assert_eq!(app.session().stamp(), stamp);
    let confirmation = app.desktop.scripts.confirmation.as_ref().unwrap().id;
    app.intent(Intent::ResolveEdits {
        id: confirmation,
        confirm: true,
    });
    assert_eq!(
        app.session().document().manifest()["tracks"]
            .as_array()
            .unwrap()
            .len(),
        0
    );
    let session = app.session();
    session.undo(session.stamp()).unwrap();
    assert_eq!(
        session.document().manifest()["tracks"][0]["name"],
        "Synthetic keys"
    );
    assert!(!session.can_undo());
}

#[test]
#[ignore = "requires sibling ndms-script-host and its native sandbox"]
fn tool_keyboard_shortcuts_run_defaults_and_revalidate_approval() {
    let mut app = PaletteFixture::new();
    app.inspect(1);
    let tool = app
        .desktop
        .scripts
        .keyboard_tools(&app.desktop.workspace.as_ref().unwrap().session)
        .pop()
        .unwrap();
    let chord = egui::KeyboardShortcut::new(egui::Modifiers::COMMAND, egui::Key::K);
    app.desktop
        .settings
        .current
        .set_test_tool_shortcut(tool.stable_id.unwrap(), chord);
    assert!(shortcut_actions(&app, chord, true).is_empty());

    let actions = shortcut_actions(&app, chord, false);
    app.apply(actions);
    assert_eq!(
        app.session().document().manifest()["tracks"][0]["name"],
        "Renamed"
    );
    assert_eq!(app.session().playback_tempo().unwrap().bpm_at(0.0), 146.0);
    let session = app.session();
    session.undo(session.stamp()).unwrap();
    assert!(!session.can_undo());

    let stale = shortcut_actions(&app, chord, false).pop().unwrap();
    std::fs::write(&app.paths[1], "// source changed before dispatch").unwrap();
    assert!(shortcut_actions(&app, chord, false).is_empty());
    app.desktop.dispatch(stale, &app.ctx);
    assert!(matches!(&app.desktop.scripts.feedback, Some(Err(_))));
    assert_eq!(
        app.session().document().manifest()["tracks"][0]["name"],
        "Synthetic keys"
    );
    assert!(!app.session().can_undo());
}

/// Starts a take with the reading tool on the first chord and the editing tool on the second.
fn record_with_tool_keys(
    app: &mut PaletteFixture,
    recovery: &std::path::Path,
) -> [egui::KeyboardShortcut; 2] {
    use crate::record::RecordingAction;
    use ndms_session::Command;

    app.retain(1);
    app.inspect(0);
    let chord = |key| egui::KeyboardShortcut::new(egui::Modifiers::COMMAND, key);
    let (read, change) = (chord(egui::Key::K), chord(egui::Key::F9));
    for (tool, key) in app
        .desktop
        .scripts
        .keyboard_tools(&app.desktop.workspace.as_ref().unwrap().session)
        .into_iter()
        .map(|tool| (tool.stable_id.unwrap(), tool.declaration.can))
        .map(|(id, can)| {
            (
                id,
                if can == ToolAccess::Read {
                    read
                } else {
                    change
                },
            )
        })
    {
        app.desktop
            .settings
            .current
            .set_test_tool_shortcut(tool, key);
    }

    app.desktop.recording.use_test_recording_input(recovery);
    let session = app.session();
    let track = session.track_id(0).unwrap();
    session
        .apply(session.stamp(), &[Command::SetArmed { track, value: true }])
        .unwrap();
    let workspace = app.desktop.workspace.as_mut().unwrap();
    app.desktop
        .playback
        .connect_recording_test_clock(&workspace.session);
    workspace.refresh();
    app.desktop
        .dispatch(Action::Recording(RecordingAction::Start), &app.ctx);
    let deadline = Instant::now() + Duration::from_secs(5);
    while !app.desktop.recording.can_retry_take() {
        app.desktop.recording_tick(&app.ctx);
        assert!(Instant::now() < deadline);
        std::thread::yield_now();
    }
    [read, change]
}

/// Nota runs a tool's key while it records (MainWindow.Input.cs 399-415). A tool that edits the
/// song waits for the take, as every other edit does here.
#[test]
#[ignore = "requires sibling ndms-script-host and its native sandbox"]
fn tool_keyboard_shortcuts_run_a_reading_tool_during_a_take() {
    let mut app = PaletteFixture::new();
    let recovery = tempfile::tempdir().unwrap();
    let [read, change] = record_with_tool_keys(&mut app, recovery.path());
    let before = app.session().stamp();

    let actions = shortcut_actions(&app, read, false);
    assert_eq!(actions.len(), 1);
    app.apply(actions);
    let Some(Ok(run)) = &app.desktop.scripts.feedback else {
        panic!("the reading tool did not run");
    };
    assert_eq!(run.outcome.result, json!(120));
    let notice = app.desktop.notice.take().unwrap();
    assert!(
        !notice.error && notice.message.contains(READ),
        "{}",
        notice.message
    );

    let actions = shortcut_actions(&app, change, false);
    assert_eq!(actions.len(), 1);
    app.desktop
        .dispatch(actions.into_iter().next().unwrap(), &app.ctx);
    assert!(app.desktop.scripts.pending.is_none());
    let notice = app.desktop.notice.take().unwrap();
    assert_eq!(notice.message, crate::FINISH_RECORDING);

    assert_eq!(app.session().stamp(), before);
    assert!(app.desktop.recording.capturing());
}

#[test]
fn tool_keyboard_shortcuts_require_one_stable_bundle_id() {
    let app = PaletteFixture::new();
    let session = &app.desktop.workspace.as_ref().unwrap().session;
    let bundle = review_session_script(session, 1).unwrap();
    let id = bundle.stable_id().unwrap();
    assert_eq!(bundle.unambiguous_id(session), Some(id));

    let mut manifest = session.document().manifest().clone();
    let duplicate = manifest["scripting"]["items"][1]["id"].clone();
    manifest["scripting"]["items"][2]["id"] = duplicate;
    let ambiguous = ProjectSession::new(session.document().with_manifest(manifest).unwrap());
    let reviewed = review_session_script(&ambiguous, 1).unwrap();
    assert_eq!(reviewed.stable_id(), Some(id));
    assert_eq!(reviewed.unambiguous_id(&ambiguous), None);
}

#[test]
#[ignore = "requires sibling ndms-script-host and its native sandbox"]
fn f2320_form_and_midi_use_the_same_declaration_order() {
    let mut app = PaletteFixture::new();
    fs::write(
        &app.paths[1],
        r#"tool({name:'Ordered', can:'change',
        params:{toggle:yesNo(true), z_first:int(80,160,121), a_last:number(80,160,99)},
        run({toggle,z_first,a_last}){
            if (!toggle || a_last !== 99) throw Error("wrong input");
            nota.set_tempo({bpm:z_first});
        }
    });"#,
    )
    .unwrap();
    app.inspect(1);
    let session = &app.desktop.workspace.as_ref().unwrap().session;
    let tool = app.desktop.scripts.palette_tools(session).pop().unwrap();
    assert_eq!(
        tool.declaration.first_numeric_parameter().unwrap().0,
        "z_first"
    );
    assert!(has(&app.search("user_ordered"), EDIT));
    assert!(app.enter().is_empty());
    let (nodes, _) = app.frame(vec![]);
    let y = |name| {
        nodes
            .iter()
            .find(|node| node.value() == Some(name))
            .unwrap()
            .bounds()
            .unwrap()
            .y0
    };
    // Nota.App/Scripting/UserToolForm.cs 190-201 writes the names as words.
    assert!(y("Toggle") < y("Z first") && y("Z first") < y("A last"));
    let actions = app.enter();
    app.apply(actions);
    assert_eq!(app.session().playback_tempo().unwrap().bpm_at(0.0), 121.);
}

impl PaletteFixture {
    fn reopen_with_state(&mut self) {
        let root = self.session().document().root().to_owned();
        let state = self._directory.path().canonicalize().unwrap().join("state");
        self.desktop = Desktop::empty(Some(&state), Vec::new());
        self.desktop.workspace = Some(Workspace::new(
            ProjectDocument::open(&root).unwrap(),
            &self.ctx,
            false,
        ));
        self.desktop.show_welcome = false;
        self.desktop.poll_panels(&self.ctx);
        self.settle();
        self.assert_no_error();
    }

    fn remember(&mut self, index: usize) {
        self.intent(Intent::Review(index));
        self.intent(Intent::ApproveAndRemember);
        self.settle();
        self.assert_no_error();
    }
}

#[test]
#[ignore = "requires sibling ndms-script-host and its native sandbox"]
fn f2320_reopen_reinspects_multiple_local_tools_without_publishing_or_running() {
    let mut app = PaletteFixture::new();
    app.reopen_with_state();
    app.remember(0);
    app.remember(1);
    app.remember(2);
    let before = app.session().document().manifest().clone();
    app.reopen_with_state();
    assert!(!app.desktop.scripts_visible);
    assert!(app.desktop.scripts.review.is_none());
    assert!(app.desktop.scripts.mcp_publications().next().is_none());
    assert!(app.desktop.scripts.script_calls.is_empty());
    assert!(app.desktop.mcp.server.is_none());
    assert_eq!(app.session().document().manifest(), &before);
    assert!(!app.session().can_undo());

    let nodes = app.search("your tools");
    assert!(has(&nodes, READ) && has(&nodes, EDIT));
    assert!(!has(&nodes, DESTROY));
    let actions = app.enter();
    app.apply(actions);
    assert_eq!(app.result().as_f64(), Some(120.));
    assert!(has(&app.search("user_renameretime"), EDIT));
    assert!(app.enter().is_empty());
    app.frame(vec![]);
    let actions = app.enter();
    app.apply(actions);
    assert_eq!(app.result(), &json!({"versions":"undefined"}));
    let session = app.session();
    assert_eq!(session.playback_tempo().unwrap().bpm_at(0.), 146.);
    assert_eq!(
        session.document().manifest()["tracks"][0]["name"],
        "Renamed"
    );
    session.undo(session.stamp()).unwrap();
    assert_eq!(session.document().manifest(), &before);
    assert!(!session.can_undo());
    session.redo(session.stamp()).unwrap();
    assert_eq!(session.playback_tempo().unwrap().bpm_at(0.), 146.);
    session.undo(session.stamp()).unwrap();

    let stale = app.palette_action(EDIT, Map::new());
    app.intent(Intent::Review(1));
    app.intent(Intent::Revoke);
    app.desktop.dispatch(stale, &app.ctx);
    assert!(matches!(app.desktop.scripts.feedback, Some(Err(_))));
    assert!(!app.session().can_undo());
    app.reopen_with_state();
    let nodes = app.search("your tools");
    assert!(has(&nodes, READ) && !has(&nodes, EDIT));
}

fn shortcut_actions(
    app: &PaletteFixture,
    chord: egui::KeyboardShortcut,
    focused_text: bool,
) -> Vec<Action> {
    let mut actions = Vec::new();
    let _ = app.ctx.run(
        egui::RawInput {
            events: [true, false]
                .map(|pressed| egui::Event::Key {
                    key: chord.logical_key,
                    physical_key: Some(chord.logical_key),
                    pressed,
                    repeat: false,
                    modifiers: chord.modifiers,
                })
                .to_vec(),
            ..Default::default()
        },
        |ctx| {
            if focused_text {
                egui::CentralPanel::default().show(ctx, |ui| {
                    ui.text_edit_singleline(&mut String::new()).request_focus();
                });
            } else if let Some(id) = crate::focused_text(ctx) {
                ctx.memory_mut(|memory| memory.surrender_focus(id));
            }
            app.desktop.tool_keyboard_shortcuts(ctx, &mut actions);
        },
    );
    actions
}

#[test]
#[ignore = "requires sibling ndms-script-host and its native sandbox"]
fn f2327_saved_key_finds_the_rechecked_id_and_stops_on_edit_and_revocation() {
    #[derive(Default)]
    struct Storage(BTreeMap<String, String>);
    impl eframe::Storage for Storage {
        fn set_string(&mut self, key: &str, value: String) {
            self.0.insert(key.to_owned(), value);
        }
        fn get_string(&self, key: &str) -> Option<String> {
            self.0.get(key).cloned()
        }
        fn flush(&mut self) {}
    }
    let mut app = PaletteFixture::new();
    app.reopen_with_state();
    app.remember(1);
    let id = review_session_script(app.session(), 1)
        .unwrap()
        .stable_id()
        .unwrap();
    let chord = egui::KeyboardShortcut::new(egui::Modifiers::COMMAND, egui::Key::K);
    app.desktop
        .settings
        .current
        .set_test_tool_shortcut(id, chord);
    let mut storage = Storage::default();
    eframe::set_value(&mut storage, "preferences", &app.desktop.settings.current);

    let restart = |app: &mut PaletteFixture| {
        app.reopen_with_state();
        app.desktop.settings.current = crate::settings::Preferences::load(Some(&storage));
    };
    restart(&mut app);
    assert!(shortcut_actions(&app, chord, true).is_empty());
    let run = shortcut_actions(&app, chord, false);
    app.apply(run);
    let session = app.session();
    assert_eq!(session.playback_tempo().unwrap().bpm_at(0.), 146.);
    session.undo(session.stamp()).unwrap();
    assert!(!session.can_undo());
    let stale = shortcut_actions(&app, chord, false).pop().unwrap();
    let file = &app.paths[1];
    let edited = fs::read_to_string(file).unwrap().replace("146", "173");
    fs::write(file, edited).unwrap();
    app.desktop.dispatch(stale, &app.ctx);
    assert!(matches!(app.desktop.scripts.feedback, Some(Err(_))));
    assert!(shortcut_actions(&app, chord, false).is_empty());
    let root = app.session().document().root().to_owned();
    let manifest = root.join("project.json");
    let text = fs::read_to_string(&manifest).unwrap();
    fs::write(manifest, text.replace(EDIT, "Changed title")).unwrap();
    restart(&mut app);
    assert!(shortcut_actions(&app, chord, false).is_empty());
    app.remember(1);
    restart(&mut app);
    let run = shortcut_actions(&app, chord, false);
    app.apply(run);
    let session = app.session();
    assert_eq!(session.playback_tempo().unwrap().bpm_at(0.), 173.);
    session.undo(session.stamp()).unwrap();
    assert!(!session.can_undo());
    app.intent(Intent::Review(1));
    app.intent(Intent::Revoke);
    assert!(shortcut_actions(&app, chord, false).is_empty());
    restart(&mut app);
    assert!(shortcut_actions(&app, chord, false).is_empty());
}

#[test]
#[ignore = "requires sibling ndms-script-host and its native sandbox"]
fn f2327_midi_runs_another_rechecked_tool_and_coalesces_the_first_control() {
    use crate::midi_monitor::tool_learn::Trigger;
    use ndms_session::LaunchSource;

    let mut app = PaletteFixture::new();
    fs::write(
        &app.paths[1],
        r#"tool({name:'Ordered', can:'change',
        params:{toggle:yesNo(true), z_first:int(80,160,121), a_last:number(80,160,99)},
        run({toggle,z_first,a_last}){
            if (!toggle || a_last !== 99) throw Error("wrong input");
            nota.set_tempo({bpm:z_first});
        }
    });"#,
    )
    .unwrap();
    let id = entries(app.session().document())[1]["id"]
        .as_str()
        .unwrap()
        .to_owned();
    let queue = |app: &mut PaletteFixture, values: &[Option<f64>]| {
        let session = &app.desktop.workspace.as_ref().unwrap().session;
        let inputs = values
            .iter()
            .map(|&value| Trigger {
                stamp: session.stamp(),
                id: id.clone(),
                source: if value.is_some() {
                    LaunchSource::Cc {
                        channel: 0,
                        number: 7,
                    }
                } else {
                    LaunchSource::Note {
                        channel: 0,
                        number: 64,
                    }
                },
                value,
            })
            .collect();
        app.desktop
            .scripts
            .queue_midi_tools(session, &app.ctx, inputs);
    };
    let run = |app: &mut PaletteFixture, values: &[Option<f64>]| {
        queue(app, values);
        app.desktop.poll_panels(&app.ctx);
        app.settle();
        app.assert_no_error();
    };
    let tempo = |app: &mut PaletteFixture| app.session().playback_tempo().unwrap().bpm_at(0.);
    app.reopen_with_state();
    run(&mut app, &[None]);
    assert!(!app.session().can_undo());
    app.remember(1);
    app.reopen_with_state();
    run(&mut app, &[None]);
    assert_eq!(tempo(&mut app), 121.);
    let session = app.session();
    session.undo(session.stamp()).unwrap();
    assert!(!session.can_undo());
    app.intent(Intent::Review(0));
    run(&mut app, &[Some(0.1), Some(0.25)]);
    assert_eq!(tempo(&mut app), 100.);
    run(&mut app, &[Some(0.75)]);
    assert_eq!(tempo(&mut app), 140.);
    assert_eq!(
        app.desktop
            .scripts
            .review
            .as_ref()
            .unwrap()
            .bundle
            .project_index(),
        Some(0)
    );
    let session = app.session();
    session.undo(session.stamp()).unwrap();
    assert!(!session.can_undo());
    session.redo(session.stamp()).unwrap();
    assert_eq!(session.playback_tempo().unwrap().bpm_at(0.), 140.);
    session.undo(session.stamp()).unwrap();
    app.intent(Intent::Review(1));
    let session = &app.desktop.workspace.as_ref().unwrap().session;
    assert_eq!(
        app.desktop.scripts.midi_learn_target(session).unwrap().id,
        id
    );
    queue(&mut app, &[Some(1.)]);
    app.intent(Intent::Revoke);
    run(&mut app, &[None]);
    assert!(!app.session().can_undo());
    app.reopen_with_state();
    run(&mut app, &[Some(0.75)]);
    assert!(!app.session().can_undo());
    assert!(app.desktop.scripts.mcp_publications().next().is_none());
}

// Nota.Scripting/Tools/ControlRuns.cs 119-124 cancels the undo group of the whole movement.
#[test]
#[ignore = "requires sibling ndms-script-host and its native sandbox"]
fn f2327_a_failed_run_takes_back_its_whole_movement() {
    use crate::midi_monitor::tool_learn::Trigger;
    use ndms_session::LaunchSource;

    let mut app = PaletteFixture::new();
    fs::write(
        &app.paths[1],
        r#"tool({name:'Ranged', can:'change', params:{bpm:int(80,160,120)}, run({bpm}){
            if (bpm > 150) throw Error("too fast");
            nota.set_tempo({bpm});
        }});"#,
    )
    .unwrap();
    app.reopen_with_state();
    app.remember(1);
    let id = entries(app.session().document())[1]["id"].clone();
    let turn = |app: &mut PaletteFixture, value| {
        let session = &app.desktop.workspace.as_ref().unwrap().session;
        let input = Trigger {
            stamp: session.stamp(),
            id: id.as_str().unwrap().into(),
            source: LaunchSource::Cc {
                channel: 0,
                number: 7,
            },
            value: Some(value),
        };
        let scripts = &mut app.desktop.scripts;
        scripts.queue_midi_tools(session, &app.ctx, vec![input]);
        app.desktop.poll_panels(&app.ctx);
        app.settle();
        let failed = matches!(&app.desktop.scripts.feedback, Some(Err(_)));
        let bpm = app.session().playback_tempo().unwrap().bpm_at(0.);
        (failed, bpm)
    };
    assert_eq!(turn(&mut app, 0.25), (false, 100.));
    assert_eq!(turn(&mut app, 0.375), (false, 110.));
    assert_eq!(turn(&mut app, 1.), (true, 120.));
    assert!(!app.session().can_undo());

    // An edit made after the movement is not part of it.
    assert_eq!(turn(&mut app, 0.25), (false, 100.));
    let session = app.session();
    let volume = ndms_session::Command::SetMasterVolume { volume: 0.5 };
    session.apply(session.stamp(), &[volume]).unwrap();
    assert_eq!(turn(&mut app, 1.), (true, 100.));
    let transport = &app.session().document().manifest()["transport"];
    assert_eq!(transport["masterVolume"], 0.5);
}

#[test]
#[ignore = "requires sibling ndms-script-host and its native sandbox"]
fn f2320_saving_unchanged_scripts_keeps_their_approvals() {
    let mut app = PaletteFixture::new();
    app.reopen_with_state();
    app.remember(1);
    app.inspect(0);
    let root = app.session().document().root().to_owned();
    let copy = root.with_file_name("Copy.nota");
    for first in [true, false] {
        let ctx = app.ctx.clone();
        let session = app.session();
        let volume = if first { 0.5 } else { 0.6 };
        session
            .apply(
                session.stamp(),
                &[ndms_session::Command::SetMasterVolume { volume }],
            )
            .unwrap();
        assert!(if first {
            app.desktop.save_to(&ctx, &copy, false)
        } else {
            app.desktop.save_working_copy(&ctx)
        });
        assert!(!app.session().is_dirty());
        assert_eq!(app.session().document().root(), copy);
        app.assert_no_error();
        let nodes = app.search("your tools");
        assert!(has(&nodes, READ) && has(&nodes, EDIT) && !has(&nodes, DESTROY));
        let actions = app.enter();
        app.apply(actions);
        assert_eq!(app.result().as_f64(), Some(120.));
    }
    // Text that was replaced outside NDMS is not approved by a save.
    let changed = copy.join("scripting/00000000-0000-4000-8000-000000000001.js");
    fs::write(changed, "tool({name:'RenameRetime',run(){}});").unwrap();
    assert!(!has(&app.search("your tools"), EDIT));
}

#[test]
#[ignore = "requires sibling ndms-script-host and its native sandbox"]
fn f2327_tools_asked_for_during_a_run_wait_for_their_turn() {
    use crate::midi_monitor::tool_learn::Trigger;
    use ndms_session::LaunchSource;

    let mut app = PaletteFixture::new();
    let ranged = fs::read_to_string(&app.paths[1]).unwrap().replace(
        "type:'int',default:146",
        "type:'int',min:100,max:200,default:146",
    );
    fs::write(&app.paths[1], ranged).unwrap();
    app.reopen_with_state();
    app.remember(1);
    app.remember(0);
    let id = entries(app.session().document())[1]["id"]
        .as_str()
        .unwrap()
        .to_owned();
    let arguments = |bpm: u32, title: &str| {
        Map::from_iter([("bpm".into(), json!(bpm)), ("title".into(), json!(title))])
    };
    let first = app.palette_action(EDIT, arguments(150, "First"));
    app.desktop.dispatch(first, &app.ctx);
    assert!(app.desktop.scripts.pending.is_some());
    // The palette, a key and a control ask for more while the first tool runs.
    assert!(has(&app.search("your tools"), EDIT));
    app.desktop.dispatch(Action::TogglePalette, &app.ctx);
    let second = app.palette_action(EDIT, arguments(160, "Second"));
    app.desktop.dispatch(second, &app.ctx);
    app.assert_no_error();
    let controls = [Some(0.25), None, Some(0.75)]
        .map(|value| Trigger {
            stamp: app.session().stamp(),
            id: id.clone(),
            source: match value {
                Some(_) => LaunchSource::Cc {
                    channel: 0,
                    number: 7,
                },
                None => LaunchSource::Note {
                    channel: 0,
                    number: 64,
                },
            },
            value,
        })
        .into();
    let session = &app.desktop.workspace.as_ref().unwrap().session;
    app.desktop
        .scripts
        .queue_midi_tools(session, &app.ctx, controls);
    app.settle();
    app.assert_no_error();
    // Every request is an undo step of its own. The control's button goes before its newest value.
    let mut seen = Vec::new();
    while app.session().can_undo() {
        let session = app.session();
        seen.push(session.document().manifest()["transport"]["bpm"].as_f64());
        session.undo(session.stamp()).unwrap();
    }
    assert_eq!(seen, [Some(175.), Some(146.), Some(160.), Some(150.)]);
}

#[test]
#[ignore = "requires sibling ndms-script-host and its native sandbox"]
fn f2320_tools_stay_available_beside_an_open_editor() {
    let mut app = PaletteFixture::new();
    app.reopen_with_state();
    app.remember(1);
    app.intent(Intent::Edit(0));
    assert!(app.desktop.scripts.has_manual_editor());
    assert!(has(&app.search("your tools"), EDIT));
    app.desktop.dispatch(Action::TogglePalette, &app.ctx);
    let run = app.palette_action(EDIT, Map::new());
    app.apply(vec![run]);
    assert_eq!(app.session().playback_tempo().unwrap().bpm_at(0.), 146.);
    assert!(app.desktop.scripts.has_manual_editor());
}
