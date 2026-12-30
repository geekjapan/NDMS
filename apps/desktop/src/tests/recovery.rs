// SPDX-License-Identifier: AGPL-3.0-only

use super::*;
use std::fs;
use std::io::Read;
use std::process::Stdio;

/// The complete copies that saves left in this folder.
fn copies(folder: &Path) -> Vec<PathBuf> {
    fs::read_dir(folder)
        .unwrap()
        .map(|entry| entry.unwrap().path())
        .filter(|path| {
            path.file_name()
                .is_some_and(|name| name.to_string_lossy().starts_with(".ndms-previous-"))
        })
        .map(|path| path.join("project.nota"))
        .collect()
}

#[test]
fn saving_reports_missing_plugin_ids_and_preserves_the_effect()
-> Result<(), Box<dyn std::error::Error>> {
    let root = tempfile::tempdir()?;
    let ctx = desktop_context();
    let mut app = Desktop::empty(None, vec![]);
    let project = ProjectDocument::new().with_manifest(serde_json::json!({
        "formatVersion":39,
        "tracks":[{"type":0, "name":"Bass", "devices":[
            {"builtinKind":-1, "pluginName":"Warm Tape"}, {"builtinKind":4}]}]
    }))?;
    app.replace(project, &ctx);
    let destination = root.path().join("Copy.nota");
    assert!(app.save_to(&ctx, &destination, false));
    for in_place in [false, true] {
        if in_place {
            app.dispatch(
                Action::Commands(vec![Command::SetTempo { bpm: 130. }]),
                &ctx,
            );
            app.dispatch(Action::Save, &ctx);
        }
        assert!(!app.dirty());
        let notice = app.notice.as_ref().unwrap();
        assert!(!notice.error);
        assert!(notice.message.contains("Saved"));
        assert!(
            notice.message.contains("missing plug-in ID"),
            "{}",
            notice.message
        );
        // Nota names the track and the effect (ProjectService.cs 695).
        assert!(
            notice
                .message
                .contains("Track 1 \"Bass\": plug-in effect \"Warm Tape\"")
        );
        // The saved version holds everything the last save did, so no copy stays.
        assert!(!notice.message.contains("Previous copy"));
        assert_eq!(copies(root.path()), [] as [PathBuf; 0]);
        let saved = ProjectDocument::open(&destination)?;
        assert_eq!(
            saved.manifest()["tracks"][0]["devices"][0]["builtinKind"],
            -1
        );
        assert_eq!(
            saved.manifest()["tracks"][0]["devices"][1]["builtinKind"],
            4
        );
    }
    Ok(())
}

#[test]
fn save_updates_only_the_chosen_copy_and_refuses_an_external_edit()
-> Result<(), Box<dyn std::error::Error>> {
    let root = tempfile::tempdir()?;
    let source = project_at(root.path())?;
    let ctx = Context::default();
    let mut app = Desktop::initialize(&ctx, vec![], Some(source.clone()), None, Default::default());
    // An opened project saves in its place (MainWindow.Files.cs:353).
    assert!(app.workspace.as_ref().unwrap().working_copy.is_some());
    let copy = root.path().join("My copy.nota");
    assert!(app.save_to(&ctx, &copy, true));
    assert!(app.workspace.as_ref().unwrap().working_copy.is_some());
    let track = app.workspace.as_ref().unwrap().session.track_id(0).unwrap();
    app.dispatch(
        Action::Commands(vec![Command::SetVolume { track, value: 0.25 }]),
        &ctx,
    );
    app.dispatch(Action::Save, &ctx);
    assert!(!app.dirty());
    assert_eq!(
        ProjectDocument::open(&copy)?.manifest()["tracks"][0]["volume"],
        0.25
    );
    assert_eq!(
        ProjectDocument::open(&source)?.manifest()["tracks"][0]["volume"],
        0.5
    );
    assert_eq!(ndms_history::read_history(&copy)?.versions.len(), 2);
    app.dispatch(Action::Undo, &ctx);
    assert!(app.dirty());
    fs::write(copy.join("other.json"), b"{}")?;
    assert!(!app.save_current(&ctx));
    assert!(app.dirty() && app.notice.as_ref().unwrap().error);
    assert_eq!(
        ProjectDocument::open(&copy)?.manifest()["tracks"][0]["volume"],
        0.25
    );
    assert_eq!(fs::read(copy.join("other.json"))?, b"{}");
    app.perform(Transition::Open(source), &ctx);
    assert!(app.workspace.as_ref().unwrap().working_copy.is_some());
    Ok(())
}

fn set_volume(app: &mut Desktop, ctx: &Context, value: f64) {
    let track = app.workspace.as_ref().unwrap().session.track_id(0).unwrap();
    app.dispatch(
        Action::Commands(vec![Command::SetVolume { track, value }]),
        ctx,
    );
}

fn volume(path: &Path) -> serde_json::Value {
    ProjectDocument::open(path).unwrap().manifest()["tracks"][0]["volume"].clone()
}

#[test]
fn f0089_an_opened_project_saves_in_its_place_and_keeps_owner_files() -> std::io::Result<()> {
    let root = tempfile::tempdir()?;
    let source = project_at(root.path())?;
    fs::write(source.join("lyrics.txt"), b"mine")?;
    let ctx = Context::default();
    let mut app = Desktop::initialize(&ctx, vec![], Some(source.clone()), None, Default::default());
    // The first save finds no version of the state it opened, so that state stays beside it.
    set_volume(&mut app, &ctx, 0.25);
    app.dispatch(Action::Save, &ctx);
    assert!(app.modal.is_none() && !app.dirty());
    assert_eq!(app.path(), Some(source.canonicalize()?.as_path()));
    assert_eq!(volume(&source), 0.25);
    assert_eq!(fs::read(source.join("lyrics.txt"))?, b"mine");
    let [first] = copies(root.path()).try_into().unwrap();
    assert_eq!(volume(&first), 0.5);
    let notice = &app.notice.as_ref().unwrap().message;
    assert!(notice.contains(".ndms-previous-"), "{notice}");

    // From then on the history holds what the save replaces.
    set_volume(&mut app, &ctx, 0.75);
    app.dispatch(Action::Save, &ctx);
    assert_eq!(volume(&source), 0.75);
    assert_eq!(copies(root.path()), std::slice::from_ref(&first));
    let notice = &app.notice.as_ref().unwrap().message;
    assert!(!notice.contains("Previous copy"), "{notice}");

    // Undo reads the versions, not the copy that is gone.
    app.dispatch(Action::Undo, &ctx);
    app.dispatch(Action::Undo, &ctx);
    assert!(app.save_current(&ctx));
    assert_eq!(volume(&source), 0.5);
    assert_eq!(fs::read(source.join("lyrics.txt"))?, b"mine");
    assert_eq!(copies(root.path()), [first]);
    Ok(())
}

#[test]
fn f0089_an_edit_outside_after_opening_stops_the_save() -> std::io::Result<()> {
    let root = tempfile::tempdir()?;
    let source = project_at(root.path())?;
    let ctx = Context::default();
    let mut app = Desktop::initialize(&ctx, vec![], Some(source.clone()), None, Default::default());
    let outside = fs::read_to_string(source.join("project.json"))?.replace("Original", "Outside");
    fs::write(source.join("project.json"), &outside)?;
    set_volume(&mut app, &ctx, 0.25);
    app.dispatch(Action::Save, &ctx);
    assert!(app.dirty() && app.notice.as_ref().unwrap().error);
    assert_eq!(fs::read_to_string(source.join("project.json"))?, outside);
    assert_eq!(copies(root.path()), [] as [PathBuf; 0]);
    Ok(())
}

fn replace_dialog(app: &mut Desktop, ctx: &Context, press: Option<&str>) -> egui::FullOutput {
    let draw = |app: &mut Desktop, events| {
        ctx.run(
            egui::RawInput {
                screen_rect: Some(egui::Rect::from_min_size(
                    egui::Pos2::ZERO,
                    egui::vec2(1100.0, 800.0),
                )),
                events,
                ..Default::default()
            },
            |ctx| app.dialog(ctx, &mut Vec::new()),
        )
    };
    ctx.enable_accesskit();
    draw(app, vec![]);
    let output = draw(app, vec![]);
    let Some(label) = press else {
        return output;
    };
    let nodes = &output
        .platform_output
        .accesskit_update
        .as_ref()
        .unwrap()
        .nodes;
    let (target, _) = nodes
        .iter()
        .find(|(_, node)| {
            node.role() == egui::accesskit::Role::Button && node.label() == Some(label)
        })
        .unwrap_or_else(|| panic!("missing button {label}"));
    let press = egui::Event::AccessKitActionRequest(egui::accesskit::ActionRequest {
        action: egui::accesskit::Action::Click,
        target: *target,
        data: None,
    });
    draw(app, vec![press])
}

