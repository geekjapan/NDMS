// SPDX-License-Identifier: AGPL-3.0-only

use std::fs;
use std::path::Path;

use eframe::egui::{Event, FullOutput, Key, Pos2, RawInput, Rect, accesskit};
use ndms_history::{WorkingCopy, checkout_version, read_history, save_version};
use ndms_project::ProjectDocument;

use super::*;
use crate::Workspace;

fn at_tempo(document: &ProjectDocument, bpm: f64) -> ProjectDocument {
    let mut manifest = document.manifest().clone();
    manifest["transport"]["bpm"] = bpm.into();
    document.with_manifest(manifest).unwrap()
}

fn branch(root: &Path) -> ProjectDocument {
    let a = save_version(&ProjectDocument::new(), &root.join("a.nota"), Some("A")).unwrap();
    let id_a = read_history(a.root()).unwrap().head.unwrap();
    let b = save_version(&at_tempo(&a, 110.0), &root.join("b.nota"), Some("B")).unwrap();
    let from_a = checkout_version(b.root(), &id_a, &root.join("branch.nota")).unwrap();
    save_version(&at_tempo(&from_a, 140.0), &root.join("c.nota"), Some("C")).unwrap()
}

fn context() -> Context {
    let ctx = Context::default();
    crate::theme::install_offscreen(&ctx, false);
    ctx.style_mut(|style| style.animation_time = 0.0);
    ctx.enable_accesskit();
    ctx
}

fn frame(ctx: &Context, events: Vec<Event>, draw: impl FnMut(&Context)) -> FullOutput {
    frame_with_modifiers(ctx, events, egui::Modifiers::NONE, draw)
}

fn frame_with_modifiers(
    ctx: &Context,
    events: Vec<Event>,
    modifiers: egui::Modifiers,
    mut draw: impl FnMut(&Context),
) -> FullOutput {
    ctx.run(
        RawInput {
            screen_rect: Some(Rect::from_min_size(Pos2::ZERO, vec2(1100.0, 830.0))),
            events,
            modifiers,
            ..Default::default()
        },
        |ctx| draw(ctx),
    )
}

fn nodes(output: &FullOutput) -> &[(accesskit::NodeId, accesskit::Node)] {
    &output
        .platform_output
        .accesskit_update
        .as_ref()
        .unwrap()
        .nodes
}

fn action(
    output: &FullOutput,
    label: &str,
    role: accesskit::Role,
    action: accesskit::Action,
) -> Event {
    let target = nodes(output)
        .iter()
        .find_map(|(id, node)| {
            let labelled = node.label() == Some(label)
                || nodes(output).iter().any(|(label_id, label_node)| {
                    node.labelled_by().contains(label_id) && label_node.value() == Some(label)
                });
            (node.role() == role && labelled).then_some(*id)
        })
        .unwrap_or_else(|| panic!("missing {role:?} with label {label:?}"));
    Event::AccessKitActionRequest(accesskit::ActionRequest {
        target,
        action,
        data: None,
    })
}

fn click(output: &FullOutput, label: &str) -> Event {
    action(
        output,
        label,
        accesskit::Role::Button,
        accesskit::Action::Click,
    )
}

fn has(output: &FullOutput, text: &str) -> bool {
    nodes(output)
        .iter()
        .any(|(_, node)| node.label() == Some(text) || node.value() == Some(text))
}

fn join_visible(output: &FullOutput) -> bool {
    fn joins(shape: &egui::Shape) -> bool {
        match shape {
            egui::Shape::Path(path) => {
                // HistoryView.cs:232.
                matches!(&path.stroke.color, egui::epaint::ColorMode::Solid(color) if *color == role("TextDisabled"))
                    && path
                        .points
                        .windows(2)
                        .any(|pair| pair[0].x != pair[1].x && pair[0].y < pair[1].y)
            }
            egui::Shape::Vec(shapes) => shapes.iter().any(joins),
            _ => false,
        }
    }
    output.shapes.iter().any(|shape| joins(&shape.shape))
}

#[test]
fn branch_graph_marks_current_and_browses_each_parent_and_copy_target() {
    let temp = tempfile::tempdir().unwrap();
    let document = branch(temp.path());
    let index = read_history(document.root()).unwrap();
    let mut browser = HistoryBrowser::new(index.clone());
    let ctx = context();
    let mut run = |events| {
        let mut choice = None;
        let output = frame(&ctx, events, |ctx| {
            choice = egui::Modal::new("version-history".into())
                .show(ctx, |ui| browser.show(ui, &DockControls::default()))
                .inner;
        });
        (output, choice)
    };

    let _ = run(vec![]);
    let (output, _) = run(vec![]);
    assert!(has(&output, "C  ·  Current version"));
    assert!(has(&output, "B"));
    assert!(has(&output, "A"));
    assert!(join_visible(&output));
    let (output, _) = run(vec![click(&output, "C  ·  Current version")]);
    assert!(has(&output, "Parent version · A"));
    let (output, _) = run(vec![click(&output, "B")]);
    let _ = run(vec![click(&output, "Parent version · A")]);
    let (output, _) = run(vec![]);
    assert!(!has(&output, "Parent version · A"));
    let (_, choice) = run(vec![click(&output, "Open copy…")]);
    let Some(Choice::Copy(id)) = choice else {
        panic!("opening a selected revision did not request a copy");
    };
    let copy = checkout_version(document.root(), &id, &temp.path().join("copied.nota")).unwrap();
    let copied = read_history(copy.root()).unwrap();
    assert_eq!(copied.head.as_ref(), Some(&index.versions[0].id));
    assert_eq!(copied.versions, index.versions);
    assert_eq!(read_history(document.root()).unwrap(), index);
}

