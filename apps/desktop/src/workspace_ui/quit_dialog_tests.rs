// SPDX-License-Identifier: AGPL-3.0-only

use super::*;
use egui::accesskit::{ActionRequest, Node, NodeId, Role};
use std::time::Duration;

fn press(key: Key) -> egui::Event {
    egui::Event::Key {
        key,
        physical_key: Some(key),
        pressed: true,
        repeat: false,
        modifiers: egui::Modifiers::NONE,
    }
}

fn click(target: NodeId) -> egui::Event {
    egui::Event::AccessKitActionRequest(ActionRequest {
        action: egui::accesskit::Action::Click,
        target,
        data: None,
    })
}

fn frame(
    app: &mut Desktop,
    ctx: &Context,
    now: Instant,
    events: Vec<egui::Event>,
) -> egui::FullOutput {
    ctx.run(
        egui::RawInput {
            screen_rect: Some(Rect::from_min_size(egui::Pos2::ZERO, vec2(960.0, 600.0))),
            events,
            ..Default::default()
        },
        |ctx| app.dialog_at(ctx, &mut Vec::new(), now),
    )
}

fn nodes(output: &egui::FullOutput) -> &[(NodeId, Node)] {
    &output
        .platform_output
        .accesskit_update
        .as_ref()
        .unwrap()
        .nodes
}

fn button(output: &egui::FullOutput, text: &str) -> NodeId {
    nodes(output)
        .iter()
        .find(|(_, node)| node.role() == Role::Button && node.label() == Some(text))
        .unwrap_or_else(|| panic!("no {text} button"))
        .0
}

fn text_is_visible(output: &egui::FullOutput, text: &str) -> bool {
    nodes(output)
        .iter()
        .any(|(_, node)| node.label() == Some(text) || node.value() == Some(text))
}

fn change_volume(app: &mut Desktop, ctx: &Context, value: f64) {
    let session = &app.workspace.as_ref().unwrap().session;
    let track = session.track_id(1).unwrap();
    app.dispatch(
        Action::Commands(vec![Command::SetVolume { track, value }]),
        ctx,
    );
}

fn show(app: &mut Desktop, ctx: &Context, now: Instant) -> egui::FullOutput {
    app.request_transition(Transition::Quit, ctx);
    frame(app, ctx, now, vec![]);
    frame(app, ctx, now, vec![])
}

#[test]
fn quit_dialog_reports_first_edit_age_and_supports_safe_cancel_and_explicit_discard() {
    let ctx = Context::default();
    ctx.enable_accesskit();
    crate::theme::install(&ctx);
    let mut app = Desktop::empty(None, Vec::new());
    app.replace(crate::project_template::new(), &ctx);
    change_volume(&mut app, &ctx, 0.24);
    let first_edit = app.dirty_since.unwrap();
    change_volume(&mut app, &ctx, 0.25);
    let output = show(&mut app, &ctx, first_edit + Duration::from_secs(59));
    assert!(text_is_visible(&output, "Untitled"));
    assert!(text_is_visible(&output, "unsaved changes · just now"));
    assert_eq!(
        output
            .platform_output
            .accesskit_update
            .as_ref()
            .unwrap()
            .focus,
        button(&output, "Save")
    );

    let output = frame(&mut app, &ctx, first_edit + Duration::from_secs(60), vec![]);
    assert!(text_is_visible(&output, "unsaved changes · 1\u{2009}min"));
    let output = frame(
        &mut app,
        &ctx,
        first_edit + Duration::from_secs(7440),
        vec![],
    );
    assert!(text_is_visible(
        &output,
        "unsaved changes · 2\u{2009}h 4\u{2009}min"
    ));
    let cancel = frame(&mut app, &ctx, first_edit, vec![press(Key::Escape)]);
    assert!(
        !cancel.viewport_output[&ViewportId::ROOT]
            .commands
            .contains(&egui::ViewportCommand::Close)
    );
    assert!(app.modal.is_none());
    assert!(app.dirty());

    let output = show(&mut app, &ctx, first_edit);
    let close = button(&output, "Close");
    frame(&mut app, &ctx, first_edit, vec![click(close)]);
    assert!(app.modal.is_none());
    assert!(app.dirty());

    let output = show(&mut app, &ctx, first_edit);
    let discard = button(&output, "Don't save");
    let output = frame(&mut app, &ctx, first_edit, vec![click(discard)]);
    assert!(
        output.viewport_output[&ViewportId::ROOT]
            .commands
            .contains(&egui::ViewportCommand::Close)
    );
    assert!(app.exit_approved);
}