#[test]
fn f0089_save_as_replaces_another_project_only_after_the_answer() -> std::io::Result<()> {
    let root = tempfile::tempdir()?;
    let source = project_at(root.path())?;
    let other = root.path().join("Other.nota");
    fs::create_dir(&other)?;
    let theirs = br#"{"formatVersion":39,"uid":"other-song","tracks":[],"transport":{"bpm":90}}"#;
    fs::write(other.join("project.json"), theirs)?;
    fs::write(other.join("notes.txt"), b"theirs")?;
    let ctx = desktop_context();
    let mut app = Desktop::initialize(&ctx, vec![], Some(source.clone()), None, Default::default());
    set_volume(&mut app, &ctx, 0.25);

    assert!(!app.save_as_destination(&ctx, Some(other.clone()), false, None));
    assert!(matches!(app.modal, Some(Modal::ReplaceProject { .. })));
    replace_dialog(&mut app, &ctx, Some("Cancel"));
    assert!(app.modal.is_none() && app.dirty());
    assert_eq!(app.path(), Some(source.canonicalize()?.as_path()));
    assert_eq!(fs::read(other.join("project.json"))?, theirs);
    assert_eq!(copies(root.path()), [] as [PathBuf; 0]);

    assert!(!app.save_as_destination(&ctx, Some(other.clone()), false, None));
    replace_dialog(&mut app, &ctx, Some("Replace"));
    assert!(app.modal.is_none() && !app.dirty());
    assert_eq!(app.path(), Some(other.canonicalize()?.as_path()));
    assert_eq!(volume(&other), 0.25);
    assert!(!other.join("notes.txt").exists());
    assert_eq!(volume(&source), 0.5);
    let [replaced] = copies(root.path()).try_into().unwrap();
    assert_eq!(fs::read(replaced.join("project.json"))?, theirs);
    assert_eq!(fs::read(replaced.join("notes.txt"))?, b"theirs");
    let notice = &app.notice.as_ref().unwrap().message;
    assert!(notice.contains("The replaced project is in"), "{notice}");
    assert!(notice.contains(&replaced.display().to_string()), "{notice}");

    // Later saves leave it, and the history lists where it is.
    set_volume(&mut app, &ctx, 0.75);
    app.dispatch(Action::Save, &ctx);
    assert_eq!(volume(&other), 0.75);
    assert_eq!(copies(root.path()), std::slice::from_ref(&replaced));
    let listed = ndms_history::retained_copies(&other).unwrap();
    assert_eq!(listed.len(), 1);
    assert_eq!(listed[0].path, replaced);
    assert_eq!(listed[0].kind, ndms_history::RetainedKind::Replaced);
    Ok(())
}

#[test]
fn f0089_save_as_does_not_replace_a_project_that_changed_during_the_question() -> std::io::Result<()>
{
    let root = tempfile::tempdir()?;
    let source = project_at(root.path())?;
    let other = root.path().join("Other.nota");
    fs::create_dir(&other)?;
    fs::write(
        other.join("project.json"),
        br#"{"formatVersion":39,"tracks":[]}"#,
    )?;
    let ctx = desktop_context();
    let mut app = Desktop::initialize(&ctx, vec![], Some(source.clone()), None, Default::default());
    assert!(!app.save_as_destination(&ctx, Some(other.clone()), false, None));
    let outside = br#"{"formatVersion":39,"tracks":[],"transport":{"bpm":77}}"#;
    fs::write(other.join("project.json"), outside)?;
    replace_dialog(&mut app, &ctx, Some("Replace"));
    assert!(app.notice.as_ref().unwrap().error);
    assert_eq!(app.path(), Some(source.canonicalize()?.as_path()));
    assert_eq!(fs::read(other.join("project.json"))?, outside);
    assert_eq!(copies(root.path()), [] as [PathBuf; 0]);
    Ok(())
}

const TOOL_ID: &str = "0d683091-381c-444d-8f0c-b08a90bacf3a";

#[test]
fn saves_and_replacements_work_the_same_in_two_steps() {
    ndms_history::save_in_steps(|| {
        save_updates_only_the_chosen_copy_and_refuses_an_external_edit().unwrap();
        f0089_an_opened_project_saves_in_its_place_and_keeps_owner_files().unwrap();
        f0089_an_edit_outside_after_opening_stops_the_save().unwrap();
        f0089_save_as_replaces_another_project_only_after_the_answer().unwrap();
        f0089_save_as_does_not_replace_a_project_that_changed_during_the_question().unwrap();
        clean_save_as_recovers_from_the_new_location_and_quit_retires_its_snapshot().unwrap();
    });
}

/// A save that a killed process left at one of its steps.
struct Stopped {
    root: tempfile::TempDir,
    project: PathBuf,
}

const STOPPED_SAVE: &str = "NDMS_TEST_STOPPED_SAVE";
const STOPPED_AT: &str = "NDMS_TEST_STOPPED_SAVE_STEP";

/// Runs in the process that ends in the middle of its save.
#[test]
fn one_stopped_save() {
    let (Some(root), Ok(step)) = (std::env::var_os(STOPPED_SAVE), std::env::var(STOPPED_AT)) else {
        return;
    };
    let root = PathBuf::from(root);
    let (action, step) = step.split_once(' ').unwrap();
    let step = ["journaled", "moved", "replaced"]
        .into_iter()
        .find(|known| *known == step)
        .unwrap();
    let ctx = Context::default();
    let mut app = Desktop::initialize(
        &ctx,
        vec![],
        Some(root.join("Current.nota")),
        Some(root.join("state")),
        Default::default(),
    );
    set_volume(&mut app, &ctx, 0.25);
    ndms_history::stop_in_steps(
        step,
        || std::process::exit(9),
        || {
            if action == "save" {
                app.save_current(&ctx)
            } else {
                app.save_as_destination(&ctx, Some(root.join("Other.nota")), false, None);
                replace_dialog(&mut app, &ctx, Some("Replace"));
                true
            }
        },
    );
    unreachable!("the save did not stop");
}

impl Stopped {
    fn at(step: &str) -> Self {
        let root = tempfile::tempdir().unwrap();
        let mut project = project_at(root.path()).unwrap();
        if step.starts_with("replace") {
            let other = root.path().join("Other.nota");
            fs::create_dir(&other).unwrap();
            fs::copy(project.join("project.json"), other.join("project.json")).unwrap();
            fs::write(other.join("Lyrics.txt"), b"bridge").unwrap();
            project = other;
        }
        let done = std::process::Command::new(std::env::current_exe().unwrap())
            .args(["--exact", "tests::recovery::one_stopped_save"])
            .env(STOPPED_SAVE, root.path())
            .env(STOPPED_AT, step)
            .output()
            .unwrap();
        assert_eq!(done.status.code(), Some(9), "{done:?}");
        Self { root, project }
    }

    fn state(&self) -> PathBuf {
        self.root.path().join("state")
    }

    /// Hidden entries that a finished save does not leave, apart from the complete copy.
    fn leftovers(&self) -> Vec<String> {
        [self.root.path().to_owned(), self.state().join("recovery")]
            .iter()
            .flat_map(|folder| fs::read_dir(folder).unwrap())
            .map(|entry| entry.unwrap().file_name().to_string_lossy().into_owned())
            .filter(|name| name.starts_with(".ndms-save-") || name.starts_with("saving-"))
            .collect()
    }

    fn other(&self, name: &str) -> PathBuf {
        let folders: Vec<_> = copies(self.root.path())
            .iter()
            .map(|copy| copy.parent().unwrap().join(name))
            .filter(|copy| copy.exists())
            .collect();
        assert_eq!(folders.len(), 1, "{folders:?}");
        folders[0].canonicalize().unwrap()
    }
}

/// Everything that the app paints, wrapped lines joined.
fn dialog_text(app: &mut Desktop, ctx: &Context) -> String {
    desktop_frame(ctx, app, Default::default());
    let output = desktop_frame(ctx, app, Default::default());
    let nodes = &output
        .platform_output
        .accesskit_update
        .as_ref()
        .unwrap()
        .nodes;
    nodes
        .iter()
        .filter_map(|(_, node)| node.value().or(node.label()))
        .collect::<Vec<_>>()
        .join("\n")
}