#[test]
fn desktop_annotation_and_star_filter_preserve_history_and_unchanged_save() {
    let temp = tempfile::tempdir().unwrap();
    let document = branch(temp.path());
    let root = document.root().to_path_buf();
    let baseline = read_history(&root).unwrap();
    let manifest = fs::read(root.join("project.json")).unwrap();
    let ctx = context();
    let mut app = Desktop::empty(None, vec![]);
    let working = WorkingCopy::from_saved(&document).unwrap();
    let mut workspace = Workspace::new(document, &ctx, false);
    workspace.working_copy = Some(working);
    app.workspace = Some(workspace);
    app.dispatch(Action::History, &ctx);
    let mut run = |events| {
        frame(&ctx, events, |ctx| {
            let mut actions = vec![];
            app.dialog(ctx, &mut actions);
            assert!(actions.is_empty());
        })
    };

    let _ = run(vec![]);
    let output = run(vec![]);
    let toggle = |output| {
        action(
            output,
            "Starred only",
            accesskit::Role::CheckBox,
            accesskit::Action::Click,
        )
    };
    let output = run(vec![toggle(&output)]);
    assert!(has(&output, "No starred versions."));
    assert!(!has(&output, "C  ·  Current version"));
    let output = run(vec![toggle(&output)]);
    let output = run(vec![click(&output, "B")]);
    let _ = run(vec![click(&output, "Edit annotations…")]);
    let output = run(vec![]);
    let focus = action(
        &output,
        "Version name",
        accesskit::Role::TextInput,
        accesskit::Action::Focus,
    );
    let _ = run(vec![focus]);
    let output = run(vec![Event::Text("Alternate mix".into())]);
    let focus = action(
        &output,
        "Version note",
        accesskit::Role::MultilineTextInput,
        accesskit::Action::Focus,
    );
    let _ = run(vec![focus]);
    let modifiers = egui::Modifiers {
        command: true,
        ..Default::default()
    };
    let output = run(vec![
        Event::Key {
            key: Key::A,
            physical_key: Some(Key::A),
            pressed: true,
            repeat: false,
            modifiers,
        },
        Event::Text("Level balancing".into()),
    ]);
    let _ = run(vec![click(&output, "Apply")]);
    let output = run(vec![]);
    assert!(has(&output, "Alternate mix"));
    assert!(has(&output, "Level balancing"));
    let _ = run(vec![click(&output, "Star version")]);
    let output = run(vec![]);
    let output = run(vec![toggle(&output)]);
    assert!(has(&output, "Alternate mix ★"));
    assert!(!has(&output, "A"));
    assert!(!has(&output, "C  ·  Current version"));
    assert!(!join_visible(&output));
    let _ = run(vec![click(&output, "Unstar version")]);
    let output = run(vec![]);
    assert!(has(&output, "No starred versions."));
    assert!(!has(&output, "Open copy…"));
    let output = run(vec![toggle(&output)]);
    assert!(has(&output, "C  ·  Current version"));
    let _ = run(vec![click(&output, "Close")]);
    assert!(app.modal.is_none());

    let after = read_history(&root).unwrap();
    assert_eq!(after.head, baseline.head);
    assert_eq!(after.versions.len(), baseline.versions.len());
    let edited = &after.versions[1];
    assert_eq!(edited.id, baseline.versions[1].id);
    assert_eq!(edited.label.as_deref(), Some("Alternate mix"));
    assert_eq!(edited.note.as_deref(), Some("Level balancing"));
    assert!(!edited.starred);
    assert!(app.save_current(&ctx));
    assert!(app.save_to(&ctx, &temp.path().join("unchanged.nota"), true));
    let saved = read_history(app.path().unwrap()).unwrap();
    assert_eq!(saved, after);
    assert_eq!(fs::read(root.join("project.json")).unwrap(), manifest);
}

#[test]
fn switching_a_saved_copy_requires_confirmation_and_branches_from_that_version() {
    let temp = tempfile::tempdir().unwrap();
    let document = branch(temp.path());
    let root = document.root().to_path_buf();
    let before = read_history(&root).unwrap();
    let ctx = context();
    let mut app = Desktop::empty(None, vec![]);
    app.replace(document, &ctx);
    app.dispatch(Action::History, &ctx);
    let draw = |app: &mut Desktop, events| {
        frame(&ctx, events, |ctx| {
            let mut actions = vec![];
            app.dialog(ctx, &mut actions);
            assert!(actions.is_empty());
        })
    };
    let _ = draw(&mut app, vec![]);
    let output = draw(&mut app, vec![]);
    let output = draw(&mut app, vec![click(&output, "B")]);
    assert!(has(&output, "Open copy…"));
    assert!(!has(&output, "Switch to this version…"));
    app.update_save_location(false);
    let output = draw(&mut app, vec![]);
    let _ = draw(&mut app, vec![click(&output, "Switch to this version…")]);
    let output = draw(&mut app, vec![]);
    let _ = draw(&mut app, vec![click(&output, "Cancel")]);
    assert_eq!(read_history(&root).unwrap(), before);

    let output = draw(&mut app, vec![]);
    let _ = draw(&mut app, vec![click(&output, "Switch to this version…")]);
    let output = draw(&mut app, vec![]);
    let _ = draw(&mut app, vec![click(&output, "Switch version")]);
    assert!(app.modal.is_none());
    assert!(!app.dirty());
    assert_eq!(app.path(), Some(root.as_path()));
    // The versions hold all of the state before the switch, so no copy stays beside it.
    let notice = &app.notice.as_ref().unwrap().message;
    assert!(notice.starts_with("Switched to the version of"), "{notice}");
    assert_eq!(copies(temp.path()), 0);
    let switched = read_history(&root).unwrap();
    assert_eq!(switched.head.as_ref(), Some(&before.versions[1].id));
    assert_eq!(switched.versions, before.versions);

    let session = &mut app.workspace.as_mut().unwrap().session;
    assert_eq!(session.document().manifest()["transport"]["bpm"], 110.0);
    session
        .apply(
            session.stamp(),
            &[ndms_session::Command::SetTempo { bpm: 130.0 }],
        )
        .unwrap();
    app.dispatch(Action::History, &ctx);
    let _ = draw(&mut app, vec![]);
    let output = draw(&mut app, vec![]);
    let output = draw(&mut app, vec![click(&output, "A")]);
    assert!(has(&output, "Open copy…"));
    // Unsaved edits do not hide the switch. They are asked about first (MainWindow.History.cs).
    assert!(has(&output, "Switch to this version…"));
    let _ = draw(&mut app, vec![click(&output, "Close")]);
    assert!(app.save_current(&ctx));
    let saved = read_history(&root).unwrap();
    assert_eq!(saved.versions.len(), 4);
    assert_eq!(saved.versions[3].parent, switched.head);
}

/// How many complete copies saves left in this folder.
fn copies(folder: &Path) -> usize {
    fs::read_dir(folder)
        .unwrap()
        .filter(|entry| {
            let name = entry.as_ref().unwrap().file_name();
            name.to_string_lossy().starts_with(".ndms-previous-")
        })
        .count()
}

fn tempo(app: &Desktop) -> f64 {
    let session = &app.workspace.as_ref().unwrap().session;
    session.document().manifest()["transport"]["bpm"]
        .as_f64()
        .unwrap()
}

/// A song that was closed and opened again, with one unsaved edit.
fn edited_after_opening(root: &Path, ctx: &Context) -> Desktop {
    let mut app = Desktop::empty(None, vec![]);
    app.perform(Transition::Open(root.to_owned()), ctx);
    app.dispatch(
        Action::Commands(vec![ndms_session::Command::SetTempo { bpm: 155. }]),
        ctx,
    );
    assert!(app.dirty());
    app
}

