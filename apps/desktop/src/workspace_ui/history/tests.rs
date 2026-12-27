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

fn frame(ctx: &Context, events: Vec<Event>, mut draw: impl FnMut(&Context)) -> FullOutput {
    ctx.run(
        RawInput {
            screen_rect: Some(Rect::from_min_size(Pos2::ZERO, vec2(1100.0, 830.0))),
            events,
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
                matches!(&path.stroke.color, egui::epaint::ColorMode::Solid(color) if *color == SUBTLE)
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
                .show(ctx, |ui| browser.show(ui, Language::English, false))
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
    let backup = app
        .notice
        .as_ref()
        .unwrap()
        .message
        .strip_prefix("Previous copy saved at ")
        .unwrap();
    assert_eq!(read_history(Path::new(backup)).unwrap(), before);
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
    assert!(!has(&output, "Switch to this version…"));
    let _ = draw(&mut app, vec![click(&output, "Close")]);
    assert!(app.save_current(&ctx));
    let saved = read_history(&root).unwrap();
    assert_eq!(saved.versions.len(), 4);
    assert_eq!(saved.versions[3].parent, switched.head);
}