#[test]
fn a_save_that_stopped_ends_at_the_next_start_and_shows_both_places() {
    let finished = "The save is now finished. The project as it was before that save is here:";
    let undone = "The project is as it was before that save. What was being saved is here:";
    for (step, volume_now, message, copy) in [
        ("save journaled", 0.5, undone, "next.nota"),
        ("save moved", 0.25, finished, "project.nota"),
        ("save replaced", 0.25, finished, "project.nota"),
        ("replace journaled", 0.5, undone, "next.nota"),
        ("replace moved", 0.25, finished, "project.nota"),
        ("replace replaced", 0.25, finished, "project.nota"),
    ] {
        let stopped = Stopped::at(step);
        // Nothing names the project but the note of the save itself.
        assert_eq!(stopped.leftovers().len(), 2, "{step}");
        assert_eq!(stopped.project.exists(), !step.ends_with("moved"), "{step}");
        let ctx = desktop_context();
        let mut app = Desktop::initialize(
            &ctx,
            vec![],
            None,
            Some(stopped.state()),
            Default::default(),
        );
        app.modal = None;
        app.recovery_offer = None;
        assert_eq!(volume(&stopped.project), volume_now, "{step}");
        assert_eq!(stopped.leftovers(), [] as [&str; 0], "{step}");
        let shown = dialog_text(&mut app, &ctx);
        let other = stopped.other(copy);
        for text in [
            "A save did not finish",
            message,
            &other.display().to_string(),
        ] {
            assert!(shown.contains(text), "{step}: {text}\n{shown}");
        }
        // The start screen behind the dialog has a Close button of its own.
        app.show_welcome = false;
        let output = desktop_frame(&ctx, &mut app, Default::default());
        desktop_frame(&ctx, &mut app, activate(&output, "Close", None));
        assert!(app.modal.is_none(), "{step}");

        // The project saves again, and the copy that the dialog showed stays.
        app.perform(Transition::Open(stopped.project.clone()), &ctx);
        assert!(app.unfinished_saves.is_empty());
        set_volume(&mut app, &ctx, 0.75);
        assert!(
            app.save_current(&ctx),
            "{:?}",
            app.notice.map(|n| n.message)
        );
        assert_eq!(volume(&stopped.project), 0.75, "{step}");
        assert!(other.join("project.json").is_file(), "{step}");
    }
}

#[test]
fn a_save_that_stopped_ends_when_the_project_opens_or_a_recent_list_names_it() {
    for recent in [false, true] {
        let stopped = Stopped::at("save moved");
        let ctx = desktop_context();
        let (recents, path) = if recent {
            (vec![stopped.project.clone()], None)
        } else {
            (vec![], Some(stopped.project.clone()))
        };
        let mut app = Desktop::initialize(&ctx, recents, path, None, Default::default());
        assert_eq!(volume(&stopped.project), 0.25);
        if !recent {
            assert_eq!(
                app.path(),
                Some(stopped.project.canonicalize().unwrap().as_path())
            );
        }
        assert!(dialog_text(&mut app, &ctx).contains("The save is now finished."));
    }
}

#[test]
fn a_stopped_save_that_cannot_be_judged_changes_nothing_and_is_shown_at_every_start() {
    let stopped = Stopped::at("save moved");
    let folders = [stopped.other("project.nota"), stopped.other("next.nota")];
    for folder in &folders {
        fs::write(folder.join("Note.txt"), b"mine").unwrap();
    }
    let before = stopped.leftovers();
    for _ in 0..2 {
        let ctx = desktop_context();
        let mut app = Desktop::initialize(
            &ctx,
            vec![stopped.project.clone()],
            None,
            Some(stopped.state()),
            Default::default(),
        );
        app.modal = None;
        app.recovery_offer = None;
        let shown = dialog_text(&mut app, &ctx);
        assert!(shown.contains("so it changed nothing"), "{shown}");
        for folder in &folders {
            assert!(shown.contains(&folder.display().to_string()), "{shown}");
            assert_eq!(fs::read(folder.join("Note.txt")).unwrap(), b"mine");
        }
        assert!(!stopped.project.exists());
        assert_eq!(stopped.leftovers(), before);
    }
    fs::remove_file(folders[1].join("Note.txt")).unwrap();
    Desktop::initialize(
        &Context::default(),
        vec![],
        None,
        Some(stopped.state()),
        Default::default(),
    );
    assert_eq!(volume(&stopped.project), 0.25);
    assert_eq!(fs::read(folders[0].join("Note.txt")).unwrap(), b"mine");
}

fn put_tool(source: &str) -> Action {
    use ndms_session::{ScriptAsset, ScriptAssetKind};
    Action::Commands(vec![Command::PutScript {
        asset: ScriptAsset {
            id: TOOL_ID.into(),
            kind: ScriptAssetKind::Tool,
            name: "Saved".into(),
            source: source.into(),
            version: 1,
            enabled: true,
            author: None,
            description: None,
        },
    }])
}

#[test]
fn saving_again_after_undo_restores_the_prior_script_bytes() {
    let root = tempfile::tempdir().unwrap();
    let target = root.path().join("Tools.nota");
    let file = target.join(format!("scripting/{TOOL_ID}.js"));
    let ctx = Context::default();
    let mut app = Desktop::initialize(&ctx, vec![], None, None, Default::default());
    app.perform(Transition::New, &ctx);
    app.dispatch(put_tool("// original\r\n"), &ctx);
    assert!(app.save_to(&ctx, &target, false));
    app.dispatch(put_tool("// revised\n"), &ctx);
    assert!(app.save_current(&ctx));
    assert_eq!(fs::read(&file).unwrap(), b"// revised\n");
    app.dispatch(
        Action::Commands(vec![Command::RemoveScript { id: TOOL_ID.into() }]),
        &ctx,
    );
    assert!(app.save_current(&ctx));
    assert!(!file.exists());
    app.dispatch(Action::Undo, &ctx);
    app.dispatch(Action::Undo, &ctx);
    assert!(app.save_current(&ctx));
    assert_eq!(fs::read(&file).unwrap(), b"// original\r\n");
    app.dispatch(Action::Redo, &ctx);
    assert!(app.save_current(&ctx));
    assert_eq!(fs::read(&file).unwrap(), b"// revised\n");
    app.dispatch(Action::Redo, &ctx);
    assert!(app.save_current(&ctx));
    assert!(!file.exists());
}

#[test]
fn opening_a_corrupt_index_warns_without_touching_the_song() -> std::io::Result<()> {
    let root = tempfile::tempdir()?;
    let source = project_at(root.path())?;
    let original = fs::read(source.join("project.json"))?;
    let index = source.join(".history/versions.json");
    fs::create_dir(index.parent().unwrap())?;
    fs::write(&index, b"{")?;
    fs::write(source.join("keep.wav"), b"unchanged")?;
    let ctx = Context::default();
    let app = Desktop::initialize(&ctx, vec![], Some(source.clone()), None, Default::default());
    assert_eq!(app.path(), Some(source.canonicalize()?.as_path()));
    let notice = app.notice.unwrap();
    assert!(
        notice.error && notice.message.contains("history"),
        "{}",
        notice.message
    );
    assert_eq!(fs::read(index)?, b"{");
    assert_eq!(fs::read(source.join("project.json"))?, original);
    assert_eq!(fs::read(source.join("keep.wav"))?, b"unchanged");
    Ok(())
}

#[test]
fn clean_save_as_recovers_from_the_new_location_and_quit_retires_its_snapshot()
-> Result<(), Box<dyn std::error::Error>> {
    let root = tempfile::tempdir()?;
    let source = project_at(root.path())?;
    let original = fs::read(source.join("project.json"))?;
    let ctx = Context::default();

    for clean_quit in [false, true] {
        let state = root.path().join(format!("state-{clean_quit}"));
        let restart =
            || Desktop::initialize(&ctx, vec![], None, Some(state.clone()), Default::default());
        let mut app = restart();
        app.dispatch(Action::Transition(Transition::Open(source.clone())), &ctx);
        let first = root.path().join(format!("First copy {clean_quit}.nota"));
        assert!(app.save_to(&ctx, &first, false));
        assert!(!app.dirty());
        assert_eq!(app.path(), Some(first.canonicalize()?.as_path()));
        let copy = root.path().join(format!("New location {clean_quit}.nota"));
        assert!(app.save_to(&ctx, &copy, false));
        assert!(!app.dirty());
        assert_eq!(app.path(), Some(copy.canonicalize()?.as_path()));
        assert_eq!(
            fs::read(first.join("project.json"))?,
            fs::read(copy.join("project.json"))?
        );
        if clean_quit {
            let workspace = app.workspace.as_ref().unwrap();
            assert!(
                !app.recovery
                    .as_mut()
                    .unwrap()
                    .autosave(workspace.session.document(), workspace.path())?,
                "Save As must already have captured this copy"
            );
            app.dispatch(Action::Transition(Transition::Quit), &ctx);
            assert!(app.exit_approved);
            eframe::App::on_exit(&mut app, None);
        }
        drop(app);

        let mut reopened = restart();
        if clean_quit {
            assert!(reopened.recovery_offer.is_none());
            assert!(!matches!(reopened.modal, Some(Modal::Recovery)));
        } else {
            assert!(matches!(reopened.modal.take(), Some(Modal::Recovery)));
            let offer = reopened.recovery_offer.as_ref().unwrap();
            assert_eq!(
                offer.original_path.as_deref(),
                Some(copy.canonicalize()?.as_path())
            );
            let restored = root.path().join("Restored copy.nota");
            reopened.dispatch(
                Action::Transition(Transition::Restore(restored.clone())),
                &ctx,
            );
            assert!(reopened.dirty());
            assert_eq!(
                ProjectDocument::open(&restored)?.manifest()["tracks"][0]["volume"],
                0.5
            );
        }
    }
    assert_eq!(fs::read(source.join("project.json"))?, original);
    Ok(())
}