#[test]
fn f0100_switching_with_unsaved_edits_asks_and_can_save_discard_or_cancel() {
    for answer in ["Save", "Discard changes", "Cancel"] {
        let temp = tempfile::tempdir().unwrap();
        let root = branch(temp.path()).root().to_path_buf();
        let before = read_history(&root).unwrap();
        let ctx = context();
        let mut app = edited_after_opening(&root, &ctx);
        app.dispatch(Action::History, &ctx);
        history_dialog(&mut app, &ctx, vec![]);
        let output = history_dialog(&mut app, &ctx, vec![]);
        let output = history_dialog(&mut app, &ctx, vec![click(&output, "B")]);
        history_dialog(
            &mut app,
            &ctx,
            vec![click(&output, "Switch to this version…")],
        );
        let output = history_dialog(&mut app, &ctx, vec![]);
        history_dialog(&mut app, &ctx, vec![click(&output, "Switch version")]);
        assert!(matches!(app.modal, Some(Modal::Changes(_))), "{answer}");
        assert_eq!(read_history(&root).unwrap(), before);
        history_dialog(&mut app, &ctx, vec![]);
        let output = history_dialog(&mut app, &ctx, vec![]);
        history_dialog(&mut app, &ctx, vec![click(&output, answer)]);
        assert!(app.modal.is_none(), "{answer}");

        let after = read_history(&root).unwrap();
        if answer == "Cancel" {
            assert!(app.dirty());
            assert_eq!(tempo(&app), 155.);
            assert_eq!(after, before);
        } else {
            assert!(!app.dirty(), "{answer}");
            assert_eq!(tempo(&app), 110.);
            assert_eq!(after.head.as_ref(), Some(&before.versions[1].id));
            // Save keeps the edit as a version of its own before the switch.
            assert_eq!(after.versions.len(), 3 + usize::from(answer == "Save"));
        }
        assert_eq!(copies(temp.path()), 0, "{answer}");
    }
}

#[test]
fn f0100_versions_can_be_removed_while_the_song_has_unsaved_edits() {
    let temp = tempfile::tempdir().unwrap();
    let root = branch(temp.path()).root().to_path_buf();
    let ctx = context();
    let mut app = edited_after_opening(&root, &ctx);
    app.dispatch(Action::History, &ctx);
    history_dialog(&mut app, &ctx, vec![]);
    let output = history_dialog(&mut app, &ctx, vec![]);
    let output = history_dialog(&mut app, &ctx, vec![click(&output, "B")]);
    history_dialog(
        &mut app,
        &ctx,
        vec![click(&output, "Remove selected versions…")],
    );
    let output = history_dialog(&mut app, &ctx, vec![]);
    history_dialog(&mut app, &ctx, vec![click(&output, "Remove versions")]);
    let after = read_history(&root).unwrap();
    assert_eq!(after.versions.len(), 2);
    assert!(app.dirty());
    assert_eq!(tempo(&app), 155.);
    // The next save still knows its own project.
    assert!(
        app.save_current(&ctx),
        "{:?}",
        app.notice.as_ref().map(|n| &n.message)
    );
    assert_eq!(read_history(&root).unwrap().versions.len(), 3);
}

#[test]
fn f0100_the_list_names_what_each_version_changed() {
    let temp = tempfile::tempdir().unwrap();
    let empty = ProjectDocument::new();
    let first = save_version(&empty, &temp.path().join("one.nota"), None).unwrap();
    let mut manifest = first.manifest().clone();
    manifest["transport"]["bpm"] = 98.0.into();
    manifest["tracks"] = serde_json::json!([{"type":1,"name":"Lead","nid":7}]);
    let changed = first.with_manifest(manifest).unwrap();
    let second = save_version(&changed, &temp.path().join("two.nota"), None).unwrap();
    let ctx = context();
    let mut app = Desktop::empty(None, vec![]);
    app.perform(Transition::Open(second.root().to_owned()), &ctx);
    app.dispatch(Action::History, &ctx);
    history_dialog(&mut app, &ctx, vec![]);
    let output = history_dialog(&mut app, &ctx, vec![]);
    assert!(has(&output, "First save"));
    let latest = nodes(&output)
        .iter()
        .filter_map(|(_, node)| node.label())
        .find(|label| label.ends_with("Current version"))
        .unwrap();
    assert!(latest.contains("Lead"), "{latest}");
    assert!(latest.contains("98"), "{latest}");
    assert!(!has(&output, "Version 1"));
}

#[test]
fn f0100_the_history_shows_where_a_replaced_project_is() {
    let temp = tempfile::tempdir().unwrap();
    let ours = branch(temp.path());
    let other = temp.path().join("other.nota");
    let theirs = save_version(&at_tempo(&ProjectDocument::new(), 77.), &other, None).unwrap();
    let review = ndms_history::Replacement::review(theirs.root()).unwrap();
    let (saved, replaced) = review.save(&ours, true, None).unwrap();
    let ctx = context();
    let mut app = Desktop::empty(None, vec![]);
    app.perform(Transition::Open(saved.root().to_owned()), &ctx);
    app.dispatch(Action::History, &ctx);
    history_dialog(&mut app, &ctx, vec![]);
    let output = history_dialog(&mut app, &ctx, vec![]);
    let _ = history_dialog(
        &mut app,
        &ctx,
        vec![click(&output, "Copies beside the project · 1")],
    );
    for _ in 0..3 {
        history_dialog(&mut app, &ctx, vec![]);
    }
    let output = history_dialog(&mut app, &ctx, vec![]);
    assert!(has(&output, &replaced.display().to_string()));
    assert!(
        nodes(&output)
            .iter()
            .filter_map(|(_, node)| node.value().or(node.label()))
            .any(|text| text.starts_with("Replaced project · "))
    );
}