#[cfg(any(target_os = "macos", target_os = "linux"))]
#[test]
fn quit_dialog_return_saves_the_working_copy_even_when_discard_is_focused() {
    let root = tempfile::tempdir().unwrap();
    let path = root.path().join("Current session.nota");
    let ctx = Context::default();
    ctx.enable_accesskit();
    crate::theme::install(&ctx);
    let mut app = Desktop::empty(None, Vec::new());
    app.replace(crate::project_template::new(), &ctx);
    assert!(app.save_to(&ctx, &path, false));
    change_volume(&mut app, &ctx, 0.25);
    let now = Instant::now();
    let output = show(&mut app, &ctx, now);
    assert!(text_is_visible(&output, "Current session"));
    frame(
        &mut app,
        &ctx,
        now,
        vec![egui::Event::Key {
            key: Key::Tab,
            physical_key: Some(Key::Tab),
            pressed: true,
            repeat: false,
            modifiers: egui::Modifiers::SHIFT,
        }],
    );
    let focused = frame(&mut app, &ctx, now, vec![]);
    let tree = focused.platform_output.accesskit_update.as_ref().unwrap();
    assert_eq!(tree.focus, button(&focused, "Don't save"));

    let output = frame(&mut app, &ctx, now, vec![press(Key::Enter)]);
    assert!(
        output.viewport_output[&ViewportId::ROOT]
            .commands
            .contains(&egui::ViewportCommand::Close)
    );
    assert!(app.exit_approved);
    assert!(!app.dirty());
    assert_eq!(
        ndms_project::ProjectDocument::open(&path)
            .unwrap()
            .manifest()["tracks"][1]["volume"],
        0.25
    );
}

#[cfg(any(target_os = "macos", target_os = "linux"))]
#[test]
fn quit_dialog_failed_write_keeps_the_edited_session_open() {
    let root = tempfile::tempdir().unwrap();
    let path = root.path().join("Current session.nota");
    let ctx = Context::default();
    ctx.enable_accesskit();
    crate::theme::install(&ctx);
    let mut app = Desktop::empty(None, Vec::new());
    app.replace(crate::project_template::new(), &ctx);
    assert!(app.save_to(&ctx, &path, false));
    change_volume(&mut app, &ctx, 0.28);
    std::fs::write(path.join("external-edit"), "generation changed").unwrap();
    let now = Instant::now();
    show(&mut app, &ctx, now);
    let output = frame(&mut app, &ctx, now, vec![press(Key::Enter)]);
    assert!(
        !output.viewport_output[&ViewportId::ROOT]
            .commands
            .contains(&egui::ViewportCommand::Close)
    );
    assert!(app.notice.as_ref().unwrap().error);
    assert!(app.dirty());
    assert!(matches!(app.modal, Some(Modal::Changes(Transition::Quit))));
    assert_eq!(app.path(), Some(path.canonicalize().unwrap().as_path()));
}

#[test]
fn quit_dialog_save_as_cancel_and_retry_preserve_the_opened_source() {
    let root = tempfile::tempdir().unwrap();
    let path = root.path().join("Opened source.nota");
    let copy = root.path().join("Saved from quit.nota");
    let ctx = Context::default();
    ctx.enable_accesskit();
    crate::theme::install(&ctx);
    let mut app = Desktop::empty(None, Vec::new());
    let source = ndms_storage::save_as(&crate::project_template::new(), &path).unwrap();
    let initial_volume = source.manifest()["tracks"][1]["volume"].clone();
    app.replace(source, &ctx);
    change_volume(&mut app, &ctx, 0.25);
    show(&mut app, &ctx, Instant::now());
    let Some(Modal::Changes(transition @ Transition::Quit)) = app.modal.take() else {
        panic!("dirty named project should prompt before closing");
    };
    assert!(!app.save_as_destination(&ctx, None, false, Some(transition)));
    assert!(!app.exit_approved);
    assert!(app.dirty());
    assert!(!copy.exists());

    let now = Instant::now();
    frame(&mut app, &ctx, now, vec![]);
    files::TEST_DESTINATION.with_borrow_mut(|value| *value = Some(copy.clone()));
    let output = frame(&mut app, &ctx, now, vec![press(Key::Enter)]);
    assert!(
        output.viewport_output[&ViewportId::ROOT]
            .commands
            .contains(&egui::ViewportCommand::Close)
    );
    assert!(app.exit_approved);
    assert_eq!(
        ndms_project::ProjectDocument::open(&path)
            .unwrap()
            .manifest()["tracks"][1]["volume"],
        initial_volume,
    );
    assert_eq!(
        ndms_project::ProjectDocument::open(&copy)
            .unwrap()
            .manifest()["tracks"][1]["volume"],
        0.25,
    );
}