#[test]
fn clean_quit_keeps_an_unreviewed_offer_with_unsaved_edits()
-> Result<(), Box<dyn std::error::Error>> {
    let root = tempfile::tempdir()?;
    let source = project_at(root.path())?;
    let ctx = Context::default();
    let state = root.path().join("state");
    let restart =
        || Desktop::initialize(&ctx, vec![], None, Some(state.clone()), Default::default());
    let mut app = restart();
    app.dispatch(Action::Transition(Transition::Open(source.clone())), &ctx);
    let track = app.workspace.as_ref().unwrap().session.track_id(0).unwrap();
    app.dispatch(
        Action::Commands(vec![Command::SetVolume { track, value: 0.25 }]),
        &ctx,
    );
    eframe::App::on_exit(&mut app, None);
    drop(app);

    let mut reopened = restart();
    assert!(reopened.recovery_offer.is_some());
    assert!(!reopened.dirty());
    reopened.dispatch(Action::Transition(Transition::Quit), &ctx);
    assert!(reopened.exit_approved);
    eframe::App::on_exit(&mut reopened, None);
    drop(reopened);

    let mut reopened = restart();
    assert!(matches!(reopened.modal.take(), Some(Modal::Recovery)));
    let original = fs::read(source.join("project.json"))?;
    reopened.dispatch(
        Action::Transition(Transition::Restore(source.clone())),
        &ctx,
    );
    assert!(matches!(reopened.modal.take(), Some(Modal::Recovery)));
    assert!(reopened.recovery_offer.is_some());
    assert!(reopened.notice.as_ref().is_some_and(
        |notice| notice.error && notice.message.starts_with("Could not recover project.")
    ));
    assert_eq!(fs::read(source.join("project.json"))?, original);
    let restored = root.path().join("Restored edits.nota");
    reopened.dispatch(
        Action::Transition(Transition::Restore(restored.clone())),
        &ctx,
    );
    assert_eq!(
        ProjectDocument::open(&restored)?.manifest()["tracks"][0]["volume"],
        0.25
    );
    assert_eq!(
        ProjectDocument::open(&source)?.manifest()["tracks"][0]["volume"],
        0.5
    );
    Ok(())
}

#[test]
fn blocked_script_sidecar_warns_and_keeps_the_last_saved_version()
-> Result<(), Box<dyn std::error::Error>> {
    let root = tempfile::tempdir()?;
    let source = project_at(root.path())?;
    let ctx = Context::default();
    let mut app = Desktop::initialize(&ctx, vec![], Some(source), None, Default::default());
    let target = root.path().join("Versioned.nota");
    assert!(app.save_to(&ctx, &target, true));
    assert!(app.workspace.as_ref().unwrap().working_copy.is_some());
    let manifest = fs::read(target.join("project.json"))?;
    let history = ndms_history::read_history(&target)?;
    assert_eq!(history.versions.len(), 1);

    app.dispatch(put_tool("// synthetic\r\n"), &ctx);
    assert!(app.dirty());
    let blocked = target.join(format!("scripting/{TOOL_ID}.js"));
    fs::create_dir_all(&blocked)?;
    fs::write(blocked.join("opaque"), b"previous companion data")?;
    // Capture the obstructed generation so the save reaches the sidecar writer.
    app.workspace.as_mut().unwrap().working_copy = Some(ndms_history::WorkingCopy::from_saved(
        &ProjectDocument::open(&target)?,
    )?);

    app.dispatch(Action::Save, &ctx);
    let notice = app.notice.as_ref().unwrap();
    assert!(notice.error, "{}", notice.message);
    assert!(
        notice
            .message
            .contains("unsafe bundle path or filesystem entry")
            && notice.message.contains(&format!("scripting/{TOOL_ID}.js")),
        "{}",
        notice.message
    );
    assert!(app.dirty());
    assert_eq!(fs::read(target.join("project.json"))?, manifest);
    assert_eq!(ndms_history::read_history(&target)?, history);
    assert_eq!(
        fs::read(blocked.join("opaque"))?,
        b"previous companion data"
    );
    Ok(())
}

#[test]
fn recovered_script_keeps_its_bytes_and_requires_fresh_approval()
-> Result<(), Box<dyn std::error::Error>> {
    const SOURCE: &str = "on('transportStart', () => {});\r\n";
    let root = tempfile::tempdir()?;
    let source = project_at(root.path())?;
    let state = root.path().join("state");
    let ctx = Context::default();
    let mut app = Desktop::initialize(
        &ctx,
        vec![],
        Some(source.clone()),
        Some(state.clone()),
        Default::default(),
    );
    app.dispatch(put_tool(SOURCE), &ctx);
    eframe::App::on_exit(&mut app, None);
    drop(app);

    let mut reopened = Desktop::initialize(&ctx, vec![], None, Some(state), Default::default());
    assert!(matches!(reopened.modal.take(), Some(Modal::Recovery)));
    let restored = root.path().join("Recovered script.nota");
    reopened.dispatch(
        Action::Transition(Transition::Restore(restored.clone())),
        &ctx,
    );
    assert!(reopened.dirty());
    let file = format!("scripting/{TOOL_ID}.js");
    assert_eq!(fs::read(restored.join(&file))?, SOURCE.as_bytes());
    assert!(!source.join(file).exists());
    scripting::assert_recovered_script_requires_approval(&mut reopened, &ctx, SOURCE);
    Ok(())
}

#[test]
#[ignore = "waits for the real 30-second autosave and terminates its own test child"]
fn periodic_autosave_survives_process_termination() -> Result<(), Box<dyn std::error::Error>> {
    const DIR: &str = "NDMS_TEST_PERIODIC_RECOVERY_CHILD";
    const SOURCE: &str = "throw new Error('not approved');\r\n";
    let ctx = desktop_context();
    if let Some(path) = std::env::var_os(DIR) {
        let path = PathBuf::from(path);
        let mut app = Desktop::initialize(
            &ctx,
            vec![],
            Some(path.join("Current.nota")),
            Some(path.join("state")),
            Default::default(),
        );
        app.show_mixer = true;
        let track = app.workspace.as_ref().unwrap().session.track_id(0).unwrap();
        let start = Instant::now();
        app.dispatch(
            Action::Commands(vec![Command::SetVolume { track, value: 0.25 }]),
            &ctx,
        );
        app.dispatch(put_tool(SOURCE), &ctx);
        let due = app.autosave_at.expect("an edit schedules recovery");
        assert!(due.duration_since(start) >= Duration::from_secs(30));
        assert!(due.duration_since(start) < Duration::from_secs(35));
        while Instant::now() < due {
            app.tick(&ctx);
            std::thread::sleep(Duration::from_millis(100));
        }
        app.tick(&ctx);
        fs::write(
            path.join("elapsed"),
            start.elapsed().as_millis().to_string(),
        )?;
        fs::rename(path.join("elapsed"), path.join("captured"))?;
        std::io::stdin().read_exact(&mut [0u8])?;
        return Ok(());
    }

    let root = tempfile::tempdir()?;
    let source = project_at(root.path())?;
    let ready = root.path().join("captured");
    let mut child = std::process::Command::new(std::env::current_exe()?)
        .args([
            "--ignored",
            "--exact",
            "tests::recovery::periodic_autosave_survives_process_termination",
        ])
        .env(DIR, root.path())
        .stdin(Stdio::piped())
        .spawn()?;
    let start = Instant::now();
    while !ready.exists() {
        assert!(child.try_wait()?.is_none(), "child exited before autosave");
        assert!(
            start.elapsed() < Duration::from_secs(75),
            "autosave timed out"
        );
        std::thread::sleep(Duration::from_millis(100));
    }
    child.kill()?;
    assert!(!child.wait()?.success());
    eprintln!("desktop autosave after {} ms", fs::read_to_string(ready)?);
    let state = root.path().join("state");
    let mut app = Desktop::initialize(&ctx, vec![], None, Some(state.clone()), Default::default());
    app.show_mixer = true;
    desktop_frame(&ctx, &mut app, Default::default());
    let dialog = desktop_frame(&ctx, &mut app, Default::default());
    assert!(paints_text(&dialog, "Recover an unsaved project"));
    let offer = app.recovery_offer.as_ref().unwrap();
    assert_eq!(
        offer.original_path.as_deref(),
        Some(source.canonicalize()?.as_path())
    );
    assert_eq!(
        ProjectDocument::open(offer.bundle_path())?.manifest()["tracks"][0]["volume"],
        0.25
    );
    assert_eq!(
        ProjectDocument::open(&source)?.manifest()["tracks"][0]["volume"],
        0.5
    );
    let restored = root.path().join("Restored.nota");
    files::TEST_DESTINATION.set(Some(restored.clone()));
    desktop_frame(&ctx, &mut app, activate(&dialog, "Recover as…", None));
    let recovered = desktop_frame(&ctx, &mut app, Default::default());
    assert_gain(&recovered, 0.25);
    assert_eq!(app.path(), Some(restored.canonicalize()?.as_path()));
    assert_eq!(
        ProjectDocument::open(&restored)?.manifest()["tracks"][0]["volume"],
        0.25
    );
    let tool = format!("scripting/{TOOL_ID}.js");
    assert_eq!(fs::read(restored.join(&tool))?, SOURCE.as_bytes());
    assert!(!source.join(&tool).exists());
    let session = &app.workspace.as_ref().unwrap().session;
    assert_eq!(
        session.document().manifest()["scripting"]["items"][0]["enabled"],
        true
    );
    assert!(!session.can_undo());
    assert!(app.scripts.mcp_publications().next().is_none());
    drop(app);

    let ctx = desktop_context();
    let mut rebooted = Desktop::initialize(
        &ctx,
        vec![],
        Some(restored),
        Some(state),
        Default::default(),
    );
    rebooted.show_mixer = true;
    let frame = desktop_frame(&ctx, &mut rebooted, Default::default());
    assert!(!paints_text(&frame, "Recover an unsaved project"));
    assert!(rebooted.recovery_offer.is_none());
    assert_gain(&frame, 0.25);
    Ok(())
}