#[test]
fn f0100_modifier_selection_requires_confirmation_and_preserves_current_version() {
    let temp = tempfile::tempdir().unwrap();
    let document = branch(temp.path());
    let root = document.root().to_owned();
    let before = read_history(&root).unwrap();
    let ctx = context();
    let mut app = Desktop::empty(None, vec![]);
    app.replace(document, &ctx);
    app.update_save_location(false);
    app.dispatch(Action::History, &ctx);
    let mut run = |events, modifiers| {
        frame_with_modifiers(&ctx, events, modifiers, |ctx| {
            let mut actions = vec![];
            app.dialog(ctx, &mut actions);
            assert!(actions.is_empty());
        })
    };

    let _ = run(vec![], egui::Modifiers::NONE);
    let output = run(vec![], egui::Modifiers::NONE);
    let output = run(vec![click(&output, "A")], egui::Modifiers::NONE);
    let output = run(vec![click(&output, "B")], egui::Modifiers::COMMAND);
    assert!(has(&output, "2 versions selected"));
    assert!(!has(&output, "Open copy…"));
    let _ = run(
        vec![click(&output, "Remove selected versions…")],
        egui::Modifiers::NONE,
    );
    let output = run(vec![], egui::Modifiers::NONE);
    assert!(has(&output, "Remove versions"));
    assert_eq!(read_history(&root).unwrap(), before);
    let _ = run(vec![click(&output, "Cancel")], egui::Modifiers::NONE);
    assert_eq!(read_history(&root).unwrap(), before);

    let output = run(vec![], egui::Modifiers::NONE);
    let output = run(vec![click(&output, "A")], egui::Modifiers::NONE);
    let output = run(
        vec![click(&output, "C  ·  Current version")],
        egui::Modifiers::SHIFT,
    );
    assert!(has(&output, "3 versions selected"));
    assert!(has(&output, "The current version will be kept."));
    let _ = run(
        vec![click(&output, "Remove selected versions…")],
        egui::Modifiers::NONE,
    );
    let output = run(vec![], egui::Modifiers::NONE);
    let _ = run(
        vec![click(&output, "Remove versions")],
        egui::Modifiers::NONE,
    );
    let after = read_history(&root).unwrap();
    assert_eq!(after.head, before.head);
    assert_eq!(after.versions.len(), 1);
    assert_eq!(after.versions[0].parent, None);
    assert_eq!(after.versions[0].note.as_deref(), Some("C"));
    assert_eq!(
        ProjectDocument::open(&root).unwrap().manifest()["transport"]["bpm"],
        140.0
    );
}

fn disable_recording(app: &mut Desktop, ctx: &Context) {
    app.settings.open();
    let mut run = |events| {
        frame(ctx, events, |ctx| {
            let mut actions = Vec::new();
            app.settings_window(ctx, true, &mut actions);
            app.dialog(ctx, &mut actions);
            assert!(actions.is_empty());
        })
    };
    let _ = run(vec![]);
    let output = run(vec![]);
    let _ = run(vec![click(&output, "Library")]);
    let output = run(vec![]);
    let _ = run(vec![action(
        &output,
        "Record a version on save",
        accesskit::Role::Switch,
        accesskit::Action::Click,
    )]);
    let output = run(vec![]);
    let _ = run(vec![click(&output, "Apply")]);
    assert!(!app.settings.current.record_version_history);
}

fn history_dialog(app: &mut Desktop, ctx: &Context, events: Vec<Event>) -> FullOutput {
    frame(ctx, events, |ctx| app.dialog(ctx, &mut Vec::new()))
}

#[test]
fn f0100_disabled_recording_requires_confirmation_to_clear_only_the_working_copy() {
    let temp = tempfile::tempdir().unwrap();
    let ctx = context();
    let mut app = Desktop::empty(None, vec![]);
    let source = branch(temp.path());
    let original = source.root().to_owned();
    let before = read_history(&original).unwrap();
    app.replace(source, &ctx);
    let path = temp.path().join("saved.nota");
    assert!(app.save_to(&ctx, &path, false));
    app.dispatch(
        Action::Commands(vec![ndms_session::Command::SetTempo { bpm: 150. }]),
        &ctx,
    );
    assert!(app.save_current(&ctx));
    let saved = read_history(&path).unwrap();
    assert_eq!(saved.versions.len(), 4);
    let bytes = fs::read(path.join("project.json")).unwrap();
    disable_recording(&mut app, &ctx);
    history_dialog(&mut app, &ctx, vec![]);
    let output = history_dialog(&mut app, &ctx, vec![]);
    assert!(has(&output, "Keep versions"));
    assert!(has(&output, "Remove all versions"));
    assert!(has(&output, "Versions to remove · 4"));
    assert!(has(
        &output,
        &path.canonicalize().unwrap().display().to_string()
    ));
    assert_eq!(read_history(&path).unwrap(), saved);
    history_dialog(&mut app, &ctx, vec![click(&output, "Remove all versions")]);
    assert!(app.modal.is_none());
    assert!(read_history(&path).unwrap().versions.is_empty());
    assert!(!path.join(".history").exists());
    assert_eq!(fs::read(path.join("project.json")).unwrap(), bytes);
    assert_eq!(read_history(&original).unwrap(), before);
    let notice = &app.notice.as_ref().unwrap().message;
    let (_, previous) = notice.split_once("Previous copy in ").unwrap();
    assert_eq!(read_history(Path::new(previous)).unwrap(), saved);
    assert!(!app.dirty());
    app.dispatch(Action::Undo, &ctx);
    assert_eq!(
        app.workspace
            .as_ref()
            .unwrap()
            .session
            .document()
            .manifest()["transport"]["bpm"],
        140.
    );
    app.dispatch(Action::Redo, &ctx);
    assert!(!app.dirty());
    app.dispatch(Action::Undo, &ctx);
    assert!(app.save_current(&ctx));
    assert!(read_history(&path).unwrap().versions.is_empty());
    app.settings.current.record_version_history = true;
    app.dispatch(Action::Redo, &ctx);
    assert!(app.save_current(&ctx));
    let after = read_history(&path).unwrap();
    assert_eq!(after.versions.len(), 1);
    assert!(after.versions[0].parent.is_none());
}

#[test]
fn f0100_cleanup_after_disabling_checks_the_working_copy_again_at_confirmation() {
    let temp = tempfile::tempdir().unwrap();
    let ctx = context();
    let mut app = Desktop::empty(None, vec![]);
    let source = branch(temp.path());
    let original = source.root().to_owned();
    let before = read_history(&original).unwrap();
    app.replace(source, &ctx);
    disable_recording(&mut app, &ctx);
    assert!(
        app.modal.is_none(),
        "opening a bundle gives no permission to replace it"
    );
    let path = temp.path().join("working.nota");
    assert!(app.save_to(&ctx, &path, false));
    app.dispatch(Action::History, &ctx);
    history_dialog(&mut app, &ctx, vec![]);
    let output = history_dialog(&mut app, &ctx, vec![]);
    history_dialog(&mut app, &ctx, vec![click(&output, "History options")]);
    let output = history_dialog(&mut app, &ctx, vec![]);
    history_dialog(&mut app, &ctx, vec![click(&output, "Remove all versions…")]);
    let output = history_dialog(&mut app, &ctx, vec![]);
    assert_eq!(read_history(&path).unwrap(), before);
    let session = &mut app.workspace.as_mut().unwrap().session;
    session
        .apply(
            session.stamp(),
            &[ndms_session::Command::SetTempo { bpm: 133. }],
        )
        .unwrap();
    history_dialog(&mut app, &ctx, vec![click(&output, "Remove all versions")]);
    assert!(app.modal.is_none());
    assert!(app.dirty());
    assert!(
        app.notice
            .as_ref()
            .unwrap()
            .message
            .contains("project changed")
    );
    assert_eq!(read_history(&path).unwrap(), before);
    assert_eq!(read_history(&original).unwrap(), before);
}