#[test]
fn quit_dialog_untitled_write_failure_allows_cancel_undo_and_retry() {
    let root = tempfile::tempdir().unwrap();
    let occupied = root.path().join("Occupied.nota");
    std::fs::write(&occupied, b"untouched").unwrap();
    let ctx = Context::default();
    ctx.enable_accesskit();
    crate::theme::install(&ctx);
    let mut app = Desktop::empty(Some(root.path()), vec![]);
    app.replace(crate::project_template::new(), &ctx);
    change_volume(&mut app, &ctx, 0.19);
    let now = Instant::now();
    show(&mut app, &ctx, now);
    files::TEST_DESTINATION.with_borrow_mut(|path| *path = Some(occupied.clone()));
    let output = frame(&mut app, &ctx, now, vec![press(Key::Enter)]);
    assert!(
        !output.viewport_output[&ViewportId::ROOT]
            .commands
            .contains(&egui::ViewportCommand::Close)
    );
    assert!(app.dirty() && app.path().is_none() && !app.exit_approved);
    assert!(matches!(app.modal, Some(Modal::Changes(Transition::Quit))));
    frame(&mut app, &ctx, now, vec![press(Key::Escape)]);
    assert!(app.modal.is_none());
    app.dispatch(Action::Undo, &ctx);
    assert!(!app.dirty());
    app.dispatch(Action::Redo, &ctx);
    let copy = root.path().join("Retry.nota");
    let retry = show(&mut app, &ctx, now);
    files::TEST_DESTINATION.with_borrow_mut(|path| *path = Some(copy.clone()));
    frame(&mut app, &ctx, now, vec![click(button(&retry, "Save"))]);
    assert!(
        app.exit_approved && !app.dirty(),
        "{:?}",
        app.notice.as_ref().map(|notice| &notice.message)
    );
    assert_eq!(std::fs::read(occupied).unwrap(), b"untouched");
    let saved = ndms_project::ProjectDocument::open(&copy).unwrap();
    assert!((saved.manifest()["tracks"][1]["volume"].as_f64().unwrap() - 0.19).abs() < 1e-6);
}

#[test]
fn quit_dialog_partial_save_as_keeps_the_layout_and_project_open() {
    let root = tempfile::tempdir().unwrap();
    let original = root.path().join("Source.nota");
    let copy = root.path().join("Copy.nota");
    let bad_layout = "ndms-arrangement-layout.json";
    let ctx = Context::default();
    ctx.enable_accesskit();
    crate::theme::install(&ctx);
    let mut app = Desktop::empty(Some(root.path()), vec![]);
    let source = ndms_storage::save_as(&crate::project_template::new(), &original).unwrap();
    std::fs::write(original.join(bad_layout), b"unknown layout").unwrap();
    app.replace(source, &ctx);
    change_volume(&mut app, &ctx, 0.25);
    app.workspace
        .as_mut()
        .unwrap()
        .arrangement
        .set_automation_mode(true);
    let now = Instant::now();
    show(&mut app, &ctx, now);
    files::TEST_DESTINATION.with_borrow_mut(|path| *path = Some(copy.clone()));
    let output = frame(&mut app, &ctx, now, vec![press(Key::Enter)]);
    assert_eq!(
        std::fs::read(copy.join(bad_layout)).unwrap(),
        b"unknown layout"
    );
    assert!(
        app.notice
            .as_ref()
            .unwrap()
            .message
            .contains("Arrangement layout")
    );
    assert!(
        !output.viewport_output[&ViewportId::ROOT]
            .commands
            .contains(&egui::ViewportCommand::Close)
    );
    assert!(app.dirty() && !app.exit_approved);
    assert!(matches!(app.modal, Some(Modal::Changes(Transition::Quit))));
    frame(&mut app, &ctx, now, vec![press(Key::Escape)]);
    assert!(app.modal.is_none());
    app.request_transition(Transition::Quit, &ctx);
    assert!(matches!(app.modal, Some(Modal::Changes(Transition::Quit))));
    assert_eq!(
        std::fs::read(original.join(bad_layout)).unwrap(),
        b"unknown layout"
    );
}