const GAIN: &str = "Original gain, linear multiplier";

fn desktop_context() -> Context {
    let ctx = Context::default();
    ctx.enable_accesskit();
    ctx
}

fn desktop_frame(ctx: &Context, app: &mut Desktop, mut input: egui::RawInput) -> egui::FullOutput {
    input.screen_rect = Some(egui::Rect::from_min_size(
        egui::Pos2::ZERO,
        egui::vec2(1440.0, 1000.0),
    ));
    eframe::App::raw_input_hook(app, ctx, &mut input);
    ctx.run(input, |ctx| {
        eframe::App::update(app, ctx, &mut eframe::Frame::_new_kittest());
    })
}

fn control<'a>(
    output: &'a egui::FullOutput,
    label: &str,
) -> (egui::accesskit::NodeId, &'a egui::accesskit::Node) {
    output
        .platform_output
        .accesskit_update
        .as_ref()
        .expect("accessibility update")
        .nodes
        .iter()
        .find(|(_, node)| node.label().or(node.value()).map(str::trim_end) == Some(label))
        .map(|(id, node)| (*id, node))
        .unwrap_or_else(|| panic!("Missing visible control {label}"))
}

fn activate(output: &egui::FullOutput, label: &str, value: Option<f64>) -> egui::RawInput {
    use egui::accesskit::{Action, ActionData, ActionRequest};

    egui::RawInput {
        events: vec![Event::AccessKitActionRequest(ActionRequest {
            target: control(output, label).0,
            action: if value.is_some() {
                Action::SetValue
            } else {
                Action::Click
            },
            data: value.map(ActionData::NumericValue),
        })],
        ..Default::default()
    }
}

fn shortcut(key: egui::Key, modifiers: egui::Modifiers) -> egui::RawInput {
    egui::RawInput {
        modifiers,
        events: [true, false]
            .map(|pressed| Event::Key {
                key,
                physical_key: None,
                pressed,
                repeat: false,
                modifiers,
            })
            .into(),
        ..Default::default()
    }
}

fn paints_text(output: &egui::FullOutput, expected: &str) -> bool {
    painted_text_rect(output, |text| text == expected).is_some()
}

fn painted_text_rect(
    output: &egui::FullOutput,
    text_matches: impl Fn(&str) -> bool,
) -> Option<egui::Rect> {
    fn find(
        shape: &egui::Shape,
        clip: egui::Rect,
        text_matches: &impl Fn(&str) -> bool,
    ) -> Option<egui::Rect> {
        match shape {
            egui::Shape::Text(text) if !text.galley.elided && text_matches(text.galley.text()) => {
                let rect = text.visual_bounding_rect();
                clip.contains_rect(rect).then_some(rect)
            }
            egui::Shape::Vec(group) => group
                .iter()
                .find_map(|shape| find(shape, clip, text_matches)),
            _ => None,
        }
    }
    output
        .shapes
        .iter()
        .find_map(|shape| find(&shape.shape, shape.clip_rect, &text_matches))
}

fn assert_gain(output: &egui::FullOutput, value: f64) {
    assert_eq!(control(output, GAIN).1.numeric_value(), Some(value));
    assert!(
        paints_text(output, &format!("{value:.2} ×")),
        "gain {value:.2} is missing from the paint output"
    );
}

fn assert_starter(app: &Desktop) {
    use serde_json::json;

    let workspace = app.workspace.as_ref().unwrap();
    let session = &workspace.session;
    let document = session.document();
    assert!(document.warnings().is_empty());
    let manifest = document.manifest();
    assert_eq!(manifest["mixer"]["panLaw"], "stereo");
    assert_eq!(manifest["mixer"]["panLawLegacy"], false);
    assert_eq!(manifest["transport"]["bpm"].as_f64(), Some(120.0));
    let [instrument, audio, reverb, delay] = manifest["tracks"].as_array().unwrap().as_slice()
    else {
        panic!("expected two tracks and two returns");
    };
    assert_eq!(instrument["type"], 1);
    assert_eq!(instrument["instrument"]["kind"], 6);
    assert_eq!(
        instrument["midiClips"],
        json!([{"startBeat": 0.0, "lengthBeats": 4.0, "active": true, "notes": []}])
    );
    assert_eq!(audio["type"], 0);
    assert_eq!(audio["inputFirst"], 1);
    assert_eq!(audio["inputWidth"], 1);
    assert_eq!(audio["audioClips"], json!([]));
    assert_eq!(audio["midiClips"], json!([]));
    for track in [instrument, audio, reverb, delay] {
        assert_eq!(track["sends"], json!([0, 0, 0, 0]));
    }
    for (bus, track, name, kind, wet_only) in
        [(0, reverb, "Reverb", 2, 19), (1, delay, "Delay", 3, 22)]
    {
        assert_eq!(track["type"], 2);
        assert_eq!(track["returnIndex"], bus);
        assert_eq!(track["name"], name);
        let [effect] = track["devices"].as_array().unwrap().as_slice() else {
            panic!("expected one effect on {name}");
        };
        assert_eq!(effect["builtinKind"], kind);
        assert_eq!(effect["bypassed"], false);
        assert_eq!(effect["params"][wet_only], 1.0);
    }
}

#[test]
fn f0096_startup_and_new_open_a_clean_starter_that_saves_and_undoes()
-> Result<(), Box<dyn std::error::Error>> {
    let root = tempfile::tempdir()?;
    let path = root.path().join("Starter.nota");
    let source = project_at(root.path())?;
    let ctx = desktop_context();
    let mut app = Desktop::initialize(&ctx, vec![], None, None, Default::default());

    let welcome = desktop_frame(&ctx, &mut app, Default::default());
    assert!(paints_text(&welcome, "Open a project"));
    assert_starter(&app);
    let session = &app.workspace.as_ref().unwrap().session;
    assert!(!session.can_undo());
    assert!(!session.can_redo());
    let stamp = session.stamp();
    desktop_frame(
        &ctx,
        &mut app,
        shortcut(egui::Key::Escape, egui::Modifiers::NONE),
    );
    let startup = desktop_frame(&ctx, &mut app, Default::default());
    assert_eq!(app.workspace.as_ref().unwrap().session.stamp(), stamp);
    assert!(paints_text(&startup, "Nota Volt"));
    assert!(paints_text(&startup, "Audio 2"));
    assert!(paints_text(&startup, "Reverb"));
    assert!(paints_text(&startup, "Delay"));
    assert!(app.path().is_none());
    assert!(!app.dirty());
    assert_starter(&app);

    let mut app = Desktop::initialize(&ctx, vec![], Some(source.clone()), None, Default::default());
    app.show_mixer = true;
    let opened = desktop_frame(&ctx, &mut app, Default::default());
    assert_gain(&opened, 0.5);
    assert_eq!(app.workspace.as_ref().unwrap().song.tracks.len(), 1);
    desktop_frame(
        &ctx,
        &mut app,
        shortcut(egui::Key::N, egui::Modifiers::COMMAND),
    );
    assert!(app.path().is_none());
    assert!(!app.dirty());
    assert_starter(&app);

    let workspace = app.workspace.as_ref().unwrap();
    assert_eq!(workspace.selected_track(), workspace.session.track_id(0));
    assert!(!workspace.session.can_undo());
    assert!(!workspace.session.can_redo());
    let audio = workspace.session.track_id(1).unwrap();
    let tracks = workspace.session.document().manifest()["tracks"].clone();
    app.dispatch(
        Action::Commands(vec![Command::DeleteTrack { track: audio }]),
        &ctx,
    );
    assert!(app.dirty());
    assert!(
        app.workspace
            .as_ref()
            .unwrap()
            .session
            .track_index(audio)
            .is_none()
    );
    desktop_frame(
        &ctx,
        &mut app,
        shortcut(egui::Key::Z, egui::Modifiers::COMMAND),
    );
    let session = &app.workspace.as_ref().unwrap().session;
    assert_eq!(session.track_id(1), Some(audio));
    assert_eq!(session.document().manifest()["tracks"], tracks);
    assert!(!app.dirty());
    assert!(!session.can_undo());
    assert!(session.can_redo());

    files::TEST_DESTINATION.set(Some(path.clone()));
    desktop_frame(
        &ctx,
        &mut app,
        shortcut(egui::Key::S, egui::Modifiers::COMMAND),
    );
    assert_eq!(app.path(), Some(path.canonicalize()?.as_path()));
    assert!(!app.dirty());
    drop(app);

    let mut reopened = Desktop::initialize(&ctx, vec![], Some(path), None, Default::default());
    let rendered = desktop_frame(&ctx, &mut reopened, Default::default());
    assert!(paints_text(&rendered, "Nota Volt"));
    assert!(!reopened.dirty());
    assert!(!reopened.workspace.as_ref().unwrap().session.can_undo());
    assert_starter(&reopened);
    assert_eq!(
        ProjectDocument::open(&source)?.manifest()["tracks"][0]["volume"],
        0.5
    );
    assert!(
        ProjectDocument::new().manifest()["tracks"]
            .as_array()
            .unwrap()
            .is_empty()
    );
    Ok(())
}