#[test]
fn f0100_recording_preference_controls_project_saves_and_keeps_existing_history() {
    let temp = tempfile::tempdir().unwrap();
    let ctx = context();
    let mut app = Desktop::empty(None, vec![]);
    app.replace(ProjectDocument::new(), &ctx);
    let original = temp.path().join("recorded.nota");
    assert!(app.save_to(&ctx, &original, false));
    let initial = read_history(&original).unwrap();
    assert_eq!(initial.versions.len(), 1);
    disable_recording(&mut app, &ctx);
    history_dialog(&mut app, &ctx, vec![]);
    let output = history_dialog(&mut app, &ctx, vec![]);
    history_dialog(&mut app, &ctx, vec![click(&output, "Keep versions")]);
    assert!(app.modal.is_none());
    let persisted = serde_json::to_vec(&app.settings.current).unwrap();
    let reopened: crate::settings::Preferences = serde_json::from_slice(&persisted).unwrap();
    assert!(!reopened.record_version_history);
    assert!(
        serde_json::from_str::<crate::settings::Preferences>("{}")
            .unwrap()
            .record_version_history
    );

    let edit = |app: &mut Desktop, bpm| {
        let session = &mut app.workspace.as_mut().unwrap().session;
        session
            .apply(session.stamp(), &[ndms_session::Command::SetTempo { bpm }])
            .unwrap();
    };
    edit(&mut app, 132.0);
    assert!(app.save_current(&ctx));
    assert_eq!(read_history(&original).unwrap(), initial);
    assert_eq!(
        ProjectDocument::open(&original).unwrap().manifest()["transport"]["bpm"],
        132.0
    );
    let copied = temp.path().join("unrecorded.nota");
    assert!(app.save_to(&ctx, &copied, false));
    assert_eq!(read_history(&copied).unwrap(), initial);

    app.settings.current.record_version_history = true;
    edit(&mut app, 138.0);
    assert!(app.save_current(&ctx));
    let final_index = read_history(&copied).unwrap();
    assert_eq!(final_index.versions.len(), 2);
    assert_eq!(final_index.versions[1].parent, initial.head);
    assert_eq!(read_history(&original).unwrap(), initial);
}

#[test]
fn f0100_unnamed_cleanup_keeps_marked_versions_and_branch_tips() {
    let temp = tempfile::tempdir().unwrap();
    let a = save_version(&ProjectDocument::new(), &temp.path().join("a.nota"), None).unwrap();
    let b = save_version(
        &at_tempo(&a, 110.0),
        &temp.path().join("b.nota"),
        Some("Keep this mix"),
    )
    .unwrap();
    let c = save_version(&at_tempo(&b, 120.0), &temp.path().join("c.nota"), None).unwrap();
    let before_branch = read_history(c.root()).unwrap();
    let branch_base = checkout_version(
        c.root(),
        &before_branch.versions[1].id,
        &temp.path().join("branch.nota"),
    )
    .unwrap();
    let d = save_version(
        &at_tempo(&branch_base, 140.0),
        &temp.path().join("d.nota"),
        None,
    )
    .unwrap();
    let root = d.root().to_owned();
    let before = read_history(&root).unwrap();
    let ctx = context();
    let mut app = Desktop::empty(None, vec![]);
    app.replace(d, &ctx);
    app.update_save_location(false);
    app.dispatch(Action::History, &ctx);
    let mut run = |events| {
        frame(&ctx, events, |ctx| {
            let mut actions = vec![];
            app.dialog(ctx, &mut actions);
            assert!(actions.is_empty());
        })
    };
    let _ = run(vec![]);
    let output = run(vec![]);
    let _ = run(vec![click(&output, "History options")]);
    let output = run(vec![]);
    let _ = run(vec![click(&output, "Remove unnamed versions…")]);
    let output = run(vec![]);
    assert_eq!(read_history(&root).unwrap(), before);
    let _ = run(vec![click(&output, "Remove versions")]);
    let after = read_history(&root).unwrap();
    assert_eq!(after.head, before.head);
    assert_eq!(
        after.versions.iter().map(|v| &v.id).collect::<Vec<_>>(),
        before.versions[1..]
            .iter()
            .map(|v| &v.id)
            .collect::<Vec<_>>()
    );
    assert_eq!(after.versions[0].parent, None);
    assert_eq!(after.versions[0].note.as_deref(), Some("Keep this mix"));
    assert_eq!(
        after.versions[1].parent.as_ref(),
        Some(&after.versions[0].id)
    );
    assert_eq!(
        after.versions[2].parent.as_ref(),
        Some(&after.versions[0].id)
    );
}

#[test]
fn open_copy_in_an_empty_folder_preserves_the_source_and_recovers_edits() {
    let temp = tempfile::tempdir().unwrap();
    let ctx = context();
    let source = branch(temp.path());
    let original = source.root().to_owned();
    let index = read_history(&original).unwrap();
    let state = temp.path().join("state");
    let destination = temp.path().join("Alternate.nota");
    fs::create_dir(&destination).unwrap();
    let mut app = Desktop::initialize(
        &ctx,
        vec![],
        Some(original.clone()),
        Some(state.clone()),
        Default::default(),
    );
    app.dispatch(Action::History, &ctx);
    let _ = history_dialog(&mut app, &ctx, vec![]);
    let output = history_dialog(&mut app, &ctx, vec![]);
    let output = history_dialog(&mut app, &ctx, vec![click(&output, "B")]);
    let choose = click(&output, "Copy to empty .nota folder…");
    files::TEST_DESTINATION.with_borrow_mut(|path| *path = Some(destination.clone()));
    let mut actions = vec![];
    frame(&ctx, vec![choose], |ctx| app.dialog(ctx, &mut actions));
    app.dispatch_frame_actions(&ctx, actions);
    assert_eq!(
        app.path(),
        Some(destination.canonicalize().unwrap().as_path())
    );
    let copy = read_history(&destination).unwrap();
    assert_eq!(copy.head.as_ref(), Some(&index.versions[1].id));
    assert_eq!(copy.versions, index.versions);
    let bpm = |app: &Desktop| {
        app.workspace
            .as_ref()
            .unwrap()
            .session
            .document()
            .manifest()["transport"]["bpm"]
            .as_f64()
            .unwrap()
    };
    assert_eq!(bpm(&app), 110.);
    app.dispatch(
        Action::Commands(vec![ndms_session::Command::SetTempo { bpm: 155. }]),
        &ctx,
    );
    app.dispatch(Action::Undo, &ctx);
    assert_eq!(bpm(&app), 110.);
    assert!(!app.dirty());
    app.dispatch(Action::Redo, &ctx);
    assert_eq!(bpm(&app), 155.);
    eframe::App::on_exit(&mut app, None);
    drop(app);
    let mut reopened = Desktop::initialize(&ctx, vec![], None, Some(state), Default::default());
    assert!(matches!(reopened.modal.take(), Some(Modal::Recovery)));
    let restored = temp.path().join("Recovered.nota");
    reopened.perform(Transition::Restore(restored.clone()), &ctx);
    assert!(reopened.dirty());
    assert_eq!(bpm(&reopened), 155.);
    assert_eq!(
        ProjectDocument::open(&restored).unwrap().manifest()["transport"]["bpm"],
        155.
    );
    assert_eq!(
        ProjectDocument::open(&destination).unwrap().manifest()["transport"]["bpm"],
        110.
    );
    assert_eq!(
        ProjectDocument::open(&original).unwrap().manifest()["transport"]["bpm"],
        140.
    );
    assert_eq!(read_history(&original).unwrap(), index);
}