#[test]
fn p08_save_as_matches_the_painted_gain_and_reopens_with_that_value()
-> Result<(), Box<dyn std::error::Error>> {
    let root = tempfile::tempdir()?;
    let source = project_at(root.path())?;
    let copy = root.path().join("Copy.nota");
    let ctx = desktop_context();
    let mut app = Desktop::initialize(&ctx, vec![], Some(source.clone()), None, Default::default());
    app.show_mixer = true;

    let frame = desktop_frame(&ctx, &mut app, Default::default());
    assert_gain(&frame, 0.5);
    let edited = desktop_frame(&ctx, &mut app, activate(&frame, GAIN, Some(0.25)));
    assert_gain(&edited, 0.25);

    files::TEST_DESTINATION.set(Some(copy.clone()));
    desktop_frame(
        &ctx,
        &mut app,
        shortcut(
            egui::Key::S,
            egui::Modifiers::COMMAND | egui::Modifiers::SHIFT,
        ),
    );
    let saved = desktop_frame(&ctx, &mut app, Default::default());
    assert_gain(&saved, 0.25);
    assert!(!app.dirty());
    assert_eq!(app.path(), Some(copy.canonicalize()?.as_path()));
    assert_eq!(
        ProjectDocument::open(&copy)?.manifest()["tracks"][0]["volume"],
        0.25
    );
    assert_eq!(
        ProjectDocument::open(&source)?.manifest()["tracks"][0]["volume"],
        0.5
    );

    let undone = desktop_frame(
        &ctx,
        &mut app,
        shortcut(egui::Key::Z, egui::Modifiers::COMMAND),
    );
    assert_gain(&undone, 0.5);
    assert!(app.dirty());
    drop(app);

    let ctx = desktop_context();
    let mut reopened = Desktop::initialize(&ctx, vec![], Some(copy), None, Default::default());
    reopened.show_mixer = true;
    let frame = desktop_frame(&ctx, &mut reopened, Default::default());
    assert_gain(&frame, 0.25);
    assert!(!reopened.dirty());
    Ok(())
}

/// Runs the frames that show a chosen start window row as opening and then open it.
fn finish_opening(ctx: &Context, app: &mut Desktop) {
    while app.recent.opening().is_some() {
        desktop_frame(ctx, app, Default::default());
    }
}

#[test]
fn p08_welcome_opens_the_chosen_recent_bundle() -> Result<(), Box<dyn std::error::Error>> {
    let root = tempfile::tempdir()?;
    let source = project_at(root.path())?;
    let other = root.path().join("Other.nota");
    fs::create_dir(&other)?;
    fs::write(
        other.join("project.json"),
        r#"{"formatVersion":39,"tracks":[{"type":0,"name":"Other track","volume":0.75}],"transport":{"bpm":120}}"#,
    )?;
    let ctx = desktop_context();
    let mut app = Desktop::initialize(
        &ctx,
        vec![other, source.clone()],
        None,
        None,
        Default::default(),
    );
    app.show_mixer = true;
    let welcome = desktop_frame(&ctx, &mut app, Default::default());
    assert!(paints_text(&welcome, "Recent projects"));
    assert!(paints_text(&welcome, "Other"));
    assert!(app.path().is_none());

    desktop_frame(&ctx, &mut app, activate(&welcome, "Current", None));
    finish_opening(&ctx, &mut app);
    let opened = desktop_frame(&ctx, &mut app, Default::default());
    assert_eq!(app.path(), Some(source.canonicalize()?.as_path()));
    assert_gain(&opened, 0.5);
    Ok(())
}

#[test]
fn f0109_welcome_single_click_selects_and_double_click_opens()
-> Result<(), Box<dyn std::error::Error>> {
    let root = tempfile::tempdir()?;
    let source = project_at(root.path())?;
    let newest = root.path().join("Newest.nota");
    fs::create_dir(&newest)?;
    let ctx = desktop_context();
    let mut app = Desktop::initialize(
        &ctx,
        vec![newest, source.clone()],
        None,
        None,
        Default::default(),
    );
    let frame = desktop_frame(&ctx, &mut app, Default::default());
    assert_eq!(
        control(&frame, "Newest").1.toggled(),
        Some(egui::accesskit::Toggled::True)
    );
    let current = painted_text_rect(&frame, |text| text == "Current")
        .expect("recent project is visible")
        .center();
    let click = |time| egui::RawInput {
        time: Some(time),
        events: std::iter::once(Event::PointerMoved(current))
            .chain([true, false].map(|pressed| Event::PointerButton {
                pos: current,
                button: egui::PointerButton::Primary,
                pressed,
                modifiers: egui::Modifiers::NONE,
            }))
            .collect(),
        ..Default::default()
    };
    let selected = desktop_frame(&ctx, &mut app, click(1.0));
    assert!(app.path().is_none());
    assert_eq!(
        control(&selected, "Current").1.toggled(),
        Some(egui::accesskit::Toggled::True)
    );
    desktop_frame(&ctx, &mut app, click(1.1));
    finish_opening(&ctx, &mut app);
    assert_eq!(app.path(), Some(source.canonicalize()?.as_path()));
    Ok(())
}

#[test]
fn f0109_welcome_arrows_and_return_open_the_selected_project()
-> Result<(), Box<dyn std::error::Error>> {
    let root = tempfile::tempdir()?;
    let source = project_at(root.path())?;
    let [first, last] = ["First", "Last"].map(|name| root.path().join(format!("{name}.nota")));
    fs::create_dir(&first)?;
    fs::create_dir(&last)?;
    let ctx = desktop_context();
    let mut app = Desktop::initialize(
        &ctx,
        vec![first, source.clone(), last],
        None,
        None,
        Default::default(),
    );
    let welcome = desktop_frame(&ctx, &mut app, Default::default());
    assert_eq!(
        control(&welcome, "First").1.toggled(),
        Some(egui::accesskit::Toggled::True)
    );
    for key in [
        egui::Key::ArrowDown,
        egui::Key::ArrowDown,
        egui::Key::ArrowUp,
    ] {
        desktop_frame(&ctx, &mut app, shortcut(key, egui::Modifiers::NONE));
        assert!(app.path().is_none());
    }
    desktop_frame(
        &ctx,
        &mut app,
        shortcut(egui::Key::Enter, egui::Modifiers::NONE),
    );
    finish_opening(&ctx, &mut app);
    assert_eq!(app.path(), Some(source.canonicalize()?.as_path()));

    let ctx = desktop_context();
    let mut app = Desktop::initialize(&ctx, vec![source.clone()], None, None, Default::default());
    desktop_frame(&ctx, &mut app, Default::default());
    desktop_frame(
        &ctx,
        &mut app,
        shortcut(egui::Key::Enter, egui::Modifiers::NONE),
    );
    finish_opening(&ctx, &mut app);
    assert_eq!(app.path(), Some(source.canonicalize()?.as_path()));
    Ok(())
}

#[test]
fn f0109_welcome_opens_settings_and_leaves_the_projects_keys_alone() {
    let ctx = desktop_context();
    let mut app = Desktop::initialize(&ctx, vec![], None, None, Default::default());
    let document = ndms_project::ProjectDocument::new();
    app.workspace = Some(Workspace::new(document, &ctx, false));
    app.show_welcome = true;
    app.modal = None;
    let before = app.workspace.as_ref().unwrap().session.stamp();
    let mut press = |key| {
        desktop_frame(&ctx, &mut app, shortcut(key, egui::Modifiers::COMMAND));
        let stamp = app.workspace.as_ref().unwrap().session.stamp();
        assert!(app.show_welcome && stamp == before);
        app.settings.is_open()
    };
    assert!(!press(egui::Key::I), "Insert scene needs the project");
    assert!(press(egui::Key::Comma), "the Tools menu shows this key");
}

#[test]
fn f0112_welcome_dates_use_the_manifest_and_menu_tracks_recent_order()
-> Result<(), Box<dyn std::error::Error>> {
    use std::time::UNIX_EPOCH;

    let root = tempfile::tempdir()?;
    let source = project_at(root.path())?;
    let folder = root.path().join("Older entry.nota");
    fs::create_dir(&folder)?;
    fs::File::open(source.join("project.json"))?
        .set_modified(UNIX_EPOCH + Duration::from_secs(1_000_000_000))?;

    let ctx = desktop_context();
    let mut app = Desktop::initialize(
        &ctx,
        vec![folder, source.clone()],
        None,
        None,
        Default::default(),
    );
    app.settings.current.show_menu_bar = true;
    let frame = desktop_frame(&ctx, &mut app, Default::default());
    let date_on_row = |name| {
        let project = painted_text_rect(&frame, |text| text == name).expect("project label");
        let (_, node) = control(&frame, name);
        let description = node.description().expect("accessible date and path");
        let formatted = description.get(..16).expect("formatted save date");
        assert_eq!(formatted.as_bytes()[2], b'/');
        assert_eq!(formatted.as_bytes()[5], b'/');
        assert_eq!(formatted.as_bytes()[10], b' ');
        assert_eq!(formatted.as_bytes()[13], b':');
        let metadata =
            painted_text_rect(&frame, |text| text == formatted).expect("visible save date");
        assert!((project.center().y - metadata.center().y).abs() < 4.0);
        assert!(project.right() < metadata.left());
        (project.top(), formatted)
    };
    let (folder_y, _) = date_on_row("Older entry");
    let (current_y, current_date) = date_on_row("Current");
    assert!(folder_y < current_y);
    assert_eq!(current_date.get(6..10), Some("2001"));

    desktop_frame(&ctx, &mut app, activate(&frame, "Current", None));
    finish_opening(&ctx, &mut app);
    assert_eq!(app.path(), Some(source.canonicalize()?.as_path()));
    let edit = desktop_frame(&ctx, &mut app, Default::default());
    desktop_frame(&ctx, &mut app, activate(&edit, "File", None));
    let menu = desktop_frame(&ctx, &mut app, Default::default());
    let recent_label = menu
        .platform_output
        .accesskit_update
        .as_ref()
        .unwrap()
        .nodes
        .iter()
        .filter_map(|(_, node)| node.label())
        .find(|label| *label == "Open recent" || label.starts_with("Open recent "))
        .expect("recent submenu");
    desktop_frame(
        &ctx,
        &mut app,
        activate(&menu, recent_label.trim_end(), None),
    );
    let recent = desktop_frame(&ctx, &mut app, Default::default());
    let current = painted_text_rect(&recent, |text| text == "Current").expect("recent menu entry");
    let older = painted_text_rect(&recent, |text| text == "Older entry").expect("older menu entry");
    assert!(current.top() < older.top());
    Ok(())
}

#[test]
fn p08_cancel_close_keeps_the_unsaved_gain_and_edit_position()
-> Result<(), Box<dyn std::error::Error>> {
    let root = tempfile::tempdir()?;
    let source = project_at(root.path())?;
    let ctx = desktop_context();
    let mut app = Desktop::initialize(&ctx, vec![], Some(source), None, Default::default());
    app.show_mixer = true;
    let frame = desktop_frame(&ctx, &mut app, Default::default());
    let edited = desktop_frame(&ctx, &mut app, activate(&frame, GAIN, Some(0.25)));
    let position = desktop_frame(
        &ctx,
        &mut app,
        activate(&edited, "Playhead beat", Some(7.5)),
    );
    desktop_frame(
        &ctx,
        &mut app,
        activate(&position, "Switch between bars and time", None),
    );
    let before_close = desktop_frame(&ctx, &mut app, Default::default());
    assert!(paints_text(&before_close, "0:03.250 time"));

    let mut close = egui::RawInput::default();
    close
        .viewports
        .get_mut(&egui::ViewportId::ROOT)
        .unwrap()
        .events
        .push(egui::ViewportEvent::Close);
    let close_frame = desktop_frame(&ctx, &mut app, close);
    assert!(
        close_frame.viewport_output[&egui::ViewportId::ROOT]
            .commands
            .contains(&ViewportCommand::CancelClose)
    );
    desktop_frame(&ctx, &mut app, Default::default());
    let dialog = desktop_frame(&ctx, &mut app, Default::default());
    assert!(paints_text(
        &dialog,
        "Do you really want to quit without saving your changes?"
    ));
    desktop_frame(&ctx, &mut app, activate(&dialog, "Cancel", None));

    let resumed = desktop_frame(&ctx, &mut app, Default::default());
    assert!(!paints_text(
        &resumed,
        "Do you really want to quit without saving your changes?"
    ));
    assert!(
        !resumed.viewport_output[&egui::ViewportId::ROOT]
            .commands
            .contains(&ViewportCommand::Close)
    );
    assert!(app.dirty());
    assert_gain(&resumed, 0.25);
    assert_eq!(
        control(&resumed, "Playhead beat").1.numeric_value(),
        Some(7.5)
    );
    assert!(paints_text(&resumed, "0:03.250 time"));
    Ok(())
}

#[test]
fn p08_unsupported_instrument_opens_with_an_issue_and_without_playback()
-> Result<(), Box<dyn std::error::Error>> {
    let root = tempfile::tempdir()?;
    let source = project_at(root.path())?;
    fs::write(
        source.join("project.json"),
        r#"{"formatVersion":39,"transport":{"bpm":120},"tracks":[{"type":1,
            "name":"Unsupported","instrument":{"kind":999},"midiClips":[{"startBeat":0,
            "lengthBeats":4,"notes":[{"start":0,"length":1,"pitch":60,"velocity":0.8}]}]}]}"#,
    )?;
    let ctx = desktop_context();
    let mut app = Desktop::initialize(&ctx, vec![], Some(source.clone()), None, Default::default());
    let deadline = Instant::now() + Duration::from_secs(3);
    let warning = loop {
        let frame = desktop_frame(&ctx, &mut app, Default::default());
        if paints_text(&frame, "Playback unavailable for this project") {
            break frame;
        }
        assert!(
            Instant::now() < deadline,
            "no painted compatibility warning"
        );
        std::thread::sleep(Duration::from_millis(5));
    };
    assert_eq!(app.path(), Some(source.canonicalize()?.as_path()));
    assert!(control(&warning, "Play").1.is_disabled());
    let tabs = &warning
        .platform_output
        .accesskit_update
        .as_ref()
        .unwrap()
        .nodes;
    let issue_tab = tabs
        .iter()
        .filter_map(|(_, node)| node.label())
        .find(|label| label.starts_with("Issues ("))
        .expect("inspector tab with pending issues");
    let issues = desktop_frame(&ctx, &mut app, activate(&warning, issue_tab, None));
    assert!(paints_text(&issues, "Playback unavailable"));
    assert!(
        issues
            .platform_output
            .accesskit_update
            .unwrap()
            .nodes
            .iter()
            .any(|(_, node)| {
                node.value()
                    .is_some_and(|text| text.contains("unsupported instrument kind 999"))
            })
    );

    let frame = desktop_frame(
        &ctx,
        &mut app,
        shortcut(egui::Key::Space, egui::Modifiers::NONE),
    );
    assert!(paints_text(&frame, "Playback unavailable for this project"));
    assert!(control(&frame, "Play").1.is_disabled());
    assert!(!app.playback.playing);
    assert!(!app.playback.preparing);
    Ok(())
}

#[test]
fn crash_recovery_keeps_the_replaced_grain_preset_and_original_copy_separate() {
    use ndms_session::preset::{GrainSource, PresetTarget, factory_catalog};

    let temp = tempfile::tempdir().unwrap();
    let state = temp.path().join("state");
    let original = temp.path().join("Track.nota");
    let ctx = desktop_context();
    let mut app = Desktop::initialize(&ctx, vec![], None, Some(state.clone()), Default::default());
    app.perform(Transition::New, &ctx);
    let apply = |app: &mut Desktop, id: &str, target| {
        let preset = factory_catalog()
            .iter()
            .find(|preset| preset.id == id)
            .unwrap();
        app.dispatch(
            Action::Commands(vec![Command::ApplyDevicePreset {
                target,
                patch: preset.patch(true).unwrap(),
                tag: None,
            }]),
            &ctx,
        );
    };
    let index = app
        .workspace
        .as_ref()
        .unwrap()
        .session
        .document()
        .manifest()["tracks"]
        .as_array()
        .unwrap()
        .len();
    apply(&mut app, "grain/Bit Rain", PresetTarget::NewTrack);
    assert!(app.save_to(&ctx, &original, false));
    let track = app
        .workspace
        .as_ref()
        .unwrap()
        .session
        .track_id(index)
        .unwrap();
    apply(
        &mut app,
        "grain/Sub Grain",
        PresetTarget::InPlace { track, index: 0 },
    );
    assert!(app.dirty());
    app.autosave_at = Some(Instant::now());
    desktop_frame(&ctx, &mut app, Default::default());
    drop(app);

    let ctx = desktop_context();
    let mut restarted = Desktop::initialize(&ctx, vec![], None, Some(state), Default::default());
    desktop_frame(&ctx, &mut restarted, Default::default());
    let snapshot = restarted.recovery_offer.as_ref().unwrap().bundle_path();
    for (path, expected) in [
        (original.as_path(), GrainSource::Bits),
        (snapshot, GrainSource::Sub),
    ] {
        let document = ProjectDocument::open(path).unwrap();
        let row = &document.manifest()["tracks"][index]["instrument"]["sampler"];
        assert_eq!(GrainSource::from_sampler(row), Some(expected));
        let sample = document
            .resolve_sample(row["sample"].as_str().unwrap())
            .unwrap();
        assert!(sample.is_file());
    }
}