#[test]
fn version_details_show_controller_assignments_and_midi_map_for_saved_changes() {
    let temp = tempfile::tempdir().unwrap();
    let mut doc = save_version(
        &ProjectDocument::new(),
        &temp.path().join("a.nota"),
        Some("A"),
    )
    .unwrap();
    doc.edit_midi_map()
        .unwrap()
        .push(serde_json::json!({"Kind":7,"Number":1}));
    *doc.edit_controller_overrides().unwrap() =
        serde_json::json!({"format":1,"global":true,"unbind":[{"kind":7}]});
    let next = save_version(&doc, &temp.path().join("b.nota"), Some("B")).unwrap();
    let mut browser = HistoryBrowser::new(read_history(next.root()).unwrap());
    let ctx = context();
    let mut run = |events| {
        frame(&ctx, events, |ctx| {
            egui::CentralPanel::default().show(ctx, |ui| {
                browser.show(ui, &DockControls::default());
            });
        })
    };
    let output = run(vec![]);
    let output = run(vec![click(&output, "B  ·  Current version")]);
    assert!(has(&output, "Controller assignments"));
    assert!(has(&output, "MIDI map"));
    let output = run(vec![click(&output, "A")]);
    assert!(!has(&output, "Controller assignments"));
}

fn note_key(key: Key, modifiers: egui::Modifiers) -> Event {
    Event::Key {
        key,
        physical_key: Some(key),
        pressed: true,
        repeat: false,
        modifiers,
    }
}

fn note_shortcut(app: &mut Desktop, ctx: &Context) {
    let command = if cfg!(target_os = "macos") {
        egui::Modifiers::MAC_CMD
    } else {
        egui::Modifiers::CTRL
    };
    let modifiers = command | egui::Modifiers::COMMAND | egui::Modifiers::ALT;
    let mut actions = Vec::new();
    frame_with_modifiers(ctx, vec![note_key(Key::S, modifiers)], modifiers, |ctx| {
        app.shortcuts(ctx, &mut actions)
    });
    assert_eq!(actions.len(), 1);
    app.dispatch(actions.pop().unwrap(), ctx);
}

fn save_note(app: &mut Desktop, ctx: &Context, note: &str) {
    note_shortcut(app, ctx);
    history_dialog(app, ctx, vec![]);
    let output = history_dialog(app, ctx, vec![Event::Text(note.into())]);
    assert!(has(&output, "What changed in this version?"));
    history_dialog(app, ctx, vec![note_key(Key::Enter, egui::Modifiers::NONE)]);
    assert!(app.modal.is_none());
}

#[test]
fn f0100_note_shortcut_reuses_the_working_copy_and_appends_to_an_unchanged_head() {
    let temp = tempfile::tempdir().unwrap();
    let path = temp.path().canonicalize().unwrap().join("Notes.nota");
    let ctx = context();
    let mut app = Desktop::empty(None, vec![]);
    app.replace(ProjectDocument::new(), &ctx);
    files::TEST_DESTINATION.with_borrow_mut(|dest| *dest = Some(path.clone()));
    save_note(&mut app, &ctx, "  初版  ");
    assert_eq!(app.path(), Some(path.as_path()));
    let initial = read_history(&path).unwrap();
    assert_eq!(initial.versions.len(), 1);
    assert_eq!(initial.versions[0].note.as_deref(), Some("初版"));
    assert!(!app.dirty());
    save_note(&mut app, &ctx, "追記");
    let appended = read_history(&path).unwrap();
    assert_eq!(appended.head, initial.head);
    assert_eq!(appended.versions.len(), 1);
    assert_eq!(appended.versions[0].note.as_deref(), Some("初版\n追記"));

    app.dispatch(
        Action::Commands(vec![ndms_session::Command::SetTempo { bpm: 145. }]),
        &ctx,
    );
    save_note(&mut app, &ctx, "New tempo");
    let edited = read_history(&path).unwrap();
    assert_eq!(edited.versions.len(), 2);
    assert_eq!(edited.versions[1].parent, initial.head);
    assert_eq!(edited.versions[1].note.as_deref(), Some("New tempo"));
    assert_eq!(
        ProjectDocument::open(&path).unwrap().manifest()["transport"]["bpm"],
        145.
    );
    assert!(!app.dirty());
    app.dispatch(Action::Undo, &ctx);
    assert!(app.dirty());
    app.dispatch(Action::Redo, &ctx);
    assert!(!app.dirty());
    assert_eq!(read_history(&path).unwrap(), edited);
    app.dispatch(Action::Undo, &ctx);
    app.dispatch(Action::Save, &ctx);
    let plain = read_history(&path).unwrap();
    assert_eq!(plain.versions.len(), 3);
    assert!(plain.versions[2].note.is_none());
}

#[test]
fn f0100_cancel_blank_and_disabled_notes_do_not_save() {
    let temp = tempfile::tempdir().unwrap();
    let ctx = context();
    let mut app = Desktop::empty(None, vec![]);
    app.replace(ProjectDocument::new(), &ctx);
    let path = temp.path().join("NoNote.nota");
    assert!(app.save_to(&ctx, &path, false));
    let before = read_history(&path).unwrap();
    app.dispatch(
        Action::Commands(vec![ndms_session::Command::SetTempo { bpm: 145. }]),
        &ctx,
    );
    note_shortcut(&mut app, &ctx);
    history_dialog(&mut app, &ctx, vec![]);
    history_dialog(&mut app, &ctx, vec![Event::Text("discard".into())]);
    history_dialog(
        &mut app,
        &ctx,
        vec![note_key(Key::Escape, egui::Modifiers::NONE)],
    );
    assert!(app.modal.is_none());
    save_note(&mut app, &ctx, "   ");
    app.settings.current.record_version_history = false;
    note_shortcut(&mut app, &ctx);
    assert!(app.modal.is_none());
    assert!(
        app.notice
            .as_ref()
            .unwrap()
            .message
            .contains("Version recording is off")
    );
    assert!(app.dirty());
    assert_eq!(read_history(&path).unwrap(), before);
    assert_ne!(
        ProjectDocument::open(&path).unwrap().manifest()["transport"]["bpm"],
        145.
    );
}

#[test]
fn f0100_noted_versions_keep_retimed_repeated_samples_through_undo_and_checkout() {
    let temp = tempfile::tempdir().unwrap();
    let source = temp.path().join("Source.nota");
    let root = temp.path().join("Working.nota");
    fs::create_dir_all(source.join("samples")).unwrap();
    ndms_media::Audio {
        sample_rate: 24_000,
        frames: vec![[0.2, -0.2]; 12_000],
    }
    .write_wav(&source.join("samples/test.wav"))
    .unwrap();
    let manifest = serde_json::json!({
        "formatVersion":39, "transport":{"bpm":120},
        "tracks":[{"type":0,"audioClips":[
            {"sample":"samples/test.wav","startBeat":4,"lengthFrames":12000},
            {"sample":"samples/test.wav","startBeat":8,"lengthFrames":12000,"future":{"owner":2}}
        ]}]
    });
    fs::write(source.join("project.json"), manifest.to_string()).unwrap();
    let ctx = context();
    let mut app = Desktop::empty(None, vec![]);
    app.replace(ProjectDocument::open(&source).unwrap(), &ctx);
    files::TEST_DESTINATION.with_borrow_mut(|dest| *dest = Some(root.clone()));
    save_note(&mut app, &ctx, "Initial");
    app.dispatch(
        Action::Commands(vec![ndms_session::Command::SetTempo { bpm: 60. }]),
        &ctx,
    );
    save_note(&mut app, &ctx, "Slower");
    app.dispatch(Action::Undo, &ctx);
    save_note(&mut app, &ctx, "Restore");
    app.dispatch(Action::Redo, &ctx);
    save_note(&mut app, &ctx, "Repeat");
    let history = read_history(&root).unwrap();
    assert_eq!(history.versions.len(), 4);
    for (i, (note, start)) in [
        ("Initial", 4.),
        ("Slower", 2.),
        ("Restore", 4.),
        ("Repeat", 2.),
    ]
    .into_iter()
    .enumerate()
    {
        let version = &history.versions[i];
        assert_eq!(version.note.as_deref(), Some(note));
        let copy = checkout_version(
            &root,
            &version.id,
            &temp.path().join(format!("Copy{i}.nota")),
        )
        .unwrap();
        let clips = &copy.manifest()["tracks"][0]["audioClips"];
        assert_eq!(clips[0]["startBeat"].as_f64(), Some(start));
        assert_eq!(clips[1]["startBeat"].as_f64(), Some(start * 2.));
        assert!(clips[0].get("future").is_none());
        assert_eq!(clips[1]["future"]["owner"], 2);
    }
    assert_eq!(
        fs::read_to_string(source.join("project.json")).unwrap(),
        manifest.to_string()
    );
    assert!(read_history(&source).unwrap().versions.is_empty());
    app.dispatch(Action::History, &ctx);
    history_dialog(&mut app, &ctx, vec![]);
    let output = history_dialog(&mut app, &ctx, vec![]);
    assert!(has(&output, "Repeat  ·  Current version"));
}

#[test]
fn f0100_a_version_from_a_newer_nota_can_be_neither_switched_to_nor_copied() {
    let temp = tempfile::tempdir().unwrap();
    let document = branch(temp.path());
    let mut index = read_history(document.root()).unwrap();
    index.versions[1].project_format = u32::MAX;
    let mut browser = HistoryBrowser::new(index);
    let ctx = context();
    let mut run = |events| {
        frame(&ctx, events, |ctx| {
            let controls = DockControls {
                can_edit: true,
                can_switch: true,
                ..Default::default()
            };
            let choice = egui::Modal::new("version-history".into())
                .show(ctx, |ui| browser.show(ui, &controls))
                .inner;
            assert!(choice.is_none());
        })
    };
    let press = |pos, button, pressed| Event::PointerButton {
        pos,
        button,
        pressed,
        modifiers: egui::Modifiers::NONE,
    };
    let row = |output: &FullOutput, label: &str| {
        let bounds = nodes(output)
            .iter()
            .find(|(_, node)| node.label() == Some(label))
            .unwrap_or_else(|| panic!("missing row {label}"))
            .1
            .bounds()
            .unwrap();
        pos2(
            ((bounds.x0 + bounds.x1) / 2.0) as f32,
            ((bounds.y0 + bounds.y1) / 2.0) as f32,
        )
    };

    let _ = run(vec![]);
    let mut output = run(vec![]);
    for (label, opens) in [("B", false), ("A", true)] {
        // Far enough from the clicks before it not to count as a third.
        for _ in 0..60 {
            output = run(vec![]);
        }
        let pos = row(&output, label);
        let presses = [true, false, true, false]
            .map(|pressed| press(pos, egui::PointerButton::Primary, pressed));
        let _ = run([vec![Event::PointerMoved(pos)], presses.into()].concat());
        output = run(vec![]);
        assert_eq!(has(&output, "Switch version"), opens, "{label}");
        if opens {
            let _ = run(vec![click(&output, "Cancel")]);
            output = run(vec![]);
        }

        let pos = row(&output, label);
        let presses =
            [true, false].map(|pressed| press(pos, egui::PointerButton::Secondary, pressed));
        let _ = run([vec![Event::PointerMoved(pos)], presses.into()].concat());
        let _ = run(vec![]);
        output = run(vec![]);
        for item in ["Switch to this version…", "Open copy…"] {
            let shown: Vec<_> = nodes(&output)
                .iter()
                .filter(|(_, node)| node.label() == Some(item))
                .collect();
            assert!(!shown.is_empty(), "{label}: {item}");
            for (_, node) in shown {
                assert_eq!(node.is_disabled(), !opens, "{label}: {item}");
            }
        }
        let _ = run(vec![note_key(Key::Escape, egui::Modifiers::NONE)]);
        output = run(vec![]);
    }
}