#[test]
fn p08_dismiss_snapshot_persists_after_restart_and_preserves_both_bundles()
-> Result<(), Box<dyn std::error::Error>> {
    let root = tempfile::tempdir()?;
    let source = project_at(root.path())?;
    let state = root.path().join("state");
    let ctx = desktop_context();
    let mut app = Desktop::initialize(
        &ctx,
        vec![],
        Some(source.clone()),
        Some(state.clone()),
        Default::default(),
    );
    app.show_mixer = true;
    let frame = desktop_frame(&ctx, &mut app, Default::default());
    desktop_frame(&ctx, &mut app, activate(&frame, GAIN, Some(0.25)));
    app.autosave_at = Some(Instant::now());
    desktop_frame(&ctx, &mut app, Default::default());
    drop(app);

    let ctx = desktop_context();
    let mut startup =
        Desktop::initialize(&ctx, vec![], None, Some(state.clone()), Default::default());
    startup.show_mixer = true;
    desktop_frame(&ctx, &mut startup, Default::default());
    let dialog = desktop_frame(&ctx, &mut startup, Default::default());
    assert!(paints_text(&dialog, "Recover an unsaved project"));
    let snapshot = startup
        .recovery_offer
        .as_ref()
        .unwrap()
        .bundle_path()
        .to_owned();
    desktop_frame(
        &ctx,
        &mut startup,
        activate(&dialog, "Dismiss snapshot", None),
    );
    let dismissed = desktop_frame(&ctx, &mut startup, Default::default());
    assert!(paints_text(&dismissed, "Open a project"));
    assert_starter(&startup);
    assert!(!startup.dirty());
    assert!(!paints_text(&dismissed, "Recover an unsaved project"));
    desktop_frame(&ctx, &mut startup, activate(&dismissed, "Close", None));
    let starter = desktop_frame(&ctx, &mut startup, Default::default());
    assert!(paints_text(&starter, "Nota Volt"));
    assert!(!startup.dirty());
    drop(startup);

    let ctx = desktop_context();
    let mut reopened =
        Desktop::initialize(&ctx, vec![], Some(source), Some(state), Default::default());
    reopened.show_mixer = true;
    let frame = desktop_frame(&ctx, &mut reopened, Default::default());
    assert!(reopened.recovery_offer.is_none());
    assert!(!paints_text(&frame, "Recover an unsaved project"));
    assert_gain(&frame, 0.5);
    assert_eq!(
        ProjectDocument::open(&snapshot)?.manifest()["tracks"][0]["volume"],
        0.25
    );
    Ok(())
}

#[test]
fn f0109_welcome_backdrop_press_preserves_project_and_respects_modal() {
    let ctx = desktop_context();
    let mut app = Desktop::initialize(&ctx, Vec::new(), None, None, Default::default());
    let start = desktop_frame(&ctx, &mut app, Default::default());
    assert!(paints_text(&start, "Open a project"));
    let stamp = app.workspace.as_ref().unwrap().session.stamp();
    let click = |pos| egui::RawInput {
        events: std::iter::once(Event::PointerMoved(pos))
            .chain([true, false].map(|pressed| Event::PointerButton {
                pos,
                button: egui::PointerButton::Primary,
                pressed,
                modifiers: egui::Modifiers::NONE,
            }))
            .collect(),
        ..Default::default()
    };
    let heading = painted_text_rect(&start, |label| label == "Open a project").unwrap();
    desktop_frame(&ctx, &mut app, click(heading.center()));
    assert!(app.show_welcome);

    let outside = egui::pos2(24.0, 710.0);
    app.modal = Some(Modal::Recovery);
    desktop_frame(&ctx, &mut app, click(outside));
    assert!(app.show_welcome);
    app.modal = None;
    desktop_frame(&ctx, &mut app, Default::default());
    desktop_frame(&ctx, &mut app, click(outside));

    assert!(!app.show_welcome);
    assert_eq!(app.workspace.as_ref().unwrap().session.stamp(), stamp);
    assert!(!app.dirty());
}

#[test]
fn a_damaged_device_is_named_when_the_song_opens_and_the_song_still_plays()
-> Result<(), Box<dyn std::error::Error>> {
    let root = tempfile::tempdir()?;
    let song = root.path().join("Song.nota");
    fs::create_dir_all(song.join("plugin-states"))?;
    fs::write(song.join("plugin-states/a.bin"), [0xa5; 7])?;
    fs::write(
        song.join("project.json"),
        serde_json::json!({
            "formatVersion":39,
            "tracks":[
                {"type":1, "name":"Drum bus",
                 "instrument":{"kind":18, "state":"plugin-states/a.bin"},
                 "midiClips":[{"startBeat":0, "lengthBeats":1,
                    "notes":[{"pitch":60,"start":0,"length":0.5,"velocity":0.8}]}]},
                {"type":0, "devices":[{"builtinKind":15, "state":"plugin-states/a.bin"}]}
            ]
        })
        .to_string(),
    )?;
    let ctx = desktop_context();
    let mut app = Desktop::empty(None, vec![]);
    app.replace(ProjectDocument::open(&song)?, &ctx);
    let deadline = Instant::now() + Duration::from_secs(20);
    while app.workspace.as_ref().unwrap().assets.validation.is_none() {
        assert!(Instant::now() < deadline, "the check did not finish");
        app.workspace.as_mut().unwrap().assets.poll();
        std::thread::sleep(Duration::from_millis(5));
    }
    let assets = &mut app.workspace.as_mut().unwrap().assets;
    assert!(matches!(assets.validation, Some(Ok(frames)) if frames > 0));
    let twin = "Track 1 \"Drum bus\": some saved settings of Twin cannot be read";
    assert!(assets.damaged.notices[0].starts_with(twin));
    assert!(assets.damaged.notices[1].starts_with("Track 2: part of the recorded sound in Strata"));
    let message = assets.damaged.take_message().unwrap();
    assert!(message.starts_with(twin), "{message}");
    assert!(
        message.ends_with("One more device is damaged."),
        "{message}"
    );
    assert!(assets.damaged.take_message().is_none());
    assert_eq!(app.workspace.as_ref().unwrap().issue_count(), 2);
    Ok(())
}

#[test]
fn f0109_a_press_on_the_bars_only_closes_the_welcome_screen() {
    let ctx = desktop_context();
    let click = |pos| egui::RawInput {
        events: std::iter::once(Event::PointerMoved(pos))
            .chain([true, false].map(|pressed| Event::PointerButton {
                pos,
                button: egui::PointerButton::Primary,
                pressed,
                modifiers: egui::Modifiers::NONE,
            }))
            .collect(),
        ..Default::default()
    };
    let mut app = Desktop::initialize(&ctx, Vec::new(), None, None, Default::default());
    app.workspace = Some(Workspace::new(ProjectDocument::new(), &ctx, false));
    app.show_welcome = true;
    desktop_frame(&ctx, &mut app, Default::default());
    let shown = desktop_frame(&ctx, &mut app, Default::default());
    let middle = ctx.available_rect();
    let update = shown.platform_output.accesskit_update.as_ref().unwrap();
    let buttons: Vec<_> = update
        .nodes
        .iter()
        .filter(|(_, node)| node.role() == egui::accesskit::Role::Button && !node.is_disabled())
        .filter_map(|(_, node)| node.bounds())
        .map(|at| egui::pos2((at.x0 + at.x1) as f32 / 2.0, (at.y0 + at.y1) as f32 / 2.0))
        .filter(|at| !middle.contains(*at))
        .collect();
    assert!(buttons.iter().any(|at| at.y < middle.top()));
    assert!(buttons.iter().any(|at| at.y > middle.bottom()));
    let revision = app.workspace.as_ref().unwrap().session.stamp();
    app.modal = Some(Modal::Recovery);
    desktop_frame(&ctx, &mut app, Default::default());
    let empty = egui::pos2(720.0, (middle.bottom() + 1000.0) / 2.0);
    desktop_frame(&ctx, &mut app, click(empty));
    assert!(app.show_welcome, "a dialog keeps the welcome screen");
    app.modal = None;
    for at in buttons.into_iter().chain([empty]) {
        app.show_welcome = true;
        desktop_frame(&ctx, &mut app, Default::default());
        desktop_frame(&ctx, &mut app, Default::default());
        desktop_frame(&ctx, &mut app, click(at));
        assert!(!app.show_welcome, "{at:?}");
        desktop_frame(&ctx, &mut app, Default::default());
        assert!(
            !egui::Popup::is_any_open(&ctx)
                && app.modal.is_none()
                && app.palette.is_none()
                && !app.settings.is_open()
                && app.workspace.as_ref().unwrap().session.stamp() == revision,
            "{at:?} did more than close the welcome screen"
        );
    }
}