#[test]
fn f0100_a_versions_menu_acts_on_the_row_under_the_pointer() {
    let temp = tempfile::tempdir().unwrap();
    let document = branch(temp.path());
    let root = document.root().to_owned();
    let ctx = context();
    let mut app = Desktop::empty(None, vec![]);
    let working = WorkingCopy::from_saved(&document).unwrap();
    app.replace(document, &ctx);
    app.workspace.as_mut().unwrap().working_copy = Some(working);
    app.update_save_location(false);
    app.dispatch(Action::History, &ctx);
    let mut run = |events, modifiers| {
        frame_with_modifiers(&ctx, events, modifiers, |ctx| {
            let mut actions = vec![];
            app.dialog(ctx, &mut actions);
            assert!(actions.is_empty());
        })
    };
    const NONE: egui::Modifiers = egui::Modifiers::NONE;
    let row = |output: &FullOutput, label: &str| {
        let node = nodes(output)
            .iter()
            .find(|(_, node)| node.label() == Some(label))
            .unwrap_or_else(|| panic!("missing row {label}"));
        let bounds = node.1.bounds().unwrap();
        pos2(
            ((bounds.x0 + bounds.x1) / 2.0) as f32,
            ((bounds.y0 + bounds.y1) / 2.0) as f32,
        )
    };
    let right_click = |pos| {
        let button = |pressed| Event::PointerButton {
            pos,
            button: egui::PointerButton::Secondary,
            pressed,
            modifiers: NONE,
        };
        vec![Event::PointerMoved(pos), button(true), button(false)]
    };
    let off = |output: &FullOutput, label: &str| {
        let mut rows = nodes(output)
            .iter()
            .filter(|(_, node)| node.label() == Some(label));
        rows.next()
            .unwrap_or_else(|| panic!("missing {label}"))
            .1
            .is_disabled()
    };

    // An unnamed version is headed by its time (HistoryView.cs:382).
    let saved = read_history(&root).unwrap().versions;
    let headed = |version: usize, kind: &str| {
        let time = summary::long_time(&saved[version].created_at, chrono::Local::now());
        format!("{time} · {kind}")
    };

    let _ = run(vec![], NONE);
    let output = run(vec![], NONE);

    // The current version can be renamed and copied, but neither switched to nor removed.
    let _ = run(right_click(row(&output, "C  ·  Current version")), NONE);
    let _ = run(vec![], NONE);
    let output = run(vec![], NONE);
    assert!(has(&output, &headed(2, "Current version")));
    assert!(off(&output, "Switch to this version…"));
    assert!(off(&output, "Remove version…"));
    // The closing menu still covers the row below for one frame.
    let _ = run(vec![note_key(Key::Escape, NONE)], NONE);
    let output = run(vec![], NONE);

    // A right-click picks the row under the pointer first.
    let _ = run(right_click(row(&output, "B")), NONE);
    let _ = run(vec![], NONE);
    let output = run(vec![], NONE);
    assert!(has(&output, &headed(1, "Version")));
    assert!(!off(&output, "Remove version…"));
    let _ = run(vec![click(&output, "Remove note")], NONE);
    let _ = run(vec![], NONE);
    let after = read_history(&root).unwrap();
    assert_eq!(after.versions.len(), 3);
    assert_eq!(after.versions[1].note, None);

    // Removing one still asks first.
    let output = run(vec![], NONE);
    let _ = run(right_click(row(&output, "A")), NONE);
    let _ = run(vec![], NONE);
    let output = run(vec![], NONE);
    let _ = run(vec![click(&output, "Remove version…")], NONE);
    let output = run(vec![], NONE);
    assert_eq!(read_history(&root).unwrap(), after);
    let _ = run(vec![click(&output, "Cancel")], NONE);

    // Inside a multiple selection the menu speaks for all of it.
    let output = run(vec![], NONE);
    let output = run(vec![click(&output, "A")], NONE);
    let current = click(&output, "C  ·  Current version");
    let output = run(vec![current], egui::Modifiers::SHIFT);
    let _ = run(right_click(row(&output, "A")), NONE);
    let _ = run(vec![], NONE);
    let output = run(vec![], NONE);
    assert!(has(&output, "3 versions"));
    assert!(!has(&output, "Remove version…"));
    let output = run(vec![note_key(Key::Escape, NONE)], NONE);

    // A double-click asks to switch, and so does Enter on the row clicked last.
    let press = |pos, pressed| Event::PointerButton {
        pos,
        button: egui::PointerButton::Primary,
        pressed,
        modifiers: NONE,
    };
    let mut double_click = |pos| {
        // Far enough from the clicks before it not to count as a third.
        for _ in 0..60 {
            let _ = run(vec![], NONE);
        }
        let presses = [true, false, true, false].map(|pressed| press(pos, pressed));
        let _ = run(
            [vec![Event::PointerMoved(pos)], presses.into()].concat(),
            NONE,
        );
        run(vec![], NONE)
    };
    let output = double_click(row(&output, "C  ·  Current version"));
    assert!(!has(&output, "Switch version"));
    let output = double_click(row(&output, "A"));
    assert!(has(&output, "Switch version"));
    let _ = run(vec![click(&output, "Cancel")], NONE);
    let output = run(vec![], NONE);
    assert!(!has(&output, "Switch version"));
    let _ = run(vec![click(&output, "A")], NONE);
    let _ = run(vec![note_key(Key::Enter, NONE)], NONE);
    assert!(has(&run(vec![], NONE), "Switch version"));
}

#[test]
fn a_version_shows_the_space_it_added_as_nota_does() {
    const K: u64 = 1024;
    for (bytes, shown) in [
        (1, "1\u{2009}KB"),
        (K + K / 2, "2\u{2009}KB"),
        (820 * K + 300, "820\u{2009}KB"),
        (12 * K * K + 410 * K, "12.4\u{2009}MB"),
        (2 * K * K * K + 256 * K * K, "2.25\u{2009}GB"),
    ] {
        assert_eq!(super::added_size(bytes), shown);
    }
}

/// On Windows and on disks that cannot swap two folders, a save moves them one after the other.
#[test]
fn every_change_in_place_works_the_same_in_two_steps() {
    for test in [
        switching_a_saved_copy_requires_confirmation_and_branches_from_that_version as fn(),
        f0100_switching_with_unsaved_edits_asks_and_can_save_discard_or_cancel,
        f0100_versions_can_be_removed_while_the_song_has_unsaved_edits,
        f0100_disabled_recording_requires_confirmation_to_clear_only_the_working_copy,
        f0100_cleanup_after_disabling_checks_the_working_copy_again_at_confirmation,
        f0100_recording_preference_controls_project_saves_and_keeps_existing_history,
        f0100_note_shortcut_reuses_the_working_copy_and_appends_to_an_unchanged_head,
    ] {
        ndms_history::save_in_steps(test);
    }
}
